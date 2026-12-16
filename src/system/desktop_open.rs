use std::ffi::OsString;

pub(crate) enum DesktopOpen {
    Import(Vec<OsString>),
    Reopen,
}
