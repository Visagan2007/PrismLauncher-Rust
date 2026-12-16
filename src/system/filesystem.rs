use std::path::Path;

pub(crate) fn has_multiple_hard_links(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    has_multiple_hard_links_file(&file)
}

#[cfg(unix)]
pub(crate) fn has_multiple_hard_links_file(file: &std::fs::File) -> bool {
    use std::os::unix::fs::MetadataExt;
    file.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.nlink() > 1)
}

#[cfg(windows)]
pub(crate) fn has_multiple_hard_links_file(file: &std::fs::File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle},
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The handle belongs to a live File and info is a writable output structure.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.is_ok()
        && info.nNumberOfLinks > 1
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn has_multiple_hard_links_file(_file: &std::fs::File) -> bool {
    false
}

#[cfg(all(test, any(unix, windows)))]
#[test]
fn counts_hard_links_to_the_same_file() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let original = dir.path().join("original");
    let linked = dir.path().join("linked");
    std::fs::write(&original, b"contents")?;
    assert!(!has_multiple_hard_links(&original));
    std::fs::hard_link(&original, &linked)?;
    assert!(has_multiple_hard_links(&original));
    assert!(has_multiple_hard_links(&linked));
    Ok(())
}
