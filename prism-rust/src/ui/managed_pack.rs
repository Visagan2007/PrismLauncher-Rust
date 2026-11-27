use super::modpack_browser::{Request, spawn_request};
use super::modpack_install::{ModrinthUpdate, ModrinthUpdateSource};
use super::{Context, Event, Instance, Launcher, Result, Ui, egui, mpsc};
use crate::curseforge::{CurseForgeClient, FlameFilters};
use crate::instances::{ManagedPack, Store};
use crate::modrinth;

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

pub(super) struct ManagedPackEditor {
    pack: ManagedPack,
    url: String,
    versions: Request<Vec<ManagedRelease>>,
    changelog: Request<String>,
    selected: usize,
    pending_update: Option<UpdateReview>,
    override_url: Option<String>,
}

struct UpdateReview {
    source: ModrinthUpdateSource,
    keep_saves: bool,
    allow_missing_index: bool,
}

impl ManagedPackEditor {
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

    fn show(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        store: &Store,
        tx: &mpsc::Sender<Event>,
        client: impl Fn() -> Result<CurseForgeClient>,
    ) -> Result<()> {
        let is_modrinth = self.pack.provider == "modrinth";
        let provider = if is_modrinth {
            "Modrinth"
        } else {
            "CurseForge"
        };
        if self.pack.project_id.is_empty() {
            ui.heading(&instance.name);
            ui.label(format!("This is a local {provider} modpack."));
            let result = ui
                .horizontal(|ui| {
                    ui.label("URL:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.url)
                            .hint_text("https://…")
                            .desired_width(ui.available_width()),
                    )
                })
                .inner;
            if (result.lost_focus()
                || (result.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter))))
                && self.url != self.pack.local_url
            {
                store.set_managed_pack_url(instance, &self.url)?;
                self.pack.local_url.clone_from(&self.url);
            }
            return Ok(());
        }
        ui.heading(&self.pack.name);
        ui.label(format!("Installed version: {}", self.pack.version_name));
        ui.horizontal_wrapped(|ui| {
            let link = if is_modrinth
                && self
                    .pack
                    .project_id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric())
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
            if let Some(link) = link {
                ui.hyperlink_to(provider, link);
            }
            ui.label(format!("Pack ID: {}", self.pack.project_id));
            ui.label(format!("Version ID: {}", self.pack.version_id));
        });
        ui.separator();

        let mut fetch = matches!(self.versions, Request::Idle);
        match &self.versions {
            Request::Idle | Request::Loading(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Fetching changelogs…");
                });
            }
            Request::Failed(error) => {
                ui.label("Failed to search for available versions.");
                ui.label(error);
                fetch = ui.button("Reload").clicked();
            }
            Request::Ready(versions) if versions.is_empty() => {
                ui.label("No version is available.");
                fetch = ui.button("Reload").clicked();
            }
            Request::Ready(versions) => {
                let label = |version: &ManagedRelease| {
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
                let previous = self.selected;
                egui::ComboBox::from_label("Version selected:")
                    .selected_text(label(&versions[self.selected]))
                    .truncate()
                    .show_ui(ui, |ui| {
                        for (index, version) in versions.iter().enumerate() {
                            ui.selectable_value(&mut self.selected, index, label(version));
                        }
                    });
                if is_modrinth {
                    if let Some(changelog) = versions[self.selected]
                        .changelog
                        .as_deref()
                        .filter(|text| !text.is_empty())
                    {
                        super::rich_text::render(ui, changelog);
                    } else {
                        ui.label("No changelog is available.");
                    }
                } else {
                    if !ui.is_sizing_pass()
                        && (previous != self.selected || matches!(self.changelog, Request::Idle))
                    {
                        let project_id = self.pack.project_id.parse::<u32>();
                        let file_id = versions[self.selected].id.parse::<u32>();
                        let client = client();
                        self.changelog = spawn_request(ui.ctx(), tx, move |id| {
                            let result = (|| client?.pack_changelog(project_id?, file_id?))();
                            Event::ManagedPack(ManagedPackEvent::Changelog(id, result))
                        });
                    }
                    match &self.changelog {
                        Request::Ready(changelog) => {
                            if !changelog.trim().is_empty() {
                                super::rich_text::render(ui, changelog);
                            } else {
                                ui.label("No changelog is available.");
                            }
                        }
                        Request::Failed(error) => {
                            ui.label("Failed to request changelog data for this modpack.")
                                .on_hover_text(error);
                        }
                        _ => {
                            ui.spinner();
                        }
                    }
                }
            }
        }
        if fetch && !ui.is_sizing_pass() {
            self.load_versions(ui.ctx(), tx, (!is_modrinth).then(client));
        }
        Ok(())
    }

    fn load_versions(
        &mut self,
        ctx: &Context,
        tx: &mpsc::Sender<Event>,
        client: Option<Result<CurseForgeClient>>,
    ) {
        self.selected = 0;
        self.changelog = Request::Idle;
        let project = self.pack.project_id.clone();
        self.versions = spawn_request(ctx, tx, move |id| {
            let result = (|| {
                if let Some(client) = client {
                    Ok(client?
                        .pack_versions(project.parse()?, &FlameFilters::default())?
                        .into_iter()
                        .map(|version| {
                            let display_name = version.display_name();
                            ManagedRelease {
                                id: version.id.to_string(),
                                name: version.name,
                                display_name,
                                changelog: None,
                                modrinth_archive: None,
                            }
                        })
                        .collect())
                } else {
                    Ok(modrinth::managed_pack_versions(&project)?
                        .into_iter()
                        .map(|version| {
                            let display_name = version.display_name();
                            ManagedRelease {
                                id: version.id,
                                name: version.name,
                                display_name,
                                changelog: version.changelog,
                                modrinth_archive: Some(version.archive),
                            }
                        })
                        .collect())
                }
            })();
            Event::ManagedPack(ManagedPackEvent::Versions(id, result))
        });
    }

    fn update_controls(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        ready: bool,
    ) -> Option<ModrinthUpdate> {
        if self.pack.provider != "modrinth" {
            return None;
        }
        ui.separator();
        if !ready {
            ui.label("Close Minecraft before updating this pack.");
            return None;
        }
        if let Some(review) = &mut self.pending_update {
            ui.strong(format!("Update {}?", instance.name));
            if let ModrinthUpdateSource::Url(url) = &review.source {
                ui.label(format!(
                    "Download from {}",
                    url.host_str().unwrap_or_default()
                ));
            }
            ui.checkbox(&mut review.keep_saves, "Keep existing saves");
            let missing_index = !instance.path.join("mrpack/modrinth.index.json").is_file();
            if missing_index {
                ui.checkbox(
                    &mut review.allow_missing_index,
                    "Continue without the previous Modrinth index",
                );
            }
            let (confirm, cancel) = ui
                .horizontal(|ui| {
                    let confirm = ui
                        .add_enabled(
                            !missing_index || review.allow_missing_index,
                            egui::Button::new("Update Pack"),
                        )
                        .clicked();
                    (confirm, ui.button("Cancel").clicked())
                })
                .inner;
            if confirm {
                let review = self.pending_update.take()?;
                return Some(ModrinthUpdate {
                    instance: instance.clone(),
                    project_id: self.pack.project_id.clone(),
                    source: review.source,
                    keep_saves: review.keep_saves,
                    allow_missing_index: review.allow_missing_index,
                });
            }
            if cancel {
                self.pending_update = None;
            }
            return None;
        }

        let mut picked = None;
        ui.horizontal_wrapped(|ui| {
            if self.pack.project_id.is_empty() {
                let url = update_url(&self.url);
                if ui
                    .add_enabled(url.is_some(), egui::Button::new("Update Pack"))
                    .clicked()
                {
                    picked = url.map(ModrinthUpdateSource::Url);
                }
            } else {
                let release = self
                    .versions
                    .ready()
                    .and_then(|versions| versions.get(self.selected));
                let available = release
                    .and_then(|release| release.modrinth_archive.as_ref())
                    .is_some();
                if ui
                    .add_enabled(available, egui::Button::new("Update Pack"))
                    .clicked()
                    && let Some(release) = release
                    && let Some(archive) = &release.modrinth_archive
                {
                    picked = Some(ModrinthUpdateSource::Release {
                        archive: archive.clone(),
                        id: release.id.clone(),
                        name: release.name.clone(),
                    });
                }
                if ui.button("Update from URL…").clicked() && self.override_url.is_none() {
                    self.override_url = Some(String::new());
                }
            }
            if ui.button("Update from File…").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Modrinth pack", &["mrpack", "zip"])
                    .pick_file()
            {
                self.override_url = None;
                picked = Some(ModrinthUpdateSource::File(path));
            }
        });
        if let Some(draft) = &mut self.override_url {
            let (download, cancel) = ui
                .horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(draft).hint_text("https://…"));
                    let url = update_url(draft);
                    let download = ui
                        .add_enabled(url.is_some(), egui::Button::new("Continue"))
                        .clicked();
                    (
                        download.then_some(url).flatten(),
                        ui.button("Cancel").clicked(),
                    )
                })
                .inner;
            if let Some(url) = download {
                picked = Some(ModrinthUpdateSource::Url(url));
                self.override_url = None;
            } else if cancel {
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
        None
    }
}

impl Launcher {
    pub(super) fn managed_pack_page(&mut self, ui: &mut Ui, instance: &Instance) {
        // Temporarily take the editor so the page can also consult application preferences.
        let Some(mut editor) = self.managed_pack.take() else {
            return;
        };
        let playing =
            self.launcher_cancel.is_some() && self.log_instance.as_deref() == Some(&instance.id);
        let install_idle = self.modpack_install.is_none();
        let (result, update) = egui::ScrollArea::vertical()
            .id_salt("managed_pack_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let result = editor.show(ui, instance, &self.store, &self.tx, || {
                    self.curseforge_client()
                });
                let update = if result.is_ok() && install_idle {
                    editor.update_controls(ui, instance, !playing)
                } else {
                    None
                };
                (result, update)
            })
            .inner;
        if let Some(update) = update {
            self.start_modrinth_update(ui.ctx(), update);
        }
        self.managed_pack = Some(editor);
        if let Err(error) = result {
            self.show_error(error);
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
