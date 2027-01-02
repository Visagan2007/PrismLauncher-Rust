use crate::ui::localization::{tr, tr_args};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use super::modpack_browser::{Request, spawn_request};
use super::{Arc, AtomicBool, Event, Ordering, PathBuf, Result, Ui, dialog_buttons, egui, mpsc};
use crate::atlauncher::{
    self, AtlContentSource, AtlDownload, AtlManifest, AtlMod, AtlPack, AtlRelease,
};
use crate::instances::{atlauncher_selected_mods, validate_atlauncher_manual_file};

pub(super) enum AtlReviewEvent {
    ShareCode(u64, Result<BTreeSet<String>>),
    ManualFiles(u64, Result<BTreeMap<String, PathBuf>>),
}

pub(super) struct AtlInstall {
    pub pack: AtlPack,
    pub release: AtlRelease,
    pub manifest: AtlManifest,
    pub source: AtlContentSource,
    pub enabled_optional: Vec<String>,
    pub loader_version: Option<String>,
    pub manual_files: BTreeMap<String, PathBuf>,
}

pub(super) struct AtlReview {
    pub install: AtlInstall,
    loaders: Vec<String>,
    selection: BTreeSet<String>,
    pending_warning: Option<String>,
    share_open: bool,
    share_empty: bool,
    share_code: String,
    share: Request<BTreeSet<String>>,
    manual_mods: Vec<AtlMod>,
    manual: Request<BTreeMap<String, PathBuf>>,
}

impl AtlReview {
    pub(super) fn new(
        pack: AtlPack,
        release: AtlRelease,
        manifest: AtlManifest,
        source: AtlContentSource,
        loaders: Vec<String>,
    ) -> Self {
        let selection = manifest
            .mods
            .iter()
            .filter(|item| item.optional && item.selected && item.client)
            .map(|item| item.name.clone())
            .collect();
        let loader_version = loaders.first().cloned();
        Self {
            install: AtlInstall {
                pack,
                release,
                manifest,
                source,
                enabled_optional: Vec::new(),
                loader_version,
                manual_files: BTreeMap::new(),
            },
            loaders,
            selection,
            pending_warning: None,
            share_open: false,
            share_empty: false,
            share_code: String::new(),
            share: Request::Idle,
            manual_mods: Vec::new(),
            manual: Request::Idle,
        }
    }

    pub(super) fn receive(&mut self, event: AtlReviewEvent) {
        match event {
            AtlReviewEvent::ShareCode(id, result) => {
                if matches!(self.share, Request::Loading(expected) if expected == id) {
                    self.share.receive(id, result);
                    if let Some(selection) = self.share.ready() {
                        self.share_open = false;
                        self.selection = selection
                            .intersection(
                                &self
                                    .install
                                    .manifest
                                    .mods
                                    .iter()
                                    .filter(|item| item.optional && item.client)
                                    .map(|item| item.name.clone())
                                    .collect(),
                            )
                            .cloned()
                            .collect();
                    }
                }
            }
            AtlReviewEvent::ManualFiles(id, result) => {
                if matches!(self.manual, Request::Loading(expected) if expected == id) {
                    self.manual.receive(id, result);
                    if let Some(files) = self.manual.ready() {
                        self.install.manual_files.extend(files.clone());
                    }
                }
            }
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        tx: &mpsc::Sender<Event>,
        cancelled: &Arc<AtomicBool>,
        downloads: &Path,
        central_mods: &Path,
    ) -> (bool, bool) {
        if !self.manual_mods.is_empty() {
            return self.manual_step(ui, tx, cancelled, downloads, central_mods);
        }
        if let Some(warning) = &self.pending_warning {
            if let Some(text) = self
                .install
                .manifest
                .mods
                .iter()
                .find(|item| &item.name == warning)
                .and_then(|item| self.install.manifest.warnings.get(&item.warning))
            {
                ui.label(super::managed_pack::plain_html(text));
            }
            ui.label(tr_args("Enable %1?", &[warning]));
            let (confirm, reject) = dialog_buttons(ui, |ui| {
                (
                    ui.button(tr("Enable")).clicked(),
                    ui.button(tr("Cancel")).clicked(),
                )
            });
            if confirm {
                let name = warning.clone();
                self.toggle(&name, true);
            }
            if confirm || reject {
                self.pending_warning = None;
            }
            return (false, false);
        }
        if !self.install.manifest.messages.install.trim().is_empty() {
            ui.label(super::managed_pack::plain_html(
                &self.install.manifest.messages.install,
            ));
        }
        if !self.loaders.is_empty()
            && self
                .install
                .manifest
                .loader
                .as_ref()
                .is_some_and(|loader| loader.choose && !loader.recommended && !loader.latest)
        {
            ui.horizontal(|ui| {
                ui.label(tr("Loader version:"));
                egui::ComboBox::from_id_salt("atl_loader")
                    .selected_text(self.install.loader_version.as_deref().unwrap_or_default())
                    .show_ui(ui, |ui| {
                        for loader in &self.loaders {
                            ui.selectable_value(
                                &mut self.install.loader_version,
                                Some(loader.clone()),
                                loader,
                            );
                        }
                    });
            });
        }
        let has_optional = self
            .install
            .manifest
            .mods
            .iter()
            .any(|item| item.optional && item.client);
        if has_optional {
            self.show_options(ui, tx);
        }

        let selected = self.selection.iter().cloned().collect::<Vec<_>>();
        let plan = atlauncher_selected_mods(&self.install.manifest, &selected);
        if let Err(error) = &plan {
            ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
        }
        let ready = plan.is_ok() && !self.share_open;
        let action = if has_optional { "Install" } else { "Continue" };
        let (confirm, cancel) = dialog_buttons(ui, |ui| {
            (
                ui.add_enabled(ready, egui::Button::new(tr(action)))
                    .clicked(),
                ui.button(tr("Cancel")).clicked(),
            )
        });
        if confirm && let Ok(mods) = plan {
            self.manual_mods = mods
                .into_iter()
                .filter(|item| item.download == AtlDownload::Browser)
                .cloned()
                .collect();
            self.install.enabled_optional = selected;
            return (self.manual_mods.is_empty(), false);
        }
        (false, cancel)
    }

    fn show_options(&mut self, ui: &mut Ui, tx: &mpsc::Sender<Event>) {
        ui.strong(tr("Select optional mods"));
        let chosen = self.selection.iter().cloned().collect::<Vec<_>>();
        let effective = atlauncher_selected_mods(&self.install.manifest, &chosen).ok();
        let mut changed = None;
        egui::ScrollArea::vertical()
            .id_salt("atl_optional_mods")
            .max_height(185.0)
            .show(ui, |ui| {
                let name_width = ui.available_width() * 0.4;
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [name_width, 20.0],
                        egui::Label::new(egui::RichText::new(tr("Name")).strong()),
                    );
                    ui.strong(tr("Description"));
                });
                ui.separator();
                for item in self
                    .install
                    .manifest
                    .mods
                    .iter()
                    .filter(|item| item.optional && item.client && !item.hidden)
                {
                    let mut enabled = effective.as_ref().map_or_else(
                        || self.selection.contains(&item.name),
                        |items| items.iter().any(|selected| selected.name == item.name),
                    );
                    ui.horizontal(|ui| {
                        let row = ui
                            .allocate_ui_with_layout(
                                egui::vec2(name_width, 20.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                    ui.checkbox(&mut enabled, &item.name)
                                },
                            )
                            .inner;
                        if row.changed() {
                            changed = Some((item.name.clone(), enabled));
                        }
                        let description = super::managed_pack::plain_html(&item.description);
                        ui.add(egui::Label::new(&description).truncate())
                            .on_hover_text(description);
                    });
                }
            });
        if let Some((name, enabled)) = changed {
            let needs_warning = enabled
                && self
                    .install
                    .manifest
                    .mods
                    .iter()
                    .find(|item| item.name == name)
                    .is_some_and(|item| self.install.manifest.warnings.contains_key(&item.warning));
            if needs_warning {
                self.pending_warning = Some(name);
            } else {
                self.toggle(&name, enabled);
            }
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr("Select Recommended")).clicked() {
                self.selection = self
                    .install
                    .manifest
                    .mods
                    .iter()
                    .filter(|item| item.optional && item.recommended && item.client)
                    .map(|item| item.name.clone())
                    .collect();
            }
            if ui.button(tr("Clear All")).clicked() {
                self.selection.clear();
            }
            if ui.button(tr("Use Share Code")).clicked() {
                self.share_code.clear();
                self.share = Request::Idle;
                self.share_empty = false;
                self.share_open = true;
            }
        });
        if self.share_open && ui.is_enabled() {
            self.show_share_dialog(ui.ctx(), tx);
        }
    }

    fn show_share_dialog(&mut self, ctx: &egui::Context, tx: &mpsc::Sender<Event>) {
        let mut submit = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::new("atl_share_code")).show(ctx, |ui| {
            ui.set_width(310.0);
            if let Request::Failed(error) = &self.share {
                ui.heading(tr("Network error"));
                ui.label(error);
                (submit, cancel) = dialog_buttons(ui, |ui| {
                    (
                        ui.button(tr("Retry")).clicked(),
                        ui.button(tr("Cancel")).clicked(),
                    )
                });
            } else {
                ui.heading(tr("Select a share code"));
                if matches!(self.share, Request::Loading(_)) {
                    ui.spinner();
                    cancel = ui.button(tr("Cancel")).clicked();
                    return;
                }
                ui.label(tr("Share code:"));
                let field = ui.text_edit_singleline(&mut self.share_code);
                if field.changed() {
                    self.share_empty = false;
                }
                if self.share_empty {
                    ui.colored_label(ui.visuals().error_fg_color, tr("No share code specified!"));
                }
                (submit, cancel) = dialog_buttons(ui, |ui| {
                    (
                        ui.button(tr("OK")).clicked(),
                        ui.button(tr("Cancel")).clicked(),
                    )
                });
                submit |= field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            }
        });
        if cancel || super::dialog_escape(ctx, &modal) {
            self.share_open = false;
            self.share = Request::Idle;
        } else if submit {
            let code = self.share_code.trim().to_owned();
            self.share_empty = code.is_empty();
            if !self.share_empty {
                let pack = self.install.pack.clone();
                let release = self.install.release.clone();
                self.share = spawn_request(ctx, tx, move |id| {
                    let result = atlauncher::fetch_share_code(&code)
                        .and_then(|response| response.selected_mods(&pack, &release));
                    Event::AtlReview(AtlReviewEvent::ShareCode(id, result))
                });
            }
        }
    }

    fn toggle(&mut self, name: &str, enabled: bool) {
        if enabled {
            if let Some(group) = self
                .install
                .manifest
                .mods
                .iter()
                .find(|item| item.name == name)
                .map(|item| item.group.as_str())
                .filter(|group| !group.is_empty())
            {
                for item in &self.install.manifest.mods {
                    if item.group == group {
                        self.selection.remove(&item.name);
                    }
                }
            }
            self.selection.insert(name.to_owned());
        } else {
            let mut disabled = BTreeSet::from([name]);
            loop {
                let count = disabled.len();
                for item in &self.install.manifest.mods {
                    if item
                        .depends
                        .iter()
                        .any(|dependency| disabled.contains(dependency.as_str()))
                    {
                        disabled.insert(item.name.as_str());
                    }
                }
                if count == disabled.len() {
                    break;
                }
            }
            self.selection
                .retain(|choice| !disabled.contains(choice.as_str()));
        }
    }

    fn manual_step(
        &mut self,
        ui: &mut Ui,
        tx: &mpsc::Sender<Event>,
        cancelled: &Arc<AtomicBool>,
        downloads: &Path,
        central_mods: &Path,
    ) -> (bool, bool) {
        ui.strong(tr("Manual downloads"));
        ui.label(tr(
            "Download these files in your browser, then select or drop the downloaded files here.",
        ));
        egui::ScrollArea::vertical()
            .max_height(225.0)
            .show(ui, |ui| {
                for item in &self.manual_mods {
                    ui.horizontal_wrapped(|ui| {
                        if let Ok(url) = reqwest::Url::parse(&item.url)
                            && matches!(url.scheme(), "http" | "https")
                            && url.host_str().is_some()
                            && url.username().is_empty()
                            && url.password().is_none()
                        {
                            ui.hyperlink_to(&item.file, url.as_str());
                        } else {
                            ui.label(&item.file);
                        }
                        ui.label(if self.install.manual_files.contains_key(&item.name) {
                            "Found"
                        } else {
                            "Not found"
                        });
                    });
                }
            });
        let busy = matches!(self.manual, Request::Loading(_));
        let initial = matches!(self.manual, Request::Idle);
        let mut files = if ui.is_enabled() {
            ui.input(|input| {
                input
                    .raw
                    .dropped_files
                    .iter()
                    .filter_map(|file| file.path.clone())
                    .collect::<Vec<_>>()
            })
        } else {
            Vec::new()
        };
        if ui
            .add_enabled(!busy, egui::Button::new(tr("Select Files…")))
            .clicked()
            && let Some(picked) = rfd::FileDialog::new().pick_files()
        {
            files.extend(picked);
        }
        let retry_folders = ui
            .add_enabled(!busy, egui::Button::new(tr("Check download folders")))
            .clicked();
        if initial || retry_folders {
            for path in [downloads, central_mods] {
                if let Ok(entries) = fs::read_dir(path) {
                    files.extend(entries.flatten().map(|entry| entry.path()));
                }
            }
        }
        if !busy && (initial || retry_folders || !files.is_empty()) && !ui.is_sizing_pass() {
            let mods = self.manual_mods.clone();
            let cancelled = cancelled.clone();
            self.manual = spawn_request(ui.ctx(), tx, move |id| {
                let mut matched = BTreeMap::new();
                for item in mods {
                    if cancelled.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Some(path) = files.iter().find(|path| {
                        matches_file_name(&item, path)
                            && validate_atlauncher_manual_file(&item, path, Some(&cancelled))
                                .is_ok()
                    }) {
                        matched.insert(item.name, path.clone());
                    }
                }
                Event::AtlReview(AtlReviewEvent::ManualFiles(id, Ok(matched)))
            });
        }
        let missing = self
            .manual_mods
            .len()
            .saturating_sub(self.install.manual_files.len());
        if missing == 0 {
            return (true, false);
        }
        if matches!(self.manual, Request::Loading(_)) {
            ui.spinner().on_hover_text(tr("Checking downloaded files…"));
        }
        dialog_buttons(ui, |ui| {
            (
                ui.add_enabled(
                    !matches!(self.manual, Request::Loading(_)),
                    egui::Button::new(tr("Skip missing files")),
                )
                .clicked(),
                ui.button(tr("Cancel")).clicked(),
            )
        })
    }
}

fn matches_file_name(item: &AtlMod, path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    name.eq_ignore_ascii_case(&item.file)
        || !item.md5.is_empty()
            && Path::new(name)
                .extension()
                .zip(Path::new(&item.file).extension())
                .is_some_and(|(candidate, expected)| candidate.eq_ignore_ascii_case(expected))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn atlauncher_optional_table_and_share_dialog() -> Result<()> {
        let pack: AtlPack = serde_json::from_value(json!({
            "id":1, "type":"public", "name":"Test",
            "versions":[{"version":"1","minecraft":"1.12.2"}]
        }))?;
        let release = pack.versions[0].clone();
        let manifest = serde_json::from_value(json!({
            "version":"1","minecraft":"1.12.2",
            "mods":[{"name":"Extra", "url":"https://example.test/mod.jar", "file":"mod.jar",
                "download":"direct", "type":"mods", "description":"Extra biomes",
                "optional":true, "client":true}]
        }))?;
        let mut review = AtlReview::new(
            pack,
            release,
            manifest,
            AtlContentSource::new("https://example.test/")?,
            vec!["fixed".into()],
        );
        let ctx = egui::Context::default();
        let (tx, _rx) = mpsc::channel();
        let frame = |review: &mut AtlReview, events| {
            ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.set_width(440.0);
                        review.show(ui, &tx, &Arc::default(), Path::new("."), Path::new("."));
                    });
                },
            )
        };
        fn find(output: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
            output.shapes.iter().rev().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text.trim() == label => {
                    Some(t.pos + t.galley.rect.center().to_vec2())
                }
                _ => None,
            })
        }
        let output = frame(&mut review, vec![]);
        for name in ["Install", "Name", "Description", "Extra", "Extra biomes"] {
            assert!(find(&output, name).is_some(), "{name}");
        }
        assert!(find(&output, "Loader version:").is_none());
        let click = |review: &mut AtlReview, out: &egui::FullOutput, label| {
            let pos = find(out, label).unwrap();
            for pressed in [true, false] {
                frame(
                    review,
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
            }
            frame(review, vec![]);
            frame(review, vec![])
        };
        let output = click(&mut review, &output, "Use Share Code");
        assert!(find(&output, "Share code:").is_some());
        let output = click(&mut review, &output, "OK");
        assert!(find(&output, "No share code specified!").is_some());
        review.share = Request::Loading(7);
        review.receive(AtlReviewEvent::ShareCode(
            7,
            Err(anyhow::anyhow!("response 403")),
        ));
        frame(&mut review, vec![]);
        let output = frame(&mut review, vec![]);
        assert!(find(&output, "Network error").is_some() && find(&output, "Retry").is_some());
        review.share = Request::Loading(8);
        frame(&mut review, vec![]);
        let output = frame(&mut review, vec![]);
        click(&mut review, &output, "Cancel");
        assert!(!review.share_open);
        review.receive(AtlReviewEvent::ShareCode(
            8,
            Ok(BTreeSet::from(["Extra".into()])),
        ));
        assert!(review.selection.is_empty());
        review.share_open = true;
        review.share = Request::Loading(9);
        review.receive(AtlReviewEvent::ShareCode(
            9,
            Ok(BTreeSet::from(["Extra".into(), "Other".into()])),
        ));
        assert_eq!(review.selection, BTreeSet::from(["Extra".into()]));
        assert!(!review.share_open);
        Ok(())
    }
}
