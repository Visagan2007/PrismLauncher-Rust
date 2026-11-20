use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

#[derive(Debug, Clone)]
pub struct WorldInfo {
    pub folder_name: String,
    pub path: PathBuf,
    pub level_name: String,
    pub game_mode: String,
    pub last_played: Option<u64>,
    pub hardcore: bool,
    pub cheats: bool,
    pub size_bytes: u64,
}

impl WorldInfo {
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
        let mb = self.size_bytes as f64 / (1024.0 * 1024.0);
        if mb >= 1024.0 {
            format!("{:.2} GB", mb / 1024.0)
        } else {
            format!("{:.1} MB", mb)
        }
    }
}

fn chrono_or_fallback(secs: i64) -> Option<String> {
    // If secs is positive, format simple date
    let days = secs / 86400;
    let rem = secs % 86400;
    let hours = rem / 3600;
    let mins = (rem % 3600) / 60;
    let approx_year = 1970 + days / 365;
    let day_of_year = days % 365;
    let approx_month = 1 + day_of_year / 30;
    let approx_day = 1 + day_of_year % 30;
    Some(format!("{approx_year:04}-{approx_month:02}-{approx_day:02} {hours:02}:{mins:02}"))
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

pub(crate) fn list_worlds_in_saves(saves_dir: &Path) -> Result<Vec<WorldInfo>> {
    let entries = match fs::read_dir(saves_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("Reading {}", saves_dir.display()));
        }
    };

    let mut worlds = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let level_dat = path.join("level.dat");
            if level_dat.is_file() {
                if let Ok(info) = parse_world(&path) {
                    worlds.push(info);
                } else {
                    let folder_name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
                    worlds.push(WorldInfo {
                        level_name: folder_name.clone(),
                        folder_name,
                        path: path.clone(),
                        game_mode: "Unknown".into(),
                        last_played: None,
                        hardcore: false,
                        cheats: false,
                        size_bytes: directory_size(&path),
                    });
                }
            }
        }
    }

    worlds.sort_by(|a, b| b.last_played.cmp(&a.last_played));
    Ok(worlds)
}

/// Parses level.dat by decompressing gzip and extracting key string/int tokens
pub fn parse_world(world_dir: &Path) -> Result<WorldInfo> {
    const MAX_LEVEL_DAT_BYTES: u64 = 64 * 1024 * 1024;

    let level_dat = world_dir.join("level.dat");
    let file = File::open(&level_dat).context("Failed to open level.dat")?;
    let mut decoder = GzDecoder::new(file).take(MAX_LEVEL_DAT_BYTES + 1);
    let mut bytes = Vec::new();
    decoder.read_to_end(&mut bytes).context("Failed to decompress level.dat gzip")?;
    ensure!(
        bytes.len() as u64 <= MAX_LEVEL_DAT_BYTES,
        "Decompressed level.dat exceeds {MAX_LEVEL_DAT_BYTES} bytes"
    );

    let folder_name = world_dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();

    let mut level_name = folder_name.clone();
    let mut game_mode = "Survival".to_string();
    let mut last_played = None;
    let mut hardcore = false;
    let mut cheats = false;

    // Scan decompressed NBT buffer for string "LevelName"
    if let Some(pos) = find_subsequence(&bytes, b"LevelName") {
        let name_start = pos + 9;
        if name_start + 2 <= bytes.len() {
            let len = u16::from_be_bytes([bytes[name_start], bytes[name_start + 1]]) as usize;
            let str_start = name_start + 2;
            if str_start + len <= bytes.len() {
                if let Ok(parsed) = std::str::from_utf8(&bytes[str_start..str_start + len]) {
                    level_name = parsed.to_string();
                }
            }
        }
    }

    // Scan for "GameType" (int)
    if let Some(pos) = find_subsequence(&bytes, b"GameType") {
        let val_pos = pos + 8;
        if val_pos + 4 <= bytes.len() {
            let val = i32::from_be_bytes([bytes[val_pos], bytes[val_pos + 1], bytes[val_pos + 2], bytes[val_pos + 3]]);
            game_mode = match val {
                0 => "Survival".into(),
                1 => "Creative".into(),
                2 => "Adventure".into(),
                3 => "Spectator".into(),
                _ => "Survival".into(),
            };
        }
    }

    // Scan for "hardcore" (byte)
    if let Some(pos) = find_subsequence(&bytes, b"hardcore") {
        let val_pos = pos + 8;
        if val_pos < bytes.len() {
            hardcore = bytes[val_pos] != 0;
            if hardcore {
                game_mode = "Hardcore".into();
            }
        }
    }

    // Scan for "allowCommands" (byte)
    if let Some(pos) = find_subsequence(&bytes, b"allowCommands") {
        let val_pos = pos + 13;
        if val_pos < bytes.len() {
            cheats = bytes[val_pos] != 0;
        }
    }

    // Scan for "LastPlayed" (long, 8 bytes)
    if let Some(pos) = find_subsequence(&bytes, b"LastPlayed") {
        let val_pos = pos + 10;
        if val_pos + 8 <= bytes.len() {
            let val = u64::from_be_bytes([
                bytes[val_pos], bytes[val_pos + 1], bytes[val_pos + 2], bytes[val_pos + 3],
                bytes[val_pos + 4], bytes[val_pos + 5], bytes[val_pos + 6], bytes[val_pos + 7],
            ]);
            last_played = Some(val);
        }
    }

    let size_bytes = directory_size(world_dir);

    Ok(WorldInfo {
        folder_name,
        path: world_dir.to_path_buf(),
        level_name,
        game_mode,
        last_played,
        hardcore,
        cheats,
        size_bytes,
    })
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
            if metadata.is_file() {
                total = total.saturating_add(metadata.len());
            } else if metadata.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    total
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// Backs up a world directory to a zip archive in the instance's backups folder
pub fn backup_world(world_path: &Path, instance_dir: &Path) -> Result<PathBuf> {
    let backups_dir = instance_dir.join("backups");
    fs::create_dir_all(&backups_dir)?;

    let world_name = world_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let zip_filename = format!("{world_name}-{timestamp}.zip");
    let out_path = backups_dir.join(zip_filename);

    let file = File::create(&out_path)?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    add_dir_to_zip(&mut zip, world_path, world_path, options)?;
    zip.finish()?;

    Ok(out_path)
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
        let rel_path = path.strip_prefix(base_dir)?;
        let name = rel_path.to_string_lossy().replace('\\', "/");

        if path.is_file() {
            zip.start_file(name, options)?;
            let mut f = File::open(&path)?;
            std::io::copy(&mut f, zip)?;
        } else if path.is_dir() {
            zip.add_directory(format!("{name}/"), options)?;
            add_dir_to_zip(zip, base_dir, &path, options)?;
        }
    }
    Ok(())
}

/// Duplicates a world directory to `<folder_name>_Copy`
pub fn duplicate_world(world_path: &Path) -> Result<PathBuf> {
    let parent = world_path.parent().context("World path has no parent directory")?;
    let folder_name = world_path.file_name().unwrap_or_default().to_string_lossy();
    let new_folder = format!("{folder_name}_Copy");
    let dest = parent.join(new_folder);

    copy_dir_all(world_path, &dest)?;
    Ok(dest)
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &dst.join(entry.file_name()))?;
        } else {
            fs::copy(entry.path(), dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_only_the_supplied_saves_directory() -> Result<()> {
        let root = tempfile::tempdir()?;
        let saves = root.path().join("saves");
        let target = saves.join("Selected world");
        let other = root.path().join(".minecraft").join("saves").join("Other world");
        for path in [&target, &other] {
            fs::create_dir_all(path)?;
            fs::write(path.join("level.dat"), b"Unreadable world metadata")?;
        }

        let worlds = list_worlds_in_saves(&saves)?;
        assert_eq!(worlds.len(), 1);
        assert_eq!(worlds[0].path, target);
        assert_eq!(worlds[0].folder_name, "Selected world");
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
    fn parses_simulated_nbt_buffer() {
        // Construct a synthetic NBT byte slice with LevelName and GameType
        let mut buf = Vec::new();
        buf.extend_from_slice(b"SomeHeader");
        buf.extend_from_slice(b"LevelName");
        let name = "My Hardcore World";
        let len = (name.len() as u16).to_be_bytes();
        buf.extend_from_slice(&len);
        buf.extend_from_slice(name.as_bytes());

        buf.extend_from_slice(b"GameType");
        buf.extend_from_slice(&1_i32.to_be_bytes()); // Creative

        let pos = find_subsequence(&buf, b"LevelName").unwrap();
        let name_start = pos + 9;
        let str_len = u16::from_be_bytes([buf[name_start], buf[name_start + 1]]) as usize;
        let parsed = std::str::from_utf8(&buf[name_start + 2..name_start + 2 + str_len]).unwrap();
        assert_eq!(parsed, "My Hardcore World");
    }
}
