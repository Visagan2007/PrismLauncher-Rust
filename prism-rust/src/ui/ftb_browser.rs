use std::collections::HashMap;

use super::modpack_browser::{Request, spawn_request};
use super::{Arc, AtomicBool, Context, Event, Ordering, Result, Ui, egui, mpsc};
use crate::ftb::{self, FtbPack, FtbRelease, FtbSort};

pub(super) enum FtbBrowserEvent {
    Pack(u64, FtbPack),
    Catalog(u64, Result<()>),
    Icon(u32, u64, Result<image::RgbaImage>),
}

#[derive(Default)]
pub(super) struct FtbBrowser {
    packs: Vec<FtbPack>,
    catalog: Request<()>,
    cancelled: Option<Arc<AtomicBool>>,
    sort: FtbSort,
    selected: Option<(u32, usize)>,
    icons: HashMap<u32, Request<egui::TextureHandle>>,
}

impl Drop for FtbBrowser {
    fn drop(&mut self) {
        self.cancel_catalog();
    }
}

impl FtbBrowser {
    pub(super) fn selection(&self) -> Option<(&FtbPack, &FtbRelease)> {
        let (id, release) = self.selected?;
        let pack = self.packs.iter().find(|pack| pack.id == id)?;
        Some((pack, pack.versions.get(release)?))
    }

    pub(super) fn close_page(&mut self) {
        if matches!(self.catalog, Request::Loading(_)) {
            self.cancel_catalog();
            self.catalog = Request::Idle;
        }
    }

    fn cancel_catalog(&mut self) {
        if let Some(cancelled) = self.cancelled.take() {
            cancelled.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn receive(&mut self, event: FtbBrowserEvent, ctx: &Context) {
        match event {
            FtbBrowserEvent::Pack(id, pack) if matches!(self.catalog, Request::Loading(expected) if expected == id) => {
                if !self.packs.iter().any(|current| current.id == pack.id) {
                    self.packs.push(pack);
                }
            }
            FtbBrowserEvent::Pack(..) => {}
            FtbBrowserEvent::Catalog(id, result) => self.catalog.receive(id, result),
            FtbBrowserEvent::Icon(pack, id, result) => {
                if let Some(request) = self.icons.get_mut(&pack) {
                    request.receive(
                        id,
                        result.map(|rgba| {
                            let rgba = image::imageops::thumbnail(&rgba, 96, 96);
                            let size = [rgba.width() as usize, rgba.height() as usize];
                            let pixels =
                                egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                            ctx.load_texture(
                                format!("ftb-{pack}"),
                                pixels,
                                egui::TextureOptions::LINEAR,
                            )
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
        search: &mut String,
        height: f32,
    ) {
        ui.add(
            egui::TextEdit::singleline(search)
                .hint_text("Search and filter...")
                .desired_width(ui.available_width()),
        );
        let mut refresh = matches!(self.catalog, Request::Idle);
        match &self.catalog {
            Request::Loading(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Loading FTB packs… {}", self.packs.len()));
                });
            }
            Request::Failed(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                refresh = ui.button("Retry").clicked();
            }
            _ => {}
        }

        let visible = ftb::catalog_view(&self.packs, search, self.sort);
        if self
            .selected
            .is_some_and(|(id, _)| !visible.iter().any(|pack| pack.id == id))
        {
            self.selected = None;
        }
        let mut selected = self.selected;
        let mut artwork = Vec::new();
        let list_height = (height - 100.0).max(130.0);
        ui.columns(2, |panels| {
            egui::ScrollArea::vertical()
                .id_salt("ftb_catalog")
                .min_scrolled_height(list_height)
                .max_height(list_height)
                .auto_shrink([false; 2])
                .show(&mut panels[0], |ui| {
                    if visible.is_empty() && matches!(self.catalog, Request::Ready(())) {
                        ui.label("No modpacks found.");
                    }
                    for pack in visible {
                        let icon =
                            self.icons
                                .get(&pack.id)
                                .and_then(Request::ready)
                                .map(|texture| {
                                    egui::Image::new((texture.id(), egui::vec2(48.0, 48.0)))
                                });
                        let title = format!("{}\n{}", pack.name, pack.synopsis);
                        let row = ui
                            .push_id(pack.id, |ui| {
                                ui.add_sized(
                                    [ui.available_width(), 58.0],
                                    egui::Button::opt_image_and_text(icon, Some(title.into()))
                                        .selected(selected.is_some_and(|(id, _)| id == pack.id))
                                        .truncate(),
                                )
                            })
                            .inner;
                        if row.clicked() && !selected.is_some_and(|(id, _)| id == pack.id) {
                            selected = pack
                                .versions
                                .len()
                                .checked_sub(1)
                                .map(|index| (pack.id, index));
                        }
                        if ui.is_rect_visible(row.rect) && !self.icons.contains_key(&pack.id) {
                            artwork.push(pack.clone());
                        }
                    }
                });
            egui::ScrollArea::vertical()
                .id_salt("ftb_description")
                .min_scrolled_height(list_height)
                .max_height(list_height)
                .auto_shrink([false; 2])
                .show(&mut panels[1], |ui| {
                    if let Some((id, _)) = selected
                        && let Some(pack) = self.packs.iter().find(|pack| pack.id == id)
                    {
                        ui.strong(&pack.name);
                        ui.separator();
                        ui.label(&pack.description);
                    }
                });
        });
        self.selected = selected;

        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("ftb_sort")
                .selected_text(self.sort.label())
                .width(150.0)
                .show_ui(ui, |ui| {
                    for sort in FtbSort::ALL {
                        ui.selectable_value(&mut self.sort, sort, sort.label());
                    }
                });
            ui.label("Version selected:");
            if let Some((id, ref mut release)) = self.selected
                && let Some(pack) = self.packs.iter().find(|pack| pack.id == id)
            {
                let label = pack
                    .versions
                    .get(*release)
                    .map(|release| release.name.as_str())
                    .unwrap_or_default();
                egui::ComboBox::from_id_salt("ftb_releases")
                    .selected_text(label)
                    .width(ui.available_width())
                    .truncate()
                    .show_ui(ui, |ui| {
                        for (index, candidate) in pack.versions.iter().enumerate().rev() {
                            ui.selectable_value(release, index, &candidate.name);
                        }
                    });
            }
        });
        if ui.is_sizing_pass() {
            return;
        }
        if refresh {
            self.start(ui.ctx(), tx);
        } else {
            let active = self
                .icons
                .values()
                .filter(|request| matches!(request, Request::Loading(_)))
                .count();
            for pack in artwork.into_iter().take(3_usize.saturating_sub(active)) {
                self.icons.entry(pack.id).or_insert_with(|| {
                    spawn_request(ui.ctx(), tx, move |id| {
                        Event::FtbBrowser(FtbBrowserEvent::Icon(pack.id, id, ftb::pack_icon(&pack)))
                    })
                });
            }
        }
    }

    fn start(&mut self, ctx: &Context, tx: &mpsc::Sender<Event>) {
        self.cancel_catalog();
        self.packs.clear();
        self.icons.clear();
        self.selected = None;
        let cancelled = Arc::new(AtomicBool::new(false));
        self.cancelled = Some(cancelled.clone());
        let partial_tx = tx.clone();
        let partial_ctx = ctx.clone();
        self.catalog = spawn_request(ctx, tx, move |id| {
            let result = ftb::fetch_catalog(&cancelled, |pack| {
                let _ = partial_tx.send(Event::FtbBrowser(FtbBrowserEvent::Pack(id, pack)));
                partial_ctx.request_repaint();
            });
            Event::FtbBrowser(FtbBrowserEvent::Catalog(id, result))
        });
    }
}
