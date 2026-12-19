use crate::ui::localization::{tr, tr_args};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use crate::ftb_legacy::{self, LegacyFtbKind, LegacyFtbLists, LegacyFtbPack, LegacyFtbSort};

use super::browser_ui::{CachedIcon, IconCache, insert_icon_request};
use super::managed_pack::plain_html;
use super::modpack_browser::{Request, spawn_request};
use super::{
    Artwork, Event, MessageBoxResult, MessageBoxSpec, MessageBoxState, MessageButton, Result, Ui,
    egui, mpsc, show_embedded_message_modal_with_enabled,
};

pub(super) enum LegacyFtbBrowserEvent {
    Catalog(u64, Result<LegacyFtbLists>),
    Private(u64, Result<Vec<LegacyFtbPack>>),
    Icon(u64, Result<(String, image::RgbaImage)>),
}

struct SelectedPack {
    directory: String,
    archive: String,
    private_code: Option<String>,
}

impl SelectedPack {
    fn new(pack: &LegacyFtbPack) -> Self {
        Self {
            directory: pack.directory.clone(),
            archive: pack.archive.clone(),
            private_code: pack.private_code.clone(),
        }
    }

    fn matches(&self, pack: &LegacyFtbPack) -> bool {
        self.directory == pack.directory
            && self.archive == pack.archive
            && self.private_code == pack.private_code
    }
}

enum PrivateDialog {
    Add(String),
    Remove {
        code: String,
        pack_name: Option<String>,
        msg_state: MessageBoxState,
    },
}

#[derive(Default)]
pub(super) struct LegacyFtbBrowser {
    catalog: Request<LegacyFtbLists>,
    icons: IconCache<String, Request<CachedIcon>>,
    active: LegacyFtbKind,
    sort: LegacyFtbSort,
    selected: Option<SelectedPack>,
    release: usize,
    saved_codes_loaded: bool,
    saved_codes_error: Option<String>,
    private_requests: BTreeMap<String, Request<()>>,
    private_packs: Vec<LegacyFtbPack>,
    private_dialog: Option<PrivateDialog>,
    private_action_error: Option<String>,
}

impl LegacyFtbBrowser {
    fn selected_cached_icon(&self) -> Option<&CachedIcon> {
        let selected = self.selected.as_ref()?;
        let packs = active_packs(&self.catalog, &self.private_packs, self.active);
        let pack = packs.iter().find(|pack| selected.matches(pack))?;
        self.icons.peek(&pack.logo).and_then(Request::ready)
    }

    pub(super) fn selected_icon(&self) -> Option<&egui::TextureHandle> {
        self.selected_cached_icon().map(|cached| &cached.texture)
    }

    pub(super) fn selected_icon_image(&self) -> Option<std::sync::Arc<image::RgbaImage>> {
        self.selected_cached_icon()
            .map(|cached| std::sync::Arc::clone(&cached.image))
    }

    pub(super) fn loading_status(&self) -> Option<&'static str> {
        if matches!(self.catalog, Request::Loading(_)) && self.active != LegacyFtbKind::Private {
            Some("Loading FTB Legacy packs…")
        } else if self.active == LegacyFtbKind::Private
            && self
                .private_requests
                .values()
                .any(|request| matches!(request, Request::Loading(_)))
        {
            Some("Loading private packs…")
        } else {
            None
        }
    }

    #[cfg(test)]
    pub(super) fn seed_loading_for_test(&mut self) {
        self.catalog = Request::Loading(999);
        self.saved_codes_loaded = true;
    }

    #[cfg(test)]
    pub(super) fn seed_private_pack_for_test(&mut self, code: &str) {
        self.catalog = Request::Ready(LegacyFtbLists {
            public: Vec::new(),
            third_party: Vec::new(),
        });
        self.active = LegacyFtbKind::Private;
        self.saved_codes_loaded = true;
        self.private_requests
            .insert(code.to_owned(), Request::Ready(()));
        let pack = tests::fixture_pack(code);
        self.selected = Some(SelectedPack::new(&pack));
        self.private_packs = vec![pack];
    }

    pub(super) fn apply_event(&mut self, event: LegacyFtbBrowserEvent, ctx: &egui::Context) {
        match event {
            LegacyFtbBrowserEvent::Catalog(id, result) => self.catalog.receive(id, result),
            LegacyFtbBrowserEvent::Icon(id, result) => {
                if let Some(request) = self.icons.values_mut().find(
                    |request| matches!(request, Request::Loading(expected) if *expected == id),
                ) {
                    request.receive(
                        id,
                        result.map(|(logo, image)| {
                            CachedIcon::from_rgba(ctx, format!("ftb-legacy-{logo}"), image)
                        }),
                    );
                }
            }
            LegacyFtbBrowserEvent::Private(id, result) => {
                let Some((code, request)) = self.private_requests.iter_mut().find(
                    |(_, request)| matches!(request, Request::Loading(expected) if *expected == id),
                ) else {
                    return;
                };
                match result {
                    Ok(packs) if !packs.is_empty() => {
                        self.private_packs
                            .retain(|pack| pack.private_code.as_ref() != Some(code));
                        self.private_packs.extend(packs);
                        request.receive(id, Ok(()));
                    }
                    Ok(_) | Err(_) => {
                        request.receive(
                            id,
                            Err(anyhow::anyhow!(
                                "Failed to download private pack information."
                            )),
                        );
                        if self.private_dialog.is_none() {
                            self.private_dialog = Some(PrivateDialog::Remove {
                                code: code.clone(),
                                pack_name: None,
                                msg_state: MessageBoxState::default(),
                            });
                        }
                    }
                }
            }
        }
    }

    pub(super) fn install_selection(&self) -> Option<(&LegacyFtbPack, &str)> {
        let selected = self.selected.as_ref()?;
        let pack = active_packs(&self.catalog, &self.private_packs, self.active)
            .iter()
            .find(|pack| selected.matches(pack) && !pack.broken)?;
        let version = pack.versions.get(self.release)?.as_str();
        Some((pack, version))
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        artwork: &mut Artwork,
        tx: &mpsc::Sender<Event>,
        root: &Path,
        query: &mut String,
        _body_height: f32,
    ) {
        super::browser_ui::search_row(ui, query, "Search and filter...");
        ui.add_space(4.0);
        let refresh = matches!(self.catalog, Request::Idle);
        if refresh && !ui.is_sizing_pass() {
            self.catalog = spawn_request(ui.ctx(), tx, |id| {
                Event::LegacyFtbBrowser(LegacyFtbBrowserEvent::Catalog(
                    id,
                    ftb_legacy::fetch_lists(),
                ))
            });
        }
        if self.active == LegacyFtbKind::Private
            && !self.saved_codes_loaded
            && self.saved_codes_error.is_none()
            && !ui.is_sizing_pass()
        {
            self.load_saved_codes(ui.ctx(), tx, root);
        }
        let before = self.active;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for tab in LegacyFtbKind::ALL {
                if super::browser_ui::legacy_tab_button(ui, self.active == tab, tab.label())
                    .clicked()
                {
                    self.active = tab;
                }
            }
        });
        ui.add_space(1.0);
        if self.active != before {
            self.selected = None;
            self.release = 0;
        }
        if self.active == LegacyFtbKind::Private {
            self.private_controls(ui, tx, root);
        }

        let packs = active_packs(&self.catalog, &self.private_packs, self.active);
        let visible = ftb_legacy::catalog_view(packs, self.active, query, self.sort);
        if self
            .selected
            .as_ref()
            .is_some_and(|selected| !visible.iter().any(|pack| selected.matches(pack)))
        {
            self.selected = None;
            self.release = 0;
        }
        let mut pending_icons = Vec::new();
        let mut retry_catalog = false;
        let panes = super::browser_ui::split_pane_layout(ui, false);
        let selected = &mut self.selected;
        let release = &mut self.release;
        let show_empty = if self.active == LegacyFtbKind::Private {
            self.saved_codes_loaded
                && !self
                    .private_requests
                    .values()
                    .any(|request| matches!(request, Request::Loading(_)))
        } else {
            matches!(self.catalog, Request::Ready(_))
        };
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            super::browser_ui::single_pane_frame(
                ui,
                "legacy_ftb_catalog",
                panes.list_w,
                panes.pane_height,
                egui::Margin::same(2),
                |ui| {
                    if let Request::Failed(error) = &self.catalog
                        && self.active != LegacyFtbKind::Private
                    {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                        retry_catalog = ui.button(tr("Retry")).clicked();
                    }
                    if visible.is_empty() && show_empty {
                        ui.label(tr("No modpacks found."));
                    }
                    super::browser_ui::show_project_rows(ui, visible.len(), |ui, rows| {
                        for row_idx in rows {
                            let pack = &visible[row_idx];
                            let icon = self
                                .icons
                                .peek(&pack.logo)
                                .and_then(Request::ready)
                                .map(|cached| &cached.texture);
                            let active = selected
                                .as_ref()
                                .is_some_and(|selected| selected.matches(pack));
                            let description = plain_html(&pack.description);
                            let short: String = description.chars().take(100).collect();
                            let row = super::ProjectItem::new(
                                &pack.name,
                                &short,
                                icon,
                                egui::vec2(48.0, 48.0),
                                active,
                            )
                            .with_alternate_row(row_idx % 2 == 1)
                            .with_sharp_selection(true)
                            .show(ui);
                            if row.clicked() && !active {
                                *selected = Some(SelectedPack::new(pack));
                                *release = 0;
                            }
                            if ui.is_rect_visible(row.rect) && !pack.logo.is_empty() {
                                if !self.icons.contains_key(&pack.logo) {
                                    pending_icons.push((*pack).clone());
                                } else {
                                    let _ = self.icons.get(&pack.logo);
                                }
                            }
                        }
                    });
                },
            );
            super::browser_ui::single_pane_frame(
                ui,
                "legacy_ftb_description",
                panes.desc_w,
                panes.pane_height,
                egui::Margin::same(6),
                |ui| {
                    if let Some(pack) = selected
                        .as_ref()
                        .and_then(|selected| packs.iter().find(|pack| selected.matches(pack)))
                    {
                        show_description(ui, pack);
                    }
                },
            );
        });
        ui.add_space(4.0);
        let bar = super::browser_ui::bottom_bar_layout(ui, true);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.set_height(super::browser_ui::BOTTOM_BAR_HEIGHT);
            egui::ComboBox::from_id_salt("legacy_ftb_sort")
                .selected_text(tr(self.sort.label()))
                .width(bar.sort_w)
                .truncate()
                .icon(super::browser_ui::combo_chevron_icon)
                .show_ui(ui, |ui| {
                    for sort in LegacyFtbSort::ALL {
                        ui.selectable_value(&mut self.sort, sort, tr(sort.label()));
                    }
                });
            super::browser_ui::right_version_slot(ui, &bar, |ui, combo_w| {
                if let Some(pack) = selected
                    .as_ref()
                    .and_then(|selected| packs.iter().find(|pack| selected.matches(pack)))
                {
                    if pack.versions.is_empty() {
                        super::browser_ui::disabled_version_combo(
                            ui,
                            "legacy_ftb_release_broken",
                            "No version is available!",
                            combo_w,
                        );
                    } else {
                        let version = pack
                            .versions
                            .get(*release)
                            .map(String::as_str)
                            .unwrap_or_default();
                        egui::ComboBox::from_id_salt("legacy_ftb_release")
                            .selected_text(version)
                            .width(combo_w)
                            .truncate()
                            .icon(super::browser_ui::combo_chevron_icon)
                            .show_ui(ui, |ui| {
                                for (index, version) in pack.versions.iter().enumerate() {
                                    ui.selectable_value(release, index, version);
                                }
                            });
                    }
                } else {
                    super::browser_ui::disabled_version_combo(
                        ui,
                        "legacy_ftb_release_empty",
                        "",
                        combo_w,
                    );
                }
            });
        });
        if retry_catalog && !ui.is_sizing_pass() {
            self.icons.clear();
            self.catalog = spawn_request(ui.ctx(), tx, |id| {
                Event::LegacyFtbBrowser(LegacyFtbBrowserEvent::Catalog(
                    id,
                    ftb_legacy::fetch_lists(),
                ))
            });
        }
        if !ui.is_sizing_pass() {
            let active = self
                .icons
                .values()
                .filter(|request| matches!(request, Request::Loading(_)))
                .count();
            for pack in pending_icons.into_iter().take(4_usize.saturating_sub(active)) {
                self.load_icon(ui.ctx(), tx, pack);
            }
        }
        self.show_private_dialog(ui, artwork, tx, root);
    }

    fn load_icon(&mut self, ctx: &egui::Context, tx: &mpsc::Sender<Event>, pack: LegacyFtbPack) {
        let key = pack.logo.clone();
        insert_icon_request(&mut self.icons, key, || {
            spawn_request(ctx, tx, move |id| {
                let result = ftb_legacy::pack_icon(&pack).map(|image| {
                    let thumb = image::imageops::thumbnail(&image, 128, 128);
                    (pack.logo, thumb)
                });
                Event::LegacyFtbBrowser(LegacyFtbBrowserEvent::Icon(id, result))
            })
        });
    }

    fn load_saved_codes(&mut self, ctx: &egui::Context, tx: &mpsc::Sender<Event>, root: &Path) {
        match ftb_legacy::read_private_codes(root) {
            Ok(codes) => {
                self.saved_codes_error = None;
                self.saved_codes_loaded = true;
                for code in codes {
                    self.fetch_private(ctx, tx, code);
                }
            }
            Err(error) => self.saved_codes_error = Some(format!("{error:#}")),
        }
    }

    fn fetch_private(&mut self, ctx: &egui::Context, tx: &mpsc::Sender<Event>, code: String) {
        let request_code = code.clone();
        let request = spawn_request(ctx, tx, move |id| {
            Event::LegacyFtbBrowser(LegacyFtbBrowserEvent::Private(
                id,
                ftb_legacy::fetch_private(&request_code),
            ))
        });
        self.private_requests.insert(code, request);
    }

    fn private_controls(&mut self, ui: &mut Ui, tx: &mpsc::Sender<Event>, root: &Path) {
        if let Some(error) = &self.saved_codes_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            if ui.button(tr("Retry reading saved codes")).clicked() {
                self.load_saved_codes(ui.ctx(), tx, root);
            }
        }
        if self.private_dialog.is_none()
            && let Some(error) = &self.private_action_error
        {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let removable = self
            .selected
            .as_ref()
            .and_then(|selected| {
                self.private_packs
                    .iter()
                    .find(|pack| selected.matches(pack))
            })
            .and_then(|pack| {
                pack.private_code
                    .as_ref()
                    .map(|code| (code.clone(), pack.name.clone()))
            });
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.saved_codes_loaded, egui::Button::new(tr("Add Pack")))
                .clicked()
            {
                self.private_action_error = None;
                self.private_dialog = Some(PrivateDialog::Add(String::new()));
            }
            if ui
                .add_enabled(removable.is_some(), egui::Button::new(tr("Remove Pack")))
                .clicked()
                && let Some((code, pack_name)) = removable
            {
                self.private_action_error = None;
                self.private_dialog = Some(PrivateDialog::Remove {
                    code,
                    pack_name: Some(pack_name),
                    msg_state: MessageBoxState::default(),
                });
            }
        });
        let mut retry_code: Option<String> = None;
        let mut remove_code: Option<String> = None;
        for (index, (code, _)) in self
            .private_requests
            .iter()
            .filter(|(_, request)| matches!(request, Request::Failed(_)))
            .enumerate()
        {
            ui.push_id(index, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        "Failed to download private pack information.",
                    );
                    if ui.button(tr("Retry")).clicked() {
                        retry_code = Some(code.clone());
                    }
                    if ui.button(tr("Remove code")).clicked() {
                        remove_code = Some(code.clone());
                    }
                })
            });
        }
        if let Some(code) = retry_code {
            self.fetch_private(ui.ctx(), tx, code);
        }
        if let Some(code) = remove_code {
            self.private_action_error = None;
            self.private_dialog = Some(PrivateDialog::Remove {
                code,
                pack_name: None,
                msg_state: MessageBoxState::default(),
            });
        }
    }

    fn show_private_dialog(
        &mut self,
        ui: &mut Ui,
        artwork: &mut Artwork,
        tx: &mpsc::Sender<Event>,
        root: &Path,
    ) {
        let Some(mut dialog) = self.private_dialog.take() else {
            return;
        };
        let parent_enabled = ui.is_enabled();
        match &mut dialog {
            PrivateDialog::Remove {
                code,
                pack_name,
                msg_state,
            } => {
                let question = match pack_name {
                    Some(name) => format!("Are you sure you want to remove pack {name}?"),
                    None => {
                        "Remove this saved code for the private pack that failed to load?".into()
                    }
                };
                let spec = MessageBoxSpec::question(
                    "legacy_ftb_private_code",
                    "Remove pack",
                    question,
                )
                .with_buttons([MessageButton::yes(), MessageButton::no()])
                .with_default("no");
                match show_embedded_message_modal_with_enabled(
                    ui.ctx(),
                    artwork,
                    root,
                    &spec,
                    msg_state,
                    parent_enabled,
                ) {
                    MessageBoxResult::Pending => {
                        self.private_dialog = Some(dialog);
                    }
                    MessageBoxResult::Triggered("yes") => {
                        let code = code.clone();
                        self.private_action_error =
                            self.remove_code(root, &code).err().map(|e| format!("{e:#}"));
                    }
                    MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {
                        self.private_action_error = None;
                    }
                }
            }
            PrivateDialog::Add(code) => {
                let modal_id = egui::Id::new("legacy_ftb_private_code");
                let modal = super::widgets::show_modal_with_enabled(
                    ui.ctx(),
                    modal_id,
                    egui::Modal::default_area(modal_id).interactable(parent_enabled),
                    None,
                    None,
                    parent_enabled,
                    |ui| {
                        if !parent_enabled {
                            ui.disable();
                        }
                        ui.heading(tr("Add FTB pack"));
                        ui.label(tr("Enter pack code:"));
                        let response = ui.add(egui::TextEdit::singleline(code).password(true));
                        let can_accept = !code.trim().is_empty();
                        let enter = parent_enabled
                            && response.lost_focus()
                            && ui.input(|input| input.key_pressed(egui::Key::Enter));
                        if let Some(error) = &self.private_action_error {
                            ui.colored_label(ui.visuals().error_fg_color, error);
                        }
                        super::dialog_buttons(ui, |ui| {
                            (
                                ui.add_enabled(can_accept, egui::Button::new(tr("OK")))
                                    .clicked()
                                    || (can_accept && enter),
                                ui.button(tr("Cancel")).clicked(),
                            )
                        })
                    },
                );
                let (accept, cancel) = modal.inner;
                if parent_enabled && accept {
                    let result = match &dialog {
                        PrivateDialog::Add(code) => self.add_code(ui.ctx(), tx, root, code.trim()),
                        PrivateDialog::Remove { .. } => unreachable!(),
                    };
                    self.private_action_error = result.err().map(|error| format!("{error:#}"));
                    if self.private_action_error.is_some() {
                        self.private_dialog = Some(dialog);
                    }
                } else if !(parent_enabled
                    && (cancel || super::widgets::dialog_escape(ui.ctx(), &modal)))
                {
                    self.private_dialog = Some(dialog);
                } else {
                    self.private_action_error = None;
                }
            }
        }
    }

    fn add_code(
        &mut self,
        ctx: &egui::Context,
        tx: &mpsc::Sender<Event>,
        root: &Path,
        code: &str,
    ) -> Result<()> {
        let mut codes = self
            .private_requests
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>();
        if codes.insert(code.to_owned()) {
            ftb_legacy::write_private_codes(root, &codes)?;
        }
        if !matches!(
            self.private_requests.get(code),
            Some(Request::Loading(_) | Request::Ready(()))
        ) {
            self.fetch_private(ctx, tx, code.to_owned());
        }
        Ok(())
    }

    fn remove_code(&mut self, root: &Path, code: &str) -> Result<()> {
        let mut codes = self
            .private_requests
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>();
        codes.remove(code);
        ftb_legacy::write_private_codes(root, &codes)?;
        self.private_requests.remove(code);
        self.private_packs
            .retain(|pack| pack.private_code.as_deref() != Some(code));
        if self
            .selected
            .as_ref()
            .is_some_and(|pack| pack.private_code.as_deref() == Some(code))
        {
            self.selected = None;
            self.release = 0;
        }
        Ok(())
    }
}

fn active_packs<'a>(
    catalog: &'a Request<LegacyFtbLists>,
    private: &'a [LegacyFtbPack],
    kind: LegacyFtbKind,
) -> &'a [LegacyFtbPack] {
    match kind {
        LegacyFtbKind::Public => catalog
            .ready()
            .map(|lists| lists.public.as_slice())
            .unwrap_or_default(),
        LegacyFtbKind::ThirdParty => catalog
            .ready()
            .map(|lists| lists.third_party.as_slice())
            .unwrap_or_default(),
        LegacyFtbKind::Private => private,
    }
}

fn show_description(ui: &mut Ui, pack: &LegacyFtbPack) {
    ui.strong(&pack.name);
    if !pack.author.is_empty() {
        ui.label(tr_args("Pack by %1", &[&pack.author]));
    }
    if !pack.minecraft.is_empty() {
        ui.label(tr_args("Minecraft %1", &[&pack.minecraft]));
    }
    if pack.broken {
        ui.colored_label(
            ui.visuals().error_fg_color,
            "This pack has no installable version.",
        );
    }
    if !pack.description.is_empty() {
        ui.add_space(6.0);
        super::rich_text::render(ui, &pack.description);
    }
    for item in pack.mods.iter().filter(|item| !item.trim().is_empty()) {
        ui.label(format!("• {}", plain_html(item)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_private_responses_do_not_replace_the_active_request() {
        let ctx = egui::Context::default();
        let mut browser = LegacyFtbBrowser {
            active: LegacyFtbKind::Private,
            ..LegacyFtbBrowser::default()
        };
        browser
            .private_requests
            .insert("fixture-code".into(), Request::Loading(42));
        let pack = fixture_pack("fixture-code");
        browser.apply_event(LegacyFtbBrowserEvent::Private(41, Ok(vec![pack.clone()])), &ctx);
        assert!(browser.private_packs.is_empty());
        browser.apply_event(LegacyFtbBrowserEvent::Private(42, Ok(vec![pack.clone()])), &ctx);
        browser.selected = Some(SelectedPack::new(&pack));
        assert_eq!(
            browser
                .install_selection()
                .map(|(pack, version)| (pack.name.as_str(), version)),
            Some(("Fixture pack", "1.0"))
        );
        browser.release = 1;
        assert_eq!(
            browser.install_selection().map(|(_, version)| version),
            Some("1.1")
        );
        browser.apply_event(
            LegacyFtbBrowserEvent::Private(42, Err(anyhow::anyhow!("late failure"))),
            &ctx,
        );
        assert!(browser.private_dialog.is_none());
        assert_eq!(browser.private_packs.len(), 1);
    }

    #[test]
    fn removing_saved_code_keeps_other_codes_and_ignores_inflight_response() -> Result<()> {
        let ctx = egui::Context::default();
        let root = tempfile::tempdir()?;
        let mut browser = LegacyFtbBrowser {
            active: LegacyFtbKind::Private,
            ..LegacyFtbBrowser::default()
        };
        browser
            .private_requests
            .insert("fixture-private".into(), Request::Loading(11));
        browser
            .private_requests
            .insert("keep-code".into(), Request::Ready(()));
        ftb_legacy::write_private_codes(
            root.path(),
            &browser.private_requests.keys().cloned().collect(),
        )?;
        let pack = fixture_pack("fixture-private");
        browser.selected = Some(SelectedPack::new(&pack));
        browser.private_packs.push(pack.clone());
        browser.remove_code(root.path(), "fixture-private")?;
        browser.apply_event(LegacyFtbBrowserEvent::Private(11, Ok(vec![pack])), &ctx);
        assert!(browser.install_selection().is_none());
        assert!(browser.private_packs.is_empty());
        let codes = ftb_legacy::read_private_codes(root.path())?;
        assert_eq!(codes, BTreeSet::from(["keep-code".into()]));
        Ok(())
    }

    #[test]
    fn private_failure_uses_a_code_safe_confirmation() {
        let ctx = egui::Context::default();
        let mut browser = LegacyFtbBrowser::default();
        browser
            .private_requests
            .insert("fixture-secret".into(), Request::Loading(1));
        browser.apply_event(
            LegacyFtbBrowserEvent::Private(1, Err(anyhow::anyhow!("fixture-secret network URL"))),
            &ctx,
        );
        let Some(Request::Failed(error)) = browser.private_requests.get("fixture-secret") else {
            panic!("Expected failed request")
        };
        assert!(!error.contains("fixture-secret"));
        assert!(matches!(
            browser.private_dialog,
            Some(PrivateDialog::Remove {
                pack_name: None,
                ..
            })
        ));
    }

    #[test]
    fn remove_pack_modal_defaults_to_no_and_yes_deletes_saved_code() -> Result<()> {
        let root = tempfile::tempdir()?;
        ftb_legacy::write_private_codes(root.path(), &BTreeSet::from(["secret-code".into()]))?;
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut artwork = Artwork::new(&ctx);
        let (tx, _rx) = mpsc::channel();
        let pack = fixture_pack("secret-code");
        let mut browser = LegacyFtbBrowser {
            catalog: Request::Ready(ftb_legacy::LegacyFtbLists {
                public: Vec::new(),
                third_party: Vec::new(),
            }),
            active: LegacyFtbKind::Private,
            saved_codes_loaded: true,
            selected: Some(SelectedPack::new(&pack)),
            private_packs: vec![pack],
            ..LegacyFtbBrowser::default()
        };
        browser
            .private_requests
            .insert("secret-code".into(), Request::Ready(()));

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut sim_time = 1.0_f64;
        let mut render = |browser: &mut LegacyFtbBrowser, events: Vec<egui::Event>| {
            sim_time += if events.is_empty() { 1.0 } else { 0.02 };
            let mut query = String::new();
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    time: Some(sim_time),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        browser.show(ui, &mut artwork, &tx, root.path(), &mut query, 520.0);
                    });
                },
            )
        };
        let label_pos = |out: &egui::FullOutput, needle: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == needle => {
                    Some(t.pos + t.galley.rect.center().to_vec2())
                }
                _ => None,
            })
        };
        let click = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let key = |k, pressed| egui::Event::Key {
            key: k,
            physical_key: Some(k),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };

        let _ = render(&mut browser, vec![]);
        let out = render(&mut browser, vec![]);
        let remove_pos = label_pos(&out, "Remove Pack").expect("Missing Remove Pack button");
        let _ = render(
            &mut browser,
            vec![egui::Event::PointerMoved(remove_pos), click(remove_pos, true)],
        );
        let _ = render(&mut browser, vec![click(remove_pos, false)]);
        let _ = render(&mut browser, vec![]);
        let confirm = render(&mut browser, vec![]);
        assert!(label_pos(&confirm, "Are you sure you want to remove pack Fixture pack?").is_some());
        assert!(label_pos(&confirm, "Yes").is_some());
        assert!(label_pos(&confirm, "No").is_some());

        // Default button is No: Enter dismisses modal without deleting saved code
        let _ = render(&mut browser, vec![key(egui::Key::Enter, true)]);
        let _ = render(&mut browser, vec![key(egui::Key::Enter, false)]);
        let after_enter = render(&mut browser, vec![]);
        assert!(label_pos(&after_enter, "Are you sure you want to remove pack Fixture pack?").is_none());
        assert_eq!(
            ftb_legacy::read_private_codes(root.path())?,
            BTreeSet::from(["secret-code".into()])
        );

        // Clicking Remove Pack then Yes deletes saved code
        let remove_pos = label_pos(&after_enter, "Remove Pack").expect("Missing Remove Pack button");
        let _ = render(
            &mut browser,
            vec![egui::Event::PointerMoved(remove_pos), click(remove_pos, true)],
        );
        let _ = render(&mut browser, vec![click(remove_pos, false)]);
        let _ = render(&mut browser, vec![]);
        let confirm = render(&mut browser, vec![]);
        let yes_pos = label_pos(&confirm, "Yes").expect("Missing Yes button");
        let _ = render(
            &mut browser,
            vec![egui::Event::PointerMoved(yes_pos), click(yes_pos, true)],
        );
        let _ = render(&mut browser, vec![click(yes_pos, false)]);
        assert!(ftb_legacy::read_private_codes(root.path())?.is_empty());
        assert!(browser.private_packs.is_empty());
        Ok(())
    }

    pub(super) fn fixture_pack(code: &str) -> LegacyFtbPack {
        LegacyFtbPack {
            name: "Fixture pack".into(),
            description: "Example".into(),
            author: String::new(),
            minecraft: "1.7.10".into(),
            logo: String::new(),
            directory: "Example".into(),
            archive: "Example.zip".into(),
            mods: Vec::new(),
            versions: vec!["1.0".into(), "1.1".into()],
            kind: LegacyFtbKind::Private,
            private_code: Some(code.into()),
            broken: false,
        }
    }
}
