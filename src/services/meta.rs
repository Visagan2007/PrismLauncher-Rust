use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs, io, path::{Path, PathBuf}, sync::atomic::AtomicBool, time::Duration};

use crate::system::{download_servers, http, http_cache::{self, CacheMode}};

const META_RESPONSE_LIMIT: u64 = 32 * 1024 * 1024;
const META_FRESHNESS: Duration = Duration::from_secs(24 * 60 * 60);

pub(crate) fn clear_download_cache(root: &Path) -> Result<()> {
    http_cache::reset(|| clear_download_cache_files(root))
}

fn clear_download_cache_files(root: &Path) -> Result<()> {
    let root = root.canonicalize().context("Open launcher data folder")?;
    let mut failures = Vec::new();
    for (relative, filename) in [
        ("assets/indexes", None),
        ("libraries", None),
        ("mods/minecraftforge/libs", None),
        ("cache", None),
        ("translations", None),
        ("meta", None),
        ("loader-profiles", None),
        ("versions", Some("version_manifest_v2.json")),
        ("versions/.http-validators", Some("version_manifest_v2.json")),
    ] {
        let path = root.join(relative);
        let result = (|| -> Result<()> {
            let folder = match path.canonicalize() {
                Ok(folder) => folder,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error.into()),
            };
            let same_path = folder == path
                || (cfg!(windows)
                    && folder.components().count() == path.components().count()
                    && folder.components().zip(path.components()).all(|(a, b)| {
                        a.as_os_str().to_string_lossy().eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
                    }));
            ensure!(same_path, "Cache folder is linked to {}", folder.display());
            if let Some(filename) = filename {
                let file = folder.join(filename);
                match fs::remove_file(&file) {
                    Ok(()) => return Ok(()),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                    Err(error) => return Err(error).with_context(|| format!("Remove {}", file.display())),
                }
            }
            for entry in fs::read_dir(&folder)? {
                let entry = entry?;
                let item = entry.path();
                if item.is_dir() {
                    fs::remove_dir_all(&item)
                } else {
                    fs::remove_file(&item)
                }
                .with_context(|| format!("Remove {}", item.display()))?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            failures.push(format!("{relative}: {error:#}"));
        }
    }
    ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MetaRequirement {
    pub uid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggests: Option<String>,
}

impl MetaRequirement {
    pub(crate) fn exact(&self) -> Option<&str> {
        self.equals.as_deref().filter(|version| !version.is_empty())
    }

    pub(crate) fn suggestion(&self) -> Option<&str> {
        self.suggests.as_deref().filter(|version| !version.is_empty())
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct MetaVersionEntry {
    pub version: String,
    #[serde(default)]
    pub recommended: bool,
    #[serde(rename = "releaseTime", default)]
    pub release_time: Option<String>,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub requires: Vec<MetaRequirement>,
    #[serde(default)]
    pub sha256: Option<String>,
}

impl MetaVersionEntry {
    pub(crate) fn minecraft_parent(&self) -> Option<&str> {
        self.requires
            .iter()
            .find(|req| req.uid == "net.minecraft")
            .and_then(|req| req.equals.as_deref())
            .filter(|version| !version.is_empty())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MetaIndex {
    #[serde(rename = "formatVersion", default)]
    pub format_version: u32,
    pub name: String,
    pub uid: String,
    #[serde(default)]
    pub versions: Vec<MetaVersionEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MetaCatalog {
    format_version: u32,
    packages: Vec<MetaPackage>,
}

#[derive(Deserialize)]
struct MetaPackage {
    uid: String,
    sha256: String,
}

#[derive(Debug)]
struct CatalogMismatch(String);

impl std::fmt::Display for CatalogMismatch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for CatalogMismatch {}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MetaLibrary {
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MetaComponent {
    #[serde(rename = "+traits", default)]
    pub traits: Vec<String>,
    #[serde(rename = "formatVersion", default)]
    pub format_version: u32,
    pub name: String,
    pub uid: String,
    pub version: String,
    #[serde(rename = "releaseTime", default)]
    pub release_time: Option<String>,
    #[serde(rename = "mainClass", default)]
    pub main_class: Option<String>,
    #[serde(rename = "minecraftArguments", default)]
    pub minecraft_arguments: Option<String>,
    #[serde(default)]
    pub order: Option<i32>,
    #[serde(default)]
    pub libraries: Vec<MetaLibrary>,
    #[serde(default)]
    pub requires: Vec<MetaRequirement>,
    #[serde(default)]
    pub conflicts: Vec<MetaRequirement>,
    #[serde(default)]
    pub volatile: bool,
}

pub struct MetaClient {
    base_url: reqwest::Url,
    cache: Option<PathBuf>,
    mode: CacheMode,
}

impl Default for MetaClient {
    fn default() -> Self {
        let base_url = http::download_servers().metadata_base();
        Self {
            cache: http_cache::root().map(|root| download_servers::metadata_cache(&root.join("meta"), &base_url)),
            base_url,
            mode: CacheMode::Reuse(META_FRESHNESS),
        }
    }
}

impl MetaClient {
    pub(crate) fn with_cache(root: &Path, reload: bool) -> Self {
        let mut client = Self::default();
        client.cache = Some(download_servers::metadata_cache(&root.join("meta"), &client.base_url));
        if reload {
            client.mode = CacheMode::Reload;
        }
        client
    }

    pub(crate) fn cached_only(root: &Path) -> Self {
        let mut client = Self::with_cache(root, false);
        client.mode = CacheMode::Offline;
        client
    }

    pub(crate) fn has_legacy_component_cache(&self) -> bool {
        self.cache.as_ref().is_some_and(|cache| {
            fs::symlink_metadata(cache.join("index.json"))
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        })
    }

    /// Fetches the loader index (e.g. net.minecraftforge, net.neoforged, net.fabricmc.fabric-loader)
    pub fn fetch_index(&self, uid: &str) -> Result<MetaIndex> {
        self.fetch_index_with_cancel(uid, None)
    }

    fn fetch_index_with_cancel(&self, uid: &str, cancelled: Option<&AtomicBool>) -> Result<MetaIndex> {
        validate_segment(uid, "meta uid")?;
        self.read_package_file(uid, "index.json", cancelled, |body| {
            let index: MetaIndex = serde_json::from_slice(body)?;
            ensure!(index.format_version == 1 && index.uid == uid, "Unexpected {uid} metadata index identity");
            Ok(index)
        })
    }

    /// Fetches available loader version entries with metadata that match a specific Minecraft version
    pub fn fetch_compatible_entries(
        &self,
        uid: &str,
        mc_version: &str,
    ) -> Result<Vec<MetaVersionEntry>> {
        let index = self.fetch_index(uid)?;
        Ok(compatible_entries(index, uid, mc_version))
    }

    /// Fetches component specification JSON
    pub fn fetch_component(&self, uid: &str, version: &str) -> Result<MetaComponent> {
        let value = self.fetch_component_raw(uid, version)?;
        serde_json::from_value::<MetaComponent>(value)
            .with_context(|| format!("Failed to parse component JSON for {uid} {version}"))
    }

    /// Fetches raw component specification JSON preserving all patch fields.
    pub fn fetch_component_raw(&self, uid: &str, version: &str) -> Result<serde_json::Value> {
        let decode = |body: &[u8]| -> Result<serde_json::Value> {
            let mut value: serde_json::Value = serde_json::from_slice(body)?;
            crate::instances::components::normalize_legacy_component(&mut value);
            ensure!(
                value["formatVersion"].as_u64() == Some(1)
                    && value["uid"].as_str() == Some(uid)
                    && value["version"].as_str() == Some(version),
                "Unexpected {uid} {version} metadata identity"
            );
            Ok(value)
        };
        validate_segment(uid, "meta uid")?;
        validate_segment(version, "meta version")?;
        if self.cache.is_some() {
            return self.fetch_verified_component(uid, version, None, decode);
        }
        self.read_package_file(uid, &format!("{version}.json"), None, decode)
    }

    pub(crate) fn fetch_verified_component<T>(
        &self,
        uid: &str,
        version: &str,
        cancelled: Option<&AtomicBool>,
        decode: impl Fn(&[u8]) -> Result<T>,
    ) -> Result<T> {
        validate_segment(version, "meta version")?;
        let index = self.fetch_index_with_cancel(uid, cancelled)?;
        let expected = index.versions.iter()
            .find(|entry| entry.version == version)
            .and_then(|entry| entry.sha256.as_deref())
            .with_context(|| format!("Prism metadata has no verified {uid} release {version}"))?;
        self.read_package_file(uid, &format!("{version}.json"), cancelled, |body| {
            ensure!(
                format!("{:x}", Sha256::digest(body)).eq_ignore_ascii_case(expected),
                "{uid} {version} failed its SHA-256 integrity check"
            );
            decode(body)
        })
    }

    /// Resolves a component with the SHA-256 from its package and the package hash from the catalog.
    pub(crate) fn fetch_catalog_component<T>(
        &self,
        uid: &str,
        version: &str,
        cancelled: Option<&AtomicBool>,
        decode: impl Fn(&[u8]) -> Result<T>,
    ) -> Result<T> {
        validate_segment(uid, "meta uid")?;
        validate_segment(version, "meta version")?;
        let result = self.read_catalog_component(uid, version, cancelled, self.mode, &decode);
        if matches!(self.mode, CacheMode::Reuse(_))
            && result.as_ref().is_err_and(|error| error.is::<CatalogMismatch>())
        {
            self.read_catalog_component(uid, version, cancelled, CacheMode::Reload, decode)
        } else {
            result
        }
    }

    fn read_catalog_component<T>(
        &self,
        uid: &str,
        version: &str,
        cancelled: Option<&AtomicBool>,
        mode: CacheMode,
        decode: impl Fn(&[u8]) -> Result<T>,
    ) -> Result<T> {
        let (index, _) = self.read_catalog_package(uid, mode, cancelled)?;
        let mut entries = index.versions.iter().filter(|entry| entry.version == version);
        let entry = entries.next().ok_or_else(|| CatalogMismatch(format!("Prism metadata has no {uid} release {version}")))?;
        ensure!(entries.next().is_none(), "Prism metadata lists {uid} {version} more than once");
        let expected = entry.sha256.as_deref().context("Missing component hash in Prism package index")?;
        self.read_relative(&format!("{uid}/{version}.json"), mode, cancelled, |body| {
            verify_catalog_hash(body, expected, &format!("{uid} {version} component"))?;
            decode(body)
        })
    }

    pub(crate) fn fetch_verified_package_index(&self, uid: &str, cancelled: Option<&AtomicBool>) -> Result<Vec<u8>> {
        validate_segment(uid, "meta uid")?;
        let result = self.read_catalog_package(uid, self.mode, cancelled);
        if matches!(self.mode, CacheMode::Reuse(_))
            && result.as_ref().is_err_and(|error| error.is::<CatalogMismatch>())
        {
            self.read_catalog_package(uid, CacheMode::Reload, cancelled).map(|(_, bytes)| bytes)
        } else {
            result.map(|(_, bytes)| bytes)
        }
    }

    fn read_catalog_package(
        &self, uid: &str, mode: CacheMode, cancelled: Option<&AtomicBool>,
    ) -> Result<(MetaIndex, Vec<u8>)> {
        let catalog: MetaCatalog = self.read_relative("index.json", mode, cancelled, |body| {
            let catalog: MetaCatalog = serde_json::from_slice(body).context("Parse Prism metadata catalog")?;
            ensure!(catalog.format_version == 1, "Unexpected Prism metadata catalog format");
            Ok(catalog)
        })?;
        let mut packages = catalog.packages.iter().filter(|package| package.uid == uid);
        let package = packages.next().ok_or_else(|| CatalogMismatch(format!("Prism metadata has no package {uid}")))?;
        ensure!(packages.next().is_none(), "Prism metadata has multiple packages for {uid}");
        self.read_relative(&format!("{uid}/index.json"), mode, cancelled, |body| {
            verify_catalog_hash(body, &package.sha256, &format!("{uid} package index"))?;
            let index: MetaIndex = serde_json::from_slice(body).context("Parse Prism package index")?;
            ensure!(index.format_version == 1 && index.uid == uid, "Unexpected {uid} metadata index identity");
            Ok((index, body.to_vec()))
        })
    }

    fn read_package_file<T>(
        &self,
        uid: &str,
        file: &str,
        cancelled: Option<&AtomicBool>,
        decode: impl Fn(&[u8]) -> Result<T>,
    ) -> Result<T> {
        self.read_relative(&format!("{uid}/{file}"), self.mode, cancelled, decode)
    }

    fn read_relative<T>(
        &self,
        relative: &str,
        mode: CacheMode,
        cancelled: Option<&AtomicBool>,
        decode: impl Fn(&[u8]) -> Result<T>,
    ) -> Result<T> {
        let url = self.base_url.join(relative)?;
        let client = download_servers::metadata_client(&self.base_url)?;
        if let Some(cache) = &self.cache {
            let path = cache.join(relative);
            return http_cache::get(&client, &url, &path, META_RESPONSE_LIMIT, mode, cancelled, decode);
        }
        let response = client
            .get(url.clone())
            .send()
            .with_context(|| format!("Failed to request metadata from {url}"))?;
        if !response.status().is_success() {
            bail!("Meta server returned status {} for {url}", response.status());
        }
        let bytes = http::read_limited_bytes(response, META_RESPONSE_LIMIT, cancelled)
            .with_context(|| format!("Failed to read metadata response from {url}"))?;
        decode(&bytes).with_context(|| format!("Failed to validate metadata from {url}"))
    }
}

fn verify_catalog_hash(body: &[u8], expected: &str, name: &str) -> Result<()> {
    ensure!(expected.len() == 64 && expected.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Invalid SHA-256 in Prism metadata for {name}");
    if !format!("{:x}", Sha256::digest(body)).eq_ignore_ascii_case(expected) {
        return Err(CatalogMismatch(format!("{name} failed its SHA-256 integrity check")).into());
    }
    Ok(())
}

fn validate_segment(segment: &str, label: &str) -> Result<()> {
    ensure!(
        !matches!(segment, "" | "." | "..")
            && !segment.contains("..")
            && !segment.ends_with('.')
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.+~".contains(&byte)),
        "Invalid {label} path segment"
    );
    Ok(())
}

fn compatible_entries(mut index: MetaIndex, uid: &str, minecraft: &str) -> Vec<MetaVersionEntry> {
    let has_exact_parent = matches!(
        uid,
        "net.minecraftforge" | "net.neoforged" | "com.mumfrey.liteloader"
    );
    index.versions.retain(|entry| {
        minecraft.is_empty() || {
            match entry.minecraft_parent() {
                Some(parent) => parent == minecraft,
                None => !has_exact_parent,
            }
        }
    });
    if let Some(recommended) = index.versions.iter().position(|entry| entry.recommended) {
        index.versions[..=recommended].rotate_right(1);
    }
    let mut seen = std::collections::HashSet::new();
    index
        .versions
        .into_iter()
        .filter(|entry| seen.insert(entry.version.clone()))
        .collect()
}

#[cfg(test)]
fn compatible_versions(index: MetaIndex, uid: &str, minecraft: &str) -> Vec<String> {
    compatible_entries(index, uid, minecraft)
        .into_iter()
        .map(|entry| entry.version)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshes_a_stale_prism_catalog_and_rejects_mismatched_cached_components() -> Result<()> {
        use std::io::{BufRead as _, BufReader, Write as _};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let base_url = reqwest::Url::parse(&format!("http://{}/v1/", listener.local_addr()?))?;
        let temp = tempfile::tempdir()?;
        let cache = temp.path().join("meta");
        let uid = "net.minecraft";
        fs::create_dir_all(cache.join(uid))?;
        let version = "fixture";
        let component = br#"{"uid":"net.minecraft","version":"fixture"}"#;
        let malformed_component = b"this is not valid JSON";
        let package = serde_json::to_vec(&serde_json::json!({
            "formatVersion":1,"uid":uid,"name":"Minecraft",
            "versions":[
                {"version":version,"sha256":format!("{:x}",Sha256::digest(component))},
                {"version":"malformed","sha256":format!("{:x}",Sha256::digest(malformed_component))}
            ]
        }))?;
        let catalog = serde_json::to_vec(&serde_json::json!({
            "formatVersion":1,"packages":[{"uid":uid,"sha256":format!("{:x}",Sha256::digest(&package))}]
        }))?;
        let old_package = br#"{"formatVersion":1,"uid":"net.minecraft","name":"Minecraft","versions":[]}"#;
        let old_catalog = serde_json::to_vec(&serde_json::json!({
            "formatVersion":1,"packages":[{"uid":uid,"sha256":format!("{:x}",Sha256::digest(old_package))}]
        }))?;
        fs::write(cache.join("index.json"), old_catalog)?;
        fs::write(cache.join("net.minecraft/index.json"), old_package)?;
        let server = std::thread::spawn(move || -> Result<()> {
            let deadline = std::time::Instant::now() + Duration::from_secs(12);
            for (path, body) in [
                ("/v1/index.json", catalog.as_slice()),
                ("/v1/net.minecraft/index.json", package.as_slice()),
                ("/v1/net.minecraft/fixture.json", component.as_slice()),
                ("/v1/net.minecraft/malformed.json", malformed_component.as_slice()),
            ] {
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock && std::time::Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(error) => return Err(error.into()),
                    }
                };
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(3)))?;
                let mut reader = BufReader::new(&mut stream);
                let mut request = String::new();
                reader.read_line(&mut request)?;
                assert!(request.starts_with(&format!("GET {path} ")), "{request}");
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line)? == 0 || line == "\r\n" { break; }
                }
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())?;
                stream.write_all(body)?;
            }
            Ok(())
        });
        let mut client = MetaClient { base_url, cache: Some(cache.clone()), mode: CacheMode::Reuse(META_FRESHNESS) };
        let parse = |body: &[u8]| -> Result<serde_json::Value> { serde_json::from_slice(body).context("Parse test component") };
        assert_eq!(client.fetch_catalog_component(uid, version, None, parse)?["version"], version);
        assert!(format!("{:#}", client.fetch_catalog_component(uid, "malformed", None, parse).unwrap_err()).contains("Parse test component"));
        server.join().expect("catalog fixture")?;

        client.mode = CacheMode::Offline;
        assert_eq!(client.fetch_catalog_component(uid, version, None, parse)?["version"], version);
        fs::remove_file(cache.join("net.minecraft/.http-validators/fixture.json"))?;
        fs::write(cache.join("net.minecraft/fixture.json"), b"{}")?;
        assert!(format!("{:#}", client.fetch_catalog_component(uid, version, None, parse).unwrap_err()).contains("SHA-256 integrity"));
        fs::remove_file(cache.join("net.minecraft/.http-validators/index.json"))?;
        fs::write(cache.join("net.minecraft/index.json"), old_package)?;
        assert!(format!("{:#}", client.fetch_verified_package_index(uid, None).unwrap_err()).contains("SHA-256 integrity"));
        Ok(())
    }

    #[test]
    fn parses_meta_index_and_filters_mc_version() {
        let json = r#"{
            "formatVersion": 1,
            "name": "Forge",
            "uid": "net.minecraftforge",
            "versions": [
                {
                    "version": "47.4.29",
                    "recommended": true,
                    "requires": [
                        { "uid": "net.minecraft", "equals": "1.20.1" }
                    ]
                },
                {
                    "version": "50.2.15",
                    "recommended": false,
                    "requires": [
                        { "uid": "net.minecraft", "equals": "1.20.6" }
                    ]
                }
            ]
        }"#;

        let index: MetaIndex = serde_json::from_str(json).unwrap();
        assert_eq!(index.name, "Forge");
        assert_eq!(index.versions.len(), 2);

        assert_eq!(
            compatible_versions(index.clone(), "net.minecraftforge", "1.20.1"),
            ["47.4.29"]
        );
        assert!(compatible_versions(index, "net.minecraftforge", "1.19.2").is_empty());
    }

    #[test]
    fn independent_loader_can_recommend_a_release_without_a_minecraft_parent() {
        let index = serde_json::from_value(serde_json::json!({
            "name":"Fabric Loader",
            "uid":"net.fabricmc.fabric-loader",
            "versions":[
                {"version":"0.17.0"},
                {"version":"0.16.10","recommended":true},
                {"version":"0.16.10"},
                {"version":"0.15.0","requires":[{"uid":"net.minecraft","equals":"1.20.4"}]}
            ]
        }))
        .unwrap();
        assert_eq!(
            compatible_versions(index, "net.fabricmc.fabric-loader", "1.21.1"),
            ["0.16.10", "0.17.0"]
        );
    }

    #[test]
    fn compatible_entries_preserves_type_release_time_and_recommended() {
        let index: MetaIndex = serde_json::from_value(serde_json::json!({
            "name": "NeoForge",
            "uid": "net.neoforged",
            "versions": [
                {
                    "version": "21.1.179",
                    "releaseTime": "2026-06-10T10:00:00+00:00",
                    "type": "release",
                    "recommended": false,
                    "requires": [{ "uid": "net.minecraft", "equals": "1.21.1" }]
                },
                {
                    "version": "21.1.180",
                    "releaseTime": "2026-06-12T12:34:56+00:00",
                    "type": "release",
                    "recommended": true,
                    "requires": [{ "uid": "net.minecraft", "equals": "1.21.1" }]
                }
            ]
        }))
        .unwrap();

        let entries = compatible_entries(index, "net.neoforged", "1.21.1");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].version, "21.1.180");
        assert!(entries[0].recommended);
        assert_eq!(entries[0].kind, "release");
        assert_eq!(
            entries[0].release_time.as_deref(),
            Some("2026-06-12T12:34:56+00:00")
        );
    }

    #[test]
    fn rejects_invalid_uid_and_version_segments() {
        let client = MetaClient { base_url: reqwest::Url::parse("http://127.0.0.1:1/").unwrap(), ..Default::default() };
        for bad in ["", ".", "..", "../evil", "a/b", "a\\b", "a?x=1", "a#frag"] {
            let err = client.fetch_index(bad).unwrap_err();
            assert!(
                err.to_string().contains("Invalid meta"),
                "unexpected uid error for {bad:?}: {err}"
            );
            let err = client.fetch_component("net.minecraft", bad).unwrap_err();
            assert!(
                err.to_string().contains("Invalid meta"),
                "unexpected version error for {bad:?}: {err}"
            );
            let err = client.fetch_component(bad, "1.20.1").unwrap_err();
            assert!(
                err.to_string().contains("Invalid meta"),
                "unexpected component uid error for {bad:?}: {err}"
            );
        }
    }

    #[test]
    fn default_client_uses_configured_meta_server_and_enforces_size_limit() -> Result<()> {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}/v1/", listener.local_addr()?);
        let worker = std::thread::spawn(move || {
            let body = r#"{"formatVersion":1,"name":"Minecraft","uid":"net.minecraft"}"#;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let responses = [
                (header.as_str(), body),
                (
                    "HTTP/1.1 200 OK\r\nContent-Length: 34603008\r\nConnection: close\r\n\r\n",
                    "",
                ),
            ];
            let mut paths = Vec::new();
            for (head, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                paths.push(line.split_whitespace().nth(1).unwrap().to_owned());
                line.clear();
                while reader.read_line(&mut line).unwrap() > 0 {
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    line.clear();
                }
                let _ = write!(stream, "{head}{body}");
            }
            paths
        });

        let _guard = crate::system::http::test_config_guard();
        let fallback = "https://env-metadata.example/";
        let _env = crate::build_config::tests::EnvVarGuard::set("PRISM_META_URL", fallback);
        crate::system::http::configure(crate::system::http::HttpConfig {
            download_servers: crate::system::download_servers::DownloadServers::from_settings(&base, "", ""),
            ..Default::default()
        });
        let client = MetaClient::default();
        let index = client.fetch_index("net.minecraft")?;
        assert_eq!(index.uid, "net.minecraft");

        let oversized = client.fetch_component("net.minecraft", "1.21.1").unwrap_err();
        assert!(format!("{oversized:#}").contains("limit"));
        assert_eq!(worker.join().unwrap(), ["/v1/net.minecraft/index.json", "/v1/net.minecraft/1.21.1.json"]);
        crate::system::http::configure(Default::default());
        assert_eq!(MetaClient::default().base_url.as_str(), fallback);
        Ok(())
    }
}
