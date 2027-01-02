use super::message_box::{
    MessageBoxResult, MessageBoxSpec, MessageBoxState, MessageButton,
    show_embedded_message_modal_with_enabled,
};
use super::modpack_browser::{Request, spawn_request};
use super::modpack_install::{
    FlameUpdate, FlameUpdateSource, ModrinthUpdate, ModrinthUpdateSource,
};
use super::progress_dialog::{ProgressDialogUiState, network_job_failed_decision};
use super::widgets;
use super::{Context, Event, Instance, Launcher, Result, Ui, egui, mpsc};
use crate::curseforge::{CurseForgeClient, FlameFilters};
use crate::instances::{ManagedPack, Store};
use crate::modrinth;
use crate::system::progress::{FailedTransferInfo, RetryDecision, RetryDialogState, TaskProgress};
use crate::ui::localization::{tr, tr_args};
use eframe::egui::{Align, Layout, RichText, vec2};

pub(super) enum ManagedPackEvent {
    Versions(u64, Result<Vec<ManagedRelease>>),
    Changelog(u64, Result<String>),
}

pub(super) struct ManagedRelease {
    id: String,
    name: String,
    display_name: String,
    changelog: Option<String>,
    modrinth_archive: Option<modrinth::PackArchive>,
}

pub(super) enum PackUpdateDispatch {
    Modrinth(ModrinthUpdate),
    CurseForge(FlameUpdate),
}

pub(super) enum ManagedPackAction {
    None,
    Dispatch(Box<PackUpdateDispatch>),
    InvalidUrl,
}

enum PendingSource {
    Modrinth(ModrinthUpdateSource),
    CurseForge(FlameUpdateSource),
}

struct UpdateReview {
    source: PendingSource,
    keep_saves: bool,
    missing_index_prompt: bool,
    state: MessageBoxState,
}

struct ManagedPageLayout {
    size: egui::Vec2,
    ready_to_update: bool,
}

pub(super) struct ManagedPackEditor {
    pack: ManagedPack,
    url: String,
    versions: Request<Vec<ManagedRelease>>,
    changelog: Request<String>,
    selected: usize,
    pending_update: Option<UpdateReview>,
    override_url: Option<String>,
    attempts: u32,
    retry: Option<(RetryDialogState, ProgressDialogUiState)>,
}

impl ManagedPackEditor {
    #[cfg(test)]
    pub(super) fn seed_empty_versions(&mut self) {
        self.versions = Request::Ready(vec![]);
    }

    pub(super) fn provider(&self) -> &str {
        &self.pack.provider
    }

    pub(super) fn pack_version_name(&self) -> &str {
        &self.pack.version_name
    }

    pub(super) fn open(instance: &Instance) -> Result<Option<Self>> {
        Ok(instance
            .managed_pack()?
            .filter(|pack| matches!(pack.provider.as_str(), "modrinth" | "flame"))
            .map(|pack| Self {
                url: pack.local_url.clone(),
                pack,
                versions: Request::Idle,
                changelog: Request::Idle,
                selected: 0,
                pending_update: None,
                override_url: None,
                attempts: 0,
                retry: None,
            }))
    }

    pub(super) fn receive(&mut self, event: ManagedPackEvent) {
        match event {
            ManagedPackEvent::Versions(id, result) => {
                if !matches!(self.versions, Request::Loading(active) if active == id) {
                    return;
                }
                self.versions.receive(id, result);
                if self.pack.provider == "modrinth"
                    && let Request::Failed(error) = &self.versions
                    && let Ok(url) = modrinth::managed_pack_versions_url(&self.pack.project_id)
                {
                    let prompt = RetryDialogState {
                        id,
                        job_name: tr("Versions").into_owned(),
                        attempt: self.attempts,
                        total_requests: 1,
                        failed_requests: vec![FailedTransferInfo {
                            url,
                            error: error.clone(),
                        }]
                        .into(),
                        decision: RetryDecision::Pending,
                    };
                    self.retry = Some((prompt, ProgressDialogUiState::new(TaskProgress::noop())));
                }
            }
            ManagedPackEvent::Changelog(id, result) => self.changelog.receive(id, result),
        }
    }

    fn show_page_1_to_1(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        store: &Store,
        tx: &mpsc::Sender<Event>,
        client: impl Fn() -> Result<CurseForgeClient>,
        artwork: &mut super::Artwork,
        layout: ManagedPageLayout,
    ) -> Result<ManagedPackAction> {
        let ManagedPageLayout {
            size,
            ready_to_update,
        } = layout;
        let (width, height) = (size.x, size.y);
        let is_modrinth = self.pack.provider == "modrinth";
        let is_local = self.pack.project_id.is_empty();
        let provider_label = if is_modrinth {
            "Modrinth"
        } else {
            "CurseForge"
        };
        let mut trigger_reload = matches!(self.versions, Request::Idle) && !is_local;
        let mut picked: Option<PendingSource> = None;
        let mut invalid_url = false;

        let top_y = ui.cursor().top();
        // 1. Upstream "Pack Information" QGroupBox (left-aligned QFormLayout rows)
        widgets::settings_group_box(ui, "Pack Information", |ui| {
            let pack_name = if is_local {
                instance.name.as_str()
            } else if !self.pack.name.is_empty() {
                self.pack.name.as_str()
            } else {
                instance.name.as_str()
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(tr("Pack Name:"));
                ui.add(egui::Label::new(RichText::new(pack_name).strong()).truncate());
            });
            if !is_local {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(tr("Current version:"));
                    ui.add(egui::Label::new(&self.pack.version_name).truncate());
                });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.label(tr("Provider information:"));
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let link = if is_modrinth
                            && self
                                .pack
                                .project_id
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric())
                        {
                            Some(format!("https://modrinth.com/mod/{}", self.pack.project_id))
                        } else if !is_modrinth && self.pack.project_id.parse::<u32>().is_ok() {
                            Some(format!(
                                "https://www.curseforge.com/projects/{}",
                                self.pack.project_id
                            ))
                        } else {
                            None
                        };
                        ui.label(tr("Website:"));
                        if let Some(link) = link {
                            ui.hyperlink_to(provider_label, link);
                        } else {
                            ui.label(provider_label);
                        }
                        ui.label("|");
                        ui.label(tr_args("Pack ID: %1", &[&self.pack.project_id]));
                        ui.label("|");
                        ui.label(tr_args("Version ID: %1", &[&self.pack.version_id]));
                    });
                });
            }
        });

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        // 2. Upstream action row:
        // "Update to version:" | comboBox / urlLine | "Update Pack" | "Update From File" | "Update From URL"
        let mut save_url_err: Option<anyhow::Error> = None;
        ui.allocate_ui_with_layout(
            vec2(width, 26.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_width(width);
                ui.set_max_width(width);
                ui.spacing_mut().item_spacing.x = 6.0;
                let control_label = ui.label(tr(if is_local {
                    "URL:"
                } else {
                    "Update to version:"
                }));

                let file_btn_w = 112.0;
                let url_btn_w = if is_local { 0.0 } else { 112.0 };
                let update_label = match &self.versions {
                    Request::Idle | Request::Loading(_) if !is_local => "Fetching versions...",
                    Request::Failed(_) => "Cannot update!",
                    _ => "Update Pack",
                };
                let update_btn_w = if update_label == "Update Pack" {
                    96.0
                } else {
                    138.0
                };
                let gap_total = if is_local { 18.0 } else { 24.0 };
                let used_right = file_btn_w + url_btn_w + update_btn_w + gap_total;
                let control_w = (ui.available_width() - used_right).max(120.0);

                if is_local {
                    let edit = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.url)
                                .hint_text("https://…")
                                .desired_width(control_w),
                        )
                        .labelled_by(control_label.id);
                    if (edit.lost_focus()
                        || (edit.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))))
                        && self.url != self.pack.local_url
                    {
                        if let Err(err) = store.set_managed_pack_url(instance, &self.url) {
                            save_url_err = Some(err);
                        } else {
                            self.pack.local_url.clone_from(&self.url);
                        }
                    }
                    let valid_url = update_url(&self.url);
                    if ui
                        .add_enabled(
                            ready_to_update && !self.url.trim().is_empty(),
                            egui::Button::new(tr("Update Pack")).min_size(vec2(update_btn_w, 24.0)),
                        )
                        .clicked()
                    {
                        if let Some(u) = valid_url {
                            picked = Some(if is_modrinth {
                                PendingSource::Modrinth(ModrinthUpdateSource::Url(u))
                            } else {
                                PendingSource::CurseForge(FlameUpdateSource::Url(u))
                            });
                        } else {
                            invalid_url = true;
                        }
                    }
                } else {
                    let label_for = |version: &ManagedRelease| {
                        let current = version.id == self.pack.version_id
                            || (self.pack.version_id.is_empty()
                                && is_modrinth
                                && version.name == self.pack.version_name);
                        if current {
                            format!("{} (Current)", version.display_name)
                        } else {
                            version.display_name.clone()
                        }
                    };
                    match &self.versions {
                        Request::Idle | Request::Loading(_) => {
                            ui.add_enabled_ui(false, |ui| {
                                egui::ComboBox::from_id_salt("managed_pack_versions_combo")
                                    .width(control_w)
                                    .selected_text("")
                                    .show_ui(ui, |_| {});
                            });
                        }
                        Request::Failed(_) => {
                            ui.add_enabled_ui(false, |ui| {
                                egui::ComboBox::from_id_salt("managed_pack_versions_combo")
                                    .width(control_w)
                                    .selected_text(tr("Failed to search for available versions."))
                                    .show_ui(ui, |_| {});
                            });
                        }
                        Request::Ready(versions) if versions.is_empty() => {
                            ui.add_enabled_ui(false, |ui| {
                                egui::ComboBox::from_id_salt("managed_pack_versions_combo")
                                    .width(control_w)
                                    .selected_text(tr("No versions available"))
                                    .show_ui(ui, |_| {});
                            });
                        }
                        Request::Ready(versions) => {
                            if self.selected >= versions.len() {
                                self.selected = 0;
                            }
                            egui::ComboBox::from_id_salt("managed_pack_versions_combo")
                                .width(control_w)
                                .selected_text(label_for(&versions[self.selected]))
                                .truncate()
                                .show_ui(ui, |ui| {
                                    for (index, version) in versions.iter().enumerate() {
                                        ui.selectable_value(
                                            &mut self.selected,
                                            index,
                                            label_for(version),
                                        );
                                    }
                                });
                        }
                    }

                    let release_ready = if is_modrinth {
                        self.versions
                            .ready()
                            .and_then(|v| v.get(self.selected))
                            .and_then(|r| r.modrinth_archive.as_ref())
                            .is_some()
                    } else {
                        self.versions
                            .ready()
                            .and_then(|v| v.get(self.selected))
                            .and_then(|r| r.id.parse::<u32>().ok())
                            .is_some()
                            && self.pack.project_id.parse::<u32>().is_ok()
                    };
                    if ui
                        .add_enabled(
                            ready_to_update && release_ready,
                            egui::Button::new(tr(update_label)).min_size(vec2(update_btn_w, 24.0)),
                        )
                        .clicked()
                        && let Some(release) =
                            self.versions.ready().and_then(|v| v.get(self.selected))
                    {
                        if is_modrinth {
                            if let Some(archive) = &release.modrinth_archive {
                                picked =
                                    Some(PendingSource::Modrinth(ModrinthUpdateSource::Release {
                                        archive: archive.clone(),
                                        id: release.id.clone(),
                                        name: release.name.clone(),
                                    }));
                            }
                        } else if let (Ok(project_id), Ok(file_id)) = (
                            self.pack.project_id.parse::<u32>(),
                            release.id.parse::<u32>(),
                        ) {
                            picked = Some(PendingSource::CurseForge(FlameUpdateSource::Release {
                                project_id,
                                file_id,
                            }));
                        }
                    }
                }

                if ui
                    .add_enabled(
                        ready_to_update,
                        egui::Button::new(tr("Update From File")).min_size(vec2(file_btn_w, 24.0)),
                    )
                    .clicked()
                {
                    let dialog = if is_modrinth {
                        rfd::FileDialog::new().add_filter("Modrinth pack", &["mrpack", "zip"])
                    } else {
                        rfd::FileDialog::new().add_filter("CurseForge pack", &["zip"])
                    };
                    if let Some(path) = dialog
                        .set_title(tr("Choose update file").as_ref())
                        .pick_file()
                    {
                        self.override_url = None;
                        picked = Some(if is_modrinth {
                            PendingSource::Modrinth(ModrinthUpdateSource::File(path))
                        } else {
                            PendingSource::CurseForge(FlameUpdateSource::File(path))
                        });
                    }
                }

                if !is_local
                    && ui
                        .add_enabled(
                            ready_to_update,
                            egui::Button::new(tr("Update From URL"))
                                .min_size(vec2(url_btn_w, 24.0)),
                        )
                        .clicked()
                {
                    self.override_url = Some(String::new());
                }
            },
        );
        if let Some(err) = save_url_err {
            return Err(err);
        }

        let mut dispatched: Option<PackUpdateDispatch> = None;
        if let Some(draft) = &mut self.override_url {
            if ui.is_enabled() {
                let modal = egui::Modal::new(Id::new("pack_update_url")).show(ui.ctx(), |ui| {
                    ui.set_width(390.0);
                    ui.heading(tr("Update from URL"));
                    ui.label(tr("Enter the download URL of the modpack file:"));
                    let field = ui
                        .add(egui::TextEdit::singleline(draft).desired_width(ui.available_width()));
                    if !ui.memory(|m| m.focused().is_some()) {
                        field.request_focus();
                    }
                    let enter = super::pressed_enter(ui, &field);
                    super::dialog_buttons(ui, |ui| {
                        (
                            ui.button(tr("OK")).clicked() || enter,
                            ui.button(tr("Cancel")).clicked(),
                        )
                    })
                });
                let (ok, cancel) = modal.inner;
                if cancel || super::dialog_escape(ui.ctx(), &modal) {
                    self.override_url = None;
                } else if ok {
                    let value = self.override_url.take().unwrap_or_default();
                    if !value.trim().is_empty() {
                        if let Some(url) = update_url(&value) {
                            picked = Some(if is_modrinth {
                                PendingSource::Modrinth(ModrinthUpdateSource::Url(url))
                            } else {
                                PendingSource::CurseForge(FlameUpdateSource::Url(url))
                            });
                        } else {
                            invalid_url = true;
                        }
                    }
                }
            }
        } else if let Some(review) = &mut self.pending_update {
            let spec = if review.missing_index_prompt {
                MessageBoxSpec::warning("managed_missing_index", "No index file.",
                    "We couldn't find a suitable index file for the older version. This may cause some of the files to be duplicated. Do you want to continue?")
                    .with_buttons([MessageButton::ok(), MessageButton::cancel()])
                    .with_default("cancel")
            } else {
                let name = match &review.source {
                    PendingSource::Modrinth(ModrinthUpdateSource::Release { name, .. }) => {
                        Some(name.as_str())
                    }
                    PendingSource::CurseForge(FlameUpdateSource::Release { .. }) => self
                        .versions
                        .ready()
                        .and_then(|versions| versions.get(self.selected))
                        .map(|v| v.name.as_str()),
                    _ => None,
                };
                let message = match name {
                    Some(version) => tr_args("You are about to update the modpack to version \"%1\".\nIrreversible changes may be made to the instance's files.\nAs such, it is strongly recommended to create a backup copy of the instance.\n\nAre you sure?", &[version]),
                    None => tr("You are about to update the modpack to a new version.\nIrreversible changes may be made to the instance's files.\nAs such, it is strongly recommended to create a backup copy of the instance.\n\nAre you sure?").into_owned(),
                };
                MessageBoxSpec::warning("managed_confirm_update", "Confirm Update", message)
                    .with_buttons([MessageButton::yes(), MessageButton::no()])
                    .with_default("no")
                    .with_checkbox("Keep existing saves")
            };
            let response = show_embedded_message_modal_with_enabled(
                ui.ctx(),
                artwork,
                &store.root,
                &spec,
                &mut review.state,
                ui.is_enabled() && ready_to_update,
            );
            match response {
                MessageBoxResult::Pending => {}
                MessageBoxResult::Triggered("yes" | "ok") if ready_to_update => {
                    if !review.missing_index_prompt {
                        review.keep_saves = review.state.checked;
                    }
                    if !review.missing_index_prompt
                        && is_modrinth
                        && !instance.path.join("mrpack/modrinth.index.json").is_file()
                    {
                        review.missing_index_prompt = true;
                        review.state = MessageBoxState::default();
                    } else if let Some(done) = self.pending_update.take() {
                        dispatched = Some(match done.source {
                            PendingSource::Modrinth(src) => {
                                PackUpdateDispatch::Modrinth(ModrinthUpdate {
                                    instance: instance.clone(),
                                    project_id: self.pack.project_id.clone(),
                                    source: src,
                                    keep_saves: done.keep_saves,
                                    allow_missing_index: done.missing_index_prompt,
                                })
                            }
                            PendingSource::CurseForge(src) => {
                                PackUpdateDispatch::CurseForge(FlameUpdate {
                                    instance: instance.clone(),
                                    project_id: self.pack.project_id.parse::<u32>().ok(),
                                    source: src,
                                    keep_saves: done.keep_saves,
                                })
                            }
                        });
                    }
                }
                _ => self.pending_update = None,
            }
        } else if let Some((prompt, state)) = &mut self.retry
            && ui.is_enabled()
            && let Some(decision) = network_job_failed_decision(ui.ctx(), state, prompt, true)
        {
            self.retry = None;
            trigger_reload = decision == RetryDecision::Retry;
            if !trigger_reload {
                self.attempts = 0;
            }
        }

        if let Some(source) = picked {
            self.pending_update = Some(UpdateReview {
                source,
                keep_saves: true,
                missing_index_prompt: false,
                state: MessageBoxState {
                    checked: true,
                    ..Default::default()
                },
            });
        }

        ui.add_space(4.0);
        let reload_failed = !is_local && matches!(self.versions, Request::Failed(_));
        let bottom_btn_h = if reload_failed { 30.0 } else { 0.0 };
        let used_h = (ui.cursor().top() - top_y).max(0.0);
        let changelog_h = (height - used_h - bottom_btn_h).max(110.0);

        // 3. Expanding "Changelog" QGroupBox
        widgets::settings_group_box(ui, "Changelog", |ui| {
            let inner_h = (changelog_h - 34.0).max(70.0);
            let inner_w = ui.available_width().max(120.0);
            ui.allocate_ui_with_layout(
                vec2(inner_w, inner_h),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_min_size(vec2(inner_w, inner_h));
                    ui.set_max_size(vec2(inner_w, inner_h));
                    ui.shrink_clip_rect(ui.max_rect());
                    egui::ScrollArea::vertical()
                        .id_salt(("managed_pack_changelog", &instance.id))
                        .auto_shrink([false, false])
                        .min_scrolled_height(inner_h)
                        .max_height(inner_h)
                        .show(ui, |ui| {
                            let content_w = (ui.available_width() - 12.0).max(100.0);
                            ui.set_width(content_w);
                            ui.set_max_width(content_w);
                            if is_local {
                                ui.label(tr_args(
                                    "This is a local modpack.\nThis can be updated either using a file in %1 format or an URL.\nDo not use a different format than the one mentioned as it may break the instance.\nMake sure you also trust the URL.",
                                    &[provider_label],
                                ));
                                return;
                            }
                            match &self.versions {
                                Request::Idle | Request::Loading(_) => {
                                    ui.horizontal(|ui| {
                                        ui.spinner();
                                        ui.label(tr("Fetching changelogs…"));
                                    });
                                }
                                Request::Failed(error) => {
                                    ui.colored_label(
                                        ui.visuals().error_fg_color,
                                        format!("Failed to fetch modpack versions: {error}"),
                                    );
                                }
                                Request::Ready(versions) if versions.is_empty() => {
                                    ui.label(tr("No changelog available for this version!"));
                                }
                                Request::Ready(versions) => {
                                    let sel_idx = self.selected.min(versions.len() - 1);
                                    if is_modrinth {
                                        if let Some(changelog) = versions[sel_idx]
                                            .changelog
                                            .as_deref()
                                            .filter(|t| !t.trim().is_empty())
                                        {
                                            super::rich_text::render(ui, changelog);
                                        } else {
                                            ui.label(tr("No changelog available for this version!"));
                                        }
                                    } else {
                                        let cur_id = versions[sel_idx].id.clone();
                                        if !ui.is_sizing_pass() && matches!(self.changelog, Request::Idle)
                                            && let (Ok(pid), Ok(fid)) = (
                                                self.pack.project_id.parse::<u32>(),
                                                cur_id.parse::<u32>(),
                                            )
                                        {
                                            let c = client();
                                            self.changelog = spawn_request(ui.ctx(), tx, move |id| {
                                                let res = c.and_then(|cl| cl.pack_changelog(pid, fid));
                                                Event::ManagedPack(ManagedPackEvent::Changelog(id, res))
                                            });
                                        }
                                        match &self.changelog {
                                            Request::Ready(changelog) if !changelog.trim().is_empty() => {
                                                super::rich_text::render(ui, changelog);
                                            }
                                            Request::Ready(_) => {
                                                ui.label(tr("No changelog available for this version!"));
                                            }
                                            Request::Failed(err) => {
                                                ui.label(tr("Failed to request changelog data for this modpack."))
                                                    .on_hover_text(err);
                                            }
                                            _ => {
                                                ui.horizontal(|ui| {
                                                    ui.spinner();
                                                    ui.label(tr("Loading changelog…"));
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                        });
                },
            );
        });

        if !is_modrinth
            && let Request::Ready(versions) = &self.versions
            && !versions.is_empty()
        {
            let sel_idx = self.selected.min(versions.len() - 1);
            let prev_id = ui.data(|d| d.get_temp::<String>(Id::new(("cf_last_ver", &instance.id))));
            let cur_id = versions[sel_idx].id.clone();
            if prev_id.as_deref() != Some(cur_id.as_str()) {
                ui.data_mut(|d| {
                    d.insert_temp(Id::new(("cf_last_ver", &instance.id)), cur_id.clone());
                });
                if !ui.is_sizing_pass()
                    && let (Ok(pid), Ok(fid)) =
                        (self.pack.project_id.parse::<u32>(), cur_id.parse::<u32>())
                {
                    let c = client();
                    self.changelog = spawn_request(ui.ctx(), tx, move |id| {
                        let res = c.and_then(|cl| cl.pack_changelog(pid, fid));
                        Event::ManagedPack(ManagedPackEvent::Changelog(id, res))
                    });
                }
            }
        }

        if reload_failed {
            ui.add_space(4.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(tr("Reload page")).clicked() {
                    trigger_reload = true;
                }
            });
        }

        if trigger_reload && !ui.is_sizing_pass() {
            self.load_versions(ui.ctx(), tx, (!is_modrinth).then(client));
        }
        Ok(if let Some(dispatch) = dispatched {
            ManagedPackAction::Dispatch(Box::new(dispatch))
        } else if invalid_url {
            ManagedPackAction::InvalidUrl
        } else {
            ManagedPackAction::None
        })
    }

    fn load_versions(
        &mut self,
        ctx: &Context,
        tx: &mpsc::Sender<Event>,
        client: Option<Result<CurseForgeClient>>,
    ) {
        if !matches!(self.versions, Request::Failed(_)) {
            self.attempts = 0;
        }
        self.attempts = self.attempts.saturating_add(1);
        self.retry = None;
        let project = self.pack.project_id.clone();
        self.changelog = Request::Idle;
        self.versions = spawn_request(ctx, tx, move |id| {
            let result = (|| -> Result<Vec<ManagedRelease>> {
                if let Some(client) = client {
                    Ok(client?
                        .pack_versions(project.parse()?, &FlameFilters::default())?
                        .into_iter()
                        .map(|version| ManagedRelease {
                            id: version.id.to_string(),
                            name: version.name.clone(),
                            display_name: version.display_name(),
                            changelog: None,
                            modrinth_archive: None,
                        })
                        .collect())
                } else {
                    Ok(modrinth::managed_pack_versions(&project)?
                        .into_iter()
                        .map(|version| ManagedRelease {
                            display_name: version.display_name(),
                            id: version.id,
                            name: version.name,
                            changelog: version.changelog,
                            modrinth_archive: Some(version.archive),
                        })
                        .collect())
                }
            })();
            Event::ManagedPack(ManagedPackEvent::Versions(id, result))
        });
    }
}

use eframe::egui::Id;

impl Launcher {
    pub(super) fn managed_pack_page_framed(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        width: f32,
        height: f32,
    ) {
        let Some(mut editor) = self.managed_pack.take() else {
            return;
        };
        let playing =
            self.is_instance_running(instance) || self.instance_downloads.contains(&instance.id);
        let ready = self.modpack_install.is_none() && !playing;
        let result = editor.show_page_1_to_1(
            ui,
            instance,
            &self.store,
            &self.tx,
            || Self::curseforge_client_for(&self.preferences.flame_key_override),
            &mut self.artwork,
            ManagedPageLayout {
                size: vec2(width, height),
                ready_to_update: ready,
            },
        );
        self.managed_pack = Some(editor);
        match result {
            Ok(ManagedPackAction::Dispatch(update)) => match *update {
                PackUpdateDispatch::Modrinth(update) => {
                    self.start_modrinth_update(ui.ctx(), update)
                }
                PackUpdateDispatch::CurseForge(update) => self.start_flame_update(ui.ctx(), update),
            },
            Ok(ManagedPackAction::InvalidUrl) => {
                self.show_error_box(
                    "Invalid URL",
                    super::MessageBoxIcon::Critical,
                    "Please enter a valid HTTP(S) URL.",
                );
            }
            Ok(ManagedPackAction::None) => {}
            Err(error) => self.show_error(error),
        }
    }
}

fn update_url(input: &str) -> Option<reqwest::Url> {
    use crate::archive_input::ArchiveInput;
    match ArchiveInput::parse(input.trim().into()).ok()? {
        ArchiveInput::Remote(url) => Some(url),
        _ => None,
    }
}

pub(super) fn plain_html(input: &str) -> String {
    let input = input
        .replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("</p>", "\n");
    let mut text = String::new();
    let mut in_tag = false;
    for character in input.chars() {
        match character {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => text.push(character),
            _ => {}
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::instance_editor::{EditPage, NotesDraft};
    use eframe::egui::{self, Frame, Pos2};
    use std::fs;

    fn find_text_rect(output: &egui::FullOutput, needle: &str) -> Option<egui::Rect> {
        fn visit(shape: &egui::Shape, needle: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text.trim() == needle => {
                    Some(text.galley.rect.translate(text.pos.to_vec2()))
                }
                egui::Shape::Vec(items) => items.iter().find_map(|s| visit(s, needle)),
                _ => None,
            }
        }
        output.shapes.iter().find_map(|c| visit(&c.shape, needle))
    }

    fn count_texts_matching(
        output: &egui::FullOutput,
        pred: impl Fn(&str, egui::Rect) -> bool,
    ) -> usize {
        fn visit(shape: &egui::Shape, pred: &dyn Fn(&str, egui::Rect) -> bool, count: &mut usize) {
            match shape {
                egui::Shape::Text(text) => {
                    let rect = text.galley.rect.translate(text.pos.to_vec2());
                    if pred(&text.galley.job.text, rect) {
                        *count += 1;
                    }
                }
                egui::Shape::Vec(items) => {
                    for s in items {
                        visit(s, pred, count);
                    }
                }
                _ => {}
            }
        }
        let mut count = 0;
        for c in &output.shapes {
            visit(&c.shape, &pred, &mut count);
        }
        count
    }

    #[test]
    fn managed_pack_review_uses_two_independent_confirmations() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("Review", "", "1.21.1", "default")?;
        let path = instance.path.join("instance.cfg");
        let cfg = fs::read_to_string(&path)?
            + "\nManagedPack=true\nManagedPackType=modrinth\nManagedPackID=fixture\n";
        fs::write(&path, &cfg)?;
        let mut editor = ManagedPackEditor::open(&instance)?.unwrap();
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut art = super::super::Artwork::new(&ctx);
        let (tx, _rx) = mpsc::channel();
        let mut frame = |editor: &mut ManagedPackEditor, events| {
            let mut action = ManagedPackAction::None;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let result = editor
                            .show_page_1_to_1(
                                ui,
                                &instance,
                                &store,
                                &tx,
                                || unreachable!(),
                                &mut art,
                                ManagedPageLayout {
                                    size: vec2(940.0, 660.0),
                                    ready_to_update: true,
                                },
                            )
                            .unwrap();
                        if !matches!(result, ManagedPackAction::None) {
                            action = result;
                        }
                    });
                },
            );
            (output, action)
        };
        editor.versions = Request::Loading(13);
        editor.attempts = 2;
        assert!(find_text_rect(&frame(&mut editor, vec![]).0, "Fetching versions...").is_some());
        editor.receive(ManagedPackEvent::Versions(
            12,
            Err(anyhow::anyhow!("stale")),
        ));
        assert!(editor.retry.is_none());
        editor.receive(ManagedPackEvent::Versions(
            13,
            Err(anyhow::anyhow!("HTTP 404")),
        ));
        assert_eq!(editor.retry.as_ref().unwrap().0.attempt, 2);
        let mut click = |editor: &mut ManagedPackEditor, label: &str| {
            frame(editor, vec![]);
            let (out, _) = frame(editor, vec![]);
            let pos = find_text_rect(&out, label)
                .unwrap_or_else(|| panic!("Missing {label}"))
                .center();
            let mut action = ManagedPackAction::None;
            for pressed in [true, false] {
                let (_, result) = frame(
                    editor,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            pressed,
                            button: egui::PointerButton::Primary,
                            modifiers: Default::default(),
                        },
                    ],
                );
                if !matches!(result, ManagedPackAction::None) {
                    action = result;
                }
            }
            action
        };
        click(&mut editor, "Abort");
        assert!(editor.retry.is_none());
        editor.seed_empty_versions();
        editor.override_url = Some("file:///audit.mrpack".into());
        assert!(matches!(
            click(&mut editor, "OK"),
            ManagedPackAction::InvalidUrl
        ));
        assert!(editor.override_url.is_none());
        editor.override_url = Some("https://example.invalid/review.mrpack".into());
        assert!(matches!(click(&mut editor, "OK"), ManagedPackAction::None));
        assert!(matches!(click(&mut editor, "No"), ManagedPackAction::None));
        assert!(editor.pending_update.is_none());
        for accept in [false, true] {
            editor.override_url = Some("https://example.invalid/review.mrpack".into());
            click(&mut editor, "OK");
            assert!(matches!(click(&mut editor, "Yes"), ManagedPackAction::None));
            assert!(editor.pending_update.as_ref().unwrap().missing_index_prompt);
            if accept {
                let ManagedPackAction::Dispatch(update) = click(&mut editor, "OK") else {
                    panic!("expected dispatch")
                };
                let PackUpdateDispatch::Modrinth(update) = *update else {
                    unreachable!()
                };
                assert!(update.allow_missing_index && update.keep_saves);
                assert!(matches!(update.source, ModrinthUpdateSource::Url(_)));
            } else {
                assert!(matches!(
                    click(&mut editor, "Cancel"),
                    ManagedPackAction::None
                ));
            }
            assert!(editor.pending_update.is_none());
        }
        assert_eq!(fs::read_to_string(path)?, cfg);
        Ok(())
    }

    #[test]
    fn managed_pack_pack_info_left_aligns_and_changelog_fills_remaining_height() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("COBBLEVERSE", "", "1.21.1", "default")?;
        let cfg_path = instance.path.join("instance.cfg");
        let mut cfg = fs::read_to_string(&cfg_path)?;
        cfg.push_str(
            "\nManagedPack=true\nManagedPackType=modrinth\nManagedPackName=COBBLEVERSE\nManagedPackVersionName=COBBLEVERSE 1.8.1\nManagedPackID=Jkb29YJU\nManagedPackVersionID=3H4vNHWe\n",
        );
        fs::write(cfg_path, cfg)?;

        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let mut editor = ManagedPackEditor::open(&instance)?.expect("managed pack editor");
        let changelog_md = (1..=18)
            .map(|i| format!("- **Entry {i:02}:** Details for change number {i}."))
            .collect::<Vec<_>>()
            .join("\n");
        editor.versions = Request::Ready(vec![ManagedRelease {
            id: "3H4vNHWe".into(),
            name: "COBBLEVERSE 1.8.1".into(),
            display_name: "COBBLEVERSE 1.8.1 for 1.21.1 — [Release]".into(),
            changelog: Some(changelog_md),
            modrinth_archive: None,
        }]);
        launcher.managed_pack = Some(editor);

        let mut page = EditPage::ManagedPack;
        let mut notes = NotesDraft::load(&launcher.store, &instance);
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 720.0));
        let mut out = egui::FullOutput::default();
        for _ in 0..2 {
            out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(Frame::NONE)
                        .show(ctx, |ui| {
                            assert!(launcher.edit(ui, &instance, &mut page, &mut notes, 720.0));
                        });
                },
            );
        }

        // 1. Pack Information rows must be left-aligned side-by-side rather than centered.
        let pack_label = find_text_rect(&out, "Pack Name:").expect("Pack Name: label");
        let version_label =
            find_text_rect(&out, "Current version:").expect("Current version: label");
        let provider_label =
            find_text_rect(&out, "Provider information:").expect("Provider information: label");
        let pack_value = find_text_rect(&out, "COBBLEVERSE").expect("Pack value");
        let version_value = find_text_rect(&out, "COBBLEVERSE 1.8.1").expect("Version value");

        assert!(
            (pack_label.min.x - version_label.min.x).abs() <= 2.0
                && (pack_label.min.x - provider_label.min.x).abs() <= 2.0,
            "Pack Information labels must share the same left x margin: {pack_label:?} vs {version_label:?} vs {provider_label:?}"
        );
        assert!(
            pack_value.min.x - pack_label.max.x <= 18.0
                && version_value.min.x - version_label.max.x <= 18.0,
            "Pack Information values should sit left-aligned beside their labels: label={pack_label:?}, val={pack_value:?}"
        );

        // 2. Changelog box must expand down toward the Help footer instead of collapsing to ~64px.
        let changelog_title = find_text_rect(&out, "Changelog").expect("Changelog title");
        let help_label = find_text_rect(&out, "Help").expect("Help button");
        let changelog_bottom = out
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::LineSegment { points, .. }
                    if (points[0].y - points[1].y).abs() <= 0.5
                        && points[0].x > 140.0
                        && (points[0].x - points[1].x).abs() > 300.0
                        && points[0].y > changelog_title.max.y
                        && points[0].y < help_label.min.y - 1.0 =>
                {
                    Some(points[0].y)
                }
                _ => None,
            })
            .fold(f32::NEG_INFINITY, f32::max);

        assert!(
            changelog_bottom.is_finite()
                && changelog_bottom >= help_label.min.y - 40.0
                && changelog_bottom <= help_label.min.y - 2.0,
            "Changelog box bottom ({changelog_bottom}) should fill space down near Help ({}) without overlapping",
            help_label.min.y
        );

        let visible_entries = count_texts_matching(&out, |text, rect| {
            text.starts_with("Entry ")
                && rect.min.y >= changelog_title.max.y
                && rect.max.y <= changelog_bottom + 1.0
        });
        assert!(
            visible_entries >= 10,
            "Expanded Changelog viewport should show >= 10 entries at 720px height, got {visible_entries}"
        );
        Ok(())
    }
}
