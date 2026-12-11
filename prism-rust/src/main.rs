#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

pub mod build_config;
pub mod forge;
pub mod instances;
pub mod java;
pub mod minecraft;
pub mod platform;
pub mod services;
pub mod skins;
pub mod system;
mod ui;
pub mod worlds;

// Short crate-local paths for commonly used modules.
pub use java::{java_detector, java_version};
pub use java::managed_java;
pub use platform::{atlauncher, curseforge, ftb, ftb_legacy, mod_meta, modrinth, technic};
pub use services::{meta, news};
pub use system::{archive_input, auth, commandline, local_peer, shortcut};
#[cfg(target_os = "macos")]
pub use system::macos_menu;

use std::{
    io::{self, Write},
    path::Path,
    sync::{Arc, atomic::{AtomicI32, Ordering}},
};

use anyhow::{Context as _, Result};
use archive_input::ArchiveInput;
use commandline::{CommandLine, StartupAction};
use eframe::egui;
use instances::{Store, default_root};
use resvg::{tiny_skia, usvg};
use sha1::{Digest, Sha1};

use build_config::{APP_DISPLAY_NAME as APP_TITLE, APP_VERSION};

fn main() -> Result<()> {
    let argv: Vec<_> = std::env::args_os().skip(1).collect();
    if let Some(result) = minecraft::run_internal_host(&argv) {
        return result;
    }
    attach_parent_console();

    let mut command = commandline::parse(argv.iter().cloned())?;
    match command.action {
        StartupAction::Help => {
            return print_stdout(|out| writeln!(out, "{}", help_text()));
        }
        StartupAction::ListVersions => {
            // Fetch first so stdout isn't locked while waiting on the network.
            let versions = minecraft::versions()?;
            return print_stdout(|out| {
                for version in versions {
                    writeln!(out, "{}\t{}", version.id, version.kind)?;
                }
                Ok(())
            });
        }
        StartupAction::Version => {
            return print_stdout(|out| {
                writeln!(out, "{APP_TITLE} {APP_VERSION}")?;
                if let Some(commit) = option_env!("PRISM_BUILD_COMMIT") {
                    writeln!(out, "{commit}")?;
                }
                Ok(())
            });
        }
        StartupAction::Run => {}
    }

    let imports = startup_imports(&mut command, &std::env::current_dir()?)?;
    let root = command.data_dir.take().unwrap_or_else(default_root);
    let peer = match local_peer::start(&root, argv)
        .map_err(|error| show_startup_error(&root, error))?
    {
        local_peer::StartPeer::Primary(peer) => peer,
        local_peer::StartPeer::Forwarded(0) => return Ok(()),
        local_peer::StartPeer::Forwarded(status) => std::process::exit(status),
    };
    if let Err(error) = system::launcher_log::init(&root) {
        eprintln!("Could not initialize launcher logs: {error:#}");
    }
    log::info!(target: "launcher::startup", "{APP_TITLE} {APP_VERSION}");
    log::info!(target: "launcher::startup", "Build commit: {}", option_env!("PRISM_BUILD_COMMIT").unwrap_or("unknown"));
    log::info!(target: "launcher::startup", "Platform: {} {}", std::env::consts::OS, std::env::consts::ARCH);
    log::info!(target: "launcher::startup", "Data directory: {}", root.display());
    if let Ok(exe) = std::env::current_exe() {
        log::info!(target: "launcher::startup", "Executable: {}", exe.display());
    }
    #[cfg(target_os = "macos")]
    let folder_access = ui::folder_access::FolderAccess::restore(&root);
    #[cfg(target_os = "macos")]
    let mac_open = system::macos_open::MacOpenEvents::register()
        .map_err(|error| show_startup_error(&root, error))?;
    let store = Store::new(root.clone()).map_err(|error| show_startup_error(&root, error))?;
    let mut viewport = ui::restore_main_window(&root);
    if !startup_shows_main_window(&command, &imports) {
        // eframe routes events for immediate viewports through the root. On Windows an
        // invisible root does not receive the redraw needed to process their close events.
        viewport = egui::ViewportBuilder::default()
            .with_title("")
            .with_inner_size([1.0, 1.0])
            .with_min_inner_size([1.0, 1.0])
            .with_transparent(true)
            .with_decorations(false)
            .with_active(false)
            .with_taskbar(false)
            .with_mouse_passthrough(true);
    }
    // A cosmetic failure (bad icon asset) must not stop the launcher from starting.
    match app_icon() {
        Ok(icon) => viewport = viewport.with_icon(icon),
        Err(error) => {
            log::warn!(target: "launcher::startup", "Could not render the application icon");
            eprintln!("Could not render the app icon: {error:#}");
        }
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    let exit_status = Arc::new(AtomicI32::new(0));
    let standalone_status = Arc::clone(&exit_status);
    let result = eframe::run_native(
        APP_TITLE,
        options,
        Box::new(move |cc| {
            let announce_startup = command.alive;
            let check_instance_path = startup_shows_main_window(&command, &imports);
            let mut launcher = ui::Launcher::new(cc, store);
            #[cfg(target_os = "macos")]
            {
                launcher.folder_access = folder_access;
                launcher.attach_mac_open_events(mac_open, &cc.egui_ctx);
            }
            launcher.attach_local_peer(peer, &cc.egui_ctx);
            apply_initial_startup(&mut launcher, &cc.egui_ctx, command, imports, standalone_status);
            if check_instance_path {
                launcher.queue_startup_instance_path_check();
            }
            if announce_startup && let Err(error) = write_live_marker(&root) {
                log::warn!(target: "launcher::startup", "Could not publish live.check");
                eprintln!("Could not write live.check: {error:#}");
            }
            Ok(Box::new(launcher))
        }),
    )
    .map_err(|error| anyhow::anyhow!("{error}"));
    match &result {
        Ok(()) => log::info!(target: "launcher::startup", "Launcher exited"),
        Err(_) => log::error!(target: "launcher::startup", "Launcher window failed"),
    }
    let status = exit_status.load(Ordering::Relaxed);
    if result.is_ok() && status != 0 {
        std::process::exit(status);
    }
    result
}

fn show_startup_error(root: &Path, error: anyhow::Error) -> anyhow::Error {
    log::error!(target: "launcher::startup", "Could not open the launcher data folder");
    let message = format!(
        "The launcher could not open its data folder. Check that the folder is accessible and writable, or choose a different folder with --dir.\n\n{}\n\n{error:#}",
        root.display(),
    );
    rfd::MessageDialog::new()
        .set_title(APP_TITLE)
        .set_level(rfd::MessageLevel::Error)
        .set_description(&message)
        .show();
    error
}

/// Release builds on Windows use the GUI subsystem, which starts with no console, so
/// `--help`, `--version`, `--list-versions` and error messages would print nowhere.
/// Attach to the parent terminal (if any) so they show up. When started from Explorer
/// there is no parent console and the call fails harmlessly.
fn attach_parent_console() {
    #[cfg(all(windows, not(debug_assertions)))]
    {
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn AttachConsole(process_id: u32) -> i32;
        }

        // SAFETY: AttachConsole takes a plain integer and has no memory-safety
        // preconditions; its failure result is intentionally ignored.
        unsafe {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// Runs `emit` against buffered, locked stdout (one write instead of one per line).
/// A closed pipe, e.g. `launcher --list-versions | head`, is not an error; `println!`
/// would have panicked in that case.
fn print_stdout(emit: impl FnOnce(&mut dyn Write) -> io::Result<()>) -> Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    match emit(&mut out).and_then(|()| out.flush()) {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result.map_err(Into::into),
    }
}

/// Option lines are written out verbatim (no `\` line continuations), because a
/// continuation also strips the leading spaces that indent the long-only options.
fn help_text() -> String {
    format!(
        "\
{APP_TITLE} {APP_VERSION}

Usage: {bin} [OPTIONS] [PATH_OR_URL]...

-d, --dir DIRECTORY          Use this launcher data directory
-l, --launch INSTANCE_ID     Launch an instance
-s, --server ADDRESS         Join a server after launch
-w, --world WORLD            Open a world where Minecraft supports Quick Play
-a, --profile PLAYER         Select a saved account by player name
-o, --offline PLAYER         Request an offline launch
    --show-window            Show the main launcher window
    --show INSTANCE_ID       Open the instance editor
    --alive                  Write live.check after startup
-I, --import PATH_OR_URL     Import an archive (repeatable)
    --list-versions          List Minecraft versions
-v, --version                Display launcher version
-h, --help                   Display help",
        bin = env!("CARGO_BIN_NAME"),
    )
}

fn startup_imports(command: &mut CommandLine, working_dir: &Path) -> Result<Vec<ArchiveInput>> {
    std::mem::take(&mut command.imports)
        .into_iter()
        .map(|input| ArchiveInput::parse_from(input, working_dir))
        .collect()
}

fn startup_shows_main_window(command: &CommandLine, imports: &[ArchiveInput]) -> bool {
    command.show_window
        || (command.launch.is_none() && (command.show_instance.is_none() || !imports.is_empty()))
}

fn apply_initial_startup(
    launcher: &mut ui::Launcher,
    ctx: &egui::Context,
    command: CommandLine,
    imports: Vec<ArchiveInput>,
    standalone_status: Arc<AtomicI32>,
) {
    let show_main_window = startup_shows_main_window(&command, &imports);
    launcher.init_updater(show_main_window);
    if show_main_window {
        launcher.init_setup_wizard_for_startup(ctx);
    } else {
        launcher.begin_standalone_startup(ctx, command.launch.is_some(), standalone_status);
    }
    apply_startup(launcher, ctx, command, imports);
}

fn apply_startup(
    launcher: &mut ui::Launcher,
    ctx: &egui::Context,
    command: CommandLine,
    imports: Vec<ArchiveInput>,
) {
    launcher.queue_imports(imports);
    if let Some(launch) = command.launch {
        launcher.dispatch_startup_launch(ctx, launch, command.show_window);
        if !command.show_window {
            return;
        }
    }
    if let Some(id) = command.show_instance {
        launcher.show_instance_on_startup(ctx, id);
    }
}

fn write_live_marker(root: &Path) -> Result<()> {
    let key = format!("{}-{APP_TITLE} {APP_VERSION}", root.canonicalize()?.display());
    let digest = format!("{:x}", Sha1::digest(key));
    let mut output = tempfile::NamedTempFile::new_in(root)?;
    write!(output, "pl{}", &digest[..12])?;
    output
        .persist(root.join("live.check"))
        .context("Publish the launcher startup marker")?;
    Ok(())
}

fn app_icon() -> Result<egui::IconData> {
    const SIZE: u32 = 256;
    let svg = usvg::Tree::from_data(
        include_bytes!("../assets/app-icon.svg"),
        &usvg::Options::default(),
    )?;
    let mut pixmap = tiny_skia::Pixmap::new(SIZE, SIZE)
        .ok_or_else(|| anyhow::anyhow!("Could not allocate the app icon"))?;

    // Fit the longest side to SIZE and centre the image, so a non-square SVG is
    // neither cropped nor stretched.
    let (width, height) = (svg.size().width(), svg.size().height());
    let scale = SIZE as f32 / width.max(height);
    let offset_x = (SIZE as f32 - width * scale) / 2.0;
    let offset_y = (SIZE as f32 - height * scale) / 2.0;
    resvg::render(
        &svg,
        tiny_skia::Transform::from_row(scale, 0.0, 0.0, scale, offset_x, offset_y),
        &mut pixmap.as_mut(),
    );

    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for pixel in pixmap.pixels() {
        let color = pixel.demultiply();
        rgba.extend_from_slice(&[color.red(), color.green(), color.blue(), color.alpha()]);
    }
    Ok(egui::IconData {
        rgba,
        width: SIZE,
        height: SIZE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn startup_offline_flag_requires_an_owner_and_preserves_the_explicit_player() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().to_owned())?;
        let inst = store.create("Test Instance", "", "1.21.1", "grass")?;
        std::fs::write(
            dir.path().join("prism-rust.json"),
            r#"{"pre_load_cmd":"missing-test-hook"}"#,
        )?;

        let command = || commandline::parse(
            ["--launch", &inst.id, "--offline", "Player"].map(OsString::from),
        );
        let ctx = egui::Context::default();
        let mut launcher = ui::Launcher::new_with_context(&ctx, store);
        apply_startup(&mut launcher, &ctx, command()?, Vec::new());
        assert!(!launcher.test_launch_started());
        assert!(launcher.test_has_dialog_or_error());
        let mut launcher = ui::Launcher::new_with_context(&ctx, Store::new(dir.path().to_owned())?);
        launcher.test_seed_minecraft_owner();
        apply_startup(&mut launcher, &ctx, command()?, Vec::new());

        let started = launcher.test_launch_started();
        let blocked = launcher.test_has_dialog_or_error();
        launcher.test_cancel_and_wait_launch();
        assert!(started, "expected --offline Player to start launch");
        assert!(!blocked, "expected no missing-account dialog or error");

        let no_offline = commandline::parse(["--launch", &inst.id].map(OsString::from))?;
        let mut launcher2 = ui::Launcher::new_with_context(&ctx, Store::new(dir.path().to_owned())?);
        apply_startup(&mut launcher2, &ctx, no_offline, Vec::new());
        assert!(!launcher2.test_launch_started());
        assert!(launcher2.test_has_dialog_or_error());
        Ok(())
    }

    #[test]
    fn help_option_descriptions_are_aligned() {
        const DESCRIPTION_COLUMN: usize = 29;
        let help = help_text();
        let options: Vec<_> = help
            .lines()
            .filter(|line| line.trim_start().starts_with('-'))
            .collect();
        assert!(!options.is_empty());
        for line in options {
            let bytes = line.as_bytes();
            assert_eq!(bytes.get(DESCRIPTION_COLUMN - 1), Some(&b' '), "{line:?}");
            assert!(
                bytes.get(DESCRIPTION_COLUMN).is_some_and(|b| *b != b' '),
                "{line:?}"
            );
        }
    }

    #[test]
    fn app_icon_fills_rgba_buffer() -> Result<()> {
        let icon = app_icon()?;
        assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
        Ok(())
    }
}
