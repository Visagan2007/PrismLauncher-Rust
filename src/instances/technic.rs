use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufReader, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use md5::{Digest, Md5};
use reqwest::{Url, blocking::Client, redirect};
use serde::Deserialize;
use serde_json::Value;
use zip::ZipArchive;

use crate::system::http::{self, DigestKind, DownloadJobOptions, ExpectedHash, TransferError};
use crate::system::progress::TaskProgress;
use crate::technic::SolderMod;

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
        self.install_technic_pack_with_progress(archives, options, None)
    }

    pub(crate) fn install_technic_pack_with_progress(
        &self,
        archives: impl ExactSizeIterator<Item = Result<TechnicArchive>>,
        options: TechnicInstallOptions<'_>,
        progress: Option<&Arc<TaskProgress>>,
    ) -> Result<Instance> {
        check_cancelled_with_progress(options.cancelled, progress)?;
        let eff_cancel = options
            .cancelled
            .or_else(|| progress.map(|p| p.cancelled_flag()));
        validate_label("Technic instance name", options.name)?;
        let stage = self.stage()?;
        let game = stage.path().join("minecraft");
        fs::create_dir(&game)?;
        let total = archives.len();
        if let Some(cb) = options.on_progress {
            cb(0, total);
        }
        if let Some(prog) = progress
            && total > 0
        {
            prog.set_status("Extracting modpack");
            prog.set_progress(0, Some(total as u64));
            prog.set_details(format!("Extracting 0 of {total}"));
        }
        for (index, entry) in archives.enumerate() {
            check_cancelled_with_progress(options.cancelled, progress)?;
            let mut archive = entry?;
            verify_archive(&mut archive, eff_cancel)?;
            extract_archive(archive.file, &game, eff_cancel)?;
            if let Some(cb) = options.on_progress {
                cb(index + 1, total);
            }
            if let Some(prog) = progress {
                prog.set_progress((index + 1) as u64, Some(total as u64));
                prog.set_details(format!("Extracting {} of {total}", index + 1));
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
        check_cancelled_with_progress(options.cancelled, progress)?;
        self.commit(stage.path(), options.name, options.group)
    }

    pub(crate) fn install_technic_mods_with_progress(
        &self,
        mods: &[SolderMod],
        allow_url: fn(&Url) -> bool,
        options: TechnicInstallOptions<'_>,
        progress: Option<&Arc<TaskProgress>>,
    ) -> Result<Instance> {
        check_cancelled_with_progress(options.cancelled, progress)?;
        validate_label("Technic instance name", options.name)?;
        let total = mods.len();
        if let Some(cb) = options.on_progress {
            cb(0, total);
        }

        struct StagedTechnicArchive {
            path: PathBuf,
            md5: Option<[u8; 16]>,
            expected_size: Option<u64>,
        }

        let download_stage = self.stage()?;
        let staged: Vec<Mutex<Option<StagedTechnicArchive>>> =
            (0..total).map(|_| Mutex::new(None)).collect();
        if total > 0 {
            let client = build_technic_solder_client(allow_url)?;
            let indices: Vec<usize> = (0..total).collect();
            let dummy_cancel = AtomicBool::new(false);
            let cancel_flag = options
                .cancelled
                .or_else(|| progress.map(|p| p.cancelled_flag()))
                .unwrap_or(&dummy_cancel);
            if let Some(prog) = progress {
                prog.set_status("Downloading modpack");
            }

            let run_job = |tx: Option<std::sync::mpsc::Sender<()>>| -> Result<()> {
                let _tx_guard = tx;
                http::run_download_job(
                    &indices,
                    DownloadJobOptions::new("Download Technic modpack files", progress.is_some()),
                    progress,
                    cancel_flag,
                    |&idx| Some(mods[idx].url.clone()),
                    |&idx, step, worker_cancel| {
                        let item = &mods[idx];
                        if worker_cancel.load(Ordering::Relaxed)
                            || progress.is_some_and(|p| p.is_cancelled())
                        {
                            return Err(TransferError::cancelled(Some(&item.url)));
                        }
                        if !allow_url(&item.url) {
                            return Err(TransferError::new(
                                Some(&item.url),
                                "Technic download URL is outside allowed origins",
                            ));
                        }
                        let attempt = || -> std::result::Result<(), TransferError> {
                            let response = client
                                .get(item.url.clone())
                                .send()
                                .map_err(|err| TransferError::from_reqwest(Some(&item.url), err))?;
                            let status = response.status();
                            if !status.is_success() {
                                let retry_after = if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
                                    response
                                        .headers()
                                        .get(reqwest::header::RETRY_AFTER)
                                        .and_then(|v| v.to_str().ok())
                                        .and_then(http::parse_retry_after)
                                } else {
                                    None
                                };
                                return Err(TransferError::from_http_status(
                                    Some(&item.url),
                                    status,
                                    retry_after,
                                ));
                            }
                            if let (Some(expected), Some(actual)) =
                                (item.size, response.content_length())
                                && actual != expected
                            {
                                return Err(TransferError::new(
                                    Some(&item.url),
                                    format!("Expected {expected} bytes, server returned {actual}"),
                                ));
                            }
                            let mut file = tempfile::NamedTempFile::new_in(download_stage.path())
                                .map_err(|err| {
                                    TransferError::from_anyhow(Some(&item.url), err.into())
                                })?;
                            let md5_hex = item.md5.map(|digest| {
                                digest.iter().map(|b| format!("{b:02x}")).collect::<String>()
                            });
                            let expected_hash = md5_hex.as_deref().map(|hex| ExpectedHash {
                                kind: DigestKind::Md5,
                                hex,
                            });
                            http::stream_to_file(
                                response,
                                &mut file,
                                1024 * 1024 * 1024,
                                item.size,
                                expected_hash,
                                Some(worker_cancel),
                                Some(step),
                            )
                            .map_err(|err| TransferError::from_anyhow(Some(&item.url), err))?;
                            if worker_cancel.load(Ordering::Relaxed)
                                || progress.is_some_and(|p| p.is_cancelled())
                            {
                                return Err(TransferError::cancelled(Some(&item.url)));
                            }
                            file.flush().map_err(|err| {
                                TransferError::from_anyhow(Some(&item.url), err.into())
                            })?;
                            let path = file
                                .into_temp_path()
                                .keep()
                                .map_err(|err| {
                                    TransferError::from_anyhow(Some(&item.url), err.into())
                                })?;
                            *staged[idx].lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(StagedTechnicArchive {
                                    path,
                                    md5: item.md5,
                                    expected_size: item.size,
                                });
                            Ok(())
                        };
                        attempt().map_err(|mut err| {
                            if !err.is_cancelled {
                                err.message =
                                    format!("Download {} {}: {}", item.name, item.version, err.message);
                            }
                            err
                        })?;

                        if let Some(sender) = _tx_guard.as_ref() {
                            let _ = sender.send(());
                        }
                        Ok(())
                    },
                )
            };
            if let Some(cb) = options.on_progress {
                let (tx, rx) = std::sync::mpsc::channel::<()>();
                std::thread::scope(|scope| {
                    let worker = scope.spawn(move || run_job(Some(tx)));
                    for (index, ()) in rx.into_iter().enumerate() {
                        cb(index + 1, total);
                    }
                    worker
                        .join()
                        .map_err(|_| anyhow::anyhow!("Technic download worker panicked"))?
                })?;
            } else {
                run_job(None)?;
            }
        }

        let archives = staged.into_iter().map(|slot| {
            let entry = slot
                .into_inner()
                .unwrap_or_else(|e| e.into_inner())
                .context("Missing downloaded Technic archive")?;
            let file =
                File::open(&entry.path).context("Reopen downloaded Technic archive")?;
            Ok(TechnicArchive {
                file,
                md5: entry.md5,
                expected_size: entry.expected_size,
            })
        });
        self.install_technic_pack_with_progress(
            archives,
            TechnicInstallOptions {
                on_progress: None,
                ..options
            },
            progress,
        )
    }
}

fn build_technic_solder_client(allow_url: fn(&Url) -> bool) -> Result<Client> {
    Ok(http::client_builder(
        http::configured_timeout().max(Duration::from_secs(300)),
    )?
    .referer(false)
    .redirect(redirect::Policy::custom(move |attempt| {
        let url = attempt.url();
        let downgrade = attempt
            .previous()
            .last()
            .is_some_and(|prior| prior.scheme() == "https" && url.scheme() != "https");
        if attempt.previous().len() >= 5 || downgrade || !allow_url(url) {
            attempt.error("Technic download redirect is unsafe or exceeded the redirect limit")
        } else {
            attempt.follow()
        }
    }))
    .build()?)
}

fn check_cancelled_with_progress(
    cancelled: Option<&AtomicBool>,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed))
            && !progress.is_some_and(|p| p.is_cancelled()),
        "Technic installation cancelled"
    );
    Ok(())
}

fn read_profile(root: &Path, fallback: Option<&str>) -> Result<Profile> {
    let jar = root.join("bin/modpack.jar");
    let version = root.join("bin/version.json");
    let (json, fml) = if is_file(&jar) {
        let mut jar =
            ZipArchive::new(BufReader::new(File::open(jar)?)).context("Open Technic bin/modpack.jar")?;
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

fn read_entry<R: Read + Seek>(archive: &mut ZipArchive<R>, name: &str) -> Result<Option<Vec<u8>>> {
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

    #[test]
    fn install_technic_mods_with_progress_downloads_solder_concurrently_and_emits_phases()
    -> Result<()> {
        use crate::system::progress::{TaskProgress, TaskStepState};
        use crate::technic::SolderMod;
        use reqwest::Url;
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        use std::sync::{Arc, Condvar, Mutex};
        use std::thread;
        use std::time::Duration;

        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().into())?;
        let zip1 = zip_bytes(&[
            (
                "bin/version.json",
                br#"{"inheritsFrom":"1.20.1","libraries":[{"name":"net.fabricmc:fabric-loader:0.16.10"}]}"#,
            ),
            ("config/shared.cfg", b"first"),
        ])?;
        let zip2 = zip_bytes(&[("config/shared.cfg", b"second")])?;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let arrivals = Arc::new((Mutex::new(0usize), Condvar::new()));
        let arrivals_srv = Arc::clone(&arrivals);
        let z1 = zip1.clone();
        let z2 = zip2.clone();
        let server = thread::spawn(move || -> Result<()> {
            let mut handlers = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept()?;
                let arr = Arc::clone(&arrivals_srv);
                let z1 = z1.clone();
                let z2 = z2.clone();
                handlers.push(thread::spawn(move || -> Result<()> {
                    let mut reader = BufReader::new(&mut stream);
                    let mut req = String::new();
                    reader.read_line(&mut req)?;
                    let mut line = String::new();
                    while reader.read_line(&mut line)? > 0 {
                        if line == "\r\n" {
                            break;
                        }
                        line.clear();
                    }
                    let (lock, cv) = &*arr;
                    let mut count = lock.lock().unwrap();
                    *count += 1;
                    cv.notify_all();
                    let (guard, _) = cv
                        .wait_timeout_while(count, Duration::from_secs(3), |c| *c < 2)
                        .unwrap();
                    ensure!(*guard >= 2, "Expected 2 concurrent Technic Solder workers");
                    drop(guard);

                    let body = if req.contains("/mod1.zip") { z1 } else { z2 };
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )?;
                    stream.write_all(&body)?;
                    Ok(())
                }));
            }
            for h in handlers {
                h.join().unwrap()?;
            }
            Ok(())
        });

        let mods = [
            SolderMod {
                name: "mod1".into(),
                version: "1.0".into(),
                url: Url::parse(&format!("http://{addr}/mod1.zip"))?,
                md5: Some(Md5::digest(&zip1).into()),
                size: Some(zip1.len() as u64),
            },
            SolderMod {
                name: "mod2".into(),
                version: "1.0".into(),
                url: Url::parse(&format!("http://{addr}/mod2.zip"))?,
                md5: Some(Md5::digest(&zip2).into()),
                size: Some(zip2.len() as u64),
            },
        ];

        let seen_statuses = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_snapshots =
            Arc::new(std::sync::Mutex::new(Vec::<(String, u64, Option<u64>, String)>::new()));
        let seen_clone = Arc::clone(&seen_statuses);
        let snap_clone = Arc::clone(&seen_snapshots);
        let prog_cell = Arc::new(std::sync::Mutex::new(None::<Arc<TaskProgress>>));
        let prog_cell_wake = Arc::clone(&prog_cell);
        let progress = TaskProgress::with_wake(Arc::new(move || {
            if let Some(p) = prog_cell_wake.lock().unwrap().as_ref() {
                let snap = p.snapshot();
                let entry = (
                    snap.status.clone(),
                    snap.current,
                    snap.total,
                    snap.details.clone(),
                );
                let mut snaps = snap_clone.lock().unwrap();
                if snaps.last() != Some(&entry) {
                    snaps.push(entry);
                }
                drop(snaps);
                if !snap.status.is_empty() {
                    let mut list = seen_clone.lock().unwrap();
                    if list.last() != Some(&snap.status) {
                        list.push(snap.status);
                    }
                }
            }
        }));
        *prog_cell.lock().unwrap() = Some(Arc::clone(&progress));

        let allow_loopback = |url: &Url| -> bool {
            url.scheme() == "http" && url.host_str() == Some("127.0.0.1")
        };
        let reported = std::cell::RefCell::new(Vec::new());
        let report = |done, total| reported.borrow_mut().push((done, total));
        let installed = store.install_technic_mods_with_progress(
            &mods,
            allow_loopback,
            TechnicInstallOptions {
                name: "SolderConcurrent",
                group: "",
                icon: "",
                minecraft: None,
                cancelled: Some(progress.cancelled_flag()),
                on_progress: Some(&report),
            },
            Some(&progress),
        )?;
        assert_eq!(reported.into_inner(), [(0, 2), (1, 2), (2, 2)]);
        server.join().unwrap()?;

        assert_eq!(
            fs::read(installed.game_dir().join("config/shared.cfg"))?,
            b"second"
        );
        let snap = progress.snapshot();
        assert!(snap.is_multi_step);
        assert!(
            snap.steps
                .iter()
                .all(|s| s.state == TaskStepState::Succeeded)
        );
        let statuses = seen_statuses.lock().unwrap();
        assert!(
            statuses.iter().any(|s| s == "Downloading modpack"),
            "expected 'Downloading modpack' status, got {:?}",
            *statuses
        );
        assert!(
            statuses.iter().any(|s| s == "Extracting modpack"),
            "expected 'Extracting modpack' status, got {:?}",
            *statuses
        );
        let snaps = seen_snapshots.lock().unwrap();
        let reset_idx = snaps
            .iter()
            .position(|(status, current, total, details)| {
                status == "Extracting modpack"
                    && *current == 0
                    && *total == Some(2)
                    && details == "Extracting 0 of 2"
            })
            .with_context(|| format!("expected extraction reset before archive #1, got {snaps:?}"))?;
        let first_extracted_idx = snaps
            .iter()
            .position(|(status, current, total, details)| {
                status == "Extracting modpack"
                    && *current == 1
                    && *total == Some(2)
                    && details == "Extracting 1 of 2"
            })
            .with_context(|| format!("expected Extracting 1 of 2 snapshot, got {snaps:?}"))?;
        assert!(
            reset_idx < first_extracted_idx,
            "extraction reset must occur before archive #1 completes: {snaps:?}"
        );
        Ok(())
    }
}
