use crate::instances::Instance;
use anyhow::{Context, Result, bail, ensure};
use reqwest::blocking::{Client, RequestBuilder};
use reqwest::{Url, redirect};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use sha1::{Digest, Sha1};
use sha2::Sha512;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;
use tempfile::NamedTempFile;

const API: &str = "https://api.modrinth.com/v2";
const MAX_REQUIRED_PROJECTS: usize = 64;

#[derive(Clone, Debug, Deserialize)]
pub struct Project {
    #[serde(rename = "project_id")]
    pub id: String,
    pub title: String,
    pub description: String,
    pub author: String,
}

#[derive(Deserialize)]
struct SearchResults {
    hits: Vec<Project>,
}

#[derive(Deserialize)]
struct Version {
    id: String,
    project_id: String,
    version_number: String,
    version_type: String,
    date_published: String,
    game_versions: Vec<String>,
    loaders: Vec<String>,
    status: String,
    environment: Option<String>,
    files: Vec<VersionFile>,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct VersionFile {
    filename: String,
    url: String,
    primary: bool,
    file_type: Option<String>,
    size: u64,
    hashes: Hashes,
}

#[derive(Deserialize)]
struct Hashes {
    sha1: String,
    sha512: String,
}

#[derive(Deserialize)]
struct Dependency {
    dependency_type: String,
    version_id: Option<String>,
    project_id: Option<String>,
    file_name: Option<String>,
}

pub fn search(query: &str, minecraft: &str, loader: &str) -> Result<Vec<Project>> {
    let loader = mod_loader(loader)?;
    ensure!(
        !minecraft.trim().is_empty(),
        "Select a Minecraft version first"
    );
    let facets = json!([
        ["project_type:mod"],
        [format!("versions:{minecraft}")],
        [format!("categories:{loader}")],
        [
            "environment:client_and_server",
            "environment:client_only",
            "environment:client_only_server_optional",
            "environment:singleplayer_only",
            "environment:client_or_server",
            "environment:client_or_server_prefers_both",
            "environment:unknown"
        ],
    ])
    .to_string();
    let client = client()?;
    let results: SearchResults = get_json(
        client.get(format!("{API}/search")).query(&[
            ("query", query.trim()),
            ("facets", facets.as_str()),
            (
                "index",
                if query.trim().is_empty() {
                    "downloads"
                } else {
                    "relevance"
                },
            ),
            ("limit", "30"),
        ]),
        "Modrinth search",
    )?;
    Ok(results.hits)
}

pub fn install(instance: &Instance, project_id: &str, loader: &str) -> Result<String> {
    let loader = mod_loader(loader)?;
    let client = client()?;
    let mut plan = InstallPlan {
        client: &client,
        minecraft: &instance.version,
        loader,
        selected: HashMap::new(),
        versions: Vec::new(),
    };
    let release = plan.latest_release(project_id)?;
    let release_number = release.version_number.clone();
    plan.add_version(release)?;
    plan.check_incompatibilities()?;

    // Stage every dependency before publishing, with the mod itself last.
    let game_dir = instance.checked_game_dir()?;
    require_directory(&game_dir)?;
    let mods = game_dir.join("mods");
    require_directory(&mods)?;
    let mut filenames = HashSet::new();
    let mut staged = Vec::new();
    for version in &plan.versions {
        let file = version.install_file()?;
        let url = admitted_download(file, &version.project_id)?;
        ensure!(
            filenames.insert(file.filename.to_ascii_lowercase()),
            "Multiple required Modrinth releases use the same file name: {}",
            file.filename
        );
        let target = mods.join(&file.filename);
        if verify_existing(&target, file)? {
            continue;
        }
        let temporary = download(&client, &mods, url, file)?;
        staged.push((temporary, target, file));
    }

    let mut installed = 0;
    for (temporary, target, file) in staged {
        match temporary.persist_noclobber(&target) {
            Ok(_) => installed += 1,
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                let verified = verify_existing(&target, file).with_context(|| {
                    format!("Install interrupted after placing {installed} verified mod file(s)")
                })?;
                ensure!(
                    verified,
                    "Mod destination changed during installation: {}",
                    target.display()
                );
            }
            Err(error) => {
                return Err(error.error).with_context(|| {
                    format!(
                        "Could not place {} after installing {installed} verified mod file(s)",
                        target.display()
                    )
                });
            }
        }
    }
    if installed == 0 {
        Ok(format!(
            "Modrinth release {release_number} and its required dependencies are already installed"
        ))
    } else {
        Ok(format!(
            "Installed Modrinth release {release_number} ({installed} mod file(s))"
        ))
    }
}

struct InstallPlan<'a> {
    client: &'a Client,
    minecraft: &'a str,
    loader: &'a str,
    selected: HashMap<String, String>,
    versions: Vec<Version>,
}

impl InstallPlan<'_> {
    fn latest_release(&self, project_id: &str) -> Result<Version> {
        validate_identifier(project_id)?;
        let loaders = json!([self.loader]).to_string();
        let game_versions = json!([self.minecraft]).to_string();
        let versions: Vec<Version> = get_json(
            self.client
                .get(format!("{API}/project/{project_id}/version"))
                .query(&[
                    ("game_versions", game_versions.as_str()),
                    ("loaders", loaders.as_str()),
                    ("include_changelog", "false"),
                ]),
            "Modrinth release lookup",
        )?;
        versions
            .into_iter()
            .filter(|version| {
                version.version_type == "release"
                    && version.status == "listed"
                    && version.compatible(self.minecraft, self.loader)
                    && version.install_file().is_ok()
            })
            .max_by(|left, right| {
                left.date_published
                    .cmp(&right.date_published)
                    .then(left.id.cmp(&right.id))
            })
            .with_context(|| {
                format!(
                    "No compatible Modrinth release for {project_id} on Minecraft {} ({})",
                    self.minecraft, self.loader
                )
            })
    }

    fn pinned_version(&self, version_id: &str, project_id: Option<&str>) -> Result<Version> {
        validate_identifier(version_id)?;
        let version: Version = get_json(
            self.client.get(format!("{API}/version/{version_id}")),
            "Modrinth dependency lookup",
        )?;
        ensure!(
            version.id == version_id && project_id.is_none_or(|id| version.project_id == id),
            "Modrinth returned a different version for dependency {version_id}"
        );
        ensure!(
            matches!(version.status.as_str(), "listed" | "unlisted" | "archived")
                && version.compatible(self.minecraft, self.loader),
            "Required Modrinth version {version_id} is unavailable for Minecraft {} ({})",
            self.minecraft,
            self.loader
        );
        Ok(version)
    }

    fn add_version(&mut self, version: Version) -> Result<()> {
        if let Some(id) = self.selected.get(&version.project_id) {
            ensure!(
                id == &version.id,
                "Conflicting versions of required Modrinth project {} ({id} and {})",
                version.project_id,
                version.id
            );
            return Ok(());
        }
        ensure!(
            self.selected.len() < MAX_REQUIRED_PROJECTS,
            "Modrinth dependency list exceeds {MAX_REQUIRED_PROJECTS} projects"
        );
        version.install_file()?;
        self.selected
            .insert(version.project_id.clone(), version.id.clone());
        for dependency in version
            .dependencies
            .iter()
            .filter(|entry| entry.dependency_type == "required")
        {
            let resolved = if let Some(version_id) = dependency.version_id.as_deref() {
                if self.selected.values().any(|id| id == version_id) {
                    continue;
                }
                self.pinned_version(version_id, dependency.project_id.as_deref())
            } else if let Some(project_id) = dependency.project_id.as_deref() {
                if self.selected.contains_key(project_id) {
                    continue;
                }
                self.latest_release(project_id)
            } else {
                bail!(
                    "Modrinth release {} requires an external dependency: {}",
                    version.version_number,
                    dependency
                        .file_name
                        .as_deref()
                        .unwrap_or("no file name supplied")
                );
            };
            let resolved = resolved.with_context(|| {
                format!(
                    "Resolve a required dependency of Modrinth release {}",
                    version.version_number
                )
            })?;
            self.add_version(resolved)?;
        }
        self.versions.push(version);
        Ok(())
    }

    fn check_incompatibilities(&self) -> Result<()> {
        for version in &self.versions {
            for dependency in version
                .dependencies
                .iter()
                .filter(|entry| entry.dependency_type == "incompatible")
            {
                let conflict = if let Some(id) = &dependency.version_id {
                    self.selected.values().any(|chosen| chosen == id)
                } else {
                    dependency
                        .project_id
                        .as_ref()
                        .is_some_and(|id| self.selected.contains_key(id))
                };
                if conflict {
                    bail!(
                        "Modrinth release {} conflicts with another required mod in this install",
                        version.version_number
                    );
                }
            }
        }
        Ok(())
    }
}

impl Version {
    fn compatible(&self, minecraft: &str, loader: &str) -> bool {
        self.game_versions
            .iter()
            .any(|version| version == minecraft)
            && self.loaders.iter().any(|supported| supported == loader)
            && !matches!(
                self.environment.as_deref(),
                Some("server_only" | "server_only_client_optional" | "dedicated_server_only")
            )
    }

    fn install_file(&self) -> Result<&VersionFile> {
        let mut candidates = self.files.iter().filter(|file| {
            file.file_type.is_none() && file.filename.to_ascii_lowercase().ends_with(".jar")
        });
        let first = candidates
            .next()
            .with_context(|| format!("Modrinth version {} has no installable mod JAR", self.id))?;
        Ok(if first.primary {
            first
        } else {
            candidates.find(|file| file.primary).unwrap_or(first)
        })
    }
}

fn mod_loader(loader: &str) -> Result<&'static str> {
    match loader.trim().to_ascii_lowercase().as_str() {
        "fabric" => Ok("fabric"),
        "quilt" => Ok("quilt"),
        "forge" => Ok("forge"),
        "neoforge" | "neo forge" => Ok("neoforge"),
        "liteloader" => Ok("liteloader"),
        "rift" => Ok("rift"),
        _ => bail!("Select a mod loader for the instance before browsing mods"),
    }
}

fn validate_identifier(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "Invalid Modrinth identifier"
    );
    Ok(())
}

fn admitted_download(file: &VersionFile, project_id: &str) -> Result<Url> {
    let filename = &file.filename;
    let stem = filename
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|suffix| suffix.len() == 1 && matches!(suffix.as_bytes()[0], b'1'..=b'9'));
    ensure!(
        filename.len() > 4
            && !filename.starts_with('.')
            && !device
            && !filename.chars().any(|ch| ch.is_control()
                || matches!(ch, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')),
        "Modrinth returned an unsafe mod file name"
    );
    ensure!(
        file.size > 0 && hex_digest(&file.hashes.sha1, 40) && hex_digest(&file.hashes.sha512, 128),
        "Modrinth did not supply valid file verification data for {filename}"
    );
    let url = Url::parse(&file.url).context("Modrinth returned an invalid file URL")?;
    let mut segments = url
        .path_segments()
        .context("Modrinth file URL has no download path")?;
    ensure!(
        url.scheme() == "https"
            && url.host_str() == Some("cdn.modrinth.com")
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && segments.next() == Some("data")
            && segments.next() == Some(project_id)
            && segments.next() == Some("versions")
            && segments.next().is_some()
            && segments.next().is_some()
            && segments.next().is_none(),
        "Modrinth returned a file URL outside the project's CDN path"
    );
    Ok(url)
}

fn hex_digest(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn require_directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            ensure!(
                fs::symlink_metadata(path)?.is_dir(),
                "Invalid mod directory {}",
                path.display()
            );
            Ok(())
        }
        Err(error) => {
            Err(error).with_context(|| format!("Create mod directory {}", path.display()))
        }
    }
}

fn verify_existing(target: &Path, file: &VersionFile) -> Result<bool> {
    let metadata = match fs::symlink_metadata(target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).with_context(|| format!("Inspect {}", target.display())),
    };
    ensure!(
        metadata.is_file() && metadata.len() == file.size,
        "{} already exists with different contents",
        target.display()
    );
    verify_contents(File::open(target)?, io::sink(), file).with_context(|| {
        format!(
            "{} already exists with different contents",
            target.display()
        )
    })?;
    Ok(true)
}

fn download(
    client: &Client,
    directory: &Path,
    url: Url,
    file: &VersionFile,
) -> Result<NamedTempFile> {
    let response = client
        .get(url)
        .timeout(Duration::from_secs(180))
        .send()
        .with_context(|| format!("Download {} from Modrinth", file.filename))?;
    ensure!(
        response.status().is_success(),
        "Modrinth returned {} while downloading {}",
        response.status(),
        file.filename
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size == file.size),
        "Modrinth download reported a different size for {}",
        file.filename
    );
    let mut temporary = NamedTempFile::new_in(directory)?;
    verify_contents(response, temporary.as_file_mut(), file)
        .with_context(|| format!("Verify Modrinth download {}", file.filename))?;
    temporary.as_file().sync_all()?;
    Ok(temporary)
}

fn verify_contents(
    mut source: impl Read,
    mut output: impl Write,
    file: &VersionFile,
) -> Result<()> {
    let mut size = 0_u64;
    let mut sha1 = Sha1::new();
    let mut sha512 = Sha512::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        size = size
            .checked_add(read as u64)
            .context("Mod download size overflow")?;
        ensure!(size <= file.size, "Mod download exceeds its declared size");
        let chunk = &buffer[..read];
        sha1.update(chunk);
        sha512.update(chunk);
        output.write_all(chunk)?;
    }
    ensure!(
        size == file.size
            && format!("{:x}", sha1.finalize()).eq_ignore_ascii_case(&file.hashes.sha1)
            && format!("{:x}", sha512.finalize()).eq_ignore_ascii_case(&file.hashes.sha512),
        "Mod file size or hash does not match Modrinth metadata"
    );
    Ok(())
}

fn client() -> Result<Client> {
    Client::builder()
        .https_only(true)
        .redirect(redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("PrismRust/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("Set up the Modrinth client")
}

fn get_json<T: DeserializeOwned>(request: RequestBuilder, action: &str) -> Result<T> {
    let response = request.send().with_context(|| action.to_owned())?;
    let status = response.status();
    ensure!(status.is_success(), "{action} failed ({status})");
    response
        .json()
        .with_context(|| format!("Read response for {action}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(bytes: &[u8]) -> VersionFile {
        VersionFile {
            filename: "mod.jar".to_owned(),
            url: "https://cdn.modrinth.com/data/pr0j3ct0/versions/r3l3ase0/mod.jar".to_owned(),
            size: bytes.len() as u64,
            primary: true,
            file_type: None,
            hashes: Hashes {
                sha1: format!("{:x}", Sha1::digest(bytes)),
                sha512: format!("{:x}", Sha512::digest(bytes)),
            },
        }
    }

    #[test]
    fn accepts_only_project_downloads_with_safe_paths_and_hashes() {
        let mut file = file(b"mod data");
        assert!(admitted_download(&file, "pr0j3ct0").is_ok());
        assert!(admitted_download(&file, "wrong_project").is_err());
        assert!(verify_contents(&b"mod data"[..], io::sink(), &file).is_ok());
        assert!(verify_contents(&b"bad data"[..], io::sink(), &file).is_err());
        file.filename = "../mod.jar".to_owned();
        assert!(admitted_download(&file, "pr0j3ct0").is_err());
    }

    #[test]
    fn detects_conflicting_destination_contents() -> Result<()> {
        let root = tempfile::tempdir()?;
        let filename = root.path().join("mod.jar");
        let file = file(b"mod data");
        assert!(!verify_existing(&filename, &file)?);
        fs::write(&filename, b"mod data")?;
        assert!(verify_existing(&filename, &file)?);
        fs::write(&filename, b"bad data")?;
        assert!(verify_existing(&filename, &file).is_err());
        Ok(())
    }
}
