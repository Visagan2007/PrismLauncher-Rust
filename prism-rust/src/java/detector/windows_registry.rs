use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::{
    Foundation::ERROR_SUCCESS,
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
        REG_SAM_FLAGS, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW,
        RegGetValueW, RegOpenKeyExW,
    },
};
use windows::core::{PCWSTR, PWSTR};

const SOURCES: &[(&str, &str, &str)] = &[
    (
        r"SOFTWARE\JavaSoft\Java Runtime Environment",
        "",
        "JavaHome",
    ),
    (r"SOFTWARE\JavaSoft\Java Development Kit", "", "JavaHome"),
    (r"SOFTWARE\JavaSoft\JRE", "", "JavaHome"),
    (r"SOFTWARE\JavaSoft\JDK", "", "JavaHome"),
    (r"SOFTWARE\AdoptOpenJDK\JRE", r"\hotspot\MSI", "Path"),
    (r"SOFTWARE\AdoptOpenJDK\JDK", r"\hotspot\MSI", "Path"),
    (r"SOFTWARE\Eclipse Foundation\JDK", r"\hotspot\MSI", "Path"),
    (r"SOFTWARE\Eclipse Adoptium\JRE", r"\hotspot\MSI", "Path"),
    (r"SOFTWARE\Eclipse Adoptium\JDK", r"\hotspot\MSI", "Path"),
    (r"SOFTWARE\Semeru\JRE", r"\openj9\MSI", "Path"),
    (r"SOFTWARE\Semeru\JDK", r"\openj9\MSI", "Path"),
    (r"SOFTWARE\Microsoft\JDK", r"\hotspot\MSI", "Path"),
    (r"SOFTWARE\Azul Systems\Zulu", "", "InstallationPath"),
    (r"SOFTWARE\BellSoft\Liberica", "", "InstallationPath"),
];

struct Key(HKEY);

impl Key {
    fn open(parent: HKEY, name: &[u16], view: REG_SAM_FLAGS) -> Option<Self> {
        let mut handle = HKEY::default();
        // Names are null-terminated and the returned handle is closed on drop.
        let result = unsafe {
            RegOpenKeyExW(
                parent,
                PCWSTR(name.as_ptr()),
                0,
                KEY_READ | view,
                &mut handle,
            )
        };
        (result == ERROR_SUCCESS).then(|| Self(handle))
    }

    fn java_home(&self, value: &str) -> Option<PathBuf> {
        let value = wide(value);
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
        let mut bytes = 0_u32;
        let result = unsafe {
            RegGetValueW(
                self.0,
                PCWSTR::null(),
                PCWSTR(value.as_ptr()),
                flags,
                None,
                None,
                Some(&mut bytes),
            )
        };
        if result != ERROR_SUCCESS || !(2..=65_536).contains(&bytes) {
            return None;
        }
        let mut buffer = vec![0_u16; bytes.div_ceil(2) as usize];
        let result = unsafe {
            RegGetValueW(
                self.0,
                PCWSTR::null(),
                PCWSTR(value.as_ptr()),
                flags,
                None,
                Some(buffer.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        if result != ERROR_SUCCESS {
            return None;
        }
        let end = buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(buffer.len());
        let path = PathBuf::from(OsString::from_wide(&buffer[..end]));
        path.is_absolute().then_some(path)
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(super) fn collect_installations(candidates: &mut Vec<PathBuf>, cancelled: &AtomicBool) {
    for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
        for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            for (path, suffix, value) in SOURCES {
                if cancelled.load(Ordering::Relaxed) {
                    return;
                }
                let Some(root) = Key::open(hive, &wide(path), view) else {
                    continue;
                };
                if let Some(home) = root.java_home(value) {
                    super::collect_installation(&home, candidates);
                }
                for index in 0..u32::MAX {
                    if cancelled.load(Ordering::Relaxed) {
                        return;
                    }
                    let mut name = [0_u16; 256];
                    let mut len = name.len() as u32;
                    let result = unsafe {
                        RegEnumKeyExW(
                            root.0,
                            index,
                            PWSTR(name.as_mut_ptr()),
                            &mut len,
                            None,
                            PWSTR::null(),
                            None,
                            None,
                        )
                    };
                    if result != ERROR_SUCCESS {
                        break;
                    }
                    let mut subkey = name[..len as usize].to_vec();
                    subkey.extend(wide(suffix));
                    if let Some(version) = Key::open(root.0, &subkey, view)
                        && let Some(home) = version.java_home(value)
                    {
                        super::collect_installation(&home, candidates);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires PRISM_TEST_REGISTRY_JAVA_HOME to name an installed Windows Java registry entry"]
fn installed_java_is_discovered_through_the_registry() -> anyhow::Result<()> {
    use anyhow::Context as _;

    let home = std::env::var_os("PRISM_TEST_REGISTRY_JAVA_HOME")
        .context("Set PRISM_TEST_REGISTRY_JAVA_HOME")?;
    let expected = PathBuf::from(home).join("bin/javaw.exe").canonicalize()?;
    let mut candidates = Vec::new();
    collect_installations(&mut candidates, &AtomicBool::new(false));
    assert!(
        candidates
            .iter()
            .any(|entry| entry.canonicalize().is_ok_and(|path| path == expected))
    );
    Ok(())
}
