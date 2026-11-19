#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod auth;
pub mod curseforge;
mod instances;
pub mod java_detector;
#[cfg(target_os = "macos")]
mod macos_menu;
pub mod mclogs;
pub mod meta;
mod minecraft;
pub mod mod_meta;
mod modrinth;
pub mod news;
mod shortcut;
mod ui;
pub mod worlds;

use std::path::PathBuf;

use anyhow::{Result, bail};
use eframe::egui;
use instances::{Store, default_root};
use resvg::{tiny_skia, usvg};

const APP_TITLE: &str = "Prism Launcher (Rust)";

fn main() -> Result<()> {
    let mut root = default_root();
    let mut args = std::env::args_os().skip(1);
    let mut launch_id = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--data-dir") => {
                root = PathBuf::from(
                    args.next()
                        .ok_or_else(|| anyhow::anyhow!("Missing path after --data-dir"))?,
                );
            }
            Some("--launch") => {
                let id = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("Missing instance ID after --launch"))?;
                launch_id = Some(
                    id.into_string()
                        .map_err(|_| anyhow::anyhow!("Instance ID is not valid UTF-8"))?,
                );
            }
            Some("--help" | "-h") => {
                println!(
                    "Prism Launcher (Rust) {}\n\nUsage: prism-rust [--data-dir DIRECTORY] [--launch INSTANCE_ID | --list-versions]",
                    env!("CARGO_PKG_VERSION")
                );
                return Ok(());
            }
            Some("--list-versions") => {
                for version in minecraft::versions()? {
                    println!("{}\t{}", version.id, version.kind);
                }
                return Ok(());
            }
            Some("--version" | "-V") => {
                println!("Prism Launcher (Rust) {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            _ => bail!("Unknown argument {:?}", arg),
        }
    }

    let store = Store::new(root)?;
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
            if let Some(id) = launch_id {
                launcher.launch_on_startup(&cc.egui_ctx, id);
            }
            Ok(Box::new(launcher))
        }),
    )
    .map_err(|error| anyhow::anyhow!("{error}"))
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
    let rgba = pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    Ok(egui::IconData {
        rgba,
        width: SIZE,
        height: SIZE,
    })
}
