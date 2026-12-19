use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use super::models::{LaunchSettings, ResolvedLaunchTarget, Session};

mod bridge;
pub(super) use bridge::profiler_gate_class;
#[cfg(test)]
pub(super) use bridge::test_main_class;
mod host;
mod online;
#[cfg(test)]
mod test_runtime;

pub(super) const MAIN_CLASS: &str = "net.minecraft.client.MinecraftApplet";
pub(super) const ONLINE_FIXES_OPTION: &str = "-Dprismrust.legacy.onlineFixes=true";
const HOST_ARG: &str = "--internal-minecraft-applet";
const MAIN_HOST_ARG: &str = "--internal-minecraft-main";

pub(super) fn ensure_host_arch(java_arch: &str, java_bits: Option<u8>) -> Result<()> {
    let java_arch = match java_arch {
        "amd64" | "x86_64" => "x86_64",
        "x86" | "i386" | "i486" | "i586" | "i686" => "x86",
        "aarch64" | "arm64" => "aarch64",
        arch => arch,
    };
    let host_arch = std::env::consts::ARCH;
    ensure!(
        java_arch == host_arch && java_bits.is_none_or(|bits| u32::from(bits) == usize::BITS),
        "The legacy Minecraft host needs a Java runtime matching the launcher architecture ({host_arch}). The selected Java is {java_arch}."
    );
    Ok(())
}

pub(crate) fn run_internal_host(args: &[OsString]) -> Option<Result<()>> {
    let command = args.first()?.as_os_str();
    (command == HOST_ARG || command == MAIN_HOST_ARG).then(|| {
        let library = args.get(1).context("Missing Java VM library")?;
        let count: usize = args
            .get(2)
            .context("Missing Java VM option count")?
            .to_string_lossy()
            .parse()?;
        let remaining = &args[3..];
        ensure!(count <= remaining.len(), "Missing Java VM options");
        let (options, applet_args) = remaining.split_at(count);
        if command == HOST_ARG {
            host::run(Path::new(library), options, applet_args)
        } else {
            host::run_main(Path::new(library), options, applet_args)
        }
    })
}

pub(super) fn host_command(
    java: &Path,
    options: Vec<OsString>,
    args: Vec<String>,
    applet: bool,
) -> Result<(PathBuf, Vec<OsString>)> {
    let library = jvm_library(java, &options)?;
    #[cfg(test)]
    let executable = std::env::var_os("PRISM_TEST_LEGACY_APPLET_HOST").map(PathBuf::from);
    #[cfg(not(test))]
    let executable: Option<PathBuf> = None;
    let executable = executable
        .map_or_else(std::env::current_exe, Ok)
        .context("Locate the Rust applet host")?;
    let arguments = [
        if applet { HOST_ARG } else { MAIN_HOST_ARG }.into(),
        library.into_os_string(),
        options.len().to_string().into(),
    ]
    .into_iter()
    .chain(options)
    .chain(args.into_iter().map(OsString::from))
    .collect();
    Ok((executable, arguments))
}

fn jvm_library(java: &Path, options: &[OsString]) -> Result<PathBuf> {
    let exe = if java.components().count() == 1 {
        std::env::var_os("PATH")
            .and_then(|paths| {
                std::env::split_paths(&paths)
                    .map(|path| path.join(java))
                    .find(|path| path.is_file())
            })
            .unwrap_or_else(|| java.to_owned())
    } else {
        java.to_owned()
    };
    let canonical = exe
        .canonicalize()
        .with_context(|| format!("Locate the selected Java executable {}", exe.display()))?;
    let install = canonical
        .parent()
        .and_then(Path::parent)
        .context("Selected Java has no runtime directory")?;
    let mut layouts = ["server", "client"];
    if options
        .iter()
        .rev()
        .find(|arg| *arg == "-client" || *arg == "-server")
        .is_some_and(|arg| arg == "-client")
    {
        layouts.swap(0, 1);
    }
    let archs: &[&str] = match std::env::consts::ARCH {
        "x86_64" => &["amd64", "x86_64"],
        "x86" => &["i386", "i586", "x86"],
        "aarch64" => &["aarch64", "arm64"],
        arch => &[arch],
    };
    for home in [install.join("jre"), install.to_owned()] {
        for layout in layouts {
            let relative = if cfg!(windows) {
                format!("bin/{layout}/jvm.dll")
            } else if cfg!(target_os = "macos") {
                format!("lib/{layout}/libjvm.dylib")
            } else {
                format!("lib/{layout}/libjvm.so")
            };
            let plain = home.join(relative);
            if plain.is_file() {
                return Ok(crate::instances::components::strip_windows_verbatim(plain));
            }
            if cfg!(target_os = "linux") {
                for arch in archs {
                    let path = home.join(format!("lib/{arch}/{layout}/libjvm.so"));
                    if path.is_file() {
                        return Ok(path);
                    }
                }
            }
        }
    }
    anyhow::bail!("Could not find the JVM library next to {}", java.display())
}

fn invocation_options(options: &[OsString]) -> Result<Vec<String>> {
    let mut result = Vec::with_capacity(options.len());
    let mut options = options.iter().map(OsString::as_os_str);
    while let Some(option) = options.next() {
        match option
            .to_str()
            .context("Legacy JVM options must be valid Unicode")?
        {
            "-cp" | "-classpath" | "--class-path" => {
                let path = options
                    .next()
                    .and_then(OsStr::to_str)
                    .context("Missing legacy JVM classpath")?;
                result.push(format!("-Djava.class.path={path}"));
            }
            flag @ ("--add-opens" | "--add-exports" | "--add-reads" | "--add-modules"
                | "--limit-modules" | "--module-path" | "--upgrade-module-path" | "--patch-module") => {
                let value = options.next().and_then(OsStr::to_str)
                    .with_context(|| format!("Missing value for {flag}"))?;
                result.push(format!("{flag}={value}"));
            }
            // These options are interpreted by the java executable, not by JNI_CreateJavaVM.
            "-server" | "-client" | "-XstartOnFirstThread" => {}
            "-d64" if cfg!(target_pointer_width = "64") => {}
            "-d32" if cfg!(target_pointer_width = "32") => {}
            arg if cfg!(target_os = "macos")
                && (arg.starts_with("-Xdock:name=") || arg.starts_with("-Xdock:icon=")) => {}
            arg => result.push(arg.to_owned()),
        }
    }
    Ok(result)
}

#[cfg(target_os = "macos")]
fn configure_macos_awt(options: &[OsString]) {
    let pid = std::process::id();
    // This child starts the JVM on its original thread. Use the same AWT startup
    // variables the Java 8 executable sets for first-thread and Dock options.
    // SAFETY: This is the internal entry point before any threads are created.
    unsafe { std::env::set_var(format!("JAVA_STARTED_ON_FIRST_THREAD_{pid}"), "1") };
    for option in options.iter().filter_map(|arg| arg.to_str()) {
        for (flag, key) in [("-Xdock:name=", "APP_NAME"), ("-Xdock:icon=", "APP_ICON")] {
            if let Some(value) = option.strip_prefix(flag) {
                // SAFETY: Same single-threaded startup as above.
                unsafe { std::env::set_var(format!("{key}_{pid}"), value) };
            }
        }
    }
}

#[cfg(windows)]
fn configure_windows_loader(library: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::LibraryLoader::SetDllDirectoryW;
    use windows::core::PCWSTR;

    let bin = library
        .parent()
        .and_then(Path::parent)
        .context("JVM has no bin directory")?;
    let bin = bin.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    // This is the isolated applet process, so its DLL search path never affects the launcher.
    unsafe { SetDllDirectoryW(PCWSTR(bin.as_ptr())) }.context("Set the Java runtime DLL directory")
}

pub(super) fn arguments(
    title: &str,
    settings: &LaunchSettings,
    session: &Session,
    target: Option<&ResolvedLaunchTarget<'_>>,
    fallback: Vec<String>,
) -> Vec<String> {
    let (host, port) = match target {
        Some(ResolvedLaunchTarget::Server { address, port }) if !settings.demo => {
            (address.as_ref().to_owned(), port.to_string())
        }
        _ => (String::new(), String::new()),
    };
    let (width, height) = if settings.window_maximized {
        (854, 480)
    } else {
        settings
            .window_size
            .unwrap_or_else(crate::system::display::default_window_size)
    };
    [
        title.to_owned(),
        session.username.clone(),
        session.session.clone(),
        width.to_string(),
        height.to_string(),
        settings.window_maximized.to_string(),
        host,
        port,
        settings.demo.to_string(),
    ]
    .into_iter()
    .chain(fallback)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classpath_with_spaces_is_one_invocation_option() -> Result<()> {
        let options = ["-Xmx512m", "-server", "-cp", "A folder;B folder"];
        let options = options.map(OsString::from);
        assert_eq!(
            invocation_options(&options)?,
            ["-Xmx512m", "-Djava.class.path=A folder;B folder"]
        );
        assert!(invocation_options(&["-cp".into()]).is_err());
        Ok(())
    }

    #[test]
    fn passes_applet_options_and_fallback_args_as_individual_values() {
        let mut settings = LaunchSettings {
            java: String::new(),
            min_mb: 128,
            max_mb: 512,
            jvm_args: String::new(),
            ignore_java_compatibility: false,
            java_search_root: None,
            autodownload_java: false,
            target: None,
            commands: Default::default(),
            environment: Default::default(),
            demo: false,
            window_size: Some((960, 540)),
            window_maximized: false,
            ..Default::default()
        };
        let player = Session {
            username: "LocalPlayer".into(),
            uuid: "123456781234423482341234567890ab".into(),
            skin: None,
            ..Default::default()
        };
        let args = ["LocalPlayer", "-", "--gameDir", "One Game"];
        let target = ResolvedLaunchTarget::Server {
            address: "::1".into(),
            port: 25566,
        };
        let actual = arguments(
            "App Window",
            &settings,
            &player,
            Some(&target),
            args.map(String::from).to_vec(),
        );
        assert_eq!(
            actual,
            [
                "App Window",
                "LocalPlayer",
                "-",
                "960",
                "540",
                "false",
                "::1",
                "25566",
                "false"
            ]
            .into_iter()
            .chain(args)
            .collect::<Vec<_>>()
        );

        settings.window_size = None;
        let (expected_w, expected_h) = crate::system::display::default_window_size();
        assert_eq!(
            arguments("App Window", &settings, &player, None, Vec::new()),
            [
                "App Window".to_owned(),
                "LocalPlayer".to_owned(),
                "-".to_owned(),
                expected_w.to_string(),
                expected_h.to_string(),
                "false".to_owned(),
                String::new(),
                String::new(),
                "false".to_owned(),
            ]
        );

        settings.demo = true;
        settings.window_maximized = true;
        let actual = arguments("App Window", &settings, &player, Some(&target), Vec::new());
        assert_eq!(
            actual,
            [
                "App Window",
                "LocalPlayer",
                "-",
                "854",
                "480",
                "true",
                "",
                "",
                "true"
            ]
        );
    }
}
