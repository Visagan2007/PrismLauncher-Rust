use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PRISM_MSA_BUILD_CLIENT_ID");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    println!("cargo:rerun-if-changed=assets/app-icon.ico");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is not set"));
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is not set"));
    let ico_path = manifest_dir.join("assets").join("app-icon.ico");

    if !ico_path.is_file() {
        panic!("Missing icon file at {}", ico_path.display());
    }

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let is_gnu = target_env == "gnu";

    let rc_path = out_dir.join("app-icon.rc");
    let rc_content = build_rc_content(&ico_path, !is_gnu);
    std::fs::write(&rc_path, rc_content).expect("Failed to write app-icon.rc");

    if is_gnu {
        let obj_path = out_dir.join("app-icon.o");
        compile_with_windres(&rc_path, &obj_path);
        println!("cargo:rustc-link-arg-bins={}", obj_path.display());
    } else {
        let res_path = out_dir.join("app-icon.res");
        compile_with_rc(&rc_path, &res_path);
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    }
}

fn build_rc_content(ico_path: &Path, include_code_page_pragma: bool) -> String {
    let ico_raw = ico_path.to_str().expect("Icon path must be valid UTF-8");
    let ico_clean = ico_raw.strip_prefix(r"\\?\").unwrap_or(ico_raw);
    let ico_escaped = ico_clean.replace('\\', r"\\").replace('"', "\"\"");

    let major: u16 = env::var("CARGO_PKG_VERSION_MAJOR")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let minor: u16 = env::var("CARGO_PKG_VERSION_MINOR")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let patch: u16 = env::var("CARGO_PKG_VERSION_PATCH")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let version_str =
        env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| format!("{major}.{minor}.{patch}"));

    let pragma = if include_code_page_pragma {
        "#pragma code_page(65001)\n"
    } else {
        ""
    };

    format!(
        r#"{pragma}1 ICON "{ico_escaped}"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEFLAGSMASK 0x3f
FILEFLAGS 0x0
FILEOS 0x40004
FILETYPE 0x1
FILESUBTYPE 0x0
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "000004b0"
        BEGIN
            VALUE "ProductName", "Prism Launcher (Rust)"
            VALUE "FileDescription", "Prism Launcher (Rust)"
            VALUE "FileVersion", "{version_str}"
            VALUE "ProductVersion", "{version_str}"
            VALUE "LegalCopyright", "GPL-3.0-only"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0, 0x04b0
    END
END
"#
    )
}

fn compile_with_rc(rc_path: &Path, res_path: &Path) {
    let rc_exe = find_rc_exe()
        .expect("Failed to locate rc.exe (or llvm-rc) from Windows Kits, WindowsSdkDir, or PATH");

    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(res_path)
        .arg(rc_path)
        .status()
        .unwrap_or_else(|e| panic!("Failed to run {}: {e}", rc_exe.display()));

    if !status.success() {
        panic!("{} failed with {status}", rc_exe.display());
    }
}

fn compile_with_windres(rc_path: &Path, obj_path: &Path) {
    let windres = find_windres().expect("Failed to locate windres or llvm-windres in PATH");

    let status = Command::new(&windres)
        .arg("-i")
        .arg(rc_path)
        .arg("-o")
        .arg(obj_path)
        .arg("-O")
        .arg("coff")
        .arg("-c")
        .arg("65001")
        .status()
        .unwrap_or_else(|e| panic!("Failed to run {}: {e}", windres.display()));

    if !status.success() {
        panic!("{} failed with {status}", windres.display());
    }
}

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path_val = env::var_os("PATH")?;
    for name in names {
        for dir in env::split_paths(&path_val) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_windres() -> Option<PathBuf> {
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let suffix = if cfg!(windows) { ".exe" } else { "" };

    let mut candidates: Vec<String> = Vec::new();
    match target_arch.as_str() {
        "x86_64" => candidates.push(format!("x86_64-w64-mingw32-windres{suffix}")),
        "x86" => candidates.push(format!("i686-w64-mingw32-windres{suffix}")),
        "aarch64" => candidates.push(format!("aarch64-w64-mingw32-windres{suffix}")),
        _ => {}
    }
    candidates.push(format!("windres{suffix}"));
    candidates.push(format!("llvm-windres{suffix}"));

    let refs: Vec<&str> = candidates.iter().map(String::as_str).collect();
    find_in_path(&refs)
}

fn find_rc_exe() -> Option<PathBuf> {
    if cfg!(windows) {
        if let Some(found) = find_in_path(&["rc.exe", "llvm-rc.exe"]) {
            return Some(found);
        }
    } else if let Some(found) = find_in_path(&["llvm-rc"]) {
        return Some(found);
    }

    #[cfg(windows)]
    {
        if let Some(found) = find_rc_in_windows_kits() {
            return Some(found);
        }
    }

    None
}

#[cfg(windows)]
fn find_rc_in_windows_kits() -> Option<PathBuf> {
    let archs = host_rc_archs();

    if let Some(sdk_dir) = env::var_os("WindowsSdkDir") {
        let bin_dir = PathBuf::from(sdk_dir).join("bin");
        if let Ok(sdk_ver) = env::var("WindowsSDKVersion") {
            let ver = sdk_ver.trim_end_matches(['\\', '/']);
            if !ver.is_empty() {
                for arch in archs {
                    let candidate = bin_dir.join(ver).join(arch).join("rc.exe");
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
        if let Some(found) = find_rc_in_kits_bin(&bin_dir, archs) {
            return Some(found);
        }
    }

    let mut bases: Vec<PathBuf> = Vec::new();
    if let Some(pf86) = env::var_os("ProgramFiles(x86)") {
        bases.push(PathBuf::from(pf86));
    }
    if let Some(pf) = env::var_os("ProgramFiles") {
        bases.push(PathBuf::from(pf));
    }
    if bases.is_empty() {
        bases.push(PathBuf::from(r"C:\Program Files (x86)"));
        bases.push(PathBuf::from(r"C:\Program Files"));
    }

    for base in bases {
        let kits_bin = base.join("Windows Kits").join("10").join("bin");
        if let Some(found) = find_rc_in_kits_bin(&kits_bin, archs) {
            return Some(found);
        }
    }

    None
}

#[cfg(windows)]
fn find_rc_in_kits_bin(kits_bin: &Path, archs: &[&str]) -> Option<PathBuf> {
    if !kits_bin.is_dir() {
        return None;
    }

    if let Ok(entries) = std::fs::read_dir(kits_bin) {
        let mut versions: Vec<(Vec<u32>, PathBuf)> = entries
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let path = e.path();
                if !path.is_dir() {
                    return None;
                }
                let name = e.file_name().into_string().ok()?;
                let ver = parse_version(&name)?;
                Some((ver, path))
            })
            .collect();

        versions.sort_by(|a, b| b.0.cmp(&a.0));

        for (_, ver_dir) in versions {
            for arch in archs {
                let candidate = ver_dir.join(arch).join("rc.exe");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    // Legacy SDK layout: Windows Kits\10\bin\<arch>\rc.exe
    for arch in archs {
        let candidate = kits_bin.join(arch).join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    None
}

#[cfg(windows)]
fn host_rc_archs() -> &'static [&'static str] {
    match env::consts::ARCH {
        "aarch64" => &["arm64", "x64", "x86"],
        "x86_64" => &["x64", "x86"],
        "x86" => &["x86"],
        _ => &["x64", "x86", "arm64"],
    }
}

#[cfg(windows)]
fn parse_version(name: &str) -> Option<Vec<u32>> {
    let parts: Option<Vec<u32>> = name.split('.').map(|s| s.parse::<u32>().ok()).collect();
    parts.filter(|v| !v.is_empty())
}