use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    ptr,
};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use objc2_core_foundation::{
    CFData, CFRetained, CFURL, CFURLBookmarkCreationOptions, CFURLBookmarkResolutionOptions,
};

use super::preferences::Preferences;

type Bookmarks = BTreeMap<String, String>;

#[derive(Default)]
pub(crate) struct FolderAccess {
    active: BTreeMap<PathBuf, Grant>,
}

struct Grant {
    url: CFRetained<CFURL>,
    bookmark: String,
}

impl Drop for Grant {
    fn drop(&mut self) {
        // Each Grant owns exactly one successful start call.
        unsafe { self.url.stop_accessing_security_scoped_resource() };
    }
}

impl FolderAccess {
    pub(crate) fn restore(root: &Path) -> Self {
        let mut access = Self::default();
        if !sandboxed() {
            return access;
        }
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let Ok(preferences) = Preferences::read(&root) else {
            return access;
        };
        for path in configured_directories(&root, &preferences) {
            let Some(bookmark) = path
                .to_str()
                .and_then(|key| preferences.macos_folder_bookmarks.get(key))
            else {
                continue;
            };
            match Grant::resolve(&path, bookmark) {
                Ok(grant) => {
                    access.active.insert(path, grant);
                }
                Err(error) => log::warn!("Restore access to {}: {error:#}", path.display()),
            }
        }
        access
    }

    pub(super) fn prepare(
        &self,
        root: &Path,
        preferences: &Preferences,
    ) -> Option<(Bookmarks, Self)> {
        if !sandboxed() {
            return None;
        }
        let mut bookmarks = Bookmarks::new();
        let mut pending = Self::default();
        for path in configured_directories(root, preferences) {
            let Some(key) = path.to_str() else {
                continue;
            };
            if let Some(grant) = self.active.get(&path) {
                bookmarks.insert(key.to_owned(), grant.bookmark.clone());
                continue;
            }
            let saved = preferences.macos_folder_bookmarks.get(key);
            if let Some(bookmark) = saved {
                bookmarks.insert(key.to_owned(), bookmark.clone());
            }
            let grant = saved
                .and_then(|value| Grant::resolve(&path, value).ok())
                .or_else(|| {
                    // The native picker has already granted process access. Absent or inaccessible
                    // configured folders can be reselected later.
                    let physical_path = path.canonicalize().ok()?;
                    if physical_path.starts_with(root) || std::fs::read_dir(&path).is_err() {
                        return None;
                    }
                    match Grant::create(&path) {
                        Ok(grant) => Some(grant),
                        Err(error) => {
                            log::warn!("Save access to {}: {error:#}", path.display());
                            None
                        }
                    }
                });
            if let Some(grant) = grant {
                bookmarks.insert(key.to_owned(), grant.bookmark.clone());
                pending.active.insert(path, grant);
            }
        }
        Some((bookmarks, pending))
    }

    pub(super) fn keep(&mut self, pending: Self) {
        // Background jobs can still be using folders from the previous settings.
        self.active.extend(pending.active);
    }
}

fn sandboxed() -> bool {
    std::env::var_os("APP_SANDBOX_CONTAINER_ID").is_some_and(|id| !id.is_empty())
}

fn configured_directories(root: &Path, preferences: &Preferences) -> BTreeSet<PathBuf> {
    [
        &preferences.instances_folder,
        &preferences.mods_folder,
        &preferences.icons_folder,
        &preferences.downloads_folder,
        &preferences.skins_folder,
        &preferences.auto_java_folder,
        &preferences.template_folder,
    ]
    .into_iter()
    .chain(&preferences.additional_instance_dirs)
    .map(|value| value.trim())
    .filter(|value| !value.is_empty())
    .map(|value| root.join(value))
    .collect()
}

impl Grant {
    fn create(path: &Path) -> Result<Self> {
        let url = CFURL::from_directory_path(path).context("Convert folder to a file URL")?;
        let bookmark = encode(&url).context("Create security-scoped bookmark")?;
        Self::resolve(path, &bookmark)
    }

    fn resolve(path: &Path, bookmark: &str) -> Result<Self> {
        ensure!(
            bookmark.len() <= 1024 * 1024,
            "Folder bookmark is too large"
        );
        let bytes = STANDARD
            .decode(bookmark)
            .context("Decode folder bookmark")?;
        let data = CFData::from_bytes(&bytes);
        let mut stale = 0;
        let options = CFURLBookmarkResolutionOptions::CFURLBookmarkResolutionWithSecurityScope
            | CFURLBookmarkResolutionOptions::CFURLBookmarkResolutionWithoutUIMask
            | CFURLBookmarkResolutionOptions::CFURLBookmarkResolutionWithoutMountingMask
            | CFURLBookmarkResolutionOptions::CFURLBookmarkResolutionWithoutImplicitStartAccessing;
        // The allocator and relative URL are optional for app-scoped bookmarks.
        let url = unsafe {
            CFURL::new_by_resolving_bookmark_data(
                None,
                Some(&data),
                options,
                None,
                None,
                &mut stale,
                ptr::null_mut(),
            )
        }
        .context("Resolve security-scoped bookmark")?;
        ensure!(
            unsafe { url.start_accessing_security_scoped_resource() },
            "Access to the bookmarked folder was denied"
        );
        let mut grant = Self {
            url,
            bookmark: bookmark.to_owned(),
        };
        let resolved = grant
            .url
            .to_file_path()
            .context("Read bookmarked folder path")?;
        ensure!(
            path == resolved
                || path
                    .canonicalize()
                    .ok()
                    .zip(resolved.canonicalize().ok())
                    .is_some_and(|(a, b)| a == b),
            "The bookmarked folder moved. Select its new location in Settings."
        );
        if stale != 0
            && let Some(refreshed) = encode(&grant.url)
        {
            grant.bookmark = refreshed;
        }
        Ok(grant)
    }
}

fn encode(url: &CFURL) -> Option<String> {
    // No document URL or property array is required for an app-scoped bookmark.
    let data = unsafe {
        CFURL::new_bookmark_data(
            None,
            Some(url),
            CFURLBookmarkCreationOptions::WithSecurityScope,
            None,
            None,
            ptr::null_mut(),
        )
    }?;
    Some(STANDARD.encode(data.to_vec()))
}
