use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

#[derive(Default)]
pub(crate) struct OfflineFiles {
    missing: RefCell<BTreeSet<PathBuf>>,
}

impl OfflineFiles {
    pub(crate) fn check(&self, path: &Path, verified: bool) -> bool {
        if !verified {
            let path = crate::instances::components::strip_windows_verbatim(path.to_owned());
            self.missing.borrow_mut().insert(path);
        }
        verified
    }

    pub(crate) fn is_complete(&self) -> bool {
        self.missing.borrow().is_empty()
    }

    pub(super) fn finish(&self, root: &Path) -> Result<()> {
        if self.is_complete() {
            return Ok(());
        }
        let missing = self.missing.borrow().iter().map(|path| {
            format!("  {}", path.strip_prefix(root).unwrap_or(path).display())
        }).collect::<Vec<_>>().join("\n");
        bail!("Required game files are missing or invalid:\n{missing}\n\nLaunch online to download the required files.")
    }
}
