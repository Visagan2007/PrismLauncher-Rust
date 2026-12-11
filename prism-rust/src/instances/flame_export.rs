use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde_json::json;
use tempfile::NamedTempFile;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::curseforge::{CurseForgeClient, FlameFileRef, file_fingerprint};
use crate::system::progress::{BatchProgressThrottle, TaskProgress};

use super::components::load_instance_components;
use super::mrpack::{export_path_name, open_export_file, verify_export_snapshot};
use super::resources::{PwTomlMetadata, installed_resource_index};
use super::{Instance, Store};

pub(crate) struct FlameExportOptions<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub author: &'a str,
    pub recommended_ram: Option<u32>,
    pub optional_files: bool,
    pub included_files: &'a [PathBuf],
}

struct SelectedFile {
    name: String,
    path: PathBuf,
    fingerprint: Option<u32>,
    reference: Option<FlameFileRef>,
    title: String,
    is_mod: bool,
}

impl Store {
    pub(crate) fn export_curseforge(
        &self,
        instance: &Instance,
        destination: &Path,
        options: FlameExportOptions<'_>,
        client: Option<&CurseForgeClient>,
        progress: &TaskProgress,
    ) -> Result<()> {
        check_cancelled(progress)?;
        let _lock = self.lock()?;
        let source = self.checked_instance(instance)?;
        let game = instance.checked_game_dir()?.canonicalize()?;
        let parent = destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .canonicalize()?;
        ensure!(
            !destination.exists(),
            "The CurseForge export destination already exists"
        );
        ensure!(
            !parent.starts_with(&source),
            "Export outside the instance folder"
        );

        let mut minecraft = export_minecraft(instance)?;
        if let Some(memory) = options.recommended_ram.filter(|memory| *memory > 0) {
            minecraft["recommendedRam"] = json!(memory);
        }
        progress.set_status("Finding file hashes...");
        let mut files = collect_files(&game, options.included_files, client.is_some(), progress)?;
        let fingerprints: Vec<_> = files
            .iter()
            .filter_map(|file| file.fingerprint)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut matches = HashMap::new();
        if let Some(client) = client {
            if !fingerprints.is_empty() {
                progress.set_status("Finding versions for hashes...");
            }
            for batch in fingerprints.chunks(50) {
                check_cancelled(progress)?;
                match client.match_fingerprints(batch) {
                    Ok(batch) => matches.extend(batch),
                    Err(error) => {
                        log::warn!(target: "launcher::jobs", "CurseForge fingerprint lookup: {error:#}")
                    }
                }
            }
        }
        for file in &mut files {
            if let Some(fingerprint) = file.fingerprint {
                file.reference = matches.get(&fingerprint).cloned();
            }
            if let Some(reference) = &mut file.reference {
                reference.required = !options.optional_files || !file.name.ends_with(".disabled");
            }
        }
        let ids: Vec<_> = files
            .iter()
            .filter(|file| file.is_mod)
            .filter_map(|file| {
                file.reference
                    .as_ref()
                    .map(|reference| reference.project_id)
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        check_cancelled(progress)?;
        let projects = match client.map(|client| client.projects(&ids)).transpose() {
            Ok(projects) => projects.unwrap_or_default(),
            Err(error) => {
                log::warn!(target: "launcher::jobs", "CurseForge export project details: {error:#}");
                HashMap::new()
            }
        };

        let mut references = BTreeMap::<_, FlameFileRef>::new();
        let mut mod_list = String::from("<ul>\n");
        let mut listed = BTreeSet::new();
        for file in &files {
            let Some(reference) = &file.reference else {
                continue;
            };
            references
                .entry((reference.project_id, reference.file_id))
                .and_modify(|other| other.required |= reference.required)
                .or_insert_with(|| reference.clone());
            if file.is_mod && listed.insert(reference.project_id) {
                let project = projects.get(&reference.project_id);
                let title = project
                    .map(|p| p.name.as_str())
                    .filter(|name| !name.is_empty())
                    .unwrap_or(&file.title);
                let authors = project
                    .map(|p| {
                        p.authors
                            .iter()
                            .map(|author| author.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                let authors = if authors.is_empty() {
                    String::new()
                } else {
                    format!(" (by {})", escape_html(&authors))
                };
                mod_list.push_str(&format!(
                    "<li><a href=\"https://www.curseforge.com/projects/{}\">{}{authors}</a></li>\n",
                    reference.project_id,
                    escape_html(title)
                ));
            }
        }
        mod_list.push_str("</ul>");
        let manifest = serde_json::to_vec(&json!({
            "manifestType": "minecraftModpack", "manifestVersion": 1,
            "name": options.name, "version": options.version, "author": options.author,
            "minecraft": minecraft, "overrides": "overrides", "files": references.values().collect::<Vec<_>>()
        }))?;
        write_archive(
            &game,
            &parent,
            destination,
            files,
            &manifest,
            &mod_list,
            progress,
        )
    }
}

fn export_minecraft(instance: &Instance) -> Result<serde_json::Value> {
    let components = load_instance_components(instance)?;
    let mut enabled = components.iter().filter(|component| component.enabled);
    let minecraft = enabled
        .find(|component| component.uid == "net.minecraft" && !component.version.is_empty())
        .context("Missing Minecraft version for CurseForge export")?;
    let mut loaders = Vec::new();
    for (uid, mut prefix) in [
        ("org.quiltmc.quilt-loader", "quilt"),
        ("net.fabricmc.fabric-loader", "fabric"),
        ("net.minecraftforge", "forge"),
        ("net.neoforged", "neoforge"),
    ] {
        let Some(component) = components
            .iter()
            .find(|component| component.enabled && component.uid == uid)
        else {
            continue;
        };
        if prefix == "neoforge" && minecraft.version == "1.20.1" {
            prefix = "neoforge-1.20.1";
        }
        loaders.push(
            json!({"id": format!("{prefix}-{}", component.version), "primary": loaders.is_empty()}),
        );
    }
    Ok(json!({"version": minecraft.version, "modLoaders": loaders}))
}

fn collect_files(
    game: &Path,
    included: &[PathBuf],
    lookup: bool,
    progress: &TaskProgress,
) -> Result<Vec<SelectedFile>> {
    let mut unique = BTreeSet::new();
    let mut indexes = BTreeMap::new();
    let mut files = Vec::new();
    let total = included.len() as u64;
    let mut throttle = BatchProgressThrottle::new(total, 0);
    progress.set_progress(0, Some(total));
    for path in included {
        check_cancelled(progress)?;
        let name = export_path_name(path)?;
        let unique_name = if cfg!(windows) {
            name.to_ascii_lowercase()
        } else {
            name.clone()
        };
        ensure!(
            unique.insert(unique_name),
            "Duplicate CurseForge export path {name}"
        );
        let enabled_name = name.strip_suffix(".disabled").unwrap_or(&name);
        let folder = enabled_name.split('/').next().unwrap_or_default();
        let filename = enabled_name.rsplit('/').next().unwrap_or_default();
        let is_mod = matches!(folder, "mods" | "coremods")
            && (filename.ends_with(".jar") || filename.ends_with(".zip"));
        let is_resource_pack = folder == "resourcepacks" && filename.ends_with(".zip");
        let metadata = if is_mod {
            path.parent().and_then(|parent| {
                indexes
                    .entry(parent.to_path_buf())
                    .or_insert_with(|| installed_resource_index(&game.join(parent)))
                    .get(&filename.to_ascii_lowercase())
            })
        } else {
            None
        };
        let reference = metadata.and_then(local_reference);
        let title = metadata
            .map(|meta| meta.name.clone())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| filename.to_owned());
        let should_fingerprint = lookup && (is_mod || is_resource_pack) && reference.is_none();
        files.push((SelectedFile {
            name,
            path: path.clone(),
            fingerprint: None,
            reference,
            title,
            is_mod,
        }, should_fingerprint));
    }
    let fingerprints = crate::system::task_batch::map(&files, crate::system::task_batch::limit(),
        |(selected, should_fingerprint)| {
            check_cancelled(progress)?;
            let mut file = open_export_file(game, &selected.path)?;
            if *should_fingerprint {
                let snapshot = file.metadata()?;
                let fingerprint = file_fingerprint(&mut file, progress.cancelled_flag())?;
                verify_export_snapshot(&file, &snapshot, snapshot.len(), &selected.name)?;
                Ok(Some(fingerprint))
            } else {
                Ok(None)
            }
        }, |done| {
            let done = done as u64;
            if throttle.should_emit_done(done, total, false) {
                progress.set_progress(done, Some(total));
            }
        },
    )?;
    Ok(files.into_iter().zip(fingerprints).map(|((mut file, _), fingerprint)| {
        file.fingerprint = fingerprint;
        file
    }).collect())
}

fn local_reference(meta: &PwTomlMetadata) -> Option<FlameFileRef> {
    if !["flame", "curseforge"]
        .iter()
        .any(|provider| meta.provider.eq_ignore_ascii_case(provider))
    {
        return None;
    }
    let (project_id, file_id) = (meta.project_id.parse().ok()?, meta.version_id.parse().ok()?);
    (project_id > 0 && file_id > 0).then_some(FlameFileRef {
        project_id,
        file_id,
        required: true,
    })
}


fn write_archive(
    game: &Path,
    parent: &Path,
    destination: &Path,
    files: Vec<SelectedFile>,
    manifest: &[u8],
    mod_list: &str,
    progress: &TaskProgress,
) -> Result<()> {
    check_cancelled(progress)?;
    let mut output = NamedTempFile::new_in(parent)?;
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    {
        let mut archive = ZipWriter::new(BufWriter::new(output.as_file_mut()));
        archive.start_file("manifest.json", deflated)?;
        archive.write_all(manifest)?;
        archive.start_file("modlist.html", deflated)?;
        archive.write_all(mod_list.as_bytes())?;
        let total = files.iter().filter(|file| file.reference.is_none()).count() as u64;
        progress.set_status("Adding files...");
        progress.set_progress(0, Some(total));
        let mut throttle = BatchProgressThrottle::new(total, 0);
        let mut buffer = [0; 32 * 1024];
        for (index, file) in files
            .into_iter()
            .filter(|file| file.reference.is_none())
            .enumerate()
        {
            check_cancelled(progress)?;
            let mut input = open_export_file(game, &file.path)?;
            let snapshot = input.metadata()?;
            archive.start_file(
                format!("overrides/{}", file.name),
                deflated.large_file(snapshot.len() >= u32::MAX.into()),
            )?;
            let mut copied = 0_u64;
            loop {
                check_cancelled(progress)?;
                let count = input.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                archive.write_all(&buffer[..count])?;
                copied += count as u64;
            }
            verify_export_snapshot(&input, &snapshot, copied, &file.name)?;
            let done = index as u64 + 1;
            if throttle.should_emit_done(done, total, false) {
                progress.set_progress(done, Some(total));
            }
        }
        archive.finish()?.flush()?;
    }
    check_cancelled(progress)?;
    output.as_file().sync_all()?;
    output.persist_noclobber(destination)?;
    Ok(())
}

fn check_cancelled(progress: &TaskProgress) -> Result<()> {
    ensure!(!progress.is_cancelled(), "CurseForge export cancelled");
    Ok(())
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::fs::File;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::atomic::Ordering;

    use serde_json::Value;
    use zip::ZipArchive;

    use super::*;
    use crate::instances::{ArchiveKind, resources::write_pw_toml};

    #[test]
    #[ignore = "uses the configured CurseForge API and public CDN to export and reimport a real resource"]
    fn live_curseforge_export_round_trips_a_public_file_and_override() -> Result<()> {
        use crate::curseforge::download_file;
        use crate::instances::{FlameInstallOptions, resources::hash_file_sha512};
        use std::sync::atomic::AtomicBool;

        let temporary = tempfile::tempdir()?;
        let store = Store::new(temporary.path().join("launcher"))?;
        let source = store.create_with_loader(
            "Source", "", "1.21.1", "default", Some(("net.fabricmc.fabric-loader", "0.18.4")), None,
        )?;
        let client = CurseForgeClient::from_config()?;
        let file = client.file_archive(Some(6), 447673, 10140842)?;
        let cancel = AtomicBool::new(false);
        let game = source.game_dir();
        fs::create_dir_all(game.join("mods"))?;
        fs::create_dir_all(game.join("config"))?;
        let local_file = Path::new("mods").join(format!("{}.disabled", file.file_name));
        std::io::copy(&mut download_file(&file, &cancel, |_, _| {})?, &mut File::create(game.join(&local_file))?)?;
        let override_file = PathBuf::from("config/export-fixture.txt");
        fs::write(game.join(&override_file), b"fixture override")?;
        let destination = temporary.path().join("curseforge.zip");
        store.export_curseforge(&source, &destination, FlameExportOptions {
            name: "Export fixture", version: "1.0", author: "Fixture", recommended_ram: None,
            optional_files: true, included_files: &[local_file.clone(), override_file.clone()],
        }, Some(&client), &TaskProgress::noop())?;

        let prepared = Store::prepare_flame_pack(&destination)?;
        let manifest_file = prepared.manifest.files.get(&file.file_id).context("Export did not resolve the public resource")?;
        assert_eq!(manifest_file.project_id, file.project_id);
        assert!(!manifest_file.required);
        let resolved = client.resolve_pack_files(std::slice::from_ref(manifest_file))?;
        let restored = store.install_flame_pack(prepared, &resolved, FlameInstallOptions {
            name: None, group: "", icon: "default", managed: None,
            enabled_optional: &[file.file_id], manual_files: &BTreeMap::new(), skipped_blocked: &[],
            allow_untrusted: false, cancelled: Some(&cancel), on_progress: None,
        }, |file| download_file(file, &cancel, |_, _| {}))?;
        assert_eq!(fs::read(restored.game_dir().join(override_file))?, b"fixture override");
        assert_eq!(hash_file_sha512(&restored.game_dir().join("mods").join(file.file_name))?,
            hash_file_sha512(&game.join(local_file))?);
        Ok(())
    }

    #[test]
    fn curseforge_export_resolves_fingerprints_and_writes_a_compatible_archive() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let store = Store::new(temporary.path().join("launcher"))?;
        let instance = store.create_with_loader(
            "Source",
            "",
            "1.20.1",
            "default",
            Some(("net.neoforged", "47.1.106")),
            None,
        )?;
        let game = instance.game_dir();
        fs::create_dir_all(game.join("mods"))?;
        fs::create_dir_all(game.join("config"))?;
        fs::write(game.join("mods/known.jar"), b"known")?;
        fs::write(
            game.join("mods/optional.jar.disabled"),
            b"Curse\r\nForge\tFixture ",
        )?;
        fs::write(game.join("mods/unknown.jar"), b"unknown")?;
        fs::write(game.join("config/example.txt"), b"preserved")?;
        write_pw_toml(
            &game.join("mods"),
            &PwTomlMetadata {
                provider: "flame".into(),
                slug: "known".into(),
                filename: "known.jar".into(),
                project_id: "400".into(),
                version_id: "401".into(),
                ..Default::default()
            },
        )?;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let client = CurseForgeClient::with_builder(
            "fixture",
            &format!("http://{}", listener.local_addr()?),
            reqwest::blocking::Client::builder(),
        )?;
        let server = std::thread::spawn(move || {
            for endpoint in ["/fingerprints/432", "/mods"] {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with(&format!("POST {endpoint} ")));
                let mut length = 0;
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let body: Value = serde_json::from_slice(&body).unwrap();
                let response = if endpoint == "/fingerprints/432" {
                    let hashes = body["fingerprints"].as_array().unwrap();
                    assert_eq!(hashes.len(), 2);
                    assert!(hashes.contains(&json!(1307008579_u32)));
                    json!({"data": {"exactMatches": [{"file": {
                        "id": 501, "modId": 500, "fileFingerprint": 1307008579_u32, "isAvailable": true
                    }}]}})
                } else {
                    assert_eq!(body["modIds"], json!([400, 500]));
                    json!({"data": [{"id": 500, "name": "Visible <mod>", "authors": [{"name": "A & B"}]}]})
                }.to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
            }
        });
        let selected = [
            "mods/known.jar",
            "mods/optional.jar.disabled",
            "mods/unknown.jar",
            "config/example.txt",
        ]
        .map(PathBuf::from);
        let options = || FlameExportOptions {
            name: "Exported",
            version: "2",
            author: "Creator",
            recommended_ram: Some(6144),
            optional_files: true,
            included_files: &selected,
        };
        let destination = temporary.path().join("export.zip");
        let progress = TaskProgress::noop();
        store.export_curseforge(&instance, &destination, options(), Some(&client), &progress)?;
        server.join().unwrap();
        assert_eq!(Store::inspect_archive(&destination)?, ArchiveKind::Flame);
        Store::prepare_flame_pack(&destination)?;
        let mut archive = ZipArchive::new(File::open(&destination)?)?;
        let manifest: Value = serde_json::from_reader(archive.by_name("manifest.json")?)?;
        assert_eq!(manifest["author"], "Creator");
        assert_eq!(
            manifest["minecraft"]["modLoaders"][0],
            json!({"id":"neoforge-1.20.1-47.1.106","primary":true})
        );
        assert_eq!(manifest["minecraft"]["recommendedRam"], 6144);
        assert_eq!(
            manifest["files"],
            json!([
                {"projectID":400,"fileID":401,"required":true},
                {"projectID":500,"fileID":501,"required":false}
            ])
        );
        assert!(
            archive
                .by_name("overrides/mods/optional.jar.disabled")
                .is_err()
        );
        assert!(archive.by_name("overrides/mods/unknown.jar").is_ok());
        assert!(archive.by_name("overrides/config/example.txt").is_ok());
        let mut html = String::new();
        archive.by_name("modlist.html")?.read_to_string(&mut html)?;
        assert!(html.contains("/projects/500\">Visible &lt;mod&gt; (by A &amp; B)"));

        progress.cancelled_flag().store(true, Ordering::Relaxed);
        let aborted = temporary.path().join("aborted.zip");
        assert!(
            store
                .export_curseforge(&instance, &aborted, options(), None, &progress)
                .is_err()
        );
        assert!(!aborted.exists());
        Ok(())
    }
}
