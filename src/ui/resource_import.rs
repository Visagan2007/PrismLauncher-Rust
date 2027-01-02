use super::*;
use crate::instances::resource_import::{self, FileSource, ImportKind, ResourceImport};
use crate::instances::resources::ResourceKind;
use crate::ui::localization::{tr, tr_args};

pub(super) struct ResourceImportDraft {
    resource: Option<ResourceImport>,
    selected: Option<String>,
    query: String,
    compatible: Option<std::collections::HashSet<String>>,
    show_all: bool,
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
            let compatible = resource
                .metadata
                .as_deref()
                .filter(|metadata| !metadata.mc_versions.is_empty() || !metadata.loaders.is_empty())
                .map(|metadata| {
                    self.instances
                        .iter()
                        .filter(|instance| {
                            if !metadata.mc_versions.is_empty()
                                && !metadata.mc_versions.contains(&instance.version)
                            {
                                return false;
                            }
                            if metadata.loaders.is_empty() {
                                return true;
                            }
                            let loaders =
                                crate::instances::config_overrides::instance_default_loaders(
                                    instance,
                                );
                            metadata.loaders.iter().any(|wanted| {
                                loaders
                                    .iter()
                                    .any(|actual| actual.eq_ignore_ascii_case(wanted))
                            })
                        })
                        .map(|instance| instance.id.clone())
                        .collect()
                });
            self.dialog = Some(Dialog::ImportResource(Box::new(ResourceImportDraft {
                resource: Some(resource),
                selected: None,
                query: String::new(),
                compatible,
                show_all: false,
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
        ui.label(tr_args(
            "Choose the instance you would like to import this %1 to.",
            &[&tr(resource.kind.label())],
        ));
        ui.label(tr_args("File: %1", &[&resource.filename.to_string_lossy()]));
        super::browser_ui::search_input(
            ui,
            &mut form.query,
            ui.available_width(),
            "Search instances...",
        );
        if form.compatible.is_some() {
            ui.checkbox(&mut form.show_all, tr("Show all instances"));
        }
        ui.separator();
        let query = form.query.trim().to_lowercase();
        let mut profiles: Vec<_> = self
            .instances
            .iter()
            .filter(|instance| {
                (form.show_all
                    || form
                        .compatible
                        .as_ref()
                        .is_none_or(|ids| ids.contains(&instance.id)))
                    && (query.is_empty() || instance.name.to_lowercase().contains(&query))
            })
            .map(|profile| {
                let available = !self.is_instance_running(profile)
                    && !self.instance_downloads.contains(&profile.id);
                (profile, available)
            })
            .collect();
        profiles.sort_by_cached_key(|(profile, _)| (profile.name.to_lowercase(), &profile.id));
        if !profiles
            .iter()
            .any(|(profile, available)| *available && form.selected.as_ref() == Some(&profile.id))
        {
            form.selected = profiles
                .iter()
                .find(|(_, available)| *available)
                .map(|(profile, _)| profile.id.clone());
        }
        let artwork = &mut self.artwork;
        let root = &self.store.root;
        let mut activated = None;
        egui::ScrollArea::vertical()
            .id_salt("resource-import-instances")
            .max_height(
                (body_height
                    - if form.compatible.is_some() {
                        154.0
                    } else {
                        130.0
                    })
                .max(70.0),
            )
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let width = ui.available_width();
                ui.spacing_mut().item_spacing.x = 5.0;
                let columns = ((width + 5.0) / 116.0).floor().max(1.0) as usize;
                let tile_w = ((width + 5.0) / columns as f32 - 5.0).max(58.0);
                for row in profiles.chunks(columns) {
                    ui.horizontal_top(|ui| {
                        for &(profile, available) in row {
                            let selected = form.selected.as_ref() == Some(&profile.id);
                            let response = ui
                                .allocate_ui_with_layout(
                                    vec2(tile_w, 76.0),
                                    Layout::top_down(Align::Center),
                                    |ui| {
                                        ui.set_width(tile_w);
                                        if !available {
                                            ui.disable();
                                        }
                                        let bg = ui.painter().add(egui::Shape::Noop);
                                        ui.add_space(3.0);
                                        artwork.instance_icon(ui, root, &profile.icon, 48.0);
                                        ui.add(
                                            egui::Label::new(&profile.name)
                                                .wrap()
                                                .selectable(false),
                                        );
                                        let tile = ui.min_rect();
                                        let response = ui.interact(
                                            tile,
                                            ui.id().with(&profile.id),
                                            Sense::click(),
                                        );
                                        if selected || response.hovered() {
                                            let fill = if selected {
                                                ui.visuals().selection.bg_fill
                                            } else {
                                                ui.visuals().widgets.hovered.bg_fill
                                            };
                                            ui.painter()
                                                .set(bg, egui::Shape::rect_filled(tile, 3.0, fill));
                                        }
                                        response.widget_info(|| {
                                            egui::WidgetInfo::selected(
                                                egui::WidgetType::SelectableLabel,
                                                available,
                                                selected,
                                                &profile.name,
                                            )
                                        });
                                        response
                                    },
                                )
                                .inner;
                            if response.clicked() {
                                form.selected = Some(profile.id.clone());
                            }
                            if response.double_clicked() {
                                activated = Some(profile.id.clone());
                            }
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

#[test]
fn resource_chooser_filters_versions_loaders_and_keeps_only_visible_selections() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::new(dir.path().to_owned())?;
    let fabric = store.create_with_loader(
        "Fabric",
        "",
        "1.21.1",
        "default",
        Some(("net.fabricmc.fabric-loader", "0.16.0")),
        None,
    )?;
    store.create("Vanilla", "", "1.21.1", "default")?;
    store.create_with_loader(
        "Earlier",
        "",
        "1.20.1",
        "default",
        Some(("net.fabricmc.fabric-loader", "0.16.0")),
        None,
    )?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.open_resource_import(ResourceImport {
        kind: ImportKind::Resource(ResourceKind::Mods),
        filename: "fixture.jar".into(),
        source: FileSource::Local(dir.path().join("fixture.jar")),
        metadata: Some(Box::new(crate::instances::resources::PwTomlMetadata {
            loaders: vec!["fabric".into()],
            mc_versions: vec!["1.21.1".into()],
            ..Default::default()
        })),
    });
    let Some(Dialog::ImportResource(mut draft)) = launcher.dialog.take() else {
        unreachable!()
    };
    let mut frame = |draft: &mut ResourceImportDraft| {
        let output = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(535.0);
                launcher.render_resource_import(ui, draft, 340.0);
            });
        });
        super::shell_tests::collect_all_texts(&output)
            .into_iter()
            .map(|(s, _)| s)
            .collect::<Vec<_>>()
    };
    let labels = frame(&mut draft);
    for label in ["Search instances...", "Show all instances", "Fabric"] {
        assert!(labels.iter().any(|s| s == label), "{label}");
    }
    assert!(!labels.iter().any(|s| s == "Vanilla" || s == "Earlier"));
    assert_eq!(draft.selected.as_ref(), Some(&fabric.id));
    draft.show_all = true;
    draft.query = "VAN".into();
    let labels = frame(&mut draft);
    assert!(labels.iter().any(|s| s == "Vanilla"));
    assert!(!labels.iter().any(|s| s == "Fabric"));
    draft.show_all = false;
    frame(&mut draft);
    assert!(draft.selected.is_none());
    Ok(())
}
