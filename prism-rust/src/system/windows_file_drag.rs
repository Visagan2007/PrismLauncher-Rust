use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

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

impl ShellPath {
    fn from_path(path: &Path) -> Result<Self> {
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        let item = unsafe { ILCreateFromPathW(PCWSTR(wide.as_ptr())) };
        ensure!(!item.is_null(), "Windows could not open {}", path.display());
        Ok(Self(item))
    }
}

impl Drop for ShellPath {
    fn drop(&mut self) {
        unsafe { ILFree(Some(self.0)) };
    }
}

fn file_drag_data(paths: &[PathBuf]) -> Result<IDataObject> {
    ensure!(!paths.is_empty(), "Select a world folder to drag");
    let items = paths.iter().map(|path| ShellPath::from_path(path)).collect::<Result<Vec<_>>>()?;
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
    use std::ffi::OsString;
    use std::fs;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL};
    use windows::Win32::System::Ole::{CF_HDROP, ReleaseStgMedium};
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

    struct FileDropMedium(STGMEDIUM);

    impl Drop for FileDropMedium {
        fn drop(&mut self) {
            unsafe { ReleaseStgMedium(&mut self.0) };
        }
    }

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
        let medium = FileDropMedium(unsafe { data.GetData(&format) }?);
        assert_eq!(medium.0.tymed, TYMED_HGLOBAL.0 as u32);
        let drop_handle = HDROP(unsafe { medium.0.u.hGlobal.0 });
        let count = unsafe { DragQueryFileW(drop_handle, u32::MAX, None) };
        assert_eq!(count as usize, paths.len());
        let mut actual = Vec::new();
        for index in 0..count {
            let len = unsafe { DragQueryFileW(drop_handle, index, None) };
            let mut buffer = vec![0u16; len as usize + 1];
            let read = unsafe { DragQueryFileW(drop_handle, index, Some(&mut buffer)) };
            assert_eq!(read, len);
            actual.push(PathBuf::from(OsString::from_wide(&buffer[..len as usize])));
        }
        assert_eq!(actual, paths);
        Ok(())
    }

    #[test]
    fn windows_shell_moves_the_selected_world_folders_into_its_drop_target() -> Result<()> {
        use std::time::{Duration, Instant};
        use windows::Win32::Foundation::POINTL;
        use windows::Win32::System::Ole::IDropTarget;
        use windows::Win32::System::SystemServices::{MK_LBUTTON, MK_SHIFT};
        use windows::Win32::UI::Shell::{BHID_SFUIObject, IShellItem, SHCreateItemFromIDList};

        unsafe { OleInitialize(None) }?;
        let _apartment = OleApartment;
        let fixture = tempfile::tempdir()?;
        let paths = ["First world", "第二个世界"].map(|name| fixture.path().join(name));
        for path in &paths {
            fs::create_dir(path)?;
            fs::write(path.join("fixture.marker"), b"world drag fixture")?;
        }
        let target_path = fixture.path().join("Shell target");
        fs::create_dir(&target_path)?;
        let target_id = ShellPath::from_path(&target_path)?;
        let target_item = unsafe { SHCreateItemFromIDList::<IShellItem>(target_id.0) }?;
        let target = unsafe { target_item.BindToHandler::<_, IDropTarget>(None::<&IBindCtx>, &BHID_SFUIObject) }?;
        let data = file_drag_data(&paths)?;
        let position = POINTL::default();
        let mut effect = DROPEFFECT_MOVE;
        unsafe { target.DragEnter(&data, MK_LBUTTON | MK_SHIFT, position, &mut effect) }?;
        assert_eq!(effect, DROPEFFECT_MOVE);
        unsafe { target.Drop(&data, MK_SHIFT, position, &mut effect) }?;

        let moved_paths = paths.each_ref().map(|path| target_path.join(path.file_name().unwrap()));
        let start = Instant::now();
        while !moved_paths.iter().all(|path| path.join("fixture.marker").is_file())
            && start.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_millis(25));
        }
        for (source, destination) in paths.iter().zip(&moved_paths) {
            assert!(!source.exists(), "source folder remained after moving: {source:?}");
            assert_eq!(fs::read(destination.join("fixture.marker"))?, b"world drag fixture");
        }
        Ok(())
    }
}
