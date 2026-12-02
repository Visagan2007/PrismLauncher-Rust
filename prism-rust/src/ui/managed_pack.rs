use super::modpack_browser::{Request, spawn_request};
use super::modpack_install::{FlameUpdate, FlameUpdateSource, ModrinthUpdate, ModrinthUpdateSource};
use super::widgets;
use super::{Context, Event, Instance, Launcher, Result, Ui, egui, mpsc};
use crate::curseforge::{CurseForgeClient, FlameFilters};
use crate::instances::{ManagedPack, Store};
use crate::modrinth;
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
    allow_missing_index: bool,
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
}

impl ManagedPackEditor {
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
            }))
    }

    pub(super) fn receive(&mut self, event: ManagedPackEvent) {
        match event {
            ManagedPackEvent::Versions(id, result) => self.versions.receive(id, result),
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
        layout: ManagedPageLayout,
    ) -> Result<ManagedPackAction> {
        let ManagedPageLayout { size, ready_to_update } = layout;
        let (width, height) = (size.x, size.y);
        let is_modrinth = self.pack.provider == "modrinth";
        let is_local = self.pack.project_id.is_empty();
        let provider_label = if is_modrinth { "Modrinth" } else { "CurseForge" };
        let mut trigger_reload = matches!(self.versions, Request::Idle) && !is_local;
        let mut picked: Option<PendingSource> = None;
        let mut invalid_url = false;

        let top_y = ui.cursor().top();
        // 1. Upstream "Pack Information" QGroupBox (exact 2-col metadata grid)
        widgets::settings_group_box(ui, "Pack Information", |ui| {
            let label_w = 134.0;
            let val_w = (width - label_w - 36.0).max(120.0);
            let pack_name = if is_local {
                instance.name.as_str()
            } else if !self.pack.name.is_empty() {
                self.pack.name.as_str()
            } else {
                instance.name.as_str()
            };
            ui.horizontal(|ui| {
                ui.add_sized([label_w, 18.0], egui::Label::new("Pack Name:"));
                ui.add_sized(
                    [val_w, 18.0],
                    egui::Label::new(RichText::new(pack_name).strong()).truncate(),
                );
            });
            if !is_local {
                ui.horizontal(|ui| {
                    ui.add_sized([label_w, 18.0], egui::Label::new("Current version:"));
                    ui.add_sized([val_w, 18.0], egui::Label::new(&self.pack.version_name).truncate());
                });
                ui.horizontal(|ui| {
                    ui.add_sized([label_w, 18.0], egui::Label::new("Provider information:"));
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
                        ui.label("Website:");
                        if let Some(link) = link {
                            ui.hyperlink_to(provider_label, link);
                        } else {
                            ui.label(provider_label);
                        }
                        ui.label("|");
                        ui.label(format!("Pack ID: {}", self.pack.project_id));
                        ui.label("|");
                        ui.label(format!("Version ID: {}", self.pack.version_id));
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
        ui.allocate_ui_with_layout(vec2(width, 26.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label("Update to version:");

            let file_btn_w = 112.0;
            let url_btn_w = if is_local { 0.0 } else { 112.0 };
            let update_btn_w = 96.0;
            let gap_total = if is_local { 18.0 } else { 24.0 };
            let used_right = file_btn_w + url_btn_w + update_btn_w + gap_total;
            let control_w = (ui.available_width() - used_right).max(120.0);

            if is_local {
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.url)
                        .hint_text("https://…")
                        .desired_width(control_w),
                );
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
                        egui::Button::new("Update Pack").min_size(vec2(update_btn_w, 24.0)),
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
                    let current = if is_modrinth {
                        version.name == self.pack.version_name
                    } else {
                        version.id == self.pack.version_id
                    };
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
                                .selected_text("Fetching versions...")
                                .show_ui(ui, |_| {});
                        });
                    }
                    Request::Failed(_) => {
                        ui.add_enabled_ui(false, |ui| {
                            egui::ComboBox::from_id_salt("managed_pack_versions_combo")
                                .width(control_w)
                                .selected_text("Failed to load versions")
                                .show_ui(ui, |_| {});
                        });
                    }
                    Request::Ready(versions) if versions.is_empty() => {
                        ui.add_enabled_ui(false, |ui| {
                            egui::ComboBox::from_id_salt("managed_pack_versions_combo")
                                .width(control_w)
                                .selected_text("No versions available")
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
                        egui::Button::new("Update Pack").min_size(vec2(update_btn_w, 24.0)),
                    )
                    .clicked()
                    && let Some(release) = self.versions.ready().and_then(|v| v.get(self.selected))
                {
                    if is_modrinth {
                        if let Some(archive) = &release.modrinth_archive {
                            picked = Some(PendingSource::Modrinth(ModrinthUpdateSource::Release {
                                archive: archive.clone(),
                                id: release.id.clone(),
                                name: release.name.clone(),
                            }));
                        }
                    } else if let (Ok(project_id), Ok(file_id)) =
                        (self.pack.project_id.parse::<u32>(), release.id.parse::<u32>())
                    {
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
                    egui::Button::new("Update From File").min_size(vec2(file_btn_w, 24.0)),
                )
                .clicked()
            {
                let dialog = if is_modrinth {
                    rfd::FileDialog::new().add_filter("Modrinth pack", &["mrpack", "zip"])
                } else {
                    rfd::FileDialog::new().add_filter("CurseForge pack", &["zip"])
                };
                if let Some(path) = dialog.pick_file() {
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
                        egui::Button::new("Update From URL").min_size(vec2(url_btn_w, 24.0)),
                    )
                    .clicked()
            {
                if self.override_url.is_none() {
                    self.override_url = Some(String::new());
                } else {
                    self.override_url = None;
                }
            }
        });
        if let Some(err) = save_url_err {
            return Err(err);
        }

        // Optional Update From URL input strip
        if let Some(draft) = &mut self.override_url {
            ui.add_space(4.0);
            let mut close_draft = false;
            ui.horizontal(|ui| {
                ui.label("Package URL:");
                let url_w = (ui.available_width() - 165.0).max(120.0);
                ui.add(
                    egui::TextEdit::singleline(draft)
                        .hint_text("https://…")
                        .desired_width(url_w),
                );
                let parsed = update_url(draft);
                if ui
                    .add_enabled(!draft.trim().is_empty(), egui::Button::new("Continue"))
                    .clicked()
                {
                    if let Some(u) = parsed {
                        picked = Some(if is_modrinth {
                            PendingSource::Modrinth(ModrinthUpdateSource::Url(u))
                        } else {
                            PendingSource::CurseForge(FlameUpdateSource::Url(u))
                        });
                        close_draft = true;
                    } else {
                        invalid_url = true;
                    }
                }
                if ui.button("Cancel").clicked() {
                    close_draft = true;
                }
            });
            if close_draft {
                self.override_url = None;
            }
        }

        if let Some(source) = picked {
            self.pending_update = Some(UpdateReview {
                source,
                keep_saves: true,
                allow_missing_index: false,
            });
        }

        // Inline update confirmation strip if active
        let mut dispatched: Option<PackUpdateDispatch> = None;
        let mut confirm_action: Option<bool> = None;
        if let Some(review) = &mut self.pending_update {
            ui.add_space(4.0);
            widgets::settings_group_box(ui, "Confirm Modpack Update", |ui| {
                ui.horizontal_top(|ui| {
                    super::message_box::paint_status_icon(ui, super::MessageBoxIcon::Warning, 24.0);
                    ui.vertical(|ui| {
                        ui.checkbox(&mut review.keep_saves, "Keep existing saves");
                        let missing_index = is_modrinth
                            && !instance.path.join("mrpack/modrinth.index.json").is_file();
                        if missing_index {
                            ui.label("No index file: we couldn't find a suitable index file for the older version. This may cause some of the files to be duplicated.");
                            ui.checkbox(
                                &mut review.allow_missing_index,
                                "Continue without the previous Modrinth index",
                            );
                        }
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    !missing_index || review.allow_missing_index,
                                    egui::Button::new("Apply Update"),
                                )
                                .clicked()
                            {
                                confirm_action = Some(true);
                            }
                            if ui.button("Cancel").clicked() {
                                confirm_action = Some(false);
                            }
                        });
                    });
                });
            });
        }
        match confirm_action {
            Some(true) => {
                if let Some(done) = self.pending_update.take() {
                    dispatched = Some(match done.source {
                        PendingSource::Modrinth(src) => {
                            PackUpdateDispatch::Modrinth(ModrinthUpdate {
                                instance: instance.clone(),
                                project_id: self.pack.project_id.clone(),
                                source: src,
                                keep_saves: done.keep_saves,
                                allow_missing_index: done.allow_missing_index,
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
            Some(false) => {
                self.pending_update = None;
            }
            None => {}
        }

        ui.add_space(4.0);
        let reload_failed = !is_local && matches!(self.versions, Request::Failed(_));
        let bottom_btn_h = if reload_failed { 30.0 } else { 0.0 };
        let used_h = (ui.cursor().top() - top_y).max(0.0);
        let changelog_h = (height - used_h - bottom_btn_h).max(110.0);

        // 3. Expanding "Changelog" QGroupBox
        widgets::settings_group_box(ui, "Changelog", |ui| {
            let inner_h = (changelog_h - 32.0).max(70.0);
            egui::ScrollArea::vertical()
                .id_salt(("managed_pack_changelog", &instance.id))
                .auto_shrink([false, false])
                .max_height(inner_h)
                .show(ui, |ui| {
                    ui.set_width((width - 28.0).max(120.0));
                    if is_local {
                        ui.label(format!("This is a local {provider_label} modpack."));
                        return;
                    }
                    match &self.versions {
                        Request::Idle | Request::Loading(_) => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label("Fetching changelogs…");
                            });
                        }
                        Request::Failed(error) => {
                            ui.colored_label(
                                ui.visuals().error_fg_color,
                                format!("Failed to fetch modpack versions: {error}"),
                            );
                        }
                        Request::Ready(versions) if versions.is_empty() => {
                            ui.label("No changelog available for this version!");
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
                                    ui.label("No changelog available for this version!");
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
                                        ui.label("No changelog available for this version!");
                                    }
                                    Request::Failed(err) => {
                                        ui.label("Failed to request changelog data for this modpack.")
                                            .on_hover_text(err);
                                    }
                                    _ => {
                                        ui.horizontal(|ui| {
                                            ui.spinner();
                                            ui.label("Loading changelog…");
                                        });
                                    }
                                }
                            }
                        }
                    }
                });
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
                if ui.button("Reload page").clicked() {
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
            self.launcher_cancel.is_some() && self.log_instance.as_deref() == Some(&instance.id);
        let ready = self.modpack_install.is_none() && !playing;
        let result = editor.show_page_1_to_1(
            ui,
            instance,
            &self.store,
            &self.tx,
            || self.curseforge_client(),
            ManagedPageLayout { size: vec2(width, height), ready_to_update: ready },
        );
        self.managed_pack = Some(editor);
        match result {
            Ok(ManagedPackAction::Dispatch(update)) => match *update {
                PackUpdateDispatch::Modrinth(update) => self.start_modrinth_update(ui.ctx(), update),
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
