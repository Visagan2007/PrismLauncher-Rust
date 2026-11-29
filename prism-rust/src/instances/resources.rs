use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha1::{Digest as _, Sha1};
use sha2::Sha512;
use zip::ZipArchive;

use super::{Instance, is_file, read_config, write_atomic, write_config_value};
use crate::mod_meta;

const MAX_META_READ: u64 = 1024 * 1024;
const MAX_ICON_READ: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ResourceKind {
    Mods,
    CoreMods,
    NilMods,
    ResourcePacks,
    DataPacks,
    TexturePacks,
    ShaderPacks,
}

impl ResourceKind {
    pub fn id(self) -> &'static str {
        match self {
            Self::Mods => "mods",
            Self::CoreMods => "coremods",
            Self::NilMods => "nilmods",
            Self::ResourcePacks => "resourcepacks",
            Self::DataPacks => "datapacks",
            Self::TexturePacks => "texturepacks",
            Self::ShaderPacks => "shaderpacks",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Mods => "Mods",
            Self::CoreMods => "Core Mods",
            Self::NilMods => "Nilmods",
            Self::ResourcePacks => "Resource Packs",
            Self::DataPacks => "Data Packs",
            Self::TexturePacks => "Texture Packs",
            Self::ShaderPacks => "Shader Packs",
        }
    }

    pub fn folder_name(self) -> &'static str {
        self.id()
    }

    pub fn download_button_label(self) -> &'static str {
        match self {
            Self::Mods | Self::CoreMods | Self::NilMods => "Download Mods",
            Self::ResourcePacks | Self::DataPacks | Self::TexturePacks | Self::ShaderPacks => {
                "Download Packs"
            }
        }
    }

    pub fn modrinth_project_type(self) -> &'static str {
        match self {
            Self::Mods | Self::CoreMods | Self::NilMods => "mod",
            Self::ResourcePacks | Self::TexturePacks => "resourcepack",
            Self::DataPacks => "datapack",
            Self::ShaderPacks => "shader",
        }
    }

    pub fn curseforge_class_id(self) -> u32 {
        match self {
            Self::Mods | Self::CoreMods | Self::NilMods => 6,
            Self::ResourcePacks | Self::TexturePacks => 12,
            Self::ShaderPacks => 6552,
            Self::DataPacks => 6945,
        }
    }

    pub fn is_mod_like(self) -> bool {
        matches!(self, Self::Mods | Self::CoreMods | Self::NilMods)
    }

    pub fn has_pack_format_col(self) -> bool {
        matches!(self, Self::ResourcePacks | Self::DataPacks)
    }

    pub fn supports_image(self) -> bool {
        self != Self::ShaderPacks
    }

    pub fn column_settings_id(self) -> &'static str {
        if self.is_mod_like() { "mods" } else { self.id() }
    }

    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Mods | Self::CoreMods | Self::NilMods => &["jar", "zip", "litemod", "nilmod"],
            Self::ResourcePacks | Self::DataPacks | Self::TexturePacks | Self::ShaderPacks => {
                &["zip"]
            }
        }
    }

    pub fn folder_for(self, instance: &Instance) -> Result<PathBuf> {
        let game = instance.checked_game_dir()?;
        if self == Self::DataPacks {
            let cfg = read_config(&instance.path).unwrap_or_default();
            if let Some(custom) = cfg.get("GlobalDataPacksPath") {
                let trimmed = custom.trim();
                if !trimmed.is_empty() {
                    let candidate = PathBuf::from(trimmed);
                    return Ok(if candidate.is_absolute() {
                        candidate
                    } else {
                        game.join(candidate)
                    });
                }
            }
        }
        Ok(game.join(self.folder_name()))
    }

    pub fn all_columns(self) -> &'static [ResourceColumn] {
        match self {
            Self::Mods | Self::CoreMods | Self::NilMods => &[
                ResourceColumn::Active,
                ResourceColumn::Name,
                ResourceColumn::Version,
                ResourceColumn::LastModified,
                ResourceColumn::Provider,
                ResourceColumn::Size,
                ResourceColumn::Side,
                ResourceColumn::Loaders,
                ResourceColumn::MinecraftVersions,
                ResourceColumn::ReleaseType,
                ResourceColumn::Requires,
                ResourceColumn::RequiredBy,
                ResourceColumn::FileName,
            ],
            Self::ResourcePacks => &[
                ResourceColumn::Active,
                ResourceColumn::Name,
                ResourceColumn::Version,
                ResourceColumn::PackFormat,
                ResourceColumn::LastModified,
                ResourceColumn::Provider,
                ResourceColumn::Size,
                ResourceColumn::FileName,
            ],
            Self::DataPacks => &[
                ResourceColumn::Active,
                ResourceColumn::Name,
                ResourceColumn::Version,
                ResourceColumn::PackFormat,
                ResourceColumn::LastModified,
                ResourceColumn::Size,
                ResourceColumn::FileName,
            ],
            Self::TexturePacks | Self::ShaderPacks => &[
                ResourceColumn::Active,
                ResourceColumn::Name,
                ResourceColumn::Version,
                ResourceColumn::LastModified,
                ResourceColumn::Provider,
                ResourceColumn::Size,
                ResourceColumn::FileName,
            ],
        }
    }

    pub fn default_hidden(self, col: ResourceColumn) -> bool {
        match col {
            ResourceColumn::Active
            | ResourceColumn::Name
            | ResourceColumn::PackFormat
            | ResourceColumn::LastModified
            | ResourceColumn::Provider
            | ResourceColumn::Version => false,
            ResourceColumn::Size
            | ResourceColumn::Side
            | ResourceColumn::Loaders
            | ResourceColumn::MinecraftVersions
            | ResourceColumn::ReleaseType
            | ResourceColumn::Requires
            | ResourceColumn::RequiredBy
            | ResourceColumn::FileName => true,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ResourceColumn {
    Active,
    Name,
    Version,
    PackFormat,
    LastModified,
    Provider,
    Size,
    Side,
    Loaders,
    MinecraftVersions,
    ReleaseType,
    Requires,
    RequiredBy,
    FileName,
}

impl ResourceColumn {
    pub fn key(self) -> &'static str {
        match self {
            Self::Active => "Enable",
            Self::Name => "Name",
            Self::Version => "Version",
            Self::PackFormat => "Pack Format",
            Self::LastModified => "Last Modified",
            Self::Provider => "Provider",
            Self::Size => "Size",
            Self::Side => "Side",
            Self::Loaders => "Loaders",
            Self::MinecraftVersions => "Minecraft Versions",
            Self::ReleaseType => "Release Type",
            Self::Requires => "Requires",
            Self::RequiredBy => "Required By",
            Self::FileName => "File Name",
        }
    }

    pub fn header_label(self) -> &'static str {
        self.key()
    }

    pub fn hideable(self) -> bool {
        !matches!(self, Self::Active | Self::Name)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PwTomlDependency {
    pub addon_id: String,
    pub dep_type: String,
    pub version: String,
}

#[derive(Clone, Debug, Default)]
pub struct PwTomlMetadata {
    pub slug: String,
    pub name: String,
    pub filename: String,
    pub side: String,
    pub loaders: Vec<String>,
    pub mc_versions: Vec<String>,
    pub release_type: String,
    pub version_number: String,
    pub dependencies: Vec<PwTomlDependency>,
    pub lock_update: bool,
    pub download_mode: String,
    pub download_url: String,
    pub hash_format: String,
    pub hash: String,
    pub provider: String,
    pub project_id: String,
    pub version_id: String,
}

impl PwTomlMetadata {
    pub fn provider_display(&self) -> &'static str {
        if self.provider.eq_ignore_ascii_case("modrinth") {
            "Modrinth"
        } else if self.provider.eq_ignore_ascii_case("curseforge")
            || self.provider.eq_ignore_ascii_case("flame")
        {
            "CurseForge"
        } else {
            ""
        }
    }

    pub fn homepage_url(&self) -> Option<String> {
        if self.provider.eq_ignore_ascii_case("modrinth") && !self.project_id.is_empty() {
            Some(format!("https://modrinth.com/mod/{}", self.project_id))
        } else if (self.provider.eq_ignore_ascii_case("curseforge")
            || self.provider.eq_ignore_ascii_case("flame"))
            && !self.project_id.is_empty()
        {
            Some(format!(
                "https://www.curseforge.com/projects/{}",
                self.project_id
            ))
        } else {
            None
        }
    }
}

#[derive(Clone, Debug)]
pub struct ResourceEntry {
    pub path: PathBuf,
    pub file_name: String,
    pub internal_id: String,
    pub name: String,
    pub version: String,
    pub pack_format: String,
    pub modified: String,
    pub modified_epoch: u64,
    pub size_bytes: u64,
    pub enabled: bool,
    pub is_dir: bool,
    pub hard_linked: bool,
    pub authors: Vec<String>,
    pub description: String,
    pub homepage: String,
    pub issue_tracker: String,
    pub licenses: Vec<String>,
    pub icon_png: Option<Vec<u8>>,
    pub requires_ids: Vec<String>,
    pub required_by_count: usize,
    pub meta: Option<PwTomlMetadata>,
}

impl ResourceEntry {
    pub fn effective_homepage(&self) -> String {
        if !self.homepage.is_empty() {
            return self.homepage.clone();
        }
        self.meta
            .as_ref()
            .and_then(PwTomlMetadata::homepage_url)
            .unwrap_or_default()
    }

    pub fn effective_version(&self) -> &str {
        if !self.version.is_empty() {
            &self.version
        } else if let Some(m) = &self.meta
            && !m.version_number.is_empty()
        {
            &m.version_number
        } else {
            ""
        }
    }

    pub fn formatted_pack_format(&self, kind: ResourceKind) -> String {
        let trimmed = self.pack_format.trim();
        if trimmed.is_empty() {
            return "Unrecognized".to_owned();
        }
        let Ok(id) = trimmed.parse::<i64>() else {
            return trimmed.to_owned();
        };
        if id <= 0 {
            return "Unrecognized".to_owned();
        }
        if let Some((min_v, max_v)) = pack_format_bounds(kind, id) {
            format!("{id} ({min_v} - {max_v})")
        } else {
            id.to_string()
        }
    }
}

fn pack_format_bounds(kind: ResourceKind, id: i64) -> Option<(&'static str, &'static str)> {
    const RESOURCE_FORMATS: &[(i64, &str, &str)] = &[
        (1, "1.6.1", "1.8.9"),
        (2, "1.9", "1.10.2"),
        (3, "1.11", "1.12.2"),
        (4, "1.13", "1.14.4"),
        (5, "1.15", "1.16.1"),
        (6, "1.16.2", "1.16.5"),
        (7, "1.17", "1.17.1"),
        (8, "1.18", "1.18.2"),
        (9, "1.19", "1.19.2"),
        (11, "22w42a", "22w44a"),
        (12, "1.19.3", "1.19.3"),
        (13, "1.19.4", "1.19.4"),
        (14, "23w14a", "23w16a"),
        (15, "1.20", "1.20.1"),
        (16, "23w31a", "23w31a"),
        (17, "23w32a", "1.20.2-pre1"),
        (18, "1.20.2", "1.20.2"),
        (19, "23w42a", "23w42a"),
        (20, "23w43a", "23w44a"),
        (21, "23w45a", "23w46a"),
        (22, "1.20.3", "1.20.4"),
        (24, "24w03a", "24w04a"),
        (25, "24w05a", "24w05b"),
        (26, "24w06a", "24w07a"),
        (28, "24w09a", "24w10a"),
        (29, "24w11a", "24w11a"),
        (30, "24w12a", "24w12a"),
        (31, "24w13a", "1.20.5-pre3"),
        (32, "1.20.5", "1.20.6"),
        (33, "24w18a", "24w20a"),
        (34, "1.21", "1.21.1"),
        (35, "24w33a", "24w33a"),
        (36, "24w34a", "24w35a"),
        (37, "24w36a", "24w36a"),
        (38, "24w37a", "24w37a"),
        (39, "24w38a", "24w39a"),
        (40, "24w40a", "24w40a"),
        (41, "1.21.2-pre1", "1.21.2-pre2"),
        (42, "1.21.2", "1.21.3"),
        (43, "24w44a", "24w44a"),
        (44, "24w45a", "24w45a"),
        (45, "24w46a", "24w46a"),
        (46, "1.21.4", "1.21.4"),
        (55, "1.21.5", "1.21.5"),
        (63, "1.21.6", "1.21.6"),
        (64, "1.21.7", "1.21.8"),
        (69, "1.21.9", "1.21.10"),
        (75, "1.21.11", "1.21.11"),
    ];
    const DATA_FORMATS: &[(i64, &str, &str)] = &[
        (4, "1.13", "1.14.4"),
        (5, "1.15", "1.16.1"),
        (6, "1.16.2", "1.16.5"),
        (7, "1.17", "1.17.1"),
        (8, "1.18", "1.18.1"),
        (9, "1.18.2", "1.18.2"),
        (10, "1.19", "1.19.3"),
        (12, "1.19.4", "1.19.4"),
        (15, "1.20", "1.20.1"),
        (18, "1.20.2", "1.20.2"),
        (26, "1.20.3", "1.20.4"),
        (41, "1.20.5", "1.20.6"),
        (48, "1.21", "1.21.1"),
        (57, "1.21.2", "1.21.3"),
        (61, "1.21.4", "1.21.4"),
        (71, "1.21.5", "1.21.5"),
        (80, "1.21.6", "1.21.6"),
        (81, "1.21.7", "1.21.8"),
        (88, "1.21.9", "1.21.10"),
    ];
    let table = if kind == ResourceKind::DataPacks {
        DATA_FORMATS
    } else {
        RESOURCE_FORMATS
    };
    table
        .iter()
        .find(|(fmt, _, _)| *fmt == id)
        .map(|(_, min_v, max_v)| (*min_v, *max_v))
}

fn unquote_toml_str(s: &str) -> String {
    let t = s.trim();
    if (t.starts_with('"') && t.ends_with('"') && t.len() >= 2)
        || (t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2)
    {
        let inner = &t[1..t.len() - 1];
        inner
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
            .replace("\\n", "\n")
            .replace("\\t", "\t")
    } else {
        t.to_owned()
    }
}

fn escape_toml_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn parse_toml_string_array(raw: &str) -> Vec<String> {
    let inner = raw.trim().trim_start_matches('[').trim_end_matches(']');
    if inner.trim().is_empty() {
        return Vec::new();
    }
    inner
        .split(',')
        .map(unquote_toml_str)
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn parse_pw_toml(slug: &str, content: &str) -> PwTomlMetadata {
    let mut meta = PwTomlMetadata {
        slug: slug.strip_suffix(".pw.toml").unwrap_or(slug).to_owned(),
        side: "both".into(),
        ..Default::default()
    };
    let mut section = String::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let Some((k_raw, v_raw)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k_raw.trim();
        let val = v_raw.trim();
        match section.as_str() {
            "" => match key {
                "name" => meta.name = unquote_toml_str(val),
                "filename" => meta.filename = unquote_toml_str(val),
                "side" => meta.side = unquote_toml_str(val),
                "x-prismlauncher-loaders" => meta.loaders = parse_toml_string_array(val),
                "x-prismlauncher-mc-versions" => meta.mc_versions = parse_toml_string_array(val),
                "x-prismlauncher-release-type" => meta.release_type = unquote_toml_str(val),
                "x-prismlauncher-version-number" => meta.version_number = unquote_toml_str(val),
                "x-prismlauncher-lock-update" | "pin" => meta.lock_update = val == "true",
                _ => {}
            },
            "download" => match key {
                "mode" => meta.download_mode = unquote_toml_str(val),
                "url" => meta.download_url = unquote_toml_str(val),
                "hash-format" => meta.hash_format = unquote_toml_str(val),
                "hash" => meta.hash = unquote_toml_str(val),
                _ => {}
            },
            "update.modrinth" => {
                meta.provider = "modrinth".into();
                match key {
                    "mod-id" => meta.project_id = unquote_toml_str(val),
                    "version" => meta.version_id = unquote_toml_str(val),
                    _ => {}
                }
            }
            "update.curseforge" => {
                meta.provider = "curseforge".into();
                match key {
                    "project-id" => meta.project_id = unquote_toml_str(val),
                    "file-id" => meta.version_id = unquote_toml_str(val),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    meta
}

pub fn serialize_pw_toml(meta: &PwTomlMetadata) -> String {
    let mut out = String::new();
    out.push_str(&format!("filename = {}\n", escape_toml_str(&meta.filename)));
    out.push_str(&format!("name = {}\n", escape_toml_str(&meta.name)));
    if !meta.side.is_empty() {
        out.push_str(&format!("side = {}\n", escape_toml_str(&meta.side)));
    }
    let fmt_arr = |items: &[String]| {
        let joined: Vec<String> = items.iter().map(|s| escape_toml_str(s)).collect();
        format!("[{}]", joined.join(", "))
    };
    if !meta.loaders.is_empty() {
        out.push_str(&format!("x-prismlauncher-loaders = {}\n", fmt_arr(&meta.loaders)));
    }
    if !meta.mc_versions.is_empty() {
        out.push_str(&format!(
            "x-prismlauncher-mc-versions = {}\n",
            fmt_arr(&meta.mc_versions)
        ));
    }
    if !meta.release_type.is_empty() {
        out.push_str(&format!(
            "x-prismlauncher-release-type = {}\n",
            escape_toml_str(&meta.release_type)
        ));
    }
    if !meta.version_number.is_empty() {
        out.push_str(&format!(
            "x-prismlauncher-version-number = {}\n",
            escape_toml_str(&meta.version_number)
        ));
    }
    if meta.lock_update {
        out.push_str("x-prismlauncher-lock-update = true\n");
    }

    out.push_str("\n[download]\n");
    if !meta.hash.is_empty() {
        out.push_str(&format!("hash = {}\n", escape_toml_str(&meta.hash)));
    }
    if !meta.hash_format.is_empty() {
        out.push_str(&format!(
            "hash-format = {}\n",
            escape_toml_str(&meta.hash_format)
        ));
    }
    if !meta.download_mode.is_empty() {
        out.push_str(&format!(
            "mode = {}\n",
            escape_toml_str(&meta.download_mode)
        ));
    }
    if !meta.download_url.is_empty() {
        out.push_str(&format!("url = {}\n", escape_toml_str(&meta.download_url)));
    }

    if meta.provider.eq_ignore_ascii_case("modrinth") {
        out.push_str("\n[update.modrinth]\n");
        out.push_str(&format!("mod-id = {}\n", escape_toml_str(&meta.project_id)));
        out.push_str(&format!("version = {}\n", escape_toml_str(&meta.version_id)));
    } else if meta.provider.eq_ignore_ascii_case("curseforge")
        || meta.provider.eq_ignore_ascii_case("flame")
    {
        out.push_str("\n[update.curseforge]\n");
        if let Ok(fid) = meta.version_id.parse::<u64>() {
            out.push_str(&format!("file-id = {fid}\n"));
        } else {
            out.push_str(&format!("file-id = {}\n", escape_toml_str(&meta.version_id)));
        }
        if let Ok(pid) = meta.project_id.parse::<u64>() {
            out.push_str(&format!("project-id = {pid}\n"));
        } else {
            out.push_str(&format!(
                "project-id = {}\n",
                escape_toml_str(&meta.project_id)
            ));
        }
    }
    out
}

pub fn write_pw_toml(folder: &Path, meta: &PwTomlMetadata) -> Result<PathBuf> {
    let index_dir = folder.join(".index");
    fs::create_dir_all(&index_dir)?;
    let slug = meta.slug.trim().strip_suffix(".pw.toml").unwrap_or(meta.slug.trim());
    ensure!(!slug.is_empty() && !slug.contains(['/', '\\']), "Invalid metadata slug");
    let target = index_dir.join(format!("{slug}.pw.toml"));
    write_atomic(&target, serialize_pw_toml(meta).as_bytes())?;
    Ok(target)
}

fn load_index_map(folder: &Path) -> HashMap<String, PwTomlMetadata> {
    let mut map = HashMap::new();
    let index_dir = folder.join(".index");
    let Ok(entries) = fs::read_dir(&index_dir) else {
        return map;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_file()
            && name.ends_with(".pw.toml")
            && let Ok(raw) = fs::read_to_string(&path)
        {
            let parsed = parse_pw_toml(&name, &raw);
            if !parsed.filename.is_empty() {
                map.insert(parsed.filename.to_ascii_lowercase(), parsed);
            }
        }
    }
    map
}

fn read_zip_text_limited<R: Read + std::io::Seek>(
    zip: &mut ZipArchive<R>,
    entry_name: &str,
    limit: u64,
) -> Option<String> {
    let entry = zip.by_name(entry_name).ok()?;
    if entry.is_dir() || entry.size() > limit {
        return None;
    }
    let mut text = String::new();
    entry.take(limit + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 <= limit).then_some(text)
}

fn read_zip_bytes_limited<R: Read + std::io::Seek>(
    zip: &mut ZipArchive<R>,
    entry_name: &str,
    limit: u64,
) -> Option<Vec<u8>> {
    let entry = zip.by_name(entry_name).ok()?;
    if entry.is_dir() || entry.size() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    entry.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn extract_mc_text_json(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(extract_mc_text_json).collect::<String>(),
        Value::Object(map) => {
            let mut s = map
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if let Some(extra) = map.get("extra") {
                s.push_str(&extract_mc_text_json(extra));
            }
            s
        }
        _ => String::new(),
    }
}

fn inspect_jar_extra(
    path: &Path,
) -> (
    String,
    String,
    Vec<String>,
    Option<Vec<u8>>,
    Vec<String>,
) {
    let Ok(file) = File::open(path) else {
        return Default::default();
    };
    let Ok(mut zip) = ZipArchive::new(std::io::BufReader::new(file)) else {
        return Default::default();
    };
    let mut homepage = String::new();
    let mut issues = String::new();
    let mut licenses = Vec::new();
    let mut icon_png = None;
    let mut requires_ids = Vec::new();

    if let Some(content) = read_zip_text_limited(&mut zip, "fabric.mod.json", MAX_META_READ)
        && let Ok(v) = serde_json::from_str::<Value>(&content)
    {
        if let Some(contact) = v.get("contact").and_then(Value::as_object) {
            homepage = contact
                .get("homepage")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            issues = contact
                .get("issues")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
        }
        if let Some(lic) = v.get("license") {
            match lic {
                Value::String(s) => licenses.push(s.clone()),
                Value::Array(arr) => {
                    for l in arr {
                        if let Some(s) = l.as_str() {
                            licenses.push(s.to_owned());
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(depends) = v.get("depends").and_then(Value::as_object) {
            for k in depends.keys() {
                if !matches!(k.as_str(), "minecraft" | "java" | "fabricloader" | "fabric-api") {
                    requires_ids.push(k.clone());
                }
            }
        }
        if let Some(icon_path) = v.get("icon").and_then(Value::as_str) {
            icon_png = read_zip_bytes_limited(&mut zip, icon_path.trim_start_matches('/'), MAX_ICON_READ);
        }
    } else if let Some(content) = read_zip_text_limited(&mut zip, "quilt.mod.json", MAX_META_READ)
        && let Ok(v) = serde_json::from_str::<Value>(&content)
    {
        if let Some(meta) = v.get("quilt_loader").and_then(|q| q.get("metadata")) {
            if let Some(contact) = meta.get("contact").and_then(Value::as_object) {
                homepage = contact
                    .get("homepage")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                issues = contact
                    .get("issues")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
            }
            if let Some(icon_path) = meta.get("icon").and_then(Value::as_str) {
                icon_png = read_zip_bytes_limited(&mut zip, icon_path.trim_start_matches('/'), MAX_ICON_READ);
            }
        }
    }

    (homepage, issues, licenses, icon_png, requires_ids)
}

fn inspect_pack_archive(path: &Path, is_dir: bool) -> (String, String, Option<Vec<u8>>) {
    let mut desc = String::new();
    let mut format = String::new();
    let mut icon = None;

    if is_dir {
        if let Ok(raw) = fs::read_to_string(path.join("pack.mcmeta"))
            && let Ok(v) = serde_json::from_str::<Value>(&raw)
            && let Some(pack) = v.get("pack")
        {
            desc = extract_mc_text_json(&pack["description"]);
            if let Some(pf) = pack.get("pack_format").and_then(Value::as_i64) {
                format = pf.to_string();
            }
        }
        if let Ok(bytes) = fs::read(path.join("pack.png"))
            && bytes.len() as u64 <= MAX_ICON_READ
        {
            icon = Some(bytes);
        }
        return (desc, format, icon);
    }

    let Ok(file) = File::open(path) else {
        return (desc, format, icon);
    };
    let Ok(mut zip) = ZipArchive::new(std::io::BufReader::new(file)) else {
        return (desc, format, icon);
    };
    if let Some(raw) = read_zip_text_limited(&mut zip, "pack.mcmeta", MAX_META_READ)
        && let Ok(v) = serde_json::from_str::<Value>(&raw)
        && let Some(pack) = v.get("pack")
    {
        desc = extract_mc_text_json(&pack["description"]);
        if let Some(pf) = pack.get("pack_format").and_then(Value::as_i64) {
            format = pf.to_string();
        }
    }
    icon = read_zip_bytes_limited(&mut zip, "pack.png", MAX_ICON_READ);
    (desc, format, icon)
}

pub fn scan_resources(folder: &Path, kind: ResourceKind) -> Result<Vec<ResourceEntry>> {
    let entries = match fs::read_dir(folder) {
        Ok(e) => e,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err).with_context(|| format!("Reading {}", folder.display())),
    };
    let index_map = load_index_map(folder);
    let mut items = Vec::new();

    for entry in entries.flatten() {
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta_fs) = entry.metadata() else {
            continue;
        };
        let is_dir = meta_fs.is_dir();
        if kind.is_mod_like() && is_dir {
            continue;
        }
        let enabled = !file_name.ends_with(".disabled");
        let base_name = file_name.strip_suffix(".disabled").unwrap_or(&file_name);
        if !is_dir {
            let ext_ok = Path::new(base_name)
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|e| kind.extensions().iter().any(|k| k.eq_ignore_ascii_case(e)));
            if !ext_ok {
                continue;
            }
        }

        let size_bytes = if is_dir { 0 } else { meta_fs.len() };
        let modified_time = meta_fs.modified().ok();
        let modified_epoch = modified_time
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        let modified = modified_time
            .map(super::format_system_time_compat)
            .unwrap_or_else(|| "-".into());

        let pw_meta = index_map.get(&base_name.to_ascii_lowercase()).cloned();

        let (
            internal_id,
            mut name,
            mut version,
            pack_format,
            authors,
            description,
            homepage,
            issue_tracker,
            licenses,
            icon_png,
            requires_ids,
        ) = if kind.is_mod_like() {
            let (id, jname, jver, jdesc, jauthors, _loader) =
                mod_meta::inspect_jar(&path).unwrap_or_else(|_| {
                    let stem = Path::new(base_name)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or(base_name)
                        .to_owned();
                    (stem.clone(), stem, String::new(), String::new(), Vec::new(), String::new())
                });
            let (homepage, issues, licenses, icon, reqs) = inspect_jar_extra(&path);
            (
                id,
                jname,
                jver,
                String::new(),
                jauthors,
                jdesc,
                homepage,
                issues,
                licenses,
                icon,
                reqs,
            )
        } else {
            let (desc, pfmt, icon) = inspect_pack_archive(&path, is_dir);
            let stem = if is_dir {
                base_name.to_owned()
            } else {
                Path::new(base_name)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(base_name)
                    .to_owned()
            };
            (
                stem.clone(),
                stem,
                String::new(),
                pfmt,
                Vec::new(),
                desc,
                String::new(),
                String::new(),
                Vec::new(),
                icon,
                Vec::new(),
            )
        };

        if let Some(m) = &pw_meta {
            let base_stem = Path::new(base_name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(base_name);
            if !m.name.is_empty() && (name == base_name || name == base_stem) {
                name = m.name.clone();
            }
            if version.is_empty() && !m.version_number.is_empty() {
                version = m.version_number.clone();
            }
        }
        if description.is_empty() && name.is_empty() {
            name = base_name.to_owned();
        }

        items.push(ResourceEntry {
            hard_linked: !is_dir && crate::system::filesystem::has_multiple_hard_links(&path),
            path,
            file_name,
            internal_id,
            name,
            version,
            pack_format,
            modified,
            modified_epoch,
            size_bytes,
            enabled,
            is_dir,
            authors,
            description,
            homepage,
            issue_tracker,
            licenses,
            icon_png,
            requires_ids,
            required_by_count: 0,
            meta: pw_meta,
        });
    }

    // Populate Reverse Required-By counts
    let id_set: BTreeMap<String, usize> = items
        .iter()
        .enumerate()
        .map(|(i, it)| (it.internal_id.to_ascii_lowercase(), i))
        .collect();
    let mut dep_counts = vec![0usize; items.len()];
    for item in &items {
        for req in &item.requires_ids {
            if let Some(&target_idx) = id_set.get(&req.to_ascii_lowercase()) {
                dep_counts[target_idx] += 1;
            }
        }
    }
    for (item, count) in items.iter_mut().zip(dep_counts) {
        item.required_by_count = count;
    }

    items.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    Ok(items)
}

pub fn toggle_resource_enabled(path: &Path, enable: bool) -> Result<PathBuf> {
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("Missing resource filename")?;
    let currently_disabled = fname.ends_with(".disabled");
    if currently_disabled == !enable {
        return Ok(path.to_owned());
    }
    let destination = if enable {
        path.with_file_name(fname.strip_suffix(".disabled").unwrap_or(fname))
    } else {
        path.with_file_name(format!("{fname}.disabled"))
    };
    ensure!(
        !destination.exists(),
        "{} already exists; rename or remove it first.",
        destination.display()
    );
    fs::rename(path, &destination)?;
    Ok(destination)
}

pub fn remove_resources(folder: &Path, entries: &[&ResourceEntry]) -> Result<()> {
    for item in entries {
        if item.is_dir {
            trash::delete(&item.path)
                .or_else(|_| fs::remove_dir_all(&item.path).map_err(anyhow::Error::from))
                .with_context(|| format!("Removing {}", item.path.display()))?;
        } else {
            trash::delete(&item.path)
                .or_else(|_| fs::remove_file(&item.path).map_err(anyhow::Error::from))
                .with_context(|| format!("Removing {}", item.path.display()))?;
        }
        if let Some(m) = &item.meta {
            let toml_path = folder.join(".index").join(format!("{}.pw.toml", m.slug));
            if toml_path.is_file() {
                let _ = fs::remove_file(toml_path);
            }
        }
    }
    Ok(())
}

pub fn add_resource_files(folder: &Path, sources: &[PathBuf]) -> Result<usize> {
    fs::create_dir_all(folder)?;
    let mut added = 0usize;
    for source in sources {
        ensure!(is_file(source), "Select a regular file at {}", source.display());
        let name = source.file_name().context("File has no filename")?;
        let dest = folder.join(name);
        let source_path = source.canonicalize()?;
        if dest.canonicalize().is_ok_and(|target_path| target_path == source_path) {
            continue;
        }
        let mut input = File::open(source).with_context(|| format!("Open {}", source.display()))?;
        let mut staged = tempfile::NamedTempFile::new_in(folder)?;
        std::io::copy(&mut input, staged.as_file_mut())
            .with_context(|| format!("Copy {}", source.display()))?;
        staged.persist(&dest).with_context(|| format!("Install {}", dest.display()))?;
        added += 1;
    }
    Ok(added)
}

pub fn set_update_lock(folder: &Path, meta: &PwTomlMetadata, locked: bool) -> Result<()> {
    let mut updated = meta.clone();
    updated.lock_update = locked;
    write_pw_toml(folder, &updated)?;
    Ok(())
}

pub fn reset_update_metadata(folder: &Path, entries: &[&ResourceEntry]) -> Result<usize> {
    let mut reset = 0usize;
    let index_dir = folder.join(".index");
    for item in entries {
        if let Some(m) = &item.meta {
            let p = index_dir.join(format!("{}.pw.toml", m.slug));
            if p.is_file() {
                fs::remove_file(p)?;
                reset += 1;
            }
        }
    }
    Ok(reset)
}

pub fn hash_file_sha512(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha512::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn hash_file_sha1(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn read_column_visibility(instance: &Instance, kind: ResourceKind) -> Option<HashMap<String, bool>> {
    let Ok(cfg) = read_config(&instance.path) else {
        return None;
    };
    let prefix = format!("UI/{}_Page", kind.column_settings_id());
    match cfg.boolean(&format!("{prefix}/ColumnsOverride")) {
        Some(true) => Some(
            cfg.get(&format!("{prefix}/ColumnsVisibility"))
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default(),
        ),
        Some(false) => None,
        None => cfg
            .get(&format!("UI/{}_Page/ColumnsVisibility", kind.id()))
            .and_then(|raw| serde_json::from_str(&raw).ok()),
    }
}

pub fn write_column_visibility(
    instance: &Instance,
    kind: ResourceKind,
    visibility: Option<&HashMap<String, bool>>,
) -> Result<()> {
    let prefix = format!("UI/{}_Page", kind.column_settings_id());
    if let Some(visibility) = visibility {
        let json = serde_json::to_string(visibility)?;
        write_config_value(&instance.path, &format!("{prefix}/ColumnsVisibility"), &json)?;
    }
    write_config_value(
        &instance.path,
        &format!("{prefix}/ColumnsOverride"),
        if visibility.is_some() { "true" } else { "false" },
    )
}

pub fn read_column_sizes(instance: &Instance, kind: ResourceKind) -> HashMap<String, f32> {
    let key = format!("UI/{}_Page/ColumnSizes", kind.column_settings_id());
    read_config(&instance.path).ok()
        .and_then(|config| config.get(&key))
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub fn write_column_sizes(instance: &Instance, kind: ResourceKind, sizes: &HashMap<String, f32>) -> Result<()> {
    let key = format!("UI/{}_Page/ColumnSizes", kind.column_settings_id());
    write_config_value(&instance.path, &key, &serde_json::to_string(sizes)?)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportListFormat {
    Html,
    Markdown,
    Plaintext,
    Json,
    Csv,
    Custom,
}

impl ExportListFormat {
    pub const ALL: [Self; 6] = [
        Self::Html,
        Self::Markdown,
        Self::Plaintext,
        Self::Json,
        Self::Csv,
        Self::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Html => "HTML",
            Self::Markdown => "Markdown",
            Self::Plaintext => "Plaintext",
            Self::Json => "JSON",
            Self::Csv => "CSV",
            Self::Custom => "Custom",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExportListOptions {
    pub version: bool,
    pub authors: bool,
    pub url: bool,
    pub filename: bool,
    pub custom_template: String,
}

impl Default for ExportListOptions {
    fn default() -> Self {
        Self {
            version: true,
            authors: false,
            url: true,
            filename: false,
            custom_template: "{name} ({version}) - {url}".into(),
        }
    }
}

pub fn export_mod_list(
    entries: &[&ResourceEntry],
    format: ExportListFormat,
    opts: &ExportListOptions,
) -> String {
    match format {
        ExportListFormat::Html => {
            let mut out = String::from("<html><body><ul>\n");
            for e in entries {
                let url = e.effective_homepage();
                let name = escape_html(&e.name);
                let title = if opts.url && !url.is_empty() {
                    format!("<a href=\"{}\">{name}</a>", escape_html(&url))
                } else {
                    name
                };
                let mut extras = Vec::new();
                if opts.version && !e.effective_version().is_empty() {
                    extras.push(format!("v{}", escape_html(e.effective_version())));
                }
                if opts.authors && !e.authors.is_empty() {
                    extras.push(format!("by {}", escape_html(&e.authors.join(", "))));
                }
                if opts.filename {
                    extras.push(format!("[{}]", escape_html(&e.file_name)));
                }
                let suffix = if extras.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", extras.join(", "))
                };
                out.push_str(&format!("<li>{title}{suffix}</li>\n"));
            }
            out.push_str("</ul></body></html>");
            out
        }
        ExportListFormat::Markdown => {
            let mut out = String::new();
            for e in entries {
                let url = e.effective_homepage();
                let title = if opts.url && !url.is_empty() {
                    format!("[{}]({})", e.name, url)
                } else {
                    e.name.clone()
                };
                let mut extras = Vec::new();
                if opts.version && !e.effective_version().is_empty() {
                    extras.push(e.effective_version().to_owned());
                }
                if opts.authors && !e.authors.is_empty() {
                    extras.push(format!("by {}", e.authors.join(", ")));
                }
                if opts.filename {
                    extras.push(format!("`{}`", e.file_name));
                }
                if extras.is_empty() {
                    out.push_str(&format!("- {title}\n"));
                } else {
                    out.push_str(&format!("- {title} ({})\n", extras.join(", ")));
                }
            }
            out
        }
        ExportListFormat::Plaintext => {
            let mut out = String::new();
            for e in entries {
                let mut parts = vec![e.name.clone()];
                if opts.version && !e.effective_version().is_empty() {
                    parts.push(e.effective_version().to_owned());
                }
                if opts.authors && !e.authors.is_empty() {
                    parts.push(format!("by {}", e.authors.join(", ")));
                }
                if opts.url && !e.effective_homepage().is_empty() {
                    parts.push(e.effective_homepage());
                }
                if opts.filename {
                    parts.push(e.file_name.clone());
                }
                out.push_str(&parts.join(" - "));
                out.push('\n');
            }
            out
        }
        ExportListFormat::Json => {
            let rows: Vec<Value> = entries
                .iter()
                .map(|e| {
                    let mut obj = json!({
                        "name": e.name,
                        "mod_id": e.internal_id,
                        "enabled": e.enabled,
                    });
                    if opts.version {
                        obj["version"] = json!(e.effective_version());
                    }
                    if opts.authors {
                        obj["authors"] = json!(e.authors);
                    }
                    if opts.url {
                        obj["url"] = json!(e.effective_homepage());
                    }
                    if opts.filename {
                        obj["filename"] = json!(e.file_name);
                    }
                    obj
                })
                .collect();
            serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".into())
        }
        ExportListFormat::Csv => {
            let mut headers = vec!["Name"];
            if opts.version {
                headers.push("Version");
            }
            if opts.authors {
                headers.push("Authors");
            }
            if opts.url {
                headers.push("URL");
            }
            if opts.filename {
                headers.push("Filename");
            }
            let mut out = format!("{}\n", headers.join(","));
            for e in entries {
                let mut cols = vec![csv_cell(&e.name)];
                if opts.version {
                    cols.push(csv_cell(e.effective_version()));
                }
                if opts.authors {
                    cols.push(csv_cell(&e.authors.join("; ")));
                }
                if opts.url {
                    cols.push(csv_cell(&e.effective_homepage()));
                }
                if opts.filename {
                    cols.push(csv_cell(&e.file_name));
                }
                out.push_str(&cols.join(","));
                out.push('\n');
            }
            out
        }
        ExportListFormat::Custom => {
            let mut out = String::new();
            for e in entries {
                let line = opts
                    .custom_template
                    .replace("{name}", &e.name)
                    .replace("{mod_id}", &e.internal_id)
                    .replace("{url}", &e.effective_homepage())
                    .replace("{version}", e.effective_version())
                    .replace("{authors}", &e.authors.join(", "));
                out.push_str(&line);
                out.push('\n');
            }
            out
        }
    }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn csv_cell(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

#[cfg(test)]
mod resource_tests {
    use super::*;

    #[test]
    fn adding_a_resource_from_its_destination_preserves_the_original() -> Result<()> {
        let root = tempfile::tempdir()?;
        let installed = root.path().join("installed");
        fs::create_dir(&installed)?;
        let existing = installed.join("mod.jar");
        fs::write(&existing, b"installed")?;

        assert_eq!(add_resource_files(&installed, std::slice::from_ref(&existing))?, 0);
        assert_eq!(fs::read(&existing)?, b"installed");

        let source = root.path().join("mod.jar");
        fs::write(&source, b"replacement")?;
        assert_eq!(add_resource_files(&installed, &[source])?, 1);
        assert_eq!(fs::read(&existing)?, b"replacement");
        Ok(())
    }

    #[test]
    fn resource_column_schemas_match_the_upstream_models() {
        for (kind, expected) in [
            (ResourceKind::Mods, "Enable,Name,Version,Last Modified,Provider,Size,Side,Loaders,Minecraft Versions,Release Type,Requires,Required By,File Name"),
            (ResourceKind::ResourcePacks, "Enable,Name,Version,Pack Format,Last Modified,Provider,Size,File Name"),
            (ResourceKind::DataPacks, "Enable,Name,Version,Pack Format,Last Modified,Size,File Name"),
            (ResourceKind::TexturePacks, "Enable,Name,Version,Last Modified,Provider,Size,File Name"),
            (ResourceKind::ShaderPacks, "Enable,Name,Version,Last Modified,Provider,Size,File Name"),
        ] {
            let keys = kind.all_columns().iter().map(|column| column.key()).collect::<Vec<_>>();
            assert_eq!(keys.join(","), expected, "{kind:?}");
        }
        assert_eq!(ResourceKind::CoreMods.all_columns(), ResourceKind::Mods.all_columns());
        assert_eq!(ResourceKind::NilMods.all_columns(), ResourceKind::Mods.all_columns());
    }
    use std::io::Write;
    use tempfile::tempdir;
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn pw_toml_roundtrip_preserves_modrinth_curseforge_and_lock() -> Result<()> {
        let dir = tempdir()?;
        let mr = PwTomlMetadata {
            slug: "sodium".into(),
            name: "Sodium".into(),
            filename: "sodium-0.5.8.jar".into(),
            side: "client".into(),
            loaders: vec!["fabric".into()],
            mc_versions: vec!["1.20.1".into()],
            release_type: "release".into(),
            version_number: "0.5.8".into(),
            lock_update: true,
            download_mode: "url".into(),
            download_url: "https://cdn.modrinth.com/data/x/sodium.jar".into(),
            hash_format: "sha512".into(),
            hash: "abc123".into(),
            provider: "modrinth".into(),
            project_id: "AANobbMI".into(),
            version_id: "ver1".into(),
            ..Default::default()
        };
        let path = write_pw_toml(dir.path(), &mr)?;
        let raw = fs::read_to_string(path)?;
        let parsed = parse_pw_toml("sodium.pw.toml", &raw);
        assert_eq!(parsed.name, "Sodium");
        assert_eq!(parsed.filename, "sodium-0.5.8.jar");
        assert_eq!(parsed.provider, "modrinth");
        assert_eq!(parsed.project_id, "AANobbMI");
        assert!(parsed.lock_update);

        let cf = PwTomlMetadata {
            slug: "jei".into(),
            name: "Just Enough Items".into(),
            filename: "jei.jar".into(),
            provider: "curseforge".into(),
            project_id: "238222".into(),
            version_id: "5101361".into(),
            ..Default::default()
        };
        let cf_path = write_pw_toml(dir.path(), &cf)?;
        let cf_parsed = parse_pw_toml("jei.pw.toml", &fs::read_to_string(cf_path)?);
        assert_eq!(cf_parsed.provider, "curseforge");
        assert_eq!(cf_parsed.project_id, "238222");
        assert_eq!(cf_parsed.version_id, "5101361");
        Ok(())
    }

    #[test]
    fn scans_pack_mcmeta_and_toggles_and_exports_all_formats() -> Result<()> {
        let dir = tempdir()?;
        let packs_dir = dir.path().join("resourcepacks");
        fs::create_dir_all(&packs_dir)?;
        let zip_path = packs_dir.join("Faithful.zip");
        {
            let mut zw = ZipWriter::new(File::create(&zip_path)?);
            let opts = SimpleFileOptions::default();
            zw.start_file("pack.mcmeta", opts)?;
            zw.write_all(r#"{"pack":{"pack_format":34,"description":"§aCrisp §lTextures"}}"#.as_bytes())?;
            zw.finish()?;
        }

        let scanned = scan_resources(&packs_dir, ResourceKind::ResourcePacks)?;
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].pack_format, "34");
        assert_eq!(scanned[0].formatted_pack_format(ResourceKind::ResourcePacks), "34 (1.21 - 1.21.1)");
        assert!(scanned[0].description.contains("§aCrisp"));
        assert!(scanned[0].enabled);

        assert!(ResourceKind::Mods.supports_image());
        assert!(ResourceKind::ResourcePacks.supports_image());
        assert!(!ResourceKind::ResourcePacks.default_hidden(ResourceColumn::Version));
        assert!(!ResourceKind::ShaderPacks.supports_image());
        assert!(!ResourceKind::ShaderPacks.default_hidden(ResourceColumn::Version));

        let disabled = toggle_resource_enabled(&zip_path, false)?;
        assert!(disabled.to_string_lossy().ends_with(".disabled"));
        let scanned_disabled = scan_resources(&packs_dir, ResourceKind::ResourcePacks)?;
        assert!(!scanned_disabled[0].enabled);

        let refs: Vec<&ResourceEntry> = scanned_disabled.iter().collect();
        let opts = ExportListOptions::default();
        assert!(export_mod_list(&refs, ExportListFormat::Html, &opts).contains("<ul>"));
        assert!(export_mod_list(&refs, ExportListFormat::Markdown, &opts).contains("- Faithful"));
        assert!(export_mod_list(&refs, ExportListFormat::Plaintext, &opts).contains("Faithful"));
        assert!(export_mod_list(&refs, ExportListFormat::Json, &opts).contains("Faithful"));
        assert!(export_mod_list(&refs, ExportListFormat::Csv, &opts).contains("Name,"));
        assert!(export_mod_list(&refs, ExportListFormat::Custom, &opts).contains("Faithful"));

        write_pw_toml(
            &packs_dir,
            &PwTomlMetadata {
                slug: "faithful-pw".into(),
                name: "Faithful Custom Name".into(),
                filename: "Faithful.zip".into(),
                provider: "modrinth".into(),
                project_id: "abc".into(),
                version_id: "def".into(),
                ..Default::default()
            },
        )?;
        let rescanned = scan_resources(&packs_dir, ResourceKind::ResourcePacks)?;
        assert_eq!(rescanned[0].name, "Faithful Custom Name");
        Ok(())
    }
}
