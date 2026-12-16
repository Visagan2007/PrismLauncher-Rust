use std::ffi::c_void;

type Handle = *mut c_void;

const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
const STD_INPUT_HANDLE: u32 = (-10_i32) as u32;
const STD_OUTPUT_HANDLE: u32 = (-11_i32) as u32;
const STD_ERROR_HANDLE: u32 = (-12_i32) as u32;
const FILE_TYPE_UNKNOWN: u32 = 0;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn AttachConsole(process_id: u32) -> i32;
    fn GetStdHandle(which: u32) -> Handle;
    fn SetStdHandle(which: u32, handle: Handle) -> i32;
    fn GetFileType(handle: Handle) -> u32;
    fn GetConsoleMode(handle: Handle, mode: *mut u32) -> i32;
}

/// Attaches a GUI executable to its parent terminal while retaining inherited
/// pipes, files, and devices such as NUL.
pub(crate) fn attach_parent() {
    let redirected = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|which| {
        let mut mode = 0;
        // The handles remain owned by the process. GetConsoleMode receives a
        // writable DWORD and distinguishes console devices from redirected NUL.
        let handle = unsafe { GetStdHandle(which) };
        let redirected = unsafe {
            GetFileType(handle) != FILE_TYPE_UNKNOWN && GetConsoleMode(handle, &mut mode) == 0
        };
        (which, redirected.then_some(handle))
    });

    // AttachConsole can replace the standard handle table. Start-up is still
    // single-threaded here, before the launcher or its workers use these handles.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } != 0 {
        for (which, handle) in redirected {
            if let Some(handle) = handle {
                unsafe { SetStdHandle(which, handle) };
            }
        }
    }
}
