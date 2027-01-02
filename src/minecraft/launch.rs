use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use tempfile::{NamedTempFile, TempDir};

use crate::forge::{PreparedForge, prepare_forge_from_cache, prepare_forge_with_progress, prepare_legacy_fml_with_progress};
use crate::instances::resources::{ResourceKind, scan_resources_with_cancel};
use crate::instances::{
    Instance, is_local_jar_mod, merge_local_jar_mods,
};
use crate::java_detector::{JavaRuntime, discover_java_runtimes, launch_java_properties_cached};
use crate::system::progress::TaskProgress;

use super::assets_libs::{
    NativeDestination, allowed_with_features, check_cancelled, copy_hash, download_client,
    download_with_progress, extract_natives, has_verified_download, read_cached_assets,
    install_assets_with_progress, install_libraries_with_progress,
    install_log_configuration_with_progress, parse_patch_libraries, read_json_file,
    reconstruct_legacy_assets, segment, select_libraries_with_patches,
};
use super::custom_commands::{CommandContext, CommandPhase};
use super::loaders::{read_loader_profile, version_details_with_cache_policy};
use super::log_format::{LogItem, LogParser};
use super::models::{
    Argument, ArgumentValue, Arguments, Components, LaunchComponents, LaunchSettings, LaunchTarget,
    LiteLoaderSelection, LoaderProfile, MinecraftLoader, Platform, ResolvedLaunchTarget, Session,
    VersionDetails,
};
use super::offline::OfflineFiles;
use super::runtime_libraries::{RuntimeKind, RuntimeSelection, apply_runtime_libraries};
use super::{DEFAULT_MINECRAFT_PORT, MAX_LOG_LINE, METADATA_LIMIT, OUTPUT_DRAIN_GRACE};
use super::{legacy_applet, server_lookup};
use crate::instances::components::{
    ComponentPatchOverrides, PatchAgent, PatchJar, strip_windows_verbatim,
};

pub(super) fn is_legacy_applet(details: &VersionDetails, components: &LaunchComponents) -> bool {
    let legacy_fml = matches!(components.loader, Some((MinecraftLoader::Forge, _)))
        && crate::forge::supports_legacy_fml(&details.id);
    let provider_args = if legacy_fml { None } else { details.minecraft_arguments.as_deref() };
    let no_tweaker = components.patch_overrides.tweakers.is_empty()
        && !components.patch_overrides.minecraft_arguments.as_deref()
            .or(provider_args)
            .is_some_and(|args| args.contains("--tweakClass"));
    let explicit_applet = components.patch_overrides.applet_class.is_some()
        || components.patch_overrides.traits.iter().any(|value| matches!(value.as_str(), "legacyLaunch" | "noapplet"));
    let pre_1_6 = details.id == "1.5.2" || details.asset_index.id == "pre-1.6" || explicit_applet || legacy_fml;
    let compatible_loader = match &components.loader {
        None => true,
        Some((MinecraftLoader::Forge, _)) => legacy_fml,
        Some(_) => false,
    };
    pre_1_6 && no_tweaker && compatible_loader && components.lite_loader.is_none()
        && (components.patch_overrides.main_class.is_none() || explicit_applet)
}

pub(super) fn apply_prism_launch_metadata(details: &mut VersionDetails, components: &mut LaunchComponents) {
    if let Some((kind, version)) = details.prism.lwjgl.take()
        && !components.runtime_libraries.iter().any(|selection| selection.kind.is_lwjgl())
    {
        components.runtime_libraries.push(RuntimeSelection {
            kind,
            version: Some(version),
            disabled: false,
            has_local_libraries: false,
        });
    }
    for major in std::mem::take(&mut details.prism.java_majors) {
        if !components.patch_overrides.compatible_java_majors.contains(&major) {
            components.patch_overrides.compatible_java_majors.push(major);
        }
    }
    if components.patch_overrides.applet_class.is_none() {
        components.patch_overrides.applet_class = details.prism.applet_class.take();
    }
    components.patch_overrides.traits.append(&mut details.prism.traits);
    let mut base_jvm_args = std::mem::take(&mut details.prism.jvm_args);
    base_jvm_args.append(&mut components.extra_jvm_args);
    components.extra_jvm_args = base_jvm_args;
}

fn apply_local_version_properties(
    details: &mut VersionDetails,
    components: &LaunchComponents,
    resolve_assets: impl FnOnce(&str) -> Result<super::models::AssetIndexDownload>,
) -> Result<()> {
    if let Some(kind) = &components.patch_overrides.minecraft_type {
        details.kind.clone_from(kind);
    }
    if let Some(assets) = &components.patch_overrides.assets {
        details.asset_index = if assets.get("url").is_none() {
            let id = assets["id"].as_str().context("Missing legacy asset index ID")?;
            if id == details.asset_index.id {
                return Ok(());
            }
            resolve_assets(id)?
        } else {
            serde_json::from_value(assets.clone())
                .context("Read the Minecraft asset index from the local component patch")?
        };
    }
    Ok(())
}

pub(super) fn resolve_instance_profile(
    client: &reqwest::blocking::Client, root: &Path, instance: &Instance,
    cancelled: &AtomicBool, cache_only: bool,
) -> Result<(VersionDetails, LaunchComponents)> {
    let metadata = version_details_with_cache_policy(client, root, &instance.version, cancelled, cache_only);
    let mut details = if cache_only {
        metadata.context("Launch online to cache the required Minecraft metadata")?
    } else {
        metadata?
    };
    let mut components = super::component_profile::resolve_launch_components(
        instance, root, &mut details, cancelled, cache_only,
    )?;
    apply_prism_launch_metadata(&mut details, &mut components);
    apply_local_version_properties(&mut details, &components, |alias| {
        super::loaders::resolve_legacy_asset_index(client, root, &instance.version, alias, cancelled, cache_only)
    })?;
    Ok((details, components))
}

struct PreparedLoaderProfile {
    loader: Option<LoaderProfile>,
    forge: Option<PreparedForge>,
    jar_mods: Vec<PathBuf>,
}

#[allow(clippy::too_many_arguments)]
fn prepare_loader_profile(
    client: &reqwest::blocking::Client, root: &Path, game_dir: &Path,
    details: &mut VersionDetails, components: &LaunchComponents, base_jar: &Path,
    legacy_applet: bool, platform: &Platform, cancelled: &AtomicBool, workers: usize,
    notify: &impl Fn(String), progress: Option<&Arc<TaskProgress>>, offline: Option<&OfflineFiles>,
) -> Result<PreparedLoaderProfile> {
    let cache_only = offline.is_some();
    let libraries = root.join("libraries");
    let mut jar_mods = Vec::new();
    let mut loader_profile = prepare_liteloader_profile(
        client, root, &details.id, components.lite_loader.as_ref(), cancelled, notify, progress, cache_only,
    )?;
    let mut forge_profile = None;
    if let Some((loader, version)) = &components.loader {
        if legacy_applet {
            notify(format!("Checking Forge {version} legacy FML libraries…"));
            let prepared = prepare_legacy_fml_with_progress(
                version, &details.id, &libraries, game_dir, cancelled, progress, offline,
            )?;
            #[cfg(debug_assertions)]
            debug_assert_eq!(strip_windows_verbatim(prepared.lib_dir), game_dir.join("lib"));
            jar_mods.push(prepared.jar_mod);
        } else {
            let status = format!("Checking {} {version} libraries…", loader.name());
            set_phase_status(progress, &status);
            notify(status);
            if let Some(forge) = loader.forge_loader() {
                forge_profile = Some(if let Some(offline) = offline {
                    prepare_forge_from_cache(forge, version, &details.id, &libraries, base_jar, cancelled, offline)?
                } else {
                    prepare_forge_with_progress(forge, version, &details.id, &libraries, base_jar, cancelled, workers, progress)?
                });
            } else {
                loader_profile = Some(match details.prism.loader.take() {
                    Some(profile) => profile,
                    None => read_loader_profile(client, root, *loader, &details.id, version, cancelled, cache_only)?,
                });
            }
        }
    }
    apply_runtime_libraries(
        &components.runtime_libraries, legacy_applet, platform, root, &mut details.libraries,
        loader_profile.as_mut(), forge_profile.as_mut(), cancelled, cache_only,
    )?;
    Ok(PreparedLoaderProfile {loader: loader_profile, forge: forge_profile, jar_mods})
}

#[allow(clippy::too_many_arguments)]
fn prepare_component_support_files(
    client: &reqwest::blocking::Client,
    overrides: &ComponentPatchOverrides,
    agents: &[PatchAgent],
    instance: &Path,
    libraries: &Path,
    platform: &Platform,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
    offline: Option<&OfflineFiles>,
) -> Result<Vec<String>> {
    use super::assets_libs::{PatchLibrary, install_patch_libraries_with_progress};

    let local = instance.join("libraries");
    // Prism collects mod declarations in the profile without adding them to
    // LibrariesTask or the launch classpath.
    parse_patch_libraries(&overrides.mods, &local).context("Read local component mod declarations")?;
    let mut auxiliary_files = parse_patch_libraries(&overrides.maven_files, &local)?;
    auxiliary_files.retain(|file| !matches!(file, PatchLibrary::Mojang(library) if !library.natives.is_empty()));
    if !auxiliary_files.is_empty() {
        install_patch_libraries_with_progress(
            client, &auxiliary_files, libraries, None, platform, cancelled, progress, offline,
        )?;
    }

    let mut arguments = Vec::new();
    for agent in agents {
        let files = parse_patch_libraries(std::slice::from_ref(&agent.library), &agent.local_root)?;
        if matches!(files.first(), Some(PatchLibrary::Mojang(library)) if !library.natives.is_empty()) {
            continue;
        }
        for path in install_patch_libraries_with_progress(
            client, &files, libraries, None, platform, cancelled, progress, offline,
        )? {
            let path = strip_windows_verbatim(path);
            let mut argument = format!("-javaagent:{}", path.display());
            if let Some(value) = &agent.argument {
                argument.push('=');
                argument.push_str(value);
            }
            arguments.push(argument);
        }
    }
    Ok(arguments)
}

fn prepare_patch_jar(
    client: &reqwest::blocking::Client,
    jar: &PatchJar,
    libraries: &Path,
    platform: &Platform,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
    offline: Option<&OfflineFiles>,
) -> Result<Option<PathBuf>> {
    check_cancelled(cancelled)?;
    match jar {
        PatchJar::Local(path) => {
            if let Some(offline) = offline {
                offline.check(path, path.is_file());
            } else {
                ensure!(path.is_file(), "Local jar is missing at {}", path.display());
            }
            Ok(Some(strip_windows_verbatim(path.clone())))
        }
        PatchJar::Library { definition, local_root } => {
            let files = parse_patch_libraries(std::slice::from_ref(definition), local_root)?;
            let paths = super::assets_libs::install_patch_libraries_with_progress(
                client, &files, libraries, None, platform, cancelled, progress, offline,
            )?;
            Ok(paths.into_iter().next().map(strip_windows_verbatim))
        }
    }
}

fn prepare_liteloader_profile(
    client: &reqwest::blocking::Client,
    root: &Path,
    minecraft: &str,
    selection: Option<&LiteLoaderSelection>,
    cancelled: &AtomicBool,
    notify: impl Fn(String),
    progress: Option<&Arc<TaskProgress>>,
    cache_only: bool,
) -> Result<Option<LoaderProfile>> {
    let Some(selection) = selection.filter(|selection| !selection.local) else {
        return Ok(None);
    };
    let status = format!("Checking LiteLoader {} libraries", selection.version);
    notify(format!("{status}…"));
    set_phase_status(progress, format!("{status}..."));
    super::loaders::read_liteloader_profile(client, root, minecraft, &selection.version, cancelled, cache_only)
        .map(Some)
}

pub(super) fn compatible_java_majors(
    required_major: u32,
    patch_majors: &[u32],
) -> Vec<u32> {
    let mut majors = Vec::new();
    for &major in patch_majors {
        if major > 0 && !majors.contains(&major) {
            majors.push(major);
        }
    }
    if required_major > 0 && !majors.contains(&required_major) {
        majors.push(required_major);
    }
    // Mojang manifests for 1.17 / 1.17.1 specify Java 16 while Prism Meta marks [16, 17].
    if required_major == 16 && !majors.contains(&17) {
        majors.push(17);
    }
    majors
}

pub(super) fn strip_verbatim_prefix_in_arg(arg: &str) -> String {
    #[cfg(windows)]
    {
        if let Some((prefix, rest)) = arg.split_once(r"\\?\UNC\") {
            return format!(r"{prefix}\\{rest}");
        }
        if let Some((prefix, rest)) = arg.split_once(r"\\?\") {
            return format!("{prefix}{rest}");
        }
    }
    arg.to_owned()
}

pub(super) fn is_compatible_java(
    installed: u32,
    compatible_majors: &[u32],
    required: u32,
) -> bool {
    if compatible_majors.is_empty() {
        installed == required
    } else {
        compatible_majors.contains(&installed) || installed == required
    }
}

fn append_flag_if_missing(args: &mut Vec<String>, flag: &str) {
    if !args.iter().any(|existing| existing == flag) {
        args.push(flag.to_owned());
    }
}

pub(super) fn apply_workaround_jvm_args(
    settings: &LaunchSettings,
    java_major: u32,
    legacy_services: bool,
    has_jar_mods: bool,
    jvm_args: &mut Vec<String>,
    notify: &impl Fn(String),
) {
    if has_jar_mods {
        append_flag_if_missing(jvm_args, "-Dfml.ignoreInvalidMinecraftCertificates=true");
        append_flag_if_missing(jvm_args, "-Dfml.ignorePatchDiscrepancies=true");
    }
    let native_mappings = [
        ("OpenAL", "org.lwjgl.openal.libname", &settings.native_openal),
        ("GLFW", "org.lwjgl.glfw.libname", &settings.native_glfw),
        ("SDL", "org.lwjgl.sdl.libname", &settings.native_sdl),
    ];
    for (label, prop, configured) in native_mappings {
        let Some(configured) = configured else { continue };
        let path = if configured.as_os_str().is_empty() {
            #[cfg(target_os = "linux")]
            let detected = super::linux_performance::system_native_library(label);
            #[cfg(not(target_os = "linux"))]
            let detected: Option<PathBuf> = None;
            let Some(path) = detected else { continue };
            path
        } else {
            configured.clone()
        };
        if path.is_file() {
            let clean = strip_windows_verbatim(path);
            notify(format!("Using system {label} at {}.", clean.display()));
            jvm_args.push(format!("-D{prop}={}", clean.display()));
        } else {
            notify(format!("Warning: Configured system {label} path does not exist: {}", path.display()));
        }
    }
    if settings.online_fixes && legacy_services && java_major >= 9 {
        jvm_args.push("--add-opens".to_owned());
        jvm_args.push("java.base/java.net=ALL-UNNAMED".to_owned());
    }
}

pub(super) fn effective_launch_environment(settings: &LaunchSettings) -> BTreeMap<String, String> {
    #[cfg(target_os = "linux")]
    {
        let mut env = settings.environment.clone();
        super::linux_performance::apply(settings, &mut env);
        env
    }
    #[cfg(not(target_os = "linux"))]
    {
        settings.environment.clone()
    }
}

pub(crate) fn supports_world_join(root: &Path, instance: &Instance) -> Result<bool> {
    let (details, components) = resolve_instance_profile(
        &download_client()?, root, instance, &AtomicBool::new(false), false,
    )?;
    let traits = components.patch_overrides.traits;
    let platform = Platform {
        name: platform_name(std::env::consts::OS)?,
        arch: std::env::consts::ARCH.into(),
        version: String::new(),
    };
    supports_quick_play(
        details.arguments.as_ref(),
        &traits,
        &platform,
        "is_quick_play_singleplayer",
    )
}

fn set_phase_status(progress: Option<&Arc<TaskProgress>>, status: impl Into<String>) {
    if let Some(p) = progress {
        p.set_status(status);
        p.set_details("");
        p.set_progress(0, None);
    }
}

pub(crate) fn download_instance_files_with_progress(
    root: &Path,
    instance: &Instance,
    cancelled: &AtomicBool,
    workers: usize,
    notify: impl Fn(String),
    progress: Option<&Arc<TaskProgress>>,
) -> Result<()> {
    check_cancelled(cancelled)?;
    let root = strip_windows_verbatim(root.canonicalize().context("Open launcher data folder")?);
    let game_dir = instance.checked_game_dir()?;
    fs::create_dir_all(&game_dir).context("Create Minecraft folder")?;
    let game_dir = strip_windows_verbatim(game_dir.canonicalize().context("Open Minecraft folder")?);
    let client = download_client()?;
    let platform = Platform {
        name: platform_name(std::env::consts::OS)?,
        arch: std::env::consts::ARCH.into(),
        version: String::new(),
    };
    notify(format!("Reading Minecraft {} metadata…", instance.version));
    set_phase_status(
        progress,
        format!("Reading Minecraft {} metadata...", instance.version),
    );
    let (mut details, components) = resolve_instance_profile(&client, &root, instance, cancelled, false)?;
    for warning in &components.patch_overrides.warnings {
        notify(format!("[WARN] {warning}"));
    }
    let legacy_applet = is_legacy_applet(&details, &components);
    let libraries = root.join("libraries");
    let assets = root.join("assets");
    notify("Downloading Minecraft client and libraries…".into());
    set_phase_status(progress, "Downloading Minecraft client and libraries...");
    let base_jar = install_client_with_progress(
        &client,
        &root,
        &details,
        components.patch_overrides.main_jar.as_ref(),
        &platform,
        cancelled,
        progress,
        None,
    )?;
    let prepared = prepare_loader_profile(
        &client, &root, &game_dir, &mut details, &components, &base_jar, legacy_applet, &platform,
        cancelled, workers, &notify, progress, None,
    )?;
    let patch_libraries = parse_patch_libraries(
        &components.patch_overrides.libraries, &instance.path.join("libraries"),
    )?;
    let selected_libraries = select_libraries_with_patches(
        &details.libraries,
        prepared.loader.as_ref(),
        prepared.forge.as_ref(),
        &patch_libraries,
        &platform,
    )?;
    let _ = install_libraries_with_progress(
        &client,
        selected_libraries,
        &platform,
        &libraries,
        None,
        cancelled,
        workers,
        progress,
        None,
    )?;
    prepare_component_support_files(
        &client, &components.patch_overrides, &components.agents, &instance.path,
        &libraries, &platform, cancelled, progress, None,
    )?;
    for jar in &components.patch_overrides.jar_mods {
        prepare_patch_jar(&client, jar, &libraries, &platform, cancelled, progress, None)?;
    }
    notify("Downloading Minecraft assets…".into());
    install_assets_with_progress(
        &client,
        &details.asset_index,
        &assets,
        cancelled,
        workers,
        asset_progress(&notify),
        progress,
    )?;
    let _ = install_log_configuration_with_progress(
        &client,
        details.logging.as_ref(),
        &assets,
        cancelled,
        progress,
        None,
    )?;
    notify("All instance files downloaded.".into());
    Ok(())
}

fn install_client_with_progress(
    client: &reqwest::blocking::Client,
    root: &Path,
    details: &VersionDetails,
    custom_jar: Option<&PatchJar>,
    platform: &Platform,
    cancelled: &AtomicBool,
    progress: Option<&Arc<TaskProgress>>,
    offline: Option<&OfflineFiles>,
) -> Result<PathBuf> {
    check_cancelled(cancelled)?;
    if let Some(jar) = custom_jar {
        return prepare_patch_jar(client, jar, &root.join("libraries"), platform, cancelled, progress, offline)?
            .context("The replacement Minecraft JAR is unavailable on this platform");
    }
    let version = segment(&details.id)?;
    let jar = root
        .join("versions")
        .join(version)
        .join(format!("{version}.jar"));
    if let Some(offline) = offline {
        offline.check(&jar, has_verified_download(&jar, &details.downloads.client, cancelled)?);
    } else {
        download_with_progress(client, &details.downloads.client, &jar, cancelled, progress, "Minecraft client")
            .context("Install Minecraft client")?;
    }
    Ok(jar)
}

fn asset_progress(notify: &impl Fn(String)) -> impl FnMut(usize, usize) + '_ {
    let mut updated = Instant::now();
    move |completed, total| {
        if updated.elapsed() >= Duration::from_secs(1) {
            notify(format!(
                "Checking Minecraft assets ({completed}/{total} files)…"
            ));
            updated = Instant::now();
        }
    }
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum GameProcessState {
    Preparing(String),
    AutomaticJavaSelected { path: PathBuf, previous_override: Option<String> },
    ProfilerReady(super::profiler::ProfilerPrompt),
    Started,
    Exited { code: i32 },
    Crashed,
    Aborted,
    FailedToStart,
}

#[cfg(test)]
pub(crate) fn launch_with_game_state(
    root: &Path,
    instance: &Instance,
    settings: &LaunchSettings,
    session: &Session,
    cancelled: &AtomicBool,
    notify: impl Fn(String),
    game_state: impl Fn(GameProcessState),
) -> Result<()> {
    launch_with_progress(
        root,
        instance,
        settings,
        session,
        LaunchChecks {
            claim: &|_| Ok(()),
            memory: &|| Ok(None),
        },
        cancelled,
        notify,
        game_state,
        None,
    )
}

pub(crate) struct LaunchChecks<'a> {
    pub(crate) claim: &'a dyn Fn(&Session) -> Result<()>,
    pub(crate) memory: &'a dyn Fn() -> Result<Option<String>>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn launch_with_progress(
    root: &Path,
    instance: &Instance,
    settings: &LaunchSettings,
    session: &Session,
    checks: LaunchChecks<'_>,
    cancelled: &AtomicBool,
    notify: impl Fn(String),
    game_state: impl Fn(GameProcessState),
    progress: Option<Arc<TaskProgress>>,
) -> Result<()> {
    let result = launch_with_java_discovery(
        LaunchRequest {
            root,
            instance,
            settings,
            session,
            checks,
            progress,
        },
        cancelled,
        &notify,
        game_state,
        discover_java_runtimes,
    );
    result.map_err(|error| {
        let redacted = SessionRedactor::new(session).redact(&format!("{error:#}"));
        if !cancelled.load(std::sync::atomic::Ordering::Acquire) {
            notify(format!("Launch failed: {redacted}"));
        }
        if error.is::<MissingJava>() {
            MissingJava(redacted).into()
        } else {
            anyhow::anyhow!(redacted)
        }
    })
}

#[derive(Debug)]
pub(crate) struct MissingJava(String);

impl MissingJava {
    pub(crate) fn new(settings: &LaunchSettings) -> Self {
        let advice = if settings.instance_java_override {
            "Please fix the Java path override in the instance's settings or disable it."
        } else {
            "Please set up Java in the settings."
        };
        let path = settings.java.trim();
        let path = if path.is_empty() { DEFAULT_JAVA_EXECUTABLE } else { path };
        Self(format!("The Java binary \"{path}\" couldn't be found. {advice}\nJava path is not valid."))
    }
}

impl std::fmt::Display for MissingJava {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MissingJava {}

pub(super) struct LaunchRequest<'a> {
    pub(super) root: &'a Path,
    pub(super) instance: &'a Instance,
    pub(super) settings: &'a LaunchSettings,
    pub(super) session: &'a Session,
    pub(super) checks: LaunchChecks<'a>,
    pub(super) progress: Option<Arc<TaskProgress>>,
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
        checks,
        progress,
    } = request;
    let progress = progress.as_ref();
    let redactor = SessionRedactor::new(session);
    let redact = |line: &str| redactor.redact(line);
    let emit = notify;
    let notify = |line: String| emit(redact(&line));
    ensure!(
        !session.username.trim().is_empty() && !session.uuid.trim().is_empty(),
        "Add an offline account before launching"
    );
    ensure!(
        settings.min_mb > 0 && settings.max_mb >= settings.min_mb,
        "Set a valid minimum and maximum Java memory allocation"
    );
    check_cancelled(cancelled)?;
    let user_jvm_args =
        shlex::split(&settings.jvm_args).context("Invalid quoting in Java arguments")?;
    let heap_args = [
        format!("-Xms{}m", settings.min_mb),
        format!("-Xmx{}m", settings.max_mb),
    ];
    let configured_jvm_args = user_jvm_args.iter().chain(&heap_args).cloned().collect::<Vec<_>>();
    let root = strip_windows_verbatim(root.canonicalize().context("Open launcher data folder")?);
    let instance_dir = strip_windows_verbatim(
        instance
            .path
            .canonicalize()
            .context("Open instance folder")?,
    );
    let game_dir = instance.checked_game_dir()?;
    fs::create_dir_all(&game_dir).context("Create Minecraft folder")?;
    let game_dir = strip_windows_verbatim(game_dir.canonicalize().context("Open Minecraft folder")?);
    let _ = fs::create_dir_all(game_dir.join("server-resource-packs"));
    let configured_path = Path::new(settings.java.trim());
    let preload_java = strip_windows_verbatim(
        java_executable(&settings.java).unwrap_or_else(|_| configured_path.to_owned()),
    );
    let effective_env = effective_launch_environment(settings);
    let effective_wrapper = settings.commands.wrapper.trim();
    let log = NamedTempFile::new_in(&instance_dir)?
        .persist(instance_dir.join("prism-rust-launch.log"))
        .context("Create launch log")?;
    let diagnostic = |text: &str| -> Result<()> {
        let text = redact(text);
        writeln!(&log, "{text}").context("Write launch diagnostics")?;
        for line in text.lines() {
            emit(line.to_owned());
        }
        Ok(())
    };
    let report_preparing = |message: String| {
        game_state(GameProcessState::Preparing(message.clone()));
        emit(message);
    };
    let preparing = |message: String| {
        let message = redact(&message);
        set_phase_status(progress, message.replace('…', "..."));
        report_preparing(message);
    };
    let stage = |message: String| {
        preparing(message);
        check_cancelled(cancelled)
    };
    let run_result = (|| -> Result<()> {
        let mode = if settings.demo { "demo" } else if session.is_online() { "online" } else { "offline" };
        let offline_checks = settings.cache_only.then(OfflineFiles::default);
        let offline = offline_checks.as_ref();
        diagnostic(&format!(
            "{} version: {} ({})\n\nLaunched instance in {mode} mode\n\nMinecraft folder is:\n  {}\n",
            crate::build_config::APP_DISPLAY_NAME, crate::build_config::APP_VERSION,
            env!("PRISM_BUILD_TARGET"), game_dir.display(),
        ))?;
        if let Some(icon) = &settings.window_icon
            && let Err(error) = save_launch_icon(icon, &game_dir)
        {
            diagnostic(&format!("[WARN] Could not save instance icon: {error:#}"))?;
        }
        let target = settings
            .target
            .as_ref()
            .filter(|_| !settings.demo || instance.version != "1.5.2")
            .map(|target| resolve_launch_target(
                target, cancelled, !settings.cache_only, &diagnostic, server_lookup::lookup,
            ))
            .transpose()?;
        let hook = CommandContext {
            instance_name: &instance.name,
            instance_id: &instance.id,
            instance_dir: &instance_dir,
            game_dir: &game_dir,
            java: &preload_java,
            java_arguments: &configured_jvm_args,
            environment: &settings.environment,
        };
        let run_hook = |hook: &CommandContext<'_>, phase: CommandPhase, input: &str| -> Result<()> {
            check_cancelled(cancelled)?;
            if input.trim().is_empty() {
                return Ok(());
            }
            stage(format!("Running {} command…", phase.label()))?;
            let mut output = &log;
            let mut write_error = None;
            let result = hook.run(phase, input, cancelled, |line| {
                let line = redact(&line);
                if let Err(error) = writeln!(output, "{line}") {
                    write_error.get_or_insert(error);
                }
                emit(line);
            });
            result?;
            if let Some(error) = write_error {
                return Err(error).context("Write custom command output");
            }
            check_cancelled(cancelled)
        };
        run_hook(&hook, CommandPhase::PreLoad, &settings.commands.pre_load)?;
        stage(format!("Reading Minecraft {} metadata…", instance.version))?;
        // A pre-load command can edit the component profile before it is read.
        let reloaded;
        let instance = if settings.commands.pre_load.trim().is_empty() {
            instance
        } else {
            reloaded = instance.reload_for_launch(instance_dir.clone()).context("Read instance components")?;
            if reloaded.version != instance.version {
                stage(format!("Reading Minecraft {} metadata…", reloaded.version))?;
            }
            &reloaded
        };
        // The natives must outlive the game process, so they live outside the
        // preparation scope below.
        let natives = TempDir::new_in(&instance_dir).context("Create native library directory")?;
        let natives_dir = strip_windows_verbatim(natives.path().to_path_buf());
        // The parsed metadata and argument tables are dropped before the game starts.
        let (command, java, _skin_server, java_major, profiled) = {
            let client = download_client()?;

            let (mut details, components) = resolve_instance_profile(
                &client, &root, instance, cancelled, settings.cache_only,
            )?;
            for warning in &components.patch_overrides.warnings {
                diagnostic(&format!("[WARN] {warning}"))?;
            }
            let legacy_applet = is_legacy_applet(&details, &components);
            let legacy_services = legacy_applet
                || components.patch_overrides.traits.iter().any(|trait_name| trait_name == "legacyServices");
            let online_fixes = settings.online_fixes && legacy_services && !settings.cache_only;
            let required_java = details.java_version.as_ref().map_or(8, |v| v.major_version);
            let compat_majors = compatible_java_majors(
                required_java,
                &components.patch_overrides.compatible_java_majors,
            );
            let java_component = components.patch_overrides.compatible_java_name.as_deref()
                .or_else(|| details.java_version.as_ref().and_then(|v| v.component.as_deref()));
            stage("Checking Java…".into())?;
            let configured_java = match java_executable(&settings.java) {
                Ok(java) => java,
                Err(_) if settings.java_search_root.is_some()
                    || !settings.pinned_java_paths.is_empty() =>
                {
                    configured_path.to_owned()
                }
                Err(error) if is_missing_executable(&error) => return Err(MissingJava::new(settings).into()),
                Err(error) => return Err(error),
            };
            let LaunchJava {
                executable: java,
                platform,
                major_version,
                bits,
                version,
                vendor,
                automatic,
            } = select_launch_java_with(
                JavaSelection {
                    configured: &configured_java,
                    required: required_java,
                    compatible_majors: &compat_majors,
                    settings,
                },
                cancelled,
                &preparing,
                discover_java,
                |root, cancelled| {
                    if settings.cache_only {
                        return Ok(None);
                    }
                    install_launch_java_for_majors(
                        root,
                        required_java,
                        &compat_majors,
                        java_component,
                        cancelled,
                        settings.download_workers,
                        &preparing,
                        progress,
                    )
                },
                |java, required, cancelled| {
                    let runtime = match inspect_java(java, required, cancelled, Some(&root.join("cache/java"))) {
                        Err(error) if java == configured_java && is_missing_executable(&error) => {
                            return Err(MissingJava::new(settings).into());
                        }
                        other => other?,
                    };
                    if legacy_applet || online_fixes {
                        legacy_applet::ensure_host_arch(&runtime.platform.arch, runtime.bits)?;
                    }
                    Ok(runtime)
                },
            )?;
            let java = strip_windows_verbatim(java);
            if automatic {
                game_state(GameProcessState::AutomaticJavaSelected {
                    path: java.clone(),
                    previous_override: settings.instance_java_override.then(|| settings.java.clone()),
                });
            }
            diagnostic(&format!(
                "Java path is:\n  {}\n\nJava is version {version}, using {} architecture, from {vendor}\n",
                java.display(), platform.arch,
            ))?;
            let configured_java_clean = strip_windows_verbatim(configured_java);
            if java != configured_java_clean {
                let message = format!("Using detected Java {major_version} at {}", java.display());
                writeln!(&log, "{message}").context("Write Java selection")?;
                notify(message);
            }
            if let Some(message) = java_compatibility_warning_for_majors(
                major_version,
                &compat_majors,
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
            let game_hook = CommandContext {
                java: &java,
                ..hook
            };
            run_hook(
                &game_hook,
                CommandPhase::PreLaunch,
                &settings.commands.pre_launch,
            )?;
            if session.is_online() && !settings.demo && !settings.cache_only {
                stage("Claiming the launch account…".into())?;
                (checks.claim)(session)?;
            }
            check_cancelled(cancelled)?;
            let libraries = root.join("libraries");
            let assets = root.join("assets");
            stage(if settings.cache_only {
                "Checking cached Minecraft client and libraries…".into()
            } else {
                "Checking Minecraft client and libraries…".into()
            })?;
            let base_jar = install_client_with_progress(
                &client,
                &root,
                &details,
                components.patch_overrides.main_jar.as_ref(),
                &platform,
                cancelled,
                progress,
                offline,
            )?;
            let PreparedLoaderProfile { loader: loader_profile, forge: forge_profile, mut jar_mods } =
                prepare_loader_profile(
                    &client, &root, &game_dir, &mut details, &components, &base_jar, legacy_applet,
                    &platform, cancelled, settings.download_workers, &preparing, progress, offline,
                )?;
            let patch_libraries = parse_patch_libraries(
                &components.patch_overrides.libraries, &instance_dir.join("libraries"),
            )?;
            let selected_libraries = select_libraries_with_patches(
                &details.libraries,
                loader_profile.as_ref(),
                forge_profile.as_ref(),
                &patch_libraries,
                &platform,
            )?;
            // Keep each downloaded archive available in metadata order even if
            // a later library uses the same destination path.
            let native_staging = TempDir::new_in(&instance_dir).context("Stage native archives")?;
            let mut native_archives = Vec::new();
            let mut stage_native = |archive: &Path, excludes: &[String]| -> Result<()> {
                check_cancelled(cancelled)?;
                let snapshot = native_staging.path().join(native_archives.len().to_string());
                if fs::hard_link(archive, &snapshot).is_err() {
                    let mut source = File::open(archive)?;
                    let length = source.metadata()?.len();
                    let mut dest = File::create(&snapshot)?;
                    copy_hash(&mut source, &mut dest, length, cancelled)?;
                }
                native_archives.push((snapshot, excludes.to_vec()));
                Ok(())
            };
            let classpath = install_libraries_with_progress(
                &client,
                selected_libraries,
                &platform,
                &libraries,
                Some(&mut stage_native),
                cancelled,
                settings.download_workers,
                progress,
                offline,
            )?;
            let agent_jvm_args = prepare_component_support_files(
                &client, &components.patch_overrides, &components.agents, &instance_dir,
                &libraries, &platform, cancelled, progress, offline,
            )?;
            for jar in &components.patch_overrides.jar_mods {
                if let Some(path) = prepare_patch_jar(&client, jar, &libraries, &platform, cancelled, progress, offline)? {
                    jar_mods.push(path);
                }
            }
            stage("Checking Minecraft assets…".into())?;
            let index = if let Some(offline) = offline {
                read_cached_assets(&details.asset_index, &assets, offline, cancelled)?
            } else {
                // The download job owns the dialog counters. A periodic console
                // update must not reset them as if a new launch phase had begun.
                Some(install_assets_with_progress(
                    &client, &details.asset_index, &assets, cancelled,
                    settings.download_workers, asset_progress(&report_preparing), progress,
                )?)
            };
            let log_arg = install_log_configuration_with_progress(
                &client,
                details.logging.as_ref(),
                &assets,
                cancelled,
                progress,
                offline,
            )?
            .map(|arg| strip_verbatim_prefix_in_arg(&arg));
            if let Some(offline) = offline {
                check_cancelled(cancelled)?;
                offline.finish(&root)?;
            }
            let index = index.context("Missing Minecraft asset index")?;
            let has_jar_mods = !jar_mods.is_empty();
            let client_jar = if has_jar_mods {
                stage("Applying Minecraft jar mods…".into())?;
                let patched = natives_dir.join("minecraft-patched.jar");
                merge_local_jar_mods(&base_jar, &patched, &jar_mods, cancelled)?;
                patched
            } else {
                base_jar
            };
            let mut seen_classpath = std::collections::HashSet::new();
            let classpath: Vec<PathBuf> = classpath
                .into_iter()
                .chain([client_jar])
                .map(strip_windows_verbatim)
                .filter(|path| seen_classpath.insert(path.clone()))
                .collect();
            stage("Scanning mod folders…".into())?;
            let mod_diagnostics = scan_launch_mods(&game_dir, &root.join("cache"), cancelled)?;
            stage("Checking available memory…".into())?;
            let memory_diagnostic = (checks.memory)()?;
            stage("Preparing launch diagnostics…".into())?;
            if let Some(warning) = memory_diagnostic {
                diagnostic(&warning)?;
            }
            if session.is_online() && !settings.demo && !settings.cache_only {
                print_auth_host_diagnostics(cancelled, &diagnostic)?;
            }
            if has_jar_mods {
                diagnostic(&format!(
                    "Jar Mods:\n{}\n",
                    jar_mods.iter().map(|path| format!("  {}", path.display())).collect::<Vec<_>>().join("\n"),
                ))?;
            }
            diagnostic(&mod_diagnostics)?;
            stage("Extracting native libraries…".into())?;
            let native_destination = NativeDestination { directory: &natives_dir, java_major: major_version };
            for (archive, excludes) in native_archives {
                extract_natives(&archive, native_destination, &excludes, cancelled)?;
            }
            drop(native_staging);
            stage("Preparing legacy assets…".into())?;
            let virtual_assets = reconstruct_legacy_assets(
                index, &details.asset_index.id, &assets, &game_dir, cancelled, &diagnostic,
            )?;
            let jvm_classpath = classpath.iter().cloned().map(jvm_native_path);
            let classpath_arg = std::env::join_paths(jvm_classpath).context("Build Minecraft classpath")?;
            let classpath_arg = classpath_arg.to_string_lossy();
            let game_assets = virtual_assets
                .as_deref()
                .unwrap_or(&assets)
                .to_string_lossy();
            let game_dir_text = game_dir.to_string_lossy();
            let assets_text = assets.to_string_lossy();
            let libraries_text = libraries.to_string_lossy();
            let jvm_natives = jvm_native_path(natives_dir.clone());
            let natives_text = jvm_natives.to_string_lossy();
            let separator = if cfg!(windows) { ";" } else { ":" };
            let profile_values = BTreeMap::from([
                ("profile_name", instance.name.as_str()),
                ("version_name", components.patch_overrides.minecraft_version.as_deref().unwrap_or(&details.id)),
                ("version_type", details.kind.as_str()),
                ("game_directory", game_dir_text.as_ref()),
                ("game_assets", game_assets.as_ref()),
                ("assets_root", assets_text.as_ref()),
                ("assets_index_name", details.asset_index.id.as_str()),
                ("library_directory", libraries_text.as_ref()),
                ("natives_directory", natives_text.as_ref()),
                ("classpath", classpath_arg.as_ref()),
                ("classpath_separator", separator),
                ("launcher_name", "prism-rust"),
                ("launcher_version", crate::build_config::APP_VERSION),
            ]);
            let mut values = profile_values.clone();
            values.extend([
                ("auth_player_name", session.username.as_str()),
                ("auth_uuid", session.uuid.as_str()),
                ("auth_access_token", session.access_token.as_str()),
                ("auth_session", session.session.as_str()),
                ("auth_xuid", ""),
                ("clientid", ""),
                ("user_properties", "{}"),
                ("user_type", session.user_type.as_str()),
            ]);

            let patch_game_args = components.patch_overrides.minecraft_arguments.as_deref();
            let features: &[&str] = if settings.demo { &["is_demo_user"] } else { &[] };
            let (mut jvm_args, mut game_args) = launch_arguments(&details, patch_game_args, &platform, &values, features)?;
            let uses_lwjgl2 = components.runtime_libraries.iter().any(|selection| {
                selection.kind == RuntimeKind::Lwjgl2 && !selection.disabled
            })
                || details.libraries.iter().any(|library| library.name.starts_with("org.lwjgl.lwjgl:lwjgl:"));
            apply_platform_jvm_args(
                &platform, &components.patch_overrides.traits, uses_lwjgl2,
                xrandr_available, &mut jvm_args,
            );
            let append_loader_arguments = |profile: &LoaderProfile, jvm_args: &mut Vec<String>, game_args: &mut Vec<String>| -> Result<()> {
                jvm_args.extend(interpolate(&profile.arguments.jvm, &platform, &values, features)?);
                game_args.extend(interpolate(&profile.arguments.game, &platform, &values, features)?);
                Ok(())
            };
            let (mut main_class, loader_jvm) = if legacy_applet {
                (legacy_applet::MAIN_CLASS.to_owned(), Vec::new())
            } else if let Some(forge) = forge_profile {
                let loader_arguments = forge
                    .game_arguments
                    .iter()
                    .map(|value| expand_values(value, &values))
                    .collect::<Result<Vec<_>>>()?;
                if forge.append_game_arguments {
                    game_args.extend(loader_arguments);
                } else if patch_game_args.is_none() {
                    game_args = loader_arguments;
                } else {
                    for pair in loader_arguments.windows(2).filter(|pair| pair[0] == "--tweakClass") {
                        append_tweaker(&mut game_args, &pair[1]);
                    }
                }
                if let Some(profile) = loader_profile {
                    append_loader_arguments(&profile, &mut jvm_args, &mut game_args)?;
                }
                (forge.main_class, forge.jvm_args)
            } else if let Some(profile) = loader_profile {
                append_loader_arguments(&profile, &mut jvm_args, &mut game_args)?;
                (profile.main_class, Vec::new())
            } else {
                (details.main_class.clone(), Vec::new())
            };
            if !legacy_applet {
                if let Some(override_main) = &components.patch_overrides.main_class {
                    main_class.clone_from(override_main);
                }
                for tweaker in &components.patch_overrides.tweakers {
                    append_tweaker(&mut game_args, tweaker);
                }
            }
            if settings.demo && !game_args.iter().any(|arg| arg == "--demo") {
                game_args.push("--demo".into());
            }
            if let Some((width, height)) = settings.window_size
                && !legacy_applet
            {
                game_args.extend([
                    "--width".into(),
                    width.to_string(),
                    "--height".into(),
                    height.to_string(),
                ]);
            }
            let title = format!("{}: {}", crate::build_config::APP_DISPLAY_NAME, instance.name);
            if legacy_applet {
                if components.patch_overrides.traits.iter().any(|value| value == "noapplet") {
                    jvm_args.push("-Dprismrust.legacy.noapplet=true".into());
                }
                if let Some(class) = &components.patch_overrides.applet_class {
                    jvm_args.push(format!("-Dprismrust.legacy.appletClass={class}"));
                }
                if let Some(class) = components.patch_overrides.main_class.as_deref().or_else(|| {
                    components.patch_overrides.traits.iter().any(|value| value == "noapplet").then_some(details.main_class.as_str())
                }) {
                    jvm_args.push(format!("-Dprismrust.legacy.mainClass={class}"));
                }
                game_args = legacy_applet::arguments(
                    &title,
                    settings,
                    session,
                    target.as_ref(),
                    game_args,
                );
            } else if let Some(target) = &target {
                append_target_arguments(
                    &mut game_args,
                    details.arguments.as_ref(),
                    &components.patch_overrides.traits,
                    &platform,
                    target,
                )?;
            }
            check_cancelled(cancelled)?;
            apply_workaround_jvm_args(
                settings,
                major_version,
                legacy_services && !settings.cache_only,
                has_jar_mods,
                &mut jvm_args,
                &notify,
            );
            if online_fixes {
                jvm_args.push(legacy_applet::ONLINE_FIXES_OPTION.into());
            }
            if settings.window_icon.is_some() && game_dir.join("icon.png").is_file() {
                if legacy_applet {
                    jvm_args.push("-Dprismrust.legacy.windowIcon=icon.png".into());
                }
                #[cfg(target_os = "macos")]
                jvm_args.push("-Xdock:icon=icon.png".into());
            }
            #[cfg(target_os = "macos")]
            jvm_args.push(format!("-Xdock:name={title}"));
            let skin_server = if !session.is_online()
                && let Some(launch_skin) = &session.skin
            {
                let server = crate::skins::local_server::LocalSkinServer::start(
                    &session.username,
                    &session.uuid,
                    launch_skin,
                )?;
                jvm_args.push(format!(
                    "-Dminecraft.api.discovery.host={}",
                    server.discovery_url()
                ));
                Some(server)
            } else {
                None
            };
            let extra_jvm_args: Vec<String> = components
                .extra_jvm_args
                .into_iter()
                .map(|arg| strip_verbatim_prefix_in_arg(&expand_profile_values(&arg, &profile_values)))
                .collect();
            let loader_jvm: Vec<std::ffi::OsString> = loader_jvm
                .into_iter()
                .map(|arg| {
                    std::ffi::OsString::from(strip_verbatim_prefix_in_arg(&arg.to_string_lossy()))
                })
                .collect();
            let discord_arg = discord_detection_jvm_arg(
                &configured_jvm_args,
                &jvm_args,
                &loader_jvm,
                &main_class,
                &game_args,
            );
            let mut jvm_arguments = user_jvm_args
                .into_iter()
                .chain(extra_jvm_args)
                .chain(agent_jvm_args)
                .chain(jvm_args)
                .chain(discord_arg.into_iter().map(str::to_owned))
                .map(std::ffi::OsString::from)
                .chain(loader_jvm)
                .chain(heap_args.into_iter().map(std::ffi::OsString::from))
                .chain(log_arg.into_iter().map(std::ffi::OsString::from))
                .collect::<Vec<_>>();
            jvm_arguments.extend(launcher_properties(
                &instance.name, &title, settings, legacy_applet, &main_class, &game_args,
            ).into_iter().map(std::ffi::OsString::from));
            let profiled = settings.profiler.as_ref().map(|profiler| {
                let class = (!(legacy_applet || online_fixes)).then_some(main_class.as_str());
                let implicit_classpath = effective_env.iter().find_map(|(key, value)| {
                    let matches = if cfg!(windows) {
                        key.eq_ignore_ascii_case("CLASSPATH")
                    } else {
                        key == "CLASSPATH"
                    };
                    matches.then_some(value.as_str())
                }).unwrap_or(".");
                super::profiler::StartupGate::prepare(&mut jvm_arguments, class, implicit_classpath)
                    .map(|gate| (profiler, gate))
            }).transpose()?;
            diagnostic(&format!("Main class: {main_class}\n"))?;
            let native_files = fs::read_dir(&natives_dir)
                .into_iter().flatten().flatten()
                .map(|entry| format!("  {}", entry.path().display()))
                .collect::<std::collections::BTreeSet<_>>();
            diagnostic(&format!(
                "Libraries:\n{}\n\nNative libraries:\n{}\n\nNatives path:\n  {}\n",
                classpath.iter().map(|path| format!("  {}", path.display())).collect::<Vec<_>>().join("\n"),
                native_files.into_iter().collect::<Vec<_>>().join("\n"),
                natives_dir.display(),
            ))?;
            diagnostic(&format!(
                "Java Arguments:\n  {}\n\nMinecraft arguments:\n  {}\n",
                diagnostic_args(jvm_arguments.iter().map(|arg| arg.to_string_lossy())),
                diagnostic_args(game_args.iter().map(|arg| Cow::Borrowed(arg.as_str()))),
            ))?;
            let window_size = if settings.window_maximized {
                "max (if available)".into()
            } else {
                settings.window_size.map_or_else(|| "game default".into(), |(width, height)| format!("{width} x {height}"))
            };
            diagnostic(&format!("Window size: {window_size}\n"))?;
            let game_hook = CommandContext { environment: &effective_env, ..game_hook };
            let mut command = if legacy_applet || online_fixes {
                let args = if legacy_applet {
                    game_args
                } else {
                    std::iter::once(main_class).chain(game_args).collect()
                };
                let (program, arguments) = legacy_applet::host_command(&java, jvm_arguments, args, legacy_applet)?;
                game_hook.prepare_game_with_program(&program, effective_wrapper, arguments)?
            } else {
                let entry = profiled.as_ref().map_or(main_class.as_str(), |(_, gate)| {
                    gate.entry_class(&main_class)
                });
                let arguments = jvm_arguments.into_iter()
                    .chain([std::ffi::OsString::from(entry)])
                    .chain(game_args.into_iter().map(std::ffi::OsString::from));
                game_hook.prepare_game(effective_wrapper, arguments)?
            };
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            stage(format!("Launching Minecraft {}…", details.id))?;
            (command, java, skin_server, major_version, profiled)
        };
        run_game_with_redactor(
            command,
            log.try_clone()?,
            cancelled,
            &emit,
            &game_state,
            profiled,
            settings.enable_feral_gamemode,
            &redactor,
            java_major,
        )?;
        drop(_skin_server);
        let game_hook = CommandContext {
            java: &java,
            ..hook
        };
        run_hook(
            &game_hook,
            CommandPhase::PostExit,
            &settings.commands.post_exit,
        )
    })();
    run_result.inspect_err(|error| {
        let redacted = redact(&format!("{error:#}"));
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            let _ = writeln!(&log, "\nLaunch was canceled");
        } else {
            let _ = writeln!(&log, "\nLaunch failed: {redacted}");
        }
        let _ = (&log).flush();
    })
}

fn scan_launch_mods(game_dir: &Path, cache: &Path, cancelled: &AtomicBool) -> Result<String> {
    use std::fmt::Write as _;

    let mut diagnostics = String::new();
    for (kind, label) in [
        (ResourceKind::Mods, "Mods"),
        (ResourceKind::CoreMods, "Core Mods"),
        (ResourceKind::NilMods, "Nilmods"),
    ] {
        check_cancelled(cancelled)?;
        let folder = game_dir.join(kind.folder_name());
        match scan_resources_with_cancel(&folder, kind, Some(cache), None, None, Some(cancelled)) {
            Ok(scan) if !scan.entries.is_empty() => {
                writeln!(diagnostics, "{label}:")?;
                for entry in scan.entries {
                    check_cancelled(cancelled)?;
                    let (marker, state) = if entry.enabled { ("✔", "") } else { ("✘", " (disabled)") };
                    writeln!(diagnostics, "  [{marker}] {}{state}", entry.name)?;
                }
                diagnostics.push('\n');
            }
            Ok(_) => {}
            Err(error) => {
                check_cancelled(cancelled)?;
                writeln!(diagnostics, "[WARN] Could not scan {}: {error:#}", folder.display())?;
            }
        }
    }
    Ok(diagnostics)
}

fn save_launch_icon(icon: &image::RgbaImage, game_dir: &Path) -> Result<()> {
    use image::ImageEncoder as _;

    let mut staged = NamedTempFile::new_in(game_dir)?;
    image::codecs::png::PngEncoder::new(staged.as_file_mut())
        .write_image(icon.as_raw(), icon.width(), icon.height(), image::ExtendedColorType::Rgba8)?;
    staged.persist(game_dir.join("icon.png"))?;
    Ok(())
}

fn launcher_properties(
    name: &str,
    title: &str,
    settings: &LaunchSettings,
    legacy_applet: bool,
    main_class: &str,
    game_args: &[String],
) -> Vec<String> {
    let mut properties = vec![
        "-Dminecraft.launcher.brand=PrismLauncher".into(),
        format!("-Dminecraft.launcher.version={}", crate::build_config::APP_VERSION),
        format!("-Dorg.prismlauncher.instance.name={name}"),
        format!("-Dorg.prismlauncher.instance.icon.id={name}"),
        "-Dorg.prismlauncher.instance.icon.path=icon.png".into(),
        format!("-Dorg.prismlauncher.window.title={title}"),
        format!("-Dmultimc.instance.title={name}"),
        format!("-Dmultimc.instance.icon={name}"),
    ];
    // The legacy launcher reports maximized separately from its restore size.
    if legacy_applet && settings.window_maximized {
        properties.push("-Dorg.prismlauncher.window.dimensions=maximized".into());
    } else if let Some((width, height)) = settings.window_size {
        properties.push(format!("-Dorg.prismlauncher.window.dimensions={width}x{height}"));
    }
    if !legacy_applet {
        properties.push(format!("-Dorg.prismlauncher.launch.mainclass={main_class}"));
        properties.push(format!("-Dorg.prismlauncher.launch.gameargs={}", game_args.join("\u{1f}")));
    }
    properties
}

fn print_auth_host_diagnostics(cancelled: &AtomicBool, diagnostic: &impl Fn(&str) -> Result<()>) -> Result<()> {
    const HOSTS: &[&str] = &["login.microsoftonline.com", "session.minecraft.net", "textures.minecraft.net", "api.mojang.com"];
    let addresses = server_lookup::diagnostic_addresses(HOSTS, cancelled).unwrap_or_default();
    check_cancelled(cancelled)?;
    for (index, host) in HOSTS.iter().enumerate() {
        let addresses = addresses.get(index).filter(|addresses| !addresses.is_empty())
            .map(|addresses| addresses.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "))
            .unwrap_or_else(|| "N/A".into());
        diagnostic(&format!("{host} resolves to:\n  {addresses}\n"))?;
    }
    Ok(())
}

pub(crate) fn validate_launch_profile(instance: &Instance) -> Result<()> {
    launch_components(instance).map(|_| ())
}

pub(crate) fn launch_components(instance: &Instance) -> Result<LaunchComponents> {
    // UI validation must never contact a metadata server.
    launch_components_with(instance, |_, _| Ok(None))
}

pub(super) fn launch_components_with(
    instance: &Instance,
    mut fetch: impl FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<LaunchComponents> {
    use crate::instances::components::{
        PatchJvmArguments, apply_component_patch, enabled_component_patch, is_local_agent_uid,
    };
    let mut patch_jvm = PatchJvmArguments::default();
    let mut patch_overrides = ComponentPatchOverrides::default();
    let pack: Components = read_json_file(&instance.path.join("mmc-pack.json"), METADATA_LIMIT)
        .context("Read instance components")?;
    let mut selected = None;
    let mut lite_loader = None;
    let mut runtime_libraries = Vec::<RuntimeSelection>::new();
    let mut mappings_present = false;
    let mut minecraft_present = false;
    let mut active_versions = BTreeMap::new();
    let mut extension_requirements = Vec::new();
    for component in pack.components {
        let uid = component.uid.as_str();
        let mut patch = if component.disabled { None } else { enabled_component_patch(instance, uid)? };
        let kind = RuntimeKind::from_uid(uid);
        let loader = MinecraftLoader::from_uid(uid);
        if !component.disabled && patch.is_none() && kind.is_none()
            && uid != "net.minecraft.java"
            && !is_local_jar_mod(uid) && !is_local_agent_uid(uid)
        {
            let version = component.version.as_deref().filter(|version| !version.is_empty())
                .or(component.cached_version.as_deref())
                .or_else(|| (uid == "net.minecraft").then_some(instance.version.as_str()))
                .filter(|value| !value.is_empty())
                .with_context(|| format!("Component {uid} has no selected version"))?;
            segment(version)?;
            patch = fetch(uid, version).with_context(|| format!("Resolve component {uid} {version}"))?;
        }
        if !component.disabled {
            let active_version = patch.as_ref().and_then(|value| value["version"].as_str())
                .filter(|version| !version.is_empty())
                .or(component.version.as_deref())
                .or(component.cached_version.as_deref())
                .unwrap_or_else(|| if uid == "net.minecraft" { instance.version.as_str() } else { "" });
            ensure!(active_versions.insert(uid.to_owned(), active_version.to_owned()).is_none(),
                "Multiple copies of component {uid} are enabled");
        }
        if let Some(value) = &patch {
            if !matches!(loader, Some(MinecraftLoader::LiteLoader))
                && let Some(requires) = value.get("requires")
            {
                let requirements: Vec<crate::meta::MetaRequirement> = serde_json::from_value(requires.clone())
                    .with_context(|| format!("Invalid requirements in component {uid}"))?;
                for requirement in requirements {
                    if requirement.uid == "net.minecraft" {
                        if let Some(version) = requirement.exact() {
                            ensure!(version == instance.version,
                                "Component {uid} requires Minecraft {version}, found {}", instance.version);
                        }
                    } else if uid != "net.minecraft" && loader.is_none() && kind.is_none() {
                        extension_requirements.push((uid.to_owned(), requirement));
                    }
                }
            }
            apply_component_patch(instance, uid, value, &mut patch_overrides, &mut patch_jvm)
                .with_context(|| format!("Apply component {uid}"))?;
        }
        if let Some(kind) = kind {
            ensure!(
                !runtime_libraries.iter().any(|selection| selection.kind == kind),
                "The instance has multiple {} components",
                component.uid
            );
            mappings_present |= !kind.is_lwjgl() && !component.disabled;
            let has_local_libraries = patch.as_ref().is_some_and(|patch| {
                patch["libraries"].is_array() || patch["+libraries"].is_array()
            });
            runtime_libraries.push(RuntimeSelection {
                kind,
                version: component.version.or(component.cached_version),
                disabled: component.disabled,
                has_local_libraries,
            });
            continue;
        }
        if component.disabled {
            continue;
        }
        match component.uid.as_str() {
            "net.minecraft" => {
                ensure!(!minecraft_present, "The instance has multiple enabled Minecraft components");
                ensure!(!instance.version.trim().is_empty(), "Select a Minecraft version in Edit → Version");
                minecraft_present = true;
            }
            "net.minecraft.java" => {}
            uid if is_local_jar_mod(uid) => {}
            uid => {
                let Some(loader) = loader else { continue };
                let version = component
                    .version
                    .with_context(|| format!("{} has no selected version", loader.name()))?;
                segment(&version)?;
                if matches!(loader, MinecraftLoader::LiteLoader) {
                    ensure!(lite_loader.is_none(), "Enable only one LiteLoader component");
                    let coordinate = format!("com.mumfrey:liteloader:{version}");
                    let local_patch = patch.as_ref().filter(|patch| {
                        patch["libraries"].as_array().is_some_and(|libraries| {
                            libraries.iter().any(|library| {
                                library["name"] == coordinate && library["MMC-hint"] == "local"
                            })
                        })
                    });
                    if let Some(patch) = local_patch {
                        ensure!(
                            patch["uid"] == uid && patch["version"] == version,
                            "The local LiteLoader patch does not match the selected version"
                        );
                        ensure!(patch["requires"].as_array().is_some_and(|requires| {
                            requires.iter().any(|entry| {
                                entry["uid"] == "net.minecraft" && entry["equals"] == instance.version
                            })
                        }), "The local LiteLoader patch does not support Minecraft {}", instance.version);
                    }
                    lite_loader = Some(LiteLoaderSelection { version, local: local_patch.is_some() });
                } else {
                    ensure!(selected.is_none(), "Select only one Minecraft mod loader");
                    selected = Some((loader, version));
                }
            }
        }
    }
    for (owner, requirement) in extension_requirements {
        let actual = active_versions.get(&requirement.uid).with_context(|| {
            format!("Component {owner} requires an enabled {} component", requirement.uid)
        })?;
        if let Some(version) = requirement.exact() {
            ensure!(version == actual, "Component {owner} requires {} {version}, found {actual}", requirement.uid);
        }
    }
    ensure!(minecraft_present, "Enable a Minecraft component in Edit → Version");
    ensure!(
        lite_loader.is_none() || selected.as_ref().is_none_or(|(loader, _)|
            !crate::instances::components::loader_components_conflict(loader.uid(), MinecraftLoader::LiteLoader.uid())),
        "LiteLoader can only be combined with Forge"
    );
    ensure!(
        !mappings_present || selected.is_some() || lite_loader.is_some(),
        "The instance needs a mod loader for its mappings"
    );
    Ok(LaunchComponents {
        loader: selected,
        lite_loader,
        runtime_libraries,
        extra_jvm_args: patch_jvm.extra,
        agents: patch_jvm.agents,
        patch_overrides,
    })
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

fn is_missing_executable(error: &anyhow::Error) -> bool {
    error.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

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
    pub(super) automatic: bool,
    pub(super) executable: PathBuf,
    pub(super) platform: Platform,
    pub(super) major_version: u32,
    pub(super) bits: Option<u8>,
    pub(super) version: String,
    pub(super) vendor: String,
}

#[cfg(test)]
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
        JavaSelection {
            configured,
            required,
            compatible_majors: &compatible_java_majors(required, &[]),
            settings,
        },
        cancelled,
        notify,
        discover,
        install,
        |java, required, cancelled| inspect_java(java, required, cancelled, None),
    )
}

pub(super) struct JavaSelection<'a> {
    pub(super) configured: &'a Path,
    pub(super) required: u32,
    pub(super) compatible_majors: &'a [u32],
    pub(super) settings: &'a LaunchSettings,
}

pub(super) fn select_launch_java_with(
    selection: JavaSelection<'_>,
    cancelled: &AtomicBool,
    notify: &impl Fn(String),
    discover: impl FnOnce(&Path, &AtomicBool) -> Vec<JavaRuntime>,
    install: impl FnOnce(&Path, &AtomicBool) -> Result<Option<JavaRuntime>>,
    inspect: impl Fn(&Path, u32, &AtomicBool) -> Result<LaunchJava>,
) -> Result<LaunchJava> {
    let JavaSelection {
        configured,
        required,
        compatible_majors,
        settings,
    } = selection;
    let can_use = |java: &LaunchJava| {
        is_compatible_java(java.major_version, compatible_majors, required)
            || settings.ignore_java_compatibility
    };
    let automatic_enabled = (settings.autodiscover_java || settings.autodownload_java)
        && (settings.java_search_root.is_some() || !settings.pinned_java_paths.is_empty());
    if !automatic_enabled || (settings.instance_java_override && configured.is_file()) {
        return inspect(configured, required, cancelled);
    }
    for &major in compatible_majors {
        let Some(pinned) = settings.pinned_java_paths.get(&major) else {
            continue;
        };
        let candidate = java_executable(pinned).and_then(|path| inspect(&path, required, cancelled));
        check_cancelled(cancelled)?;
        if let Ok(mut java) = candidate && java.major_version == major && can_use(&java) {
            java.automatic = true;
            return Ok(java);
        }
        notify(format!("The pinned Java {major} runtime is unavailable or incompatible: {pinned}"));
    }
    if let Some(root) = &settings.java_search_root {
        if settings.autodiscover_java && !settings.autodownload_java {
            notify(format!("Looking for a local Java {required} installation…"));
            let installations = discover(root, cancelled);
            check_cancelled(cancelled)?;
            for runtime in installations.into_iter().filter(|runtime| {
                is_compatible_java(runtime.major_version, compatible_majors, required)
            }) {
                let executable = graphical_java_executable(runtime.path);
                let inspected = inspect(&executable, required, cancelled);
                check_cancelled(cancelled)?;
                if let Ok(mut java) = inspected && can_use(&java) {
                    java.automatic = true;
                    return Ok(java);
                }
            }
        }
        if settings.autodownload_java
            && let Some(runtime) = install(root, cancelled)?
        {
            check_cancelled(cancelled)?;
            let executable = graphical_java_executable(runtime.path);
            let mut installed = inspect(&executable, required, cancelled)?;
            ensure!(
                can_use(&installed),
                "Automatically installed Java {} is incompatible with this instance",
                installed.major_version
            );
            installed.automatic = true;
            return Ok(installed);
        }
    }
    inspect(configured, required, cancelled)
}

#[allow(clippy::too_many_arguments)]
fn install_launch_java_for_majors(
    root: &Path,
    major: u32,
    compatible_majors: &[u32],
    component: Option<&str>,
    cancelled: &AtomicBool,
    workers: usize,
    notify: &impl Fn(String),
    progress: Option<&Arc<TaskProgress>>,
) -> Result<Option<JavaRuntime>> {
    if let Some(found) =
        install_launch_java(root, major, component, cancelled, workers, notify, progress)?
    {
        return Ok(Some(found));
    }
    for &candidate in compatible_majors {
        if candidate != major
            && let Some(found) =
                install_launch_java(root, candidate, None, cancelled, workers, notify, progress)?
        {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

fn install_launch_java(
    root: &Path,
    major: u32,
    component: Option<&str>,
    cancelled: &AtomicBool,
    workers: usize,
    notify: &impl Fn(String),
    progress: Option<&Arc<TaskProgress>>,
) -> Result<Option<JavaRuntime>> {
    {
        use crate::managed_java::{self, InstallProgress};
        if managed_java::platform_name().is_some() {
            let progress_cb = |phase| match phase {
                InstallProgress::ReadingMetadata => {
                    notify(format!("Reading managed Java {major} metadata…"));
                }
                InstallProgress::Downloading { completed, total } => {
                    if completed == 0 || completed == total || completed % 50 == 0 {
                        notify(format!(
                            "Downloading Java {major} ({completed}/{total} files)…"
                        ));
                    }
                }
                InstallProgress::Verifying => {
                    notify(format!("Verifying Java {major}…"));
                }
            };
            let install = |component| managed_java::install_for_launch_with_progress(
                root, major, component, cancelled, workers, progress_cb, progress,
            );
            let mut result = install(component);
            if component.is_some() && result.as_ref().is_err_and(|error| error.is::<managed_java::RuntimeUnavailable>()) {
                check_cancelled(cancelled)?;
                result = install(None);
            }
            return match result {
                Ok(runtime) => Ok(Some(runtime)),
                Err(error) if error.is::<managed_java::RuntimeUnavailable>() => {
                    notify(error.to_string());
                    Ok(None)
                }
                Err(error) => Err(error).context("Automatically install managed Java"),
            };
        }
    }
    Ok(None)
}

fn inspect_java(java: &Path, required: u32, cancelled: &AtomicBool, cache_dir: Option<&Path>) -> Result<LaunchJava> {
    let properties = launch_java_properties_cached(java, cancelled, cache_dir).with_context(|| {
        format!(
            "Check Java {}. Configure a Java {required} runtime in Settings",
            java.display()
        )
    })?;
    Ok(LaunchJava {
        automatic: false,
        executable: java.to_path_buf(),
        platform: Platform {
            name: platform_name(std::env::consts::OS)?,
            arch: properties.arch,
            version: properties.os_version,
        },
        major_version: properties.major_version,
        bits: properties.bits,
        version: properties.version,
        vendor: properties.vendor,
    })
}

#[cfg(test)]
pub(super) fn java_compatibility_warning(
    installed: u32,
    required: u32,
    ignore_compatibility: bool,
) -> Result<Option<String>> {
    java_compatibility_warning_for_majors(
        installed,
        &compatible_java_majors(required, &[]),
        required,
        ignore_compatibility,
    )
}

pub(super) fn java_compatibility_warning_for_majors(
    installed: u32,
    compatible_majors: &[u32],
    required: u32,
    ignore_compatibility: bool,
) -> Result<Option<String>> {
    if is_compatible_java(installed, compatible_majors, required) {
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

pub(super) fn platform_name(os: &'static str) -> Result<&'static str> {
    match os {
        "macos" => Ok("osx"),
        "windows" | "linux" | "freebsd" | "openbsd" => Ok(os),
        other => bail!("Minecraft download rules are unavailable for {other}"),
    }
}

fn supports_quick_play(
    arguments: Option<&Arguments>,
    traits: &[String],
    platform: &Platform,
    feature: &str,
) -> Result<bool> {
    if traits.iter().any(|value| value.strip_prefix("feature:") == Some(feature)) {
        return Ok(true);
    }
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
    traits: &[String],
    platform: &Platform,
    target: &ResolvedLaunchTarget<'_>,
) -> Result<()> {
    match target {
        ResolvedLaunchTarget::Server { address, port } => {
            if !address.is_empty() {
                if supports_quick_play(arguments, traits, platform, "is_quick_play_multiplayer")? {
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
                && supports_quick_play(arguments, traits, platform, "is_quick_play_singleplayer")? =>
        {
            args.extend(["--quickPlaySingleplayer".into(), (*world).into()]);
        }
        ResolvedLaunchTarget::World(_) => {}
    }
    Ok(())
}

fn append_tweaker(args: &mut Vec<String>, tweaker: &str) {
    if !args.windows(2).any(|pair| pair == ["--tweakClass", tweaker]) {
        args.extend(["--tweakClass".into(), tweaker.to_owned()]);
    }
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
    lookup_srv: bool,
    notify: &impl Fn(&str) -> Result<()>,
    lookup: impl FnOnce(&str, &AtomicBool) -> Result<Option<(String, u16)>>,
) -> Result<ResolvedLaunchTarget<'a>> {
    check_cancelled(cancelled)?;
    let server = match target {
        LaunchTarget::World(world) => return Ok(ResolvedLaunchTarget::World(world)),
        LaunchTarget::Server(server) => server,
    };
    let (address, port) = server_address(server);
    if lookup_srv && port == DEFAULT_MINECRAFT_PORT
        && !address.is_empty()
        && address.parse::<std::net::IpAddr>().is_err()
    {
        let query = format!("_minecraft._tcp.{address}");
        let result = lookup(&query, cancelled);
        check_cancelled(cancelled)?;
        match result {
            Ok(Some((address, port))) => {
                notify(&format!("Resolved server address {query} to {address} with port {port}"))?;
                return Ok(ResolvedLaunchTarget::Server {
                    address: Cow::Owned(address),
                    port,
                });
            }
            Ok(None) => {
                notify(&format!("Server SRV lookup for {query} returned no usable records. Using {address}:{port}."))?;
            }
            Err(error) => {
                notify(&format!("Server SRV lookup for {query} failed: {error:#}. Using {address}:{port}."))?;
            }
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

fn expand_profile_values(template: &str, values: &BTreeMap<&str, &str>) -> String {
    let mut output = String::new();
    let mut remaining = template;
    while let Some((prefix, token)) = remaining.split_once("${") {
        let Some((key, rest)) = token.split_once('}') else { break };
        output.push_str(prefix);
        output.push_str(values.get(key).copied().unwrap_or_default());
        remaining = rest;
    }
    output.push_str(remaining);
    output
}

fn interpolate(
    args: &[Argument],
    platform: &Platform,
    values: &BTreeMap<&str, &str>,
    features: &[&str],
) -> Result<Vec<String>> {
    let mut resolved = Vec::new();
    for arg in args {
        match arg {
            Argument::Simple(value) => resolved.push(expand_values(value, values)?),
            Argument::Conditional { rules, value } if allowed_with_features(Some(rules), platform, features)? => {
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

fn jvm_native_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        super::windows_native_path::for_java(path)
    }
    #[cfg(not(windows))]
    {
        path
    }
}

fn xrandr_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        std::env::var_os("PATH").is_some_and(|paths| {
            std::env::split_paths(&paths).any(|directory| {
                fs::metadata(directory.join("xrandr")).is_ok_and(|metadata| {
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                })
            })
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

pub(super) fn apply_platform_jvm_args(
    platform: &Platform, traits: &[String], uses_lwjgl2: bool,
    has_xrandr: impl FnOnce() -> bool, jvm: &mut Vec<String>,
) {
    match platform.name {
        "osx" if traits.iter().any(|value| value == "FirstThreadOnMacOS") => {
            append_flag_if_missing(jvm, "-XstartOnFirstThread");
        }
        "windows" => append_flag_if_missing(
            jvm, "-XX:HeapDumpPath=MojangTricksIntelDriversForPerformance_javaw.exe_minecraft.exe.heapdump",
        ),
        "linux" if uses_lwjgl2 && !has_xrandr() => append_flag_if_missing(jvm, "-DLWJGL_DISABLE_XRANDR=true"),
        _ => {}
    }
}

fn launch_arguments(
    details: &VersionDetails,
    patch_game_args: Option<&str>,
    platform: &Platform,
    values: &BTreeMap<&str, &str>,
    features: &[&str],
) -> Result<(Vec<String>, Vec<String>)> {
    let profile_args = |args: &str| args.split_ascii_whitespace()
        .map(|arg| expand_profile_values(arg, values))
        .collect();
    if let Some(arguments) = &details.arguments {
        let game = match patch_game_args {
            Some(args) => profile_args(args),
            None => interpolate(&arguments.game, platform, values, features)?,
        };
        return Ok((
            interpolate(&arguments.jvm, platform, values, features)?,
            game,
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
    let legacy = patch_game_args.or(details.minecraft_arguments.as_deref())
        .context("Minecraft version does not provide launch arguments")?;
    Ok((jvm, profile_args(legacy)))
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

struct GameProcessTree {
    #[cfg(unix)]
    group: Option<libc::pid_t>,
    #[cfg(windows)]
    job: Option<std::os::windows::io::OwnedHandle>,
}

impl GameProcessTree {
    fn attach(child: &Child) -> Self {
        #[cfg(unix)]
        return Self { group: libc::pid_t::try_from(child.id()).ok() };
        #[cfg(windows)]
        {
            use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
            use windows::Win32::Foundation::HANDLE;
            use windows::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
            use windows::core::PCWSTR;

            let attach = || -> windows::core::Result<OwnedHandle> {
                // SAFETY: The new job has no name or inheritable attributes. Its handle is owned
                // here. `child` keeps the process handle valid for the assignment.
                unsafe {
                    let handle = CreateJobObjectW(None, PCWSTR::null())?;
                    let job = OwnedHandle::from_raw_handle(handle.0);
                    AssignProcessToJobObject(handle, HANDLE(child.as_raw_handle()))?;
                    Ok(job)
                }
            };
            let job = attach().inspect_err(|error| {
                log::warn!(target: "launcher::launch", "Could not supervise the game process tree: {error}");
            }).ok();
            Self { job }
        }
    }

    fn release(&mut self) {
        #[cfg(unix)]
        { self.group = None; }
        #[cfg(windows)]
        { self.job = None; }
    }
}

impl Drop for GameProcessTree {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(group) = self.group {
            // SAFETY: The launcher created this process group for the game.
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
        #[cfg(windows)]
        if let Some(job) = &self.job {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::Foundation::HANDLE;
            use windows::Win32::System::JobObjects::TerminateJobObject;
            // SAFETY: `job` owns this handle and contains only the launched game and its children.
            let _ = unsafe { TerminateJobObject(HANDLE(job.as_raw_handle()), 1) };
        }
    }
}

#[derive(Default)]
pub(crate) struct SessionRedactor {
    replacements: Vec<(String, &'static str)>,
}

impl SessionRedactor {
    pub(crate) fn new(session: &Session) -> Self {
        let mut replacements = Vec::new();
        // Replace composite `session` (`token:<access>:<uuid>`) before individual `access_token` / `uuid`.
        if session.session != "-" && !session.session.trim().is_empty() {
            replacements.push((session.session.clone(), "<SESSION ID>"));
        }
        if session.access_token != "0" && !session.access_token.trim().is_empty() {
            replacements.push((session.access_token.clone(), "<ACCESS TOKEN>"));
        }
        if !session.uuid.trim().is_empty() {
            replacements.push((session.uuid.clone(), "<PROFILE ID>"));
        }
        if session.username.trim().len() >= 3 {
            replacements.push((session.username.clone(), "<PROFILE NAME>"));
        }
        replacements.sort_by_key(|(secret, _)| std::cmp::Reverse(secret.len()));
        Self { replacements }
    }

    pub(crate) fn redact(&self, input: &str) -> String {
        let mut out = input.to_owned();
        for (secret, placeholder) in &self.replacements {
            if !secret.is_empty() {
                out = out.replace(secret, placeholder);
            }
        }
        out
    }
}

#[cfg(test)]
pub(super) fn run_game(
    command: Command,
    log: File,
    cancelled: &AtomicBool,
    notify: &impl Fn(String),
    game_state: &impl Fn(GameProcessState),
    profiled: Option<(&super::profiler::Profiler, super::profiler::StartupGate)>,
) -> Result<()> {
    run_game_with_redactor(
        command,
        log,
        cancelled,
        notify,
        game_state,
        profiled,
        false,
        &SessionRedactor::default(),
        18,
    )
}

#[cfg(windows)]
pub(super) fn decode_windows_java_output(bytes: &[u8], code_page: u32) -> Option<String> {
    use windows::Win32::Globalization::{MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar};
    if bytes.is_empty() {
        return Some(String::new());
    }
    let flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
    // SAFETY: Windows receives slice lengths and only writes within the output buffer.
    let len = unsafe { MultiByteToWideChar(code_page, flags, bytes, None) };
    if len == 0 {
        return None;
    }
    let mut wide = vec![0; len as usize];
    let written = unsafe { MultiByteToWideChar(code_page, flags, bytes, Some(&mut wide)) };
    (written > 0).then(|| String::from_utf16_lossy(&wide[..written as usize]))
}

fn decode_game_output(bytes: &[u8], java_major: u32) -> Cow<'_, str> {
    #[cfg(windows)]
    if java_major < 18
        && let Some(line) = decode_windows_java_output(bytes, windows::Win32::Globalization::CP_ACP)
    {
        return Cow::Owned(line);
    }
    #[cfg(not(windows))]
    let _ = java_major;
    String::from_utf8_lossy(bytes)
}

fn game_exit_state(status: std::process::ExitStatus) -> GameProcessState {
    match status.code() {
        #[cfg(windows)]
        Some(code) if (0xC000_0000..=0xCFFF_FFFF).contains(&(code as u32)) => GameProcessState::Crashed,
        Some(code) => GameProcessState::Exited { code },
        None => GameProcessState::Crashed,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_game_with_redactor(
    mut command: Command,
    log: File,
    cancelled: &AtomicBool,
    notify: &impl Fn(String),
    game_state: &impl Fn(GameProcessState),
    mut profiled: Option<(&super::profiler::Profiler, super::profiler::StartupGate)>,
    feral_gamemode: bool,
    redactor: &SessionRedactor,
    java_major: u32,
) -> Result<()> {
    const POLL: Duration = Duration::from_millis(100);
    check_cancelled(cancelled)?;
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = ChildGuard(command.spawn().map_err(|error| {
        game_state(GameProcessState::FailedToStart);
        error
    }).context("Start Minecraft Java process")?);
    let mut process_tree = GameProcessTree::attach(&child.0);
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
    // Buffer log writes and drain JVM output during profiler startup as well as gameplay.
    // A Java agent can otherwise fill the bounded output channel before the
    // JVM reaches the application entry point and prevent the gate from firing.
    let mut log = BufWriter::new(log);
    let mut log_error = None;
    let mut parsers = [LogParser::default(), LogParser::default()];
    #[cfg(target_os = "linux")]
    let mut game_mode = None;
    #[cfg(not(target_os = "linux"))]
    let _ = feral_gamemode;
    let pid = if let Some((profiler, gate)) = profiled.as_mut() {
        let startup = gate.wait_for_launch(&mut child.0, profiler, cancelled, || {
            for (stream, bytes) in rx.try_iter().take(256) {
                let line = decode_game_output(&bytes, java_major);
                for item in parsers[stream].push_line(&line) {
                    publish_game_output(item, &mut log, &mut log_error, notify, redactor);
                }
            }
            if let Err(error) = log.flush() {
                log_error.get_or_insert(error);
            }
        }, |prompt| {
            log::info!(target: "launcher::launch", "Minecraft JVM {} is waiting for the profiler", prompt.pid);
            #[cfg(target_os = "linux")]
            if feral_gamemode {
                game_mode = super::linux_performance::GameModeSession::request(prompt.pid);
            }
            notify(redactor.redact(&prompt.message));
            game_state(GameProcessState::ProfilerReady(prompt));
        });
        match startup {
            Ok(pid) => pid,
            Err(error) => {
                drop(process_tree);
                drop(child);
                let deadline = Instant::now() + OUTPUT_DRAIN_GRACE;
                while Instant::now() < deadline {
                    let Ok((stream, bytes)) = rx.recv_timeout(POLL) else { break };
                    let line = decode_game_output(&bytes, java_major);
                    for item in parsers[stream].push_line(&line) {
                        publish_game_output(item, &mut log, &mut log_error, notify, redactor);
                    }
                }
                for item in parsers.iter_mut().filter_map(LogParser::finish) {
                    publish_game_output(item, &mut log, &mut log_error, notify, redactor);
                }
                let _ = log.flush();
                let is_cancelled = cancelled.load(std::sync::atomic::Ordering::Acquire)
                    || error.to_string() == "Profiler launch cancelled";
                game_state(if is_cancelled { GameProcessState::Aborted } else { GameProcessState::FailedToStart });
                return Err(error).context("Start the Minecraft profiler");
            }
        }
    } else {
        #[cfg(target_os = "linux")]
        if feral_gamemode {
            game_mode = super::linux_performance::GameModeSession::request(child.0.id());
        }
        child.0.id()
    };
    let pid = format!("Minecraft process ID: {pid}");
    writeln!(log, "{pid}\n").context("Write Minecraft process ID")?;
    notify(pid);
    game_state(GameProcessState::Started);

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
                    let line = decode_game_output(&bytes, java_major);
                    for item in parsers[stream].push_line(&line) {
                        publish_game_output(item, &mut log, &mut log_error, notify, redactor);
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
                    game_state(game_exit_state(status));
                    Instant::now()
                });
                if !streams_open || exited.elapsed() >= OUTPUT_DRAIN_GRACE {
                    break Ok(status);
                }
            }
        }
    };
    for item in parsers.iter_mut().filter_map(LogParser::finish) {
        publish_game_output(item, &mut log, &mut log_error, notify, redactor);
    }
    if let Err(err) = log.flush() {
        log_error.get_or_insert(err);
    }
    #[cfg(target_os = "linux")]
    drop(game_mode);
    let status = match status {
        Ok(status) => {
            process_tree.release();
            status
        }
        Err(error) => {
            drop(process_tree);
            drop(child);
            game_state(GameProcessState::Aborted);
            return Err(error);
        }
    };
    ensure!(
        status.success(),
        "Minecraft exited with {status}. See the instance launch log"
    );
    if let Some(err) = log_error {
        return Err(err).context("Write Minecraft launch log");
    }
    Ok(())
}

fn diagnostic_args<'a>(arguments: impl IntoIterator<Item = Cow<'a, str>>) -> String {
    let mut redacted = Vec::new();
    let mut hide_next = false;
    for argument in arguments {
        if std::mem::take(&mut hide_next) {
            redacted.push("<redacted>".to_owned());
            continue;
        }
        let (key, value) = argument.split_once('=').map_or((argument.as_ref(), None), |(key, value)| (key, Some(value)));
        let sensitive = key == "-Dorg.prismlauncher.launch.gameargs" || key.starts_with('-') && {
            let key = key.to_ascii_lowercase();
            ["token", "password", "secret", "credential"].iter().any(|field| key.contains(field))
        };
        if sensitive && value.is_some() {
            redacted.push(format!("{key}=<redacted>"));
        } else {
            hide_next = sensitive && key.starts_with("--");
            redacted.push(argument.into_owned());
        }
    }
    redacted.join(" ")
}

fn publish_game_output(
    item: LogItem,
    log: &mut impl Write,
    log_error: &mut Option<io::Error>,
    notify: &impl Fn(String),
    redactor: &SessionRedactor,
) {
    let raw = match item {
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
    let text = redactor.redact(&raw);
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
