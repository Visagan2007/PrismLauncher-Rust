use crate::ui::localization::{tr, tr_args};
use super::*;
use crate::instances::resource_import::{self, FileSource, ImportKind, ResourceImport};
use crate::instances::resources::ResourceKind;

pub(super) struct ResourceImportDraft {
    resource: Option<ResourceImport>,
    selected: Option<String>,
}

pub(super) fn is_mod_drop(path: &Path) -> bool {
    path.is_file()
        && path.extension().is_some_and(|extension| {
            ["jar", "litemod", "nilmod"]
                .iter()
                .any(|candidate| extension.eq_ignore_ascii_case(candidate))
        })
}

pub(super) fn local_resource(path: &Path) -> Result<Option<ResourceImport>> {
    if !path.is_file() {
        return Ok(None);
    }
    let name = path.file_name().context("Missing resource filename")?;
    Ok(
        resource_import::identify(path, name)?.map(|kind| ResourceImport {
            kind,
            filename: name.to_owned(),
            source: FileSource::Local(path.to_owned()),
            metadata: None,
        }),
    )
}

impl Launcher {
    pub(super) fn route_local_resource(&mut self, path: &Path) -> bool {
        match local_resource(path) {
            Ok(Some(resource)) => self.open_resource_import(resource),
            Ok(None) if is_mod_drop(path) => {
                self.show_error(anyhow::anyhow!(
                    "Could not identify the Minecraft mod in {}",
                    path.display()
                ));
            }
            Ok(None) => return false,
            Err(error) => self.show_error(error),
        }
        true
    }

    pub(super) fn open_resource_import(&mut self, resource: ResourceImport) {
        if self.instances.is_empty() {
            let spec = MessageBoxSpec::critical(
                "resource-import-no-instance",
                "No Instance",
                "No instance is available for this resource. Create an instance before importing it.",
            ).with_buttons([MessageButton::ok()]).with_default("ok");
            self.open_message_box(spec, MessageContinuation::None);
        } else if resource.kind == ImportKind::Resource(ResourceKind::DataPacks) {
            let spec = MessageBoxSpec::information(
                "resource-import-datapack",
                "Import Data Pack",
                "Open a world's Data Packs page to add this data pack.",
            )
            .with_buttons([MessageButton::ok()])
            .with_default("ok");
            self.open_message_box(spec, MessageContinuation::None);
        } else {
            self.dialog = Some(Dialog::ImportResource(Box::new(ResourceImportDraft {
                resource: Some(resource),
                selected: None,
            })));
        }
    }

    pub(super) fn render_resource_import(
        &mut self,
        ui: &mut Ui,
        form: &mut ResourceImportDraft,
        body_height: f32,
    ) -> bool {
        let Some(resource) = form.resource.as_ref() else {
            return false;
        };
        ui.label(tr_args("Choose the instance you would like to import this %1 to.", &[&tr(resource.kind.label())]));
        ui.label(tr_args("File: %1", &[&resource.filename.to_string_lossy()]));
        ui.separator();
        let mut profiles: Vec<_> = self
            .instances
            .iter()
            .map(|profile| {
                let available = !self.is_instance_running(profile)
                    && !self.instance_downloads.contains(&profile.id);
                (profile, available)
            })
            .collect();
        profiles.sort_by_cached_key(|(profile, _)| (profile.name.to_lowercase(), &profile.id));
        let artwork = &mut self.artwork;
        let root = &self.store.root;
        let mut activated = None;
        egui::ScrollArea::vertical()
            .id_salt("resource-import-instances")
            .max_height((body_height - 100.0).max(110.0))
            .show(ui, |ui| {
                for (profile, available) in profiles {
                    ui.horizontal(|ui| {
                        artwork.instance_icon(ui, root, &profile.icon, 40.0);
                        let selected = form.selected.as_deref() == Some(profile.id.as_str());
                        let response = ui.add_enabled(
                            available,
                            egui::Button::new(&profile.name).selected(selected),
                        );
                        if response.clicked() {
                            form.selected = Some(profile.id.clone());
                        }
                        if response.double_clicked() {
                            activated = Some(profile.id.clone());
                        }
                        if !profile.group.is_empty() {
                            ui.weak(&profile.group);
                        }
                    });
                }
            });
        let profile = activated
            .as_ref()
            .or(form.selected.as_ref())
            .and_then(|id| self.instances.iter().find(|item| &item.id == id))
            .filter(|instance| {
                !self.is_instance_running(instance)
                    && !self.instance_downloads.contains(&instance.id)
            });
        let (ok, cancel) = dialog_buttons(ui, |ui| {
            (
                ui.add_enabled(profile.is_some(), egui::Button::new(tr("OK")))
                    .clicked(),
                ui.button(tr("Cancel")).clicked(),
            )
        });
        if cancel {
            return false;
        }
        if (activated.is_some() || ok)
            && let Some(instance) = profile.cloned()
            && let Some(resource) = form.resource.take()
        {
            self.start_resource_install(ui.ctx(), resource, instance);
            return false;
        }
        true
    }

    fn start_resource_install(
        &mut self,
        ctx: &Context,
        resource: ResourceImport,
        instance: Instance,
    ) {
        let progress = self.begin_active_progress(ctx, "Import Resource", "Installing resource…");
        let store = self.store.clone();
        let sender = self.tx.clone();
        let worker_ctx = ctx.clone();
        let kind = resource.kind;
        if let Err(error) = std::thread::Builder::new()
            .name("resource-import".into())
            .spawn(move || {
                let result = run_guarded(|| resource.install(&store, &instance, &progress));
                let _ = sender.send(Event::ResourceImportFinished { kind, result });
                worker_ctx.request_repaint();
            })
        {
            self.clear_active_progress();
            self.show_error(error.into());
        }
    }

    pub(super) fn receive_imported_resource(&mut self, kind: ImportKind, result: Result<PathBuf>) {
        self.clear_active_progress();
        match result {
            Ok(path) => {
                if let Some(folder) = path.parent() {
                    match kind {
                        ImportKind::World => {
                            self.editor_tab_caches.mark_worlds_dirty(folder, false)
                        }
                        ImportKind::Resource(kind) => {
                            self.editor_tab_caches.mark_resource_dirty(folder, kind)
                        }
                    }
                }
                let filename = path.file_name().unwrap_or_default().to_string_lossy();
                self.flash = format!("Imported {filename}.");
            }
            Err(error) => self.show_error(error),
        }
    }
}
