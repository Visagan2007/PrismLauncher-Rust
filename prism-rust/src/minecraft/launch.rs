use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use tempfile::{NamedTempFile, TempDir};

use crate::forge::{prepare_forge, prepare_legacy_fml};
use crate::instances::{
    Instance, components::patch_jvm_agent_args, is_local_jar_mod, merge_local_jar_mods,
    resolve_jar_mods,
};
use crate::java_detector::{JavaRuntime, discover_java_runtimes, launch_java_properties};

use super::assets_libs::{
    allowed, allowed_with_features, check_cancelled, download, download_client, install_assets,
    install_libraries, install_log_configuration, read_json_file, segment, select_libraries,
};
use super::custom_commands::{CommandContext, CommandPhase};
use super::loaders::{read_loader_profile, version_details};
use super::log_format::{LogItem, LogParser};
use super::models::{
    Argument, ArgumentValue, Arguments, Components, LaunchComponents, LaunchSettings, LaunchTarget,
    Loader, Platform, ResolvedLaunchTarget, Session, VersionDetails,
};
use super::{DEFAULT_MINECRAFT_PORT, MAX_LOG_LINE, METADATA_LIMIT, OUTPUT_DRAIN_GRACE};
use super::{legacy_applet, legacy_lwjgl, server_lookup};

pub(crate) fn supports_world_join(root: &Path, version: &str) -> Result<bool> {
    let details = version_details(&download_client()?, root, version, &AtomicBool::new(false))?;
    let platform = Platform {
        name: platform_name()?,
        arch: std::env::consts::ARCH.into(),
        version: String::new(),
    };
    supports_quick_play(
        details.arguments.as_ref(),
        &platform,
        "is_quick_play_singleplayer",
    )
}

pub(crate) fn download_instance_files(
    root: &Path,
    instance: &Instance,
    cancelled: &AtomicBool,
    notify: impl Fn(String),
) -> Result<()> {
    check_cancelled(cancelled)?;
    let root = root.canonicalize().context("Open launcher data folder")?;
    let game_dir = instance.checked_game_dir()?;
    fs::create_dir_all(&game_dir).context("Create Minecraft folder")?;
    let components = launch_components(instance)?;
    let client = download_client()?;
    let platform = Platform {
        name: platform_name()?,
        arch: std::env::consts::ARCH.into(),
        version: String::new(),
    };
    let natives = tempfile::TempDir::new_in(&instance.path).context("Create temporary natives folder")?;
    notify(format!("Reading Minecraft {} metadata…", instance.version));
    let mut details = version_details(&client, &root, &instance.version, cancelled)?;
    let legacy_applet = details.id == "1.5.2"
        && components
            .loader
            .as_ref()
            .is_none_or(|(loader, _)| matches!(loader, Loader::Forge));
    if legacy_applet {
        details.libraries = legacy_lwjgl::libraries(&platform)?;
    }
    let cache = root.join("versions").join(segment(&details.id)?);
    let libraries = root.join("libraries");
    let assets = root.join("assets");
    let jar = cache.join(format!("{}.jar", details.id));
    notify("Downloading Minecraft client and libraries…".into());
    download(&client, &details.downloads.client, &jar, cancelled)
        .context("Install Minecraft client")?;
    let mut jar_mods = components.jar_mods;
    let base_jar = components.main_jar.unwrap_or(jar);
    let mut loader_profile = None;
    let mut forge_profile = None;
    if !legacy_applet
        && let Some((loader, version)) = components.loader
    {
        notify(format!("Checking {} {version} libraries…", loader.name()));
        if let Some(forge) = loader.forge_loader() {
            forge_profile = Some(prepare_forge(
                forge,
                &version,
                &details.id,
                &libraries,
                &base_jar,
                cancelled,
            )?);
        } else {
            loader_profile = Some(read_loader_profile(
                &client,
                &root,
                loader,
                &details.id,
                &version,
                cancelled,
            )?);
        }
    } else if legacy_applet
        && let Some((Loader::Forge, version)) = &components.loader
    {
        let prepared = prepare_legacy_fml(version, &details.id, &libraries, &game_dir, cancelled)?;
        jar_mods.insert(0, prepared.jar_mod);
    }
    let _ = jar_mods;
    let selected_libraries = select_libraries(
        &details.libraries,
        loader_profile.as_ref(),
        forge_profile.as_ref(),
        &platform,
    )?;
    let _ = install_libraries(
        &client,
        selected_libraries,
        &platform,
        &libraries,
        natives.path(),
        cancelled,
    )?;
    notify("Downloading Minecraft assets…".into());
    let _ = install_assets(&client, &details.asset_index, &assets, &game_dir, cancelled)?;
    let _ = install_log_configuration(&client, details.logging.as_ref(), &assets, cancelled)?;
    notify("All instance files downloaded.".into());
    Ok(())
}

#[cfg(test)]
pub(super) fn launch(
    root: &Path,
    instance: &Instance,
    settings: &LaunchSettings,
    session: &Session,
    cancelled: &AtomicBool,
    notify: impl Fn(String),
) -> Result<()> {
    launch_with_game_state(root, instance, settings, session, cancelled, notify, |_| {})
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum GameProcessState {
    Started,
    Exited { success: bool },
}

pub(crate) fn launch_with_game_state(
    root: &Path,
    instance: &Instance,
    settings: &LaunchSettings,
    session: &Session,
    cancelled: &AtomicBool,
    notify: impl Fn(String),
    game_state: impl Fn(GameProcessState),
) -> Result<()> {
    launch_with_java_discovery(
        LaunchRequest {
            root,
            instance,
            settings,
            session,
        },
        cancelled,
        notify,
        game_state,
        discover_java_runtimes,
    )
}

pub(super) struct LaunchRequest<'a> {
    pub(super) root: &'a Path,
    pub(super) instance: &'a Instance,
    pub(super) settings: &'a LaunchSettings,
    pub(super) session: &'a Session,
}

pub(super) fn launch_with_java_discovery(
    request: LaunchRequest<'_>,
    cancelled: &AtomicBool,
    notify: impl Fn(String),
    game_state: impl Fn(GameProcessState),
    discover_java: impl FnOnce(&Path, &AtomicBool) -> Vec<JavaRuntime>,
) -> Result<()> {
    let LaunchRequest {
        root,
        instance,
        settings,
        session,
    } = request;
    ensure!(
        !session.username.trim().is_empty() && !session.uuid.trim().is_empty(),
        "Add an offline account before launching"
    );
    ensure!(
        settings.min_mb > 0 && settings.max_mb >= settings.min_mb,
        "Set a valid minimum and maximum Java memory allocation"
    );
    check_cancelled(cancelled)?;
    let mut configured_jvm_args =
        shlex::split(&settings.jvm_args).context("Invalid quoting in Java arguments")?;
    configured_jvm_args.extend([
        format!("-Xms{}m", settings.min_mb),
        format!("-Xmx{}m", settings.max_mb),
    ]);
    let root = root.canonicalize().context("Open launcher data folder")?;
    let instance_dir = instance
        .path
        .canonicalize()
        .context("Open instance folder")?;
    let game_dir = instance.checked_game_dir()?;
    fs::create_dir_all(&game_dir).context("Create Minecraft folder")?;
    let game_dir = game_dir.canonicalize().context("Open Minecraft folder")?;
    let target = settings
        .target
        .as_ref()
        .filter(|_| !settings.demo || instance.version != "1.5.2")
        .map(|target| resolve_launch_target(target, cancelled, &notify, server_lookup::lookup))
        .transpose()?;
    let configured_path = Path::new(settings.java.trim());
    let preload_java =
        java_executable(&settings.java).unwrap_or_else(|_| configured_path.to_owned());
    let log = NamedTempFile::new_in(&instance_dir)?
        .persist(instance_dir.join("prism-rust-launch.log"))
        .context("Create launch log")?;
    let hook = CommandContext {
        instance_name: &instance.name,
        instance_id: &instance.id,
        instance_dir: &instance_dir,
        game_dir: &game_dir,
        java: &preload_java,
        java_arguments: &configured_jvm_args,
        environment: &settings.environment,
    };
    let run_hook = |hook: &CommandContext<'_>, phase, input: &str| -> Result<()> {
        let mut output = &log;
        let mut write_error = None;
        let result = hook.run(phase, input, cancelled, |line| {
            if let Err(error) = writeln!(output, "{line}") {
                write_error.get_or_insert(error);
            }
            notify(line);
        });
        result?;
        if let Some(error) = write_error {
            return Err(error).context("Write custom command output");
        }
        Ok(())
    };
    run_hook(&hook, CommandPhase::PreLoad, &settings.commands.pre_load)?;
    let components = launch_components(instance)?;
    // The natives must outlive the game process, so they live outside the
    // preparation scope below.
    let natives = TempDir::new_in(&instance_dir).context("Create native library directory")?;
    // Everything only needed to prepare the launch (the HTTP client with its
    // runtime thread, connection pool and TLS state, the parsed version
    // metadata and the argument tables) is dropped when this block ends,
    // instead of being held for as long as the game keeps running.
    let (command, java) = {
        let client = download_client()?;

        notify(format!("Reading Minecraft {} metadata…", instance.version));
        let mut details = version_details(&client, &root, &instance.version, cancelled)?;
        let legacy_applet = details.id == "1.5.2"
            && components
                .loader
                .as_ref()
                .is_none_or(|(loader, _)| matches!(loader, Loader::Forge));
        let required_java = details.java_version.as_ref().map_or(8, |v| v.major_version);
        let java_component = details.java_version.as_ref().and_then(|v| v.component.as_deref());
        let configured_java = match java_executable(&settings.java) {
            Ok(java) => java,
            Err(_) if settings.java_search_root.is_some() => configured_path.to_owned(),
            Err(error) => return Err(error),
        };
        let LaunchJava {
            executable: java,
            platform,
            major_version,
            bits,
        } = select_launch_java(
            &configured_java,
            required_java,
            settings,
            cancelled,
            &notify,
            discover_java,
            |root, cancelled| install_launch_java(root, required_java, java_component, cancelled, &notify),
        )?;
        if java != configured_java {
            let message = format!("Using detected Java {major_version} at {}", java.display());
            writeln!(&log, "{message}").context("Write Java selection")?;
            notify(message);
        }
        if let Some(message) = java_compatibility_warning(
            major_version,
            required_java,
            settings.ignore_java_compatibility,
        )? {
            writeln!(&log, "{message}").context("Write Java compatibility warning")?;
            notify(message);
        }
        if bits == Some(32) && settings.max_mb > 2048 {
            let message = "Warning: Maximum memory exceeds 2048 MiB on 32-bit Java.";
            writeln!(&log, "{message}").context("Write Java memory warning")?;
            notify(message.into());
        }
        if legacy_applet {
            ensure!(
                components
                    .lwjgl2_version
                    .as_deref()
                    .is_none_or(|version| version == legacy_lwjgl::VERSION),
                "Minecraft 1.5.2 applet launch supports LWJGL {}",
                legacy_lwjgl::VERSION
            );
            // Prism's 1.5.2 component only supplies the game JAR and uses
            // its own LWJGL component. Mojang's current manifest uses LaunchWrapper.
            details.libraries = legacy_lwjgl::libraries(&platform)?;
        }
        let game_hook = CommandContext {
            java: &java,
            ..hook
        };
        run_hook(
            &game_hook,
            CommandPhase::PreLaunch,
            &settings.commands.pre_launch,
        )?;
        let cache = root.join("versions").join(segment(&details.id)?);
        let libraries = root.join("libraries");
        let assets = root.join("assets");
        let jar = cache.join(format!("{}.jar", details.id));
        notify("Checking Minecraft client and libraries…".into());
        download(&client, &details.downloads.client, &jar, cancelled)
            .context("Install Minecraft client")?;
        let mut jar_mods = components.jar_mods;
        if legacy_applet
            && let Some((Loader::Forge, version)) = &components.loader
        {
            notify(format!("Checking Forge {version} legacy FML libraries…"));
            let prepared =
                prepare_legacy_fml(version, &details.id, &libraries, &game_dir, cancelled)?;
            #[cfg(debug_assertions)]
            debug_assert_eq!(prepared.lib_dir, game_dir.join("lib"));
            jar_mods.insert(0, prepared.jar_mod);
        }
        let base_jar = components.main_jar.unwrap_or(jar);
        let client_jar = if jar_mods.is_empty() {
            base_jar
        } else {
            notify("Applying Minecraft jar mods…".into());
            let patched = natives.path().join("minecraft-patched.jar");
            merge_local_jar_mods(&base_jar, &patched, &jar_mods, cancelled)?;
            patched
        };
        let mut loader_profile = None;
        let mut forge_profile = None;
        if !legacy_applet
            && let Some((loader, version)) = components.loader
        {
            notify(format!("Checking {} {version} libraries…", loader.name()));
            if let Some(forge) = loader.forge_loader() {
                forge_profile = Some(prepare_forge(
                    forge,
                    &version,
                    &details.id,
                    &libraries,
                    &client_jar,
                    cancelled,
                )?);
            } else {
                loader_profile = Some(read_loader_profile(
                    &client,
                    &root,
                    loader,
                    &details.id,
                    &version,
                    cancelled,
                )?);
            }
        }
        let selected_libraries = select_libraries(
            &details.libraries,
            loader_profile.as_ref(),
            forge_profile.as_ref(),
            &platform,
        )?;
        let classpath = install_libraries(
            &client,
            selected_libraries,
            &platform,
            &libraries,
            natives.path(),
            cancelled,
        )?;
        let applet_jar = legacy_applet
            .then(|| legacy_applet::stage(natives.path()))
            .transpose()?;
        let classpath = applet_jar.into_iter().chain(classpath).chain([client_jar]);

        notify("Checking Minecraft assets…".into());
        let virtual_assets =
            install_assets(&client, &details.asset_index, &assets, &game_dir, cancelled)?;
        let classpath = std::env::join_paths(classpath).context("Build Minecraft classpath")?;
        let classpath = classpath.to_string_lossy();
        let game_assets = virtual_assets
            .as_deref()
            .unwrap_or(&assets)
            .to_string_lossy();
        let game_dir_text = game_dir.to_string_lossy();
        let assets_text = assets.to_string_lossy();
        let libraries_text = libraries.to_string_lossy();
        let natives_text = natives.path().to_string_lossy();
        let separator = if cfg!(windows) { ";" } else { ":" };
        let values = BTreeMap::from([
            ("auth_player_name", session.username.as_str()),
            ("auth_uuid", session.uuid.as_str()),
            ("auth_access_token", "0"),
            ("auth_session", "-"),
            ("auth_xuid", ""),
            ("clientid", ""),
            ("user_properties", "{}"),
            ("user_type", "legacy"),
            ("version_name", details.id.as_str()),
            ("version_type", details.kind.as_str()),
            ("game_directory", game_dir_text.as_ref()),
            ("game_assets", game_assets.as_ref()),
            ("assets_root", assets_text.as_ref()),
            ("assets_index_name", details.asset_index.id.as_str()),
            ("library_directory", libraries_text.as_ref()),
            ("natives_directory", natives_text.as_ref()),
            ("classpath", classpath.as_ref()),
            ("classpath_separator", separator),
            ("launcher_name", "prism-rust"),
            ("launcher_version", env!("CARGO_PKG_VERSION")),
        ]);

        let (mut jvm_args, mut game_args) = launch_arguments(&details, &platform, &values)?;
        let standard_window =
            details.arguments.is_some() || details.main_class == "net.minecraft.client.main.Main";
        let (main_class, loader_jvm) = if legacy_applet {
            (legacy_applet::MAIN_CLASS.to_owned(), Vec::new())
        } else if let Some(forge) = forge_profile {
            let loader_arguments = forge
                .game_arguments
                .iter()
                .map(|value| expand_values(value, &values))
                .collect::<Result<Vec<_>>>()?;
            if forge.append_game_arguments {
                game_args.extend(loader_arguments);
            } else {
                game_args = loader_arguments;
            }
            (forge.main_class, forge.jvm_args)
        } else if let Some(profile) = loader_profile {
            jvm_args.extend(interpolate(&profile.arguments.jvm, &platform, &values)?);
            game_args.extend(interpolate(&profile.arguments.game, &platform, &values)?);
            (profile.main_class, Vec::new())
        } else {
            (details.main_class, Vec::new())
        };
        if settings.demo {
            game_args.push("--demo".into());
        }
        if let Some((width, height)) = settings.window_size
            && standard_window
        {
            game_args.extend([
                "--width".into(),
                width.to_string(),
                "--height".into(),
                height.to_string(),
            ]);
        }
        if legacy_applet {
            game_args = legacy_applet::arguments(
                &instance.name,
                settings,
                session,
                target.as_ref(),
                game_args,
            );
        } else if let Some(target) = &target {
            append_target_arguments(
                &mut game_args,
                details.arguments.as_ref(),
                &platform,
                target,
            )?;
        }
        let log_arg =
            install_log_configuration(&client, details.logging.as_ref(), &assets, cancelled)?;
        check_cancelled(cancelled)?;
        let discord_arg = discord_detection_jvm_arg(
            &configured_jvm_args,
            &jvm_args,
            &loader_jvm,
            &main_class,
            &game_args,
        );
        let arguments = configured_jvm_args
            .iter()
            .cloned()
            .chain(components.extra_jvm_args)
            .chain(jvm_args)
            .chain(discord_arg.into_iter().map(str::to_owned))
            .map(std::ffi::OsString::from)
            .chain(loader_jvm)
            .chain(log_arg.into_iter().map(std::ffi::OsString::from))
            .chain([std::ffi::OsString::from(main_class)])
            .chain(game_args.into_iter().map(std::ffi::OsString::from));
        let mut command = game_hook.prepare_game(&settings.commands.wrapper, arguments)?;
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        notify(format!("Launching Minecraft {}…", details.id));
        (command, java)
    };
    run_game(command, log.try_clone()?, cancelled, &notify, &game_state)?;
    let game_hook = CommandContext {
        java: &java,
        ..hook
    };
    run_hook(
        &game_hook,
        CommandPhase::PostExit,
        &settings.commands.post_exit,
    )
}

fn launch_components(instance: &Instance) -> Result<LaunchComponents> {
    let pack: Components = read_json_file(&instance.path.join("mmc-pack.json"), METADATA_LIMIT)
        .context("Read instance components")?;
    let mut selected = None;
    let mut lwjgl2_version = None;
    let mut mappings_present = false;
    let mut jar_mods = Vec::new();
    for component in pack.components {
        if component.disabled {
            continue;
        }
        match component.uid.as_str() {
            "net.minecraft" | "org.lwjgl3" => {}
            "org.lwjgl" => lwjgl2_version = component.version,
            "net.fabricmc.intermediary" | "org.quiltmc.hashed" if component.dependency_only => {
                mappings_present = true
            }
            uid if is_local_jar_mod(uid) => jar_mods.push(component.uid),
            uid => {
                let Some(loader) = Loader::from_uid(uid) else {
                    if crate::instances::components::is_local_agent_uid(uid)
                        || is_custom_optional_uid(uid, &instance.path)
                    {
                        continue;
                    }
                    bail!("Launching the component {uid} is unsupported");
                };
                ensure!(selected.is_none(), "Select only one Minecraft mod loader");
                let version = component
                    .version
                    .with_context(|| format!("{} has no selected version", loader.name()))?;
                selected = Some((loader, segment(&version)?.to_owned()));
            }
        }
    }
    ensure!(
        !mappings_present || selected.is_some(),
        "The instance needs a mod loader for its mappings"
    );
    let resolved_jars = resolve_jar_mods(&instance.path, &jar_mods)?;
    let extra_jvm_args = patch_jvm_agent_args(instance)?;
    Ok(LaunchComponents {
        loader: selected,
        lwjgl2_version,
        main_jar: resolved_jars.main_jar,
        jar_mods: resolved_jars.jar_mods,
        extra_jvm_args,
    })
}

fn is_custom_optional_uid(uid: &str, instance_path: &Path) -> bool {
    !matches!(uid, "net.minecraft" | "org.lwjgl3" | "org.lwjgl")
        && instance_path.join("patches").join(format!("{uid}.json")).is_file()
}

const MINECRAFT_MAIN_CLASS: &str = "net.minecraft.client.main.Main";
pub(super) const DISCORD_DETECTION_ARG: &str = "-Ddiscordfix=net.minecraft.client.main.Main";

pub(super) fn discord_detection_jvm_arg(
    configured_jvm_args: &[String],
    jvm_args: &[String],
    loader_jvm: &[std::ffi::OsString],
    main_class: &str,
    game_args: &[String],
) -> Option<&'static str> {
    let present = main_class.contains(MINECRAFT_MAIN_CLASS)
        || configured_jvm_args
            .iter()
            .chain(jvm_args)
            .chain(game_args)
            .any(|arg| arg.contains(MINECRAFT_MAIN_CLASS))
        || loader_jvm
            .iter()
            .any(|arg| arg.to_string_lossy().contains(MINECRAFT_MAIN_CLASS));
    (!present).then_some(DISCORD_DETECTION_ARG)
}

pub(crate) const DEFAULT_JAVA_EXECUTABLE: &str = if cfg!(windows) { "javaw" } else { "java" };

fn java_executable(configured: &str) -> Result<PathBuf> {
    java_executable_with_path(configured, std::env::var_os("PATH").as_deref())
}

pub(crate) fn java_executable_with_path(
    configured: &str,
    path_env: Option<&std::ffi::OsStr>,
) -> Result<PathBuf> {
    let configured = configured.trim();
    if configured.is_empty() {
        return Ok(resolve_bare_java_on_path(DEFAULT_JAVA_EXECUTABLE, path_env, true));
    }
    let path = Path::new(configured);
    if path.components().count() == 1 && !path.is_file() {
        return Ok(resolve_bare_java_on_path(configured, path_env, false));
    }
    let binary = if path.is_dir() {
        let bin = path.join("bin");
        #[cfg(windows)]
        {
            let javaw = bin.join("javaw.exe");
            if javaw.is_file() {
                javaw
            } else {
                bin.join("java.exe")
            }
        }
        #[cfg(not(windows))]
        {
            bin.join("java")
        }
    } else {
        graphical_java_executable(path.to_path_buf())
    };
    let canonical = binary
        .canonicalize()
        .with_context(|| format!("Open Java executable {}", binary.display()))?;
    Ok(graphical_java_executable(canonical))
}

fn resolve_bare_java_on_path(
    configured: &str,
    path_env: Option<&std::ffi::OsStr>,
    was_empty: bool,
) -> PathBuf {
    #[cfg(windows)]
    {
        let should_resolve = was_empty
            || configured.eq_ignore_ascii_case("java")
            || configured.eq_ignore_ascii_case("java.exe")
            || configured.eq_ignore_ascii_case("javaw")
            || configured.eq_ignore_ascii_case("javaw.exe");
        if should_resolve
            && let Some(resolved) = crate::java_detector::resolve_java_pair_on_path(path_env, true)
        {
            return resolved;
        }
    }
    #[cfg(not(windows))]
    let _ = (path_env, was_empty);
    PathBuf::from(configured)
}

pub(super) fn graphical_java_executable(executable: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let is_java = executable
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.eq_ignore_ascii_case("java") || name.eq_ignore_ascii_case("java.exe")
            });
        if is_java {
            let javaw = executable.with_file_name("javaw.exe");
            if javaw.is_file() {
                return javaw;
            }
        }
    }
    executable
}

pub(super) struct LaunchJava {
    pub(super) executable: PathBuf,
    pub(super) platform: Platform,
    pub(super) major_version: u32,
    pub(super) bits: Option<u8>,
}

pub(super) fn select_launch_java(
    configured: &Path,
    required: u32,
    settings: &LaunchSettings,
    cancelled: &AtomicBool,
    notify: &impl Fn(String),
    discover: impl FnOnce(&Path, &AtomicBool) -> Vec<JavaRuntime>,
    install: impl FnOnce(&Path, &AtomicBool) -> Result<Option<JavaRuntime>>,
) -> Result<LaunchJava> {
    select_launch_java_with(
        configured,
        required,
        settings,
        cancelled,
        notify,
        discover,
        install,
        inspect_java,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn select_launch_java_with(
    configured: &Path,
    required: u32,
    settings: &LaunchSettings,
    cancelled: &AtomicBool,
    notify: &impl Fn(String),
    discover: impl FnOnce(&Path, &AtomicBool) -> Vec<JavaRuntime>,
    install: impl FnOnce(&Path, &AtomicBool) -> Result<Option<JavaRuntime>>,
    inspect: impl Fn(&Path, u32, &AtomicBool) -> Result<LaunchJava>,
) -> Result<LaunchJava> {
    let checked = inspect(configured, required, cancelled);
    check_cancelled(cancelled)?;
    let needs_compatible_runtime = !checked.as_ref().is_ok_and(|java| {
        java.major_version == required || settings.ignore_java_compatibility
    });
    if needs_compatible_runtime && let Some(root) = &settings.java_search_root {
        notify(format!("Looking for a local Java {required} installation…"));
        let installations = discover(root, cancelled);
        check_cancelled(cancelled)?;
        if let Some(runtime) = installations
            .into_iter()
            .find(|runtime| runtime.major_version == required)
        {
            let executable = graphical_java_executable(runtime.path);
            return inspect(&executable, required, cancelled);
        }
        if settings.autodownload_java
            && let Some(runtime) = install(root, cancelled)?
        {
            check_cancelled(cancelled)?;
            let executable = graphical_java_executable(runtime.path);
            return inspect(&executable, required, cancelled);
        }
    }
    checked
}

fn install_launch_java(
    root: &Path,
    major: u32,
    component: Option<&str>,
    cancelled: &AtomicBool,
    notify: &impl Fn(String),
) -> Result<Option<JavaRuntime>> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        use crate::managed_java::{self, InstallProgress};
        if let Some(component) = component
            && managed_java::SUPPORTED_MAJORS.contains(&major)
        {
            return managed_java::install_for_component(root, major, component, cancelled, |phase| {
                match phase {
                    InstallProgress::ReadingMetadata => {
                        notify(format!("Reading managed Java {major} metadata…"));
                    }
                    InstallProgress::Downloading { completed, total }
                        if completed == 0 || completed == total || completed % 50 == 0 =>
                    {
                        notify(format!("Downloading Java {major} ({completed}/{total} files)…"));
                    }
                    InstallProgress::Verifying => notify(format!("Verifying Java {major}…")),
                    InstallProgress::Downloading { .. } => {}
                }
            })
            .map(Some)
            .context("Automatically install Mojang Java");
        }
    }
    let _ = (root, major, component, cancelled, notify);
    Ok(None)
}

fn inspect_java(java: &Path, required: u32, cancelled: &AtomicBool) -> Result<LaunchJava> {
    let properties = launch_java_properties(java, cancelled).with_context(|| {
        format!(
            "Check Java {}. Configure a Java {required} runtime in Settings",
            java.display()
        )
    })?;
    Ok(LaunchJava {
        executable: java.to_path_buf(),
        platform: Platform {
            name: platform_name()?,
            arch: properties.arch,
            version: properties.os_version,
        },
        major_version: properties.major_version,
        bits: properties.bits,
    })
}

pub(super) fn java_compatibility_warning(
    installed: u32,
    required: u32,
    ignore_compatibility: bool,
) -> Result<Option<String>> {
    if installed == required {
        return Ok(None);
    }
    ensure!(
        ignore_compatibility,
        "This Minecraft version requires Java {required}. The selected runtime is Java {installed}"
    );
    Ok(Some(format!(
        "Warning: Minecraft expects Java {required}. Continuing with Java {installed} because compatibility checks are disabled."
    )))
}

fn platform_name() -> Result<&'static str> {
    match std::env::consts::OS {
        "macos" => Ok("osx"),
        "windows" => Ok("windows"),
        "linux" => Ok("linux"),
        other => bail!("Minecraft download rules are unavailable for {other}"),
    }
}

fn supports_quick_play(
    arguments: Option<&Arguments>,
    platform: &Platform,
    feature: &str,
) -> Result<bool> {
    for argument in arguments.iter().flat_map(|arguments| &arguments.game) {
        if let Argument::Conditional { rules, .. } = argument
            && rules
                .iter()
                .any(|rule| rule.features.get(feature) == Some(&true))
            && allowed_with_features(Some(rules), platform, &[feature, "has_quick_plays_support"])?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn append_target_arguments(
    args: &mut Vec<String>,
    arguments: Option<&Arguments>,
    platform: &Platform,
    target: &ResolvedLaunchTarget<'_>,
) -> Result<()> {
    match target {
        ResolvedLaunchTarget::Server { address, port } => {
            if !address.is_empty() {
                if supports_quick_play(arguments, platform, "is_quick_play_multiplayer")? {
                    let address = if address.contains(':') {
                        format!("[{address}]:{port}")
                    } else {
                        format!("{address}:{port}")
                    };
                    args.extend(["--quickPlayMultiplayer".into(), address]);
                } else {
                    args.extend([
                        "--server".into(),
                        address.as_ref().to_owned(),
                        "--port".into(),
                        port.to_string(),
                    ]);
                }
            }
        }
        ResolvedLaunchTarget::World(world)
            if !world.is_empty()
                && supports_quick_play(arguments, platform, "is_quick_play_singleplayer")? =>
        {
            args.extend(["--quickPlaySingleplayer".into(), (*world).into()]);
        }
        ResolvedLaunchTarget::World(_) => {}
    }
    Ok(())
}

pub(super) fn server_address(target: &str) -> (&str, u16) {
    let parts = if let Some((address, remainder)) = target
        .strip_prefix('[')
        .and_then(|target| target.split_once(']'))
    {
        (address, remainder.trim().strip_prefix(':'))
    } else if let Some((address, port)) = target.split_once(':')
        && !port.contains(':')
    {
        (address, Some(port))
    } else {
        (target, None)
    };
    // An out-of-range port (e.g. 70000) must fall back to the default rather
    // than wrap around to some unrelated port.
    let port = parts
        .1
        .and_then(|port| port.trim().parse::<u16>().ok())
        .filter(|&port| port != 0)
        .unwrap_or(DEFAULT_MINECRAFT_PORT);
    (parts.0, port)
}

pub(super) fn resolve_launch_target<'a>(
    target: &'a LaunchTarget,
    cancelled: &AtomicBool,
    notify: &impl Fn(String),
    lookup: impl FnOnce(&str, &AtomicBool) -> Result<Option<(String, u16)>>,
) -> Result<ResolvedLaunchTarget<'a>> {
    check_cancelled(cancelled)?;
    let server = match target {
        LaunchTarget::World(world) => return Ok(ResolvedLaunchTarget::World(world)),
        LaunchTarget::Server(server) => server,
    };
    let (address, port) = server_address(server);
    if port == DEFAULT_MINECRAFT_PORT
        && !address.is_empty()
        && address.parse::<std::net::IpAddr>().is_err()
    {
        let result = lookup(&format!("_minecraft._tcp.{address}"), cancelled);
        check_cancelled(cancelled)?;
        match result {
            Ok(Some((address, port))) => {
                return Ok(ResolvedLaunchTarget::Server {
                    address: Cow::Owned(address),
                    port,
                });
            }
            Ok(None) => {}
            Err(_) => notify("Server SRV lookup failed. Using the configured address.".into()),
        }
    }
    Ok(ResolvedLaunchTarget::Server {
        address: Cow::Borrowed(address),
        port,
    })
}

pub(super) fn expand_values(template: &str, values: &BTreeMap<&str, &str>) -> Result<String> {
    let mut output = String::new();
    let mut remaining = template;
    while let Some((prefix, token)) = remaining.split_once("${") {
        let (key, rest) = token
            .split_once('}')
            .context("Incomplete Minecraft argument placeholder")?;
        let replacement = values
            .get(key)
            .with_context(|| format!("Unsupported Minecraft argument placeholder {key}"))?;
        output.push_str(prefix);
        output.push_str(replacement);
        remaining = rest;
    }
    output.push_str(remaining);
    Ok(output)
}

fn interpolate(
    args: &[Argument],
    platform: &Platform,
    values: &BTreeMap<&str, &str>,
) -> Result<Vec<String>> {
    let mut resolved = Vec::new();
    for arg in args {
        match arg {
            Argument::Simple(value) => resolved.push(expand_values(value, values)?),
            Argument::Conditional { rules, value } if allowed(Some(rules), platform)? => {
                match value {
                    ArgumentValue::One(value) => resolved.push(expand_values(value, values)?),
                    ArgumentValue::Many(values_to_expand) => {
                        resolved.extend(
                            values_to_expand
                                .iter()
                                .map(|value| expand_values(value, values))
                                .collect::<Result<Vec<_>>>()?,
                        );
                    }
                }
            }
            Argument::Conditional { .. } => {}
        }
    }
    Ok(resolved)
}

fn launch_arguments(
    details: &VersionDetails,
    platform: &Platform,
    values: &BTreeMap<&str, &str>,
) -> Result<(Vec<String>, Vec<String>)> {
    if let Some(arguments) = &details.arguments {
        return Ok((
            interpolate(&arguments.jvm, platform, values)?,
            interpolate(&arguments.game, platform, values)?,
        ));
    }
    let mut jvm = vec![
        expand_values("-Djava.library.path=${natives_directory}", values)?,
        "-cp".into(),
        expand_values("${classpath}", values)?,
    ];
    if platform.name == "osx"
        && details
            .libraries
            .iter()
            .any(|library| library.name.starts_with("org.lwjgl:lwjgl:"))
    {
        jvm.insert(0, "-XstartOnFirstThread".into());
    }
    let legacy = details
        .minecraft_arguments
        .as_deref()
        .context("Minecraft version does not provide launch arguments")?;
    let game = legacy
        .split_ascii_whitespace()
        .map(|arg| expand_values(arg, values))
        .collect::<Result<_>>()?;
    Ok((jvm, game))
}

/// Owns the game process so that every way out of `run_game` (cancellation,
/// an error while polling, a panic in the relay) stops and reaps it, instead of
/// leaving an orphaned JVM or a zombie behind.
pub(super) struct ChildGuard(pub(super) Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        // Reaps the process; returns the cached status if it was reaped already.
        let _ = self.0.wait();
    }
}

pub(super) fn run_game(
    mut command: Command,
    log: File,
    cancelled: &AtomicBool,
    notify: &impl Fn(String),
    game_state: &impl Fn(GameProcessState),
) -> Result<()> {
    const POLL: Duration = Duration::from_millis(100);
    check_cancelled(cancelled)?;
    let mut child = ChildGuard(command.spawn().context("Start Minecraft Java process")?);
    game_state(GameProcessState::Started);
    let stdout = child.0.stdout.take().context("Open Minecraft stdout")?;
    let stderr = child.0.stderr.take().context("Open Minecraft stderr")?;
    let (tx, rx) = mpsc::sync_channel(256);
    let err_tx = tx.clone();
    // Detached on purpose. A scoped thread would have to be joined before this
    // function could return, and a descendant of the game that keeps the pipes
    // open after the game exits would then block the launcher indefinitely.
    // Both threads end once their pipe closes or the receiver is dropped.
    thread::spawn(move || read_game_output(stdout, |line| tx.send((0, line)).is_ok()));
    thread::spawn(move || read_game_output(stderr, |line| err_tx.send((1, line)).is_ok()));

    // One write syscall per line is wasteful for a chatty game, so lines are
    // buffered and flushed whenever output pauses and when the game ends.
    let mut log = BufWriter::new(log);
    let mut log_error = None;
    let mut parsers = [LogParser::default(), LogParser::default()];
    let mut streams_open = true;
    let mut exited_at: Option<Instant> = None;
    let mut last_poll = Instant::now();
    let status = loop {
        // Dropping `child` on the way out kills and reaps the game.
        if let Err(error) = check_cancelled(cancelled) {
            break Err(error);
        }
        if streams_open {
            match rx.recv_timeout(POLL) {
                Ok((stream, bytes)) => {
                    let line = String::from_utf8_lossy(&bytes);
                    for item in parsers[stream].push_line(&line) {
                        publish_game_output(item, &mut log, &mut log_error, notify);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if let Err(err) = log.flush() {
                        log_error.get_or_insert(err);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => streams_open = false,
            }
        } else {
            thread::sleep(POLL);
        }
        if !streams_open || last_poll.elapsed() >= POLL {
            last_poll = Instant::now();
            if let Some(status) = child.0.try_wait().context("Check on Minecraft")? {
                // The game is gone. Its output normally ends with it; if a stray
                // descendant still holds the pipes, stop waiting after a grace period.
                let exited = *exited_at.get_or_insert_with(|| {
                    game_state(GameProcessState::Exited {
                        success: status.success(),
                    });
                    Instant::now()
                });
                if !streams_open || exited.elapsed() >= OUTPUT_DRAIN_GRACE {
                    break Ok(status);
                }
            }
        }
    };
    for item in parsers.iter_mut().filter_map(LogParser::finish) {
        publish_game_output(item, &mut log, &mut log_error, notify);
    }
    if let Err(err) = log.flush() {
        log_error.get_or_insert(err);
    }
    let status = status?;
    ensure!(
        status.success(),
        "Minecraft exited with {status}. See the instance launch log"
    );
    if let Some(err) = log_error {
        return Err(err).context("Write Minecraft launch log");
    }
    Ok(())
}

fn publish_game_output(
    item: LogItem,
    log: &mut impl Write,
    log_error: &mut Option<io::Error>,
    notify: &impl Fn(String),
) {
    let text = match item {
        LogItem::PlainText(text) => text,
        LogItem::Record(record) => {
            let clock = record.timestamp_ms.map(|millis| {
                let seconds = millis.div_euclid(1000).rem_euclid(86_400);
                format!(
                    "{:02}:{:02}:{:02}",
                    seconds / 3600,
                    seconds / 60 % 60,
                    seconds % 60
                )
            });
            record.formatted(clock.as_deref().unwrap_or_default())
        }
    };
    if let Err(error) = writeln!(log, "{text}") {
        log_error.get_or_insert(error);
    }
    for line in text.split('\n') {
        notify(line.to_owned());
    }
}

/// Relays `reader` line by line. Lines are capped at `MAX_LOG_LINE` bytes (the
/// excess is sent as further lines), so a process that never prints a newline
/// cannot grow this buffer without bound.
pub(super) fn read_game_output(reader: impl Read, mut sink: impl FnMut(Vec<u8>) -> bool) {
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    let mut send = |line: &mut Vec<u8>| {
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        sink(std::mem::take(line))
    };
    loop {
        let chunk = match reader.fill_buf() {
            Ok([]) => break,
            Ok(chunk) => chunk,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        // A full line is split only when more text follows it on the same
        // line; a line of exactly the cap stays one line.
        if line.len() >= MAX_LOG_LINE && chunk[0] != b'\n' && !send(&mut line) {
            return;
        }
        let newline = chunk.iter().position(|&byte| byte == b'\n');
        let available = newline.unwrap_or(chunk.len());
        let copied = available.min(MAX_LOG_LINE - line.len());
        line.extend_from_slice(&chunk[..copied]);
        // A newline is consumed only once the whole line before it was copied.
        let complete = newline.is_some() && copied == available;
        reader.consume(if complete { copied + 1 } else { copied });
        if complete && !send(&mut line) {
            return;
        }
    }
    if !line.is_empty() {
        send(&mut line);
    }
}
