use anyhow::{Context, Result, bail, ensure};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use tempfile::NamedTempFile;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

mod nbt;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldInfo {
    pub folder_name: String,
    pub path: PathBuf,
    pub level_name: String,
    pub game_mode: String,
    pub last_played: Option<u64>,
    pub seed: i64,
    pub hardcore: bool,
    pub cheats: bool,
    pub size_bytes: u64,
}

impl WorldInfo {
    /// Returns true when the world folder itself is a symbolic link or junction.
    pub fn is_symlink(&self) -> bool {
        fs::symlink_metadata(&self.path).is_ok_and(|meta| meta.file_type().is_symlink())
    }

    /// Returns the display name (`level_name` when non-empty, otherwise `folder_name`).
    pub fn display_name(&self) -> &str {
        if self.level_name.trim().is_empty() {
            &self.folder_name
        } else {
            &self.level_name
        }
    }

    pub fn formatted_last_played(&self) -> String {
        if let Some(millis) = self.last_played {
            let secs = (millis / 1000) as i64;
            // Simple date estimation or timestamp display
            if let Some(dt) = chrono_or_fallback(secs) {
                return dt;
            }
        }
        "Unknown".into()
    }

    pub fn formatted_size(&self) -> String {
        const KIB: f64 = 1024.0;
        const MIB: f64 = KIB * 1024.0;
        const GIB: f64 = MIB * 1024.0;
        let bytes = self.size_bytes as f64;
        if bytes >= GIB {
            format!("{:.2} GiB", bytes / GIB)
        } else if bytes >= MIB {
            format!("{:.2} MiB", bytes / MIB)
        } else if bytes >= KIB {
            format!("{:.2} KiB", bytes / KIB)
        } else {
            format!("{} B", self.size_bytes)
        }
    }
}

fn chrono_or_fallback(secs: i64) -> Option<String> {
    if secs < 0 {
        return None;
    }
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hours = rem / 3_600;
    let mins = (rem % 3_600) / 60;
    let (year, month, day) = civil_from_days(days);
    Some(format!("{year:04}-{month:02}-{day:02} {hours:02}:{mins:02}"))
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    // Howard Hinnant's proleptic Gregorian calendar algorithm from 1970-01-01.
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);
    (year, month as u32, day as u32)
}

/// Discovers all worlds inside an instance's saves directory
pub fn list_worlds(instance_dir: &Path) -> Vec<WorldInfo> {
    let target = if instance_dir.join(".minecraft").join("saves").is_dir() {
        instance_dir.join(".minecraft").join("saves")
    } else if instance_dir.join("minecraft").join("saves").is_dir() {
        instance_dir.join("minecraft").join("saves")
    } else if instance_dir.join("saves").is_dir() {
        instance_dir.join("saves")
    } else {
        instance_dir.join(".minecraft").join("saves")
    };

    list_worlds_in_saves(&target).unwrap_or_default()
}

const WORLD_CACHE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WorldFolderStamp {
    pub(crate) folder_name: String,
    pub(crate) level_dat_secs: u64,
    pub(crate) level_dat_nanos: u32,
    pub(crate) folder_secs: u64,
    pub(crate) folder_nanos: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CachedWorldRecord {
    pub(crate) stamp: WorldFolderStamp,
    pub(crate) info: WorldInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WorldsCacheSnapshot {
    version: u32,
    records: Vec<CachedWorldRecord>,
}

pub(crate) struct WorldScanOutcome {
    pub(crate) worlds: Vec<WorldInfo>,
    pub(crate) records: Vec<CachedWorldRecord>,
    pub(crate) parsed_count: usize,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) cached_count: usize,
}

fn world_time_parts(meta: &fs::Metadata) -> (u64, u32) {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()))
}

fn worlds_cache_file(cache_root: &Path, saves_dir: &Path) -> PathBuf {
    let mut hasher = Sha256::new();
    let canonical = saves_dir
        .canonicalize()
        .unwrap_or_else(|_| saves_dir.to_path_buf());
    hasher.update(canonical.to_string_lossy().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for b in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    cache_root.join("worlds").join(format!("{hex}.json"))
}

fn read_worlds_disk_cache(path: &Path) -> Option<WorldsCacheSnapshot> {
    let raw = fs::read_to_string(path).ok()?;
    let snap: WorldsCacheSnapshot = serde_json::from_str(&raw).ok()?;
    (snap.version == WORLD_CACHE_SCHEMA_VERSION).then_some(snap)
}

fn write_worlds_disk_cache(path: &Path, snap: &WorldsCacheSnapshot) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(snap) else {
        return;
    };
    if let Ok(mut tmp) = NamedTempFile::new_in(parent)
        && tmp.write_all(&bytes).is_ok()
    {
        let _ = tmp.persist(path);
    }
}

pub(crate) fn list_worlds_incremental(
    saves_dir: &Path,
    cache_root: Option<&Path>,
    previous: Option<&[CachedWorldRecord]>,
    force_full: bool,
) -> Result<WorldScanOutcome> {
    let entries = match fs::read_dir(saves_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(WorldScanOutcome {
                worlds: Vec::new(),
                records: Vec::new(),
                parsed_count: 0,
                cached_count: 0,
            });
        }
        Err(error) => {
            return Err(error).with_context(|| format!("Reading {}", saves_dir.display()));
        }
    };

    let disk_cache_path = cache_root.map(|root| worlds_cache_file(root, saves_dir));
    let disk_snapshot = if !force_full && previous.is_none() {
        disk_cache_path.as_deref().and_then(read_worlds_disk_cache)
    } else {
        None
    };
    let prev_slice: &[CachedWorldRecord] = if force_full {
        &[]
    } else {
        previous
            .or_else(|| disk_snapshot.as_ref().map(|s| s.records.as_slice()))
            .unwrap_or(&[])
    };
    let mut prev_map: HashMap<String, CachedWorldRecord> = prev_slice
        .iter()
        .map(|rec| (rec.stamp.folder_name.clone(), rec.clone()))
        .collect();

    let mut worlds = Vec::new();
    let mut records = Vec::new();
    let mut parsed_count = 0usize;
    let mut cached_count = 0usize;
    let mut dirty = false;

    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(folder_meta) = fs::metadata(&path) else {
            continue;
        };
        if !folder_meta.is_dir() {
            continue;
        }
        let level_dat = path.join("level.dat");
        let Ok(level_meta) = fs::metadata(&level_dat) else {
            continue;
        };
        if !level_meta.is_file() {
            continue;
        }

        let folder_name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let (level_dat_secs, level_dat_nanos) = world_time_parts(&level_meta);
        let (folder_secs, folder_nanos) = world_time_parts(&folder_meta);
        let stamp = WorldFolderStamp {
            folder_name: folder_name.clone(),
            level_dat_secs,
            level_dat_nanos,
            folder_secs,
            folder_nanos,
        };

        if let Some(mut rec) = prev_map.remove(&folder_name)
            && rec.stamp == stamp
        {
            rec.info.path = path;
            worlds.push(rec.info.clone());
            records.push(rec);
            cached_count += 1;
            continue;
        }

        dirty = true;
        parsed_count += 1;
        let info = if let Ok(parsed) = parse_world(&path) {
            parsed
        } else {
            WorldInfo {
                level_name: folder_name.clone(),
                folder_name,
                path: path.clone(),
                game_mode: "Unknown".into(),
                last_played: None,
                seed: 0,
                hardcore: false,
                cheats: false,
                size_bytes: directory_size(&path),
            }
        };
        worlds.push(info.clone());
        records.push(CachedWorldRecord { stamp, info });
    }

    if !prev_map.is_empty() {
        dirty = true;
    }

    worlds.sort_by_key(|a| std::cmp::Reverse(a.last_played));

    if (dirty || force_full)
        && let Some(cache_path) = disk_cache_path.as_deref()
    {
        write_worlds_disk_cache(
            cache_path,
            &WorldsCacheSnapshot {
                version: WORLD_CACHE_SCHEMA_VERSION,
                records: records.clone(),
            },
        );
    }

    Ok(WorldScanOutcome {
        worlds,
        records,
        parsed_count,
        cached_count,
    })
}

pub(crate) fn list_worlds_in_saves(saves_dir: &Path) -> Result<Vec<WorldInfo>> {
    list_worlds_incremental(saves_dir, None, None, false).map(|o| o.worlds)
}

/// Reads the typed world metadata inside the NBT Data compound in level.dat.
pub fn parse_world(world_dir: &Path) -> Result<WorldInfo> {
    let level_dat = world_dir.join("level.dat");
    let bytes = read_gzip_nbt(&level_dat).context("Failed to read level.dat")?;
    let folder_name = world_dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();

    let metadata = nbt::read_level_data(&bytes).context("Failed to parse level.dat NBT")?;
    drop(bytes);
    let level_name = metadata.name.unwrap_or_else(|| folder_name.clone());
    let seed = if metadata.seed == 0 {
        world_gen_settings_seed(world_dir).unwrap_or_default()
    } else {
        metadata.seed
    };
    let game_mode = match metadata.game_type {
        Some(0) => "Survival".into(),
        Some(1) => "Creative".into(),
        Some(2) => "Adventure".into(),
        Some(3) => "Spectator".into(),
        Some(value) => format!("Unknown ({value})"),
        None => "Undefined".into(),
    };

    Ok(WorldInfo {
        folder_name,
        path: world_dir.to_path_buf(),
        level_name,
        game_mode,
        last_played: metadata
            .last_played
            .and_then(|time| u64::try_from(time).ok()),
        seed,
        hardcore: metadata.hardcore,
        cheats: metadata.cheats,
        size_bytes: directory_size(world_dir),
    })
}

fn read_gzip_nbt(path: &Path) -> Result<Vec<u8>> {
    const MAX_DECOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
    const MAX_COMPRESSED_BYTES: u64 = MAX_DECOMPRESSED_BYTES + 1024 * 1024;
    let file = File::open(path)?;
    let mut decoder =
        GzDecoder::new(file.take(MAX_COMPRESSED_BYTES)).take(MAX_DECOMPRESSED_BYTES + 1);
    let mut bytes = Vec::new();
    decoder
        .read_to_end(&mut bytes)
        .context("Decompress Minecraft NBT metadata")?;
    ensure!(
        bytes.len() as u64 <= MAX_DECOMPRESSED_BYTES,
        "Decompressed NBT metadata exceeds {MAX_DECOMPRESSED_BYTES} bytes"
    );
    Ok(bytes)
}

fn world_gen_settings_seed(world_dir: &Path) -> Option<i64> {
    let data = world_dir.join("data");
    let minecraft = data.join("minecraft");
    let file = minecraft.join("world_gen_settings.dat");
    // A linked world can be open in the browser, but the optional sidecar is
    // a fixed file within that world. Do not follow additional links to it.
    if !fs::symlink_metadata(data).ok()?.is_dir()
        || !fs::symlink_metadata(minecraft).ok()?.is_dir()
        || !fs::symlink_metadata(&file).ok()?.is_file()
    {
        return None;
    }
    nbt::read_world_gen_seed(&read_gzip_nbt(&file).ok()?)
        .ok()
        .flatten()
}

/// Computes the total byte size of a directory
pub fn directory_size(path: &Path) -> u64 {
    let mut total = 0_u64;
    let mut pending = vec![path.to_path_buf()];
    while let Some(path) = pending.pop() {
        let Ok(entries) = fs::read_dir(path) else {
            continue;
        };
        for entry in entries.flatten() {
            // DirEntry metadata describes links themselves so linked subdirectories
            // cannot escape the world or introduce cycles.
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if !is_plain_entry(&metadata) {
                continue;
            }
            if metadata.is_file() {
                total = total.saturating_add(metadata.len());
            } else if metadata.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    total
}

fn is_plain_entry(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    !metadata.is_symlink()
}

fn open_regular_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !is_plain_entry(&meta) || !meta.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Expected a regular local file",
        ));
    }
    Ok(file)
}

/// Backs up a world directory to a zip archive in the instance's backups folder
pub fn backup_world(world_path: &Path, instance_dir: &Path) -> Result<PathBuf> {
    let root_meta = fs::symlink_metadata(world_path)?;
    ensure!(
        is_plain_entry(&root_meta) && root_meta.is_dir(),
        "World path is not a regular directory: {}",
        world_path.display()
    );
    let backups_dir = instance_dir.join("backups");
    fs::create_dir_all(&backups_dir)?;

    let world_name = world_path
        .file_name()
        .map(|name| name.to_string_lossy())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "world".into());
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();

    let temp = tempfile::NamedTempFile::new_in(&backups_dir)?;
    let mut zip = ZipWriter::new(temp);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    add_dir_to_zip(&mut zip, world_path, world_path, options)?;
    let mut temp = zip.finish()?;
    temp.as_file().sync_all()?;

    for suffix in 0..1000_u32 {
        let zip_filename = if suffix == 0 {
            format!("{world_name}-{timestamp}.zip")
        } else {
            format!("{world_name}-{timestamp}-{suffix}.zip")
        };
        let out_path = backups_dir.join(zip_filename);
        match temp.persist_noclobber(&out_path) {
            Ok(_) => return Ok(out_path),
            Err(err) if err.error.kind() == ErrorKind::AlreadyExists => temp = err.file,
            Err(err) => return Err(err.error.into()),
        }
    }
    bail!(
        "Could not allocate a unique backup filename in {}",
        backups_dir.display()
    );
}

fn add_dir_to_zip<W: Write + std::io::Seek>(
    zip: &mut ZipWriter<W>,
    base_dir: &Path,
    current_dir: &Path,
    options: SimpleFileOptions,
) -> Result<()> {
    for entry in fs::read_dir(current_dir)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if !is_plain_entry(&metadata) {
            continue;
        }
        let rel_path = path.strip_prefix(base_dir)?;
        let name = rel_path.to_string_lossy().replace('\\', "/");

        if metadata.is_file() {
            zip.start_file(name, options)?;
            let mut file = open_regular_file(&path)?;
            std::io::copy(&mut file, zip)?;
        } else if metadata.is_dir() {
            zip.add_directory(format!("{name}/"), options)?;
            add_dir_to_zip(zip, base_dir, &path, options)?;
        }
    }
    Ok(())
}

/// Duplicates a world directory to `<folder_name>_Copy` (or `<folder_name>_Copy_<n>` on collision)
pub fn duplicate_world(world_path: &Path) -> Result<PathBuf> {
    let root_meta = fs::symlink_metadata(world_path)?;
    ensure!(
        is_plain_entry(&root_meta) && root_meta.is_dir(),
        "World path is not a regular directory: {}",
        world_path.display()
    );
    let parent = world_path
        .parent()
        .context("World path has no parent directory")?;
    let folder_name = world_path
        .file_name()
        .map(|name| name.to_string_lossy())
        .filter(|name| !name.trim().is_empty())
        .context("World path has no folder name")?;

    let staging = tempfile::Builder::new()
        .prefix(".duplicate-world-")
        .tempdir_in(parent)?;
    copy_dir_contents(world_path, staging.path())?;

    for index in 1..=1000_u32 {
        let new_folder = if index == 1 {
            format!("{folder_name}_Copy")
        } else {
            format!("{folder_name}_Copy_{index}")
        };
        let dest = parent.join(new_folder);
        match fs::symlink_metadata(&dest) {
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Ok(_) => continue,
            Err(err) => return Err(err.into()),
        }
        match fs::rename(staging.path(), &dest) {
            Ok(()) => {
                let _ = staging.keep();
                return Ok(dest);
            }
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::AlreadyExists | ErrorKind::DirectoryNotEmpty
                ) =>
            {
                continue;
            }
            Err(err) => return Err(err.into()),
        }
    }
    bail!(
        "Could not allocate a unique destination folder for {}",
        world_path.display()
    );
}

/// Renames a world by rewriting `Data.LevelName` inside its gzipped `level.dat`.
pub fn rename_world(world_path: &Path, new_name: &str) -> Result<()> {
    let trimmed = new_name.trim();
    ensure!(!trimmed.is_empty(), "World name cannot be empty");
    let level_dat = world_path.join("level.dat");
    let raw = read_gzip_nbt(&level_dat).context("Read level.dat for rename")?;
    let updated = nbt::rewrite_level_name(&raw, trimmed)?;
    let mut temp = NamedTempFile::new_in(world_path).context("Create temporary level.dat")?;
    {
        let mut encoder = GzEncoder::new(&mut temp, Compression::default());
        encoder.write_all(&updated)?;
        encoder.finish()?;
    }
    temp.as_file().sync_all()?;
    temp.persist(&level_dat)
        .map_err(|err| err.error)
        .context("Replace level.dat")?;
    Ok(())
}

/// Copies a world into a new uniquely named sibling folder and updates its `LevelName`.
pub fn copy_world_with_name(world_path: &Path, new_name: &str) -> Result<PathBuf> {
    let trimmed = new_name.trim();
    ensure!(!trimmed.is_empty(), "World name cannot be empty");
    let root_meta = fs::symlink_metadata(world_path)?;
    ensure!(
        is_plain_entry(&root_meta) && root_meta.is_dir(),
        "World path is not a regular directory: {}",
        world_path.display()
    );
    let parent = world_path
        .parent()
        .context("World path has no parent directory")?;
    let base_folder = sanitize_world_folder_name(trimmed);
    let staging = tempfile::Builder::new()
        .prefix(".copy-world-")
        .tempdir_in(parent)?;
    copy_dir_contents(world_path, staging.path())?;
    let dest = allocate_world_dir(parent, &base_folder, staging)?;
    if dest.join("level.dat").is_file() {
        let _ = rename_world(&dest, trimmed);
    }
    Ok(dest)
}

/// Extracts a zipped Minecraft world into `saves_dir`, finding the shallowest directory containing `level.dat`.
pub fn install_world_zip(saves_dir: &Path, zip_path: &Path) -> Result<PathBuf> {
    const MAX_WORLD_ZIP_BYTES: u64 = 1024 * 1024 * 1024;
    fs::create_dir_all(saves_dir).context("Create saves directory")?;
    let file = File::open(zip_path).with_context(|| format!("Open {}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file).context("Read world zip archive")?;

    let mut level_prefix: Option<(usize, String)> = None;
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let rel = safe_zip_entry_path(entry.name())?;
        let components: Vec<String> = rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect();
        if components.first().is_some_and(|c| c == "__MACOSX") {
            continue;
        }
        if components.last().is_some_and(|c| c == "level.dat") {
            let depth = components.len();
            let prefix = if depth <= 1 {
                String::new()
            } else {
                format!("{}/", components[..depth - 1].join("/"))
            };
            if level_prefix
                .as_ref()
                .is_none_or(|(best_depth, _)| depth < *best_depth)
            {
                level_prefix = Some((depth, prefix));
            }
        }
    }

    let (_, prefix) = level_prefix.context("Selected archive does not contain a Minecraft world (level.dat)")?;
    let fallback_stem = zip_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Imported World");
    let desired_folder = prefix
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_stem);
    let folder_base = sanitize_world_folder_name(desired_folder);

    let staging = tempfile::Builder::new()
        .prefix(".import-world-")
        .tempdir_in(saves_dir)?;
    let mut total_written: u64 = 0;
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        if entry.is_symlink() {
            continue;
        }
        let rel = safe_zip_entry_path(entry.name())?;
        let norm = rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        let Some(subpath) = norm.strip_prefix(&prefix) else {
            continue;
        };
        if subpath.is_empty() {
            continue;
        }
        let target = staging.path().join(subpath);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let remaining = MAX_WORLD_ZIP_BYTES.saturating_sub(total_written);
        let mut out = File::create(&target)?;
        let copied = io::copy(&mut entry.take(remaining + 1), &mut out)?;
        ensure!(copied <= remaining, "World archive exceeds 1 GiB uncompressed limit");
        total_written += copied;
    }

    allocate_world_dir(saves_dir, &folder_base, staging)
}

/// Sends a world directory to Trash when supported, falling back to direct removal.
pub fn delete_world(world_path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(world_path)?;
    ensure!(meta.is_dir(), "World path is not a directory");
    if trash::delete(world_path).is_err() {
        fs::remove_dir_all(world_path)
            .with_context(|| format!("Delete world folder {}", world_path.display()))?;
    }
    Ok(())
}

/// Removes `icon.png` inside a world directory if present. Returns `true` if removed.
pub fn reset_world_icon(world_path: &Path) -> Result<bool> {
    let icon = world_path.join("icon.png");
    match fs::symlink_metadata(&icon) {
        Ok(meta) if meta.is_file() => {
            fs::remove_file(&icon).with_context(|| format!("Remove {}", icon.display()))?;
            Ok(true)
        }
        Ok(_) => Ok(false),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

fn sanitize_world_folder_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '.' || c == ' ');
    if trimmed.is_empty() {
        "World".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn safe_zip_entry_path(raw: &str) -> Result<PathBuf> {
    let mut clean = PathBuf::new();
    for component in Path::new(&raw.replace('\\', "/")).components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("Archive entry contains unsafe path: {raw}");
            }
        }
    }
    Ok(clean)
}

fn allocate_world_dir(
    parent: &Path,
    base_name: &str,
    staging: tempfile::TempDir,
) -> Result<PathBuf> {
    for index in 0..=1000_u32 {
        let candidate = if index == 0 {
            base_name.to_owned()
        } else {
            format!("{base_name}_{index}")
        };
        let dest = parent.join(candidate);
        match fs::symlink_metadata(&dest) {
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Ok(_) => continue,
            Err(err) => return Err(err.into()),
        }
        match fs::rename(staging.path(), &dest) {
            Ok(()) => {
                let _ = staging.keep();
                return Ok(dest);
            }
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::AlreadyExists | ErrorKind::DirectoryNotEmpty
                ) =>
            {
                continue;
            }
            Err(err) => return Err(err.into()),
        }
    }
    bail!(
        "Could not allocate a unique destination folder for {}",
        base_name
    );
}

fn copy_dir_contents(src: &Path, dst: &Path) -> Result<()> {
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        if !is_plain_entry(&metadata) {
            continue;
        }
        let target = dst.join(entry.file_name());
        if metadata.is_dir() {
            fs::create_dir(&target)?;
            copy_dir_contents(&path, &target)?;
        } else if metadata.is_file() {
            let mut input = open_regular_file(&path)?;
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)?;
            std::io::copy(&mut input, &mut output)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};

    fn named_tag(buffer: &mut Vec<u8>, tag: u8, name: &str, payload: &[u8]) {
        buffer.push(tag);
        buffer.extend_from_slice(&(name.len() as u16).to_be_bytes());
        buffer.extend_from_slice(name.as_bytes());
        buffer.extend_from_slice(payload);
    }

    fn string_tag(buffer: &mut Vec<u8>, name: &str, value: &str) {
        let mut payload = (value.len() as u16).to_be_bytes().to_vec();
        payload.extend_from_slice(value.as_bytes());
        named_tag(buffer, 8, name, &payload);
    }

    fn write_level_dat(directory: &Path, bytes: &[u8]) -> Result<()> {
        write_gzip_nbt(&directory.join("level.dat"), bytes)
    }

    fn write_gzip_nbt(path: &Path, bytes: &[u8]) -> Result<()> {
        let mut encoder = GzEncoder::new(File::create(path)?, Compression::fast());
        encoder.write_all(bytes)?;
        encoder.finish()?;
        Ok(())
    }

    fn root_with_data(mut data: Vec<u8>) -> Vec<u8> {
        data.push(0);
        let mut root = vec![10, 0, 0];
        named_tag(&mut root, 10, "Data", &data);
        root.push(0);
        root
    }

    #[test]
    fn scans_only_the_supplied_saves_directory() -> Result<()> {
        let root = tempfile::tempdir()?;
        let saves = root.path().join("saves");
        let target = saves.join("Selected world");
        let other = root
            .path()
            .join(".minecraft")
            .join("saves")
            .join("Other world");
        for path in [&target, &other] {
            fs::create_dir_all(path)?;
            fs::write(path.join("level.dat"), b"Unreadable world metadata")?;
        }

        let worlds = list_worlds_in_saves(&saves)?;
        assert_eq!(worlds.len(), 1);
        assert_eq!(worlds[0].path, target);
        assert_eq!(worlds[0].folder_name, "Selected world");
        assert_eq!(worlds[0].level_name, "Selected world");
        assert_eq!(worlds[0].game_mode, "Unknown");
        assert!(worlds[0].last_played.is_none());
        assert!(list_worlds_in_saves(&root.path().join("missing"))?.is_empty());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn directory_size_skips_symlink_cycles_and_counts_local_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let nested = root.path().join("region");
        fs::create_dir(&nested)?;
        fs::write(nested.join("file"), b"data")?;
        std::os::unix::fs::symlink(root.path(), nested.join("link"))?;

        assert_eq!(directory_size(root.path()), 4);
        Ok(())
    }

    #[test]
    fn reads_only_direct_data_fields_from_the_world_file() -> Result<()> {
        let root = tempfile::tempdir()?;
        let world_dir = root.path().join("Säves 世界");
        fs::create_dir(&world_dir)?;
        let last_played = 1_755_305_109_123_i64;
        let mut nested = vec![];
        string_tag(&mut nested, "LevelName", "Misleading nested name");
        named_tag(&mut nested, 4, "LastPlayed", &42_i64.to_be_bytes());
        named_tag(&mut nested, 3, "GameType", &3_i32.to_be_bytes());
        nested.push(0);

        let mut data = vec![];
        let mut list = vec![10, 0, 0, 0, 1];
        list.extend_from_slice(&nested);
        named_tag(&mut data, 9, "Players", &list);
        named_tag(&mut data, 10, "Player", &nested);
        named_tag(&mut data, 11, "Position", &[0, 0, 0, 1, 0, 0, 0, 2]);
        named_tag(
            &mut data,
            12,
            "Seeds",
            &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 9],
        );
        string_tag(&mut data, "LevelName", "München 世界");
        string_tag(&mut data, "LevelName", "Duplicate name");
        named_tag(&mut data, 4, "LastPlayed", &last_played.to_be_bytes());
        named_tag(&mut data, 3, "GameType", &1_i32.to_be_bytes());
        named_tag(&mut data, 1, "hardcore", &[1]);
        named_tag(&mut data, 1, "allowCommands", &[1]);
        let mut root_nbt = vec![10, 0, 0];
        string_tag(&mut root_nbt, "LevelName", "Ignore a name at the root");
        data.push(0);
        named_tag(&mut root_nbt, 10, "Data", &data);
        root_nbt.push(0);
        write_level_dat(&world_dir, &root_nbt)?;

        let world = parse_world(&world_dir)?;
        assert_eq!(world.folder_name, "Säves 世界");
        assert_eq!(world.level_name, "München 世界");
        assert_eq!(world.game_mode, "Creative");
        assert_eq!(world.last_played, Some(last_played as u64));
        assert!(world.hardcore && world.cheats);
        let scans = list_worlds_in_saves(root.path())?;
        assert_eq!(scans[0].level_name, world.level_name);
        assert_eq!(scans[0].last_played, world.last_played);
        Ok(())
    }

    #[test]
    fn missing_or_wrongly_typed_optional_tags_keep_fallbacks() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut data = vec![];
        named_tag(&mut data, 1, "LevelName", &[1]);
        string_tag(&mut data, "GameType", "1");
        named_tag(&mut data, 4, "LastPlayed", &(-1_i64).to_be_bytes());
        named_tag(&mut data, 3, "hardcore", &1_i32.to_be_bytes());
        write_level_dat(root.path(), &root_with_data(data))?;

        let world = parse_world(root.path())?;
        assert_eq!(world.level_name, world.folder_name);
        assert_eq!(world.game_mode, "Undefined");
        assert_eq!(world.last_played, None);
        assert!(!world.hardcore && !world.cheats);

        let mut data = vec![];
        string_tag(&mut data, "LevelName", "");
        named_tag(&mut data, 3, "GameType", &(-17_i32).to_be_bytes());
        write_level_dat(root.path(), &root_with_data(data))?;
        let world = parse_world(root.path())?;
        assert_eq!(world.level_name, "");
        assert_eq!(world.game_mode, "Unknown (-17)");
        Ok(())
    }

    #[test]
    fn reads_the_first_typed_seed_at_the_supported_nbt_paths() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut generation = Vec::new();
        named_tag(&mut generation, 4, "seed", &i64::MIN.to_be_bytes());
        named_tag(&mut generation, 4, "seed", &27_i64.to_be_bytes());
        generation.push(0);
        let mut level = Vec::new();
        named_tag(&mut level, 10, "WorldGenSettings", &generation);
        named_tag(&mut level, 4, "RandomSeed", &(-17_i64).to_be_bytes());
        write_level_dat(root.path(), &root_with_data(level))?;
        assert_eq!(parse_world(root.path())?.seed, i64::MIN);

        let mut misleading = Vec::new();
        named_tag(&mut misleading, 10, "SomeFeature", &generation);
        named_tag(&mut misleading, 3, "seed", &57_i32.to_be_bytes());
        misleading.push(0);
        let mut level = Vec::new();
        named_tag(&mut level, 10, "WorldGenSettings", &misleading);
        named_tag(&mut level, 4, "RandomSeed", &(-17_i64).to_be_bytes());
        write_level_dat(root.path(), &root_with_data(level))?;
        assert_eq!(parse_world(root.path())?.seed, -17);
        Ok(())
    }

    #[test]
    fn falls_back_to_the_fixed_world_gen_settings_file_for_zero_seed() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut generation = Vec::new();
        named_tag(&mut generation, 4, "seed", &0_i64.to_be_bytes());
        generation.push(0);
        let mut level = Vec::new();
        named_tag(&mut level, 10, "WorldGenSettings", &generation);
        named_tag(&mut level, 4, "RandomSeed", &23_i64.to_be_bytes());
        write_level_dat(root.path(), &root_with_data(level))?;
        assert_eq!(parse_world(root.path())?.seed, 0);

        let directory = root.path().join("data/minecraft");
        fs::create_dir_all(&directory)?;
        let settings = directory.join("world_gen_settings.dat");
        let mut file_data = Vec::new();
        named_tag(&mut file_data, 4, "seed", &(-42_i64).to_be_bytes());
        file_data.push(0);
        let mut document = vec![10, 0, 0];
        named_tag(&mut document, 10, "data", &file_data);
        document.push(0);
        write_gzip_nbt(&settings, &document)?;
        assert_eq!(parse_world(root.path())?.seed, -42);

        fs::write(&settings, b"malformed optional metadata")?;
        assert_eq!(parse_world(root.path())?.seed, 0);
        Ok(())
    }

    #[test]
    fn rejects_malformed_and_overdeep_level_dat() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut wrong_data_type = vec![10, 0, 0];
        named_tag(&mut wrong_data_type, 1, "Data", &[0]);
        wrong_data_type.push(0);
        let mut array = vec![];
        named_tag(&mut array, 12, "Broken", &i32::MAX.to_be_bytes());
        let mut overdeep = vec![10, 0, 0];
        for _ in 0..1025 {
            overdeep.extend_from_slice(&[10, 0, 0]);
        }
        overdeep.extend_from_slice(&[0; 1026]);
        let mut truncated = root_with_data(vec![]);
        truncated.pop();
        for bytes in [
            vec![10, 0, 0, 0],
            vec![10, 0, 1, b'x', 0],
            wrong_data_type,
            root_with_data(array),
            overdeep,
            truncated,
        ] {
            write_level_dat(root.path(), &bytes)?;
            assert!(parse_world(root.path()).is_err());
        }

        write_level_dat(root.path(), &root_with_data(vec![]))?;
        let file = root.path().join("level.dat");
        let mut gzip = fs::read(&file)?;
        gzip.truncate(gzip.len() - 4);
        fs::write(file, gzip)?;
        assert!(parse_world(root.path()).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "requires the pinned upstream source export alongside prism-rust"]
    fn pinned_worldsaveparse_fixtures_are_empty_level_dat_placeholders() -> Result<()> {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../PrismLauncher/tests/testdata/WorldSaveParse");
        let target = tempfile::tempdir()?;
        for (zip, entry) in [
            ("minecraft_save_1.zip", "world_1/level.dat"),
            ("minecraft_save_2.zip", "saves/world_2/level.dat"),
        ] {
            let mut archive = zip::ZipArchive::new(File::open(fixtures.join(zip))?)?;
            let mut level_dat = archive.by_name(entry)?;
            assert_eq!(level_dat.size(), 0);
            std::io::copy(
                &mut level_dat,
                &mut File::create(target.path().join("level.dat"))?,
            )?;
            assert!(parse_world(target.path()).is_err());
        }
        for folder in ["minecraft_save_3/world_3", "minecraft_save_4/saves/world_4"] {
            let world = fixtures.join(folder);
            assert_eq!(fs::metadata(world.join("level.dat"))?.len(), 0);
            assert!(parse_world(&world).is_err());
            assert_eq!(list_worlds_in_saves(world.parent().unwrap())?.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn chrono_or_fallback_handles_calendar_months_leap_days_and_dec_31() {
        assert_eq!(chrono_or_fallback(0).as_deref(), Some("1970-01-01 00:00"));
        assert_eq!(
            chrono_or_fallback(1_709_251_140).as_deref(),
            Some("2024-02-29 23:59")
        );
        assert_eq!(
            chrono_or_fallback(1_735_689_540).as_deref(),
            Some("2024-12-31 23:59")
        );
        assert_eq!(
            chrono_or_fallback(1_767_225_540).as_deref(),
            Some("2025-12-31 23:59")
        );
        assert_eq!(chrono_or_fallback(-1), None);
    }

    #[cfg(any(unix, windows))]
    fn create_dir_link(target: &Path, link: &Path) -> Result<()> {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link)?;
        }
        #[cfg(windows)]
        {
            let out = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()?;
            ensure!(out.status.success(), "mklink /J failed: {:?}", out);
        }
        Ok(())
    }

    #[test]
    fn backup_world_is_collision_safe_and_skips_links() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let instance_dir = dir.path().join("instance");
        let world_dir = instance_dir.join("saves").join("TestWorld");
        let region_dir = world_dir.join("region");
        fs::create_dir_all(&region_dir)?;
        fs::write(world_dir.join("level.dat"), b"world-data")?;
        fs::write(region_dir.join("r.0.0.mca"), b"region-data")?;

        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside)?;
        fs::write(outside.join("secret.txt"), b"outside-secret")?;
        create_dir_link(&outside, &world_dir.join("linked_outside"))?;

        let first = backup_world(&world_dir, &instance_dir)?;
        let second = backup_world(&world_dir, &instance_dir)?;
        assert_ne!(first, second, "back-to-back backups must not overwrite");
        assert!(first.is_file() && second.is_file());

        let archive = zip::ZipArchive::new(File::open(&first)?)?;
        let names: Vec<_> = archive.file_names().collect();
        assert!(names.contains(&"level.dat"), "{names:?}");
        assert!(names.contains(&"region/r.0.0.mca"), "{names:?}");
        assert!(
            !names.iter().any(|name| name.contains("linked_outside") || name.contains("secret.txt")),
            "symlinks/junctions must not be archived: {names:?}"
        );
        Ok(())
    }

    #[test]
    fn duplicate_world_avoids_overwriting_existing_copy_and_skips_links() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let saves = dir.path().join("saves");
        let world = saves.join("MyWorld");
        fs::create_dir_all(&world)?;
        fs::write(world.join("level.dat"), b"v1")?;

        let outside = dir.path().join("outside");
        fs::create_dir_all(&outside)?;
        fs::write(outside.join("secret.txt"), b"outside-secret")?;
        create_dir_link(&outside, &world.join("linked_outside"))?;

        let copy1 = duplicate_world(&world)?;
        assert_eq!(copy1, saves.join("MyWorld_Copy"));
        assert!(!copy1.join("linked_outside").exists(), "link must not be copied");
        fs::write(copy1.join("marker.txt"), b"keep-me")?;

        fs::write(world.join("level.dat"), b"v2")?;
        let copy2 = duplicate_world(&world)?;
        assert_ne!(copy2, copy1, "duplicate_world must not overwrite existing _Copy");
        assert!(copy1.join("marker.txt").is_file());
        assert_eq!(fs::read(copy1.join("level.dat"))?, b"v1");
        assert_eq!(fs::read(copy2.join("level.dat"))?, b"v2");
        Ok(())
    }

    #[test]
    fn rename_world_updates_level_name_preserving_other_nbt_tags() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let world = dir.path().join("saves").join("Alpha");
        fs::create_dir_all(&world)?;

        let mut data = Vec::new();
        string_tag(&mut data, "LevelName", "Old Title");
        named_tag(&mut data, 3, "GameType", &1_i32.to_be_bytes());
        named_tag(&mut data, 4, "RandomSeed", &987654321_i64.to_be_bytes());
        named_tag(&mut data, 1, "hardcore", &[1]);
        write_level_dat(&world, &root_with_data(data))?;

        rename_world(&world, "Renamed World")?;
        let parsed = parse_world(&world)?;
        assert_eq!(parsed.level_name, "Renamed World");
        assert_eq!(parsed.game_mode, "Creative");
        assert_eq!(parsed.seed, 987654321);
        assert!(parsed.hardcore);
        Ok(())
    }

    #[test]
    fn copy_world_with_name_and_install_world_zip_work() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let saves = dir.path().join("saves");
        let world = saves.join("Origin");
        fs::create_dir_all(&world)?;
        let mut data = Vec::new();
        string_tag(&mut data, "LevelName", "Origin Name");
        named_tag(&mut data, 4, "RandomSeed", &42_i64.to_be_bytes());
        write_level_dat(&world, &root_with_data(data))?;
        fs::write(world.join("icon.png"), b"png")?;

        let copy = copy_world_with_name(&world, "New Copy")?;
        let copy_info = parse_world(&copy)?;
        assert_eq!(copy_info.level_name, "New Copy");
        assert_eq!(copy_info.seed, 42);
        assert!(reset_world_icon(&copy)?);
        assert!(!reset_world_icon(&copy)?);

        // Create zipped nested world (`wrapper/PackedWorld/level.dat`)
        let zip_path = dir.path().join("world.zip");
        {
            let mut zw = ZipWriter::new(File::create(&zip_path)?);
            let opts = SimpleFileOptions::default();
            zw.start_file("wrapper/PackedWorld/level.dat", opts)?;
            let level_bytes = fs::read(world.join("level.dat"))?;
            zw.write_all(&level_bytes)?;
            zw.finish()?;
        }
        let installed = install_world_zip(&saves, &zip_path)?;
        assert_eq!(installed.file_name().and_then(|s| s.to_str()), Some("PackedWorld"));
        let mut parsed_installed = parse_world(&installed)?;
        assert_eq!(parsed_installed.seed, 42);
        parsed_installed.size_bytes = 9_762_242;
        assert_eq!(parsed_installed.formatted_size(), "9.31 MiB");
        Ok(())
    }

    #[test]
    fn list_worlds_incremental_skips_re_parsing_unchanged_world_folders() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let saves = dir.path().join("saves");
        let cache = dir.path().join("cache");
        for (folder, title) in [("WorldOne", "World One"), ("WorldTwo", "World Two")] {
            let world = saves.join(folder);
            fs::create_dir_all(&world)?;
            let mut data = Vec::new();
            string_tag(&mut data, "LevelName", title);
            write_level_dat(&world, &root_with_data(data))?;
        }

        let first = list_worlds_incremental(&saves, Some(&cache), None, false)?;
        assert_eq!(first.worlds.len(), 2);
        assert_eq!(first.parsed_count, 2);
        assert_eq!(first.cached_count, 0);

        let second = list_worlds_incremental(&saves, Some(&cache), None, false)?;
        assert_eq!(second.worlds.len(), 2);
        assert_eq!(second.parsed_count, 0);
        assert_eq!(second.cached_count, 2);

        let third = list_worlds_incremental(&saves, Some(&cache), Some(&second.records), false)?;
        assert_eq!(third.parsed_count, 0);
        assert_eq!(third.cached_count, 2);
        Ok(())
    }
}
