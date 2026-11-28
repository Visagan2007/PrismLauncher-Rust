use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, ensure};
use md5::{Digest, Md5};
use serde::Deserialize;
use serde_json::Value;
use zip::ZipArchive;

use super::jarmods::add_jar_mod;
use super::{
    Instance, Store, is_file, is_loader_version, safe_zip_path, validate_label,
    write_instance_profile,
};

const MAX_METADATA: u64 = 16 * 1024 * 1024;

pub(crate) struct TechnicArchive {
    pub file: File,
    pub md5: Option<[u8; 16]>,
    pub expected_size: Option<u64>,
}

pub(crate) struct TechnicInstallOptions<'a> {
    pub name: &'a str,
    pub group: &'a str,
    pub icon: &'a str,
    pub minecraft: Option<&'a str>,
    pub cancelled: Option<&'a AtomicBool>,
    pub on_progress: Option<&'a dyn Fn(usize, usize)>,
}

struct Profile {
    minecraft: String,
    loader: Option<(&'static str, String)>,
    legacy_jar_mod: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublishedVersion {
    inherits_from: Option<String>,
    #[serde(default)]
    libraries: Vec<Library>,
    #[serde(default)]
    arguments: Arguments,
}

#[derive(Deserialize)]
struct Library {
    #[serde(default)]
    name: String,
}

#[derive(Default, Deserialize)]
struct Arguments {
    #[serde(default)]
    game: Vec<Value>,
}

impl Store {
    pub(crate) fn install_technic_pack(
        &self,
        archives: impl ExactSizeIterator<Item = Result<TechnicArchive>>,
        options: TechnicInstallOptions<'_>,
    ) -> Result<Instance> {
        check_cancelled(options.cancelled)?;
        validate_label("Technic instance name", options.name)?;
        let stage = self.stage()?;
        let game = stage.path().join("minecraft");
        fs::create_dir(&game)?;
        let total = archives.len();
        if let Some(progress) = options.on_progress {
            progress(0, total);
        }
        for (index, entry) in archives.enumerate() {
            check_cancelled(options.cancelled)?;
            let mut archive = entry?;
            verify_archive(&mut archive, options.cancelled)?;
            extract_archive(archive.file, &game, options.cancelled)?;
            if let Some(progress) = options.on_progress {
                progress(index + 1, total);
            }
        }

        let profile = read_profile(&game, options.minecraft)?;
        validate_label("Technic Minecraft version", &profile.minecraft)?;
        if let Some((_, loader_version)) = &profile.loader {
            ensure!(
                is_loader_version(loader_version),
                "Invalid Technic loader version"
            );
        }
        let icon = if !matches!(options.icon, "" | "default") {
            options.icon.to_owned()
        } else {
            let target_key = super::icon::sanitize_icon_key(
                &format!("Technic_{}_Icon", options.name),
                "technic_icon",
            );
            super::icon::install_bundled_icon_from_dir(self.icons_dir(), &game, &[], &target_key)
                .unwrap_or_else(|| "grass".to_owned())
        };
        write_instance_profile(
            stage.path(),
            options.name,
            &profile.minecraft,
            &icon,
            profile
                .loader
                .as_ref()
                .map(|(uid, version)| (*uid, version.as_str())),
        )?;
        if profile.legacy_jar_mod {
            add_jar_mod(stage.path(), &game.join("bin/modpack.jar"))?;
        }
        let _lock = self.lock()?;
        check_cancelled(options.cancelled)?;
        self.commit(stage.path(), options.name, options.group)
    }
}

fn read_profile(root: &Path, fallback: Option<&str>) -> Result<Profile> {
    let jar = root.join("bin/modpack.jar");
    let version = root.join("bin/version.json");
    let (json, fml) = if is_file(&jar) {
        let mut jar = ZipArchive::new(File::open(jar)?).context("Open Technic bin/modpack.jar")?;
        if let Some(version) = read_entry(&mut jar, "version.json")? {
            let fml = read_entry(&mut jar, "fmlversion.properties")?;
            (
                version,
                fml.and_then(|bytes| property(&bytes, "fmlbuild.mcversion")),
            )
        } else {
            let minecraft = fallback.filter(|version| !version.is_empty()).context(
                "No version.json in Technic bin/modpack.jar and the Minecraft version is unknown",
            )?;
            let loader = read_entry(&mut jar, "forgeversion.properties")?
                .map(|bytes| forge_properties(&bytes))
                .transpose()?;
            return Ok(Profile {
                minecraft: minecraft.to_owned(),
                loader,
                legacy_jar_mod: true,
            });
        }
    } else if is_file(&version) {
        (read_metadata(File::open(version)?)?, None)
    } else {
        let minecraft = fallback
            .filter(|version| !version.is_empty())
            .context("No Minecraft version specified for the Technic pack")?;
        return Ok(Profile {
            minecraft: minecraft.to_owned(),
            loader: None,
            legacy_jar_mod: false,
        });
    };

    let version: PublishedVersion =
        serde_json::from_slice(&json).context("Could not understand Technic version.json")?;
    let minecraft = version
        .inherits_from
        .filter(|version| !version.is_empty())
        .or(fml)
        .context("Technic version.json has no inheritsFrom")?;
    let mut loader = None;
    'libraries: for library in version.libraries {
        let coordinate = library.name;
        if coordinate.starts_with("net.neoforged.fancymodloader:") {
            let version = version.arguments.game.windows(2).find_map(|pair| {
                matches!(
                    pair[0].as_str(),
                    Some("--fml.neoForgeVersion" | "--fml.forgeVersion")
                )
                .then(|| pair[1].as_str().filter(|version| !version.is_empty()))
                .flatten()
            });
            loader = version.map(|version| ("net.neoforged", version.to_owned()));
            break 'libraries;
        }
        if let Some(version) = coordinate
            .strip_prefix("net.minecraftforge:forge:")
            .or_else(|| coordinate.strip_prefix("net.minecraftforge:fmlloader:"))
            && let Some((game, forge)) = version.split_once('-')
        {
            let forge = forge.split(':').next().unwrap_or(forge);
            let forge = if game == "1.7.10" {
                forge.split('-').next().unwrap_or(forge)
            } else {
                forge
            };
            loader = Some(("net.minecraftforge", forge.to_owned()));
            break 'libraries;
        }
        for (prefix, uid) in [
            ("net.minecraftforge:minecraftforge:", "net.minecraftforge"),
            ("net.fabricmc:fabric-loader:", "net.fabricmc.fabric-loader"),
            ("org.quiltmc:quilt-loader:", "org.quiltmc.quilt-loader"),
        ] {
            if let Some(version) = coordinate.strip_prefix(prefix) {
                loader = Some((
                    uid,
                    version.split(':').next().unwrap_or_default().to_owned(),
                ));
                break 'libraries;
            }
        }
    }
    Ok(Profile {
        minecraft,
        loader,
        legacy_jar_mod: false,
    })
}

fn forge_properties(contents: &[u8]) -> Result<(&'static str, String)> {
    let numbers = ["major", "minor", "revision", "build"]
        .into_iter()
        .map(|key| {
            property(contents, &format!("forge.{key}.number"))
                .filter(|value| !value.is_empty())
                .context("Invalid Technic forgeversion.properties")
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(("net.minecraftforge", numbers.join(".")))
}

fn property(contents: &[u8], wanted: &str) -> Option<String> {
    let contents = String::from_utf8_lossy(contents);
    contents
        .lines()
        .filter_map(|line| line.split_once('='))
        .find(|(name, _)| name.trim() == wanted)
        .map(|(_, value)| value.trim().to_owned())
}

fn read_metadata(reader: impl Read) -> Result<Vec<u8>> {
    let mut contents = Vec::new();
    reader.take(MAX_METADATA + 1).read_to_end(&mut contents)?;
    ensure!(
        contents.len() as u64 <= MAX_METADATA,
        "Technic version metadata is too large"
    );
    Ok(contents)
}

fn read_entry(archive: &mut ZipArchive<File>, name: &str) -> Result<Option<Vec<u8>>> {
    if archive.index_for_name(name).is_none() {
        return Ok(None);
    }
    let entry = archive.by_name(name)?;
    safe_zip_path(&entry)?;
    read_metadata(entry).map(Some)
}

fn verify_archive(archive: &mut TechnicArchive, cancelled: Option<&AtomicBool>) -> Result<()> {
    if let Some(expected) = archive.expected_size {
        ensure!(
            archive.file.metadata()?.len() == expected,
            "Incorrect Technic archive size"
        );
    }
    if let Some(expected) = archive.md5 {
        archive.file.rewind()?;
        let mut digest = Md5::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            check_cancelled(cancelled)?;
            let count = archive.file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            digest.update(&buffer[..count]);
        }
        ensure!(
            digest.finalize().as_slice() == expected,
            "Technic archive MD5 mismatch"
        );
    }
    archive.file.rewind()?;
    Ok(())
}

fn extract_archive(file: File, game: &Path, cancelled: Option<&AtomicBool>) -> Result<()> {
    const MAX_ENTRIES: usize = 25_000;
    const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
    const MAX_EXPANDED_BYTES: u64 = 4 * 1024 * 1024 * 1024;

    let mut archive = ZipArchive::new(std::io::BufReader::new(file))
        .context("Read Technic ZIP archive")?;
    ensure!(
        archive.len() <= MAX_ENTRIES,
        "Technic ZIP archive exceeds maximum entry limit"
    );
    let mut files = HashSet::new();
    let mut buffer = [0; 64 * 1024];
    let mut expanded_bytes = 0_u64;
    for index in 0..archive.len() {
        check_cancelled(cancelled)?;
        let item = archive.by_index_raw(index)?;
        let path = safe_zip_path(&item)?;
        let expected = item.size();
        let is_dir = item.is_dir();
        drop(item);
        let output = game.join(&path);
        if is_dir {
            fs::create_dir_all(output)?;
            continue;
        }
        ensure!(
            expected <= MAX_ENTRY_BYTES,
            "Technic ZIP entry exceeds maximum file size"
        );
        expanded_bytes = expanded_bytes
            .checked_add(expected)
            .filter(|&total| total <= MAX_EXPANDED_BYTES)
            .context("Technic ZIP archive exceeds expanded size limit")?;
        let name = path.to_string_lossy().into_owned();
        let key = if cfg!(windows) {
            name.to_lowercase()
        } else {
            name
        };
        ensure!(files.insert(key), "Duplicate file in Technic ZIP");
        fs::create_dir_all(output.parent().context("Invalid Technic ZIP path")?)?;
        let item = archive.by_index(index)?;
        let mut bounded = item.take(expected.saturating_add(1));
        // Later Solder archives can replace files from an earlier archive in the same stage.
        let mut file = File::options()
            .create(true)
            .truncate(true)
            .write(true)
            .open(output)?;
        let mut written = 0_u64;
        loop {
            check_cancelled(cancelled)?;
            let count = bounded.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            written += count as u64;
            ensure!(written <= expected, "Technic ZIP entry exceeds its declared size");
            file.write_all(&buffer[..count])?;
        }
        ensure!(written == expected, "Technic ZIP entry truncated");
    }
    Ok(())
}

fn check_cancelled(cancelled: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "Technic installation cancelled"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn solder_stages_verified_archives_in_order_and_uses_declared_loader() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().into())?;
        let first = archive(&[
            ("bin/version.json", br#"{"inheritsFrom":"1.20.1","libraries":[{"name":"net.fabricmc:fabric-loader:0.16.10"}]}"#),
            ("config/opts.txt", b"first"),
        ])?;
        let second = archive(&[("config/opts.txt", b"second")])?;
        let installed =
            store.install_technic_pack([Ok(first), Ok(second)].into_iter(), options(None))?;
        assert_eq!(installed.version, "1.20.1");
        assert_eq!(
            fs::read(installed.game_dir().join("config/opts.txt"))?,
            b"second"
        );
        let profile = fs::read_to_string(installed.path.join(super::super::PACK))?;
        assert!(profile.contains("net.fabricmc.fabric-loader"));
        assert!(profile.contains("0.16.10"));
        let mut broken = archive(&[("config/opts.txt", b"bad")])?;
        broken.md5 = Some([0; 16]);
        assert!(
            store
                .install_technic_pack([Ok(broken)].into_iter(), options(Some("1.20.1")))
                .is_err()
        );
        assert_eq!(store.list()?.len(), 1);
        Ok(())
    }

    #[test]
    fn legacy_technic_jar_requires_a_version_and_installs_local_jar_mod() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().into())?;
        let jar = zip_bytes(&[("Fixture.class", b"test bytes")])?;
        assert!(
            store
                .install_technic_pack(
                    [Ok(archive(&[("bin/modpack.jar", &jar)])?)].into_iter(),
                    options(None)
                )
                .is_err()
        );
        assert!(store.list()?.is_empty());
        let installed = store.install_technic_pack(
            [Ok(archive(&[("bin/modpack.jar", &jar)])?)].into_iter(),
            options(Some("1.5.2")),
        )?;
        assert_eq!(installed.version, "1.5.2");
        let components: Value =
            serde_json::from_slice(&fs::read(installed.path.join(super::super::PACK))?)?;
        let uid = components["components"][1]["uid"]
            .as_str()
            .context("No local jar mod")?;
        let paths = crate::instances::jar_mod_paths(&installed.path, &[uid.to_owned()])?;
        assert_eq!(fs::read(&paths[0])?, jar);
        Ok(())
    }

    fn options(minecraft: Option<&str>) -> TechnicInstallOptions<'_> {
        TechnicInstallOptions {
            name: "Technic Fixture",
            group: "Imported",
            icon: "",
            minecraft,
            cancelled: None,
            on_progress: None,
        }
    }

    fn zip_bytes(entries: &[(&str, &[u8])]) -> Result<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            zip.start_file(*name, SimpleFileOptions::default())?;
            zip.write_all(bytes)?;
        }
        Ok(zip.finish()?.into_inner())
    }

    fn archive(entries: &[(&str, &[u8])]) -> Result<TechnicArchive> {
        let content = zip_bytes(entries)?;
        let mut file = tempfile::tempfile()?;
        file.write_all(&content)?;
        Ok(TechnicArchive {
            file,
            md5: Some(Md5::digest(&content).into()),
            expected_size: Some(content.len() as u64),
        })
    }

    #[test]
    fn technic_import_installs_bundled_icon_when_present() -> Result<()> {
        let root = tempfile::tempdir()?;
        let icons_dir = root.path().join("icons");
        let store = Store::new(root.path().join("data"))?.with_icons_dir(icons_dir.clone());
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            16,
            16,
            image::Rgba([90, 210, 80, 255]),
        ))
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)?;
        let pack = archive(&[
            ("bin/version.json", br#"{"inheritsFrom":"1.20.1"}"#),
            ("icon.png", &png),
        ])?;
        let installed = store.install_technic_pack(
            std::iter::once(Ok(pack)),
            options(None),
        )?;
        assert_eq!(installed.icon, "Technic_Technic Fixture_Icon");
        assert_eq!(
            fs::read(icons_dir.join("Technic_Technic Fixture_Icon.png"))?,
            png
        );
        Ok(())
    }
}
