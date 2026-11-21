use std::collections::HashMap;
use std::time::Instant;

use super::modpack_browser::{Request, SEARCH_DELAY, spawn_request, toggle_filter};
use super::{Arc, Context, Event, Result, Ui, egui, mpsc, pressed_enter};
use crate::curseforge::{
    self, CurseForgeClient, FlameCategory, FlameFilters, FlameSearchItem, FlameSearchPage,
    FlameSort, FlameVersion,
};

#[allow(clippy::large_enum_variant)]
pub(super) enum FlameBrowserEvent {
    Search(u64, Result<FlameSearchPage>),
    Versions(u64, Result<Vec<FlameVersion>>),
    Details(u64, Result<FlameSearchItem>),
    Categories(u64, Result<Vec<FlameCategory>>),
    Icon(String, u64, Result<image::RgbaImage>),
}

struct Selection {
    index: usize,
    details: Request<FlameSearchItem>,
    versions: Request<Vec<FlameVersion>>,
    version: usize,
}

pub(super) struct FlameBrowser {
    client: Arc<CurseForgeClient>,
    query: Option<String>,
    deadline: Option<Instant>,
    sort: FlameSort,
    filters_open: bool,
    filters: FlameFilters,
    minecraft_filter: String,
    categories: Request<Vec<FlameCategory>>,
    packs: Vec<FlameSearchItem>,
    search: Request<()>,
    offset: usize,
    next_offset: Option<usize>,
    selection: Option<Selection>,
    icons: HashMap<String, Request<egui::TextureHandle>>,
}

impl FlameBrowser {
    pub(super) fn new(client: CurseForgeClient) -> Self {
        Self {
            client: Arc::new(client),
            query: None,
            deadline: None,
            sort: FlameSort::Featured,
            filters_open: false,
            filters: FlameFilters::default(),
            minecraft_filter: String::new(),
            categories: Request::Idle,
            packs: Vec::new(),
            search: Request::Idle,
            offset: 0,
            next_offset: None,
            selection: None,
            icons: HashMap::new(),
        }
    }

    pub(super) fn selected_pack(&self) -> Option<(&FlameSearchItem, &FlameVersion)> {
        let selection = self.selection.as_ref()?;
        let pack = selection
            .details
            .ready()
            .unwrap_or(&self.packs[selection.index]);
        let version = selection.versions.ready()?.get(selection.version)?;
        version.archive.download_url.as_ref()?;
        Some((pack, version))
    }

    pub(super) fn receive(
        &mut self,
        event: FlameBrowserEvent,
        ctx: &Context,
        tx: &mpsc::Sender<Event>,
    ) {
        match event {
            FlameBrowserEvent::Search(id, result) if matches!(self.search, Request::Loading(current) if current == id) =>
            {
                let result = result.map(|page| {
                    for pack in page.packs {
                        if !self.packs.iter().any(|previous| previous.id == pack.id) {
                            self.packs.push(pack);
                        }
                    }
                    self.next_offset = page.next_offset.filter(|_| self.packs.len() < page.total);
                    if page.direct_match && self.packs.len() == 1 {
                        self.select(ctx, tx, 0);
                    }
                });
                self.search.receive(id, result);
            }
            FlameBrowserEvent::Search(..) => {}
            FlameBrowserEvent::Versions(id, result) => {
                if let Some(selection) = &mut self.selection {
                    selection.versions.receive(
                        id,
                        result.map(|mut versions| {
                            versions.retain(|version| version.archive.download_url.is_some());
                            versions
                        }),
                    );
                }
            }
            FlameBrowserEvent::Details(id, result) => {
                if let Some(selection) = &mut self.selection {
                    selection.details.receive(id, result);
                }
            }
            FlameBrowserEvent::Categories(id, result) => self.categories.receive(id, result),
            FlameBrowserEvent::Icon(url, id, result) => {
                if let Some(request) = self.icons.get_mut(&url) {
                    request.receive(
                        id,
                        result.map(|rgba| {
                            let size = [rgba.width() as usize, rgba.height() as usize];
                            let pixels =
                                egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                            ctx.load_texture(url, pixels, egui::TextureOptions::LINEAR)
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
        height: f32,
    ) {
        let ctx = ui.ctx().clone();
        let mut submit = false;
        ui.horizontal(|ui| {
            if ui.button("Filter options").clicked() {
                self.filters_open = !self.filters_open;
            }
            let search = ui.add(
                egui::TextEdit::singleline(query)
                    .hint_text("Search and filter...")
                    .desired_width(ui.available_width()),
            );
            submit = pressed_enter(ui, &search);
        });
        let previous_sort = self.sort;
        let previous_filters = self.filters.clone();
        let query_changed = self.query.as_deref() != Some(query);
        let height = (height - 70.0).max(146.0);
        let mut picked = None;
        let mut paged = false;
        let mut icons = Vec::new();
        ui.columns(if self.filters_open { 3 } else { 2 }, |columns| {
            let panels = if self.filters_open {
                self.filter_panel(&mut columns[0], height);
                &mut columns[1..]
            } else {
                columns
            };
            let (projects, details) = panels.split_at_mut(1);
            egui::ScrollArea::vertical()
                .id_salt("flame_projects")
                .max_height(height)
                .min_scrolled_height(height)
                .auto_shrink([false; 2])
                .show(&mut projects[0], |ui| {
                    if !query_changed {
                        self.project_rows(ui, &mut picked, &mut icons);
                    }
                    match &self.search {
                        Request::Loading(_) => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Searching CurseForge…");
                            });
                        }
                        Request::Failed(error) => {
                            ui.label(error);
                            paged = ui.button("Retry").clicked();
                        }
                        Request::Ready(()) if self.packs.is_empty() => {
                            ui.label("No modpacks found.");
                        }
                        Request::Ready(()) if self.next_offset.is_some() => {
                            paged = ui.button("Load more").clicked();
                        }
                        _ => {}
                    }
                });
            egui::ScrollArea::vertical()
                .id_salt("flame_details")
                .max_height(height)
                .min_scrolled_height(height)
                .auto_shrink([false; 2])
                .show(&mut details[0], |ui| {
                    if !query_changed {
                        self.show_details(ui);
                    }
                });
        });
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("flame_sort")
                .selected_text(self.sort.label())
                .width(150.0)
                .show_ui(ui, |ui| {
                    for sort in FlameSort::ALL {
                        ui.selectable_value(&mut self.sort, sort, sort.label());
                    }
                });
            ui.label("Version selected:");
            self.version_picker(ui, ctx.clone(), tx);
        });
        if ui.is_sizing_pass() {
            return;
        }

        let active_icons = self
            .icons
            .values()
            .filter(|state| matches!(state, Request::Loading(_)))
            .count();
        for url in icons.into_iter().take(4_usize.saturating_sub(active_icons)) {
            self.icons.entry(url.clone()).or_insert_with(|| {
                spawn_request(&ctx, tx, move |id| {
                    let icon = curseforge::pack_icon(&url)
                        .map(|rgba| image::imageops::thumbnail(&rgba, 96, 96));
                    Event::FlameBrowser(FlameBrowserEvent::Icon(url, id, icon))
                })
            });
        }
        if self.filters_open && matches!(self.categories, Request::Idle) {
            let client = self.client.clone();
            self.categories = spawn_request(&ctx, tx, move |id| {
                Event::FlameBrowser(FlameBrowserEvent::Categories(id, client.pack_categories()))
            });
        }
        let settings_changed = previous_sort != self.sort || previous_filters != self.filters;
        if query_changed || settings_changed {
            let immediate = self.query.is_none() || settings_changed;
            self.query = Some(query.clone());
            self.packs.clear();
            self.selection = None;
            self.search = Request::Idle;
            self.next_offset = None;
            let now = Instant::now();
            self.deadline = Some(if immediate { now } else { now + SEARCH_DELAY });
        }
        if submit
            || self
                .deadline
                .is_some_and(|deadline| deadline <= Instant::now())
        {
            self.start_search(&ctx, tx, 0);
        } else if let Some(deadline) = self.deadline {
            ctx.request_repaint_after(deadline.saturating_duration_since(Instant::now()));
        } else if paged {
            self.start_search(&ctx, tx, self.next_offset.unwrap_or(self.offset));
        } else if let Some(index) = picked {
            self.select(&ctx, tx, index);
        }
    }

    fn start_search(&mut self, ctx: &Context, tx: &mpsc::Sender<Event>, offset: usize) {
        if offset == 0 {
            self.packs.clear();
            self.selection = None;
            self.next_offset = None;
        }
        self.deadline = None;
        self.offset = offset;
        let query = self.query.clone().unwrap_or_default();
        let sort = self.sort;
        let filters = self.filters.clone();
        let client = self.client.clone();
        self.search = spawn_request(ctx, tx, move |id| {
            Event::FlameBrowser(FlameBrowserEvent::Search(
                id,
                client.search_packs(&query, sort, &filters, offset),
            ))
        });
    }

    fn select(&mut self, ctx: &Context, tx: &mpsc::Sender<Event>, index: usize) {
        let project = self.packs[index].id;
        let client = self.client.clone();
        let details = spawn_request(ctx, tx, move |id| {
            Event::FlameBrowser(FlameBrowserEvent::Details(id, client.pack_details(project)))
        });
        let versions = self.request_versions(ctx, tx, project);
        self.selection = Some(Selection {
            index,
            details,
            versions,
            version: 0,
        });
    }

    fn request_versions(
        &self,
        ctx: &Context,
        tx: &mpsc::Sender<Event>,
        project: u32,
    ) -> Request<Vec<FlameVersion>> {
        let client = self.client.clone();
        let filters = self.filters.clone();
        spawn_request(ctx, tx, move |id| {
            Event::FlameBrowser(FlameBrowserEvent::Versions(
                id,
                client.pack_versions(project, &filters),
            ))
        })
    }

    fn project_rows(
        &self,
        ui: &mut Ui,
        picked: &mut Option<usize>,
        visible_icons: &mut Vec<String>,
    ) {
        for (index, pack) in self.packs.iter().enumerate() {
            let selected = self
                .selection
                .as_ref()
                .is_some_and(|selection| selection.index == index);
            let url = pack.logo.as_ref().and_then(|logo| logo.download_url());
            let icon = url
                .and_then(|url| self.icons.get(url))
                .and_then(Request::ready);
            let label = format!("{}\n{}", pack.name, pack.summary);
            let button = egui::Button::opt_image_and_text(
                icon.map(|icon| egui::Image::new((icon.id(), egui::vec2(48.0, 48.0)))),
                Some(label.into()),
            );
            let row = ui
                .push_id(pack.id, |ui| {
                    ui.add_sized(
                        [ui.available_width(), 58.0],
                        button.selected(selected).truncate(),
                    )
                })
                .inner;
            if row.clicked() && !selected {
                *picked = Some(index);
            }
            if ui.is_rect_visible(row.rect)
                && let Some(url) = url.filter(|url| !self.icons.contains_key(*url))
            {
                visible_icons.push(url.to_owned());
            }
            row.on_hover_text(&pack.summary);
        }
    }

    fn show_details(&self, ui: &mut Ui) {
        let Some(selection) = &self.selection else {
            return;
        };
        let pack = selection
            .details
            .ready()
            .unwrap_or(&self.packs[selection.index]);
        if let Some(url) = safe_link(pack.links.website_url.as_deref()) {
            ui.hyperlink_to(&pack.name, url);
        } else {
            ui.strong(&pack.name);
        }
        if !pack.authors.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label("by");
                for author in &pack.authors {
                    if let Some(url) = safe_link(author.url.as_deref()) {
                        ui.hyperlink_to(&author.name, url);
                    } else {
                        ui.label(&author.name);
                    }
                }
            });
        }
        ui.separator();
        ui.label(&pack.summary);
        if let Some(description) = &pack.description {
            let description = super::managed_pack::plain_html(description);
            if !description.trim().is_empty() {
                ui.label(description);
            }
        }
        for (label, url) in [
            ("Issues", &pack.links.issues_url),
            ("Wiki", &pack.links.wiki_url),
            ("Source code", &pack.links.source_url),
        ] {
            if let Some(url) = safe_link(url.as_deref()) {
                ui.hyperlink_to(label, url);
            }
        }
    }

    fn version_picker(&mut self, ui: &mut Ui, ctx: Context, tx: &mpsc::Sender<Event>) {
        let Some(selection) = &mut self.selection else {
            return;
        };
        match &selection.versions {
            Request::Ready(versions) if versions.is_empty() => {
                ui.label("No version is available!");
            }
            Request::Ready(versions) => {
                egui::ComboBox::from_id_salt("flame_versions")
                    .selected_text(versions[selection.version].display_name())
                    .width(ui.available_width())
                    .truncate()
                    .show_ui(ui, |ui| {
                        for (index, version) in versions.iter().enumerate() {
                            ui.selectable_value(
                                &mut selection.version,
                                index,
                                version.display_name(),
                            );
                        }
                    });
            }
            Request::Loading(_) => {
                ui.spinner().on_hover_text("Loading versions…");
            }
            Request::Failed(error) => {
                if ui.button("Retry versions").on_hover_text(error).clicked() {
                    let index = selection.index;
                    let request = self.request_versions(&ctx, tx, self.packs[index].id);
                    if let Some(selection) = &mut self.selection {
                        selection.versions = request;
                        selection.version = 0;
                    }
                }
            }
            Request::Idle => {}
        }
    }

    fn filter_panel(&mut self, ui: &mut Ui, height: f32) {
        egui::ScrollArea::vertical()
            .id_salt("flame_filters")
            .max_height(height)
            .min_scrolled_height(height)
            .show(ui, |ui| {
                ui.label("Minecraft version");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.minecraft_filter)
                            .hint_text("Any version"),
                    )
                    .lost_focus()
                {
                    let version = self.minecraft_filter.trim();
                    self.filters.minecraft_version =
                        (!version.is_empty()).then(|| version.to_owned());
                }
                ui.separator();
                ui.label("Mod loaders");
                for (label, key) in [
                    ("Fabric", "fabric"),
                    ("Forge", "forge"),
                    ("NeoForge", "neoforge"),
                    ("Quilt", "quilt"),
                ] {
                    toggle_filter(ui, &mut self.filters.loaders, label, key);
                }
                ui.separator();
                ui.label("Release type");
                for (label, key) in [("Release", "release"), ("Beta", "beta"), ("Alpha", "alpha")] {
                    toggle_filter(ui, &mut self.filters.release_types, label, key);
                }
                ui.separator();
                ui.label("Categories");
                match &self.categories {
                    Request::Ready(categories) => {
                        for category in categories {
                            let mut enabled = self.filters.categories.contains(&category.id);
                            if ui.checkbox(&mut enabled, &category.name).changed() {
                                if enabled {
                                    self.filters.categories.push(category.id);
                                } else {
                                    self.filters.categories.retain(|id| *id != category.id);
                                }
                            }
                        }
                    }
                    Request::Failed(error) => {
                        if ui.button("Retry categories").on_hover_text(error).clicked() {
                            self.categories = Request::Idle;
                        }
                    }
                    _ => {
                        ui.spinner();
                    }
                }
            });
    }
}

fn safe_link(url: Option<&str>) -> Option<&str> {
    url.filter(|url| url.starts_with("https://") || url.starts_with("http://"))
}
