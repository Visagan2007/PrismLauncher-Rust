pub mod detector;
#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
pub mod managed;
pub mod version;

pub use detector as java_detector;
#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
pub use managed as managed_java;
pub use version as java_version;
