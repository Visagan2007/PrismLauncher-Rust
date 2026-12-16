use std::{
    collections::HashSet,
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::java_version::JavaVersion;

#[cfg(windows)]
mod windows_registry;

pub(crate) const AMBIENT_JAVA_ENVIRONMENT_VARIABLES: &[&str] = &[
    "JAVA_ARGS",
    "CLASSPATH",
    "CONFIGPATH",
    "JAVA_HOME",
    "JRE_HOME",
    "_JAVA_OPTIONS",
    "JAVA_OPTIONS",
    "JAVA_TOOL_OPTIONS",
    "JDK_JAVA_OPTIONS",
];

#[derive(Debug, Clone)]
pub struct JavaRuntime {
    pub path: PathBuf,
    pub version: String,
    pub major_version: u32,
    pub arch: String,
    pub vendor: String,
}

pub(crate) fn discover_java_runtimes(
    managed_root: &Path,
    cancelled: &AtomicBool,
) -> Vec<JavaRuntime> {
    if cancelled.load(Ordering::Relaxed) {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    for root in system_installation_roots() {
        collect_installation_root(&root, &mut candidates, cancelled);
    }
    #[cfg(windows)]
    windows_registry::collect_installations(&mut candidates, cancelled);
    #[cfg(windows)]
    for (variable, suffix) in [
        ("APPDATA", ".minecraft/runtime"),
        ("LOCALAPPDATA", "Packages/Microsoft.4297127D64EC6_8wekyb3d8bbwe/LocalCache/Local/runtime"),
    ] {
        if let Some(directory) = env::var_os(variable).filter(|path| !path.is_empty()) {
            collect_bundled_runtimes(&PathBuf::from(directory).join(suffix), 4, &mut candidates, cancelled);
        }
    }
    #[cfg(unix)]
    collect_unix_installations(&mut candidates, cancelled);
    collect_installation_root(managed_root, &mut candidates, cancelled);
    if !cancelled.load(Ordering::Relaxed)
        && let Some(home) = env::var_os("JAVA_HOME").filter(|home| !home.is_empty())
    {
        collect_installation(&PathBuf::from(home), &mut candidates);
    }
    for variable in ["PRISM_JAVA_PATHS", "PRISMLAUNCHER_JAVA_PATHS"] {
        if let Some(paths) = env::var_os(variable) {
            collect_explicit_java_paths(&paths, &mut candidates, cancelled);
        }
    }
    if let Some(path) = env::var_os("PATH") {
        for directory in
            env::split_paths(&path).filter(|directory| !directory.as_os_str().is_empty())
        {
            if cancelled.load(Ordering::Relaxed) {
                break;
            }
            collect_executables(&directory, &mut candidates);
        }
    }
    verify_candidates(candidates, cancelled, crate::system::task_batch::limit(), query_runtime)
}

fn collect_explicit_java_paths(paths: &std::ffi::OsStr, candidates: &mut Vec<PathBuf>, cancelled: &AtomicBool) {
    for path in env::split_paths(paths).filter(|path| !path.as_os_str().is_empty()) {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        if path.is_file() {
            candidates.push(path);
        } else if path.is_dir() {
            collect_installation(&path, candidates);
        }
    }
}

#[cfg(any(windows, unix))]
fn collect_bundled_runtimes(
    root: &Path,
    depth: usize,
    candidates: &mut Vec<PathBuf>,
    cancelled: &AtomicBool,
) {
    if cancelled.load(Ordering::Relaxed) {
        return;
    }
    let initial = candidates.len();
    collect_executables(&root.join("bin"), candidates);
    if candidates.len() != initial || depth == 0 {
        return;
    }
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten().filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())) {
            if cancelled.load(Ordering::Relaxed) {
                break;
            }
            collect_bundled_runtimes(&entry.path(), depth - 1, candidates, cancelled);
        }
    }
}

#[cfg(unix)]
fn collect_unix_installations(candidates: &mut Vec<PathBuf>, cancelled: &AtomicBool) {
    let home = env::var_os("HOME").filter(|path| !path.is_empty()).map(PathBuf::from);
    for (var, default, subdirectory) in [
        ("SDKMAN_DIR", ".sdkman", "candidates/java"),
        ("ASDF_DATA_DIR", ".asdf", "installs/java"),
        ("GRADLE_USER_HOME", ".gradle", "jdks"),
    ] {
        let root = env::var_os(var).filter(|path| !path.is_empty()).map(PathBuf::from)
            .or_else(|| home.as_ref().map(|home| home.join(default)));
        if let Some(root) = root {
            collect_installation_root(&root.join(subdirectory), candidates, cancelled);
        }
    }
    if let Some(home) = home {
        collect_installation_root(&home.join(".jdks"), candidates, cancelled);
        let bundle = if cfg!(target_os = "macos") {
            "Library/Application Support/minecraft/runtime"
        } else {
            ".minecraft/runtime"
        };
        collect_bundled_runtimes(&home.join(bundle), 5, candidates, cancelled);
    }
    #[cfg(target_os = "macos")]
    for location in [
        "/Applications/Xcode.app/Contents/Applications/Application Loader.app/Contents/MacOS/itms/java",
        "/Library/Internet Plug-Ins/JavaAppletPlugin.plugin",
        "/System/Library/Frameworks/JavaVM.framework/Versions/Current/Commands",
    ] {
        if !cancelled.load(Ordering::Relaxed) {
            collect_installation(Path::new(location), candidates);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(snap) = env::var_os("SNAP").filter(|path| !path.is_empty()) {
            for root in system_installation_roots() {
                if let Ok(relative) = root.strip_prefix("/") {
                    collect_installation_root(&PathBuf::from(&snap).join(relative), candidates, cancelled);
                }
            }
        }
        for root in ["/usr/lib64", "/usr/lib", "/opt"] {
            if let Ok(entries) = fs::read_dir(root) {
                for entry in entries.flatten() {
                    if cancelled.load(Ordering::Relaxed) { return; }
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if name.starts_with("openjdk-") || name.starts_with("openj9-")
                        || (root == "/usr/lib" && (name == "java" || name.starts_with("java-")))
                    {
                        collect_installation(&entry.path(), candidates);
                    }
                }
            }
        }
    }
}

fn system_installation_roots() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let vendors = [
            "Java",
            "Eclipse Adoptium",
            "Eclipse Foundation",
            "AdoptOpenJDK",
            "Microsoft",
            "BellSoft",
            "Amazon Corretto",
            "Zulu",
            "Semeru",
        ];
        [
            ("ProgramFiles", r"C:\Program Files"),
            ("ProgramFiles(x86)", r"C:\Program Files (x86)"),
        ]
        .into_iter()
        .flat_map(|(variable, fallback)| {
            let base = env::var_os(variable)
                .filter(|value| !value.is_empty())
                .map_or_else(|| PathBuf::from(fallback), PathBuf::from);
            vendors.into_iter().map(move |vendor| base.join(vendor))
        })
        .collect()
    }
    #[cfg(target_os = "macos")]
    {
        let mut roots: Vec<_> = [
            "/Library/Java/JavaVirtualMachines",
            "/System/Library/Java/JavaVirtualMachines",
        ]
        .map(PathBuf::from)
        .into();
        if let Some(home) = env::var_os("HOME").filter(|home| !home.is_empty()) {
            roots.push(PathBuf::from(home).join("Library/Java/JavaVirtualMachines"));
        }
        roots
    }
    #[cfg(target_os = "linux")]
    {
        [
            "/usr/lib/jvm",
            "/usr/lib64/jvm",
            "/usr/lib32/jvm",
            "/usr/java",
            "/opt/jdk",
            "/opt/jdks",
            "/opt/ibm",
            "/app/jdk",
        ]
        .map(PathBuf::from)
        .into()
    }
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
    {
        vec![PathBuf::from("/usr/local")]
    }
    #[cfg(not(any(windows, unix)))]
    Vec::new()
}

fn collect_installation_root(root: &Path, candidates: &mut Vec<PathBuf>, cancelled: &AtomicBool) {
    if cancelled.load(Ordering::Relaxed) || !root.is_dir() {
        return;
    }
    collect_installation(root, candidates);
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut installations = Vec::new();
    for entry in entries.flatten() {
        if cancelled.load(Ordering::Relaxed) {
            return;
        }
        let path = entry.path();
        if path.is_dir() {
            installations.push(path);
        }
    }
    installations.sort();
    for installation in installations {
        if cancelled.load(Ordering::Relaxed) {
            return;
        }
        collect_installation(&installation, candidates);
    }
}

fn collect_installation(home: &Path, candidates: &mut Vec<PathBuf>) {
    for layout in [
        "bin",
        "jre/bin",
        "Contents/Home/bin",
        "Contents/Home/jre/bin",
        "Contents/Commands",
        "",
    ] {
        collect_executables(&home.join(layout), candidates);
    }
}

fn collect_executables(directory: &Path, candidates: &mut Vec<PathBuf>) {
    #[cfg(windows)]
    let filenames = ["javaw.exe", "java.exe"];
    #[cfg(not(windows))]
    let filenames = ["java"];
    candidates.extend(
        filenames
            .into_iter()
            .map(|filename| directory.join(filename))
            .filter(|path| path.is_file()),
    );
}

fn verify_candidates(
    candidates: Vec<PathBuf>,
    cancelled: &AtomicBool,
    workers: usize,
    query: impl Fn(&Path, &AtomicBool) -> Result<JavaRuntime> + Sync,
) -> Vec<JavaRuntime> {
    let mut unique = Vec::new();
    let mut seen = HashSet::new();
    for path in candidates {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        #[cfg(windows)]
        let key = console_executable(path.clone())
            .canonicalize()
            .unwrap_or_else(|_| path.clone());
        #[cfg(not(windows))]
        let key = path.clone();
        if path.is_file() && seen.insert(key) {
            unique.push(path);
        }
    }
    let runtimes = crate::system::task_batch::map(&unique, workers, |path| {
        Ok((!cancelled.load(Ordering::Relaxed)).then(|| query(path, cancelled).ok()).flatten())
    }, |_| {}).unwrap_or_else(|error| {
        log::error!("Java discovery batch failed: {error:#}");
        Vec::new()
    });
    let mut keyed: Vec<_> = runtimes
        .into_iter()
        .flatten()
        .map(|runtime| {
            let parsed = JavaVersion::parse(&runtime.version);
            (parsed, runtime)
        })
        .collect();
    keyed.sort_by(|(left, _), (right, _)| right.compare(left));
    keyed.into_iter().map(|(_, runtime)| runtime).collect()
}

#[cfg(test)]
pub(crate) fn query_java_runtime(java_exe: &Path) -> Result<JavaRuntime> {
    query_runtime(java_exe, &AtomicBool::new(false))
}

fn query_runtime(java_exe: &Path, cancelled: &AtomicBool) -> Result<JavaRuntime> {
    let properties = launch_java_properties(java_exe, cancelled)?;
    Ok(JavaRuntime {
        path: java_exe.to_path_buf(),
        version: properties.version,
        major_version: properties.major_version,
        arch: properties.arch,
        vendor: properties.vendor,
    })
}

/// Verifies the Java executable and then tests it with the launch settings.
pub fn test_java_settings(
    java_path: &str,
    min_mb: Option<u32>,
    max_mb: Option<u32>,
    jvm_args: &str,
) -> Result<String> {
    let executable = test_executable(java_path).context("Java executable check failed")?;
    check_settings(min_mb, max_mb, jvm_args, |arguments| {
        probe(&executable, arguments, None)
    })
}

pub(crate) fn launch_java_properties(
    executable: &Path,
    cancelled: &AtomicBool,
) -> Result<JavaProperties> {
    launch_java_properties_cached(executable, cancelled, None)
}

pub(crate) fn launch_java_properties_cached(
    executable: &Path,
    cancelled: &AtomicBool,
    cache_dir: Option<&Path>,
) -> Result<JavaProperties> {
    check_probe_cancelled(Some(cancelled))?;
    #[cfg(windows)]
    let console = if executable.components().count() == 1
        && !executable.is_file()
        && executable
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.eq_ignore_ascii_case("javaw") || name.eq_ignore_ascii_case("javaw.exe")
            })
    {
        resolve_java_pair_on_path(env::var_os("PATH").as_deref(), false)
            .unwrap_or_else(|| executable.to_path_buf())
    } else {
        console_executable(executable.to_path_buf())
    };
    #[cfg(windows)]
    let executable = console.as_path();
    let run_probe = || probe(executable, &[], Some(cancelled));
    if let Some(cache_dir) = cache_dir {
        cached_java_probe(cache_dir, executable, run_probe)
    } else {
        run_probe()
    }
}

#[derive(Deserialize, Serialize)]
struct JavaProbeCacheEntry {
    modified: std::time::SystemTime,
    size: u64,
    properties: JavaProperties,
}

fn cached_java_probe(
    cache_dir: &Path,
    executable: &Path,
    run_probe: impl FnOnce() -> Result<JavaProperties>,
) -> Result<JavaProperties> {
    let stamp = |path: &Path| {
        let meta = fs::metadata(path).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    };
    let Some((path, modified, size)) = executable.canonicalize().ok().and_then(|path| {
        let (modified, size) = stamp(&path)?;
        Some((path, modified, size))
    }) else {
        return run_probe();
    };
    let digest = Sha1::digest(path.as_os_str().as_encoded_bytes());
    let cache_path = cache_dir.join(format!("probe-{digest:x}.json"));
    if let Ok(file) = fs::File::open(&cache_path)
        && let Ok(entry) = serde_json::from_reader::<_, JavaProbeCacheEntry>(file.take(64 * 1024))
        && (entry.modified, entry.size) == (modified, size)
    {
        return Ok(entry.properties);
    }
    let properties = run_probe()?;
    if stamp(&path) == Some((modified, size))
        && fs::create_dir_all(cache_dir).is_ok()
        && let Ok(mut staged) = tempfile::NamedTempFile::new_in(cache_dir)
        && serde_json::to_writer(&mut staged, &JavaProbeCacheEntry {
            modified, size, properties: properties.clone(),
        }).is_ok()
    {
        let _ = staged.persist(cache_path);
    }
    Ok(properties)
}

fn check_settings(
    min_mb: Option<u32>,
    max_mb: Option<u32>,
    jvm_args: &str,
    mut run: impl FnMut(&[String]) -> Result<JavaProperties>,
) -> Result<String> {
    ensure!(
        min_mb != Some(0)
            && max_mb != Some(0)
            && !matches!((min_mb, max_mb), (Some(min), Some(max)) if min > max),
        "Set a valid minimum and maximum Java memory allocation"
    );
    let mut arguments = shlex::split(jvm_args).context("Invalid quoting in Java arguments")?;
    if let Some(min) = min_mb {
        arguments.push(format!("-Xms{min}m"));
    }
    if let Some(max) = max_mb {
        arguments.push(format!("-Xmx{max}m"));
    }

    run(&[]).context("Java executable check failed")?;
    let tested = run(&arguments).context("Java memory and JVM arguments check failed")?;
    Ok(format!(
        "Java test succeeded.\nJava version: {}\nVendor: {}\nArchitecture: {}",
        tested.version, tested.vendor, tested.arch,
    ))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JavaProbeResult {
    pub path: PathBuf,
    pub version: String,
    pub major_version: u32,
    pub arch: String,
    pub vendor: String,
    pub is_64bit: bool,
    pub error_log: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JavaProbeFailure {
    DoesNotExist,
    DoesNotStart(String),
    ReturnedInvalidData(String),
}

pub(crate) fn probe_java_runtime_with_cancellation(
    path: &str,
    min_mb: Option<u32>,
    max_mb: Option<u32>,
    cancelled: Option<&AtomicBool>,
) -> std::result::Result<JavaProbeResult, JavaProbeFailure> {
    let executable = resolve_test_executable(path).ok_or(JavaProbeFailure::DoesNotExist)?;
    let (min_mb, max_mb) = match (min_mb, max_mb) {
        (Some(min), Some(max)) => (Some(min.min(max)), Some(min.max(max))),
        pair => pair,
    };
    let mut arguments = Vec::new();
    if let Some(min) = min_mb {
        arguments.push(format!("-Xms{min}m"));
    }
    if let Some(max) = max_mb {
        arguments.push(format!("-Xmx{max}m"));
    }
    let (stdout, stderr) = probe_output(&executable, &arguments, cancelled)
        .map_err(|error| JavaProbeFailure::DoesNotStart(format!("{error:#}")))?;
    let properties = JavaProperties::parse(&stdout, &stderr).map_err(|error| {
        let stdout = String::from_utf8_lossy(&stdout);
        let stderr = String::from_utf8_lossy(&stderr);
        JavaProbeFailure::ReturnedInvalidData(format!(
            "{error:#}\n{}\n{}",
            stderr.trim(),
            stdout.trim()
        ).trim().to_owned())
    })?;
    Ok(JavaProbeResult {
        path: executable,
        version: properties.version,
        major_version: properties.major_version,
        is_64bit: properties.bits.map_or_else(|| properties.arch.contains("64"), |bits| bits == 64),
        arch: properties.arch,
        vendor: properties.vendor,
        error_log: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

pub(crate) fn resolve_test_executable(path: &str) -> Option<PathBuf> {
    if path.trim().is_empty() {
        return None;
    }
    let executable = test_executable(path).ok()?;
    if executable.is_file() {
        return Some(executable);
    }
    if executable.components().count() != 1 {
        return None;
    }
    let search_path = env::var_os("PATH")?;
    for directory in env::split_paths(&search_path) {
        let candidate = directory.join(&executable);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        if candidate.extension().is_none() {
            let candidate = candidate.with_extension("exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn test_executable(java_path: &str) -> Result<PathBuf> {
    test_executable_with_path(java_path, env::var_os("PATH").as_deref())
}

fn test_executable_with_path(
    java_path: &str,
    path_env: Option<&std::ffi::OsStr>,
) -> Result<PathBuf> {
    let path = PathBuf::from(java_path.trim());
    if path.as_os_str().is_empty() {
        #[cfg(windows)]
        if let Some(resolved) = resolve_java_pair_on_path(path_env, false) {
            return Ok(resolved);
        }
        return Ok(PathBuf::from("java"));
    }
    let executable = if path.is_dir() {
        path.join("bin")
            .join(if cfg!(windows) { "java.exe" } else { "java" })
    } else {
        path
    };
    #[cfg(windows)]
    let executable = console_executable(executable);
    if executable.components().count() == 1 && !executable.is_file() {
        #[cfg(windows)]
        if executable
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                name.eq_ignore_ascii_case("javaw")
                    || name.eq_ignore_ascii_case("javaw.exe")
                    || name.eq_ignore_ascii_case("java")
                    || name.eq_ignore_ascii_case("java.exe")
            })
            && let Some(resolved) = resolve_java_pair_on_path(path_env, false)
        {
            return Ok(resolved);
        }
        #[cfg(not(windows))]
        let _ = path_env;
        return Ok(executable);
    }
    let resolved = executable
        .canonicalize()
        .with_context(|| format!("Open Java executable {}", executable.display()))?;
    ensure!(
        resolved.is_file(),
        "Expected a Java executable file at {}",
        executable.display()
    );
    Ok(resolved)
}

#[cfg(windows)]
pub(crate) fn resolve_java_pair_on_path(
    path_env: Option<&std::ffi::OsStr>,
    prefer_graphical: bool,
) -> Option<PathBuf> {
    let path_env = path_env?;
    for directory in env::split_paths(path_env) {
        if directory.as_os_str().is_empty() {
            continue;
        }
        let javaw = directory.join("javaw.exe");
        let java = directory.join("java.exe");
        let has_javaw = javaw.is_file();
        let has_java = java.is_file();
        if !has_javaw && !has_java {
            continue;
        }
        let chosen = if prefer_graphical {
            if has_javaw {
                javaw
            } else {
                return Some(PathBuf::from("java"));
            }
        } else if has_java {
            java
        } else {
            javaw
        };
        return Some(chosen.canonicalize().unwrap_or(chosen));
    }
    None
}

#[cfg(windows)]
fn console_executable(executable: PathBuf) -> PathBuf {
    let is_javaw = executable
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case("javaw.exe") || name.eq_ignore_ascii_case("javaw")
        });
    if !is_javaw || !executable.is_file() {
        // Leave unresolved command names to Windows. A sibling in the current
        // directory or on PATH may belong to a different Java installation.
        return executable;
    }
    executable
        .canonicalize()
        .ok()
        .map(|resolved| resolved.with_file_name("java.exe"))
        .filter(|sibling| sibling.is_file())
        .unwrap_or(executable)
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct JavaProperties {
    pub(crate) version: String,
    pub(crate) vendor: String,
    pub(crate) arch: String,
    pub(crate) bits: Option<u8>,
    pub(crate) os_version: String,
    pub(crate) major_version: u32,
}

impl JavaProperties {
    fn parse(stdout: &[u8], stderr: &[u8]) -> Result<Self> {
        let stdout = String::from_utf8_lossy(stdout);
        let stderr = String::from_utf8_lossy(stderr);
        let property = |key| {
            stderr.lines().chain(stdout.lines()).find_map(|line| {
                let (name, value) = line.split_once('=')?;
                let value = value.trim();
                (name.trim() == key && !value.is_empty()).then(|| value.to_owned())
            })
        };
        let version = property("java.version").context("Java did not report its version")?;
        let parsed = JavaVersion::parse(&version);
        ensure!(
            parsed.is_parseable(),
            "Java reported an invalid version: {version}"
        );
        let arch = property("os.arch").context("Java did not report its architecture")?;
        let bits = property("sun.arch.data.model")
            .and_then(|model| model.parse::<u8>().ok())
            .filter(|bits| matches!(bits, 32 | 64))
            .or_else(|| architecture_bits(&arch));
        Ok(Self {
            version,
            vendor: property("java.vendor").context("Java did not report its vendor")?,
            arch,
            bits,
            os_version: property("os.version").unwrap_or_default(),
            major_version: parsed.major(),
        })
    }
}

fn architecture_bits(arch: &str) -> Option<u8> {
    match arch.to_ascii_lowercase().as_str() {
        "x86" | "i386" | "i486" | "i586" | "i686" | "arm" | "arm32" | "aarch32" | "armv6l"
        | "armv7l" | "armv8l" | "ppc" | "sparc" | "s390" | "mips" | "mipsel" => Some(32),
        "amd64" | "x86_64" | "x64" | "arm64" | "aarch64" | "riscv64" | "ppc64" | "ppc64le"
        | "sparcv9" | "s390x" | "loongarch64" | "mips64" | "mips64el" => Some(64),
        _ => None,
    }
}

const PROBE_POLL: Duration = Duration::from_millis(25);

fn probe_command(executable: &Path, arguments: &[String]) -> Command {
    let mut command = Command::new(executable);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    for variable in AMBIENT_JAVA_ENVIRONMENT_VARIABLES {
        command.env_remove(variable);
    }
    command
        .args(arguments)
        .args(["-XshowSettings:properties", "-version"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn probe(
    executable: &Path,
    arguments: &[String],
    cancelled: Option<&AtomicBool>,
) -> Result<JavaProperties> {
    let (stdout, stderr) = probe_output(executable, arguments, cancelled)?;
    JavaProperties::parse(&stdout, &stderr)
}

fn probe_output(
    executable: &Path,
    arguments: &[String],
    cancelled: Option<&AtomicBool>,
) -> Result<(Vec<u8>, Vec<u8>)> {
    const TIMEOUT: Duration = Duration::from_secs(15);
    check_probe_cancelled(cancelled)?;
    let deadline = Instant::now() + TIMEOUT;
    let mut child = probe_command(executable, arguments)
        .spawn()
        .with_context(|| format!("Run Java executable {}", executable.display()))?;
    let stdout = drain_output(child.stdout.take().expect("piped Java stdout"));
    let stderr = drain_output(child.stderr.take().expect("piped Java stderr"));
    let status = loop {
        if let Err(error) = check_probe_cancelled(cancelled) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                thread::sleep(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(PROBE_POLL),
                );
            }
            stopped => {
                let _ = child.kill();
                let _ = child.wait();
                if let Err(error) = stopped {
                    return Err(error).context("Wait for Java executable");
                }
                bail!("Java did not respond within {} seconds", TIMEOUT.as_secs());
            }
        }
    };
    let stdout = read_output(stdout, deadline, cancelled)?;
    let stderr = read_output(stderr, deadline, cancelled)?;
    check_probe_cancelled(cancelled)?;
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr);
        let stdout = String::from_utf8_lossy(&stdout);
        let output = format!("{}\n{}", stderr.trim(), stdout.trim());
        bail!("Java exited with {status}\n{}", output.trim());
    }
    Ok((stdout, stderr))
}

fn drain_output(mut stream: impl Read + Send + 'static) -> Receiver<io::Result<Vec<u8>>> {
    const LIMIT: usize = 64 * 1024;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let result = (|| {
            let mut captured = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                let count = stream.read(&mut buffer)?;
                if count == 0 {
                    return Ok(captured);
                }
                // Keep draining after the capture limit so the Java process cannot block.
                let retained = count.min(LIMIT - captured.len());
                captured.extend_from_slice(&buffer[..retained]);
            }
        })();
        let _ = tx.send(result);
    });
    rx
}

fn check_probe_cancelled(cancelled: Option<&AtomicBool>) -> Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)),
        "Launch cancelled"
    );
    Ok(())
}

fn read_output(
    reader: Receiver<io::Result<Vec<u8>>>,
    deadline: Instant,
    cancelled: Option<&AtomicBool>,
) -> Result<Vec<u8>> {
    loop {
        check_probe_cancelled(cancelled)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let wait = if cancelled.is_some() {
            remaining.min(PROBE_POLL)
        } else {
            remaining
        };
        match reader.recv_timeout(wait) {
            Ok(output) => return output.context("Read Java test output"),
            Err(RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
            Err(error) => {
                return Err(error).context("Java output did not close before the test deadline");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_probe_cache_reuses_unmodified_runtime_and_refreshes_replaced_binary() -> Result<()> {
        let root = tempfile::tempdir()?;
        let executable = root.path().join("fixture-java");
        let cache = root.path().join("cache");
        fs::write(&executable, b"old runtime")?;
        let properties = |version: &str| JavaProperties {
            version: version.into(),
            vendor: "Fixture".into(),
            arch: "x86_64".into(),
            bits: Some(64),
            os_version: String::new(),
            major_version: 21,
        };
        cached_java_probe(&cache, &executable, || Ok(properties("21.0.1")))?;
        let existing = cached_java_probe(&cache, &executable, || panic!("reuse persisted cache"))?;
        assert_eq!(existing.version, "21.0.1");
        fs::write(&executable, b"replacement runtime")?;
        let replacement = cached_java_probe(&cache, &executable, || Ok(properties("21.0.2")))?;
        assert_eq!(replacement.version, "21.0.2");
        Ok(())
    }

    #[test]
    #[ignore = "requires a working Java installation on PATH"]
    fn installed_java_is_detected_and_tested_with_launcher_arguments() -> Result<()> {
        let executable = test_executable("java")?;
        let runtime = query_java_runtime(&executable)?;
        assert!(runtime.major_version > 0);
        let result = test_java_settings(
            executable.to_str().context("Java path is not Unicode")?,
            Some(128), Some(256), "-Dprism.java.test=true",
        )?;
        assert!(result.contains(&runtime.version));
        assert!(result.contains(&runtime.vendor));
        Ok(())
    }

    #[test]
    fn probe_java_runtime_classifies_missing_and_invalid_executables() -> Result<()> {
        let root = tempfile::tempdir()?;
        let missing = root.path().join("missing-java");
        let invalid = root.path().join(if cfg!(windows) { "java.exe" } else { "java" });
        fs::write(&invalid, "Invalid executable")?;

        for path in [" ", missing.to_str().unwrap()] {
            assert_eq!(
                probe_java_runtime_with_cancellation(path, Some(512), Some(4096), None),
                Err(JavaProbeFailure::DoesNotExist)
            );
        }
        assert!(matches!(
            probe_java_runtime_with_cancellation(
                invalid.to_str().unwrap(),
                Some(512),
                Some(4096),
                None,
            ),
            Err(JavaProbeFailure::DoesNotStart(_))
        ));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn probe_java_runtime_checks_normalized_heap_and_parses_properties() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir()?;
        let java = root.path().join("java");
        fs::write(
            &java,
            "#!/bin/sh\n[ \"$1\" = -Xms512m ] && [ \"$2\" = -Xmx1024m ] || exit 1\n\
             printf 'java.version = 21.0.2\\njava.vendor = Fixture\\nos.arch = aarch64\\n' >&2\n",
        )?;
        fs::set_permissions(&java, fs::Permissions::from_mode(0o700))?;
        let probe = || {
            probe_java_runtime_with_cancellation(
                java.to_str().unwrap(),
                Some(1024),
                Some(512),
                None,
            )
        };
        let report = probe().expect("valid properties");
        assert_eq!(report.major_version, 21);
        assert!(report.is_64bit);
        assert_eq!(report.vendor, "Fixture");

        fs::write(&java, "#!/bin/sh\nprintf 'unexpected output\\n'\n")?;
        assert!(matches!(
            probe(),
            Err(JavaProbeFailure::ReturnedInvalidData(log)) if log.contains("unexpected output")
        ));
        Ok(())
    }


    fn fixture_executable(bin: &Path, version: &str) -> Result<PathBuf> {
        let filename = if cfg!(windows) { "java.exe" } else { "java" };
        fs::create_dir_all(bin)?;
        let path = bin.join(filename);
        fs::write(&path, version)?;
        Ok(path)
    }

    fn fixture_runtime(path: &Path, _: &AtomicBool) -> Result<JavaRuntime> {
        let version = fs::read_to_string(path)?;
        let parsed = JavaVersion::parse(&version);
        ensure!(
            parsed.is_parseable() && parsed.major() > 0,
            "Invalid Java fixture"
        );
        Ok(JavaRuntime {
            path: path.to_path_buf(),
            version,
            major_version: parsed.major(),
            arch: "amd64".into(),
            vendor: "Fixture".into(),
        })
    }

    #[test]
    fn discovers_java_layouts_verifies_candidates_and_orders_versions() -> Result<()> {
        let root = tempfile::tempdir()?;
        let legacy = fixture_executable(&root.path().join("A Java 8/jre/bin"), "1.8.0_512")?;
        let modern = fixture_executable(
            &root.path().join("B Java 21.jdk/Contents/Home/bin"),
            "21.0.5",
        )?;
        fixture_executable(&root.path().join("C Fake Java/bin"), "not Java")?;

        let cancelled = AtomicBool::new(false);
        let mut candidates = Vec::new();
        collect_installation_root(root.path(), &mut candidates, &cancelled);
        assert_eq!(candidates.len(), 3);
        // The same executable may also be found by JAVA_HOME or PATH.
        candidates.push(legacy.clone());
        let checked = std::sync::atomic::AtomicUsize::new(0);
        let runtimes = verify_candidates(candidates, &cancelled, 3, |path, cancelled| {
            checked.fetch_add(1, Ordering::Relaxed);
            fixture_runtime(path, cancelled)
        });
        assert_eq!(checked.load(Ordering::Relaxed), 3);
        assert_eq!(runtimes.len(), 2);
        assert_eq!(runtimes[0].path, modern.canonicalize()?);
        assert_eq!(runtimes[0].major_version, 21);
        assert_eq!(runtimes[1].path, legacy.canonicalize()?);
        assert_eq!(runtimes[1].major_version, 8);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn discovers_bundled_and_explicit_windows_java_paths() -> Result<()> {
        let root = tempfile::tempdir()?;
        let bundle = fixture_executable(&root.path().join("runtime/component/windows-x64/component/bin"), "21.0.5")?;
        let explicit = fixture_executable(&root.path().join("User Java/bin"), "17.0.8")?;
        let cancelled = AtomicBool::new(false);
        let mut candidates = Vec::new();
        collect_bundled_runtimes(&root.path().join("runtime"), 4, &mut candidates, &cancelled);
        assert_eq!(candidates, [bundle.clone()]);
        let paths = env::join_paths([root.path().join("User Java"), explicit.clone()])?;
        collect_explicit_java_paths(&paths, &mut candidates, &cancelled);
        let runtimes = verify_candidates(candidates, &cancelled, 2, fixture_runtime);
        assert_eq!(runtimes.len(), 2);
        assert_eq!(runtimes[0].path, bundle.canonicalize()?);
        assert_eq!(runtimes[1].path, explicit.canonicalize()?);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn deduplicates_a_windows_java_and_javaw_pair() -> Result<()> {
        let root = tempfile::tempdir()?;
        let console = fixture_executable(&root.path().join("bin"), "21.0.5")?;
        let graphical = console.with_file_name("javaw.exe");
        fs::write(&graphical, "21.0.5")?;
        let mut candidates = Vec::new();
        collect_installation(root.path(), &mut candidates);
        let runtimes = verify_candidates(candidates, &AtomicBool::new(false), 2, fixture_runtime);
        assert_eq!(runtimes.len(), 1);
        assert_eq!(runtimes[0].path, graphical.canonicalize()?);
        Ok(())
    }

    #[test]
    fn cancellation_stops_before_probing_another_candidate() -> Result<()> {
        let root = tempfile::tempdir()?;
        let first = fixture_executable(&root.path().join("first/bin"), "17.0.5")?;
        let second = fixture_executable(&root.path().join("second/bin"), "21.0.5")?;
        let cancelled = AtomicBool::new(false);
        let runtimes = verify_candidates(
            vec![first.clone(), second],
            &cancelled,
            1,
            |path, cancelled| {
                assert_eq!(path, first.canonicalize()?);
                let result = fixture_runtime(path, cancelled);
                cancelled.store(true, Ordering::Relaxed);
                result
            },
        );
        assert_eq!(runtimes.len(), 1);
        assert!(discover_java_runtimes(root.path(), &cancelled).is_empty());
        Ok(())
    }

    const JAVA_PROPERTIES: &[u8] =
        b"    java.version = 1.8.0_452\n    java.vendor = Eclipse Adoptium\n    os.arch = amd64\n";

    #[test]
    fn settings_check_probes_twice_in_launch_argument_order() -> Result<()> {
        let mut invocations = Vec::new();
        let report = check_settings(
            Some(256),
            Some(1024),
            r#"-Dexample="some value" -ea"#,
            |args| {
                invocations.push(args.to_vec());
                JavaProperties::parse(b"", JAVA_PROPERTIES)
            },
        )?;
        assert_eq!(
            invocations,
            [
                vec![],
                ["-Dexample=some value", "-ea", "-Xms256m", "-Xmx1024m"]
                    .map(str::to_owned)
                    .to_vec(),
            ]
        );
        assert!(report.contains("1.8.0_452"));
        assert!(report.contains("Eclipse Adoptium"));
        assert!(report.contains("amd64"));
        Ok(())
    }

    #[test]
    fn settings_check_distinguishes_invalid_binaries_and_arguments() -> Result<()> {
        let error = check_settings(None, None, "", |_| {
            JavaProperties::parse(b"successful impostor", b"")
        })
        .unwrap_err();
        assert!(format!("{error:#}").contains("Java executable check failed"));
        assert!(format!("{error:#}").contains("did not report its version"));
        let error = check_settings(None, None, "-Unrecognized", |args| {
            ensure!(args.is_empty(), "Unsupported JVM argument");
            JavaProperties::parse(b"", JAVA_PROPERTIES)
        })
        .unwrap_err();
        assert!(format!("{error:#}").contains("Java memory and JVM arguments check failed"));
        assert!(format!("{error:#}").contains("Unsupported JVM argument"));
        let error = check_settings(None, None, "-Dexample=\"bad", |_| {
            panic!("invalid quoting should be rejected before the probe")
        })
        .unwrap_err();
        assert!(error.to_string().contains("Invalid quoting"));
        assert!(JavaProperties::parse(b"java.version = 21\nos.arch = amd64\n", b"").is_err());
        assert!(JavaProperties::parse(b"java.version = 21\njava.vendor = Test\n", b"").is_err());
        Ok(())
    }

    #[test]
    fn resolves_java_home_with_spaces_to_its_console_executable() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let jdk = temp.path().join("JDK with spaces");
        let bin = jdk.join("bin");
        std::fs::create_dir_all(&bin)?;
        let java = bin.join(if cfg!(windows) { "java.exe" } else { "java" });
        std::fs::write(&java, b"synthetic test executable")?;
        assert_eq!(
            test_executable(jdk.to_str().unwrap())?,
            java.canonicalize()?
        );
        #[cfg(windows)]
        {
            let javaw = bin.join("javaw.exe");
            std::fs::write(&javaw, b"synthetic GUI executable")?;
            assert_eq!(
                test_executable(javaw.to_str().unwrap())?,
                java.canonicalize()?
            );
        }
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn requires_a_real_selected_javaw_before_replacing_it_with_a_sibling() -> Result<()> {
        let root = tempfile::tempdir()?;
        let console = fixture_executable(&root.path().join("bin"), "21.0.5")?;
        let selected = console.with_file_name("javaw.exe");
        assert_eq!(console_executable(selected.clone()), selected);
        fs::write(&selected, "21.0.5")?;
        assert_eq!(console_executable(selected), console.canonicalize()?);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn test_executable_resolves_bare_javaw_to_matching_console_java_on_path() -> Result<()> {
        let root = tempfile::tempdir()?;
        let both = root.path().join("both");
        let only_java = root.path().join("only_java");
        fs::create_dir_all(&both)?;
        fs::create_dir_all(&only_java)?;
        let both_java = both.join("java.exe");
        let both_javaw = both.join("javaw.exe");
        let only_java_exe = only_java.join("java.exe");
        fs::write(&both_java, b"java")?;
        fs::write(&both_javaw, b"javaw")?;
        fs::write(&only_java_exe, b"java")?;

        assert_eq!(
            test_executable_with_path("javaw", Some(both.as_os_str()))?,
            both_java.canonicalize()?
        );
        assert_eq!(
            test_executable_with_path("JAVAW.EXE", Some(both.as_os_str()))?,
            both_java.canonicalize()?
        );
        let mixed = std::env::join_paths([&only_java, &both])?;
        assert_eq!(
            test_executable_with_path("javaw", Some(&mixed))?,
            only_java_exe.canonicalize()?
        );
        assert_eq!(
            test_executable_with_path("javaw", None)?,
            Path::new("javaw")
        );
        Ok(())
    }

    #[test]
    fn probe_strips_ambient_java_options_without_changing_explicit_arguments() {
        let command = probe_command(Path::new("java"), &["-Dname=value with spaces".into()]);
        let removed = command
            .get_envs()
            .filter_map(|(key, value)| value.is_none().then_some(key.to_str().unwrap()))
            .collect::<HashSet<_>>();
        assert_eq!(
            removed,
            AMBIENT_JAVA_ENVIRONMENT_VARIABLES.iter().copied().collect()
        );
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "-Dname=value with spaces",
                "-XshowSettings:properties",
                "-version"
            ]
        );
    }

    #[test]
    fn drains_verbose_output_without_retaining_unbounded_bytes() -> Result<()> {
        let reader = drain_output(io::Cursor::new(vec![b'x'; 128 * 1024]));
        let output = read_output(reader, Instant::now() + Duration::from_secs(2), None)?;
        assert_eq!(output.len(), 64 * 1024);
        Ok(())
    }

    #[test]
    fn parses_launch_properties_and_honors_cancellation() -> Result<()> {
        let legacy = JavaProperties::parse(b"os.version = 10.0\n", JAVA_PROPERTIES)?;
        assert_eq!(legacy.version, "1.8.0_452");
        assert_eq!(legacy.major_version, 8);
        assert_eq!(legacy.vendor, "Eclipse Adoptium");
        assert_eq!(legacy.arch, "amd64");
        assert_eq!(legacy.os_version, "10.0");
        let modern = JavaProperties::parse(
            b"java.version = 21.0.5\njava.vendor = Test Vendor\nos.arch = aarch64\n",
            b"",
        )?;
        assert_eq!(modern.major_version, 21);
        assert!(modern.os_version.is_empty());

        let cancelled = AtomicBool::new(true);
        let missing_executable = Path::new("does-not-exist").join("java");
        let error = launch_java_properties(&missing_executable, &cancelled)
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "Launch cancelled");
        let (_tx, rx) = mpsc::channel();
        let error = read_output(
            rx,
            Instant::now() + Duration::from_secs(1),
            Some(&cancelled),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "Launch cancelled");
        Ok(())
    }

    #[test]
    fn prefers_reported_jvm_bitness_and_falls_back_only_for_known_architectures() -> Result<()> {
        for (arch, model, expected) in [
            ("amd64", "32", Some(32)),
            ("x86", "64", Some(64)),
            ("x86", "", Some(32)),
            ("amd64", "16", Some(64)),
            ("armv7l", "", Some(32)),
            ("aarch64", "", Some(64)),
            ("ppc64le", "", Some(64)),
            ("unknown64", "", None),
            ("unknown", "invalid", None),
        ] {
            let fixture = format!(
                "java.version=21\njava.vendor=Fixture\nos.arch={arch}\nsun.arch.data.model={model}\n"
            );
            let properties = JavaProperties::parse(b"", fixture.as_bytes())?;
            assert_eq!(properties.bits, expected, "arch={arch}, model={model}");
        }
        Ok(())
    }

}
