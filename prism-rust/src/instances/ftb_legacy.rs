use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use zip::ZipArchive;

use crate::ftb_legacy::LegacyFtbPack;

use super::{
    Instance, PACK, Store, initialize_instance, is_loader_version, jarmods::add_jar_mod,
    safe_zip_path, validate_label,
};

const PACK_JSON_LIMIT: u64 = 16 * 1024 * 1024;

pub(crate) struct LegacyFtbInstallOptions<'a> {
    pub name: Option<&'a str>,
    pub group: &'a str,
    pub icon: &'a str,
    pub cancelled: Option<&'a AtomicBool>,
    pub on_progress: Option<&'a dyn Fn(usize, usize)>,
}

struct ArchiveEntry {
    index: usize,
    path: PathBuf,
    directory: bool,
}

struct PackContents {
    minecraft: Vec<ArchiveEntry>,
    jar_mods: Vec<ArchiveEntry>,
    has_jar_mods_directory: bool,
}

impl Store {
    pub(crate) fn install_legacy_ftb(
        &self,
        pack: &LegacyFtbPack,
        version: &str,
        archive: File,
        options: LegacyFtbInstallOptions<'_>,
    ) -> Result<Instance> {
        check_cancelled(options.cancelled)?;
        ensure!(
            !pack.broken && pack.versions.iter().any(|available| available == version),
            "The FTB Legacy pack has no release {version}"
        );
        let name = options.name.unwrap_or(&pack.name);
        validate_label("FTB Legacy pack name", name)?;
        validate_label("Minecraft version", &pack.minecraft)?;
        let icon = if matches!(options.icon, "" | "default") {
            "ftb_logo"
        } else {
            options.icon
        };
        let mut archive =
            ZipArchive::new(BufReader::new(archive)).context("Open FTB Legacy archive")?;
        let contents = inspect_archive(&mut archive, options.cancelled)?;
        if let Some(progress) = options.on_progress {
            progress(2, 4);
        }

        let stage = self.stage()?;
        initialize_instance(stage.path(), name, &pack.minecraft, icon, None)?;
        let game = stage.path().join("minecraft");
        for entry in &contents.minecraft {
            check_cancelled(options.cancelled)?;
            let destination = game.join(&entry.path);
            if entry.directory {
                fs::create_dir_all(destination)?;
            } else {
                fs::create_dir_all(
                    destination
                        .parent()
                        .context("FTB Legacy file has no destination folder")?,
                )?;
                extract_file(&mut archive, entry.index, &destination, options.cancelled)?;
            }
        }

        if let Some(progress) = options.on_progress {
            progress(3, 4);
        }
        check_cancelled(options.cancelled)?;
        let pack_json = game.join("pack.json");
        let forge = detect_forge(&pack_json, &pack.minecraft)?;
        ensure!(
            forge.is_some() || contents.has_jar_mods_directory,
            "No installation method found for this FTB Legacy archive"
        );
        if let Some(version) = forge {
            add_forge_component(stage.path(), &version)?;
            fs::remove_file(pack_json)?;
        }
        if !contents.jar_mods.is_empty() {
            let scratch = tempfile::tempdir_in(stage.path())?;
            for entry in &contents.jar_mods {
                check_cancelled(options.cancelled)?;
                let source = scratch.path().join(&entry.path);
                extract_file(&mut archive, entry.index, &source, options.cancelled)?;
                add_jar_mod(stage.path(), &source)?;
            }
        }
        check_cancelled(options.cancelled)?;
        let _lock = self.lock()?;
        check_cancelled(options.cancelled)?;
        let instance = self.commit(stage.path(), name, options.group)?;
        if let Some(progress) = options.on_progress {
            progress(4, 4);
        }
        Ok(instance)
    }
}

fn inspect_archive<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    cancelled: Option<&AtomicBool>,
) -> Result<PackContents> {
    const MAX_ENTRIES: usize = 25_000;
    const MAX_EXPANDED_BYTES: u64 = 4 * 1024 * 1024 * 1024;
    ensure!(
        archive.len() <= MAX_ENTRIES,
        "FTB Legacy archive exceeds maximum entry limit"
    );
    let mut contents = PackContents {
        minecraft: Vec::new(),
        jar_mods: Vec::new(),
        has_jar_mods_directory: false,
    };
    let mut paths = BTreeSet::new();
    let mut expanded_bytes = 0_u64;
    for index in 0..archive.len() {
        check_cancelled(cancelled)?;
        let item = archive.by_index_raw(index)?;
        let path = safe_zip_path(&item)?;
        let is_dir = item.is_dir();
        if !is_dir {
            expanded_bytes = expanded_bytes
                .checked_add(item.size())
                .filter(|&total| total <= MAX_EXPANDED_BYTES)
                .context("FTB Legacy archive exceeds expanded size limit")?;
        }
        let normalized = if cfg!(windows) {
            PathBuf::from(path.to_string_lossy().to_lowercase())
        } else {
            path.clone()
        };
        ensure!(
            paths.insert(normalized),
            "Duplicate FTB Legacy archive path {}",
            path.display()
        );
        if let Ok(path) = path.strip_prefix("minecraft") {
            if path.as_os_str().is_empty() {
                ensure!(
                    is_dir,
                    "The FTB Legacy minecraft archive root must be a directory"
                );
                continue;
            }
            contents.minecraft.push(ArchiveEntry {
                index,
                path: path.to_owned(),
                directory: is_dir,
            });
        } else if let Ok(path) = path.strip_prefix("instMods") {
            if path.as_os_str().is_empty() {
                ensure!(
                    is_dir,
                    "The FTB Legacy instMods archive root must be a directory"
                );
            }
            contents.has_jar_mods_directory = true;
            if !is_dir && path.components().count() == 1 {
                contents.jar_mods.push(ArchiveEntry {
                    index,
                    path: path.to_owned(),
                    directory: false,
                });
            }
        }
    }
    contents.jar_mods.sort_by_cached_key(|entry| {
        (
            entry.path.to_string_lossy().to_lowercase(),
            entry.path.clone(),
        )
    });
    Ok(contents)
}

fn extract_file<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    path: &Path,
    cancelled: Option<&AtomicBool>,
) -> Result<()> {
    let mut input = archive.by_index(index)?;
    let expected = input.size();
    let mut output = File::options().write(true).create_new(true).open(path)?;
    let mut size = 0_u64;
    let mut buffer = [0; 64 * 1024];
    loop {
        check_cancelled(cancelled)?;
        let count = input
            .read(&mut buffer)
            .context("Read FTB Legacy archive entry")?;
        if count == 0 {
            break;
        }
        size = size
            .checked_add(count as u64)
            .context("FTB Legacy archive entry size overflow")?;
        ensure!(
            size <= expected,
            "FTB Legacy archive entry exceeds its declared size"
        );
        output.write_all(&buffer[..count])?;
    }
    ensure!(size == expected, "FTB Legacy archive entry size mismatch");
    Ok(())
}

fn detect_forge(pack_json: &Path, minecraft: &str) -> Result<Option<String>> {
    let file = match File::open(pack_json) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut raw = Vec::new();
    file.take(PACK_JSON_LIMIT + 1).read_to_end(&mut raw)?;
    ensure!(
        raw.len() as u64 <= PACK_JSON_LIMIT,
        "FTB Legacy pack.json exceeds 16 MiB"
    );
    let profile: Value = match serde_json::from_slice(&raw) {
        Ok(profile) => profile,
        Err(_) => return Ok(None), // The instMods layout can still supply the install method.
    };
    let Some(coordinate) = profile["libraries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|library| library["name"].as_str())
        .find(|name| name.starts_with("net.minecraftforge:"))
    else {
        return Ok(None);
    };
    let version = coordinate
        .split(':')
        .nth(2)
        .context("Missing Forge version in FTB Legacy pack.json")?;
    let version = version.replace(minecraft, "").replace('-', "");
    ensure!(
        is_loader_version(&version),
        "Invalid Forge version in FTB Legacy pack.json"
    );
    Ok(Some(version))
}

fn add_forge_component(stage: &Path, version: &str) -> Result<()> {
    let path = stage.join(PACK);
    let mut profile: Value = serde_json::from_reader(File::open(&path)?)?;
    profile["components"]
        .as_array_mut()
        .context("Missing legacy instance component list")?
        .push(json!({"uid": "net.minecraftforge", "version": version}));
    fs::write(path, serde_json::to_vec_pretty(&profile)?)?;
    Ok(())
}

fn check_cancelled(cancelled: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "FTB Legacy installation cancelled"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ftb_legacy::LegacyFtbKind;
    use std::{
        cell::RefCell,
        io::{Cursor, Seek},
    };
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    #[test]
    fn imports_forge_and_jar_mods_in_legacy_layout() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let old_forge =
            br#"{"libraries":[{"name":"net.minecraftforge:forge:1.7.10-10.13.4.1614-1.7.10"}]}"#;
        let first_jar = zip(&[("changes/first.txt", b"first jar mod")])?;
        let last_jar = zip(&[("changes/last.txt", b"last jar mod")])?;
        let archive = archive(&[
            ("minecraft/pack.json", old_forge),
            ("minecraft/config/legacy.cfg", b"legacy game"),
            ("outside_config.txt", b"not part of Minecraft"),
            ("instMods/z-last.jar", &last_jar),
            ("instMods/A-first.jar", &first_jar),
            ("instMods/nested/not-selected.jar", &last_jar),
        ])?;
        let mut pack = pack();
        pack.kind = LegacyFtbKind::Private;
        pack.private_code = Some("synthetic-private-code".into());
        let progress = RefCell::new(Vec::new());
        let completed = |done, total| progress.borrow_mut().push((done, total));
        let installed = store.install_legacy_ftb(
            &pack,
            "1.0",
            archive,
            LegacyFtbInstallOptions {
                name: Some("My Legacy Instance"),
                group: "Fixtures",
                on_progress: Some(&completed),
                ..options()
            },
        )?;
        assert_eq!(installed.version, "1.7.10");
        assert_eq!(installed.name, "My Legacy Instance");
        assert_eq!(installed.group, "Fixtures");
        assert_eq!(installed.icon, "ftb_logo");
        assert_eq!(progress.into_inner(), [(2, 4), (3, 4), (4, 4)]);
        let game = installed.game_dir();
        assert_eq!(fs::read(game.join("config/legacy.cfg"))?, b"legacy game");
        assert!(!game.join("pack.json").exists());
        assert!(!game.join("outside_config.txt").exists());
        let config = fs::read_to_string(installed.path.join("instance.cfg"))?;
        assert!(!config.contains("ManagedPack"));
        assert!(!config.contains("synthetic-private-code"));
        let profile: Value = serde_json::from_reader(File::open(installed.path.join(PACK))?)?;
        let components = profile["components"].as_array().unwrap();
        assert_eq!(
            components[1],
            json!({"uid":"net.minecraftforge","version":"10.13.4.1614"})
        );
        assert_eq!(components[2]["cachedName"], "A-first (jar mod)");
        assert_eq!(components[3]["cachedName"], "z-last (jar mod)");
        assert_eq!(components.len(), 4);
        let uids = components[2..]
            .iter()
            .map(|entry| entry["uid"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        let paths = super::super::jarmods::jar_mod_paths(&installed.path, &uids)?;
        assert_eq!(fs::read(&paths[0])?, first_jar);
        assert_eq!(fs::read(&paths[1])?, last_jar);
        assert_eq!(Store::new(store.root)?.list()?[0].id, installed.id);
        Ok(())
    }

    #[test]
    fn installs_jar_only_pack_and_preserves_unrecognized_pack_json() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let legacy_jar = zip(&[("Legacy.class", b"fixture bytecode")])?;
        let archive = archive(&[
            ("minecraft/pack.json", b"unrecognized profile"),
            ("instMods/legacy.jar", &legacy_jar),
        ])?;
        let pack = pack();
        let installed = store.install_legacy_ftb(&pack, "1.1", archive, options())?;
        let profile: Value = serde_json::from_reader(File::open(installed.path.join(PACK))?)?;
        assert_eq!(profile["components"].as_array().unwrap().len(), 2);
        let uid = profile["components"][1]["uid"].as_str().unwrap().to_owned();
        let jars = super::super::jarmods::jar_mod_paths(&installed.path, &[uid])?;
        let vanilla = root.path().join("client.jar");
        fs::write(&vanilla, zip(&[("Legacy.class", b"base bytecode")])?)?;
        let merged = root.path().join("merged.jar");
        super::super::jarmods::merge_local_jar_mods(
            &vanilla,
            &merged,
            &jars,
            &AtomicBool::new(false),
        )?;
        let mut merged = ZipArchive::new(File::open(merged)?)?;
        let mut bytes = Vec::new();
        merged.by_name("Legacy.class")?.read_to_end(&mut bytes)?;
        assert_eq!(bytes, b"fixture bytecode");
        assert_eq!(
            fs::read(installed.game_dir().join("pack.json"))?,
            b"unrecognized profile"
        );
        Ok(())
    }

    #[test]
    fn bad_layout_paths_crc_cancellation_and_failed_publish_leave_no_instance() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let pack = pack();
        let uploaded =
            br#"{"libraries":[{"name":"net.minecraftforge:forge:1.7.10-10.13.4.1614"}]}"#;
        let good = [
            ("minecraft/pack.json", uploaded.as_slice()),
            (
                "minecraft/config/test.cfg",
                b"legacy config bytes".as_slice(),
            ),
        ];
        let no_method = store.install_legacy_ftb(
            &pack,
            "1.1",
            archive(&[("minecraft/options.txt", b"vanilla")])?,
            options(),
        );
        assert!(
            no_method
                .unwrap_err()
                .to_string()
                .contains("No installation method")
        );
        let bad_path = archive(&[("minecraft/../../escaped", b"must stay contained")])?;
        assert!(
            store
                .install_legacy_ftb(&pack, "1.1", bad_path, options())
                .is_err()
        );
        assert!(!root.path().join("escaped").exists());
        let bad_release = store.install_legacy_ftb(&pack, "missing", archive(&good)?, options());
        assert!(bad_release.unwrap_err().to_string().contains("no release"));

        let mut corrupted = zip(&good)?;
        let marker = b"legacy config bytes";
        let index = corrupted
            .windows(marker.len())
            .position(|bytes| bytes == marker)
            .unwrap();
        corrupted[index] ^= 1;
        let mut damaged = tempfile::tempfile()?;
        damaged.write_all(&corrupted)?;
        damaged.rewind()?;
        let invalid = store.install_legacy_ftb(&pack, "1.1", damaged, options());
        assert!(format!("{:#}", invalid.unwrap_err()).contains("checksum"));

        let cancelled = AtomicBool::new(false);
        let stop = |current, _| {
            if current == 3 {
                cancelled.store(true, Ordering::Relaxed);
            }
        };
        let aborted = store.install_legacy_ftb(
            &pack,
            "1.1",
            archive(&good)?,
            LegacyFtbInstallOptions {
                cancelled: Some(&cancelled),
                on_progress: Some(&stop),
                ..options()
            },
        );
        assert!(aborted.unwrap_err().to_string().contains("cancelled"));
        assert!(store.list()?.is_empty());
        assert_eq!(fs::read_dir(store.instances_dir())?.count(), 0);

        let groups = root.path().join(super::super::GROUPS);
        fs::write(&groups, "invalid group data")?;
        assert!(
            store
                .install_legacy_ftb(&pack, "1.1", archive(&good)?, options())
                .is_err()
        );
        assert!(
            fs::read_dir(store.instances_dir())?.all(|item| !item
                .unwrap()
                .file_type()
                .unwrap()
                .is_dir())
        );
        assert_eq!(fs::read_to_string(groups)?, "invalid group data");
        Ok(())
    }

    fn options() -> LegacyFtbInstallOptions<'static> {
        LegacyFtbInstallOptions {
            name: None,
            group: "",
            icon: "default",
            cancelled: None,
            on_progress: None,
        }
    }

    fn pack() -> LegacyFtbPack {
        LegacyFtbPack {
            name: "Legacy Fixture".into(),
            description: String::new(),
            author: String::new(),
            minecraft: "1.7.10".into(),
            logo: String::new(),
            directory: "LegacyFixture".into(),
            archive: "LegacyFixture.zip".into(),
            mods: Vec::new(),
            versions: vec!["1.1".into(), "1.0".into()],
            kind: LegacyFtbKind::Public,
            private_code: None,
            broken: false,
        }
    }

    fn archive(entries: &[(&str, &[u8])]) -> Result<File> {
        let mut file = tempfile::tempfile()?;
        file.write_all(&zip(entries)?)?;
        file.rewind()?;
        Ok(file)
    }

    fn zip(entries: &[(&str, &[u8])]) -> Result<Vec<u8>> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, bytes) in entries {
            writer.start_file(*name, options)?;
            writer.write_all(bytes)?;
        }
        Ok(writer.finish()?.into_inner())
    }
}
