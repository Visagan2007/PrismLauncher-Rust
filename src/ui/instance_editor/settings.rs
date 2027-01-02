use crate::ui::localization::tr;
use std::path::Path;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Layout, Margin, Sense, Ui, vec2};

use super::widgets::{
    SpinboxSpec, TableFrameSpec, checkable_settings_group_box, prism_checkbox, prism_radio,
    settings_scroll_frame, settings_spinbox, settings_tab_bar, settings_tab_pane,
    settings_table_frame,
};
use super::{
    Dialog, EditPage, Launcher, MessageBoxResult, MessageBoxSpec, MessageBoxState, MessageButton,
    SettingPage, show_embedded_message_modal_with_enabled,
};
use crate::instances::Instance;
use crate::instances::config_overrides::{
    InstanceAllSettings, MOD_LOADER_OPTIONS, instance_default_loaders, instance_world_folders,
};

const SAVE_DEBOUNCE: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(in crate::ui) enum SettingsSubTab {
    #[default]
    General,
    Java,
    Tweaks,
    CustomCommands,
    EnvironmentVariables,
}

#[derive(Default)]
pub(in crate::ui) struct SettingsPageState {
    pub(in crate::ui) subtab: SettingsSubTab,
    loaded_instance_id: Option<String>,
    loaded_instance: Option<Instance>,
    draft: InstanceAllSettings,
    saved: InstanceAllSettings,
    load_error: Option<String>,
    worlds: Vec<String>,
    is_legacy_mc: bool,
    dirty_since: Option<Instant>,
    env_selected: Option<usize>,
    java_test_request: Option<u64>,
    java_test_result: Option<(bool, String)>,
    java_picker: Option<crate::ui::java_discovery::JavaList>,
    java_32_bit_warning: Option<MessageBoxState>,
    java_jvm_args_warning: Option<(String, String, MessageBoxState)>,
    pub(in crate::ui) java_downloader_open: bool,
    commands_unapproved: bool,
}

impl SettingsPageState {
    pub(in crate::ui) fn instance_moved(&mut self, old_id: &str, instance: &Instance) {
        if self.loaded_instance_id.as_deref() == Some(old_id) {
            self.loaded_instance_id = Some(instance.id.clone());
            self.loaded_instance = Some(instance.clone());
        }
    }

    fn has_modal(&self) -> bool {
        let downloader = self.java_downloader_open;
        self.java_picker.is_some()
            || downloader
            || self.java_32_bit_warning.is_some()
            || self.java_jvm_args_warning.is_some()
    }

    pub(in crate::ui) fn select_java_runtime(&mut self, runtime: &crate::java_detector::JavaRuntime) {
        self.draft.java.java_path = Some(crate::ui::widgets::display_path(&runtime.path));
        self.draft.java.override_location = true;
        self.java_test_request = None;
        self.java_test_result = None;
        self.java_32_bit_warning = (!super::runtime_is_64bit(runtime)
            && self.draft.java.max_mb.unwrap_or(0) > 2048)
            .then(MessageBoxState::default);
        self.dirty_since = Some(Instant::now());
    }

    pub(super) fn invalidate(&mut self) {
        self.loaded_instance_id = None;
    }

    pub(in crate::ui) fn automatic_java_changed(&mut self, instance_id: &str) {
        if self.dirty_since.is_none() && !self.latest_version_changed()
            && self.loaded_instance_id.as_deref() == Some(instance_id)
        {
            self.invalidate();
        }
    }

    pub(in crate::ui) fn receive_java_test(&mut self, id: u64, ok: bool, message: String) {
        if self.java_test_request == Some(id) {
            self.java_test_request = None;
            self.java_test_result = Some((ok, message));
        }
    }

    pub(in crate::ui) fn flush_pending(&mut self, store: &crate::instances::Store) -> Option<anyhow::Error> {
        if self.dirty_since.is_none() && !self.latest_version_changed() {
            return None;
        }
        self.save_snapshot(store, self.draft.clone())
    }

    fn latest_version_changed(&self) -> bool {
        self.draft.use_latest_mc_version != self.saved.use_latest_mc_version
            || self.draft.use_latest_mc_release_only != self.saved.use_latest_mc_release_only
    }

    fn autosave(&mut self, store: &crate::instances::Store) -> Option<anyhow::Error> {
        // Apply the latest-version group only when the editor applies its settings.
        let mut snapshot = self.draft.clone();
        snapshot.use_latest_mc_version = self.saved.use_latest_mc_version;
        snapshot.use_latest_mc_release_only = self.saved.use_latest_mc_release_only;
        self.save_snapshot(store, snapshot)
    }

    fn save_snapshot(&mut self, store: &crate::instances::Store, snapshot: InstanceAllSettings) -> Option<anyhow::Error> {
        let inst = self.loaded_instance.as_ref()?;
        match snapshot.write_changes_to_instance(&self.saved, store, inst) {
            Ok(()) => {
                self.dirty_since = None;
                self.saved = snapshot;
                None
            }
            Err(error) => {
                self.dirty_since = Some(Instant::now());
                Some(error)
            }
        }
    }

    fn ensure_loaded(&mut self, instance: &Instance, store: &crate::instances::Store, prefs: &super::Preferences) {
        if self.loaded_instance_id.as_deref() == Some(&instance.id) {
            return;
        }
        let _ = self.flush_pending(store);
        self.loaded_instance_id = Some(instance.id.clone());
        self.loaded_instance = Some(instance.clone());
        self.is_legacy_mc = is_legacy_instance(instance);
        self.dirty_since = None;
        self.env_selected = None;
        self.java_test_request = None;
        self.java_test_result = None;
        self.worlds = instance
            .checked_game_dir()
            .map(|dir| instance_world_folders(&dir))
            .unwrap_or_default();
        match InstanceAllSettings::read_from_instance(instance) {
            Ok(mut loaded) => {
                // Fill display defaults from global settings when override groups are unchecked,
                // matching Qt `MinecraftSettingsWidget` & `JavaSettingsWidget`.
                let (window_size, lifecycle) = loaded.window_split
                    .unwrap_or((loaded.override_window, loaded.override_window));
                if !window_size {
                    loaded.launch_maximized = prefs.start_maximized;
                    loaded.win_width = prefs.window_width;
                    loaded.win_height = prefs.window_height;
                }
                if !lifecycle {
                    loaded.close_after_launch = prefs.hide_launcher_on_launch;
                    loaded.quit_after_game_stop = prefs.quit_launcher_on_close;
                }
                if !loaded.override_console {
                    loaded.show_console = prefs.show_console_on_launch;
                    loaded.show_console_on_error = prefs.show_console_on_crash;
                    loaded.auto_close_console = prefs.hide_console_on_quit;
                }
                if !loaded.override_game_time {
                    loaded.show_game_time = prefs.show_time_spent;
                    loaded.record_game_time = prefs.record_time_spent;
                    loaded.count_game_time = true;
                }
                if !loaded.java.override_location {
                    loaded.java.java_path = Some(prefs.launch_settings().java);
                    loaded.java.ignore_compatibility = Some(prefs.skip_java_checks);
                }
                if !loaded.java.override_memory {
                    let ls = prefs.launch_settings();
                    loaded.java.min_mb = Some(ls.min_mb);
                    loaded.java.max_mb = Some(ls.max_mb);
                    loaded.java.permgen_mb = prefs.permgen_mb;
                    loaded.low_mem_warning = prefs.warn_low_memory;
                }
                if !loaded.java.override_args {
                    loaded.java.jvm_args = Some(prefs.jvm_args.clone());
                }
                if !loaded.override_legacy_settings {
                    loaded.online_fixes = prefs.online_fixes;
                }
                if !loaded.override_native_workarounds {
                    loaded.use_native_glfw = prefs.use_native_glfw;
                    loaded.custom_glfw_path = prefs.glfw_path.clone();
                    loaded.use_native_openal = prefs.use_native_openal;
                    loaded.custom_openal_path = prefs.openal_path.clone();
                    loaded.use_native_sdl = prefs.use_native_sdl;
                    loaded.custom_sdl_path = prefs.sdl_path.clone();
                }
                if !loaded.override_performance {
                    loaded.enable_feral_gamemode = prefs.enable_feral_gamemode;
                    loaded.enable_mangohud = prefs.enable_mangohud;
                    loaded.use_discrete_gpu = prefs.use_discrete_gpu;
                    loaded.use_zink = prefs.use_zink;
                }
                if !loaded.override_commands {
                    loaded.commands = prefs.custom_commands();
                }
                self.commands_unapproved = loaded.override_commands
                    && !prefs.instance_commands_allow(&instance.id, &loaded.commands);
                self.saved.clone_from(&loaded);
                self.draft = loaded;
                self.load_error = None;
            }
            Err(err) => {
                self.draft = InstanceAllSettings::default();
                self.saved.clone_from(&self.draft);
                self.load_error = Some(format!("{err:#}"));
            }
        }
    }
}

impl Launcher {
    pub(super) fn editor_settings_tab(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        width: f32,
        height: f32,
    ) {
        let (supports_quick_play, _) = self.world_join_capability(ui, instance);

        let prefs_snapshot = self
            .settings_backup
            .as_ref()
            .unwrap_or(&self.preferences)
            .clone();
        self.editor_page_state
            .settings_page
            .ensure_loaded(instance, &self.store, &prefs_snapshot);

        // Periodic debounce flush for text inputs
        if let Some(since) = self.editor_page_state.settings_page.dirty_since
            && since.elapsed() >= SAVE_DEBOUNCE
            && let Some(err) = self
                .editor_page_state
                .settings_page
                .autosave(&self.store)
        {
            self.show_error(err);
        }

        if let Some(err) = &self.editor_page_state.settings_page.load_error {
            ui.colored_label(ui.visuals().error_fg_color, err);
            return;
        }

        // Top QCommandLinkButton equivalent (`Open Global Settings` + subtitle)
        let mut open_global = false;
        let cmd_link_h = 44.0_f32;
        ui.allocate_ui_with_layout(vec2(width, cmd_link_h), Layout::top_down(Align::Min), |ui| {
            let (rect, resp) = ui.allocate_exact_size(vec2(width, cmd_link_h), Sense::click());
            if ui.is_rect_visible(rect) {
                let p = ui.painter().with_clip_rect(rect);
                let style = ui.style().interact(&resp);
                p.rect(rect.shrink(0.5), 3.0, style.weak_bg_fill, style.bg_stroke, egui::StrokeKind::Inside);
                let center = rect.left_center() + vec2(19.0, 0.0);
                let stroke = egui::Stroke::new(2.0_f32, ui.visuals().hyperlink_color);
                p.line_segment([center - vec2(7.0, 0.0), center + vec2(6.0, 0.0)], stroke);
                for dy in [-5.0, 5.0] {
                    p.line_segment([center + vec2(1.0, dy), center + vec2(6.0, 0.0)], stroke);
                }
                let text_col = ui.visuals().text_color();
                let weak_col = ui.visuals().weak_text_color();
                p.text(
                    egui::pos2(rect.left() + 36.0, rect.top() + 8.0),
                    egui::Align2::LEFT_TOP,
                    "Open Global Settings",
                    egui::FontId::proportional(13.5),
                    text_col,
                );
                p.text(
                    egui::pos2(rect.left() + 36.0, rect.top() + 25.0),
                    egui::Align2::LEFT_TOP,
                    "The settings here are overrides for global settings.",
                    egui::FontId::proportional(11.5),
                    weak_col,
                );
            }
            if resp.clicked() {
                open_global = true;
            }
        });
        ui.add_space(4.0);

        let mut immediate_save = false;
        let mut debounced_save = false;
        let mut test_java_clicked = false;
        let mut save_commands_action = false;
        let mut open_java_detect = false;
        let mut open_java_downloader = false;

        ui.spacing_mut().item_spacing.y = 0.0;
        let tabs_h = (height - cmd_link_h - 8.0).max(120.0);
        settings_tab_bar(
            ui,
            &mut self.editor_page_state.settings_page.subtab,
            &[
                (SettingsSubTab::General, "General"),
                (SettingsSubTab::Java, "Java"),
                (SettingsSubTab::Tweaks, "Tweaks"),
                (SettingsSubTab::CustomCommands, "Custom Commands"),
                (SettingsSubTab::EnvironmentVariables, "Environment Variables"),
            ],
            width,
        );
        let pane_h = (tabs_h - 25.0).max(100.0);
        let accounts = self.accounts.clone();
        let skins_dir = self.configured_folder(&prefs_snapshot.skins_folder, "skins");
        let account_faces: Vec<_> = accounts.iter().map(|account| {
            self.artwork.account_face(ui.ctx(), &skins_dir, account)
                .or_else(|| self.artwork.glyphs.get("steve").map(|icon| icon.id()))
        }).collect();
        let active_account_id = prefs_snapshot.active_account.clone();

        settings_tab_pane(ui, width, pane_h, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            let inner_h = ui.available_height().max(90.0);
            let inner_w = ui.available_width().max(120.0);
            let state = &mut self.editor_page_state.settings_page;
            match state.subtab {
                SettingsSubTab::General => {
                    settings_scroll_frame(ui, "inst_settings_general", inner_w, inner_h, |ui| {
                        // 1. Game Window
                        let (w_toggled, w_inner) = checkable_settings_group_box(
                            ui,
                            "Game Window",
                            &mut state.draft.override_window,
                            |ui| {
                                let mut c = false;
                                c |= prism_checkbox(
                                    ui,
                                    &mut state.draft.launch_maximized,
                                    "Start Minecraft maximized",
                                )
                                .changed();
                                if state.draft.launch_maximized && !state.is_legacy_mc {
                                    ui.colored_label(
                                        ui.visuals().warn_fg_color,
                                        "Warning: The maximized option is not fully supported on this Minecraft version.",
                                    );
                                }
                                ui.add_space(2.0);
                                ui.horizontal(|ui| {
                                    ui.label(tr("Window Size:"));
                                    c |= settings_spinbox(
                                        ui,
                                        &mut state.draft.win_width,
                                        SpinboxSpec {
                                            label: "Game window width",
                                            range: 1..=65_536,
                                            width: 76.0,
                                            ..Default::default()
                                        },
                                    );
                                    ui.label(tr("x"));
                                    c |= settings_spinbox(
                                        ui,
                                        &mut state.draft.win_height,
                                        SpinboxSpec {
                                            label: "Game window height",
                                            range: 1..=65_536,
                                            width: 76.0,
                                            ..Default::default()
                                        },
                                    );
                                    ui.label(tr("pixels"));
                                });
                                ui.add_space(2.0);
                                c |= prism_checkbox(
                                    ui,
                                    &mut state.draft.close_after_launch,
                                    "When the game window opens, hide the launcher",
                                )
                                .changed();
                                c |= prism_checkbox(
                                    ui,
                                    &mut state.draft.quit_after_game_stop,
                                    "When the game window closes, quit the launcher",
                                )
                                .changed();
                                c
                            },
                        );
                        if w_toggled || w_inner {
                            state.draft.window_split = None;
                            if !state.draft.override_window {
                                state.draft.launch_maximized = prefs_snapshot.start_maximized;
                                state.draft.win_width = prefs_snapshot.window_width;
                                state.draft.win_height = prefs_snapshot.window_height;
                                state.draft.close_after_launch = prefs_snapshot.hide_launcher_on_launch;
                                state.draft.quit_after_game_stop = prefs_snapshot.quit_launcher_on_close;
                            }
                        }
                        immediate_save |= w_toggled || w_inner;

                        ui.add_space(8.0);
                        // 2. Console Window
                        let (c_toggled, c_inner) = checkable_settings_group_box(
                            ui,
                            "Console Window",
                            &mut state.draft.override_console,
                            |ui| {
                                let mut c = false;
                                c |= prism_checkbox(
                                    ui,
                                    &mut state.draft.show_console,
                                    "When the game is launched, show the console window",
                                )
                                .changed();
                                c |= prism_checkbox(
                                    ui,
                                    &mut state.draft.show_console_on_error,
                                    "When the game crashes, show the console window",
                                )
                                .changed();
                                c |= prism_checkbox(
                                    ui,
                                    &mut state.draft.auto_close_console,
                                    "When the game quits, hide the console window",
                                )
                                .changed();
                                c
                            },
                        );
                        immediate_save |= c_toggled || c_inner;

                        ui.add_space(8.0);
                        // 3. Global Data Packs
                        let (dp_toggled, (dp_edit, dp_browse)) = checkable_settings_group_box(
                            ui,
                            "Global Data Packs",
                            &mut state.draft.global_datapacks_enabled,
                            |ui| {
                                ui.label(tr("Allows installing data packs across all worlds if an applicable mod is installed.\nIt is most likely you will need to change the path - please refer to the mod's website."));
                                ui.add_space(4.0);
                                ui.label(tr("Folder Path"));
                                let mut edited = false;
                                let mut browsed = false;
                                ui.horizontal(|ui| {
                                    let btn_w = 78.0_f32;
                                    let field_w = (ui.available_width() - btn_w - 6.0).max(80.0);
                                    edited |= ui
                                        .add_sized(
                                            [field_w, 22.0],
                                            egui::TextEdit::singleline(&mut state.draft.global_datapacks_path)
                                                .hint_text(tr("datapacks")),
                                        )
                                        .changed();
                                    if ui
                                        .add_sized([btn_w, 22.0], egui::Button::new(tr("Browse")))
                                        .clicked()
                                        && let Some(picked) = rfd::FileDialog::new()
                                            .set_title("Select Global Data Packs Folder")
                                            .set_directory(instance.game_dir())
                                            .pick_folder()
                                    {
                                        state.draft.global_datapacks_path =
                                            relative_datapacks_path(instance, &picked);
                                        browsed = true;
                                    }
                                });
                                (edited, browsed)
                            },
                        );
                        if dp_toggled && !state.draft.global_datapacks_enabled {
                            state.draft.global_datapacks_path.clear();
                        }
                        immediate_save |= dp_toggled || dp_browse;
                        debounced_save |= dp_edit;

                        ui.add_space(8.0);
                        // 4. Game Time
                        let (gt_toggled, gt_inner) = checkable_settings_group_box(
                            ui,
                            "Game Time",
                            &mut state.draft.override_game_time,
                            |ui| {
                                let mut c = false;
                                c |= prism_checkbox(
                                    ui,
                                    &mut state.draft.show_game_time,
                                    "Show time playing this instance",
                                )
                                .changed();
                                c |= prism_checkbox(
                                    ui,
                                    &mut state.draft.record_game_time,
                                    "Record time playing this instance",
                                )
                                .changed();
                                c |= prism_checkbox(
                                    ui,
                                    &mut state.draft.count_game_time,
                                    "Count time playing this instance into total time played",
                                )
                                .changed();
                                c
                            },
                        );
                        immediate_save |= gt_toggled || gt_inner;

                        ui.add_space(8.0);
                        // 5. Override Default Account
                        let (acc_toggled, acc_inner) = checkable_settings_group_box(
                            ui,
                            "Override Default Account",
                            &mut state.draft.use_account_for_instance,
                            |ui| {
                                let mut changed = false;
                                if state.draft.instance_account_id.is_empty() && !accounts.is_empty() {
                                    state.draft.instance_account_id = if let Some(active) = accounts
                                        .iter()
                                        .find(|a| a.matches_key(&active_account_id))
                                    {
                                        active.account_key().to_owned()
                                    } else {
                                        accounts[0].account_key().to_owned()
                                    };
                                }
                                let current_label = accounts
                                    .iter()
                                    .find(|a| a.matches_key(&state.draft.instance_account_id))
                                    .map(|a| {
                                        if a.username.trim().is_empty() {
                                            "No Minecraft profile"
                                        } else {
                                            a.username.as_str()
                                        }
                                    })
                                    .unwrap_or("No account selected");
                                ui.horizontal(|ui| {
                                    ui.label(tr("Account:"));
                                    egui::ComboBox::from_id_salt("inst_account_combo")
                                        .selected_text(current_label)
                                        .width(200.0)
                                        .show_ui(ui, |ui| {
                                            for (account, face) in accounts.iter().zip(&account_faces) {
                                                let item_label = if account.username.trim().is_empty() {
                                                    "No Minecraft profile"
                                                } else {
                                                    account.username.as_str()
                                                };
                                                ui.horizontal(|ui| {
                                                    if let Some(face) = face {
                                                        ui.image((*face, vec2(16.0, 16.0)));
                                                    }
                                                    changed |= ui.selectable_value(
                                                        &mut state.draft.instance_account_id,
                                                        account.account_key().to_owned(),
                                                        item_label,
                                                    ).changed();
                                                });
                                            }
                                        });
                                });
                                changed
                            },
                        );
                        immediate_save |= acc_toggled || acc_inner;

                        ui.add_space(8.0);
                        // 6. Enable Auto-join
                        let (aj_toggled, (aj_imm, aj_deb)) = checkable_settings_group_box(
                            ui,
                            "Enable Auto-join",
                            &mut state.draft.join_on_launch,
                            |ui| {
                                let mut imm = false;
                                let mut deb = false;
                                if !supports_quick_play {
                                    state.draft.join_world_mode = false;
                                }
                                egui::Grid::new("auto_join_grid")
                                    .num_columns(2)
                                    .spacing([8.0, 4.0])
                                    .show(ui, |ui| {
                                        if prism_radio(
                                            ui,
                                            &mut state.draft.join_world_mode,
                                            false,
                                            "Server address:",
                                        )
                                        .changed()
                                        {
                                            imm = true;
                                        }
                                        ui.add_enabled_ui(!state.draft.join_world_mode, |ui| {
                                            if ui
                                                .add_sized(
                                                    [200.0, ui.spacing().interact_size.y],
                                                    egui::TextEdit::singleline(&mut state.draft.join_server_address),
                                                )
                                                .changed()
                                            {
                                                deb = true;
                                            }
                                        });
                                        ui.end_row();

                                        if supports_quick_play {
                                            if prism_radio(
                                                ui,
                                                &mut state.draft.join_world_mode,
                                                true,
                                                "Singleplayer world:",
                                            )
                                            .changed()
                                            {
                                                if state.draft.join_world.is_empty() && let Some(first) = state.worlds.first() {
                                                    state.draft.join_world.clone_from(first);
                                                }
                                                imm = true;
                                            }
                                            ui.add_enabled_ui(state.draft.join_world_mode, |ui| {
                                                let current = if state.draft.join_world.is_empty() {
                                                        state.worlds.first().map_or("", String::as_str)
                                                } else {
                                                    state.draft.join_world.as_str()
                                                };
                                                egui::ComboBox::from_id_salt("inst_world_join_combo")
                                                    .selected_text(current)
                                                    .width(200.0)
                                                    .show_ui(ui, |ui| {
                                                        for wname in &state.worlds {
                                                            if ui
                                                                .selectable_value(
                                                                    &mut state.draft.join_world,
                                                                    wname.clone(),
                                                                    wname,
                                                                )
                                                                .changed()
                                                            {
                                                                imm = true;
                                                            }
                                                        }
                                                    });
                                            });
                                            ui.end_row();
                                        }
                                    });
                                (imm, deb)
                            },
                        );
                        immediate_save |= aj_toggled || aj_imm;
                        debounced_save |= aj_deb;

                        ui.add_space(8.0);
                        // 7. Override Mod Download Loaders
                        let (ldr_toggled, ldr_inner) = checkable_settings_group_box(
                            ui,
                            "Override Mod Download Loaders",
                            &mut state.draft.override_mod_loaders,
                            |ui| {
                                let mut c = false;
                                for &(slug, label) in MOD_LOADER_OPTIONS {
                                    let mut checked = state
                                        .draft
                                        .mod_download_loaders
                                        .iter()
                                        .any(|l| l == slug);
                                    if prism_checkbox(ui, &mut checked, label).changed() {
                                        if checked {
                                            if !state
                                                .draft
                                                .mod_download_loaders
                                                .iter()
                                                .any(|l| l == slug)
                                            {
                                                state.draft.mod_download_loaders.push(slug.to_owned());
                                            }
                                        } else {
                                            state
                                                .draft
                                                .mod_download_loaders
                                                .retain(|l| l != slug);
                                        }
                                        c = true;
                                    }
                                }
                                c
                            },
                        );
                        if ldr_toggled
                            && (!state.draft.override_mod_loaders || state.draft.mod_download_loaders.is_empty())
                        {
                            state.draft.mod_download_loaders = instance_default_loaders(instance);
                        }
                        immediate_save |= ldr_toggled || ldr_inner;

                        ui.add_space(8.0);
                        // 8. Always use the latest minecraft version
                        checkable_settings_group_box(
                            ui,
                            "Always use the latest minecraft version",
                            &mut state.draft.use_latest_mc_version,
                            |ui| {
                                let mut c = false;
                                c |= prism_radio(
                                    ui,
                                    &mut state.draft.use_latest_mc_release_only,
                                    true,
                                    "Release",
                                )
                                .changed();
                                c |= prism_radio(
                                    ui,
                                    &mut state.draft.use_latest_mc_release_only,
                                    false,
                                    "Any",
                                )
                                .changed();
                                c
                            },
                        );
                    });
                }

                SettingsSubTab::Java => {
                    settings_scroll_frame(ui, "inst_settings_java", inner_w, inner_h, |ui| {
                        // 1. Java Installation
                        let (j_toggled, (j_imm, j_deb, j_test, j_detect)) = checkable_settings_group_box(
                            ui,
                            "Java Installation",
                            &mut state.draft.java.override_location,
                            |ui| {
                                let mut imm = false;
                                let mut deb = false;
                                let mut test_clicked = false;
                                let mut detect_clicked = false;
                                ui.label(tr("Java Executable"));
                                let mut path = state.draft.java.java_path.clone().unwrap_or_default();
                                if ui
                                    .add(egui::TextEdit::singleline(&mut path).desired_width(ui.available_width()))
                                    .changed()
                                {
                                    state.draft.java.java_path = Some(path);
                                    state.java_test_request = None;
                                    state.java_test_result = None;
                                    deb = true;
                                }
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    if ui
                                        .add(egui::Button::new(tr("Detect")).min_size(vec2(75.0, 22.0)))
                                        .clicked()
                                    {
                                        detect_clicked = true;
                                    }
                                    if ui
                                        .add(egui::Button::new(tr("Browse")).min_size(vec2(75.0, 22.0)))
                                        .clicked()
                                        && let Some(picked) = rfd::FileDialog::new()
                                            .set_title("Find Java executable")
                                            .pick_file()
                                    {
                                        state.draft.java.java_path =
                                            Some(crate::ui::widgets::display_path(&picked));
                                        state.java_test_request = None;
                                        state.java_test_result = None;
                                        imm = true;
                                    }
                                });
                                ui.add_space(2.0);
                                let mut ignore = state.draft.java.ignore_compatibility.unwrap_or(false);
                                if prism_checkbox(ui, &mut ignore, "Skip Java compatibility checks")
                                    .changed()
                                {
                                    state.draft.java.ignore_compatibility = Some(ignore);
                                    imm = true;
                                }
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    if ui
                                        .add_enabled(
                                            state.java_test_request.is_none(),
                                            egui::Button::new(tr("Test Settings")).min_size(vec2(105.0, 22.0)),
                                        )
                                        .clicked()
                                    {
                                        test_clicked = true;
                                    }
                                    if ui.button(tr("Open Java Downloader")).clicked() {
                                        open_java_downloader = true;
                                    }
                                });
                                if state.java_test_request.is_some() {
                                    ui.horizontal(|ui| {
                                        ui.spinner();
                                        ui.label(tr("Testing Java..."));
                                    });
                                } else if let Some((ok, msg)) = &state.java_test_result {
                                    let col = if *ok {
                                        self.active_theme.status_ok_color()
                                    } else {
                                        ui.visuals().error_fg_color
                                    };
                                    ui.colored_label(col, msg);
                                }
                                (imm, deb, test_clicked, detect_clicked)
                            },
                        );
                        if j_toggled && !state.draft.java.override_location {
                            state.draft.java.java_path = Some(prefs_snapshot.launch_settings().java);
                            state.draft.java.ignore_compatibility = Some(prefs_snapshot.skip_java_checks);
                        }
                        immediate_save |= j_toggled || j_imm;
                        debounced_save |= j_deb;
                        test_java_clicked |= j_test;
                        open_java_detect |= j_detect;

                        ui.add_space(8.0);
                        // 2. Memory
                        let (m_toggled, m_inner) = checkable_settings_group_box(
                            ui,
                            "Memory",
                            &mut state.draft.java.override_memory,
                            |ui| {
                                let mut c = false;
                                let mut min = state.draft.java.min_mb.unwrap_or(512).clamp(8, 1_048_576);
                                let mut max = state.draft.java.max_mb.unwrap_or(4096).clamp(8, 1_048_576);
                                let label_w = 175.0_f32;
                                ui.horizontal(|ui| {
                                    ui.add_sized([label_w, 22.0], egui::Label::new(tr("Minimum Memory Usage:")));
                                    if settings_spinbox(
                                        ui,
                                        &mut min,
                                        SpinboxSpec {
                                            label: "Minimum memory",
                                            range: 8..=1_048_576,
                                            step: 128,
                                            width: 118.0,
                                            suffix: " MiB",
                                            ..Default::default()
                                        },
                                    ) {
                                        state.draft.java.min_mb = Some(min);
                                        state.java_test_request = None;
                                        state.java_test_result = None;
                                        c = true;
                                    }
                                    ui.label(tr("(-Xms)"));
                                });
                                ui.horizontal(|ui| {
                                    ui.add_sized([label_w, 22.0], egui::Label::new(tr("Maximum Memory Usage:")));
                                    if settings_spinbox(
                                        ui,
                                        &mut max,
                                        SpinboxSpec {
                                            label: "Maximum memory",
                                            range: 8..=1_048_576,
                                            step: 128,
                                            width: 118.0,
                                            suffix: " MiB",
                                            ..Default::default()
                                        },
                                    ) {
                                        state.draft.java.max_mb = Some(max);
                                        state.java_test_request = None;
                                        state.java_test_result = None;
                                        c = true;
                                    }
                                    ui.label(tr("(-Xmx)"));
                                });
                                ui.horizontal(|ui| {
                                    let mut permgen = state.draft.java.permgen_mb.unwrap_or(128).clamp(4, 1_048_576);
                                    ui.add_sized([label_w, 22.0], egui::Label::new(tr("PermGen Size:")));
                                    if settings_spinbox(ui, &mut permgen, SpinboxSpec {
                                        label: "PermGen memory",
                                        range: 4..=1_048_576,
                                        step: 8,
                                        width: 118.0,
                                        suffix: " MiB",
                                        ..Default::default()
                                    }) {
                                        state.draft.java.permgen_mb = Some(permgen);
                                        c = true;
                                    }
                                    ui.label(tr("(-XX:PermSize)"));
                                });
                                ui.add_space(4.0);
                                c |= prism_checkbox(
                                    ui,
                                    &mut state.draft.low_mem_warning,
                                    "Warn when there is not enough free memory",
                                )
                                .changed();
                                let (warning, exceeds) = memory_warning(min, max, total_memory_mib());
                                if let Some(warning) = warning {
                                    ui.colored_label(
                                        if exceeds {
                                            ui.visuals().error_fg_color
                                        } else {
                                            ui.visuals().warn_fg_color
                                        },
                                        warning,
                                    );
                                }
                                c
                            },
                        );
                        if m_toggled && !state.draft.java.override_memory {
                            let ls = prefs_snapshot.launch_settings();
                            state.draft.java.min_mb = Some(ls.min_mb);
                            state.draft.java.max_mb = Some(ls.max_mb);
                            state.draft.java.permgen_mb = prefs_snapshot.permgen_mb;
                            state.draft.low_mem_warning = prefs_snapshot.warn_low_memory;
                        }
                        immediate_save |= m_toggled || m_inner;

                        ui.add_space(8.0);
                        // 3. Java Arguments
                        let (a_toggled, a_deb) = checkable_settings_group_box(
                            ui,
                            "Java Arguments",
                            &mut state.draft.java.override_args,
                            |ui| {
                                let mut args = state.draft.java.jvm_args.clone().unwrap_or_default();
                                if ui
                                    .add(
                                        egui::TextEdit::multiline(&mut args)
                                            .desired_rows(7)
                                            .desired_width(ui.available_width()),
                                    )
                                    .changed()
                                {
                                    state.draft.java.jvm_args = Some(args);
                                    state.java_test_request = None;
                                    state.java_test_result = None;
                                    true
                                } else {
                                    false
                                }
                            },
                        );
                        if a_toggled && !state.draft.java.override_args {
                            state.draft.java.jvm_args = Some(prefs_snapshot.jvm_args.clone());
                        }
                        immediate_save |= a_toggled;
                        debounced_save |= a_deb;
                    });
                }

                SettingsSubTab::Tweaks => {
                    settings_scroll_frame(ui, "inst_settings_tweaks", inner_w, inner_h, |ui| {
                        // 1. Legacy Tweaks
                        let (leg_toggled, leg_inner) = checkable_settings_group_box(
                            ui,
                            "Legacy Tweaks",
                            &mut state.draft.override_legacy_settings,
                            |ui| {
                                prism_checkbox(
                                    ui,
                                    &mut state.draft.online_fixes,
                                    "Enable online fixes (experimental)",
                                )
                                .on_hover_text(tr("Emulates usages of old online services which are no longer operating.\nCurrent fixes include: skin and online mode support."))
                                .changed()
                            },
                        );
                        immediate_save |= leg_toggled || leg_inner;

                        ui.add_space(8.0);
                        // 2. Native Libraries
                        let (nat_toggled, (nat_imm, nat_deb)) = checkable_settings_group_box(
                            ui,
                            "Native Libraries",
                            &mut state.draft.override_native_workarounds,
                            |ui| {
                                crate::ui::widgets::native_library_fields(
                                    ui,
                                    (&mut state.draft.use_native_glfw, &mut state.draft.custom_glfw_path),
                                    (&mut state.draft.use_native_openal, &mut state.draft.custom_openal_path),
                                    (&mut state.draft.use_native_sdl, &mut state.draft.custom_sdl_path),
                                )
                            },
                        );
                        immediate_save |= nat_toggled || nat_imm;
                        debounced_save |= nat_deb;

                        // 3. Performance (upstream hides on non-Linux; keep consistent with global settings + mutual exclusion)
                        #[cfg(target_os = "linux")]
                        {
                            ui.add_space(8.0);
                            let (p_toggled, p_inner) = checkable_settings_group_box(
                                ui,
                                "Performance",
                                &mut state.draft.override_performance,
                                |ui| {
                                    let mut c = false;
                                    c |= prism_checkbox(
                                        ui,
                                        &mut state.draft.enable_feral_gamemode,
                                        "Enable Feral GameMode",
                                    )
                                    .changed();
                                    c |= prism_checkbox(
                                        ui,
                                        &mut state.draft.enable_mangohud,
                                        "Enable MangoHud",
                                    )
                                    .changed();
                                    let dgpu = ui
                                        .add_enabled_ui(!state.draft.use_zink, |ui| {
                                            prism_checkbox(
                                                ui,
                                                &mut state.draft.use_discrete_gpu,
                                                "Use discrete GPU",
                                            )
                                            .on_hover_text(tr("Use the discrete GPU instead of the primary GPU."))
                                            .changed()
                                        })
                                        .inner;
                                    let zink = ui
                                        .add_enabled_ui(!state.draft.use_discrete_gpu, |ui| {
                                            prism_checkbox(ui, &mut state.draft.use_zink, "Use Zink")
                                                .on_hover_text(tr("Use Zink, a Mesa OpenGL driver that implements OpenGL on top of Vulkan."))
                                                .changed()
                                        })
                                        .inner;
                                    c || dgpu || zink
                                },
                            );
                            immediate_save |= p_toggled || p_inner;
                        }
                    });
                }

                SettingsSubTab::CustomCommands => {
                    egui::ScrollArea::vertical()
                        .id_salt(("inst_settings_commands", &instance.id))
                        .max_height(inner_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let ov_changed = prism_checkbox(
                                ui,
                                &mut state.draft.override_commands,
                                "Override Global Settings",
                            )
                            .changed();
                            if ov_changed {
                                save_commands_action = true;
                            }
                            ui.add_space(4.0);
                            ui.add_enabled_ui(state.draft.override_commands, |ui| {
                                let edited = super::custom_commands::command_fields(
                                    ui,
                                    [
                                        &mut state.draft.commands.pre_load,
                                        &mut state.draft.commands.pre_launch,
                                        &mut state.draft.commands.wrapper,
                                        &mut state.draft.commands.post_exit,
                                    ],
                                );
                                if edited {
                                    save_commands_action = true;
                                }
                            });
                            if state.draft.override_commands && state.commands_unapproved {
                                ui.add_space(4.0);
                                ui.colored_label(
                                    ui.visuals().warn_fg_color,
                                    "Imported commands are inactive until modified or saved in this dialog.",
                                );
                            }
                            ui.add_space(6.0);
                            ui.label(
                                "Pre-load command runs before the instance's metadata is loaded, pre-launch command \
                                runs before the instance launches and post-exit command runs after it exits.",
                            );
                            ui.add_space(4.0);
                            ui.label(tr("All will be run in the launcher's working folder with extra environment variables:"));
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
                                ui.label(format!("  - {var} - {}", tr(desc)));
                            }
                        });
                }

                SettingsSubTab::EnvironmentVariables => {
                    if prism_checkbox(
                        ui,
                        &mut state.draft.override_env,
                        "Override Global Settings",
                    )
                    .changed()
                    {
                        immediate_save = true;
                    }
                    ui.add_space(4.0);
                    ui.add_enabled_ui(state.draft.override_env, |ui| {
                        ui.horizontal(|ui| {
                            let btn_size = vec2(74.0, 22.0);
                            if ui.add(egui::Button::new(tr("Add")).min_size(btn_size)).clicked() {
                                state.env_selected = Some(crate::ui::settings_dialog::add_environment_variable(&mut state.draft.env_vars));
                                immediate_save = true;
                            }
                            if ui.add(egui::Button::new(tr("Remove")).min_size(btn_size)).clicked()
                                && let Some(idx) = state.env_selected.take()
                                && idx < state.draft.env_vars.len()
                            {
                                state.draft.env_vars.remove(idx);
                                immediate_save = true;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(egui::Button::new(tr("Clear")).min_size(btn_size)).clicked()
                                {
                                    state.draft.env_vars.clear();
                                    state.env_selected = None;
                                    immediate_save = true;
                                }
                            });
                        });
                        if ui.is_enabled()
                            && state.draft.override_env
                            && !state.has_modal()
                            && !ui.ctx().wants_keyboard_input()
                            && ui.ctx().input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)
                            })
                            && let Some(idx) = state.env_selected.take()
                            && idx < state.draft.env_vars.len()
                        {
                            state.draft.env_vars.remove(idx);
                            immediate_save = true;
                        }
                        ui.add_space(4.0);
                        let table_h = (inner_h - 54.0).max(90.0);
                        let col_name = 175.0_f32;
                        let col_val = (inner_w - col_name - 8.0).max(120.0);
                        let (hi_bg, _) = Self::prism_highlight_colors(ui.visuals());
                        let (base_bg, alt_bg) = Self::prism_base_colors(ui.visuals());
                        let env_len = state.draft.env_vars.len();
                        settings_table_frame(
                            ui,
                            TableFrameSpec {
                                id_salt: "inst_env_vars_table",
                                width: inner_w,
                                height: table_h,
                                headers: &[("Name", col_name), ("Value", col_val)],
                                empty_hint: None,
                                row_count: env_len,
                            },
                            |ui, idx, row_w| {
                                let is_sel = state.env_selected == Some(idx);
                                let bg = if is_sel {
                                    hi_bg.gamma_multiply(0.25)
                                } else if idx % 2 == 1 {
                                    alt_bg
                                } else {
                                    base_bg
                                };
                                let (k, v) = &mut state.draft.env_vars[idx];
                                egui::Frame::new()
                                    .fill(bg)
                                    .inner_margin(Margin::symmetric(2, 1))
                                    .show(ui, |ui| {
                                        ui.set_width((row_w - 6.0).max(80.0));
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            let r1 = ui.add_sized(
                                                [col_name - 8.0, 20.0],
                                                egui::TextEdit::singleline(k),
                                            );
                                            let r2 = ui.add_sized(
                                                [col_val - 12.0, 20.0],
                                                egui::TextEdit::singleline(v),
                                            );
                                            if r1.changed() || r2.changed() {
                                                debounced_save = true;
                                            }
                                            if r1.gained_focus()
                                                || r2.gained_focus()
                                                || r1.clicked()
                                                || r2.clicked()
                                            {
                                                state.env_selected = Some(idx);
                                            }
                                        });
                                    });
                            },
                        );
                    });
                }
            }
        });

        // Execute post-UI actions
        if !ui.is_sizing_pass() {
            if save_commands_action {
                let cmds = self
                    .editor_page_state
                    .settings_page
                    .draft
                    .override_commands
                    .then(|| {
                        self.editor_page_state
                            .settings_page
                            .draft
                            .commands
                            .clone()
                    });
                match self.save_instance_commands(instance, cmds.as_ref()) {
                    Ok(()) => {
                        self.editor_page_state.settings_page.commands_unapproved = false;
                    }
                    Err(err) => self.show_error(err),
                }
            } else if immediate_save {
                let settings = &mut self.editor_page_state.settings_page;
                settings.dirty_since = Some(Instant::now());
                if let Some(err) = settings.autosave(&self.store) {
                    self.show_error(err);
                }
            } else if debounced_save {
                self.editor_page_state.settings_page.dirty_since = Some(Instant::now());
            }
        }

        if test_java_clicked {
            let mut effective = prefs_snapshot.launch_settings();
            effective.apply_java_overrides(
                &self
                    .editor_page_state
                    .settings_page
                    .draft
                    .java
                    .launch_overrides(),
            );
            if let Some((title, msg)) = super::check_jvm_args_warning(&effective.jvm_args) {
                self.editor_page_state.settings_page.java_jvm_args_warning = Some((
                    title.to_owned(),
                    msg.to_owned(),
                    MessageBoxState::default(),
                ));
            } else {
                let id = self.start_java_test(ui.ctx(), effective);
                self.editor_page_state.settings_page.java_test_request = Some(id);
                self.editor_page_state.settings_page.java_test_result = None;
            }
        }

        if open_java_detect && !ui.is_sizing_pass() {
            self.start_java_discovery(ui.ctx());
            self.editor_page_state.settings_page.java_picker = Some(Default::default());
        }
        let parent_enabled = ui.is_enabled();
        if let Some(mut list) = self.editor_page_state.settings_page.java_picker.take() {
            use crate::ui::java_discovery::JavaChoice;
            match self.java_picker(ui.ctx(), None, &mut list, parent_enabled) {
                JavaChoice::Pending => self.editor_page_state.settings_page.java_picker = Some(list),
                JavaChoice::Accept(runtime) => {
                    self.editor_page_state.settings_page.select_java_runtime(&runtime);
                    self.save_edit_page_settings();
                }
                JavaChoice::Cancel => self.java_discovery = super::JavaDiscovery::default(),
            }
        }

        {
            if open_java_downloader && !ui.is_sizing_pass() {
                self.editor_page_state.settings_page.java_downloader_open = true;
                self.managed_java_install.open_for_instance(&self.store.root, instance);
            }
            if self.editor_page_state.settings_page.java_downloader_open {
                self.managed_java_dialog(ui.ctx(), parent_enabled);
                self.editor_page_state.settings_page.java_downloader_open = self.managed_java_install.open;
            }
        }

        if let Some((title, body, mut msg_state)) =
            self.editor_page_state.settings_page.java_jvm_args_warning.take()
        {
            let spec = MessageBoxSpec::warning("instance_jvm_args_warning", &title, &body)
                .with_buttons([MessageButton::ok()])
                .with_default("ok");
            if show_embedded_message_modal_with_enabled(
                ui.ctx(),
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut msg_state,
                parent_enabled,
            ) == MessageBoxResult::Pending
            {
                self.editor_page_state.settings_page.java_jvm_args_warning =
                    Some((title, body, msg_state));
            }
        }

        if let Some(mut msg_state) = self.editor_page_state.settings_page.java_32_bit_warning.take()
        {
            let spec = MessageBoxSpec::warning(
                "instance_java_bitness",
                "Confirm Selection",
                "You selected a 32-bit version of Java.\nThis installation does not support more than 2048MiB of RAM.\nPlease make sure that the maximum memory value is lower.",
            )
            .with_buttons([MessageButton::ok()])
            .with_default("ok");
            if show_embedded_message_modal_with_enabled(
                ui.ctx(),
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut msg_state,
                parent_enabled,
            ) == MessageBoxResult::Pending
            {
                self.editor_page_state.settings_page.java_32_bit_warning = Some(msg_state);
            }
        }

        if open_global && self.save_edit_page_settings() {
            let target_page = if self.editor_page_state.settings_page.subtab == SettingsSubTab::Java {
                SettingPage::Java
            } else {
                SettingPage::Minecraft
            };
            self.edit_return = Some((instance.id.clone(), EditPage::Settings));
            self.settings_backup = Some(self.preferences.clone());
            self.dialog = Some(Dialog::Settings(target_page));
        }
    }
}

fn memory_warning(minimum: u32, maximum: u32, system_mib: Option<u64>) -> (Option<&'static str>, bool) {
    let maximum_mib = u64::from(maximum);
    if system_mib.is_some_and(|system| maximum_mib >= system) {
        (Some("Your maximum memory allocation exceeds your system memory capacity."), true)
    } else if system_mib.is_some_and(|system| maximum_mib * 10 > system.saturating_mul(9)) {
        (Some("Your maximum memory allocation is close to your system memory capacity."), false)
    } else if maximum < minimum {
        (Some("Your maximum memory allocation is below the minimum memory allocation."), false)
    } else {
        (None, false)
    }
}

#[cfg(windows)]
fn windows_memory_status() -> Option<windows::Win32::System::SystemInformation::MEMORYSTATUSEX> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut memory = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut memory) }.ok()?;
    Some(memory)
}

#[cfg(target_os = "linux")]
fn read_meminfo_kib(key: &str) -> Option<u64> {
    let contents = std::fs::read_to_string("/proc/meminfo").ok()?;
    contents
        .lines()
        .find_map(|line| line.strip_prefix(key))?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()
}

#[cfg(all(test, target_os = "macos"))]
fn parse_vm_stat_available_mib(stdout: &str) -> Option<u64> {
    let page_size = stdout
        .lines()
        .find_map(|line| {
            let rest = line.split_once("page size of ")?.1;
            rest.split_whitespace().next()?.parse::<u64>().ok()
        })?;
    let parse_pages = |prefix: &str| -> Option<u64> {
        stdout.lines().find_map(|line| {
            line.strip_prefix(prefix)?
                .trim()
                .trim_end_matches('.')
                .parse::<u64>()
                .ok()
        })
    };
    let free = parse_pages("Pages free:");
    let inactive = parse_pages("Pages inactive:");
    if free.is_none() && inactive.is_none() {
        return None;
    }
    let speculative = parse_pages("Pages speculative:").unwrap_or(0);
    let total_pages = free.unwrap_or(0) + inactive.unwrap_or(0) + speculative;
    Some(total_pages.saturating_mul(page_size) / (1024 * 1024))
}

pub(in crate::ui) fn total_memory_mib() -> Option<u64> {
    static TOTAL_MEMORY: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    TOTAL_MEMORY.get_or_init(|| {
        #[cfg(windows)]
        {
            Some(windows_memory_status()?.ullTotalPhys / (1024 * 1024))
        }
        #[cfg(target_os = "linux")]
        {
            read_meminfo_kib("MemTotal:").map(|kib| kib / 1024)
        }
        #[cfg(target_os = "macos")]
        {
            let output = std::process::Command::new("/usr/sbin/sysctl").args(["-n", "hw.memsize"]).output().ok()?;
            let bytes = std::str::from_utf8(&output.stdout).ok()?.trim().parse::<u64>().ok()?;
            Some(bytes / (1024 * 1024))
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        {
            None
        }
    }).filter(|memory| *memory > 0)
}

#[cfg(any(test, not(target_os = "macos")))]
pub(in crate::ui) fn available_memory_mib() -> Option<u64> {
    #[cfg(windows)]
    {
        Some(windows_memory_status()?.ullAvailPhys / (1024 * 1024))
    }
    #[cfg(target_os = "linux")]
    {
        read_meminfo_kib("MemAvailable:")
            .or_else(|| read_meminfo_kib("MemFree:"))
            .map(|kib| kib / 1024)
    }
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("/usr/bin/vm_stat").output().ok()?;
        let stdout = std::str::from_utf8(&output.stdout).ok()?;
        parse_vm_stat_available_mib(stdout)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

fn is_legacy_instance(instance: &Instance) -> bool {
    let mc_patch = instance.path.join("patches/net.minecraft.json");
    if let Ok(raw) = std::fs::read_to_string(&mc_patch)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(rt) = val.get("releaseTime").and_then(|v| v.as_str())
    {
        return rt < "2013-07-01";
    }
    false
}

fn relative_datapacks_path(instance: &Instance, selected: &Path) -> String {
    let inst_root = instance.path.canonicalize().unwrap_or_else(|_| instance.path.clone());
    let game_dir = instance
        .game_dir()
        .canonicalize()
        .unwrap_or_else(|_| instance.game_dir());
    let chosen = selected.canonicalize().unwrap_or_else(|_| selected.to_path_buf());
    if chosen.starts_with(&inst_root)
        && let Some(rel) = path_relative_to(&chosen, &game_dir)
    {
        return rel;
    }
    selected.to_string_lossy().replace('\\', "/")
}

fn path_relative_to(path: &std::path::Path, base: &std::path::Path) -> Option<String> {
    let mut p_comps = path.components().peekable();
    let mut b_comps = base.components().peekable();
    while let (Some(a), Some(b)) = (p_comps.peek(), b_comps.peek()) {
        if a != b {
            break;
        }
        p_comps.next();
        b_comps.next();
    }
    let mut out = Vec::new();
    for comp in b_comps {
        if matches!(comp, std::path::Component::Normal(_)) {
            out.push("..".to_owned());
        }
    }
    for comp in p_comps {
        match comp {
            std::path::Component::Normal(part) => out.push(part.to_string_lossy().into_owned()),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_auto_join_keeps_the_selected_server_and_visible_radio() -> anyhow::Result<()> {
        use crate::ui::{Request, Store, shell_tests::find_label_recursive};
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().into())?;
        let inst = store.create("Legacy", "", "1.8.9", "default")?;
        let address = "audit.invalid:25566";
        InstanceAllSettings {
            join_on_launch: true,
            join_server_address: address.into(),
            ..Default::default()
        }.write_to_instance(&store, &inst)?;
        let ctx = egui::Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.world_join_support.insert(inst.id.clone(), Request::Ready(false));
        let frame = |launcher: &mut Launcher, events| ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(660.0, 1360.0))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.editor_settings_tab(ui, &inst, 620.0, 1320.0));
        });
        let _ = frame(&mut launcher, vec![]);
        let out = frame(&mut launcher, vec![]);
        let label = find_label_recursive(&out, "Server address:")?;
        let field = find_label_recursive(&out, address)?;
        assert!(field.x > label.x && (field.y - label.y).abs() < 6.0);
        assert!(find_label_recursive(&out, "Singleplayer world:").is_err());
        let pos = out.shapes.iter().find_map(|clipped| match &clipped.shape {
            egui::Shape::Circle(circle) if circle.radius > 5.0 && circle.center.x < label.x
                && (circle.center.y - label.y).abs() < 2.0 => {
                assert!(clipped.clip_rect.contains_rect(circle.visual_bounding_rect()));
                Some(circle.center)
            }
            _ => None,
        }).expect("Server radio should be visible");
        for pressed in [true, false] {
            let _ = frame(&mut launcher, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert!(launcher.save_edit_page_settings());
        let settings = InstanceAllSettings::read_from_instance(&inst)?;
        assert!(settings.join_on_launch && !settings.join_world_mode);
        assert_eq!(settings.join_server_address, address);
        Ok(())
    }

    #[test]
    fn general_displays_first_world_and_opens_global_settings_from_arrow() -> anyhow::Result<()> {
        use crate::ui::{Request, Store, shell_tests::find_label_recursive};
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().into())?;
        let inst = store.create("Settings", "", "1.21.1", "default")?;
        let ctx = egui::Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.world_join_support.insert(inst.id.clone(), Request::Ready(true));
        let frame = |launcher: &mut Launcher, events| ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(920.0, 1360.0))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.editor_settings_tab(ui, &inst, 880.0, 1320.0));
        });
        let _ = frame(&mut launcher, vec![]);
        let state = &mut launcher.editor_page_state.settings_page;
        state.worlds = vec!["Sample".into(), "Second World".into()];
        assert!(!state.draft.join_on_launch);
        let out = frame(&mut launcher, vec![]);
        find_label_recursive(&out, "Sample")?;
        assert!(launcher.editor_page_state.settings_page.draft.join_world.is_empty());
        for label in ["Always use the latest minecraft version", "Any"] {
            let out = frame(&mut launcher, vec![]);
            let pos = find_label_recursive(&out, label)?;
            for pressed in [true, false] {
                let _ = frame(&mut launcher, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
                }]);
            }
        }
        let state = &mut launcher.editor_page_state.settings_page;
        assert!(state.draft.use_latest_mc_version && !state.draft.use_latest_mc_release_only);
        assert!(state.autosave(&launcher.store).is_none());
        let before = InstanceAllSettings::read_from_instance(&inst)?;
        assert!(!before.use_latest_mc_version && before.use_latest_mc_release_only);
        assert!(launcher.save_edit_page_settings());
        let after = InstanceAllSettings::read_from_instance(&inst)?;
        assert!(after.use_latest_mc_version && !after.use_latest_mc_release_only);
        let title = find_label_recursive(&out, "Open Global Settings")?;
        let subtitle = find_label_recursive(&out, "The settings here are overrides for global settings.")?;
        assert!(subtitle.y > title.y);
        let pos = egui::pos2(27.0, (title.y + subtitle.y) / 2.0);
        let click = |pressed| egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
        };
        let _ = frame(&mut launcher, vec![egui::Event::PointerMoved(pos), click(true)]);
        let _ = frame(&mut launcher, vec![click(false)]);
        assert!(matches!(launcher.dialog, Some(Dialog::Settings(SettingPage::Minecraft))));
        assert!(matches!(&launcher.edit_return, Some((id, EditPage::Settings)) if id == &inst.id));
        launcher.request_close_dialog(&ctx);
        assert!(matches!(&launcher.dialog, Some(Dialog::Edit(i, EditPage::Settings, _)) if i.id == inst.id));
        Ok(())
    }

    #[test]
    fn memory_warnings_prioritize_system_capacity_and_use_strict_ninety_percent() {
        assert!(memory_warning(512, 1000, Some(1000)).1);
        assert!(memory_warning(512, 901, Some(1000)).0.unwrap().contains("close"));
        assert!(memory_warning(512, 900, Some(1000)).0.is_none());
        assert!(memory_warning(800, 700, None).0.unwrap().contains("below"));
    }

    #[test]
    fn computes_relative_datapack_path_within_instance() {
        let base = std::path::Path::new("inst/.minecraft");
        assert_eq!(
            path_relative_to(std::path::Path::new("inst/shared_packs"), base).as_deref(),
            Some("../shared_packs")
        );
        assert_eq!(
            path_relative_to(std::path::Path::new("inst/.minecraft/datapacks"), base).as_deref(),
            Some("datapacks")
        );
    }
}
