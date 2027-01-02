use crate::ui::localization::tr;
use crate::java_detector::{
    JavaProbeFailure, JavaProbeResult, JavaRuntime, probe_java_runtime_with_cancellation,
};

use super::*;

pub(super) const WIZARD_TITLE: &str = "Prism Launcher Quick Setup";
pub(super) const WIZARD_SIZE: [f32; 2] = [620.0, 660.0];
pub(super) const WIZARD_MIN_SIZE: [f32; 2] = [300.0, 400.0];
const MIGRATION_SIZE: [f32; 2] = [500.0, 188.0];
const MIGRATION_MIN_SIZE: [f32; 2] = [320.0, 172.0];

const JAVA_HELP: &str = "https://prismlauncher.org/wiki/help-pages/java-wizard";
const JAVA_MEMORY_DELAY: Duration = Duration::from_millis(500);
const JAVA_MEMORY_RANGE: std::ops::RangeInclusive<u32> = 8..=1_048_576;
const MISSING_JAVA_MESSAGE: &str = "You either didn't select a Java version or selected one that does not work.\n\
Prism Launcher will not be able to start Minecraft.\n\
Do you wish to proceed without a functional version of Java?\n\n\
You can change the Java version in the settings later.\n";
const JAVA_32_BIT_MESSAGE: &str = "You selected a 32-bit installation of Java, but allocated more than 2048MiB as maximum memory.\n\
Prism Launcher will not be able to start Minecraft.\n\
Do you wish to proceed?\n\n\
You can change the Java version in the settings later.\n";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WizardPage {
    Language,
    Java,
    AutoJava,
    Paste,
    Appearance,
    Account,
}

impl WizardPage {
    fn title(self) -> &'static str {
        match self {
            Self::Language => "Language",
            Self::Java => "Java",
            Self::AutoJava => "Automatic Java downloads",
            Self::Paste => "Paste Service",
            Self::Appearance => "Appearance",
            Self::Account => "Account",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::Language => "Select the language to use in Prism Launcher",
            Self::Java => {
                "Please select how much memory to allocate to instances and if Prism Launcher should manage Java automatically or manually."
            }
            Self::AutoJava => "Prism Launcher can download the Java version each Minecraft instance needs.",
            Self::Paste => "The default paste service is now mclo.gs. Choose which service to use for uploads.",
            Self::Appearance => "Select theme and icons to use",
            Self::Account => "You can play offline without an account. Add one here or later in Settings.",
        }
    }

    fn wants_refresh_button(self) -> bool {
        matches!(self, Self::Language | Self::Java)
    }

}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum WizardOutcome {
    Active,
    Completed,
    Dismissed,
}

#[derive(Default)]
enum WizardJavaStatus {
    #[default]
    NotSet,
    Pending,
    Good(JavaProbeResult),
    Failed(JavaProbeFailure),
}

impl WizardJavaStatus {
    fn glyph(&self) -> &'static str {
        match self {
            Self::NotSet | Self::Pending => "status-yellow",
            Self::Good(_) => "status-good",
            Self::Failed(_) => "status-bad",
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::NotSet => "Test Java",
            Self::Pending => "Testing Java…",
            Self::Good(_) => "Java test success",
            Self::Failed(_) => "Java test failure",
        }
    }

    fn report(&self) -> Option<MessageBoxSpec> {
        let spec = match self {
            Self::Good(result) => MessageBoxSpec::information(
                "wizard-java-result",
                self.label(),
                format!(
                    "Java test succeeded!\nPlatform reported: {}\nJava version reported: {}\n",
                    result.arch, result.version,
                ),
            ),
            Self::Failed(failure) => {
                let body = match failure {
                    JavaProbeFailure::DoesNotExist => {
                        "The specified file either doesn't exist or is not a proper executable."
                            .into()
                    }
                    JavaProbeFailure::DoesNotStart(log) => {
                        format!("The specified Java binary didn't start properly.\n{log}")
                    }
                    JavaProbeFailure::ReturnedInvalidData(log) => {
                        format!("The specified Java binary returned unexpected results:\n{log}")
                    }
                };
                MessageBoxSpec::critical("wizard-java-result", self.label(), body)
            }
            Self::NotSet | Self::Pending => return None,
        };
        Some(spec)
    }
}

struct WizardModal {
    spec: MessageBoxSpec,
    state: MessageBoxState,
    confirm_java: bool,
}

struct JavaProbeRequest {
    id: u64,
    cancelled: Arc<AtomicBool>,
}

impl Drop for JavaProbeRequest {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

struct JavaDraft {
    path: String,
    search: String,
    min_mb: u32,
    max_mb: u32,
    autodetect: bool,
    autodownload: bool,
    initialized: bool,
    select_detected: bool,
    is_32bit: bool,
    status: WizardJavaStatus,
    request: Option<JavaProbeRequest>,
    memory_dirty_at: Option<Instant>,
}

impl JavaDraft {
    fn new(prefs: &Preferences, downloader_enabled: bool) -> Self {
        let returning_to_manual = prefs.setup_completed && !prefs.autodownload_java;
        Self {
            path: prefs.java.clone(),
            search: String::new(),
            min_mb: prefs.min_mb.unwrap_or(512).clamp(8, 1_048_576),
            max_mb: prefs
                .max_mb
                .unwrap_or_else(|| default_max_jvm_mem(total_memory_mib()))
                .clamp(8, 1_048_576),
            autodetect: !returning_to_manual || prefs.autodetect_java,
            autodownload: downloader_enabled && !returning_to_manual,
            initialized: false,
            select_detected: true,
            is_32bit: false,
            status: WizardJavaStatus::NotSet,
            request: None,
            memory_dirty_at: None,
        }
    }

    fn clear_probe(&mut self) {
        self.request = None;
        self.memory_dirty_at = None;
        self.status = WizardJavaStatus::NotSet;
        self.is_32bit = false;
    }

    fn receive_probe(
        &mut self,
        id: u64,
        result: std::result::Result<JavaProbeResult, JavaProbeFailure>,
        is_32bit: bool,
    ) {
        if self.request.as_ref().is_none_or(|request| request.id != id) {
            return;
        }
        self.request = None;
        self.is_32bit = is_32bit;
        self.status = match result {
            Ok(result) => WizardJavaStatus::Good(result),
            Err(failure) => WizardJavaStatus::Failed(failure),
        };
    }

    fn apply(&self, prefs: &mut Preferences, use_selected_java: bool) {
        prefs.min_mb = Some(self.min_mb.min(self.max_mb));
        prefs.max_mb = Some(self.min_mb.max(self.max_mb));
        prefs.autodetect_java = self.autodetect;
        prefs.autodownload_java = self.autodownload;
        if use_selected_java {
            prefs.java = self.path.trim().to_owned();
        }
        // Respect an explicit confirmation for this same Java setting on this host.
        prefs.setup_accepted_missing_java =
            (!use_selected_java && !self.autodownload).then(|| prefs.java.trim().to_owned());
    }
}

#[derive(Default)]
struct OfflineAccountDraft {
    open: bool,
    focus_username: bool,
    username: String,
    allow_invalid: bool,
}

impl OfflineAccountDraft {
    fn valid_name(&self) -> bool {
        auth::valid_demo_name(self.username.trim(), self.allow_invalid)
    }
}

#[derive(Default)]
struct MsaClientIdDraft {
    open: bool,
    focus_input: bool,
    input: String,
    error: Option<String>,
}

pub(super) struct SetupWizardState {
    pages: Vec<WizardPage>,
    current_index: usize,
    initial_preferences: Preferences,
    hostname: String,
    downloader_enabled: bool,
    viewport_size: Option<[f32; 2]>,
    enable_automatic_java: bool,
    keep_legacy_paste: bool,
    original_legacy_paste: String,
    java: JavaDraft,
    modal: Option<WizardModal>,
    account: OfflineAccountDraft,
    msa_client: MsaClientIdDraft,
}

impl SetupWizardState {
    pub(super) fn from_trigger(trigger: SetupWizardTrigger, prefs: &Preferences) -> Option<Self> {
        if !trigger.any() {
            return None;
        }
        let pages = [
            (trigger.language, WizardPage::Language),
            (trigger.java, WizardPage::Java),
            (trigger.auto_java, WizardPage::AutoJava),
            (trigger.paste, WizardPage::Paste),
            (trigger.appearance, WizardPage::Appearance),
            (trigger.account, WizardPage::Account),
        ]
        .into_iter()
        .filter_map(|(required, page)| required.then_some(page))
        .collect();
        let downloader_enabled = supports_managed_java_downloader();
        Some(Self {
            pages,
            current_index: 0,
            initial_preferences: prefs.clone(),
            hostname: String::new(),
            downloader_enabled,
            viewport_size: None,
            enable_automatic_java: true,
            keep_legacy_paste: false,
            original_legacy_paste: prefs.legacy_pastebin_url.trim().to_owned(),
            java: JavaDraft::new(prefs, downloader_enabled),
            modal: None,
            account: OfflineAccountDraft::default(),
            msa_client: MsaClientIdDraft::default(),
        })
    }

    pub(super) fn current_page(&self) -> WizardPage {
        self.pages[self.current_index]
    }

    fn is_last_page(&self) -> bool {
        self.current_index + 1 == self.pages.len()
    }

    pub(super) fn advance(&mut self) -> WizardOutcome {
        if self.is_last_page() {
            WizardOutcome::Completed
        } else {
            self.current_index += 1;
            WizardOutcome::Active
        }
    }
}

#[cfg(test)]
#[test]
fn setup_migrations_persist_when_later_pages_are_dismissed() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::new(temp.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences = Preferences {
        setup_completed: true,
        last_hostname: "fixture".to_owned(),
        autodetect_java: false,
        autodownload_java: false,
        legacy_pastebin_url: "https://paste.example".to_owned(),
        ..Preferences::default()
    };
    let trigger = evaluate_setup_wizard(&launcher.preferences, "fixture", true, true, false, |_| true);
    assert!(!trigger.java && trigger.auto_java && trigger.paste);
    let mut wizard = SetupWizardState::from_trigger(trigger, &launcher.preferences).unwrap();
    assert_eq!(wizard.current_page(), WizardPage::AutoJava);
    launcher.save_setup_migration(&mut wizard, WizardPage::AutoJava)?;
    assert_eq!(wizard.advance(), WizardOutcome::Active);
    assert_eq!(wizard.current_page(), WizardPage::Paste);
    wizard.keep_legacy_paste = true;
    launcher.save_setup_migration(&mut wizard, WizardPage::Paste)?;
    assert_eq!(wizard.advance(), WizardOutcome::Active);
    launcher.setup_wizard = Some(wizard);
    launcher.finish_setup_wizard(&ctx, false);

    let saved = Preferences::read(temp.path())?;
    assert!(saved.asked_about_automatic_java && saved.autodetect_java && saved.autodownload_java);
    assert!(saved.legacy_pastebin_url.is_empty());
    assert_eq!(saved.pastebin_service, "0x0.st");
    assert_eq!(saved.pastebin_base_url, "https://paste.example");
    Ok(())
}

fn supports_managed_java_downloader() -> bool {
    crate::managed_java::platform_name().is_some()
}

fn memory_threshold_status(
    min_mb: u32,
    max_mb: u32,
    total_ram_mib: Option<u64>,
    autodownload_java: bool,
    selected_is_32bit: bool,
) -> (&'static str, &'static str) {
    if total_ram_mib.is_some_and(|total| u64::from(max_mb) >= total) {
        (
            "status-bad",
            "Your maximum memory allocation exceeds your system memory capacity.",
        )
    } else if total_ram_mib.is_some_and(|total| u128::from(max_mb) * 10 > u128::from(total) * 9) {
        (
            "status-yellow",
            "Your maximum memory allocation approaches your system memory capacity.",
        )
    } else if max_mb < min_mb {
        (
            "status-yellow",
            "Your maximum memory allocation is smaller than the minimum value",
        )
    } else if !autodownload_java && selected_is_32bit && max_mb > 2048 {
        (
            "status-bad",
            "You are exceeding the maximum allocation supported by 32-bit installations of Java.",
        )
    } else {
        ("status-good", "")
    }
}

fn path_looks_like_java(path: &str) -> bool {
    let path = Path::new(path.trim());
    path.is_dir()
        || path
            .file_stem()
            .is_some_and(|name| name.to_string_lossy().to_ascii_lowercase().contains("java"))
}

#[derive(Default)]
enum WizardAction {
    #[default]
    None,
    Refresh,
    Back,
    Next,
    AddOffline,
}

impl Launcher {
    fn save_setup_migration(&mut self, wizard: &mut SetupWizardState, page: WizardPage) -> Result<()> {
        let apply = |prefs: &mut Preferences| match page {
            WizardPage::AutoJava => {
                prefs.autodetect_java = wizard.enable_automatic_java;
                prefs.autodownload_java = wizard.enable_automatic_java;
                prefs.asked_about_automatic_java = true;
            }
            WizardPage::Paste => {
                prefs.legacy_pastebin_url.clear();
                let (service, base) = if wizard.keep_legacy_paste {
                    ("0x0.st", wizard.original_legacy_paste.as_str())
                } else {
                    ("mclo.gs", "")
                };
                prefs.pastebin_service = service.to_owned();
                prefs.pastebin_base_url = base.to_owned();
            }
            _ => return,
        };
        let mut persisted = wizard.initial_preferences.clone();
        apply(&mut persisted);
        persisted.write(&self.store.root)?;
        apply(&mut self.preferences);
        wizard.initial_preferences = persisted;
        Ok(())
    }

    pub(crate) fn init_setup_wizard_for_startup(&mut self, ctx: &Context) {
        let hostname = current_hostname();
        let appearance_is_valid = self.theme_registry.canonical_id(&self.preferences.theme_name).is_some()
            && self.artwork.icon_registry.canonical_id(&self.preferences.icon_theme).is_some();
        let mut trigger = evaluate_setup_wizard(
            &self.preferences,
            &hostname,
            supports_managed_java_downloader(),
            self.has_minecraft_owner() || self.accounts.iter().any(|account| {
                account.account_type == auth::AccountType::Offline && !account.username.trim().is_empty()
            }),
            appearance_is_valid,
            is_resolvable_java_path,
        );
        trigger.language |= self.localization.take_initial_selection_required();
        let Some(mut wizard) = SetupWizardState::from_trigger(trigger, &self.preferences) else {
            return;
        };
        wizard.hostname = hostname;
        if trigger.language && self.preferences.language.trim().is_empty() {
            self.preferences.language = DEFAULT_LANGUAGE.into();
        }
        ctx.request_repaint();
        self.setup_wizard = Some(wizard);
    }

    fn apply_wizard_appearance_defaults(&mut self, ctx: &Context) {
        let fresh = !self.preferences.setup_completed;
        let theme_invalid = self
            .theme_registry
            .canonical_id(&self.preferences.theme_name)
            .is_none();
        let icons_invalid = self
            .artwork
            .icon_registry
            .canonical_id(&self.preferences.icon_theme)
            .is_none();
        let choose_theme = theme_invalid || (fresh && self.preferences.theme_name == "System");
        let choose_icons = icons_invalid || (fresh && self.preferences.icon_theme == super::preferences::DEFAULT_ICON_THEME);
        if choose_theme || choose_icons {
            let dark = ctx
                .system_theme()
                .map_or(ctx.style().visuals.dark_mode, |theme| {
                    theme == egui::Theme::Dark
                });
            let (theme, theme_name, icons) = default_appearance_for_color_scheme(dark);
            if choose_theme {
                self.preferences.theme = theme;
                self.preferences.theme_name = theme_name.into();
            }
            if choose_icons {
                self.preferences.icon_theme = icons.into();
            }
            self.apply_theme(ctx);
        }
    }

    pub(super) fn finish_setup_wizard(&mut self, ctx: &Context, completed: bool) {
        let Some(wizard) = self.setup_wizard.take() else {
            return;
        };
        if completed {
            let mut saved = self.preferences.clone();
            saved.setup_completed = true;
            saved.last_hostname.clone_from(&wizard.hostname);
            if let Err(error) = saved.write(&self.store.root) {
                self.setup_wizard = Some(wizard);
                self.show_error(error.context("Saving launcher settings"));
                return;
            }
            self.preferences = saved;
            self.last_instance_dirty = None;
        } else {
            self.preferences = wizard.initial_preferences;
            self.apply_theme(ctx);
        }
        self.apply_http_config();
        self.java_discovery = JavaDiscovery::Idle;
        self.managed_java_install.close();

        ctx.send_viewport_cmd(egui::ViewportCommand::Title(crate::build_config::app_window_title()));
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(super::MAIN_WINDOW_MIN_SIZE.into()));
        let mut main_window = super::default_main_window();
        if let Some(saved) = self.preferences.native_windows.get("main") {
            main_window = saved.apply(main_window);
        }
        if let Some(size) = main_window.inner_size {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        }
        if let Some(position) = main_window.position {
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(position));
        }
        if let Some(maximized) = main_window.maximized {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(maximized));
        }
        ctx.request_repaint();
        if let Some(launch) = self.pending_startup_launch.take() {
            self.dispatch_startup_launch(ctx, launch, false);
        }
    }

    pub(super) fn show_setup_wizard(&mut self, ctx: &Context) -> WizardOutcome {
        if ctx.input(|input| input.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.error.is_none()
                && self
                    .active_progress
                    .as_ref()
                    .is_none_or(|p| p.progress.is_finished())
            {
                return WizardOutcome::Dismissed;
            }
        }
        let Some(mut wizard) = self.setup_wizard.take() else {
            return WizardOutcome::Dismissed;
        };
        let page = wizard.current_page();
        if wizard.viewport_size.is_none() {
            self.apply_wizard_appearance_defaults(ctx);
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(WIZARD_TITLE.into()));
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
        }
        let (size, min_size) = match page {
            WizardPage::AutoJava | WizardPage::Paste => (MIGRATION_SIZE, MIGRATION_MIN_SIZE),
            WizardPage::Java if wizard.java.autodownload => ([620.0, 340.0], [300.0, 300.0]),
            WizardPage::Appearance => ([620.0, 400.0], [300.0, 340.0]),
            WizardPage::Account => ([620.0, 420.0], [300.0, 340.0]),
            _ => (WIZARD_SIZE, WIZARD_MIN_SIZE),
        };
        if wizard.viewport_size != Some(size) {
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(Vec2::from(min_size)));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::from(size)));
        }
        wizard.viewport_size = Some(size);

        let enabled = wizard.modal.is_none()
            && self.error.is_none()
            && self.msa_login.is_none()
            && self.active_progress.is_none();
        let adding_offline = page == WizardPage::Account && wizard.account.open;
        let can_advance = !adding_offline || wizard.account.valid_name();
        let mut action = WizardAction::None;
        egui::TopBottomPanel::bottom(egui::Id::new(("setup_wizard_footer", page.title())))
            .exact_height(42.0)
            .frame(Frame::new().fill(ctx.style().visuals.panel_fill))
            .show(ctx, |ui| {
                if !enabled {
                    ui.disable();
                }
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.separator();
                Frame::new()
                    .inner_margin(Margin::symmetric(14, 7))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let button = |text| egui::Button::new(tr(text)).min_size(vec2(78.0, 24.0));
                            if page.wants_refresh_button() && ui.add(button("Refresh")).clicked() {
                                action = WizardAction::Refresh;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let label = if wizard.is_last_page() {
                                    "Finish"
                                } else {
                                    "Next >"
                                };
                                if ui.add_enabled(can_advance, button(label)).clicked() {
                                    action = if adding_offline {
                                        WizardAction::AddOffline
                                    } else {
                                        WizardAction::Next
                                    };
                                }
                                if ui
                                    .add_enabled(wizard.current_index > 0, button("< Back"))
                                    .clicked()
                                {
                                    action = WizardAction::Back;
                                }
                            });
                        });
                    });
            });

        egui::CentralPanel::default()
            .frame(Frame::new().fill(ctx.style().visuals.panel_fill))
            .show(ctx, |ui| {
                if !enabled {
                    ui.disable();
                }
                ui.spacing_mut().item_spacing.y = 0.0;
                Frame::new()
                    .fill(ui.visuals().extreme_bg_color)
                    .inner_margin(Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(RichText::new(tr(page.title())).size(15.5).strong());
                        ui.add_space(2.0);
                        let subtitle = if page == WizardPage::Language {
                            localization::tr_args("Select the language to use in %1", &["Prism Launcher"])
                        } else {
                            tr(page.subtitle()).into_owned()
                        };
                        ui.label(RichText::new(subtitle).size(12.5));
                    });
                ui.separator();
                Frame::new()
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        let height = ui.available_height();
                        egui::ScrollArea::vertical()
                            .id_salt(("setup_wizard_body", page.title()))
                            .max_height(height)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                // Each page has different accessibility groups and controls.
                                // Distinct widget IDs prevent reparenting old nodes when a page changes.
                                ui.push_id(("setup_wizard_page", page.title()), |ui| match page {
                                    WizardPage::Language => {
                                        let width = ui.available_width();
                                        let spacing = if width < 420.0 { 32.0 } else { 16.0 };
                                        self.render_language_selector(ui, width, height - spacing);
                                    }
                                    WizardPage::Java => {
                                        self.render_wizard_java_page(ui, &mut wizard, height)
                                    }
                                    WizardPage::AutoJava => {
                                        ui.radio_value(&mut wizard.enable_automatic_java, true, tr("Enable Auto-Download"));
                                        ui.radio_value(&mut wizard.enable_automatic_java, false, tr("Disable Auto-Download"));
                                    }
                                    WizardPage::Paste => {
                                        ui.radio_value(&mut wizard.keep_legacy_paste, false, tr("Use new default service"));
                                        ui.radio_value(&mut wizard.keep_legacy_paste, true, tr("Keep previous settings"));
                                    }
                                    WizardPage::Appearance => {
                                        self.render_theme_and_icon_selectors(ui);
                                        self.render_wizard_appearance_preview(ui);
                                    }
                                    WizardPage::Account => {
                                        if self.render_wizard_account(
                                            ui,
                                            &mut wizard.account,
                                            &mut wizard.msa_client,
                                        ) {
                                            action = WizardAction::AddOffline;
                                        }
                                    }
                                });
                            });
                    });
            });

        let outcome = match action {
            WizardAction::AddOffline if wizard.account.valid_name() => {
                match auth::add_offline(&self.store.root, &wizard.account.username) {
                    Ok(account) => {
                        self.load_accounts();
                        self.set_active_account(account.uuid);
                        wizard.account = OfflineAccountDraft::default();
                        wizard.advance()
                    }
                    Err(error) => {
                        self.show_error(error);
                        WizardOutcome::Active
                    }
                }
            }
            WizardAction::Next if matches!(page, WizardPage::AutoJava | WizardPage::Paste) => {
                match self.save_setup_migration(&mut wizard, page) {
                    Ok(()) => wizard.advance(),
                    Err(error) => {
                        self.show_error(error.context("Save Quick Setup migration"));
                        WizardOutcome::Active
                    }
                }
            }
            WizardAction::Next
                if page != WizardPage::Java
                    || Self::validate_wizard_java_page(&mut wizard, &mut self.preferences) =>
            {
                wizard.advance()
            }
            WizardAction::Back => {
                wizard.current_index = wizard.current_index.saturating_sub(1);
                WizardOutcome::Active
            }
            WizardAction::Refresh => {
                match page {
                    WizardPage::Language => self.localization.refresh(),
                    WizardPage::Java if !wizard.java.autodownload => {
                        wizard.java.select_detected = true;
                        self.start_java_discovery(ctx);
                    }
                    _ => {}
                }
                WizardOutcome::Active
            }
            _ => WizardOutcome::Active,
        };
        if !matches!(action, WizardAction::None) {
            ctx.request_repaint();
        }
        let outcome = if self.error.is_none()
            && self.active_progress.is_none()
            && self.msa_login.is_none()
            && self.render_wizard_modal(ctx, &mut wizard)
        {
            wizard.java.apply(&mut self.preferences, false);
            ctx.request_repaint();
            wizard.advance()
        } else {
            outcome
        };
        self.setup_wizard = Some(wizard);
        outcome
    }

    fn render_wizard_appearance_preview(&self, ui: &mut Ui) {
        settings_group_box(ui, "Preview", |ui| {
            let visuals = ui.visuals();
            let (selection, selected_text) = Self::prism_highlight_colors(visuals);
            let toolbar = visuals.panel_fill;
            Frame::new()
                .fill(visuals.extreme_bg_color)
                .stroke(visuals.widgets.noninteractive.bg_stroke)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    Frame::new()
                        .fill(toolbar)
                        .inner_margin(Margin::symmetric(8, 5))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing = vec2(12.0, 5.0);
                            ui.horizontal_wrapped(|ui| {
                                for (icon, label) in [
                                    ("new", "Add Instance"),
                                    ("viewfolder", "Folders"),
                                    ("settings", "Settings"),
                                    ("help", "Help"),
                                ] {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        self.artwork.glyph(ui, icon, 16.0);
                                        ui.label(label);
                                    });
                                }
                            });
                        });
                    Frame::new().inner_margin(Margin::same(10)).show(ui, |ui| {
                        Frame::new()
                            .fill(selection)
                            .corner_radius(3.0)
                            .inner_margin(Margin::symmetric(8, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    self.artwork.glyph(ui, "grass", 22.0);
                                    ui.label(
                                        RichText::new(tr("Example instance")).color(selected_text),
                                    );
                                });
                            });
                    });
                });
        });
    }

    fn render_wizard_account(
        &mut self,
        ui: &mut Ui,
        draft: &mut OfflineAccountDraft,
        msa_client: &mut MsaClientIdDraft,
    ) -> bool {
        ui.label(RichText::new(tr("Add Account")).size(18.5).strong());
        ui.separator();

        if ui
            .add_sized(
                [ui.available_width(), 24.0],
                egui::Button::new(tr("Add Microsoft account")),
            )
            .clicked()
        {
            if let Some(client_id) =
                crate::build_config::msa_client_id(Some(&self.preferences.msa_client_id_override))
            {
                msa_client.open = false;
                msa_client.error = None;
                self.start_msa_login(
                    ui.ctx(),
                    client_id,
                    msa_login_dialog::MsaLoginContext::SetupWizard,
                );
            } else {
                msa_client.open = true;
                msa_client.focus_input = true;
                msa_client.error = None;
                if msa_client.input.is_empty() {
                    msa_client.input = self.preferences.msa_client_id_override.clone();
                }
                ui.ctx().request_repaint();
            }
        }

        if msa_client.open {
            settings_group_box(ui, "Microsoft Authentication Client ID", |ui| {
                ui.label(
                    RichText::new(
                        tr("No Microsoft Client ID is configured. Enter an Azure App Registration UUID or use Offline below."),
                    )
                    .color(ui.visuals().weak_text_color()),
                );
                let by_enter = ui
                    .horizontal(|ui| {
                        ui.label(tr("Client ID:"));
                        let input = ui.add(
                            egui::TextEdit::singleline(&mut msa_client.input)
                                .hint_text(tr("xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"))
                                .desired_width(ui.available_width()),
                        );
                        if std::mem::take(&mut msa_client.focus_input) {
                            input.request_focus();
                        }
                        pressed_enter(ui, &input)
                    })
                    .inner;
                if let Some(err) = &msa_client.error {
                    ui.colored_label(ui.visuals().error_fg_color, err);
                }
                let mut sign_in = false;
                let mut cancel_msa = false;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    cancel_msa = ui.button(tr("Cancel")).clicked();
                    sign_in = ui
                        .add_enabled(
                            !msa_client.input.trim().is_empty(),
                            egui::Button::new(tr("Sign In")),
                        )
                        .clicked();
                });
                if cancel_msa {
                    *msa_client = MsaClientIdDraft::default();
                } else if (sign_in || by_enter) && !msa_client.input.trim().is_empty() {
                    let trimmed = msa_client.input.trim().to_owned();
                    if crate::build_config::is_valid_msa_client_id(&trimmed) {
                        self.preferences.msa_client_id_override = trimmed.clone();
                        *msa_client = MsaClientIdDraft::default();
                        self.start_msa_login(
                            ui.ctx(),
                            trimmed,
                            msa_login_dialog::MsaLoginContext::SetupWizard,
                        );
                    } else {
                        msa_client.error = Some(
                            "Invalid Client ID: expected lowercase UUID (xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx)."
                                .into(),
                        );
                    }
                }
            });
        }

        if !draft.open {
            if ui
                .add_sized(
                    [ui.available_width(), 24.0],
                    egui::Button::new(tr("Add Offline account")),
                )
                .clicked()
            {
                draft.open = true;
                draft.focus_username = true;
                ui.ctx().request_repaint();
            }
            return false;
        }

        let (add, cancel) = settings_group_box(ui, "Add Offline Account", |ui| {
            ui.checkbox(&mut draft.allow_invalid, tr("Allow invalid usernames"));
            let by_enter = ui
                .horizontal(|ui| {
                    ui.label(tr("Username:"));
                    let input = super::dialogs::player_name_edit(
                        ui, &mut draft.username, draft.allow_invalid, &mut draft.focus_username,
                    );
                    pressed_enter(ui, &input)
                })
                .inner;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let cancel = ui.button(tr("Cancel")).clicked();
                let add = ui
                    .add_enabled(draft.valid_name(), egui::Button::new(tr("OK")))
                    .clicked();
                (add || by_enter, cancel)
            })
            .inner
        });
        if cancel {
            *draft = OfflineAccountDraft::default();
        }
        add && !cancel
    }

    fn render_wizard_java_page(&mut self, ui: &mut Ui, wizard: &mut SetupWizardState, height: f32) {
        let body_top = ui.cursor().top();
        let java = &mut wizard.java;
        if !java.initialized {
            java.initialized = true;
            if !java.autodownload && !java.path.trim().is_empty() {
                self.start_wizard_java_probe(ui.ctx(), java);
            }
        }

        let changed = settings_group_box(ui, "Memory", |ui| {
            let mut changed = false;
            for (is_maximum, label, tooltip) in [
                (
                    false,
                    "Minimum memory allocation:",
                    "The amount of memory Minecraft is started with.",
                ),
                (
                    true,
                    "Maximum memory allocation:",
                    "The maximum amount of memory Minecraft is allowed to use.",
                ),
            ] {
                ui.horizontal(|ui| {
                    let label_width = (ui.available_width() - 148.0).max(68.0);
                    ui.allocate_ui_with_layout(
                        vec2(label_width, 24.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.set_min_width(label_width);
                            ui.add(egui::Label::new(label).wrap())
                                .on_hover_text(tooltip)
                        },
                    );
                    let value = if is_maximum {
                        &mut java.max_mb
                    } else {
                        &mut java.min_mb
                    };
                    let spinbox = ui.scope(|ui| {
                        settings_spinbox(
                            ui,
                            value,
                            SpinboxSpec {
                                label: label.trim_end_matches(':'),
                                range: JAVA_MEMORY_RANGE,
                                step: 128,
                                width: 118.0,
                                suffix: " MiB",
                                ..Default::default()
                            },
                        )
                    });
                    spinbox.response.on_hover_text(tooltip);
                    changed |= spinbox.inner;
                    if is_maximum {
                        let (glyph, tooltip) = memory_threshold_status(
                            java.min_mb,
                            java.max_mb,
                            total_memory_mib(),
                            java.autodownload,
                            java.is_32bit,
                        );
                        if let Some(texture) = self.artwork.glyph_for(glyph, ui.is_enabled()) {
                            ui.image((texture.id(), vec2(16.0, 16.0)))
                                .on_hover_text(tooltip);
                        }
                    }
                });
            }
            changed
        });

        let was_automatic = java.autodownload;
        settings_group_box(ui, "Autodetect Java", |ui| {
            prism_checkbox(ui, &mut java.autodetect, "Auto-detect Java version");
            if !java.autodetect {
                java.autodownload = false;
            }
            if wizard.downloader_enabled {
                ui.add_enabled_ui(java.autodetect, |ui| {
                    prism_checkbox(ui, &mut java.autodownload, "Auto-download Mojang Java");
                });
            }
        });
        if java.autodownload {
            if !was_automatic {
                java.clear_probe();
                self.java_discovery = JavaDiscovery::Idle;
                self.managed_java_install.close();
            }
            return;
        }

        if matches!(self.java_discovery, JavaDiscovery::Idle) {
            self.start_java_discovery(ui.ctx());
        }
        if java.select_detected && let JavaDiscovery::Finished(result) = &self.java_discovery {
            java.select_detected = false;
            if java.path.trim().is_empty()
                && let Some(runtime) = result.as_ref().ok().and_then(|rows| rows.first()).cloned()
            {
                self.select_wizard_java(ui.ctx(), java, &runtime);
            }
        }
        if was_automatic && !java.path.trim().is_empty() {
            self.start_wizard_java_probe(ui.ctx(), java);
        }
        if changed && path_looks_like_java(&java.path) {
            java.request = None;
            java.memory_dirty_at = Some(Instant::now());
        }
        if let Some(dirty_at) = java.memory_dirty_at {
            let remaining = JAVA_MEMORY_DELAY.saturating_sub(dirty_at.elapsed());
            if remaining.is_zero() {
                self.start_wizard_java_probe(ui.ctx(), java);
            } else {
                ui.ctx().request_repaint_after(remaining);
            }
        }

        if ui.button(tr("Download Java")).clicked() {
            self.managed_java_install.open = true;
        }
        self.managed_java_dialog(ui.ctx(), ui.is_enabled());

        let used_height = ui.cursor().top() - body_top;
        let table_height = (height - used_height - 66.0).max(100.0);
        if let Some(runtime) = self.render_wizard_java_table(ui, java, table_height) {
            self.select_wizard_java(ui.ctx(), java, &runtime);
        }
        ui.add(
            egui::TextEdit::singleline(&mut java.search)
                .hint_text(tr("Search"))
                .desired_width(ui.available_width()),
        );
        let mut show_status = false;
        ui.horizontal(|ui| {
            let path_width = (ui.available_width() - 98.0).max(80.0);
            let input =
                ui.add(egui::TextEdit::singleline(&mut java.path).desired_width(path_width));
            if input.changed() {
                java.select_detected = false;
                if path_looks_like_java(&java.path) {
                    self.start_wizard_java_probe(ui.ctx(), java);
                } else {
                    java.clear_probe();
                }
            }
            if ui.button(tr("Browse")).clicked()
                && let Some(file) = rfd::FileDialog::new()
                    .set_title("Find Java executable")
                    .pick_file()
            {
                java.path = super::widgets::display_path(&file);
                self.start_wizard_java_probe(ui.ctx(), java);
            }
            let status_icon = if java.memory_dirty_at.is_some() {
                "status-yellow"
            } else {
                java.status.glyph()
            };
            if let Some(icon) = self.artwork.glyph_for(status_icon, ui.is_enabled()) {
                show_status = ui
                    .add(
                        egui::Button::image((icon.id(), vec2(16.0, 16.0)))
                            .min_size(vec2(24.0, 24.0)),
                    )
                    .on_hover_text(java.status.label())
                    .clicked();
            }
        });
        if show_status {
            if let Some(spec) = java
                .status
                .report()
                .filter(|_| java.memory_dirty_at.is_none())
            {
                wizard.modal = Some(WizardModal {
                    spec,
                    state: MessageBoxState::default(),
                    confirm_java: false,
                });
            } else if !matches!(java.status, WizardJavaStatus::Pending)
                || java.memory_dirty_at.is_some()
            {
                self.start_wizard_java_probe(ui.ctx(), java);
            }
        }
    }

    fn render_wizard_java_table(
        &self,
        ui: &mut Ui,
        java: &JavaDraft,
        height: f32,
    ) -> Option<JavaRuntime> {
        let needle = java.search.trim().to_lowercase();
        let mut visible = Vec::new();
        let empty_hint = match &self.java_discovery {
            JavaDiscovery::Idle | JavaDiscovery::Searching { .. } => {
                Some("Searching for Java installations…")
            }
            JavaDiscovery::Finished(Ok(runtimes)) => {
                visible = runtimes
                    .iter()
                    .filter(|runtime| {
                        needle.is_empty()
                            || [
                                runtime.version.as_str(),
                                &runtime.vendor,
                                &runtime.arch,
                                &runtime.path.to_string_lossy(),
                            ]
                            .iter()
                            .any(|value| value.to_lowercase().contains(&needle))
                    })
                    .collect();
                if runtimes.is_empty() {
                    Some("No Java installations found.")
                } else {
                    Some("No matching Java installations.")
                }
            }
            JavaDiscovery::Finished(Err(error)) => Some(error.as_str()),
        };

        let width = ui.available_width();
        let headers = [
            ("Version", width * 0.19),
            ("Architecture", (width * 0.17).max(78.0)),
            ("Path", 0.0),
        ];
        let (base, alternate) = Self::prism_base_colors(ui.visuals());
        let (highlight, highlight_text) = Self::prism_highlight_colors(ui.visuals());
        let mut clicked = None;
        settings_table_frame(
            ui,
            TableFrameSpec {
                id_salt: "wizard_java_table",
                width,
                height,
                headers: &headers,
                empty_hint,
                row_count: visible.len(),
            },
            |ui, index, width| {
                let runtime = visible[index];
                let path = super::widgets::display_path(&runtime.path);
                let selected = Path::new(&path) == Path::new(java.path.trim());
                let (rect, response) = ui.allocate_exact_size(vec2(width, 22.0), Sense::click());
                let fill = if selected {
                    highlight
                } else if response.hovered() {
                    ui.visuals().widgets.hovered.bg_fill
                } else if index % 2 == 0 {
                    base
                } else {
                    alternate
                };
                ui.painter().rect_filled(rect, 0.0, fill);
                let color = if selected {
                    highlight_text
                } else {
                    ui.visuals().text_color()
                };
                let mut left = rect.left();
                for ((_, width), value) in headers.iter().zip([
                    runtime.version.as_str(),
                    &runtime.arch,
                    &path,
                ]) {
                    let right = if *width == 0.0 {
                        rect.right()
                    } else {
                        left + *width
                    };
                    let clip = egui::Rect::from_min_max(
                        pos2(left, rect.top()),
                        pos2(right, rect.bottom()),
                    );
                    ui.painter().with_clip_rect(clip).text(
                        pos2(left + 6.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        value,
                        FontId::proportional(12.0),
                        color,
                    );
                    left = right;
                }
                if response.clicked() {
                    clicked = Some(runtime.clone());
                }
                response.on_hover_text(path);
            },
        );
        clicked
    }

    fn select_wizard_java(&mut self, ctx: &Context, java: &mut JavaDraft, runtime: &JavaRuntime) {
        java.path = super::widgets::display_path(&runtime.path);
        self.start_wizard_java_probe(ctx, java);
        java.is_32bit = !runtime_is_64bit(runtime);
    }

    pub(super) fn select_wizard_installed_java(&mut self, ctx: &Context, runtime: &JavaRuntime) {
        if let Some(mut wizard) = self.setup_wizard.take() {
            if !wizard.java.autodownload {
                self.select_wizard_java(ctx, &mut wizard.java, runtime);
            }
            self.setup_wizard = Some(wizard);
        }
    }

    fn start_wizard_java_probe(&mut self, ctx: &Context, java: &mut JavaDraft) {
        java.clear_probe();
        let id = self.next_request_id();
        let cancelled = Arc::new(AtomicBool::new(false));
        java.request = Some(JavaProbeRequest {
            id,
            cancelled: cancelled.clone(),
        });
        java.status = WizardJavaStatus::Pending;
        let (path, min, max) = (java.path.clone(), java.min_mb, java.max_mb);
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result =
                probe_java_runtime_with_cancellation(&path, Some(min), Some(max), Some(&cancelled));
            let is_32bit = match &result {
                Ok(report) => !report.is_64bit,
                // A 32-bit JVM may reject the heap size before reporting its architecture.
                Err(JavaProbeFailure::DoesNotStart(_))
                    if min.max(max) > 2048 && !cancelled.load(Ordering::Relaxed) =>
                {
                    probe_java_runtime_with_cancellation(&path, None, None, Some(&cancelled))
                        .is_ok_and(|report| !report.is_64bit)
                }
                Err(_) => false,
            };
            if !cancelled.load(Ordering::Relaxed) {
                let _ = tx.send(Event::WizardJavaProbeFinished(id, result, is_32bit));
                ctx.request_repaint();
            }
        });
    }

    pub(super) fn receive_wizard_java_probe(
        &mut self,
        id: u64,
        result: std::result::Result<JavaProbeResult, JavaProbeFailure>,
        is_32bit: bool,
    ) {
        if let Some(wizard) = &mut self.setup_wizard {
            wizard.java.receive_probe(id, result, is_32bit);
        }
    }

    fn validate_wizard_java_page(wizard: &mut SetupWizardState, prefs: &mut Preferences) -> bool {
        let java = &wizard.java;
        if java.autodownload {
            java.apply(prefs, false);
            return true;
        }
        if java.memory_dirty_at.is_some() || matches!(java.status, WizardJavaStatus::Pending) {
            return false;
        }
        let (title, text) = if java.is_32bit && java.min_mb.max(java.max_mb) > 2048 {
            ("32-bit Java detected", JAVA_32_BIT_MESSAGE)
        } else if matches!(java.status, WizardJavaStatus::Good(_)) {
            java.apply(prefs, true);
            return true;
        } else {
            ("No Java version selected", MISSING_JAVA_MESSAGE)
        };
        wizard.modal = Some(WizardModal {
            spec: MessageBoxSpec::warning("wizard-confirm-java", title, text)
                .with_buttons([
                    MessageButton::yes(),
                    MessageButton::no(),
                    MessageButton::help(),
                ])
                .with_default("no"),
            state: MessageBoxState::default(),
            confirm_java: true,
        });
        false
    }

    fn render_wizard_modal(&mut self, ctx: &Context, wizard: &mut SetupWizardState) -> bool {
        let Some(modal) = &mut wizard.modal else {
            return false;
        };
        let result = show_embedded_message_modal(
            ctx,
            &mut self.artwork,
            &self.store.root,
            &modal.spec,
            &mut modal.state,
        );
        if result == MessageBoxResult::Pending {
            return false;
        }
        let confirm_java = modal.confirm_java;
        wizard.modal = None;
        if confirm_java && result == MessageBoxResult::Triggered("help") {
            ctx.open_url(egui::OpenUrl::new_tab(JAVA_HELP));
        }
        confirm_java && result == MessageBoxResult::Triggered("yes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wizard_page_order_and_refresh_button_visibility() {
        let prefs = Preferences::default();
        let wizard = SetupWizardState::from_trigger(
            SetupWizardTrigger {
                language: true,
                java: true,
                appearance: true,
                account: true,
                ..Default::default()
            },
            &prefs,
        )
        .unwrap();
        assert_eq!(
            wizard.pages,
            [
                WizardPage::Language,
                WizardPage::Java,
                WizardPage::Appearance,
                WizardPage::Account
            ]
        );
        assert_eq!(
            wizard
                .pages
                .iter()
                .copied()
                .map(WizardPage::wants_refresh_button)
                .collect::<Vec<_>>(),
            [true, true, false, false]
        );
    }

    #[test]
    fn wizard_manual_java_selects_first_detected_path_and_keeps_manual_input() -> anyhow::Result<()> {
        use super::super::{Store, shell_tests::find_label_recursive};
        let temp = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(temp.path().into())?);
        launcher.preferences.setup_completed = true;
        launcher.preferences.autodownload_java = false;
        launcher.init_setup_wizard_for_startup(&ctx);
        let mut wizard = launcher.setup_wizard.take().unwrap();
        wizard.java.path.clear();
        wizard.java.autodownload = false;
        let path = temp.path().canonicalize()?.join("bin/javaw.exe");
        let expected = super::super::widgets::display_path(&path);
        let runtime = JavaRuntime {
            path, version: "21.0.13".into(), major_version: 21, arch: "amd64".into(), vendor: "Test Vendor".into(),
        };
        launcher.java_discovery = JavaDiscovery::Finished(Ok(vec![
            runtime.clone(), JavaRuntime { path: "javaw".into(), ..runtime }
        ]));
        let frame = |launcher: &mut Launcher, wizard: &mut SetupWizardState| ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 620.0))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.render_wizard_java_page(ui, wizard, 550.0));
        });
        let _ = frame(&mut launcher, &mut wizard);
        let out = frame(&mut launcher, &mut wizard);
        assert_eq!(wizard.java.path, expected);
        find_label_recursive(&out, "javaw")?;
        find_label_recursive(&out, "Architecture")?;
        assert!(find_label_recursive(&out, "Vendor").is_err());
        wizard.java.path = "manual".into();
        wizard.java.select_detected = true;
        let _ = frame(&mut launcher, &mut wizard);
        assert_eq!(wizard.java.path, "manual");
        Ok(())
    }

    #[test]
    fn java_memory_thresholds_and_32bit_warning_match_upstream() {
        let status = |min, max, automatic, is_32bit| {
            memory_threshold_status(min, max, Some(4096), automatic, is_32bit)
        };
        assert_eq!(
            status(512, 4096, true, false),
            (
                "status-bad",
                "Your maximum memory allocation exceeds your system memory capacity."
            )
        );
        assert_eq!(
            status(512, 4000, false, false),
            (
                "status-yellow",
                "Your maximum memory allocation approaches your system memory capacity."
            )
        );
        assert_eq!(
            status(1024, 512, false, true),
            (
                "status-yellow",
                "Your maximum memory allocation is smaller than the minimum value"
            )
        );
        assert_eq!(status(512, 2048, false, true), ("status-good", ""));
        assert_eq!(
            status(512, 2049, false, true),
            (
                "status-bad",
                "You are exceeding the maximum allocation supported by 32-bit installations of Java."
            )
        );
        assert_eq!(status(512, 2049, true, true), ("status-good", ""));
        assert_eq!(status(512, 2049, false, false), ("status-good", ""));
        assert_eq!(
            memory_threshold_status(512, 900, Some(1000), false, false),
            ("status-good", "")
        );
        assert_eq!(
            memory_threshold_status(512, 901, Some(1000), false, false).0,
            "status-yellow"
        );
    }

    #[test]
    fn java_validation_blocks_pending_and_prompts_when_missing() {
        let mut prefs = Preferences {
            java: "original-java".into(),
            ..Preferences::default()
        };
        let mut wizard = SetupWizardState::from_trigger(
            SetupWizardTrigger {
                java: true,
                appearance: true,
                ..Default::default()
            },
            &prefs,
        )
        .unwrap();
        wizard.java.autodownload = false;
        wizard.java.status = WizardJavaStatus::Pending;
        let cancelled = Arc::new(AtomicBool::new(false));
        wizard.java.request = Some(JavaProbeRequest {
            id: 2,
            cancelled: cancelled.clone(),
        });
        wizard
            .java
            .receive_probe(1, Err(JavaProbeFailure::DoesNotExist), false);
        assert_eq!(wizard.java.request.as_ref().unwrap().id, 2);
        assert!(!cancelled.load(Ordering::Relaxed));
        assert!(!Launcher::validate_wizard_java_page(
            &mut wizard,
            &mut prefs
        ));
        assert!(wizard.modal.is_none());
        wizard.java.clear_probe();
        assert!(cancelled.load(Ordering::Relaxed));
        assert!(!Launcher::validate_wizard_java_page(
            &mut wizard,
            &mut prefs
        ));
        let modal = wizard.modal.take().unwrap();
        assert_eq!(modal.spec.title, "No Java version selected");
        assert_eq!(modal.spec.default_button, Some("no"));
        assert_eq!(
            modal
                .spec
                .buttons
                .iter()
                .map(|button| button.id)
                .collect::<Vec<_>>(),
            ["yes", "no", "help"]
        );

        wizard.java.is_32bit = true;
        wizard.java.min_mb = 2560;
        wizard.java.max_mb = 512;
        assert!(!Launcher::validate_wizard_java_page(
            &mut wizard,
            &mut prefs
        ));
        assert_eq!(
            wizard.modal.take().unwrap().spec.title,
            "32-bit Java detected"
        );

        wizard.java.autodownload = true;
        assert!(Launcher::validate_wizard_java_page(&mut wizard, &mut prefs));
        assert_eq!((prefs.min_mb, prefs.max_mb), (Some(512), Some(2560)));
        assert_eq!(prefs.java, "original-java");
        assert!(prefs.autodownload_java);

        wizard.java.autodownload = false;
        wizard.java.path = "verified-java".into();
        wizard.java.request = Some(JavaProbeRequest {
            id: 3,
            cancelled: Arc::new(AtomicBool::new(false)),
        });
        wizard.java.receive_probe(
            3,
            Ok(JavaProbeResult {
                path: PathBuf::from("verified-java"),
                version: "21".into(),
                major_version: 21,
                arch: "amd64".into(),
                vendor: "Fixture".into(),
                is_64bit: true,
                error_log: String::new(),
            }),
            false,
        );
        assert!(Launcher::validate_wizard_java_page(&mut wizard, &mut prefs));
        assert_eq!(prefs.java, "verified-java");
        assert!(!prefs.autodownload_java);
    }
}
