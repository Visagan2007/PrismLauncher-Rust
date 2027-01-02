use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use tempfile::NamedTempFile;
use uuid::Uuid;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use super::{PACK, is_directory, is_file, is_instance_id, safe_zip_path, write_atomic};

const PREFIX: &str = "custom.jarmod.";
pub(super) const CUSTOM_JAR: &str = "customjar";
pub(super) const CUSTOM_FILENAME: &str = "customjar-1.jar";
const MAX_PATCH: u64 = 1024 * 1024;
const MAX_JAR_MODS: usize = 256;
const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_INPUT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ENTRIES: usize = 65_536;
const MAX_ENTRY_NAME_BYTES: usize = 4096;
const MAX_ENTRY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_EXPANDED_BYTES: u64 = 1024 * 1024 * 1024;

pub(crate) fn is_local_jar_mod(uid: &str) -> bool {
    uid == CUSTOM_JAR || uid.strip_prefix(PREFIX)
        .is_some_and(|id| !id.is_empty() && is_instance_id(uid))
}

pub(crate) fn add_jar_mod(instance_path: &Path, source: &Path) -> Result<()> {
    install_jar_mod(instance_path, source, false)
}

pub(crate) fn replace_minecraft_jar(instance_path: &Path, source: &Path) -> Result<()> {
    install_jar_mod(instance_path, source, true)
}

fn install_jar_mod(instance_path: &Path, source: &Path, replace_main: bool) -> Result<()> {
    let profile = instance_path.join(PACK);
    let raw = super::linked_copy::read_profile(&profile)?.context("Instance component profile is missing")?;
    let mut contents: Value = serde_json::from_str(&raw)?;
    let components = contents["components"]
        .as_array_mut()
        .context("Instance has no component list")?;

    let id = Uuid::new_v4().to_string();
    let (uid, filename, coordinate, folder, label) = if replace_main {
        (CUSTOM_JAR.to_owned(), CUSTOM_FILENAME.to_owned(), "custom:customjar:1".to_owned(), "libraries", "custom jar")
    } else {
        (format!("{PREFIX}{id}"), format!("{id}.jar"), format!("custom.jarmods:{id}:1"), "jarmods", "jar mod")
    };
    let title = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("Minecraft");
    let display_name = format!("{title} ({label})");
    let destination = instance_path.join(folder);
    let patches = instance_path.join("patches");
    let mut patch = json!({
        "formatVersion": 1,
        "name": display_name,
        "uid": uid,
    });
    let library = json!({
        "name": coordinate,
        "MMC-hint": "local", "MMC-filename": filename, "MMC-displayname": title,
    });
    let mut superseded = Vec::new();
    if replace_main {
        patch["mainJar"] = library;
        components.retain(|entry| {
            let Some(existing_uid) = entry["uid"].as_str().filter(|uid| is_local_jar_mod(uid)) else {
                return true;
            };
            if existing_uid == CUSTOM_JAR {
                return false;
            }
            let path = patches.join(format!("{existing_uid}.json"));
            let Some(main) = read_jar_mod_patch(&path)
                .ok()
                .filter(|patch| patch.uid == existing_uid && patch.jar_mods.is_empty())
                .and_then(|patch| patch.main_jar)
            else {
                return true;
            };
            superseded.push((path, main.filename));
            false
        });
    } else {
        patch["jarMods"] = json!([library]);
    }
    components.push(json!({"uid": uid, "cachedName": display_name}));
    let updated_profile = serde_json::to_vec_pretty(&contents)?;

    fs::create_dir_all(&destination)?;
    fs::create_dir_all(&patches)?;
    ensure!(is_directory(&destination) && is_directory(&patches), "Invalid component directory");
    let jar_path = destination.join(&filename);
    let patch_path = patches.join(format!("{uid}.json"));
    let mut jar = NamedTempFile::new_in(&destination)?;
    io::copy(&mut File::open(source)?, jar.as_file_mut())?;
    jar.as_file().sync_all()?;
    let mut patch_file = NamedTempFile::new_in(&patches)?;
    serde_json::to_writer_pretty(patch_file.as_file_mut(), &patch)?;
    patch_file.as_file().sync_all()?;

    // The fixed upstream paths can already exist. Keep both originals until
    // the new profile commits, including when Windows has the profile locked.
    let backup = tempfile::tempdir_in(instance_path)?;
    let mut originals = Vec::new();
    let mut installed = Vec::new();
    let result: Result<()> = (|| {
        for (file, path) in [(jar, &jar_path), (patch_file, &patch_path)] {
            if replace_main && path.try_exists()? {
                ensure!(is_file(path), "Invalid component file {}", path.display());
                let saved = backup.path().join(path.file_name().unwrap());
                fs::rename(path, &saved)?;
                originals.push((saved, path));
            }
            file.persist_noclobber(path)?;
            installed.push(path);
        }
        write_atomic(&profile, &updated_profile)
    })();
    if let Err(error) = result {
        for path in installed {
            let _ = fs::remove_file(path);
        }
        for (saved, path) in originals {
            if let Err(restore) = fs::rename(saved, path) {
                return Err(error.context(format!("Restore failed ({restore}). Backup: {}", backup.keep().display())));
            }
        }
        return Err(error);
    }
    for (patch, filename) in superseded {
        if is_instance_id(&filename) {
            let _ = fs::remove_file(instance_path.join("jarmods").join(filename));
        }
        let _ = fs::remove_file(patch);
    }
    Ok(())
}

pub(crate) struct ResolvedJarMods {
    pub(crate) main_jar: Option<PathBuf>,
    pub(crate) jar_mods: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JarModPatch {
    uid: String,
    #[serde(default)]
    jar_mods: Vec<LocalJarMod>,
    #[serde(default)]
    main_jar: Option<LocalJarMod>,
}

#[derive(Deserialize)]
struct LocalJarMod {
    #[serde(default, rename = "MMC-filename")]
    filename: String,
    #[serde(rename = "MMC-hint")]
    hint: String,
}

fn read_jar_mod_patch(path: &Path) -> Result<JarModPatch> {
    ensure!(is_file(path), "Jar mod component is missing");
    let mut document = Vec::new();
    File::open(path)?
        .take(MAX_PATCH + 1)
        .read_to_end(&mut document)?;
    ensure!(document.len() as u64 <= MAX_PATCH, "Jar mod component is too large");
    Ok(serde_json::from_slice(&document)?)
}

pub(crate) fn resolve_jar_mods(instance: &Path, components: &[String]) -> Result<ResolvedJarMods> {
    if components.is_empty() {
        return Ok(ResolvedJarMods {
            main_jar: None,
            jar_mods: Vec::new(),
        });
    }
    let patches = instance.join("patches");
    let jarmods = instance.join("jarmods");
    ensure!(
        is_directory(&patches),
        "Jar mod directories are unavailable"
    );
    let mut main_jar = None;
    let mut paths = Vec::new();
    for uid in components {
        ensure!(is_local_jar_mod(uid), "Invalid jar mod component ID");
        let config = patches.join(format!("{uid}.json"));
        let patch = read_jar_mod_patch(&config)
            .with_context(|| format!("Read jar mod component {uid}"))?;
        ensure!(
            patch.uid == *uid && (!patch.jar_mods.is_empty() || patch.main_jar.is_some()),
            "Invalid jar mod component {uid}"
        );
        if let Some(mut mj) = patch.main_jar {
            let base = if uid == CUSTOM_JAR {
                // Qt derives this filename from the Gradle coordinate.
                if mj.filename.is_empty() {
                    mj.filename = CUSTOM_FILENAME.into();
                }
                instance.join("libraries")
            } else {
                jarmods.clone()
            };
            ensure!(is_directory(&base), "Missing main jar directory");
            ensure!(
                is_instance_id(&mj.filename) && mj.hint == "local",
                "Unsupported main jar in component {uid}"
            );
            let path = base.join(&mj.filename);
            ensure!(
                is_file(&path),
                "Replacement Minecraft JAR {} is missing. Restore it or remove the replacement in Edit → Version.",
                mj.filename
            );
            main_jar = Some(path);
        }
        for item in patch.jar_mods {
            ensure!(is_directory(&jarmods), "Missing jar mod directory");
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
    Ok(ResolvedJarMods {
        main_jar,
        jar_mods: paths,
    })
}

#[cfg(test)]
pub(crate) fn jar_mod_paths(instance: &Path, components: &[String]) -> Result<Vec<PathBuf>> {
    Ok(resolve_jar_mods(instance, components)?.jar_mods)
}

pub(crate) fn merge_local_jar_mods(
    client: &Path,
    output: &Path,
    paths: &[PathBuf],
    cancelled: &AtomicBool,
) -> Result<()> {
    ensure!(paths.len() <= MAX_JAR_MODS, "Too many Minecraft jar mods");
    check_merge_cancelled(cancelled)?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(output.parent().context("Invalid client jar path")?)?;
    {
        let mut out = ZipWriter::new(std::io::BufWriter::new(temporary.as_file_mut()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let mut used = HashSet::new();
        let mut buffer = [0; 64 * 1024];
        let mut input_bytes = 0;
        let mut entries = 0;
        let mut expanded_bytes = 0;
        // Prism's MMCZip visits the last component first. The first archive to
        // contribute a given name owns it. Only the base jar loses META-INF paths.
        for (path, base) in paths
            .iter()
            .rev()
            .map(|path| (path.as_path(), false))
            .chain([(client, true)])
        {
            check_merge_cancelled(cancelled)?;
            let source = fs::symlink_metadata(path)
                .with_context(|| format!("Inspect Minecraft jar archive {}", path.display()))?;
            ensure!(
                source.is_file(),
                "Minecraft jar archive must be a regular file"
            );
            let file = File::open(path)
                .with_context(|| format!("Open Minecraft jar archive {}", path.display()))?;
            let metadata = file.metadata()?;
            ensure!(
                metadata.is_file(),
                "Minecraft jar archive must be a regular file"
            );
            ensure!(
                metadata.len() <= MAX_ARCHIVE_BYTES
                    && metadata.len() <= MAX_INPUT_BYTES - input_bytes,
                "Minecraft jar archives exceed their input size limit"
            );
            input_bytes += metadata.len();
            let mut archive = ZipArchive::new(BufReader::new(file))
                .with_context(|| format!("Read Minecraft jar archive {}", path.display()))?;
            ensure!(
                archive.len() <= MAX_ENTRIES - entries,
                "Minecraft jar archives contain too many entries"
            );
            entries += archive.len();
            for index in 0..archive.len() {
                check_merge_cancelled(cancelled)?;
                let entry = archive.by_index_raw(index)?;
                let raw = entry.name()?;
                ensure!(
                    raw.len() <= MAX_ENTRY_NAME_BYTES,
                    "Minecraft jar entry name is too long"
                );
                safe_zip_path(&entry)?;
                if (base && raw.contains("META-INF")) || used.contains(raw.as_ref()) {
                    continue;
                }
                let name = raw.into_owned();
                used.insert(name.clone());
                if entry.is_dir() {
                    out.add_directory(name, options)?;
                } else {
                    let size = entry.size();
                    ensure!(
                        size <= MAX_ENTRY_BYTES && size <= MAX_EXPANDED_BYTES - expanded_bytes,
                        "Minecraft jar entry {name} exceeds the expanded size limit"
                    );
                    expanded_bytes += size;
                    drop(entry);
                    let entry = archive.by_index(index)?;
                    out.start_file(name, options)?;
                    copy_jar_entry(entry, &mut out, size, &mut buffer, cancelled)?;
                }
            }
        }
        let mut writer = out.finish()?;
        writer.flush()?;
    }
    check_merge_cancelled(cancelled)?;
    temporary.persist_noclobber(output)?;
    Ok(())
}

fn copy_jar_entry(
    mut entry: impl Read,
    mut destination: impl Write,
    expected_size: u64,
    buffer: &mut [u8],
    cancelled: &AtomicBool,
) -> Result<()> {
    let mut remaining = expected_size;
    loop {
        check_merge_cancelled(cancelled)?;
        let count = entry.read(buffer)?;
        if count == 0 {
            break;
        }
        ensure!(
            count as u64 <= remaining,
            "Minecraft jar entry exceeds its declared size"
        );
        remaining -= count as u64;
        destination.write_all(&buffer[..count])?;
    }
    ensure!(
        remaining == 0,
        "Minecraft jar entry is shorter than its declared size"
    );
    Ok(())
}

fn check_merge_cancelled(cancelled: &AtomicBool) -> Result<()> {
    ensure!(!cancelled.load(Ordering::Relaxed), "Launch cancelled");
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
        write_jar(
            &base,
            &[
                ("Override.class", "base"),
                ("META-INF/example.SF", "base signature"),
                ("nested/META-INF.marker", "filtered substring"),
                ("meta-inf/lowercase.txt", "not filtered"),
                ("game.txt", "base only"),
            ],
        )?;
        write_jar(
            &older,
            &[("Override.class", "older"), ("older.txt", "older only")],
        )?;
        write_jar(
            &latest,
            &[
                ("Override.class", "latest"),
                ("META-INF/example.SF", "mod signature"),
                ("latest.txt", "latest only"),
            ],
        )?;
        let merged = root.path().join("merged.jar");
        merge_local_jar_mods(&base, &merged, &[older, latest], &AtomicBool::new(false))?;
        let mut result = ZipArchive::new(File::open(merged)?)?;
        let mut value = String::new();
        result
            .by_name("Override.class")?
            .read_to_string(&mut value)?;
        assert_eq!(value, "latest");
        assert_eq!(
            result.file_names().collect::<zip::result::ZipResult<Vec<_>>>()?,
            [
                "Override.class",
                "META-INF/example.SF",
                "latest.txt",
                "older.txt",
                "meta-inf/lowercase.txt",
                "game.txt",
            ]
        );
        value.clear();
        result
            .by_name("META-INF/example.SF")?
            .read_to_string(&mut value)?;
        assert_eq!(value, "mod signature");
        Ok(())
    }

    #[test]
    fn rejects_large_declarations_and_corrupt_jar_data_before_publication() -> Result<()> {
        let root = tempfile::tempdir()?;
        let base = root.path().join("base.jar");
        let merged = root.path().join("merged.jar");
        let cancelled = AtomicBool::new(false);
        write_jar(&base, &[("Test.class", "fixture data")])?;
        let mut archive = ZipArchive::new(File::open(&base)?)?;
        let central = archive.central_directory_start() as usize;
        let data = usize::try_from(archive.by_index(0)?.data_start().context("Missing ZIP data offset")?)?;
        drop(archive);
        let bytes = fs::read(&base)?;
        let mut large = bytes.clone();
        large[central + 24..central + 28]
            .copy_from_slice(&((MAX_ENTRY_BYTES + 1) as u32).to_le_bytes());
        fs::write(&base, large)?;
        let error = merge_local_jar_mods(&base, &merged, &[], &cancelled).unwrap_err();
        assert!(error.to_string().contains("expanded size limit"));
        assert!(!merged.exists());

        let mut bad_crc = bytes;
        bad_crc[data] ^= 1;
        fs::write(&base, bad_crc)?;
        assert!(merge_local_jar_mods(&base, &merged, &[], &cancelled).is_err());
        assert!(!merged.exists());

        write_jar(&base, &[("Test.class", "restored data")])?;
        fs::write(&merged, b"previous output")?;
        assert!(merge_local_jar_mods(&base, &merged, &[], &cancelled).is_err());
        assert_eq!(fs::read(&merged)?, b"previous output");
        assert_eq!(fs::read_dir(root.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn enforces_actual_entry_sizes_and_observes_cancellation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let base = root.path().join("base.jar");
        let merged = root.path().join("merged.jar");
        write_jar(&base, &[("Test.class", "fixture data")])?;
        assert!(merge_local_jar_mods(&base, &merged, &[], &AtomicBool::new(true)).is_err());
        assert_eq!(fs::read_dir(root.path())?.count(), 1);
        let mut destination = Vec::new();
        let cancelled = AtomicBool::new(false);
        assert!(
            copy_jar_entry(
                &b"oversize"[..],
                &mut destination,
                4,
                &mut [0; 16],
                &cancelled
            )
            .is_err()
        );
        assert!(destination.is_empty());
        assert!(
            copy_jar_entry(&b"short"[..], &mut destination, 6, &mut [0; 16], &cancelled).is_err()
        );
        Ok(())
    }

    fn write_jar(path: &Path, entries: &[(&str, &str)]) -> Result<()> {
        let mut jar = ZipWriter::new(File::create(path)?);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, content) in entries {
            jar.start_file(*name, options)?;
            jar.write_all(content.as_bytes())?;
        }
        jar.finish()?;
        Ok(())
    }

    #[test]
    fn replace_minecraft_jar_resolves_as_main_jar_alongside_additive_mods() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_path_buf())?;
        let inst = store.create("JarTest", "", "1.20.1", "default")?;
        let scratch = tempfile::tempdir()?;
        let base_override = scratch.path().join("custom-client.jar");
        let addon = scratch.path().join("addon.jar");
        write_jar(&base_override, &[("Main.class", "main")])?;
        write_jar(&addon, &[("Addon.class", "addon")])?;

        replace_minecraft_jar(&inst.path, &base_override)?;
        add_jar_mod(&inst.path, &addon)?;

        let profile: serde_json::Value =
            serde_json::from_reader(File::open(inst.path.join("mmc-pack.json"))?)?;
        let local_uids: Vec<String> = profile["components"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["uid"].as_str().map(ToOwned::to_owned))
            .filter(|uid| is_local_jar_mod(uid))
            .collect();
        let resolved = resolve_jar_mods(&inst.path, &local_uids)?;
        let target = inst.path.join("libraries/customjar-1.jar");
        assert_eq!(resolved.main_jar.as_ref(), Some(&target));
        assert_eq!(resolved.jar_mods.len(), 1);
        let config = inst.path.join("patches/customjar.json");
        let mut patch: Value = serde_json::from_reader(File::open(&config)?)?;
        assert_eq!(patch["name"], "custom-client (custom jar)");
        assert_eq!(patch["mainJar"]["name"], "custom:customjar:1");
        patch["mainJar"].as_object_mut().unwrap().remove("MMC-filename");
        fs::write(&config, serde_json::to_vec(&patch)?)?;
        assert_eq!(resolve_jar_mods(&inst.path, &local_uids)?.main_jar, Some(target.clone()));
        replace_minecraft_jar(&inst.path, &addon)?;
        assert_eq!(fs::read(&target)?, fs::read(&addon)?);
        let components = crate::instances::components::load_instance_components(&inst)?;
        assert_eq!(components.iter().filter(|c| c.uid == CUSTOM_JAR).count(), 1);
        let index = components.iter().position(|c| c.uid == CUSTOM_JAR).unwrap();
        store.remove_component(&inst, index)?;
        assert!(!target.exists() && !config.exists());
        assert!(resolved.jar_mods[0].is_file());
        Ok(())
    }

    #[test]
    fn invalid_profile_leaves_no_orphan_jar_or_patch() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_path_buf())?;
        let instance = store.create("JarTest", "", "1.20.1", "default")?;
        let source = root.path().join("client.jar");
        write_jar(&source, &[("Main.class", "main")])?;
        fs::write(instance.path.join(PACK), br#"{"components":null}"#)?;

        assert!(add_jar_mod(&instance.path, &source).is_err());
        assert!(replace_minecraft_jar(&instance.path, &source).is_err());
        for folder in ["jarmods", "patches"] {
            let path = instance.path.join(folder);
            assert!(!path.exists() || fs::read_dir(path)?.count() == 0);
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn failed_profile_save_preserves_the_installed_main_jar() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;

        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_path_buf())?;
        let instance = store.create("JarTest", "", "1.20.1", "default")?;
        let original = root.path().join("original.jar");
        let replacement = root.path().join("replacement.jar");
        write_jar(&original, &[("Main.class", "original")])?;
        write_jar(&replacement, &[("Main.class", "replacement")])?;
        replace_minecraft_jar(&instance.path, &original)?;

        let profile_path = instance.path.join(PACK);
        let original_profile = fs::read(&profile_path)?;
        let profile: Value = serde_json::from_slice(&original_profile)?;
        let uid = profile["components"][1]["uid"].as_str().context("Missing JAR component")?;
        let lock = File::options().read(true).share_mode(1).open(&profile_path)?;
        assert!(replace_minecraft_jar(&instance.path, &replacement).is_err());
        drop(lock);

        assert_eq!(fs::read(profile_path)?, original_profile);
        let jar = resolve_jar_mods(&instance.path, &[uid.to_owned()])?
            .main_jar
            .context("Missing installed main JAR")?;
        assert_eq!(fs::read(jar)?, fs::read(original)?);
        for folder in ["libraries", "patches"] {
            assert_eq!(fs::read_dir(instance.path.join(folder))?.count(), 1);
        }
        Ok(())
    }
}
