use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use crate::minecraft::LaunchTarget;

pub(crate) struct ShortcutOptions<'a> {
    pub name: &'a str,
    pub target: Option<&'a LaunchTarget>,
    pub profile: Option<&'a str>,
    pub icon: Option<&'a Path>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Destination {
    Desktop,
    Applications,
}

pub(crate) fn extension() -> &'static str {
    match std::env::consts::OS {
        "macos" => "app",
        "windows" => "lnk",
        _ if cfg!(unix) => "desktop",
        _ => "sh",
    }
}

pub(crate) fn file_name(name: &str) -> String {
    let mut stem: String = name
        .chars()
        .map(|ch| {
            if ch.is_control() || "<>:\"/\\|?*".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect();
    stem.truncate(stem.trim_end_matches(['.', ' ']).len());
    if stem.is_empty() {
        stem.push_str("Instance");
    }
    let device = stem
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(
        device.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) || device
        .strip_prefix("COM")
        .or_else(|| device.strip_prefix("LPT"))
        .is_some_and(|number| {
            matches!(
                number,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    {
        stem.insert(0, '_');
    }
    format!("{stem}.{}", extension())
}

pub(crate) fn destination_folder(destination: Destination) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        windows_link::destination_folder(destination)
    }
    #[cfg(target_os = "macos")]
    {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        Some(match destination {
            Destination::Desktop => home.join("Desktop"),
            Destination::Applications => home.join("Applications/Prism Launcher (Rust) Instances"),
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if std::env::var_os("FLATPAK_ID").is_some() {
            return None;
        }
        let home = PathBuf::from(std::env::var_os("HOME")?);
        Some(match destination {
            Destination::Desktop => home.join("Desktop"),
            Destination::Applications => std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| home.join(".local/share"))
                .join("applications"),
        })
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = destination;
        None
    }
}

pub(crate) fn create_with_options(
    path: &Path,
    root: &Path,
    id: &str,
    options: ShortcutOptions<'_>,
) -> Result<()> {
    ensure!(!id.is_empty(), "Choose an instance to create a shortcut");
    let executable = std::env::current_exe().context("Find the running Prism Rust application")?;
    let root = root
        .canonicalize()
        .context("Open the launcher data folder")?;
    // A normal Windows shortcut should follow the installation's default location.
    // Preserve explicit roots for portable test profiles and environment overrides.
    let use_default = cfg!(windows)
        && std::env::var_os("PRISM_RUST_DIR").is_none()
        && crate::instances::default_root().canonicalize().is_ok_and(|path| path == root);
    let args = launch_arguments((!use_default).then_some(root.as_path()), id, &options);
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (&executable, &root, &args, parent);
        anyhow::bail!("Instance shortcut creation is unavailable on this platform");
    }

    #[cfg(target_os = "macos")]
    {
        ensure!(
            !executable.components().any(|component| component.as_os_str() == "AppTranslocation"),
            "Move Prism Launcher (Rust) to a permanent folder before creating shortcuts"
        );
        let script = shell_script(&executable, &args)?;
        write_app_bundle(path, parent, id, options.name, options.icon, &script)
    }

    #[cfg(all(any(windows, unix), not(target_os = "macos")))]
    {
        use std::io::Write;

        #[cfg(windows)]
        let contents = windows_link::contents(
            &std::path::absolute(parent)?,
            &executable,
            &root,
            &args,
            &options,
        )?;
        #[cfg(all(unix, not(target_os = "macos")))]
        let contents = desktop_install_file(
            &executable, &args, &options, std::env::var_os("APPIMAGE").as_deref(),
            std::env::var_os("FLATPAK_ID").as_deref(),
        )?.into_bytes();

        let mut file = tempfile::NamedTempFile::new_in(parent)
            .with_context(|| format!("Open shortcut folder {}", parent.display()))?;
        file.write_all(&contents)
            .context("Write instance shortcut")?;
        #[cfg(unix)]
        {
            use std::fs::Permissions;
            use std::os::unix::fs::PermissionsExt;
            file.as_file()
                .set_permissions(Permissions::from_mode(0o700))?;
        }
        file.persist_noclobber(path)
            .with_context(|| format!("Save shortcut {}", path.display()))?;
        Ok(())
    }
}

fn launch_arguments<'a>(
    root: Option<&'a Path>,
    id: &'a str,
    options: &ShortcutOptions<'a>,
) -> Vec<&'a OsStr> {
    let mut args = Vec::with_capacity(8);
    if let Some(root) = root {
        args.extend([OsStr::new("--data-dir"), root.as_os_str()]);
    }
    args.extend([OsStr::new("--launch"), OsStr::new(id)]);
    match options.target {
        Some(LaunchTarget::World(world)) => args.extend([OsStr::new("--world"), OsStr::new(world)]),
        Some(LaunchTarget::Server(server)) => {
            args.extend([OsStr::new("--server"), OsStr::new(server)])
        }
        None => {}
    }
    if let Some(profile) = options.profile {
        args.extend([OsStr::new("--profile"), OsStr::new(profile)]);
    }
    args
}

#[cfg(windows)]
mod windows_link {
    use super::*;
    use std::{
        ffi::OsString,
        os::windows::ffi::{OsStrExt, OsStringExt},
    };
    use windows::{
        Win32::{
            Foundation::RPC_E_CHANGED_MODE,
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize, IPersistFile,
            },
            UI::Shell::{
                FOLDERID_Desktop, FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT,
                SHGetKnownFolderPath, ShellLink,
            },
        },
        core::{Interface, PCWSTR},
    };

    struct Apartment(bool);

    impl Apartment {
        fn enter() -> Result<Self> {
            // Initialize the calling thread. An existing MTA can still create a shell link.
            let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if result == RPC_E_CHANGED_MODE {
                return Ok(Self(false));
            }
            result
                .ok()
                .context("Initialize the Windows shortcut writer")?;
            Ok(Self(true))
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                // This guard only balances COM initialization on this same thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    pub(super) fn destination_folder(destination: Destination) -> Option<PathBuf> {
        let folder = match destination {
            Destination::Desktop => &FOLDERID_Desktop,
            Destination::Applications => &FOLDERID_Programs,
        };
        // The API returns a null-terminated UTF-16 path owned by the caller.
        let result = unsafe { SHGetKnownFolderPath(folder, KF_FLAG_DEFAULT, None).ok()? };
        let mut path = PathBuf::from(unsafe { OsString::from_wide(result.as_wide()) });
        unsafe { CoTaskMemFree(Some(result.0.cast())) };
        if destination == Destination::Applications {
            path.push("Prism Launcher (Rust) Instances");
        }
        Some(path)
    }

    pub(super) fn contents(
        parent: &Path,
        executable: &Path,
        root: &Path,
        args: &[&OsStr],
        options: &ShortcutOptions<'_>,
    ) -> Result<Vec<u8>> {
        let _apartment = Apartment::enter()?;
        let executable = wide(executable.as_os_str())?;
        let directory = wide(root.as_os_str())?;
        let description = wide(OsStr::new(options.name))?;
        let icon = options
            .icon
            .map(|icon| wide(icon.as_os_str()))
            .transpose()?;
        let arguments = command_line(args)?;
        let staging = tempfile::tempdir_in(parent).context("Open shortcut staging folder")?;
        let staged = staging.path().join("instance.lnk");
        let staged_name = wide(staged.as_os_str())?;
        // COM is initialized above. UTF-16 buffers stay alive until the calls complete.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .context("Create Windows shell link")?;
            link.SetPath(PCWSTR(executable.as_ptr()))
                .context("Set shortcut executable")?;
            link.SetWorkingDirectory(PCWSTR(directory.as_ptr()))
                .context("Set shortcut working directory")?;
            link.SetArguments(PCWSTR(arguments.as_ptr()))
                .context("Set shortcut launch options")?;
            link.SetDescription(PCWSTR(description.as_ptr()))
                .context("Set shortcut description")?;
            if let Some(icon) = &icon {
                link.SetIconLocation(PCWSTR(icon.as_ptr()), 0)
                    .context("Set shortcut icon")?;
            }
            let file: IPersistFile = link.cast()?;
            file.Save(PCWSTR(staged_name.as_ptr()), false)
                .context("Save Windows shell link")?;
        }
        std::fs::read(staged).context("Read staged Windows shell link")
    }

    fn wide(value: &OsStr) -> Result<Vec<u16>> {
        let mut chars: Vec<u16> = value.encode_wide().collect();
        ensure!(
            !chars.contains(&0),
            "A shortcut argument contains a NUL character"
        );
        chars.push(0);
        Ok(chars)
    }

    pub(super) fn command_line(args: &[&OsStr]) -> Result<Vec<u16>> {
        const QUOTE: u16 = b'"' as u16;
        const SLASH: u16 = b'\\' as u16;
        let mut command = Vec::new();
        for (index, argument) in args.iter().enumerate() {
            if index != 0 {
                command.push(b' ' as u16);
            }
            // Use the Windows argv quoting rules, with no command interpreter involved.
            command.push(QUOTE);
            let mut slashes = 0;
            for ch in argument.encode_wide() {
                ensure!(ch != 0, "A shortcut argument contains a NUL character");
                match ch {
                    SLASH => slashes += 1,
                    _ => {
                        let count = if ch == QUOTE {
                            slashes * 2 + 1
                        } else {
                            slashes
                        };
                        command.extend(std::iter::repeat_n(SLASH, count));
                        command.push(ch);
                        slashes = 0;
                    }
                }
            }
            command.extend(std::iter::repeat_n(SLASH, slashes * 2));
            command.push(QUOTE);
        }
        command.push(0);
        Ok(command)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::{
            Foundation::{HLOCAL, LocalFree},
            System::Com::STGM_READ,
            UI::Shell::CommandLineToArgvW,
        };

        fn decoded_args(command: &[u16]) -> Result<Vec<OsString>> {
            let mut count = 0;
            // Windows owns this allocation until LocalFree is called.
            let decoded = unsafe { CommandLineToArgvW(PCWSTR(command.as_ptr()), &mut count) };
            ensure!(!decoded.is_null(), "Read Windows argument vector");
            let args = unsafe { std::slice::from_raw_parts(decoded, count as usize) }
                .iter()
                .map(|arg| unsafe { OsString::from_wide(arg.as_wide()) })
                .collect();
            unsafe { LocalFree(HLOCAL(decoded.cast())) };
            Ok(args)
        }

        fn null_terminated_path(buffer: &[u16]) -> PathBuf {
            let end = buffer
                .iter()
                .position(|&ch| ch == 0)
                .unwrap_or(buffer.len());
            PathBuf::from(OsString::from_wide(&buffer[..end]))
        }

        fn create_and_read_fixture(folder: &Path, default_location: bool) -> Result<()> {
            const TITLE: &str = "World in München";
            const INSTANCE: &str = "Cozy World % &";
            const PROFILE: &str = "Fixture Player";
            let data = folder.join("Launcher Data 世界");
            std::fs::create_dir(&data)?;
            let icon = data.join("Fixture Icon.ico");
            std::fs::write(&icon, include_bytes!("../../assets/app-icon.ico"))?;
            let target = LaunchTarget::World(if default_location { "Boreal" } else { "Saves & Memories" }.into());
            let options = ShortcutOptions {
                name: TITLE,
                target: Some(&target),
                profile: Some(PROFILE),
                icon: Some(&icon),
            };
            let shortcut = folder.join(file_name(TITLE));
            if default_location {
                // Simulate the default location without touching the user's real data folder.
                let args = launch_arguments(None, INSTANCE, &options);
                let bytes = contents(folder, &std::env::current_exe()?, &data, &args, &options)?;
                std::fs::write(&shortcut, bytes)?;
            } else {
                create_with_options(&shortcut, &data, INSTANCE, options)?;
            }

            let _apartment = Apartment::enter()?;
            let shortcut = wide(shortcut.as_os_str())?;
            let mut arguments = [0; 4096];
            let mut working_directory = [0; 4096];
            let mut icon_path = [0; 4096];
            let mut icon_index = -1;
            let mut description = [0; 260];
            // Load serialized properties from disk without resolving or running the link.
            unsafe {
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                let file: IPersistFile = link.cast()?;
                file.Load(PCWSTR(shortcut.as_ptr()), STGM_READ)?;
                link.GetArguments(&mut arguments)?;
                link.GetWorkingDirectory(&mut working_directory)?;
                link.GetDescription(&mut description)?;
                link.GetIconLocation(&mut icon_path, &mut icon_index)?;
            }

            let command = crate::commandline::parse(decoded_args(&arguments)?)?;
            assert_eq!(command.data_dir, (!default_location).then_some(data.canonicalize()?));
            let launch = command.launch.context("Missing instance launch options")?;
            assert_eq!(launch.instance_id, INSTANCE);
            assert_eq!(launch.target, Some(target));
            assert_eq!(launch.profile.as_deref(), Some(PROFILE));
            assert_eq!(
                null_terminated_path(&working_directory).canonicalize()?,
                data.canonicalize()?
            );
            assert_eq!(
                null_terminated_path(&icon_path).canonicalize()?,
                icon.canonicalize()?
            );
            assert_eq!(null_terminated_path(&description).as_os_str(), TITLE);
            assert_eq!(icon_index, 0);
            Ok(())
        }

        #[test]
        fn native_link_passes_exact_world_profile_and_icon_to_windows() -> Result<()> {
            create_and_read_fixture(tempfile::tempdir()?.path(), false)?;
            create_and_read_fixture(tempfile::tempdir()?.path(), true)
        }

        #[test]
        #[ignore = "retains control files in an explicitly named new fixture directory"]
        fn retain_native_shortcut_fixture() -> Result<()> {
            let folder = std::env::var_os("PRISM_SHORTCUT_FIXTURE_DIRECTORY")
                .map(PathBuf::from)
                .context("Set PRISM_SHORTCUT_FIXTURE_DIRECTORY to a new absolute directory")?;
            ensure!(folder.is_absolute(), "Use an absolute fixture directory");
            std::fs::create_dir(&folder).context("Create new shortcut fixture directory")?;
            create_and_read_fixture(&folder, false)
        }
    }
}

#[cfg(target_os = "macos")]
fn shell_script(executable: &Path, args: &[&OsStr]) -> Result<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;

    let mut result = b"#!/bin/sh\nexec ".to_vec();
    result.extend(shlex::bytes::try_join(
        std::iter::once(executable.as_os_str())
            .chain(args.iter().copied())
            .map(OsStr::as_bytes),
    )?);
    result.push(b'\n');
    Ok(result)
}

#[cfg(any(target_os = "macos", test))]
fn write_app_bundle(path: &Path, parent: &Path, id: &str, name: &str, icon: Option<&Path>, script: &[u8]) -> Result<()> {
    use std::fs;
    use sha2::{Digest, Sha256};

    ensure!(fs::symlink_metadata(path).is_err(), "The shortcut already exists");
    let staging = tempfile::tempdir_in(parent)?;
    let bundle = staging.path().join("Instance.app");
    let contents = bundle.join("Contents");
    let runner = contents.join("MacOS/LaunchInstance");
    fs::create_dir_all(runner.parent().expect("bundle executable has a parent"))?;
    fs::write(&runner, script)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&runner, fs::Permissions::from_mode(0o755))?;
    }
    let name = name.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let bundle_id = format!("org.prismlauncher.rust.shortcut.{:x}", Sha256::digest(id.as_bytes()));
    let icon_key = if let Some(icon) = icon {
        let resources = contents.join("Resources");
        fs::create_dir(&resources)?;
        fs::write(resources.join("Instance.icns"), app_bundle_icon(icon)?)?;
        "<key>CFBundleIconFile</key><string>Instance.icns</string>\n"
    } else {
        ""
    };
    fs::write(contents.join("Info.plist"), format!(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<plist version=\"1.0\"><dict>\n",
        "<key>CFBundleExecutable</key><string>LaunchInstance</string>\n",
        "<key>CFBundleIdentifier</key><string>{bundle_id}</string>\n",
        "<key>CFBundleName</key><string>{name}</string>\n",
        "<key>CFBundlePackageType</key><string>APPL</string>\n",
        "<key>CFBundleVersion</key><string>1</string>\n",
        "{icon_key}</dict></plist>\n",
    ), bundle_id=bundle_id, name=name, icon_key=icon_key))?;
    ensure!(fs::symlink_metadata(path).is_err(), "The shortcut already exists");
    fs::rename(bundle, path).with_context(|| format!("Save shortcut {}", path.display()))?;
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn app_bundle_icon(path: &Path) -> Result<Vec<u8>> {
    use image::{DynamicImage, ImageFormat, RgbaImage, imageops};
    use std::io::Cursor;

    let icon = image::open(path)?.thumbnail(256, 256).to_rgba8();
    let mut canvas = RgbaImage::new(256, 256);
    imageops::overlay(&mut canvas, &icon, ((256 - icon.width()) / 2).into(), ((256 - icon.height()) / 2).into());
    let mut png = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(canvas).write_to(&mut png, ImageFormat::Png)?;
    let png = png.into_inner();
    let mut data = b"icns".to_vec();
    data.extend_from_slice(&(png.len() as u32 + 16).to_be_bytes());
    data.extend_from_slice(b"ic08");
    data.extend_from_slice(&(png.len() as u32 + 8).to_be_bytes());
    data.extend_from_slice(&png);
    Ok(data)
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn desktop_install_file(
    executable: &Path, args: &[&OsStr], options: &ShortcutOptions<'_>,
    appimage: Option<&OsStr>, flatpak: Option<&OsStr>,
) -> Result<String> {
    if let Some(id) = flatpak.filter(|id| !id.is_empty()) {
        ensure!(!id.to_string_lossy().starts_with('-'), "Invalid Flatpak application ID");
        let mut command = vec![OsStr::new("run"), id];
        command.extend_from_slice(args);
        return desktop_file(Path::new("flatpak"), &command, options);
    }
    let executable = if let Some(image) = appimage.filter(|path| !path.is_empty()) {
        let image = Path::new(image);
        ensure!(image.is_absolute(), "The AppImage shortcut target must be an absolute path");
        image
    } else {
        ensure!(!executable.to_string_lossy().starts_with("/tmp/.mount_"), "The running AppImage has no permanent path");
        executable
    };
    desktop_file(executable, args, options)
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn desktop_file(
    executable: &Path,
    args: &[&OsStr],
    options: &ShortcutOptions<'_>,
) -> Result<String> {
    let executable = executable
        .to_str()
        .context("The application path must be valid UTF-8 for a desktop shortcut")?;
    ensure!(
        !executable.contains('='),
        "The application path cannot contain '=' in a desktop shortcut"
    );
    let mut command = vec![desktop_arg(executable)];
    for arg in args {
        command.push(desktop_arg(
            arg.to_str()
                .context("Shortcut arguments must be valid UTF-8")?,
        ));
    }
    let name = desktop_value(options.name);
    let command = command.join(" ");
    let mut file =
        format!("[Desktop Entry]\nType=Application\nName={name}\nExec={command}\nTerminal=false\n");
    if let Some(icon) = options.icon {
        let icon = icon
            .to_str()
            .context("The shortcut icon path must be valid UTF-8")?;
        file.push_str(&format!("Icon={}\n", desktop_value(icon)));
    }
    Ok(file)
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn desktop_arg(value: &str) -> String {
    let mut quoted = String::from("\"");
    for ch in value.chars() {
        if matches!(ch, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        if ch == '%' {
            quoted.push('%');
        }
        quoted.push(ch);
    }
    quoted.push('"');
    desktop_value(&quoted)
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn desktop_value(value: &str) -> String {
    let mut result = String::new();
    for ch in value.chars() {
        match ch {
            '\\' => result.push_str("\\\\"),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            ch => result.push(ch),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finder_bundle_contains_the_launcher_script_plist_and_embedded_icon() -> Result<()> {
        let root = tempfile::tempdir()?;
        let icon = root.path().join("source.png");
        image::RgbaImage::from_pixel(32, 16, image::Rgba([50, 120, 200, 255])).save(&icon)?;
        let bundle = root.path().join("World & realm.app");
        let script = b"#!/bin/sh\nexec '/Applications/Prism Rust' '--launch' 'fixture'\n";
        write_app_bundle(&bundle, root.path(), "fixture", "World & <realm>", Some(&icon), script)?;
        let plist = std::fs::read_to_string(bundle.join("Contents/Info.plist"))?;
        assert!(plist.contains("<string>World &amp; &lt;realm&gt;</string>"));
        assert!(plist.contains("<string>LaunchInstance</string>"));
        assert!(plist.contains("<string>Instance.icns</string>"));
        assert_eq!(std::fs::read(bundle.join("Contents/MacOS/LaunchInstance"))?, script);
        let icon = std::fs::read(bundle.join("Contents/Resources/Instance.icns"))?;
        assert_eq!(&icon[..4], b"icns");
        assert_eq!(&icon[8..12], b"ic08");
        assert_eq!(u32::from_be_bytes(icon[4..8].try_into()?) as usize, icon.len());
        let raster = image::load_from_memory(&icon[16..])?.into_rgba8();
        assert_eq!(raster.dimensions(), (256, 256));
        assert_eq!(raster.get_pixel(128, 128), &image::Rgba([50, 120, 200, 255]));
        assert!(write_app_bundle(&bundle, root.path(), "fixture", "Existing", None, script).is_err());
        Ok(())
    }

    #[test]
    fn desktop_entry_uses_the_permanent_appimage_or_flatpak_invocation() -> Result<()> {
        let options = ShortcutOptions { name: "Fixture", target: None, profile: None, icon: None };
        let executable = Path::new("/tmp/.mount_prism/usr/bin/prism");
        let args = [OsStr::new("--launch"), OsStr::new("Instance With Spaces")];
        let flatpak = desktop_install_file(executable, &args, &options, None, Some(OsStr::new("org.example.Prism")))?;
        assert!(flatpak.contains("Exec=\"flatpak\" \"run\" \"org.example.Prism\" \"--launch\" \"Instance With Spaces\""));
        if cfg!(unix) {
            let appimage = desktop_install_file(executable, &args, &options, Some(OsStr::new("/opt/My Prism.AppImage")), None)?;
            assert!(appimage.contains("Exec=\"/opt/My Prism.AppImage\" \"--launch\""));
        } else {
            let appimage = desktop_install_file(executable, &args, &options, Some(OsStr::new("C:\\Apps\\My Prism.AppImage")), None)?;
            assert!(appimage.contains("My Prism.AppImage\" \"--launch\""));
        }
        assert!(desktop_install_file(executable, &args, &options, None, None).is_err());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn writes_native_windows_link_without_clobbering() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join(file_name("Cozy World"));
        let write = |name| {
            create_with_options(
                &path,
                folder.path(),
                name,
                ShortcutOptions {
                    name,
                    target: None,
                    profile: None,
                    icon: None,
                },
            )
        };
        write("Cozy World")?;
        let bytes = std::fs::read(&path)?;
        assert_eq!(
            &bytes[..20],
            &[
                76, 0, 0, 0, 1, 20, 2, 0, 0, 0, 0, 0, 192, 0, 0, 0, 0, 0, 0, 70
            ]
        );
        assert!(write("Another World").is_err());
        assert_eq!(std::fs::read(path)?, bytes);
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn quotes_windows_arguments_for_the_os_argv_parser() -> Result<()> {
        use windows::{
            Win32::{Foundation::LocalFree, UI::Shell::CommandLineToArgvW},
            core::PCWSTR,
        };
        let args = [
            "launcher",
            "World \"Summer\" %&",
            r"C:\Trailing\",
            "München",
            "",
        ];
        let command = windows_link::command_line(&args.map(OsStr::new))?;
        let mut count = 0;
        // Read Windows' argv allocation before releasing its buffer.
        let decoded = unsafe { CommandLineToArgvW(PCWSTR(command.as_ptr()), &mut count) };
        ensure!(!decoded.is_null(), "Read Windows argument vector");
        let actual = unsafe { std::slice::from_raw_parts(decoded, count as usize) }
            .iter()
            .map(|arg| unsafe { String::from_utf16_lossy(arg.as_wide()) })
            .collect::<Vec<_>>();
        unsafe { LocalFree(windows::Win32::Foundation::HLOCAL(decoded.cast())) };
        assert_eq!(actual, args);
        Ok(())
    }

    #[test]
    fn file_names_sanitize_separators_and_windows_device_names() {
        assert_eq!(
            file_name("My/World ..."),
            format!("My_World.{}", extension())
        );
        assert_eq!(file_name("CON.txt"), format!("_CON.txt.{}", extension()));
        assert_eq!(file_name("nul .txt"), format!("_nul .txt.{}", extension()));
        assert_eq!(file_name("CONOUT$"), format!("_CONOUT$.{}", extension()));
        assert_eq!(file_name("CLOCK$"), format!("_CLOCK$.{}", extension()));
        assert_eq!(
            file_name("clock$.txt"),
            format!("_clock$.txt.{}", extension())
        );
    }

    #[test]
    fn builds_exact_target_and_profile_arguments() {
        let target = LaunchTarget::World("Cozy World".into());
        let options = ShortcutOptions {
            name: "A name",
            target: Some(&target),
            profile: Some("User"),
            icon: None,
        };
        assert_eq!(
            launch_arguments(None, "My Instance", &options),
            ["--launch", "My Instance", "--world", "Cozy World", "--profile", "User"].map(OsStr::new)
        );
        let args = launch_arguments(Some(Path::new("./install")), "My Instance", &options);
        assert_eq!(
            args,
            [
                "--data-dir",
                "./install",
                "--launch",
                "My Instance",
                "--world",
                "Cozy World",
                "--profile",
                "User"
            ]
            .map(OsStr::new)
        );
    }

    #[test]
    fn escapes_exec_metacharacters_and_desktop_entry_line_breaks() {
        let name = "say \"hi\" \\ $HOME %F\nworld";
        let options = ShortcutOptions {
            name,
            target: None,
            profile: None,
            icon: None,
        };
        let args = launch_arguments(Some(Path::new("/tmp/data")), name, &options);
        let contents = desktop_file(Path::new("/opt/Prism Rust"), &args, &options).unwrap();
        assert!(contents.contains(r#"Name=say "hi" \\ $HOME %F\nworld"#));
        assert!(contents.contains(r#"Exec="/opt/Prism Rust" "--data-dir" "/tmp/data" "--launch" "say \\"hi\\" \\\\ \\$HOME %%F\nworld""#));
        assert_eq!(contents.lines().count(), 5);
    }
}
