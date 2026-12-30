use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
#[cfg(unix)]
use std::thread;
use std::time::Duration;
#[cfg(any(unix, windows))]
use std::time::Instant;

use anyhow::{Result, bail, ensure};
use sha1::{Digest, Sha1};
use tempfile::{NamedTempFile, TempDir};
use zip::ZipArchive;

use crate::instances::Instance;

use super::assets_libs::{
    allowed, checksum_sidecar, copy_hash, download_client, has_size, install_asset_object,
    install_libraries, read_json_file, relative, select_libraries,
};
use super::custom_commands::LaunchCommands;
use super::launch::{
    DISCORD_DETECTION_ARG, GameProcessState, JavaSelection, append_target_arguments,
    discord_detection_jvm_arg,
    expand_values, graphical_java_executable, java_compatibility_warning,
    java_executable_with_path, launch, read_game_output, resolve_launch_target, run_game,
    select_launch_java_with, server_address,
};
use super::DEFAULT_JAVA_EXECUTABLE;
use super::loaders::{
    direct_loader_infos_from_entries, enrich_loader_versions_with_meta, fetch_manifest,
    filter_forge_versions, launch_manifest, liteloader_infos_from_manifest, loader_version_details,
    neoforge_version_matches, parse_maven_metadata_versions, read_loader_profile,
    sort_loader_version_entries, version_details,
};
use super::models::{
    Arguments, AssetObject, Components, LaunchSettings, LaunchTarget, LiteLoaderManifest,
    LoaderVersion, LoaderVersionEntry, LoaderVersionInfo, MavenCoordinate, MinecraftLoader, Platform,
    ResolvedLaunchTarget, Rule, Session,
};
use super::{DEFAULT_MINECRAFT_PORT, MANIFEST_FRESHNESS, MAX_LOG_LINE};

#[test]
#[ignore = "compiles and runs a disposable Rust recorder in place of Java"]
fn offline_launch_passes_exact_classpath_and_quick_play_argv() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = crate::instances::Store::new(root.path().join("profile"))?;
    let game_version = "parity-fixture";
    let instance = store.create("Launch Fixture", "", game_version, "grass")?;
    let legacy_game_dir = instance.path.join(".minecraft");
    fs::rename(instance.game_dir(), &legacy_game_dir)?;
    assert_eq!(instance.checked_game_dir()?, legacy_game_dir);
    let version_dir = store.root.join("versions").join(game_version);
    let indexes = store.root.join("assets/indexes");
    fs::create_dir_all(&version_dir)?;
    fs::create_dir_all(&indexes)?;

    let asset_data = b"Locally cached Minecraft asset";
    let asset_hash = format!("{:x}", Sha1::digest(asset_data));
    let asset_index = serde_json::to_vec(&serde_json::json!({
        "objects": {"fixture/sound": {"hash": asset_hash, "size": asset_data.len()}}
    }))?;
    let asset_path = store.root.join("assets/objects").join(&asset_hash[..2]).join(&asset_hash);
    fs::create_dir_all(asset_path.parent().unwrap())?;
    fs::write(&asset_path, asset_data)?;
    let client = b"Disposable client fixture";
    fs::write(indexes.join("fixture-assets.json"), &asset_index)?;
    let client_path = version_dir.join(format!("{game_version}.jar"));
    fs::write(&client_path, client)?;
    let artifact = |content: &[u8], name: &str| {
        serde_json::json!({
            "url":format!("https://piston-data.mojang.com/{name}"),
            "sha1":format!("{:x}", Sha1::digest(content)),
            "size":content.len()
        })
    };
    let coordinates = [
        "org.prismfixture:first:1",
        "org.prismfixture:shared:1",
        "org.prismfixture:last:1",
        "org.prismfixture:shared:2",
        "org.prismfixture:tail:1",
    ];
    let mut vanilla = Vec::new();
    let mut overlay = Vec::new();
    let mut fixture_paths = Vec::new();
    for (index, coordinate) in coordinates.iter().enumerate() {
        let maven = MavenCoordinate::parse(coordinate)?;
        let filename = maven.file_name();
        let relative = maven
            .directory_parts()
            .chain([filename.as_str()])
            .collect::<Vec<_>>()
            .join("/");
        let path = store.root.join("libraries").join(&relative);
        if index != 1 {
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(&path, coordinate)?;
        }
        fixture_paths.push(path);
        let mut download = artifact(coordinate.as_bytes(), &filename);
        if index < 3 {
            download["path"] = relative.into();
            vanilla.push(serde_json::json!({
                "name": coordinate, "downloads": { "artifact": download }
            }));
        } else {
            download["name"] = (*coordinate).into();
            download["url"] = "https://maven.fabricmc.net/".into();
            overlay.push(download);
        }
    }
    let fabric_version = "0.16.10";
    let profile = store
        .root
        .join("loader-profiles")
        .join(MinecraftLoader::Fabric.uid())
        .join(game_version)
        .join(format!("{fabric_version}.json"));
    fs::create_dir_all(profile.parent().unwrap())?;
    fs::write(
        &profile,
        serde_json::to_vec(&serde_json::json!({
            "inheritsFrom":game_version, "mainClass":"fixture.Minecraft", "libraries":overlay
        }))?,
    )?;
    store.install_loader_component_allowing_conflicts(
        &instance,
        MinecraftLoader::Fabric.uid(),
        fabric_version,
    )?;
    let mut index_download = artifact(&asset_index, "fixture-index.json");
    index_download["id"] = "fixture-assets".into();
    let mut native_zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    native_zip.start_file("fixture-native.bin", zip::write::SimpleFileOptions::default())?;
    native_zip.write_all(b"A local native archive fixture")?;
    let native_zip = native_zip.finish()?.into_inner();
    let native_path = "org/prismfixture/native/1/native-1.jar";
    let native_cache = store.root.join("libraries").join(native_path);
    fs::create_dir_all(native_cache.parent().unwrap())?;
    fs::write(&native_cache, &native_zip)?;
    let mut native = artifact(&native_zip, "native-1.jar");
    native["path"] = native_path.into();
    vanilla.push(serde_json::json!({
        "name": "org.prismfixture:native:1",
        "natives": {
            "windows": "fixture", "linux": "fixture", "osx": "fixture",
            "freebsd": "fixture", "openbsd": "fixture"
        },
        "downloads": {"classifiers": {"fixture": native}}
    }));
    let metadata = serde_json::to_vec(&serde_json::json!({
        "id": game_version,
        "type":"release",
        "mainClass":"fixture.Minecraft",
        "javaVersion":{"majorVersion":21},
        "assetIndex":index_download,
        "downloads":{"client":artifact(client, "fixture-client.jar")},
        "libraries":vanilla,
        "arguments":{
            "jvm":["-cp", "${classpath}"],
            "game":[
                "--username", "${auth_player_name}", "--accessToken", "${auth_access_token}",
                {"rules":[{"action":"allow","features":{"is_demo_user":true}}], "value":["--demo", "--fixture-demo"]},
                {"rules":[{"action":"allow","features":{"is_quick_play_singleplayer":true}}], "value":["--quickPlaySingleplayer","${quickPlaySingleplayer}"]},
                {"rules":[{"action":"allow","features":{"is_quick_play_multiplayer":true}}], "value":["--quickPlayMultiplayer","${quickPlayMultiplayer}"]}
            ]
        }
    }))?;
    fs::write(version_dir.join(format!("{game_version}.json")), &metadata)?;
    fs::write(
        store.root.join("versions/version_manifest_v2.json"),
        serde_json::to_vec(&serde_json::json!({"versions":[{
            "id":game_version, "type":"release",
            "url":"https://piston-meta.mojang.com/fixture-version.json",
            "sha1":format!("{:x}", Sha1::digest(&metadata))
        }]}))?,
    )?;

    let source = root.path().join("recorder.rs");
    fs::write(
        &source,
        r#"
use std::io::{Read, Write};
fn phase(name: &str) -> std::io::Result<()> {
    writeln!(std::fs::OpenOptions::new().create(true).append(true).open("fixture.phases")?, "{name}")
}

fn main() -> std::io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "-XshowSettings:properties") {
        eprintln!("java.version = 21.0.1\njava.vendor = Prism fixture\nos.arch = x86_64");
        return Ok(());
    }
    if args.first().is_some_and(|arg| arg == "--phase") {
        let label = &args[1];
        if label == "wrapper" {
            phase(label)?;
            if std::path::Path::new(&args[3]).canonicalize()? != std::env::current_exe()?.canonicalize()? {
                return Err(std::io::Error::other("wrapper must forward to fixture"));
            }
            if args[2] != "fixture value with spaces" || std::env::var("INST_NAME").as_deref() != Ok("Launch Fixture") {
                return Err(std::io::Error::other("wrapper argument or environment mismatch"));
            }
            let status = std::process::Command::new(&args[3]).args(&args[4..]).status()?;
            phase("wrapper-exit")?;
            std::process::exit(status.code().unwrap_or(1));
        }
        if args[2] != "fixture value with spaces" || std::env::var("INST_NAME").as_deref() != Ok("Launch Fixture") {
            return Err(std::io::Error::other("hook argument or environment mismatch"));
        }
        phase(label)?;
        if label == "pre-fail" {
            std::process::exit(19);
        }
        return Ok(());
    }
    phase("java")?;
    if let Some(address) = args.iter().find_map(|arg| {
        arg.strip_prefix("-Dminecraft.api.discovery.host=http://")
            .and_then(|url| url.strip_suffix("/discovery"))
    }) {
        let mut socket = std::net::TcpStream::connect(address)?;
        socket.set_read_timeout(Some(std::time::Duration::from_secs(2)))?;
        write!(socket, "GET /discovery HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")?;
        let mut reply = String::new();
        socket.read_to_string(&mut reply)?;
        if !reply.starts_with("HTTP/1.1 200 ") || !reply.contains(&format!("http://{address}/publickeys")) {
            return Err(std::io::Error::other("skin discovery response did not map to the local service"));
        }
        std::fs::write("fixture.skin-address", address)?;
    }
    if std::env::var_os("PRISM_FIXTURE_GAME_FAILURE").is_some() {
        std::process::exit(17);
    }
    if std::env::var_os("PRISM_FIXTURE_RECORD_PATCHED_JAR").is_some() {
        let classpath = args.windows(2).find(|pair| pair[0] == "-cp")
            .ok_or_else(|| std::io::Error::other("Missing classpath"))?;
        let patched = std::env::split_paths(&classpath[1]).last()
            .ok_or_else(|| std::io::Error::other("Missing Minecraft jar"))?;
        std::fs::copy(patched, "fixture.patched.jar")?;
    }
    let mut output = std::fs::File::create("fixture.argv")?;
    for arg in args {
        output.write_all(arg.as_bytes())?;
        output.write_all(&[0])?;
    }
    println!("<log4j:Event logger=\"fixture\" timestamp=\"3661000\" level=\"WARN\" thread=\"main\">");
    eprintln!("plain stderr");
    println!("<log4j:Message><![CDATA[decoded & intact]]></log4j:Message>");
    println!("</log4j:Event>");
    Ok(())
}
"#,
    )?;
    let java = root
        .path()
        .join(format!("java-recorder{}", std::env::consts::EXE_SUFFIX));
    let compiler = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let status = Command::new(compiler)
        .arg(&source)
        .arg("-o")
        .arg(&java)
        .status()?;
    ensure!(
        status.success(),
        "Could not compile the local Java recorder"
    );
    let mut settings = LaunchSettings {
        java: java.to_string_lossy().into_owned(),
        min_mb: 512,
        max_mb: 2048,
        jvm_args: "-Dfixture=yes -Dfixture.password=secret-fixture-value".into(),
        ignore_java_compatibility: false,
        java_search_root: None,
        autodownload_java: false,
        target: None,
        commands: LaunchCommands {
            pre_load: format!(
                "\"{}\" --phase pre-load ${{PRISM_FIXTURE_ARG}}",
                java.display()
            ),
            pre_launch: format!(
                "\"{}\" --phase pre-launch ${{PRISM_FIXTURE_ARG}}",
                java.display()
            ),
            wrapper: format!(
                "\"{}\" --phase wrapper ${{PRISM_FIXTURE_ARG}}",
                java.display()
            ),
            post_exit: format!(
                "\"{}\" --phase post-exit ${{PRISM_FIXTURE_ARG}}",
                java.display()
            ),
        },
        environment: BTreeMap::from([(
            "PRISM_FIXTURE_ARG".into(),
            "fixture value with spaces".into(),
        )]),
        demo: false,
        window_size: Some((864, 486)),
        window_maximized: false,
        window_icon: Some(image::RgbaImage::from_pixel(16, 16, image::Rgba([55, 89, 21, 255]))),
        ..Default::default()
    };
    let session = Session {
        username: "Fixture".into(),
        uuid: "123456781234423482341234567890ab".into(),
        skin: None,
        ..Default::default()
    };
    let expected = [0, 3, 2, 4]
        .into_iter()
        .map(|index| {
            fixture_paths[index]
                .canonicalize()
                .map(crate::instances::components::strip_windows_verbatim)
        })
        .chain([client_path
            .canonicalize()
            .map(crate::instances::components::strip_windows_verbatim)])
        .collect::<io::Result<Vec<_>>>()?;
    let classpath = std::env::join_paths(expected)?;
    let phases = instance.game_dir().join("fixture.phases");
    let mods = instance.game_dir().join("mods");
    fs::create_dir_all(&mods)?;
    fs::write(mods.join("enabled.jar"), b"fixture")?;
    fs::write(mods.join("disabled.jar.disabled"), b"fixture")?;
    for (folder, file) in [("coremods", "core.jar"), ("nilmods", "nil.nilmod")] {
        let folder = instance.game_dir().join(folder);
        fs::create_dir_all(&folder)?;
        fs::write(folder.join(file), b"fixture")?;
    }
    let live_output = std::cell::RefCell::new(Vec::new());
    let run = |settings: &LaunchSettings| {
        live_output.borrow_mut().clear();
        launch(
            &store.root,
            &instance,
            settings,
            &session,
            &AtomicBool::new(false),
            |line| live_output.borrow_mut().push(line),
        )
    };
    for (target, flag, value) in [
        (
            LaunchTarget::World("A world with spaces".into()),
            "--quickPlaySingleplayer",
            "A world with spaces",
        ),
        (
            LaunchTarget::Server("example.invalid:25566".into()),
            "--quickPlayMultiplayer",
            "example.invalid:25566",
        ),
    ] {
        fs::write(&phases, [])?;
        settings.target = Some(target);
        settings.demo = flag == "--quickPlaySingleplayer";
        run(&settings)?;
        assert_eq!(
            fs::read_to_string(&phases)?,
            "pre-load\npre-launch\nwrapper\njava\nwrapper-exit\npost-exit\n"
        );
        let invocation = fs::read(instance.game_dir().join("fixture.argv"))?;
        let actual: Vec<_> = std::str::from_utf8(&invocation)?
            .split_terminator('\0')
            .collect();
        let mut expected = vec![
            "-Dfixture=yes",
            "-Dfixture.password=secret-fixture-value",
            "-cp",
            classpath.to_str().unwrap(),
        ];
        #[cfg(windows)]
        expected.push("-XX:HeapDumpPath=MojangTricksIntelDriversForPerformance_javaw.exe_minecraft.exe.heapdump");
        let mut game_args = vec!["--username", "Fixture", "--accessToken", "0"];
        if settings.demo {
            game_args.extend(["--demo", "--fixture-demo"]);
        }
        game_args.extend(["--width", "864", "--height", "486", flag, value]);
        let version_property = format!("-Dminecraft.launcher.version={}", crate::build_config::APP_VERSION);
        let args_property = format!("-Dorg.prismlauncher.launch.gameargs={}", game_args.join("\u{1f}"));
        #[cfg(target_os = "macos")]
        expected.extend(["-Xdock:icon=icon.png", "-Xdock:name=Prism Launcher (Rust): Launch Fixture"]);
        expected.extend([
            DISCORD_DETECTION_ARG,
            "-Xms512m",
            "-Xmx2048m",
            "-Dminecraft.launcher.brand=PrismLauncher",
            &version_property,
            "-Dorg.prismlauncher.instance.name=Launch Fixture",
            "-Dorg.prismlauncher.instance.icon.id=Launch Fixture",
            "-Dorg.prismlauncher.instance.icon.path=icon.png",
            "-Dorg.prismlauncher.window.title=Prism Launcher (Rust): Launch Fixture",
            "-Dmultimc.instance.title=Launch Fixture",
            "-Dmultimc.instance.icon=Launch Fixture",
            "-Dorg.prismlauncher.window.dimensions=864x486",
            "-Dorg.prismlauncher.launch.mainclass=fixture.Minecraft",
            &args_property,
            "fixture.Minecraft",
        ]);
        expected.extend(game_args);
        assert_eq!(actual, expected);
        assert_eq!(image::open(legacy_game_dir.join("icon.png"))?.into_rgba8(), *settings.window_icon.as_ref().unwrap());
        let log = fs::read_to_string(instance.path.join("prism-rust-launch.log"))?;
        assert!(log.starts_with("Prism Launcher (Rust) version: "));
        let mode = if settings.demo { "demo" } else { "offline" };
        for diagnostic in [
            format!("Launched instance in {mode} mode"),
            "Minecraft folder is:".into(),
            "Java path is:".into(),
            "Java is version 21.0.1, using x86_64 architecture, from Prism fixture".into(),
            "Main class: fixture.Minecraft".into(),
            "Libraries:".into(),
            "Native libraries:".into(),
            "Natives path:".into(),
            "Java Arguments:".into(),
            "Minecraft arguments:".into(),
            "Mods:".into(),
            "  [✔] enabled".into(),
            "  [✘] disabled (disabled)".into(),
            "Core Mods:".into(),
            "  [✔] core".into(),
            "Nilmods:".into(),
            "  [✔] nil".into(),
            "Window size: 864 x 486".into(),
        ] {
            assert!(log.lines().any(|line| line == diagnostic), "Missing from disk: {diagnostic}");
            assert!(live_output.borrow().contains(&diagnostic), "Missing from console: {diagnostic}");
        }
        assert!(log.lines().any(|line| line.strip_prefix("Minecraft process ID: ")
            .is_some_and(|pid| pid.parse::<u32>().is_ok_and(|pid| pid > 0))));
        assert!(!log.contains("--username Fixture"));
        assert!(!log.contains("secret-fixture-value"));
        assert!(log.contains("-Dfixture.password=<redacted>"));
        assert!(log.contains("-Dorg.prismlauncher.launch.gameargs=<redacted>"));
        assert!(!live_output.borrow().iter().any(|line| line.contains("secret-fixture-value")));
        assert!(log.lines().any(|line| line == "plain stderr"));
        assert!(log.contains("fixture-native.bin"));
        assert!(
            log.lines()
                .any(|line| line == "[01:01:01] [main/WARN] [fixture]: decoded & intact")
        );
    }
    // Cancellation at any of these boundaries must skip later stages
    // and remove the native staging and extraction directories.
    settings.demo = false;
    settings.target = None;
    let cancel_stages = [
        ("Running Pre-Load command…", ""),
        ("Reading Minecraft parity-fixture metadata…", "pre-load\n"),
        ("Checking Java…", "pre-load\n"),
        ("Running Pre-Launch command…", "pre-load\n"),
        ("Checking Minecraft client and libraries…", "pre-load\npre-launch\n"),
        ("Scanning mod folders…", "pre-load\npre-launch\n"),
        ("Checking available memory…", "pre-load\npre-launch\n"),
        ("Extracting native libraries…", "pre-load\npre-launch\n"),
        ("Preparing legacy assets…", "pre-load\npre-launch\n"),
        ("Launching Minecraft parity-fixture…", "pre-load\npre-launch\n"),
        ("Running Post-Launch command…", "pre-load\npre-launch\nwrapper\njava\nwrapper-exit\n"),
    ];
    let list_instance_files = || -> Result<Vec<PathBuf>> {
        let mut paths = fs::read_dir(&instance.path)?.map(|entry| entry.map(|e| e.path()))
            .collect::<io::Result<Vec<_>>>()?;
        paths.sort();
        Ok(paths)
    };
    let original_files = list_instance_files()?;
    for (stage, expected_phases) in cancel_stages {
        fs::write(&phases, [])?;
        let progress = crate::system::progress::TaskProgress::noop();
        let error = super::launch_with_progress(
            &store.root,
            &instance,
            &settings,
            &session,
            super::LaunchChecks { claim: &|_| Ok(()), memory: &|| Ok(None) },
            progress.cancelled_flag(),
            |_| {},
            |state| {
                if state == GameProcessState::Preparing(stage.into()) {
                    progress.abort();
                }
            },
            Some(progress.clone()),
        ).unwrap_err();
        assert_eq!(error.to_string(), "Launch was canceled", "{stage}");
        assert_eq!(fs::read_to_string(&phases)?, expected_phases, "{stage}");
        assert_eq!(list_instance_files()?, original_files, "{stage}");
    }

    {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let url = format!("http://{}/manifest.json", listener.local_addr()?);
        let _manifest_url = crate::build_config::EnvVarGuard::set("PRISM_MOJANG_MANIFEST_URL", &url);
        let manifest_path = store.root.join("versions/version_manifest_v2.json");
        let saved_manifest = fs::read(&manifest_path)?;
        settings.cache_only = true;
        run(&settings)?;
        File::options().write(true).open(&manifest_path)?.set_modified(
            std::time::SystemTime::now() - MANIFEST_FRESHNESS - Duration::from_secs(60),
        )?;
        run(&settings)?;

        fs::remove_file(&fixture_paths[0])?;
        fs::write(&fixture_paths[3], b"corrupt loader library")?;
        fs::remove_file(&asset_path)?;
        fs::write(&phases, [])?;
        let missing = run(&settings).unwrap_err().to_string();
        for path in [&fixture_paths[0], &fixture_paths[3], &asset_path] {
            assert!(missing.contains(&path.file_name().unwrap().to_string_lossy().into_owned()), "{missing}");
        }
        assert!(missing.contains("Launch online to download the required files"));
        assert_eq!(fs::read_to_string(&phases)?, "pre-load\npre-launch\n");
        assert_eq!(list_instance_files()?, original_files);
        fs::write(&fixture_paths[0], coordinates[0])?;
        fs::write(&fixture_paths[3], coordinates[3])?;
        fs::write(&asset_path, asset_data)?;

        fs::remove_file(&manifest_path)?;
        let cold = run(&settings).unwrap_err().to_string();
        assert!(cold.contains("Launch online to cache the required Minecraft metadata"), "{cold}");
        fs::write(&manifest_path, saved_manifest)?;
        assert_eq!(listener.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        settings.cache_only = false;
    }

    let trait_instance = store.create("Instance with Quick Play trait", "", game_version, "grass")?;
    fs::create_dir_all(trait_instance.path.join("patches"))?;
    fs::write(
        trait_instance.path.join("patches/net.minecraft.json"),
        br#"{"uid":"net.minecraft","version":"parity-fixture","+traits":["feature:is_quick_play_singleplayer"]}"#,
    )?;
    let mut legacy_args: serde_json::Value = serde_json::from_slice(&metadata)?;
    legacy_args["arguments"]["game"] = serde_json::json!(["--username", "${auth_player_name}"]);
    let legacy_args = serde_json::to_vec(&legacy_args)?;
    fs::write(version_dir.join(format!("{game_version}.json")), &legacy_args)?;
    fs::write(store.root.join("versions/version_manifest_v2.json"), serde_json::to_vec(&serde_json::json!({
        "versions": [{"id": game_version, "type": "release", "url": "https://piston-meta.mojang.com/fixture-version.json",
            "sha1": format!("{:x}", Sha1::digest(&legacy_args))}]
    }))?)?;
    assert!(!super::supports_world_join(&store.root, &instance)?);
    assert!(super::supports_world_join(&store.root, &trait_instance)?);

    let stock_glfw = "org/lwjgl/lwjgl-glfw/3.4.3/lwjgl-glfw-3.4.3.jar";
    let mut fixture_metadata: serde_json::Value = serde_json::from_slice(&metadata)?;
    let mut stock_artifact = artifact(b"stock GLFW", "stock-glfw.jar");
    stock_artifact["path"] = stock_glfw.into();
    fixture_metadata["libraries"].as_array_mut().unwrap().push(serde_json::json!({
        "name": "org.lwjgl:lwjgl-glfw:3.4.3", "downloads": {"artifact": stock_artifact}
    }));
    let fixture_metadata = serde_json::to_vec(&fixture_metadata)?;
    fs::write(version_dir.join(format!("{game_version}.json")), &fixture_metadata)?;
    fs::write(store.root.join("versions/version_manifest_v2.json"), serde_json::to_vec(&serde_json::json!({
        "versions": [{"id": game_version, "type": "release", "url": "https://piston-meta.mojang.com/fixture-version.json",
            "sha1": format!("{:x}", Sha1::digest(&fixture_metadata))}]
    }))?)?;
    let stock_path = store.root.join("libraries").join(stock_glfw);
    fs::create_dir_all(stock_path.parent().unwrap())?;
    fs::write(&stock_path, b"stock GLFW")?;
    let patch_dir = instance.path.join("patches");
    fs::create_dir(&patch_dir)?;
    let local_libs = instance.path.join("libraries");
    fs::create_dir(&local_libs)?;
    fs::write(local_libs.join("selected-glfw.jar"), b"local GLFW")?;
    fs::write(store.root.join("libraries/selected-glfw.jar"), b"global GLFW")?;
    fs::write(patch_dir.join("org.lwjgl3.json"), serde_json::to_vec(&serde_json::json!({
        "formatVersion": 1, "uid": "org.lwjgl3", "version": "3.3.3", "libraries": [
            {"name": "org.lwjgl:lwjgl-glfw:3.3.3", "MMC-hint": "local", "MMC-filename": "selected-glfw.jar"}
        ]
    }))?)?;
    let pack_path = instance.path.join("mmc-pack.json");
    let original_pack = fs::read(&pack_path)?;
    let pack: serde_json::Value = serde_json::from_slice(&original_pack)?;
    for enabled in [true, false, true] {
        let mut fixture_pack = pack.clone();
        fixture_pack["components"].as_array_mut().unwrap().push(serde_json::json!({
            "uid": "org.lwjgl3", "cachedVersion": "3.3.3", "disabled": !enabled,
        }));
        fs::write(&pack_path, serde_json::to_vec(&fixture_pack)?)?;
        super::launch::download_instance_files_with_progress(&store.root, &instance, &AtomicBool::new(false), 2, |_| {}, None)?;
        run(&settings)?;
        let invocation = fs::read_to_string(instance.game_dir().join("fixture.argv"))?;
        let classpath = invocation.split_terminator('\0')
            .skip_while(|arg| *arg != "-cp").nth(1).unwrap();
        let entries: Vec<_> = std::env::split_paths(classpath).collect();
        let selected: Vec<_> = entries.iter().filter(|path| path.ends_with("selected-glfw.jar")).collect();
        assert!(!entries.iter().any(|path| path.ends_with("lwjgl-glfw-3.4.3.jar")));
        assert_eq!(selected.len(), usize::from(enabled), "{entries:?}");
        if let Some(path) = selected.first() {
            assert_eq!(path.canonicalize()?, local_libs.join("selected-glfw.jar").canonicalize()?);
        }
    }

    let pack_library = local_libs.join("atlauncher-pack.jar");
    fs::write(&pack_library, b"ATLauncher custom library")?;
    let fixture_jar = |name: &str, entries: &[(&str, &str)]| -> Result<PathBuf> {
        let path = root.path().join(name);
        let mut archive = zip::ZipWriter::new(File::create(&path)?);
        for (name, body) in entries {
            archive.start_file(*name, zip::write::SimpleFileOptions::default())?;
            archive.write_all(body.as_bytes())?;
        }
        archive.finish()?;
        Ok(path)
    };
    fs::copy(fixture_jar("patch-main.jar", &[("fixture.txt", "original")])?, local_libs.join("patch-main.jar"))?;
    fs::create_dir_all(instance.path.join("jarmods"))?;
    fs::copy(
        fixture_jar("deprecated.jar", &[("fixture.txt", "overlay")])?,
        instance.path.join("jarmods/deprecated.jar"),
    )?;
    fs::write(local_libs.join("first-local.jar"), b"higher local library version")?;
    let auxiliary = b"Auxiliary Maven fixture";
    let agent = b"Maven agent fixture";
    for (path, content) in [
        ("org/prismfixture/auxiliary/1/auxiliary-1.jar", auxiliary.as_slice()),
        ("org/prismfixture/agent/1/agent-1.jar", agent.as_slice()),
    ] {
        let path = store.root.join("libraries").join(path);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, content)?;
    }
    let mut patch_index = artifact(br#"{"objects":{}}"#, "patch-assets.json");
    patch_index["id"] = "patch-assets".into();
    fs::write(indexes.join("patch-assets.json"), br#"{"objects":{}}"#)?;
    let minecraft_patch = patch_dir.join("net.minecraft.json");
    fs::write(&minecraft_patch, serde_json::to_vec(&serde_json::json!({
        "formatVersion": 1, "uid": "net.minecraft", "version": game_version,
        "type": "fixture-snapshot", "assetIndex": patch_index,
    }))?)?;
    let pack_uid = "org.multimc.atlauncher.pack";
    fs::write(patch_dir.join(format!("{pack_uid}.json")), serde_json::to_vec(&serde_json::json!({
        "formatVersion": 1, "uid": pack_uid, "version": "1", "mainClass": "fixture.PackMain",
        "+tweakers": ["fixture.PackTweaker"],
        "+jvmArgs": ["-Dfixture.profile=${profile_name}", "-Dfixture.game=${game_directory}", "-Dfixture.unknown=${not_defined}", "-Xmx999m"],
        "minecraftArguments":"--fixture-player ${auth_player_name} --fixture-profile ${profile_name} --fixture-assets ${assets_index_name} --fixture-type ${version_type}",
        "minimumLauncherVersion": 19,
        "mainJar": {"name": "org.prismfixture:main:1", "MMC-hint": "local", "MMC-filename": "patch-main.jar"},
        "+jarMods": [{"name":"deprecated.jar"}],
        "mavenFiles": [{"name":"org.prismfixture:auxiliary:1", "sha1":format!("{:x}", Sha1::digest(auxiliary)), "size": auxiliary.len()}],
        "+agents": [{"name":"org.prismfixture:agent:1", "sha1":format!("{:x}", Sha1::digest(agent)), "size": agent.len(), "argument":"two words"}],
        "libraries": [{
            "name": "org.multimc.atlauncher:pack:1", "MMC-hint": "local", "MMC-filename": "atlauncher-pack.jar"
        }],
        "+libraries": [{
            "name": "org.prismfixture:first:2", "MMC-hint": "local", "MMC-filename": "first-local.jar"
        }],
    }))?)?;
    let mut patched_pack = pack.clone();
    patched_pack["components"].as_array_mut().unwrap().push(serde_json::json!({
        "uid": pack_uid, "version": "1"
    }));
    fs::write(&pack_path, serde_json::to_vec(&patched_pack)?)?;
    super::launch::download_instance_files_with_progress(&store.root, &instance, &AtomicBool::new(false), 2, |_| {}, None)?;
    settings.environment.insert("PRISM_FIXTURE_RECORD_PATCHED_JAR".into(), "1".into());
    run(&settings)?;
    settings.environment.remove("PRISM_FIXTURE_RECORD_PATCHED_JAR");
    fs::remove_file(minecraft_patch)?;
    let invocation = fs::read_to_string(instance.game_dir().join("fixture.argv"))?;
    let args: Vec<_> = invocation.split_terminator('\0').collect();
    let classpath = args.windows(2).find(|pair| pair[0] == "-cp").unwrap()[1];
    let pack_library = pack_library.canonicalize()?;
    assert!(std::env::split_paths(classpath).any(|path| path.canonicalize().ok().as_ref() == Some(&pack_library)));
    let entries: Vec<_> = std::env::split_paths(classpath).collect();
    assert!(entries[0].ends_with("first-local.jar"));
    assert!(!entries.iter().any(|entry| entry.ends_with("auxiliary-1.jar") || entry.ends_with("agent-1.jar")));
    assert!(args.iter().any(|arg| arg.starts_with("-javaagent:") && arg.ends_with("agent-1.jar=two words")));
    let mut patched = ZipArchive::new(File::open(legacy_game_dir.join("fixture.patched.jar"))?)?;
    assert_eq!(io::read_to_string(patched.by_name("fixture.txt")?)?, "overlay");
    drop(patched);
    assert!(live_output.borrow().iter().any(|line| line.contains("uses both libraries and +libraries")));
    assert!(live_output.borrow().iter().any(|line| line.contains("requires launcher format 19")));
    assert!(args.windows(2).any(|pair| pair == ["--fixture-assets", "patch-assets"]));
    assert!(args.windows(2).any(|pair| pair == ["--fixture-type", "fixture-snapshot"]));
    assert!(args.contains(&"fixture.PackMain"));
    assert!(!args.contains(&"fixture.Minecraft"));
    assert!(args.windows(2).any(|pair| pair == ["--tweakClass", "fixture.PackTweaker"]));
    assert!(args.windows(2).any(|pair| pair == ["--fixture-player", "Fixture"]));
    assert!(args.windows(2).any(|pair| pair == ["--fixture-profile", "Launch Fixture"]));
    assert!(!args.contains(&"--username"));
    assert!(args.contains(&"-Dfixture.profile=Launch Fixture"));
    assert!(args.contains(&"-Dfixture.unknown="));
    assert_eq!(args.iter().rfind(|arg| arg.starts_with("-Xmx")), Some(&"-Xmx2048m"));
    let game_dir = crate::instances::components::strip_windows_verbatim(legacy_game_dir.canonicalize()?);
    assert!(args.iter().any(|arg| *arg == format!("-Dfixture.game={}", game_dir.display())));

    let lite_uid = MinecraftLoader::LiteLoader.uid();
    let lite_tweaker = "com.mumfrey.liteloader.launch.LiteLoaderTweaker";
    fs::write(patch_dir.join(format!("{lite_uid}.json")), serde_json::to_vec(&serde_json::json!({
        "formatVersion": 1, "uid": lite_uid, "version": "1.12.2-SNAPSHOT", "mainClass": "fixture.LiteLoaderMain",
        "+tweakers": [lite_tweaker],
        "requires": [{"uid": "net.minecraft", "equals": game_version}],
        "libraries": [{
            "name": "com.mumfrey:liteloader:1.12.2-SNAPSHOT", "MMC-hint": "local", "MMC-filename": "atlauncher-pack.jar"
        }]
    }))?)?;
    let mut local_lite_pack = pack.clone();
    let components = local_lite_pack["components"].as_array_mut().unwrap();
    components.retain(|component| component["uid"] == "net.minecraft");
    components.push(serde_json::json!({"uid": lite_uid, "version": "1.12.2-SNAPSHOT"}));
    fs::create_dir_all(fixture_paths[1].parent().unwrap())?;
    fs::write(&fixture_paths[1], coordinates[1])?;
    fs::write(&pack_path, serde_json::to_vec(&local_lite_pack)?)?;
    super::launch::download_instance_files_with_progress(&store.root, &instance, &AtomicBool::new(false), 2, |_| {}, None)?;
    run(&settings)?;
    let invocation = fs::read_to_string(instance.game_dir().join("fixture.argv"))?;
    let args: Vec<_> = invocation.split_terminator('\0').collect();
    let classpath = args.windows(2).find(|pair| pair[0] == "-cp").unwrap()[1];
    assert!(std::env::split_paths(classpath).any(|path| path.canonicalize().ok().as_ref() == Some(&pack_library)));
    assert!(args.contains(&"fixture.LiteLoaderMain"));
    assert!(args.windows(2).any(|pair| pair == ["--tweakClass", lite_tweaker]));
    fs::write(&pack_path, original_pack)?;

    // Launch with a configured skin passes -Dminecraft.api.discovery.host before the main class
    fs::write(&phases, [])?;
    let mut skinned_session = session.clone();
    skinned_session.skin = Some(crate::minecraft::LaunchSkin {
        skin_png: vec![137u8, 80, 78, 71, 13, 10, 26, 10],
        skin_sha256: "a".repeat(64),
        slim: true,
        cape_png: None,
        cape_sha256: None,
    });
    launch(
        &store.root,
        &instance,
        &settings,
        &skinned_session,
        &AtomicBool::new(false),
        |_| {},
    )?;
    let skinned_invocation = fs::read(instance.game_dir().join("fixture.argv"))?;
    let skinned_actual: Vec<_> = std::str::from_utf8(&skinned_invocation)?
        .split_terminator('\0')
        .collect();
    let disc_pos = skinned_actual
        .iter()
        .position(|arg| {
            arg.starts_with("-Dminecraft.api.discovery.host=http://127.0.0.1:")
                && arg.ends_with("/discovery")
        })
        .expect("Missing -Dminecraft.api.discovery.host JVM argument");
    let main_pos = skinned_actual
        .iter()
        .position(|arg| *arg == "fixture.Minecraft")
        .expect("Missing main class");
    assert!(disc_pos < main_pos);
    let skin_address_file = instance.game_dir().join("fixture.skin-address");
    let check_skin_server_closed = || -> Result<()> {
        let address: std::net::SocketAddr = fs::read_to_string(&skin_address_file)?.parse()?;
        assert!(address.ip().is_loopback());
        assert!(std::net::TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err());
        Ok(())
    };
    check_skin_server_closed()?;

    fs::write(&phases, [])?;
    fs::remove_file(&skin_address_file)?;
    settings
        .environment
        .insert("PRISM_FIXTURE_GAME_FAILURE".into(), "1".into());
    assert!(
        launch(
            &store.root,
            &instance,
            &settings,
            &skinned_session,
            &AtomicBool::new(false),
            |_| {},
        )
            .unwrap_err()
            .to_string()
            .contains("Minecraft exited")
    );
    assert_eq!(
        fs::read_to_string(&phases)?,
        "pre-load\npre-launch\nwrapper\njava\nwrapper-exit\n"
    );
    check_skin_server_closed()?;

    let replacement = fixture_jar("custom-main.jar", &[("base.txt", "replacement"), ("shared.txt", "base")])?;
    let overlay = fixture_jar("overlay.jar", &[("shared.txt", "overlay")])?;
    let agent = fixture_jar("agent.jar", &[("agent.txt", "fixture")])?;
    crate::instances::replace_minecraft_jar(&instance.path, &replacement)?;
    crate::instances::add_jar_mod(&instance.path, &overlay)?;
    assert_eq!(store.add_java_agents(&instance, &[agent])?, 1);
    fs::write(&phases, [])?;
    settings.environment.remove("PRISM_FIXTURE_GAME_FAILURE");
    settings.environment.insert("PRISM_FIXTURE_RECORD_PATCHED_JAR".into(), "1".into());
    run(&settings)?;
    let args = fs::read_to_string(instance.game_dir().join("fixture.argv"))?;
    assert!(args.split_terminator('\0').any(|arg| arg.starts_with("-javaagent:")));
    for flag in ["-Dfml.ignoreInvalidMinecraftCertificates=true", "-Dfml.ignorePatchDiscrepancies=true"] {
        assert!(args.split_terminator('\0').any(|arg| arg == flag));
    }
    let mut merged = ZipArchive::new(File::open(instance.game_dir().join("fixture.patched.jar"))?)?;
    for (entry, expected) in [("base.txt", "replacement"), ("shared.txt", "overlay")] {
        let text = io::read_to_string(merged.by_name(entry)?)?;
        assert_eq!(text, expected);
    }

    let Some(crate::instances::components::PatchJar::Local(replacement_path)) =
        super::launch::launch_components(&instance)?.patch_overrides.main_jar
    else {
        bail!("Expected the installed local replacement Minecraft jar");
    };
    let missing_path = replacement_path.with_extension("missing");
    fs::rename(&replacement_path, &missing_path)?;
    fs::write(&phases, [])?;
    let error = run(&settings).unwrap_err();
    assert!(error.to_string().contains("Replacement Minecraft JAR"), "{error:#}");
    assert_eq!(fs::read_to_string(&phases)?, "pre-load\n");
    assert!(!instance.path.join("minecraft").exists());
    fs::rename(missing_path, replacement_path)?;

    fs::write(&phases, [])?;
    settings.commands.pre_launch = format!(
        "\"{}\" --phase pre-fail ${{PRISM_FIXTURE_ARG}}",
        java.display()
    );
    assert!(
        run(&settings)
            .unwrap_err()
            .to_string()
            .contains("Pre-Launch command failed")
    );
    assert_eq!(fs::read_to_string(&phases)?, "pre-load\npre-fail\n");
    fs::write(instance.path.join("mmc-pack.json"), b"{invalid")?;
    fs::write(&phases, [])?;
    assert!(format!("{:#}", run(&settings).unwrap_err()).contains("Read instance components"));
    assert_eq!(fs::read_to_string(&phases)?, "pre-load\n");

    let meta_url = "http://127.0.0.1:1/v1/";
    let _providers = crate::build_config::EnvVarGuard::set_many(&[
        ("PRISM_META_URL", Some(meta_url)), ("PRISM_MOJANG_MANIFEST_URL", None),
    ]);
    let curated = store.create_with_loader(
        "Shared Prism profile", "", game_version, "grass", Some((MinecraftLoader::Fabric.uid(), fabric_version)), None,
    )?;
    let curated_client = b"Disposable Prism client fixture";
    fs::write(&client_path, curated_client)?;
    let mojang: serde_json::Value = serde_json::from_slice(&metadata)?;
    let fabric: serde_json::Value = read_json_file(&profile, super::METADATA_LIMIT)?;
    let cache = crate::system::download_servers::metadata_cache(&store.root.join("meta"), &reqwest::Url::parse(meta_url)?);
    let mut packages = Vec::new();
    for (uid, version, component) in [
        ("net.minecraft", game_version, serde_json::json!({
            "formatVersion":1, "uid":"net.minecraft", "version":game_version, "type":"release",
            "mainClass":"fixture.PrismMain", "compatibleJavaMajors":[21],
            "mainJar":{"downloads":{"artifact":artifact(curated_client, "prism-client.jar")}},
            "assetIndex":mojang["assetIndex"], "libraries":mojang["libraries"],
            "minecraftArguments":"--username ${auth_player_name} --fixture-prism",
        })),
        (MinecraftLoader::Fabric.uid(), fabric_version, serde_json::json!({
            "formatVersion":1, "uid":MinecraftLoader::Fabric.uid(), "version":fabric_version,
            "mainClass":"fixture.PrismLoader", "libraries":fabric["libraries"],
        })),
    ] {
        let directory = cache.join(uid);
        fs::create_dir_all(&directory)?;
        let component = serde_json::to_vec(&component)?;
        fs::write(directory.join(format!("{version}.json")), &component)?;
        let package = serde_json::to_vec(&serde_json::json!({"formatVersion":1, "name":uid, "uid":uid,
            "versions":[{"version":version, "sha256":format!("{:x}", sha2::Sha256::digest(&component))}]}))?;
        fs::write(directory.join("index.json"), &package)?;
        packages.push(serde_json::json!({"uid":uid, "sha256":format!("{:x}", sha2::Sha256::digest(&package))}));
    }
    fs::write(cache.join("index.json"), serde_json::to_vec(&serde_json::json!({"formatVersion":1, "packages":packages}))?)?;
    let cancelled = AtomicBool::new(false);
    super::download_instance_files_with_progress(&store.root, &curated, &cancelled, 1, |_| {}, None)?;
    settings.cache_only = true;
    settings.commands = LaunchCommands::default();
    settings.target = None;
    settings.demo = false;
    launch(&store.root, &curated, &settings, &session, &cancelled, |_| {})?;
    let invocation = fs::read(curated.game_dir().join("fixture.argv"))?;
    let arguments: Vec<_> = std::str::from_utf8(&invocation)?.split_terminator('\0').collect();
    assert!(arguments.iter().any(|arg| *arg == "fixture.PrismLoader"));
    assert!(arguments.iter().any(|arg| *arg == "--fixture-prism"));
    assert_eq!(fs::read(&client_path)?, curated_client);
    Ok(())
}

#[test]
fn launch_manifest_reuses_fresh_and_offline_version_lists() -> Result<()> {
    let root = tempfile::tempdir()?;
    let document = br#"{"versions":[{"id":"fixture","type":"release","url":"https://piston-meta.mojang.com/fixture.json","sha1":"0123456789012345678901234567890123456789"}]}"#;
    let client = download_client()?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let url = reqwest::Url::parse(&format!("http://{}/manifest.json", listener.local_addr()?))?;
    let cancelled = AtomicBool::new(false);
    let path = root.path().join("versions/version_manifest_v2.json");
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(&path, document)?;
    let fresh = launch_manifest(&client, &url, root.path(), "fixture", &cancelled, false)?;
    assert_eq!(fresh.versions[0].id, "fixture");
    drop(listener);
    let file = File::options().write(true).open(&path)?;
    file.set_times(fs::FileTimes::new().set_modified(
        std::time::SystemTime::now() - MANIFEST_FRESHNESS - Duration::from_secs(10),
    ))?;
    let offline = launch_manifest(&client, &url, root.path(), "fixture", &cancelled, true)?;
    assert_eq!(offline.versions[0].sha1, fresh.versions[0].sha1);
    assert!(launch_manifest(&client, &url, root.path(), "missing", &cancelled, true).is_err());

    file.set_modified(std::time::SystemTime::now() + Duration::from_secs(3600))?;
    assert_eq!(launch_manifest(&client, &url, root.path(), "fixture", &cancelled, true)?.versions[0].id, "fixture");
    Ok(())
}

#[test]
fn resolves_legacy_asset_ids_using_only_verified_cached_descriptors() -> Result<()> {
    let root = tempfile::tempdir()?;
    let versions = root.path().join("versions");
    let alias = "1.8";
    let cached = versions.join(alias);
    fs::create_dir_all(&cached)?;
    let profile = serde_json::to_vec(&serde_json::json!({
        "id": alias, "type": "release", "mainClass": "fixture.Main",
        "assetIndex": {"id": alias, "size": 100, "sha1": "a".repeat(40),
            "url": "https://piston-meta.mojang.com/fixture-index.json"},
        "downloads": {"client": {"size": 1, "sha1": "b".repeat(40),
            "url": "https://piston-data.mojang.com/fixture-client.jar"}}
    }))?;
    let path = cached.join(format!("{alias}.json"));
    fs::write(&path, &profile)?;
    fs::write(versions.join("version_manifest_v2.json"), serde_json::json!({
        "versions": [{"id": alias, "type": "release", "sha1": format!("{:x}", Sha1::digest(&profile)),
            "url": "https://piston-meta.mojang.com/fixture-version.json"}]
    }).to_string())?;
    let cancelled = AtomicBool::new(false);
    let client = download_client()?;
    let resolve = || super::loaders::resolve_legacy_asset_index(
        &client, root.path(), "unlisted-version", alias, &cancelled, true,
    );
    assert_eq!(resolve()?.file.sha1, "a".repeat(40));
    fs::write(&path, b"{}")?;
    assert!(resolve().is_err());
    Ok(())
}

#[test]
fn prism_profile_supplies_legacy_runtime_and_game_paths() -> Result<()> {
    let template = serde_json::json!({
        "formatVersion": 1, "uid": "net.minecraft", "version": "13w12~", "type": "old_snapshot",
        "mainJar": {"downloads": {"artifact": {
            "url": "https://example.invalid/client.jar", "sha1": "a".repeat(40), "size": 1
        }}},
        "assetIndex": {
            "id": "pre-1.6", "url": "https://example.invalid/assets.json", "sha1": "b".repeat(40), "size": 1
        },
        "libraries": [{"name": "fixture:helper:1", "downloads": {"artifact": {
            "url": "https://example.invalid/helper.jar", "sha1": "c".repeat(40), "size": 1
        }}}],
        "requires": [{"uid": "org.lwjgl", "suggests": "2.9.4-nightly-20150209"}],
        "compatibleJavaMajors": [8], "+traits": ["legacyLaunch", "legacyServices"],
        "+jvmArgs": ["-Dfixture=true"], "minecraftArguments": "${auth_player_name} ${auth_session}"
    });
    let bytes = serde_json::to_vec(&template)?;
    assert!(super::loaders::parse_prism_version(&bytes, "another-version").is_err());
    let mut profile = super::loaders::parse_prism_version(&bytes, "13w12~")?;
    let root = tempfile::tempdir()?;
    let store = crate::instances::Store::new(root.path().to_owned())?;
    let instance = store.create("Old Snapshot", "", "13w12~", "grass")?;
    let mut components = super::launch::launch_components(&instance)?;
    super::launch::apply_prism_launch_metadata(&mut profile, &mut components);
    assert!(super::launch::is_legacy_applet(&profile, &components));
    assert_eq!(profile.downloads.client.url, "https://example.invalid/client.jar");
    assert_eq!(profile.libraries[0].downloads.artifact.as_ref().unwrap().path, "fixture/helper/1/helper-1.jar");
    assert_eq!(components.runtime_libraries[0].version.as_deref(), Some("2.9.4-nightly-20150209"));
    assert_eq!(components.patch_overrides.compatible_java_majors, [8]);
    assert_eq!(components.extra_jvm_args, ["-Dfixture=true"]);
    Ok(())
}

#[test]
fn forge_and_liteloader_can_share_one_launch_profile() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = crate::instances::Store::new(root.path().to_owned())?;
    let instance = store.create_with_loader(
        "Legacy loader pair", "", "1.7.10", "default", Some(("net.minecraftforge", "10.13.4.1614")), None,
    )?;
    let lite_uid = MinecraftLoader::LiteLoader.uid();
    let pack_path = instance.path.join("mmc-pack.json");
    let mut pack: serde_json::Value = serde_json::from_slice(&fs::read(&pack_path)?)?;
    pack["components"].as_array_mut().unwrap()
        .push(serde_json::json!({"uid": lite_uid, "version": "1.7.10_04"}));
    fs::write(&pack_path, serde_json::to_vec(&pack)?)?;
    let components = super::launch::launch_components(&instance)?;
    assert!(matches!(components.loader, Some((MinecraftLoader::Forge, ref version)) if version == "10.13.4.1614"));
    assert_eq!(components.lite_loader.as_ref().map(|lite| lite.version.as_str()), Some("1.7.10_04"));
    assert!(crate::instances::components::load_instance_components(&instance)?
        .iter().all(|component| component.problems.is_empty()));

    let patches = instance.path.join("patches");
    fs::create_dir(&patches)?;
    let local_patch = patches.join(format!("{lite_uid}.json"));
    fs::write(&local_patch, serde_json::to_vec(&serde_json::json!({
        "formatVersion": 1, "uid": lite_uid, "version": "1.7.10_04",
        "requires": [{"uid": "net.minecraft", "equals": "1.6.4"}],
        "libraries": [{"name": "com.mumfrey:liteloader:1.7.10_04", "MMC-hint": "local", "MMC-filename": "fixture.jar"}]
    }))?)?;
    let error = super::launch::validate_launch_profile(&instance).unwrap_err();
    assert!(error.to_string().contains("The local LiteLoader patch does not support Minecraft 1.7.10"));
    fs::remove_file(local_patch)?;

    let primary = pack["components"].as_array_mut().unwrap().iter_mut()
        .find(|component| component["uid"] == "net.minecraftforge").unwrap();
    *primary = serde_json::json!({"uid": "net.fabricmc.fabric-loader", "version": "0.16.10"});
    fs::write(&pack_path, serde_json::to_vec(&pack)?)?;
    let error = super::launch::validate_launch_profile(&instance).unwrap_err();
    assert!(error.to_string().contains("LiteLoader can only be combined with Forge"));
    Ok(())
}

#[test]
#[ignore = "downloads public Minecraft and Prism metadata and game files for two snapshot versions"]
fn prism_only_versions_resolve_live_metadata_and_download_game_files() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = crate::instances::Store::new(root.path().to_owned())?;
    let catalogue = super::loaders::versions()?;
    let cancelled = AtomicBool::new(false);
    let client = download_client()?;
    for (id, kind) in [("13w12~", "old_snapshot"), ("1.18_experimental-snapshot-1", "experiment")] {
        assert!(catalogue.iter().any(|version| version.id == id && version.kind == kind));
        let version = version_details(&client, &store.root, id, &cancelled)?;
        assert_eq!(version.kind, kind);
        assert!(version.prism.lwjgl.is_some());
        assert_eq!(version.downloads.client.sha1.len(), 40);
        let instance = store.create(id, "", id, "grass")?;
        super::launch::download_instance_files_with_progress(&store.root, &instance, &cancelled, 8, |_| {}, None)?;
        assert!(store.root.join("versions").join(id).join(format!("{id}.jar")).is_file());
    }
    Ok(())
}

#[test]
fn quick_play_uses_version_features_and_preserves_target_arguments() -> Result<()> {
    let arguments: Arguments = serde_json::from_value(serde_json::json!({
        "game": [
            {"rules":[{"action":"allow","features":{"is_quick_play_singleplayer":true}}],
             "value":["--quickPlaySingleplayer","${quickPlaySingleplayer}"]},
            {"rules":[{"action":"allow","features":{"is_quick_play_multiplayer":true}}],
             "value":["--quickPlayMultiplayer","${quickPlayMultiplayer}"]}
        ]
    }))?;
    let platform = Platform {
        name: "windows",
        arch: "x86_64".into(),
        version: "11".into(),
    };
    let mut args = Vec::new();
    append_target_arguments(
        &mut args,
        None,
        &[],
        &platform,
        &ResolvedLaunchTarget::World("One World"),
    )?;
    assert!(args.is_empty());
    append_target_arguments(
        &mut args,
        Some(&arguments),
        &[],
        &platform,
        &ResolvedLaunchTarget::World("One World"),
    )?;
    assert_eq!(args, ["--quickPlaySingleplayer", "One World"]);

    args.clear();
    append_target_arguments(
        &mut args,
        None,
        &[],
        &platform,
        &ResolvedLaunchTarget::Server {
            address: "localhost".into(),
            port: 25566,
        },
    )?;
    assert_eq!(args, ["--server", "localhost", "--port", "25566"]);

    args.clear();
    append_target_arguments(
        &mut args,
        Some(&arguments),
        &[],
        &platform,
        &ResolvedLaunchTarget::Server {
            address: "::1".into(),
            port: 25566,
        },
    )?;
    assert_eq!(args, ["--quickPlayMultiplayer", "[::1]:25566"]);

    args.clear();
    append_target_arguments(
        &mut args,
        None,
        &["feature:is_quick_play_singleplayer".into()],
        &platform,
        &ResolvedLaunchTarget::World("Local trait world"),
    )?;
    assert_eq!(args, ["--quickPlaySingleplayer", "Local trait world"]);

    assert_eq!(server_address("server.test"), ("server.test", 25565));
    assert_eq!(
        server_address("server.test:invalid"),
        ("server.test", 25565)
    );
    assert_eq!(server_address("2001:db8::1"), ("2001:db8::1", 25565));
    Ok(())
}

#[test]
fn resolves_default_port_server_targets_and_preserves_fallback() -> Result<()> {
    let cancelled = AtomicBool::new(false);
    for input in [
        "play.fixture.invalid",
        "play.fixture.invalid:25565",
        "play.fixture.invalid:bad",
    ] {
        let target = LaunchTarget::Server(input.into());
        let log = std::cell::RefCell::new(Vec::new());
        let resolved = resolve_launch_target(&target, &cancelled, true, &|line| {
            log.borrow_mut().push(line.to_owned());
            Ok(())
        }, |query, _| {
            assert_eq!(query, "_minecraft._tcp.play.fixture.invalid");
            Ok(Some(("edge.fixture.invalid".into(), 24444)))
        })?;
        assert_eq!(
            resolved,
            ResolvedLaunchTarget::Server {
                address: "edge.fixture.invalid".into(),
                port: 24444,
            }
        );
        assert_eq!(*log.borrow(), ["Resolved server address _minecraft._tcp.play.fixture.invalid to edge.fixture.invalid with port 24444"]);
    }
    let target = LaunchTarget::Server("play.fixture.invalid".into());
    for (outcome, reason) in [
        (Ok(None), "returned no usable records"),
        (Err(anyhow::anyhow!("fixture resolver failure")), "fixture resolver failure"),
    ] {
        let log = std::cell::RefCell::new(Vec::new());
        let resolved = resolve_launch_target(&target, &cancelled, true, &|line| {
            log.borrow_mut().push(line.to_owned());
            Ok(())
        }, |_, _| outcome)?;
        assert_eq!(
            resolved,
            ResolvedLaunchTarget::Server {
                address: "play.fixture.invalid".into(),
                port: DEFAULT_MINECRAFT_PORT,
            }
        );
        assert!(log.borrow().iter().any(|line| line.contains(reason) && line.contains("play.fixture.invalid:25565")));
    }
    assert!(
        resolve_launch_target(
            &target,
            &cancelled,
            true,
            &|_| Ok(()),
            |_, cancel| {
                cancel.store(true, Ordering::Relaxed);
                Ok(Some(("edge.fixture.invalid".into(), 24444)))
            }
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn world_ip_and_nondefault_port_targets_skip_dns() -> Result<()> {
    let cancelled = AtomicBool::new(false);
    for target in [
        LaunchTarget::World("One World".into()),
        LaunchTarget::Server("play.fixture.invalid:25566".into()),
        LaunchTarget::Server("[::1]:25565".into()),
    ] {
        resolve_launch_target(&target, &cancelled, true, &|_| Ok(()), |_, _| {
            panic!("unexpected DNS lookup")
        })?;
    }
    let target = LaunchTarget::Server("play.fixture.invalid".into());
    let result = resolve_launch_target(&target, &cancelled, false, &|_| Ok(()), |_, _| {
        panic!("offline launch must not query DNS for a default-port server")
    })?;
    assert_eq!(result, ResolvedLaunchTarget::Server {
        address: "play.fixture.invalid".into(), port: DEFAULT_MINECRAFT_PORT,
    });
    Ok(())
}

#[test]
fn java_major_mismatch_requires_an_explicit_override() -> Result<()> {
    assert!(java_compatibility_warning(8, 21, false).is_err());
    assert_eq!(java_compatibility_warning(21, 21, false)?, None);
    let warning = java_compatibility_warning(8, 21, true)?.unwrap();
    assert!(warning.contains("expects Java 21"));
    assert!(warning.contains("Continuing with Java 8"));
    Ok(())
}

#[test]
fn java_autodiscovery_tries_the_next_compatible_runtime_after_reinspection() -> Result<()> {
    let settings = LaunchSettings {
        java_search_root: Some(PathBuf::from("managed-runtime-fixture")),
        ..Default::default()
    };
    let names = ["disappeared", "unexpected-major", "compatible"];
    let selected = select_launch_java_with(
        JavaSelection {
            configured: Path::new("invalid-configured-runtime"),
            required: 21,
            compatible_majors: &[21],
            settings: &settings,
        },
        &AtomicBool::new(false),
        &|_| {},
        |_, _| {
            names
                .into_iter()
                .map(|name| crate::java_detector::JavaRuntime {
                    path: PathBuf::from(name),
                    version: "21.0.5".into(),
                    major_version: 21,
                    vendor: "Fixture".into(),
                    arch: "amd64".into(),
                })
                .collect()
        },
        |_, _| panic!("a compatible local runtime is available"),
        |path, _, _| {
            let major_version = if path == Path::new(names[1]) {
                17
            } else if path == Path::new(names[2]) {
                21
            } else {
                bail!("runtime is unavailable");
            };
            Ok(super::launch::LaunchJava {
                automatic: false,
                executable: path.to_path_buf(),
                platform: Platform {
                    name: "windows",
                    arch: "amd64".into(),
                    version: "11".into(),
                },
                major_version,
                bits: Some(64),
                version: format!("{major_version}.0.1"),
                vendor: "Fixture".into(),
            })
        },
    )?;
    assert_eq!(selected.executable, Path::new(names[2]));
    Ok(())
}

#[test]
fn launch_accepts_offline_identity_without_online_credentials() {
    let instance = Instance {
        id: "test".into(),
        name: "Test".into(),
        group: String::new(),
        version: "1.20.1".into(),
        icon: String::new(),
        path: PathBuf::new(),
        total_time_played: 0,
        last_time_played: 0,
        last_launch_time: 0,
        instance_roots: Default::default(),
    };
    let settings = LaunchSettings {
        java: String::new(),
        min_mb: 512,
        max_mb: 2048,
        jvm_args: String::new(),
        ignore_java_compatibility: false,
        java_search_root: None,
        autodownload_java: false,
        target: None,
        commands: LaunchCommands::default(),
        environment: BTreeMap::new(),
        demo: false,
        window_size: None,
        window_maximized: false,
        ..Default::default()
    };
    let mut session = Session {
        username: "OfflinePlayer".into(),
        uuid: "123456781234423482341234567890ab".into(),
        skin: None,
        ..Default::default()
    };
    // Cancellation stops the launch before filesystem, Java, or network access.
    let cancelled = AtomicBool::new(true);
    let error = |session: &Session| {
        launch(
            Path::new("."),
            &instance,
            &settings,
            session,
            &cancelled,
            |_| {},
        )
        .unwrap_err()
        .to_string()
    };
    assert_eq!(error(&session), "Launch was canceled");
    session.username = " ".into();
    assert_eq!(error(&session), "Add an offline account before launching");
    session.username = "OfflinePlayer".into();
    session.uuid.clear();
    assert_eq!(error(&session), "Add an offline account before launching");
}

#[test]
fn rules_use_last_applicable_action_and_skip_unset_features() {
    let rules: Vec<Rule> = serde_json::from_str(
        r#"[
            {"action":"allow"},
            {"action":"disallow","os":{"name":"osx","version":"^27\\."}},
            {"action":"allow","features":{"is_demo_user":true}}
        ]"#,
    )
    .unwrap();
    let platform = Platform {
        name: "osx",
        arch: "aarch64".into(),
        version: "27.2".into(),
    };
    assert!(!allowed(Some(&rules), &platform).unwrap());
    assert!(allowed(None, &platform).unwrap());
}

#[test]
fn keeps_substituted_paths_and_values_in_one_argument() {
    let values = BTreeMap::from([("path", "path with spaces/${literal}")]);
    assert_eq!(
        expand_values("-Dasset=${path}", &values).unwrap(),
        "-Dasset=path with spaces/${literal}"
    );
    assert!(expand_values("${unknown}", &values).is_err());
}

#[test]
fn rejects_download_paths_outside_the_cache() {
    assert!(relative("org/lwjgl/example.jar").is_ok());
    for invalid in ["/tmp/file", "org/../file", "C:/file", "a\\..\\file"] {
        assert!(relative(invalid).is_err());
    }
}

#[test]
fn integrity_copy_rejects_oversize_content_and_cancellation() {
    let cancelled = AtomicBool::new(false);
    let (length, hash) = copy_hash(&mut &b"abc"[..], &mut io::sink(), 3, &cancelled).unwrap();
    assert_eq!(length, 3);
    assert_eq!(hash, "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert!(copy_hash(&mut &b"abc"[..], &mut io::sink(), 2, &cancelled).is_err());
    cancelled.store(true, Ordering::Relaxed);
    assert!(copy_hash(&mut &b"abc"[..], &mut io::sink(), 3, &cancelled).is_err());
}

#[cfg(any(unix, windows))]
#[test]
fn relays_both_child_streams_without_redacting_offline_tokens() {
    #[cfg(unix)]
    let mut command = Command::new("/bin/sh");
    #[cfg(unix)]
    command
        .args([
            "-c",
            "printf 'Minecraft 1.20.1 uses 2048 MB\n'; printf 'stderr\n' >&2",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    let mut command = Command::new("cmd");
    #[cfg(windows)]
    command
        .args([
            "/D",
            "/C",
            "echo Minecraft 1.20.1 uses 2048 MB&echo stderr>&2",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let temporary = NamedTempFile::new().unwrap();
    let log = temporary.reopen().unwrap();
    let received = std::cell::RefCell::new(Vec::new());
    let states = std::cell::RefCell::new(Vec::new());
    run_game(
        command,
        log,
        &AtomicBool::new(false),
        &|line| received.borrow_mut().push(line),
        &|state| states.borrow_mut().push(state),
        None,
    )
    .unwrap();
    assert_eq!(
        states.into_inner(),
        [
            GameProcessState::Started,
            GameProcessState::Exited { code: 0 },
        ],
    );
    let mut lines = received.into_inner();
    let pid = lines.remove(0);
    assert!(pid.strip_prefix("Minecraft process ID: ")
        .is_some_and(|value| value.parse::<u32>().is_ok_and(|pid| pid > 0)));
    lines.sort_unstable();
    assert_eq!(lines, ["Minecraft 1.20.1 uses 2048 MB", "stderr"]);
    let persisted = fs::read_to_string(temporary.path()).unwrap();
    assert!(persisted.contains("Minecraft 1.20.1 uses 2048 MB"));
    assert!(!persisted.contains("[redacted]"));
}

#[test]
#[ignore = "requires access to Mojang's public CDN and Prism metadata"]
fn decodes_official_release_and_legacy_version_metadata() {
    let client = download_client().unwrap();
    let manifest = fetch_manifest(&client).unwrap();
    let release = manifest
        .versions
        .iter()
        .find(|entry| entry.kind == "release")
        .unwrap();
    let cache = TempDir::new().unwrap();
    let cancelled = AtomicBool::new(false);
    let manifest_url = reqwest::Url::parse(&crate::build_config::endpoints::mojang_version_manifest()).unwrap();
    for id in [release.id.as_str(), "1.20.1", "1.12.2", "b1.7.3"] {
        let official = super::loaders::mojang_version_details(
            &client, &manifest_url, cache.path(), id, &cancelled, false,
        ).unwrap();
        assert_eq!(official.id, id);
        assert!(!official.libraries.is_empty(), "Missing Mojang libraries for {id}");
        let details = version_details(&client, cache.path(), id, &cancelled).unwrap();
        assert_eq!(details.id, id);
        assert!(
            !details.libraries.is_empty() || details.prism.lwjgl.is_some(),
            "Missing libraries and LWJGL dependency for {id}"
        );
        assert_eq!(details.downloads.client.sha1, official.downloads.client.sha1);
    }
}

#[test]
#[ignore = "requires access to Fabric and Quilt's metadata and Maven APIs"]
fn installs_verified_libraries_from_fabric_and_quilt_profiles() {
    let client = download_client().unwrap();
    let platform = Platform {
        name: "osx",
        arch: "aarch64".into(),
        version: "27.2".into(),
    };
    let cancelled = AtomicBool::new(false);
    let game = "1.21.1";
    for (loader, uid) in [
        (MinecraftLoader::Fabric, "net.fabricmc.fabric-loader"),
        (MinecraftLoader::Quilt, "org.quiltmc.quilt-loader"),
    ] {
        let available = loader_version_details(uid, game).unwrap();
        let cache = TempDir::new().unwrap();
        let profile = read_loader_profile(
            &client,
            cache.path(),
            loader,
            game,
            &available[0].version,
            &cancelled,
            false,
        )
        .unwrap();
        let libraries = select_libraries(&[], Some(&profile), None, &platform).unwrap();
        let paths = install_libraries(
            &client,
            libraries,
            &platform,
            cache.path(),
            Some(cache.path()),
            &cancelled,
            crate::system::http::DEFAULT_DOWNLOAD_WORKERS,
        )
        .unwrap();
        assert!(!paths.is_empty());
        for path in paths {
            assert!(ZipArchive::new(File::open(path).unwrap()).is_ok());
        }
    }
}

#[test]
fn server_port_out_of_range_falls_back_instead_of_wrapping() {
    // 70000 as u16 would silently become 4464.
    assert_eq!(server_address("server.test:70000"), ("server.test", 25565));
    assert_eq!(server_address("server.test:0"), ("server.test", 25565));
    assert_eq!(server_address("server.test:65535"), ("server.test", 65535));
    assert_eq!(server_address("[::1]:70000"), ("::1", 25565));
}

fn relayed(input: &[u8]) -> Vec<Vec<u8>> {
    let (tx, rx) = mpsc::sync_channel(1024);
    read_game_output(input, |line| tx.send(line).is_ok());
    rx.try_iter().collect()
}

#[test]
fn output_relay_splits_lines_and_bounds_their_length() {
    assert_eq!(
        relayed(b"one\r\ntwo\n\nthree"),
        [&b"one"[..], b"two", b"", b"three"]
    );
    assert!(relayed(b"").is_empty());

    // No newline at all: memory stays bounded and no byte is lost.
    let long = vec![b'x'; MAX_LOG_LINE * 2 + 5];
    let lines = relayed(&long);
    assert_eq!(
        lines.iter().map(Vec::len).collect::<Vec<_>>(),
        [MAX_LOG_LINE, MAX_LOG_LINE, 5]
    );

    // A line of exactly the cap is one line, not one line plus an empty one.
    let mut exact = vec![b'y'; MAX_LOG_LINE];
    exact.extend_from_slice(b"\nnext\n");
    let lines = relayed(&exact);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].len(), MAX_LOG_LINE);
    assert_eq!(lines[1], b"next");
}

#[test]
fn output_relay_stops_when_the_receiver_is_gone() {
    let (tx, rx) = mpsc::sync_channel(1);
    drop(rx);
    // Must return rather than block or spin.
    read_game_output(&b"a\nb\nc\n"[..], |line| tx.send(line).is_ok());
}

#[test]
fn json_files_are_read_through_a_size_cap() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("data.json");
    fs::write(&path, br#"{"components":[]}"#)?;
    assert!(
        read_json_file::<Components>(&path, 1024)?
            .components
            .is_empty()
    );
    assert!(read_json_file::<Components>(&path, 4).is_err());
    assert!(read_json_file::<Components>(&dir.path().join("missing.json"), 1024).is_err());
    Ok(())
}

#[test]
fn cached_assets_are_trusted_by_size_without_touching_the_network() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let content = b"asset";
    let hash = format!("{:x}", Sha1::digest(content));
    let path = dir.path().join(&hash[..2]).join(&hash);
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(&path, content)?;
    let object = AssetObject {
        hash,
        size: content.len() as u64,
    };
    // A cache hit never issues a request, so no network is needed.
    install_asset_object(
        &download_client()?,
        dir.path(),
        &object,
        &AtomicBool::new(false),
    )?;
    assert!(has_size(&path, 5));
    assert!(!has_size(&path, 6));
    assert!(!has_size(dir.path(), 0));
    Ok(())
}

#[test]
fn checksum_sidecar_sits_next_to_the_jar() {
    assert_eq!(
        checksum_sidecar(Path::new("libs/a/b/c-1.0.jar")),
        Path::new("libs/a/b/c-1.0.jar.sha1")
    );
}

#[cfg(unix)]
#[test]
fn game_that_leaves_a_pipe_holder_behind_does_not_hang_the_launcher() {
    // `sleep` is a stray descendant that inherits both pipes and outlives
    // the shell, so the output streams stay open after the game exited.
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "sleep 8 & echo done"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let log = NamedTempFile::new().unwrap().reopen().unwrap();
    let started = Instant::now();
    run_game(command, log, &AtomicBool::new(false), &|_| {}, &|_| {}, None).unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "run_game waited for the stray process: {:?}",
        started.elapsed()
    );
}

#[cfg(unix)]
#[test]
fn cancelling_stops_and_reaps_the_game() {
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "echo started; sleep 30"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let log = NamedTempFile::new().unwrap().reopen().unwrap();
    let cancelled = AtomicBool::new(false);
    let started = Instant::now();
    let error = thread::scope(|scope| {
        scope.spawn(|| {
            thread::sleep(Duration::from_millis(300));
            cancelled.store(true, Ordering::Relaxed);
        });
        run_game(command, log, &cancelled, &|_| {}, &|_| {}, None).unwrap_err()
    });
    assert_eq!(error.to_string(), "Launch was canceled");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[cfg(windows)]
fn windows_game_process_command(mode: &str) -> Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command.args([
        "--ignored", "--exact", "minecraft::tests::windows_game_process_fixture", "--nocapture",
    ]).env("PRISM_TEST_GAME_PROCESS_MODE", mode);
    Ok(command)
}

#[cfg(windows)]
#[test]
#[ignore = "spawned by the Windows game supervisor tests"]
fn windows_game_process_fixture() -> Result<()> {
    let mode = std::env::var("PRISM_TEST_GAME_PROCESS_MODE")?;
    if mode == "descendant" {
        std::thread::sleep(Duration::from_secs(8));
        return Ok(());
    }
    let mut descendant = windows_game_process_command("descendant")?.spawn()?;
    println!("fixture descendant PID {}", descendant.id());
    if mode == "wait" {
        descendant.wait()?;
    }
    Ok(())
}

#[cfg(windows)]
#[test]
fn windows_game_wrapper_cancellation_and_inherited_pipes() -> Result<()> {
    use std::cell::RefCell;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, TerminateProcess, WaitForSingleObject};

    for mode in ["wait", "exit"] {
        let mut command = windows_game_process_command(mode)?;
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let log = NamedTempFile::new()?;
        let cancelled = AtomicBool::new(false);
        let descendant = RefCell::new(None::<OwnedHandle>);
        let states = RefCell::new(Vec::new());
        let start = Instant::now();
        let result = run_game(command, log.reopen()?, &cancelled, &|line| {
            if let Some((_, pid)) = line.split_once("fixture descendant PID ") {
                let pid = pid.trim().parse().unwrap();
                // SAFETY: This PID is from the disposable fixture and the returned handle is owned.
                let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | windows::Win32::System::Threading::PROCESS_TERMINATE, false, pid) }.unwrap();
                *descendant.borrow_mut() = Some(unsafe { OwnedHandle::from_raw_handle(handle.0) });
                cancelled.store(mode == "wait", Ordering::Relaxed);
            }
        }, &|state| states.borrow_mut().push(state), None);
        assert!(start.elapsed() < Duration::from_secs(6), "Wrapper blocked on inherited pipes");
        let descendant = descendant.into_inner().expect("Fixture did not start a descendant");
        let handle = HANDLE(descendant.as_raw_handle());
        // SAFETY: The handle is owned by this test and identifies its disposable descendant.
        let ended = unsafe { WaitForSingleObject(handle, if mode == "wait" { 1_000 } else { 0 }) };
        if ended == WAIT_TIMEOUT {
            unsafe { TerminateProcess(handle, 1)?; }
        }
        if mode == "wait" {
            assert_eq!(result.unwrap_err().to_string(), "Launch was canceled");
            assert!(matches!(states.borrow().last(), Some(GameProcessState::Aborted)));
            assert_eq!(ended, WAIT_OBJECT_0, "Stopping the wrapper left its descendant alive");
        } else {
            result?;
            assert!(matches!(states.borrow().last(), Some(GameProcessState::Exited { code: 0 })));
            assert_eq!(ended, WAIT_TIMEOUT);
        }
    }
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn failing_game_reports_its_exit_status_and_flushes_the_log() {
    #[cfg(unix)]
    let mut command = Command::new("/bin/sh");
    #[cfg(unix)]
    command.args(["-c", "echo crash-report; exit 3"]);
    #[cfg(windows)]
    let mut command = Command::new("cmd");
    #[cfg(windows)]
    command.args(["/D", "/C", "echo crash-report&exit /B 3"]);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let temporary = NamedTempFile::new().unwrap();
    let log = temporary.reopen().unwrap();
    let states = std::cell::RefCell::new(Vec::new());
    let error = run_game(
        command,
        log,
        &AtomicBool::new(false),
        &|_| {},
        &|state| states.borrow_mut().push(state),
        None,
    )
    .unwrap_err();
    assert_eq!(
        states.into_inner(),
        [
            GameProcessState::Started,
            GameProcessState::Exited { code: 3 },
        ],
    );
    assert!(error.to_string().contains("exited with"), "{error}");
    let saved = fs::read_to_string(temporary.path()).unwrap();
    let (pid, output) = saved.split_once("\n\n").expect("process ID and output");
    assert!(pid.strip_prefix("Minecraft process ID: ")
        .is_some_and(|value| value.parse::<u32>().is_ok_and(|pid| pid > 0)));
    assert_eq!(output, "crash-report\n");
}

#[test]
#[cfg(windows)]
fn legacy_java_output_decodes_windows_code_pages() {
    assert_eq!(super::launch::decode_windows_java_output(b"caf\xe9 \x80", 1252).as_deref(), Some("café €"));
    assert_eq!(super::launch::decode_windows_java_output(&[0x82, 0xA0], 932).as_deref(), Some("あ"));
}

#[test]
fn missing_game_process_reports_failed_to_start() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("missing-java-process");
    let command = Command::new(path);
    let states = std::cell::RefCell::new(Vec::new());
    let error = run_game(command, File::create(directory.path().join("test.log"))?,
        &AtomicBool::new(false), &|_| {}, &|state| states.borrow_mut().push(state), None).unwrap_err();
    assert!(error.to_string().contains("Start Minecraft Java process"));
    assert_eq!(states.into_inner(), [GameProcessState::FailedToStart]);
    Ok(())
}

#[test]
fn test_fabric_loader_sorting() {
    let mut entries = vec![
        LoaderVersionEntry {
            loader: LoaderVersion {
                version: "0.10.6+build.214".into(),
                stable: Some(true),
            },
        },
        LoaderVersionEntry {
            loader: LoaderVersion {
                version: "0.16.10".into(),
                stable: Some(true),
            },
        },
        LoaderVersionEntry {
            loader: LoaderVersion {
                version: "0.20.1".into(),
                stable: Some(true),
            },
        },
        LoaderVersionEntry {
            loader: LoaderVersion {
                version: "0.21.0-beta.1".into(),
                stable: Some(false),
            },
        },
    ];

    sort_loader_version_entries(&mut entries);

    let versions: Vec<_> = entries.into_iter().map(|e| e.loader.version).collect();
    // Stable versions first, newest semver first:
    // 0.20.1 > 0.16.10 > 0.10.6+build.214, followed by unstable beta
    assert_eq!(
        versions,
        vec!["0.20.1", "0.16.10", "0.10.6+build.214", "0.21.0-beta.1"]
    );
}

#[test]
fn test_neoforge_and_forge_parsers() {
    let sample_xml = r#"
        <metadata>
          <versioning>
            <versions>
              <version>26.3.0.115</version>
              <version>26.3.0.117</version>
              <version>26.3.0.116</version>
              <version>21.1.180</version>
              <version>47.1.2</version>
            </versions>
          </versioning>
        </metadata>
    "#;
    let parsed = parse_maven_metadata_versions(sample_xml);
    assert_eq!(
        parsed,
        vec!["26.3.0.115", "26.3.0.117", "26.3.0.116", "21.1.180", "47.1.2"]
    );

    assert!(neoforge_version_matches("26.3.0.117", "26.3"));
    assert!(!neoforge_version_matches("21.1.180", "26.3"));
    assert!(neoforge_version_matches("21.1.180", "1.21.1"));
    assert!(neoforge_version_matches("47.1.2", "1.20.1"));

    // Forge filtering and recommended prioritization
    let forge_xml_versions = vec![
        "26.3-66.1.5".to_string(),
        "26.3-66.1.9".to_string(),
        "26.3-66.1.8".to_string(),
        "1.20.1-47.4.29".to_string(),
    ];
    let filtered = filter_forge_versions(&forge_xml_versions, "26.3", Some("66.1.8"));
    // 66.1.8 recommended first, followed by semver descending (66.1.9, 66.1.5)
    assert_eq!(filtered, vec!["66.1.8", "66.1.9", "66.1.5"]);
}

#[test]
fn test_liteloader_manifest_parsing() {
    let json = r#"{
        "versions": {
            "1.12.2": {
                "snapshots": {
                    "com.mumfrey:liteloader": {
                        "hash1": { "version": "1.12.2-SNAPSHOT" },
                        "latest": { "version": "1.12.2-SNAPSHOT" }
                    }
                }
            }
        }
    }"#;
    let manifest: LiteLoaderManifest = serde_json::from_str(json).unwrap();
    assert!(manifest.versions.contains_key("1.12.2"));
    assert!(!manifest.versions.contains_key("26.3"));
}

#[test]
fn loader_version_details_extracts_metadata_and_enriches_from_meta() {
    // Fabric / Quilt direct entries: stable -> release & recommended on newest stable
    let fabric_entries = vec![
        LoaderVersionEntry {
            loader: LoaderVersion {
                version: "0.21.0-beta.1".into(),
                stable: Some(false),
            },
        },
        LoaderVersionEntry {
            loader: LoaderVersion {
                version: "0.16.10".into(),
                stable: Some(true),
            },
        },
        LoaderVersionEntry {
            loader: LoaderVersion {
                version: "0.20.1".into(),
                stable: Some(true),
            },
        },
    ];
    let fabric_info = direct_loader_infos_from_entries(fabric_entries);
    assert_eq!(fabric_info.len(), 3);
    assert_eq!(fabric_info[0].version, "0.20.1");
    assert_eq!(fabric_info[0].kind, "release");
    assert!(fabric_info[0].recommended);
    assert_eq!(fabric_info[1].version, "0.16.10");
    assert!(!fabric_info[1].recommended);
    assert_eq!(fabric_info[2].version, "0.21.0-beta.1");
    assert_eq!(fabric_info[2].kind, "beta");

    // LiteLoader manifest extracts timestamp -> ISO date & stream -> kind
    let ll_json = r#"{
        "versions": {
            "1.12.2": {
                "snapshots": {
                    "com.mumfrey:liteloader": {
                        "hash1": {
                            "version": "1.12.2-SNAPSHOT",
                            "timestamp": "1511880271",
                            "stream": "SNAPSHOT"
                        }
                    }
                }
            }
        }
    }"#;
    let ll_manifest: LiteLoaderManifest = serde_json::from_str(ll_json).unwrap();
    let ll_infos = liteloader_infos_from_manifest(&ll_manifest, "1.12.2");
    assert_eq!(ll_infos.len(), 1);
    assert_eq!(ll_infos[0].version, "1.12.2-SNAPSHOT");
    assert_eq!(ll_infos[0].kind, "snapshot");
    assert!(ll_infos[0].release_time.starts_with("2017-11-28"));

    // Meta enrichment populates release_time, kind, and promoted recommended without dropping direct builds
    let direct = vec![
        LoaderVersionInfo {
            version: "26.3.0.117".into(),
            release_time: String::new(),
            kind: String::new(),
            recommended: false,
        },
        LoaderVersionInfo {
            version: "26.3.0.116".into(),
            release_time: String::new(),
            kind: String::new(),
            recommended: false,
        },
    ];
    let meta = vec![crate::meta::MetaVersionEntry {
        version: "26.3.0.116".into(),
        recommended: true,
        release_time: Some("2026-09-16T08:00:00+00:00".into()),
        kind: "release".into(),
        requires: Vec::new(),
        sha256: None,
    }];
    let merged = enrich_loader_versions_with_meta(direct, &meta);
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0].version, "26.3.0.116");
    assert!(merged[0].recommended);
    assert_eq!(merged[0].release_time, "2026-09-16T08:00:00+00:00");
    assert_eq!(merged[0].kind, "release");
    assert_eq!(merged[1].version, "26.3.0.117");
}

#[test]
fn windows_java_executable_prefers_javaw_when_available() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let jdk = temp.path().join("jdk");
    let bin = jdk.join("bin");
    fs::create_dir_all(&bin)?;

    #[cfg(windows)]
    {
        let java_exe = bin.join("java.exe");
        let javaw_exe = bin.join("javaw.exe");
        fs::write(&java_exe, b"java")?;
        fs::write(&javaw_exe, b"javaw")?;
        let canonical_javaw = javaw_exe.canonicalize()?;

        let only_java_dir = temp.path().join("only_java");
        fs::create_dir_all(&only_java_dir)?;
        let only_java = only_java_dir.join("java.exe");
        fs::write(&only_java, b"java")?;

        let custom_dir = temp.path().join("custom");
        fs::create_dir_all(&custom_dir)?;
        let recorder = custom_dir.join("java-recorder.exe");
        fs::write(&recorder, b"recorder")?;
        fs::write(custom_dir.join("javaw.exe"), b"javaw")?;

        assert_eq!(
            java_executable_with_path("", None)?,
            Path::new(DEFAULT_JAVA_EXECUTABLE)
        );
        assert_eq!(DEFAULT_JAVA_EXECUTABLE, "javaw");
        assert_eq!(
            java_executable_with_path("", Some(bin.as_os_str()))?,
            canonical_javaw
        );
        assert_eq!(
            java_executable_with_path("", Some(only_java_dir.as_os_str()))?,
            Path::new("java")
        );
        assert_eq!(
            java_executable_with_path("java", Some(bin.as_os_str()))?,
            canonical_javaw
        );
        assert_eq!(
            java_executable_with_path("JAVA.EXE", Some(bin.as_os_str()))?,
            canonical_javaw
        );
        assert_eq!(
            java_executable_with_path("javaw", Some(bin.as_os_str()))?,
            canonical_javaw
        );
        assert_eq!(
            java_executable_with_path("JAVAW.EXE", Some(bin.as_os_str()))?,
            canonical_javaw
        );

        let mixed_path = std::env::join_paths([&only_java_dir, &bin])?;
        assert_eq!(
            java_executable_with_path("", Some(&mixed_path))?,
            Path::new("java")
        );
        assert_eq!(
            java_executable_with_path("java", Some(&mixed_path))?,
            Path::new("java")
        );
        assert_eq!(
            java_executable_with_path("javaw", Some(&mixed_path))?,
            Path::new("java")
        );
        assert_eq!(
            java_executable_with_path("javaw", Some(only_java_dir.as_os_str()))?,
            Path::new("java")
        );

        assert_eq!(
            graphical_java_executable(java_exe.clone()),
            javaw_exe
        );
        assert_eq!(
            graphical_java_executable(recorder.clone()),
            recorder
        );
        assert_eq!(
            java_executable_with_path(jdk.to_str().unwrap(), None)?,
            canonical_javaw
        );
        assert_eq!(
            java_executable_with_path(java_exe.to_str().unwrap(), None)?,
            canonical_javaw
        );
        assert_eq!(
            java_executable_with_path(bin.join("JAVA.EXE").to_str().unwrap(), None)?,
            canonical_javaw
        );
        assert_eq!(
            java_executable_with_path(only_java.to_str().unwrap(), None)?,
            only_java.canonicalize()?
        );
        assert_eq!(
            java_executable_with_path(recorder.to_str().unwrap(), None)?,
            recorder.canonicalize()?
        );

        fs::remove_file(&javaw_exe)?;
        assert_eq!(
            java_executable_with_path(jdk.to_str().unwrap(), None)?,
            java_exe.canonicalize()?
        );
    }

    #[cfg(not(windows))]
    {
        let java_bin = bin.join("java");
        fs::write(&java_bin, b"java")?;
        assert_eq!(DEFAULT_JAVA_EXECUTABLE, "java");
        assert_eq!(
            java_executable_with_path("", Some(bin.as_os_str()))?,
            Path::new("java")
        );
        assert_eq!(
            java_executable_with_path("java", Some(bin.as_os_str()))?,
            Path::new("java")
        );
        assert_eq!(
            java_executable_with_path(jdk.to_str().unwrap(), None)?,
            java_bin.canonicalize()?
        );
        assert_eq!(
            graphical_java_executable(java_bin.clone()),
            java_bin
        );
    }

    Ok(())
}

#[cfg(windows)]
#[test]
fn select_launch_java_upgrades_discovered_java_to_sibling_javaw() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let bin = temp.path().join("bin");
    fs::create_dir_all(&bin)?;
    let java_exe = bin.join("java.exe");
    let javaw_exe = bin.join("javaw.exe");
    fs::write(&java_exe, b"java")?;
    fs::write(&javaw_exe, b"javaw")?;

    let settings = LaunchSettings {
        java: temp.path().join("missing.exe").to_string_lossy().into_owned(),
        min_mb: 512,
        max_mb: 1024,
        jvm_args: String::new(),
        ignore_java_compatibility: false,
        java_search_root: Some(temp.path().to_owned()),
        autodownload_java: false,
        target: None,
        commands: LaunchCommands::default(),
        environment: BTreeMap::new(),
        demo: false,
        window_size: None,
        window_maximized: false,
        ..Default::default()
    };
    let cancelled = AtomicBool::new(false);
    let selected = select_launch_java_with(
        JavaSelection {
            configured: Path::new(&settings.java),
            required: 21,
            compatible_majors: &[21],
            settings: &settings,
        },
        &cancelled,
        &|_| {},
        |_, _| {
            vec![crate::java_detector::JavaRuntime {
                path: java_exe.clone(),
                version: "21.0.5".into(),
                major_version: 21,
                arch: "amd64".into(),
                vendor: "Fixture".into(),
            }]
        },
        |_, _| Ok(None),
        |executable, required, _| {
            if executable.ends_with("missing.exe") {
                bail!("missing")
            }
            Ok(super::launch::LaunchJava {
                automatic: false,
                executable: executable.to_path_buf(),
                platform: Platform {
                    name: "windows",
                    arch: "amd64".into(),
                    version: "10.0".into(),
                },
                major_version: required,
                bits: Some(64),
                version: format!("{required}.0.1"),
                vendor: "Fixture".into(),
            })
        },
    )?;
    assert_eq!(selected.executable, javaw_exe);
    Ok(())
}

#[test]
fn discord_detection_flag_only_added_when_main_class_signature_is_missing() {
    let empty: [String; 0] = [];
    let empty_os: [std::ffi::OsString; 0] = [];
    assert_eq!(
        discord_detection_jvm_arg(
            &empty,
            &empty,
            &empty_os,
            "net.minecraft.client.main.Main",
            &empty,
        ),
        None
    );

    for main_class in [
        "net.fabricmc.loader.impl.launch.knot.KnotClient",
        "org.quiltmc.loader.impl.launch.knot.KnotClient",
        "cpw.mods.bootstraplauncher.BootstrapLauncher",
        "net.minecraft.launchwrapper.Launch",
        "net.minecraft.client.MinecraftApplet",
    ] {
        assert_eq!(
            discord_detection_jvm_arg(&empty, &empty, &empty_os, main_class, &empty),
            Some("-Ddiscordfix=net.minecraft.client.main.Main"),
            "{main_class}"
        );
    }

    assert_eq!(
        discord_detection_jvm_arg(
            &["-Ddiscordfix=net.minecraft.client.main.Main".into()],
            &empty,
            &empty_os,
            "net.fabricmc.loader.impl.launch.knot.KnotClient",
            &empty,
        ),
        None
    );
    assert_eq!(
        discord_detection_jvm_arg(
            &empty,
            &["-Dcustom=net.minecraft.client.main.Main".into()],
            &empty_os,
            "net.fabricmc.loader.impl.launch.knot.KnotClient",
            &empty,
        ),
        None
    );
    assert_eq!(
        discord_detection_jvm_arg(
            &empty,
            &empty,
            &[std::ffi::OsString::from("-Dloader=net.minecraft.client.main.Main")],
            "cpw.mods.bootstraplauncher.BootstrapLauncher",
            &empty,
        ),
        None
    );
    assert_eq!(
        discord_detection_jvm_arg(
            &empty,
            &empty,
            &empty_os,
            "net.minecraft.launchwrapper.Launch",
            &["--mainClass=net.minecraft.client.main.Main".into()],
        ),
        None
    );
}

#[test]
fn strips_windows_verbatim_prefixes_in_paths_and_jvm_args() {
    #[cfg(windows)]
    {
        assert_eq!(
            crate::instances::components::strip_windows_verbatim(PathBuf::from(
                r"\\?\C:\Users\Player\AppData\Roaming\PrismRust"
            )),
            PathBuf::from(r"C:\Users\Player\AppData\Roaming\PrismRust")
        );
        assert_eq!(
            crate::instances::components::strip_windows_verbatim(PathBuf::from(
                r"\\?\UNC\server\share\instances"
            )),
            PathBuf::from(r"\\server\share\instances")
        );
        assert_eq!(
            super::launch::strip_verbatim_prefix_in_arg(
                r"-Dforgewrapper.librariesDir=\\?\C:\Prism\libraries"
            ),
            r"-Dforgewrapper.librariesDir=C:\Prism\libraries"
        );
    }
    #[cfg(not(windows))]
    {
        assert_eq!(
            crate::instances::components::strip_windows_verbatim(PathBuf::from("/tmp/prism")),
            PathBuf::from("/tmp/prism")
        );
    }
}

#[test]
fn java_compatibility_supports_multiple_majors_pinned_paths_and_autodownload_without_discovery() -> Result<()> {
    let majors = super::launch::compatible_java_majors(16, &[]);
    assert_eq!(majors, vec![16, 17]);
    assert!(super::launch::java_compatibility_warning_for_majors(17, &majors, 16, false)?.is_none());
    assert!(super::launch::java_compatibility_warning_for_majors(17, &[17, 21], 17, false)?.is_none());
    assert!(super::launch::java_compatibility_warning_for_majors(21, &[17, 21], 17, false)?.is_none());
    assert!(super::launch::java_compatibility_warning_for_majors(8, &[17, 21], 17, false).is_err());

    let root = tempfile::tempdir()?;
    let pinned_bin = root.path().join("pinned-java");
    fs::write(&pinned_bin, b"stub")?;
    let configured_bin = root.path().join("configured-java");
    fs::write(&configured_bin, b"stub")?;
    let mut settings = LaunchSettings {
        java: configured_bin.to_string_lossy().into_owned(),
        java_search_root: Some(root.path().to_path_buf()),
        autodiscover_java: false,
        autodownload_java: true,
        pinned_java_paths: BTreeMap::from([(21, pinned_bin.to_string_lossy().into_owned())]),
        ..Default::default()
    };

    let selected_pinned = select_launch_java_with(
        JavaSelection {
            configured: Path::new(&settings.java),
            required: 21,
            compatible_majors: &[21],
            settings: &settings,
        },
        &AtomicBool::new(false),
        &|_| {},
        |_, _| panic!("discovery must not run when autodiscover_java is false"),
        |_, _| Ok(None),
        |path, _, _| {
            if path.ends_with("pinned-java") || path == configured_bin {
                Ok(super::launch::LaunchJava {
                    automatic: false,
                    executable: path.to_path_buf(),
                    platform: super::models::Platform {
                        name: "windows",
                        arch: "x86_64".into(),
                        version: "10".into(),
                    },
                    major_version: 21,
                    bits: Some(64),
                    version: "21.0.1".into(),
                    vendor: "Fixture".into(),
                })
            } else {
                anyhow::bail!("missing")
            }
        },
    )?;
    assert!(selected_pinned.automatic);
    assert_eq!(selected_pinned.executable, pinned_bin.canonicalize()?);

    settings.instance_java_override = true;
    let manual = select_launch_java_with(
        JavaSelection {
            configured: &configured_bin,
            required: 21,
            compatible_majors: &[21],
            settings: &settings,
        },
        &AtomicBool::new(false),
        &|_| {},
        |_, _| panic!("manual Java must bypass discovery"),
        |_, _| panic!("manual Java must bypass installation"),
        |path, _, _| {
            assert_eq!(path, configured_bin);
            Ok(super::launch::LaunchJava {
                automatic: false,
                executable: path.to_path_buf(),
                platform: Platform { name: "windows", arch: "x86_64".into(), version: "10".into() },
                major_version: 21,
                bits: Some(64),
                version: "21.0.1".into(),
                vendor: "Fixture".into(),
            })
        },
    )?;
    assert!(!manual.automatic);

    settings.instance_java_override = false;
    settings.pinned_java_paths.clear();
    let downloaded_bin = root.path().join("managed-java-21");
    fs::write(&downloaded_bin, b"stub")?;
    let mut download_ran = false;
    let selected_downloaded = select_launch_java_with(
        JavaSelection {
            configured: Path::new(&settings.java),
            required: 21,
            compatible_majors: &[21],
            settings: &settings,
        },
        &AtomicBool::new(false),
        &|_| {},
        |_, _| panic!("discovery must not run when autodiscover_java is false"),
        |_, _| {
            download_ran = true;
            Ok(Some(crate::java_detector::JavaRuntime {
                path: downloaded_bin.clone(),
                major_version: 21,
                version: "21.0.5".into(),
                vendor: "Eclipse Adoptium".into(),
                arch: "amd64".into(),
            }))
        },
        |path, _, _| {
            if path == downloaded_bin {
                Ok(super::launch::LaunchJava {
                    automatic: false,
                    executable: path.to_path_buf(),
                    platform: super::models::Platform {
                        name: "windows",
                        arch: "x86_64".into(),
                        version: "10".into(),
                    },
                    major_version: 21,
                    bits: Some(64),
                    version: "21.0.1".into(),
                    vendor: "Fixture".into(),
                })
            } else {
                anyhow::bail!("missing")
            }
        },
    )?;
    assert!(download_ran);
    assert_eq!(selected_downloaded.major_version, 21);
    Ok(())
}

#[test]
fn platform_jvm_workarounds_follow_traits_and_lwjgl_generation() {
    use super::launch::apply_platform_jvm_args;
    let platform = |name| super::models::Platform { name, arch: "x86_64".into(), version: String::new() };
    let mut jvm = Vec::new();
    let traits = ["FirstThreadOnMacOS".into()];
    apply_platform_jvm_args(&platform("osx"), &traits, false, || panic!("xrandr is Linux-only"), &mut jvm);
    apply_platform_jvm_args(&platform("osx"), &traits, false, || false, &mut jvm);
    assert_eq!(jvm, ["-XstartOnFirstThread"]);
    jvm.clear();
    apply_platform_jvm_args(&platform("windows"), &[], false, || false, &mut jvm);
    assert_eq!(jvm, ["-XX:HeapDumpPath=MojangTricksIntelDriversForPerformance_javaw.exe_minecraft.exe.heapdump"]);
    jvm.clear();
    apply_platform_jvm_args(&platform("linux"), &[], false, || panic!("LWJGL3 does not require xrandr"), &mut jvm);
    apply_platform_jvm_args(&platform("linux"), &[], true, || true, &mut jvm);
    assert!(jvm.is_empty());
    apply_platform_jvm_args(&platform("linux"), &[], true, || false, &mut jvm);
    assert_eq!(jvm, ["-DLWJGL_DISABLE_XRANDR=true"]);
}

#[test]
fn detects_pre_1_6_applets_and_parses_liteloader_and_patch_overrides() -> Result<()> {
    let make_details = |id: &str, asset_id: &str, mc_args: Option<&str>| {
        super::models::VersionDetails {
            id: id.into(),
            kind: "release".into(),
            main_class: "net.minecraft.launchwrapper.Launch".into(),
            java_version: None,
            asset_index: super::models::AssetIndexDownload {
                id: asset_id.into(),
                file: super::models::Download {
                    sha1: String::new(),
                    size: 0,
                    url: "https://launchermeta.mojang.com/index.json".into(),
                },
            },
            downloads: super::models::GameDownloads {
                client: super::models::Download {
                    sha1: String::new(),
                    size: 0,
                    url: "https://launcher.mojang.com/client.jar".into(),
                },
            },
            libraries: Vec::new(),
            arguments: None,
            minecraft_arguments: mc_args.map(str::to_owned),
            logging: None,
            prism: Default::default(),
        }
    };
    let mut empty_components = super::models::LaunchComponents {
        loader: None,
        lite_loader: None,
        runtime_libraries: Vec::new(),
        extra_jvm_args: Vec::new(),
        agents: Vec::new(),
        patch_overrides: Default::default(),
    };
    assert!(super::launch::is_legacy_applet(
        &make_details("1.5.1", "pre-1.6", Some("--username ${auth_player_name}")),
        &empty_components
    ));
    assert!(super::launch::is_legacy_applet(
        &make_details("b1.7.3", "pre-1.6", Some("--username ${auth_player_name}")),
        &empty_components
    ));
    assert!(!super::launch::is_legacy_applet(
        &make_details("1.6.4", "legacy", Some("--username ${auth_player_name}")),
        &empty_components
    ));
    empty_components.patch_overrides.main_class = Some("org.example.CustomMain".into());
    assert!(!super::launch::is_legacy_applet(
        &make_details("1.5.2", "pre-1.6", None),
        &empty_components
    ));
    empty_components.patch_overrides.main_class = None;
    empty_components.loader = Some((MinecraftLoader::Forge, "fixture".into()));
    for version in ["1.3.2", "1.4.7", "1.5.1", "1.5.2"] {
        assert!(super::launch::is_legacy_applet(
            &make_details(version, "legacy", Some("--tweakClass net.minecraft.launchwrapper.VanillaTweaker")),
            &empty_components
        ), "{version}");
    }
    assert!(!super::launch::is_legacy_applet(&make_details("1.6.4", "legacy", None), &empty_components));
    empty_components.loader = None;
    let liteloader_components = super::models::LaunchComponents {
        lite_loader: Some(super::models::LiteLoaderSelection { version: "1.12.2-SNAPSHOT".into(), local: false }),
        ..empty_components
    };
    assert!(!super::launch::is_legacy_applet(
        &make_details("1.5.2", "pre-1.6", None),
        &liteloader_components
    ));

    assert!(matches!(
        MinecraftLoader::from_uid("com.mumfrey.liteloader"),
        Some(MinecraftLoader::LiteLoader)
    ));
    let raw_liteloader = serde_json::json!({
        "formatVersion": 1,
        "uid": "com.mumfrey.liteloader",
        "version": "1.12.2-SNAPSHOT",
        "mainClass": "net.minecraft.launchwrapper.Launch",
        "+tweakers": ["com.mumfrey.liteloader.launch.LiteLoaderTweaker"],
        "requires": [{"uid": "net.minecraft", "equals": "1.12.2"}],
        "libraries": [
            {"name": "com.mumfrey:liteloader:1.12.2-SNAPSHOT", "url": "http://dl.liteloader.com/versions/"},
            {"name": "net.minecraft:launchwrapper:1.12"}
        ]
    });
    let checksum = "65e5d1733e1a2e5ab5050db466aae4da";
    let profile = super::loaders::build_liteloader_profile(
        "1.12.2",
        "1.12.2-SNAPSHOT",
        &raw_liteloader,
        || Some(checksum.to_owned()),
    )?;
    assert_eq!(profile.main_class, "net.minecraft.launchwrapper.Launch");
    assert_eq!(profile.libraries.len(), 2);
    assert_eq!(profile.libraries[0].md5.as_deref(), Some(checksum));
    assert_eq!(
        profile.libraries[0].url,
        "https://dl.liteloader.com/versions/"
    );

    let root = tempfile::tempdir()?;
    let store = crate::instances::Store::new(root.path().to_path_buf())?;
    let instance = store.create("Custom Test", "", "1.12.2", "")?;
    fs::write(
        instance.path.join("mmc-pack.json"),
        serde_json::to_vec(&serde_json::json!({
            "formatVersion": 1,
            "components": [
                {"uid": "net.minecraft", "version": "1.12.2"},
                {"uid": "net.fabricmc.intermediary", "version": "1.12.2"},
                {"uid": "net.fabricmc.fabric-loader", "version": "0.16.10"},
                {"uid": "org.example.custom", "cachedName": "Custom"}
            ]
        }))?,
    )?;
    fs::create_dir_all(instance.path.join("patches"))?;
    fs::write(
        instance.path.join("patches").join("org.example.custom.json"),
        serde_json::to_vec(&serde_json::json!({
            "formatVersion": 1,
            "uid": "org.example.custom",
            "mainClass": "org.example.CustomMain",
            "+tweakers": ["org.example.Tweaker"],
            "+traits": ["legacyServices"],
            "compatibleJavaMajors": [8, 17]
        }))?,
    )?;
    let components = super::launch::launch_components(&instance)?;
    assert_eq!(
        components.patch_overrides.main_class.as_deref(),
        Some("org.example.CustomMain")
    );
    assert_eq!(
        components.patch_overrides.tweakers,
        vec!["org.example.Tweaker".to_owned()]
    );
    assert_eq!(
        components.patch_overrides.traits,
        vec!["legacyServices".to_owned()]
    );
    assert_eq!(components.patch_overrides.compatible_java_majors, vec![8, 17]);

    let native_al = root.path().join("openal.dll");
    fs::write(&native_al, b"stub")?;
    let work_settings = LaunchSettings {
        online_fixes: true,
        native_openal: Some(native_al.clone()),
        ..Default::default()
    };
    let mut jvm = Vec::new();
    super::launch::apply_workaround_jvm_args(&work_settings, 17, true, true, &mut jvm, &|_| {});
    assert!(jvm.iter().any(|a| a == "-Dfml.ignoreInvalidMinecraftCertificates=true"));
    assert!(jvm.iter().any(|a| a == "-Dfml.ignorePatchDiscrepancies=true"));
    assert!(jvm.windows(2).any(|w| w == ["--add-opens", "java.base/java.net=ALL-UNNAMED"]));
    assert!(jvm.iter().any(|a| a == &format!("-Dorg.lwjgl.openal.libname={}", native_al.display())));

    store.record_launch_started(&instance, 1_700_000_000_000)?;
    store.record_session_finished(&instance, 42)?;
    store.record_session_finished(&instance, 18)?;
    let reloaded = store
        .list()?
        .into_iter()
        .find(|i| i.id == instance.id)
        .unwrap();
    assert_eq!(reloaded.last_launch_time, 1_700_000_000_000);
    assert_eq!(reloaded.last_time_played, 18);
    assert_eq!(reloaded.total_time_played, 60);
    Ok(())
}

#[test]
fn online_msa_launch_passes_tokens_skips_local_skin_server_and_redacts_logs() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = crate::instances::Store::new(root.path().to_path_buf())?;
    let version = "msa-fixture";
    let instance = store.create("OnlineMSA", "", version, "grass")?;
    let version_dir = store.root.join("versions").join(version);
    let indexes = store.root.join("assets").join("indexes");
    fs::create_dir_all(&version_dir)?;
    fs::create_dir_all(&indexes)?;

    let asset_index = br#"{"objects":{}}"#;
    fs::write(indexes.join("msa-assets.json"), asset_index)?;
    let client_bytes = b"Disposable msa client fixture";
    fs::write(version_dir.join(format!("{version}.jar")), client_bytes)?;
    let metadata = serde_json::to_vec(&serde_json::json!({
        "id": version,
        "type": "release",
        "mainClass": "fixture.Minecraft",
        "javaVersion": { "majorVersion": 21 },
        "assetIndex": {
            "id": "msa-assets",
            "url": "https://piston-meta.mojang.com/msa-assets.json",
            "sha1": format!("{:x}", Sha1::digest(asset_index)),
            "size": asset_index.len()
        },
        "downloads": {
            "client": {
                "url": "https://piston-data.mojang.com/msa-client.jar",
                "sha1": format!("{:x}", Sha1::digest(client_bytes)),
                "size": client_bytes.len()
            }
        },
        "libraries": [],
        "minecraftArguments": "--username ${auth_player_name} --uuid ${auth_uuid} --accessToken ${auth_access_token} --session ${auth_session} --userType ${user_type} --xuid ${auth_xuid}"
    }))?;
    fs::write(version_dir.join(format!("{version}.json")), &metadata)?;
    fs::write(
        store.root.join("versions/version_manifest_v2.json"),
        serde_json::to_vec(&serde_json::json!({
            "versions": [{
                "id": version,
                "type": "release",
                "url": "https://piston-meta.mojang.com/msa-version.json",
                "sha1": format!("{:x}", Sha1::digest(&metadata))
            }]
        }))?,
    )?;

    let stub_src = root.path().join("msa_stub.rs");
    fs::write(
        &stub_src,
        r#"
use std::{env, fs, io::Write};
fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "-XshowSettings:properties") {
        eprintln!("java.version = 21.0.1\njava.vendor = Prism fixture\nos.arch = x86_64");
        return;
    }
    if args.first().is_some_and(|arg| arg == "--hook") {
        println!("Hook OnlinePlayer secret-msa-jwt 11223344556677889900aabbccddeeff");
        return;
    }
    let _ = fs::write("msa.argv", args.join("\0") + "\0");
    println!("Auth line: token:secret-msa-jwt:11223344556677889900aabbccddeeff access=secret-msa-jwt uuid=11223344556677889900aabbccddeeff");
    let _ = std::io::stdout().flush();
}
"#,
    )?;
    let java = root.path().join(format!("msa-stub{}", std::env::consts::EXE_SUFFIX));
    let compiler = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    ensure!(Command::new(compiler).arg(&stub_src).arg("-o").arg(&java).status()?.success());

    let settings = LaunchSettings {
        java: java.to_string_lossy().into_owned(),
        min_mb: 512,
        max_mb: 1024,
        ignore_java_compatibility: true,
        commands: super::LaunchCommands {
            pre_launch: format!("{} --hook", super::custom_commands::quote_argument(&java.to_string_lossy())),
            ..Default::default()
        },
        ..Default::default()
    };
    let session = Session {
        username: "OnlinePlayer".into(),
        uuid: "11223344556677889900aabbccddeeff".into(),
        access_token: "secret-msa-jwt".into(),
        session: "token:secret-msa-jwt:11223344556677889900aabbccddeeff".into(),
        user_type: "msa".into(),
        skin: Some(crate::minecraft::LaunchSkin {
            skin_png: vec![137, 80, 78, 71, 13, 10, 26, 10],
            skin_sha256: "a".repeat(64),
            slim: true,
            cape_png: None,
            cape_sha256: None,
        }),
    };
    let notified = std::sync::Mutex::new(Vec::<String>::new());
    let claimed = AtomicBool::new(false);
    super::launch_with_progress(
        &store.root,
        &instance,
        &settings,
        &session,
        super::LaunchChecks {
            claim: &|claimed_session| {
                assert_eq!(claimed_session, &session);
                let lines = notified.lock().unwrap();
                assert!(lines.iter().any(|line| line.starts_with("Java is version ")));
                assert!(lines.iter().any(|line| line.starts_with("Hook <PROFILE NAME>")));
                assert!(!lines.iter().any(|line| line.contains("Checking Minecraft client")));
                claimed.store(true, Ordering::Release);
                Ok(())
            },
            memory: &|| {
                assert!(claimed.load(Ordering::Acquire));
                assert!(notified.lock().unwrap().iter().any(|line| line == "Scanning mod folders…"));
                Ok(None)
            },
        },
        &AtomicBool::new(false),
        |line| notified.lock().unwrap().push(line),
        |_| {},
        Some(crate::system::progress::TaskProgress::noop()),
    )?;

    let raw_argv = fs::read(instance.game_dir().join("msa.argv"))?;
    let argv: Vec<_> = std::str::from_utf8(&raw_argv)?.split_terminator('\0').collect();
    assert!(argv.windows(2).any(|w| w == ["--accessToken", "secret-msa-jwt"]), "{argv:?}");
    assert!(argv.windows(2).any(|w| w == ["--userType", "msa"]), "{argv:?}");
    assert!(argv.windows(2).any(|w| w == ["--xuid", ""]), "{argv:?}");
    assert!(
        !argv.iter().any(|a| a.starts_with("-Dminecraft.api.discovery.host=")),
        "LocalSkinServer must be skipped for online MSA sessions: {argv:?}"
    );

    let log_text = fs::read_to_string(instance.path.join("prism-rust-launch.log"))?;
    for line in [
        "Launched instance in online mode",
        "login.microsoftonline.com resolves to:",
        "session.minecraft.net resolves to:",
        "textures.minecraft.net resolves to:",
        "api.mojang.com resolves to:",
    ] {
        assert!(log_text.lines().any(|entry| entry == line), "Missing online diagnostic: {line}");
    }
    assert!(!log_text.contains("secret-msa-jwt"), "{log_text}");
    assert!(!log_text.contains("11223344556677889900aabbccddeeff"), "{log_text}");
    assert!(log_text.contains("<SESSION ID>"), "{log_text}");
    assert!(log_text.contains("<ACCESS TOKEN>"), "{log_text}");
    assert!(log_text.contains("<PROFILE ID>"), "{log_text}");
    assert!(log_text.contains("Hook <PROFILE NAME> <ACCESS TOKEN> <PROFILE ID>"), "{log_text}");

    let ui_lines = notified.lock().unwrap().join("\n");
    assert!(!ui_lines.contains("secret-msa-jwt"), "{ui_lines}");
    assert!(!ui_lines.contains("11223344556677889900aabbccddeeff"), "{ui_lines}");
    Ok(())
}
