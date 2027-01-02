use crate::ui::localization::{tr, tr_args};
use std::time::Instant;

use reqwest::Url;

use super::browser_ui::{CachedIcon, IconCache, insert_icon_request};
use super::modpack_browser::{Request, SEARCH_DELAY, spawn_request};
use super::{Context, Event, Result, Ui, egui, mpsc, pressed_enter};
use crate::technic::{
    TechnicClient, TechnicPack, TechnicPackDetails, TechnicSource, TechnicVersions,
};

pub(super) enum TechnicBrowserEvent {
    Search(u64, Result<Vec<TechnicPack>>),
    Details(u64, Result<Box<TechnicPackDetails>>),
    Versions(u64, Result<TechnicVersions>),
    Artwork(Url, u64, Result<(String, image::RgbaImage)>),
}

struct Selection {
    slug: String,
    details: Request<TechnicPackDetails>,
    versions: Request<TechnicVersions>,
    build: Option<String>,
}

impl Selection {
    fn install_version(&self, details: &TechnicPackDetails) -> Option<&str> {
        match &details.source {
            TechnicSource::Standalone(_) => self.build.as_deref(),
            TechnicSource::Solder(_) => {
                let selected = self.build.as_deref()?;
                self.versions
                    .ready()?
                    .builds
                    .iter()
                    .any(|version| version == selected)
                    .then_some(selected)
            }
        }
    }
}

#[derive(Default)]
pub(super) struct TechnicBrowser {
    query: Option<String>,
    deadline: Option<Instant>,
    search: Request<Vec<TechnicPack>>,
    selected: Option<Selection>,
    icons: IconCache<Url, Request<CachedIcon>>,
}

impl TechnicBrowser {
    pub(super) fn loading_status(&self) -> Option<&'static str> {
        matches!(self.search, Request::Idle | Request::Loading(_))
            .then_some("Loading Technic packs…")
    }

    #[cfg(test)]
    pub(super) fn seed_loading_for_test(&mut self) {
        self.query = Some(String::new());
        self.deadline = None;
        self.search = Request::Loading(999);
    }

    pub(super) fn apply_event(&mut self, event: TechnicBrowserEvent, ctx: &Context) {
        match event {
            TechnicBrowserEvent::Search(id, result) => self.search.receive(id, result),
            TechnicBrowserEvent::Details(id, result) => {
                if let Some(selected) = &mut self.selected
                    && matches!(selected.details, Request::Loading(expected) if expected == id)
                {
                    selected.details.receive(id, result.map(|details| *details));
                    selected.build = selected.details.ready().and_then(|details| {
                        matches!(details.source, TechnicSource::Standalone(_))
                            .then_some(details.current_version.trim())
                            .filter(|version| !version.is_empty())
                            .map(str::to_owned)
                    });
                }
            }
            TechnicBrowserEvent::Versions(id, result) => {
                if let Some(selected) = &mut self.selected
                    && matches!(selected.versions, Request::Loading(expected) if expected == id)
                {
                    selected.versions.receive(id, result);
                    selected.build = selected.versions.ready().and_then(|versions| {
                        versions
                            .builds
                            .iter()
                            .find(|build| *build == &versions.recommended)
                            .or_else(|| versions.builds.first())
                            .cloned()
                    });
                }
            }
            TechnicBrowserEvent::Artwork(url, id, result) => {
                let matches_pending = matches!(
                    self.icons.peek(&url),
                    Some(Request::Loading(expected)) if *expected == id
                );
                if matches_pending && let Some(request) = self.icons.get_mut(&url) {
                    request.receive(
                        id,
                        result.map(|(slug, rgba)| {
                            CachedIcon::from_rgba(ctx, format!("technic-{slug}"), rgba)
                        }),
                    );
                }
            }
        }
    }

    pub(super) fn install_selection(&self) -> Option<(&TechnicPackDetails, &str)> {
        let selected = self.selected.as_ref()?;
        let details = selected.details.ready()?;
        Some((details, selected.install_version(details)?))
    }

    fn selected_cached_icon(&self) -> Option<&CachedIcon> {
        let selected = self.selected.as_ref()?;
        let url = selected
            .details
            .ready()
            .and_then(|details| details.logo.as_ref())
            .or_else(|| {
                self.search
                    .ready()?
                    .iter()
                    .find(|pack| pack.slug == selected.slug)?
                    .logo
                    .as_ref()
            })?;
        self.icons.peek(url).and_then(Request::ready)
    }

    pub(super) fn selected_icon(&self) -> Option<&egui::TextureHandle> {
        self.selected_cached_icon().map(|cached| &cached.texture)
    }

    pub(super) fn selected_icon_image(&self) -> Option<std::sync::Arc<image::RgbaImage>> {
        self.selected_cached_icon()
            .map(|cached| std::sync::Arc::clone(&cached.image))
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        tx: &mpsc::Sender<Event>,
        query: &mut String,
        client_id: &str,
        _height: f32,
    ) {
        let search_field = super::browser_ui::search_row(
            ui,
            query,
            "Search and filter...",
        );
        ui.add_space(4.0);
        let submit = pressed_enter(ui, &search_field);
        if !ui.is_sizing_pass() && self.query.as_deref() != Some(query.as_str()) {
            let now = Instant::now();
            self.deadline = Some(if self.query.is_none() {
                now
            } else {
                now + SEARCH_DELAY
            });
            self.query = Some(query.clone());
            self.search = Request::Idle;
            self.selected = None;
            self.icons.clear();
        }

        let mut picked = None;
        let mut retry_search = false;
        let mut retry_details = false;
        let mut artwork = Vec::new();
        let panes = super::browser_ui::split_pane_layout(ui, false);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            super::browser_ui::single_pane_frame(
                ui,
                "technic_results",
                panes.list_w,
                panes.pane_height,
                egui::Margin::same(2),
                |ui| match &self.search {
                    Request::Idle | Request::Loading(_) => {}
                    Request::Failed(error) => {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                        retry_search = ui.button(tr("Retry")).clicked();
                    }
                    Request::Ready(packs) if packs.is_empty() => {
                        ui.label(tr("No modpacks found."));
                    }
                    Request::Ready(packs) => {
                        show_pack_rows(
                            ui,
                            packs,
                            self.selected.as_ref(),
                            &mut self.icons,
                            &mut picked,
                            &mut artwork,
                        );
                    }
                },
            );
            super::browser_ui::single_pane_frame(
                ui,
                "technic_details",
                panes.desc_w,
                panes.pane_height,
                egui::Margin::same(6),
                |ui| {
                    if let Some(selected) = &self.selected {
                        retry_details = show_details(ui, &selected.details);
                    }
                },
            );
        });

        ui.add_space(4.0);
        let bar = super::browser_ui::bottom_bar_layout(ui, false);
        let mut retry_versions = false;
        ui.horizontal(|ui| {
            ui.set_height(super::browser_ui::BOTTOM_BAR_HEIGHT);
            super::browser_ui::right_version_slot(ui, &bar, |ui, combo_w| {
                if let Some(selected) = &mut self.selected {
                    ui.allocate_ui_with_layout(
                        egui::vec2(combo_w, super::browser_ui::BOTTOM_BAR_HEIGHT),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            retry_versions = show_versions(ui, selected);
                        },
                    );
                } else {
                    super::browser_ui::disabled_version_combo(
                        ui,
                        "technic_versions_empty",
                        "",
                        combo_w,
                    );
                }
            });
        });

        if ui.is_sizing_pass() {
            return;
        }
        let ctx = ui.ctx();
        if submit
            || retry_search
            || self
                .deadline
                .is_some_and(|deadline| deadline <= Instant::now())
        {
            self.search_now(ctx, tx, client_id);
        } else if let Some(deadline) = self.deadline {
            ctx.request_repaint_after(deadline.saturating_duration_since(Instant::now()));
        } else if let Some(slug) = picked.or_else(|| {
            retry_details
                .then(|| self.selected.as_ref().map(|selected| selected.slug.clone()))
                .flatten()
        }) {
            self.request_details(ctx, tx, slug);
        }
        if let Some(selected) = &mut self.selected
            && (retry_versions || matches!(selected.versions, Request::Idle))
            && let Some(details) = selected.details.ready()
            && let TechnicSource::Solder(base) = &details.source
        {
            let (base, slug) = (base.clone(), details.slug.clone());
            selected.versions = spawn_request(ctx, tx, move |id| {
                let result =
                    TechnicClient::new().and_then(|client| client.solder_versions(&base, &slug));
                Event::TechnicBrowser(TechnicBrowserEvent::Versions(id, result))
            });
        }
        self.request_artwork(ctx, tx, artwork);
    }

    fn search_now(&mut self, ctx: &Context, tx: &mpsc::Sender<Event>, client_id: &str) {
        self.deadline = None;
        self.selected = None;
        self.icons.clear();
        let term = self.query.clone().unwrap_or_default();
        let client_id = client_id.to_owned();
        self.search = spawn_request(ctx, tx, move |id| {
            let result = TechnicClient::new()
                .and_then(|client| client.with_client_id(&client_id).search(&term));
            Event::TechnicBrowser(TechnicBrowserEvent::Search(id, result))
        });
    }

    fn request_details(&mut self, ctx: &Context, tx: &mpsc::Sender<Event>, slug: String) {
        let selected_slug = slug.clone();
        let details = spawn_request(ctx, tx, move |id| {
            let result = TechnicClient::new().and_then(|client| client.details(&slug)).map(Box::new);
            Event::TechnicBrowser(TechnicBrowserEvent::Details(id, result))
        });
        self.selected = Some(Selection {
            slug: selected_slug,
            details,
            versions: Request::Idle,
            build: None,
        });
    }

    fn request_artwork(
        &mut self,
        ctx: &Context,
        tx: &mpsc::Sender<Event>,
        rows: Vec<(String, Url)>,
    ) {
        let active = self
            .icons
            .values()
            .filter(|entry| matches!(entry, Request::Loading(_)))
            .count();
        for (slug, url) in rows.into_iter().take(4_usize.saturating_sub(active)) {
            let key = url.clone();
            insert_icon_request(&mut self.icons, key, || {
                spawn_request(ctx, tx, move |id| {
                    let result = TechnicClient::new()
                        .and_then(|client| client.image(&url))
                        .map(|rgba| (slug, rgba));
                    Event::TechnicBrowser(TechnicBrowserEvent::Artwork(url, id, result))
                })
            });
        }
    }
}

fn show_pack_rows(
    ui: &mut Ui,
    packs: &[TechnicPack],
    current_selection: Option<&Selection>,
    icons: &mut IconCache<Url, Request<CachedIcon>>,
    picked: &mut Option<String>,
    artwork: &mut Vec<(String, Url)>,
) {
    super::browser_ui::show_project_rows(ui, packs.len(), |ui, rows| {
        for row_idx in rows {
            let pack = &packs[row_idx];
            let selected = current_selection.is_some_and(|selected| selected.slug == pack.slug);
            let logo = pack.logo.as_ref().or_else(|| {
                current_selection
                    .filter(|choice| choice.slug == pack.slug)
                    .and_then(|choice| choice.details.ready())
                    .and_then(|details| details.logo.as_ref())
            });
            let icon = logo
                .and_then(|url| icons.peek(url))
                .and_then(Request::ready)
                .map(|cached| &cached.texture);
            let desc = current_selection
                .filter(|choice| choice.slug == pack.slug)
                .and_then(|choice| choice.details.ready())
                .map(|details| details.description.as_str())
                .unwrap_or("");
            let item = super::ProjectItem::new(
                &pack.name,
                desc,
                icon,
                egui::vec2(48.0, 48.0),
                selected,
            )
            .with_alternate_row(row_idx % 2 == 1)
            .with_sharp_selection(true);
            let row = item.show(ui);
            if row.clicked() && !selected {
                *picked = Some(pack.slug.clone());
            }
            if ui.is_rect_visible(row.rect)
                && let Some(url) = logo
            {
                if !icons.contains_key(url) {
                    artwork.push((pack.slug.clone(), url.clone()));
                } else {
                    let _ = icons.get(url);
                }
            }
        }
    });
}

fn show_details(ui: &mut Ui, request: &Request<TechnicPackDetails>) -> bool {
    match request {
        Request::Failed(error) => {
            ui.colored_label(ui.visuals().error_fg_color, error);
            ui.button(tr("Retry details")).clicked()
        }
        Request::Loading(_) => {
            ui.spinner().on_hover_text(tr("Loading pack details…"));
            false
        }
        Request::Ready(details) => {
            if !details.author.is_empty() {
                let byline = tr_args("by %1", &[&details.author]);
                if let Some(url) = super::browser_ui::safe_http_url(details.website.as_ref().map(|url| url.as_str())) {
                    ui.hyperlink_to(byline, url);
                } else {
                    ui.label(byline);
                }
            } else if let Some(url) = super::browser_ui::safe_http_url(details.website.as_ref().map(|url| url.as_str())) {
                ui.hyperlink_to(tr("Website"), url);
            }
            if !details.description.is_empty() {
                ui.separator();
                super::rich_text::render_pack_description(ui, &details.description);
            }
            false
        }
        Request::Idle => false,
    }
}

fn show_versions(ui: &mut Ui, selected: &mut Selection) -> bool {
    let Some(details) = selected.details.ready() else {
        return false;
    };
    if matches!(details.source, TechnicSource::Standalone(_)) {
        ui.label(
            selected
                .build
                .as_deref()
                .unwrap_or("No version is available."),
        );
        return false;
    }
    match &selected.versions {
        Request::Failed(error) => {
            ui.colored_label(ui.visuals().error_fg_color, error);
            ui.button(tr("Retry versions")).clicked()
        }
        Request::Idle | Request::Loading(_) => {
            if !details.current_version.is_empty() {
                ui.label(&details.current_version);
            }
            ui.spinner().on_hover_text(tr("Loading Solder versions…"));
            false
        }
        Request::Ready(versions) if versions.builds.is_empty() => {
            ui.label(tr("No versions are available."));
            false
        }
        Request::Ready(versions) => {
            egui::ComboBox::from_id_salt("technic_versions")
                .selected_text(selected.build.as_deref().unwrap_or_default())
                .width(ui.available_width())
                .truncate()
                .icon(super::browser_ui::combo_chevron_icon)
                .show_ui(ui, |ui| {
                    for build in &versions.builds {
                        if ui
                            .selectable_label(selected.build.as_deref() == Some(build), build)
                            .clicked()
                        {
                            selected.build = Some(build.clone());
                        }
                    }
                });
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_selection_waits_for_active_details_and_valid_solder_builds() -> Result<()> {
        let ctx = Context::default();
        let url = Url::parse("https://example.test/content")?;
        let details = |source| TechnicPackDetails {
            slug: "fixture".into(),
            name: "Fixture Pack".into(),
            logo: None,
            description: String::new(),
            author: String::new(),
            website: None,
            minecraft_version: "1.7.10".into(),
            current_version: "2.0".into(),
            source,
        };
        let selected = |id| Selection {
            slug: "fixture".into(),
            details: Request::Loading(id),
            versions: Request::Idle,
            build: None,
        };
        let mut browser = TechnicBrowser {
            selected: Some(selected(2)),
            ..Default::default()
        };
        browser.apply_event(
            TechnicBrowserEvent::Details(1, Ok(Box::new(details(TechnicSource::Standalone(url.clone()))))),
            &ctx,
        );
        assert!(browser.install_selection().is_none());
        browser.apply_event(
            TechnicBrowserEvent::Details(2, Ok(Box::new(details(TechnicSource::Standalone(url.clone()))))),
            &ctx,
        );
        assert_eq!(
            browser.install_selection().map(|(_, version)| version),
            Some("2.0")
        );

        browser.selected = Some(selected(3));
        browser.apply_event(
            TechnicBrowserEvent::Details(3, Ok(Box::new(details(TechnicSource::Solder(url))))),
            &ctx,
        );
        browser.selected.as_mut().unwrap().versions = Request::Loading(5);
        let builds = || TechnicVersions {
            recommended: "1.0".into(),
            latest: "2.0".into(),
            builds: vec!["2.0".into(), "1.0".into()],
        };
        browser.apply_event(TechnicBrowserEvent::Versions(4, Ok(builds())), &ctx);
        assert!(browser.install_selection().is_none());
        browser.apply_event(TechnicBrowserEvent::Versions(5, Ok(builds())), &ctx);
        assert_eq!(
            browser.install_selection().map(|(_, version)| version),
            Some("1.0")
        );
        browser.selected.as_mut().unwrap().build = Some("unlisted".into());
        assert!(browser.install_selection().is_none());
        Ok(())
    }
}
