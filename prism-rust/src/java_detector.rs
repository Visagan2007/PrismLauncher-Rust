use std::path::{Path, PathBuf};
use std::process::Command;
use anyhow::{Context, Result, bail};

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
                if vendor_dir.is_dir() {
                    if let Ok(entries) = std::fs::read_dir(&vendor_dir) {
                        for e in entries.flatten() {
                            if e.path().is_dir() {
                                candidate_dirs.push(e.path());
                            }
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
            if seen_paths.insert(canon) {
                if let Ok(runtime) = query_java_runtime(&exe) {
                    runtimes.push(runtime);
                }
            }
        }
    }

    // Check system PATH
    #[cfg(windows)]
    let sys_java = PathBuf::from("javaw.exe");
    #[cfg(not(windows))]
    let sys_java = PathBuf::from("java");

    if let Ok(runtime) = query_java_runtime(&sys_java) {
        if seen_paths.insert(runtime.path.clone()) {
            runtimes.push(runtime);
        }
    }

    runtimes.sort_by(|a, b| b.major_version.cmp(&a.major_version));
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
    let mut version = "Unknown".to_string();
    let mut major = 8;

    for line in version_text.lines() {
        if line.contains("version") {
            if let Some(start) = line.find('"') {
                if let Some(end) = line[start + 1..].find('"') {
                    let v = &line[start + 1..start + 1 + end];
                    version = v.to_string();
                    if let Some(dot) = v.find('.') {
                        let first = &v[..dot];
                        if first == "1" {
                            // 1.8 -> Java 8
                            if let Some(sub) = v[dot + 1..].find('.') {
                                let second = &v[dot + 1..dot + 1 + sub];
                                major = second.parse().unwrap_or(8);
                            }
                        } else {
                            // 17.0.1 -> Java 17
                            major = first.parse().unwrap_or(8);
                        }
                    } else {
                        major = v.parse().unwrap_or(8);
                    }
                    break;
                }
            }
        }
    }

    (version, major)
}

/// Tests Java settings with specified memory values and JVM arguments
pub fn test_java_settings(java_path: &str, min_mb: Option<u32>, max_mb: Option<u32>, jvm_args: &str) -> Result<String> {
    let exe = if java_path.trim().is_empty() {
        #[cfg(windows)]
        { "javaw.exe" }
        #[cfg(not(windows))]
        { "java" }
    } else {
        java_path.trim()
    };

    let mut cmd = Command::new(exe);

    if let Some(min) = min_mb {
        cmd.arg(format!("-Xms{min}m"));
    }
    if let Some(max) = max_mb {
        cmd.arg(format!("-Xmx{max}m"));
    }

    for arg in shlex::split(jvm_args).unwrap_or_default() {
        cmd.arg(arg);
    }

    cmd.arg("-version");

    let output = cmd.output().with_context(|| format!("Failed to execute Java binary at {exe}"))?;

    let out_str = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );

    if !output.status.success() {
        bail!("Java test failed with exit code {:?}:\n{}", output.status.code(), out_str.trim());
    }

    let (ver, _) = parse_java_version(&out_str);
    Ok(format!("Java test passed successfully!\nDetected Java version: {ver}\nConfigured memory and arguments are valid."))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
