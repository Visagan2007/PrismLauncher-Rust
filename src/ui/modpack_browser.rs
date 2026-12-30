use crate::ui::localization::{tr, tr_args};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::browser_ui::{CachedIcon, IconCache, end_of_results_visible, insert_icon_request};
use super::{Context, Event, RichText, Ui, egui, mpsc, pressed_enter, thread};
use crate::modrinth::{self, PackFilters, PackProject, PackSearchPage, PackSort, PackVersion};

pub(super) const SEARCH_DELAY: Duration = Duration::from_millis(350);
const MAX_REQUEST_WORKERS: usize = 16;
const WORKER_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
static REQUEST_ID: AtomicU64 = AtomicU64::new(1);

type RequestJob = Box<dyn FnOnce() + Send>;

struct RequestPoolState {
    queue: VecDeque<RequestJob>,
    workers: usize,
    idle_workers: usize,
}

struct RequestPool {
    state: Mutex<RequestPoolState>,
    cv: Condvar,
    idle_timeout: Duration,
}

impl RequestPool {
    fn new(idle_timeout: Duration) -> Self {
        Self {
            state: Mutex::new(RequestPoolState {
                queue: VecDeque::new(),
                workers: 0,
                idle_workers: 0,
            }),
            cv: Condvar::new(),
            idle_timeout,
        }
    }

    fn spawn(self: &Arc<Self>, job: RequestJob) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.queue.push_back(job);
        let need_worker =
            state.idle_workers < state.queue.len() && state.workers < MAX_REQUEST_WORKERS;
        if state.idle_workers > 0 {
            self.cv.notify_one();
        }
        if need_worker {
            state.workers += 1;
            drop(state);
            let pool = Arc::clone(self);
            if thread::Builder::new()
                .name("ui-request-worker".into())
                .spawn(move || request_worker_loop(&pool))
                .is_err()
            {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                state.workers = state.workers.saturating_sub(1);
            }
        }
    }
}

fn request_pool() -> &'static Arc<RequestPool> {
    static POOL: OnceLock<Arc<RequestPool>> = OnceLock::new();
    POOL.get_or_init(|| Arc::new(RequestPool::new(WORKER_IDLE_TIMEOUT)))
}

fn request_worker_loop(pool: &RequestPool) {
    loop {
        let job = {
            let mut state = pool.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(job) = state.queue.pop_front() {
                    break job;
                }
                state.idle_workers += 1;
                let (next, timeout) = pool
                    .cv
                    .wait_timeout(state, pool.idle_timeout)
                    .unwrap_or_else(|e| e.into_inner());
                state = next;
                state.idle_workers = state.idle_workers.saturating_sub(1);
                if timeout.timed_out() && state.queue.is_empty() {
                    state.workers = state.workers.saturating_sub(1);
                    return;
                }
            }
        };
        job();
    }
}

pub(super) enum BrowserEvent {
    Search(u64, anyhow::Result<PackSearchPage>),
    Versions(u64, anyhow::Result<Vec<PackVersion>>),
    Details(u64, anyhow::Result<Box<PackProject>>),
    Categories(u64, anyhow::Result<Vec<String>>),
    Icon(String, u64, anyhow::Result<image::RgbaImage>),
}

#[derive(Default)]
pub(super) enum Request<T> {
    #[default]
    Idle,
    Loading(u64),
    Ready(T),
    Failed(String),
}

impl<T> Request<T> {
    pub(super) fn receive(&mut self, id: u64, result: anyhow::Result<T>) {
        if matches!(self, Self::Loading(expected) if *expected == id) {
            *self = match result {
                Ok(value) => Self::Ready(value),
                Err(error) => Self::Failed(format!("{error:#}")),
            };
        }
    }

    pub(super) fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(value) => Some(value),
            _ => None,
        }
    }
}

struct Selection {
    project_id: String,
    details: Request<PackProject>,
    versions: Request<Vec<PackVersion>>,
    version_index: usize,
}

#[derive(Default)]
pub(super) struct ModpackBrowser {
    query: Option<String>,
    deadline: Option<Instant>,
    sort: PackSort,
    filters_open: bool,
    filters: PackFilters,
    minecraft_filter: String,
    categories: Request<Vec<String>>,
    icons: IconCache<String, Request<CachedIcon>>,
    packs: Vec<PackProject>,
    next_offset: Option<usize>,
    search_offset: usize,
    search: Request<()>,
    selection: Option<Selection>,
}

impl ModpackBrowser {
    pub(super) fn selection(&self) -> Option<(&PackProject, &PackVersion)> {
        let selection = self.selection.as_ref()?;
        let project = self
            .packs
            .iter()
            .find(|pack| pack.id == selection.project_id)?;
        let version = selection.versions.ready()?.get(selection.version_index)?;
        Some((selection.details.ready().unwrap_or(project), version))
    }

    fn selected_cached_icon(&self) -> Option<&CachedIcon> {
        let selection = self.selection.as_ref()?;
        let project = self
            .packs
            .iter()
            .find(|pack| pack.id == selection.project_id)?;
        let url = selection
            .details
            .ready()
            .and_then(|details| details.icon_url.as_deref())
            .or(project.icon_url.as_deref())?;
        self.icons.peek(url).and_then(Request::ready)
    }

    pub(super) fn selected_icon(&self) -> Option<&egui::TextureHandle> {
        self.selected_cached_icon().map(|cached| &cached.texture)
    }

    pub(super) fn selected_icon_image(&self) -> Option<std::sync::Arc<image::RgbaImage>> {
        self.selected_cached_icon()
            .map(|cached| std::sync::Arc::clone(&cached.image))
    }

    #[cfg(test)]
    pub(super) fn seed_test_state(
        &mut self,
        query: &str,
        packs: Vec<PackProject>,
        selected_version_name: Option<&str>,
    ) {
        let selected_id = packs.first().map(|p| p.id.clone());
        let versions = selected_version_name
            .and_then(|name| {
                serde_json::from_value::<Vec<PackVersion>>(serde_json::json!([{
                    "id": "v1",
                    "project_id": selected_id.as_deref().unwrap_or("fo"),
                    "name": name,
                    "version_number": "1.8.4",
                    "version_type": "release",
                    "date_published": "2026-01-01T00:00:00Z",
                    "game_versions": ["1.21.1"],
                    "loaders": ["fabric"],
                    "files": [{
                        "url": "https://example.invalid/pack.mrpack",
                        "filename": "pack.mrpack",
                        "primary": true,
                        "size": 100,
                        "hashes": { "sha1": "0000000000000000000000000000000000000000" }
                    }]
                }]))
                .ok()
            })
            .map_or(Request::Idle, Request::Ready);
        self.query = Some(query.to_owned());
        self.search = Request::Ready(());
        self.packs = packs;
        self.next_offset = None;
        self.selection = selected_id.map(|project_id| Selection {
            project_id,
            details: Request::Idle,
            versions,
            version_index: 0,
        });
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

    pub(super) fn loading_status(&self) -> Option<&'static str> {
        match self.search {
            Request::Loading(_) if self.search_offset == 0 => Some("Searching Modrinth…"),
            Request::Loading(_) => Some("Loading more modpacks…"),
            _ => None,
        }
    }

    pub(super) fn receive(&mut self, event: BrowserEvent, ctx: &Context, tx: &mpsc::Sender<Event>) {
        match event {
            BrowserEvent::Search(id, result) if matches!(self.search, Request::Loading(expected) if expected == id) =>
            {
                let packs = result.map(|page| {
                    let previous_count = self.packs.len();
                    for pack in page.packs {
                        if !self.packs.iter().any(|old| old.id == pack.id) {
                            self.packs.push(pack);
                        }
                    }
                    if page.direct_match && self.packs.len() == 1 {
                        self.select(ctx, tx, self.packs[0].id.clone());
                    }
                    self.next_offset = page.next_offset.filter(|&offset| {
                        offset > self.search_offset
                            && self.packs.len() < page.total
                            && self.packs.len() > previous_count
                    });
                });
                self.search.receive(id, packs);
            }
            BrowserEvent::Search(..) => {}
            BrowserEvent::Versions(id, result) => {
                if let Some(selection) = &mut self.selection {
                    selection.versions.receive(id, result);
                }
            }
            BrowserEvent::Details(id, result) => {
                if let Some(selection) = &mut self.selection {
                    selection.details.receive(id, result.map(|project| *project));
                }
            }
            BrowserEvent::Categories(id, result) => self.categories.receive(id, result),
            BrowserEvent::Icon(url, id, result) => {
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
        let old_sort = self.sort;
        let old_filters = self.filters.clone();
        let (_, search) = super::browser_ui::filter_search_row(
            ui,
            query,
            &mut self.filters_open,
            "Search and filter...",
        );
        let submit_query = pressed_enter(ui, &search);
        ui.add_space(4.0);

        let panes = super::browser_ui::split_pane_layout(ui, self.filters_open);
        let mut picked = None;
        let mut fetch_next = false;
        let mut visible_icons = Vec::new();
        let query_changed = self.query.as_deref() != Some(query);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if self.filters_open {
                super::browser_ui::single_pane_frame(
                    ui,
                    "modrinth_pack_filters",
                    panes.filter_w,
                    panes.pane_height,
                    egui::Margin::same(6),
                    |ui| self.filter_panel(ui, panes.pane_height),
                );
            }
            super::browser_ui::single_pane_frame(
                ui,
                "modrinth_pack_search",
                panes.list_w,
                panes.pane_height,
                egui::Margin::same(2),
                |ui| {
                    if !query_changed {
                        super::browser_ui::show_project_rows(ui, self.packs.len(), |ui, rows| {
                            self.project_rows(ui, rows, &mut picked, &mut visible_icons);
                        });
                    }
                    match &self.search {
                        Request::Failed(error) => {
                            ui.label(error);
                            fetch_next = ui.button(tr("Retry")).clicked();
                        }
                        Request::Ready(()) if self.packs.is_empty() => {
                            ui.label(tr("No modpacks found."));
                        }
                        Request::Ready(()) if !query_changed && self.next_offset.is_some() => {
                            fetch_next = end_of_results_visible(ui);
                        }
                        _ => {}
                    }
                },
            );
            super::browser_ui::single_pane_frame(
                ui,
                "modrinth_pack_description",
                panes.desc_w,
                panes.pane_height,
                egui::Margin::same(6),
                |ui| {
                    if !query_changed {
                        self.project_description(ui);
                    }
                },
            );
        });

        ui.add_space(4.0);
        let bar = super::browser_ui::bottom_bar_layout(ui, true);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.set_height(super::browser_ui::BOTTOM_BAR_HEIGHT);
            egui::ComboBox::from_id_salt("modrinth_pack_sort")
                .selected_text(tr(self.sort.label()))
                .width(bar.sort_w)
                .truncate()
                .icon(super::browser_ui::combo_chevron_icon)
                .show_ui(ui, |ui| {
                    for sort in PackSort::ALL {
                        ui.selectable_value(&mut self.sort, sort, tr(sort.label()));
                    }
                });
            super::browser_ui::right_version_slot(ui, &bar, |ui, combo_w| {
                self.version_picker(ui, combo_w);
            });
        });

        if ui.is_sizing_pass() {
            return;
        }

        let in_flight = self
            .icons
            .values()
            .filter(|request| matches!(request, Request::Loading(_)))
            .count();
        for url in visible_icons
            .into_iter()
            .take(4_usize.saturating_sub(in_flight))
        {
            let key = url.clone();
            insert_icon_request(&mut self.icons, key, || {
                spawn(&ctx, tx, move |id| {
                    let icon = modrinth::pack_icon(&url).map(|image| {
                        if image.width() > 128 || image.height() > 128 {
                            image::imageops::thumbnail(&image, 128, 128)
                        } else {
                            image
                        }
                    });
                    BrowserEvent::Icon(url, id, icon)
                })
            });
        }

        if self.filters_open && matches!(self.categories, Request::Idle) {
            self.categories = spawn(&ctx, tx, |id| {
                BrowserEvent::Categories(id, modrinth::pack_categories())
            });
        }
        let initial = self.query.is_none();
        if query_changed || old_sort != self.sort || old_filters != self.filters {
            self.query = Some(query.clone());
            self.packs.clear();
            self.icons.clear();
            self.selection = None;
            self.search = Request::Idle;
            self.next_offset = None;
            self.deadline = Some(
                Instant::now()
                    + if initial || old_sort != self.sort || old_filters != self.filters {
                        Duration::ZERO
                    } else {
                        SEARCH_DELAY
                    },
            );
        }
        if submit_query
            || self
                .deadline
                .is_some_and(|deadline| deadline <= Instant::now())
        {
            self.start_search(&ctx, tx, 0);
        } else if let Some(deadline) = self.deadline {
            ctx.request_repaint_after(deadline.saturating_duration_since(Instant::now()));
        } else {
            if fetch_next {
                let offset = self.next_offset.unwrap_or(self.search_offset);
                self.start_search(&ctx, tx, offset);
            }
            if let Some(project) = picked {
                self.select(&ctx, tx, project);
            }
        }
    }

    fn start_search(&mut self, ctx: &Context, tx: &mpsc::Sender<Event>, offset: usize) {
        if offset == 0 {
            self.packs.clear();
            self.icons.clear();
            self.selection = None;
            self.next_offset = None;
        }
        self.deadline = None;
        self.search_offset = offset;
        let query = self.query.clone().unwrap_or_default();
        let sort = self.sort;
        let filters = self.filters.clone();
        self.search = spawn(ctx, tx, move |id| {
            BrowserEvent::Search(id, modrinth::search_packs(&query, sort, &filters, offset))
        });
    }

    fn select(&mut self, ctx: &Context, tx: &mpsc::Sender<Event>, project_id: String) {
        let details_id = project_id.clone();
        let details = spawn(ctx, tx, move |id| {
            BrowserEvent::Details(id, modrinth::pack_details(&details_id).map(Box::new))
        });
        let versions_id = project_id.clone();
        let filters = self.filters.clone();
        let versions = spawn(ctx, tx, move |id| {
            BrowserEvent::Versions(id, modrinth::pack_versions(&versions_id, &filters))
        });
        self.selection = Some(Selection {
            project_id,
            details,
            versions,
            version_index: 0,
        });
    }

    fn project_rows(
        &mut self,
        ui: &mut Ui,
        rows: std::ops::Range<usize>,
        picked: &mut Option<String>,
        visible_icons: &mut Vec<String>,
    ) {
        for row_idx in rows {
            let pack = &self.packs[row_idx];
            let selected = self
                .selection
                .as_ref()
                .is_some_and(|selection| selection.project_id == pack.id);
            ui.push_id(&pack.id, |ui| {
                let desc = if let Some(author) = &pack.author {
                    format!("by {author} — {}", pack.description)
                } else {
                    pack.description.clone()
                };
                let icon = pack
                    .icon_url
                    .as_ref()
                    .and_then(|url| self.icons.get(url))
                    .and_then(Request::ready)
                    .map(|cached| &cached.texture);
                let item = super::ProjectItem::new(
                    &pack.title,
                    &desc,
                    icon,
                    egui::vec2(48.0, 48.0),
                    selected,
                )
                .with_alternate_row(row_idx % 2 == 1)
                .with_sharp_selection(true);
                let row = item.show(ui);
                if row.clicked() && !selected {
                    *picked = Some(pack.id.clone());
                }
                if ui.is_rect_visible(row.rect)
                    && let Some(url) = &pack.icon_url
                    && !self.icons.contains_key(url)
                {
                    visible_icons.push(url.clone());
                }
            });
        }
    }

    fn project_description(&self, ui: &mut Ui) {
        let Some(selection) = &self.selection else {
            return;
        };
        let Some(hit) = self
            .packs
            .iter()
            .find(|pack| pack.id == selection.project_id)
        else {
            return;
        };
        let pack = selection.details.ready().unwrap_or(hit);
        let slug = pack.slug.as_deref().unwrap_or(&pack.id);
        ui.hyperlink_to(&pack.title, format!("https://modrinth.com/mod/{slug}"));
        let author = pack.author.as_ref().or(hit.author.as_ref());
        if let Some(author) = author {
            ui.label(tr_args("by %1", &[author]));
        }
        if pack.status.as_deref() == Some("archived") {
            ui.label(RichText::new(
                tr("This project has been archived. It will not receive any further updates unless the author decides to unarchive the project.")
            ).strong());
        }
        if !pack.donation_urls.is_empty() {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(tr("Donate information:"));
                let mut first = true;
                for donation in &pack.donation_urls {
                    if let Some(url) = super::browser_ui::safe_http_url(Some(&donation.url)) {
                        if !first {
                            ui.label("·");
                        }
                        first = false;
                        ui.hyperlink_to(&donation.platform, url);
                    }
                }
            });
        }
        let links: Vec<_> = [
            ("Issues", &pack.issues_url),
            ("Wiki", &pack.wiki_url),
            ("Source code", &pack.source_url),
            ("Discord", &pack.discord_url),
        ]
        .into_iter()
        .filter_map(|(label, url)| super::browser_ui::safe_http_url(url.as_deref()).map(|u| (label, u)))
        .collect();
        if !links.is_empty() {
            ui.add_space(4.0);
            ui.label(tr("External links:"));
            for (label, url) in links {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(format!("- {}:", tr(label)));
                    ui.hyperlink_to(url, url);
                });
            }
        }
        ui.add_space(3.0);
        ui.separator();
        if let Some(body) = &pack.body {
            if !body.trim().is_empty() {
                super::rich_text::render_project_description(ui, body);
            } else {
                super::rich_text::render_project_description(ui, &pack.description);
            }
        } else {
            super::rich_text::render_project_description(ui, &pack.description);
        }
        if let Request::Failed(error) = &selection.details {
            ui.label(error);
        }
    }

    fn version_picker(&mut self, ui: &mut Ui, combo_w: f32) {
        let Some(selection) = &mut self.selection else {
            super::browser_ui::disabled_version_combo(ui, "modrinth_pack_versions_empty", "", combo_w);
            return;
        };
        let label = match &selection.versions {
            Request::Ready(versions) => versions
                .get(selection.version_index)
                .map(PackVersion::display_name)
                .unwrap_or_else(|| "No matching versions".into()),
            Request::Loading(_) => "Loading versions…".into(),
            Request::Failed(error) => {
                ui.label(tr("Unable to load versions")).on_hover_text(error);
                return;
            }
            Request::Idle => {
                super::browser_ui::disabled_version_combo(ui, "modrinth_pack_versions_idle", "", combo_w);
                return;
            }
        };
        if let Request::Ready(versions) = &selection.versions {
            egui::ComboBox::from_id_salt("modrinth_pack_versions")
                .selected_text(label)
                .width(combo_w)
                .truncate()
                .icon(super::browser_ui::combo_chevron_icon)
                .show_ui(ui, |ui| {
                    for (index, version) in versions.iter().enumerate() {
                        ui.selectable_value(
                            &mut selection.version_index,
                            index,
                            version.display_name(),
                        );
                    }
                });
        } else {
            super::browser_ui::disabled_version_combo(ui, "modrinth_pack_versions_loading", &label, combo_w);
        }
    }

    fn filter_panel(&mut self, ui: &mut Ui, _height: f32) {
        ui.label(tr("Minecraft version"));
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.minecraft_filter)
                        .hint_text(tr("Any version"))
                        .desired_width(ui.available_width()),
                );
                if response.lost_focus() {
                    self.filters.minecraft_versions = self
                        .minecraft_filter
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect();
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
                for (label, key) in [
                    ("Release", "release"),
                    ("Beta", "beta"),
                    ("Alpha", "alpha"),
                    ("Unknown", "unknown"),
                ] {
                    toggle_filter(ui, &mut self.filters.release_types, label, key);
                }
                ui.checkbox(&mut self.filters.open_source, tr("Open source only"));
                ui.separator();
                ui.label(tr("Categories"));
                match &self.categories {
                    Request::Ready(categories) => {
                        for category in categories {
                            toggle_filter(ui, &mut self.filters.categories, category, category);
                        }
                    }
                    Request::Failed(error) => {
                        ui.label(error);
                        if ui.button(tr("Retry")).clicked() {
                            self.categories = Request::Idle;
                        }
                    }
            _ => {
                ui.spinner();
            }
        }
    }
}

pub(super) fn toggle_filter(ui: &mut Ui, filters: &mut Vec<String>, label: &str, key: &str) {
    let mut enabled = filters.iter().any(|filter| filter == key);
    if ui.checkbox(&mut enabled, label).changed() {
        if enabled {
            filters.push(key.into());
        } else {
            filters.retain(|filter| filter != key);
        }
    }
}

fn spawn<T>(
    ctx: &Context,
    tx: &mpsc::Sender<Event>,
    work: impl FnOnce(u64) -> BrowserEvent + Send + 'static,
) -> Request<T> {
    spawn_request(ctx, tx, move |id| Event::ModpackBrowser(work(id)))
}

pub(super) fn next_request_id() -> u64 {
    REQUEST_ID.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn spawn_request<T>(
    ctx: &Context,
    tx: &mpsc::Sender<Event>,
    work: impl FnOnce(u64) -> Event + Send + 'static,
) -> Request<T> {
    let id = next_request_id();
    let (ctx, tx) = (ctx.clone(), tx.clone());
    request_pool().spawn(Box::new(move || {
        let _ = tx.send(work(id));
        ctx.request_repaint();
    }));
    Request::Loading(id)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{MAX_REQUEST_WORKERS, Request, RequestPool};

    #[test]
    fn superseded_requests_cannot_replace_active_results() {
        let mut slot = Request::Loading(2);
        slot.receive(1, Ok("stale"));
        assert!(matches!(slot, Request::Loading(2)));
        slot.receive(2, Ok("current"));
        slot.receive(1, Err(anyhow::anyhow!("late error")));
        assert_eq!(slot.ready(), Some(&"current"));
    }

    #[test]
    fn request_pool_caps_concurrent_workers_and_drains_all_jobs() {
        let pool = Arc::new(RequestPool::new(std::time::Duration::from_millis(50)));
        let active = Arc::new(AtomicUsize::new(0));
        let max_seen = Arc::new(AtomicUsize::new(0));
        let completed = Arc::new(AtomicUsize::new(0));
        let (done_tx, done_rx) = std::sync::mpsc::channel();

        let total_jobs = MAX_REQUEST_WORKERS * 2;
        for _ in 0..total_jobs {
            let active = Arc::clone(&active);
            let max_seen = Arc::clone(&max_seen);
            let completed = Arc::clone(&completed);
            let done_tx = done_tx.clone();
            pool.spawn(Box::new(move || {
                let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                max_seen.fetch_max(current, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(15));
                active.fetch_sub(1, Ordering::SeqCst);
                if completed.fetch_add(1, Ordering::SeqCst) + 1 == total_jobs {
                    let _ = done_tx.send(());
                }
            }));
        }

        done_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("bounded request pool completes queued burst");
        assert!(max_seen.load(Ordering::SeqCst) <= MAX_REQUEST_WORKERS);
        assert_eq!(completed.load(Ordering::SeqCst), total_jobs);
    }
}
