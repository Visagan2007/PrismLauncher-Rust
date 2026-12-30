//! Native external world-folder drops. The receiving file manager performs
//! the copy or move, using the same URI list on both Linux display protocols.
mod wayland;
mod x11;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use eframe::{egui, native_window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

#[derive(Default)]
pub(crate) struct FileDrag {
    wayland: Option<wayland::Source>,
    initialized: bool,
}

impl FileDrag {
    pub(crate) fn update(&mut self, ctx: &egui::Context) {
        if !self.initialized && let Some(window) = native_window::current(ctx) {
            self.initialized = true;
            if matches!(window.window_handle().map(|h| h.as_raw()), Ok(RawWindowHandle::Wayland(_))) {
                match wayland::Source::new(window) {
                    Ok(source) => self.wayland = Some(source),
                    Err(error) => log::warn!(target: "launcher::drag", "Wayland drag unavailable: {error:#}"),
                }
            }
        }
        if let Some(source) = &mut self.wayland {
            match source.dispatch() {
                Ok(true) => ctx.request_repaint_after(Duration::from_millis(16)),
                Ok(false) => (),
                Err(error) => {
                    log::warn!(target: "launcher::drag", "Wayland drag failed: {error:#}");
                    self.wayland = None;
                }
            }
        }
    }

    pub(crate) fn start(&mut self, ctx: &egui::Context, paths: &[PathBuf]) -> Result<()> {
        let window = native_window::current(ctx).context("Find the active world editor")?;
        let uris = folder_uris(paths)?;
        match window.window_handle()?.as_raw() {
            RawWindowHandle::Wayland(_) => {
                self.wayland.as_mut().context("Wayland drag is unavailable")?.start(&window, uris)?;
            }
            RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_) => x11::start(&window, uris)?,
            _ => anyhow::bail!("Unsupported desktop for dragging worlds"),
        }
        native_window::finish_pointer_drag(ctx);
        Ok(())
    }
}

fn folder_uris(paths: &[PathBuf]) -> Result<String> {
    ensure!(!paths.is_empty(), "Select a world folder to drag");
    let mut uris = String::new();
    for path in paths {
        ensure!(path.is_dir(), "World folder is unavailable: {}", path.display());
        let url = reqwest::Url::from_file_path(std::path::absolute(path)?)
            .map_err(|_| anyhow::anyhow!("Invalid world folder URL"))?;
        uris.push_str(url.as_str());
        uris.push_str("\r\n");
    }
    Ok(uris)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_drag_escapes_each_folder_as_a_uri() -> Result<()> {
        let root = tempfile::tempdir()?;
        let paths = ["My World", "世界#1"].map(|name| root.path().join(name));
        for path in &paths { std::fs::create_dir(path)?; }
        let urls = folder_uris(&paths)?;
        assert!(urls.contains("My%20World\r\n"));
        assert!(urls.ends_with("%E4%B8%96%E7%95%8C%231\r\n"));
        assert_eq!(urls.lines().count(), 2);
        assert!(folder_uris(&[root.path().join("absent")]).is_err());
        Ok(())
    }
}
