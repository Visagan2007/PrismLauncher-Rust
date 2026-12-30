use std::path::Path;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use crate::forge::PreparedForge;
use crate::meta::MetaClient;

use super::assets_libs::check_cancelled;
use super::legacy_lwjgl;
use super::models::{Library, LoaderProfile, MavenCoordinate, MavenLibrary, Platform};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RuntimeKind {
    Lwjgl2,
    Lwjgl3,
    Intermediary,
    Hashed,
}

impl RuntimeKind {
    pub(super) fn from_uid(uid: &str) -> Option<Self> {
        match uid {
            "org.lwjgl" => Some(Self::Lwjgl2),
            "org.lwjgl3" => Some(Self::Lwjgl3),
            "net.fabricmc.intermediary" => Some(Self::Intermediary),
            "org.quiltmc.hashed" => Some(Self::Hashed),
            _ => None,
        }
    }

    fn uid(self) -> &'static str {
        match self {
            Self::Lwjgl2 => "org.lwjgl",
            Self::Lwjgl3 => "org.lwjgl3",
            Self::Intermediary => "net.fabricmc.intermediary",
            Self::Hashed => "org.quiltmc.hashed",
        }
    }

    pub(super) fn is_lwjgl(self) -> bool {
        matches!(self, Self::Lwjgl2 | Self::Lwjgl3)
    }

    pub(super) fn matches(self, name: &str) -> bool {
        match self {
            Self::Lwjgl2 => {
                name.starts_with("org.lwjgl.lwjgl:")
                    || name.starts_with("net.java.jinput:")
                    || name.starts_with("net.java.jutils:")
            }
            Self::Lwjgl3 => name.starts_with("org.lwjgl:"),
            Self::Intermediary => name.starts_with("net.fabricmc:intermediary:"),
            Self::Hashed => name.starts_with("org.quiltmc:hashed:"),
        }
    }

    pub(super) fn mapping(self, version: &str) -> Result<MavenLibrary> {
        let (coordinate, repository) = match self {
            Self::Intermediary => ("net.fabricmc:intermediary", "https://maven.fabricmc.net/"),
            Self::Hashed => (
                "org.quiltmc:hashed",
                "https://maven.quiltmc.org/repository/release/",
            ),
            _ => unreachable!("mapping requested for LWJGL"),
        };
        let name = format!("{coordinate}:{version}");
        MavenCoordinate::parse(&name)?;
        Ok(MavenLibrary {
            name,
            url: repository.into(),
            absolute_url: None,
            hint: None,
            sha1: None,
            size: None,
            rules: None,
            md5: None,
        })
    }
}

pub(super) struct RuntimeSelection {
    pub(super) kind: RuntimeKind,
    pub(super) version: Option<String>,
    pub(super) disabled: bool,
    pub(super) has_local_libraries: bool,
}

pub(super) fn apply_runtime_libraries(
    selections: &[RuntimeSelection],
    legacy_applet: bool,
    platform: &Platform,
    root: &Path,
    game_libraries: &mut Vec<Library>,
    mut loader: Option<&mut LoaderProfile>,
    mut forge: Option<&mut PreparedForge>,
    cancelled: &AtomicBool,
    cache_only: bool,
) -> Result<()> {
    let mut lwjgl = selections
        .iter()
        .filter(|selection| selection.kind.is_lwjgl() && !selection.disabled);
    let active_lwjgl = lwjgl.next();
    ensure!(
        lwjgl.next().is_none(),
        "Enable only one LWJGL component in Edit → Version"
    );

    if legacy_applet {
        ensure!(
            active_lwjgl.is_none_or(|selection| selection.kind == RuntimeKind::Lwjgl2),
            "Legacy Minecraft applets require LWJGL 2"
        );
        // Mojang's replacement profile contains LaunchWrapper libraries rather
        // than the applet's LWJGL component.
        game_libraries.clear();
        if !selections
            .iter()
            .any(|selection| selection.kind == RuntimeKind::Lwjgl2)
        {
            *game_libraries = lwjgl_libraries(
                root,
                RuntimeKind::Lwjgl2,
                legacy_lwjgl::VERSION,
                platform,
                cancelled,
                cache_only,
            )?;
        }
    }

    for selection in selections {
        check_cancelled(cancelled)?;
        let RuntimeSelection {
            kind,
            version,
            disabled,
            has_local_libraries,
        } = selection;
        let enabled = !disabled;
        let version = version.as_deref().or_else(|| {
            (legacy_applet && *kind == RuntimeKind::Lwjgl2).then_some(legacy_lwjgl::VERSION)
        });
        if enabled && !has_local_libraries && version.is_none() {
            continue;
        }

        let replaces = |name: &str| {
            kind.matches(name)
                || (enabled && kind.is_lwjgl() && RuntimeKind::Lwjgl2.matches(name))
                || (enabled && kind.is_lwjgl() && RuntimeKind::Lwjgl3.matches(name))
        };
        let slot = game_libraries
            .iter()
            .position(|library| replaces(&library.name))
            .unwrap_or(game_libraries.len());
        game_libraries.retain(|library| !replaces(&library.name));
        if let Some(profile) = forge.as_deref_mut() {
            profile.classpath.retain(|(name, _)| !replaces(name));
        }
        if let Some(profile) = loader.as_deref_mut() {
            let libs = &mut profile.libraries;
            if enabled && !has_local_libraries && !kind.is_lwjgl() {
                let mapping =
                    kind.mapping(version.context("Select a mapping component version")?)?;
                if let Some(slot) = libs.iter().position(|library| replaces(&library.name)) {
                    // Preserve the provider's hashes and rules for the same coordinate.
                    let current = libs.remove(slot);
                    libs.retain(|library| !replaces(&library.name));
                    let mapping = if current.name == mapping.name {
                        current
                    } else {
                        mapping
                    };
                    libs.insert(slot, mapping);
                } else {
                    libs.push(mapping);
                }
            } else {
                libs.retain(|library| !replaces(&library.name));
            }
        } else if enabled && !has_local_libraries && !kind.is_lwjgl() {
            anyhow::bail!("{} requires a Fabric or Quilt loader profile", kind.uid());
        }
        if enabled && !has_local_libraries && kind.is_lwjgl() {
            let version = version.context("Select an LWJGL component version")?;
            let libraries = lwjgl_libraries(root, *kind, version, platform, cancelled, cache_only)?;
            game_libraries.splice(slot..slot, libraries);
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LibraryManifest {
    format_version: u32,
    uid: String,
    version: String,
    libraries: Vec<Library>,
}

fn lwjgl_libraries(
    root: &Path,
    kind: RuntimeKind,
    version: &str,
    platform: &Platform,
    cancelled: &AtomicBool,
    cache_only: bool,
) -> Result<Vec<Library>> {
    check_cancelled(cancelled)?;
    if kind == RuntimeKind::Lwjgl2
        && version == legacy_lwjgl::VERSION
        && let Ok(libraries) = legacy_lwjgl::libraries(platform)
    {
        return Ok(libraries);
    }
    let meta = if cache_only { MetaClient::cached_only(root) } else { MetaClient::with_cache(root, false) };
    let fetch = |body: &[u8]| read_manifest(body, kind, version);
    if cache_only && meta.has_legacy_component_cache() {
        return meta.fetch_verified_component(kind.uid(), version, Some(cancelled), fetch);
    }
    meta.fetch_catalog_component(
        kind.uid(),
        version,
        Some(cancelled),
        fetch,
    )
}

fn read_manifest(body: &[u8], kind: RuntimeKind, version: &str) -> Result<Vec<Library>> {
    let uid = kind.uid();
    let mut manifest: LibraryManifest = serde_json::from_slice(body)?;
    ensure!(
        manifest.format_version == 1 && manifest.uid == uid && manifest.version == version,
        "Unexpected {uid} {version} metadata identity"
    );
    ensure!(
        !manifest.libraries.is_empty(),
        "{uid} {version} supplies no libraries"
    );
    for library in &mut manifest.libraries {
        ensure!(
            kind.matches(&library.name),
            "Unexpected {uid} library {}",
            library.name
        );
        library.fill_missing_download_paths()?;
    }
    Ok(manifest.libraries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft::assets_libs::{
        NativeDestination, download_client, extract_natives, install_libraries_with_progress, select_libraries,
    };

    #[test]
    #[ignore = "downloads and verifies Prism, LWJGL, Fabric, and Quilt metadata and artifacts"]
    fn selected_lwjgl_and_mappings_use_verified_artifacts() -> Result<()> {
        let root = tempfile::tempdir()?;
        let cancelled = AtomicBool::new(false);
        let client = download_client()?;
        let platform = Platform {
            name: "windows",
            arch: "x86_64".into(),
            version: String::new(),
        };
        for (kind, release, legacy, natives) in [
            (RuntimeKind::Lwjgl2, "2.9.3", true, Some("lwjgl64.dll")),
            (RuntimeKind::Lwjgl3, "3.3.3", false, None),
        ] {
            let native_dir = tempfile::tempdir()?;
            let libraries = root.path().join("libraries");
            let mut game = Vec::new();
            let mut loader = LoaderProfile {
                extras: Default::default(),
                inherits_from: "1.20.1".into(),
                main_class: "fixture.Game".into(),
                libraries: vec![
                    RuntimeKind::Intermediary.mapping("1.21.1")?,
                    RuntimeKind::Hashed.mapping("1.21.1")?,
                ],
                arguments: Default::default(),
            };
            let selections = [
                (kind, release),
                (RuntimeKind::Intermediary, "1.20.1"),
                (RuntimeKind::Hashed, "1.20.1"),
            ]
            .map(|(kind, version)| RuntimeSelection {
                kind,
                version: Some(version.into()),
                disabled: false,
                has_local_libraries: false,
            });
            apply_runtime_libraries(
                &selections,
                legacy,
                &platform,
                root.path(),
                &mut game,
                Some(&mut loader),
                None,
                &cancelled,
                false,
            )?;
            let selected = select_libraries(&game, Some(&loader), None, &platform)?;
            let native_destination = NativeDestination { directory: native_dir.path(), java_major: 8 };
            let paths = install_libraries_with_progress(
                &client,
                selected,
                &platform,
                &libraries,
                Some(&mut |path, excludes| extract_natives(path, native_destination, excludes, &cancelled)),
                &cancelled,
                4,
                None,
                None,
            )?;
            let has_jar = |filename: &str| paths.iter().any(|path| path.ends_with(filename));
            assert!(has_jar(&format!("lwjgl-{release}.jar")));
            assert!(has_jar("intermediary-1.20.1.jar"));
            assert!(has_jar("hashed-1.20.1.jar"));
            assert!(!has_jar("intermediary-1.21.1.jar"));
            assert!(!has_jar("hashed-1.21.1.jar"));
            if let Some(filename) = natives {
                assert!(native_dir.path().join(filename).is_file());
            } else {
                assert!(has_jar(&format!("lwjgl-natives-windows-{release}.jar")));
                assert!(
                    !paths
                        .iter()
                        .any(|path| path.to_string_lossy().contains("natives-linux"))
                );
            }
        }
        Ok(())
    }
}
