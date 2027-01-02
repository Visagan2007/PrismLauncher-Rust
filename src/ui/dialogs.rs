use crate::ui::localization::{tr, tr_args};
use super::*;
use crate::build_config::{APP_DISPLAY_NAME, PROJECT_REPOSITORY};

const GROUP_PROMPT: &str = "Enter a new group name.";
const GROUP_DIALOG_MARGIN: Margin = Margin { left: 12, right: 12, top: 12, bottom: 12 };
const GROUP_DIALOG_HEIGHT: f32 = 102.0;
const GROUP_CONTROL_HEIGHT: f32 = 24.0;
const GROUP_BUTTON_GAP: f32 = 8.0;
const NEWS_MARGIN: i8 = 11;

pub(super) fn player_name_edit(ui: &mut Ui, name: &mut String, allow_invalid: bool, focus: &mut bool) -> Response {
    let previous = name.clone();
    let id = ui.next_auto_id();
    let state = egui::TextEdit::load_state(ui.ctx(), id);
    let mut output = egui::TextEdit::singleline(name).id(id).desired_width(ui.available_width()).show(ui);
    let invalid = !allow_invalid && (name.len() > 16
        || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'));
    if output.response.changed() && invalid {
        *name = previous;
        if let Some(state) = state {
            state.store(ui.ctx(), id);
        }
        ui.ctx().request_repaint();
    }
    if *focus && !ui.is_sizing_pass() {
        output.response.request_focus();
        let end = egui::text::CCursor::new(name.chars().count());
        output.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::default(), end,
        )));
        output.state.store(ui.ctx(), output.response.id);
        *focus = false;
    }
    output.response
}

fn change_group_dialog_widths(ctx: &Context) -> (f32, f32) {
    let label_width = |label| ctx.fonts(|fonts| {
        fonts.layout_no_wrap(tr(label).into_owned(), FontId::proportional(12.5), Color32::WHITE).size().x
    });
    let button = 78.0_f32.max(label_width("OK").max(label_width("Cancel")) + 20.0);
    (176.0_f32.max(label_width(GROUP_PROMPT)).max(2.0 * button + GROUP_BUTTON_GAP), button)
}

#[derive(Clone, Copy, Default, PartialEq, Hash)]
pub(super) enum AboutTab {
    #[default]
    About,
    Credits,
    License,
}

fn render_about_page(ui: &mut Ui, tab: AboutTab) {
    match tab {
        AboutTab::About => {
            ui.add_space(6.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    "An independent Rust reimplementation of Prism Launcher for managing Minecraft instances. \
                    This project has no affiliation with or endorsement from the upstream Prism Launcher project.",
                );
                ui.hyperlink_to(tr("Prism Launcher (Rust) on GitHub"), PROJECT_REPOSITORY);
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            let channel = if env!("CARGO_PKG_VERSION_PRE").is_empty() { "Stable" } else { "Prerelease" };
            egui::Grid::new("about_build_details")
                .num_columns(2)
                .spacing([20.0, 8.0])
                .show(ui, |ui| {
                    ui.weak(tr("Build target"));
                    ui.label(env!("PRISM_BUILD_TARGET"));
                    ui.end_row();
                    ui.weak(tr("Release channel"));
                    ui.label(tr(channel));
                    ui.end_row();
                    if let Some(commit) = option_env!("PRISM_BUILD_COMMIT") {
                        ui.weak(tr("Source revision"));
                        ui.hyperlink_to(
                            commit.get(..12).unwrap_or(commit),
                            format!("{PROJECT_REPOSITORY}/tree/{commit}"),
                        );
                        ui.end_row();
                    }
                    if let Some(date) = option_env!("PRISM_BUILD_TIMESTAMP")
                        .and_then(|value| value.parse::<i64>().ok())
                        .and_then(|timestamp| jiff::Timestamp::from_second(timestamp).ok())
                    {
                        ui.weak(tr("Build date"));
                        ui.label(format!("{} UTC", date.strftime("%Y-%m-%d")));
                        ui.end_row();
                    }
                    if let Some(date) = option_env!("PRISM_SOURCE_DATE") {
                        ui.weak(tr("Source date"));
                        ui.label(date);
                        ui.end_row();
                    }
                });
            ui.add_space(4.0);
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                ui.hyperlink_to(tr("Upstream Prism Launcher"), "https://prismlauncher.org/");
                ui.hyperlink_to(tr("Upstream wiki"), WIKI);
                ui.hyperlink_to(tr("Upstream news"), "https://prismlauncher.org/news/");
                ui.hyperlink_to(tr("Upstream Discord"), "https://discord.gg/ArX2nafFz2");
            });
        }
        AboutTab::Credits => super::about_credits::render(ui),
        AboutTab::License => {
            ui.label(RichText::new(tr("GNU General Public License v3.0 (GPL-3.0-only)")).strong());
            ui.label(tr("You may redistribute and modify this program under GPL-3.0-only. It is provided without warranty."));
            ui.hyperlink_to(tr("Source code and release downloads"), format!("{PROJECT_REPOSITORY}/releases"));
            ui.separator();
            ui.add(egui::Label::new(include_str!("../../LICENSE")).wrap().selectable(true));
            ui.separator();
            ui.label(RichText::new(tr("Upstream licenses and artwork credits")).strong());
            ui.add(egui::Label::new(include_str!("../../UPSTREAM-NOTICES.md")).wrap().selectable(true));
        }
    }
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
    mode: crate::instances::InstanceCopyMode,
    capabilities: crate::instances::CopyCapabilities,
    pub(super) working: bool,
}

impl CopyForm {
    pub(super) fn new(instance: Instance) -> Self {
        let capabilities = instance.path.parent()
            .map(crate::instances::CopyCapabilities::detect)
            .unwrap_or_default();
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
            mode: Default::default(),
            capabilities,
            working: false,
        }
    }

    fn advanced_options(&mut self, ui: &mut Ui) {
        use crate::instances::InstanceCopyMode;
        let mut symbolic = matches!(self.mode, InstanceCopyMode::SymbolicLinks { .. });
        let mut hard = matches!(self.mode, InstanceCopyMode::HardLinks { .. });
        let mut clone = self.mode == InstanceCopyMode::Clone;
        let (mut recursive, mut separate) = match self.mode {
            InstanceCopyMode::SymbolicLinks { recursive, separate_saves } => (recursive, separate_saves),
            InstanceCopyMode::HardLinks { separate_saves } => (true, separate_saves),
            _ => (false, false),
        };
        ui.separator();
        ui.vertical_centered(|ui| ui.label(tr("Advanced Copy Options")));
        group_box(ui, "Symbolic and Hard Link Options", |ui| {
            ui.set_min_width(ui.available_width());
            ui.vertical_centered(|ui| ui.label(tr("Links are supported on most filesystems except FAT")));
            egui::Grid::new("copy-link-options")
                .num_columns(2)
                .spacing([20.0, 8.0])
                .min_col_width((ui.available_width() - 20.0) * 0.5)
                .show(ui, |ui| {
                    ui.add_enabled(self.capabilities.symbolic && !hard && !clone,
                        egui::Checkbox::new(&mut symbolic, tr("Use symbolic links")))
                        .on_hover_text(tr("Use symbolic links instead of copying files."))
                        .on_disabled_hover_text(if !self.capabilities.symbolic {
                            tr("Symbolic links are unavailable on this filesystem.")
                        } else { tr("Uncheck the selected copy method first.") });
                    ui.add_enabled(symbolic, egui::Checkbox::new(&mut recursive, tr("Link files recursively")))
                        .on_hover_text(tr("Link each resource individually instead of linking whole folders at once"));
                    ui.end_row();
                    ui.add_enabled(self.capabilities.hard && !symbolic && !clone,
                        egui::Checkbox::new(&mut hard, tr("Use hard links")))
                        .on_hover_text(tr("Use hard links instead of copying files."));
                    if hard || !symbolic {
                        recursive = hard;
                    }
                    if !hard && !symbolic {
                        separate = false;
                    }
                    ui.add_enabled(hard || symbolic, egui::Checkbox::new(&mut separate, tr("Don't link saves")))
                        .on_hover_text(tr("If Copy saves is selected, world save data will be copied instead of linked."));
                    ui.end_row();
                });
            if self.capabilities.symbolic_permission_required && symbolic {
                ui.label(tr("Windows may ask for administrator permission to create symbolic links."));
            }
            if (symbolic || hard) && self.copy_saves && !separate {
                ui.label(tr("Both instances will share the same world saves."));
            }
        });
        group_box(ui, "CoW (Copy-on-Write) Options", |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled(self.capabilities.clone && !symbolic && !hard,
                    egui::Checkbox::new(&mut clone, tr("Clone instead of copying")))
                    .on_hover_text(tr("Files cloned with reflinks take up no extra space until they are modified."));
                if !self.capabilities.clone {
                    ui.label(tr("Your filesystem and/or OS doesn't support reflinks"));
                }
            });
        });
        self.mode = if symbolic {
            InstanceCopyMode::SymbolicLinks { recursive, separate_saves: separate }
        } else if hard {
            InstanceCopyMode::HardLinks { separate_saves: separate }
        } else if clone {
            InstanceCopyMode::Clone
        } else {
            InstanceCopyMode::Copy
        };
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

pub(super) enum MessageContinuation {
    None,
    ReturnToAbout(AboutTab),
    ResumeAfterSettings,
    DeleteInstance(Instance),
    PermanentlyDeleteInstance(Instance),
    DeleteGroup(String),
    KillMinecraft(Option<String>),
    OpenServicesSettings,
    LaunchMemory {
        worker_id: String,
        reply: mpsc::Sender<bool>,
        progress: Box<ProgressDialogUiState>,
    },
    ProfilerLaunch { instance_id: String, prompt: crate::minecraft::profiler::ProfilerPrompt },
    ReauthMsaAndLaunch(Box<(Instance, Option<LaunchTarget>, String)>),
    NoAccounts(Box<AccountLaunchRequest>),
    OfferDemoLaunch(Instance, Option<LaunchTarget>),
    OpenUpdateRelease(String),
    RenameInstanceFolder { instance: Instance, target_id: String },
    RenameLinkedInstanceFolder { instance: Instance, target_id: String },
}

pub(super) struct QueuedMessageDialog {
    pub(super) spec: MessageBoxSpec,
    pub(super) state: MessageBoxState,
    pub(super) continuation: MessageContinuation,
}

pub(super) enum Dialog {
    New(Box<NewForm>),
    ImportResource(Box<super::resource_import::ResourceImportDraft>),
    Settings(SettingPage),
    Edit(Instance, EditPage, NotesDraft),
    Demo(Instance, DemoNameDraft),
    ChooseOfflineName(Box<OfflineLaunchDraft>),
    ChooseLaunchAccount(Box<LaunchAccountDraft>),
    ProfileSetup(Box<super::profile_setup_dialog::ProfileSetupState>),
    GroupIcon(String, IconPickerDraft),
    InstanceIcon(Instance, IconPickerDraft),
    Shortcut(Instance, ShortcutDraft),
    ChangeGroup { instance: Instance, name: String, groups: Vec<String>, focus: bool },
    Copy(CopyForm),
    Message(Box<QueuedMessageDialog>),
    RenameGroup { group: String, name: String, focus: bool },
    RenameGroupWarning { message: String, focus: bool },
    DeleteGroup { group: String, focus: bool },
    About(AboutTab),
    News { selected: usize, show_articles: bool },
    LauncherLogs(Box<super::instance_editor::LauncherLogsDraft>),
    Export(PackExportForm),
    Skins(Box<SkinManageState>),
    UpdateAvailable(Box<crate::services::updater::AvailableUpdate>),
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

    pub(super) fn is_message_box(&self) -> bool {
        matches!(
            self,
            Self::Message(_) | Self::RenameGroupWarning { .. } | Self::DeleteGroup { .. }
        )
    }

    pub(super) fn cancel_nested_icon_picker(&mut self) -> bool {
        self.nested_icon_picker().is_some_and(|picker| picker.take().is_some())
    }
}

pub(super) struct DemoNameDraft {
    pub(super) target: Option<LaunchTarget>,
    pub(super) name: String,
    pub(super) allow_invalid: bool,
    pub(super) focus: bool,
}

pub(super) struct LaunchAccountDraft {
    pub(super) instance: Instance,
    pub(super) target: Option<LaunchTarget>,
    pub(super) mode: LaunchSessionMode,
    pub(super) selected: Option<String>,
    pub(super) make_default: bool,
}

pub(super) struct AccountLaunchRequest {
    pub(super) instance: Instance,
    pub(super) target: Option<LaunchTarget>,
    pub(super) mode: LaunchSessionMode,
}


impl Launcher {
    pub(super) fn has_unfinished_progress(&self) -> bool {
        self.active_progress
            .as_ref()
            .is_some_and(|p| !p.progress.is_finished())
            || self
                .modpack_install
                .as_ref()
                .is_some_and(super::modpack_install::PackInstall::has_unfinished_progress)
    }

    /// Processes a detached viewport `close_requested` event.
    /// Vetoes with `CancelClose` if blocked, active progress is unfinished, or an
    /// active error overlay was dismissed; returns `true` when the dialog may close.
    pub(in crate::ui) fn should_close_detached_dialog(
        &mut self,
        vp_ctx: &Context,
        allow_error_host: bool,
        background_disabled: bool,
    ) -> bool {
        if !allow_error_host
            || background_disabled
            || self.has_unfinished_progress()
            || self.clear_error()
        {
            vp_ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            false
        } else {
            true
        }
    }

    pub(super) fn protect_dialog_on_close(&mut self, ctx: &Context) {
        if self.updater.exiting || !ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        self.flush_pending_saves(ctx, true);
        if self.game_window_state == super::GameWindowState::Closing {
            return;
        }
        let keep_editor_open = self.any_launch_active()
            && self.prefer_detached_dialogs()
            && (matches!(self.dialog, Some(Dialog::Edit(..))) || !self.native_editors.is_empty())
            && self.error.is_none();
        if (!keep_editor_open && self.request_close_dialog(ctx)) || self.has_unfinished_progress() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        } else if self.any_launch_active() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_main_window(ctx, super::GameWindowState::ClosedByUser);
        } else if !self.close_all_native_editors(ctx) {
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
        #[cfg(not(target_os = "macos"))]
        if !ctx.wants_keyboard_input() {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Z)) && self.enabled(Action::Restore) {
                self.act(ctx, Action::Restore);
                return;
            }
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma)) {
                self.act(ctx, Action::Settings);
                return;
            }
            if ctx.input_mut(|input| {
                input.consume_key(egui::Modifiers::COMMAND, if cfg!(windows) { egui::Key::F4 } else { egui::Key::W })
                    || cfg!(target_os = "linux") && input.consume_key(egui::Modifiers::COMMAND, egui::Key::Q)
            }) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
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
                    self.set_active_account(account.account_key().to_owned());
                }
                break;
            }
        }
        if self.enabled(Action::Launch) && !ctx.wants_keyboard_input()
            && let Some(instance) = self.selected_instance().cloned()
        {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::O)) {
                self.launch_offline(ctx, instance);
                return;
            }
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::ALT, egui::Key::O)) {
                self.launch_demo(instance, None);
                return;
            }
        }
        let keys = [
            (egui::Modifiers::COMMAND, egui::Key::N, Action::New),
            (egui::Modifiers::COMMAND, egui::Key::O, Action::Launch),
            (egui::Modifiers::COMMAND, egui::Key::I, Action::Edit),
            (egui::Modifiers::COMMAND, egui::Key::G, Action::Group),
            (egui::Modifiers::COMMAND, egui::Key::D, Action::Copy),
            (egui::Modifiers::COMMAND, egui::Key::K, Action::Kill),
            (egui::Modifiers::NONE, egui::Key::F2, Action::Rename),
            (egui::Modifiers::NONE, egui::Key::Delete, Action::Delete),
            (egui::Modifiers::NONE, egui::Key::Backspace, Action::Delete),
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
    }

    pub(super) fn request_close_dialog(&mut self, ctx: &Context) -> bool {
        if self.clear_error() {
            return true;
        }
        if self.has_unfinished_progress() {
            return false;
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
            Some(Dialog::Export(form)) if form.is_working() => true,
            Some(Dialog::Copy(form)) if form.working => true,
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
            Some(Dialog::Settings(_)) if self.pending_settings_modal.take().is_some() => true,
            Some(_) => {
                if let Some(dialog) = self.dialog.take() {
                    match dialog {
                        Dialog::Settings(_) => {
                            self.restore_settings_backup(ctx);
                            self.resume_after_settings(ctx);
                        }
                        Dialog::UpdateAvailable(update) if update.selection_mode => self.no_release_selected(),
                        Dialog::Demo(..) => self.resume_edit_instance(),
                        Dialog::ProfileSetup(state) => {
                            if state.submitting {
                                return true;
                            }
                            self.resume_edit_instance();
                        }
                        Dialog::Export(form) => {
                            if let Err(error) = form.save_choices(&self.store) {
                                self.show_error(error.context("Save export settings"));
                            }
                        }
                        Dialog::ChooseOfflineName(..) => self.resume_edit_instance(),
                        Dialog::ChooseLaunchAccount(draft) => self.offer_launch_demo(draft.instance, draft.target),
                        Dialog::Skins(state) => {
                            if state.busy_request.is_some() {
                                return true;
                            }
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
            Dialog::UpdateAvailable(update) => self.render_update_available(ui, update, body_height),
            Dialog::New(form) => self.new_instance(ui, form, body_height),
            Dialog::ImportResource(form) => self.render_resource_import(ui, form, body_height),
            Dialog::LauncherLogs(draft) => self.render_launcher_logs(ui, draft, body_height),
            Dialog::News { selected, show_articles } => {
                self.render_news_dialog(ui, selected, show_articles)
            }
            Dialog::ChooseLaunchAccount(draft) => {
                ui.label(tr("Which account would you like to use?"));
                ui.add_space(4.0);
                egui::ScrollArea::vertical().max_height(190.0).show(ui, |ui| {
                    for account in self.accounts.iter().filter(|account| self.can_choose_launch_account(account)) {
                        let key = account.account_key();
                        let selected = draft.selected.as_deref() == Some(key);
                        if ui.selectable_label(selected, account.display_name(self.account_runtime_state(account))).clicked() {
                            draft.selected = Some(key.to_owned());
                        }
                    }
                });
                ui.checkbox(&mut draft.make_default, tr("Use as default?"));
                let (ok, cancel) = dialog_buttons(ui, |ui| (
                    ui.add_enabled(draft.selected.is_some(), egui::Button::new(tr("OK"))).clicked(),
                    ui.button(tr("Cancel")).clicked(),
                ));
                if cancel {
                    self.offer_launch_demo(draft.instance.clone(), draft.target.clone());
                    false
                } else if ok && let Some(key) = draft.selected.as_deref() {
                    if draft.make_default {
                        self.set_active_account(key.to_owned());
                    }
                    self.launch_with_mode(ui.ctx(), draft.instance.clone(), draft.target.clone(), Some(key), draft.mode.clone());
                    false
                } else {
                    true
                }
            }
            Dialog::Export(form) => self.pack_export_dialog(ui, form, body_height),
            Dialog::Demo(instance, draft) => {
                ui.label(tr("Choose your demo mode player name"));
                let input = player_name_edit(ui, &mut draft.name, draft.allow_invalid, &mut draft.focus);
                ui.checkbox(&mut draft.allow_invalid, tr("Allow invalid usernames"))
                    .on_hover_text(tr("Valid names use 3–16 English letters, numbers, or underscores."));
                let valid = auth::valid_demo_name(&draft.name, draft.allow_invalid);
                let (play, cancel) = dialog_buttons(ui, |ui| (
                    ui.add_enabled(valid, egui::Button::new(tr("OK"))).clicked(),
                    ui.button(tr("Cancel")).clicked(),
                ));
                if valid && (play || pressed_enter(ui, &input)) && !ui.is_sizing_pass() {
                    self.preferences.last_offline_player_name = draft.name.trim().to_owned();
                    self.save_preferences();
                    self.launch_with_mode(
                        ui.ctx(),
                        instance.clone(),
                        draft.target.clone(),
                        None,
                        LaunchSessionMode::Demo(draft.name.trim().to_owned()),
                    );
                    false
                } else {
                    !cancel
                }
            }
            Dialog::ChooseOfflineName(draft) => {
                match draft.reason {
                    OfflineLaunchReason::Explicit => {}
                    OfflineLaunchReason::ConnectionLost => {
                        ui.label(tr("You are not connected to the Internet. Minecraft will launch in offline mode."));
                    }
                    OfflineLaunchReason::AuthenticationUnavailable => {
                        ui.label(tr("The Minecraft authentication servers are currently unavailable. Minecraft will launch in offline mode."));
                    }
                }
                ui.label(tr("Choose your offline mode player name"));
                let input = player_name_edit(ui, &mut draft.name, draft.allow_invalid, &mut draft.focus);
                ui.checkbox(&mut draft.allow_invalid, tr("Allow invalid usernames"))
                    .on_hover_text(tr("Valid names use 3–16 English letters, numbers, or underscores."));
                let valid = auth::valid_demo_name(&draft.name, draft.allow_invalid);
                let (ok, cancel) = dialog_buttons(ui, |ui| (
                    ui.add_enabled(valid, egui::Button::new(tr("OK"))).clicked(),
                    ui.button(tr("Cancel")).clicked(),
                ));
                if valid && (ok || pressed_enter(ui, &input)) && !ui.is_sizing_pass() {
                    let chosen = draft.name.trim().to_owned();
                    self.preferences.last_offline_player_name = chosen.clone();
                    self.save_preferences();
                    self.launch_with_mode(
                        ui.ctx(),
                        draft.instance.clone(),
                        draft.target.clone(),
                        draft.account_key.as_deref(),
                        LaunchSessionMode::Offline(Some(chosen)),
                    );
                    false
                } else {
                    !cancel
                }
            }
            Dialog::ProfileSetup(state) => {
                let http = self.preferences.http_config();
                let ctx = ui.ctx().clone();
                match state.show(
                    &ctx,
                    ui,
                    &self.store.root,
                    &http,
                    &self.tx,
                    &mut self.request_id,
                ) {
                    super::profile_setup_dialog::ProfileSetupOutcome::KeepOpen => true,
                    super::profile_setup_dialog::ProfileSetupOutcome::Cancelled => false,
                    super::profile_setup_dialog::ProfileSetupOutcome::Created { account, resume } => {
                        match auth::upsert_msa(&self.store.root, *account) {
                            Ok(saved) => {
                                self.load_accounts();
                                self.artwork.invalidate_account_faces();
                                let key = saved.account_key().to_owned();
                                self.account_states.insert(
                                    key.clone(),
                                    AccountRuntimeState {
                                        state: auth::AccountState::Online,
                                        error: None,
                                        network_error: false,
                                        server_unavailable: false,
                                        validity: saved.validity,
                                        in_use: false,
                                    },
                                );
                                self.flash = format!("Created profile {}.", saved.username);
                                if let Some(pair) = resume {
                                    let (instance, target) = *pair;
                                    self.launch_with_target(ui.ctx(), instance, target, Some(&key));
                                }
                            }
                            Err(err) => self.show_error(err),
                        }
                        false
                    }
                }
            }
            Dialog::Settings(page) => self.settings(ui, page, body_height),
            Dialog::Edit(instance, page, notes) => {
                let enabled = ui.is_enabled();
                if self.editor_page_state.worlds_page.data_packs_open() {
                    ui.disable();
                }
                let keep = self.edit(ui, instance, page, notes, body_height);
                if keep {
                    self.render_world_datapacks_modal(ui.ctx(), instance, enabled);
                }
                keep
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
            Dialog::ChangeGroup { instance, name, groups, focus } => {
                match self.change_group_input(ui, name, groups, focus) {
                    Some(true) => {
                        let group = name.split_whitespace().collect::<Vec<_>>().join(" ");
                        !self.apply_text(Action::Group, instance, &group)
                    }
                    Some(false) => false,
                    None => true,
                }
            }
            Dialog::Copy(form) => self.copy_dialog(ui, form, body_height),
            Dialog::RenameGroup { group, name, focus } => {
                ui.label(tr("Enter a new group name."));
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
            Dialog::Message(_)
            | Dialog::RenameGroupWarning { .. }
            | Dialog::DeleteGroup { .. } => {
                unreachable!("message dialogs render through show_message_dialog")
            }
            Dialog::About(tab) => {
                ui.vertical_centered(|ui| {
                    self.artwork.instance_icon(ui, &self.store.root, "prismlauncher", 64.0);
                    ui.heading(APP_DISPLAY_NAME);
                    ui.label(RichText::new(tr_args("Version %1", &[env!("CARGO_PKG_VERSION")])).weak());
                });
                ui.add_space(8.0);
                let width = ui.available_width();
                let footer_height = 26.0;
                let footer_gap = 8.0;
                ui.scope(|ui| {
                    ui.set_height(ui.available_height() - footer_height - footer_gap - ui.spacing().item_spacing.y);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    tab_bar(ui, tab, &[
                        (AboutTab::About, "About"),
                        (AboutTab::Credits, "Credits"),
                        (AboutTab::License, "License"),
                    ], width, "About tabs");
                    settings_tab_pane(ui, width, ui.available_height(), |ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        egui::ScrollArea::vertical()
                            .id_salt(("about_page", *tab))
                            .auto_shrink([false, false])
                            .show(ui, |ui| render_about_page(ui, *tab));
                    });
                });
                ui.add_space(footer_gap);
                !ui.allocate_ui_with_layout(vec2(width, footer_height), Layout::right_to_left(Align::Center), |ui| {
                    let close = ui.add_sized([78.0, footer_height], egui::Button::new(tr("Close"))).clicked();
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if ui.add_sized([86.0, footer_height], egui::Button::new(tr("About Qt"))).clicked() {
                            use super::message_box::MessageSegment;
                            let spec = MessageBoxSpec::information("about_qt", "About Qt", "")
                                .with_segments([
                                    MessageSegment::Text(
                                        "Qt 6.11.2\n\nThe Windows build of upstream Prism Launcher 12.0.0 uses Qt, a cross-platform application framework.\n\nPrism Launcher (Rust) uses egui, eframe and Glow.\n\n".into(),
                                    ),
                                    MessageSegment::Link {
                                        label: "About Qt".into(),
                                        url: "https://www.qt.io/".into(),
                                    },
                                ]);
                            self.open_message_box(spec, MessageContinuation::ReturnToAbout(*tab));
                        }
                    });
                    close
                }).inner
            }
            Dialog::Skins(state) => {
                let target_account = state
                    .account_key
                    .as_deref()
                    .and_then(|key| self.accounts.iter().find(|a| a.matches_key(key)))
                    .cloned();
                match state.show(ui, &mut self.artwork, &self.store.root, target_account.as_ref(), body_height) {
                    SkinDialogOutcome::KeepOpen => true,
                    SkinDialogOutcome::AccountsChanged => {
                        self.load_accounts();
                        self.artwork.invalidate_account_faces();
                        true
                    }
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
                        let progress =
                            self.begin_active_progress(ui.ctx(), "Please wait...", "Download skin");
                        progress.set_abortable(true, true);
                        let worker_progress = Arc::clone(&progress);
                        let tx = self.tx.clone();
                        let ctx = ui.ctx().clone();
                        if let Err(err) = thread::Builder::new()
                            .name("skin-import-url".into())
                            .spawn(move || {
                                let result = run_guarded(|| {
                                    crate::skins::requests::download_skin_from_url_with_progress(
                                        &url,
                                        Some(&worker_progress),
                                    )
                                });
                                let _ = tx.send(Event::SkinUrlImported { request_id, result });
                                ctx.request_repaint();
                            })
                        {
                            state.clear_busy_request();
                            self.clear_active_progress();
                            self.show_error_box(
                                "URL is not a valid skin",
                                MessageBoxIcon::Critical,
                                format!("Failed to start download: {err}"),
                            );
                        }
                        true
                    }
                    SkinDialogOutcome::ImportUser {
                        request_id,
                        username,
                        capes_dir,
                    } => {
                        let progress = self.begin_active_progress(
                            ui.ctx(),
                            "Please wait...",
                            "Download user skin",
                        );
                        progress.set_abortable(true, true);
                        let worker_progress = Arc::clone(&progress);
                        let tx = self.tx.clone();
                        let ctx = ui.ctx().clone();
                        if let Err(err) = thread::Builder::new()
                            .name("skin-import-user".into())
                            .spawn(move || {
                                let result = run_guarded(|| {
                                    crate::skins::requests::lookup_player_skin_with_progress(
                                        &username,
                                        capes_dir.as_deref(),
                                        Some(&worker_progress),
                                    )
                                });
                                let _ = tx.send(Event::SkinUserImported {
                                    request_id,
                                    username,
                                    result,
                                });
                                ctx.request_repaint();
                            })
                        {
                            state.clear_busy_request();
                            self.clear_active_progress();
                            self.show_error_box(
                                "Username not found",
                                MessageBoxIcon::Critical,
                                format!("Failed to start lookup: {err}"),
                            );
                        }
                        true
                    }
                    SkinDialogOutcome::SyncMsa {
                        request_id,
                        account_key,
                        png_bytes,
                        model,
                        cape_id,
                    } => {
                        self.spawn_msa_skin_sync(
                            ui.ctx(),
                            state,
                            request_id,
                            account_key,
                            "Change skin",
                            crate::system::msa::MsaSkinSyncOp::Upload {
                                png_bytes,
                                model,
                                cape_id,
                            },
                        );
                        true
                    }
                    SkinDialogOutcome::ResetMsa {
                        request_id,
                        account_key,
                    } => {
                        self.spawn_msa_skin_sync(
                            ui.ctx(),
                            state,
                            request_id,
                            account_key,
                            "Reset skin",
                            crate::system::msa::MsaSkinSyncOp::Reset,
                        );
                        true
                    }
                    SkinDialogOutcome::Error { title, icon, error } => {
                        self.show_error_box(title, icon, format!("{error:#}"));
                        true
                    }
                }
            }
        }
    }

    fn spawn_msa_skin_sync(
        &mut self,
        ctx: &Context,
        state: &mut SkinManageState,
        request_id: u64,
        account_key: String,
        status: &'static str,
        op: crate::system::msa::MsaSkinSyncOp,
    ) {
        let progress = self.begin_active_progress(ctx, "Please wait...", status);
        progress.set_abortable(true, true);
        let worker_progress = Arc::clone(&progress);
        let cancel = progress.cancelled_arc();
        let tx = self.tx.clone();
        let worker_ctx = ctx.clone();
        let root = self.store.root.clone();
        let http = self.preferences.http_config();
        let client_id =
            crate::build_config::msa_client_id(Some(&self.preferences.msa_client_id_override));
        if let Err(err) = thread::Builder::new()
            .name("msa-skin-sync".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::system::msa::execute_msa_skin_sync_with_progress(
                        &root,
                        &http,
                        client_id.as_deref(),
                        &account_key,
                        op,
                        &cancel,
                        Some(&worker_progress),
                    )
                }))
                .unwrap_or_else(|_| {
                    Err(crate::system::msa::MsaSkinSyncError {
                        message:
                            "A background task stopped unexpectedly. See the launcher log for details."
                                .into(),
                        hard_failure: false,
                        network_error: false,
                        server_unavailable: false,
                    })
                });
                let _ = tx.send(Event::MsaSkinSynced { request_id, result });
                worker_ctx.request_repaint();
            })
        {
            state.clear_busy_request();
            self.clear_active_progress();
            self.show_error_box(
                "Skin Upload",
                MessageBoxIcon::Warning,
                format!("Failed to start skin update: {err}"),
            );
        }
    }

    fn render_news_dialog(&self, ui: &mut Ui, selected: &mut usize, show_articles: &mut bool) -> bool {
        // The footer and list clip at their edges. Keep the outlines inside each button.
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.hovered.expansion = 0.0;
        widgets.active.expansion = 0.0;
        ui.spacing_mut().item_spacing.x = 6.0;

        let button_height = (ui.text_style_height(&egui::TextStyle::Button) + 8.0)
            .max(ui.spacing().interact_size.y)
            .max(26.0);
        let close = egui::TopBottomPanel::bottom("news_footer")
            .exact_height(button_height + f32::from(NEWS_MARGIN))
            .show_separator_line(false)
            .frame(egui::Frame::new().inner_margin(Margin { top: NEWS_MARGIN, ..Margin::ZERO }))
            .show_inside(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().button_padding = vec2(f32::from(NEWS_MARGIN), 4.0);
                    ui.spacing_mut().interact_size.y = button_height;
                    let toggle = if *show_articles { "Hide article list" } else { "Show article list" };
                    if ui.button(tr(toggle)).clicked() {
                        *show_articles = !*show_articles;
                    }
                    ui.hyperlink_to(tr("More News"), endpoints::news_page());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_sized([78.0, button_height], egui::Button::new(tr("Close"))).clicked()
                    }).inner
                }).inner
            }).inner;

        ui.horizontal_top(|ui| {
            if *show_articles {
                let max_width = (ui.available_width() * 0.32).round().clamp(120.0, 250.0);
                let font = egui::TextStyle::Button.resolve(ui.style());
                let title_width = self.news_articles.iter()
                    .map(|article| ui.painter().layout_no_wrap(
                        article.title.clone(), font.clone(), ui.visuals().text_color(),
                    ).size().x)
                    .fold(0.0, f32::max);
                let width = (title_width + 2.0 * f32::from(NEWS_MARGIN)).ceil().min(max_width);
                ui.scope(|ui| {
                    // Reserve space for the scrollbar before wrapping the article titles.
                    ui.spacing_mut().scroll.floating = false;
                    let inset = 2;
                    super::browser_ui::scroll_pane(
                        ui,
                        egui::ScrollArea::vertical().id_salt("news_articles"),
                        width,
                        ui.available_height(),
                        Margin::same(inset),
                        |ui| {
                            // Align the titles with the toggle text, including the list border.
                            let padding = NEWS_MARGIN - inset - 1;
                            ui.spacing_mut().button_padding = vec2(f32::from(padding), 4.0);
                            let inactive = &mut ui.visuals_mut().widgets.inactive;
                            inactive.weak_bg_fill = Color32::TRANSPARENT;
                            inactive.bg_stroke = Stroke::NONE;
                            for (index, article) in self.news_articles.iter().enumerate() {
                                let active = *selected == index;
                                let mut title = RichText::new(&article.title);
                                if active {
                                    title = title.color(ui.visuals().selection.stroke.color);
                                }
                                let button = egui::Button::new(title)
                                    .selected(active)
                                    .frame(true)
                                    .wrap()
                                    .min_size(vec2(ui.available_width(), button_height));
                                if ui.add(button).clicked() {
                                    *selected = index;
                                }
                            }
                        },
                    );
                });
            }
            if let Some(article) = self.news_articles.get(*selected) {
                ui.vertical(|ui| {
                    ui.vertical_centered(|ui| {
                        let title = RichText::new(&article.title).heading().strong();
                        if let Some(link) = super::browser_ui::safe_http_url(Some(&article.link)) {
                            ui.hyperlink_to(title, link);
                        } else {
                            ui.label(title);
                        }
                    });
                    ui.add_space(6.0);
                    ui.push_id(*selected, |ui| {
                        let width = ui.available_width();
                        // Keep long paragraphs readable in wide windows.
                        let inset = ((width - 680.0) * 0.5).clamp(12.0, 126.0) as i8;
                        super::browser_ui::scroll_pane(
                            ui,
                            egui::ScrollArea::both().id_salt("news_article_body"),
                            width,
                            ui.available_height(),
                            Margin::symmetric(inset, 12),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 5.0;
                                super::rich_text::render(ui, &article.content);
                            },
                        );
                    });
                });
            }
        });
        !close
    }

    #[cfg(test)]
    pub(super) fn show_dialog(&mut self, ctx: &Context) -> bool {
        self.show_dialog_layered(ctx, true, false)
    }

    pub(super) fn show_dialog_layered(
        &mut self,
        ctx: &Context,
        allow_error_host: bool,
        background_disabled: bool,
    ) -> bool {
        let Some(mut dialog) = self.dialog.take() else {
            return false;
        };
        if dialog.is_message_box() {
            return self.show_message_dialog(ctx, dialog, allow_error_host, background_disabled);
        }
        if let Dialog::Edit(instance, _, _) = &mut dialog
            && let Some(current) = self.instances.iter().find(|current| current.id == instance.id)
        {
            if current.icon != instance.icon {
                self.editor_page_state.window_icon = None;
            }
            instance.clone_from(current);
        }
        let (label, id, wide) = match &dialog {
            Dialog::UpdateAvailable(update) if update.selection_mode => ("Select Release to Install".into(), "release-picker", true),
            Dialog::UpdateAvailable(_) => ("Update Available".into(), "update-available", true),
            Dialog::New(_) => ("New Instance".into(), "new-instance", true),
            Dialog::Settings(_) => ("Settings".into(), "settings", true),
            Dialog::Edit(instance, _, _) => (
                super::localization::tr_args("Console window for %1", &[&instance.name]),
                "edit-instance",
                true,
            ),
            Dialog::GroupIcon(..) | Dialog::InstanceIcon(..) => ("Pick icon".into(), "pick-icon", true),
            Dialog::ChangeGroup { .. } => ("Group name".into(), "change-instance-group", false),
            Dialog::Copy(_) => ("Copy Instance".into(), "copy-instance", true),
            Dialog::ImportResource(_) => ("Import Resource".into(), "import-resource", true),
            Dialog::Shortcut(..) => ("Create Instance Shortcut".into(), "create-shortcut", true),
            Dialog::Demo(..) => ("Player name".into(), "demo-name", false),
            Dialog::ChooseOfflineName(draft) => (
                match draft.reason {
                    OfflineLaunchReason::Explicit => "Player name",
                    OfflineLaunchReason::ConnectionLost => "No internet connection",
                    OfflineLaunchReason::AuthenticationUnavailable => "Auth servers offline",
                }.into(),
                "offline-name",
                false,
            ),
            Dialog::ChooseLaunchAccount(..) => ("Select Account".into(), "launch-account", false),
            Dialog::ProfileSetup(..) => ("Choose Minecraft name".into(), "profile-setup", false),
            Dialog::RenameGroup { .. } => ("Rename group".into(), "rename-group", false),
            Dialog::About(_) => (tr_args("About %1", &[APP_DISPLAY_NAME]), "about", false),
            Dialog::News { .. } => ("News".into(), "launcher-news", true),
            Dialog::LauncherLogs(_) => ("View Launcher Logs".into(), "launcher-logs", true),
            Dialog::Skins(_) => ("Skin Upload".into(), "skin-manage", true),
            Dialog::Export(form) => (
                Self::export_dialog_title(form.format()),
                "export-instance",
                true,
            ),
            Dialog::Message(_)
            | Dialog::RenameGroupWarning { .. }
            | Dialog::DeleteGroup { .. } => {
                unreachable!("message dialogs handled before show_dialog chrome")
            }
        };
        let label = tr(&label).into_owned();
        let change_group = matches!(dialog, Dialog::ChangeGroup { .. });
        let target_max_width = match &dialog {
            Dialog::ChangeGroup { .. } => change_group_dialog_widths(ctx).0,
            Dialog::UpdateAvailable(_) => 604.0,
            Dialog::GroupIcon(..) | Dialog::InstanceIcon(..) => 636.0,
            Dialog::Copy(_) => 402.0,
            Dialog::ImportResource(_) => 535.0,
            Dialog::Shortcut(..) => 410.0,
            Dialog::New(_) => 730.0,
            Dialog::Settings(_) => 640.0,
            Dialog::Edit(_, _, _) => 1008.0,
            Dialog::About(_) => 541.0,
            Dialog::News { .. } => 760.0,
            Dialog::LauncherLogs(_) => 760.0,
            Dialog::Skins(_) => 940.0,
            Dialog::Export(form) => Self::export_dialog_size(form.format())[0],
            _ if wide => 560.0,
            _ => 360.0,
        };
        let target_body_height = match &dialog {
            Dialog::UpdateAvailable(update) if update.selection_mode => 460.0,
            Dialog::UpdateAvailable(_) => 300.0,
            Dialog::GroupIcon(..) | Dialog::InstanceIcon(..) => 475.0,
            Dialog::Copy(_) => 555.0,
            Dialog::ImportResource(_) => 340.0,
            Dialog::Shortcut(..) => 290.0,
            Dialog::New(_) => 604.0,
            Dialog::Settings(_) => 610.0,
            Dialog::Edit(_, _, _) => 746.0,
            Dialog::Skins(_) => 680.0,
            Dialog::About(_) => 576.0,
            Dialog::News { .. } => 520.0,
            Dialog::LauncherLogs(_) => 520.0,
            Dialog::Export(form) => Self::export_dialog_size(form.format())[1],
            _ => 280.0,
        };

        let mut keep_open = true;
        let mut escape_requested = false;
        let mut error_shown = false;

        let child_picker = matches!(dialog, Dialog::Copy(_) | Dialog::Shortcut(..) | Dialog::New(_)) && dialog.is_picking_icon();
        let overlay_disabled = background_disabled
            || self.error.is_some()
            || self.msa_login.is_some()
            || self.active_progress.is_some()
            || self.modpack_install.is_some();

        let detach_dialog = match (&dialog, &self.settings_backup) {
            (Dialog::Settings(_), Some(backup)) => self.standalone_exit.is_some() || backup.detach_dialogs,
            (Dialog::ChangeGroup { .. }, _) => self.prefer_detached_dialogs() && !ctx.embed_viewports(),
            _ => self.prefer_detached_dialogs(),
        };
        let native_editor = self.rendering_editor.filter(|_| matches!(dialog, Dialog::Edit(..)));
        if detach_dialog || native_editor.is_some() {
            let vp_id = native_editor.map(super::editor_windows::viewport_id)
                .unwrap_or_else(|| egui::ViewportId::from_hash_of(id));
            let editor_geometry_key = match (&dialog, native_editor) {
                (Dialog::Edit(instance, _, _), Some(_)) => Some(format!("instance-editor-{}",
                    self.instance_uuids.get(&instance.id).map(|id| id.to_string()).unwrap_or_else(|| instance.id.clone()))),
                _ => None,
            };
            let persistent_window = match &dialog {
                Dialog::New(_) => Some("add-instance"),
                Dialog::Settings(_) => Some("settings"),
                _ => editor_geometry_key.as_deref(),
            };
            let inner_size = match &dialog {
                Dialog::About(_) => [573.0, 600.0],
                Dialog::UpdateAvailable(update) if update.selection_mode => [636.0, 510.0],
                Dialog::UpdateAvailable(_) => [636.0, 352.0],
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
                        .map_or(746.0, |m| (m.y - 60.0).clamp(540.0, 746.0));
                    let max_w = ctx
                        .input(|i| i.viewport().monitor_size)
                        .map_or(1008.0, |m| (m.x - 40.0).clamp(760.0, 1008.0));
                    [max_w, max_h]
                }
                Dialog::Skins(_) => {
                    let max_h = ctx
                        .input(|i| i.viewport().monitor_size)
                        .map_or(720.0, |m| (m.y - 98.0).clamp(520.0, 757.0));
                    [968.0, max_h]
                }
                Dialog::Export(_) => [target_max_width, target_body_height],
                _ => [target_max_width + 40.0, target_body_height + 80.0],
            };
            let min_size = if matches!(dialog, Dialog::Edit(..)) {
                [680.0, 480.0]
            } else if matches!(dialog, Dialog::About(_)) {
                [450.0, 400.0]
            } else {
                [380.0, 260.0]
            };
            let mut builder = match &dialog {
                Dialog::Export(form) => Self::export_viewport_builder(form),
                Dialog::ChangeGroup { .. } => {
                    let size = vec2(target_max_width + GROUP_DIALOG_MARGIN.sum().x, GROUP_DIALOG_HEIGHT);
                    let mut builder = egui::ViewportBuilder::default()
                        .with_title(message_viewport_title("Group name"))
                        .with_inner_size(size)
                        .with_minimize_button(false)
                        .with_maximize_button(false)
                        .with_resizable(false);
                    if let Some(icon) = self.artwork.app_window_icon() {
                        builder = builder.with_icon(icon);
                    }
                    if let Some(parent) = ctx.input(|input| input.viewport().outer_rect)
                        && ctx.input(|input| !input.raw.viewports.contains_key(&vp_id))
                    {
                        builder = builder.with_position(parent.center() - size * 0.5);
                    }
                    builder
                }
                _ => egui::ViewportBuilder::default()
                    .with_title(&label)
                    .with_inner_size(inner_size)
                    .with_min_inner_size(min_size)
                    .with_resizable(true),
            };
            if let Dialog::Edit(instance, _, _) = &dialog {
                if let Some(geometry) = self.preferences.console_window_geometry {
                    if geometry.size.iter().all(|dimension| dimension.is_finite() && *dimension > 0.0) {
                        builder = builder.with_inner_size(geometry.size);
                    }
                    if geometry.position.iter().all(|coordinate| coordinate.is_finite()) {
                        builder = builder.with_position(geometry.position);
                    }
                }
                if let Some(maximized) = self.preferences.console_window_maximized {
                    builder = builder.with_maximized(maximized);
                }
                if self.editor_page_state.window_icon.is_none() {
                    self.editor_page_state.window_icon = self.artwork
                        .instance_window_icon(&self.store.root, &instance.icon)
                        .map(Arc::new);
                }
                if let Some(icon) = &self.editor_page_state.window_icon {
                    builder = builder.with_icon(icon.clone());
                }
            }
            if matches!(dialog, Dialog::News { .. })
                && let Some(geometry) = self.preferences.news_window_geometry
            {
                if geometry.size.iter().all(|n| n.is_finite() && *n > 0.0) {
                    builder = builder.with_inner_size(geometry.size);
                }
                if geometry.position.iter().all(|n| n.is_finite()) {
                    builder = builder.with_position(geometry.position);
                }
            }
            if let Some(key) = persistent_window {
                builder = NativeWindowState::detached_viewport(
                    ctx, vp_id, builder, self.preferences.native_windows.get(key),
                );
            }

            ctx.show_viewport_immediate(vp_id, builder, |vp_ctx, class| {
                let persistent_window = persistent_window.filter(|_| class != egui::ViewportClass::Embedded);
                if let Some(key) = persistent_window {
                    self.capture_native_window(key, vp_ctx);
                }
                let gone = matches!(&dialog, Dialog::Edit(instance, _, _) if !instance.path.is_dir());
                let close_requested = vp_ctx.input(|i| i.viewport().close_requested());
                let data_packs_open = matches!(&dialog, Dialog::Edit(..))
                    && self.editor_page_state.worlds_page.data_packs_open();
                if gone {
                    keep_open = false;
                } else if close_requested {
                    keep_open = if data_packs_open || (!allow_error_host && native_editor.is_none())
                        || background_disabled
                        || self.has_unfinished_progress()
                    {
                        true
                    } else {
                        self.handle_detached_dialog_close(vp_ctx, &mut dialog)
                    };
                    if keep_open {
                        vp_ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    }
                }
                let panel_disabled = background_disabled
                    || self.error.is_some()
                    || self.msa_login.is_some()
                    || self.active_progress.is_some()
                    || self.modpack_install.is_some();
                if keep_open
                    && !close_requested
                    && !panel_disabled
                    && !data_packs_open
                    && !(matches!(&dialog, Dialog::Edit(_, EditPage::Screenshots, _))
                        && self.editor_page_state.screenshots_page.has_inline_rename())
                    && !vp_ctx.memory(|memory| memory.any_popup_open() || memory.top_modal_layer().is_some())
                    && vp_ctx.input_mut(|input| {
                        input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                    })
                    && !dialog.cancel_nested_icon_picker()
                {
                    match &mut dialog {
                        Dialog::UpdateAvailable(update) if update.selection_mode => {
                            self.no_release_selected();
                            keep_open = false;
                        }
                        Dialog::Export(form) if form.is_working() => {}
                        Dialog::Copy(form) if form.working => {}
                        Dialog::Edit(instance, _, notes) => {
                            if self.finish_edit_instance_close(instance, notes) {
                                keep_open = false;
                            }
                        }
                        Dialog::ProfileSetup(state) => {
                            if !state.submitting {
                                keep_open = false;
                            }
                        }
                        Dialog::Skins(state) => {
                            if state.busy_request.is_none() {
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
                    if matches!(dialog, Dialog::Edit(..)) {
                        self.save_console_window(vp_ctx);
                    } else if matches!(dialog, Dialog::News { .. }) {
                        self.save_news_window(vp_ctx);
                    } else if persistent_window.is_some() && self.settings_backup.is_none() {
                        self.save_preferences();
                    }
                    vp_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }

                let style = vp_ctx.style();
                let fill = if matches!(dialog, Dialog::Export(_)) {
                    pack_export::export_dialog_window_fill(vp_ctx)
                } else if matches!(dialog, Dialog::New(_) | Dialog::Settings(_) | Dialog::Edit(..)) {
                    style.visuals.panel_fill
                } else {
                    style.visuals.window_fill
                };
                let dialog_style = self.active_theme.widget(&["QWidget", "QDialog"], None,
                    super::theme::stylesheet::WidgetState::default().with(
                        super::theme::stylesheet::WidgetState::INACTIVE_WINDOW, !vp_ctx.input(|input| input.focused)));
                let fill = dialog_style.background.unwrap_or(fill);
                let body_h = (vp_ctx.screen_rect().height() - 70.0).max(0.0);

                let panel_margin = match &dialog {
                    Dialog::ChangeGroup { .. } => GROUP_DIALOG_MARGIN,
                    Dialog::Settings(_) | Dialog::Edit(..) => Margin::ZERO,
                    Dialog::News { .. } => Margin::same(NEWS_MARGIN),
                    Dialog::New(_) => Margin::same(11),
                    Dialog::Export(_) => Margin { left: 11, right: 11, top: 11, bottom: 10 },
                    _ => Margin { left: 16, right: 16, top: 12, bottom: 14 },
                };

                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::central_panel(&style)
                            .fill(fill)
                            .inner_margin(panel_margin),
                    )
                    .show(vp_ctx, |ui| {
                        if panel_disabled || child_picker {
                            ui.disable();
                        }
                        let is_multipane = matches!(
                            dialog,
                            Dialog::Edit(..)
                                | Dialog::News { .. }
                                | Dialog::Settings(..)
                                | Dialog::New(..)
                                | Dialog::Export(..)
                                | Dialog::Copy(..)
                                | Dialog::Shortcut(..)
                                | Dialog::GroupIcon(..)
                                | Dialog::InstanceIcon(..)
                                | Dialog::About(..)
                                | Dialog::ChangeGroup { .. }
                                | Dialog::Skins(..)
                                | Dialog::UpdateAvailable(..)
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
                        if !still_open || self.dialog.is_some() {
                            keep_open = false;
                            if native_editor.is_none() || self.dialog.is_none() {
                                vp_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                        }
                    });
                if !keep_open && matches!(dialog, Dialog::Edit(..)) {
                    self.save_console_window(vp_ctx);
                } else if !keep_open && matches!(dialog, Dialog::News { .. }) {
                    self.save_news_window(vp_ctx);
                } else if !keep_open && persistent_window.is_some() && self.settings_backup.is_none() {
                    self.save_preferences();
                }
                if keep_open && allow_error_host && self.error.is_some() {
                    error_shown = true;
                    self.show_error_dialog(vp_ctx);
                }
            });
        } else {
            let available = ctx.screen_rect().size();
            let width = (available.x - 56.0).clamp(100.0, target_max_width);
            let body_height = if matches!(dialog, Dialog::Edit(..)) {
                target_body_height.min((available.y - 60.0).max(364.0))
            } else if matches!(dialog, Dialog::Export(_) | Dialog::About(_) | Dialog::News { .. }) {
                target_body_height.min((available.y - 40.0).max(180.0))
            } else {
                target_body_height.min((available.y - 140.0).max(100.0))
            };

            let style = ctx.style();
            let modal_fill = if matches!(dialog, Dialog::Export(_)) {
                pack_export::export_dialog_window_fill(ctx)
            } else if matches!(dialog, Dialog::New(_) | Dialog::Settings(_) | Dialog::Edit(..)) {
                style.visuals.panel_fill
            } else {
                style.visuals.window_fill
            };
            let dialog_style = self.active_theme.widget(&["QWidget", "QDialog"], None,
                super::theme::stylesheet::WidgetState::default());
            let modal_fill = dialog_style.background.unwrap_or(modal_fill);
            let modal_stroke = dialog_style.stroke(style.visuals.window_stroke);
            let backdrop = if style.visuals.dark_mode {
                Color32::from_black_alpha(180)
            } else {
                Color32::from_black_alpha(110)
            };

            let modal_margin = match &dialog {
                Dialog::ChangeGroup { .. } => GROUP_DIALOG_MARGIN,
                Dialog::Settings(_) | Dialog::Edit(..) => Margin::ZERO,
                Dialog::News { .. } => Margin::same(NEWS_MARGIN),
                Dialog::New(_) => Margin::same(11),
                Dialog::Export(_) => Margin { left: 11, right: 11, top: 11, bottom: 10 },
                _ => Margin { left: 16, right: 16, top: 10, bottom: 14 },
            };
            let modal_frame = egui::Frame::new()
                .fill(modal_fill)
                .stroke(modal_stroke)
                .corner_radius(dialog_style.radius.unwrap_or(CornerRadius::same(8)))
                .inner_margin(modal_margin);
            let modal_area = egui::Modal::default_area(Id::new(id))
                .constrain(true)
                .interactable(!overlay_disabled && !child_picker);
            let modal = show_modal_with_enabled(
                ctx,
                Id::new(id),
                modal_area,
                Some(backdrop),
                Some(modal_frame),
                !overlay_disabled && !child_picker,
                |ui| {
                    ui.set_width(width);
                    ui.set_max_width(width);
                    if matches!(dialog, Dialog::About(_) | Dialog::News { .. }) {
                        ui.set_height(body_height);
                    }
                    if overlay_disabled || child_picker {
                        ui.disable();
                    }
                    if change_group || matches!(dialog, Dialog::RenameGroup { .. }) {
                        ui.heading(&label);
                    }
                    let is_multipane = matches!(
                        dialog,
                        Dialog::Edit(..)
                            | Dialog::LauncherLogs(..)
                            | Dialog::News { .. }
                            | Dialog::Settings(..)
                            | Dialog::New(..)
                            | Dialog::Export(..)
                            | Dialog::Copy(..)
                            | Dialog::Shortcut(..)
                            | Dialog::GroupIcon(..)
                            | Dialog::InstanceIcon(..)
                            | Dialog::About(..)
                            | Dialog::ChangeGroup { .. }
                            | Dialog::Skins(..)
                            | Dialog::UpdateAvailable(..)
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

            escape_requested =
                keep_open && !overlay_disabled && !child_picker && dialog_escape(ctx, &modal);
        }

        if keep_open && child_picker {
            match &mut dialog {
                Dialog::New(form) => {
                    if self.draft_icon_dialog(ctx, &mut form.icon_picker, &mut form.icon, detach_dialog, overlay_disabled) {
                        form.icon_customized = true;
                    }
                }
                Dialog::Copy(form) => { self.draft_icon_dialog(ctx, &mut form.icon_picker, &mut form.icon, detach_dialog, overlay_disabled); }
                Dialog::Shortcut(_, form) => { self.draft_icon_dialog(ctx, &mut form.icon_picker, &mut form.icon, detach_dialog, overlay_disabled); }
                _ => {}
            }
        }
        if keep_open && self.dialog.is_none() {
            self.dialog = Some(dialog);
            if escape_requested {
                self.request_close_dialog(ctx);
            }
        } else {
            match dialog {
                Dialog::Export(form) => {
                    if let Err(error) = form.save_choices(&self.store) {
                        self.show_error(error.context("Save export settings"));
                    }
                }
                Dialog::Edit(instance, page, notes) => {
                    if native_editor.is_some() && self.dialog.is_some() {
                        self.editor_restore = Some(Dialog::Edit(instance, page, notes));
                        self.edit_return = None;
                        return error_shown;
                    }
                    if self.edit_return.is_none()
                        && matches!(
                            self.dialog,
                            Some(Dialog::Settings(_) | Dialog::Demo(..) | Dialog::Message(_) | Dialog::ChooseLaunchAccount(..))
                        )
                    {
                        self.edit_return = Some((instance.id, page));
                    }
                    self.clear_editor_state();
                }
                Dialog::Demo(..) | Dialog::ChooseOfflineName(..) | Dialog::ProfileSetup(..) | Dialog::ChooseLaunchAccount(..) => {
                    if self.dialog.is_none() {
                        self.resume_edit_instance();
                    }
                }
                Dialog::Settings(_) => {
                    if !matches!(self.dialog, Some(Dialog::Skins(_))) {
                        self.clear_settings_ui_state();
                        if self.dialog.is_none() {
                            self.resume_after_settings(ctx);
                        }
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

    fn save_news_window(&mut self, ctx: &Context) {
        let geometry = ctx.input(|input| {
            let viewport = input.viewport();
            let inner = viewport.inner_rect?;
            let outer = viewport.outer_rect?;
            Some(ConsoleWindowGeometry {
                size: [inner.width(), inner.height()],
                position: [outer.min.x, outer.min.y],
            })
        });
        if let Some(geometry) = geometry
            && self.preferences.news_window_geometry != Some(geometry)
        {
            self.preferences.news_window_geometry = Some(geometry);
            self.save_preferences();
        }
    }

    fn save_console_window(&mut self, ctx: &Context) {
        let (geometry, maximized) = ctx.input(|input| {
            let viewport = input.viewport();
            let geometry = if viewport.maximized == Some(true) || viewport.minimized == Some(true) {
                None
            } else {
                viewport.inner_rect.zip(viewport.outer_rect).map(|(inner, outer)| {
                    super::preferences::ConsoleWindowGeometry {
                        size: [inner.width(), inner.height()],
                        position: [outer.min.x, outer.min.y],
                    }
                })
            };
            (geometry, viewport.maximized)
        });
        if geometry.is_none() && maximized.is_none() {
            return;
        }
        if let Some(geometry) = geometry {
            self.preferences.console_window_geometry = Some(geometry);
        }
        if let Some(maximized) = maximized {
            self.preferences.console_window_maximized = Some(maximized);
        }
        if let Some(backup) = &mut self.settings_backup {
            backup.console_window_geometry = self.preferences.console_window_geometry;
            backup.console_window_maximized = self.preferences.console_window_maximized;
        }
        self.save_preferences();
    }

    /// Resolves a detached viewport close request while keeping the dialog open for active overlays or dirty state.
    pub(super) fn export_dialog_title(format: pack_export::Format) -> String {
        super::message_box::message_viewport_title(match format {
            pack_export::Format::PrismZip => "Export Instance",
            pack_export::Format::Modrinth => "Export Modrinth Pack",
            pack_export::Format::CurseForge => "Export CurseForge Pack",
        })
    }

    pub(super) fn export_dialog_size(format: pack_export::Format) -> [f32; 2] {
        match format {
            pack_export::Format::PrismZip => [720.0, 625.0],
            pack_export::Format::Modrinth | pack_export::Format::CurseForge => [650.0, 532.0],
        }
    }

    pub(super) fn export_viewport_builder(form: &pack_export::PackExportForm) -> egui::ViewportBuilder {
        let format = form.format();
        egui::ViewportBuilder::default()
            .with_title(Self::export_dialog_title(format))
            .with_inner_size(Self::export_dialog_size(format))
            .with_min_inner_size([380.0, 260.0])
            .with_minimize_button(false)
            .with_maximize_button(false)
            .with_resizable(true)
    }

    pub(super) fn handle_detached_dialog_close(&mut self, _vp_ctx: &Context, dialog: &mut Dialog) -> bool {
        if self
            .active_progress
            .as_ref()
            .is_some_and(|p| !p.progress.is_finished())
        {
            return true;
        }
        if self.clear_error() || dialog.cancel_nested_icon_picker() {
            return true;
        }
        match dialog {
            Dialog::UpdateAvailable(update) if update.selection_mode => {
                self.no_release_selected();
                false
            }
            Dialog::Export(form) if form.is_working() => true,
            Dialog::Copy(form) if form.working => true,
            Dialog::Edit(instance, _, notes) => !self.finish_edit_instance_close(instance, notes),
            Dialog::ProfileSetup(state) if state.submitting => true,
            Dialog::Skins(state) if state.busy_request.is_some() => true,
            Dialog::Settings(_) => {
                if self.pending_settings_modal.take().is_some() {
                    return true;
                }
                !self.apply_settings_changes()
            }
            _ => false,
        }
    }

    fn message_dialog_parts(dialog: &Dialog) -> (MessageBoxSpec, MessageBoxState) {
        match dialog {
            Dialog::Message(queued) => (queued.spec.clone(), queued.state.clone()),
            Dialog::RenameGroupWarning { message, focus } => (
                MessageBoxSpec::warning("rename-group-warning", "Cannot rename group", message.as_str())
                    .with_buttons([MessageButton::ok()])
                    .with_default("ok"),
                MessageBoxState {
                    focus_applied: !*focus,
                    ..Default::default()
                },
            ),
            Dialog::DeleteGroup { group, focus } => (
                MessageBoxSpec::question(
                    "delete-group",
                    "Delete group",
                    format!("Are you sure you want to delete the group '{group}'?"),
                )
                .with_buttons([MessageButton::yes(), MessageButton::no()])
                .with_default("yes"),
                MessageBoxState {
                    focus_applied: !*focus,
                    ..Default::default()
                },
            ),
            _ => unreachable!("non-message dialog passed to message_dialog_parts"),
        }
    }

    fn show_message_dialog(
        &mut self,
        ctx: &Context,
        mut dialog: Dialog,
        allow_error_host: bool,
        background_disabled: bool,
    ) -> bool {
        let (spec, mut state) = Self::message_dialog_parts(&dialog);
        let mut result = MessageBoxResult::Pending;
        let mut error_shown = false;

        if self.prefer_detached_dialogs() {
            let vp_id = egui::ViewportId::from_hash_of(spec.id);
            let title = message_viewport_title(&spec.title);
            let size = detached_message_box_size(ctx, &spec, &state);
            let mut builder = egui::ViewportBuilder::default()
                .with_title(&title)
                .with_inner_size([size.x, size.y])
                .with_resizable(false);
            if let Some(icon) = self.artwork.app_window_icon() {
                builder = builder.with_icon(icon);
            }

            ctx.show_viewport_immediate(vp_id, builder, |vp_ctx, _class| {
                let close_requested = vp_ctx.input(|i| i.viewport().close_requested());
                if close_requested
                    && self.should_close_detached_dialog(
                        vp_ctx,
                        allow_error_host,
                        background_disabled,
                    )
                {
                    result = escape_result_for_spec(&spec);
                    vp_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }

                let style = vp_ctx.style();
                let fill = style.visuals.window_fill;
                let has_error = self.error.is_some();
                let panel_disabled = background_disabled
                    || has_error
                    || self.msa_login.is_some()
                    || self.active_progress.is_some()
                    || self.modpack_install.is_some();
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::central_panel(&style)
                            .fill(fill)
                            .inner_margin(Margin::symmetric(16, 14)),
                    )
                    .show(vp_ctx, |ui| {
                        if panel_disabled {
                            ui.disable();
                        }
                        result = show_message_box_contents(ui, &spec, &mut state);
                    });
                if result != MessageBoxResult::Pending {
                    vp_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else if allow_error_host && has_error {
                    error_shown = true;
                    self.show_error_dialog(vp_ctx);
                }
            });
        } else {
            let enabled = !background_disabled
                && self.error.is_none()
                && self.msa_login.is_none()
                && self.active_progress.is_none()
                && self.modpack_install.is_none();
            result = show_embedded_message_modal_with_enabled(
                ctx,
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut state,
                enabled,
            );
        }

        if result == MessageBoxResult::Pending {
            match &mut dialog {
                Dialog::Message(queued) => queued.state = state,
                Dialog::RenameGroupWarning { focus, .. } | Dialog::DeleteGroup { focus, .. } => {
                    *focus = !state.focus_applied;
                }
                _ => {}
            }
            if self.dialog.is_none() {
                self.dialog = Some(dialog);
            }
        } else {
            let continuation = match dialog {
                Dialog::Message(queued) => queued.continuation,
                Dialog::RenameGroupWarning { .. } => MessageContinuation::None,
                Dialog::DeleteGroup { group, .. } => MessageContinuation::DeleteGroup(group),
                _ => MessageContinuation::None,
            };
            self.handle_message_continuation(ctx, continuation, result, &state);
            if self.dialog.is_none() && self.error.is_none() {
                self.resume_edit_instance();
            }
        }

        error_shown
    }

    fn handle_message_continuation(
        &mut self,
        ctx: &Context,
        continuation: MessageContinuation,
        result: MessageBoxResult,
        state: &MessageBoxState,
    ) {
        match continuation {
            MessageContinuation::None => {}
            MessageContinuation::ReturnToAbout(tab) => self.dialog = Some(Dialog::About(tab)),
            MessageContinuation::OpenUpdateRelease(url) => {
                if result == MessageBoxResult::Triggered("open-releases") {
                    ctx.open_url(egui::OpenUrl::new_tab(url));
                }
            }
            MessageContinuation::ResumeAfterSettings => self.resume_after_settings(ctx),
            MessageContinuation::ProfilerLaunch { instance_id, prompt } => {
                let current = self.active_launch.as_ref().is_some_and(|launch| {
                    launch.instance_id == instance_id && launch.started_at.is_none()
                });
                let launch = current && result == MessageBoxResult::Triggered("launch")
                    && self.launcher_cancel.as_ref().is_some_and(|cancelled| !cancelled.load(Ordering::Acquire));
                if launch && state.checked
                    && let Some(instance) = self.instances.iter().find(|instance| instance.id == instance_id)
                    && let Err(error) = self.store.set_instance_profiler(instance, "")
                {
                    self.show_error(error.context("Disable the instance profiler"));
                }
                if current && !launch && let Some(cancelled) = &self.launcher_cancel {
                    cancelled.store(true, Ordering::Release);
                }
                prompt.resolve(launch);
            }
            MessageContinuation::DeleteInstance(instance) => match result {
                MessageBoxResult::Triggered("yes") => {
                    self.start_instance_deletion(ctx, instance, crate::instances::DeleteMode::Trash);
                }
                MessageBoxResult::Triggered("permanent") => {
                    let spec = MessageBoxSpec::warning(
                        "permanently-delete-instance",
                        "Permanently Delete Instance",
                        format!("Permanently delete \"{}\" and its registered shortcuts? This cannot be undone.", instance.name),
                    ).with_buttons([MessageButton::yes(), MessageButton::no()]).with_default("no");
                    self.open_message_box(spec, MessageContinuation::PermanentlyDeleteInstance(instance));
                }
                _ => {}
            },
            MessageContinuation::PermanentlyDeleteInstance(instance) => {
                if result == MessageBoxResult::Triggered("yes") {
                    self.start_instance_deletion(ctx, instance, crate::instances::DeleteMode::Permanent);
                }
            }
            MessageContinuation::DeleteGroup(group) => {
                if result == MessageBoxResult::Triggered("yes") {
                    match self.store.delete_group(&group) {
                        Ok(()) => self.reload(),
                        Err(error) => self.show_error(error),
                    }
                }
            }
            MessageContinuation::KillMinecraft(instance_id) => {
                if result == MessageBoxResult::Triggered("yes") {
                    self.confirm_kill_minecraft(instance_id.as_deref());
                }
            }
            MessageContinuation::OpenServicesSettings => {
                if matches!(
                    result,
                    MessageBoxResult::Triggered("ok" | "yes" | "services")
                ) {
                    self.settings_backup = Some(self.preferences.clone());
                    self.dialog = Some(Dialog::Settings(SettingPage::Services));
                }
            }
            MessageContinuation::LaunchMemory { worker_id, reply, progress } => {
                let allowed = result == MessageBoxResult::Triggered("yes")
                    && self.launch_is_preparing(&worker_id);
                if allowed {
                    self.active_progress = Some(*progress);
                } else {
                    progress.progress.abort();
                }
                let _ = reply.send(allowed);
                ctx.request_repaint();
            }
            MessageContinuation::ReauthMsaAndLaunch(launch) => {
                if result == MessageBoxResult::Triggered("yes") {
                    if let Some(client_id) = crate::build_config::msa_client_id(Some(
                        &self.preferences.msa_client_id_override,
                    )) {
                        self.pending_reauth_launch = Some(*launch);
                        self.start_msa_login(
                            ctx,
                            client_id,
                            msa_login_dialog::MsaLoginContext::ReauthAndLaunch,
                        );
                    } else {
                        self.open_message_box(
                            MessageBoxSpec::information(
                                "msa-reauth-missing-client-id",
                                "No Client ID configured",
                                "No Microsoft Authentication Client ID is configured. Click OK to open Settings -> Services -> Microsoft Authentication.",
                            )
                            .with_buttons([MessageButton::ok(), MessageButton::cancel()])
                            .with_default("ok"),
                            MessageContinuation::OpenServicesSettings,
                        );
                    }
                }
            }
            MessageContinuation::NoAccounts(request) => {
                if result == MessageBoxResult::Triggered("yes") {
                    self.pending_account_launch = Some(request);
                    self.settings_backup = Some(self.preferences.clone());
                    self.dialog = Some(Dialog::Settings(SettingPage::Accounts));
                } else {
                    self.continue_account_launch(ctx, *request);
                }
            }
            MessageContinuation::OfferDemoLaunch(instance, target) => {
                if result == MessageBoxResult::Triggered("yes") {
                    self.choose_demo_name(instance, target);
                }
            }
            MessageContinuation::RenameInstanceFolder { instance, target_id } => {
                if state.checked {
                    match result {
                        MessageBoxResult::Triggered("yes") => {
                            self.preferences.instance_renaming =
                                "Always rename the folder".into();
                            self.save_preferences();
                        }
                        MessageBoxResult::Triggered("no") => {
                            self.preferences.instance_renaming =
                                "Never rename the folder".into();
                            self.save_preferences();
                        }
                        MessageBoxResult::Closed
                        | MessageBoxResult::Pending
                        | MessageBoxResult::Triggered(_) => {}
                    }
                }
                if result == MessageBoxResult::Triggered("yes") {
                    self.perform_instance_folder_rename(&instance, &target_id);
                }
            }
            MessageContinuation::RenameLinkedInstanceFolder { instance, target_id } => {
                if result == MessageBoxResult::Triggered("yes") {
                    self.rename_instance_folder_confirmed(&instance, &target_id);
                }
            }
        }
    }

    pub(super) fn show_error_dialog(&mut self, ctx: &Context) {
        let Some(error) = &self.error else {
            return;
        };
        let title = self.error_title.as_deref().unwrap_or("Error");
        let spec = MessageBoxSpec::new("launch-error", title, self.error_icon, error)
            .with_buttons([MessageButton::ok()])
            .with_default("ok");
        let result = show_embedded_message_modal(
            ctx,
            &mut self.artwork,
            &self.store.root,
            &spec,
            &mut self.error_state,
        );
        if result != MessageBoxResult::Pending {
            self.clear_error();
        }
    }

    fn change_group_input(
        &self, ui: &mut Ui, name: &mut String, groups: &[String], focus: &mut bool,
    ) -> Option<bool> {
        let edit_id = ui.make_persistent_id("group-name");
        let popup_id = ui.make_persistent_id("group-options");
        let font = FontId::proportional(12.5);
        let theme = &self.active_theme;
        let windows11 = theme.uses_windows11_controls();
        let accent = if windows11 && ui.visuals().dark_mode {
            Color32::from_rgb(48, 170, 255)
        } else {
            theme.active.highlight
        };
        ui.spacing_mut().item_spacing.y = 6.0;
        let prompt = ui.label(RichText::new(tr(GROUP_PROMPT)).font(font.clone()));
        if *focus && ui.is_enabled() && !ui.is_sizing_pass() {
            ui.memory_mut(|memory| memory.request_focus(edit_id));
            let mut state = egui::TextEdit::load_state(ui.ctx(), edit_id).unwrap_or_default();
            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::default(), egui::text::CCursor::new(name.chars().count()),
            )));
            state.store(ui.ctx(), edit_id);
            *focus = false;
        }

        let was_open = ui.memory(|memory| memory.is_popup_open(popup_id));
        let editing = ui.memory(|memory| memory.has_focus(edit_id));
        let keys = |ui: &Ui, modifiers, key| ui.input_mut(|input| input.consume_key(modifiers, key));
        let open_shortcut = ui.is_enabled() && editing && keys(ui, egui::Modifiers::ALT, egui::Key::ArrowDown);
        let accept_option = ui.is_enabled() && was_open && keys(ui, egui::Modifiers::NONE, egui::Key::Enter);
        let dismiss_options = ui.is_enabled() && was_open && keys(ui, egui::Modifiers::NONE, egui::Key::Escape);
        let mut selected = ui.data(|data| data.get_temp::<usize>(popup_id)).unwrap_or_default();
        let mut navigate = false;
        if ui.is_enabled() && (editing || was_open) && !open_shortcut {
            let previous = groups.iter().position(|group| group == name);
            let current = if was_open { Some(selected) } else { previous };
            if keys(ui, egui::Modifiers::NONE, egui::Key::ArrowDown) {
                selected = current.map_or(0, |index| (index + 1).min(groups.len() - 1));
                navigate = true;
            } else if keys(ui, egui::Modifiers::NONE, egui::Key::ArrowUp) {
                selected = current.map_or(groups.len() - 1, |index| index.saturating_sub(1));
                navigate = true;
            }
            if (navigate && !was_open) || accept_option {
                name.clone_from(&groups[selected]);
                *focus = true;
            }
        }

        let width = ui.available_width();
        let arrow_width = 25.0;
        let background = ui.painter().add(egui::Shape::Noop);
        let (edit, arrow) = ui.allocate_ui_with_layout(
            vec2(width, GROUP_CONTROL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let edit = ui.add(egui::TextEdit::singleline(name).id(edit_id)
                    .font(font.clone()).frame(false).margin(Margin::symmetric(7, 0))
                    .desired_width((width - arrow_width - 14.0).max(0.0)))
                    .labelled_by(prompt.id);
                let (rect, arrow) = ui.allocate_exact_size(vec2(arrow_width, GROUP_CONTROL_HEIGHT), Sense::click());
                super::browser_ui::combo_chevron_icon(ui, rect, ui.style().interact(&arrow), was_open, egui::AboveOrBelow::Below);
                arrow.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, arrow.enabled(), tr("Choose an existing group")));
                (edit, arrow)
            },
        ).inner;
        let field = egui::Rect::from_min_size(pos2(arrow.rect.right() - width, arrow.rect.top()), vec2(width, GROUP_CONTROL_HEIGHT));
        let focused = edit.has_focus() || arrow.has_focus();
        let border = if !windows11 && focused { accent } else { theme.border_color() };
        let corner = CornerRadius::same(4);
        ui.painter().set(background, egui::epaint::RectShape::new(
            field, corner, if windows11 { theme.active.alternate_base } else { theme.active.base },
            Stroke::new(1.0_f32, border), egui::StrokeKind::Inside,
        ));
        if windows11 && focused {
            ui.painter().hline((field.left() + 2.0)..=(field.right() - 2.0), field.bottom() - 0.75, Stroke::new(1.5_f32, accent));
        }

        let toggle = arrow.clicked() || open_shortcut;
        if dismiss_options || accept_option || (toggle && was_open) {
            ui.memory_mut(|memory| memory.close_popup());
            edit.request_focus();
        } else if toggle {
            selected = groups.iter().position(|group| group == name).unwrap_or_default();
            ui.memory_mut(|memory| memory.open_popup(popup_id));
            edit.request_focus();
        }
        let mut anchor = arrow.union(edit);
        anchor.rect = field;
        let max_popup_height = (ui.ctx().screen_rect().height() - 16.0).clamp(24.0, 220.0);
        let mut choice = None;
        egui::popup_below_widget(ui, popup_id, &anchor, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            ui.spacing_mut().interact_size.y = 18.0;
            ui.spacing_mut().item_spacing.y = 1.0;
            egui::ScrollArea::vertical().max_height(max_popup_height).show(ui, |ui| {
                for (index, group) in groups.iter().enumerate() {
                    let option = ui.selectable_label(index == selected, RichText::new(group).font(font.clone()));
                    if group.is_empty() {
                        ui.ctx().accesskit_node_builder(option.id, |node| node.set_label(tr("No group")));
                    }
                    if index == selected && (toggle || navigate) {
                        option.scroll_to_me(None);
                    }
                    if option.clicked() {
                        choice = Some(group);
                    }
                }
            });
        });
        if let Some(group) = choice {
            name.clone_from(group);
            *focus = true;
            ui.memory_mut(|memory| memory.close_popup());
            ui.ctx().request_repaint();
        }
        ui.data_mut(|data| data.insert_temp(popup_id, selected));

        let (_, button_width) = change_group_dialog_widths(ui.ctx());
        let button_width = button_width.min(((width - GROUP_BUTTON_GAP) * 0.5).max(0.0));
        ui.add_space(2.0);
        let result = ui.allocate_ui_with_layout(
            vec2(width, GROUP_CONTROL_HEIGHT), Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = GROUP_BUTTON_GAP;
                let buttons = [("OK", DialogButtonGroup::Accept), ("Cancel", DialogButtonGroup::Reject)];
                let mut result = None;
                for &(label, role) in platform_button_order(&buttons, |(_, role)| *role) {
                    let accept = role == DialogButtonGroup::Accept;
                    let mut button = egui::Button::new(RichText::new(tr(label)).font(font.clone()));
                    if windows11 && accept {
                        button = button.stroke(Stroke::new(1.0_f32, accent));
                    }
                    if ui.add_sized([button_width, GROUP_CONTROL_HEIGHT], button).clicked() {
                        result = Some(accept);
                    }
                }
                result
            },
        ).inner;
        let result = result.or_else(|| (ui.is_enabled() && !was_open && !toggle
            && keys(ui, egui::Modifiers::NONE, egui::Key::Enter)).then_some(true));
        if result.is_some() && ui.memory(|memory| memory.is_popup_open(popup_id)) {
            ui.memory_mut(|memory| memory.close_popup());
        }
        result
    }

    pub(super) fn apply_text(&mut self, action: Action, instance: &Instance, value: &str) -> bool {
        if matches!(action, Action::Rename) {
            return self.apply_instance_rename(instance, value);
        }
        let result = match action {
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

    fn apply_instance_rename(&mut self, instance: &Instance, value: &str) -> bool {
        let trimmed = value.trim();
        let old_name = instance.name.clone();
        if let Err(error) = self.store.rename(instance, trimmed) {
            self.show_error(error);
            return false;
        }
        if old_name == trimmed || self.preferences.instance_renaming == "Never rename the folder" {
            self.reload();
            self.select(instance.id.clone());
            return true;
        }
        let target_id = crate::instances::sanitize_folder_id(trimmed);
        if target_id == instance.id {
            self.reload();
            self.select(instance.id.clone());
            return true;
        }
        if let Some(target_path) = self.store.conflicting_instance_folder(&target_id) {
            self.reload();
            self.select(instance.id.clone());
            let spec = MessageBoxSpec::warning(
                "cannot-rename-instance",
                "Cannot rename instance",
                format!(
                    "New instance root ({}) already exists.\nOnly the metadata will be renamed.",
                    target_path.display()
                ),
            )
            .with_buttons([MessageButton::ok()])
            .with_default("ok");
            self.open_message_box(spec, MessageContinuation::None);
            return true;
        }
        if self.is_instance_running(instance) {
            self.reload();
            self.select(instance.id.clone());
            let spec = MessageBoxSpec::warning(
                "cannot-rename-instance-folder",
                "Cannot rename instance folder",
                "The instance folder cannot be renamed while the instance is running.\n\nOnly the instance name will be changed. The folder will keep its current name.",
            )
            .with_buttons([MessageButton::ok()])
            .with_default("ok");
            self.open_message_box(spec, MessageContinuation::None);
            return true;
        }
        if self.preferences.instance_renaming == "Always rename the folder" {
            self.perform_instance_folder_rename(instance, &target_id);
            return true;
        }
        self.reload();
        self.select(instance.id.clone());
        let renamed_instance = self
            .instances
            .iter()
            .find(|item| item.id == instance.id)
            .cloned()
            .unwrap_or_else(|| Instance {
                name: trimmed.to_owned(),
                ..instance.clone()
            });
        let spec = MessageBoxSpec::question(
            "rename-instance-folder",
            "Rename instance folder",
            format!(
                "Would you also like to rename the instance folder?\n\nOld name: {old_name}\nNew name: {trimmed}"
            ),
        )
        .with_buttons([MessageButton::yes(), MessageButton::no()])
        .with_default("yes")
        .with_checkbox("Remember my choice")
        .with_escape_closes(true);
        self.open_message_box(
            spec,
            MessageContinuation::RenameInstanceFolder {
                instance: renamed_instance,
                target_id,
            },
        );
        true
    }

    pub(super) fn copy_dialog(&mut self, ui: &mut Ui, form: &mut CopyForm, body_height: f32) -> bool {
        if form.working {
            ui.disable();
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
                button.on_hover_text(tr("Choose icon"));
            });

            let name = ui.add(egui::TextEdit::singleline(&mut form.name)
                .desired_width(ui.available_width()).hint_text(tr("Name")));
            if form.focus_name && !ui.is_sizing_pass() {
                name.request_focus();
                form.focus_name = false;
            }
            ui.separator();
            let group_enter = ui.horizontal(|ui| {
                ui.label(tr("Group"));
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
                                    checkbox.on_hover_text(tr("Copy the in-game options like FOV, max framerate, etc."));
                                }
                                "Copy mods" => {
                                    checkbox.on_hover_text(tr("Disabling this keeps the mod loader but omits mods and their configs."));
                                }
                                _ => {}
                            }
                            if index % 2 == 1 { ui.end_row(); }
                        }

                        let mut selected_all = options.iter().all(|(value, _)| **value);
                        ui.label("");
                        if ui.checkbox(&mut selected_all, tr("Select all")).changed() {
                            for (value, _) in options { *value = selected_all; }
                        }
                    });
            });
            form.advanced_options(ui);
            group_enter || pressed_enter(ui, &name)
        });

        let name = form.name.trim();
        let ready = !name.is_empty();
        let (ok, cancel, help) = dialog_buttons(ui, |ui| {
            if cfg!(target_os = "macos") {
                let ok = ui.add_enabled(ready, egui::Button::new(tr("OK"))).clicked();
                (ok, ui.button(tr("Cancel")).clicked(), ui.button(tr("Help")).clicked())
            } else {
                let button = |label: &str| egui::Button::new(tr(label).into_owned()).min_size(vec2(78.0, 23.0));
                let help = ui.add(button("Help")).clicked();
                let cancel = ui.add(button("Cancel")).clicked();
                (ui.add_enabled(ready, button("OK")).clicked(), cancel, help)
            }
        });
        if form.working {
            return true;
        }
        if help {
            ui.ctx().open_url(egui::OpenUrl::new_tab("https://prismlauncher.org/wiki/help-pages/instance-copy"));
        }
        if cancel { return false; }
        if !ready || !(ok || enter) || ui.is_sizing_pass() { return true; }

        let name = name.to_owned();
        let instance = form.instance.clone();
        let group = form.group.trim().to_owned();
        let icon = if form.icon.is_empty() {
            "default".to_owned()
        } else {
            form.icon.clone()
        };
        let keep_playtime = form.keep_playtime;
        let copy_game_options = form.copy_game_options;
        let copy_saves = form.copy_saves;
        let copy_resource_packs = form.copy_respacks;
        let copy_shader_packs = form.copy_shaderpacks;
        let copy_servers = form.copy_servers;
        let copy_mods = form.copy_mods;
        let copy_screenshots = form.copy_screenshots;
        let mode = form.mode;

        form.working = true;
        let progress = self.begin_active_progress(
            ui.ctx(),
            "Please wait...",
            format!("Copying instance {}", form.instance.name),
        );
        progress.set_abortable(true, true);
        let cancel_flag = progress.cancelled_arc();
        let worker_progress = Arc::clone(&progress);
        let (tx, worker_ctx, store) = (
            self.tx.clone(),
            ui.ctx().clone(),
            self.store.clone(),
        );
        if let Err(error) = thread::Builder::new()
            .name("instance-copy".into())
            .spawn(move || {
                let result = run_guarded(|| {
                    store.copy_with_options_with_progress(
                        &instance,
                        &name,
                        crate::instances::InstanceCopyOptions {
                            mode,
                            group: &group,
                            icon: &icon,
                            keep_playtime,
                            copy_game_options,
                            copy_saves,
                            copy_resource_packs,
                            copy_shader_packs,
                            copy_servers,
                            copy_mods,
                            copy_screenshots,
                        },
                        Some(&worker_progress),
                        &cancel_flag,
                    )
                });
                let _ = tx.send(Event::InstanceCopied(result));
                worker_ctx.request_repaint();
            })
        {
            form.working = false;
            self.clear_active_progress();
            self.show_error(error.into());
        }
        true
    }

    pub(super) fn finish_instance_copy(&mut self, result: Result<Instance>) {
        {
            let Some(Dialog::Copy(form)) = &mut self.dialog else {
                return;
            };
            if !form.working {
                return;
            }
            form.working = false;
        }
        let aborted = self
            .active_progress
            .as_ref()
            .is_some_and(|state| state.progress.is_cancelled());
        self.clear_active_progress();
        match result {
            Ok(instance) => {
                self.reload();
                self.select(instance.id);
                self.flash = format!("Copied to {}.", instance.name);
                self.dialog = None;
            }
            Err(_) if aborted => {
                self.flash = "Instance copy cancelled.".into();
            }
            Err(error) => {
                log::warn!("Instance folder copy failed: {error:#}");
                self.show_error(error.context("Instance folder copy failed."));
            }
        }
    }

    pub(super) fn shortcut_dialog(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        form: &mut ShortcutDraft,
        _height: f32,
    ) -> bool {
        let (supported, checking) = if form.has_worlds() {
            self.world_join_capability(ui, &instance)
        } else {
            (false, false)
        };

        let skins_dir = self.configured_folder(&self.preferences.skins_folder, "skins");
        let faces: Vec<_> = self.accounts.iter().map(|account| {
            self.artwork.account_face(ui.ctx(), &skins_dir, account)
                .or_else(|| self.artwork.glyphs.get("steve").map(|icon| icon.id()))
        }).collect();
        match form.show(ui, &instance.name, &self.accounts, &faces, supported, checking, |ui, key| {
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
        self.create_instance_shortcut_at(&path, instance, &request)?;
        Ok(true)
    }

    pub(super) fn create_instance_shortcut_at(
        &mut self,
        path: &Path,
        instance: &Instance,
        request: &ShortcutRequest,
    ) -> Result<()> {
        let icons = self.configured_folder(&self.preferences.icons_folder, "icons");
        let icon = shortcut_dialog::save_icon(&self.store.root, &icons, &request.icon)?;
        let id = self.store.shortcut_target(instance)?.simple().to_string();
        shortcut::create_with_options(
            path,
            &self.store.root,
            &id,
            shortcut::ShortcutOptions {
                name: &request.name,
                target: request.target.as_ref(),
                profile: request.profile.as_deref(),
                icon: icon.as_deref(),
            },
        )?;
        self.flash = format!("Created shortcut for {}.", instance.name);
        let spec = match self.store.register_shortcut(instance, path) {
            Ok(()) => MessageBoxSpec::information(
                "shortcut-created",
                "Create Shortcut",
                request.success_message(),
            ),
            Err(error) => MessageBoxSpec::warning(
                "shortcut-registration",
                "Shortcut created",
                format!("The shortcut was saved, but could not be registered for instance deletion.\n{error:#}"),
            ),
        }
        .with_buttons([MessageButton::ok()])
        .with_default("ok");
        self.open_message_box(spec, MessageContinuation::None);
        Ok(())
    }

    fn start_instance_deletion(&mut self, ctx: &Context, instance: Instance, mode: crate::instances::DeleteMode) {
        if self.is_instance_running(&instance) || self.instance_downloads.contains(&instance.id) {
            self.request_delete_instance(instance);
            return;
        }
        if !self.close_native_editor(ctx, &instance.id) {
            return;
        }
        self.run_instance_trash_task(ctx, "Deleting instance…", false, move |store| {
            let warnings = store.delete_instance(&instance, mode)?;
            Ok(InstanceTrashOutcome::Deleted { id: instance.id, warnings })
        });
    }

    pub(super) fn run_instance_trash_task(
        &mut self,
        ctx: &Context,
        status: &str,
        restoring: bool,
        work: impl FnOnce(Store) -> Result<InstanceTrashOutcome> + Send + 'static,
    ) {
        self.begin_active_progress(ctx, "Please wait…", status);
        let store = self.store.clone();
        let sender = self.tx.clone();
        let worker_ctx = ctx.clone();
        if let Err(error) = std::thread::Builder::new().name("instance-trash".into()).spawn(move || {
            let result = run_guarded(|| work(store));
            let _ = sender.send(Event::InstanceTrashFinished { restoring, result });
            worker_ctx.request_repaint();
        }) {
            self.clear_active_progress();
            self.show_error(error.into());
        }
    }

    pub(super) fn receive_instance_trash(&mut self, restoring: bool, result: Result<InstanceTrashOutcome>) {
        self.clear_active_progress();
        self.reload();
        let warning = match result {
            Ok(InstanceTrashOutcome::Deleted { id, warnings }) => {
                if self.preferences.applied_instance_commands.remove(&id).is_some() {
                    self.save_preferences();
                }
                (!warnings.is_empty()).then(|| MessageBoxSpec::warning(
                    "instance-deletion-warnings", "Instance Deletion", warnings.join("\n"),
                ))
            }
            Ok(InstanceTrashOutcome::Restored(restored)) => {
                let instance = restored.instance;
                self.select(instance.id);
                self.flash = format!("Restored {}.", instance.name);
                (!restored.shortcut_errors.is_empty()).then(|| MessageBoxSpec::warning(
                    "restore-shortcuts-failed", "Some shortcuts could not be restored", restored.shortcut_errors.join("\n"),
                ))
            }
            Err(error) if restoring && error.to_string() != crate::instances::EMPTY_HISTORY => {
                Some(MessageBoxSpec::warning(
                    "restore-failed",
                    "Failed to undo trashing instance",
                    "Some instances and shortcuts could not be restored.\nPlease check your trashbin to manually restore them.",
                ).with_details(format!("{error:#}")))
            }
            Err(error) => {
                self.show_error(error);
                None
            }
        };
        if let Some(spec) = warning {
            self.open_message_box(spec.with_buttons([MessageButton::ok()]).with_default("ok"), MessageContinuation::None);
        }
    }

    pub(super) fn choose_group_icon(&mut self, group: &str) {
        let icon = self.group_icons.get(group).cloned().unwrap_or_default();
        if let Some(picker) = self.open_icon_picker(&icon) {
            self.dialog = Some(Dialog::GroupIcon(group.to_owned(), picker));
        }
    }

    pub(super) fn receive_launch_memory_warning(
        &mut self,
        worker_id: String,
        pressure: MemoryPressureKind,
        reply: mpsc::Sender<bool>,
    ) {
        if !self.launch_is_preparing(&worker_id) {
            let _ = reply.send(false);
            return;
        }
        let Some(progress) = self.active_progress.take() else {
            let _ = reply.send(false);
            return;
        };
        if let Some(Dialog::Edit(instance, page, _)) = &self.dialog {
            self.edit_return = Some((instance.id.clone(), *page));
        }
        let (id, title, body) = pressure.prompt();
        let spec = MessageBoxSpec::warning(id, title, body)
            .with_buttons([MessageButton::yes(), MessageButton::no()])
            .with_default("no");
        self.open_message_box(
            spec,
            MessageContinuation::LaunchMemory { worker_id, reply, progress: Box::new(progress) },
        );
    }

    pub(super) fn receive_profiler_prompt(&mut self, instance_id: String, prompt: crate::minecraft::profiler::ProfilerPrompt) {
        let current = self.active_launch.as_ref().is_some_and(|launch| {
            launch.instance_id == instance_id && launch.started_at.is_none()
        }) && self.launcher_cancel.as_ref().is_some_and(|cancelled| !cancelled.load(Ordering::Acquire));
        if !current {
            prompt.resolve(false);
            return;
        }
        if self.active_launch_progress_instance.as_deref() == Some(&instance_id) {
            self.clear_active_progress();
        }
        if let Some(Dialog::Edit(instance, page, _)) = &self.dialog {
            self.edit_return = Some((instance.id.clone(), *page));
        }
        let spec = MessageBoxSpec::information(
            "profiler-launch",
            "Waiting for Profiler",
            format!("The game is paused while you configure the profiler. Select Launch to start Minecraft.\n\n{}", prompt.message),
        ).with_checkbox("Disable profiler on next launch")
            .with_buttons([
                MessageButton::custom("launch", "Launch", MessageButtonRole::Accept),
                MessageButton::cancel(),
            ])
            .with_default("launch");
        self.open_message_box(spec, MessageContinuation::ProfilerLaunch { instance_id, prompt });
    }

    fn draft_icon_dialog(
        &mut self,
        ctx: &Context,
        picker: &mut Option<IconPickerDraft>,
        icon: &mut String,
        detached: bool,
        disabled: bool,
    ) -> bool {
        let Some(draft) = picker.as_mut() else { return false };
        let mut result = None;
        if detached && !ctx.embed_viewports() {
            let id = egui::ViewportId::from_hash_of("draft-icon-picker");
            let builder = egui::ViewportBuilder::default()
                .with_title(message_viewport_title("Pick icon"))
                .with_inner_size([668.0, 501.0])
                .with_min_inner_size([420.0, 260.0]);
            ctx.show_viewport_immediate(id, builder, |child, _| {
                let close = child.input(|i| i.viewport().close_requested());
                if disabled && close {
                    child.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
                if !disabled && (close || (!child.memory(|m| m.any_popup_open())
                    && child.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))))
                {
                    result = Some(false);
                    return;
                }
                egui::CentralPanel::default().show(child, |ui| {
                    if disabled { ui.disable(); }
                    result = self.show_icon_picker(ui, draft, ui.available_height());
                });
            });
        } else {
            let id = Id::new("draft-icon-picker");
            let modal = show_modal_with_enabled(ctx, id, egui::Modal::default_area(id),
                None, None, !disabled, |ui| {
                    let size = ctx.screen_rect().size();
                    ui.set_width((size.x - 44.0).clamp(200.0, 636.0));
                    ui.heading(tr("Pick icon"));
                    self.show_icon_picker(ui, draft, (size.y - 80.0).clamp(125.0, 475.0))
                });
            if !disabled {
                ctx.move_to_top(modal.response.layer_id);
            }
            result = if !disabled && dialog_escape(ctx, &modal) { Some(false) } else { modal.inner };
        }
        if !disabled && let Some(accept) = result {
            if accept {
                *icon = draft.picker.selected().to_owned();
            }
            *picker = None;
            ctx.request_repaint();
            return accept;
        }
        false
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
                            draft.picker.selection_removed();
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

#[test]
fn linked_copy_submits_in_the_selected_store_and_keeps_saves_independent() -> anyhow::Result<()> {
    use crate::instances::InstanceCopyMode;
    use super::shell_tests::find_label_recursive;
    let dir = tempfile::tempdir()?;
    let base = dir.path().join("custom-instances");
    let store = Store::with_instance_dirs(dir.path().join("launcher"), base.clone(), &[])?;
    let source = store.create("Source", "", "1.21.1", "default")?;
    for sub in ["mods/sub", "saves/Sample"] {
        std::fs::create_dir_all(source.game_dir().join(sub))?;
    }
    let save = "saves/Sample/level.dat";
    let jar = "mods/sub/probe.jar";
    std::fs::write(source.game_dir().join(save), "world")?;
    std::fs::write(source.game_dir().join(jar), "probe")?;
    let ctx = egui::Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    for (name, mode) in [
        ("Hard", InstanceCopyMode::HardLinks { separate_saves: true }),
        ("Symbolic", InstanceCopyMode::SymbolicLinks { recursive: true, separate_saves: true }),
    ] {
        let mut form = CopyForm::new(source.clone());
        let symbolic = matches!(mode, InstanceCopyMode::SymbolicLinks { .. });
        if symbolic && (!form.capabilities.symbolic || form.capabilities.symbolic_permission_required) {
            eprintln!("Skipping native symlink creation without normal user privileges");
            continue;
        }
        if !symbolic && !form.capabilities.hard {
            continue;
        }
        form.name = name.into();
        form.mode = mode;
        launcher.dialog = Some(Dialog::Copy(form));
        let frame = |launcher: &mut Launcher, events| ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(575.0, 648.0))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let Some(Dialog::Copy(mut form)) = launcher.dialog.take() else { panic!("copy closed") };
                let h = ui.available_height();
                assert!(launcher.copy_dialog(ui, &mut form, h));
                launcher.dialog = Some(Dialog::Copy(form));
            });
        });
        frame(&mut launcher, vec![]);
        let output = frame(&mut launcher, vec![]);
        for label in ["Use hard links", "Use symbolic links", "Link files recursively", "Don't link saves"] {
            assert!(output.shapes.iter().any(|item| matches!(&item.shape,
                egui::Shape::Text(t) if t.galley.job.text == label && item.clip_rect.contains_rect(t.visual_bounding_rect())
            )), "Missing or clipped {label}");
        }
        let pos = find_label_recursive(&output, "OK")?;
        for pressed in [true, false] {
            frame(&mut launcher, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert!(launcher.active_progress.is_some());
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while launcher.active_progress.is_some() && Instant::now() < deadline {
            launcher.events(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(launcher.error.is_none() && launcher.dialog.is_none(), "{:?}", launcher.error);
        let copied = launcher.selected_instance().unwrap();
        assert_eq!(copied.name, name);
        assert_eq!(copied.path.parent(), Some(base.canonicalize()?.as_path()));
        let game = copied.game_dir();
        assert_eq!(game.join(jar).is_symlink(), symbolic);
        std::fs::write(game.join(jar), name)?;
        assert_eq!(std::fs::read_to_string(source.game_dir().join(jar))?, name);
        std::fs::write(game.join(save), name)?;
        assert_eq!(std::fs::read_to_string(source.game_dir().join(save))?, "world");
    }
    let mut form = CopyForm::new(source);
    form.working = true;
    launcher.dialog = Some(Dialog::Copy(form));
    launcher.finish_instance_copy(Err(anyhow::anyhow!("Function not implemented")));
    assert!(launcher.error.as_deref().unwrap().starts_with("Instance folder copy failed."));
    assert!(matches!(launcher.dialog, Some(Dialog::Copy(ref form)) if !form.working));
    Ok(())
}

#[test]
fn copy_method_checkboxes_match_link_and_clone_defaults() -> anyhow::Result<()> {
    use crate::instances::{CopyCapabilities, InstanceCopyMode::*};
    let dir = tempfile::tempdir()?;
    let store = crate::instances::Store::new(dir.path().to_owned())?;
    let mut form = CopyForm::new(store.create("Copy", "", "1.21.1", "default")?);
    form.capabilities = CopyCapabilities { symbolic: true, hard: true, ..Default::default() };
    let ctx = Context::default();
    let frame = |form: &mut CopyForm, events| {
        ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(480.0);
                form.advanced_options(ui);
            });
        })
    };
    let click = |form: &mut CopyForm, label| -> anyhow::Result<()> {
        let output = frame(form, vec![]);
        let pos = super::shell_tests::find_label_recursive(&output, label)?;
        for pressed in [true, false] {
            frame(form, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default()
            }]);
        }
        Ok(())
    };
    click(&mut form, "Clone instead of copying")?;
    assert_eq!(form.mode, Copy);
    click(&mut form, "Use hard links")?;
    assert_eq!(form.mode, HardLinks { separate_saves: false });
    click(&mut form, "Use symbolic links")?;
    assert_eq!(form.mode, HardLinks { separate_saves: false });
    click(&mut form, "Don't link saves")?;
    assert_eq!(form.mode, HardLinks { separate_saves: true });
    click(&mut form, "Use hard links")?;
    assert_eq!(form.mode, Copy);
    click(&mut form, "Use symbolic links")?;
    assert_eq!(form.mode, SymbolicLinks { recursive: false, separate_saves: false });
    click(&mut form, "Link files recursively")?;
    click(&mut form, "Don't link saves")?;
    assert_eq!(form.mode, SymbolicLinks { recursive: true, separate_saves: true });
    click(&mut form, "Use symbolic links")?;
    form.capabilities.clone = true;
    click(&mut form, "Clone instead of copying")?;
    click(&mut form, "Use hard links")?;
    assert_eq!(form.mode, Clone);
    Ok(())
}
