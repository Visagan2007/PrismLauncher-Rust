use std::io::{Read, Seek};
use std::path::Path;
use anyhow::Result;
use serde::Deserialize;
use zip::ZipArchive;

const MAX_META_ENTRY_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Deserialize)]
struct FabricModJson {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    authors: Vec<serde_json::Value>,
}

pub(crate) fn read_bounded_meta_entry<R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str) -> Option<String> {
    let entry = zip.by_name(name).ok()?;
    if entry.is_dir() || entry.size() > MAX_META_ENTRY_BYTES {
        return None;
    }
    let mut content = String::new();
    if entry.take(MAX_META_ENTRY_BYTES + 1).read_to_string(&mut content).is_err()
        || content.len() as u64 > MAX_META_ENTRY_BYTES
    {
        return None;
    }
    Some(content)
}

pub fn inspect_jar_archive<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    jar_path: &Path,
) -> Result<(String, String, String, String, Vec<String>, String)> {
    let fabric = read_bounded_meta_entry(zip, "fabric.mod.json");
    inspect_jar_with_fabric(zip, jar_path, fabric.as_deref())
}

pub(crate) fn inspect_jar_with_fabric<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    jar_path: &Path,
    fabric: Option<&str>,
) -> Result<(String, String, String, String, Vec<String>, String)> {
    // 1. Try fabric.mod.json
    if let Some(content) = fabric
        && let Ok(f) = serde_json::from_str::<FabricModJson>(content)
    {
        let name = f.name.unwrap_or_else(|| f.id.clone());
        let version = f.version.unwrap_or_default();
        let desc = f.description.unwrap_or_default();
        let authors = f.authors.into_iter().filter_map(|v| match v {
            serde_json::Value::String(s) => Some(s),
            serde_json::Value::Object(map) => map.get("name").and_then(|n| n.as_str()).map(ToString::to_string),
            _ => None,
        }).collect();
        return Ok((f.id, name, version, desc, authors, "Fabric".into()));
    }

    // 2. Try quilt.mod.json
    if let Some(content) = read_bounded_meta_entry(zip, "quilt.mod.json")
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&content)
    {
        let quilt_loader = val.get("quilt_loader");
        let id = quilt_loader.and_then(|q| q.get("id")).and_then(|i| i.as_str()).unwrap_or("quilt_mod").to_string();
        let metadata = quilt_loader.and_then(|q| q.get("metadata"));
        let name = metadata.and_then(|m| m.get("name")).and_then(|n| n.as_str()).unwrap_or(&id).to_string();
        let version = quilt_loader.and_then(|q| q.get("version")).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let desc = metadata.and_then(|m| m.get("description")).and_then(|d| d.as_str()).unwrap_or("").to_string();
        return Ok((id, name, version, desc, Vec::new(), "Quilt".into()));
    }

    // 3. Try META-INF/neoforge.mods.toml or META-INF/mods.toml (NeoForge / Forge)
    for toml_path in ["META-INF/neoforge.mods.toml", "META-INF/mods.toml"] {
        if let Some(content) = read_bounded_meta_entry(zip, toml_path) {
            let mut mod_id = String::new();
            let mut name = String::new();
            let mut version = String::new();
            let mut desc = String::new();
            let mut authors = Vec::new();
            let mut in_mods_table = false;

            for line in content.lines() {
                let trimmed = line.split('#').next().unwrap_or("").trim();
                if trimmed.is_empty() {
                    continue;
                }
                if trimmed.starts_with('[') {
                    in_mods_table = trimmed == "[[mods]]";
                    continue;
                }
                if !in_mods_table && trimmed.starts_with("dependencies") {
                    continue;
                }
                if let Some(val) = parse_toml_val(trimmed, "modId") {
                    if mod_id.is_empty() { mod_id = val; }
                } else if let Some(val) = parse_toml_val(trimmed, "displayName") {
                    if name.is_empty() { name = val; }
                } else if let Some(val) = parse_toml_val(trimmed, "version") {
                    if version.is_empty() { version = val; }
                } else if let Some(val) = parse_toml_val(trimmed, "description") {
                    if desc.is_empty() { desc = val; }
                } else if let Some(val) = parse_toml_val(trimmed, "authors") {
                    for author in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        authors.push(author.to_string());
                    }
                }
            }

            if !mod_id.is_empty() {
                let final_name = if name.is_empty() { mod_id.clone() } else { name };
                return Ok((mod_id, final_name, version, desc, authors, "Forge/NeoForge".into()));
            }
        }
    }

    // 4. Try mcmod.info (Legacy Forge)
    if let Some(content) = read_bounded_meta_entry(zip, "mcmod.info")
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&content)
    {
        let list = val.as_array().or_else(|| val.get("modList").and_then(|m| m.as_array()));
        if let Some(first) = list.and_then(|l| l.first()) {
            let id = first.get("modid").and_then(|i| i.as_str()).unwrap_or("unknown").to_string();
            let name = first.get("name").and_then(|n| n.as_str()).unwrap_or(&id).to_string();
            let version = first.get("version").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let desc = first.get("description").and_then(|d| d.as_str()).unwrap_or("").to_string();
            return Ok((id, name, version, desc, Vec::new(), "Forge Legacy".into()));
        }
    }

    let raw_name = jar_path.file_name().unwrap_or_default().to_string_lossy();
    let stem = jar_file_stem(&raw_name).to_owned();
    Ok((stem.clone(), stem, "".into(), "".into(), Vec::new(), "Unknown".into()))
}

fn strip_ascii_case_suffix<'a>(name: &'a str, suffix: &str) -> Option<&'a str> {
    let start = name.len().checked_sub(suffix.len())?;
    name.get(start..)?
        .eq_ignore_ascii_case(suffix)
        .then(|| &name[..start])
}

fn jar_file_stem(name: &str) -> &str {
    let base = strip_ascii_case_suffix(name, ".disabled").unwrap_or(name);
    strip_ascii_case_suffix(base, ".jar").unwrap_or(base)
}

fn parse_toml_val(line: &str, key: &str) -> Option<String> {
    let (left, right) = line.trim().split_once('=')?;
    if left.trim() == key {
        let raw = right.trim();
        let stripped = raw.trim_matches('"').trim_matches('\'');
        Some(stripped.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn unicode_filename_is_used_when_jar_has_no_metadata() -> Result<()> {
        for name in ["章abcd.jar", "章abcd.JAR.DisAbLeD"] {
            let bytes = zip::ZipWriter::new(Cursor::new(Vec::new())).finish()?;
            let (id, name, ..) = inspect_jar_archive(&mut ZipArchive::new(bytes)?, Path::new(name))?;

            assert_eq!(id, "章abcd");
            assert_eq!(name, "章abcd");
        }
        Ok(())
    }

    #[test]
    fn parses_simple_toml_line() {
        assert_eq!(parse_toml_val("modId=\"jei\"", "modId"), Some("jei".into()));
        assert_eq!(parse_toml_val("displayName = 'Just Enough Items'", "displayName"), Some("Just Enough Items".into()));
    }
}

