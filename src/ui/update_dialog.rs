use crate::ui::localization::{tr, tr_args};
use super::*;
use crate::build_config::{APP_DISPLAY_NAME, APP_VERSION};
use crate::services::updater::{self, AvailableUpdate};
use crate::system::progress::TaskProgress;
use crate::system::self_update::{self, PendingUpdateResult, UpdateInstall, UpdaterState};

const RUNNING: &str = "Wait for Minecraft to finish before updating the launcher.";

pub(super) struct LauncherUpdater {
    state: UpdaterState,
    check: Option<bool>,
    deferred: Option<(bool, Result<Option<AvailableUpdate>>)>,
    pub(super) download: Option<UpdateDownloadJob>,
    checked_this_run: bool,
    automatic: bool,
    success_notice: bool,
    pub(super) exiting: bool,
}

pub(super) struct UpdateDownloadJob {
    version: String,
    releases_url: String,
    progress: Arc<TaskProgress>,
}

impl LauncherUpdater {
    pub(super) fn new(root: &Path) -> Self {
        let state = UpdaterState::load(root).unwrap_or_else(|error| {
            eprintln!("Could not load launcher updater state: {error:#}");
            UpdaterState::default()
        });
        Self {
            state,
            check: None,
            deferred: None,
            download: None,
            checked_this_run: false,
            automatic: false,
            success_notice: false,
            exiting: false,
        }
    }

    pub(super) fn can_check(&self) -> bool {
        self.check.is_none() && self.download.is_none() && !self.exiting
    }
}

impl Launcher {
    pub(crate) fn init_updater(&mut self, automatic: bool) {
        #[cfg(not(test))]
        {
            self.updater.automatic = automatic;
            if let Ok(exe) = std::env::current_exe() {
                if automatic {
                    match self
                        .updater
                        .state
                        .finish_startup(&self.store.root, &exe, APP_VERSION)
                    {
                        Ok(show) => self.updater.success_notice = show,
                        Err(error) => {
                            eprintln!("Could not clear pending launcher update: {error:#}")
                        }
                    }
                }
                let _ = thread::Builder::new()
                    .name("launcher-update-cleanup".into())
                    .spawn(move || {
                        if let Err(error) = self_update::cleanup_on_startup(&exe) {
                            eprintln!("Could not clean up launcher update files: {error:#}");
                        }
                    });
            }
        }
        #[cfg(test)]
        let _ = automatic;
    }

    pub(super) fn tick_updater(&mut self, ctx: &Context) {
        let preferences = self.settings_backup.as_ref().unwrap_or(&self.preferences);
        let busy = self.shell_busy()
            || self.any_launch_active()
            || ctx.memory(|memory| memory.any_popup_open());
        if !busy && self.updater.success_notice {
            self.updater.success_notice = false;
            self.update_information(
                "update-succeeded",
                "Update Succeeded",
                format!("You are now running {APP_VERSION}."),
            );
            ctx.request_repaint();
            return;
        }
        if !busy && let Some((manual, result)) = self.updater.deferred.take() {
            if manual || preferences.check_updates {
                self.present_update_check(manual, result);
                ctx.request_repaint();
            }
            return;
        }
        if !self.updater.automatic || !self.updater.can_check() || self.updater.deferred.is_some() {
            return;
        }
        if let Some(delay) = self.updater.state.check_delay(
            preferences.check_updates,
            preferences.effective_update_interval_hours(),
            self.updater.checked_this_run,
            self_update::epoch_seconds(),
        ) {
            if delay.is_zero() {
                self.start_update_check(ctx, false);
            } else {
                ctx.request_repaint_after(delay);
            }
        }
    }

    pub(super) fn trigger_manual_update_check(&mut self, ctx: &Context) {
        if self.any_launch_active() {
            self.warn_update_game_running();
        } else if self.updater.can_check() {
            self.updater.deferred = None;
            self.start_update_check(ctx, true);
        }
    }

    fn start_update_check(&mut self, ctx: &Context, manual: bool) {
        self.start_update_check_mode(ctx, manual, false, None);
    }

    #[cfg(target_os = "macos")]
    pub(super) fn trigger_version_picker(&mut self, ctx: &Context) {
        if self.any_launch_active() {
            self.warn_update_game_running();
        } else if self.updater.can_check() {
            self.updater.deferred = None;
            self.start_update_check_mode(ctx, true, true, None);
        }
    }

    pub(crate) fn trigger_cli_version_picker(&mut self, ctx: &Context, options: crate::system::updater_cli::Options) {
        if self.any_launch_active() {
            self.warn_update_game_running();
        } else if self.updater.can_check() {
            self.updater.deferred = None;
            self.start_update_check_mode(ctx, true, true, Some(options));
        } else {
            self.flash = "An update check or installation is already running.".into();
        }
    }

    fn start_update_check_mode(&mut self, ctx: &Context, manual: bool, choose_version: bool, selection: Option<crate::system::updater_cli::Options>) {
        self.updater.check = Some(manual);
        self.updater.checked_this_run = true;
        let cancel = if manual {
            let progress =
                self.begin_active_progress(ctx, "Please wait...", "Checking for updates...");
            progress.set_abortable(true, true);
            progress.cancelled_arc()
        } else {
            Arc::new(AtomicBool::new(false))
        };
        let allow_prereleases = self.updater.state.allow_prereleases;
        let skipped = if manual {
            Vec::new()
        } else {
            self.updater.state.skipped_tags.clone()
        };
        let (tx, worker_ctx) = (self.tx.clone(), ctx.clone());
        if let Err(error) = thread::Builder::new()
            .name("launcher-update-check".into())
            .spawn(move || {
                let result = run_guarded(|| {
                    if let Some(options) = selection {
                        options.picker(&cancel)
                    } else if choose_version {
                        updater::choose_version_cancellable(allow_prereleases, &cancel)
                    } else if manual {
                        updater::check_cancellable(allow_prereleases, &skipped, &cancel)
                    } else {
                        updater::check(allow_prereleases, &skipped)
                    }
                });
                let _ = tx.send(Event::UpdateChecked(result));
                worker_ctx.request_repaint_of(egui::ViewportId::ROOT);
            })
        {
            self.finish_update_check(Err(error.into()));
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }

    pub(super) fn finish_update_check(&mut self, result: Result<Option<AvailableUpdate>>) {
        let Some(manual) = self.updater.check.take() else {
            return;
        };
        if manual {
            let aborted = self
                .active_progress
                .as_ref()
                .is_some_and(|state| state.progress.is_cancelled());
            self.clear_active_progress();
            if aborted {
                self.flash = "Update check aborted.".into();
                return;
            }
        }
        self.updater.state.record_check();
        if let Err(error) = self.updater.state.save(&self.store.root) {
            eprintln!("Could not save launcher update check time: {error:#}");
        }
        if manual || matches!(&result, Ok(Some(_))) {
            self.updater.deferred = Some((manual, result));
        }
    }

    fn present_update_check(&mut self, manual: bool, result: Result<Option<AvailableUpdate>>) {
        match result {
            Ok(Some(update)) => self.dialog = Some(Dialog::UpdateAvailable(Box::new(update))),
            Ok(None) if manual => self.update_information(
                "no-update-available",
                "No Update Available",
                "You are running the latest version.",
            ),
            Err(error) if manual => self.open_message_box(
                MessageBoxSpec::warning(
                    "update-check-error",
                    "Update Check Error",
                    "There was an error checking for launcher updates.",
                )
                .with_details(format!("{error:#}"))
                .with_buttons([MessageButton::ok()])
                .with_default("ok"),
                MessageContinuation::None,
            ),
            _ => {}
        }
    }

    pub(super) fn no_release_selected(&mut self) {
        self.show_error_box("No version selected.", MessageBoxIcon::Critical, "No version was selected.");
    }

    fn render_release_picker(
        &mut self,
        ui: &mut Ui,
        update: &mut AvailableUpdate,
        height: f32,
    ) -> bool {
        let mut selected = None;
        let result = ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
            ui.set_height(height);
            let buttons = egui::TopBottomPanel::bottom("release-picker-footer")
                .show_separator_line(false)
                .show_inside(ui, |ui| dialog_buttons(ui, |ui| {
                    (ui.button(tr("OK")).clicked(), ui.button(tr("Cancel")).clicked())
                })).inner;
            egui::CentralPanel::default().frame(Frame::NONE).show_inside(ui, |ui| {
                ui.label(tr_args("Select a version to install.\n\nCurrently installed version: %1", &[APP_VERSION]));
                let list_h = (ui.available_height() * 0.45).max(50.0);
                let mut rows: Vec<_> = std::iter::once((None, &*update))
                    .chain(update.choices.iter().enumerate().map(|(i, release)| (Some(i), release)))
                    .collect();
                rows.sort_by(|(_, a), (_, b)| b.version.cmp_precedence(&a.version).then_with(|| a.tag.cmp(&b.tag)));
                ui.columns(2, |cols| {
                    cols[0].strong(tr("Version"));
                    cols[1].strong(tr("Published Date"));
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("release-versions")
                    .max_height(list_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (index, release) in rows {
                            ui.push_id(&release.tag, |ui| {
                                ui.columns(2, |cols| {
                                    for (col, label) in cols.iter_mut().zip([&release.tag, &release.timestamp]) {
                                        col.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                        let response = col.add_sized(
                                            [col.available_width(), 22.0],
                                            egui::SelectableLabel::new(index.is_none(), label.as_str()),
                                        );
                                        if response.clicked() {
                                            selected = index;
                                        }
                                    }
                                });
                            });
                        }
                    });
                if let Some(index) = selected {
                    update.select_choice(index);
                }
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt(("picker-notes", &update.tag))
                    .max_height(ui.available_height())
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if update.body.trim().is_empty() {
                            ui.label(tr("No release notes provided."));
                        } else {
                            rich_text::render(ui, &update.body);
                        }
                    });
            });
            buttons
        }).inner;
        if ui.is_sizing_pass() {
            return true;
        }
        match result {
            (_, true) => self.no_release_selected(),
            (true, false) => self.start_update_download(ui.ctx(), update),
            _ => return true,
        }
        false
    }

    pub(super) fn render_update_available(
        &mut self,
        ui: &mut Ui,
        update: &mut AvailableUpdate,
        height: f32,
    ) -> bool {
        if update.selection_mode {
            return self.render_release_picker(ui, update, height);
        }
        let (skip, remind, install) = ui
            .allocate_ui(vec2(ui.available_width(), height), |ui| {
                ui.set_height(height);
                let button_padding = vec2(10.0, 4.0);
                let footer_gap = 8;
                let button_height = (ui.text_style_height(&egui::TextStyle::Button)
                    + 2.0 * button_padding.y)
                    .max(ui.spacing().interact_size.y);
                let actions = egui::TopBottomPanel::bottom("update-available-actions")
                    .exact_height((button_height + f32::from(footer_gap)).ceil())
                    .show_separator_line(false)
                    .frame(Frame::new().inner_margin(Margin {
                        top: footer_gap,
                        ..Margin::ZERO
                    }))
                    .show_inside(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().button_padding = button_padding;
                            let skip = ui.button(tr("Skip This Version")).clicked();
                            let (remind, install) = ui
                                .with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let action = if update.selection_mode || semver::Version::parse(APP_VERSION).is_ok_and(|current| update.version <= current) {
                                        "Install Selected Version"
                                    } else {
                                        "Install Update"
                                    };
                                    let install = ui.add(
                                        egui::Button::new(tr(action))
                                            .stroke(ui.visuals().selection.stroke),
                                    );
                                    let default_enter = !ui.ctx().wants_keyboard_input()
                                        && ui.input_mut(|input| {
                                            input.consume_key(
                                                egui::Modifiers::NONE,
                                                egui::Key::Enter,
                                            )
                                        });
                                    (
                                        ui.button(tr("Remind Me Later")).clicked(),
                                        install.clicked() || default_enter,
                                    )
                                })
                                .inner;
                            (skip, remind, install)
                        })
                        .inner
                    })
                    .inner;

                ui.horizontal_top(|ui| {
                    self.artwork.glyph(ui, "checkupdate", 64.0);
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        if update.selection_mode || semver::Version::parse(APP_VERSION).is_ok_and(|current| update.version <= current) {
                            ui.strong(tr("Choose a launcher version"));
                            ui.label(tr_args("Installed version %1", &[APP_VERSION]));
                        } else {
                            ui.strong(tr_args("A new version of %1 is available!", &[APP_DISPLAY_NAME]));
                            ui.label(tr_args("Version %1 is now available - you have %2 . Would you like to download it now?", &[&update.version.to_string(), APP_VERSION]));
                        }
                        if !update.choices.is_empty() || update.selection_mode {
                            let mut chosen = None;
                            ui.horizontal(|ui| {
                                ui.label(tr("Version:"));
                                egui::ComboBox::from_id_salt("launcher_release_selection")
                                    .selected_text(update.version.to_string())
                                    .show_ui(ui, |ui| {
                                        let _ = ui.selectable_label(true, update.version.to_string());
                                        for (index, alternative) in update.choices.iter().enumerate() {
                                            if ui.selectable_label(false, alternative.version.to_string()).clicked() { chosen = Some(index); }
                                        }
                                    });
                            });
                            if let Some(index) = chosen { update.select_choice(index); }
                        }
                        ui.add_space(8.0);
                        ui.strong(tr("Release Notes:"));
                        Frame::new()
                            .fill(ui.visuals().extreme_bg_color)
                            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                            .inner_margin(8.0)
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt("update-release-notes")
                                    .max_height(ui.available_height())
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        if update.body.trim().is_empty() {
                                            ui.label(tr("No release notes provided."));
                                        } else {
                                            rich_text::render(ui, &update.body);
                                        }
                                    });
                            });
                    });
                });
                actions
            })
            .inner;
        if ui.is_sizing_pass() || !(skip || remind || install) {
            return true;
        }
        self.updater.state.set_skipped(&update.tag, skip);
        if let Err(error) = self.updater.state.save(&self.store.root) {
            self.show_error(error.context("Save launcher update preferences"));
            return false;
        }
        if install {
            self.start_update_download(ui.ctx(), update);
        }
        false
    }

    fn start_update_download(&mut self, ctx: &Context, update: &AvailableUpdate) {
        if self.any_launch_active() {
            self.warn_update_game_running();
            return;
        }
        let url = update.releases_url.to_string();
        let mut install = match UpdateInstall::preflight(update.artifact) {
            Ok(install) => install,
            Err(error) => {
                self.warn_update_install(&url, error);
                return;
            }
        };
        let progress = self.begin_active_progress(
            ctx,
            "Please wait...",
            format!("Downloading {APP_DISPLAY_NAME} {}...", update.version),
        );
        progress.set_abortable(true, true);
        let cancel = progress.cancelled_arc();
        self.updater.download = Some(UpdateDownloadJob {
            version: update.version.to_string(),
            releases_url: url,
            progress: Arc::clone(&progress),
        });
        let (tx, worker_ctx, update) = (self.tx.clone(), ctx.clone(), update.clone());
        if let Err(error) = thread::Builder::new()
            .name("launcher-update-download".into())
            .spawn(move || {
                let result = run_guarded(move || {
                    install.stage_update(&update.version.to_string(), |file| {
                        update.download_with_progress(file, Some(&progress), &cancel, |_, _| {})
                    })?;
                    Ok(install)
                });
                let _ = tx.send(Event::UpdateDownloaded(result));
                worker_ctx.request_repaint_of(egui::ViewportId::ROOT);
            })
        {
            self.finish_update_download(ctx, Err(error.into()));
        }
    }

    pub(super) fn finish_update_download(&mut self, ctx: &Context, result: Result<UpdateInstall>) {
        let Some(job) = self.updater.download.take() else {
            return;
        };
        let aborted = job.progress.is_cancelled()
            || self
                .active_progress
                .as_ref()
                .is_some_and(|state| state.progress.is_cancelled());
        self.clear_active_progress();
        if aborted || ctx.input(|input| input.viewport().close_requested()) {
            if aborted {
                self.flash = "Update download aborted.".into();
            }
            return;
        }
        if self.any_launch_active() {
            self.warn_update_game_running();
            return;
        }
        if let Err(error) =
            result.and_then(|install| self.install_launcher_update(ctx, &job.version, install))
        {
            self.warn_update_install(&job.releases_url, error);
        }
    }

    fn install_launcher_update(
        &mut self,
        ctx: &Context,
        version: &str,
        install: UpdateInstall,
    ) -> Result<()> {
        install.swap()?;
        self.updater.state.pending_result = Some(PendingUpdateResult {
            from_version: APP_VERSION.into(),
            to_version: version.into(),
            old_exe_path: install.backup_path().to_path_buf(),
            succeeded: true,
            error: None,
        });
        let mut released_peer = false;
        let relaunch = (|| -> Result<()> {
            self.updater
                .state
                .save(&self.store.root)
                .context("Save pending launcher update")?;
            self.preferences
                .write(&self.store.root)
                .context("Save launcher settings before restart")?;
            self.last_instance_dirty = None;
            released_peer = self.local_peer.take().is_some();
            install.relaunch(&self.store.root)
        })();
        if let Err(error) = relaunch {
            let rollback = install.rollback();
            let clear_result = if rollback.is_ok() {
                self.updater.state.pending_result = None;
                self.updater
                    .state
                    .save(&self.store.root)
                    .context("Clear pending launcher update")
            } else {
                Ok(())
            };
            let peer_result = if released_peer {
                match crate::local_peer::start(&self.store.root, Vec::new()) {
                    Ok(crate::local_peer::StartPeer::Primary(peer)) => {
                        self.attach_local_peer(peer, ctx);
                        Ok(())
                    }
                    Ok(crate::local_peer::StartPeer::Forwarded(_)) => Err(anyhow::anyhow!(
                        "Another launcher has acquired this data directory"
                    )),
                    Err(error) => Err(error).context("Reacquire launcher single-instance lock"),
                }
            } else {
                Ok(())
            };
            for recovery in [rollback, clear_result, peer_result] {
                if let Err(recovery) = recovery {
                    return Err(error).context(format!("Update recovery failed: {recovery:#}"));
                }
            }
            return Err(error);
        }
        self.updater.exiting = true;
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
        Ok(())
    }

    fn update_information(&mut self, id: &'static str, title: &str, text: impl Into<String>) {
        self.open_message_box(
            MessageBoxSpec::information(id, title, text)
                .with_buttons([MessageButton::ok()])
                .with_default("ok"),
            MessageContinuation::None,
        );
    }

    fn warn_update_game_running(&mut self) {
        self.open_message_box(
            MessageBoxSpec::warning("update-game-running", "Launcher Update", RUNNING)
                .with_buttons([MessageButton::ok()])
                .with_default("ok"),
            MessageContinuation::None,
        );
    }

    fn warn_update_install(&mut self, url: &str, error: anyhow::Error) {
        let description = error.to_string();
        self.open_message_box(
            MessageBoxSpec::warning("update-install-error", "Update Install Error", description)
                .with_details(format!("{error:#}"))
                .with_buttons([
                    MessageButton::custom(
                        "open-releases",
                        "Open Releases Page",
                        MessageButtonRole::Help,
                    ),
                    MessageButton::ok(),
                ])
                .with_default("ok"),
            MessageContinuation::OpenUpdateRelease(url.into()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ctx: &Context, launcher: &mut Launcher, events: Vec<egui::Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            launcher.show_dialog(ctx);
        })
    }

    fn text_position(output: &egui::FullOutput, label: &str) -> Result<Pos2> {
        fn find(shape: &egui::Shape, label: &str) -> Option<Pos2> {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    Some(text.pos + text.galley.size() / 2.0)
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, label)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|shape| find(&shape.shape, label))
            .with_context(|| format!("Missing update dialog text {label:?}"))
    }

    fn click(ctx: &Context, launcher: &mut Launcher, pos: Pos2) {
        let event = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = frame(
            ctx,
            launcher,
            vec![egui::Event::PointerMoved(pos), event(true)],
        );
        let _ = frame(ctx, launcher, vec![event(false)]);
    }

    #[test]
    fn picker_changes_release_notes_keeps_order_and_cancels_without_skipping() -> Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
        launcher.preferences.detach_dialogs = false;
        let mut update = updater::test_update();
        update.selection_mode = true;
        update.timestamp = "2026-10-02".into();
        update.body = "Latest notes".into();
        let mut old = update.clone();
        old.tag = "v99.1.0".into();
        old.version = semver::Version::parse("99.1.0")?;
        old.timestamp = "2026-09-01".into();
        old.body = "Earlier notes".into();
        update.choices.push(old);
        launcher.dialog = Some(Dialog::UpdateAvailable(Box::new(update)));
        frame(&ctx,&mut launcher, vec![]);
        let output = frame(&ctx,&mut launcher, vec![]);
        for label in ["Version", "Published Date", "2026-09-01", "Latest notes", "OK", "Cancel"] {
            text_position(&output,label)?;
        }
        let pos = text_position(&output,"v99.1.0")?;
        click(&ctx,&mut launcher,pos);
        let output = frame(&ctx,&mut launcher, vec![]);
        assert!(text_position(&output,"v99.2.0")?.y < text_position(&output,"v99.1.0")?.y);
        assert!(text_position(&output,"Latest notes").is_err());
        text_position(&output,"Earlier notes")?;
        let Some(Dialog::UpdateAvailable(update)) = &launcher.dialog else {unreachable!()};
        assert_eq!(update.tag, "v99.1.0");
        click(&ctx,&mut launcher,text_position(&output,"Cancel")?);
        assert!(launcher.dialog.is_none() && launcher.updater.download.is_none());
        assert_eq!(launcher.error.as_deref(),Some("No version was selected."));
        assert!(launcher.updater.state.skipped_tags.is_empty());
        Ok(())
    }

    #[test]
    fn update_available_renders_link_and_persists_skip_or_remind() -> Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
        launcher.preferences.detach_dialogs = false;
        let update = updater::test_update();
        for (label, skip) in [("Skip This Version", true), ("Remind Me Later", false)] {
            launcher.dialog = Some(Dialog::UpdateAvailable(Box::new(update.clone())));
            let _ = frame(&ctx, &mut launcher, Vec::new());
            let output = frame(&ctx, &mut launcher, Vec::new());
            text_position(
                &output,
                "A new version of Prism Launcher (Rust) is available!",
            )?;
            text_position(&output, "Release Notes:")?;
            text_position(&output, "launcher startup")?;
            let skip_position = text_position(&output, "Skip This Version")?;
            let remind_position = text_position(&output, "Remind Me Later")?;
            let install_position = text_position(&output, "Install Update")?;
            assert!(skip_position.x < remind_position.x && remind_position.x < install_position.x);
            click(&ctx, &mut launcher, text_position(&output, label)?);
            assert!(launcher.dialog.is_none());
            assert_eq!(
                UpdaterState::load(root.path())?
                    .skipped_tags
                    .contains(&update.tag),
                skip
            );
        }
        Ok(())
    }

    #[test]
    fn update_actions_stay_inside_the_dialog_when_notes_overflow() -> Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
        let mut update = updater::test_update();
        update.body = "A long release note with several details for the launcher.\n\n".repeat(50);

        for size in [vec2(636.0, 352.0), vec2(380.0, 260.0)] {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(Frame::new().inner_margin(Margin::same(14)))
                        .show(ctx, |ui| {
                            let height = ui.available_height();
                            assert!(launcher.render_update_available(ui, &mut update, height));
                        });
                },
            );

            let skip = text_position(&output, "Skip This Version")?;
            let remind = text_position(&output, "Remind Me Later")?;
            let install = text_position(&output, "Install Update")?;
            assert!(skip.x < remind.x && remind.x < install.x);
            for button in [skip, remind, install] {
                assert!((size.y - 36.0..=size.y - 23.0).contains(&button.y));
            }
        }
        Ok(())
    }

    #[test]
    fn update_checks_defer_automatic_results_and_report_manual_outcomes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
        launcher.preferences.detach_dialogs = false;
        launcher.updater.check = Some(false);
        launcher.dialog = Some(Dialog::About(AboutTab::About));
        launcher.finish_update_check(Ok(Some(updater::test_update())));
        launcher.tick_updater(&ctx);
        assert!(matches!(&launcher.dialog, Some(Dialog::About(_))));
        launcher.dialog = None;
        launcher.tick_updater(&ctx);
        assert!(matches!(&launcher.dialog, Some(Dialog::UpdateAvailable(_))));

        launcher.dialog = None;
        for result in [Ok(None), Err(anyhow::anyhow!("test failure"))] {
            launcher.updater.check = Some(false);
            launcher.finish_update_check(result);
            launcher.tick_updater(&ctx);
            assert!(launcher.dialog.is_none());
            assert!(launcher.updater.deferred.is_none());
        }

        launcher.updater.check = Some(true);
        let check_prog = launcher.begin_active_progress(&ctx, "Please wait...", "Checking for updates...");
        launcher.finish_update_check(Ok(None));
        assert!(launcher.active_progress.is_none());
        assert!(check_prog.is_finished());
        launcher.tick_updater(&ctx);
        let _ = frame(&ctx, &mut launcher, Vec::new());
        let output = frame(&ctx, &mut launcher, Vec::new());
        text_position(&output, &message_viewport_title("No Update Available"))?;
        text_position(&output, "You are running the latest version.")?;

        launcher.dialog = None;
        launcher.updater.check = Some(true);
        let err_prog = launcher.begin_active_progress(&ctx, "Please wait...", "Checking for updates...");
        launcher.finish_update_check(Err(anyhow::anyhow!("test failure")));
        assert!(launcher.active_progress.is_none());
        assert!(err_prog.is_finished());
        launcher.tick_updater(&ctx);
        let Some(Dialog::Message(message)) = &launcher.dialog else {
            anyhow::bail!("Missing update error");
        };
        assert_eq!(message.spec.title, "Update Check Error");
        assert_eq!(message.spec.detailed_text.as_deref(), Some("test failure"));

        // Aborted manual check clears active_progress, suppresses error modal, and sets flash.
        launcher.dialog = None;
        launcher.updater.check = Some(true);
        let abort_prog =
            launcher.begin_active_progress(&ctx, "Please wait...", "Checking for updates...");
        abort_prog.abort();
        launcher.finish_update_check(Err(anyhow::anyhow!("Update check cancelled")));
        assert!(launcher.active_progress.is_none());
        assert!(abort_prog.is_finished());
        assert!(launcher.dialog.is_none());
        assert!(launcher.updater.deferred.is_none());
        assert_eq!(launcher.flash, "Update check aborted.");
        Ok(())
    }

    #[test]
    fn update_install_and_check_are_blocked_while_minecraft_is_running() -> Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
        launcher.launcher_cancel = Some(Arc::new(AtomicBool::new(false)));
        launcher.trigger_manual_update_check(&ctx);
        assert!(launcher.updater.check.is_none());
        let Some(Dialog::Message(message)) = &launcher.dialog else {
            anyhow::bail!("Missing running warning");
        };
        assert_eq!(message.spec.id, "update-game-running");
        launcher.start_update_download(&ctx, &updater::test_update());
        assert!(launcher.updater.download.is_none());
        let Some(Dialog::Message(message)) = &launcher.dialog else {
            anyhow::bail!("Missing running warning");
        };
        assert_eq!(message.spec.id, "update-game-running");
        Ok(())
    }
}
