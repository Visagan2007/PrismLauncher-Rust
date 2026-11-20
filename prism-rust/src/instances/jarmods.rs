use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use super::{PACK, is_directory, is_file, is_instance_id, safe_zip_path};

const PREFIX: &str = "custom.jarmod.";
const MAX_PATCH: u64 = 1024 * 1024;

pub(crate) fn is_local_jar_mod(uid: &str) -> bool {
    uid.strip_prefix(PREFIX)
        .is_some_and(|id| !id.is_empty() && is_instance_id(uid))
}

pub(crate) fn add_jar_mod(instance_path: &Path, source: &Path) -> Result<()> {
    let id = Uuid::new_v4().to_string();
    let uid = format!("{PREFIX}{id}");
    let filename = format!("{id}.jar");
    let title = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("Minecraft");
    let display_name = format!("{title} (jar mod)");
    let jarmods = instance_path.join("jarmods");
    let patches = instance_path.join("patches");
    fs::create_dir_all(&jarmods)?;
    fs::create_dir_all(&patches)?;
    fs::copy(source, jarmods.join(&filename))?;
    let patch = json!({
        "formatVersion": 1, "name": display_name, "uid": uid,
        "jarMods": [{
            "name": format!("custom.jarmods:{id}:1"),
            "MMC-hint": "local", "MMC-filename": filename, "MMC-displayname": title,
        }],
    });
    fs::write(
        patches.join(format!("{uid}.json")),
        serde_json::to_vec_pretty(&patch)?,
    )?;
    let profile = instance_path.join(PACK);
    let mut contents: Value = serde_json::from_reader(File::open(&profile)?)?;
    contents["components"]
        .as_array_mut()
        .context("Instance has no component list")?
        .push(json!({"uid": uid, "cachedName": display_name}));
    fs::write(profile, serde_json::to_vec_pretty(&contents)?)?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JarModPatch {
    uid: String,
    jar_mods: Vec<LocalJarMod>,
}

#[derive(Deserialize)]
struct LocalJarMod {
    #[serde(rename = "MMC-filename")]
    filename: String,
    #[serde(rename = "MMC-hint")]
    hint: String,
}

pub(crate) fn jar_mod_paths(instance: &Path, components: &[String]) -> Result<Vec<PathBuf>> {
    if components.is_empty() {
        return Ok(Vec::new());
    }
    let patches = instance.join("patches");
    let jarmods = instance.join("jarmods");
    ensure!(
        is_directory(&patches) && is_directory(&jarmods),
        "Jar mod directories are unavailable"
    );
    let mut paths = Vec::new();
    for uid in components {
        ensure!(is_local_jar_mod(uid), "Invalid jar mod component ID");
        let config = patches.join(format!("{uid}.json"));
        ensure!(is_file(&config), "Jar mod component {uid} is missing");
        let mut document = Vec::new();
        File::open(config)?
            .take(MAX_PATCH + 1)
            .read_to_end(&mut document)?;
        ensure!(
            document.len() as u64 <= MAX_PATCH,
            "Jar mod component {uid} is too large"
        );
        let patch: JarModPatch = serde_json::from_slice(&document)
            .with_context(|| format!("Read jar mod component {uid}"))?;
        ensure!(
            patch.uid == *uid && !patch.jar_mods.is_empty(),
            "Invalid jar mod component {uid}"
        );
        for item in patch.jar_mods {
            ensure!(
                is_instance_id(&item.filename) && item.hint == "local",
                "Unsupported file in jar mod component {uid}"
            );
            if item.filename.ends_with(".disabled") {
                continue;
            }
            let path = jarmods.join(&item.filename);
            if !is_file(&path) && is_file(&jarmods.join(format!("{}.disabled", item.filename))) {
                continue;
            }
            ensure!(is_file(&path), "Jar mod {} is missing", item.filename);
            paths.push(path);
        }
    }
    Ok(paths)
}

pub(crate) fn merge_local_jar_mods(
    client: &Path,
    output: &Path,
    paths: &[PathBuf],
    cancelled: &AtomicBool,
) -> Result<()> {
    let mut temporary =
        tempfile::NamedTempFile::new_in(output.parent().context("Invalid client jar path")?)?;
    let mut out = ZipWriter::new(temporary.as_file_mut());
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut used = HashSet::new();
    let mut buffer = [0; 64 * 1024];
    for (path, base) in paths
        .iter()
        .rev()
        .map(|path| (path.as_path(), false))
        .chain([(client, true)])
    {
        let mut archive =
            ZipArchive::new(File::open(path)?).context("Read Minecraft jar archive")?;
        for index in 0..archive.len() {
            ensure!(!cancelled.load(Ordering::Relaxed), "Launch cancelled");
            let mut entry = archive.by_index(index)?;
            safe_zip_path(&entry)?;
            let name = entry.name().to_owned();
            if base && name.contains("META-INF") || !used.insert(name.clone()) {
                continue;
            }
            if entry.is_dir() {
                out.add_directory(name, options)?;
            } else {
                out.start_file(name, options)?;
                loop {
                    ensure!(!cancelled.load(Ordering::Relaxed), "Launch cancelled");
                    let count = entry.read(&mut buffer)?;
                    if count == 0 {
                        break;
                    }
                    out.write_all(&buffer[..count])?;
                }
            }
        }
    }
    out.finish()?;
    temporary.persist_noclobber(output)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jar_mod_merge_respects_profile_order_and_strips_base_signature() -> Result<()> {
        let root = tempfile::tempdir()?;
        let base = root.path().join("base.jar");
        let older = root.path().join("older.jar");
        let latest = root.path().join("latest.jar");
        for (file, primary, entry) in [
            (&base, "base", "META-INF/example.SF"),
            (&older, "older", "older.txt"),
            (&latest, "latest", "latest.txt"),
        ] {
            let mut jar = ZipWriter::new(File::create(file)?);
            let options = SimpleFileOptions::default();
            jar.start_file("Override.class", options)?;
            jar.write_all(primary.as_bytes())?;
            jar.start_file(entry, options)?;
            jar.write_all(b"other")?;
            jar.finish()?;
        }
        let merged = root.path().join("merged.jar");
        merge_local_jar_mods(&base, &merged, &[older, latest], &AtomicBool::new(false))?;
        let mut result = ZipArchive::new(File::open(merged)?)?;
        let mut value = String::new();
        result
            .by_name("Override.class")?
            .read_to_string(&mut value)?;
        assert_eq!(value, "latest");
        assert!(result.by_name("older.txt").is_ok());
        assert!(result.by_name("latest.txt").is_ok());
        assert!(result.by_name("META-INF/example.SF").is_err());
        Ok(())
    }
}
