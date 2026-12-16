use anyhow::{Context, Result, ensure};
use reqwest::Url;
use std::collections::BTreeSet;

use super::{Artifact, ForgeLaunch, ForgePlan, Profile, coordinate_path, trusted_https};

pub(super) const MAIN_CLASS: &str = "net.minecraft.launchwrapper.Launch";
const FML_TWEAKERS: &[&str] = &[
    "net.minecraftforge.fml.common.launcher.FMLTweaker",
    "cpw.mods.fml.common.launcher.FMLTweaker",
];
const MINECRAFT_LIBRARIES: &str = "libraries.minecraft.net";
const FORGE_MAVEN: &str = "maven.minecraftforge.net";
const MAVEN_CENTRAL_REPOS: &[&str] = &["repo.maven.apache.org", "repo1.maven.org"];

pub(super) fn artifact_url_allowed(url: &Url) -> bool {
    trusted_https(url)
        && (matches!(url.host_str(), Some(MINECRAFT_LIBRARIES | FORGE_MAVEN))
            || MAVEN_CENTRAL_REPOS.contains(&url.host_str().unwrap_or_default()))
}

fn maven_download_path(name: &str, path: &std::path::Path) -> String {
    let relative = path.to_string_lossy().replace('\\', "/");
    if matches!(name.split(':').nth(1), Some(
        "scala-parser-combinators_2.11" | "scala-swing_2.11" | "scala-xml_2.11"
    )) && let Some(module) = relative.strip_prefix("org/scala-lang/") {
        // These legacy Forge coordinates predate Scala's published module group.
        return format!("org/scala-lang/modules/{module}");
    }
    relative
}

pub(super) fn plan(version: &str, minecraft: &str, profile: Profile) -> Result<ForgePlan> {
    let tweaker = profile
        .extra
        .get("+tweakers")
        .and_then(|value| value.as_array())
        .filter(|tweakers| tweakers.len() == 1)
        .and_then(|tweakers| tweakers[0].as_str())
        .filter(|candidate| FML_TWEAKERS.contains(candidate))
        .context("Legacy Forge profile has an unsupported LaunchWrapper tweaker")?
        .to_owned();
    ensure!(
        profile.minecraft_arguments.is_none()
            && profile.maven_files.is_empty()
            && profile.requires.len() == 1
            && profile.extra.keys().all(|key| {
                matches!(
                    key.as_str(),
                    "+tweakers" | "name" | "order" | "releaseTime" | "type"
                )
            }),
        "Legacy Forge profile requires additional launch metadata"
    );
    ensure!(
        profile.libraries.len() <= 64,
        "Legacy Forge profile has too many libraries"
    );

    let forge_primary = format!("net.minecraftforge:forge:{minecraft}-{version}:universal");
    let forge_suffixed =
        format!("net.minecraftforge:forge:{minecraft}-{version}-{minecraft}:universal");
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
                && !library.name.contains('@'),
            "Legacy Forge profile contains an unsupported library: {}",
            library.name
        );
        let (artifact, source_relative) = match &library.downloads {
            Some(downloads) => {
                ensure!(
                    downloads.extra.is_empty() && downloads.artifact.path.is_some(),
                    "Legacy Forge profile contains an unsupported library: {}",
                    library.name
                );
                let artifact = Artifact::from_library(&library)?;
                let relative = artifact.path.to_string_lossy().replace('\\', "/");
                (artifact, relative)
            }
            None => {
                let path = coordinate_path(&library.name)?;
                let relative = maven_download_path(&library.name, &path);
                let base = library
                    .url
                    .as_deref()
                    .filter(|url| !url.trim().is_empty())
                    .unwrap_or("https://libraries.minecraft.net/");
                let base_url = Url::parse(base)
                    .with_context(|| format!("Invalid Maven URL for {}", library.name))?;
                let base_with_slash = if base_url.path().ends_with('/') {
                    base_url
                } else {
                    let mut next = base_url.clone();
                    next.set_path(&format!("{}/", base_url.path()));
                    next
                };
                let url = base_with_slash
                    .join(&relative)
                    .map_err(|_| anyhow::anyhow!("Invalid Forge artifact URL"))?;
                ensure!(
                    artifact_url_allowed(&url),
                    "Legacy Forge artifact URL is outside trusted repositories: {}",
                    library.name
                );
                (
                    Artifact {
                        path,
                        url,
                        sha1: String::new(),
                        sha256: None,
                        size: 0,
                    },
                    relative,
                )
            }
        };
        let path = artifact.path.to_string_lossy().replace('\\', "/");
        ensure!(
            artifact_url_allowed(&artifact.url)
                && artifact
                    .url
                    .path()
                    .trim_start_matches('/')
                    .ends_with(&source_relative),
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
        if library.name == forge_primary || library.name == forge_suffixed {
            ensure!(
                artifact.url.host_str() == Some(FORGE_MAVEN),
                "Legacy Forge universal JAR is outside Forge Maven"
            );
            has_forge = true;
        } else if library.name.starts_with("net.minecraft:launchwrapper:") {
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
        game_arguments: vec!["--tweakClass".into(), tweaker],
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
    const TWEAKER: &str = "net.minecraftforge.fml.common.launcher.FMLTweaker";
    const LAUNCHWRAPPER: &str = "net.minecraft:launchwrapper:1.12";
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
            "conflicts": [
                {"uid": "net.neoforged"},
                {"uid": "net.fabricmc.fabric-loader"},
                {"uid": "org.quiltmc.quilt-loader"},
            ],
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
            ("conflicts", json!([{"equals": "1.0"}])),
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

    #[test]
    fn prepares_older_legacy_forge_profiles_with_maven_sha1_sidecars() -> Result<()> {
        for (mc, version, coord, tweaker) in [
            (
                "1.12.2",
                "14.23.5.2859",
                "net.minecraftforge:forge:1.12.2-14.23.5.2859:universal",
                "net.minecraftforge.fml.common.launcher.FMLTweaker",
            ),
            (
                "1.8.9",
                "11.15.1.2318",
                "net.minecraftforge:forge:1.8.9-11.15.1.2318-1.8.9:universal",
                "net.minecraftforge.fml.common.launcher.FMLTweaker",
            ),
            (
                "1.7.10",
                "10.13.4.1614",
                "net.minecraftforge:forge:1.7.10-10.13.4.1614-1.7.10:universal",
                "cpw.mods.fml.common.launcher.FMLTweaker",
            ),
            (
                "1.6.4",
                "9.11.1.1345",
                "net.minecraftforge:forge:1.6.4-9.11.1.1345:universal",
                "cpw.mods.fml.common.launcher.FMLTweaker",
            ),
        ] {
            let mut value = json!({
                "formatVersion": 1,
                "uid": "net.minecraftforge",
                "name": "Forge",
                "version": version,
                "order": 5,
                "type": "release",
                "releaseTime": "2016-01-01T00:00:00+00:00",
                "requires": [{"uid": "net.minecraft", "equals": mc}],
                "mainClass": MAIN_CLASS,
                "+tweakers": [tweaker],
                "libraries": [
                    {"name": coord, "url": format!("https://{FORGE_MAVEN}")},
                    {"name": LAUNCHWRAPPER},
                ],
            });
            if mc == "1.7.10" {
                let libraries = value["libraries"].as_array_mut().unwrap();
                for name in [
                    "org.scala-lang:scala-parser-combinators_2.11:1.0.1",
                    "org.scala-lang:scala-swing_2.11:1.0.1",
                    "org.scala-lang:scala-xml_2.11:1.0.2",
                ] {
                    libraries.push(json!({"name": name, "url": format!("https://{FORGE_MAVEN}/")}));
                }
            }
            let bytes = serde_json::to_vec(&value)?;
            let index = serde_json::to_vec(&json!({
                "formatVersion": 1,
                "uid": "net.minecraftforge",
                "name": "Forge",
                "versions": [{
                    "version": version,
                    "sha256": format!("{:x}", Sha256::digest(&bytes)),
                    "requires": [{"uid": "net.minecraft", "equals": mc}],
                }],
            }))?;
            let plan = ForgePlan::parse(ForgeLoader::Forge, version, mc, &index, &bytes)?;
            let temp = tempfile::tempdir()?;
            let libraries = temp.path().join("libraries");
            let client = temp.path().join("client.jar");
            fs::write(&client, b"synthetic Mojang client")?;
            let sha1_hex = format!("{:x}", Sha1::digest(CONTENT));
            let cancelled = AtomicBool::new(false);
            let prepared = plan.materialize_with_checksum(
                &libraries,
                &client,
                &cancelled,
                crate::system::http::DEFAULT_DOWNLOAD_WORKERS,
                |_| Ok(Cursor::new(CONTENT.to_vec())),
                |artifact_url| {
                    ensure!(
                        artifact_url.as_str().ends_with(".jar"),
                        "unexpected artifact url for sidecar lookup: {artifact_url}"
                    );
                    if artifact_url.path().starts_with("/org/scala-lang/") {
                        assert!(artifact_url.path().starts_with("/org/scala-lang/modules/"));
                    }
                    Ok(sha1_hex.clone())
                },
            )?;
            assert_eq!(prepared.main_class, MAIN_CLASS);
            assert_eq!(prepared.game_arguments, ["--tweakClass", tweaker]);
            assert_eq!(prepared.classpath.len(), if mc == "1.7.10" { 5 } else { 2 });
            for (name, path) in &prepared.classpath {
                assert!(path.ends_with(coordinate_path(name)?));
                assert_eq!(fs::read(path)?, CONTENT);
            }
            let cached = ForgePlan::parse(ForgeLoader::Forge, version, mc, &index, &bytes)?
                .materialize_with_checksum(
                    &libraries,
                    &client,
                    &cancelled,
                    crate::system::http::DEFAULT_DOWNLOAD_WORKERS,
                    |artifact| -> Result<Cursor<Vec<u8>>> {
                        anyhow::bail!("unexpected fetch after caching {}", artifact.url)
                    },
                    |sha1_url| anyhow::bail!("unexpected sha1 fetch after caching {sha1_url}"),
                )?;
            assert_eq!(cached.classpath, prepared.classpath);
        }
        Ok(())
    }
}
