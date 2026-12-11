use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::BOOL;
use windows::Win32::Globalization::{CP_UTF8, GetACP, WC_NO_BEST_FIT_CHARS, WideCharToMultiByte};
use windows::Win32::Storage::FileSystem::GetShortPathNameW;
use windows::core::{PCSTR, PCWSTR};

/// Java launchers and early LWJGL builds can require paths representable in the Windows
/// ANSI code page. Prefer an existing short alias when the regular path cannot be used.
pub(super) fn for_java(path: PathBuf) -> PathBuf {
    let code_page = unsafe { GetACP() };
    let regular = crate::instances::components::strip_windows_verbatim(path);
    if regular.as_os_str().encode_wide().count() < 260
        && fits_code_page(regular.as_os_str(), code_page)
    {
        return regular;
    }
    short_path(&regular)
        .map(crate::instances::components::strip_windows_verbatim)
        .filter(|short| fits_code_page(short.as_os_str(), code_page))
        .filter(|short| {
            short.as_os_str().encode_wide().count() < regular.as_os_str().encode_wide().count()
        })
        .unwrap_or(regular)
}

fn fits_code_page(value: &OsStr, code_page: u32) -> bool {
    if code_page == CP_UTF8 || code_page == 54936 {
        return value.to_str().is_some();
    }
    let wide: Vec<_> = value.encode_wide().collect();
    let mut replaced = BOOL(0);
    // A null output buffer requests the required size while reporting default substitutions.
    let size = unsafe {
        WideCharToMultiByte(
            code_page,
            WC_NO_BEST_FIT_CHARS,
            &wide,
            None,
            PCSTR::null(),
            Some(&mut replaced),
        )
    };
    size > 0 && !replaced.as_bool()
}

fn short_path(path: &Path) -> Option<PathBuf> {
    // canonicalize supplies Windows' extended prefix where a long drive or UNC path needs it.
    let full = path.canonicalize().ok()?;
    let wide: Vec<_> = full.as_os_str().encode_wide().chain([0]).collect();
    let mut capacity = unsafe { GetShortPathNameW(PCWSTR(wide.as_ptr()), None) };
    for _ in 0..2 {
        if capacity == 0 || capacity > 32_768 {
            return None;
        }
        let mut buffer = vec![0; capacity as usize];
        let used = unsafe { GetShortPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buffer)) };
        if used > 0 && used < capacity {
            return Some(PathBuf::from(OsString::from_wide(&buffer[..used as usize])));
        }
        capacity = used;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn java_native_paths_keep_long_and_unicode_file_targets_intact() -> anyhow::Result<()> {
        assert!(fits_code_page(OsStr::new("ordinary.dll"), 1252));
        assert!(!fits_code_page(OsStr::new("世界.dll"), 1252));
        assert!(fits_code_page(OsStr::new("世界.dll"), CP_UTF8));
        let root = tempfile::tempdir()?;
        let directory = root
            .path()
            .join("a".repeat(143))
            .join("b".repeat(139))
            .join("世界");
        fs::create_dir_all(&directory)?;
        let file = directory.join("native library.dll");
        fs::write(&file, b"fixture")?;
        let for_jvm = for_java(file.canonicalize()?);
        assert_eq!(fs::read(for_jvm)?, b"fixture");
        Ok(())
    }
}
