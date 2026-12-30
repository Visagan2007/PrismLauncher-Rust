use std::path::{Path, PathBuf};

pub(super) fn noexec_warning(jvm_args: &str) -> Option<&'static str> {
    tmp_warning(jvm_args, tmp_noexec)
}

fn tmp_warning(jvm_args: &str, noexec: impl FnOnce() -> bool) -> Option<&'static str> {
    if jvm_args.contains("java.io.tmpdir") || !noexec() {
        return None;
    }
    Some(
        "Your /tmp directory is currently mounted with the 'noexec' flag enabled.\n\
         Some versions of Minecraft may not launch.\n\n\
         You may solve this issue by remounting /tmp as 'exec' or setting the java.io.tmpdir JVM argument to a writeable directory in a filesystem where the 'exec' flag is set (e.g., /home/user/.local/tmp)",
    )
}

#[cfg(target_os = "linux")]
fn tmp_noexec() -> bool {
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: The path is NUL-terminated and statvfs initializes stats on success.
    unsafe {
        libc::statvfs(c"/tmp".as_ptr(), stats.as_mut_ptr()) == 0
            && stats.assume_init().f_flag & libc::ST_NOEXEC != 0
    }
}

#[cfg(any(target_os = "freebsd", target_os = "openbsd"))]
fn tmp_noexec() -> bool {
    let mut stats = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: The path is NUL-terminated and statfs initializes stats on success.
    unsafe {
        libc::statfs(c"/tmp".as_ptr(), stats.as_mut_ptr()) == 0
            && u64::from(stats.assume_init().f_flags) & libc::MNT_NOEXEC as u64 != 0
    }
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd", target_os = "openbsd")))]
fn tmp_noexec() -> bool {
    false
}

pub(super) fn picker_warning(picked: &Path, flatpak: bool) -> Option<&'static str> {
    let canonical = picked.canonicalize().ok();
    if has_exclamation(picked) || canonical.as_deref().is_some_and(has_exclamation) {
        Some(
            "The selected folder contains an exclamation mark ('!') in its path. Java may fail to start or crash when using this folder.",
        )
    } else if flatpak && picked.starts_with("/run/user") {
        Some(
            "Flatpak granted temporary access to this folder. To keep access after a restart, grant the launcher access to the folder in Flatseal.",
        )
    } else {
        None
    }
}

fn has_exclamation(path: &Path) -> bool {
    path.as_os_str().to_string_lossy().contains('!')
}

pub(super) fn flatpak() -> bool {
    cfg!(target_os = "linux")
        && (Path::new("/.flatpak-info").is_file() || std::env::var_os("FLATPAK_ID").is_some())
}

pub(super) fn startup_warning(instances: &Path, temp: &Path) -> Option<String> {
    let shown = crate::instances::components::strip_windows_verbatim(instances.to_path_buf());
    let archived = shown
        .as_os_str()
        .to_string_lossy()
        .to_ascii_lowercase()
        .contains("rar$");
    let within_temp = |root: &Path| path_has_prefix(&shown, root);
    let temporary = within_temp(temp)
        || temp
            .canonicalize()
            .ok()
            .map(crate::instances::components::strip_windows_verbatim)
            .as_deref()
            .is_some_and(within_temp)
        || shown
            .components()
            .any(|part| part.as_os_str().eq_ignore_ascii_case("TempState"));
    let mut messages = Vec::new();
    if has_exclamation(&shown) {
        messages.push("The instance folder path contains an exclamation mark ('!'). Java may fail to launch. Change the instance folder in Settings or move the launcher to a different location.");
    }
    if archived {
        messages.push("The instance folder appears to be inside a temporary archive extraction (Rar$). Close the launcher and extract it to a permanent folder before continuing.");
    } else if temporary {
        messages.push("The instance folder is in a temporary location. The operating system may remove it without warning. Move the launcher or change the instance folder before continuing.");
    }
    (!messages.is_empty()).then(|| format!("{}\n\n{}", shown.display(), messages.join("\n\n")))
}

fn path_has_prefix(path: &Path, root: &Path) -> bool {
    if !cfg!(windows) {
        return path.starts_with(root);
    }
    // Compare by components so Temp and Temp-old are separate directories.
    let mut components = path.components();
    root.components().all(|root_part| {
        components
            .next()
            .is_some_and(|part| part.as_os_str().eq_ignore_ascii_case(root_part.as_os_str()))
    })
}

pub(super) enum FolderChoice {
    Primary(PathBuf),
    Additional(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noexec_warning_respects_jvm_tmpdir_override() {
        let warning = tmp_warning("-Xmx2G", || true).unwrap();
        assert!(warning.contains("/tmp") && warning.contains("noexec"));
        assert!(warning.contains("java.io.tmpdir"));
        assert!(tmp_warning("", || false).is_none());
        assert!(tmp_warning("-Djava.io.tmpdir=/home/user/tmp", || unreachable!()).is_none());
    }

    #[test]
    fn reports_unsafe_startup_locations() {
        let temp = Path::new("root/temp");
        let combined =
            startup_warning(Path::new("root/temp/RAR$EX12/Prism!/instances"), temp).unwrap();
        assert!(
            combined.contains("exclamation mark")
                && combined.contains("temporary archive extraction")
        );
        assert!(
            startup_warning(Path::new("root/temp/Prism/instances"), temp)
                .unwrap()
                .contains("temporary location")
        );
        assert!(
            startup_warning(Path::new("root/TempState/Prism/instances"), temp)
                .unwrap()
                .contains("temporary location")
        );
        assert!(startup_warning(Path::new("root/temp-old/instances"), temp).is_none());
    }

    #[test]
    fn warns_for_java_and_flatpak_folder_picker_paths() {
        assert!(
            picker_warning(Path::new("root/pack!/instances"), false)
                .unwrap()
                .contains("exclamation mark")
        );
        let portal = Path::new("/run/user/1000/doc/fixture/instances");
        assert!(picker_warning(portal, true).unwrap().contains("Flatpak"));
        assert!(picker_warning(portal, false).is_none());
        assert!(picker_warning(Path::new("/run/username/instances"), true).is_none());
    }
}
