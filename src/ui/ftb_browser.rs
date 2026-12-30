use crate::ui::localization::tr;
use super::browser_ui::{CachedIcon, IconCache, insert_icon_request};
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
    icons: IconCache<u32, Request<CachedIcon>>,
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

    fn selected_cached_icon(&self) -> Option<&CachedIcon> {
        let (id, _) = self.selected?;
        self.icons.peek(&id).and_then(Request::ready)
    }

    pub(super) fn selected_icon(&self) -> Option<&egui::TextureHandle> {
        self.selected_cached_icon().map(|cached| &cached.texture)
    }

    pub(super) fn selected_icon_image(&self) -> Option<Arc<image::RgbaImage>> {
        self.selected_cached_icon()
            .map(|cached| Arc::clone(&cached.image))
    }

    pub(super) fn loading_status(&self) -> Option<String> {
        matches!(self.catalog, Request::Loading(_))
            .then(|| format!("Loading FTB packs… {}", self.packs.len()))
    }

    #[cfg(test)]
    pub(super) fn seed_loading_for_test(&mut self) {
        self.catalog = Request::Loading(999);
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
                let matches_pending = matches!(
                    self.icons.peek(&pack),
                    Some(Request::Loading(expected)) if *expected == id
                );
                if matches_pending && let Some(request) = self.icons.get_mut(&pack) {
                    request.receive(
                        id,
                        result.map(|rgba| {
                            let rgba = image::imageops::thumbnail(&rgba, 128, 128);
                            CachedIcon::from_rgba(ctx, format!("ftb-{pack}"), rgba)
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
        _height: f32,
    ) {
        ui.add(
            egui::Label::new(tr("Note: Many recent FTB modpacks are also available from CurseForge!"))
                .wrap(),
        );
        ui.add_space(4.0);
        super::browser_ui::search_row(ui, search, "Search and filter...");
        ui.add_space(4.0);

        let mut refresh = matches!(self.catalog, Request::Idle);
        let visible = ftb::catalog_view(&self.packs, search, self.sort);
        if self
            .selected
            .is_some_and(|(id, _)| !visible.iter().any(|pack| pack.id == id))
        {
            self.selected = None;
        }
        let mut selected = self.selected;
        let mut artwork = Vec::new();
        let panes = super::browser_ui::split_pane_layout(ui, false);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            super::browser_ui::single_pane_frame(
                ui,
                "ftb_catalog",
                panes.list_w,
                panes.pane_height,
                egui::Margin::same(2),
                |ui| {
                    match &self.catalog {
                        Request::Failed(error) => {
                            ui.colored_label(ui.visuals().error_fg_color, error);
                            refresh = ui.button(tr("Retry")).clicked();
                        }
                        Request::Ready(()) if visible.is_empty() => {
                            ui.label(tr("No modpacks found."));
                        }
                        _ => {}
                    }
                    super::browser_ui::show_project_rows(ui, visible.len(), |ui, rows| {
                        for row_idx in rows {
                            let pack = visible[row_idx];
                            let icon = self
                                .icons
                                .get(&pack.id)
                                .and_then(Request::ready)
                                .map(|cached| &cached.texture);
                            let is_selected = selected.is_some_and(|(id, _)| id == pack.id);
                            let item = super::ProjectItem::new(
                                &pack.name,
                                &pack.synopsis,
                                icon,
                                egui::vec2(48.0, 48.0),
                                is_selected,
                            )
                            .with_alternate_row(row_idx % 2 == 1)
                            .with_sharp_selection(true);
                            let row = item.show(ui);
                            if row.clicked() && !is_selected {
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
                },
            );
            super::browser_ui::single_pane_frame(
                ui,
                "ftb_description",
                panes.desc_w,
                panes.pane_height,
                egui::Margin::same(6),
                |ui| {
                    if let Some((id, _)) = selected
                        && let Some(pack) = self.packs.iter().find(|pack| pack.id == id)
                    {
                        ui.strong(&pack.name);
                        ui.separator();
                        super::rich_text::render_project_description(ui, &pack.description);
                    }
                },
            );
        });
        self.selected = selected;

        ui.add_space(4.0);
        let bar = super::browser_ui::bottom_bar_layout(ui, true);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.set_height(super::browser_ui::BOTTOM_BAR_HEIGHT);
            egui::ComboBox::from_id_salt("ftb_sort")
                .selected_text(tr(self.sort.label()))
                .width(bar.sort_w)
                .truncate()
                .icon(super::browser_ui::combo_chevron_icon)
                .show_ui(ui, |ui| {
                    for sort in FtbSort::ALL {
                        ui.selectable_value(&mut self.sort, sort, tr(sort.label()));
                    }
                });
            super::browser_ui::right_version_slot(ui, &bar, |ui, combo_w| {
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
                        .width(combo_w)
                        .truncate()
                        .icon(super::browser_ui::combo_chevron_icon)
                        .show_ui(ui, |ui| {
                            for (index, candidate) in pack.versions.iter().enumerate().rev() {
                                ui.selectable_value(release, index, &candidate.name);
                            }
                        });
                } else {
                    super::browser_ui::disabled_version_combo(
                        ui,
                        "ftb_releases_empty",
                        "",
                        combo_w,
                    );
                }
            });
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
                let pack_id = pack.id;
                insert_icon_request(&mut self.icons, pack_id, || {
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
