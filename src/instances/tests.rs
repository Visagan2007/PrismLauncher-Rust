use super::*;
use std::collections::BTreeMap;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

#[test]
fn read_only_profile_matches_editable_ini_and_preserves_raw_sort_time() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join(CONFIG);
    let large_notes = format!("[General]\nnotes={}\nname=After notes\n", "東京🦊".repeat(65536));
    for (text, sort_time) in [
        ("", None),
        ("\u{feff}name=before\r\niconKey=grass\r\n[Other]\r\nname=ignored\r\nnotes=ignored", None),
        ("name=first\nnotes=one\n[Other]\nlastLaunchTime=0\nlastLaunchTime=99\n\
          [General]\n\u{feff}name = \"@@東京\\n🦊\" \nnotes=\"@@two\\nlines=ok\"\n\
          totalTimePlayed=-12\nlastTimePlayed=\"17\"\nlastLaunchTime=21\n\
          uuid=08ffeb57fd9f479cab95a41a5e5e6f49\nInstanceType=OneSix", Some(99)),
        ("lastLaunchTime=\"22\"\nlastLaunchTime=-1\nlastLaunchTime=18446744073709551615\n\
          totalTimePlayed=45\ntotalTimePlayed=invalid\niconKey=first\niconKey=\n\
          [Other]\nuuid=wrong\n[General]\nnotes=  padded  \n[Other]\nnotes=ignored", Some(u64::MAX)),
        (large_notes.as_str(), None),
    ] {
        fs::write(&path, text)?;
        let ini = read_config(directory.path())?;
        let profile = ProfileConfig::read(directory.path())?;
        assert_eq!(profile.kind, ini.get("InstanceType"));
        assert_eq!(profile.name, ini.get("name"));
        assert_eq!(profile.icon, ini.get("iconKey"));
        assert_eq!(profile.uuid, ini.get("uuid"));
        let number = |key| ini.get(key).and_then(|s| s.parse::<i64>().ok()).unwrap_or_default();
        assert_eq!(profile.total_time_played, number("totalTimePlayed"));
        assert_eq!(profile.last_time_played, number("lastTimePlayed"));
        assert_eq!(profile.last_launch_time, number("lastLaunchTime"));
        assert_eq!(profile.sort_time, sort_time);
        assert_eq!(ini::read_notes(directory.path())?, ini.get("notes").unwrap_or_default());
        assert_eq!(fs::read_to_string(&path)?, text);
    }
    Ok(())
}

fn linked_copy_options(mode: InstanceCopyMode) -> InstanceCopyOptions<'static> {
    InstanceCopyOptions {
        mode,
        group: "Copies",
        icon: "grass",
        keep_playtime: false,
        copy_game_options: true,
        copy_saves: true,
        copy_resource_packs: true,
        copy_shader_packs: true,
        copy_servers: true,
        copy_mods: true,
        copy_screenshots: false,
    }
}

#[test]
fn startup_settings_preserve_native_and_legacy_directory_precedence() -> Result<()> {
    let root = tempfile::tempdir()?;
    let open = || Store::open_with_settings(root.path().to_owned());
    let legacy = root.path().join("prismlauncher.cfg");
    let native = root.path().join("prism-rust.json");
    fs::create_dir(root.path().join("Extra"))?;
    fs::write(&legacy, "InstanceDir=Legacy\nAdditionalInstanceDirs=[\"Extra\"]\n")?;
    let (store, saved) = open()?;
    assert!(saved.is_none());
    assert!(store.instances_dir().ends_with("Legacy"));
    assert!(store.available_roots()[1].ends_with("Extra"));

    fs::write(&native, r#"{"instances_folder":"Native","additional_instance_dirs":[1]}"#)?;
    let (store, saved) = open()?;
    assert_eq!(saved.unwrap()["additional_instance_dirs"], json!([1]));
    assert!(store.instances_dir().ends_with("Native"));
    assert!(store.available_roots()[1].ends_with("Extra"));

    fs::write(&native, r#"{"additional_instance_dirs":[]}"#)?;
    let (store, _) = open()?;
    assert!(store.instances_dir().ends_with("Legacy"));
    assert_eq!(store.available_roots().len(), 1);

    fs::remove_file(&legacy)?;
    fs::create_dir(&legacy)?;
    assert!(open().is_err());
    fs::write(&native, r#"{"instances_folder":"Native"}"#)?;
    assert_eq!(open()?.0.available_roots().len(), 1);
    Ok(())
}

#[test]
fn multiple_instance_roots_share_ids_groups_copy_rename_and_trash() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path().join("Launcher");
    let extra = temporary.path().join("Extra");
    let other = temporary.path().join("Other");
    fs::create_dir(&extra)?;
    fs::create_dir(&other)?;
    let extra_config = vec![extra.to_string_lossy().into_owned(), other.to_string_lossy().into_owned()];
    let store = Store::with_instance_dirs(root.clone(), root.join("instances"), &extra_config)?;
    fs::write(root.join("prism-rust.json"), serde_json::to_vec(&json!({
        "instances_folder": "instances", "additional_instance_dirs": extra_config,
    }))?)?;
    let primary = store.create("Shared", "Primary", "1.21.1", "default")?;
    let alternate = store.for_location(&extra)?.create("Shared", "Secondary", "1.21.1", "grass")?;
    assert_eq!(alternate.id, "Shared(1)");
    assert_eq!(alternate.path.parent(), Some(extra.canonicalize()?.as_path()));
    let reopened = Store::new(root.clone())?;
    assert_eq!(reopened.list()?.len(), 2);
    assert_eq!(reopened.refresh_for_launch(&alternate)?.path, alternate.path);
    assert_eq!(reopened.shortcut_target(&alternate)?, alternate.persisted_uuid().unwrap());
    reopened.set_notes(&alternate, "secondary notes")?;
    assert_eq!(reopened.notes(&alternate)?, "secondary notes");
    let copy = reopened.copy(&alternate, "Secondary copy")?;
    assert_eq!(copy.path.parent(), alternate.path.parent());
    assert!(reopened.rename_instance_folder(&copy, &primary.id).is_err());
    let renamed = reopened.rename_instance_folder(&copy, "Renamed")?;
    assert_eq!(renamed.path.parent(), alternate.path.parent());
    assert_eq!(renamed.group, "Secondary");
    // An externally-created duplicate is claimed by the primary root.
    let duplicate = other.join(&primary.id);
    fs::create_dir(&duplicate)?;
    fs::copy(primary.path.join(CONFIG), duplicate.join(CONFIG))?;
    fs::copy(primary.path.join(PACK), duplicate.join(PACK))?;
    assert_eq!(reopened.list()?.iter().filter(|entry| entry.id == primary.id).count(), 1);
    assert_eq!(reopened.list()?.iter().find(|entry| entry.id == primary.id).unwrap().path, primary.path);
    reopened.delete_with_local_undo(&primary)?;
    reopened.delete_with_local_undo(&renamed)?;
    let restored = reopened.restore_last_deleted()?.instance;
    assert_eq!(restored.path, renamed.path);
    assert_eq!(restored.group, "Secondary");
    let restored_primary = reopened.restore_last_deleted()?.instance;
    assert_ne!(restored_primary.id, primary.id);
    assert_eq!(restored_primary.path.parent(), primary.path.parent());
    // Missing secondary storage does not hide the remaining roots or permit creating into it.
    let hidden = temporary.path().join("Unavailable");
    fs::rename(&extra, &hidden)?;
    assert!(reopened.for_location(&extra).is_err());
    assert!(reopened.refresh_for_launch(&alternate).is_err());
    assert!(reopened.list()?.iter().all(|entry| entry.path.parent() != Some(alternate.path.parent().unwrap())));
    fs::rename(&hidden, &extra)?;
    assert_eq!(reopened.refresh_for_launch(&alternate)?.path, alternate.path);
    Ok(())
}

#[test]
fn multiple_instance_roots_discover_external_links_and_restore_link_without_touching_target() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path().join("Launcher");
    let extra = temporary.path().join("Extra");
    fs::create_dir(&extra)?;
    let store = Store::with_instance_dirs(root.clone(), root.join("instances"), &[extra.to_string_lossy().into_owned()])?;
    let capability = CopyCapabilities::detect(store.instances_dir());
    if !capability.symbolic || capability.symbolic_permission_required {
        return Ok(());
    }
    let own = store.create("Inside", "", "1.21.1", "default")?;
    let external_store = Store::new(temporary.path().join("External"))?;
    let external = external_store.create("Outside", "", "1.21.1", "default")?;
    let alias = extra.canonicalize()?.join("ExternalLink");
    let internal_alias = extra.join("DuplicateLink");
    linked_copy::create_symbolic_link(&own.path, &internal_alias, true)?;
    let relative_target = PathBuf::from("..").join("External").join("instances").join("Outside");
    linked_copy::create_symbolic_link(&relative_target, &alias, true)?;
    assert_eq!(alias.canonicalize()?, external.path);
    let profiles = store.list()?;
    assert!(!profiles.iter().any(|item| item.id == "DuplicateLink"));
    let linked = profiles.iter().find(|item| item.id == "ExternalLink").context("External link was not discovered")?;
    assert_eq!(linked.path, alias);
    assert_eq!(store.refresh_for_launch(linked)?.game_dir().canonicalize()?, external.game_dir().canonicalize()?);
    let copied = store.copy_with_options(linked, "External Copy", linked_copy_options(
        InstanceCopyMode::SymbolicLinks { recursive: true, separate_saves: true },
    ))?;
    assert!(!copied.path.join(PACK).is_symlink());
    assert_eq!(copied.version, external.version);
    assert_eq!(store.refresh_for_launch(&copied)?.version, external.version);
    // Updating an externally linked instance must stage beside its real directory and
    // leave the alias intact, including recovery after an interrupted swap.
    let (physical_store, physical) = store.for_instance_update(linked)?;
    let replacement = physical_store.stage()?;
    copy_directory(&physical, replacement.path())?;
    fs::write(replacement.path().join("updated"), b"updated")?;
    physical_store.replace_instance_stage(replacement.path(), &physical, "fixture")?;
    assert!(alias.symlink_metadata()?.is_symlink());
    assert_eq!(fs::read(alias.join("updated"))?, b"updated");
    let backup = physical_store.stage()?.keep();
    fs::write(backup.join("target-id"), "Outside")?;
    fs::rename(&physical, backup.join("previous-instance"))?;
    let reopened = Store::with_instance_dirs(root.clone(), root.join("instances"), &[extra.to_string_lossy().into_owned()])?;
    assert_eq!(reopened.refresh_for_launch(linked)?.path, alias);
    assert!(!backup.exists());
    store.delete_with_local_undo(linked)?;
    assert!(external.path.is_dir());
    assert!(alias.symlink_metadata().is_err());
    let restored = store.restore_last_deleted()?.instance;
    assert_eq!(restored.path, alias);
    assert_eq!(restored.path.canonicalize()?, external.path);
    store.delete_instance(&restored, DeleteMode::Permanent)?;
    assert!(external.path.is_dir());
    assert!(alias.symlink_metadata().is_err());
    Ok(())
}

#[test]
fn instance_hard_link_and_clone_preserve_independent_launcher_files_and_saves() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let store = Store::new(temporary.path().to_owned())?;
    let source = store.create("Original", "Original", "1.21.1", "default")?;
    let game = source.game_dir();
    for sub in ["mods", "saves", "screenshots"] {
        fs::create_dir_all(game.join(sub))?;
        fs::write(game.join(sub).join("data"), vec![7_u8; 128 * 1024 + 13])?;
    }
    let capabilities = CopyCapabilities::detect(store.instances_dir());
    ensure!(capabilities.hard, "Test filesystem must support hard links");
    let copy = store.copy_with_options(&source, "Hard", linked_copy_options(
        InstanceCopyMode::HardLinks { separate_saves: true },
    ))?;
    assert!(!copy.game_dir().join("screenshots").exists());
    assert_ne!(source.persisted_uuid(), copy.persisted_uuid());
    assert_eq!(read_config(&source.path)?.get("name").as_deref(), Some("Original"));
    assert!(crate::system::filesystem::has_multiple_hard_links(&copy.path.join(PACK)));
    assert!(!crate::system::filesystem::has_multiple_hard_links(&copy.path.join(CONFIG)));
    store.set_component_version(&copy, "net.minecraft", "1.21.2", false)?;
    assert!(!crate::system::filesystem::has_multiple_hard_links(&source.path.join(PACK)));
    assert_eq!(store.refresh_for_launch(&source)?.version, "1.21.1");
    assert_eq!(store.refresh_for_launch(&copy)?.version, "1.21.2");
    fs::write(copy.game_dir().join("mods/data"), b"shared")?;
    assert_eq!(fs::read(game.join("mods/data"))?, b"shared");
    fs::write(copy.game_dir().join("saves/data"), b"independent")?;
    assert_ne!(fs::read(game.join("saves/data"))?, b"independent");
    assert!(store.linked_dependents(&source.id)?.is_empty());
    if capabilities.clone {
        let clone = store.copy_with_options(&source, "Reflink", linked_copy_options(InstanceCopyMode::Clone))?;
        assert_eq!(fs::read(clone.game_dir().join("saves/data"))?, fs::read(game.join("saves/data"))?);
        fs::write(clone.game_dir().join("saves/data"), b"cloned")?;
        assert_ne!(fs::read(game.join("saves/data"))?, b"cloned");
    } else {
        eprintln!("Filesystem does not support native copy-on-write cloning");
    }
    Ok(())
}

#[test]
fn recursive_manifest_links_survive_another_copy_before_first_launch() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let capabilities = CopyCapabilities::detect(store.instances_dir());
    if !capabilities.symbolic || capabilities.symbolic_permission_required {
        return Ok(());
    }
    let source = store.create("Source", "", "1.21.1", "default")?;
    if source.game_dir().exists() {
        fs::remove_dir(source.game_dir())?;
    }
    let mode = InstanceCopyMode::SymbolicLinks { recursive: true, separate_saves: true };
    let first = store.copy_with_options(&source, "First", linked_copy_options(mode))?;
    let second = store.copy_with_options(&first, "Second", linked_copy_options(mode))?;
    assert_eq!(second.path.join(PACK).canonicalize()?, source.path.join(PACK).canonicalize()?);
    assert_eq!(store.refresh_for_launch(&second)?.version, "1.21.1");
    Ok(())
}

#[test]
fn instance_symbolic_copy_materializes_links_and_preserves_dependencies() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let store = Store::new(temporary.path().to_owned())?;
    let source = store.create("Original", "", "1.21.1", "default")?;
    let capabilities = CopyCapabilities::detect(store.instances_dir());
    if !capabilities.symbolic || capabilities.symbolic_permission_required {
        eprintln!("Native symbolic links require permissions on the test filesystem");
        return Ok(());
    }
    let game = source.game_dir();
    for sub in ["mods", "saves", "screenshots"] {
        fs::create_dir_all(game.join(sub))?;
        fs::write(game.join(sub).join("data"), b"original")?;
    }
    fs::write(game.join("allowed_symlinks.txt"), b"# original")?;
    let first = store.copy_with_options(&source, "Directory Links", linked_copy_options(
        InstanceCopyMode::SymbolicLinks { recursive: false, separate_saves: true },
    ))?;
    assert!(first.game_dir().join("mods").symlink_metadata()?.is_symlink());
    assert!(!first.game_dir().join("saves").symlink_metadata()?.is_symlink());
    assert!(!first.game_dir().join("screenshots").exists());
    assert!(!first.path.join(CONFIG).symlink_metadata()?.is_symlink());
    assert!(!first.game_dir().join("allowed_symlinks.txt").symlink_metadata()?.is_symlink());
    assert_eq!(fs::read(game.join("allowed_symlinks.txt"))?, b"# original");
    assert!(fs::read_to_string(first.game_dir().join("allowed_symlinks.txt"))?.contains(
        &components::strip_windows_verbatim(game.canonicalize()?).to_string_lossy().into_owned()));
    let recursive = store.copy_with_options(&first, "File Links", linked_copy_options(
        InstanceCopyMode::SymbolicLinks { recursive: true, separate_saves: true },
    ))?;
    assert!(!recursive.game_dir().join("mods").symlink_metadata()?.is_symlink());
    assert!(recursive.game_dir().join("mods/data").symlink_metadata()?.is_symlink());
    assert!(!recursive.game_dir().join("saves/data").is_symlink());
    assert!(recursive.path.join(PACK).is_symlink());
    assert_eq!(recursive.path.join(PACK).canonicalize()?, first.path.join(PACK).canonicalize()?);
    assert_eq!(recursive.version, "1.21.1");
    assert!(!recursive.path.join(CONFIG).is_symlink());
    assert_eq!(store.linked_dependents(&first.id)?, vec!["File Links"]);
    assert_eq!(store.linked_dependents(&source.id)?.len(), 2);
    let independent = store.copy(&recursive, "Independent")?;
    assert!(!independent.game_dir().join("mods/data").symlink_metadata()?.is_symlink());
    assert!(!independent.path.join(PACK).is_symlink());
    assert_eq!(independent.version, "1.21.1");
    store.set_component_version(&first, "net.minecraft", "1.21.2", false)?;
    assert_eq!(store.list()?.into_iter().find(|i| i.id == recursive.id).unwrap().version, "1.21.2");
    // Atomic edits of the linked copy replace its link, never the source file.
    store.set_component_version(&recursive, "net.minecraft", "1.21.3", false)?;
    assert!(!recursive.path.join(PACK).is_symlink());
    assert_eq!(store.list()?.into_iter().find(|i| i.id == first.id).unwrap().version, "1.21.2");
    let unrelated = store.create("Unrelated", "", "1.20.1", "default")?;
    fs::remove_file(recursive.path.join(PACK))?;
    linked_copy::create_symbolic_link(&unrelated.path.join(PACK), &recursive.path.join(PACK), false)?;
    assert!(linked_copy::read_profile(&recursive.path.join(PACK)).is_err());
    assert!(store.copy(&recursive, "Undeclared profile").is_err());
    fs::remove_file(recursive.path.join(PACK))?;
    fs::copy(first.path.join(PACK), recursive.path.join(PACK))?;
    assert_eq!(read_config(&independent.path)?.get("linkedInstances"), None);
    fs::write(independent.game_dir().join("mods/data"), b"independent")?;
    assert_eq!(fs::read(game.join("mods/data"))?, b"original");
    let outside = temporary.path().join("outside");
    fs::write(&outside, b"outside")?;
    linked_copy::create_symbolic_link(&outside, &source.game_dir().join("foreign"), false)?;
    assert!(store.copy_with_options(&source, "Rejected", linked_copy_options(
        InstanceCopyMode::SymbolicLinks { recursive: false, separate_saves: true },
    )).is_err());
    assert!(!store.instances_dir().join("Rejected").exists());
    // An upstream nonrecursive copy may have a symlink for the entire game directory.
    fs::remove_file(source.game_dir().join("foreign"))?;
    let upstream_link = store.create("Upstream Linked", "", "1.21.1", "default")?;
    fs::remove_dir(upstream_link.game_dir())?;
    linked_copy::create_symbolic_link(&source.game_dir(), &upstream_link.game_dir(), true)?;
    write_config_value(&upstream_link.path, "linkedInstances", &serde_json::to_string(&[&source.id])?)?;
    assert_eq!(upstream_link.checked_game_dir()?.canonicalize()?, game.canonicalize()?);
    let materialized = store.copy(&upstream_link, "Upstream Materialized")?;
    assert!(!materialized.game_dir().symlink_metadata()?.is_symlink());
    assert_eq!(fs::read(materialized.game_dir().join("mods/data"))?, b"original");
    store.delete_instance(&first, DeleteMode::Permanent)?;
    assert_eq!(fs::read(game.join("mods/data"))?, b"original");
    Ok(())
}

#[test]
fn automatic_java_persists_without_overwriting_a_new_manual_override() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    let instance = store.create("Java selection", "", "1.21.1", "grass")?;
    let automatic = directory.path().join("managed Java/bin/java");
    assert!(store.remember_automatic_java(&instance, None, &automatic)?);
    let config = read_config(&instance.path)?;
    assert!(config.enabled("AutomaticJava"));
    assert!(config.enabled("OverrideJavaLocation"));
    assert_eq!(config.get("JavaPath").as_deref(), automatic.to_str());

    write_config_value(&instance.path, "JavaPath", "manual-java")?;
    let next = directory.path().join("other-java");
    assert!(!store.remember_automatic_java(&instance, automatic.to_str(), &next)?);
    assert_eq!(read_config(&instance.path)?.get("JavaPath").as_deref(), Some("manual-java"));
    Ok(())
}

#[test]
fn clone_filters_both_game_roots_and_preserves_source_data() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let store = Store::new(folder.path().to_owned())?;
    let source = store.create("Source", "Original", "1.21.1", "grass")?;
    let config = source.path.join(CONFIG);
    fs::write(
        &config,
        concat!(
            "[General]\nname=Source\niconKey=grass\nuuid=08ffeb57fd9f479cab95a41a5e5e6f49\n",
            "totalTimePlayed=3720\nlastTimePlayed=150\nlastLaunchTime=1766286000000\n",
            "[Other]\nlastTimePlayed=preserve-section\n",
        ),
    )?;
    let targets = [
        "saves/World/level.dat",
        "options.txt",
        "resourcepacks/pack.zip",
        "texturepacks/legacy.zip",
        "shaderpacks/shader.zip",
        "servers.dat",
        "servers.dat_old",
        "server-resource-packs/cache",
        "Mods/mod.jar",
        "coremods/mod.jar",
        "config/mod.toml",
        "screenshots/picture.png",
    ];
    for game_directory in ["minecraft", ".minecraft"] {
        for target in targets {
            let path = source.path.join(game_directory).join(target);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(&path, b"original")?;
        }
    }
    fs::write(source.game_dir().join("other.txt"), b"keep")?;
    fs::create_dir(source.path.join("mods"))?;
    fs::write(source.path.join("mods/readme"), b"out of game root")?;

    let clone = store.copy_with_options(
        &source,
        "Cloned",
        InstanceCopyOptions {
            mode: InstanceCopyMode::Copy,
            group: "Selected group",
            icon: "diamond",
            keep_playtime: false,
            copy_game_options: false,
            copy_saves: false,
            copy_resource_packs: false,
            copy_shader_packs: false,
            copy_servers: false,
            copy_mods: false,
            copy_screenshots: false,
        },
    )?;
    assert_eq!(clone.name, "Cloned");
    assert_eq!(clone.group, "Selected group");
    assert_eq!(clone.icon, "diamond");
    assert_eq!(clone.total_time_played, 0);
    assert_eq!(clone.last_time_played, 0);
    assert_eq!(clone.last_launch_time, 1766286000000);
    let clone_uuid = read_config(&clone.path)?.get("uuid").context("Missing clone UUID")?;
    assert!(uuid::Uuid::parse_str(&clone_uuid).is_ok());
    assert_ne!(clone_uuid, "08ffeb57fd9f479cab95a41a5e5e6f49");
    assert!(
        fs::read_to_string(clone.path.join(CONFIG))?.contains("[Other]\nlastTimePlayed=preserve-section")
    );
    assert_eq!(fs::read(clone.game_dir().join("other.txt"))?, b"keep");
    assert_eq!(fs::read(clone.path.join("mods/readme"))?, b"out of game root");
    for game_directory in ["minecraft", ".minecraft"] {
        for target in targets {
            assert!(!clone.path.join(game_directory).join(target).exists());
            assert_eq!(fs::read(source.path.join(game_directory).join(target))?, b"original");
        }
    }

    let full = store.copy(&source, "Generic copy")?;
    assert_eq!(full.group, "Original");
    assert_eq!(full.total_time_played, 3720);
    let full_uuid = read_config(&full.path)?.get("uuid").context("Missing copy UUID")?;
    assert!(uuid::Uuid::parse_str(&full_uuid).is_ok());
    assert_ne!(Some(full_uuid), read_config(&source.path)?.get("uuid"));
    assert_eq!(fs::read(full.game_dir().join("Mods/mod.jar"))?, b"original");
    Ok(())
}

#[test]
fn inspects_the_first_recognized_archive_marker_in_entry_order() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("mixed.zip");
    for (names, expected) in [
        (["config/nested/manifest.json", "instance/instance.cfg", "manifest.json"], ArchiveKind::Prism),
        (["manifest.json", "instance/instance.cfg", "modrinth.index.json"], ArchiveKind::Flame),
        (["bin/version.json", "modrinth.index.json", "manifest.json"], ArchiveKind::Technic),
        (["cover.png", "modrinth.index.json", "manifest.json"], ArchiveKind::Modrinth),
        (["cover.png", "nested/modrinth.index.json", "nested/manifest.json"], ArchiveKind::Unknown),
    ] {
        let mut zip = ZipWriter::new(File::create(&path)?);
        for name in names {
            zip.start_file(name, SimpleFileOptions::default())?;
        }
        zip.finish()?;
        assert_eq!(Store::inspect_archive(&path)?, expected);
    }
    Ok(())
}

#[test]
fn portable_root_supports_standalone_and_bin_layouts() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let windows = root.join("PrismLauncher-Rust.exe");
    let linux = root.join("bin/prism-rust");
    assert_eq!(portable_data_root(&windows, "windows"), None);
    fs::write(root.join("portable.txt"), [])?;
    assert_eq!(portable_data_root(&windows, "windows"), Some(root.to_path_buf()));
    assert_eq!(portable_data_root(&linux, "linux"), Some(root.to_path_buf()));
    assert_eq!(portable_data_root(&windows, "macos"), None);
    let user_data = root.join("UserData");
    fs::create_dir(&user_data)?;
    assert_eq!(portable_data_root(&windows, "windows"), Some(user_data.clone()));
    assert_eq!(portable_data_root(&linux, "linux"), Some(user_data));
    Ok(())
}

#[test]
fn discovers_and_preserves_original_qsettings_metadata() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    fs::write(
        root.join("prismlauncher.cfg"),
        "[General]\nInstanceDir=custom\n",
    )?;
    let store = Store::new(root.to_owned())?;
    let path = store.instances_dir().join("existing");
    fs::create_dir_all(path.join(".minecraft"))?;
    let config = "[General]\nConfigVersion=1.3\nname=\"Keep, This\"\niconKey=custom\nCustomSetting=@ByteArray(AB)\n[Other]\nname=not-the-instance\n";
    fs::write(path.join(CONFIG), config)?;
    fs::write(
        path.join(PACK),
        r#"{"formatVersion":1,"components":[{"uid":"net.minecraft","cachedVersion":"1.20.1"}]}"#,
    )?;
    fs::write(
        store.instances_dir().join(GROUPS),
        r#"{"formatVersion":"1","groups":{"Existing":{"instances":["existing"],"unknown":42}},"ungrouped":{"hidden":true}}"#,
    )?;

    let instance = store.list()?.remove(0);
    assert_eq!(instance.name, "Keep, This");
    assert_eq!(instance.game_dir(), path.join(".minecraft"));
    assert_eq!(instance.version, "1.20.1");
    assert_eq!(instance.group, "Existing");

    store.rename(&instance, "A; \"Quoted\" Name")?;
    store.set_group(&instance, "New Group")?;
    let updated = store.list()?.remove(0);
    assert_eq!(updated.name, "A; \"Quoted\" Name");
    assert_eq!(updated.group, "New Group");
    let config = fs::read_to_string(path.join(CONFIG))?;
    assert!(config.contains("CustomSetting=@ByteArray(AB)"));
    assert!(config.contains("[Other]\nname=not-the-instance"));
    let metadata: Value = serde_json::from_slice(&fs::read(root.join(GROUPS))?)?;
    assert_eq!(metadata["groups"]["Existing"]["unknown"], 42);
    assert_eq!(metadata["ungrouped"]["hidden"], true);
    Ok(())
}

#[test]
fn renaming_and_deleting_groups_preserve_member_instances() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let first = store.create("First", "Worlds", "1.21.1", "default")?;
    let second = store.create("Second", "Other", "1.21.1", "default")?;
    store.set_group_icon("Worlds", "grass")?;
    store.set_group_collapsed("Worlds", true)?;

    assert!(store.rename_group("Worlds", " other ").is_err());
    assert!(store.rename_group("Worlds", "  ").is_err());
    store.rename_group("Worlds", "WORLDS")?;
    store.rename_group("WORLDS", " Old   worlds ")?;
    let listing = store.list_with_group_visibility()?;
    assert_eq!(
        listing
            .instances
            .iter()
            .find(|instance| instance.id == first.id)
            .unwrap()
            .group,
        "Old worlds"
    );
    assert!(listing.collapsed_groups.contains("Old worlds"));
    assert_eq!(
        listing.group_icons.get("Old worlds").map(String::as_str),
        Some("grass")
    );

    assert!(store.delete_group("").is_err());
    store.delete_group("Old worlds")?;
    let listing = store.list_with_group_visibility()?;
    assert!(
        listing
            .instances
            .iter()
            .any(|instance| instance.id == first.id && instance.group.is_empty())
    );
    assert!(
        listing
            .instances
            .iter()
            .any(|instance| instance.id == second.id && instance.group == "Other")
    );
    assert!(listing.collapsed_groups.is_empty());
    assert!(listing.group_icons.is_empty());
    assert!(first.path.is_dir());
    Ok(())
}

#[test]
fn group_visibility_survives_restart_and_preserves_prism_metadata() -> Result<()> {
    let root = tempfile::tempdir()?;
    fs::write(
        root.path().join(GROUPS),
        r#"{
            "formatVersion":"1",
            "groups":{"Worlds":{"instances":["World"],"hidden":true,"icon":"grass"}},
            "ungrouped":{"hidden":true,"retained":42}
        }"#,
    )?;
    let store = Store::new(root.path().to_owned())?;
    let listing = store.list_with_group_visibility()?;
    assert_eq!(
        listing.group_icons.get("Worlds").map(String::as_str),
        Some("grass")
    );
    assert!(listing.collapsed_groups.contains("Worlds"));
    assert!(listing.collapsed_groups.contains(""));
    store.set_group_collapsed("Worlds", false)?;
    store.set_group_collapsed("", false)?;
    let metadata: Value = serde_json::from_slice(&fs::read(root.path().join(GROUPS))?)?;
    assert_eq!(metadata["groups"]["Worlds"]["icon"], "grass");
    assert_eq!(metadata["ungrouped"]["retained"], 42);
    let reopened = Store::new(root.path().to_owned())?;
    assert!(reopened.list_with_group_visibility()?.collapsed_groups.is_empty());
    Ok(())
}

#[test]
fn game_directory_uses_current_metadata_and_preserves_legacy_precedence() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let folder = root.path().join("instances").join("Layout");
    fs::create_dir_all(&folder)?;
    fs::write(folder.join(CONFIG), "name=Layout\nInstanceType=OneSix\n")?;
    let instance = store.list()?.remove(0);
    let primary = instance.path.join("minecraft");
    let legacy = instance.path.join(".minecraft");
    assert_eq!(instance.checked_game_dir()?, primary);
    fs::write(&legacy, "file")?;
    assert_eq!(instance.game_dir(), primary);
    assert_eq!(instance.checked_game_dir()?, primary);
    fs::remove_file(&legacy)?;
    fs::create_dir(&legacy)?;
    assert_eq!(instance.checked_game_dir()?, legacy);
    fs::write(&primary, "file")?;
    assert_eq!(instance.game_dir(), primary);
    assert!(instance.checked_game_dir().is_err());
    assert!(store.list()?.is_empty());
    fs::remove_file(&primary)?;
    fs::create_dir(&primary)?;
    assert_eq!(instance.checked_game_dir()?, primary);
    assert_eq!(store.list()?.len(), 1);
    Ok(())
}

#[test]
fn ordered_instance_ids_and_interleaved_roots_keep_the_first_match() {
    for ids in [
        vec![],
        vec!["Fixture-0001", "Fixture-0002", "Fixture-0003"],
        vec!["Z", "a", "b", "z", "b", "a"],
        vec!["Alpha", "Beta", "alpha", "Alpha", "beta"],
        vec!["Ångström", "東京", "ångström", "東京", "K", "K", "k"],
    ] {
        let mut rows: Vec<_> = ids.iter().enumerate().map(|(i, id)| DiscoveredInstance {
            id: id.to_string(),
            path: PathBuf::from(i.to_string()),
            config_len: 0,
            config_modified: None,
        }).collect();
        let mut seen = HashSet::new();
        let expected: Vec<_> = ids.iter().enumerate()
            .filter(|(_, id)| seen.insert(if cfg!(windows) { id.to_lowercase() } else { id.to_string() }))
            .map(|(i, _)| PathBuf::from(i.to_string())).collect();
        retain_unique_instance_ids(&mut rows);
        assert_eq!(rows.into_iter().map(|row| row.path).collect::<Vec<_>>(), expected);
    }
}

#[test]
fn listing_file_reuses_storage_without_changing_native_paths() -> Result<()> {
    let root = tempfile::tempdir()?;
    let root = root.path().canonicalize()?;
    let mut scratch = OsString::new();
    for id in ["My long instance name", "x", "東京 🦀", ".hidden", "a..b"] {
        let directory = root.join(id);
        for leaf in [CONFIG, PACK] {
            assert_eq!(
                listing_file(&mut scratch, &directory, leaf).as_os_str(),
                directory.join(leaf).as_os_str()
            );
        }
    }
    Ok(())
}

#[test]
fn recovery_candidates_keep_filename_order_and_report_missing_roots() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for name in ["z", ".prism-rust-stage-z", "ordinary", ".prism-rust-stage-a", "東京"] {
        fs::create_dir(dir.path().join(name))?;
    }
    let is_stage = |entry: &fs::DirEntry| entry.file_name().to_string_lossy().starts_with(".prism-rust-stage-");
    let entries = sorted_matching_entries(dir.path(), is_stage)?;
    let names: Vec<_> = entries.iter().map(fs::DirEntry::file_name).collect();
    assert_eq!(names, [".prism-rust-stage-a", ".prism-rust-stage-z"]);
    assert!(sorted_matching_entries(&dir.path().join("missing"), is_stage).is_err());
    Ok(())
}

#[test]
fn listing_stamp_tracks_config_and_pack_edits_across_roots() -> Result<()> {
    let root = tempfile::tempdir()?;
    let extra = tempfile::tempdir()?;
    let store = Store::with_instance_dirs(
        root.path().to_owned(), root.path().join("instances"),
        &[extra.path().to_string_lossy().into_owned()],
    )?;
    let primary = store.create("Zulu", "", "1.21.1", "default")?;
    let other = store.for_location(extra.path())?.create("Alpha", "", "1.20.1", "default")?;
    let before = store.listing_stamp()?;
    let duplicate = extra.path().join(&primary.id);
    fs::create_dir(&duplicate)?;
    fs::copy(other.path.join(CONFIG), duplicate.join(CONFIG))?;
    fs::copy(other.path.join(PACK), duplicate.join(PACK))?;
    fs::write(extra.path().join("unrelated.txt"), "ignored")?;
    assert_eq!(store.listing_stamp()?, before);
    assert_eq!(store.list_with_group_visibility()?.stamp, before);

    // Change lengths even on filesystems with coarse timestamp resolution.
    for file in [other.path.join(PACK), primary.path.join(CONFIG)] {
        let old = store.listing_stamp()?;
        fs::OpenOptions::new().append(true).open(file)?.write_all(b"\n")?;
        let changed = store.listing_stamp()?;
        assert_ne!(changed, old);
        assert_eq!(store.list_with_group_visibility()?.stamp, changed);
    }
    let old = store.listing_stamp()?;
    fs::remove_file(primary.path.join(CONFIG))?;
    let updated = store.list_with_group_visibility()?;
    assert_ne!(old, updated.stamp);
    assert_eq!(updated.stamp, store.listing_stamp()?);
    let duplicate = duplicate.canonicalize()?;
    assert!(updated.instances.iter().any(|item| item.path == duplicate));
    Ok(())
}

#[test]
fn listing_stamp_tracks_legacy_groups_and_uuid_migration() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("World", "", "1.21.1", "grass")?;
    let groups_path = root.path().join(GROUPS);
    if groups_path.exists() {
        fs::remove_file(&groups_path)?;
    }
    let legacy_groups = store.instances_dir().join(GROUPS);
    let write_legacy_group = |name: &str| -> Result<()> {
        fs::write(&legacy_groups, serde_json::to_vec(&json!({
            "formatVersion": "1",
            "groups": { (name): { "instances": [&instance.id] } }
        }))?)?;
        Ok(())
    };
    write_legacy_group("Legacy")?;
    let listing = store.list_with_group_visibility()?;
    assert_eq!(listing.instances[0].group, "Legacy");
    assert_eq!(listing.stamp, store.listing_stamp()?);
    let original_uuid = instance.persisted_uuid().unwrap();
    assert_eq!(listing.instance_uuids.get(&instance.id), Some(&original_uuid));

    write_legacy_group("Updated legacy group")?;
    assert_ne!(listing.stamp, store.listing_stamp()?);
    let updated = store.list_with_group_visibility()?;
    assert_eq!(updated.instances[0].group, "Updated legacy group");
    assert_eq!(updated.stamp, store.listing_stamp()?);

    write_config_value(&instance.path, "uuid", "")?;
    let before_migration = store.listing_stamp()?;
    let migrated = store.list_with_group_visibility()?;
    assert_eq!(migrated.stamp, before_migration);
    assert_ne!(migrated.stamp, store.listing_stamp()?);
    let migrated_uuid = instance.persisted_uuid().unwrap();
    assert_ne!(migrated_uuid, original_uuid);
    assert_eq!(migrated.instance_uuids.get(&instance.id), Some(&migrated_uuid));
    assert_eq!(store.list_with_group_visibility()?.stamp, store.listing_stamp()?);
    Ok(())
}

#[test]
fn group_icons_round_trip_without_changing_other_group_data() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("A World", "Worlds", "1.21.1", "grass")?;
    store.set_group_collapsed("Worlds", true)?;
    store.set_group_icon("Worlds", "creeper")?;
    assert!(store.set_group_icon("Worlds", "../invalid").is_err());
    assert!(store.set_group_icon("", "grass").is_err());
    assert!(store.set_group_icon("missing", "grass").is_err());

    let reopened = Store::new(root.path().to_owned())?;
    let listing = reopened.list_with_group_visibility()?;
    assert_eq!(listing.instances[0].id, instance.id);
    assert_eq!(listing.instances[0].group, "Worlds");
    assert!(listing.collapsed_groups.contains("Worlds"));
    assert_eq!(
        listing.group_icons.get("Worlds").map(String::as_str),
        Some("creeper")
    );
    reopened.set_group_icon("Worlds", "")?;
    assert!(store.list_with_group_visibility()?.group_icons.is_empty());
    Ok(())
}

#[test]
fn custom_creation_copies_only_template_contents_to_the_game_directory() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    let template = directory.path().join("instance-template");
    fs::create_dir_all(template.join("config"))?;
    fs::create_dir(template.join("empty"))?;
    fs::write(template.join("config/fixture.toml"), "fixture")?;
    fs::write(template.join(CONFIG), "not a launcher config")?;

    let instance = store.create_with_loader(
        "With template",
        "Fixtures",
        "1.21.1",
        "grass",
        None,
        Some(&template),
    )?;
    assert_eq!(
        fs::read_to_string(instance.game_dir().join("config/fixture.toml"))?,
        "fixture"
    );
    assert!(instance.game_dir().join("empty").is_dir());
    assert_eq!(
        fs::read_to_string(instance.game_dir().join(CONFIG))?,
        "not a launcher config"
    );
    assert_eq!(
        read_config(&instance.path)?.get("name").as_deref(),
        Some("With template")
    );

    let plain = store.create("Without template", "", "1.21.1", "grass")?;
    assert_eq!(fs::read_dir(plain.game_dir())?.count(), 0);
    for source in [directory.path(), &template.join("missing")] {
        let invalid = InstanceTemplate::new(source.to_owned());
        let created = store.clone().with_instance_template(Some(invalid.clone()))
            .create("Unavailable template", "", "1.21.1", "grass")?;
        assert!(invalid.warning().is_some());
        assert_eq!(fs::read_dir(created.game_dir())?.count(), 0);
    }
    assert!(!fs::read_dir(store.instances_dir())?.any(|entry| {
        entry.is_ok_and(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".prism-rust-stage-")
        })
    }));
    Ok(())
}

#[cfg(unix)]
#[test]
fn custom_creation_copies_template_links_without_traversing_them() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().join("launcher"))?;
    let template = directory.path().join("template");
    fs::create_dir(&template)?;
    fs::write(template.join("file.txt"), "fixture")?;
    std::os::unix::fs::symlink(directory.path(), template.join("link"))?;
    let template = InstanceTemplate::new(template);
    let instance = store.with_instance_template(Some(template.clone()))
        .create("Linked", "", "1.21.1", "grass")?;
    assert!(template.warning().is_none());
    assert_eq!(fs::read_link(instance.game_dir().join("link"))?, directory.path());
    assert_eq!(fs::read_to_string(instance.game_dir().join("file.txt"))?, "fixture");
    Ok(())
}

#[test]
fn archive_import_overlays_the_template_before_publish_and_reports_conflicts() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().join("launcher"))?;
    let existing = store.create("Archive source", "", "1.21.1", "grass")?;
    fs::write(existing.game_dir().join("options.txt"), "from archive")?;
    fs::write(existing.game_dir().join("conflict.txt"), "preserve archive file")?;
    let archive = directory.path().join("archive.zip");
    store.export_zip(&existing, &archive)?;

    let template_dir = directory.path().join("template");
    fs::create_dir_all(template_dir.join("conflict.txt"))?;
    fs::write(template_dir.join("options.txt"), "from template")?;
    fs::write(template_dir.join("additional.txt"), "also copied")?;
    let template = InstanceTemplate::new(template_dir);
    let imported = store.with_instance_template(Some(template.clone()))
        .import_zip(&archive, Some("Imported with template"), "Imported")?;
    assert_eq!(fs::read_to_string(imported.game_dir().join("options.txt"))?, "from template");
    assert_eq!(fs::read_to_string(imported.game_dir().join("additional.txt"))?, "also copied");
    assert_eq!(fs::read_to_string(imported.game_dir().join("conflict.txt"))?, "preserve archive file");
    assert!(template.warning().unwrap().contains("conflict.txt"));
    Ok(())
}

#[cfg(windows)]
#[test]
fn publish_retries_a_transient_windows_folder_lock() -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;

    let directory = tempfile::tempdir()?;
    let source = directory.path().join("stage");
    fs::create_dir(&source)?;
    let destination = directory.path().join("published");
    let locked = fs::OpenOptions::new().read(true).share_mode(3)
        .custom_flags(windows::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(&source)?;
    let error = fs::rename(&source, &destination).unwrap_err();
    assert!(matches!(error.raw_os_error(), Some(5 | 32 | 33)));
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(90));
        drop(locked);
    });
    let result = rename_for_publish(&source, &destination);
    release.join().unwrap();
    result?;
    assert!(destination.is_dir());
    Ok(())
}

#[test]
fn instance_lifecycle_and_zip_round_trip() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    let first = store.create("First", "Group", "1.21.1", "grass")?;
    fs::write(first.game_dir().join("options.txt"), "music:0.5")?;

    let duplicate = store.copy(&first, "First")?;
    assert_eq!(duplicate.id, "First(1)");
    assert_eq!(duplicate.group, "Group");
    store.delete_with_local_undo(&duplicate)?;
    assert!(!duplicate.path.exists());
    let restored = store.restore_last_deleted()?.instance;
    assert_eq!(restored.id, duplicate.id);
    assert_eq!(restored.group, "Group");

    let archive = directory.path().join("export.zip");
    store.export_zip(&first, &archive)?;
    assert!(store.export_zip(&first, &archive).is_err());
    let imported = store.import_zip(&archive, Some("Round-trip"), "")?;
    assert_eq!(imported.version, "1.21.1");
    assert_eq!(imported.icon, "grass");
    assert_eq!(
        fs::read_to_string(imported.game_dir().join("options.txt"))?,
        "music:0.5"
    );
    Ok(())
}

#[test]
fn statusbar_hides_playtime_or_uses_the_selected_duration_format() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let mut instance = store.create("A separate name", "", "1.21.1", "default")?;
    instance.total_time_played = 90_061;
    assert_eq!(instance.statusbar_description(false, false), "Minecraft 1.21.1");
    assert_eq!(
        instance.statusbar_description(true, false),
        "Minecraft 1.21.1, total played for 1d 1h 1min"
    );
    assert_eq!(
        instance.statusbar_description(true, true),
        "Minecraft 1.21.1, total played for 25h 1min"
    );
    Ok(())
}

#[test]
fn custom_creation_publishes_the_chosen_loader_with_the_instance() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    for (name, game, uid, version) in [
        ("Fabric", "1.21.1", "net.fabricmc.fabric-loader", "0.16.10"),
        ("Quilt", "1.21.1", "org.quiltmc.quilt-loader", "0.28.0"),
        ("Forge", "1.20.1", "net.minecraftforge", "47.2.6"),
        ("NeoForge", "1.21.1", "net.neoforged", "21.1.169"),
        ("LiteLoader", "1.12.2", "com.mumfrey.liteloader", "1.12.2-SNAPSHOT"),
    ] {
        let instance = store.create_with_loader(name, "", game, "default", Some((uid, version)), None)?;
        let pack: Value = serde_json::from_slice(&fs::read(instance.path.join(PACK))?)?;
        assert_eq!(
            pack["components"],
            json!([
                {"uid": "net.minecraft", "version": game, "important": true},
                {"uid": uid, "version": version},
            ])
        );
    }

    for loader in [("not.a.loader", "1"), ("net.minecraftforge", "")] {
        assert!(
            store
                .create_with_loader("Invalid", "", "1.21.1", "default", Some(loader), None)
                .is_err()
        );
    }
    assert_eq!(store.list()?.len(), 5);
    Ok(())
}

#[test]
fn updates_loader_without_overwriting_other_components() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    let instance = store.create("Loader selection", "", "1.21.1", "default")?;
    let path = instance.path.join(PACK);
    let minecraft = json!({"uid": "net.minecraft", "version": "1.21.1", "important": true});
    let other = json!({"uid": "org.lwjgl3", "custom": {"value": 2}});
    let fabric = json!({
        "uid": "net.fabricmc.fabric-loader", "version": "0.16.13", "cachedVersion": "0.16.13",
        "disabled": true, "unknown": {"value": 3},
    });
    let mut pack = json!({"formatVersion": 1, "components": [minecraft, other, fabric], "unknown": 4});
    fs::write(&path, serde_json::to_vec(&pack)?)?;

    store.install_loader_component_allowing_conflicts(
        &instance,
        "net.fabricmc.fabric-loader",
        "0.16.14",
    )?;
    pack = serde_json::from_slice(&fs::read(&path)?)?;
    assert_eq!(pack["unknown"], 4);
    assert_eq!(pack["components"][0], minecraft);
    assert_eq!(pack["components"][1], other);
    assert_eq!(
        pack["components"][2],
        json!({
            "uid": "net.fabricmc.fabric-loader", "version": "0.16.14", "unknown": {"value": 3},
        })
    );

    store.install_loader_component_allowing_conflicts(
        &instance,
        "org.quiltmc.quilt-loader",
        "0.28.1-beta.7",
    )?;
    let updated: Value = serde_json::from_slice(&fs::read(path)?)?;
    assert_eq!(
        updated["components"],
        json!([minecraft, other, pack["components"][2], {
            "uid": "org.quiltmc.quilt-loader", "version": "0.28.1-beta.7",
        }])
    );
    Ok(())
}

#[test]
fn stores_notes_and_reads_prism_launch_overrides() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    let instance = store.create("Overrides", "", "1.21.1", "default")?;
    let path = instance.path.join(CONFIG);
    let mut config = fs::read_to_string(&path)?;
    config.push_str("OverrideJavaLocation=true\nJavaPath=/opt/Java Builds/bin/java\nOverrideJavaArgs=false\nJvmArgs=-Dunused=yes\nOverrideMemory=true\nMinMemoryAlloc=768\nMaxMemAlloc=3072\nJoinServerOnLaunch=true\nJoinServerOnLaunchAddress=localhost:4444\nJoinWorldOnLaunch=Example World\n");
    fs::write(&path, config)?;

    let notes = "@Important: an annotated path\\to\\mods\nsecond line, with a semicolon;";
    assert!(store.notes(&instance)?.is_empty());
    store.set_notes(&instance, notes)?;
    assert_eq!(store.notes(&instance)?, notes);
    let overrides = instance.launch_overrides()?;
    assert_eq!(overrides.java.as_deref(), Some("/opt/Java Builds/bin/java"));
    assert_eq!(overrides.jvm_args, None);
    assert_eq!(overrides.min_mb, Some(768));
    assert_eq!(overrides.max_mb, Some(3072));
    assert_eq!(
        overrides.target,
        Some(LaunchTarget::Server("localhost:4444".into()))
    );
    assert_eq!(overrides.window, None);
    let window = GameWindow {
        width: 1024,
        height: 720,
        maximized: false,
    };
    store.set_game_window_override(&instance, Some(window))?;
    assert_eq!(instance.launch_overrides()?.window, Some(window));
    store.set_game_window_override(&instance, None)?;
    assert_eq!(instance.launch_overrides()?.window, None);
    Ok(())
}

#[test]
fn saves_instance_java_groups_independently_and_retains_disabled_values() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    let instance = store.create("Java settings", "", "1.21.1", "default")?;
    let config = instance.path.join(CONFIG);
    let global = store.root.join("prismlauncher.cfg");
    fs::write(
        &global,
        b"[General]\nJavaPath=global\nJvmArgs=global arguments\n",
    )?;
    let mut seed = fs::read_to_string(&config)?;
    seed.push_str(concat!(
        "JavaPath=old executable\nJvmArgs=-ea\n",
        "MinMemoryAlloc=768\nMaxMemAlloc=3072\n",
        "IgnoreJavaCompatibility=true\nPermGen=128\n",
        "[Other]\nJavaPath=other executable\nMinMemoryAlloc=11\n",
    ));
    fs::write(&config, &seed)?;

    let mut settings = instance.java_settings()?;
    assert_eq!(settings.java_path.as_deref(), Some("old executable"));
    assert_eq!(settings.jvm_args.as_deref(), Some("-ea"));
    assert_eq!(settings.min_mb, Some(768));
    assert_eq!(settings.max_mb, Some(3072));
    let inherited = settings.launch_overrides();
    assert!(inherited.java.is_none());
    assert!(inherited.jvm_args.is_none());
    assert!(inherited.min_mb.is_none() && inherited.max_mb.is_none());
    store.set_instance_java_settings(&instance, &settings)?;
    assert_eq!(fs::read_to_string(&config)?, seed);

    settings.override_location = true;
    settings.java_path = Some(r"C:\Prism Java\bin\javaw.exe".into());
    store.set_instance_java_settings(&instance, &settings)?;
    let overrides = instance.launch_overrides()?;
    assert_eq!(overrides.java, settings.java_path);
    assert!(overrides.jvm_args.is_none());
    assert!(overrides.min_mb.is_none() && overrides.max_mb.is_none());

    settings.override_location = false;
    settings.java_path = None;
    settings.override_args = true;
    settings.jvm_args = Some(r#"-Dfixture.dir="C:\Spaced Path""#.into());
    settings.override_memory = true;
    settings.min_mb = Some(1200);
    settings.max_mb = Some(3200);
    store.set_instance_java_settings(&instance, &settings)?;
    let reopened = instance.java_settings()?;
    assert_eq!(
        reopened.java_path.as_deref(),
        Some(r"C:\Prism Java\bin\javaw.exe")
    );
    let overrides = instance.launch_overrides()?;
    assert!(overrides.java.is_none());
    assert_eq!(overrides.jvm_args, settings.jvm_args);
    assert_eq!(
        (overrides.min_mb, overrides.max_mb),
        (Some(1200), Some(3200))
    );
    let cfg = read_config(&instance.path)?;
    assert_eq!(cfg.get("MinMemoryAlloc").as_deref(), Some("1200"));
    assert!(cfg.get("MinMemAlloc").is_none());
    assert_eq!(cfg.get("MaxMemAlloc").as_deref(), Some("3200"));

    settings.override_memory = false;
    settings.min_mb = None;
    settings.max_mb = None;
    store.set_instance_java_settings(&instance, &settings)?;
    assert!(instance.launch_overrides()?.min_mb.is_none());
    let disabled = instance.java_settings()?;
    assert_eq!((disabled.min_mb, disabled.max_mb), (Some(1200), Some(3200)));

    settings.override_memory = true;
    settings.jvm_args = Some(String::new());
    store.set_instance_java_settings(&instance, &settings)?;
    let overrides = instance.launch_overrides()?;
    assert_eq!(overrides.jvm_args.as_deref(), Some(""));
    assert!(overrides.min_mb.is_none() && overrides.max_mb.is_none());
    let saved = fs::read_to_string(&config)?;
    assert!(saved.contains("IgnoreJavaCompatibility=true\nPermGen=128\n"));
    assert!(saved.ends_with("[Other]\nJavaPath=other executable\nMinMemoryAlloc=11\n"));
    assert_eq!(
        fs::read(&global)?,
        b"[General]\nJavaPath=global\nJvmArgs=global arguments\n"
    );
    Ok(())
}

#[test]
fn repairs_invalid_active_java_memory_and_keeps_a_failed_edit_atomic() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    let instance = store.create("Java settings", "", "1.21.1", "default")?;
    let config = instance.path.join(CONFIG);
    let mut seed = fs::read_to_string(&config)?;
    seed.push_str("OverrideMemory=true\nMinMemAlloc=malformed\nMaxMemAlloc=3072\n");
    fs::write(&config, &seed)?;
    assert!(
        instance
            .launch_overrides()
            .unwrap_err()
            .to_string()
            .contains("MinMemAlloc")
    );

    let mut settings = instance.java_settings()?;
    assert!(settings.min_mb.is_none());
    settings.min_mb = Some(1024);
    settings.override_args = true;
    settings.jvm_args = Some("invalid\0argument".into());
    assert!(store.set_instance_java_settings(&instance, &settings).is_err());
    assert_eq!(fs::read_to_string(&config)?, seed);

    settings.override_args = false;
    store.set_instance_java_settings(&instance, &settings)?;
    let overrides = instance.launch_overrides()?;
    assert_eq!(overrides.min_mb, Some(1024));
    assert_eq!(overrides.max_mb, Some(3072));
    assert!(overrides.jvm_args.is_none());
    Ok(())
}

#[test]
fn java_compatibility_setting_follows_the_location_override() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    let instance = store.create("Java compatibility", "", "1.21.1", "default")?;
    let mut settings = instance.java_settings()?;
    assert_eq!(settings.ignore_compatibility, None);

    settings.override_location = true;
    for ignore in [Some(true), Some(false)] {
        settings.ignore_compatibility = ignore;
        store.set_instance_java_settings(&instance, &settings)?;
        let reopened = instance.java_settings()?;
        assert_eq!(reopened.ignore_compatibility, ignore);
        assert_eq!(reopened.launch_overrides().ignore_java_compatibility, ignore);
        assert_eq!(instance.launch_overrides()?.ignore_java_compatibility, ignore);
    }

    settings.override_location = false;
    settings.ignore_compatibility = None;
    store.set_instance_java_settings(&instance, &settings)?;
    assert_eq!(instance.java_settings()?.ignore_compatibility, Some(false));
    assert_eq!(instance.launch_overrides()?.ignore_java_compatibility, None);

    settings.override_location = true;
    store.set_instance_java_settings(&instance, &settings)?;
    assert_eq!(instance.java_settings()?.ignore_compatibility, None);
    assert_eq!(instance.launch_overrides()?.ignore_java_compatibility, None);
    Ok(())
}

#[cfg(unix)]
#[test]
fn discovers_external_instance_links_but_rejects_undeclared_game_links() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().join("data"))?;
    let instance = store.create("Instance", "", "1.21.1", "default")?;
    let external = directory.path().join("external");
    fs::create_dir(&external)?;
    fs::write(external.join(CONFIG), "name=External")?;
    std::os::unix::fs::symlink(&external, store.instances_dir().join("Link"))?;
    std::os::unix::fs::symlink(&external, instance.game_dir().join("link"))?;

    assert_eq!(store.list()?.len(), 2);
    assert!(store.copy(&instance, "Copy").is_err());
    assert!(
        store
            .export_zip(&instance, &directory.path().join("blocked.zip"))
            .is_err()
    );
    assert!(!directory.path().join("blocked.zip").exists());
    assert_eq!(fs::read_to_string(external.join(CONFIG))?, "name=External");
    assert_eq!(store.list()?.len(), 2);
    Ok(())
}

#[test]
fn reopens_instance_after_interrupted_pack_publication() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let store = Store::new(temporary.path().into())?;
    let instance = store.create("Interrupted pack", "Managed", "1.21.1", "grass")?;
    let backup = store.stage()?.keep();
    fs::write(backup.join("target-id"), &instance.id)?;
    fs::rename(&instance.path, backup.join("previous-instance"))?;

    let reopened = Store::new(temporary.path().into())?;
    let recovered = reopened.list()?;
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].id, instance.id);
    assert_eq!(recovered[0].group, "Managed");
    assert!(!backup.exists());
    Ok(())
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

#[test]
fn formats_known_epoch_dates() {
    for (millis, expected) in [
        (0, "01-01-1970 12:00 AM"),
        (951_782_400_000, "29-02-2000 12:00 AM"),
        (1_078_012_800_000, "29-02-2004 12:00 AM"),
        (1_700_000_000_000, "14-11-2023 10:13 PM"),
        (1_709_164_800_000, "29-02-2024 12:00 AM"),
        (1_785_000_000_000, "25-07-2026 05:20 PM"),
        (4_102_444_800_000, "01-01-2100 12:00 AM"),
        (-86_400_000, "31-12-1969 12:00 AM"),
        (-1_000, "31-12-1969 11:59 PM"),
    ] {
        assert_eq!(format_epoch_date(millis), expected, "millis = {millis}");
    }
}

#[test]
fn epoch_dates_match_a_naive_calendar_walk() {
    // Forward from 1970-01-01 to well past 2100 ...
    let (mut y, mut m, mut d) = (1970_i64, 1_u32, 1_u32);
    for day in 0..47_500_i64 {
        assert_eq!(
            format_epoch_date(day * 86_400_000),
            format!("{d:02}-{m:02}-{y} 12:00 AM"),
            "day {day}"
        );
        d += 1;
        if d > days_in_month(y, m) {
            d = 1;
            m += 1;
            if m > 12 {
                m = 1;
                y += 1;
            }
        }
    }
    // ... and backward from 1969-12-31.
    let (mut y, mut m, mut d) = (1969_i64, 12_u32, 31_u32);
    for day in 1..=25_000_i64 {
        assert_eq!(
            format_epoch_date(-day * 86_400_000),
            format!("{d:02}-{m:02}-{y} 12:00 AM"),
            "day -{day}"
        );
        if d == 1 {
            if m == 1 {
                m = 12;
                y -= 1;
            } else {
                m -= 1;
            }
            d = days_in_month(y, m);
        } else {
            d -= 1;
        }
    }
}

#[test]
fn prettifies_durations() {
    assert_eq!(prettify_duration(-5, false), "0min 0s");
    assert_eq!(prettify_duration(59, true), "0min 59s");
    assert_eq!(prettify_duration(3_725, false), "1h 2min");
    assert_eq!(prettify_duration(90_061, false), "1d 1h 1min");
    assert_eq!(prettify_duration(90_061, true), "25h 1min");
}

#[test]
fn restore_skips_damaged_trash_slots() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    let instance = store.create("Keep me", "", "1.21.1", "default")?;
    store.delete_with_local_undo(&instance)?;
    let damaged = store.instances_dir().join(TRASH).join("deleted-damaged");
    fs::create_dir_all(damaged.join("instance"))?;
    fs::write(damaged.join("deletion.json"), "{not json")?;
    assert_eq!(store.restore_last_deleted()?.instance.id, instance.id);
    Ok(())
}

#[test]
fn list_keeps_broken_profiles_visible_and_skips_unsupported_types() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    store.create("Good", "", "1.21.1", "default")?;
    let broken = store.create("Broken", "", "1.21.1", "default")?;
    fs::write(broken.path.join(PACK), "{broken")?;
    let unsupported = store.create("Unsupported", "", "1.21.1", "default")?;
    write_config_value(&unsupported.path, "InstanceType", "Legacy")?;
    let listed = store.list()?;
    assert_eq!(listed.len(), 2);
    let listed_broken = listed.iter().find(|entry| entry.id == broken.id).unwrap();
    assert!(listed_broken.version.is_empty());
    assert!(store.refresh_for_launch(listed_broken).is_err());
    Ok(())
}

#[test]
fn list_assigns_each_instance_to_its_group() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    store.create("A", "One", "1.21.1", "default")?;
    store.create("B", "Two", "1.21.1", "default")?;
    store.create("C", "", "1.21.1", "default")?;
    store.create("D", "One", "1.21.1", "default")?;
    let groups: BTreeMap<_, _> = store
        .list()?
        .into_iter()
        .map(|instance| (instance.name, instance.group))
        .collect();
    assert_eq!(groups["A"], "One");
    assert_eq!(groups["B"], "Two");
    assert_eq!(groups["C"], "");
    assert_eq!(groups["D"], "One");
    Ok(())
}

#[test]
fn refuses_to_load_oversized_text_files() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    let instance = store.create("Huge", "", "1.21.1", "default")?;
    let config = File::options()
        .write(true)
        .open(instance.path.join(CONFIG))?;
    config.set_len(MAX_TEXT_FILE + 1)?; // sparse: nothing is really allocated
    assert!(store.notes(&instance).is_err());
    assert!(store.list()?.is_empty());
    Ok(())
}

#[test]
fn config_edits_stay_inside_general_when_the_file_has_a_bom() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    let instance = store.create("Bom", "", "1.21.1", "default")?;
    fs::write(
        instance.path.join(CONFIG),
        "\u{feff}[General]\niconKey=default\n[Other]\nx=1\n",
    )?;
    store.rename(&instance, "Renamed")?;
    let config = fs::read_to_string(instance.path.join(CONFIG))?;
    assert!(config.starts_with("[General]\nname=Renamed\n"), "{config:?}");
    assert_eq!(store.list()?[0].name, "Renamed");
    Ok(())
}

#[cfg(unix)]
#[test]
fn atomic_writes_keep_file_permissions() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    let instance = store.create("Modes", "", "1.21.1", "default")?;
    let config = instance.path.join(CONFIG);
    fs::set_permissions(&config, fs::Permissions::from_mode(0o640))?;
    store.set_notes(&instance, "hello")?;
    assert_eq!(fs::metadata(&config)?.permissions().mode() & 0o777, 0o640);
    Ok(())
}

#[cfg(unix)]
#[test]
fn filtered_export_ignores_unrelated_symlinks() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().join("data"))?;
    let instance = store.create("Instance", "", "1.21.1", "default")?;
    std::os::unix::fs::symlink(directory.path(), instance.game_dir().join("link"))?;
    fs::write(instance.game_dir().join("keep.txt"), "x")?;
    let included = [CONFIG, PACK, "minecraft/keep.txt"].map(PathBuf::from);
    let archive = directory.path().join("filtered.zip");
    store.export_zip_filtered(&instance, &archive, Some(&included))?;
    let mut zip = ZipArchive::new(File::open(&archive)?)?;
    assert!(zip.by_name("minecraft/keep.txt").is_ok());
    assert!(zip.by_name("minecraft/link").is_err());
    Ok(())
}

#[test]
fn export_stores_precompressed_files_and_still_round_trips() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let store = Store::new(directory.path().to_owned())?;
    let instance = store.create("Mods", "", "1.21.1", "default")?;
    let mods = instance.game_dir().join("mods");
    fs::create_dir(&mods)?;
    fs::write(mods.join("a.JAR"), vec![7_u8; 4096])?;
    fs::write(instance.game_dir().join("options.txt"), "x".repeat(4096))?;
    let archive = directory.path().join("mods.zip");
    store.export_zip(&instance, &archive)?;
    let mut zip = ZipArchive::new(File::open(&archive)?)?;
    assert_eq!(
        zip.by_name("minecraft/mods/a.JAR")?.compression(),
        CompressionMethod::Stored
    );
    assert_eq!(
        zip.by_name("minecraft/options.txt")?.compression(),
        CompressionMethod::Deflated
    );
    let imported = store.import_zip(&archive, Some("Mods copy"), "")?;
    assert_eq!(
        fs::read(imported.game_dir().join("mods/a.JAR"))?,
        vec![7_u8; 4096]
    );
    Ok(())
}

#[test]
fn recovers_interrupted_update_when_the_marker_ends_with_a_newline() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let store = Store::new(temporary.path().into())?;
    let instance = store.create("Newline marker", "", "1.21.1", "grass")?;
    let backup = store.stage()?.keep();
    fs::write(backup.join("target-id"), format!("{}\n", instance.id))?;
    fs::rename(&instance.path, backup.join("previous-instance"))?;

    let recovered = Store::new(temporary.path().into())?.list()?;
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].id, instance.id);
    Ok(())
}

fn png_fixture(rgba: [u8; 4]) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        16,
        16,
        image::Rgba(rgba),
    ));
    img.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)?;
    Ok(bytes)
}

#[test]
fn zip_import_installs_bundled_and_custom_icons_into_icons_dir() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let icons_dir = temp.path().join("custom-icons");
    let store = Store::new(temp.path().join("data"))?.with_icons_dir(icons_dir.clone());
    let custom_png = png_fixture([220, 40, 40, 255])?;
    let override_png = png_fixture([40, 180, 90, 255])?;

    let write_zip = |filename: &str, entries: &[(&str, &[u8])]| -> Result<PathBuf> {
        let path = temp.path().join(filename);
        let mut writer = ZipWriter::new(File::create(&path)?);
        for (name, bytes) in entries {
            writer.start_file(*name, SimpleFileOptions::default())?;
            writer.write_all(bytes)?;
        }
        writer.finish()?;
        Ok(path)
    };

    // 1. MultiMC/Prism export with custom iconKey + <iconKey>.png inside archive.
    let named_zip = write_zip(
        "named.zip",
        &[
            ("instance.cfg", b"[General]\niconKey=pack_custom\nname=Named Pack\nuuid=08ffeb57fd9f479cab95a41a5e5e6f49\ntotalTimePlayed=200\nlastTimePlayed=50\n"),
            ("mmc-pack.json", br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"}]}"#),
            ("pack_custom.png", &custom_png),
        ],
    )?;
    let imported = store.import_zip(&named_zip, None, "")?;
    let uuid = read_config(&imported.path)?.get("uuid").context("Missing imported UUID")?;
    assert_ne!(uuid, "08ffeb57fd9f479cab95a41a5e5e6f49");
    assert_eq!(imported.total_time_played, 0);
    assert_eq!(imported.last_time_played, 0);
    assert_eq!(imported.icon, format!("import-{uuid}"));
    assert_eq!(fs::read(icons_dir.join(format!("{}.png", imported.icon)))?, custom_png);
    let again = store.import_zip(&named_zip, None, "")?;
    assert_ne!(again.icon, imported.icon);

    // 2. Archive with default iconKey and overrides/icon.png bundles its icon.
    let overrides_zip = write_zip(
        "overrides.zip",
        &[
            ("instance.cfg", b"[General]\niconKey=default\nname=Override Pack\n"),
            ("mmc-pack.json", br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"}]}"#),
            ("overrides/icon.png", &override_png),
        ],
    )?;
    let imported_override = store.import_zip(&overrides_zip, None, "")?;
    assert!(imported_override.icon.starts_with("import-"));
    assert_eq!(
        fs::read(icons_dir.join(format!("{}.png", imported_override.icon)))?,
        override_png
    );

    // 3. Explicit user icon override takes precedence over archive icon.
    let manual_override = store.import_zip_with_options(
        &overrides_zip,
        Some("Manual Override"),
        "",
        Some("creeper"),
        None,
    )?;
    assert_eq!(manual_override.icon, "creeper");

    // 4. Prism export with icons/<lowercase_key>.png and >1024px resolution imports cleanly.
    let mut large_png = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        1200,
        1200,
        image::Rgba([20, 140, 220, 255]),
    ))
    .write_to(&mut std::io::Cursor::new(&mut large_png), image::ImageFormat::Png)?;
    let subdir_zip = write_zip(
        "prism_icons_dir.zip",
        &[
            ("instance.cfg", b"[General]\niconKey=MyPack\nname=Subdir Pack\n"),
            ("mmc-pack.json", br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"}]}"#),
            ("icons/mypack.png", &large_png),
        ],
    )?;
    let subdir_imported = store.import_zip(&subdir_zip, None, "")?;
    let saved_icon = icons_dir.join(format!("{}.png", subdir_imported.icon));
    assert_eq!(fs::read(&saved_icon)?, large_png);
    let saved = image::open(saved_icon)?;
    assert_eq!(saved.width(), 1200);
    assert_eq!(saved.height(), 1200);

    // 5. Generic archive with .minecraft/icon.png uses bundled icon instead of default.
    let dot_mc_zip = write_zip(
        "dot_mc.zip",
        &[
            ("instance.cfg", b"[General]\niconKey=default\nname=Dot MC Pack\n"),
            ("mmc-pack.json", br#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"}]}"#),
            (".minecraft/icon.png", &override_png),
        ],
    )?;
    let dot_mc_imported = store.import_zip(&dot_mc_zip, None, "")?;
    assert!(dot_mc_imported.icon.starts_with("import-"));
    assert_eq!(
        fs::read(icons_dir.join(format!("{}.png", dot_mc_imported.icon)))?,
        override_png
    );
    Ok(())
}

#[test]
fn launch_overrides_uses_calculated_default_only_when_override_window_enabled() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::new(dir.path().to_path_buf())?;
    let instance = store.create("WindowDefault", "", "1.21.1", "grass")?;

    let disabled = instance.launch_overrides()?;
    assert_eq!(disabled.window, None);

    fs::write(instance.path.join("instance.cfg"), "[General]\nname=WindowDefault\nOverrideWindow=true\n")?;
    let enabled = instance.launch_overrides()?;
    let (expected_w, expected_h) = crate::system::display::default_window_size();
    assert_eq!(
        enabled.window,
        Some(GameWindow { width: expected_w, height: expected_h, maximized: false })
    );
    Ok(())
}

#[test]
fn separate_window_and_lifecycle_overrides_survive_unrelated_saves() -> Result<()> {
    use crate::instances::config_overrides::InstanceAllSettings;

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Overrides", "", "1.21.1", "grass")?;
    for window in [false, true] {
        let lifecycle = !window;
        std::fs::write(
            instance.path.join("instance.cfg"),
            format!("[General]\nOverrideWindow={window}\nOverrideMiscellaneous={lifecycle}\nMinecraftWinWidth=1210\nCloseAfterLaunch=true\nQuitAfterGameStop=true\n"),
        )?;
        let mut settings = InstanceAllSettings::read_from_instance(&instance)?;
        assert_eq!(settings.window_split, Some((window, lifecycle)));
        settings.override_console = true;
        settings.write_to_instance(&store, &instance)?;

        let config = read_config(&instance.path)?;
        assert_eq!(config.enabled("OverrideWindow"), window);
        assert_eq!(config.enabled("OverrideMiscellaneous"), lifecycle);
        assert_eq!(config.get("MinecraftWinWidth").as_deref(), Some("1210"));
        assert!(config.enabled("CloseAfterLaunch"));
        assert!(config.enabled("QuitAfterGameStop"));
        let launch = instance.launch_overrides()?;
        assert_eq!(launch.window.map(|size| size.width), window.then_some(1210));
        assert_eq!(launch.close_after_launch, lifecycle.then_some(true));
        assert_eq!(launch.quit_after_game_stop, lifecycle.then_some(true));
    }
    Ok(())
}

#[test]
fn instance_settings_save_only_the_fields_edited_after_loading() -> Result<()> {
    use crate::instances::config_overrides::InstanceAllSettings;

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Concurrent overrides", "", "1.21.1", "grass")?;
    for (key, value) in [
        ("OverrideMemory", "true"), ("MaxMemoryAlloc", "4096"),
        ("OverrideJavaLocation", "true"), ("JavaPath", "auto-original"), ("AutomaticJava", "true"),
        ("LogPrePostOutput", "true"),
    ] {
        write_config_value(&instance.path, key, value)?;
    }
    let baseline = InstanceAllSettings::read_from_instance(&instance)?;
    write_config_value(&instance.path, "MaxMemoryAlloc", "8192")?;
    write_config_value(&instance.path, "JavaPath", "auto-selected-during-edit")?;
    let mut draft = baseline.clone();
    draft.override_console = true;
    draft.show_console = true;
    draft.write_changes_to_instance(&baseline, &store, &instance)?;
    let config = read_config(&instance.path)?;
    assert!(config.enabled("ShowConsole") && config.enabled("LogPrePostOutput"));
    assert!(config.enabled("AutomaticJava"));
    assert_eq!(config.get("JavaPath").as_deref(), Some("auto-selected-during-edit"));
    assert_eq!(instance.launch_overrides()?.max_mb, Some(8192));

    let baseline = draft.clone();
    draft.java.java_path = Some("manual-selection".into());
    draft.write_changes_to_instance(&baseline, &store, &instance)?;
    let config = read_config(&instance.path)?;
    assert!(!config.enabled("AutomaticJava"));
    assert_eq!(config.get("JavaPath").as_deref(), Some("manual-selection"));
    assert_eq!(instance.launch_overrides()?.max_mb, Some(8192));
    Ok(())
}

#[test]
fn copy_with_options_with_progress_reports_progress_and_aborts_without_staging_leak() -> Result<()> {
    use crate::system::progress::TaskProgress;
    use std::sync::{Arc, Mutex, atomic::Ordering};

    let dir = tempfile::tempdir()?;
    let store = Store::new(dir.path().to_owned())?;
    let source = store.create("Source Pack", "Orig", "1.21.1", "grass")?;
    let game = source.game_dir();
    fs::create_dir_all(game.join("saves/world"))?;
    fs::create_dir_all(game.join("mods"))?;
    fs::write(game.join("options.txt"), b"fov:90")?;
    fs::write(game.join("saves/world/region.mca"), vec![b'r'; 80 * 1024])?;
    fs::write(game.join("mods/skipped.jar"), b"skip-me")?;

    let seen = Arc::new(Mutex::new(Vec::<(String, String, u64, Option<u64>)>::new()));
    let seen_wake = Arc::clone(&seen);
    let prog_cell = Arc::new(Mutex::new(None::<Arc<TaskProgress>>));
    let prog_wake = Arc::clone(&prog_cell);
    let progress = TaskProgress::with_wake(Arc::new(move || {
        let p = prog_wake.lock().unwrap().clone();
        if let Some(p) = p {
            let s = p.snapshot();
            seen_wake
                .lock()
                .unwrap()
                .push((s.status, s.details, s.current, s.total));
        }
    }));
    *prog_cell.lock().unwrap() = Some(Arc::clone(&progress));

    let cancel = progress.cancelled_arc();
    let copied = store.copy_with_options_with_progress(
        &source,
        "Copied Pack",
        InstanceCopyOptions {
            mode: InstanceCopyMode::Copy,
            group: "Copies",
            icon: "diamond",
            keep_playtime: true,
            copy_game_options: true,
            copy_saves: true,
            copy_resource_packs: true,
            copy_shader_packs: true,
            copy_servers: true,
            copy_mods: false,
            copy_screenshots: true,
        },
        Some(&progress),
        &cancel,
    )?;
    assert_eq!(copied.name, "Copied Pack");
    assert_eq!(copied.group, "Copies");
    assert!(!copied.game_dir().join("mods/skipped.jar").exists());
    assert!(copied.game_dir().join("saves/world/region.mca").is_file());

    let events = seen.lock().unwrap().clone();
    assert!(
        events
            .iter()
            .any(|(s, _, _, _)| s == "Copying instance Source Pack")
    );
    let snap = progress.snapshot();
    let total = snap.total.expect("total copied files");
    assert!(total >= 4);
    assert_eq!(snap.current, total);
    assert_eq!(snap.details, format!("{total} out of {total} complete"));
    assert!(events.iter().any(|(_, d, _, _)| d == &format!("0 out of {total} complete")));

    // Aborting mid-copy drops TempDir staging without publishing a partial instance.
    let abort_cell = Arc::new(Mutex::new(None::<Arc<TaskProgress>>));
    let abort_wake = Arc::clone(&abort_cell);
    let abort_progress = TaskProgress::with_wake(Arc::new(move || {
        let p = abort_wake.lock().unwrap().clone();
        if let Some(p) = p
            && !p.is_cancelled()
            && p.snapshot().current >= 1
        {
            p.abort();
        }
    }));
    *abort_cell.lock().unwrap() = Some(Arc::clone(&abort_progress));
    let abort_cancel = abort_progress.cancelled_arc();
    let err = store
        .copy_with_options_with_progress(
            &source,
            "Aborted Copy",
            InstanceCopyOptions {
            mode: InstanceCopyMode::Copy,
                group: "Copies",
                icon: "diamond",
                keep_playtime: true,
                copy_game_options: true,
                copy_saves: true,
                copy_resource_packs: true,
                copy_shader_packs: true,
                copy_servers: true,
                copy_mods: false,
                copy_screenshots: true,
            },
            Some(&abort_progress),
            &abort_cancel,
        )
        .unwrap_err();
    assert!(err.to_string().to_lowercase().contains("cancel"));
    assert!(abort_cancel.load(Ordering::Relaxed));
    assert_eq!(store.list()?.len(), 2);
    for entry in fs::read_dir(store.instances_dir())? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        assert!(!name.starts_with(".prism-rust-stage-"), "leftover stage dir {name}");
    }
    Ok(())
}
