use super::{Context, Event, Instance, LaunchSettings, Launcher, Ui, egui, group_box, thread};
use crate::instances::{InstanceJavaSettings, LaunchOverrides};

pub(super) struct InstanceJavaDraft {
    instance_id: String,
    settings: InstanceJavaSettings,
    request: Option<u64>,
    result: Option<(bool, String)>,
}

impl InstanceJavaDraft {
    pub(super) fn receive_test(&mut self, id: u64, ok: bool, message: String) {
        if self.request == Some(id) {
            self.request = None;
            self.result = Some((ok, message));
        }
    }
}

impl LaunchSettings {
    pub(super) fn apply_java_overrides(&mut self, overrides: &LaunchOverrides) {
        if let Some(java) = overrides
            .java
            .as_deref()
            .filter(|java| !java.trim().is_empty())
        {
            self.java = java.trim().to_owned();
            self.java_search_root = None;
        }
        if let Some(args) = &overrides.jvm_args {
            self.jvm_args.clone_from(args);
        }
        if let Some(ignore) = overrides.ignore_java_compatibility {
            self.ignore_java_compatibility = ignore;
        }
        self.max_mb = overrides.max_mb.unwrap_or(self.max_mb).max(128);
        self.min_mb = overrides
            .min_mb
            .unwrap_or(self.min_mb)
            .clamp(128, self.max_mb);
    }
}

impl Launcher {
    pub(super) fn start_java_test(&mut self, ctx: &Context, settings: LaunchSettings) -> u64 {
        let id = self.next_request_id();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = std::panic::catch_unwind(|| {
                crate::java_detector::test_java_settings(
                    &settings.java,
                    Some(settings.min_mb),
                    Some(settings.max_mb),
                    &settings.jvm_args,
                )
            });
            let (ok, message) = match result {
                Ok(Ok(message)) => (true, message),
                Ok(Err(error)) => (false, format!("{error:#}")),
                Err(_) => (false, "The Java test stopped unexpectedly.".into()),
            };
            let _ = tx.send(Event::JavaTestFinished(id, ok, message));
            ctx.request_repaint();
        });
        id
    }

    pub(super) fn instance_java_settings(&mut self, ui: &mut Ui, instance: &Instance) {
        if self
            .instance_java_draft
            .as_ref()
            .is_none_or(|draft| draft.instance_id != instance.id)
        {
            match instance.java_settings() {
                Ok(settings) => {
                    self.instance_java_draft = Some(InstanceJavaDraft {
                        instance_id: instance.id.clone(),
                        settings,
                        request: None,
                        result: None,
                    });
                }
                Err(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                    return;
                }
            }
        }
        let mut effective = self
            .settings_backup
            .as_ref()
            .unwrap_or(&self.preferences)
            .launch_settings();
        let draft = self.instance_java_draft.as_mut().unwrap();
        let (save, test) = group_box(ui, "Java & Memory", |ui| {
            if fields(ui, &mut draft.settings, &effective) {
                draft.request = None;
                draft.result = None;
            }

            let actions = ui
                .horizontal(|ui| {
                    let save = ui.button("Save Java Settings").clicked();
                    let test = ui
                        .add_enabled(draft.request.is_none(), egui::Button::new("Test Settings"))
                        .clicked();
                    (save, test)
                })
                .inner;

            if draft.request.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Testing Java…");
                });
            } else if let Some((ok, message)) = &draft.result {
                let color = if *ok {
                    ui.visuals().text_color()
                } else {
                    ui.visuals().error_fg_color
                };
                ui.colored_label(color, message);
            }
            actions
        });
        if ui.is_sizing_pass() {
            return;
        }
        if save {
            match self
                .store
                .set_instance_java_settings(instance, &draft.settings)
            {
                Ok(()) => self.flash = "Instance Java settings saved.".into(),
                Err(error) => self.show_error(error),
            }
        } else if test {
            effective.apply_java_overrides(&draft.settings.launch_overrides());
            let id = self.start_java_test(ui.ctx(), effective);
            let draft = self.instance_java_draft.as_mut().unwrap();
            draft.request = Some(id);
            draft.result = None;
        }
    }
}

fn fields(ui: &mut Ui, settings: &mut InstanceJavaSettings, global: &LaunchSettings) -> bool {
    let mut changed = ui
        .checkbox(&mut settings.override_location, "Override global Java path")
        .changed();
    if changed && settings.override_location {
        settings
            .java_path
            .get_or_insert_with(|| global.java.clone());
    }
    ui.add_enabled_ui(settings.override_location, |ui| {
        let mut path = settings
            .java_path
            .clone()
            .unwrap_or_else(|| global.java.clone());
        ui.label("Java executable");
        ui.horizontal(|ui| {
            let browse_width = 86.0;
            let width = (ui.available_width() - browse_width).max(80.0);
            let edited = ui
                .add(egui::TextEdit::singleline(&mut path).desired_width(width))
                .changed();
            let picked = if ui.button("Browse…").clicked() {
                rfd::FileDialog::new().pick_file()
            } else {
                None
            };
            if let Some(picked) = picked {
                path = picked.to_string_lossy().into_owned();
                settings.java_path = Some(path);
                changed = true;
            } else if edited {
                settings.java_path = Some(path);
                changed = true;
            }
        });
        let mut ignore = settings
            .ignore_compatibility
            .unwrap_or(global.ignore_java_compatibility);
        if ui
            .checkbox(&mut ignore, "Skip Java compatibility checks")
            .changed()
        {
            settings.ignore_compatibility = Some(ignore);
            changed = true;
        }
    });
    let args_toggled = ui
        .checkbox(&mut settings.override_args, "Override global JVM arguments")
        .changed();
    if args_toggled && settings.override_args {
        settings
            .jvm_args
            .get_or_insert_with(|| global.jvm_args.clone());
    }
    changed |= args_toggled;
    ui.add_enabled_ui(settings.override_args, |ui| {
        let mut args = settings
            .jvm_args
            .clone()
            .unwrap_or_else(|| global.jvm_args.clone());
        if ui
            .add(egui::TextEdit::singleline(&mut args).desired_width(ui.available_width()))
            .changed()
        {
            settings.jvm_args = Some(args);
            changed = true;
        }
    });
    let memory_toggled = ui
        .checkbox(
            &mut settings.override_memory,
            "Override global memory allocation",
        )
        .changed();
    if memory_toggled && settings.override_memory {
        settings.min_mb.get_or_insert(global.min_mb);
        settings.max_mb.get_or_insert(global.max_mb);
    }
    changed |= memory_toggled;
    ui.add_enabled_ui(settings.override_memory, |ui| {
        let mut max = settings.max_mb.unwrap_or(global.max_mb).max(128);
        let mut min = settings.min_mb.unwrap_or(global.min_mb).clamp(128, max);
        let edited = ui
            .horizontal(|ui| {
                ui.label("Minimum");
                let min_changed = ui
                    .add(
                        egui::DragValue::new(&mut min)
                            .range(128..=max)
                            .suffix(" MiB"),
                    )
                    .changed();
                ui.label("Maximum");
                let max_changed = ui
                    .add(
                        egui::DragValue::new(&mut max)
                            .range(min..=1_048_576)
                            .suffix(" MiB"),
                    )
                    .changed();
                min_changed || max_changed
            })
            .inner;
        if edited {
            settings.min_mb = Some(min);
            settings.max_mb = Some(max);
            changed = true;
        }
    });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Preferences;

    #[test]
    fn draft_test_uses_the_same_overrides_as_launch() {
        let defaults = Preferences {
            java: "global-java".into(),
            jvm_args: "-Dglobal=true".into(),
            min_mb: Some(256),
            max_mb: Some(1024),
            ..Default::default()
        };
        let mut draft = InstanceJavaSettings {
            override_location: true,
            java_path: Some("local Java".into()),
            ignore_compatibility: Some(true),
            override_args: true,
            jvm_args: Some(String::new()),
            max_mb: Some(768),
            ..Default::default()
        };
        let mut settings = defaults.launch_settings();
        settings.java_search_root = Some("managed Java".into());
        settings.apply_java_overrides(&draft.launch_overrides());
        assert_eq!(settings.java, "local Java");
        assert!(settings.java_search_root.is_none());
        assert!(settings.ignore_java_compatibility);
        assert_eq!(settings.jvm_args, "");
        assert_eq!((settings.min_mb, settings.max_mb), (256, 1024));

        draft.override_memory = true;
        settings = defaults.launch_settings();
        settings.apply_java_overrides(&draft.launch_overrides());
        assert_eq!((settings.min_mb, settings.max_mb), (256, 768));
    }
}
