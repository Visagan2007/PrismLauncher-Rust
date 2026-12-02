use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) enum IconTheme {
    #[default]
    Colored,
    PeLight,
    PeDark,
    PeBlue,
    BreezeLight,
    BreezeDark,
    Flat,
    FlatWhite,
    Legacy,
    Custom(String),
}

impl IconTheme {
    pub(super) fn from_setting(value: &str) -> Self {
        let t = value.trim();
        if t.eq_ignore_ascii_case("pe_colored") || t.eq_ignore_ascii_case("Simple (Colored)") {
            Self::Colored
        } else if t.eq_ignore_ascii_case("pe_light") || t.eq_ignore_ascii_case("Simple (White)") {
            Self::PeLight
        } else if t.eq_ignore_ascii_case("pe_dark") || t.eq_ignore_ascii_case("Simple (Black)") {
            Self::PeDark
        } else if t.eq_ignore_ascii_case("pe_blue") || t.eq_ignore_ascii_case("Simple (Blue)") {
            Self::PeBlue
        } else if t.eq_ignore_ascii_case("breeze_light")
            || t.eq_ignore_ascii_case("Breeze (Black)")
            || t.eq_ignore_ascii_case("Breeze Light")
        {
            Self::BreezeLight
        } else if t.eq_ignore_ascii_case("breeze_dark")
            || t.eq_ignore_ascii_case("Breeze (White)")
            || t.eq_ignore_ascii_case("Breeze Dark")
        {
            Self::BreezeDark
        } else if t.eq_ignore_ascii_case("flat")
            || t.eq_ignore_ascii_case("Material (Black)")
            || t.eq_ignore_ascii_case("Flat")
        {
            Self::Flat
        } else if t.eq_ignore_ascii_case("flat_white")
            || t.eq_ignore_ascii_case("Material (White)")
            || t.eq_ignore_ascii_case("Flat White")
        {
            Self::FlatWhite
        } else if t.eq_ignore_ascii_case("multimc") || t.eq_ignore_ascii_case("Legacy") {
            Self::Legacy
        } else if !t.is_empty() {
            Self::Custom(t.to_owned())
        } else {
            Self::Colored
        }
    }

    pub(super) fn id(&self) -> &str {
        match self {
            Self::Colored => "pe_colored",
            Self::PeLight => "pe_light",
            Self::PeDark => "pe_dark",
            Self::PeBlue => "pe_blue",
            Self::BreezeLight => "breeze_light",
            Self::BreezeDark => "breeze_dark",
            Self::Flat => "flat",
            Self::FlatWhite => "flat_white",
            Self::Legacy => "multimc",
            Self::Custom(id) => id.as_str(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct IconThemeDescriptor {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) comment: String,
    pub(super) inherits: String,
    pub(super) is_custom: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IconFormat {
    Svg,
    Png,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum IconPayload {
    Static {
        format: IconFormat,
        bytes: &'static [u8],
    },
    File {
        format: IconFormat,
        path: PathBuf,
    },
}

#[derive(Clone, Debug)]
struct CustomIconPack {
    descriptor: IconThemeDescriptor,
    dir: PathBuf,
    directories: Vec<String>,
}

#[derive(Clone, Debug)]
pub(super) struct IconThemeRegistry {
    descriptors: Vec<IconThemeDescriptor>,
    custom_packs: Vec<CustomIconPack>,
}

impl Default for IconThemeRegistry {
    fn default() -> Self {
        let mut reg = Self {
            descriptors: Vec::new(),
            custom_packs: Vec::new(),
        };
        reg.reload(None);
        reg
    }
}

pub(super) const ICON_KEYS: &[&str] = &[
    "about",
    "accounts",
    "appearance",
    "atlauncher",
    "bug",
    "cat",
    "centralmods",
    "checkupdate",
    "copy",
    "coremods",
    "custom-commands",
    "datapacks",
    "delete",
    "discord",
    "export",
    "externaltools",
    "help",
    "instance-settings",
    "java",
    "language",
    "launch",
    "loadermods",
    "log",
    "matrix",
    "minecraft",
    "new",
    "news",
    "noaccount",
    "notes",
    "proxy",
    "reddit-alien",
    "refresh",
    "rename",
    "resourcepacks",
    "screenshot-placeholder",
    "screenshots",
    "server",
    "settings",
    "shaderpacks",
    "shortcut",
    "star",
    "status-bad",
    "status-good",
    "status-linked",
    "status-locked",
    "status-running",
    "status-yellow",
    "tag",
    "technic",
    "unknown_server",
    "viewfolder",
    "worlds",
];

impl IconThemeRegistry {
    pub(super) fn reload(&mut self, iconthemes_dir: Option<&Path>) {
        self.descriptors = builtin_descriptors();
        self.custom_packs = iconthemes_dir
            .map(load_custom_icon_packs)
            .unwrap_or_default();
        for pack in &self.custom_packs {
            self.descriptors.push(pack.descriptor.clone());
        }
    }

    pub(super) fn descriptors(&self) -> &[IconThemeDescriptor] {
        &self.descriptors
    }

    pub(super) fn canonical_id(&self, id_or_name: &str) -> Option<String> {
        let trimmed = id_or_name.trim();
        if trimmed.is_empty() {
            return None;
        }
        for desc in &self.descriptors {
            if desc.id.eq_ignore_ascii_case(trimmed) || desc.name.eq_ignore_ascii_case(trimmed) {
                return Some(desc.id.clone());
            }
        }
        match IconTheme::from_setting(trimmed) {
            IconTheme::Custom(_) => None,
            builtin => Some(builtin.id().to_owned()),
        }
    }

    pub(super) fn resolve_icon(&self, id_or_name: &str, key: &str) -> Option<IconPayload> {
        let start_id = self
            .canonical_id(id_or_name)
            .unwrap_or_else(|| id_or_name.trim().to_owned());
        let mut current = Some(start_id);
        let mut visited = HashSet::new();

        while let Some(id) = current {
            let norm = id.to_ascii_lowercase();
            if !visited.insert(norm) {
                break;
            }
            if let Some(pack) = self
                .custom_packs
                .iter()
                .find(|p| p.descriptor.id.eq_ignore_ascii_case(&id))
            {
                if let Some(payload) = lookup_custom_pack_icon(pack, key) {
                    return Some(payload);
                }
                if key == "instance-settings"
                    && let Some(payload) = lookup_custom_pack_icon(pack, "settings")
                {
                    return Some(payload);
                }
                current = if pack.descriptor.inherits.is_empty() {
                    Some("multimc".to_owned())
                } else {
                    Some(pack.descriptor.inherits.clone())
                };
                continue;
            }

            if let Some(payload) = lookup_builtin_icon(&id, key) {
                return Some(payload);
            }
            if key == "instance-settings"
                && let Some(payload) = lookup_builtin_icon(&id, "settings")
            {
                return Some(payload);
            }

            current = self
                .descriptors
                .iter()
                .find(|d| d.id.eq_ignore_ascii_case(&id))
                .map(|d| d.inherits.clone())
                .filter(|inherits| !inherits.is_empty());
        }

        None
    }
}

struct ParsedIndexTheme {
    name: String,
    comment: String,
    inherits: String,
    directories: Vec<String>,
    hidden: bool,
}

fn parse_index_theme(src: &str) -> ParsedIndexTheme {
    let mut name = String::new();
    let mut comment = String::new();
    let mut inherits = String::new();
    let mut directories = Vec::new();
    let mut hidden = false;
    let mut in_header = false;

    for raw_line in src.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_header = line.eq_ignore_ascii_case("[Icon Theme]");
            continue;
        }
        if !in_header {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim();
            let v = v.trim();
            if k.eq_ignore_ascii_case("Name") {
                name = v.to_owned();
            } else if k.eq_ignore_ascii_case("Comment") {
                comment = v.to_owned();
            } else if k.eq_ignore_ascii_case("Inherits") {
                inherits = v
                    .split(',')
                    .next()
                    .map(str::trim)
                    .unwrap_or("")
                    .to_owned();
            } else if k.eq_ignore_ascii_case("Directories") {
                directories = v
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
            } else if k.eq_ignore_ascii_case("Hidden") {
                hidden = v.eq_ignore_ascii_case("true") || v == "1";
            }
        }
    }

    ParsedIndexTheme {
        name,
        comment,
        inherits,
        directories,
        hidden,
    }
}

fn builtin_descriptor(id: &str, index_src: &str) -> IconThemeDescriptor {
    let parsed = parse_index_theme(index_src);
    IconThemeDescriptor {
        id: id.to_owned(),
        name: if parsed.name.is_empty() {
            id.to_owned()
        } else {
            parsed.name
        },
        comment: parsed.comment,
        inherits: parsed.inherits,
        is_custom: false,
    }
}

fn builtin_descriptors() -> Vec<IconThemeDescriptor> {
    vec![
        builtin_descriptor(
            "pe_colored",
            include_str!("../../assets/icon-themes/pe_colored/index.theme"),
        ),
        builtin_descriptor(
            "pe_light",
            include_str!("../../assets/icon-themes/pe_light/index.theme"),
        ),
        builtin_descriptor(
            "pe_dark",
            include_str!("../../assets/icon-themes/pe_dark/index.theme"),
        ),
        builtin_descriptor(
            "pe_blue",
            include_str!("../../assets/icon-themes/pe_blue/index.theme"),
        ),
        builtin_descriptor(
            "breeze_light",
            include_str!("../../assets/icon-themes/breeze_light/index.theme"),
        ),
        builtin_descriptor(
            "breeze_dark",
            include_str!("../../assets/icon-themes/breeze_dark/index.theme"),
        ),
        builtin_descriptor(
            "flat",
            include_str!("../../assets/icon-themes/flat/index.theme"),
        ),
        builtin_descriptor(
            "flat_white",
            include_str!("../../assets/icon-themes/flat_white/index.theme"),
        ),
        builtin_descriptor(
            "multimc",
            include_str!("../../assets/icon-themes/multimc/index.theme"),
        ),
    ]
}

fn load_custom_icon_packs(dir: &Path) -> Vec<CustomIconPack> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut packs = Vec::new();
    for entry in read_dir.flatten() {
        let pack_dir = entry.path();
        if !pack_dir.is_dir() {
            continue;
        }
        let Some(id) = pack_dir.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        let index_path = pack_dir.join("index.theme");
        let parsed = if index_path.is_file() {
            let Ok(src) = fs::read_to_string(&index_path) else {
                continue;
            };
            parse_index_theme(&src)
        } else {
            continue;
        };
        if parsed.hidden {
            continue;
        }
        let name = if parsed.name.is_empty() {
            id.clone()
        } else {
            parsed.name
        };
        packs.push(CustomIconPack {
            descriptor: IconThemeDescriptor {
                id,
                name,
                comment: parsed.comment,
                inherits: if parsed.inherits.is_empty() {
                    "multimc".to_owned()
                } else {
                    parsed.inherits
                },
                is_custom: true,
            },
            dir: pack_dir,
            directories: parsed.directories,
        });
    }
    packs.sort_by(|a, b| {
        a.descriptor
            .id
            .to_ascii_lowercase()
            .cmp(&b.descriptor.id.to_ascii_lowercase())
    });
    packs
}

fn dir_priority(dir: &str) -> (u8, i32) {
    let lower = dir.to_ascii_lowercase();
    if lower == "scalable" || lower.starts_with("scalable/") {
        (0, 0)
    } else if let Some((w, _)) = lower.split_once('x') {
        let size = w.parse::<i32>().unwrap_or(0);
        // Prefer crisp high-resolution bitmaps first (up to 64/128/256)
        (1, -size)
    } else {
        (2, 0)
    }
}

fn lookup_custom_pack_icon(pack: &CustomIconPack, key: &str) -> Option<IconPayload> {
    let mut search_dirs = pack.directories.clone();
    if search_dirs.is_empty() {
        search_dirs.push("scalable".to_owned());
    }
    search_dirs.sort_by_key(|d| dir_priority(d));

    for sub in &search_dirs {
        let base = pack.dir.join(sub);
        let svg = base.join(format!("{key}.svg"));
        if svg.is_file() {
            return Some(IconPayload::File {
                format: IconFormat::Svg,
                path: svg,
            });
        }
        let png = base.join(format!("{key}.png"));
        if png.is_file() {
            return Some(IconPayload::File {
                format: IconFormat::Png,
                path: png,
            });
        }
    }

    let root_svg = pack.dir.join(format!("{key}.svg"));
    if root_svg.is_file() {
        return Some(IconPayload::File {
            format: IconFormat::Svg,
            path: root_svg,
        });
    }
    let root_png = pack.dir.join(format!("{key}.png"));
    if root_png.is_file() {
        return Some(IconPayload::File {
            format: IconFormat::Png,
            path: root_png,
        });
    }

    None
}

macro_rules! svg_table {
    ($folder:literal, [$($key:literal),+ $(,)?]) => {
        &[$(($key, include_bytes!(concat!("../../assets/icon-themes/", $folder, "/scalable/", $key, ".svg")) as &[u8])),+]
    };
}

const PE_COLORED_SVGS: &[(&str, &[u8])] = svg_table!(
    "pe_colored",
    [
        "about", "accounts", "appearance", "bug", "centralmods", "checkupdate", "copy", "coremods",
        "custom-commands", "datapacks", "delete", "export", "externaltools", "help",
        "instance-settings", "java", "language", "launch", "loadermods", "log", "minecraft", "new",
        "news", "notes", "proxy", "refresh", "rename", "resourcepacks", "screenshots", "server",
        "settings", "shaderpacks", "shortcut", "star", "status-bad", "status-good",
        "status-linked", "status-locked", "status-yellow", "tag", "viewfolder", "worlds",
    ]
);

const PE_LIGHT_SVGS: &[(&str, &[u8])] = svg_table!(
    "pe_light",
    [
        "about", "accounts", "appearance", "bug", "centralmods", "checkupdate", "copy", "coremods",
        "custom-commands", "datapacks", "delete", "export", "externaltools", "help",
        "instance-settings", "java", "language", "launch", "loadermods", "log", "minecraft", "new",
        "news", "notes", "proxy", "refresh", "rename", "resourcepacks", "screenshots", "server",
        "settings", "shaderpacks", "shortcut", "star", "status-bad", "status-good",
        "status-linked", "status-locked", "status-yellow", "tag", "viewfolder", "worlds",
    ]
);

const PE_DARK_SVGS: &[(&str, &[u8])] = svg_table!(
    "pe_dark",
    [
        "about", "accounts", "appearance", "bug", "centralmods", "checkupdate", "copy", "coremods",
        "custom-commands", "datapacks", "delete", "export", "externaltools", "help",
        "instance-settings", "java", "language", "launch", "loadermods", "log", "minecraft", "new",
        "news", "notes", "proxy", "refresh", "rename", "resourcepacks", "screenshots", "server",
        "settings", "shaderpacks", "shortcut", "star", "status-bad", "status-good",
        "status-linked", "status-locked", "status-yellow", "tag", "viewfolder", "worlds",
    ]
);

const PE_BLUE_SVGS: &[(&str, &[u8])] = svg_table!(
    "pe_blue",
    [
        "about", "accounts", "appearance", "bug", "centralmods", "checkupdate", "copy", "coremods",
        "custom-commands", "datapacks", "delete", "export", "externaltools", "help",
        "instance-settings", "java", "language", "launch", "loadermods", "log", "minecraft", "new",
        "news", "notes", "proxy", "refresh", "rename", "resourcepacks", "screenshots", "server",
        "settings", "shaderpacks", "shortcut", "star", "status-bad", "status-good",
        "status-linked", "status-locked", "status-yellow", "tag", "viewfolder", "worlds",
    ]
);

const BREEZE_LIGHT_SVGS: &[(&str, &[u8])] = svg_table!(
    "breeze_light",
    [
        "about", "accounts", "appearance", "bug", "centralmods", "checkupdate", "copy", "coremods",
        "custom-commands", "datapacks", "delete", "discord", "export", "externaltools", "help",
        "instance-settings", "java", "language", "launch", "loadermods", "log", "matrix",
        "minecraft", "new", "news", "notes", "proxy", "reddit-alien", "refresh", "rename",
        "resourcepacks", "screenshots", "server", "settings", "shaderpacks", "shortcut", "star",
        "status-bad", "status-good", "status-linked", "status-locked", "status-yellow", "tag",
        "viewfolder", "worlds",
    ]
);

const BREEZE_DARK_SVGS: &[(&str, &[u8])] = svg_table!(
    "breeze_dark",
    [
        "about", "accounts", "appearance", "bug", "centralmods", "checkupdate", "copy", "coremods",
        "custom-commands", "datapacks", "delete", "discord", "export", "externaltools", "help",
        "instance-settings", "java", "language", "launch", "loadermods", "log", "matrix",
        "minecraft", "new", "news", "notes", "proxy", "reddit-alien", "refresh", "rename",
        "resourcepacks", "screenshots", "server", "settings", "shaderpacks", "shortcut", "star",
        "status-bad", "status-good", "status-linked", "status-locked", "status-yellow", "tag",
        "viewfolder", "worlds",
    ]
);

const FLAT_SVGS: &[(&str, &[u8])] = svg_table!(
    "flat",
    [
        "about", "accounts", "appearance", "bug", "cat", "centralmods", "checkupdate", "copy",
        "coremods", "custom-commands", "datapacks", "delete", "discord", "export",
        "externaltools", "help", "instance-settings", "java", "language", "launch", "loadermods",
        "log", "minecraft", "new", "news", "notes", "proxy", "reddit-alien", "refresh",
        "rename", "resourcepacks", "screenshot-placeholder", "screenshots", "server", "settings",
        "shaderpacks", "shortcut", "star", "status-bad", "status-good", "status-linked",
        "status-locked", "status-running", "status-yellow", "tag", "viewfolder", "worlds",
    ]
);

const FLAT_WHITE_SVGS: &[(&str, &[u8])] = svg_table!(
    "flat_white",
    [
        "about", "accounts", "appearance", "bug", "cat", "centralmods", "checkupdate", "copy",
        "coremods", "custom-commands", "datapacks", "delete", "discord", "export",
        "externaltools", "help", "instance-settings", "java", "language", "launch", "loadermods",
        "log", "minecraft", "new", "news", "notes", "proxy", "reddit-alien", "refresh",
        "rename", "resourcepacks", "screenshot-placeholder", "screenshots", "server", "settings",
        "shaderpacks", "shortcut", "star", "status-bad", "status-good", "status-linked",
        "status-locked", "status-running", "status-yellow", "tag", "viewfolder", "worlds",
    ]
);

const MULTIMC_SVGS: &[(&str, &[u8])] = svg_table!(
    "multimc",
    [
        "about", "adoptium", "appearance", "atlauncher", "azul", "bug", "centralmods",
        "checkupdate", "custom-commands", "datapacks", "delete", "discord", "export", "java",
        "language", "launch", "launcher", "matrix", "mojang", "new", "news",
        "openj9_hex_custom", "proxy", "reddit-alien", "rename", "screenshot-placeholder",
        "screenshots", "server", "shortcut", "status-bad", "status-good", "status-linked",
        "status-locked", "status-running", "status-yellow", "tag", "technic", "viewfolder",
    ]
);

const MULTIMC_PNGS: &[(&str, &[u8])] = &[
    ("cat", include_bytes!("../../assets/icon-themes/multimc/64x64/cat.png")),
    ("copy", include_bytes!("../../assets/icon-themes/multimc/64x64/copy.png")),
    ("coremods", include_bytes!("../../assets/icon-themes/multimc/64x64/coremods.png")),
    ("help", include_bytes!("../../assets/icon-themes/multimc/64x64/help.png")),
    ("instance-settings", include_bytes!("../../assets/icon-themes/multimc/64x64/instance-settings.png")),
    ("loadermods", include_bytes!("../../assets/icon-themes/multimc/64x64/loadermods.png")),
    ("log", include_bytes!("../../assets/icon-themes/multimc/64x64/log.png")),
    ("minecraft", include_bytes!("../../assets/icon-themes/multimc/256x256/minecraft.png")),
    ("noaccount", include_bytes!("../../assets/icon-themes/multimc/48x48/noaccount.png")),
    ("refresh", include_bytes!("../../assets/icon-themes/multimc/64x64/refresh.png")),
    ("resourcepacks", include_bytes!("../../assets/icon-themes/multimc/64x64/resourcepacks.png")),
    ("settings", include_bytes!("../../assets/icon-themes/multimc/64x64/settings.png")),
    ("shaderpacks", include_bytes!("../../assets/icon-themes/multimc/128x128/shaderpacks.png")),
    ("star", include_bytes!("../../assets/icon-themes/multimc/64x64/star.png")),
    ("unknown_server", include_bytes!("../../assets/icon-themes/multimc/128x128/unknown_server.png")),
    ("worlds", include_bytes!("../../assets/icon-themes/multimc/64x64/worlds.png")),
];

pub(super) fn lookup_builtin_only(id: &str, key: &str) -> Option<IconPayload> {
    lookup_builtin_icon(id, key).or_else(|| {
        if key == "instance-settings" {
            lookup_builtin_icon(id, "settings")
        } else {
            None
        }
    })
}

fn lookup_builtin_icon(id: &str, key: &str) -> Option<IconPayload> {
    let table = match id.to_ascii_lowercase().as_str() {
        "pe_colored" => Some(PE_COLORED_SVGS),
        "pe_light" => Some(PE_LIGHT_SVGS),
        "pe_dark" => Some(PE_DARK_SVGS),
        "pe_blue" => Some(PE_BLUE_SVGS),
        "breeze_light" => Some(BREEZE_LIGHT_SVGS),
        "breeze_dark" => Some(BREEZE_DARK_SVGS),
        "flat" => Some(FLAT_SVGS),
        "flat_white" => Some(FLAT_WHITE_SVGS),
        "multimc" => {
            if let Some(&(_, bytes)) = MULTIMC_SVGS.iter().find(|&&(k, _)| k == key) {
                return Some(IconPayload::Static {
                    format: IconFormat::Svg,
                    bytes,
                });
            }
            if let Some(&(_, bytes)) = MULTIMC_PNGS.iter().find(|&&(k, _)| k == key) {
                return Some(IconPayload::Static {
                    format: IconFormat::Png,
                    bytes,
                });
            }
            return None;
        }
        _ => None,
    }?;
    table
        .iter()
        .find(|&&(k, _)| k == key)
        .map(|&(_, bytes)| IconPayload::Static {
            format: IconFormat::Svg,
            bytes,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Artwork, Context, Launcher, Preferences, Store};

    #[test]
    fn instance_settings_aliases_settings_across_themes() {
        let registry = IconThemeRegistry::default();
        for theme in [
            "pe_colored",
            "pe_light",
            "pe_dark",
            "pe_blue",
            "breeze_light",
            "breeze_dark",
            "flat",
            "flat_white",
            "multimc",
        ] {
            let settings = registry.resolve_icon(theme, "settings");
            let instance_settings = registry.resolve_icon(theme, "instance-settings");
            assert!(settings.is_some(), "{theme} settings");
            assert!(instance_settings.is_some(), "{theme} instance-settings");
        }
    }

    #[test]
    fn all_icon_themes_render_their_glyphs_and_preserve_custom_instance_artwork() {
        let ctx = Context::default();
        let mut artwork = Artwork::new(&ctx);
        let preserved = ["grass", "modrinth", "flame", "noaccount", "unknown_server"]
            .map(|key| (key, artwork.glyphs[key].id()));
        for required in [
            "coremods",
            "datapacks",
            "instance-settings",
            "loadermods",
            "log",
            "notes",
            "resourcepacks",
            "screenshot-placeholder",
            "screenshots",
            "server",
            "shaderpacks",
            "status-linked",
            "worlds",
        ] {
            assert!(artwork.glyphs.contains_key(required), "missing base glyph {required}");
        }
        let base_new = artwork.glyphs["new"].id();
        let base_instance_settings = artwork.glyphs["instance-settings"].id();
        let mut previous_new = base_new;

        for (name, theme) in [
            ("Material (Black)", IconTheme::Flat),
            ("Material (White)", IconTheme::FlatWhite),
            ("Breeze (Black)", IconTheme::BreezeLight),
            ("Breeze (White)", IconTheme::BreezeDark),
            ("Simple (White)", IconTheme::PeLight),
            ("Simple (Black)", IconTheme::PeDark),
            ("Simple (Blue)", IconTheme::PeBlue),
            ("Legacy", IconTheme::Legacy),
        ] {
            artwork.set_icon_theme(&ctx, name);
            assert_eq!(artwork.icon_theme, theme);
            assert_ne!(artwork.glyphs["new"].id(), previous_new, "{name} new icon");
            previous_new = artwork.glyphs["new"].id();
            for (key, previous) in preserved {
                if theme != IconTheme::Legacy {
                    assert_eq!(artwork.glyphs[key].id(), previous, "{name} {key}");
                }
            }
        }

        artwork.set_icon_theme(&ctx, "Simple (Colored)");
        assert_eq!(artwork.icon_theme, IconTheme::Colored);
        assert_eq!(artwork.glyphs["new"].id(), base_new);
        assert_eq!(
            artwork.glyphs["instance-settings"].id(),
            base_instance_settings
        );
    }

    #[test]
    fn fresh_profiles_use_colored_icons_and_cancel_restores_saved_icons() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let launcher = Launcher::new_with_context(&ctx, Store::new(root.path().to_owned())?);
        assert_eq!(launcher.preferences.icon_theme, "Simple (Colored)");
        assert_eq!(launcher.artwork.icon_theme, IconTheme::Colored);

        let root = tempfile::tempdir()?;
        Preferences {
            setup_completed: true,
            icon_theme: "Flat White".into(),
            ..Preferences::default()
        }
        .write(root.path())?;
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().to_owned())?);
        assert_eq!(launcher.artwork.icon_theme, IconTheme::FlatWhite);
        launcher.settings_backup = Some(launcher.preferences.clone());
        launcher.preferences.icon_theme = "Flat".into();
        launcher.apply_theme(&ctx);
        assert_eq!(launcher.artwork.icon_theme, IconTheme::Flat);

        launcher.restore_settings_backup(&ctx);
        assert_eq!(launcher.preferences.icon_theme, "Material (White)");
        assert_eq!(launcher.artwork.icon_theme, IconTheme::FlatWhite);
        assert_eq!(Preferences::read(root.path())?.icon_theme, "Flat White");
        Ok(())
    }

    #[test]
    fn registry_supports_all_nine_builtins_inheritance_and_custom_iconthemes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let custom_dir = dir.path().join("my_pack");
        std::fs::create_dir_all(custom_dir.join("scalable")).expect("mkdir");
        std::fs::write(
            custom_dir.join("index.theme"),
            "[Icon Theme]\nName=My Pack\nComment=Custom icons\nInherits=pe_colored\nDirectories=scalable\n",
        )
        .expect("write index.theme");
        std::fs::write(
            custom_dir.join("scalable").join("launch.svg"),
            b"<svg viewBox=\"0 0 16 16\"><rect width=\"16\" height=\"16\"/></svg>",
        )
        .expect("write custom svg");

        let mut registry = IconThemeRegistry::default();
        registry.reload(Some(dir.path()));
        let ids: Vec<&str> = registry.descriptors().iter().map(|d| d.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "pe_colored",
                "pe_light",
                "pe_dark",
                "pe_blue",
                "breeze_light",
                "breeze_dark",
                "flat",
                "flat_white",
                "multimc",
                "my_pack",
            ]
        );

        assert_eq!(registry.canonical_id("Simple (Colored)").as_deref(), Some("pe_colored"));
        assert_eq!(registry.canonical_id("Legacy").as_deref(), Some("multimc"));
        assert_eq!(registry.canonical_id("Flat White").as_deref(), Some("flat_white"));
        assert_eq!(registry.canonical_id("My Pack").as_deref(), Some("my_pack"));

        for id in [
            "pe_colored",
            "pe_light",
            "pe_dark",
            "pe_blue",
            "breeze_light",
            "breeze_dark",
            "flat",
            "flat_white",
            "multimc",
        ] {
            assert!(registry.resolve_icon(id, "settings").is_some(), "{id} settings");
            assert!(registry.resolve_icon(id, "launch").is_some(), "{id} launch");
            assert!(
                registry.resolve_icon(id, "status-running").is_some(),
                "{id} inherited status-running"
            );
        }

        assert!(matches!(
            registry.resolve_icon("multimc", "settings"),
            Some(IconPayload::Static { format: IconFormat::Png, .. })
        ));
        assert!(matches!(
            registry.resolve_icon("multimc", "launch"),
            Some(IconPayload::Static { format: IconFormat::Svg, .. })
        ));

        assert!(matches!(
            registry.resolve_icon("my_pack", "launch"),
            Some(IconPayload::File { format: IconFormat::Svg, .. })
        ));
        assert!(matches!(
            registry.resolve_icon("my_pack", "settings"),
            Some(IconPayload::Static { format: IconFormat::Svg, .. })
        ));
    }
}
