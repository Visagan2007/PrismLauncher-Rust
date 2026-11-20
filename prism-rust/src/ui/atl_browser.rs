use std::collections::HashMap;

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
    icons: HashMap<u32, Request<egui::TextureHandle>>,
    sort: AtlSort,
    selected_pack: Option<u32>,
    selected_release: usize,
}

impl Default for AtlBrowser {
    fn default() -> Self {
        Self {
            catalog: Request::Idle,
            source: AtlContentSource::from_config().map_err(|error| format!("{error:#}")),
            icons: HashMap::new(),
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
                if let Some(request) = self.icons.get_mut(&pack) {
                    request.receive(
                        id,
                        result.map(|rgba| {
                            let rgba = image::imageops::thumbnail(&rgba, 128, 96);
                            let size = [rgba.width() as usize, rgba.height() as usize];
                            let color =
                                egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                            ctx.load_texture(
                                format!("atlauncher-{pack}"),
                                color,
                                egui::TextureOptions::LINEAR,
                            )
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

    pub(super) fn install_selection(&self) -> Option<(&AtlPack, &AtlRelease, &AtlContentSource)> {
        let (pack, release) = self.selection()?;
        Some((pack, release, self.source.as_ref().ok()?.as_ref()?))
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
        let mut visible = Vec::new();
        match &self.catalog {
            Request::Loading(_) | Request::Idle => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Loading ATLauncher packs…");
                });
            }
            Request::Failed(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                refresh = ui.button("Retry").clicked();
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
                let list_height = (height - 108.0).max(142.0);
                ui.columns(2, |panels| {
                    egui::ScrollArea::vertical()
                        .id_salt("atl_catalog")
                        .min_scrolled_height(list_height)
                        .max_height(list_height)
                        .auto_shrink([false; 2])
                        .show(&mut panels[0], |ui| {
                            if entries.is_empty() {
                                ui.label("No modpacks found.");
                            }
                            for pack in entries {
                                let texture = self.icons.get(&pack.id).and_then(Request::ready);
                                let icon = texture.map(|texture| {
                                    let size = texture.size_vec2();
                                    egui::Image::new((
                                        texture.id(),
                                        size * (48.0 / size.y.max(1.0)).min(96.0 / size.x.max(1.0)),
                                    ))
                                });
                                let text = format!(
                                    "{}\n{}",
                                    pack.name,
                                    description_preview(&pack.description)
                                );
                                let row = ui
                                    .push_id(pack.id, |ui| {
                                        ui.add_sized(
                                            [ui.available_width(), 58.0],
                                            egui::Button::opt_image_and_text(
                                                icon,
                                                Some(text.into()),
                                            )
                                            .selected(self.selected_pack == Some(pack.id))
                                            .truncate(),
                                        )
                                    })
                                    .inner;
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
                    egui::ScrollArea::vertical()
                        .id_salt("atl_description")
                        .min_scrolled_height(list_height)
                        .max_height(list_height)
                        .auto_shrink([false; 2])
                        .show(&mut panels[1], |ui| {
                            if let Some(pack) = catalog
                                .iter()
                                .find(|pack| self.selected_pack == Some(pack.id))
                            {
                                ui.strong(&pack.name);
                                ui.separator();
                                ui.label(plain_html(&pack.description));
                            }
                        });
                });
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("atl_sort")
                        .selected_text(self.sort.label())
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for sort in AtlSort::ALL {
                                ui.selectable_value(&mut self.sort, sort, sort.label());
                            }
                        });
                    ui.label("Version selected:");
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
                            .width(ui.available_width())
                            .truncate()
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
                    }
                });
            }
        }

        if self.selection().is_some() {
            match &self.source {
                Ok(None) => {
                    ui.label("Set PRISM_ATLAUNCHER_CONTENT_URL to a content source you are authorized to use before installing.");
                }
                Err(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                Ok(Some(_)) => {}
            }
        }

        if !ui.is_sizing_pass() {
            if refresh {
                self.selected_pack = None;
                self.catalog = spawn_request(ui.ctx(), tx, |id| {
                    Event::AtlBrowser(AtlBrowserEvent::Catalog(id, atlauncher::fetch_catalog()))
                });
            } else if self.source.as_ref().is_ok_and(Option::is_some) {
                let out = self
                    .icons
                    .values()
                    .filter(|request| matches!(request, Request::Loading(_)))
                    .count();
                for pack in visible.into_iter().take(3_usize.saturating_sub(out)) {
                    self.icons.entry(pack.id).or_insert_with(|| {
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
