use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use tempfile::NamedTempFile;
use zip::ZipArchive;

use super::resources::{PwTomlMetadata, ResourceKind, write_pw_toml};
use super::{ArchiveKind, Instance, Store, archive};
use crate::system::progress::TaskProgress;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ImportKind {
    Resource(ResourceKind),
    World,
}

impl ImportKind {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Resource(ResourceKind::Mods) => "mod",
            Self::Resource(ResourceKind::ResourcePacks) => "resource pack",
            Self::Resource(ResourceKind::TexturePacks) => "texture pack",
            Self::Resource(ResourceKind::DataPacks) => "data pack",
            Self::Resource(ResourceKind::ShaderPacks) => "shader pack",
            Self::Resource(_) => "resource",
            Self::World => "world",
        }
    }
}

pub(crate) fn identify(path: &Path, name: &OsStr) -> Result<Option<ImportKind>> {
    identify_file(open_resource_file(path)?, name)
}

fn open_resource_file(path: &Path) -> Result<File> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && archive::plain_copy_entry(&metadata),
        "Select a regular resource file"
    );
    Ok(File::open(path)?)
}

pub(crate) fn identify_file(file: File, name: &OsStr) -> Result<Option<ImportKind>> {
    if Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mrpack"))
    {
        return Ok(None);
    }
    let Ok(mut zip) = ZipArchive::new(BufReader::new(file)) else {
        return Ok(None);
    };
    ensure!(
        zip.len() <= 100_000,
        "The archive contains too many entries"
    );
    if archive::archive_kind(&zip) != ArchiveKind::Unknown {
        return Ok(None);
    }
    let has_entry = |zip: &ZipArchive<_>, name: &str| zip.index_for_name(name).is_some();
    let mod_data = crate::mod_meta::inspect_jar_archive(&mut zip, Path::new(name))?;
    if mod_data.5 != "Unknown"
        || has_entry(&zip, "litemod.json")
        || has_entry(&zip, "META-INF/nil/mappings.json")
    {
        return Ok(Some(ImportKind::Resource(ResourceKind::Mods)));
    }

    let pack_meta = zip.by_name("pack.mcmeta").ok().and_then(|entry| {
        const LIMIT: u64 = 1024 * 1024;
        if entry.is_dir() || entry.is_symlink() || entry.size() > LIMIT {
            return None;
        }
        serde_json::from_reader::<_, serde_json::Value>(entry.take(LIMIT)).ok()
    });
    let has_pack_meta = pack_meta
        .as_ref()
        .and_then(|value| value.get("pack"))
        .is_some_and(serde_json::Value::is_object);
    let has_data = || zip.file_names().filter_map(Result::ok).any(|name| name.starts_with("data/"));
    let has_assets = || zip.file_names().filter_map(Result::ok).any(|name| name.starts_with("assets/"));
    let result = if has_pack_meta && (has_assets() || !has_data()) {
        Some(ImportKind::Resource(ResourceKind::ResourcePacks))
    } else if has_entry(&zip, "pack.txt") {
        Some(ImportKind::Resource(ResourceKind::TexturePacks))
    } else if has_pack_meta && has_data() {
        Some(ImportKind::Resource(ResourceKind::DataPacks))
    } else if zip
        .file_names()
        .filter_map(Result::ok)
        .any(|name| name.rsplit('/').next() == Some("level.dat"))
    {
        Some(ImportKind::World)
    } else if zip.file_names().filter_map(Result::ok).any(|name| {
        name.split('/')
            .any(|part| part.eq_ignore_ascii_case("shaders"))
    }) {
        Some(ImportKind::Resource(ResourceKind::ShaderPacks))
    } else {
        None
    };
    Ok(result)
}

pub(crate) enum FileSource {
    Local(PathBuf),
    Download(File),
}

impl FileSource {
    fn open(self) -> Result<File> {
        match self {
            Self::Local(path) => open_resource_file(&path),
            Self::Download(mut file) => {
                file.rewind()?;
                Ok(file)
            }
        }
    }
}

pub(crate) struct ResourceImport {
    pub kind: ImportKind,
    pub filename: OsString,
    pub source: FileSource,
    pub metadata: Option<Box<PwTomlMetadata>>,
}

impl ResourceImport {
    pub(crate) fn install(
        self,
        store: &Store,
        instance: &Instance,
        progress: &Arc<TaskProgress>,
    ) -> Result<PathBuf> {
        let _lock = store.lock()?;
        store.checked_instance(instance)?;
        let game = instance.checked_game_dir()?;
        let folder = match self.kind {
            ImportKind::Resource(ResourceKind::DataPacks) => {
                anyhow::bail!("Data packs must be added to a world")
            }
            ImportKind::Resource(kind) => game.join(kind.folder_name()),
            ImportKind::World => game.join("saves"),
        };
        if let Ok(metadata) = fs::symlink_metadata(&folder) {
            ensure!(
                metadata.is_dir() && archive::plain_copy_entry(&metadata),
                "Invalid instance resource folder"
            );
        }
        validate_filename(&self.filename)?;
        if self.kind == ImportKind::World {
            return crate::worlds::install_open_world_zip_with_progress(
                &folder,
                self.source.open()?,
                &self.filename,
                Some(progress),
            );
        }
        fs::create_dir_all(&folder)?;
        let destination = folder.join(&self.filename);
        if let FileSource::Local(path) = &self.source
            && let Ok(existing) = fs::canonicalize(&destination)
            && existing == fs::canonicalize(path)?
        {
            return Ok(destination);
        }
        if let Some(meta) = &self.metadata {
            let index = folder.join(".index");
            if let Ok(existing) = fs::symlink_metadata(&index) {
                ensure!(
                    existing.is_dir() && archive::plain_copy_entry(&existing),
                    "Invalid resource index folder"
                );
            }
            let record = index.join(format!("{}.pw.toml", meta.slug));
            ensure!(
                fs::symlink_metadata(record)
                    .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
                "This CurseForge project is already registered in the instance"
            );
        }
        let mut input = self.source.open()?;
        let mut staged = NamedTempFile::new_in(&folder)?;
        std::io::copy(&mut input, staged.as_file_mut())?;
        staged
            .persist_noclobber(&destination)
            .with_context(|| format!("Install {}", destination.display()))?;
        if let Some(meta) = &self.metadata
            && let Err(error) = write_pw_toml(&folder, meta)
        {
            if let Err(rollback) = fs::remove_file(&destination) {
                return Err(error.context(format!(
                    "Could not remove the unindexed resource ({rollback})"
                )));
            }
            return Err(error);
        }
        Ok(destination)
    }
}

pub(crate) fn validate_filename(name: &OsStr) -> Result<()> {
    let mut parts = Path::new(name).components();
    ensure!(
        matches!(parts.next(), Some(Component::Normal(part)) if part == name)
            && parts.next().is_none()
            && !name.to_string_lossy().contains(['/', '\\', ':'])
            && !name.to_string_lossy().chars().any(char::is_control),
        "Invalid resource filename"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn write_zip(path: &Path, entries: &[(&str, &str)]) -> Result<()> {
        let mut zip = zip::ZipWriter::new(File::create(path)?);
        for (name, data) in entries {
            zip.start_file(*name, SimpleFileOptions::default())?;
            zip.write_all(data.as_bytes())?;
        }
        zip.finish()?;
        Ok(())
    }

    #[test]
    fn identifies_dropped_resources_before_falling_back_to_instance_import() -> Result<()> {
        use ResourceKind::{DataPacks, Mods, ResourcePacks, ShaderPacks, TexturePacks};
        let directory = tempfile::tempdir()?;
        let pack = r#"{"pack":{"pack_format":15}}"#;
        let fixtures: &[(&str, &[(&str, &str)], Option<ImportKind>)] = &[
            (
                "fabric.jar",
                &[
                    ("fabric.mod.json", r#"{"id":"fixture"}"#),
                    ("pack.mcmeta", pack),
                ],
                Some(ImportKind::Resource(Mods)),
            ),
            (
                "textures.zip",
                &[("pack.mcmeta", pack), ("assets/test/test.png", "")],
                Some(ImportKind::Resource(ResourcePacks)),
            ),
            (
                "old.zip",
                &[("pack.txt", "Classic textures")],
                Some(ImportKind::Resource(TexturePacks)),
            ),
            (
                "data.zip",
                &[
                    ("pack.mcmeta", pack),
                    ("data/test/function/sample.mcfunction", ""),
                ],
                Some(ImportKind::Resource(DataPacks)),
            ),
            (
                "shader.zip",
                &[("nested/shaders/composite.fsh", "")],
                Some(ImportKind::Resource(ShaderPacks)),
            ),
            (
                "save.zip",
                &[("My world/level.dat", "")],
                Some(ImportKind::World),
            ),
            (
                "modpack.zip",
                &[
                    ("manifest.json", "{}"),
                    ("overrides/saves/world/level.dat", "fixture"),
                ],
                None,
            ),
            ("modrinth.mrpack", &[("modrinth.index.json", "{}")], None),
        ];
        for &(file, entries, expected) in fixtures {
            let path = directory.path().join(file);
            write_zip(&path, entries)?;
            assert_eq!(identify(&path, OsStr::new(file))?, expected, "{file}");
        }
        assert!(validate_filename(OsStr::new("../wrong.jar")).is_err());
        assert!(validate_filename(OsStr::new("folder\\wrong.jar")).is_err());
        assert!(validate_filename(OsStr::new("world-世界.zip")).is_ok());
        Ok(())
    }

    #[test]
    fn downloaded_resource_preserves_the_selected_name_and_existing_files() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().join("launcher"))?;
        let profile = store.create("Receiver", "", "1.21.1", "default")?;
        let path = directory.path().join("anonymous-download");
        write_zip(&path, &[("fabric.mod.json", r#"{"id":"fixture"}"#)])?;
        let progress = TaskProgress::noop();
        let resource = || -> Result<ResourceImport> {
            let file = File::open(&path)?;
            assert_eq!(
                identify_file(file.try_clone()?, OsStr::new("Named.jar"))?,
                Some(ImportKind::Resource(ResourceKind::Mods))
            );
            Ok(ResourceImport {
                kind: ImportKind::Resource(ResourceKind::Mods),
                filename: "Named.jar".into(),
                source: FileSource::Download(file),
                metadata: None,
            })
        };
        let installed = resource()?.install(&store, &profile, &progress)?;
        assert_eq!(installed, profile.game_dir().join("mods/Named.jar"));
        assert_eq!(fs::read(&installed)?, fs::read(&path)?);
        fs::write(&installed, "existing user file")?;
        assert!(resource()?.install(&store, &profile, &progress).is_err());
        assert_eq!(fs::read_to_string(installed)?, "existing user file");
        Ok(())
    }
}
