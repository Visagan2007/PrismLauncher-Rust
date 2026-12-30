use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256, Sha512};
use zip::ZipArchive;

use super::{Instance, read_config, write_atomic, write_config_value};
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

    pub(crate) fn accepts_drop(self, path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|metadata| {
            super::archive::plain_copy_entry(&metadata)
                && ((metadata.is_dir() && !self.is_mod_like())
                    || (metadata.is_file() && path.file_name().is_some_and(|name| {
                        let name = name.to_string_lossy();
                        self.supports_file_name(name.strip_suffix(".disabled").unwrap_or(&name))
                    })))
        })
    }

    fn supports_file_name(self, name: &str) -> bool {
        Path::new(name).extension().and_then(|extension| extension.to_str())
            .is_some_and(|extension| self.extensions().iter().any(|supported| extension.eq_ignore_ascii_case(supported)))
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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PwTomlDependency {
    pub addon_id: String,
    pub dep_type: String,
    pub version: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResourceEntry {
    pub path: PathBuf,
    pub file_name: String,
    pub internal_id: String,
    pub name: String,
    pub version: String,
    pub pack_format: Option<ResourcePackFormat>,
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
    #[serde(serialize_with = "serialize_icon")]
    pub icon_png: Option<Arc<[u8]>>,
    pub requires_ids: Vec<String>,
    pub required_by_count: usize,
    pub meta: Option<PwTomlMetadata>,
}

type PackFormatVersion = (u32, u32);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourcePackFormat {
    Single(u32),
    Range { min: PackFormatVersion, max: PackFormatVersion },
}

impl ResourceEntry {
    pub(crate) fn matches_filter(&self, kind: ResourceKind, filter: &super::PathFilter) -> bool {
        if filter.is_match(&self.name)
            || filter.is_match(&self.file_name)
            || filter.is_match(self.effective_version())
        {
            return true;
        }
        if kind.is_mod_like() {
            return filter.is_match(&self.description)
                || self.authors.iter().any(|author| filter.is_match(author));
        }
        if !kind.all_columns().contains(&ResourceColumn::PackFormat) {
            return false;
        }
        if filter.is_match(&self.description) || filter.is_match(&self.formatted_pack_format(kind)) {
            return true;
        }
        let Some((min, max)) = self.pack_format_sort_key() else {
            return false;
        };
        [min, max].into_iter().any(|version| {
            let id = if version.1 == 0 {
                version.0.to_string()
            } else {
                format!("{}.{}", version.0, version.1)
            };
            filter.is_match(&id) || pack_format_bounds(kind, version).is_some_and(|(first, last)| {
                filter.is_match(first) || filter.is_match(last)
            })
        })
    }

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
        match &self.pack_format {
            Some(ResourcePackFormat::Single(id)) => match pack_format_bounds(kind, (*id, 0)) {
                Some((first, last)) => format!("{id} ({first} - {last})"),
                None => id.to_string(),
            },
            Some(ResourcePackFormat::Range { min, max }) => {
                let display = |(major, minor): PackFormatVersion| {
                    if minor == 0 { major.to_string() } else { format!("{major}.{minor}") }
                };
                let formats = format!("[{} - {}]", display(*min), display(*max));
                match (pack_format_bounds(kind, *min), pack_format_bounds(kind, *max)) {
                    (Some((first, _)), Some((_, last))) => format!("{formats} ({first} - {last})"),
                    _ => formats,
                }
            }
            None => "Unrecognized".to_owned(),
        }
    }

    pub fn pack_format_sort_key(&self) -> Option<(PackFormatVersion, PackFormatVersion)> {
        match &self.pack_format {
            Some(ResourcePackFormat::Single(id)) => Some(((*id, 0), (*id, 0))),
            Some(ResourcePackFormat::Range { min, max }) => Some((*min, *max)),
            None => None,
        }
    }
}

fn pack_format_bounds(kind: ResourceKind, version: PackFormatVersion) -> Option<(&'static str, &'static str)> {
    // Match the ResourcePack and DataPack format mappings in upstream Prism.
    const RESOURCE_FORMATS: &[(PackFormatVersion, &str, &str)] = &[
        ((1, 0), "1.6.1", "1.8.9"),
        ((2, 0), "1.9", "1.10.2"),
        ((3, 0), "1.11", "1.12.2"),
        ((4, 0), "1.13", "1.14.4"),
        ((5, 0), "1.15", "1.16.1"),
        ((6, 0), "1.16.2", "1.16.5"),
        ((7, 0), "1.17", "1.17.1"),
        ((8, 0), "1.18", "1.18.2"),
        ((9, 0), "1.19", "1.19.2"),
        ((11, 0), "22w42a", "22w44a"),
        ((12, 0), "1.19.3", "1.19.3"),
        ((13, 0), "1.19.4", "1.19.4"),
        ((14, 0), "23w14a", "23w16a"),
        ((15, 0), "1.20", "1.20.1"),
        ((16, 0), "23w31a", "23w31a"),
        ((17, 0), "23w32a", "1.20.2-pre1"),
        ((18, 0), "1.20.2", "1.20.2"),
        ((19, 0), "23w42a", "23w42a"),
        ((20, 0), "23w43a", "23w44a"),
        ((21, 0), "23w45a", "23w46a"),
        ((22, 0), "1.20.3", "1.20.4"),
        ((24, 0), "24w03a", "24w04a"),
        ((25, 0), "24w05a", "24w05b"),
        ((26, 0), "24w06a", "24w07a"),
        ((28, 0), "24w09a", "24w10a"),
        ((29, 0), "24w11a", "24w11a"),
        ((30, 0), "24w12a", "24w12a"),
        ((31, 0), "24w13a", "1.20.5-pre3"),
        ((32, 0), "1.20.5", "1.20.6"),
        ((33, 0), "24w18a", "24w20a"),
        ((34, 0), "1.21", "1.21.1"),
        ((35, 0), "24w33a", "24w33a"),
        ((36, 0), "24w34a", "24w35a"),
        ((37, 0), "24w36a", "24w36a"),
        ((38, 0), "24w37a", "24w37a"),
        ((39, 0), "24w38a", "24w39a"),
        ((40, 0), "24w40a", "24w40a"),
        ((41, 0), "1.21.2-pre1", "1.21.2-pre2"),
        ((42, 0), "1.21.2", "1.21.3"),
        ((43, 0), "24w44a", "24w44a"),
        ((44, 0), "24w45a", "24w45a"),
        ((45, 0), "24w46a", "24w46a"),
        ((46, 0), "1.21.4", "1.21.4"),
        ((47, 0), "25w02a", "25w02a"),
        ((48, 0), "25w03a", "25w03a"),
        ((49, 0), "25w04a", "25w04a"),
        ((50, 0), "25w05a", "25w05a"),
        ((51, 0), "25w06a", "25w06a"),
        ((52, 0), "25w07a", "25w07a"),
        ((53, 0), "25w08a", "25w09b"),
        ((54, 0), "25w10a", "25w10a"),
        ((55, 0), "1.21.5", "1.21.5"),
        ((56, 0), "25w15a", "25w15a"),
        ((57, 0), "25w16a", "25w16a"),
        ((58, 0), "25w17a", "25w17a"),
        ((59, 0), "25w18a", "25w18a"),
        ((60, 0), "25w19a", "25w19a"),
        ((61, 0), "25w20a", "25w20a"),
        ((62, 0), "25w21a", "25w21a"),
        ((63, 0), "1.21.6", "1.21.6"),
        ((64, 0), "1.21.7", "1.21.8"),
        ((65, 0), "25w31a", "25w31a"),
        ((65, 1), "25w32a", "25w32a"),
        ((65, 2), "25w33a", "25w33a"),
        ((66, 0), "25w34a", "25w34b"),
        ((67, 0), "25w35a", "25w35a"),
        ((68, 0), "25w36a", "25w36b"),
        ((69, 0), "1.21.9", "1.21.10"),
        ((70, 0), "25w41a", "25w41a"),
        ((70, 1), "25w42a", "25w42a"),
        ((71, 0), "25w43a", "25w43a"),
        ((72, 0), "25w44a", "25w44a"),
        ((73, 0), "25w45a", "25w45a"),
        ((74, 0), "25w46a", "25w46a"),
        ((75, 0), "1.21.11", "1.21.11"),
        ((76, 0), "26.1-snap1", "26.1-snap1"),
        ((77, 0), "26.1-snap2", "26.1-snap2"),
        ((78, 0), "26.1-snap3", "26.1-snap3"),
        ((78, 1), "26.1-snap4", "26.1-snap4"),
        ((79, 0), "26.1-snap5", "26.1-snap5"),
        ((80, 0), "26.1-snap6", "26.1-snap6"),
        ((81, 0), "26.1-snap7", "26.1-snap7"),
        ((81, 1), "26.1-snap8", "26.1-snap9"),
        ((82, 0), "26.1-snap10", "26.1-snap10"),
        ((83, 0), "26.1-snap11", "26.1-snap11"),
    ];
    const DATA_FORMATS: &[(PackFormatVersion, &str, &str)] = &[
        ((4, 0), "1.13", "1.14.4"),
        ((5, 0), "1.15", "1.16.1"),
        ((6, 0), "1.16.2", "1.16.5"),
        ((7, 0), "1.17", "1.17.1"),
        ((8, 0), "1.18", "1.18.1"),
        ((9, 0), "1.18.2", "1.18.2"),
        ((10, 0), "1.19", "1.19.3"),
        ((11, 0), "23w03a", "23w05a"),
        ((12, 0), "1.19.4", "1.19.4"),
        ((13, 0), "23w12a", "23w14a"),
        ((14, 0), "23w16a", "23w17a"),
        ((15, 0), "1.20", "1.20.1"),
        ((16, 0), "23w31a", "23w31a"),
        ((17, 0), "23w32a", "23w35a"),
        ((18, 0), "1.20.2", "1.20.2"),
        ((19, 0), "23w40a", "23w40a"),
        ((20, 0), "23w41a", "23w41a"),
        ((21, 0), "23w42a", "23w42a"),
        ((22, 0), "23w43a", "23w43b"),
        ((23, 0), "23w44a", "23w44a"),
        ((24, 0), "23w45a", "23w45a"),
        ((25, 0), "23w46a", "23w46a"),
        ((26, 0), "1.20.3", "1.20.4"),
        ((27, 0), "23w51a", "23w51b"),
        ((28, 0), "24w03a", "24w03b"),
        ((29, 0), "24w04a", "24w04a"),
        ((30, 0), "24w05a", "24w05b"),
        ((31, 0), "24w06a", "24w06a"),
        ((32, 0), "24w07a", "24w07a"),
        ((33, 0), "24w09a", "24w09a"),
        ((34, 0), "24w10a", "24w10a"),
        ((35, 0), "24w11a", "24w11a"),
        ((36, 0), "24w12a", "24w12a"),
        ((37, 0), "24w13a", "24w13a"),
        ((38, 0), "24w14a", "24w14a"),
        ((39, 0), "1.20.5-pre1", "1.20.5-pre1"),
        ((40, 0), "1.20.5-pre2", "1.20.5-pre2"),
        ((41, 0), "1.20.5", "1.20.6"),
        ((42, 0), "24w18a", "24w18a"),
        ((43, 0), "24w19a", "24w19b"),
        ((44, 0), "24w20a", "24w20a"),
        ((45, 0), "24w21a", "24w21b"),
        ((46, 0), "1.21-pre1", "1.21-pre1"),
        ((47, 0), "1.21-pre2", "1.21-pre2"),
        ((48, 0), "1.21", "1.21.1"),
        ((49, 0), "24w33a", "24w33a"),
        ((50, 0), "24w34a", "24w34a"),
        ((51, 0), "24w35a", "24w35a"),
        ((52, 0), "24w36a", "24w36a"),
        ((53, 0), "24w37a", "24w37a"),
        ((54, 0), "24w38a", "24w38a"),
        ((55, 0), "24w39a", "24w39a"),
        ((56, 0), "24w40a", "24w40a"),
        ((57, 0), "1.21.2", "1.21.3"),
        ((58, 0), "24w44a", "24w44a"),
        ((59, 0), "24w45a", "24w45a"),
        ((60, 0), "24w46a", "1.21.4-pre1"),
        ((61, 0), "1.21.4", "1.21.4"),
        ((62, 0), "25w02a", "25w02a"),
        ((63, 0), "25w03a", "25w03a"),
        ((64, 0), "25w04a", "25w04a"),
        ((65, 0), "25w05a", "25w05a"),
        ((66, 0), "25w06a", "25w06a"),
        ((67, 0), "25w07a", "25w07a"),
        ((68, 0), "25w08a", "25w08a"),
        ((69, 0), "25w09a", "25w09b"),
        ((70, 0), "25w10a", "1.21.5-pre1"),
        ((71, 0), "1.21.5", "1.21.5"),
        ((72, 0), "25w15a", "25w15a"),
        ((73, 0), "25w16a", "25w16a"),
        ((74, 0), "25w17a", "25w17a"),
        ((75, 0), "25w18a", "25w18a"),
        ((76, 0), "25w19a", "25w19a"),
        ((77, 0), "25w20a", "25w20a"),
        ((78, 0), "25w21a", "25w21a"),
        ((79, 0), "1.21.6-pre1", "1.21.6-pre2"),
        ((80, 0), "1.21.6", "1.21.6"),
        ((81, 0), "1.21.7", "1.21.8"),
        ((82, 0), "25w31a", "25w31a"),
        ((83, 0), "25w32a", "25w32a"),
        ((83, 1), "25w33a", "25w33a"),
        ((84, 0), "25w34a", "25w34b"),
        ((85, 0), "25w35a", "25w35a"),
        ((86, 0), "25w36a", "25w36b"),
        ((87, 0), "25w37a", "1.21.9-pre1"),
        ((87, 1), "1.21.9-pre1", "1.21.9-pre1"),
        ((88, 0), "1.21.9", "1.21.10"),
        ((89, 0), "25w41a", "25w41a"),
        ((90, 0), "25w42a", "25w42a"),
        ((91, 0), "25w43a", "25w43a"),
        ((92, 0), "25w44a", "25w44a"),
        ((93, 0), "25w45a", "25w45a"),
        ((93, 1), "25w46a", "25w46a"),
        ((94, 0), "1.21.11-pre1", "1.21.11-pre3"),
        ((94, 1), "1.21.11-pre4", "1.21.11"),
        ((95, 0), "26.1-snap1", "26.1-snap1"),
        ((96, 0), "26.1-snap2", "26.1-snap2"),
        ((97, 0), "26.1-snap3", "26.1-snap3"),
        ((97, 1), "26.1-snap4", "26.1-snap4"),
        ((98, 0), "26.1-snap5", "26.1-snap5"),
        ((99, 0), "26.1-snap6", "26.1-snap6"),
        ((99, 1), "26.1-snap7", "26.1-snap7"),
        ((99, 2), "26.1-snap8", "26.1-snap9"),
        ((99, 3), "26.1-snap10", "26.1-snap10"),
        ((100, 0), "26.1-snap11", "26.1-snap11"),
    ];
    let table = if kind == ResourceKind::DataPacks { DATA_FORMATS } else { RESOURCE_FORMATS };
    table.iter().find(|(format, _, _)| *format == version).map(|(_, first, last)| (*first, *last))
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
    if content.contains("x-prismlauncher-dependencies")
        && let Ok(table) = content.parse::<toml_edit::DocumentMut>()
        && let Some(dependencies) = table.get("x-prismlauncher-dependencies")
    {
        let parse = |table: &dyn toml_edit::TableLike| Some(PwTomlDependency {
            addon_id: table.get("addonId")?.as_str()?.to_owned(),
            dep_type: table.get("type")?.as_str()?.to_ascii_lowercase(),
            version: table.get("version").and_then(toml_edit::Item::as_str).unwrap_or_default().to_owned(),
        });
        if let Some(tables) = dependencies.as_array_of_tables() {
            meta.dependencies = tables.iter().filter_map(|table| parse(table)).collect();
        } else if let Some(array) = dependencies.as_array() {
            meta.dependencies = array.iter().filter_map(|value| parse(value.as_inline_table()?)).collect();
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

    for dependency in &meta.dependencies {
        out.push_str("\n[[x-prismlauncher-dependencies]]\n");
        out.push_str(&format!("addonId = {}\n", escape_toml_str(&dependency.addon_id)));
        out.push_str(&format!("type = {}\n", escape_toml_str(&dependency.dep_type)));
        if !dependency.version.is_empty() {
            out.push_str(&format!("version = {}\n", escape_toml_str(&dependency.version)));
        }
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
    let target = pw_toml_path(folder, &meta.slug)?;
    fs::create_dir_all(folder.join(".index"))?;
    write_atomic(&target, serialize_pw_toml(meta).as_bytes())?;
    Ok(target)
}

pub(super) fn pw_toml_path(folder: &Path, slug: &str) -> Result<PathBuf> {
    let slug = slug.trim();
    let slug = slug.strip_suffix(".pw.toml").unwrap_or(slug);
    ensure!(
        !slug.is_empty() && !slug.contains(['/', '\\']),
        "Invalid metadata slug"
    );
    Ok(folder.join(".index").join(format!("{slug}.pw.toml")))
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
    read_bytes_limited(entry, limit)
}

fn read_bytes_limited(reader: impl Read, limit: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn read_resource_file(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > limit {
        return None;
    }
    read_bytes_limited(file, limit)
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

fn downscale_icon_png(raw: Vec<u8>) -> Option<Vec<u8>> {
    if raw.is_empty() {
        return None;
    }
    const MAX_ICON_EDGE: u32 = 48;
    const MAX_PASSTHROUGH_BYTES: usize = 16 * 1024;
    if let Ok(img) = image::load_from_memory(&raw) {
        if img.width() <= MAX_ICON_EDGE && img.height() <= MAX_ICON_EDGE && raw.len() <= MAX_PASSTHROUGH_BYTES {
            return Some(raw);
        }
        let thumb = img.thumbnail(MAX_ICON_EDGE, MAX_ICON_EDGE);
        let mut encoded = Vec::new();
        if thumb
            .write_to(&mut std::io::Cursor::new(&mut encoded), image::ImageFormat::Png)
            .is_ok()
        {
            return Some(encoded);
        }
    }
    (raw.len() <= 64 * 1024).then_some(raw)
}

fn inspect_jar_extra_archive<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    fabric: Option<&str>,
) -> (
    String,
    String,
    Vec<String>,
    Option<Vec<u8>>,
    Vec<String>,
) {
    let mut homepage = String::new();
    let mut issues = String::new();
    let mut licenses = Vec::new();
    let mut icon_png = None;
    let mut requires_ids = Vec::new();

    if let Some(content) = fabric
        && let Ok(v) = serde_json::from_str::<Value>(content)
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
            icon_png = read_zip_bytes_limited(zip, icon_path.trim_start_matches('/'), MAX_ICON_READ)
                .and_then(downscale_icon_png);
        }
    } else if let Some(content) = mod_meta::read_bounded_meta_entry(zip, "quilt.mod.json")
        && let Ok(v) = serde_json::from_str::<Value>(&content)
        && let Some(meta) = v.get("quilt_loader").and_then(|q| q.get("metadata"))
    {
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
            icon_png = read_zip_bytes_limited(zip, icon_path.trim_start_matches('/'), MAX_ICON_READ)
                .and_then(downscale_icon_png);
        }
    }

    (homepage, issues, licenses, icon_png, requires_ids)
}

fn read_pack_metadata(raw: &[u8]) -> Option<(String, Option<ResourcePackFormat>)> {
    fn unsigned(value: &Value) -> Option<u32> {
        u32::try_from(value.as_u64()?).ok()
    }

    fn version(value: &Value) -> Option<PackFormatVersion> {
        let (major, minor) = match value.as_array().map(Vec::as_slice) {
            Some([major]) => (unsigned(major)?, 0),
            Some([major, minor]) => (unsigned(major)?, unsigned(minor)?),
            Some(_) => return None,
            None => (unsigned(value)?, 0),
        };
        (major > 0).then_some((major, minor))
    }

    let meta: Value = serde_json::from_slice(raw).ok()?;
    let pack = meta.get("pack")?.as_object()?;
    let description = pack.get("description").map(extract_mc_text_json).unwrap_or_default();
    let format = pack.get("pack_format").and_then(unsigned).filter(|id| *id > 0)
        .map(ResourcePackFormat::Single)
        .or_else(|| {
            let min = version(pack.get("min_format")?)?;
            let max = version(pack.get("max_format")?)?;
            (min <= max).then_some(ResourcePackFormat::Range { min, max })
        });
    Some((description, format))
}

fn inspect_pack_archive(path: &Path, is_dir: bool) -> (String, Option<ResourcePackFormat>, Option<Vec<u8>>, bool) {

    if is_dir {
        let (desc, format) = read_resource_file(&path.join("pack.mcmeta"), MAX_META_READ)
            .and_then(|raw| read_pack_metadata(&raw)).unwrap_or_default();
        let icon =
            read_resource_file(&path.join("pack.png"), MAX_ICON_READ).and_then(downscale_icon_png);
        return (desc, format, icon, false);
    }

    let Ok(file) = File::open(path) else {
        return (String::new(), None, None, false);
    };
    let hard_linked = crate::system::filesystem::has_multiple_hard_links_file(&file);
    let Ok(mut zip) = ZipArchive::new(BufReader::new(file)) else {
        return (String::new(), None, None, hard_linked);
    };
    let (desc, format) = read_zip_bytes_limited(&mut zip, "pack.mcmeta", MAX_META_READ)
        .and_then(|raw| read_pack_metadata(&raw)).unwrap_or_default();
    let icon = read_zip_bytes_limited(&mut zip, "pack.png", MAX_ICON_READ).and_then(downscale_icon_png);
    (desc, format, icon, hard_linked)
}

const RESOURCE_CACHE_SCHEMA_VERSION: u32 = 4;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PackFileStamp {
    size: u64,
    modified: (u64, u32),
}

impl PackFileStamp {
    fn read(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        metadata.is_file().then(|| Self {
            size: metadata.len(),
            modified: system_time_parts(metadata.modified().ok()),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceFileStamp {
    pub file_name: String,
    pub base_name_lower: String,
    pub enabled: bool,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size_bytes: u64,
    pub modified_secs: u64,
    pub modified_subsec_nanos: u32,
    pack_files: Option<[Option<PackFileStamp>; 2]>,
}

impl ResourceFileStamp {
    fn archive_name(&self) -> &str {
        self.file_name
            .strip_suffix(".disabled")
            .unwrap_or(&self.file_name)
    }

    fn archive_matches(&self, other: &Self) -> bool {
        self.archive_name() == other.archive_name()
            && self.is_dir == other.is_dir
            && self.is_symlink == other.is_symlink
            && self.size_bytes == other.size_bytes
            && self.modified_secs == other.modified_secs
            && self.modified_subsec_nanos == other.modified_subsec_nanos
            && self.pack_files == other.pack_files
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedResourceRecord {
    pub stamp: ResourceFileStamp,
    pub raw_name: String,
    pub raw_version: String,
    pub entry: ResourceEntry,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CachedIndexTomlRecord {
    file_name: String,
    size_bytes: u64,
    modified_secs: u64,
    modified_subsec_nanos: u32,
    meta: PwTomlMetadata,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ResourceCacheSnapshot {
    version: u32,
    kind_id: String,
    // Keep the flat v4 layout. Serde flatten buffers every icon byte as a
    // separate intermediate value before deserializing the records.
    records: Vec<CachedResourceRecord>,
    index_records: Vec<CachedIndexTomlRecord>,
}

impl ResourceCacheSnapshot {
    fn into_cache(self) -> ResourceScanCache {
        ResourceScanCache { records: self.records, index_records: self.index_records }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ResourceScanCache {
    pub(crate) records: Vec<CachedResourceRecord>,
    index_records: Vec<CachedIndexTomlRecord>,
}

pub struct ResourceScanOutcome {
    pub entries: Vec<ResourceEntry>,
    pub cache: ResourceScanCache,
    pub symlink_paths: HashSet<PathBuf>,
    pub parsed_count: usize,
    pub cached_count: usize,
    pub unresolved_paths: Vec<PathBuf>,
    pub cache_dirty: bool,
}

pub fn resource_cache_file(cache_root: &Path, folder: &Path, kind: ResourceKind) -> PathBuf {
    let mut hasher = Sha256::new();
    let canonical = folder.canonicalize().unwrap_or_else(|_| folder.to_path_buf());
    hasher.update(canonical.to_string_lossy().as_bytes());
    hasher.update(b"::");
    hasher.update(kind.id().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    cache_root.join("resources").join(format!("{hex}.json"))
}

fn system_time_parts(time: Option<std::time::SystemTime>) -> (u64, u32) {
    time.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or((0, 0), |d| (d.as_secs(), d.subsec_nanos()))
}

fn read_resource_disk_cache(path: &Path, kind: ResourceKind) -> Option<ResourceScanCache> {
    let raw = fs::read_to_string(path).ok()?;
    let snap: ResourceCacheSnapshot = serde_json::from_str(&raw).ok()?;
    if snap.version != RESOURCE_CACHE_SCHEMA_VERSION || snap.kind_id != kind.id() {
        return None;
    }
    Some(snap.into_cache())
}

fn serialize_icon<S: serde::Serializer>(
    icon: &Option<Arc<[u8]>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if !serializer.is_human_readable() {
        return icon.serialize(serializer);
    }
    match icon {
        Some(bytes) => serializer.serialize_bytes(bytes),
        None => serializer.serialize_none(),
    }
}

// The v4 cache stores icons as decimal JSON arrays. Encode a whole icon at
// once instead of calling the serializer for every byte of every thumbnail.
#[derive(Default)]
struct ResourceCacheFormat {
    buffer: Vec<u8>,
}

impl serde_json::ser::Formatter for ResourceCacheFormat {
    fn write_byte_array<W: std::io::Write + ?Sized>(&mut self, writer: &mut W, data: &[u8]) -> std::io::Result<()> {
        // Bound scratch space even if a cache from disk contains an oversized icon.
        if data.len() > 64 * 1024 {
            return serde_json::ser::CompactFormatter.write_byte_array(writer, data);
        }
        static DECIMAL: std::sync::LazyLock<[([u8; 4], usize); 256]> = std::sync::LazyLock::new(|| {
            std::array::from_fn(|i| {
                let text = format!("{i},");
                let mut digits = [0; 4];
                digits[..text.len()].copy_from_slice(text.as_bytes());
                (digits, text.len())
            })
        });
        let decimal = &*DECIMAL;
        let buffer = &mut self.buffer;
        buffer.resize(2 + 4 * data.len(), 0);
        buffer[0] = b'[';
        let mut end = 1;
        for &byte in data {
            // A fixed-size copy is sufficient for up to three digits and a comma.
            // The next byte overwrites any unused padding.
            let (digits, len) = decimal[byte as usize];
            buffer[end..end + 4].copy_from_slice(&digits);
            end += len;
        }
        if !data.is_empty() {
            end -= 1; // Replace the final comma.
        }
        buffer[end] = b']';
        writer.write_all(&buffer[..=end])
    }
}

fn write_resource_disk_cache(path: &Path, snap: &ResourceCacheSnapshot) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let mut bytes = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut bytes, ResourceCacheFormat::default());
    if snap.serialize(&mut serializer).is_err() {
        return;
    }
    if let Ok(mut tmp) = tempfile::NamedTempFile::new_in(parent) {
        use std::io::Write as _;
        if tmp.write_all(&bytes).is_ok() {
            let _ = tmp.persist(path);
        }
    }
}

pub(super) fn installed_resource_index(folder: &Path) -> HashMap<String, PwTomlMetadata> {
    load_index_map_cached(folder, &[]).0
}

fn load_index_map_cached(
    folder: &Path,
    prev_index: &[CachedIndexTomlRecord],
) -> (HashMap<String, PwTomlMetadata>, Vec<CachedIndexTomlRecord>, bool) {
    let mut map = HashMap::new();
    let mut records = Vec::new();
    let index_dir = folder.join(".index");
    let Ok(entries) = fs::read_dir(&index_dir) else {
        return (map, records, !prev_index.is_empty());
    };
    let prev_map: HashMap<&str, &CachedIndexTomlRecord> = prev_index
        .iter()
        .map(|rec| (rec.file_name.as_str(), rec))
        .collect();
    let mut dirty = false;

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".pw.toml") {
            continue;
        }
        let Ok(meta_fs) = entry.metadata() else {
            continue;
        };
        if !meta_fs.is_file() {
            continue;
        }
        let size_bytes = meta_fs.len();
        let (modified_secs, modified_subsec_nanos) = system_time_parts(meta_fs.modified().ok());
        let parsed = if let Some(prev) = prev_map.get(name.as_str())
            && prev.size_bytes == size_bytes
            && prev.modified_secs == modified_secs
            && prev.modified_subsec_nanos == modified_subsec_nanos
        {
            prev.meta.clone()
        } else {
            dirty = true;
            let Some(raw) = read_resource_file(&entry.path(), MAX_META_READ)
                .and_then(|bytes| String::from_utf8(bytes).ok())
            else {
                continue;
            };
            parse_pw_toml(&name, &raw)
        };
        if !parsed.filename.is_empty() {
            map.insert(parsed.filename.to_ascii_lowercase(), parsed.clone());
        }
        records.push(CachedIndexTomlRecord {
            file_name: name,
            size_bytes,
            modified_secs,
            modified_subsec_nanos,
            meta: parsed,
        });
    }
    if records.len() != prev_index.len() {
        dirty = true;
    }
    (map, records, dirty)
}

fn apply_pw_meta_overlay(
    entry: &mut ResourceEntry,
    raw_name: &str,
    raw_version: &str,
    base_name: &str,
    pw_meta: Option<PwTomlMetadata>,
) {
    let mut name = raw_name.to_owned();
    let mut version = raw_version.to_owned();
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
    if entry.description.is_empty() && name.is_empty() {
        name = base_name.to_owned();
    }
    entry.name = name;
    entry.version = version;
    entry.meta = pw_meta;
}

fn base_stem_for_file(base_name: &str, is_dir: bool) -> String {
    if is_dir {
        base_name.to_owned()
    } else {
        Path::new(base_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(base_name)
            .to_owned()
    }
}

fn inspect_uncached_resource(
    path: PathBuf,
    kind: ResourceKind,
    stamp: &ResourceFileStamp,
    base_name: &str,
    modified: String,
    modified_epoch: u64,
    pw_meta: Option<PwTomlMetadata>,
) -> CachedResourceRecord {
    let stem = base_stem_for_file(base_name, stamp.is_dir);
    let (
        internal_id,
        raw_name,
        raw_version,
        pack_format,
        authors,
        description,
        homepage,
        issue_tracker,
        licenses,
        icon_png,
        requires_ids,
        hard_linked,
    ) = if kind.is_mod_like() {
        if let Ok(file) = File::open(&path) {
            let hard_linked = crate::system::filesystem::has_multiple_hard_links_file(&file);
            if let Ok(mut zip) = ZipArchive::new(BufReader::new(file)) {
                let fabric = mod_meta::read_bounded_meta_entry(&mut zip, "fabric.mod.json");
                let (id, jname, jver, jdesc, jauthors, _loader) =
                    mod_meta::inspect_jar_with_fabric(&mut zip, &path, fabric.as_deref())
                        .unwrap_or_else(|_| (stem.clone(), stem.clone(), String::new(), String::new(), Vec::new(), String::new()));
                let (homepage, issues, licenses, icon, reqs) =
                    inspect_jar_extra_archive(&mut zip, fabric.as_deref());
                (
                    id,
                    jname,
                    jver,
                    None,
                    jauthors,
                    jdesc,
                    homepage,
                    issues,
                    licenses,
                    icon,
                    reqs,
                    hard_linked,
                )
            } else {
                (
                    stem.clone(),
                    stem,
                    String::new(),
                    None,
                    Vec::new(),
                    String::new(),
                    String::new(),
                    String::new(),
                    Vec::new(),
                    None,
                    Vec::new(),
                    hard_linked,
                )
            }
        } else {
            (
                stem.clone(),
                stem,
                String::new(),
                None,
                Vec::new(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
                None,
                Vec::new(),
                false,
            )
        }
    } else {
        let (desc, pfmt, icon, hard_linked) = inspect_pack_archive(&path, stamp.is_dir);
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
            hard_linked,
        )
    };

    let mut entry = ResourceEntry {
        path,
        file_name: stamp.file_name.clone(),
        internal_id,
        name: raw_name.clone(),
        version: raw_version.clone(),
        pack_format,
        modified,
        modified_epoch,
        size_bytes: stamp.size_bytes,
        enabled: stamp.enabled,
        is_dir: stamp.is_dir,
        hard_linked,
        authors,
        description,
        homepage,
        issue_tracker,
        licenses,
        icon_png: icon_png.map(Arc::from),
        requires_ids,
        required_by_count: 0,
        meta: None,
    };
    apply_pw_meta_overlay(&mut entry, &raw_name, &raw_version, base_name, pw_meta);
    CachedResourceRecord {
        stamp: stamp.clone(),
        raw_name,
        raw_version,
        entry,
    }
}

pub fn scan_resources_cached(
    folder: &Path,
    kind: ResourceKind,
    cache_root: Option<&Path>,
    previous: Option<&ResourceScanCache>,
    max_sync_parse: Option<usize>,
) -> Result<ResourceScanOutcome> {
    scan_resources_with_cancel(folder, kind, cache_root, previous, max_sync_parse, None)
}

pub(crate) fn scan_resources_with_cancel(
    folder: &Path,
    kind: ResourceKind,
    cache_root: Option<&Path>,
    previous: Option<&ResourceScanCache>,
    max_sync_parse: Option<usize>,
    cancelled: Option<&std::sync::atomic::AtomicBool>,
) -> Result<ResourceScanOutcome> {
    scan_resource_directory(folder, kind, cache_root, previous, max_sync_parse, cancelled, false)?
        .context("Missing full resource scan")
}

/// A completed editor tab already owns the sorted entries and dependency counts.
/// Return None only when that snapshot can be kept in its entirety.
pub(crate) fn refresh_resource_tab(
    folder: &Path,
    kind: ResourceKind,
    cache_root: Option<&Path>,
    previous: &ResourceScanCache,
) -> Result<Option<ResourceScanOutcome>> {
    scan_resource_directory(folder, kind, cache_root, Some(previous), None, None, true)
}

fn scan_resource_directory(
    folder: &Path,
    kind: ResourceKind,
    cache_root: Option<&Path>,
    previous: Option<&ResourceScanCache>,
    max_sync_parse: Option<usize>,
    cancelled: Option<&std::sync::atomic::AtomicBool>,
    refresh: bool,
) -> Result<Option<ResourceScanOutcome>> {
    let check_cancelled = || {
        ensure!(
            !cancelled.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire)),
            "Launch was canceled"
        );
        Ok::<(), anyhow::Error>(())
    };
    check_cancelled()?;
    let dir_entries = match fs::read_dir(folder) {
        Ok(e) => e,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Some(ResourceScanOutcome {
                entries: Vec::new(),
                cache: ResourceScanCache::default(),
                symlink_paths: HashSet::new(),
                parsed_count: 0,
                cached_count: 0,
                unresolved_paths: Vec::new(),
                cache_dirty: false,
            }));
        }
        Err(err) => return Err(err).with_context(|| format!("Reading {}", folder.display())),
    };

    let disk_cache_path = cache_root.map(|root| resource_cache_file(root, folder, kind));
    let disk_snapshot = if previous.is_none() {
        disk_cache_path
            .as_deref()
            .and_then(|path| read_resource_disk_cache(path, kind))
    } else {
        None
    };

    let previous = previous.or(disk_snapshot.as_ref());
    let prev_records_slice = previous.map_or(&[][..], |cache| cache.records.as_slice());
    let prev_index_slice = previous.map_or(&[][..], |cache| cache.index_records.as_slice());

    let (index_map, index_records, index_dirty) = load_index_map_cached(folder, prev_index_slice);

    let mut remaining = prev_records_slice;
    let mut prev_buckets: HashMap<&str, Vec<&CachedResourceRecord>> = HashMap::new();

    // Defer copying cached entries (including icons) until a change is known.
    let capacity = if refresh { 0 } else { prev_records_slice.len() };
    let mut resolved_records = Vec::with_capacity(capacity);
    let mut all_entries = Vec::with_capacity(capacity);
    let mut unchanged = Vec::with_capacity(if refresh { prev_records_slice.len() } else { 0 });
    let mut symlink_paths = HashSet::new();
    let mut unresolved_paths = Vec::new();
    let mut inspections = Vec::new();
    let mut cached_count = 0usize;
    let mut cache_dirty = index_dirty;

    for entry in dir_entries.flatten() {
        check_cancelled()?;
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let is_symlink = entry.file_type().is_ok_and(|ft| ft.is_symlink());
        let Ok(meta_fs) = (if is_symlink {
            fs::metadata(&path)
        } else {
            entry.metadata()
        }) else {
            continue;
        };
        let is_dir = meta_fs.is_dir();
        if kind.is_mod_like() && is_dir {
            continue;
        }
        let enabled = !file_name.ends_with(".disabled");
        let base_name = file_name.strip_suffix(".disabled").unwrap_or(&file_name);
        if !is_dir && !kind.supports_file_name(base_name) {
            continue;
        }

        if is_symlink {
            symlink_paths.insert(path.clone());
        }

        let size_bytes = if is_dir { 0 } else { meta_fs.len() };
        let modified_time = meta_fs.modified().ok();
        let (modified_secs, modified_subsec_nanos) = system_time_parts(modified_time);
        let modified_epoch = modified_secs;
        let modified = || {
            modified_time
                .map(super::format_system_time_compat)
                .unwrap_or_else(|| "-".into())
        };
        let base_name_lower = base_name.to_ascii_lowercase();
        let pw_meta = index_map.get(&base_name_lower);

        let stamp = ResourceFileStamp {
            file_name,
            base_name_lower,
            enabled,
            is_dir,
            is_symlink,
            size_bytes,
            modified_secs,
            modified_subsec_nanos,
            pack_files: is_dir.then(|| {
                ["pack.mcmeta", "pack.png"].map(|name| PackFileStamp::read(&path.join(name)))
            }),
        };

        let order = all_entries.len() + inspections.len() + unchanged.len();
        // Records follow directory order. Consume an unchanged prefix directly,
        // then use the usual toggle-aware lookup for the rest in any order.
        let cached_rec = if let Some((first, rest)) = remaining.split_first() && first.stamp == stamp {
            remaining = rest;
            Some(first)
        } else {
            if !remaining.is_empty() {
                prev_buckets.reserve(remaining.len());
                for rec in remaining {
                    prev_buckets.entry(&rec.stamp.base_name_lower).or_default().push(rec);
                }
                remaining = &[];
            }
            prev_buckets.get_mut(stamp.base_name_lower.as_str()).and_then(|bucket| {
                let exact = bucket
                    .iter()
                    .position(|r| r.stamp.enabled == enabled && stamp.archive_matches(&r.stamp));
                let pos =
                    exact.or_else(|| bucket.iter().position(|r| stamp.archive_matches(&r.stamp)));
                pos.map(|idx| bucket.swap_remove(idx))
            })
        };

        if let Some(cached_rec) = cached_rec {
            if cached_rec.stamp != stamp || cached_rec.entry.meta.as_ref() != pw_meta || cached_rec.entry.path != path {
                cache_dirty = true;
            } else if refresh {
                unchanged.push((order, cached_rec));
                cached_count += 1;
                continue;
            }
            let mut rec = cached_rec.clone();
            rec.stamp = stamp;
            rec.entry.path = path;
            rec.entry.file_name.clone_from(&rec.stamp.file_name);
            rec.entry.enabled = enabled;
            rec.entry.size_bytes = size_bytes;
            apply_pw_meta_overlay(
                &mut rec.entry, &rec.raw_name, &rec.raw_version, rec.stamp.archive_name(), pw_meta.cloned(),
            );
            all_entries.push((order, rec.entry.clone()));
            resolved_records.push((order, rec));
            cached_count += 1;
        } else if max_sync_parse.is_some_and(|limit| inspections.len() >= limit) {
            let base_name = stamp.archive_name().to_owned();
            let stem = base_stem_for_file(&base_name, is_dir);
            let mut stub = ResourceEntry {
                path: path.clone(),
                file_name: stamp.file_name,
                internal_id: stem.clone(),
                name: stem.clone(),
                version: String::new(),
                pack_format: None,
                modified: modified(),
                modified_epoch,
                size_bytes,
                enabled,
                is_dir,
                hard_linked: false,
                authors: Vec::new(),
                description: String::new(),
                homepage: String::new(),
                issue_tracker: String::new(),
                licenses: Vec::new(),
                icon_png: None,
                requires_ids: Vec::new(),
                required_by_count: 0,
                meta: None,
            };
            apply_pw_meta_overlay(&mut stub, &stem, "", &base_name, pw_meta.cloned());
            all_entries.push((order, stub));
            unresolved_paths.push(path);
            cache_dirty = true;
        } else {
            let base_name = stamp.archive_name().to_owned();
            inspections.push((order, path, stamp, base_name, modified(), modified_epoch, pw_meta.cloned()));
            cache_dirty = true;
        }
    }

    if !remaining.is_empty() || prev_buckets.values().any(|bucket| !bucket.is_empty()) {
        cache_dirty = true;
    }
    if refresh && !cache_dirty {
        return Ok(None);
    }
    if !unchanged.is_empty() {
        all_entries.reserve(unchanged.len() + inspections.len());
        resolved_records.reserve(unchanged.len() + inspections.len());
        for (order, record) in unchanged {
            all_entries.push((order, record.entry.clone()));
            resolved_records.push((order, record.clone()));
        }
    }
    let parsed_count = inspections.len();
    let workers = if max_sync_parse.is_some() { 1 } else { crate::system::task_batch::limit() };
    let inspected = crate::system::task_batch::map(&inspections, workers,
        |(order, path, stamp, base_name, modified, modified_epoch, pw_meta)| {
            check_cancelled()?;
            Ok((*order, inspect_uncached_resource(
                path.clone(), kind, stamp, base_name, modified.clone(), *modified_epoch, pw_meta.clone(),
            )))
        }, |_| {},
    )?;
    check_cancelled()?;
    for (order, record) in inspected {
        all_entries.push((order, record.entry.clone()));
        resolved_records.push((order, record));
    }
    all_entries.sort_unstable_by_key(|(order, _)| *order);
    resolved_records.sort_unstable_by_key(|(order, _)| *order);
    let mut all_entries: Vec<_> = all_entries.into_iter().map(|(_, entry)| entry).collect();

    // Populate Reverse Required-By counts
    let id_set: BTreeMap<String, usize> = all_entries
        .iter()
        .enumerate()
        .map(|(i, it)| (it.internal_id.to_ascii_lowercase(), i))
        .collect();
    let mut dep_counts = vec![0usize; all_entries.len()];
    for item in &all_entries {
        for req in &item.requires_ids {
            if let Some(&target_idx) = id_set.get(&req.to_ascii_lowercase()) {
                dep_counts[target_idx] += 1;
            }
        }
    }
    for (item, count) in all_entries.iter_mut().zip(dep_counts) {
        item.required_by_count = count;
    }

    all_entries.sort_by_cached_key(|a| a.name.to_ascii_lowercase());

    let snapshot = ResourceCacheSnapshot {
        version: RESOURCE_CACHE_SCHEMA_VERSION,
        kind_id: kind.id().to_owned(),
        records: resolved_records.into_iter().map(|(_, record)| record).collect(),
        index_records,
    };
    if unresolved_paths.is_empty()
        && cache_dirty
        && let Some(cache_path) = disk_cache_path.as_deref()
    {
        write_resource_disk_cache(cache_path, &snapshot);
    }

    Ok(Some(ResourceScanOutcome {
        entries: all_entries,
        cache: snapshot.into_cache(),
        symlink_paths,
        parsed_count,
        cached_count,
        unresolved_paths,
        cache_dirty,
    }))
}

#[cfg(test)]
pub(crate) fn scan_resources(folder: &Path, kind: ResourceKind) -> Result<Vec<ResourceEntry>> {
    scan_resources_cached(folder, kind, None, None, None).map(|outcome| outcome.entries)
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
            crate::system::desktop_services::trash_or_remove(&item.path, |path| fs::remove_dir_all(path))
                .with_context(|| format!("Removing {}", item.path.display()))?;
        } else {
            crate::system::desktop_services::trash_or_remove(&item.path, |path| fs::remove_file(path))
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
        let metadata = fs::symlink_metadata(source).with_context(|| format!("Inspect {}", source.display()))?;
        ensure!(super::archive::plain_copy_entry(&metadata) && (metadata.is_file() || metadata.is_dir()),
            "Select a regular file or folder at {}", source.display());
        let name = source.file_name().context("File has no filename")?;
        let dest = folder.join(name);
        let source_path = source.canonicalize()?;
        if dest.canonicalize().is_ok_and(|target_path| target_path == source_path) {
            continue;
        }
        if metadata.is_dir() {
            ensure!(!folder.canonicalize()?.starts_with(&source_path), "Cannot copy a resource folder into itself");
            let staged = tempfile::Builder::new().prefix(".resource-import-").tempdir_in(folder)?;
            super::archive::copy_directory(source, staged.path())
                .with_context(|| format!("Copy {}", source.display()))?;
            ensure!(dest.symlink_metadata().is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
                "A resource already exists at {}", dest.display());
            fs::rename(staged.path(), &dest).with_context(|| format!("Install {}", dest.display()))?;
            added += 1;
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
    hash_file_sha512_cancellable(path, None)
}

pub(crate) fn hash_file_sha512_cancellable(path: &Path, cancelled: Option<&std::sync::atomic::AtomicBool>) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha512::new();
    let mut buf = [0u8; 32 * 1024];
    loop {
        ensure!(!cancelled.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)), "Hashing cancelled");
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
            static PLACEHOLDER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                regex::Regex::new(r"\{(name|mod_id|url|version|authors|filename)\}")
                    .expect("static mod list placeholder pattern")
            });
            let mut out = String::new();
            for e in entries {
                let url = e.effective_homepage();
                let authors = e.authors.join(", ");
                let line = PLACEHOLDER.replace_all(&opts.custom_template, |captures: &regex::Captures<'_>| {
                    match &captures[1] {
                        "name" => e.name.as_str(),
                        "mod_id" => e.internal_id.as_str(),
                        "url" => url.as_str(),
                        "version" => e.effective_version(),
                        "authors" => authors.as_str(),
                        _ => e.file_name.as_str(),
                    }
                });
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
    fn adding_an_unpacked_pack_keeps_its_tree_and_refuses_folder_merges() -> Result<()> {
        let root = tempfile::tempdir()?;
        let incoming = root.path().join("Pack");
        let installed = root.path().join("resourcepacks");
        let nested = Path::new("assets/minecraft");
        fs::create_dir_all(incoming.join(nested))?;
        fs::write(incoming.join("pack.mcmeta"), b"metadata")?;
        fs::write(incoming.join(nested).join("asset"), b"original bytes")?;

        assert!(ResourceKind::ResourcePacks.accepts_drop(&incoming));
        assert!(!ResourceKind::Mods.accepts_drop(&incoming));
        assert_eq!(add_resource_files(&installed, std::slice::from_ref(&incoming))?, 1);
        let pack = installed.join("Pack");
        assert_eq!(fs::read(pack.join("pack.mcmeta"))?, b"metadata");
        assert_eq!(fs::read(pack.join(nested).join("asset"))?, b"original bytes");
        fs::write(incoming.join("pack.mcmeta"), b"conflicting metadata")?;
        assert!(add_resource_files(&installed, std::slice::from_ref(&incoming)).is_err());
        assert_eq!(fs::read(pack.join("pack.mcmeta"))?, b"metadata");
        assert_eq!(fs::read_dir(&installed)?.count(), 1);
        assert!(add_resource_files(&incoming.join("assets"), std::slice::from_ref(&incoming)).is_err());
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
    fn scans_pack_format_ranges_in_directories_and_archives() -> Result<()> {
        let temp = tempdir()?;
        let directory = temp.path().join("resource");
        fs::create_dir(&directory)?;
        let pack = directory.join("pack.mcmeta");
        fs::write(&pack, br#"{"pack":{"min_format":[65,1],"max_format":69,"description":"Unpacked resource"}}"#)?;
        let scanned = scan_resources(temp.path(), ResourceKind::ResourcePacks)?;
        assert_eq!(scanned[0].formatted_pack_format(ResourceKind::ResourcePacks), "[65.1 - 69] (25w32a - 1.21.10)");
        assert_eq!(scanned[0].pack_format_sort_key(), Some(((65, 1), (69, 0))));

        let mut zip = ZipWriter::new(File::create(temp.path().join("data.zip"))?);
        zip.start_file("pack.mcmeta", SimpleFileOptions::default())?;
        zip.write_all(br#"{"pack":{"min_format":[83,1],"max_format":[94,1],"description":"Packed data"}}"#)?;
        zip.finish()?;
        let scanned = scan_resources(temp.path(), ResourceKind::DataPacks)?;
        let archive = scanned.iter().find(|entry| entry.file_name == "data.zip").context("Data pack missing")?;
        assert_eq!(archive.formatted_pack_format(ResourceKind::DataPacks), "[83.1 - 94.1] (25w33a - 1.21.11)");

        fs::write(&pack, br#"{"pack":{"min_format":1000,"max_format":[1000,1]}}"#)?;
        let scanned = scan_resources(temp.path(), ResourceKind::ResourcePacks)?;
        let unpacked = scanned.iter().find(|entry| entry.is_dir).context("Resource pack missing")?;
        assert_eq!(unpacked.formatted_pack_format(ResourceKind::ResourcePacks), "[1000 - 1000.1]");
        assert!(read_pack_metadata(br#"{"pack":{"min_format":[69,2],"max_format":69}}"#).unwrap().1.is_none());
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
        assert_eq!(scanned[0].pack_format, Some(ResourcePackFormat::Single(34)));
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
        let mut entry = scanned_disabled[0].clone();
        entry.name = "Mod named {filename}".to_owned();
        let custom = ExportListOptions {
            custom_template: "{name} - {filename} - {unknown}".to_owned(),
            ..opts
        };
        assert_eq!(export_mod_list(&[&entry], ExportListFormat::Custom, &custom),
            format!("Mod named {{filename}} - {} - {{unknown}}\n", entry.file_name));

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

    #[test]
    fn inspect_jar_single_pass_matches_metadata_and_downscales_large_icons() -> Result<()> {
        let dir = tempdir()?;
        let mods_dir = dir.path().join("mods");
        fs::create_dir_all(&mods_dir)?;
        let mut big_png = Vec::new();
        image::DynamicImage::ImageRgba8(image::ImageBuffer::from_pixel(
            128,
            128,
            image::Rgba([40, 140, 220, 255]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut big_png), image::ImageFormat::Png)?;

        let jar_path = mods_dir.join("example.jar");
        {
            let mut zw = ZipWriter::new(File::create(&jar_path)?);
            let opts = SimpleFileOptions::default();
            zw.start_file("fabric.mod.json", opts)?;
            zw.write_all(
                r#"{"schemaVersion":1,"id":"ex","name":"Example Mod","version":"2.1.0","description":"Single pass","icon":"icon.png","authors":["Alice"],"contact":{"homepage":"https://example.org","issues":"https://example.org/issues"},"license":"MIT","depends":{"fabric-api":"*","other":"*"}}"#.as_bytes(),
            )?;
            zw.start_file("icon.png", opts)?;
            zw.write_all(&big_png)?;
            zw.finish()?;
        }

        let cache = dir.path().join("cache");
        let scan = || scan_resources_cached(&mods_dir, ResourceKind::Mods, Some(&cache), None, None);
        let fresh = scan()?;
        let reopened = scan()?;
        assert_eq!((fresh.parsed_count, reopened.cached_count), (1, 1));
        for result in [&fresh, &reopened] {
            assert_eq!(result.entries.len(), 1);
            assert!(Arc::ptr_eq(
                result.entries[0].icon_png.as_ref().context("Row icon")?,
                result.cache.records[0].entry.icon_png.as_ref().context("Cached icon")?,
            ));
        }
        let item = &fresh.entries[0];
        assert_eq!(item.internal_id, "ex");
        assert_eq!(item.name, "Example Mod");
        assert_eq!(item.version, "2.1.0");
        assert_eq!(item.homepage, "https://example.org");
        assert_eq!(item.issue_tracker, "https://example.org/issues");
        assert_eq!(item.licenses, vec!["MIT".to_owned()]);
        assert_eq!(item.requires_ids, vec!["other".to_owned()]);

        let icon_bytes = item.icon_png.as_ref().expect("Expected icon_png");
        let decoded = image::load_from_memory(icon_bytes)?;
        assert!(
            decoded.width() <= 48 && decoded.height() <= 48,
            "Oversized icon should be downscaled to <=48x48, got {}x{}",
            decoded.width(),
            decoded.height()
        );
        Ok(())
    }

    #[test]
    fn resource_icon_cache_matches_standard_byte_arrays() -> Result<()> {
        let icons: Vec<Option<Arc<[u8]>>> = vec![
            Some((0..=255).collect()),
            None,
            Some(Arc::default()),
            Some(vec![255; 65_537].into()),
            Some(vec![0, 9, 10, 99, 100, 255].into()),
            Some(vec![1].into()),
        ];
        #[derive(Serialize)]
        struct Icon<'a>(#[serde(serialize_with = "serialize_icon")] &'a Option<Arc<[u8]>>);
        let mut output = Vec::new();
        let mut serializer = serde_json::Serializer::with_formatter(&mut output, ResourceCacheFormat::default());
        icons.iter().map(Icon).collect::<Vec<_>>().serialize(&mut serializer)?;
        assert_eq!(output, serde_json::to_vec(&icons)?);
        Ok(())
    }

    #[test]
    fn resource_cache_preserves_flat_v4_json_and_icon_bytes() -> Result<()> {
        let dir = tempdir()?;
        let packs = dir.path().join("packs");
        let pack = packs.join("fixture");
        fs::create_dir_all(&pack)?;
        fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":"Pack","pack_format":1}}"#)?;
        image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 64, 128, 255])).save(pack.join("pack.png"))?;
        let kind = ResourceKind::ResourcePacks;
        let scan = || scan_resources_cached(&packs, kind, Some(dir.path()), None, None);
        let first = scan()?;
        let path = resource_cache_file(dir.path(), &packs, kind);
        let bytes = fs::read(&path)?;
        let snapshot: ResourceCacheSnapshot = serde_json::from_slice(&bytes)?;
        assert_eq!(bytes, serde_json::to_vec(&snapshot)?);
        let mut legacy = serde_json::to_value(&first.cache)?;
        legacy["version"] = json!(4);
        legacy["kind_id"] = json!(kind.id());
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&path)?)?, legacy);
        legacy["extra"] = json!([1, 2, 3]);
        fs::write(&path, serde_json::to_vec(&legacy)?)?;
        let reopened = scan()?;
        assert_eq!((reopened.cached_count, reopened.parsed_count), (1, 0));
        assert!(first.entries[0].icon_png.is_some());
        assert_eq!(reopened.entries[0].icon_png, first.entries[0].icon_png);
        assert!(read_resource_disk_cache(&path, ResourceKind::Mods).is_none());
        legacy["version"] = json!(3);
        fs::write(&path, serde_json::to_vec(&legacy)?)?;
        assert_eq!(scan()?.parsed_count, 1);
        Ok(())
    }

    #[test]
    fn incremental_scan_reuses_unchanged_and_toggled_entries_from_disk_cache() -> Result<()> {
        let dir = tempdir()?;
        let mods_dir = dir.path().join("mods");
        let cache_dir = dir.path().join("cache");
        fs::create_dir_all(&mods_dir)?;

        let make_jar = |name: &str, dep: Option<&str>| -> Result<PathBuf> {
            let path = mods_dir.join(format!("{name}.jar"));
            let mut zw = ZipWriter::new(File::create(&path)?);
            let opts = SimpleFileOptions::default();
            zw.start_file("fabric.mod.json", opts)?;
            let depends = match dep {
                Some(d) => serde_json::json!({ (d): "*" }),
                None => serde_json::json!({}),
            };
            serde_json::to_writer(
                &mut zw,
                &serde_json::json!({
                    "schemaVersion": 1,
                    "id": name,
                    "name": format!("Name {name}"),
                    "version": "1.0.0",
                    "depends": depends,
                }),
            )?;
            zw.finish()?;
            Ok(path)
        };

        let alpha = make_jar("alpha", None)?;
        make_jar("beta", Some("alpha"))?;
        make_jar("gamma", None)?;

        let first = scan_resources_cached(&mods_dir, ResourceKind::Mods, Some(&cache_dir), None, None)?;
        assert_eq!(first.parsed_count, 3);
        assert_eq!(first.cached_count, 0);
        assert_eq!(first.entries.len(), 3);
        assert!(first.entries.iter().find(|e| e.internal_id == "alpha").unwrap().required_by_count == 1);

        // Cold memory scan loads directly from persisted disk cache with zero archive parses.
        let second = scan_resources_cached(&mods_dir, ResourceKind::Mods, Some(&cache_dir), None, None)?;
        assert_eq!(second.parsed_count, 0);
        assert_eq!(second.cached_count, 3);
        assert_eq!(second.entries.len(), 3);
        let refresh = |cache: &ResourceScanCache| refresh_resource_tab(&mods_dir, ResourceKind::Mods, None, cache);
        assert!(refresh(&second.cache)?.is_none());

        // Enumeration order can change between scans without a file edit.
        let mut reordered = second.cache.clone();
        reordered.records.reverse();
        assert!(refresh(&reordered)?.is_none());
        let rescanned = scan_resources_cached(&mods_dir, ResourceKind::Mods, None, Some(&reordered), None)?;
        assert_eq!((rescanned.cached_count, rescanned.parsed_count), (3, 0));
        assert_eq!(serde_json::to_value(&rescanned.entries)?, serde_json::to_value(&second.entries)?);
        let mut with_removed_tail = second.cache.clone();
        with_removed_tail.records.push(second.cache.records[0].clone());
        let trimmed = refresh(&with_removed_tail)?.context("Missed trailing removal")?;
        assert_eq!((trimmed.cached_count, trimmed.parsed_count, trimmed.entries.len()), (3, 0, 3));

        // Toggling enabled <-> disabled reuses archive metadata without re-parsing the jar.
        let _disabled = toggle_resource_enabled(&alpha, false)?;
        let toggled = refresh(&second.cache)?.context("Missing toggle")?;
        assert_eq!((toggled.cached_count, toggled.parsed_count), (3, 0));
        assert!(!toggled.entries.iter().find(|e| e.internal_id == "alpha").unwrap().enabled);
        assert!(refresh(&toggled.cache)?.is_none());
        let third = scan_resources_cached(
            &mods_dir,
            ResourceKind::Mods,
            Some(&cache_dir),
            Some(&second.cache),
            None,
        )?;
        assert_eq!(third.parsed_count, 0);
        assert_eq!(third.cached_count, 3);
        assert!(!third.entries.iter().find(|e| e.internal_id == "alpha").unwrap().enabled);

        // Adding or updating .pw.toml overlays metadata without re-parsing the jar.
        write_pw_toml(
            &mods_dir,
            &PwTomlMetadata {
                slug: "gamma".into(),
                name: "Gamma Index".into(),
                filename: "gamma.jar".into(),
                lock_update: true,
                provider: "modrinth".into(),
                project_id: "gam".into(),
                version_id: "v1".into(),
                ..Default::default()
            },
        )?;
        let fourth = scan_resources_cached(
            &mods_dir,
            ResourceKind::Mods,
            Some(&cache_dir),
            Some(&third.cache),
            None,
        )?;
        assert_eq!(fourth.parsed_count, 0);
        assert!(fourth.entries.iter().find(|e| e.internal_id == "gamma").unwrap().meta.as_ref().unwrap().lock_update);
        let overlay = refresh(&third.cache)?.context("Missing index edit")?;
        assert!(overlay.entries.iter().find(|e| e.internal_id == "gamma").unwrap().meta.as_ref().unwrap().lock_update);
        assert!(refresh(&overlay.cache)?.is_none());

        // Adding 1 new jar only parses that 1 archive.
        make_jar("delta", Some("alpha"))?;
        let fifth = scan_resources_cached(
            &mods_dir,
            ResourceKind::Mods,
            Some(&cache_dir),
            Some(&fourth.cache),
            None,
        )?;
        assert_eq!(fifth.parsed_count, 1);
        assert_eq!(fifth.cached_count, 3);
        assert_eq!(fifth.entries.len(), 4);
        assert_eq!(fifth.entries.iter().find(|e| e.internal_id == "alpha").unwrap().required_by_count, 2);
        let added = refresh(&fourth.cache)?.context("Missing new mod")?;
        assert_eq!((added.cached_count, added.parsed_count), (3, 1));
        assert_eq!(added.entries.iter().find(|e| e.internal_id == "alpha").unwrap().required_by_count, 2);
        assert!(refresh(&added.cache)?.is_none());

        let unchanged = scan_resources_cached(
            &mods_dir,
            ResourceKind::Mods,
            Some(&cache_dir),
            Some(&fifth.cache),
            None,
        )?;
        assert_eq!(unchanged.cached_count, 4);
        assert!(
            !unchanged.cache_dirty,
            "An unchanged Packwiz index must not dirty the cache"
        );

        // Corrupting the persisted disk cache recovers cleanly without error.
        let cache_file = resource_cache_file(&cache_dir, &mods_dir, ResourceKind::Mods);
        fs::write(&cache_file, b"{corrupt json")?;
        let sixth = scan_resources_cached(&mods_dir, ResourceKind::Mods, Some(&cache_dir), None, None)?;
        assert_eq!(sixth.parsed_count, 4);
        assert_eq!(sixth.entries.len(), 4);
        fs::remove_file(mods_dir.join("beta.jar"))?;
        let removed = refresh(&sixth.cache)?.context("Missing removal")?;
        assert_eq!((removed.entries.len(), removed.cached_count, removed.parsed_count), (3, 3, 0));
        assert_eq!(removed.entries.iter().find(|e| e.internal_id == "alpha").unwrap().required_by_count, 1);
        assert!(refresh(&removed.cache)?.is_none());
        fs::rename(&mods_dir, dir.path().join("moved"))?;
        assert!(refresh(&removed.cache)?.context("Missing folder removal")?.entries.is_empty());
        Ok(())
    }

    #[test]
    fn unpacked_pack_reloads_after_editing_files_in_place() -> Result<()> {
        let dir = tempdir()?;
        let pack = dir.path().join("fixture");
        fs::create_dir(&pack)?;
        let metadata = pack.join("pack.mcmeta");
        fs::write(
            &metadata,
            r#"{"pack":{"description":"Old","pack_format":1}}"#,
        )?;
        let icon = pack.join("pack.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 0, 255])).save(&icon)?;
        let before =
            scan_resources_cached(dir.path(), ResourceKind::ResourcePacks, None, None, None)?;
        let old_icon = before.entries[0]
            .icon_png
            .as_ref()
            .context("Fixture icon")?;
        assert_eq!(before.entries[0].description, "Old");
        assert!(refresh_resource_tab(dir.path(), ResourceKind::ResourcePacks, None, &before.cache)?.is_none());

        fs::write(
            &metadata,
            r#"{"pack":{"description":"Updated","pack_format":10}}"#,
        )?;
        image::RgbaImage::from_pixel(12, 12, image::Rgba([255, 0, 0, 255])).save(&icon)?;
        let after = scan_resources_cached(
            dir.path(),
            ResourceKind::ResourcePacks,
            None,
            Some(&before.cache),
            None,
        )?;
        assert_eq!(after.parsed_count, 1);
        assert_eq!(after.entries[0].description, "Updated");
        let update = refresh_resource_tab(dir.path(), ResourceKind::ResourcePacks, None, &before.cache)?
            .context("Missed in-place pack update")?;
        assert_eq!(update.entries[0].description, "Updated");
        assert_ne!(
            after.entries[0].icon_png.as_ref().context("Updated icon")?,
            old_icon
        );
        Ok(())
    }

    #[test]
    fn incremental_scan_defers_large_uncached_batch_when_max_sync_parse_set() -> Result<()> {
        let dir = tempdir()?;
        let mods_dir = dir.path().join("mods");
        fs::create_dir_all(&mods_dir)?;
        for idx in 0..5 {
            let mut zw = ZipWriter::new(File::create(mods_dir.join(format!("m{idx}.jar")))?);
            let opts = SimpleFileOptions::default();
            zw.start_file("fabric.mod.json", opts)?;
            serde_json::to_writer(
                &mut zw,
                &serde_json::json!({
                    "schemaVersion": 1,
                    "id": format!("m{idx}"),
                    "name": format!("Mod {idx}"),
                    "version": "1.0.0",
                }),
            )?;
            zw.finish()?;
        }

        let partial = scan_resources_cached(&mods_dir, ResourceKind::Mods, None, None, Some(2))?;
        assert_eq!(partial.entries.len(), 5);
        assert_eq!(partial.parsed_count, 2);
        assert_eq!(partial.unresolved_paths.len(), 3);
        Ok(())
    }
}
