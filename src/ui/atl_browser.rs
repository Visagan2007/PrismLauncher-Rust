use crate::ui::localization::tr;
use super::browser_ui::{CachedIcon, IconCache, insert_icon_request};
use super::managed_pack::plain_html;
use super::modpack_browser::{Request, spawn_request};
use super::{Context, Event, Result, Ui, egui, mpsc};
use crate::atlauncher::{self, AtlContentSource, AtlPack, AtlRelease, AtlSort};

pub(super) enum AtlBrowserEvent {
    Catalog(u64, Result<Vec<AtlPack>>),
    Icon(u32, u64, Result<image::RgbaImage>),
}

pub(super) struct AtlBrowser {
    catalog: Request<Vec<AtlPack>>,
    source: Result<Option<AtlContentSource>, String>,
    icons: IconCache<u32, Request<CachedIcon>>,
    sort: AtlSort,
    selected_pack: Option<u32>,
    selected_release: usize,
}

impl Default for AtlBrowser {
    fn default() -> Self {
        Self {
            catalog: Request::Idle,
            source: AtlContentSource::from_config_or_default()
                .map(Some)
                .map_err(|error| format!("{error:#}")),
            icons: IconCache::default(),
            sort: AtlSort::default(),
            selected_pack: None,
            selected_release: 0,
        }
    }
}

impl AtlBrowser {
    pub(super) fn receive(&mut self, event: AtlBrowserEvent, ctx: &Context) {
        match event {
            AtlBrowserEvent::Catalog(id, result) => self.catalog.receive(id, result),
            AtlBrowserEvent::Icon(pack, id, result) => {
                let matches_pending = matches!(
                    self.icons.peek(&pack),
                    Some(Request::Loading(expected)) if *expected == id
                );
                if matches_pending && let Some(request) = self.icons.get_mut(&pack) {
                    request.receive(
                        id,
                        result.map(|rgba| {
                            let rgba = image::imageops::thumbnail(&rgba, 192, 96);
                            CachedIcon::from_rgba(ctx, format!("atlauncher-{pack}"), rgba)
                        }),
                    );
                }
            }
        }
    }

    pub(super) fn selection(&self) -> Option<(&AtlPack, &AtlRelease)> {
        let selected = self.selected_pack?;
        let pack = self
            .catalog
            .ready()?
            .iter()
            .find(|pack| pack.id == selected)?;
        Some((pack, pack.versions.get(self.selected_release)?))
    }

    fn selected_cached_icon(&self) -> Option<&CachedIcon> {
        let selected = self.selected_pack?;
        self.icons.peek(&selected).and_then(Request::ready)
    }

    pub(super) fn selected_icon(&self) -> Option<&egui::TextureHandle> {
        self.selected_cached_icon().map(|cached| &cached.texture)
    }

    pub(super) fn selected_icon_image(&self) -> Option<std::sync::Arc<image::RgbaImage>> {
        self.selected_cached_icon()
            .map(|cached| std::sync::Arc::clone(&cached.image))
    }

    pub(super) fn loading_status(&self) -> Option<&'static str> {
        matches!(self.catalog, Request::Loading(_) | Request::Idle)
            .then_some("Loading ATLauncher packs…")
    }

    #[cfg(test)]
    pub(super) fn seed_loading_for_test(&mut self) {
        self.catalog = Request::Loading(999);
    }

    pub(super) fn install_selection(&self) -> Option<(&AtlPack, &AtlRelease, &AtlContentSource)> {
        let (pack, release) = self.selection()?;
        Some((pack, release, self.source.as_ref().ok()?.as_ref()?))
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        tx: &mpsc::Sender<Event>,
        search: &mut String,
        _height: f32,
    ) {
        super::browser_ui::centered_italic_note(
            ui,
            "Warning: This is still a work in progress. If you run into issues with the imported modpack, it may be a bug.",
        );
        ui.add_space(4.0);
        super::browser_ui::search_row(ui, search, "Search and filter...");
        ui.add_space(4.0);

        let mut refresh = matches!(self.catalog, Request::Idle);
        let mut visible = Vec::new();
        let panes = super::browser_ui::split_pane_layout(ui, false);

        match &self.catalog {
            Request::Loading(_) | Request::Idle => {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    super::browser_ui::single_pane_frame(
                        ui,
                        "atl_catalog",
                        panes.list_w,
                        panes.pane_height,
                        egui::Margin::same(2),
                        |_| {},
                    );
                    super::browser_ui::single_pane_frame(
                        ui,
                        "atl_description",
                        panes.desc_w,
                        panes.pane_height,
                        egui::Margin::same(6),
                        |_| {},
                    );
                });
                ui.add_space(4.0);
                let bar = super::browser_ui::bottom_bar_layout(ui, true);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.set_height(super::browser_ui::BOTTOM_BAR_HEIGHT);
                    egui::ComboBox::from_id_salt("atl_sort")
                        .selected_text(tr(self.sort.label()))
                        .width(bar.sort_w)
                        .truncate()
                        .icon(super::browser_ui::combo_chevron_icon)
                        .show_ui(ui, |ui| {
                            for sort in AtlSort::ALL {
                                ui.selectable_value(&mut self.sort, sort, tr(sort.label()));
                            }
                        });
                    super::browser_ui::right_version_slot(ui, &bar, |ui, combo_w| {
                        super::browser_ui::disabled_version_combo(
                            ui,
                            "atl_releases_empty",
                            "",
                            combo_w,
                        );
                    });
                });
            }
            Request::Failed(error) => {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    super::browser_ui::single_pane_frame(
                        ui,
                        "atl_catalog",
                        panes.list_w,
                        panes.pane_height,
                        egui::Margin::same(2),
                        |ui| {
                            ui.colored_label(ui.visuals().error_fg_color, error);
                            refresh = ui.button(tr("Retry")).clicked();
                        },
                    );
                    super::browser_ui::single_pane_frame(
                        ui,
                        "atl_description",
                        panes.desc_w,
                        panes.pane_height,
                        egui::Margin::same(6),
                        |_| {},
                    );
                });
                ui.add_space(4.0);
                let bar = super::browser_ui::bottom_bar_layout(ui, true);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.set_height(super::browser_ui::BOTTOM_BAR_HEIGHT);
                    egui::ComboBox::from_id_salt("atl_sort")
                        .selected_text(tr(self.sort.label()))
                        .width(bar.sort_w)
                        .truncate()
                        .icon(super::browser_ui::combo_chevron_icon)
                        .show_ui(ui, |ui| {
                            for sort in AtlSort::ALL {
                                ui.selectable_value(&mut self.sort, sort, tr(sort.label()));
                            }
                        });
                    super::browser_ui::right_version_slot(ui, &bar, |ui, combo_w| {
                        super::browser_ui::disabled_version_combo(
                            ui,
                            "atl_releases_empty",
                            "",
                            combo_w,
                        );
                    });
                });
            }
            Request::Ready(catalog) => {
                let entries = atlauncher::catalog_view(catalog, search, self.sort);
                if self
                    .selected_pack
                    .is_some_and(|id| !entries.iter().any(|pack| pack.id == id))
                {
                    self.selected_pack = None;
                    self.selected_release = 0;
                }
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    super::browser_ui::single_pane_frame(
                        ui,
                        "atl_catalog",
                        panes.list_w,
                        panes.pane_height,
                        egui::Margin::same(2),
                        |ui| {
                            if entries.is_empty() {
                                ui.label(tr("No modpacks found."));
                            }
                            super::browser_ui::show_project_rows(ui, entries.len(), |ui, rows| {
                                for row_idx in rows {
                                    let pack = entries[row_idx];
                                    let texture = self
                                        .icons
                                        .get(&pack.id)
                                        .and_then(Request::ready)
                                        .map(|cached| &cached.texture);
                                    let desc = description_preview(&pack.description);
                                    let item = super::ProjectItem::new(
                                        &pack.name,
                                        &desc,
                                        texture,
                                        egui::vec2(96.0, 48.0),
                                        self.selected_pack == Some(pack.id),
                                    )
                                    .with_alternate_row(row_idx % 2 == 1)
                                    .with_sharp_selection(true);
                                    let row = item.show(ui);
                                    if row.clicked() && self.selected_pack != Some(pack.id) {
                                        self.selected_pack = Some(pack.id);
                                        self.selected_release = 0;
                                    }
                                    if ui.is_rect_visible(row.rect)
                                        && !self.icons.contains_key(&pack.id)
                                    {
                                        visible.push(pack.clone());
                                    }
                                }
                            });
                        },
                    );
                    super::browser_ui::single_pane_frame(
                        ui,
                        "atl_description",
                        panes.desc_w,
                        panes.pane_height,
                        egui::Margin::same(6),
                        |ui| {
                            if let Some(pack) = catalog
                                .iter()
                                .find(|pack| self.selected_pack == Some(pack.id))
                            {
                                ui.strong(&pack.name);
                                ui.separator();
                                super::rich_text::render_pack_description(ui, &pack.description);
                            }
                        },
                    );
                });
                ui.add_space(4.0);
                let bar = super::browser_ui::bottom_bar_layout(ui, true);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.set_height(super::browser_ui::BOTTOM_BAR_HEIGHT);
                    egui::ComboBox::from_id_salt("atl_sort")
                        .selected_text(tr(self.sort.label()))
                        .width(bar.sort_w)
                        .truncate()
                        .icon(super::browser_ui::combo_chevron_icon)
                        .show_ui(ui, |ui| {
                            for sort in AtlSort::ALL {
                                ui.selectable_value(&mut self.sort, sort, tr(sort.label()));
                            }
                        });
                    super::browser_ui::right_version_slot(ui, &bar, |ui, combo_w| {
                        if let Some(pack) = catalog
                            .iter()
                            .find(|pack| Some(pack.id) == self.selected_pack)
                        {
                            let current = pack
                                .versions
                                .get(self.selected_release)
                                .map(|release| release.version.as_str())
                                .unwrap_or_default();
                            egui::ComboBox::from_id_salt("atl_releases")
                                .selected_text(current)
                                .width(combo_w)
                                .truncate()
                                .icon(super::browser_ui::combo_chevron_icon)
                                .show_ui(ui, |ui| {
                                    for (index, release) in pack.versions.iter().enumerate() {
                                        ui.selectable_value(
                                            &mut self.selected_release,
                                            index,
                                            &release.version,
                                        )
                                        .on_hover_text(format!("Minecraft {}", release.minecraft));
                                    }
                                });
                        } else {
                            super::browser_ui::disabled_version_combo(
                                ui,
                                "atl_releases_empty",
                                "",
                                combo_w,
                            );
                        }
                    });
                });
            }
        }

        if !ui.is_sizing_pass() {
            if refresh {
                self.selected_pack = None;
                self.icons.clear();
                self.catalog = spawn_request(ui.ctx(), tx, |id| {
                    Event::AtlBrowser(AtlBrowserEvent::Catalog(id, atlauncher::fetch_catalog()))
                });
            } else {
                let out = self
                    .icons
                    .values()
                    .filter(|request| matches!(request, Request::Loading(_)))
                    .count();
                for pack in visible.into_iter().take(3_usize.saturating_sub(out)) {
                    let pack_id = pack.id;
                    insert_icon_request(&mut self.icons, pack_id, || {
                        spawn_request(ui.ctx(), tx, move |id| {
                            let result = atlauncher::pack_icon(&pack);
                            Event::AtlBrowser(AtlBrowserEvent::Icon(pack.id, id, result))
                        })
                    });
                }
            }
        }
    }
}

fn description_preview(input: &str) -> String {
    let line = input.lines().next().unwrap_or_default();
    plain_html(line).chars().take(140).collect()
}
