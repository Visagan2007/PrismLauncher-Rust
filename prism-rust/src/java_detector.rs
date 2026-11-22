use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};

use crate::java_version::JavaVersion;

#[derive(Debug, Clone)]
pub struct JavaRuntime {
    pub path: PathBuf,
    pub version: String,
    pub major_version: u32,
    pub arch: String,
    pub vendor: String,
}

pub fn detect_java_runtimes() -> Vec<JavaRuntime> {
    let mut runtimes = Vec::new();
    let mut seen_paths = std::collections::HashSet::new();

    let mut candidate_dirs: Vec<PathBuf> = Vec::new();

    #[cfg(windows)]
    {
        let prog_files = std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".into());
        let prog_files_x86 = std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| "C:\\Program Files (x86)".into());

        for base in &[&prog_files, &prog_files_x86] {
            let base_path = Path::new(base);
            for vendor_sub in &[
                "Java",
                "Eclipse Adoptium",
                "Microsoft",
                "BellSoft",
                "Amazon Corretto",
                "Zulu",
                "Semeru",
            ] {
                let vendor_dir = base_path.join(vendor_sub);
                if vendor_dir.is_dir()
                    && let Ok(entries) = std::fs::read_dir(&vendor_dir) {
                        for e in entries.flatten() {
                            if e.path().is_dir() {
                                candidate_dirs.push(e.path());
                            }
                        }
                    }
            }
        }
    }

    #[cfg(unix)]
    {
        for p in &["/usr/lib/jvm", "/usr/java", "/Library/Java/JavaVirtualMachines"] {
            let dir = Path::new(p);
            if dir.is_dir() {
                if let Ok(entries) = std::fs::read_dir(dir) {
                    for e in entries.flatten() {
                        if e.path().is_dir() {
                            candidate_dirs.push(e.path());
                        }
                    }
                }
            }
        }
    }

    if let Ok(jh) = std::env::var("JAVA_HOME") {
        candidate_dirs.push(PathBuf::from(jh));
    }

    // Check each candidate directory for bin/javaw or bin/java
    for dir in candidate_dirs {
        #[cfg(windows)]
        let exe = dir.join("bin").join("javaw.exe");
        #[cfg(not(windows))]
        let exe = dir.join("bin").join("java");

        if exe.is_file() {
            let canon = exe.canonicalize().unwrap_or_else(|_| exe.clone());
            if seen_paths.insert(canon)
                && let Ok(runtime) = query_java_runtime(&exe) {
                    runtimes.push(runtime);
                }
        }
    }

    // Check system PATH
    #[cfg(windows)]
    let sys_java = PathBuf::from("javaw.exe");
    #[cfg(not(windows))]
    let sys_java = PathBuf::from("java");

    if let Ok(runtime) = query_java_runtime(&sys_java)
        && seen_paths.insert(runtime.path.clone()) {
            runtimes.push(runtime);
        }

    runtimes.sort_by(|a, b| {
        let left = JavaVersion::parse(&a.version);
        let right = JavaVersion::parse(&b.version);
        right
            .is_parseable()
            .cmp(&left.is_parseable())
            .then_with(|| right.compare(&left))
    });
    runtimes
}

pub fn query_java_runtime(java_exe: &Path) -> Result<JavaRuntime> {
    let output = Command::new(java_exe)
        .arg("-version")
        .output()
        .with_context(|| format!("Failed to run {java_exe:?} -version"))?;

    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );

    let (version, major) = parse_java_version(&text);
    let arch = if text.contains("64-Bit") || text.contains("x86_64") || text.contains("aarch64") {
        "64-bit".to_string()
    } else {
        "32-bit".to_string()
    };

    let vendor = if text.contains("Adoptium") || text.contains("Temurin") {
        "Eclipse Adoptium".into()
    } else if text.contains("Microsoft") {
        "Microsoft".into()
    } else if text.contains("Corretto") {
        "Amazon Corretto".into()
    } else if text.contains("Zulu") {
        "Azul Zulu".into()
    } else if text.contains("BellSoft") || text.contains("Liberica") {
        "BellSoft Liberica".into()
    } else {
        "Java Runtime".into()
    };

    Ok(JavaRuntime {
        path: java_exe.to_path_buf(),
        version,
        major_version: major,
        arch,
        vendor,
    })
}

pub fn parse_java_version(version_text: &str) -> (String, u32) {
    let version = version_text
        .lines()
        .filter(|line| line.contains("version"))
        .find_map(|line| {
            let (_, quoted) = line.split_once('"')?;
            quoted.split_once('"').map(|(version, _)| version)
        })
        .unwrap_or("Unknown");
    let parsed = JavaVersion::parse(version);
    let major = if parsed.is_parseable() { parsed.major() } else { 8 };
    (version.to_owned(), major)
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
        probe(&executable, arguments)
    })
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

fn test_executable(java_path: &str) -> Result<PathBuf> {
    let path = PathBuf::from(java_path.trim());
    if path.as_os_str().is_empty() {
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
fn console_executable(executable: PathBuf) -> PathBuf {
    let is_javaw = executable
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case("javaw.exe") || name.eq_ignore_ascii_case("javaw")
        });
    if !is_javaw {
        return executable;
    }
    let sibling = executable.with_file_name("java.exe");
    if sibling.is_file() {
        return sibling;
    }
    if executable.components().count() == 1
        && let Some(path) = std::env::var_os("PATH")
    {
        for directory in std::env::split_paths(&path) {
            let sibling = directory.join("java.exe");
            if directory.join("javaw.exe").is_file() && sibling.is_file() {
                return sibling;
            }
        }
    }
    executable
}

struct JavaProperties {
    version: String,
    vendor: String,
    arch: String,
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
        ensure!(
            JavaVersion::parse(&version).is_parseable(),
            "Java reported an invalid version: {version}"
        );
        Ok(Self {
            version,
            vendor: property("java.vendor").context("Java did not report its vendor")?,
            arch: property("os.arch").context("Java did not report its architecture")?,
        })
    }
}

fn probe(executable: &Path, arguments: &[String]) -> Result<JavaProperties> {
    const TIMEOUT: Duration = Duration::from_secs(15);
    let mut command = Command::new(executable);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .args(arguments)
        .args(["-XshowSettings:properties", "-version"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Run Java executable {}", executable.display()))?;
    let deadline = Instant::now() + TIMEOUT;
    let stdout = drain_output(child.stdout.take().expect("piped Java stdout"));
    let stderr = drain_output(child.stderr.take().expect("piped Java stderr"));
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(25)),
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
    let stdout = read_output(stdout, deadline)?;
    let stderr = read_output(stderr, deadline)?;
    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr);
        let stdout = String::from_utf8_lossy(&stdout);
        let output = format!("{}\n{}", stderr.trim(), stdout.trim());
        bail!("Java exited with {status}\n{}", output.trim());
    }
    JavaProperties::parse(&stdout, &stderr)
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

fn read_output(reader: Receiver<io::Result<Vec<u8>>>, deadline: Instant) -> Result<Vec<u8>> {
    reader
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .context("Java output did not close before the test deadline")?
        .context("Read Java test output")
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn drains_verbose_output_without_retaining_unbounded_bytes() -> Result<()> {
        let reader = drain_output(io::Cursor::new(vec![b'x'; 128 * 1024]));
        let output = read_output(reader, Instant::now() + Duration::from_secs(2))?;
        assert_eq!(output.len(), 64 * 1024);
        Ok(())
    }

    #[test]
    fn parses_modern_java_version_string() {
        let text = "openjdk version \"21.0.5\" 2024-10-15 LTS\nOpenJDK Runtime Environment (build 21.0.5+11-LTS)\nOpenJDK 64-Bit Server VM (build 21.0.5+11-LTS, mixed mode)";
        let (ver, major) = parse_java_version(text);
        assert_eq!(ver, "21.0.5");
        assert_eq!(major, 21);
    }

    #[test]
    fn parses_legacy_java_version_string() {
        let text = "java version \"1.8.0_351\"\nJava(TM) SE Runtime Environment (build 1.8.0_351-b10)\nJava HotSpot(TM) 64-Bit Server VM";
        let (ver, major) = parse_java_version(text);
        assert_eq!(ver, "1.8.0_351");
        assert_eq!(major, 8);
    }

    #[test]
    fn parses_short_and_early_access_java_versions() {
        assert_eq!(
            parse_java_version("java version \"1.7\""),
            ("1.7".into(), 7)
        );
        assert_eq!(
            parse_java_version("openjdk version \"25-ea\""),
            ("25-ea".into(), 25)
        );
        assert_eq!(
            parse_java_version("version \"not closed"),
            ("Unknown".into(), 8)
        );
    }
}
