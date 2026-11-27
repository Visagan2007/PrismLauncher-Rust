use anyhow::{Context, Result, bail, ensure};
use reqwest::{
    Url,
    blocking::{Client, Response},
    redirect::Policy,
};
use sha1::{Digest, Sha1};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use super::{
    CONFIG, Instance, Store, initialize_instance, is_loader_version, read_config,
    validate_flame_file, validate_label,
};
use crate::{
    curseforge::{self, FlameFileRef, FlameResolvedFile},
    ftb::{FtbFile, FtbManifest, FtbPack, FtbRelease},
};

pub(crate) enum FtbAsset<'a> {
    Direct(&'a str),
    CurseForge(&'a FlameResolvedFile),
}

pub(crate) struct FtbInstallOptions<'a> {
    pub name: Option<&'a str>,
    pub group: &'a str,
    pub icon: &'a str,
    pub manual_files: &'a BTreeMap<u32, PathBuf>,
    pub skipped_blocked: &'a [u32],
    pub cancelled: Option<&'a AtomicBool>,
    pub on_progress: Option<&'a dyn Fn(usize, usize)>,
}

pub(crate) struct FtbDownloads {
    client: Client,
}

impl FtbDownloads {
    pub(crate) fn new() -> Result<Self> {
        let client = crate::system::http::client_builder(
            crate::system::http::configured_timeout().max(Duration::from_secs(300)),
        )?
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || !valid_download_url(attempt.url()) {
                attempt.error("FTB download redirected outside HTTPS")
            } else {
                attempt.follow()
            }
        }))
        .build()?;
        Ok(Self { client })
    }

    pub(crate) fn fetch(
        &self,
        asset: FtbAsset<'_>,
        cancelled: Option<&AtomicBool>,
    ) -> Result<Box<dyn Read>> {
        check_cancelled(cancelled)?;
        match asset {
            FtbAsset::Direct(url) => {
                let url =
                    Url::parse(url).map_err(|_| anyhow::anyhow!("Invalid FTB download URL"))?;
                ensure!(
                    valid_download_url(&url),
                    "FTB download URL must use HTTPS without credentials"
                );
                let response = self
                    .client
                    .get(url)
                    .send()
                    .and_then(Response::error_for_status)
                    .map_err(reqwest::Error::without_url)
                    .context("Request FTB pack file")?;
                Ok(Box::new(response))
            }
            FtbAsset::CurseForge(file) => {
                let no_cancel = AtomicBool::new(false);
                Ok(Box::new(curseforge::download_file(
                    file,
                    cancelled.unwrap_or(&no_cancel),
                    |_, _| {},
                )?))
            }
        }
    }
}

fn valid_download_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
}

pub(crate) fn ftb_curseforge_references(manifest: &FtbManifest) -> Result<Vec<FlameFileRef>> {
    let mut ids: BTreeMap<u32, FlameFileRef> = BTreeMap::new();
    for file in manifest
        .files
        .iter()
        .filter(|file| !file.server_only && direct_url(file).is_none())
    {
        let curse = file
            .curseforge
            .as_ref()
            .filter(|curse| curse.file_id > 0 && curse.project_id > 0)
            .with_context(|| format!("No FTB download information for {}", file.name))?;
        if let Some(previous) = ids.get(&curse.file_id) {
            ensure!(
                previous.project_id == curse.project_id,
                "Conflicting CurseForge projects for FTB file {}",
                curse.file_id
            );
        } else {
            ids.insert(
                curse.file_id,
                FlameFileRef {
                    project_id: curse.project_id,
                    file_id: curse.file_id,
                    required: true,
                },
            );
        }
    }
    Ok(ids.into_values().collect())
}

fn direct_url(file: &FtbFile) -> Option<&str> {
    file.url.as_deref().filter(|url| !url.trim().is_empty())
}

enum FileSource<'a> {
    Download(FtbAsset<'a>),
    Manual {
        file: &'a FlameResolvedFile,
        path: &'a Path,
    },
}

struct PlannedFile<'a> {
    path: PathBuf,
    manifest: &'a FtbFile,
    source: FileSource<'a>,
}

impl Store {
    pub(crate) fn install_ftb_pack<R: Read>(
        &self,
        pack: &FtbPack,
        release: &FtbRelease,
        manifest: &FtbManifest,
        resolved: &[FlameResolvedFile],
        options: FtbInstallOptions<'_>,
        mut fetch: impl FnMut(FtbAsset<'_>) -> Result<R>,
    ) -> Result<Instance> {
        check_cancelled(options.cancelled)?;
        ensure!(
            pack.id > 0
                && release.id > 0
                && manifest.parent == pack.id
                && manifest.id == release.id,
            "The FTB manifest belongs to a different pack release"
        );
        let name = options.name.unwrap_or(&pack.name);
        validate_label("FTB pack name", name)?;
        validate_label("FTB pack version", &manifest.name)?;
        let (minecraft, loader) = components(manifest)?;
        let files = plan_files(manifest, resolved, &options)?;
        let stage = self.stage()?;
        let icon = if matches!(options.icon, "" | "default") {
            "ftb_logo"
        } else {
            options.icon
        };
        initialize_instance(stage.path(), name, minecraft, icon, loader)?;
        let game = stage.path().join(".minecraft");
        fs::rename(stage.path().join("minecraft"), &game)?;
        record_pack_settings(stage.path(), pack, manifest)?;

        let total = files.len();
        if let Some(progress) = options.on_progress {
            progress(0, total);
        }
        for (idx, file) in files.into_iter().enumerate() {
            check_cancelled(options.cancelled)?;
            let destination = game.join(&file.path);
            fs::create_dir_all(destination.parent().context("FTB file has no parent")?)?;
            let mut output = File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&destination)?;
            let install = || -> Result<()> {
                match file.source {
                    FileSource::Download(asset) => {
                        let curse = match &asset {
                            FtbAsset::CurseForge(file) => Some(*file),
                            _ => None,
                        };
                        copy_file(fetch(asset)?, &mut output, file.manifest, options.cancelled)?;
                        if let Some(curse) = curse {
                            curseforge::verify_file(curse, &mut output, options.cancelled)?;
                        }
                    }
                    FileSource::Manual {
                        file: metadata,
                        path,
                    } => {
                        validate_flame_file(metadata, path, options.cancelled)?;
                        copy_file(
                            File::open(path)?,
                            &mut output,
                            file.manifest,
                            options.cancelled,
                        )?;
                        curseforge::verify_file(metadata, &mut output, options.cancelled)?;
                    }
                }
                Ok(())
            };
            install().with_context(|| format!("Install FTB file {}", file.path.display()))?;
            if let Some(progress) = options.on_progress {
                progress(idx + 1, total);
            }
        }
        check_cancelled(options.cancelled)?;
        let _lock = self.lock()?;
        check_cancelled(options.cancelled)?;
        self.commit(stage.path(), name, options.group)
    }
}

type Loader<'a> = (&'static str, &'a str);

fn components(manifest: &FtbManifest) -> Result<(&str, Option<Loader<'_>>)> {
    let minecraft = manifest
        .targets
        .iter()
        .find(|target| target.kind == "game" && target.name == "minecraft")
        .context("The FTB manifest has no Minecraft version")?
        .version
        .as_str();
    validate_label("Minecraft version", minecraft)?;
    let mut loader = None;
    for target in manifest
        .targets
        .iter()
        .filter(|target| target.kind == "modloader")
    {
        let uid = match target.name.as_str() {
            "forge" => "net.minecraftforge",
            "fabric" => "net.fabricmc.fabric-loader",
            "neoforge" => "net.neoforged",
            "quilt" => "org.quiltmc.quilt-loader",
            _ => bail!("Unknown FTB mod loader {}", target.name),
        };
        ensure!(
            is_loader_version(&target.version),
            "Invalid FTB mod loader version"
        );
        let selected = (uid, target.version.as_str());
        ensure!(
            loader.is_none_or(|prior| prior == selected),
            "The FTB manifest requires multiple mod loaders"
        );
        loader = Some(selected);
    }
    Ok((minecraft, loader))
}

fn record_pack_settings(stage: &Path, pack: &FtbPack, manifest: &FtbManifest) -> Result<()> {
    let mut config = read_config(stage)?;
    for (key, value) in [
        ("ManagedPack", "true"),
        ("ManagedPackType", "ftb"),
        ("ManagedPackID", &pack.id.to_string()),
        ("ManagedPackName", &pack.name),
        ("ManagedPackVersionID", &manifest.id.to_string()),
        ("ManagedPackVersionName", &manifest.name),
    ] {
        config.set(key, value);
    }
    fs::write(stage.join(CONFIG), config.lines.join("\n") + "\n")?;
    Ok(())
}

fn plan_files<'a>(
    manifest: &'a FtbManifest,
    resolved: &'a [FlameResolvedFile],
    options: &FtbInstallOptions<'a>,
) -> Result<Vec<PlannedFile<'a>>> {
    let required = ftb_curseforge_references(manifest)?
        .into_iter()
        .map(|file| (file.file_id, file.project_id))
        .collect::<BTreeMap<_, _>>();
    let mut metadata = BTreeMap::new();
    for file in resolved {
        ensure!(
            required.get(&file.file_id) == Some(&file.project_id),
            "Unexpected CurseForge metadata for file {}",
            file.file_id
        );
        ensure!(
            metadata.insert(file.file_id, file).is_none(),
            "Duplicate CurseForge file {}",
            file.file_id
        );
    }
    let mut paths = BTreeSet::new();
    let mut plan = Vec::new();
    for file in manifest.files.iter().filter(|file| !file.server_only) {
        let path = relative_path(&file.path, true)?.join(relative_path(&file.name, false)?);
        ensure!(
            !path.starts_with("jarmods"),
            "This FTB pack requires legacy JAR mods"
        );
        ensure!(
            file.sha1.is_empty()
                || file.sha1.len() == 40 && file.sha1.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Invalid FTB checksum for {}",
            file.name
        );
        let source = if let Some(url) = direct_url(file) {
            FileSource::Download(FtbAsset::Direct(url))
        } else {
            let id = file
                .curseforge
                .as_ref()
                .context("Missing CurseForge file ID")?
                .file_id;
            let resolved = *metadata
                .get(&id)
                .with_context(|| format!("Unresolved CurseForge file {id}"))?;
            if resolved.download_url.is_some() {
                FileSource::Download(FtbAsset::CurseForge(resolved))
            } else if let Some(path) = options.manual_files.get(&id) {
                FileSource::Manual {
                    file: resolved,
                    path,
                }
            } else if options.skipped_blocked.contains(&id) {
                continue;
            } else {
                bail!("FTB file {} requires a manually downloaded file", file.name);
            }
        };
        ensure!(
            paths.insert(path_key(&path)),
            "Duplicate FTB destination {}",
            path.display()
        );
        plan.push(PlannedFile {
            path,
            manifest: file,
            source,
        });
    }
    for path in &paths {
        ensure!(
            !path
                .ancestors()
                .skip(1)
                .any(|parent| paths.contains(parent)),
            "Conflicting FTB file paths around {}",
            path.display()
        );
    }
    Ok(plan)
}

fn path_key(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else {
        path.to_owned()
    }
}

fn relative_path(input: &str, directory: bool) -> Result<PathBuf> {
    let path = input.replace('\\', "/");
    ensure!(
        !path.starts_with('/') && !path.contains(':') && !path.chars().any(char::is_control),
        "Invalid FTB file path {input}"
    );
    let mut output = PathBuf::new();
    for part in path.split('/').filter(|part| !matches!(*part, "" | ".")) {
        ensure!(part != "..", "Invalid FTB file path {input}");
        output.push(part);
    }
    ensure!(
        directory || !output.as_os_str().is_empty() && !path.ends_with('/'),
        "Invalid FTB file name {input}"
    );
    Ok(output)
}

fn copy_file(
    mut input: impl Read,
    mut output: impl Write,
    metadata: &FtbFile,
    cancelled: Option<&AtomicBool>,
) -> Result<()> {
    const MAX_FTB_FILE_BYTES: u64 = 1024 * 1024 * 1024;
    let mut checksum = (!metadata.sha1.is_empty()).then(Sha1::new);
    let mut size = 0_u64;
    let mut buffer = [0; 64 * 1024];
    loop {
        check_cancelled(cancelled)?;
        let count = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => anyhow::bail!("Could not read FTB pack file ({:?})", error.kind()),
        };
        size = size
            .checked_add(count as u64)
            .context("FTB file size overflow")?;
        ensure!(
            size <= MAX_FTB_FILE_BYTES,
            "FTB file exceeds the maximum download size limit"
        );
        ensure!(
            metadata.size.is_none_or(|expected| size <= expected),
            "FTB file exceeds its declared size"
        );
        if let Some(checksum) = &mut checksum {
            checksum.update(&buffer[..count]);
        }
        output.write_all(&buffer[..count])?;
    }
    check_cancelled(cancelled)?;
    ensure!(
        metadata.size.is_none_or(|expected| size == expected),
        "FTB file size does not match provider metadata"
    );
    if let Some(checksum) = checksum {
        ensure!(
            format!("{:x}", checksum.finalize()).eq_ignore_ascii_case(&metadata.sha1),
            "FTB SHA-1 does not match provider metadata"
        );
    }
    Ok(())
}

fn check_cancelled(cancelled: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "FTB pack installation cancelled"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::{cell::RefCell, io::Cursor};

    #[test]
    fn installs_ftb_direct_optional_and_verified_curseforge_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let (pack, mut manifest) = fixture()?;
        let direct = file(
            "./config",
            "empty.txt",
            Some("https://fixture.invalid/empty"),
            b"",
        );
        let mut manual = file("./mods", "blocked.jar", None, b"provided");
        manual.curseforge = Some(crate::ftb::FtbCurseForge {
            project_id: 10,
            file_id: 12,
        });
        let mut curse = file("./mods", "permitted.jar", None, b"allowed");
        curse.curseforge = Some(crate::ftb::FtbCurseForge {
            project_id: 10,
            file_id: 13,
        });
        let mut server = file("./mods", "server.jar", None, b"server");
        server.server_only = true;
        manifest.files = vec![direct, manual, curse, server];
        let ids = ftb_curseforge_references(&manifest)?;
        assert_eq!(
            ids.iter()
                .map(|file| (file.project_id, file.file_id))
                .collect::<Vec<_>>(),
            [(10, 12), (10, 13)]
        );
        let local_file = root.path().join("renamed.jar");
        fs::write(&local_file, "provided")?;
        let resolved = [
            resolved(12, b"provided", None),
            resolved(13, b"allowed", Some("https://fixture.invalid/cf")),
        ];
        let supplied = BTreeMap::from([(12, local_file.clone())]);
        let progress = RefCell::new(Vec::new());
        let report = |done, total| progress.borrow_mut().push((done, total));
        let installed = store.install_ftb_pack(
            &pack,
            &pack.versions[0],
            &manifest,
            &resolved,
            FtbInstallOptions {
                name: Some("Local name"),
                group: "Fixtures",
                icon: "default",
                manual_files: &supplied,
                skipped_blocked: &[],
                cancelled: None,
                on_progress: Some(&report),
            },
            |asset| match asset {
                FtbAsset::Direct("https://fixture.invalid/empty") => {
                    Ok(Cursor::new(b"".as_slice()))
                }
                FtbAsset::CurseForge(file) if file.file_id == 13 => {
                    Ok(Cursor::new(b"allowed".as_slice()))
                }
                _ => panic!("Unexpected transfer from fixture"),
            },
        )?;
        assert_eq!(progress.into_inner(), [(0, 3), (1, 3), (2, 3), (3, 3)]);
        assert_eq!(installed.name, "Local name");
        assert_eq!(installed.icon, "ftb_logo");
        let game = installed.game_dir();
        assert!(game.ends_with(".minecraft"));
        assert_eq!(fs::read(game.join("config/empty.txt"))?, b"");
        assert_eq!(fs::read(game.join("mods/blocked.jar"))?, b"provided");
        assert_eq!(fs::read(game.join("mods/permitted.jar"))?, b"allowed");
        assert!(!game.join("mods/server.jar").exists());
        assert_eq!(fs::read(local_file)?, b"provided");
        let config = read_config(&installed.path)?;
        assert_eq!(config.get("ManagedPackType").as_deref(), Some("ftb"));
        assert_eq!(config.get("ManagedPackID").as_deref(), Some("5"));
        assert_eq!(config.get("ManagedPackVersionID").as_deref(), Some("56"));
        assert_eq!(
            config.get("ManagedPackVersionName").as_deref(),
            Some("Release")
        );
        let profile: Value =
            serde_json::from_reader(File::open(installed.path.join(super::super::PACK))?)?;
        assert_eq!(
            profile["components"][1],
            json!({"uid":"org.quiltmc.quilt-loader","version":"0.28.1"})
        );
        Ok(())
    }

    #[test]
    fn rejects_traversal_wrong_bytes_and_cancellation_without_ftb_instance() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().join("launcher"))?;
        let (pack, mut manifest) = fixture()?;
        let manual = BTreeMap::new();
        let options = || FtbInstallOptions {
            name: None,
            group: "",
            icon: "default",
            manual_files: &manual,
            skipped_blocked: &[],
            cancelled: None,
            on_progress: None,
        };
        manifest.files = vec![file(
            "../outside",
            "test.txt",
            Some("https://fixture.invalid/file"),
            b"test",
        )];
        let unexpected =
            |_: FtbAsset<'_>| -> Result<Cursor<&[u8]>> { panic!("No asset may be fetched") };
        assert!(
            store
                .install_ftb_pack(
                    &pack,
                    &pack.versions[0],
                    &manifest,
                    &[],
                    options(),
                    unexpected
                )
                .is_err()
        );
        manifest.files[0].path = "./config".into();
        let failed =
            store.install_ftb_pack(&pack, &pack.versions[0], &manifest, &[], options(), |_| {
                Ok(Cursor::new(b"fail"))
            });
        assert!(format!("{:#}", failed.unwrap_err()).contains("SHA-1"));
        let cancelled = AtomicBool::new(false);
        let stop = |done, _| {
            if done == 1 {
                cancelled.store(true, Ordering::Relaxed);
            }
        };
        let aborted = store.install_ftb_pack(
            &pack,
            &pack.versions[0],
            &manifest,
            &[],
            FtbInstallOptions {
                cancelled: Some(&cancelled),
                on_progress: Some(&stop),
                ..options()
            },
            |_| Ok(Cursor::new(b"test")),
        );
        assert!(aborted.unwrap_err().to_string().contains("cancelled"));
        assert!(store.list()?.is_empty());
        assert_eq!(fs::read_dir(store.instances_dir())?.count(), 0);
        Ok(())
    }

    fn fixture() -> Result<(FtbPack, FtbManifest)> {
        let specs = json!({"id":1,"minimum":2,"recommended":4});
        let pack = serde_json::from_value(
            json!({"id":5,"name":"Fixture","synopsis":"","description":"","type":"modpack",
            "featured":false,"installs":0,"plays":0,"updated":0,"versions":[{"id":56,"name":"Release","type":"release","updated":0,"specs":specs}],
            "art":[],"authors":[],"tags":[]}),
        )?;
        let manifest = serde_json::from_value(
            json!({"id":56,"parent":5,"name":"Release","type":"release","installs":0,"plays":0,"updated":0,
            "specs":specs,"files":[],"targets":[{"id":1,"type":"game","name":"minecraft","version":"1.21.1","updated":0},
                {"id":-1,"type":"modloader","name":"quilt","version":"0.28.1","updated":0}]}),
        )?;
        Ok((pack, manifest))
    }

    fn file(path: &str, name: &str, url: Option<&str>, bytes: &[u8]) -> FtbFile {
        FtbFile {
            path: path.into(),
            name: name.into(),
            url: url.map(str::to_owned),
            sha1: format!("{:x}", Sha1::digest(bytes)),
            size: Some(bytes.len() as u64),
            server_only: false,
            curseforge: None,
        }
    }

    fn resolved(id: u32, bytes: &[u8], url: Option<&str>) -> FlameResolvedFile {
        FlameResolvedFile {
            project_id: 10,
            project_class_id: None,
            file_id: id,
            file_name: "local.jar".into(),
            target_folder: "mods".into(),
            size: bytes.len() as u64,
            sha1: Some(format!("{:x}", Sha1::digest(bytes))),
            md5: None,
            download_url: url.map(str::to_owned),
            browser_download_url: None,
        }
    }
}
