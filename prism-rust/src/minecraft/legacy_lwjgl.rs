use anyhow::{Result, bail};
use std::collections::BTreeMap;

use super::models::{Download, Extract, Library, LibraryDownload, LibraryDownloads, Platform};

// Minecraft 1.5.2's Prism component suggests this release. These records are
// the Mojang-hosted subset of the official org.lwjgl component with SHA-256
// 29a245e8def0c2eaa53d1373f70af0f8b43e677a88a529989e8de0f6a3e93d4c,
// verified against the Prism Meta org.lwjgl index.
pub(super) const VERSION: &str = "2.9.4-nightly-20150209";
const JINPUT_VERSION: &str = "2.0.5";

pub(super) fn libraries(platform: &Platform) -> Result<Vec<Library>> {
    let (classifier, jinput, lwjgl) = match (platform.name, platform.arch.as_str()) {
        ("windows", "amd64" | "x86_64" | "x64" | "i386" | "i686" | "x86") => (
            "natives-windows",
            (155_179, "385ee093e01f587f30ee1c8a2ee7d408fd732e16"),
            (613_748, "b84d5102b9dbfabfeb5e43c7e2828d98a7fc80e0"),
        ),
        ("linux", "amd64" | "x86_64" | "x64" | "i386" | "i686" | "x86") => (
            "natives-linux",
            (10_362, "7ff832a6eb9ab6a767f1ade2b548092d0fa64795"),
            (578_680, "931074f46c795d2f7b30ed6395df5715cfd7675b"),
        ),
        // The official macOS LWJGL dylib contains only an x86-64 slice.
        ("osx", "amd64" | "x86_64" | "x64") => (
            "natives-osx",
            (12_186, "53f9c919f34d2ca9de8c51fc4e1e8282029a9232"),
            (426_822, "bcab850f8f487c3f4c4dbabde778bb82bd1a40ed"),
        ),
        _ => bail!(
            "Minecraft 1.5.2 has no verified legacy LWJGL libraries for Java architecture {} on {}",
            platform.arch,
            platform.name
        ),
    };
    Ok(vec![
        library(
            "net.java.jinput",
            "jinput-platform",
            JINPUT_VERSION,
            jinput,
            Some((platform.name, classifier)),
        ),
        library(
            "net.java.jinput",
            "jinput",
            JINPUT_VERSION,
            (208_338, "39c7796b469a600f72380316f6b1f11db6c2c7c4"),
            None,
        ),
        library(
            "net.java.jutils",
            "jutils",
            "1.0.0",
            (7_508, "e12fe1fda814bd348c1579329c86943d2cd3c6a6"),
            None,
        ),
        library(
            "org.lwjgl.lwjgl",
            "lwjgl-platform",
            VERSION,
            lwjgl,
            Some((platform.name, classifier)),
        ),
        library(
            "org.lwjgl.lwjgl",
            "lwjgl",
            VERSION,
            (1_047_168, "697517568c68e78ae0b4544145af031c81082dfe"),
            None,
        ),
        library(
            "org.lwjgl.lwjgl",
            "lwjgl_util",
            VERSION,
            (173_887, "d51a7c040a721d13efdfbd34f8b257b2df882ad0"),
            None,
        ),
    ])
}

fn library(
    group: &str,
    artifact: &str,
    version: &str,
    (size, sha1): (u64, &str),
    native: Option<(&str, &str)>,
) -> Library {
    let directory = group.replace('.', "/");
    let filename = match native {
        Some((_, classifier)) => format!("{artifact}-{version}-{classifier}.jar"),
        None => format!("{artifact}-{version}.jar"),
    };
    let path = format!("{directory}/{artifact}/{version}/{filename}");
    let download = LibraryDownload {
        file: Download {
            url: format!("{}/{path}", crate::build_config::endpoints::minecraft_libraries_cdn().trim_end_matches('/')),
            size,
            sha1: sha1.to_owned(),
        },
        path,
    };
    let (downloads, natives, extract) = match native {
        Some((os, classifier)) => (
            LibraryDownloads {
                artifact: None,
                classifiers: BTreeMap::from([(classifier.to_owned(), download)]),
            },
            BTreeMap::from([(os.to_owned(), classifier.to_owned())]),
            Extract {
                exclude: vec!["META-INF/".into()],
            },
        ),
        None => (
            LibraryDownloads {
                artifact: Some(download),
                classifiers: BTreeMap::new(),
            },
            BTreeMap::new(),
            Extract::default(),
        ),
    };
    Library {
        name: format!("{group}:{artifact}:{version}"),
        downloads,
        rules: None,
        natives,
        extract,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft::assets_libs::{
        download_client, install_libraries, select_libraries, trusted_download,
    };
    use reqwest::Url;
    use std::{fs, sync::atomic::AtomicBool};

    fn platform(name: &'static str, arch: &str) -> Platform {
        Platform {
            name,
            arch: arch.into(),
            version: String::new(),
        }
    }

    #[test]
    fn prepares_four_classpath_entries_and_two_matching_native_artifacts() -> Result<()> {
        for (os, lwjgl_hash, lwjgl_size) in [
            (
                "windows",
                "b84d5102b9dbfabfeb5e43c7e2828d98a7fc80e0",
                613_748,
            ),
            ("linux", "931074f46c795d2f7b30ed6395df5715cfd7675b", 578_680),
            ("osx", "bcab850f8f487c3f4c4dbabde778bb82bd1a40ed", 426_822),
        ] {
            let platform = platform(os, "amd64");
            let libraries = libraries(&platform)?;
            let classpath: Vec<_> = libraries
                .iter()
                .filter_map(|library| {
                    library
                        .downloads
                        .artifact
                        .as_ref()
                        .map(|_| library.name.as_str())
                })
                .collect();
            assert_eq!(
                classpath,
                [
                    "net.java.jinput:jinput:2.0.5",
                    "net.java.jutils:jutils:1.0.0",
                    "org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209",
                    "org.lwjgl.lwjgl:lwjgl_util:2.9.4-nightly-20150209",
                ]
            );
            let native: Vec<_> = libraries
                .iter()
                .filter(|library| !library.natives.is_empty())
                .collect();
            assert_eq!(native.len(), 2);
            let classifier = format!("natives-{os}");
            for library in &native {
                assert_eq!(library.natives.get(os), Some(&classifier));
                assert_eq!(library.downloads.classifiers.len(), 1);
                assert_eq!(library.extract.exclude, ["META-INF/"]);
            }
            let lwjgl = &native[1].downloads.classifiers[&classifier];
            assert_eq!(lwjgl.file.sha1, lwjgl_hash);
            assert_eq!(lwjgl.file.size, lwjgl_size);
            assert_eq!(
                lwjgl.path,
                format!(
                    "org/lwjgl/lwjgl/lwjgl-platform/{VERSION}/lwjgl-platform-{VERSION}-{classifier}.jar"
                )
            );
            for library in &libraries {
                for artifact in library
                    .downloads
                    .artifact
                    .iter()
                    .chain(library.downloads.classifiers.values())
                {
                    let url = Url::parse(&artifact.file.url)?;
                    assert!(trusted_download(&url));
                    assert_eq!(url.path().strip_prefix('/'), Some(artifact.path.as_str()));
                    assert_eq!(artifact.file.sha1.len(), 40);
                    assert!(artifact.file.size > 0);
                }
            }
            let selected = select_libraries(&libraries, None, None, &platform)?;
            assert_eq!(selected.regular.len(), 4);
            assert_eq!(selected.native.len(), 2);
        }
        Ok(())
    }

    #[test]
    fn selects_only_verified_cpu_architectures() -> Result<()> {
        for os in ["windows", "linux"] {
            let x86_libraries = libraries(&platform(os, "i686"))?;
            assert_eq!(x86_libraries.len(), 6);
        }
        for (os, arch) in [
            ("osx", "x86"),
            ("osx", "aarch64"),
            ("linux", "armv7l"),
            ("linux", "aarch64"),
            ("linux", "riscv64"),
            ("windows", "aarch64"),
            ("freebsd", "x86_64"),
        ] {
            let Err(error) = libraries(&platform(os, arch)) else {
                panic!("Unexpected support for {os}/{arch}");
            };
            assert!(error.to_string().contains("no verified legacy LWJGL"));
        }
        Ok(())
    }

    #[test]
    #[ignore = "Downloads pinned Mojang JARs into an isolated temporary cache"]
    fn live_verified_legacy_lwjgl_artifacts_extract_for_supported_platforms() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let cache = temp.path().join("libraries");
        let cancelled = AtomicBool::new(false);
        let client = download_client()?;
        for (os, names) in [
            ("windows", ["jinput-raw_64.dll", "lwjgl64.dll"]),
            ("linux", ["libjinput-linux64.so", "liblwjgl64.so"]),
            ("osx", ["libjinput-osx.dylib", "liblwjgl.dylib"]),
        ] {
            let platform = platform(os, "amd64");
            let libraries = libraries(&platform)?;
            let selected = select_libraries(&libraries, None, None, &platform)?;
            let natives = temp.path().join(os);
            fs::create_dir(&natives)?;
            let classpath = install_libraries(
                &client,
                selected,
                &platform,
                &cache,
                Some(&natives),
                &cancelled,
                crate::system::http::DEFAULT_DOWNLOAD_WORKERS,
            )?;
            assert_eq!(classpath.len(), 4);
            assert!(classpath.iter().all(|path| path.is_file()));
            for name in names {
                assert!(natives.join(name).is_file(), "Missing {name} in the {os} fixture");
            }
            assert!(!natives.join("META-INF").exists());
        }
        Ok(())
    }
}
