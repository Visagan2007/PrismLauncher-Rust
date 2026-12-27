//! Read-only Windows listing cache, owned by one listing worker.
use super::{CONFIG, PACK, Store, file_stamp, listing_file, plain_copy_entry};
use anyhow::Result;
use std::{
    ffi::OsString,
    fs,
    hash::Hasher,
    os::windows::ffi::OsStrExt,
    path::{Component, Path, PathBuf, Prefix},
    time::SystemTime,
};
use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_TIMEOUT},
        Storage::FileSystem::{
            FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_CREATION, FILE_NOTIFY_CHANGE_DIR_NAME,
            FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SECURITY,
            FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification, FindFirstChangeNotificationW,
        },
        System::Threading::WaitForSingleObject,
    },
    core::PCWSTR,
};

struct Watch(HANDLE);

impl Watch {
    fn open(root: &Path) -> Option<Self> {
        // Only canonical drive paths. UNC shares keep the original full scan.
        if !matches!(root.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::VerbatimDisk(_)))
        {
            return None;
        }
        let path: Vec<_> = root.as_os_str().encode_wide().chain([0]).collect();
        let filter = FILE_NOTIFY_CHANGE_FILE_NAME
            | FILE_NOTIFY_CHANGE_DIR_NAME
            | FILE_NOTIFY_CHANGE_SIZE
            | FILE_NOTIFY_CHANGE_LAST_WRITE
            | FILE_NOTIFY_CHANGE_CREATION
            | FILE_NOTIFY_CHANGE_ATTRIBUTES
            | FILE_NOTIFY_CHANGE_SECURITY;
        // SAFETY: the canonical path is terminated and lives through the call.
        unsafe { FindFirstChangeNotificationW(PCWSTR(path.as_ptr()), true, filter) }
            .ok()
            .map(Self)
    }

    fn quiet(&self) -> bool {
        // SAFETY: the worker owns this handle. Any signal or error forces a
        // fresh watch and scan, so we never reuse a signalled handle.
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_TIMEOUT }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: this is the sole owner of the change notification.
        let _ = unsafe { FindCloseChangeNotification(self.0) };
    }
}

type Stamp = (u64, Option<SystemTime>);

struct Snapshot {
    watch: Watch,
    root_times: (SystemTime, SystemTime),
    groups: u64,
    stamp: u64,
    profiles: Vec<(PathBuf, Stamp, Option<Stamp>)>,
    cursor: usize,
}

fn root_times(root: &Path) -> Option<(SystemTime, SystemTime)> {
    let metadata = fs::symlink_metadata(root).ok()?;
    if !metadata.is_dir() || !plain_copy_entry(&metadata) {
        return None;
    }
    Some((metadata.created().ok()?, metadata.modified().ok()?))
}

impl Snapshot {
    // Recheck a quarter of the files at every quiet deadline as a backstop
    // for changes that may not signal this tree, e.g. another hard link.
    fn verify_slice(&mut self) -> bool {
        let end = (self.cursor + self.profiles.len().div_ceil(4)).min(self.profiles.len());
        let mut scratch = OsString::new();
        for (path, config, pack) in &self.profiles[self.cursor..end] {
            if !path
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && plain_copy_entry(&m))
                || file_stamp(listing_file(&mut scratch, path, CONFIG)) != Some(*config)
                || file_stamp(listing_file(&mut scratch, path, PACK)) != *pack
            {
                return false;
            }
        }
        self.cursor = if end == self.profiles.len() { 0 } else { end };
        true
    }
}

impl Store {
    pub(crate) fn listing_poller(&self) -> impl FnMut() -> Result<u64> + '_ {
        let mut previous: Option<Snapshot> = None;
        move || {
            let hash = self.listing_hasher();
            let groups = hash.finish();
            let root = &self.primary_instances;
            let times = root_times(root);
            if let Some(snapshot) = &mut previous
                && Some(snapshot.root_times) == times
                && snapshot.groups == groups
                && snapshot.watch.quiet()
                && self.check_primary_instances_dir().is_ok()
                && snapshot.verify_slice()
            {
                return Ok(snapshot.stamp);
            }

            // Arm before enumeration so edits racing the scan are observed
            // at the next deadline. Never carry a snapshot across an error.
            previous = None;
            let watch = times
                .filter(|_| self.additional_instances.is_empty())
                .and_then(|times| Watch::open(root).map(|watch| (watch, times)));
            let mut eligible = watch.is_some();
            let paths = self.discover_instance_paths(Some(&mut eligible))?;
            let mut profiles = Vec::new();
            let stamp = Self::hash_listing_paths(hash, &paths, |item, pack| {
                if eligible {
                    profiles.push((item.path.clone(), (item.config_len, item.config_modified), pack));
                }
            });
            if eligible && let Some((watch, root_times)) = watch {
                previous = Some(Snapshot {
                    watch,
                    root_times,
                    groups,
                    stamp,
                    profiles,
                    cursor: 0,
                });
            }
            Ok(stamp)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_watch_tracks_edits_and_recovers_after_root_replacement() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().to_owned())?;
        let root = store.instances_dir();
        for i in 0..9 {
            let dir = root.join(format!("Instance {i}"));
            fs::create_dir(&dir)?;
            fs::write(dir.join(CONFIG), "[General]\nname=Before\n")?;
        }
        let mut poll = store.listing_poller();
        let original = poll()?;
        assert_eq!(poll()?, original);
        let last = root.join("Instance 8");
        fs::write(last.join(CONFIG), "[General]\nname=After renamed\n")?;
        let changed = poll()?;
        assert_ne!(changed, original);
        assert_eq!(changed, store.listing_stamp()?);
        fs::write(last.join(PACK), "{}")?;
        assert_eq!(poll()?, store.listing_stamp()?);
        fs::remove_file(last.join(PACK))?;
        assert_eq!(poll()?, changed);
        fs::write(store.root.join(super::super::groups::GROUPS), "{}")?;
        let groups = poll()?;
        assert_ne!(groups, changed);
        assert_eq!(groups, store.listing_stamp()?);

        let moved = store.root.join("moved");
        fs::rename(root, &moved)?;
        assert!(poll().is_err());
        fs::create_dir(root)?;
        assert_eq!(poll()?, store.listing_stamp()?);
        fs::remove_dir(root)?;
        fs::rename(moved, root)?;
        assert_eq!(poll()?, groups);
        Ok(())
    }

    #[test]
    fn listing_watch_checks_every_slice_even_without_signals() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::new(temp.path().to_owned())?;
        let root = store.instances_dir();
        let mut profiles = Vec::new();
        for i in 0..13 {
            let path = root.join(format!("Test {i}"));
            fs::create_dir(&path)?;
            let file = path.join(CONFIG);
            fs::write(&file, "[General]")?;
            profiles.push((path, file_stamp(&file).unwrap(), None));
        }
        let mut snapshot = Snapshot {
            watch: Watch::open(root).unwrap(),
            root_times: root_times(root).unwrap(),
            groups: 0,
            stamp: 0,
            profiles,
            cursor: 0,
        };
        assert!(snapshot.watch.quiet());
        for next in [4, 8, 12, 0] {
            assert!(snapshot.verify_slice());
            assert_eq!(snapshot.cursor, next);
        }
        fs::write(root.join("Test 12").join(PACK), "{}")?;
        for _ in 0..3 {
            assert!(snapshot.verify_slice());
        }
        assert!(!snapshot.verify_slice());
        Ok(())
    }
}
