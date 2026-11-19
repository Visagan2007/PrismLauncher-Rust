use anyhow::{Context, Result, bail, ensure};
use reqwest::{Url, blocking::Client, redirect::Policy};
use serde::Deserialize;
use sha2::{Digest, Sha512};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;
use zip::ZipArchive;

use super::{
    Instance, Store, initialize_instance, is_loader_version, safe_zip_path, validate_label,
};

const INDEX_NAME: &str = "modrinth.index.json";
const INDEX_LIMIT: u64 = 16 * 1024 * 1024;
const CDN_HOST: &str = "cdn.modrinth.com";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    format_version: u32,
    game: String,
    name: String,
    dependencies: BTreeMap<String, String>,
    files: Vec<IndexEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexEntry {
    path: String,
    env: Option<Environment>,
    hashes: Option<Hashes>,
    #[serde(default)]
    downloads: Vec<String>,
    file_size: Option<u64>,
}

#[derive(Deserialize)]
struct Environment {
    client: Option<Side>,
    server: Option<Side>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Side {
    Required,
    Optional,
    Unsupported,
}

#[derive(Deserialize)]
struct Hashes {
    sha512: String,
}

struct Download {
    path: PathBuf,
    sha512: String,
    size: u64,
    urls: Vec<Url>,
}

impl Store {
    pub fn import_mrpack(
        &self,
        source: &Path,
        name: Option<&str>,
        group: &str,
    ) -> Result<Instance> {
        let mut archive =
            ZipArchive::new(File::open(source)?).context("Open Modrinth pack archive")?;
        let raw = read_index(&mut archive)?;
        let index: Index = serde_json::from_slice(&raw).context("Read Modrinth pack index")?;
        ensure!(
            index.format_version == 1,
            "Unsupported Modrinth pack format {}",
            index.format_version
        );
        ensure!(
            index.game == "minecraft",
            "Unsupported Modrinth pack game {}",
            index.game
        );

        let name = name.unwrap_or(&index.name);
        validate_label("Modrinth pack name", name)?;
        let (version, loader) = pack_dependencies(&index.dependencies)?;
        let downloads = prepare_downloads(index.files)?;

        let stage = self.stage()?;
        initialize_instance(stage.path(), name, version, "default", loader)?;
        let minecraft = stage.path().join("minecraft");
        let provenance = stage.path().join("mrpack");
        fs::create_dir(&provenance)?;
        fs::write(provenance.join(INDEX_NAME), raw)?;
        for layer in ["overrides", "client-overrides"] {
            let paths = apply_overrides(&mut archive, &minecraft, layer)?;
            if !paths.is_empty() {
                fs::write(provenance.join(format!("{layer}.txt")), paths)?;
            }
        }

        if !downloads.is_empty() {
            let client = download_client()?;
            for item in &downloads {
                download(&client, &minecraft, item)?;
            }
        }

        let _lock = self.lock()?;
        self.commit(stage.path(), name, group)
    }
}

fn read_index(archive: &mut ZipArchive<File>) -> Result<Vec<u8>> {
    let entry = archive
        .by_name(INDEX_NAME)
        .context("Missing modrinth.index.json at the archive root")?;
    ensure!(
        !entry.is_dir() && safe_zip_path(&entry)? == Path::new(INDEX_NAME),
        "Invalid Modrinth pack index entry",
    );
    let mut raw = Vec::new();
    entry.take(INDEX_LIMIT + 1).read_to_end(&mut raw)?;
    ensure!(
        raw.len() as u64 <= INDEX_LIMIT,
        "Modrinth pack index exceeds 16 MiB"
    );
    Ok(raw)
}

type Loader<'a> = (&'static str, &'a str);

fn pack_dependencies(
    dependencies: &BTreeMap<String, String>,
) -> Result<(&str, Option<Loader<'_>>)> {
    let version = dependencies
        .get("minecraft")
        .context("Modrinth pack does not specify a Minecraft version")?;
    validate_label("Minecraft version", version)?;
    let mut loader = None;
    for (dependency, version) in dependencies {
        let uid = match dependency.as_str() {
            "minecraft" => continue,
            "fabric-loader" => "net.fabricmc.fabric-loader",
            "quilt-loader" => "org.quiltmc.quilt-loader",
            _ => bail!("Unsupported Modrinth pack dependency {dependency}"),
        };
        ensure!(loader.is_none(), "Modrinth pack specifies multiple loaders");
        ensure!(
            is_loader_version(version),
            "Modrinth pack must specify an exact {dependency} version"
        );
        loader = Some((uid, version.as_str()));
    }
    Ok((version, loader))
}

fn prepare_downloads(entries: Vec<IndexEntry>) -> Result<Vec<Download>> {
    let mut paths = BTreeSet::new();
    let mut downloads = Vec::new();
    for entry in entries {
        let side = match entry.env {
            Some(Environment {
                client: Some(client),
                ..
            }) => client,
            Some(Environment {
                server: Some(_), ..
            }) => Side::Unsupported,
            _ => Side::Required,
        };
        if side == Side::Unsupported {
            continue;
        }

        let mut path = index_path(&entry.path)?;
        if side == Side::Optional {
            let mut disabled = path.into_os_string();
            disabled.push(".disabled");
            path = PathBuf::from(disabled);
        }
        ensure!(
            paths.insert(path.clone()),
            "Duplicate Modrinth file path {}",
            path.display()
        );
        let sha512 = entry
            .hashes
            .with_context(|| format!("Missing SHA-512 for {}", path.display()))?
            .sha512;
        ensure!(
            sha512.len() == 128 && sha512.bytes().all(|digit| digit.is_ascii_hexdigit()),
            "Invalid SHA-512 for {}",
            path.display(),
        );
        let size = entry
            .file_size
            .with_context(|| format!("Missing file size for {}", path.display()))?;
        let urls = entry
            .downloads
            .into_iter()
            .filter_map(|candidate| Url::parse(&candidate).ok())
            .filter(is_modrinth_cdn)
            .collect::<Vec<_>>();
        ensure!(
            !urls.is_empty(),
            "No HTTPS Modrinth CDN download for {}",
            path.display()
        );
        downloads.push(Download {
            path,
            sha512,
            size,
            urls,
        });
    }
    for item in &downloads {
        ensure!(
            !item
                .path
                .ancestors()
                .skip(1)
                .any(|parent| paths.contains(parent)),
            "Conflicting Modrinth file paths around {}",
            item.path.display(),
        );
    }
    Ok(downloads)
}

fn index_path(path: &str) -> Result<PathBuf> {
    ensure!(
        !path.contains(['\\', ':'])
            && !path.chars().any(char::is_control)
            && path.split('/').all(|part| !matches!(part, "" | "." | "..")),
        "Modrinth index contains an invalid file path",
    );
    Ok(PathBuf::from(path))
}

fn apply_overrides(archive: &mut ZipArchive<File>, game_dir: &Path, layer: &str) -> Result<String> {
    let mut paths = BTreeSet::new();
    let mut inventory = String::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if entry.name().split('/').next() != Some(layer) {
            continue;
        }
        let path = safe_zip_path(&entry)?;
        let relative = path.strip_prefix(layer)?;
        if relative.as_os_str().is_empty() {
            ensure!(entry.is_dir(), "Expected an override directory for {layer}");
            continue;
        }
        ensure!(
            paths.insert(relative.to_owned()),
            "Duplicate {layer} entry {}",
            relative.display()
        );
        let destination = game_dir.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(destination)?;
            continue;
        }

        let filename = relative
            .to_str()
            .context("Override file path is not UTF-8")?;
        ensure!(
            !filename.chars().any(char::is_control),
            "Override filename contains a control character"
        );
        let parent = destination
            .parent()
            .context("Override file has no parent directory")?;
        fs::create_dir_all(parent)?;
        let mut output = NamedTempFile::new_in(parent)?;
        let size = entry.size();
        let written = io::copy(
            &mut entry.by_ref().take(size.saturating_add(1)),
            &mut output,
        )?;
        ensure!(written == size, "ZIP size mismatch for {layer}/{filename}");
        output.persist(destination)?;
        inventory.push_str(filename);
        inventory.push('\n');
    }
    Ok(inventory)
}

fn is_modrinth_cdn(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some(CDN_HOST)
        && url.port().is_none_or(|port| port == 443)
        && url.username().is_empty()
        && url.password().is_none()
}

fn download_client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("PrismRust/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(300))
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || !is_modrinth_cdn(attempt.url()) {
                attempt.error("Modrinth CDN redirect left the allowed download origin or exceeded the redirect limit")
            } else {
                attempt.follow()
            }
        }))
        .build()?)
}

fn download(client: &Client, game_dir: &Path, item: &Download) -> Result<()> {
    let destination = game_dir.join(&item.path);
    let parent = destination
        .parent()
        .context("Download file has no parent directory")?;
    fs::create_dir_all(parent)?;
    let mut failures = Vec::new();
    for url in &item.urls {
        let attempt = (|| {
            let response = client
                .get(url.clone())
                .send()
                .and_then(reqwest::blocking::Response::error_for_status)
                .map_err(reqwest::Error::without_url)?;
            if let Some(size) = response.content_length() {
                ensure!(
                    size == item.size,
                    "Expected {} bytes, CDN returned {size}",
                    item.size
                );
            }
            let mut output = NamedTempFile::new_in(parent)?;
            copy_verified(response, &mut output, item.size, &item.sha512)?;
            output.persist(&destination)?;
            Ok::<_, anyhow::Error>(())
        })();
        match attempt {
            Ok(()) => return Ok(()),
            Err(error) => failures.push(error.to_string()),
        }
    }
    bail!(
        "Could not download {} from Modrinth CDN ({})",
        item.path.display(),
        failures.join("; ")
    )
}

fn copy_verified(
    mut input: impl Read,
    mut output: impl Write,
    size: u64,
    sha512: &str,
) -> Result<()> {
    let mut digest = Sha512::new();
    let mut total = 0;
    let mut buffer = [0; 32 * 1024];
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        total += count as u64;
        ensure!(
            total <= size,
            "Download exceeds declared size of {size} bytes"
        );
        digest.update(&buffer[..count]);
        output.write_all(&buffer[..count])?;
    }
    ensure!(total == size, "Expected {size} bytes, received {total}");
    ensure!(
        format!("{:x}", digest.finalize()).eq_ignore_ascii_case(sha512),
        "SHA-512 checksum does not match the pack index",
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use zip::{ZipWriter, write::SimpleFileOptions};

    #[test]
    fn imports_client_overrides_and_records_prism_components() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().join("launcher"))?;
        let source = directory.path().join("client.mrpack");
        let manifest = json!({
            "formatVersion": 1,
            "game": "minecraft",
            "name": "Modrinth client",
            "versionId": "fixture",
            "dependencies": {"minecraft": "1.21.1", "fabric-loader": "0.16.14"},
            "files": [{"path": "mods/server.jar", "env": {"client": "unsupported", "server": "required"}}],
        });
        make_pack(
            &source,
            &manifest,
            &[
                ("client-overrides/config/overlap.cfg", "client"),
                ("overrides/config/overlap.cfg", "common"),
                ("overrides/options.txt", "common"),
                ("server-overrides/server.properties", "server"),
            ],
        )?;

        let imported = store.import_mrpack(&source, None, "Imported")?;
        let game = imported.game_dir();
        assert_eq!(imported.name, "Modrinth client");
        assert_eq!(imported.version, "1.21.1");
        assert_eq!(imported.group, "Imported");
        assert_eq!(
            fs::read_to_string(game.join("config/overlap.cfg"))?,
            "client"
        );
        assert_eq!(fs::read_to_string(game.join("options.txt"))?, "common");
        assert!(!game.join("server.properties").exists());
        assert!(!game.join("mods/server.jar").exists());
        let profile: Value =
            serde_json::from_slice(&fs::read(imported.path.join(super::super::PACK))?)?;
        assert_eq!(
            profile["components"][1],
            json!({
                "uid": "net.fabricmc.fabric-loader",
                "version": "0.16.14",
            })
        );
        let source_index: Value =
            serde_json::from_slice(&fs::read(imported.path.join("mrpack").join(INDEX_NAME))?)?;
        assert_eq!(source_index, manifest);
        assert_eq!(
            fs::read_to_string(imported.path.join("mrpack/client-overrides.txt"))?,
            "config/overlap.cfg\n",
        );
        assert_eq!(store.list()?.len(), 1);
        Ok(())
    }

    #[test]
    fn rejects_unsupported_loader_and_invalid_pack_without_publishing() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().join("launcher"))?;
        let source = directory.path().join("unsupported.mrpack");
        let mut manifest = json!({
            "formatVersion": 1,
            "game": "minecraft",
            "name": "Incomplete",
            "versionId": "fixture",
            "dependencies": {"minecraft": "1.21.1", "neoforge": "21.1.0"},
            "files": [{"path": "mods/client.jar"}],
        });
        make_pack(&source, &manifest, &[])?;
        let error = store.import_mrpack(&source, None, "").unwrap_err();
        assert!(error.to_string().contains("neoforge"));
        assert!(store.list()?.is_empty());

        manifest["dependencies"] = json!({"minecraft": "1.21.1"});
        manifest["files"] = json!([]);
        make_pack(
            &source,
            &manifest,
            &[
                ("overrides/config", "file"),
                (
                    "client-overrides/config/setting",
                    "cannot make a directory over a file",
                ),
            ],
        )?;
        assert!(store.import_mrpack(&source, None, "").is_err());
        assert!(store.list()?.is_empty());
        assert_eq!(fs::read_dir(store.instances_dir())?.count(), 0);
        Ok(())
    }

    #[test]
    fn validates_cdn_mirrors_file_size_and_hashes() -> Result<()> {
        let bytes = b"download";
        let digest = format!("{:x}", Sha512::digest(bytes));
        let index = json!({
            "path": "mods/optional.jar",
            "env": {"client": "optional", "server": "unsupported"},
            "hashes": {"sha512": digest},
            "fileSize": bytes.len(),
            "downloads": [
                "http://cdn.modrinth.com/n",
                "https://github.com/n",
                "https://cdn.modrinth.com/data/n",
            ],
        });
        let items = prepare_downloads(vec![serde_json::from_value(index)?])?;
        assert_eq!(items[0].path, Path::new("mods/optional.jar.disabled"));
        assert_eq!(items[0].urls.len(), 1);
        let mut output = Vec::new();
        copy_verified(&bytes[..], &mut output, items[0].size, &items[0].sha512)?;
        assert_eq!(output, bytes);
        assert!(copy_verified(&bytes[..], Vec::new(), 1, &digest).is_err());
        assert!(copy_verified(&b"payload!"[..], Vec::new(), 8, &digest).is_err());
        Ok(())
    }

    fn make_pack(path: &Path, manifest: &Value, entries: &[(&str, &str)]) -> Result<()> {
        let mut writer = ZipWriter::new(File::create(path)?);
        let options = SimpleFileOptions::default();
        writer.start_file(INDEX_NAME, options)?;
        writer.write_all(&serde_json::to_vec(manifest)?)?;
        for (path, contents) in entries {
            writer.start_file(*path, options)?;
            writer.write_all(contents.as_bytes())?;
        }
        writer.finish()?;
        Ok(())
    }
}
