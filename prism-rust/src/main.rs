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

// Crate-root re-exports for backward compatibility and clean cross-crate access
pub use java::{java_detector, java_version};
#[cfg(any(test, all(target_os = "windows", target_arch = "x86_64")))]
pub use java::managed_java;
pub use platform::{atlauncher, curseforge, ftb, ftb_legacy, mod_meta, modrinth, technic};
pub use services::{mclogs, meta, news};
pub use system::{archive_input, auth, commandline, local_peer, shortcut};
#[cfg(target_os = "macos")]
pub use system::macos_menu;

use std::{io::Write, path::Path};

use anyhow::{Context as _, Result};
use archive_input::ArchiveInput;
use commandline::{CommandLine, StartupAction};
use eframe::egui;
use instances::{Store, default_root};
use resvg::{tiny_skia, usvg};
use sha1::{Digest, Sha1};

use build_config::APP_DISPLAY_NAME as APP_TITLE;

fn main() -> Result<()> {
    let argv: Vec<_> = std::env::args_os().skip(1).collect();
    let mut command = commandline::parse(argv.iter().cloned())?;
    match command.action {
        StartupAction::Help => {
            println!(
                "{APP_TITLE} {}\n\n\
                 Usage: {} [OPTIONS] [PATH_OR_URL]...\n\n\
                 -d, --dir DIRECTORY          Use this launcher data directory\n\
                 -l, --launch INSTANCE_ID     Launch an instance\n\
                 -s, --server ADDRESS         Join a server after launch\n\
                 -w, --world WORLD            Open a world where Minecraft supports Quick Play\n\
                 -a, --profile PLAYER         Select a saved account by player name\n\
                 -o, --offline PLAYER         Request an offline launch\n\
                     --show-window            Show the main launcher window\n\
                     --show INSTANCE_ID       Open the instance editor\n\
                     --alive                  Write live.check after startup\n\
                 -I, --import PATH_OR_URL     Import an archive (repeatable)\n\
                     --list-versions          List Minecraft versions\n\
                 -v, --version                Display launcher version\n\
                 -h, --help                   Display help",
                env!("CARGO_PKG_VERSION"),
                env!("CARGO_BIN_NAME")
            );
            return Ok(());
        }
        StartupAction::ListVersions => {
            for version in minecraft::versions()? {
                println!("{}\t{}", version.id, version.kind);
            }
            return Ok(());
        }
        StartupAction::Version => {
            println!("{APP_TITLE} {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        StartupAction::Run => {}
    }

    let imports = startup_imports(&mut command, &std::env::current_dir()?)?;
    let root = command.data_dir.take().unwrap_or_else(default_root);
    let peer = match local_peer::start(&root, argv)? {
        local_peer::StartPeer::Primary(peer) => peer,
        local_peer::StartPeer::Forwarded(0) => return Ok(()),
        local_peer::StartPeer::Forwarded(status) => std::process::exit(status),
    };
    let store = Store::new(root)?;
    if command.alive
        && let Err(error) = write_live_marker(&store.root)
    {
        eprintln!("Could not write live.check: {error:#}");
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([800.0, 600.0])
            .with_min_inner_size([620.0, 430.0])
            .with_icon(app_icon()?),
        ..Default::default()
    };
    eframe::run_native(
        APP_TITLE,
        options,
        Box::new(move |cc| {
            let mut launcher = ui::Launcher::new(cc, store);
            launcher.attach_local_peer(peer, &cc.egui_ctx);
            apply_initial_startup(&mut launcher, &cc.egui_ctx, command, imports);
            Ok(Box::new(launcher))
        }),
    )
    .map_err(|error| anyhow::anyhow!("{error}"))
}

fn startup_imports(command: &mut CommandLine, working_dir: &Path) -> Result<Vec<ArchiveInput>> {
    std::mem::take(&mut command.imports)
        .into_iter()
        .map(|input| ArchiveInput::parse_from(input, working_dir))
        .collect()
}

fn apply_initial_startup(
    launcher: &mut ui::Launcher,
    ctx: &egui::Context,
    command: CommandLine,
    imports: Vec<ArchiveInput>,
) {
    launcher.init_updater(command.launch.is_none() || command.show_window);
    if command.launch.is_none() || command.show_window {
        launcher.init_setup_wizard_for_startup(ctx);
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
    let key = format!(
        "{}-{APP_TITLE} {}",
        root.canonicalize()?.display(),
        env!("CARGO_PKG_VERSION")
    );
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
    let scale = SIZE as f32 / svg.size().width();
    resvg::render(
        &svg,
        tiny_skia::Transform::from_scale(scale, scale),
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
    fn startup_offline_flag_propagates_without_saved_accounts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().to_owned())?;
        let inst = store.create("Test Instance", "", "1.21.1", "grass")?;
        std::fs::write(
            dir.path().join("prism-rust.json"),
            r#"{"pre_load_cmd":"missing-test-hook"}"#,
        )?;

        let command = commandline::parse(
            ["--launch", &inst.id, "--offline", "Player"].map(OsString::from),
        )?;
        let ctx = egui::Context::default();
        let mut launcher = ui::Launcher::new_with_context(&ctx, store);
        apply_startup(&mut launcher, &ctx, command, Vec::new());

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
}
