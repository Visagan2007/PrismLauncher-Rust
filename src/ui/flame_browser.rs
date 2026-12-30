use crate::ui::localization::tr;
use std::time::Instant;

use super::browser_ui::{CachedIcon, IconCache, end_of_results_visible, insert_icon_request};
use super::modpack_browser::{Request, SEARCH_DELAY, spawn_request, toggle_filter};
use super::{Arc, Context, Event, Result, Ui, egui, mpsc, pressed_enter};
use crate::curseforge::{
    self, CurseForgeClient, FlameCategory, FlameFilters, FlameSearchItem, FlameSearchPage,
    FlameSort, FlameVersion,
};

pub(super) enum FlameBrowserEvent {
    Search(u64, Result<FlameSearchPage>),
    Versions(u64, Result<Vec<FlameVersion>>),
    Details(u64, Result<Box<FlameSearchItem>>),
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
    icons: IconCache<String, Request<CachedIcon>>,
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
            icons: IconCache::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn seed_test_state(
        &mut self,
        query: &str,
        packs: Vec<FlameSearchItem>,
        selected_version_name: Option<&str>,
    ) {
        let versions = selected_version_name
            .map(|name| {
                let first_id = packs.first().map_or(1, |pack| pack.id);
                vec![FlameVersion {
                    id: 1,
                    name: name.to_owned(),
                    date_published: "2026-01-01T00:00:00Z".into(),
                    game_versions: vec!["1.21.1".into()],
                    loaders: vec!["neoforge".into()],
                    release_type: 1,
                    dependencies: Vec::new(),
                    archive: crate::curseforge::FlameResolvedFile {
                        project_id: first_id,
                        project_class_id: Some(crate::curseforge::MODPACK_CLASS_ID),
                        file_id: 1,
                        file_name: "pack.zip".into(),
                        target_folder: "mods".into(),
                        size: 100,
                        sha1: None,
                        md5: None,
                        download_url: Some("https://edge.forgecdn.net/files/1/pack.zip".into()),
                        browser_download_url: None,
                    },
                }]
            })
            .map_or(Request::Idle, Request::Ready);
        self.query = Some(query.to_owned());
        self.search = Request::Ready(());
        self.packs = packs;
        self.next_offset = None;
        self.selection = (!self.packs.is_empty()).then_some(Selection {
            index: 0,
            details: Request::Idle,
            versions,
            version: 0,
        });
    }

    #[cfg(test)]
    pub(super) fn seed_categories_for_test(&mut self, categories: Vec<FlameCategory>) {
        self.categories = Request::Ready(categories);
    }

    pub(super) fn loading_status(&self) -> Option<&'static str> {
        match self.search {
            Request::Loading(_) if self.offset == 0 => Some("Searching CurseForge…"),
            Request::Loading(_) => Some("Loading more modpacks…"),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn seed_next_page_for_test(&mut self, offset: usize) {
        self.next_offset = Some(offset);
    }

    #[cfg(test)]
    pub(super) fn seed_loading_for_test(&mut self) {
        self.query = Some(String::new());
        self.deadline = None;
        self.search = Request::Loading(999);
    }

    #[cfg(test)]
    pub(super) fn active_filters(&self) -> &FlameFilters {
        &self.filters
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

    fn selected_cached_icon(&self) -> Option<&CachedIcon> {
        let selection = self.selection.as_ref()?;
        let fallback = &self.packs[selection.index];
        let url = selection
            .details
            .ready()
            .and_then(|pack| pack.logo.as_ref())
            .and_then(|logo| logo.download_url())
            .or_else(|| fallback.logo.as_ref().and_then(|logo| logo.download_url()))?;
        self.icons.peek(url).and_then(Request::ready)
    }

    pub(super) fn selected_icon(&self) -> Option<&egui::TextureHandle> {
        self.selected_cached_icon().map(|cached| &cached.texture)
    }

    pub(super) fn selected_icon_image(&self) -> Option<std::sync::Arc<image::RgbaImage>> {
        self.selected_cached_icon()
            .map(|cached| std::sync::Arc::clone(&cached.image))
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
                    let previous_count = self.packs.len();
                    for pack in page.packs {
                        if !self.packs.iter().any(|previous| previous.id == pack.id) {
                            self.packs.push(pack);
                        }
                    }
                    self.next_offset = page.next_offset.filter(|&offset| {
                        offset > self.offset
                            && self.packs.len() < page.total
                            && self.packs.len() > previous_count
                    });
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
                    selection.details.receive(id, result.map(|item| *item));
                }
            }
            FlameBrowserEvent::Categories(id, result) => self.categories.receive(id, result),
            FlameBrowserEvent::Icon(url, id, result) => {
                let matches_pending = matches!(
                    self.icons.peek(&url),
                    Some(Request::Loading(expected)) if *expected == id
                );
                if matches_pending && let Some(request) = self.icons.get_mut(&url) {
                    request.receive(id, result.map(|rgba| CachedIcon::from_rgba(ctx, url, rgba)));
                }
            }
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        tx: &mpsc::Sender<Event>,
        query: &mut String,
        _height: f32,
    ) {
        let ctx = ui.ctx().clone();
        super::browser_ui::centered_italic_note(
            ui,
            "Note: CurseForge allows creators to block access to third-party tools like Prism Launcher. As such, you may need to manually download some mods to be able to install a modpack.",
        );
        ui.add_space(4.0);
        let previous_sort = self.sort;
        let previous_filters = self.filters.clone();
        let (toggled, search) = super::browser_ui::filter_search_row(
            ui,
            query,
            &mut self.filters_open,
            "Search and filter...",
        );
        if toggled && !self.filters_open {
            self.sync_minecraft_filter();
        }
        let submit = pressed_enter(ui, &search);
        ui.add_space(4.0);
        let panes = super::browser_ui::split_pane_layout(ui, self.filters_open);
        let mut picked = None;
        let mut paged = false;
        let mut icons = Vec::new();
        let query_changed = self.query.as_deref() != Some(query);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if self.filters_open {
                super::browser_ui::single_pane_frame(
                    ui,
                    "flame_filters",
                    panes.filter_w,
                    panes.pane_height,
                    egui::Margin::same(6),
                    |ui| self.filter_panel(ui, panes.pane_height),
                );
            }
            super::browser_ui::single_pane_frame(
                ui,
                "flame_projects",
                panes.list_w,
                panes.pane_height,
                egui::Margin::same(2),
                |ui| {
                    if !query_changed {
                        super::browser_ui::show_project_rows(ui, self.packs.len(), |ui, rows| {
                            self.project_rows(ui, rows, &mut picked, &mut icons);
                        });
                    }
                    match &self.search {
                        Request::Failed(error) => {
                            ui.label(error);
                            paged = ui.button(tr("Retry")).clicked();
                        }
                        Request::Ready(()) if self.packs.is_empty() => {
                            ui.label(tr("No modpacks found."));
                        }
                        Request::Ready(()) if !query_changed && self.next_offset.is_some() => {
                            paged = end_of_results_visible(ui);
                        }
                        _ => {}
                    }
                },
            );
            super::browser_ui::single_pane_frame(
                ui,
                "flame_details",
                panes.desc_w,
                panes.pane_height,
                egui::Margin::same(6),
                |ui| {
                    if !query_changed {
                        self.show_details(ui);
                    }
                },
            );
        });
        ui.add_space(4.0);
        let bar = super::browser_ui::bottom_bar_layout(ui, true);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.set_height(super::browser_ui::BOTTOM_BAR_HEIGHT);
            egui::ComboBox::from_id_salt("flame_sort")
                .selected_text(tr(self.sort.label()))
                .width(bar.sort_w)
                .truncate()
                .icon(super::browser_ui::combo_chevron_icon)
                .show_ui(ui, |ui| {
                    for sort in FlameSort::ALL {
                        ui.selectable_value(&mut self.sort, sort, tr(sort.label()));
                    }
                });
            super::browser_ui::right_version_slot(ui, &bar, |ui, combo_w| {
                self.version_picker(ui, ctx.clone(), tx, combo_w);
            });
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
            let key = url.clone();
            insert_icon_request(&mut self.icons, key, || {
                spawn_request(&ctx, tx, move |id| {
                    let icon = curseforge::pack_icon(&url).map(|rgba| {
                        if rgba.width() > 128 || rgba.height() > 128 {
                            image::imageops::thumbnail(&rgba, 128, 128)
                        } else {
                            rgba
                        }
                    });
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
        } else {
            if paged {
                self.start_search(&ctx, tx, self.next_offset.unwrap_or(self.offset));
            }
            if let Some(index) = picked {
                self.select(&ctx, tx, index);
            }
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
            Event::FlameBrowser(FlameBrowserEvent::Details(
                id,
                client.pack_details(project).map(Box::new),
            ))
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
        &mut self,
        ui: &mut Ui,
        rows: std::ops::Range<usize>,
        picked: &mut Option<usize>,
        visible_icons: &mut Vec<String>,
    ) {
        for index in rows {
            let pack = &self.packs[index];
            let selected = self
                .selection
                .as_ref()
                .is_some_and(|selection| selection.index == index);
            let url = pack.logo.as_ref().and_then(|logo| logo.download_url());
            let icon = url
                .and_then(|url| self.icons.peek(url))
                .and_then(Request::ready)
                .map(|cached| &cached.texture);
            let item = super::ProjectItem::new(
                &pack.name,
                &pack.summary,
                icon,
                egui::vec2(48.0, 48.0),
                selected,
            )
            .with_alternate_row(index % 2 == 1)
            .with_sharp_selection(true);
            let row = ui.push_id(pack.id, |ui| item.show(ui)).inner;
            if row.clicked() && !selected {
                *picked = Some(index);
            }
            if ui.is_rect_visible(row.rect)
                && let Some(url) = url
            {
                if !self.icons.contains_key(url) {
                    visible_icons.push(url.to_owned());
                } else {
                    let _ = self.icons.get(url);
                }
            }
        }
    }

    fn show_details(&self, ui: &mut Ui) {
        let Some(selection) = &self.selection else {
            return;
        };
        if let Request::Failed(error) = &selection.details {
            ui.colored_label(
                ui.visuals().error_fg_color,
                format!("Failed to load full pack details: {error}"),
            );
            ui.separator();
        }
        let Some(pack) = selection
            .details
            .ready()
            .or_else(|| self.packs.get(selection.index))
        else {
            return;
        };
        if let Some(url) = super::browser_ui::safe_http_url(pack.links.website_url.as_deref()) {
            ui.hyperlink_to(&pack.name, url);
        } else {
            ui.strong(&pack.name);
        }
        if !pack.authors.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(tr("by"));
                for (index, author) in pack.authors.iter().enumerate() {
                    let display = if index + 1 < pack.authors.len() {
                        format!("{},", author.name)
                    } else {
                        author.name.clone()
                    };
                    if let Some(url) = super::browser_ui::safe_http_url(author.url.as_deref()) {
                        ui.hyperlink_to(display, url);
                    } else {
                        ui.label(display);
                    }
                }
            });
        }
        let links: Vec<_> = [
            ("Issues", &pack.links.issues_url),
            ("Wiki", &pack.links.wiki_url),
            ("Source code", &pack.links.source_url),
        ]
        .into_iter()
        .filter_map(|(label, url)| {
            super::browser_ui::safe_http_url(url.as_deref()).map(|u| (label, u))
        })
        .collect();
        if !links.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr("External links:"));
                for (label, url) in links {
                    ui.hyperlink_to(label, url);
                }
            });
        }
        ui.separator();
        if let Some(description) = &pack.description {
            if !description.trim().is_empty() {
                super::rich_text::render_project_description(ui, description);
            } else {
                super::rich_text::render_project_description(ui, &pack.summary);
            }
        } else {
            super::rich_text::render_project_description(ui, &pack.summary);
        }
    }

    fn version_picker(&mut self, ui: &mut Ui, ctx: Context, tx: &mpsc::Sender<Event>, combo_w: f32) {
        let Some(selection) = &mut self.selection else {
            super::browser_ui::disabled_version_combo(ui, "flame_versions_empty", "", combo_w);
            return;
        };
        match &selection.versions {
            Request::Ready(versions) if versions.is_empty() => {
                super::browser_ui::disabled_version_combo(
                    ui,
                    "flame_versions_none",
                    "No version is available!",
                    combo_w,
                );
            }
            Request::Ready(versions) => {
                let selected_label = versions
                    .get(selection.version)
                    .map(FlameVersion::display_name)
                    .unwrap_or_default();
                egui::ComboBox::from_id_salt("flame_versions")
                    .selected_text(selected_label)
                    .width(combo_w)
                    .truncate()
                    .icon(super::browser_ui::combo_chevron_icon)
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
                super::browser_ui::disabled_version_combo(
                    ui,
                    "flame_versions_loading",
                    "Loading versions…",
                    combo_w,
                );
            }
            Request::Failed(error) => {
                if ui.button(tr("Retry versions")).on_hover_text(error).clicked()
                    && let Some(pack) = self.packs.get(selection.index)
                {
                    let project = pack.id;
                    let request = self.request_versions(&ctx, tx, project);
                    if let Some(selection) = &mut self.selection {
                        selection.versions = request;
                        selection.version = 0;
                    }
                }
            }
            Request::Idle => {
                super::browser_ui::disabled_version_combo(ui, "flame_versions_idle", "", combo_w);
            }
        }
    }

    fn sync_minecraft_filter(&mut self) {
        let version = self.minecraft_filter.trim();
        self.filters.minecraft_version = (!version.is_empty()).then(|| version.to_owned());
    }

    fn filter_panel(&mut self, ui: &mut Ui, _height: f32) {
        ui.label(tr("Minecraft version"));
        let mc_edit = ui.add(
            egui::TextEdit::singleline(&mut self.minecraft_filter)
                .hint_text(tr("Any version"))
                .desired_width(ui.available_width()),
        );
        if mc_edit.lost_focus() || pressed_enter(ui, &mc_edit) {
            self.sync_minecraft_filter();
        }
        ui.separator();
        ui.label(tr("Mod loaders"));
        for (label, key) in [
            ("Fabric", "fabric"),
            ("Forge", "forge"),
            ("NeoForge", "neoforge"),
            ("Quilt", "quilt"),
        ] {
            toggle_filter(ui, &mut self.filters.loaders, label, key);
        }
        ui.separator();
        ui.label(tr("Release type"));
        for (label, key) in [("Release", "release"), ("Beta", "beta"), ("Alpha", "alpha")] {
            toggle_filter(ui, &mut self.filters.release_types, label, key);
        }
        ui.separator();
        ui.label(tr("Categories"));
        match &self.categories {
            Request::Ready(categories) => {
                let at_limit = self.filters.categories.len() >= 10;
                for category in categories {
                    let mut enabled = self.filters.categories.contains(&category.id);
                    let resp = ui.add_enabled(
                        enabled || !at_limit,
                        egui::Checkbox::new(&mut enabled, &category.name),
                    );
                    if !enabled && at_limit {
                        resp.on_disabled_hover_text(
                            tr("CurseForge supports up to 10 categories per search"),
                        );
                        continue;
                    }
                    if resp.changed() {
                        if enabled {
                            self.filters.categories.push(category.id);
                        } else {
                            self.filters.categories.retain(|id| *id != category.id);
                        }
                    }
                }
            }
            Request::Failed(error) => {
                if ui.button(tr("Retry categories")).on_hover_text(error).clicked() {
                    self.categories = Request::Idle;
                }
            }
            _ => {
                ui.spinner();
            }
        }
    }
}
