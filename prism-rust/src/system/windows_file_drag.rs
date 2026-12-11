use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use windows::Win32::System::Com::{IBindCtx, IDataObject};
use windows::Win32::System::Ole::{
    DROPEFFECT_COPY, DROPEFFECT_MOVE, IDropSource, OleInitialize, OleUninitialize,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows::Win32::UI::Shell::{
    BHID_DataObject, Common::ITEMIDLIST, ILCreateFromPathW, ILFree,
    SHCreateShellItemArrayFromIDLists, SHDoDragDrop,
};
use windows::core::PCWSTR;

struct OleApartment;

impl Drop for OleApartment {
    fn drop(&mut self) {
        unsafe { OleUninitialize() };
    }
}

struct ShellPath(*const ITEMIDLIST);

impl Drop for ShellPath {
    fn drop(&mut self) {
        unsafe { ILFree(Some(self.0)) };
    }
}

fn file_drag_data(paths: &[PathBuf]) -> Result<IDataObject> {
    ensure!(!paths.is_empty(), "Select a world folder to drag");
    let items = paths.iter().map(|path| {
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let item = unsafe { ILCreateFromPathW(PCWSTR(wide.as_ptr())) };
        ensure!(!item.is_null(), "Windows could not open {}", path.display());
        Ok(ShellPath(item))
    }).collect::<Result<Vec<_>>>()?;
    let ids: Vec<_> = items.iter().map(|item| item.0).collect();
    let shell_items = unsafe { SHCreateShellItemArrayFromIDLists(&ids) }
        .context("Build the Windows file selection")?;
    unsafe { shell_items.BindToHandler(None::<&IBindCtx>, &BHID_DataObject) }
        .context("Build the Windows drag data")
}

/// Starts the Shell drag loop on the window thread and returns after a drop or cancellation.
pub(crate) fn drag_folders(paths: &[PathBuf]) -> Result<()> {
    unsafe { OleInitialize(None) }.context("Initialize Windows drag and drop")?;
    let _apartment = OleApartment;
    let data = file_drag_data(paths)?;
    unsafe {
        SHDoDragDrop(
            GetActiveWindow(),
            &data,
            None::<&IDropSource>,
            DROPEFFECT_COPY | DROPEFFECT_MOVE,
        )
    }.context("Drag world folders through the Windows Shell")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
    use windows::Win32::System::Ole::CF_HDROP;

    #[test]
    fn windows_file_drag_offers_native_file_drop_data_for_multiple_folders() -> Result<()> {
        unsafe { OleInitialize(None) }?;
        let _apartment = OleApartment;
        let fixture = tempfile::tempdir()?;
        let paths = ["First world", "世界"].map(|name| fixture.path().join(name));
        for path in &paths {
            fs::create_dir(path)?;
        }
        let data = file_drag_data(&paths)?;
        let format = FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        unsafe { data.QueryGetData(&format) }.ok()?;
        Ok(())
    }
}
