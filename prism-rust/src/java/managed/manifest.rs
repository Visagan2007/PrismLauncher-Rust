use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use reqwest::Url;
use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, Visitor};

const MAX_MANIFEST_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_ENTRIES: usize = 8192;
pub(super) const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
pub(super) const MAX_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;
const MIN_COMPRESSED_SAVINGS: u64 = 64 * 1024;

#[derive(Debug)]
pub(crate) struct ManifestPlan {
    pub(crate) directories: Vec<PathBuf>,
    pub(crate) files: Vec<ManifestFile>,
    pub(crate) total_bytes: u64,
    pub(super) java: PathBuf,
    pub(super) links: Vec<RuntimeLink>,
}

#[derive(Debug)]
pub(crate) struct ManifestFile {
    pub(crate) path: PathBuf,
    pub(crate) raw: ManifestDownload,
    pub(crate) lzma: Option<ManifestDownload>,
    pub(super) executable: bool,
}

#[derive(Debug)]
pub(super) struct RuntimeLink {
    pub(super) path: PathBuf,
    pub(super) target: PathBuf,
    pub(super) resolved: PathBuf,
}

#[derive(Debug)]
pub(crate) struct ManifestDownload {
    pub(crate) url: Url,
    pub(crate) sha1: String,
    pub(crate) size: u64,
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(deserialize_with = "entries")]
    files: Vec<(String, Entry)>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Entry {
    Directory,
    File {
        downloads: Downloads,
        #[serde(default)]
        executable: bool,
    },
    Link {
        target: String,
    },
}

#[derive(Deserialize)]
struct Downloads {
    raw: Raw,
    lzma: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Raw {
    url: String,
    sha1: String,
    size: u64,
}

// Retain duplicate JSON keys so path validation can reject them.
fn entries<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<(String, Entry)>, D::Error> {
    struct Entries;
    impl<'de> Visitor<'de> for Entries {
        type Value = Vec<(String, Entry)>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object of runtime paths")
        }

        fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut entries = Vec::new();
            while let Some(entry) = map.next_entry()? {
                if entries.len() == MAX_ENTRIES {
                    return Err(de::Error::custom("too many runtime manifest entries"));
                }
                entries.push(entry);
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_map(Entries)
}

#[cfg(test)]
pub(crate) fn parse_windows_manifest(bytes: &[u8]) -> Result<ManifestPlan> {
    parse_manifest(bytes, super::RuntimeSystem::Windows)
}

pub(super) fn parse_manifest(bytes: &[u8], system: super::RuntimeSystem) -> Result<ManifestPlan> {
    ensure!(
        bytes.len() <= MAX_MANIFEST_BYTES,
        "Managed Java manifest is too large"
    );
    let manifest: Manifest = serde_json::from_slice(bytes).context("Read managed Java manifest")?;
    let mut files = Vec::new();
    let mut links = Vec::new();
    let mut total_bytes = 0;
    let mut declared = HashSet::new();
    let mut paths = BTreeMap::new();
    for (name, entry) in manifest.files {
        let components = path_components(&name)?;
        ensure!(
            declared.insert(name.to_ascii_lowercase()),
            "Duplicate managed Java path {name:?}"
        );
        let mut prefix = String::new();
        for (index, part) in components.iter().enumerate() {
            if index > 0 {
                prefix.push('/');
            }
            prefix.push_str(part);
            let directory = index + 1 < components.len() || matches!(&entry, Entry::Directory);
            let (previous, previous_is_directory) = paths
                .entry(prefix.to_ascii_lowercase())
                .or_insert_with(|| (prefix.clone(), directory));
            ensure!(
                previous.as_str() == prefix && *previous_is_directory == directory,
                "Conflicting managed Java path {prefix:?}"
            );
        }
        ensure!(paths.len() <= MAX_ENTRIES, "Too many managed Java paths");

        if let Entry::File {
            downloads,
            executable,
        } = entry
        {
            let raw = ManifestDownload::validate(&name, downloads.raw)?;
            // Older or incomplete manifests can still describe a usable raw file.
            let lzma = downloads
                .lzma
                .and_then(|value| serde_json::from_value::<Raw>(value).ok())
                .and_then(|value| ManifestDownload::validate(&name, value).ok())
                .filter(|variant| {
                    variant.size > 0
                        && raw.size.saturating_sub(variant.size) >= MIN_COMPRESSED_SAVINGS
                });
            total_bytes += raw.size;
            ensure!(
                total_bytes <= MAX_TOTAL_BYTES,
                "Managed Java runtime is too large"
            );
            files.push(ManifestFile {
                path: name.into(),
                raw,
                lzma,
                executable,
            });
        } else if let Entry::Link { target } = entry {
            ensure!(
                system != super::RuntimeSystem::Windows,
                "Links in Windows Java manifests are unsupported"
            );
            links.push(runtime_link(name, &target)?);
        }
    }

    let java = java_path(
        files
            .iter()
            .filter(|file| {
                file.raw.size > 0 && (system == super::RuntimeSystem::Windows || file.executable)
            })
            .map(|file| file.path.as_path()),
        system,
    )?;
    let directories: Vec<PathBuf> = paths
        .into_values()
        .filter(|(_, directory)| *directory)
        .map(|(name, _)| name.into())
        .collect();
    let non_links: HashSet<_> = files
        .iter()
        .map(|file| file.path.as_path())
        .chain(directories.iter().map(PathBuf::as_path))
        .collect();
    for link in &links {
        ensure!(
            non_links.contains(link.resolved.as_path()) && !link.path.starts_with(&link.resolved),
            "Invalid managed Java link target {}",
            link.target.display()
        );
    }
    Ok(ManifestPlan {
        directories,
        files,
        total_bytes,
        java,
        links,
    })
}

pub(super) fn path_components(name: &str) -> Result<Vec<&str>> {
    let components: Vec<_> = name.split('/').collect();
    ensure!(
        name.len() <= 240
            && components.len() <= 32
            && components.iter().all(|part| safe_windows_component(part)),
        "Invalid managed Java path {name:?}"
    );
    Ok(components)
}

pub(super) fn runtime_link(path: String, target: &str) -> Result<RuntimeLink> {
    let mut resolved = path_components(&path)?;
    resolved.pop();
    ensure!(target.len() <= 240, "Managed Java link target is too long");
    for part in target.split('/') {
        match part {
            "." => {}
            ".." => ensure!(
                resolved.pop().is_some(),
                "Managed Java link escapes its runtime"
            ),
            part if safe_windows_component(part) => resolved.push(part),
            _ => anyhow::bail!("Invalid managed Java link target {target:?}"),
        }
    }
    ensure!(
        !resolved.is_empty(),
        "Managed Java link targets its runtime root"
    );
    let resolved = resolved.iter().collect::<PathBuf>();
    Ok(RuntimeLink {
        path: path.into(),
        target: target.into(),
        resolved,
    })
}

pub(super) fn java_path<'a>(
    files: impl Iterator<Item = &'a Path>,
    system: super::RuntimeSystem,
) -> Result<PathBuf> {
    let direct = Path::new(system.java_path());
    let bundled = Path::new("Contents/Home/bin/java");
    let mut candidates = files.filter(|path| {
        *path == direct
            || (system == super::RuntimeSystem::Mac
                && path.ends_with(bundled)
                && path.components().count() <= 5)
    });
    let java = candidates
        .next()
        .with_context(|| format!("Managed Java runtime lacks {}", direct.display()))?;
    ensure!(
        candidates.next().is_none(),
        "Managed runtime has multiple Java executables"
    );
    Ok(java.to_owned())
}

impl ManifestDownload {
    fn validate(name: &str, raw: Raw) -> Result<Self> {
        ensure!(
            raw.sha1.len() == 40 && raw.sha1.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "Invalid SHA-1 for managed Java file {name:?}"
        );
        let sha1 = raw.sha1.to_ascii_lowercase();
        let url = Url::parse(&raw.url)
            .with_context(|| format!("Invalid download URL for managed Java file {name:?}"))?;
        #[cfg(test)]
        let loopback_download = super::catalog::is_test_loopback(&url)
            && url.query().is_none()
            && url.fragment().is_none()
            && url
                .path()
                .strip_prefix(&format!("/v1/objects/{sha1}/"))
                .is_some_and(|suffix| !suffix.is_empty());
        #[cfg(not(test))]
        let loopback_download = false;
        ensure!(
            loopback_download
                || (url.scheme() == "https"
                    && url.host_str() == Some("piston-data.mojang.com")
                    && url.port_or_known_default() == Some(443)
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && url
                        .path()
                        .strip_prefix(&format!("/v1/objects/{sha1}/"))
                        .is_some_and(|suffix| !suffix.is_empty())),
            "Invalid download URL for managed Java file {name:?}"
        );
        ensure!(
            raw.size <= MAX_FILE_BYTES,
            "Managed Java file is too large: {name:?}"
        );
        Ok(Self {
            url,
            sha1,
            size: raw.size,
        })
    }
}

fn safe_windows_component(component: &str) -> bool {
    if component.is_empty()
        || component.ends_with(['.', ' '])
        || !component.bytes().all(|byte| {
            matches!(byte, b' '..=b'~')
                && !matches!(
                    byte,
                    b'<' | b'>' | b':' | b'"' | b'\\' | b'|' | b'?' | b'*' | b'~'
                )
        })
    {
        return false;
    }
    let stem = component
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$"
    ) && !(stem.len() == 4
        && matches!(&stem.as_bytes()[..3], b"COM" | b"LPT")
        && stem.as_bytes()[3].is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use sha1::{Digest, Sha1};
    use std::fs;

    const SHA1: &str = "0123456789abcdef0123456789abcdef01234567";

    fn raw_file(size: u64) -> Value {
        json!({"type": "file", "downloads": {"raw": {
            "url": format!("https://piston-data.mojang.com/v1/objects/{SHA1}/fixture"),
            "sha1": SHA1,
            "size": size,
        }}})
    }

    #[test]
    fn selects_only_verified_origins_and_smaller_compressed_variants() -> Result<()> {
        let mut java = raw_file(2 * MIN_COMPRESSED_SAVINGS);
        let mut compressed = raw_file(MIN_COMPRESSED_SAVINGS)["downloads"]["raw"].clone();
        java["downloads"]["lzma"] = compressed.clone();
        let plan = parse(json!({"bin/java.exe": java.clone()}))?;
        assert_eq!(
            plan.files[0].lzma.as_ref().unwrap().size,
            MIN_COMPRESSED_SAVINGS
        );
        assert_eq!(plan.total_bytes, 2 * MIN_COMPRESSED_SAVINGS);

        compressed["url"] = "https://invalid.example/compressed".into();
        java["downloads"]["lzma"] = compressed;
        let plan = parse(json!({"bin/java.exe": java}))?;
        assert!(plan.files[0].lzma.is_none());
        Ok(())
    }

    fn parse(files: Value) -> Result<ManifestPlan> {
        parse_windows_manifest(&serde_json::to_vec(&json!({"files": files}))?)
    }

    #[test]
    fn verifies_platform_executables_and_contained_bundle_links() -> Result<()> {
        use super::super::RuntimeSystem;

        let mut java = raw_file(9);
        java["executable"] = json!(true);
        let mut manifest = json!({"files": {
            "jre.bundle/Contents/Home/bin/java": java,
            "jre.bundle/Contents/Home/lib/libjli.dylib": raw_file(7),
            "jre.bundle/Contents/MacOS/libjli.dylib": {
                "type": "link", "target": "../Home/lib/libjli.dylib"
            }
        }});
        let plan = parse_manifest(&serde_json::to_vec(&manifest)?, RuntimeSystem::Mac)?;
        assert_eq!(plan.java, Path::new("jre.bundle/Contents/Home/bin/java"));
        assert!(
            plan.files
                .iter()
                .any(|file| file.path == plan.java && file.executable)
        );
        assert_eq!(
            plan.links[0].resolved,
            Path::new("jre.bundle/Contents/Home/lib/libjli.dylib")
        );
        let key = "jre.bundle/Contents/MacOS/libjli.dylib";
        for invalid in ["../../../../outside", "/absolute", "../Home/lib/missing"] {
            manifest["files"][key]["target"] = json!(invalid);
            assert!(parse_manifest(&serde_json::to_vec(&manifest)?, RuntimeSystem::Mac).is_err());
        }
        Ok(())
    }

    #[test]
    fn supplies_parent_folders_in_order_and_ignores_compressed_downloads() -> Result<()> {
        let mut java = raw_file(9);
        java["downloads"]["lzma"] = json!({"url": "https://invalid.example/compressed"});
        let plan = parse(json!({
            "bin/java.exe": java,
            "lib/server/jvm.dll": raw_file(12),
            "conf/security": {"type": "directory"},
        }))?;
        assert_eq!(
            plan.directories,
            ["bin", "conf", "conf/security", "lib", "lib/server"].map(PathBuf::from)
        );
        assert_eq!(plan.total_bytes, 21);
        assert_eq!(plan.files[0].path, Path::new("bin/java.exe"));
        assert_eq!(plan.files[0].raw.size, 9);
        assert_eq!(plan.files[0].raw.sha1, SHA1);
        assert_eq!(
            plan.files[0].raw.url.host_str(),
            Some("piston-data.mojang.com")
        );
        assert!(plan.files[0].lzma.is_none());
        Ok(())
    }

    #[test]
    fn rejects_windows_aliases_and_file_directory_conflicts() {
        for name in [
            "../outside",
            "bin/../outside",
            "/rooted",
            "",
            "bin//empty",
            "C:/drive",
            r"bin\redirect",
            "bin/java.exe:other",
            "bin/COM1.txt",
            "bin/aux .cfg",
            "bin/trailing.",
            "bin/trailing ",
            "bin/java~1.exe",
        ] {
            assert!(
                parse(json!({"bin/java.exe": raw_file(9), (name): raw_file(1)})).is_err(),
                "{name:?}"
            );
        }
        for files in [
            json!({"bin/java.exe": raw_file(9), "bin/Java.exe": raw_file(9)}),
            json!({"bin/java.exe": raw_file(9), "BIN/jli.dll": raw_file(9)}),
            json!({"bin/java.exe": raw_file(9), "bin": raw_file(9)}),
            json!({"bin/java.exe": raw_file(9), "links": {"type":"link", "target":"bin"}}),
            json!({"bin/java.exe": {"type":"directory"}}),
            json!({"bin/java.exe": raw_file(0)}),
        ] {
            assert!(parse(files).is_err());
        }
        let duplicated = format!(
            r#"{{"files":{{"bin/java.exe":{},"bin/java.exe":{}}}}}"#,
            raw_file(9),
            raw_file(9)
        );
        assert!(parse_windows_manifest(duplicated.as_bytes()).is_err());
    }

    #[test]
    fn rejects_untrusted_or_unbound_downloads() {
        for url in [
            format!("http://piston-data.mojang.com/v1/objects/{SHA1}/java.exe"),
            format!("https://piston-data.mojang.com.evil/v1/objects/{SHA1}/java.exe"),
            format!("https://piston-data.mojang.com:444/v1/objects/{SHA1}/java.exe"),
            format!("https://user@piston-data.mojang.com/v1/objects/{SHA1}/java.exe"),
            format!("https://piston-data.mojang.com/v1/objects/{SHA1}/java.exe?other=1"),
            "https://piston-data.mojang.com/v1/objects/wrong/java.exe".into(),
        ] {
            let mut ent = raw_file(9);
            ent["downloads"]["raw"]["url"] = url.into();
            assert!(parse(json!({"bin/java.exe": ent})).is_err());
        }
        let mut ent = raw_file(9);
        ent["downloads"]["raw"]
            .as_object_mut()
            .unwrap()
            .remove("sha1");
        assert!(parse(json!({"bin/java.exe": ent})).is_err());
    }

    #[test]
    fn bounds_manifest_entries_files_and_total_bytes() {
        assert!(parse_windows_manifest(&vec![0; MAX_MANIFEST_BYTES + 1]).is_err());
        assert!(parse(json!({"bin/java.exe": raw_file(MAX_FILE_BYTES + 1)})).is_err());
        let mut files = serde_json::Map::new();
        files.insert("bin/java.exe".into(), raw_file(MAX_FILE_BYTES));
        for index in 0..4 {
            files.insert(format!("lib/{index}.dll"), raw_file(MAX_FILE_BYTES));
        }
        assert!(parse(Value::Object(files)).is_err());
        let files = (0..=MAX_ENTRIES)
            .map(|index| (format!("d-{index}"), json!({"type":"directory"})))
            .collect();
        let error = parse(Value::Object(files)).unwrap_err();
        assert!(format!("{error:#}").contains("too many runtime manifest entries"));
    }

    #[test]
    #[ignore = "requires the retained, verified Windows Java 8 and 21 manifest fixtures"]
    fn parses_retained_windows_java_manifests() -> Result<()> {
        let root = std::env::var_os("PRISM_MANAGED_JAVA_REFERENCE_FIXTURES")
            .map(PathBuf::from)
            .context(
                "Set PRISM_MANAGED_JAVA_REFERENCE_FIXTURES to the retained fixture directory",
            )?;
        for (name, sha1, directories, files, size) in [
            (
                "jre-legacy-windows-x64-manifest.json",
                "03828bb8455f3cef94869286a0d941dd16933239",
                16,
                192,
                150_204_599,
            ),
            (
                "java-runtime-delta-windows-x64-manifest.json",
                "cb4394a27089d19f65d5baa6cf0482c27c3c7865",
                82,
                402,
                99_041_788,
            ),
        ] {
            let body = fs::read(root.join(name))?;
            assert_eq!(format!("{:x}", Sha1::digest(&body)), sha1, "{name}");
            let plan = parse_windows_manifest(&body).with_context(|| format!("Parse {name}"))?;
            assert_eq!(
                (plan.directories.len(), plan.files.len(), plan.total_bytes),
                (directories, files, size),
                "{name}"
            );
            assert!(
                plan.files
                    .iter()
                    .any(|file| file.path == Path::new("bin/javaw.exe")),
                "{name}"
            );
        }
        Ok(())
    }
}
