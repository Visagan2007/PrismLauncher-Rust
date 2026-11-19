use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use zip::ZipArchive;

#[derive(Debug, Clone)]
pub struct ModInfo {
    pub file_name: String,
    pub path: PathBuf,
    pub enabled: bool,
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub authors: Vec<String>,
    pub loader: String,
    pub size_bytes: u64,
}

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

pub fn list_mods(instance_dir: &Path) -> Vec<ModInfo> {
    let target = if instance_dir.join(".minecraft").join("mods").is_dir() {
        instance_dir.join(".minecraft").join("mods")
    } else if instance_dir.join("minecraft").join("mods").is_dir() {
        instance_dir.join("minecraft").join("mods")
    } else if instance_dir.join("mods").is_dir() {
        instance_dir.join("mods")
    } else {
        instance_dir.join(".minecraft").join("mods")
    };

    if !target.is_dir() {
        return Vec::new();
    }

    let Ok(entries) = fs::read_dir(&target) else {
        return Vec::new();
    };

    let mut mods = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let file_name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
            let lower = file_name.to_lowercase();
            if lower.ends_with(".jar") || lower.ends_with(".jar.disabled") {
                let enabled = lower.ends_with(".jar");
                let size_bytes = path.metadata().map(|m| m.len()).unwrap_or(0);
                let (id, name, version, desc, authors, loader) = inspect_jar(&path).unwrap_or_else(|_| {
                    let fallback_name = file_name.trim_end_matches(".disabled").trim_end_matches(".jar").to_string();
                    (fallback_name.clone(), fallback_name, "".into(), "".into(), Vec::new(), "Unknown".into())
                });

                mods.push(ModInfo {
                    file_name,
                    path,
                    enabled,
                    id,
                    name,
                    version,
                    description: desc,
                    authors,
                    loader,
                    size_bytes,
                });
            }
        }
    }

    mods.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    mods
}

pub fn inspect_jar(jar_path: &Path) -> Result<(String, String, String, String, Vec<String>, String)> {
    let file = File::open(jar_path)?;
    let mut zip = ZipArchive::new(file)?;

    // 1. Try fabric.mod.json
    if let Ok(mut entry) = zip.by_name("fabric.mod.json") {
        let mut content = String::new();
        entry.read_to_string(&mut content)?;
        if let Ok(f) = serde_json::from_str::<FabricModJson>(&content) {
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
    }

    // 2. Try quilt.mod.json
    if let Ok(mut entry) = zip.by_name("quilt.mod.json") {
        let mut content = String::new();
        entry.read_to_string(&mut content)?;
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
            let quilt_loader = val.get("quilt_loader");
            let id = quilt_loader.and_then(|q| q.get("id")).and_then(|i| i.as_str()).unwrap_or("quilt_mod").to_string();
            let metadata = quilt_loader.and_then(|q| q.get("metadata"));
            let name = metadata.and_then(|m| m.get("name")).and_then(|n| n.as_str()).unwrap_or(&id).to_string();
            let version = quilt_loader.and_then(|q| q.get("version")).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let desc = metadata.and_then(|m| m.get("description")).and_then(|d| d.as_str()).unwrap_or("").to_string();
            return Ok((id, name, version, desc, Vec::new(), "Quilt".into()));
        }
    }

    // 3. Try META-INF/mods.toml (Forge / NeoForge)
    if let Ok(mut entry) = zip.by_name("META-INF/mods.toml") {
        let mut content = String::new();
        entry.read_to_string(&mut content)?;
        let mut mod_id = String::new();
        let mut name = String::new();
        let mut version = String::new();
        let mut desc = String::new();
        let mut authors = Vec::new();

        for line in content.lines() {
            let trimmed = line.trim();
            if let Some(val) = parse_toml_val(trimmed, "modId") {
                if mod_id.is_empty() { mod_id = val; }
            } else if let Some(val) = parse_toml_val(trimmed, "displayName") {
                if name.is_empty() { name = val; }
            } else if let Some(val) = parse_toml_val(trimmed, "version") {
                if version.is_empty() { version = val; }
            } else if let Some(val) = parse_toml_val(trimmed, "description") {
                if desc.is_empty() { desc = val; }
            } else if let Some(val) = parse_toml_val(trimmed, "authors") {
                authors.push(val);
            }
        }

        if !mod_id.is_empty() {
            let final_name = if name.is_empty() { mod_id.clone() } else { name };
            return Ok((mod_id, final_name, version, desc, authors, "Forge/NeoForge".into()));
        }
    }

    // 4. Try mcmod.info (Legacy Forge)
    if let Ok(mut entry) = zip.by_name("mcmod.info") {
        let mut content = String::new();
        entry.read_to_string(&mut content)?;
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
            let list = val.as_array().or_else(|| val.get("modList").and_then(|m| m.as_array()));
            if let Some(first) = list.and_then(|l| l.first()) {
                let id = first.get("modid").and_then(|i| i.as_str()).unwrap_or("unknown").to_string();
                let name = first.get("name").and_then(|n| n.as_str()).unwrap_or(&id).to_string();
                let version = first.get("version").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let desc = first.get("description").and_then(|d| d.as_str()).unwrap_or("").to_string();
                return Ok((id, name, version, desc, Vec::new(), "Forge Legacy".into()));
            }
        }
    }

    let stem = jar_path.file_stem().unwrap_or_default().to_string_lossy().to_string();
    Ok((stem.clone(), stem, "".into(), "".into(), Vec::new(), "Unknown".into()))
}

fn parse_toml_val(line: &str, key: &str) -> Option<String> {
    if line.starts_with(key) {
        let parts: Vec<&str> = line.splitn(2, '=').collect();
        if parts.len() == 2 && parts[0].trim() == key {
            let raw = parts[1].trim();
            let stripped = raw.trim_matches('"').trim_matches('\'');
            return Some(stripped.to_string());
        }
    }
    None
}

/// Toggles mod between enabled (.jar) and disabled (.jar.disabled)
pub fn toggle_mod(mod_path: &Path) -> Result<PathBuf> {
    let file_name = mod_path.file_name().context("Invalid mod path")?.to_string_lossy();
    let parent = mod_path.parent().context("Mod path has no parent")?;

    let new_path = if file_name.ends_with(".jar.disabled") {
        let new_name = file_name.trim_end_matches(".disabled");
        parent.join(new_name)
    } else if file_name.ends_with(".jar") {
        let new_name = format!("{file_name}.disabled");
        parent.join(new_name)
    } else {
        bail!("File is not a .jar or .jar.disabled");
    };

    fs::rename(mod_path, &new_path)?;
    Ok(new_path)
}

/// Exports installed mods to a Markdown list
pub fn export_mods_markdown(mods: &[ModInfo], instance_name: &str) -> String {
    let mut out = format!("# Mod List for {instance_name}\n\n");
    out.push_str("| Mod Name | Version | Loader | Status |\n");
    out.push_str("|---|---|---|---|\n");
    for m in mods {
        let status = if m.enabled { "Enabled" } else { "Disabled" };
        let ver = if m.version.is_empty() { "-" } else { &m.version };
        out.push_str(&format!("| {} | {} | {} | {} |\n", m.name, ver, m.loader, status));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_simple_toml_line() {
        assert_eq!(parse_toml_val("modId=\"jei\"", "modId"), Some("jei".into()));
        assert_eq!(parse_toml_val("displayName = 'Just Enough Items'", "displayName"), Some("Just Enough Items".into()));
    }

    #[test]
    fn formats_markdown_mod_list() {
        let mods = vec![
            ModInfo {
                file_name: "jei.jar".into(),
                path: PathBuf::from("jei.jar"),
                enabled: true,
                id: "jei".into(),
                name: "Just Enough Items".into(),
                version: "15.2.0".into(),
                description: "Item recipe viewer".into(),
                authors: vec!["mezz".into()],
                loader: "Forge".into(),
                size_bytes: 1024,
            }
        ];
        let md = export_mods_markdown(&mods, "Test Instance");
        assert!(md.contains("Just Enough Items"));
        assert!(md.contains("15.2.0"));
    }
}

