use super::{Instance, Launcher, Preferences, Result, Ui, egui, group_box};
use crate::minecraft::LaunchCommands;

pub(super) struct InstanceCommandsDraft {
    instance_id: String,
    use_override: bool,
    commands: LaunchCommands,
    unapplied: bool,
}

impl InstanceCommandsDraft {
    fn load(instance: &Instance, preferences: &Preferences) -> Result<Self> {
        let saved = instance.launch_overrides()?.commands;
        Ok(Self {
            instance_id: instance.id.clone(),
            use_override: saved.is_some(),
            unapplied: saved.as_ref().is_some_and(|commands| {
                !preferences.instance_commands_allow(&instance.id, commands)
            }),
            commands: saved.unwrap_or_else(|| preferences.custom_commands()),
        })
    }
}

impl Preferences {
    pub(super) fn custom_commands(&self) -> LaunchCommands {
        LaunchCommands {
            pre_load: self.pre_load_cmd.clone(),
            pre_launch: self.pre_launch_cmd.clone(),
            wrapper: self.wrapper_cmd.clone(),
            post_exit: self.post_exit_cmd.clone(),
        }
    }

    pub(super) fn instance_commands_allow(&self, id: &str, commands: &LaunchCommands) -> bool {
        // Only commands entered locally through the launcher can be enabled for an instance.
        // Imported and externally edited configs may carry arbitrary executable paths.
        commands == &LaunchCommands::default()
            || self.applied_instance_commands.get(id) == Some(commands)
    }
}

impl Launcher {
    pub(super) fn global_custom_commands(&mut self, ui: &mut Ui) {
        let settings = &mut self.preferences;
        group_box(ui, "Custom Commands", |ui| {
            ui.checkbox(
                &mut settings.custom_commands_enabled,
                "Enable custom commands",
            );
            ui.add_enabled_ui(settings.custom_commands_enabled, |ui| {
                command_fields(
                    ui,
                    [
                        &mut settings.pre_load_cmd,
                        &mut settings.pre_launch_cmd,
                        &mut settings.wrapper_cmd,
                        &mut settings.post_exit_cmd,
                    ],
                );
            });
        });
    }

    pub(super) fn instance_custom_commands(&mut self, ui: &mut Ui, instance: &Instance) {
        if self
            .instance_commands_draft
            .as_ref()
            .is_none_or(|draft| draft.instance_id != instance.id)
        {
            match InstanceCommandsDraft::load(instance, &self.preferences) {
                Ok(draft) => self.instance_commands_draft = Some(draft),
                Err(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                    return;
                }
            }
        }
        let draft = self.instance_commands_draft.as_mut().unwrap();
        let save = group_box(ui, "Custom Commands", |ui| {
            ui.checkbox(&mut draft.use_override, "Override global custom commands");
            ui.add_enabled_ui(draft.use_override, |ui| {
                command_fields(
                    ui,
                    [
                        &mut draft.commands.pre_load,
                        &mut draft.commands.pre_launch,
                        &mut draft.commands.wrapper,
                        &mut draft.commands.post_exit,
                    ],
                );
            });
            if draft.use_override && draft.unapplied {
                ui.label("Review these commands and save them to enable them for this instance.");
            }
            ui.button("Save Commands").clicked()
        });
        if !save || ui.is_sizing_pass() {
            return;
        }
        let commands = draft.use_override.then(|| draft.commands.clone());
        if let Err(error) = self.save_instance_commands(instance, commands.as_ref()) {
            self.show_error(error);
        } else {
            self.instance_commands_draft.as_mut().unwrap().unapplied = false;
            self.flash = "Custom commands saved.".into();
        }
    }

    fn save_instance_commands(
        &mut self,
        instance: &Instance,
        commands: Option<&LaunchCommands>,
    ) -> Result<()> {
        self.store.set_launch_commands(instance, commands)?;
        let mut preferences = self.preferences.clone();
        if let Some(commands) = commands {
            preferences
                .applied_instance_commands
                .insert(instance.id.clone(), commands.clone());
        } else {
            preferences.applied_instance_commands.remove(&instance.id);
        }
        preferences.write(&self.store.root)?;
        self.preferences = preferences;
        Ok(())
    }
}

fn command_fields(ui: &mut Ui, values: [&mut String; 4]) {
    for (label, value) in [
        "Pre-load command",
        "Pre-launch command",
        "Wrapper command",
        "Post-exit command",
    ]
    .into_iter()
    .zip(values)
    {
        ui.label(label);
        ui.add(egui::TextEdit::singleline(value).desired_width(ui.available_width()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::Store;

    #[test]
    fn instance_commands_are_enabled_only_for_the_exact_locally_saved_override() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let store = Store::new(folder.path().into())?;
        let instance = store.create("Fixture", "", "1.21.1", "grass")?;
        let command = LaunchCommands {
            pre_launch: "fixture \"quoted argument\"".into(),
            ..Default::default()
        };
        store.set_launch_commands(&instance, Some(&command))?;
        assert_eq!(
            instance.launch_overrides()?.commands.as_ref(),
            Some(&command)
        );
        let mut settings = Preferences::default();
        assert!(!settings.instance_commands_allow(&instance.id, &command));

        settings
            .applied_instance_commands
            .insert(instance.id.clone(), command.clone());
        settings.write(&store.root)?;
        let settings = Preferences::read(&store.root)?;
        assert!(settings.instance_commands_allow(&instance.id, &command));
        assert!(!settings.instance_commands_allow("Another instance", &command));

        let updated = LaunchCommands {
            wrapper: "changed".into(),
            ..command
        };
        store.set_launch_commands(&instance, Some(&updated))?;
        assert!(!settings.instance_commands_allow(&instance.id, &updated));
        store.set_launch_commands(&instance, None)?;
        assert!(instance.launch_overrides()?.commands.is_none());
        Ok(())
    }
}
