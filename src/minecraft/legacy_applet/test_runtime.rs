use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde_json::json;
use sha1::{Digest, Sha1};

use crate::instances::Instance;
use crate::java_detector::JavaRuntime;
use crate::minecraft::launch::{
    GameProcessState, LaunchRequest, launch, launch_with_game_state,
    launch_with_java_discovery, select_launch_java,
};
use crate::minecraft::{LaunchSettings, LaunchTarget};

fn seed_cache(root: &Path, client: &[u8]) -> Result<()> {
    let versions = root.join("versions/1.5.2");
    let indexes = root.join("assets/indexes");
    fs::create_dir_all(&versions)?;
    fs::create_dir_all(&indexes)?;
    let asset_index = br#"{"objects":{}}"#;
    fs::write(versions.join("1.5.2.jar"), client)?;
    fs::write(indexes.join("fixture.json"), asset_index)?;
    let cached_artifact = |bytes: &[u8]| {
        json!({
            "url": "https://piston-meta.mojang.com/synthetic-applet-fixture.json",
            "sha1": format!("{:x}", Sha1::digest(bytes)),
            "size": bytes.len()
        })
    };
    let mut index = cached_artifact(asset_index);
    index["id"] = json!("fixture");
    let version = serde_json::to_vec(&json!({
        "id": "1.5.2", "type": "release", "mainClass": "net.minecraft.launchwrapper.Launch",
        "javaVersion": { "majorVersion": 8, "component": "jre-legacy" },
        "minecraftArguments": "${auth_player_name} ${auth_session} --gameDir ${game_directory}",
        "assetIndex": index,
        "downloads": { "client": cached_artifact(client) }
    }))?;
    fs::write(versions.join("1.5.2.json"), &version)?;
    let mut entry = cached_artifact(&version);
    entry["id"] = json!("1.5.2");
    entry["type"] = json!("release");
    fs::write(
        root.join("versions/version_manifest_v2.json"),
        serde_json::to_vec(&json!({
            "versions": [entry]
        }))?,
    )?;
    Ok(())
}

#[test]
#[ignore = "requires a built Rust launcher and an installed matching-architecture JVM"]
fn launches_a_noapplet_profile_with_its_alternate_main_class() -> Result<()> {
    let _catalog = crate::build_config::EnvVarGuard::set(
        "PRISM_MOJANG_MANIFEST_URL", "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json?fixture=legacy-main",
    );
    let java = std::env::var("PRISM_TEST_LEGACY_JAVA")?;
    ensure!(std::env::var_os("PRISM_TEST_LEGACY_APPLET_HOST").is_some(), "Set the path to the built Rust launcher");
    let root = tempfile::tempdir()?;
    let store = crate::instances::Store::new(root.path().to_owned())?;
    let instance = store.create("Legacy direct main fixture", "", "1.5.2", "grass")?;
    let mut jar = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    jar.start_file("fixture/LegacyMain.class", zip::write::SimpleFileOptions::default())?;
    jar.write_all(&super::bridge::test_main_class("fixture/LegacyMain"))?;
    seed_cache(root.path(), jar.finish()?.get_ref())?;
    fs::write(instance.path.join("mmc-pack.json"), serde_json::to_vec(&json!({
        "components": [
            {"uid":"net.minecraft","version":"1.5.2"},
            {"uid":"org.lwjgl","disabled":true}
        ]
    }))?)?;
    let patches = instance.path.join("patches");
    fs::create_dir_all(&patches)?;
    let mut settings = LaunchSettings {
        java, min_mb: 128, max_mb: 512, cache_only: true, ignore_java_compatibility: true,
        ..Default::default()
    };
    for (traits, online_fixes, profiled) in [
        (vec!["legacyLaunch", "noapplet"], false, false),
        (vec!["legacyServices"], true, false),
        (vec![], false, true),
        (vec!["legacyServices"], true, true),
    ] {
        fs::write(patches.join("net.minecraft.json"), serde_json::to_vec(&json!({
            "uid":"net.minecraft", "version":"1.5.2", "+traits":traits,
            "mainClass":"fixture.LegacyMain", "minecraftArguments":"${profile_name}",
        }))?)?;
        settings.online_fixes = online_fixes;
        settings.cache_only = !online_fixes;
        settings.profiler = profiled.then_some(crate::minecraft::profiler::Profiler::Generic);
        let output = std::cell::RefCell::new(Vec::new());
        let prompted = std::cell::Cell::new(false);
        launch_with_game_state(
            root.path(), &instance, &settings, &crate::auth::offline_session("LocalFixturePlayer"),
            &AtomicBool::new(false), |line| output.borrow_mut().push(line),
            |state| {
                if let GameProcessState::ProfilerReady(prompt) = state {
                    assert!(!output.borrow().iter().any(|line| line == "Legacy direct main fixture"));
                    prompted.set(true);
                    prompt.resolve(true);
                }
            },
        )?;
        assert_eq!(prompted.get(), profiled);
        let output = output.borrow();
        assert!(output.iter().any(|line| line == "Legacy direct main fixture"));
        assert!(!output.iter().any(|line| line.contains("Could not enable legacy Online Fixes")), "{output:?}");
    }
    Ok(())
}

#[test]
#[ignore = "requires a built Rust launcher, graphical Windows Java 8 and optionally a managed Java download"]
fn launches_a_custom_legacy_applet_class() -> Result<()> {
    let _catalog = crate::build_config::EnvVarGuard::set(
        "PRISM_MOJANG_MANIFEST_URL",
        "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json?fixture=custom-applet",
    );
    ensure!(
        std::env::var_os("PRISM_TEST_LEGACY_APPLET_HOST").is_some(),
        "Set the path to the built Rust launcher"
    );
    let root = tempfile::tempdir()?;
    let store = crate::instances::Store::new(root.path().to_owned())?;
    let instance = store.create("Custom legacy applet fixture", "", "1.5.2", "grass")?;
    let mut jar = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    jar.start_file(
        "fixture/LegacyMain.class",
        zip::write::SimpleFileOptions::default(),
    )?;
    jar.write_all(&super::bridge::test_main_class("fixture/LegacyMain"))?;
    jar.start_file(
        "fixture/CustomApplet.class",
        zip::write::SimpleFileOptions::default(),
    )?;
    jar.write_all(&super::bridge::test_applet_class("fixture/CustomApplet"))?;
    seed_cache(root.path(), jar.finish()?.get_ref())?;
    fs::write(
        instance.path.join("mmc-pack.json"),
        serde_json::to_vec(&json!({
            "components": [
                {"uid":"net.minecraft","version":"1.5.2"},
                {"uid":"org.lwjgl","disabled":true}
            ]
        }))?,
    )?;
    let patches = instance.path.join("patches");
    fs::create_dir_all(&patches)?;
    fs::write(
        patches.join("net.minecraft.json"),
        serde_json::to_vec(&json!({
            "uid":"net.minecraft", "version":"1.5.2",
            "appletClass":"fixture.CustomApplet", "mainClass":"fixture.LegacyMain",
            "+traits":["legacyLaunch"], "minecraftArguments":"${profile_name}"
        }))?,
    )?;
    let java = std::env::var("PRISM_TEST_LEGACY_APPLET_JAVA8").ok();
    let mut settings = LaunchSettings {
        java: java.clone().unwrap_or_else(|| {
            root.path()
                .join("Missing Java")
                .to_string_lossy()
                .into_owned()
        }),
        java_search_root: Some(root.path().join("Managed Java")),
        autodownload_java: java.is_none(),
        min_mb: 128,
        max_mb: 512,
        demo: true,
        window_size: Some((480, 270)),
        ..Default::default()
    };
    for profiled in [false, true] {
        settings.profiler = profiled.then_some(crate::minecraft::profiler::Profiler::Generic);
        let initialized = std::cell::Cell::new(false);
        let prompted = std::cell::Cell::new(false);
        let cancelled = AtomicBool::new(false);
        let (finished, monitor) = mpsc::channel();
        thread::scope(|scope| {
            let watch = &cancelled;
            scope.spawn(move || {
                if monitor.recv_timeout(Duration::from_secs(150)).is_err() {
                    watch.store(true, Ordering::Relaxed);
                }
            });
            let result = launch_with_game_state(
                root.path(),
                &instance,
                &settings,
                &crate::auth::demo_session("Fixture"),
                &cancelled,
                |line| {
                    if line == "Custom legacy applet initialized" {
                        initialized.set(true);
                    }
                },
                |state| {
                    if let GameProcessState::ProfilerReady(prompt) = state {
                        assert!(!initialized.get(), "The applet initialized before approval");
                        prompted.set(true);
                        prompt.resolve(true);
                    }
                },
            );
            let _ = finished.send(());
            result
        })?;
        assert_eq!(prompted.get(), profiled);
        assert!(initialized.get());
        let log = fs::read_to_string(instance.path.join("prism-rust-launch.log"))?;
        assert!(!log.contains("Legacy applet failed"), "{log}");
    }
    Ok(())
}

#[test]
#[ignore = "requires a built Rust launcher, the recorded synthetic client, graphical Java 8 and public library downloads"]
fn launches_the_legacy_applet_with_vanilla_and_fml_preparation() -> Result<()> {
    let _catalog = crate::build_config::EnvVarGuard::set(
        "PRISM_MOJANG_MANIFEST_URL", "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json?fixture=legacy-applet",
    );
    let executable = std::env::var_os("PRISM_TEST_LEGACY_APPLET_HOST")
        .context("Set PRISM_TEST_LEGACY_APPLET_HOST to the built Prism Launcher executable")?;
    ensure!(Path::new(&executable).is_absolute() && Path::new(&executable).is_file(), "Provide an absolute path to the built Prism Launcher executable");
    let java = std::env::var("PRISM_TEST_LEGACY_APPLET_JAVA8")?;
    let client = fs::read(
        std::env::var_os("PRISM_TEST_LEGACY_APPLET_CLIENT")
            .context("Set PRISM_TEST_LEGACY_APPLET_CLIENT to the synthetic parity fixture JAR")?,
    )?;
    ensure!(
        format!("{:x}", sha2::Sha256::digest(&client))
            == "2516c077ee27bcd2d3fe13a10a454c115a5690cd52b699c4b3f33707507d9ddb",
        "Use the recorded synthetic client JAR for this test"
    );
    let workspace = tempfile::Builder::new()
        .prefix("applet fixture ")
        .tempdir()?;
    let root = workspace.path();
    seed_cache(root, &client)?;
    let test_automatic = cfg!(all(windows, target_arch = "x86_64"))
        && std::env::var_os("PRISM_TEST_AUTOMATIC_MANAGED_JAVA").is_some();

    for (id, forge) in [("Vanilla", false), ("Forge", true)] {
        let instance = Instance {
            id: id.into(),
            name: "Legacy Applet Fixture".into(),
            group: String::new(),
            version: "1.5.2".into(),
            icon: String::new(),
            path: root.join(id),
            total_time_played: 0,
            last_time_played: 0,
            last_launch_time: 0,
            instance_roots: Default::default(),
        };
        fs::create_dir(&instance.path)?;
        let mut components = vec![json!({"uid": "net.minecraft", "version": "1.5.2"})];
        if forge {
            components.push(json!({"uid": "net.minecraftforge", "version": "7.8.1.738"}));
            // The real Forge archive replaces the two fixture classes. Apply
            // the fixture again as a later local overlay to test the full merge.
            let uid = "custom.jarmod.fixture";
            components.push(json!({"uid": uid}));
            let patches = instance.path.join("patches");
            let mods = instance.path.join("jarmods");
            fs::create_dir(&patches)?;
            fs::create_dir(&mods)?;
            fs::write(mods.join("fixture.jar"), &client)?;
            fs::write(
                patches.join(format!("{uid}.json")),
                serde_json::to_vec(&json!({
                    "uid": uid, "jarMods": [{"MMC-filename": "fixture.jar", "MMC-hint": "local"}]
                }))?,
            )?;
        }
        fs::write(
            instance.path.join("mmc-pack.json"),
            serde_json::to_vec(&json!({"components": components}))?,
        )?;
        let mut settings = LaunchSettings {
            java: java.clone(),
            min_mb: 128,
            max_mb: 512,
            jvm_args: String::new(),
            ignore_java_compatibility: false,
            java_search_root: None,
            autodownload_java: false,
            target: Some(LaunchTarget::Server("[::1]:25566".into())),
            commands: Default::default(),
            environment: Default::default(),
            demo: false,
            window_size: Some((480, 270)),
            window_maximized: false,
            ..Default::default()
        };
        let session = crate::auth::demo_session("Fixture");
        let cancelled = AtomicBool::new(false);
        if !forge {
            let missing = root.join("Missing Java");
            let selected = select_launch_java(
                &missing,
                8,
                &settings,
                &cancelled,
                &|_| {},
                |_, _| {
                    panic!("manual Java must not start discovery");
                },
                |_, _| panic!("manual Java must not install"),
            );
            assert!(selected.is_err());

            settings.java_search_root = Some(root.join("Managed Java"));
            settings.autodownload_java = true;
            let selected = select_launch_java(
                &missing,
                8,
                &settings,
                &cancelled,
                &|_| {},
                |managed, _| {
                    assert_eq!(managed, root.join("Managed Java"));
                    let runtime = |path: PathBuf, major_version: u32| JavaRuntime {
                        path,
                        version: major_version.to_string(),
                        major_version,
                        arch: "amd64".into(),
                        vendor: "Fixture".into(),
                    };
                    vec![
                        runtime(missing.clone(), 27),
                        runtime(java.clone().into(), 8),
                    ]
                },
                |_, _| panic!("an installed compatible Java must be reused"),
            )?;
            assert_eq!(selected.executable, Path::new(&java));
            assert_eq!(selected.major_version, 8);
            let downloaded = select_launch_java(
                &missing,
                8,
                &settings,
                &cancelled,
                &|_| {},
                |_, _| Vec::new(),
                |managed, _| {
                    assert_eq!(managed, root.join("Managed Java"));
                    Ok(Some(crate::java_detector::query_java_runtime(Path::new(
                        &java,
                    ))?))
                },
            )?;
            assert_eq!(downloaded.executable, Path::new(&java));
            settings.java_search_root = None;
        }
        let install_for_launch = test_automatic && !forge;
        let managed_root = root.join("Managed Java");
        if install_for_launch {
            settings.java = root.join("Missing Java").to_string_lossy().into_owned();
            settings.java_search_root = Some(managed_root.clone());
        }
        let (finished, monitor) = mpsc::channel();
        struct FinishGuard<'a>(&'a mpsc::Sender<()>);
        impl Drop for FinishGuard<'_> {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }
        let result = thread::scope(|scope| {
            let watch = &cancelled;
            scope.spawn(move || {
                let timeout = if install_for_launch { 150 } else { 45 };
                if monitor.recv_timeout(Duration::from_secs(timeout)).is_err() {
                    watch.store(true, Ordering::Relaxed);
                }
            });
            let _finish_guard = FinishGuard(&finished);
            if install_for_launch {
                let began_installation = AtomicBool::new(false);
                let result = launch_with_java_discovery(
                    LaunchRequest {
                        root,
                        instance: &instance,
                        settings: &settings,
                        session: &session,
                        checks: super::super::launch::LaunchChecks {
                            claim: &|_| Ok(()),
                            memory: &|| Ok(None),
                        },
                        progress: None,
                    },
                    &cancelled,
                    |line| {
                        if line == "Reading managed Java 8 metadata…" {
                            began_installation.store(true, Ordering::Relaxed);
                        }
                    },
                    |_| {},
                    |managed, _| {
                        assert_eq!(managed, managed_root);
                        Vec::new()
                    },
                );
                if result.is_ok() {
                    assert!(began_installation.load(Ordering::Relaxed));
                    assert!(managed_root.join("jre-legacy/bin/javaw.exe").is_file());
                    eprintln!(
                        "Automatic installation published Mojang Java 8 before the synthetic applet started."
                    );
                }
                result
            } else {
                launch(root, &instance, &settings, &session, &cancelled, |_| {})
            }
        });
        let log = fs::read_to_string(instance.path.join("prism-rust-launch.log"))?;
        result.with_context(|| {
            format!(
                "{id} applet launch failed: {}",
                log.replace(&*root.to_string_lossy(), "<fixture>")
            )
        })?;
        for expected in [
            "fixture parent=net.minecraft.Launcher",
            "fixture applet_size=480x270",
            "fixture title=Legacy Applet Fixture",
            "fixture server=::1",
            "fixture port=25566",
            "fixture username=Fixture",
            "fixture sessionid=-",
            "fixture lifecycle=destroy;active=false",
        ] {
            assert!(
                log.lines().any(|line| line == expected),
                "{id}: missing {expected}"
            );
        }
        if forge {
            assert_eq!(fs::read_dir(instance.game_dir().join("lib"))?.count(), 6);
        }
    }
    Ok(())
}
