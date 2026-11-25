use super::{Instance, Launcher, Preferences, Result, Ui, egui, prism_checkbox, settings_group_box};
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
        let changed = command_fields(
            ui,
            [
                &mut settings.pre_load_cmd,
                &mut settings.pre_launch_cmd,
                &mut settings.wrapper_cmd,
                &mut settings.post_exit_cmd,
            ],
        );
        if changed {
            settings.custom_commands_enabled = [
                settings.pre_load_cmd.as_str(),
                settings.pre_launch_cmd.as_str(),
                settings.wrapper_cmd.as_str(),
                settings.post_exit_cmd.as_str(),
            ]
            .iter()
            .any(|v| !v.trim().is_empty());
        }
        ui.add_space(6.0);
        ui.label(
            "Pre-load command runs before the instance's metadata is loaded, pre-launch command \
            runs before the instance launches and post-exit command runs after it exits.",
        );
        ui.add_space(4.0);
        ui.label("All will be run in the launcher's working folder with extra environment variables:");
        for (var, desc) in [
            ("$INST_NAME", "Name of the instance"),
            ("$INST_ID", "ID of the instance (its folder name)"),
            ("$INST_DIR", "absolute path of the instance"),
            ("$INST_MC_DIR", "absolute path of Minecraft"),
            ("$INST_JAVA", "Java binary used for launch"),
            (
                "$INST_JAVA_ARGS",
                "command-line parameters used for launch (warning: will not work correctly if arguments contain spaces)",
            ),
        ] {
            ui.label(format!("  • {var} - {desc}"));
        }
        ui.add_space(4.0);
        ui.label("Wrapper command allows launching using an extra wrapper program (like 'optirun' on Linux)");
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
        let save = settings_group_box(ui, "Custom Commands", |ui| {
            prism_checkbox(ui, &mut draft.use_override, "Override global custom commands");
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

fn command_fields(ui: &mut Ui, values: [&mut String; 4]) -> bool {
    let mut changed = false;
    for (label, value) in [
        "Pre-load Command",
        "Pre-launch Command",
        "Wrapper Command",
        "Post-exit Command",
    ]
    .into_iter()
    .zip(values)
    {
        ui.label(label);
        changed |= ui
            .add(egui::TextEdit::singleline(value).desired_width(ui.available_width()))
            .changed();
    }
    changed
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
