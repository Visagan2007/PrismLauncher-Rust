use anyhow::{Result, ensure};
use reqwest::Url;
use std::collections::BTreeSet;

use super::{Artifact, ForgeLaunch, ForgePlan, Profile, trusted_https};

pub(super) const MAIN_CLASS: &str = "net.minecraft.launchwrapper.Launch";
const TWEAKER: &str = "net.minecraftforge.fml.common.launcher.FMLTweaker";
const LAUNCHWRAPPER: &str = "net.minecraft:launchwrapper:1.12";
const MINECRAFT_LIBRARIES: &str = "libraries.minecraft.net";
const FORGE_MAVEN: &str = "maven.minecraftforge.net";

pub(super) fn artifact_url_allowed(url: &Url) -> bool {
    trusted_https(url) && matches!(url.host_str(), Some(MINECRAFT_LIBRARIES | FORGE_MAVEN))
}

pub(super) fn plan(version: &str, minecraft: &str, profile: Profile) -> Result<ForgePlan> {
    // These Prism Meta releases explicitly verify every required JAR. Earlier
    // releases may rely on unchecked Maven artifacts or pre-LaunchWrapper FML.
    ensure!(
        minecraft == "1.12.2" && matches!(version, "14.23.5.2855" | "14.23.5.2860"),
        "Legacy Forge {version} for Minecraft {minecraft} is outside the verified LaunchWrapper releases"
    );
    ensure!(
        profile
            .extra
            .get("+tweakers")
            .and_then(|value| value.as_array())
            .is_some_and(|tweakers| tweakers.len() == 1 && tweakers[0].as_str() == Some(TWEAKER)),
        "Legacy Forge profile has an unsupported LaunchWrapper tweaker"
    );
    ensure!(
        profile.minecraft_arguments.is_none()
            && profile.maven_files.is_empty()
            && profile.requires.len() == 1
            && profile.extra.keys().all(|key| {
                matches!(key.as_str(), "+tweakers" | "name" | "order" | "releaseTime")
            }),
        "Legacy Forge profile requires additional launch metadata"
    );
    ensure!(
        profile.libraries.len() <= 64,
        "Legacy Forge profile has too many libraries"
    );

    let forge = format!("net.minecraftforge:forge:{minecraft}-{version}:universal");
    let mut artifacts = Vec::new();
    let mut classpath = Vec::new();
    let mut paths = BTreeSet::new();
    let mut has_forge = false;
    let mut has_launchwrapper = false;
    for library in profile.libraries {
        ensure!(
            library.rules.is_empty()
                && library.natives.is_empty()
                && library.extra.is_empty()
                && library.downloads.extra.is_empty()
                && !library.name.contains('@'),
            "Legacy Forge profile contains an unsupported library: {}",
            library.name
        );
        let artifact = Artifact::from_library(&library)?;
        let path = artifact.path.to_string_lossy().replace('\\', "/");
        ensure!(
            library.downloads.artifact.path.is_some()
                && artifact_url_allowed(&artifact.url)
                && artifact.url.path().strip_prefix('/') == Some(&path),
            "Legacy Forge artifact source disagrees with its Maven coordinate: {}",
            library.name
        );
        let path_key = if cfg!(windows) {
            path.to_ascii_lowercase()
        } else {
            path
        };
        ensure!(
            paths.insert(path_key),
            "Legacy Forge profile has a duplicate library: {}",
            library.name
        );
        if library.name == forge {
            ensure!(
                artifact.url.host_str() == Some(FORGE_MAVEN),
                "Legacy Forge universal JAR is outside Forge Maven"
            );
            has_forge = true;
        } else if library.name == LAUNCHWRAPPER {
            ensure!(
                artifact.url.host_str() == Some(MINECRAFT_LIBRARIES),
                "LaunchWrapper JAR is outside Mojang libraries"
            );
            has_launchwrapper = true;
        }
        classpath.push((library.name, artifact.path.clone()));
        artifacts.push(artifact);
    }
    ensure!(
        has_forge && has_launchwrapper,
        "Legacy Forge profile is missing the Forge universal or LaunchWrapper JAR"
    );
    Ok(ForgePlan {
        artifacts,
        classpath,
        launch: ForgeLaunch::LaunchWrapper,
        game_arguments: vec!["--tweakClass".into(), TWEAKER.into()],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::{ForgeLoader, coordinate_path};
    use serde_json::{Value, json};
    use sha1::{Digest, Sha1};
    use sha2::Sha256;
    use std::{fs, io::Cursor, sync::atomic::AtomicBool};

    const VERSION: &str = "14.23.5.2860";
    const MINECRAFT: &str = "1.12.2";
    const FORGE: &str = "net.minecraftforge:forge:1.12.2-14.23.5.2860:universal";
    const CONTENT: &[u8] = b"synthetic verified library";

    fn fixture() -> Result<Value> {
        let library = |name, host| -> Result<Value> {
            let path = coordinate_path(name)?.to_string_lossy().replace('\\', "/");
            Ok(json!({
                "name": name,
                "downloads": {"artifact": {
                    "url": format!("https://{host}/{path}"),
                    "path": path,
                    "sha1": format!("{:x}", Sha1::digest(CONTENT)),
                    "size": CONTENT.len(),
                }}
            }))
        };
        Ok(json!({
            "formatVersion": 1,
            "uid": "net.minecraftforge",
            "version": VERSION,
            "name": "Forge fixture",
            "order": 5,
            "requires": [{"uid": "net.minecraft", "equals": MINECRAFT}],
            "mainClass": MAIN_CLASS,
            "+tweakers": [TWEAKER],
            "libraries": [
                library(FORGE, FORGE_MAVEN)?,
                library("org.ow2.asm:asm-debug-all:5.2", FORGE_MAVEN)?,
                library(LAUNCHWRAPPER, MINECRAFT_LIBRARIES)?,
            ],
        }))
    }

    fn parse_fixture(value: &Value) -> Result<ForgePlan> {
        let bytes = serde_json::to_vec(value)?;
        let version = value["version"].as_str().unwrap();
        let index = serde_json::to_vec(&json!({
            "formatVersion": 1,
            "uid": "net.minecraftforge",
            "name": "Forge",
            "versions": [{
                "version": version,
                "sha256": format!("{:x}", Sha256::digest(&bytes)),
                "requires": [{"uid": "net.minecraft", "equals": MINECRAFT}],
            }],
        }))?;
        ForgePlan::parse(ForgeLoader::Forge, version, MINECRAFT, &index, &bytes)
    }

    #[test]
    fn prepares_verified_legacy_classpath_in_profile_order_without_an_installer() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let libraries = temp.path().join("libraries");
        let client = temp.path().join("client.jar");
        fs::write(&client, b"synthetic Mojang client")?;
        let profile = fixture()?;
        let cancelled = AtomicBool::new(false);
        let prepared =
            parse_fixture(&profile)?.materialize(&libraries, &client, &cancelled, |_| {
                Ok(Cursor::new(CONTENT))
            })?;
        assert_eq!(prepared.main_class, MAIN_CLASS);
        assert!(prepared.append_game_arguments);
        assert_eq!(prepared.game_arguments, ["--tweakClass", TWEAKER]);
        assert!(prepared.jvm_args.is_empty());
        assert_eq!(
            prepared
                .classpath
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            [FORGE, "org.ow2.asm:asm-debug-all:5.2", LAUNCHWRAPPER]
        );
        for (_, path) in &prepared.classpath {
            assert_eq!(fs::read(path)?, CONTENT);
        }
        let cached = parse_fixture(&profile)?.materialize(
            &libraries,
            &client,
            &cancelled,
            |_| -> Result<Cursor<&[u8]>> {
                anyhow::bail!("valid artifacts should already be cached")
            },
        )?;
        assert_eq!(cached.classpath, prepared.classpath);
        Ok(())
    }

    #[test]
    fn rejects_unverified_artifacts_and_unsupported_launch_instructions() -> Result<()> {
        for (field, bad_value) in [
            ("+tweakers", json!(["some.other.Tweaker"])),
            ("+traits", json!(["legacyFML"])),
            ("+jvmArgs", json!(["-javaagent:/other.jar"])),
            ("minecraftArguments", json!("--username override")),
            ("version", json!("14.23.5.2847")),
        ] {
            let mut profile = fixture()?;
            profile[field] = bad_value;
            assert!(parse_fixture(&profile).is_err(), "accepted {field}");
        }
        for (field, bad_value) in [
            ("sha1", json!("wrong hash")),
            ("path", json!("other.jar")),
            ("size", json!(0)),
            ("url", json!("https://repo1.maven.org/wrong.jar")),
            ("url", json!("https://maven.minecraftforge.net/wrong.jar")),
        ] {
            let mut profile = fixture()?;
            profile["libraries"][0]["downloads"]["artifact"][field] = bad_value;
            assert!(parse_fixture(&profile).is_err(), "accepted {field}");
        }
        let mut profile = fixture()?;
        profile["libraries"].as_array_mut().unwrap().pop();
        assert!(parse_fixture(&profile).is_err());
        let mut profile = fixture()?;
        profile["libraries"][0]["natives"] = json!({"windows": "natives-windows"});
        assert!(parse_fixture(&profile).is_err());
        Ok(())
    }
}
