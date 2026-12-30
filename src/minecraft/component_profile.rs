//! Resolve additional OneSix fields through the same ordered merge as instance patches.
use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value};

use super::assets_libs::check_cancelled;
use super::launch::launch_components_with;
use super::loaders::resolve_loader_profile;
use super::models::{LaunchComponents, MinecraftLoader, VersionDetails};
use crate::instances::{Instance, components::normalize_legacy_component};
use crate::meta::MetaClient;

/// Only forward additive fields that the typed game/loader profiles have not
/// consumed. In particular, do not append their libraries or arguments twice.
fn profile_extras(mut fields: Map<String, Value>) -> Option<Value> {
    fields.retain(|key, _| matches!(key.as_str(),
        "+tweakers" | "+traits" | "+libraries" | "+agents" | "agents" | "mavenFiles" | "mainClass" | "+jvmArgs"
        | "jarMods" | "+jarMods" | "mods" | "+mods" | "appletClass" | "minecraftArguments"
        | "compatibleJavaMajors" | "compatibleJavaName" | "mainJar"
    ));
    (!fields.is_empty()).then_some(Value::Object(fields))
}

fn decode_component(body: &[u8], uid: &str, version: &str) -> Result<Value> {
    let mut patch: Value = serde_json::from_slice(body).context("Parse Prism component metadata")?;
    normalize_legacy_component(&mut patch);
    ensure!(
        patch["formatVersion"] == 1 && patch["uid"] == uid && patch["version"] == version,
        "Unexpected {uid} {version} metadata identity"
    );
    Ok(patch)
}

pub(super) fn resolve_launch_components(
    instance: &Instance,
    root: &Path,
    details: &mut VersionDetails,
    cancelled: &AtomicBool,
    cache_only: bool,
) -> Result<LaunchComponents> {
    let meta = if cache_only { MetaClient::cached_only(root) } else { MetaClient::with_cache(root, false) };
    launch_components_with(instance, |uid, version| {
        check_cancelled(cancelled)?;
        if uid == "net.minecraft" {
            return Ok(profile_extras(std::mem::take(&mut details.prism.extras)));
        }
        if let Some(loader) = MinecraftLoader::from_uid(uid) {
            // Installer-based loaders and LiteLoader have separate preparation paths.
            if !details.prism.resolved || loader.forge_loader().is_some() || matches!(loader, MinecraftLoader::LiteLoader) {
                return Ok(None);
            }
            let client = super::assets_libs::download_client()?;
            let mut profile = resolve_loader_profile(
                &client, root, loader, &details.id, version, cancelled, cache_only,
            )?;
            let extras = profile_extras(std::mem::take(&mut profile.extras));
            details.prism.loader = Some(profile);
            return Ok(extras);
        }
        let decode = |body: &[u8]| decode_component(body, uid, version);
        let patch = if cache_only && meta.has_legacy_component_cache() {
            meta.fetch_verified_component(uid, version, Some(cancelled), decode)?
        } else {
            meta.fetch_catalog_component(uid, version, Some(cancelled), decode)?
        };
        Ok(Some(patch))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::Store;
    use serde_json::json;
    use std::fs;

    #[test]
    fn arbitrary_components_follow_pack_order_and_skip_disabled_and_local_entries() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("Remote component", "", "1.20.1", "")?;
        fs::create_dir_all(instance.path.join("patches"))?;
        fs::write(instance.path.join("patches/local.override.json"), json!({
            "uid":"local.override", "mainClass":"fixture.Local", "+jvmArgs":["-Dlocal=true"],
            "+tweakers":["B", "A"]
        }).to_string())?;
        fs::write(instance.path.join("mmc-pack.json"), json!({"components":[
            {"uid":"net.minecraft","version":"1.20.1"},
            {"uid":"example.remote","cachedVersion":"2"},
            {"uid":"ignored","disabled":true},
            {"uid":"local.override","version":"1"}
        ]}).to_string())?;
        super::super::launch::validate_launch_profile(&instance)?;
        let mut requests = Vec::new();
        let result = launch_components_with(&instance, |uid, version| {
            if uid == "net.minecraft" { return Ok(None); }
            requests.push((uid.to_owned(), version.to_owned()));
            Ok(Some(decode_component(&serde_json::to_vec(&json!({
                "uid":uid, "version":version, "formatVersion":1, "mainClass":"fixture.Remote",
                "+jvmArgs":["-Dremote=true"], "+traits":["remote"], "+tweakers":["A", "C"],
                "libraries":[{"name":"example:test:1"}], "mavenFiles":[{"name":"example:support:1"}],
                "+agents":[{"name":"example:agent:1","argument":"profile"}],
                "jarMods":[{"name":"example:jar:1"}]
            }))?, uid, version)?))
        })?;
        assert_eq!(requests, [("example.remote".into(), "2".into())]);
        assert_eq!(result.patch_overrides.main_class.as_deref(), Some("fixture.Local"));
        assert_eq!(result.extra_jvm_args, ["-Dremote=true", "-Dlocal=true"]);
        assert_eq!(result.patch_overrides.tweakers, ["C", "B", "A"]);
        assert_eq!(result.patch_overrides.traits, ["remote"]);
        assert_eq!(result.patch_overrides.libraries.len(), 1);
        assert_eq!(result.patch_overrides.maven_files.len(), 1);
        assert_eq!(result.patch_overrides.jar_mods.len(), 1);
        assert_eq!(result.agents[0].argument.as_deref(), Some("profile"));
        Ok(())
    }

    #[test]
    fn offline_catalog_combines_legacy_game_loader_and_remote_support_files() -> Result<()> {
        use sha2::{Digest, Sha256};
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("Catalog", "", "1.20.1", "grass")?;
        // Keep the mirror cache path stable while other tests switch providers.
        let _providers = crate::build_config::EnvVarGuard::set_many(&[
            ("PRISM_META_URL", None),
            ("PRISM_MOJANG_MANIFEST_URL", None),
        ]);
        let base = crate::system::http::download_servers().metadata_base();
        let cache = crate::system::download_servers::metadata_cache(&root.path().join("meta"), &base);
        let mut packages = Vec::new();
        let mut components = Vec::new();
        let profiles = [
            json!({
                "formatVersion":1, "uid":"net.minecraft", "version":"1.20.1", "type":"release",
                "id":"1.20.1", "mainClass":"fixture.Game", "assets":"legacy",
                "downloads":{"client":{"url":"https://piston-data.mojang.com/client.jar","size":1,"sha1":"a".repeat(40)}},
                "+tweakers":["fixture.Base"], "+jvmArgs":["-Dbase=1"]
            }),
            json!({
                "formatVersion":1, "uid":"net.fabricmc.fabric-loader", "version":"0.16.1",
                "mainClass":"fixture.Loader", "libraries":[], "+traits":["loader"],
                "+jvmArgs":["-Dloader=1"], "+tweakers":["fixture.Loader"],
                "mavenFiles":[{"name":"example:auxiliary:1"}],
                "+agents":[{"name":"example:agent:2","argument":"loader"}]
            }),
            json!({
                "formatVersion":1, "fileId":"fixture.remote", "version":"2", "mcVersion":"1.20.1",
                "+traits":["custom"], "+jvmArgs":["-Dcustom=2"], "jarMods":[{"name":"example:jar:2"}],
                "requires":[{"uid":"net.fabricmc.fabric-loader","equals":"0.16.1"}]
            }),
        ];
        for profile in profiles {
            let uid = crate::instances::components::component_uid(&profile).unwrap();
            let version = profile["version"].as_str().unwrap();
            let package = cache.join(uid);
            fs::create_dir_all(&package)?;
            let body = serde_json::to_vec(&profile)?;
            fs::write(package.join(format!("{version}.json")), &body)?;
            let index = serde_json::to_vec(&json!({
                "formatVersion":1, "uid":uid, "name":uid,
                "versions":[{"version":version,"sha256":format!("{:x}",Sha256::digest(&body))}]
            }))?;
            fs::write(package.join("index.json"), &index)?;
            packages.push(json!({"uid":uid, "sha256":format!("{:x}",Sha256::digest(&index))}));
            components.push(json!({"uid":uid, "version":version}));
        }
        fs::write(cache.join("index.json"), json!({"formatVersion":1,"packages":packages}).to_string())?;
        fs::write(instance.path.join("mmc-pack.json"), json!({"components":components}).to_string())?;
        let client = super::super::assets_libs::download_client()?;
        let resolve = || super::super::launch::resolve_instance_profile(
            &client, root.path(), &instance, &AtomicBool::new(false), true,
        );
        let (details, launch) = resolve()?;
        assert_eq!(details.asset_index.id, "legacy");
        assert_eq!(details.downloads.client.size, 1);
        assert_eq!(details.prism.loader.unwrap().main_class, "fixture.Loader");
        assert_eq!(launch.patch_overrides.traits, ["loader", "custom"]);
        assert_eq!(launch.patch_overrides.tweakers, ["fixture.Base", "fixture.Loader"]);
        assert_eq!(launch.patch_overrides.main_class.as_deref(), Some("fixture.Loader"));
        assert_eq!(launch.extra_jvm_args, ["-Dbase=1", "-Dloader=1", "-Dcustom=2"]);
        assert_eq!(launch.patch_overrides.maven_files.len(), 1);
        assert_eq!(launch.patch_overrides.jar_mods.len(), 1);
        assert_eq!(launch.agents[0].argument.as_deref(), Some("loader"));
        components[1]["disabled"] = json!(true);
        fs::write(instance.path.join("mmc-pack.json"), json!({"components":components}).to_string())?;
        let error = resolve().err().context("A disabled loader satisfied the remote component")?;
        assert!(format!("{error:#}").contains("requires an enabled net.fabricmc.fabric-loader"), "{error:#}");
        components[1]["disabled"] = json!(false);
        fs::write(instance.path.join("mmc-pack.json"), json!({"components":components}).to_string())?;
        fs::write(cache.join("fixture.remote/2.json"), b"{}")?;
        assert!(resolve().is_err());
        Ok(())
    }

    #[test]
    fn catalog_profiles_check_identity() {
        let body = br#"{"formatVersion":1,"uid":"extra","version":"1","mcVersion":"1.20"}"#;
        assert!(decode_component(body, "extra", "1").is_ok());
        assert!(decode_component(body, "other", "1").is_err());
        assert!(decode_component(body, "extra", "2").is_err());
    }
}
