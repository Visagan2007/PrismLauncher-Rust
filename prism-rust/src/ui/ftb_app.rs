use std::collections::HashMap;

use super::modpack_browser::{Request, spawn_request};
use super::{Context, Event, PathBuf, Result, Ui, egui, mpsc};
use crate::instances::{FtbAppPack, FtbAppScan, scan_ftb_app};

pub(super) enum FtbAppEvent {
    Scanned(u64, Result<FtbAppScan>),
    Artwork(PathBuf, u64, Result<Option<image::RgbaImage>>),
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Sort {
    #[default]
    GameVersion,
    Name,
}

impl Sort {
    fn label(self) -> &'static str {
        match self {
            Self::GameVersion => "Sort by Game Version",
            Self::Name => "Sort by Name",
        }
    }
}

#[derive(Default)]
pub(super) struct FtbAppBrowser {
    packs: Request<FtbAppScan>,
    sort: Sort,
    selected: Option<PathBuf>,
    icons: HashMap<PathBuf, Request<Option<egui::TextureHandle>>>,
}

impl FtbAppBrowser {
    pub(super) fn selection(&self) -> Option<&FtbAppPack> {
        self.packs
            .ready()?
            .packs
            .iter()
            .find(|pack| Some(&pack.path) == self.selected.as_ref())
    }

    pub(super) fn receive(&mut self, event: FtbAppEvent, ctx: &Context) {
        match event {
            FtbAppEvent::Scanned(id, result) => self.packs.receive(id, result),
            FtbAppEvent::Artwork(path, id, result) => {
                if let Some(request) = self.icons.get_mut(&path) {
                    request.receive(
                        id,
                        result.map(|image| {
                            image.map(|rgba| {
                                let size = [rgba.width() as usize, rgba.height() as usize];
                                let pixels =
                                    egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                                ctx.load_texture(
                                    path.to_string_lossy(),
                                    pixels,
                                    egui::TextureOptions::LINEAR,
                                )
                            })
                        }),
                    );
                }
            }
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        tx: &mpsc::Sender<Event>,
        query: &mut String,
        configured: &mut Option<PathBuf>,
        height: f32,
    ) -> bool {
        let mut rescan = matches!(self.packs, Request::Idle);
        let mut changed = false;
        ui.horizontal(|ui| {
            if ui.button("Browse…").clicked() {
                let folder = configured.as_deref().or_else(|| {
                    self.packs
                        .ready()
                        .and_then(|scan| scan.default_root.as_deref())
                });
                let dialog = rfd::FileDialog::new().set_title("Select FTB App instances directory");
                let dialog = match folder {
                    Some(folder) => dialog.set_directory(folder),
                    None => dialog,
                };
                if let Some(path) = dialog.pick_folder() {
                    *configured = Some(path);
                    changed = true;
                    rescan = true;
                }
            }
            if ui.button("Refresh").clicked() {
                rescan = true;
            }
            if let Some(folder) = configured.as_deref().or_else(|| {
                self.packs
                    .ready()
                    .and_then(|scan| scan.default_root.as_deref())
            }) {
                ui.add(egui::Label::new(folder.display().to_string()).truncate())
                    .on_hover_text(folder.display().to_string());
            }
        });

        ui.add(
            egui::TextEdit::singleline(query)
                .hint_text("Search and filter...")
                .desired_width(ui.available_width()),
        );
        let pattern = query.trim().to_lowercase();
        let mut visible = Vec::new();
        match &self.packs {
            Request::Idle | Request::Loading(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Finding FTB App instances…");
                });
            }
            Request::Failed(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            Request::Ready(scan) => {
                if scan.packs.is_empty() {
                    ui.label("No FTB App instances found.");
                }
                if scan.unreadable > 0 {
                    ui.label(format!(
                        "{} folders could not be read as FTB App instances.",
                        scan.unreadable
                    ));
                }
                let mut packs = scan
                    .packs
                    .iter()
                    .filter(|pack| pack.name.to_lowercase().contains(&pattern))
                    .collect::<Vec<_>>();
                packs.sort_by(|left, right| {
                    match self.sort {
                        Sort::GameVersion => natural_compare(&right.minecraft, &left.minecraft),
                        Sort::Name => natural_compare(&left.name, &right.name),
                    }
                    .then_with(|| left.path.cmp(&right.path))
                });
                if self
                    .selected
                    .as_ref()
                    .is_some_and(|path| !packs.iter().any(|pack| &pack.path == path))
                {
                    self.selected = None;
                }
                egui::ScrollArea::vertical()
                    .id_salt("ftb_app_list")
                    .max_height((height - 110.0).max(100.0))
                    .auto_shrink([false; 2])
                    .show(ui, |ui| {
                        for pack in packs {
                            let icon = self
                                .icons
                                .get(&pack.path)
                                .and_then(Request::ready)
                                .and_then(Option::as_ref)
                                .map(|texture| {
                                    egui::Image::new((texture.id(), egui::vec2(42.0, 42.0)))
                                });
                            let text = format!(
                                "{}\nMinecraft {} · {}",
                                pack.name, pack.minecraft, pack.version
                            );
                            let row = ui
                                .push_id(&pack.path, |ui| {
                                    ui.add_sized(
                                        [ui.available_width(), 58.0],
                                        egui::Button::opt_image_and_text(icon, Some(text.into()))
                                            .selected(self.selected.as_deref() == Some(&pack.path))
                                            .truncate(),
                                    )
                                })
                                .inner;
                            if row.clicked() {
                                self.selected = Some(pack.path.clone());
                            }
                            if ui.is_rect_visible(row.rect) && !self.icons.contains_key(&pack.path)
                            {
                                visible.push(pack.clone());
                            }
                        }
                    });
            }
        }
        egui::ComboBox::from_id_salt("ftb_app_sort")
            .selected_text(self.sort.label())
            .show_ui(ui, |ui| {
                for sort in [Sort::GameVersion, Sort::Name] {
                    ui.selectable_value(&mut self.sort, sort, sort.label());
                }
            });

        if !ui.is_sizing_pass() {
            if rescan {
                self.selected = None;
                self.icons.clear();
                let preferred = configured.clone();
                self.packs = spawn_request(ui.ctx(), tx, move |id| {
                    Event::FtbApp(FtbAppEvent::Scanned(id, scan_ftb_app(preferred)))
                });
            } else {
                self.load_visible_artwork(ui.ctx(), tx, visible);
            }
        }
        changed
    }

    fn load_visible_artwork(
        &mut self,
        ctx: &Context,
        tx: &mpsc::Sender<Event>,
        visible: Vec<FtbAppPack>,
    ) {
        let in_flight = self
            .icons
            .values()
            .filter(|request| matches!(request, Request::Loading(_)))
            .count();
        for pack in visible.into_iter().take(3_usize.saturating_sub(in_flight)) {
            self.icons.entry(pack.path.clone()).or_insert_with(|| {
                spawn_request(ctx, tx, move |id| {
                    let artwork = pack
                        .artwork()
                        .map(|image| image.map(|rgba| image::imageops::thumbnail(&rgba, 84, 84)));
                    Event::FtbApp(FtbAppEvent::Artwork(pack.path, id, artwork))
                })
            });
        }
    }
}

fn natural_compare(left: &str, right: &str) -> std::cmp::Ordering {
    let mut left = left
        .as_bytes()
        .chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit());
    let mut right = right
        .as_bytes()
        .chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit());
    loop {
        match (left.next(), right.next()) {
            (Some(a), Some(b)) => {
                let order = if a[0].is_ascii_digit() && b[0].is_ascii_digit() {
                    let a = normalized_number(a);
                    let b = normalized_number(b);
                    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
                } else {
                    a.cmp(b)
                };
                if !order.is_eq() {
                    return order;
                }
            }
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (None, None) => return std::cmp::Ordering::Equal,
        }
    }
}

fn normalized_number(input: &[u8]) -> &[u8] {
    let first_nonzero = input
        .iter()
        .position(|digit| *digit != b'0')
        .unwrap_or(input.len());
    &input[first_nonzero..]
}
