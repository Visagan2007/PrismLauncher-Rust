use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use reqwest::{Url, blocking::Client, redirect::Policy};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use sha2::Sha256;

use crate::meta::MetaIndex;
use crate::system::download_servers;
use crate::system::http::{self, DigestKind, DynamicClientCache};
use crate::system::progress::TaskProgress;

const COMPONENT: &str = "net.minecraft.java";
const INDEX_LIMIT: u64 = 512 * 1024;
const COMPONENT_LIMIT: u64 = 1024 * 1024;
const MANIFEST_LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(super) struct RuntimeRelease {
    pub(super) name: String,
    pub(super) major: u32,
    pub(super) version: String,
    pub(super) download: RuntimeDownload,
}

#[derive(Clone, Debug)]
pub(super) enum RuntimeDownload {
    Manifest {
        url: Url,
        sha1: String,
    },
    Archive {
        url: Url,
        kind: DigestKind,
        hash: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JavaComponent {
    format_version: u32,
    uid: String,
    version: String,
    runtimes: Vec<RuntimeRecord>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeRecord {
    name: String,
    vendor: String,
    #[serde(rename = "runtimeOS")]
    runtime_os: String,
    download_type: String,
    package_type: String,
    url: String,
    checksum: Option<Checksum>,
    version: Option<RuntimeVersion>,
}

#[derive(Deserialize)]
struct Checksum {
    #[serde(rename = "type")]
    algorithm: String,
    hash: String,
}

#[derive(Deserialize)]
struct RuntimeVersion {
    major: u32,
    name: Option<String>,
}

#[cfg(test)]
pub(super) fn is_test_loopback(url: &Url) -> bool {
    url.scheme() == "http"
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

#[cfg(test)]
pub(super) fn discover(
    major: u32,
    requested_name: Option<&str>,
    cancelled: &AtomicBool,
) -> Result<RuntimeRelease> {
    discover_with_progress(major, requested_name, cancelled, None)
}

pub(super) fn discover_with_progress(
    major: u32,
    requested_name: Option<&str>,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<RuntimeRelease> {
    check_cancelled(cancelled, progress)?;
    ensure!(
        requested_name.is_none_or(valid_runtime_name),
        "Invalid Mojang Java component name"
    );
    let base = http::download_servers().metadata_base();
    let client = download_servers::metadata_client(&base)?;
    let root = base.join(&format!("{COMPONENT}/"))?;
    let index = read_metadata(
        &client,
        &root.join("index.json")?,
        INDEX_LIMIT,
        cancelled,
        progress,
    )
    .context("Download the Prism Java runtime index")?;
    let component = format!("java{major}");
    let digest = component_digest(&index, &component)?;
    let bytes = read_metadata(
        &client,
        &root.join(&format!("{component}.json"))?,
        COMPONENT_LIMIT,
        cancelled,
        progress,
    )
    .with_context(|| format!("Download the Prism Java {major} component"))?;
    let platform =
        super::platform_name().context("Managed Java is unsupported on this platform")?;
    select_runtime_for(major, &component, &digest, &bytes, requested_name, platform)
}

#[cfg(test)]
pub(super) fn read_manifest(release: &RuntimeRelease, cancelled: &AtomicBool) -> Result<Vec<u8>> {
    read_manifest_with_progress(release, cancelled, None)
}

pub(super) fn read_manifest_with_progress(
    release: &RuntimeRelease,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<Vec<u8>> {
    check_cancelled(cancelled, progress)?;
    let RuntimeDownload::Manifest { url, .. } = &release.download else {
        anyhow::bail!("Selected Java runtime uses an archive");
    };
    let client = metadata_client()?;
    let bytes = read_metadata(&client, url, MANIFEST_LIMIT, cancelled, progress)
        .with_context(|| format!("Download the Mojang {} runtime manifest", release.name))?;
    verify_manifest(release, &bytes)?;
    Ok(bytes)
}

fn component_digest(bytes: &[u8], component: &str) -> Result<String> {
    let index: MetaIndex =
        serde_json::from_slice(bytes).context("Read the Prism Java runtime index")?;
    ensure!(
        index.uid == COMPONENT && index.format_version == 1,
        "Unexpected Prism Java runtime index identity"
    );
    let mut matching = index
        .versions
        .into_iter()
        .filter(|entry| entry.version == component);
    let entry = matching
        .next()
        .context("Prism Java metadata has no matching Java major")?;
    ensure!(
        matching.next().is_none(),
        "Prism Java metadata contains duplicate component entries"
    );
    entry
        .sha256
        .filter(|digest| valid_digest(digest, 64))
        .context("Prism Java component has no valid SHA-256 checksum")
}

#[cfg(test)]
fn select_runtime(
    major: u32,
    component_id: &str,
    digest: &str,
    bytes: &[u8],
    requested_name: Option<&str>,
) -> Result<RuntimeRelease> {
    select_runtime_for(
        major,
        component_id,
        digest,
        bytes,
        requested_name,
        "windows-x64",
    )
}

fn select_runtime_for(
    major: u32,
    component_id: &str,
    digest: &str,
    bytes: &[u8],
    requested_name: Option<&str>,
    platform: &str,
) -> Result<RuntimeRelease> {
    ensure!(
        format!("{:x}", Sha256::digest(bytes)).eq_ignore_ascii_case(digest),
        "Prism Java component failed its SHA-256 checksum"
    );
    let component: JavaComponent =
        serde_json::from_slice(bytes).context("Read the verified Prism Java component")?;
    ensure!(
        component.uid == COMPONENT
            && component.format_version == 1
            && component.version == component_id,
        "Unexpected Prism Java component identity"
    );
    // Java 17 has three Mojang records. Use the stable gamma record when the
    // user manually selects a Java major. Minecraft supplies its exact name.
    let name = requested_name.or((major == 17).then_some("java-runtime-gamma"));
    let matching_platform = |record: &&RuntimeRecord| {
        record.runtime_os == platform && name.is_none_or(|name| name == record.name)
    };
    let mut manifests = component
        .runtimes
        .iter()
        .filter(matching_platform)
        .filter(|record| record.vendor == "mojang" && record.download_type == "manifest");
    let mut archives = component
        .runtimes
        .iter()
        .filter(matching_platform)
        .filter(|record| {
            matches!(record.vendor.as_str(), "azul" | "eclipse")
                && record.download_type == "archive"
        });
    let (record, duplicate) = match manifests.next() {
        Some(record) => (Some(record), manifests.next().is_some()),
        None => (archives.next(), archives.next().is_some()),
    };
    let record = record.with_context(|| {
        let name = name.map_or_else(String::new, |name| format!(" {name}"));
        format!("Prism Meta has no{name} runtime for Java {major} on {platform}")
    })?;
    ensure!(
        !duplicate,
        "Prism Meta contains multiple Java runtimes for {platform}"
    );
    ensure!(
        record.package_type == "jre" && valid_runtime_name(&record.name),
        "Prism Java component has an unsupported runtime identity"
    );
    let version = record
        .version
        .as_ref()
        .context("Managed runtime has no version")?;
    let display_version = version.name.as_ref().filter(|name| {
        !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-_+".contains(&byte))
    });
    ensure!(
        version.major == major,
        "Mojang runtime major does not match the Prism component"
    );
    let version = display_version.context("Managed runtime has an invalid version name")?;
    let checksum = record
        .checksum
        .as_ref()
        .context("Managed runtime download has no checksum")?;
    let url = Url::parse(&record.url).context("Invalid managed runtime URL")?;
    let download = if record.download_type == "archive" {
        let kind = match checksum.algorithm.as_str() {
            "sha256" if valid_digest(&checksum.hash, 64) => DigestKind::Sha256,
            "sha1" if valid_digest(&checksum.hash, 40) => DigestKind::Sha1,
            _ => anyhow::bail!("Managed Java archive has no valid checksum"),
        };
        ensure!(
            archive_url_allowed(&url),
            "Unrecognized managed Java archive URL"
        );
        RuntimeDownload::Archive {
            url,
            kind,
            hash: checksum.hash.to_ascii_lowercase(),
        }
    } else {
        manifest_source(url, checksum)?
    };
    Ok(RuntimeRelease {
        name: record.name.clone(),
        major,
        version: version.clone(),
        download,
    })
}

fn manifest_source(manifest_url: Url, checksum: &Checksum) -> Result<RuntimeDownload> {
    ensure!(
        checksum.algorithm == "sha1" && valid_digest(&checksum.hash, 40),
        "Mojang runtime manifest has an invalid SHA-1 checksum"
    );
    let manifest_sha1 = checksum.hash.to_ascii_lowercase();
    let expected_url = Url::parse(&format!(
        "https://piston-meta.mojang.com/v1/packages/{manifest_sha1}/manifest.json"
    ))?;
    #[cfg(test)]
    let loopback_manifest = is_test_loopback(&manifest_url)
        && manifest_url.path() == format!("/v1/packages/{manifest_sha1}/manifest.json");
    #[cfg(not(test))]
    let loopback_manifest = false;
    ensure!(
        manifest_url == expected_url || loopback_manifest,
        "Mojang runtime manifest URL does not match its content-addressed package"
    );
    Ok(RuntimeDownload::Manifest {
        url: manifest_url,
        sha1: manifest_sha1,
    })
}

pub(super) fn archive_url_allowed(url: &Url) -> bool {
    let supported_archive = url.path().ends_with(".zip") || url.path().ends_with(".tar.gz");
    #[cfg(test)]
    if is_test_loopback(url) {
        return supported_archive;
    }
    if !supported_archive || !public_https(url) || url.query().is_some() {
        return false;
    }
    match url.host_str() {
        Some("cdn.azul.com") => url.path().starts_with("/zulu/bin/zulu"),
        Some("github.com") => ["8", "16", "17", "21", "25"].iter().any(|major| {
            url.path().starts_with(&format!(
                "/adoptium/temurin{major}-binaries/releases/download/"
            ))
        }),
        _ => false,
    }
}

pub(super) fn archive_redirect_allowed(origin: &Url, next: &Url) -> bool {
    archive_url_allowed(origin)
        && origin.host_str() == Some("github.com")
        && public_https(next)
        && next.host_str() == Some("release-assets.githubusercontent.com")
        && next.path().starts_with("/github-production-release-asset/")
}

fn public_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

pub(super) fn valid_runtime_name(name: &str) -> bool {
    name == "jre-legacy"
        || name.strip_prefix("java-runtime-").is_some_and(|suffix| {
            !suffix.is_empty()
                && name.len() <= 64
                && !suffix.ends_with('-')
                && suffix
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        })
}

fn valid_digest(digest: &str, length: usize) -> bool {
    digest.len() == length && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn verify_manifest(release: &RuntimeRelease, bytes: &[u8]) -> Result<()> {
    let RuntimeDownload::Manifest { sha1, .. } = &release.download else {
        anyhow::bail!("Selected Java runtime uses an archive");
    };
    ensure!(
        format!("{:x}", Sha1::digest(bytes)) == *sha1,
        "Mojang runtime manifest failed its SHA-1 checksum"
    );
    Ok(())
}

fn metadata_client() -> Result<Arc<Client>> {
    static CLIENT: DynamicClientCache = DynamicClientCache::new();
    CLIENT.get_or_init(|| {
        #[cfg(not(test))]
        let builder =
            http::client_builder(http::configured_timeout().max(Duration::from_secs(20)))?
                .https_only(true);
        #[cfg(test)]
        let builder =
            http::client_builder(http::configured_timeout().max(Duration::from_secs(20)))?;
        builder
            .redirect(Policy::none())
            .build()
            .context("Initialize managed Java metadata downloads")
    })
}

fn read_metadata(
    client: &Client,
    url: &Url,
    limit: u64,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
) -> Result<Vec<u8>> {
    check_cancelled(cancelled, progress)?;
    let response = client
        .get(url.clone())
        .send()
        .map_err(reqwest::Error::without_url)
        .context("Request managed Java metadata")?;
    check_cancelled(cancelled, progress)?;
    ensure!(
        response.status().is_success(),
        "Managed Java metadata server returned HTTP {}",
        response.status()
    );
    let active_cancel = if cancelled.load(Ordering::Relaxed) {
        cancelled
    } else {
        progress.map_or(cancelled, |p| p.cancelled_flag())
    };
    let bytes = crate::system::http::read_limited_bytes(response, limit, Some(active_cancel))
        .context("Read managed Java metadata")?;
    check_cancelled(cancelled, progress)?;
    Ok(bytes)
}

fn check_cancelled(cancelled: &AtomicBool, progress: Option<&Arc<TaskProgress>>) -> Result<()> {
    ensure!(
        !cancelled.load(Ordering::Relaxed) && !progress.is_some_and(|p| p.is_cancelled()),
        "Java installation cancelled"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const MANIFEST: &[u8] = br#"{"files":{}}"#;

    fn fixture_component() -> Value {
        let sha1 = format!("{:x}", Sha1::digest(MANIFEST));
        let runtime = json!({
            "name": "java-runtime-delta",
            "vendor": "mojang",
            "runtimeOS": "windows-x64",
            "downloadType": "manifest",
            "packageType": "jre",
            "version": {"name": "21.0.7", "major": 21},
            "url": format!("https://piston-meta.mojang.com/v1/packages/{sha1}/manifest.json"),
            "checksum": {"type": "sha1", "hash": sha1},
        });
        let mut alternate_os = runtime.clone();
        alternate_os["runtimeOS"] = json!("windows-arm64");
        json!({
            "formatVersion": 1,
            "uid": COMPONENT,
            "version": "java21",
            "runtimes": [alternate_os, runtime],
        })
    }

    fn fixture_index(component: &[u8]) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&json!({
            "formatVersion": 1,
            "name": "Java Runtimes",
            "uid": COMPONENT,
            "versions": [{"version": "java21", "sha256": format!("{:x}", Sha256::digest(component))}],
        }))?)
    }

    fn load_fixture(component: &Value) -> Result<RuntimeRelease> {
        let component = serde_json::to_vec(component)?;
        let digest = component_digest(&fixture_index(&component)?, "java21")?;
        select_runtime(21, "java21", &digest, &component, None)
    }

    #[test]
    fn verifies_the_metadata_chain_and_selects_only_the_windows_x64_manifest() -> Result<()> {
        let release = load_fixture(&fixture_component())?;
        assert_eq!(release.name, "java-runtime-delta");
        assert_eq!(release.major, 21);
        assert_eq!(release.version, "21.0.7");
        verify_manifest(&release, MANIFEST)?;
        assert!(verify_manifest(&release, b"modified manifest").is_err());
        assert!(read_manifest(&release, &AtomicBool::new(true)).is_err());
        assert!(discover(21, None, &AtomicBool::new(true)).is_err());
        Ok(())
    }

    #[test]
    fn uses_a_verified_archive_when_there_is_no_native_manifest() -> Result<()> {
        let mut component = fixture_component();
        let runtime = &mut component["runtimes"][0];
        runtime["runtimeOS"] = json!("linux-arm64");
        runtime["downloadType"] = json!("archive");
        runtime["vendor"] = json!("eclipse");
        runtime["url"] = json!(
            "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.7%2B6/OpenJDK21U-jre_aarch64_linux_hotspot_21.0.7_6.tar.gz"
        );
        runtime["checksum"] = json!({"type": "sha256", "hash": "a".repeat(64)});
        let choose = |component: &Value| {
            let bytes = serde_json::to_vec(component)?;
            select_runtime_for(
                21,
                "java21",
                &format!("{:x}", Sha256::digest(&bytes)),
                &bytes,
                None,
                "linux-arm64",
            )
        };
        let RuntimeDownload::Archive { url, kind, hash } = choose(&component)?.download else {
            anyhow::bail!("Expected a Java runtime archive");
        };
        assert_eq!(kind, DigestKind::Sha256);
        assert_eq!(hash, "a".repeat(64));
        assert!(archive_redirect_allowed(
            &url,
            &Url::parse(
                "https://release-assets.githubusercontent.com/github-production-release-asset/123/fixture"
            )?
        ));
        assert!(!archive_redirect_allowed(
            &url,
            &Url::parse("https://downloads.example/fixture.tar.gz")?
        ));
        component["runtimes"][0]["checksum"]["type"] = json!("sha1");
        assert!(choose(&component).is_err());
        component["runtimes"][0]["checksum"]["hash"] = json!("a".repeat(40));
        assert!(matches!(
            choose(&component)?.download,
            RuntimeDownload::Archive {
                kind: DigestKind::Sha1,
                ..
            }
        ));
        component["runtimes"][0]["checksum"]["type"] = json!("sha256");
        component["runtimes"][0]["checksum"]["hash"] = json!("a".repeat(64));
        component["runtimes"][0]["url"] = json!("https://downloads.example/fixture.tar.gz");
        assert!(choose(&component).is_err());
        Ok(())
    }

    #[test]
    fn rejects_tampered_or_wrong_role_metadata() -> Result<()> {
        let mut bytes = serde_json::to_vec(&fixture_component())?;
        let index = fixture_index(&bytes)?;
        let digest = component_digest(&index, "java21")?;
        bytes.push(b' ');
        assert!(
            select_runtime(21, "java21", &digest, &bytes, None)
                .err()
                .unwrap()
                .to_string()
                .contains("SHA-256")
        );
        for (field, value) in [
            ("name", json!("..")),
            ("runtimeOS", json!("windows-x86")),
            ("vendor", json!("eclipse")),
            ("packageType", json!("jdk")),
            ("downloadType", json!("archive")),
            ("version", json!({"name":"17.0.15","major":17})),
            (
                "url",
                json!("https://libraries.minecraft.net/manifest.json"),
            ),
            (
                "checksum",
                json!({"type":"sha256","hash":"03828bb8455f3cef94869286a0d941dd16933239"}),
            ),
        ] {
            let mut component = fixture_component();
            component["runtimes"][1][field] = value;
            assert!(
                load_fixture(&component).is_err(),
                "accepted invalid {field}"
            );
        }
        let mut component = fixture_component();
        component["uid"] = json!("net.minecraft");
        assert!(load_fixture(&component).is_err());
        let mut component = fixture_component();
        let repeated = component["runtimes"][1].clone();
        component["runtimes"].as_array_mut().unwrap().push(repeated);
        assert!(load_fixture(&component).is_err());
        Ok(())
    }

    #[test]
    fn selects_java_17_aliases_exactly_and_defaults_to_gamma() -> Result<()> {
        let mut component = fixture_component();
        component["version"] = json!("java17");
        let mut runtime = component["runtimes"][1].clone();
        runtime["version"] = json!({"name": "17.0.15", "major": 17});
        let aliases = [
            "java-runtime-beta",
            "java-runtime-gamma-snapshot",
            "java-runtime-gamma",
        ]
        .map(|name| {
            let mut alias = runtime.clone();
            alias["name"] = json!(name);
            alias
        });
        component["runtimes"] = json!(aliases);
        let select = |fixture: &Value, name: Option<&str>| -> Result<RuntimeRelease> {
            let bytes = serde_json::to_vec(fixture)?;
            select_runtime(
                17,
                "java17",
                &format!("{:x}", Sha256::digest(&bytes)),
                &bytes,
                name,
            )
        };

        assert_eq!(select(&component, None)?.name, "java-runtime-gamma");
        for alias in &aliases {
            let name = alias["name"].as_str().unwrap();
            assert_eq!(select(&component, Some(name))?.name, name);
        }
        assert!(select(&component, Some("java-runtime-delta")).is_err());
        let runtimes = component["runtimes"].as_array_mut().unwrap();
        runtimes.push(aliases[2].clone());
        for name in [None, Some("java-runtime-gamma")] {
            assert!(
                select(&component, name)
                    .unwrap_err()
                    .to_string()
                    .contains("multiple")
            );
        }
        assert_eq!(
            select(&component, Some("java-runtime-beta"))?.name,
            "java-runtime-beta"
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires retained Java metadata fixture directory"]
    fn verifies_the_retained_mojang_java_8_and_21_manifests() -> Result<()> {
        verify_retained(&[
            (
                8,
                "jre-legacy",
                "8u51-cacert462b08",
                "03828bb8455f3cef94869286a0d941dd16933239",
            ),
            (
                21,
                "java-runtime-delta",
                "21.0.7",
                "cb4394a27089d19f65d5baa6cf0482c27c3c7865",
            ),
        ])
    }

    #[test]
    #[ignore = "requires retained extended Java catalog fixtures"]
    fn verifies_the_retained_mojang_java_16_17_and_25_manifests() -> Result<()> {
        verify_retained(&[
            (
                16,
                "java-runtime-alpha",
                "16.0.1.9.1",
                "5e91f68978e873ef3b4f533dc1dcb73c2e9efff7",
            ),
            (
                17,
                "java-runtime-gamma",
                "17.0.15",
                "89ce85ccb518c62e18b4b58d63399ba2d9611426",
            ),
            (
                25,
                "java-runtime-epsilon",
                "25.0.1",
                "b374544c680d965fb5535977d7cb04c6befe1930",
            ),
        ])
    }

    #[test]
    #[ignore = "requires retained extended Java catalog fixtures"]
    fn verifies_the_retained_mojang_java_17_aliases() -> Result<()> {
        let fixture_root = retained_root()?;
        let index = std::fs::read(fixture_root.join("index.json"))?;
        let bytes = std::fs::read(fixture_root.join("java17.json"))?;
        let digest = component_digest(&index, "java17")?;
        let manifest =
            std::fs::read(fixture_root.join("java-runtime-gamma-windows-x64-manifest.json"))?;
        for name in [
            "java-runtime-beta",
            "java-runtime-gamma",
            "java-runtime-gamma-snapshot",
        ] {
            let release = select_runtime(17, "java17", &digest, &bytes, Some(name))?;
            assert_eq!(release.name, name);
            assert_eq!(release.major, 17);
            verify_manifest(&release, &manifest)?;
        }
        Ok(())
    }

    fn retained_root() -> Result<std::path::PathBuf> {
        std::env::var_os("PRISM_JAVA_CATALOG_FIXTURES")
            .map(std::path::PathBuf::from)
            .context("Set PRISM_JAVA_CATALOG_FIXTURES to the retained metadata directory")
    }

    fn verify_retained(cases: &[(u32, &str, &str, &str)]) -> Result<()> {
        let fixture_root = retained_root()?;
        let index = std::fs::read(fixture_root.join("index.json"))?;
        for &(major, name, version, manifest_sha1) in cases {
            let component_id = format!("java{major}");
            let bytes = std::fs::read(fixture_root.join(format!("{component_id}.json")))?;
            let digest = component_digest(&index, &component_id)?;
            let release = select_runtime(major, &component_id, &digest, &bytes, None)?;
            assert_eq!(release.name, name);
            assert_eq!(release.major, major);
            assert_eq!(release.version, version);
            assert!(
                matches!(&release.download, RuntimeDownload::Manifest { sha1, .. } if sha1 == manifest_sha1)
            );
            let manifest =
                std::fs::read(fixture_root.join(format!("{name}-windows-x64-manifest.json")))?;
            verify_manifest(&release, &manifest)?;
            super::super::manifest::parse_windows_manifest(&manifest)
                .with_context(|| format!("Validate Mojang Java {major} Windows manifest"))?;
        }
        Ok(())
    }
}
