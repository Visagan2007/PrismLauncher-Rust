use super::*;

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum AboutTab {
    #[default]
    About,
    Credits,
    License,
}

pub(super) struct CopyForm {
    pub(super) instance: Instance,
    pub(super) name: String,
    pub(super) group: String,
    pub(super) icon: String,
    pub(super) icon_picker: Option<IconPickerDraft>,
    pub(super) focus_name: bool,
    pub(super) keep_playtime: bool,
    pub(super) copy_mods: bool,
    pub(super) copy_saves: bool,
    pub(super) copy_respacks: bool,
    pub(super) copy_shaderpacks: bool,
    pub(super) copy_game_options: bool,
    pub(super) copy_servers: bool,
    pub(super) copy_screenshots: bool,
}

impl CopyForm {
    pub(super) fn new(instance: Instance) -> Self {
        Self {
            name: instance.name.clone(),
            group: instance.group.clone(),
            icon: instance.icon.clone(),
            instance,
            icon_picker: None,
            focus_name: true,
            keep_playtime: true,
            copy_mods: true,
            copy_saves: true,
            copy_respacks: true,
            copy_shaderpacks: true,
            copy_game_options: true,
            copy_servers: true,
            copy_screenshots: true,
        }
    }

    pub(super) fn options(&self) -> crate::instances::InstanceCopyOptions<'_> {
        crate::instances::InstanceCopyOptions {
            group: self.group.trim(),
            icon: if self.icon.is_empty() { "default" } else { self.icon.as_str() },
            keep_playtime: self.keep_playtime,
            copy_game_options: self.copy_game_options,
            copy_saves: self.copy_saves,
            copy_resource_packs: self.copy_respacks,
            copy_shader_packs: self.copy_shaderpacks,
            copy_servers: self.copy_servers,
            copy_mods: self.copy_mods,
            copy_screenshots: self.copy_screenshots,
        }
    }

    pub(super) fn copy_options(&mut self) -> [(&mut bool, &'static str); 8] {
        [
            (&mut self.keep_playtime, "Keep play time"),
            (&mut self.copy_screenshots, "Copy screenshots"),
            (&mut self.copy_saves, "Copy saves"),
            (&mut self.copy_shaderpacks, "Copy shader packs"),
            (&mut self.copy_game_options, "Copy game options"),
            (&mut self.copy_servers, "Copy servers"),
            (&mut self.copy_respacks, "Copy resource packs"),
            (&mut self.copy_mods, "Copy mods"),
        ]
    }
}

pub(super) enum Dialog {
    New(Box<NewForm>),
    Settings(SettingPage),
    Edit(Instance, EditPage, NotesDraft),
    Demo(Instance, DemoNameDraft),
    GroupIcon(String, IconPickerDraft),
    InstanceIcon(Instance, IconPickerDraft),
    Shortcut(Instance, ShortcutDraft),
    Text(Action, Instance, String, bool),
    Copy(CopyForm),
    Delete(Instance),
    RenameGroup { group: String, name: String, focus: bool },
    RenameGroupWarning { message: String, focus: bool },
    DeleteGroup { group: String, focus: bool },
    About(AboutTab),
    Export(PackExportForm),
    Skins(Box<SkinManageState>),
}

pub(super) struct IconPickerDraft {
    pub(super) picker: IconPicker,
    pub(super) library: IconLibrary,
    pub(super) entries: Vec<IconEntry>,
    pub(super) last_scan: Instant,
}

impl IconPickerDraft {
    pub(super) fn new(library: IconLibrary, key: String) -> Self {
        let mut draft = Self {
            picker: IconPicker::new(key),
            library,
            entries: Vec::new(),
            last_scan: Instant::now(),
        };
        draft.update_entries();
        draft
    }

    pub(super) fn update_entries(&mut self) {
        self.entries = instance_icons::KEYS.iter().copied()
            .chain(self.library.keys().filter(|key| !instance_icons::KEYS.contains(key)))
            .map(|key| {
                let removable = self.library.path(key).is_some();
                IconEntry {
                    key: key.to_owned(),
                    label: self.library.label(key).unwrap_or(key).to_owned(),
                    builtin: !removable && instance_icons::KEYS.contains(&key),
                    removable,
                }
            })
            .collect();
        self.entries.sort_by_cached_key(|entry| {
            (entry.label != entry.key, entry.key.to_lowercase())
        });
    }
}

impl Dialog {
    pub(super) fn nested_icon_picker(&mut self) -> Option<&mut Option<IconPickerDraft>> {
        match self {
            Self::New(form) => Some(&mut form.icon_picker),
            Self::Copy(form) => Some(&mut form.icon_picker),
            Self::Shortcut(_, form) => Some(&mut form.icon_picker),
            _ => None,
        }
    }

    pub(super) fn is_picking_icon(&self) -> bool {
        match self {
            Self::New(form) => form.icon_picker.is_some(),
            Self::Copy(form) => form.icon_picker.is_some(),
            Self::Shortcut(_, form) => form.icon_picker.is_some(),
            Self::GroupIcon(..) | Self::InstanceIcon(..) => true,
            _ => false,
        }
    }

    pub(super) fn cancel_nested_icon_picker(&mut self) -> bool {
        self.nested_icon_picker().is_some_and(|picker| picker.take().is_some())
    }
}

pub(super) struct DemoNameDraft {
    pub(super) name: String,
    pub(super) allow_invalid: bool,
    pub(super) focus: bool,
}


impl Launcher {
    pub(super) fn protect_dialog_on_close(&mut self, ctx: &Context) {
        if ctx.input(|input| input.viewport().close_requested()) {
            self.flush_pending_saves(ctx, true);
        }
        if ctx.input(|input| input.viewport().close_requested()) && self.request_close_dialog(ctx) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
    }

    pub(super) fn shortcuts(&mut self, ctx: &Context) {
        if self.shell_busy() || ctx.memory(|memory| memory.any_popup_open()) {
            return;
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F5)) {
            self.reload();
            return;
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::F10)) {
            self.preferences.show_menu_bar = !self.preferences.show_menu_bar;
            self.save_preferences();
        }
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Num0)) {
            self.set_active_account(String::new());
        }
        let num_keys = [
            egui::Key::Num1,
            egui::Key::Num2,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
            egui::Key::Num6,
            egui::Key::Num7,
            egui::Key::Num8,
            egui::Key::Num9,
        ];
        for (idx, &num_key) in num_keys.iter().enumerate() {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, num_key)) {
                if let Some(account) = self.accounts.get(idx) {
                    self.set_active_account(account.uuid.clone());
                }
                break;
            }
        }
        let keys = [
            (egui::Modifiers::COMMAND, egui::Key::N, Action::New),
            (egui::Modifiers::COMMAND, egui::Key::O, Action::Launch),
            (egui::Modifiers::COMMAND, egui::Key::I, Action::Edit),
            (egui::Modifiers::COMMAND, egui::Key::G, Action::Group),
            (egui::Modifiers::COMMAND, egui::Key::D, Action::Copy),
            (egui::Modifiers::COMMAND, egui::Key::K, Action::Kill),
            (egui::Modifiers::NONE, egui::Key::Enter, Action::Launch),
            (egui::Modifiers::NONE, egui::Key::F2, Action::Rename),
            (egui::Modifiers::NONE, egui::Key::Delete, Action::Delete),
        ];
        for (modifiers, key, action) in keys {
            if self.enabled(action)
                && (modifiers != egui::Modifiers::NONE || !ctx.wants_keyboard_input())
                && ctx.input_mut(|input| input.consume_key(modifiers, key))
            {
                self.act(ctx, action);
                break;
            }
        }
        if self.enabled(Action::Launch) && !ctx.wants_keyboard_input() {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::O)) {
                if let Some(instance) = self.selected_instance().cloned() {
                    self.launch_offline(ctx, instance);
                }
            } else if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::ALT, egui::Key::O))
                && let Some(instance) = self.selected_instance().cloned() {
                    self.launch_demo(instance);
                }
        }
    }

    pub(super) fn request_close_dialog(&mut self, ctx: &Context) -> bool {
        if self.error.take().is_some() {
            return true;
        }
        if let Some(job) = &self.modpack_install {
            if job.request_close() {
                self.modpack_install = None;
            }
            return true;
        }
        if self.dialog.as_mut().is_some_and(Dialog::cancel_nested_icon_picker) {
            return true;
        }
        match &mut self.dialog {
            Some(Dialog::Export(form)) if form.cancel_if_working() => true,
            Some(Dialog::Edit(..)) => {
                let Some(Dialog::Edit(instance, page, mut notes)) = self.dialog.take() else {
                    return false;
                };
                if !self.finish_edit_instance_close(&instance, &mut notes) {
                    self.dialog = Some(Dialog::Edit(instance, page, notes));
                    return true;
                }
                self.clear_editor_state();
                true
            }
            Some(_) => {
                if let Some(dialog) = self.dialog.take() {
                    match dialog {
                        Dialog::Settings(_) => {
                            self.restore_settings_backup(ctx);
                            self.resume_after_settings();
                        }
                        Dialog::Skins(state) => {
                            if state.return_to_settings && self.dialog.is_none() {
                                self.dialog = Some(Dialog::Settings(SettingPage::Accounts));
                            }
                        }
                        Dialog::Edit(..) => self.clear_editor_state(),
                        Dialog::New(mut form) => form.ftb.close_page(),
                        _ => {}
                    }
                }
                true
            }
            None => false,
        }
    }

    pub(super) fn render_dialog_contents(
        &mut self,
        ui: &mut Ui,
        dialog: &mut Dialog,
        body_height: f32,
    ) -> bool {
        match dialog {
            Dialog::New(form) => self.new_instance(ui, form, body_height),
            Dialog::Export(form) => self.pack_export_dialog(ui, form, body_height),
            Dialog::Demo(instance, draft) => {
                ui.label("Player name");
                let input = ui.add(egui::TextEdit::singleline(&mut draft.name).desired_width(ui.available_width()));
                if draft.focus && !ui.is_sizing_pass() {
                    input.request_focus();
                    draft.focus = false;
                }
                ui.checkbox(&mut draft.allow_invalid, "Allow invalid usernames")
                    .on_hover_text("Valid names use 3–16 English letters, numbers, or underscores.");
                let valid = auth::valid_demo_name(&draft.name, draft.allow_invalid);
                let (play, cancel) = dialog_buttons(ui, |ui| (
                    ui.add_enabled(valid, egui::Button::new("Play Demo")).clicked(),
                    ui.button("Cancel").clicked(),
                ));
                if valid && (play || pressed_enter(ui, &input)) && !ui.is_sizing_pass() {
                    self.launch_with_mode(
                        ui.ctx(),
                        instance.clone(),
                        None,
                        None,
                        LaunchSessionMode::Demo(draft.name.clone()),
                    );
                    false
                } else {
                    !cancel
                }
            }
            Dialog::Settings(page) => self.settings(ui, page, body_height),
            Dialog::Edit(instance, page, notes) => {
                self.edit(ui, instance, page, notes, body_height)
            }
            Dialog::GroupIcon(group, draft) => match self.show_icon_picker(ui, draft, body_height) {
                Some(true) => !self.save_group_icon(group, draft.picker.selected()),
                Some(false) => false,
                None => true,
            },
            Dialog::InstanceIcon(instance, draft) => match self.show_icon_picker(ui, draft, body_height) {
                Some(true) => {
                    let selected = draft.picker.selected();
                    let key = if selected.is_empty() { "default" } else { selected };
                    !self.apply_text(Action::Icon, instance, key)
                }
                Some(false) => false,
                None => true,
            },
            Dialog::Shortcut(instance, form) => {
                self.shortcut_dialog(ui, instance, form, body_height)
            }
            Dialog::Text(action, instance, value, focus) => {
                let prompt = if matches!(action, Action::Group) { "Group" } else { "Name" };
                ui.label(prompt);
                let edit = ui.add(egui::TextEdit::singleline(value)
                    .desired_width(ui.available_width())
                    .char_limit(128));
                if *focus && !ui.is_sizing_pass() {
                    edit.request_focus();
                    *focus = false;
                }
                let ready = matches!(action, Action::Group) || !value.trim().is_empty();
                let enter = ready && pressed_enter(ui, &edit);
                let (ok, cancel) = dialog_buttons(ui, |ui| (
                    ui.add_enabled(ready, egui::Button::new("OK")).clicked(),
                    ui.button("Cancel").clicked(),
                ));
                !cancel && (!(ok || enter) || !self.apply_text(*action, instance, value))
            }
            Dialog::Copy(form) => self.copy_dialog(ui, form, body_height),
            Dialog::Delete(instance) => {
                ui.label(format!("Delete the instance ‘{}’?", instance.name));
                ui.label("You can restore it from the Edit menu.");
                let (delete, cancel) = dialog_buttons(ui, |ui| {
                    (ui.button("Delete").clicked(), ui.button("Cancel").clicked())
                });
                if delete {
                    match self.store.delete(instance) {
                        Ok(()) => {
                            if self.preferences.applied_instance_commands.remove(&instance.id).is_some() {
                                self.save_preferences();
                            }
                            self.reload();
                            return false;
                        }
                        Err(error) => self.show_error(error),
                    }
                }
                !cancel
            }
            Dialog::RenameGroup { group, name, focus } => {
                ui.label("Enter a new group name.");
                let input = ui.add(egui::TextEdit::singleline(name).desired_width(ui.available_width()));
                if *focus && !ui.is_sizing_pass() {
                    input.request_focus();
                    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), input.id) {
                        let end = egui::text::CCursor::new(name.chars().count());
                        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::default(), end)));
                        state.store(ui.ctx(), input.id);
                    }
                    *focus = false;
                }
                let (ok, cancel) = group_dialog_buttons(ui, "OK", "Cancel");
                if cancel.clicked() {
                    return false;
                }
                if ok.clicked() || pressed_enter(ui, &input) {
                    match self.store.rename_group(group, name) {
                        Ok(()) => self.reload(),
                        Err(error) => self.dialog = Some(Dialog::RenameGroupWarning {
                            message: format!("{error:#}"),
                            focus: true,
                        }),
                    }
                    return false;
                }
                true
            }
            Dialog::RenameGroupWarning { message, focus } => {
                ui.label(message.as_str());
                let ok = dialog_buttons(ui, |ui| ui.button("OK"));
                if *focus && !ui.is_sizing_pass() {
                    ok.request_focus();
                    *focus = false;
                }
                !ok.clicked()
            }
            Dialog::DeleteGroup { group, focus } => {
                ui.label(format!("Are you sure you want to delete the group '{group}'?"));
                let (yes, no) = group_dialog_buttons(ui, "Yes", "No");
                if *focus && !ui.is_sizing_pass() {
                    yes.request_focus();
                    *focus = false;
                }
                if yes.clicked() {
                    match self.store.delete_group(group) {
                        Ok(()) => {
                            self.reload();
                            return false;
                        }
                        Err(error) => self.show_error(error),
                    }
                }
                !no.clicked()
            }
            Dialog::About(tab) => {
                ui.vertical_centered(|ui| {
                    self.artwork
                        .instance_icon(ui, &self.store.root, "prismlauncher", 64.0);
                    ui.add_space(4.0);
                    ui.heading("Prism Launcher");
                    ui.label(RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION"))).weak());
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    page_tab(ui, tab, AboutTab::About, "About");
                    page_tab(ui, tab, AboutTab::Credits, "Credits");
                    page_tab(ui, tab, AboutTab::License, "License");
                });
                ui.separator();
                match tab {
                    AboutTab::About => {
                        ui.label(
                            "A custom launcher that makes managing Minecraft easier by allowing \
                            you to have multiple instances of Minecraft at once.",
                        );
                        ui.add_space(6.0);
                        ui.label(RichText::new(format!("Platform: {} / {}", std::env::consts::OS, std::env::consts::ARCH)).small());
                        ui.add_space(6.0);
                        ui.hyperlink_to("Upstream Prism Launcher", "https://prismlauncher.org/");
                        ui.hyperlink_to("Prism Launcher Wiki", WIKI);
                        ui.hyperlink_to("Prism Launcher News", NEWS);
                        ui.hyperlink_to("Discord", "https://discord.gg/prismlauncher");
                        ui.hyperlink_to("GitHub Repository", "https://github.com/PrismLauncher/PrismLauncher");
                    }
                    AboutTab::Credits => {
                        egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                            ui.label(RichText::new("Prism Launcher Contributors & Maintainers").strong());
                            ui.label("Sefa Eyeoglu (scrumplex), TheKodeToad, and all Prism Launcher contributors.");
                            ui.add_space(6.0);
                            ui.label(RichText::new("MultiMC Contributors").strong());
                            ui.label("Petr Mrázek (peterix), flow86, and the MultiMC team.");
                            ui.add_space(6.0);
                            ui.label(RichText::new("Prism Rust").strong());
                            ui.label("Unofficial Rust reimplementation for high performance and native desktop integration.");
                        });
                    }
                    AboutTab::License => {
                        egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                            ui.label(RichText::new("GNU General Public License v3.0 (GPL-3.0-only)").strong());
                            ui.add_space(4.0);
                            ui.label("This program is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, version 3.");
                            ui.hyperlink_to("View License Online", "https://www.gnu.org/licenses/gpl-3.0.html");
                        });
                    }
                }
                !dialog_buttons(ui, |ui| ui.button("Close").clicked())
            }
            Dialog::Skins(state) => {
                let target_account = state
                    .account_uuid
                    .as_deref()
                    .and_then(|uuid| self.accounts.iter().find(|a| a.uuid == uuid))
                    .cloned();
                match state.show(ui, &self.store.root, target_account.as_ref(), body_height) {
                    SkinDialogOutcome::KeepOpen => true,
                    SkinDialogOutcome::Close { changed_accounts } => {
                        if changed_accounts {
                            self.load_accounts();
                            self.artwork.invalidate_account_faces();
                            self.flash = "Account skin updated.".into();
                        }
                        false
                    }
                    SkinDialogOutcome::OpenFolder(dir) => {
                        if let Err(err) = fs::create_dir_all(&dir) {
                            self.show_error(err.into());
                        } else {
                            self.open(&dir);
                        }
                        true
                    }
                    SkinDialogOutcome::ImportUrl { request_id, url } => {
                        let tx = self.tx.clone();
                        let ctx = ui.ctx().clone();
                        thread::spawn(move || {
                            let result = run_guarded(|| {
                                crate::skins::requests::download_skin_from_url(&url)
                            });
                            let _ = tx.send(Event::SkinUrlImported { request_id, result });
                            ctx.request_repaint();
                        });
                        true
                    }
                    SkinDialogOutcome::ImportUser {
                        request_id,
                        username,
                        capes_dir,
                    } => {
                        let tx = self.tx.clone();
                        let ctx = ui.ctx().clone();
                        thread::spawn(move || {
                            let result = run_guarded(|| {
                                crate::skins::requests::lookup_player_skin(
                                    &username,
                                    Some(&capes_dir),
                                )
                            });
                            let _ = tx.send(Event::SkinUserImported {
                                request_id,
                                username,
                                result,
                            });
                            ctx.request_repaint();
                        });
                        true
                    }
                    SkinDialogOutcome::Error(err) => {
                        self.show_error(err);
                        true
                    }
                }
            }
        }
    }

    pub(super) fn show_dialog(&mut self, ctx: &Context) -> bool {
        let Some(mut dialog) = self.dialog.take() else {
            return false;
        };
        let (label, id, wide) = match &dialog {
            Dialog::New(_) => ("New Instance".into(), "new-instance", true),
            Dialog::Settings(_) => ("Settings".into(), "settings", true),
            Dialog::Edit(instance, _, _) => (
                format!("Edit Instance ({})", instance.name),
                "edit-instance",
                true,
            ),
            Dialog::GroupIcon(..) | Dialog::InstanceIcon(..) => ("Pick icon".into(), "pick-icon", true),
            Dialog::Text(action, _, _, _) => (
                match action {
                    Action::Rename => "Rename Instance",
                    Action::Group => "Change Group",
                    _ => "Instance",
                }
                .into(),
                "instance-text",
                false,
            ),
            Dialog::Copy(_) => ("Copy Instance".into(), "copy-instance", true),
            Dialog::Shortcut(..) => ("Create Instance Shortcut".into(), "create-shortcut", true),
            Dialog::Demo(..) => ("Choose Demo Player Name".into(), "demo-name", false),
            Dialog::Delete(_) => ("Delete Instance".into(), "delete-instance", false),
            Dialog::RenameGroup { .. } => ("Rename group".into(), "rename-group", false),
            Dialog::RenameGroupWarning { .. } => ("Cannot rename group".into(), "rename-group-warning", false),
            Dialog::DeleteGroup { .. } => ("Delete group".into(), "delete-group", false),
            Dialog::About(_) => ("About Prism Launcher".into(), "about", false),
            Dialog::Skins(_) => ("Skin Upload".into(), "skin-manage", true),
            Dialog::Export(form) => (
                match form.format() {
                    pack_export::Format::PrismZip => {
                        format!("Export Instance - Prism Launcher {}", env!("CARGO_PKG_VERSION"))
                    }
                    pack_export::Format::Modrinth => "Export Modrinth Pack".to_string(),
                    pack_export::Format::CurseForge => "Export CurseForge Pack".to_string(),
                },
                "export-instance",
                true,
            ),
        };
        let target_max_width = match &dialog {
            Dialog::GroupIcon(..) | Dialog::InstanceIcon(..) => 636.0,
            Dialog::Copy(_) => 535.0,
            Dialog::Shortcut(..) => 410.0,
            Dialog::New(_) => 730.0,
            Dialog::Settings(_) => 640.0,
            Dialog::Edit(_, _, _) => 880.0,
            Dialog::About(_) => 460.0,
            Dialog::Skins(_) => 940.0,
            Dialog::Export(form) => match form.format() {
                pack_export::Format::PrismZip => 720.0,
                pack_export::Format::Modrinth | pack_export::Format::CurseForge => 650.0,
            },
            _ if wide => 560.0,
            _ => 360.0,
        };
        let target_body_height = match &dialog {
            Dialog::GroupIcon(..) | Dialog::InstanceIcon(..) => 475.0,
            Dialog::Copy(_) => 312.0,
            Dialog::Shortcut(..) => 290.0,
            Dialog::New(_) => 604.0,
            Dialog::Settings(_) => 610.0,
            Dialog::Edit(_, _, _) => 580.0,
            Dialog::Skins(_) => 680.0,
            Dialog::Export(form) => match form.format() {
                pack_export::Format::PrismZip => 625.0,
                pack_export::Format::Modrinth | pack_export::Format::CurseForge => 532.0,
            },
            _ => 280.0,
        };

        let mut keep_open = true;
        let mut escape_requested = false;
        let mut error_shown = false;

        let detach_dialog = match (&dialog, &self.settings_backup) {
            (Dialog::Settings(_), Some(backup)) => backup.detach_dialogs,
            _ => self.preferences.detach_dialogs,
        };
        if detach_dialog {
            let vp_id = egui::ViewportId::from_hash_of(id);
            let inner_size = match &dialog {
                Dialog::New(_) => {
                    let max_h = ctx
                        .input(|i| i.viewport().monitor_size)
                        .map_or(626.0, |m| (m.y - 98.0).clamp(540.0, 626.0));
                    [730.0, max_h]
                }
                Dialog::Settings(_) => {
                    let max_h = ctx
                        .input(|i| i.viewport().monitor_size)
                        .map_or(680.0, |m| (m.y - 98.0).clamp(520.0, 680.0));
                    [640.0, max_h]
                }
                Dialog::Edit(_, _, _) => {
                    let max_h = ctx
                        .input(|i| i.viewport().monitor_size)
                        .map_or(580.0, |m| (m.y - 98.0).clamp(480.0, 620.0));
                    [880.0, max_h]
                }
                Dialog::Skins(_) => {
                    let max_h = ctx
                        .input(|i| i.viewport().monitor_size)
                        .map_or(720.0, |m| (m.y - 98.0).clamp(520.0, 757.0));
                    [968.0, max_h]
                }
                _ => [target_max_width + 40.0, target_body_height + 80.0],
            };
            let min_size = if matches!(dialog, Dialog::Edit(..)) {
                [680.0, 480.0]
            } else {
                [380.0, 260.0]
            };
            let builder = egui::ViewportBuilder::default()
                .with_title(&label)
                .with_inner_size(inner_size)
                .with_min_inner_size(min_size)
                .with_resizable(true);

            ctx.show_viewport_immediate(vp_id, builder, |vp_ctx, _class| {
                let close_requested = vp_ctx.input(|i| i.viewport().close_requested());
                if close_requested {
                    keep_open = self.handle_detached_dialog_close(vp_ctx, &mut dialog);
                    if keep_open {
                        vp_ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    }
                }
                if keep_open
                    && !close_requested
                    && self.error.is_none()
                    && !vp_ctx.memory(|memory| memory.any_popup_open())
                    && vp_ctx.input_mut(|input| {
                        input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                    })
                    && !dialog.cancel_nested_icon_picker()
                {
                    match &mut dialog {
                        Dialog::Export(form) if form.cancel_if_working() => {}
                        Dialog::Edit(instance, _, notes) => {
                            if self.finish_edit_instance_close(instance, notes) {
                                keep_open = false;
                            }
                        }
                        Dialog::Settings(_) => {
                            self.restore_settings_backup(vp_ctx);
                            keep_open = false;
                        }
                        _ => {
                            keep_open = false;
                        }
                    }
                }
                if !keep_open {
                    vp_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }

                let style = vp_ctx.style();
                let fill = if matches!(dialog, Dialog::New(_) | Dialog::Settings(_) | Dialog::Edit(..)) {
                    style.visuals.panel_fill
                } else if style.visuals.dark_mode {
                    Color32::from_rgb(30, 30, 30)
                } else {
                    style.visuals.window_fill
                };
                let body_h = (vp_ctx.screen_rect().height() - 70.0).max(0.0);

                let panel_margin = match &dialog {
                    Dialog::Settings(_) | Dialog::Edit(..) => Margin::ZERO,
                    Dialog::New(_) => Margin::same(11),
                    _ => Margin { left: 16, right: 16, top: 12, bottom: 14 },
                };

                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::central_panel(&style)
                            .fill(fill)
                            .inner_margin(panel_margin),
                    )
                    .show(vp_ctx, |ui| {
                        if self.error.is_some() {
                            ui.disable();
                        }
                        let is_multipane = matches!(
                            dialog,
                            Dialog::Edit(..)
                                | Dialog::Settings(..)
                                | Dialog::New(..)
                                | Dialog::Export(..)
                                | Dialog::Copy(..)
                                | Dialog::Shortcut(..)
                                | Dialog::GroupIcon(..)
                                | Dialog::InstanceIcon(..)
                                | Dialog::About(..)
                                | Dialog::Skins(..)
                        );
                        let still_open = if is_multipane {
                            let avail_h = ui.available_height();
                            self.render_dialog_contents(ui, &mut dialog, avail_h)
                        } else {
                            let panel_height = ui.available_height();
                            dialog_body(ui, panel_height, |ui| {
                                self.render_dialog_contents(ui, &mut dialog, body_h)
                            })
                        };
                        if !still_open {
                            keep_open = false;
                            vp_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                if keep_open && self.error.is_some() {
                    error_shown = true;
                    self.show_error_dialog(vp_ctx);
                }
            });
        } else {
            let available = ctx.screen_rect().size();
            let width = (available.x - 56.0).clamp(100.0, target_max_width);
            let body_height = if matches!(dialog, Dialog::Edit(..)) {
                target_body_height.min((available.y - 60.0).max(364.0))
            } else {
                target_body_height.min((available.y - 140.0).max(100.0))
            };

            let style = ctx.style();
            let modal_fill = if matches!(dialog, Dialog::New(_) | Dialog::Settings(_) | Dialog::Edit(..)) {
                style.visuals.panel_fill
            } else if style.visuals.dark_mode {
                Color32::from_rgb(30, 30, 30)
            } else {
                style.visuals.window_fill
            };
            let modal_stroke = if style.visuals.dark_mode {
                Stroke::new(1.0_f32, Color32::from_rgb(55, 55, 55))
            } else {
                style.visuals.widgets.noninteractive.bg_stroke
            };
            let backdrop = if style.visuals.dark_mode {
                Color32::from_black_alpha(180)
            } else {
                Color32::from_black_alpha(110)
            };

            let modal_margin = match &dialog {
                Dialog::Settings(_) | Dialog::Edit(..) => Margin::ZERO,
                Dialog::New(_) => Margin::same(11),
                _ => Margin { left: 16, right: 16, top: 10, bottom: 14 },
            };
            let modal_frame = egui::Frame::new()
                .fill(modal_fill)
                .stroke(modal_stroke)
                .corner_radius(8)
                .inner_margin(modal_margin);
            let modal_area = egui::Modal::default_area(Id::new(id)).constrain(true);
            let modal = egui::Modal::new(Id::new(id))
                .area(modal_area)
                .backdrop_color(backdrop)
                .frame(modal_frame)
                .show(ctx, |ui| {
                    ui.set_width(width);
                    ui.set_max_width(width);
                    if self.error.is_some() {
                        ui.disable();
                    }
                    if matches!(dialog, Dialog::RenameGroup { .. } | Dialog::RenameGroupWarning { .. } | Dialog::DeleteGroup { .. }) {
                        ui.heading(&label);
                    }
                    let is_multipane = matches!(
                        dialog,
                        Dialog::Edit(..)
                            | Dialog::Settings(..)
                            | Dialog::New(..)
                            | Dialog::Export(..)
                            | Dialog::Copy(..)
                            | Dialog::Shortcut(..)
                            | Dialog::GroupIcon(..)
                            | Dialog::InstanceIcon(..)
                            | Dialog::About(..)
                            | Dialog::Skins(..)
                    );
                    let k = if is_multipane {
                        self.render_dialog_contents(ui, &mut dialog, body_height)
                    } else {
                        let height = (available.y - 40.0).max(100.0);
                        dialog_body(ui, height, |ui| {
                            self.render_dialog_contents(ui, &mut dialog, body_height)
                        })
                    };
                    if !k {
                        keep_open = false;
                    }
                });

            escape_requested = keep_open && self.error.is_none() && dialog_escape(ctx, &modal);
        }

        if keep_open {
            self.dialog = Some(dialog);
            if escape_requested {
                self.request_close_dialog(ctx);
            }
        } else {
            match dialog {
                Dialog::Edit(..) => self.clear_editor_state(),
                Dialog::Settings(_) => {
                    if !matches!(self.dialog, Some(Dialog::Skins(_))) {
                        self.clear_settings_ui_state();
                        self.resume_after_settings();
                    }
                }
                Dialog::Skins(state) => {
                    if state.return_to_settings && self.dialog.is_none() {
                        self.dialog = Some(Dialog::Settings(SettingPage::Accounts));
                    }
                }
                Dialog::New(mut form) => {
                    form.ftb.close_page();
                    if matches!(self.dialog, Some(Dialog::Settings(SettingPage::Services))) {
                        self.new_instance_draft = Some(form);
                    }
                }
                _ => {}
            }
        }
        error_shown
    }

    /// Resolves a detached viewport close request while keeping the dialog open for active overlays or dirty state.
    pub(super) fn handle_detached_dialog_close(&mut self, vp_ctx: &Context, dialog: &mut Dialog) -> bool {
        if self.error.take().is_some() || dialog.cancel_nested_icon_picker() {
            return true;
        }
        match dialog {
            Dialog::Export(form) if form.cancel_if_working() => true,
            Dialog::Edit(instance, _, notes) => !self.finish_edit_instance_close(instance, notes),
            Dialog::Settings(_) => {
                self.restore_settings_backup(vp_ctx);
                false
            }
            _ => false,
        }
    }

    pub(super) fn show_error_dialog(&mut self, ctx: &Context) {
        let Some(error) = &self.error else {
            return;
        };
        let available = ctx.screen_rect().size();
        let modal_area = egui::Modal::default_area(Id::new("launch-error"))
            .constrain(true);
        let modal = egui::Modal::new(Id::new("launch-error"))
            .area(modal_area)
            .show(ctx, |ui| {
            ui.set_width((available.x - 56.0).clamp(100.0, 410.0));
            ui.set_max_height((available.y - 40.0).max(100.0));
            ui.heading("Prism Launcher");
            ui.separator();
            dialog_body(ui, (available.y - 126.0).max(100.0), |ui| {
                ui.label(error);
            });
            dialog_buttons(ui, |ui| ui.button("OK").clicked())
        });
        if modal.inner || dialog_escape(ctx, &modal) {
            self.error = None;
        }
    }

    pub(super) fn apply_text(&mut self, action: Action, instance: &Instance, value: &str) -> bool {
        let result = match action {
            Action::Rename => self
                .store
                .rename(instance, value)
                .map(|()| instance.id.clone()),
            Action::Group => self
                .store
                .set_group(instance, value)
                .map(|()| instance.id.clone()),
            Action::Icon => self
                .store
                .set_icon(instance, value)
                .map(|()| instance.id.clone()),
            Action::Copy => self.store.copy(instance, value).map(|copy| copy.id),
            _ => return true,
        };
        match result {
            Ok(id) => {
                self.reload();
                self.select(id);
                true
            }
            Err(error) => {
                self.show_error(error);
                false
            }
        }
    }

    pub(super) fn copy_dialog(&mut self, ui: &mut Ui, form: &mut CopyForm, body_height: f32) -> bool {
        if let Some(draft) = &mut form.icon_picker {
            if let Some(accepted) = self.show_icon_picker(ui, draft, body_height) {
                if accepted {
                    form.icon = draft.picker.selected().to_owned();
                }
                form.icon_picker = None;
            }
            return true;
        }

        let enter = dialog_body(ui, (body_height - 46.0).max(90.0), |ui| {
            ui.vertical_centered(|ui| {
                let (rect, button) = ui.allocate_exact_size(vec2(86.0, 86.0), Sense::click());
                let style = ui.style().interact(&button);
                ui.painter().rect(rect, 4.0, style.bg_fill, style.bg_stroke, egui::StrokeKind::Inside);
                let mut preview = ui.new_child(egui::UiBuilder::new().max_rect(rect)
                    .layout(Layout::centered_and_justified(egui::Direction::TopDown)));
                self.artwork.instance_icon(&mut preview, &self.store.root, &form.icon, 80.0);
                if button.clicked() {
                    form.icon_picker = self.open_icon_picker(&form.icon);
                }
                button.on_hover_text("Choose icon");
            });

            let name = ui.add(egui::TextEdit::singleline(&mut form.name)
                .desired_width(ui.available_width()).hint_text("Name"));
            if form.focus_name && !ui.is_sizing_pass() {
                name.request_focus();
                form.focus_name = false;
            }
            ui.separator();
            let group_enter = ui.horizontal(|ui| {
                ui.label("Group");
                let width = ui.available_width();
                let field = new_instance_group_field(ui, &mut form.group, &self.instances, width);
                pressed_enter(ui, &field)
            }).inner;

            group_box(ui, "Instance Copy Options", |ui| {
                let mut options = form.copy_options();
                egui::Grid::new("copy-options-grid")
                    .num_columns(2)
                    .spacing([20.0, 6.0])
                    .min_col_width((ui.available_width() - 20.0) * 0.5)
                    .show(ui, |ui| {
                        for (index, (option, label)) in options.iter_mut().enumerate() {
                            let checkbox = ui.checkbox(option, *label);
                            match *label {
                                "Copy game options" => {
                                    checkbox.on_hover_text("Copy the in-game options like FOV, max framerate, etc.");
                                }
                                "Copy mods" => {
                                    checkbox.on_hover_text("Disabling this keeps the mod loader but omits mods and their configs.");
                                }
                                _ => {}
                            }
                            if index % 2 == 1 { ui.end_row(); }
                        }

                        let mut selected_all = options.iter().all(|(value, _)| **value);
                        ui.label("");
                        if ui.checkbox(&mut selected_all, "Select all").changed() {
                            for (value, _) in options { *value = selected_all; }
                        }
                    });
            });
            group_enter || pressed_enter(ui, &name)
        });

        let name = form.name.trim();
        let ready = !name.is_empty();
        let (ok, cancel, help) = dialog_buttons(ui, |ui| {
            if cfg!(target_os = "macos") {
                let ok = ui.add_enabled(ready, egui::Button::new("OK")).clicked();
                (ok, ui.button("Cancel").clicked(), ui.button("Help").clicked())
            } else {
                let help = ui.button("Help").clicked();
                let cancel = ui.button("Cancel").clicked();
                (ui.add_enabled(ready, egui::Button::new("OK")).clicked(), cancel, help)
            }
        });
        if help {
            ui.ctx().open_url(egui::OpenUrl::new_tab("https://prismlauncher.org/wiki/help-pages/instance-copy"));
        }
        if cancel { return false; }
        if !ready || !(ok || enter) || ui.is_sizing_pass() { return true; }
        match self.store.copy_with_options(&form.instance, name, form.options()) {
            Ok(instance) => {
                self.reload();
                self.select(instance.id);
                self.flash = format!("Copied to {}.", instance.name);
                false
            }
            Err(error) => {
                self.show_error(error);
                true
            }
        }
    }

    pub(super) fn shortcut_dialog(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        form: &mut ShortcutDraft,
        height: f32,
    ) -> bool {
        if let Some(picker) = &mut form.icon_picker {
            if let Some(accepted) = self.show_icon_picker(ui, picker, height) {
                if accepted {
                    form.icon = picker.picker.selected().to_owned();
                }
                form.icon_picker = None;
            }
            return true;
        }

        let (supported, checking) = if form.has_worlds() {
            let request = self.world_join_support.entry(instance.version.clone()).or_default();
            if matches!(request, Request::Idle) && !ui.is_sizing_pass() {
                let (root, version) = (self.store.root.clone(), instance.version.clone());
                *request = spawn_request(ui.ctx(), &self.tx, move |id| {
                    let result = minecraft::supports_world_join(&root, &version);
                    Event::WorldJoinSupport(version, id, result)
                });
            }
            (request.ready() == Some(&true), matches!(request, Request::Loading(_)))
        } else {
            (false, false)
        };

        match form.show(ui, &instance.name, &self.accounts, supported, checking, |ui, key| {
            self.artwork.instance_icon(ui, &self.store.root, key, 80.0);
        }) {
            ShortcutDialogAction::KeepOpen => true,
            ShortcutDialogAction::Cancel => false,
            ShortcutDialogAction::PickIcon => {
                form.icon_picker = self.open_icon_picker(&form.icon);
                true
            }
            ShortcutDialogAction::Create(request) => match self.create_instance_shortcut(instance, request) {
                Ok(created) => !created,
                Err(error) => {
                    self.show_error(error);
                    true
                }
            },
        }
    }

    pub(super) fn create_instance_shortcut(&mut self, instance: &Instance, request: ShortcutRequest) -> Result<bool> {
        let Some(path) = request.output_path()? else { return Ok(false) };
        let icons = self.configured_folder(&self.preferences.icons_folder, "icons");
        let icon = shortcut_dialog::save_icon(&self.store.root, &icons, &request.icon)?;
        shortcut::create_with_options(
            &path,
            &self.store.root,
            &instance.id,
            shortcut::ShortcutOptions {
                name: &request.name,
                target: request.target.as_ref(),
                profile: request.profile.as_deref(),
                icon: icon.as_deref(),
            },
        )?;
        self.flash = format!("Created shortcut for {}.", instance.name);
        Ok(true)
    }

    pub(super) fn choose_group_icon(&mut self, group: &str) {
        let icon = self.group_icons.get(group).cloned().unwrap_or_default();
        if let Some(picker) = self.open_icon_picker(&icon) {
            self.dialog = Some(Dialog::GroupIcon(group.to_owned(), picker));
        }
    }

    pub(super) fn open_icon_picker(&mut self, key: &str) -> Option<IconPickerDraft> {
        let folder = self.configured_folder(&self.preferences.icons_folder, "icons");
        match IconLibrary::read(folder) {
            Ok(library) => {
                self.artwork.clear_custom_cache();
                let key = if key == "default" { "grass" } else { key };
                Some(IconPickerDraft::new(library, key.to_owned()))
            }
            Err(error) => {
                self.show_error(error.context("Reading instance icons"));
                None
            }
        }
    }

    pub(super) fn refresh_icon_picker(&mut self, draft: &mut IconPickerDraft) {
        draft.last_scan = Instant::now();
        self.artwork.clear_custom_cache();
        match IconLibrary::read(draft.library.root().to_owned()) {
            Ok(library) => {
                draft.library = library;
                draft.update_entries();
            }
            Err(error) => self.show_error(error.context("Reading instance icons")),
        }
    }

    pub(super) fn import_picker_icons(&mut self, draft: &mut IconPickerDraft, paths: Vec<PathBuf>) {
        let mut first = None;
        let mut errors = Vec::new();
        for path in paths {
            match draft.library.import(&path) {
                Ok(key) => { first.get_or_insert(key); }
                Err(error) => errors.push(format!("{}: {error:#}", path.display())),
            }
        }
        if let Some(key) = first {
            self.refresh_icon_picker(draft);
            draft.picker.select(key);
        }
        if !errors.is_empty() {
            self.show_error(anyhow::anyhow!("Could not add icons\n{}", errors.join("\n")));
        }
    }

    pub(super) fn show_icon_picker(&mut self, ui: &mut Ui, draft: &mut IconPickerDraft, height: f32) -> Option<bool> {
        // Reconcile edits made from Open Folder without scanning on every frame.
        if draft.last_scan.elapsed() >= Duration::from_secs(1) {
            draft.last_scan = Instant::now();
            if let Ok(library) = IconLibrary::read(draft.library.root().to_owned())
                && library != draft.library
            {
                draft.library = library;
                draft.update_entries();
                self.artwork.clear_custom_cache();
            }
        }
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        let action = draft.picker.show(ui, &draft.entries, height, |ui, key, size| {
            self.artwork.instance_icon(ui, &self.store.root, key, size);
        })?;
        match action {
            IconPickerAction::Accept => return Some(true),
            IconPickerAction::Cancel => return Some(false),
            IconPickerAction::Add => {
                if let Some(paths) = rfd::FileDialog::new()
                    .set_title("Select Icons")
                    .add_filter("Icons", &["svg", "png", "ico", "gif", "jpg", "jpeg", "webp"])
                    .pick_files()
                {
                    self.import_picker_icons(draft, paths);
                }
            }
            IconPickerAction::Drop(paths) => self.import_picker_icons(draft, paths),
            IconPickerAction::Remove => {
                match draft.library.remove(draft.picker.selected()) {
                    Ok(()) => {
                        self.refresh_icon_picker(draft);
                        if !draft.entries.iter().any(|entry| entry.key == draft.picker.selected()) {
                            draft.picker.select(String::new());
                        }
                    }
                    Err(error) => self.show_error(error.context("Removing icon")),
                }
            }
            IconPickerAction::OpenFolder => match draft.library.open_directory(draft.picker.selected()) {
                Ok(directory) => self.open(&directory),
                Err(error) => self.show_error(error.context("Opening icon folder")),
            },
        }
        None
    }

    pub(super) fn remove_group_icon(&mut self, group: &str) {
        self.save_group_icon(group, "");
    }

    pub(super) fn save_group_icon(&mut self, group: &str, icon: &str) -> bool {
        match self.store.set_group_icon(group, icon) {
            Ok(()) => {
                if icon.is_empty() {
                    self.group_icons.remove(group);
                } else {
                    self.group_icons.insert(group.to_owned(), icon.to_owned());
                }
                true
            }
            Err(error) => {
                self.show_error(error.context("Saving group icon"));
                false
            }
        }
    }

}
