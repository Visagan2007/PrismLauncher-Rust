use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use anyhow::Result;

pub(crate) fn is_flatpak() -> bool {
    cfg!(target_os = "linux")
        && (Path::new("/.flatpak-info").is_file()
            || std::env::var_os("FLATPAK_ID").is_some_and(|id| !id.is_empty()))
}

pub(crate) fn snap_data_root(snap: Option<&OsStr>, common: Option<&OsStr>) -> Option<PathBuf> {
    snap.filter(|path| !path.is_empty())?;
    common.map(PathBuf::from).filter(|path| path.is_absolute())
}

pub(crate) fn trash(path: &Path) -> Result<()> {
    #[cfg(target_os = "linux")]
    if is_flatpak() {
        return portal_trash(path);
    }
    ::trash::delete(path)?;
    Ok(())
}

pub(crate) fn trash_or_remove(
    path: &Path,
    remove: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<()> {
    match trash(path) {
        // A rejected portal request must leave the file available for retry.
        Err(_) if !is_flatpak() => Ok(remove(path)?),
        result => result,
    }
}

#[cfg(target_os = "linux")]
fn portal_trash(path: &Path) -> Result<()> {
    use anyhow::{Context, ensure};
    use std::fs::OpenOptions;
    use std::os::fd::AsFd;
    use std::os::unix::fs::OpenOptionsExt;
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::Fd;

    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
        .open(path)
        .with_context(|| format!("Open {} for Trash", path.display()))?;
    let bus = Connection::session().context("Connect to the desktop portal")?;
    let portal = Proxy::new(
        &bus,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Trash",
    )?;
    let reply: u32 = portal
        .call("TrashFile", &(Fd::from(file.as_fd()),))
        .with_context(|| format!("Send {} to the desktop Trash", path.display()))?;
    ensure!(
        reply == 1,
        "The desktop Trash could not accept {}",
        path.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_the_absolute_shared_snap_root_only_inside_snap() {
        let common = std::env::temp_dir().join("snap/common");
        assert_eq!(
            snap_data_root(Some(OsStr::new("snap")), Some(common.as_os_str())),
            Some(common.clone())
        );
        assert_eq!(snap_data_root(None, Some(common.as_os_str())), None);
        assert_eq!(
            snap_data_root(Some(OsStr::new("snap")), Some(OsStr::new("relative"))),
            None
        );
    }
}
