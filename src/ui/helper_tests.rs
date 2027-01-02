use super::*;


#[test]
fn log_sink_is_bounded_and_truncates_long_lines() {
    let sink = LogSink::default();
    for i in 0..(MAX_LOG_LINES * 3) {
        sink.push(format!("line {i}"));
    }
    // Multi-byte characters must never be split when a line is cut.
    sink.push("é".repeat(MAX_LOG_LINE_BYTES));
    let mut drained = VecDeque::new();
    sink.drain_into(&mut drained);
    assert_eq!(drained.len(), MAX_LOG_LINES);
    let last = drained.back().expect("a line was pushed");
    assert!(last.ends_with('…'));
    assert!(last.len() <= MAX_LOG_LINE_BYTES + '…'.len_utf8());
    assert!(last.capacity() <= MAX_LOG_LINE_BYTES + '…'.len_utf8());
    let mut again = VecDeque::new();
    sink.drain_into(&mut again);
    assert!(again.is_empty());
}

#[test]
fn paused_log_sink_preserves_existing_lines_and_resumes_without_backlog() {
    let sink = LogSink::default();
    let producer = sink.clone();
    assert!(producer.push("before pause".into()));
    sink.set_paused(true);
    assert!(sink.paused());
    assert!(!producer.push("while paused".into()));
    assert!(!producer.push("Clipboard copy at: test time".into()));

    let mut visible = VecDeque::new();
    sink.drain_into(&mut visible);
    assert_eq!(visible[0], "before pause");
    assert_eq!(visible.len(), 1);

    sink.set_paused(false);
    assert!(producer.push("after resume".into()));
    sink.drain_into(&mut visible);
    assert_eq!(visible.iter().map(String::as_str).collect::<Vec<_>>(), ["before pause", "after resume"]);
}

#[test]
fn live_log_stops_at_the_limit_and_resumes_after_clear() {
    let sink = LogSink::default();
    sink.set_limits(3, true);
    let mut visible = VecDeque::new();
    sink.push("first".into());
    sink.drain_into(&mut visible);
    for line in ["second", "overflow", "dropped"] {
        sink.push(line.into());
    }
    sink.drain_into(&mut visible);
    assert_eq!(visible.iter().take(2).map(String::as_str).collect::<Vec<_>>(), ["first", "second"]);
    assert!(visible[2].contains("Log history limit reached"));

    sink.clear();
    visible.clear();
    sink.set_limits(2, false);
    for line in ["first", "second", "third"] {
        sink.push(line.into());
        sink.drain_into(&mut visible);
    }
    assert_eq!(visible.into_iter().collect::<Vec<_>>(), ["second", "third"]);
}

#[test]
fn case_insensitive_search_does_not_need_allocation() {
    assert!(contains_ignore_ascii_case("Fabric-Loader 0.15", "fabric"));
    assert!(contains_ignore_ascii_case("anything", ""));
    assert!(!contains_ignore_ascii_case("ab", "abc"));
    assert!(!contains_ignore_ascii_case("", "a"));
}

#[test]
fn disabling_and_enabling_a_resource_never_overwrites_a_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let jar = dir.path().join("mod.jar");
    fs::write(&jar, b"a")?;
    let disabled = set_resource_enabled(&jar, false)?;
    assert_eq!(disabled, dir.path().join("mod.jar.disabled"));
    assert!(!jar.exists());
    assert_eq!(set_resource_enabled(&disabled, false)?, disabled);
    fs::write(&jar, b"b")?;
    assert!(set_resource_enabled(&disabled, true).is_err());
    assert_eq!(fs::read(&jar)?, b"b");
    fs::remove_file(&jar)?;
    assert_eq!(set_resource_enabled(&disabled, true)?, jar);
    Ok(())
}

#[test]
fn log_viewer_only_loads_the_tail_of_huge_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let big = dir.path().join("big.log");
    let line = "x".repeat(99) + "\n";
    let mut data = String::new();
    while (data.len() as u64) < MAX_VIEWED_LOG_BYTES + 10_000 {
        data.push_str(&line);
    }
    fs::write(&big, &data)?;
    let (lines, truncated) = read_log_tail(&big)?;
    assert!(truncated);
    assert!(lines.len() as u64 * 100 <= MAX_VIEWED_LOG_BYTES);
    assert!(lines.iter().all(|line| line.len() == 99), "the partial first line is dropped");

    let small = dir.path().join("small.log");
    fs::write(&small, "a\nb\n")?;
    assert_eq!(read_log_tail(&small)?, (vec!["a".to_owned(), "b".to_owned()], false));
    assert!(read_log_tail(&dir.path().join("missing.log")).is_err());
    Ok(())
}

#[test]
fn a_panicking_worker_becomes_an_error_instead_of_a_hang() {
    let failed: Result<()> = run_guarded(|| panic!("boom"));
    assert!(failed.is_err());
    assert_eq!(run_guarded(|| Ok(3)).expect("no panic"), 3);
}

#[test]
fn lwjgl_is_not_guessed_from_a_string_prefix() {
    assert_eq!(guessed_lwjgl_version("1.2.5"), "2.9.4-nightly-20150209");
    assert_eq!(guessed_lwjgl_version("1.12.2"), "2.9.4-nightly-20150209");
    assert_eq!(guessed_lwjgl_version("1.16.5"), "3.3.1");
    assert_eq!(guessed_lwjgl_version("1.20.1"), "3.4.3");
    assert_eq!(guessed_lwjgl_version("1.21.4"), "3.4.3");
    assert_eq!(guessed_lwjgl_version("26.1"), "3.4.3");
    assert_eq!(guessed_lwjgl_version("b1.7.3"), "2.9.4-nightly-20150209");
}

#[test]
fn test_font_definitions_with_system_cjk() {
    let ctx = egui::Context::default();
    Launcher::configure_fonts(&ctx, "Monospace");
    // Run a dummy frame to trigger font atlas building
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.label("丧尸围城 100 天 军备竞赛");
        });
        ctx.fonts(|fonts| {
            let fonts = fonts.lock();
            let definitions = fonts.fonts.definitions();
            for &(name, ref data) in load_system_cjk_fonts() {
                let registered = &definitions.font_data[name];
                assert_eq!(registered.index, 0);
                assert!(matches!(&registered.font, std::borrow::Cow::Borrowed(bytes)
                    if std::ptr::eq(*bytes, data.as_slice())));
                for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                    assert!(definitions.families[&family].iter().any(|font| font == name));
                }
            }
            for (name, font) in &definitions.font_data {
                if name.starts_with("language:") {
                    assert!(matches!(font.font, std::borrow::Cow::Borrowed(_)));
                }
            }
        });
    });
}

#[test]
fn shared_fallback_font_layout_and_atlas_match_owned_font_data() {
    let context = Context::default();
    Launcher::configure_fonts(&context, "Monospace");
    let mut shared = None;
    let _ = context.run(Default::default(), |ctx| {
        shared = Some(ctx.fonts(|fonts| fonts.lock().fonts.definitions().clone()));
    });
    let shared = shared.unwrap();
    let mut owned = shared.clone();
    for (key, data) in &mut owned.font_data {
        if key.starts_with("language:") || load_system_cjk_fonts().iter().any(|(name, _)| key == name)
            || matches!(key.as_str(), "Segoe UI" | WINDOWS_UI_BOLD | WINDOWS_WELCOME_BOLD)
        {
            assert!(matches!(&data.font, std::borrow::Cow::Borrowed(_)));
            let mut original = egui::FontData::from_owned(data.font.to_vec());
            original.index = data.index;
            original.tweak = data.tweak;
            *data = Arc::new(original);
        }
    }

    let render = |definitions: egui::FontDefinitions| {
        let mut font_ids = vec![FontId::proportional(14.0), FontId::monospace(14.0)];
        for name in [WINDOWS_UI_BOLD, WINDOWS_WELCOME_BOLD] {
            let family = egui::FontFamily::Name(Arc::from(name));
            if definitions.families.contains_key(&family) {
                font_ids.push(FontId::new(14.0, family));
            }
        }
        let context = Context::default();
        context.set_fonts(definitions);
        let mut layouts = Vec::new();
        let output = context.run(Default::default(), |ctx| {
            for font in font_ids.iter().cloned() {
                layouts.push(ctx.fonts(|fonts| fonts.layout_no_wrap(
                    "Minecraft 丧尸围城 한국어 日本語 தமிழ் العربية עברית กขค".to_owned(),
                    font,
                    Color32::WHITE,
                )));
            }
        });
        let atlas: Vec<_> = output.textures_delta.set.into_iter()
            .filter_map(|(_, delta)| match delta.image {
                egui::ImageData::Font(image) => Some(image),
                egui::ImageData::Color(_) => None,
            })
            .collect();
        (layouts, atlas)
    };
    let (shared_layouts, shared_atlas) = render(shared);
    let (owned_layouts, owned_atlas) = render(owned);
    assert_eq!(shared_layouts, owned_layouts);
    assert!(!shared_atlas.is_empty());
    assert!(shared_atlas == owned_atlas, "fallback glyph coverage must be identical");
}

#[cfg(windows)]
#[test]
fn windows_ui_fonts_preserve_the_default_fallback_order() {
    let ctx = Context::default();
    Launcher::configure_fonts(&ctx, "Monospace");
    let defaults = egui::FontDefinitions::default();
    let directory = windows_fonts_dir();
    let has_regular = fs::File::open(directory.join("segoeui.ttf")).is_ok();
    let has_bold = fs::File::open(directory.join("tahomabd.ttf")).is_ok();
    let _ = ctx.run(Default::default(), |ctx| {
        ctx.fonts(|fonts| {
            let fonts = fonts.lock();
            let definitions = fonts.fonts.definitions();
            let proportional = &definitions.families[&egui::FontFamily::Proportional];
            if has_regular {
                assert_eq!(proportional.first().map(String::as_str), Some("Segoe UI"));
            }
            let stock = &defaults.families[&egui::FontFamily::Proportional];
            assert!(proportional[usize::from(has_regular)..].starts_with(stock));
            let monospace = &definitions.families[&egui::FontFamily::Monospace];
            assert!(monospace.starts_with(&defaults.families[&egui::FontFamily::Monospace]));
            if has_bold {
                let bold = &definitions.families[&egui::FontFamily::Name(Arc::from(WINDOWS_WELCOME_BOLD))];
                assert_eq!(bold[0], WINDOWS_WELCOME_BOLD);
                assert_eq!(&bold[1..], proportional);
            }
        });
    });
}

#[test]
fn preferences_http_config_maps_proxy_and_timeout() {
    let default_cfg = Preferences::default().http_config();
    assert_eq!(default_cfg.proxy_mode, crate::system::http::ProxyMode::None);
    assert_eq!(default_cfg.timeout_secs, 15);

    let http_prefs = Preferences {
        proxy_type: "HTTP".into(),
        proxy_addr: " 127.0.0.1 ".into(),
        proxy_port: 8888,
        proxy_user: "alice".into(),
        proxy_pass: "secret".into(),
        request_timeout_secs: 45,
        ..Default::default()
    };
    let http_cfg = http_prefs.http_config();
    assert_eq!(http_cfg.proxy_mode, crate::system::http::ProxyMode::Http);
    assert_eq!(http_cfg.proxy_addr, "127.0.0.1");
    assert_eq!(http_cfg.proxy_port, 8888);
    assert_eq!(http_cfg.proxy_user, "alice");
    assert_eq!(http_cfg.proxy_pass, "secret");
    assert_eq!(http_cfg.timeout_secs, 45);
}

#[test]
fn log_sink_revision_advances_after_ring_saturation() {
    let sink = LogSink::default();
    let mut log = VecDeque::new();
    let mut log_revision = 0;

    for i in 0..MAX_LOG_LINES {
        assert_eq!(sink.push(format!("[INFO] line {i}")), i == 0);
    }
    if let Some(rev) = sink.drain_into(&mut log) {
        log_revision = rev;
    }
    assert_eq!(log.len(), MAX_LOG_LINES);
    let saturated_rev = sink.revision();
    assert_eq!(log_revision, saturated_rev);

    // Push past MAX_LOG_LINES saturation: length stays 2000, revision must advance.
    assert!(sink.push("[ERROR] saturated line".into()));
    let after_saturated_push = sink.revision();
    assert!(after_saturated_push > saturated_rev);

    if let Some(rev) = sink.drain_into(&mut log) {
        log_revision = rev;
    }
    assert_eq!(log.len(), MAX_LOG_LINES);
    assert_eq!(log_revision, after_saturated_push);
    assert_eq!(log.back().map(String::as_str), Some("[ERROR] saturated line"));

    sink.clear();
    assert!(sink.revision() > after_saturated_push);
}

#[cfg(test)]
impl Launcher {
    pub(crate) fn test_seed_minecraft_owner(&mut self) {
        let account = Account {
            id: "ownership-test-account".into(),
            account_type: auth::AccountType::Msa,
            entitlement: auth::MinecraftEntitlement {
                owns_minecraft: true,
                can_play_minecraft: true,
                validity: auth::Validity::Certain,
            },
            ..Default::default()
        };
        self.account_states.insert(account.id.clone(), AccountRuntimeState {
            state: auth::AccountState::Online,
            validity: auth::Validity::Certain,
            ..Default::default()
        });
        self.accounts.push(account);
    }

    pub(crate) fn test_launch_started(&self) -> bool {
        self.launcher_cancel.is_some()
    }

    pub(crate) fn test_has_dialog_or_error(&self) -> bool {
        self.dialog.is_some() || self.error.is_some()
    }

    pub(crate) fn test_cancel_and_wait_launch(&mut self) {
        let Some(cancel) = self.launcher_cancel.take() else {
            return;
        };
        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        while let Ok(event) = self.rx.recv_timeout(std::time::Duration::from_secs(5)) {
            if matches!(event, Event::Exited(_, _)) {
                break;
            }
        }
        self.clear_active_progress();
    }
}

#[test]
fn detached_viewport_restores_once_and_never_echoes_live_geometry() {
    let ctx = Context::default();
    let id = egui::ViewportId::from_hash_of("detached-test");
    let builder = || egui::ViewportBuilder::default()
        .with_inner_size([1008.0, 746.0])
        .with_min_inner_size([680.0, 480.0])
        .with_resizable(true);
    let mut saved = NativeWindowState::default();
    let mut current = NativeWindowState::detached_viewport(&ctx, id, builder(), None);
    assert_eq!(current.inner_size, Some(vec2(1008.0, 746.0)));
    for (scale, maximized) in [(1.25, false), (1.5, false), (1.5, true), (1.25, false)] {
        let rect = egui::Rect::from_min_size(pos2(92.0, 115.0), vec2(1201.0, 871.0)) / scale;
        let info = egui::ViewportInfo {
            inner_rect: Some(rect),
            outer_rect: Some(rect.expand(6.0)),
            native_pixels_per_point: Some(scale),
            maximized: Some(maximized),
            ..Default::default()
        };
        saved.capture(&info);
        let mut input = egui::RawInput::default();
        input.viewports.insert(id, info);
        let _ = ctx.run(input, |ctx| {
            let next = NativeWindowState::detached_viewport(ctx, id, builder(), Some(&saved));
            let (commands, recreate) = current.patch(next);
            assert!(!recreate);
            assert!(commands.is_empty(), "Live geometry produced {commands:?}");
        });
    }
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        let reopened = NativeWindowState::detached_viewport(ctx, id, builder(), Some(&saved));
        assert_eq!(reopened.inner_size, Some(saved.restored.unwrap().size.into()));
        assert_eq!(reopened.maximized, Some(false));
    });
}

#[test]
fn native_geometry_keeps_the_last_restored_rectangle_through_maximize() {
    let mut state = NativeWindowState::default();
    let restored = egui::Rect::from_min_size(pos2(100.0, 80.0), vec2(750.0, 540.0));
    state.capture(&egui::ViewportInfo {
        inner_rect: Some(restored), outer_rect: Some(restored.expand(8.0)), maximized: Some(false),
        ..Default::default()
    });
    let geometry = state.restored.unwrap();
    assert_eq!(geometry.size, [750.0, 540.0]);
    let expanded = egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1900.0, 1000.0));
    state.capture(&egui::ViewportInfo {
        inner_rect: Some(expanded), outer_rect: Some(expanded), maximized: Some(true),
        ..Default::default()
    });
    assert!(state.maximized);
    assert_eq!(state.restored, Some(geometry));
    assert_eq!(state.apply(egui::ViewportBuilder::default()).inner_size, Some(vec2(750.0, 540.0)));
}

#[test]
fn standalone_startup_does_not_replace_main_window_geometry() -> Result<()> {
    let root = tempfile::tempdir()?;
    let context = Context::default();
    let mut launcher = Launcher::new_with_context(&context, Store::new(root.path().to_owned())?);
    let saved = NativeWindowState {
        restored: Some(ConsoleWindowGeometry { size: [920.0, 700.0], position: [80.0, 80.0] }),
        maximized: false,
    };
    launcher.preferences.native_windows.insert("main".into(), saved);
    launcher.preferences.write(root.path())?;
    launcher.begin_standalone_startup(&context, true, Arc::new(std::sync::atomic::AtomicI32::new(0)));

    let mut sink_window = egui::RawInput::default();
    let rect = egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1.33, 1.33));
    let viewport = sink_window.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
    viewport.inner_rect = Some(rect);
    viewport.outer_rect = Some(rect);
    let _ = context.run(sink_window.clone(), |ctx| launcher.capture_main_window(ctx));
    assert_eq!(launcher.preferences.native_windows["main"], saved);

    let revealed = context.run(sink_window.clone(), |ctx| launcher.reveal_main_window(ctx));
    assert!(revealed.viewport_output[&egui::ViewportId::ROOT].commands.iter().any(|command| {
        matches!(command, egui::ViewportCommand::InnerSize(size) if *size == vec2(920.0, 700.0))
    }));
    let _ = context.run(sink_window, |ctx| launcher.capture_main_window(ctx));
    assert_eq!(launcher.preferences.native_windows["main"], saved);
    Ok(())
}

#[test]
fn initial_geometry_reuses_store_settings_and_ui_reads_intervening_edits() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut preferences = Preferences::default();
    preferences.native_windows.insert("main".into(), NativeWindowState {
        restored: Some(ConsoleWindowGeometry { size: [920.0, 700.0], position: [80.0, 80.0] }),
        maximized: true,
    });
    preferences.write(root.path())?;
    let (store, saved) = Store::open_with_settings(root.path().to_owned())?;
    let original = restore_main_window(root.path());
    preferences.native_windows.clear();
    preferences.console_max_lines = 1234;
    preferences.write(root.path())?;
    let initial = initial_main_window(root.path(), saved);
    assert_eq!(initial.inner_size, Some(vec2(920.0, 700.0)));
    assert_eq!(initial.position, original.position);
    assert_eq!(initial.maximized, Some(true));
    let launcher = Launcher::new_with_context(&Context::default(), store);
    assert_eq!(launcher.preferences.console_max_lines, 1234);
    assert!(!launcher.preferences.native_windows.contains_key("main"));
    Ok(())
}

#[test]
fn startup_geometry_falls_back_without_hiding_settings_errors() -> Result<()> {
    let root = tempfile::tempdir()?;
    for contents in [
        "{",
        r#"{"native_windows":{"main":{"maximized":true}},"console_max_lines":"wrong"}"#,
    ] {
        fs::write(Preferences::file_path(root.path()), contents)?;
        let (store, saved) = Store::open_with_settings(root.path().to_owned())?;
        let initial = initial_main_window(root.path(), saved);
        assert_eq!(initial.inner_size, default_main_window().inner_size);
        assert_eq!(initial.maximized, None);
        let launcher = Launcher::new_with_context(&Context::default(), store);
        assert!(launcher.error.is_some());
        assert_eq!(fs::read_to_string(Preferences::file_path(root.path()))?, contents);
    }
    Ok(())
}

#[test]
fn normal_startup_recovers_from_saved_standalone_window_size() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut prefs = Preferences::default();
    prefs.native_windows.insert("main".into(), NativeWindowState {
        restored: Some(ConsoleWindowGeometry { size: [1.33, 1.33], position: [80.0, 80.0] }),
        maximized: false,
    });
    prefs.write(root.path())?;
    let restored = restore_main_window(root.path());
    assert_eq!(restored.inner_size, Some(vec2(800.0, 600.0)));
    assert_eq!(restored.min_inner_size, Some(MAIN_WINDOW_MIN_SIZE.into()));
    assert_eq!(restored.position, None);
    Ok(())
}

#[test]
fn saving_an_instances_folder_switches_the_store_and_survives_restart() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::new(temp.path().to_owned())?;
    let former = store.create("Old instance", "", "1.21.1", "grass")?;
    let context = Context::default();
    let mut launcher = Launcher::new_with_context(&context, store);
    launcher.settings_backup = Some(launcher.preferences.clone());
    launcher.preferences.instances_folder = "other instances".into();
    assert!(launcher.apply_settings_changes());
    assert!(launcher.instances.is_empty());
    assert!(former.path.is_dir());
    let added = launcher.store.create("New instance", "", "1.21.1", "grass")?;
    let restarted = Store::new(temp.path().to_owned())?;
    assert_eq!(restarted.instances_dir(), added.path.parent().unwrap());
    assert_eq!(restarted.list()?[0].id, added.id);
    Ok(())
}

#[test]
fn instance_grid_movement_preserves_the_column_across_short_rows() {
    use egui::Key;
    let rows: &[&[usize]] = &[&[0, 1, 2], &[3], &[4, 5, 6]];
    let mut column = None;
    assert_eq!(grid_move(rows, Some(2), &mut column, Key::ArrowDown), Some(3));
    assert_eq!(grid_move(rows, Some(3), &mut column, Key::ArrowDown), Some(6));
    assert_eq!(grid_move(rows, Some(6), &mut column, Key::Home), Some(4));
    assert_eq!(grid_move(rows, Some(4), &mut column, Key::ArrowLeft), Some(3));
    assert_eq!(grid_move(rows, Some(3), &mut column, Key::ArrowLeft), Some(2));
}

#[test]
fn closing_detached_settings_applies_preference_changes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let context = Context::default();
    let mut launcher = Launcher::new_with_context(&context, store);
    launcher.settings_backup = Some(launcher.preferences.clone());
    launcher.preferences.show_menu_bar = !launcher.preferences.show_menu_bar;
    let mut dialog = Dialog::Settings(SettingPage::General);
    assert!(!launcher.handle_detached_dialog_close(&context, &mut dialog));
    assert!(launcher.settings_backup.is_none());
    assert_eq!(Preferences::read(root.path())?.show_menu_bar, launcher.preferences.show_menu_bar);
    Ok(())
}

#[test]
fn launch_reloads_the_profile_and_rejects_a_disabled_minecraft_component() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::new(temp.path().to_owned())?;
    let instance = store.create("Broken Launch", "", "1.21.1", "grass")?;
    let account = auth::add_offline(temp.path(), "LocalPlayer")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.test_seed_minecraft_owner();
    launcher.preferences.active_account = account.uuid;
    let pack = instance.path.join("mmc-pack.json");
    fs::write(&pack, r#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.20.1"}]}"#)?;
    assert_eq!(launcher.store.refresh_for_launch(&instance)?.version, "1.20.1");
    fs::write(&pack, r#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.20.1","disabled":true}]}"#)?;
    launcher.launch(&ctx, instance.clone());
    assert!(launcher.error.as_deref().is_some_and(|error| error.contains("Enable a Minecraft component")));
    assert!(!launcher.test_launch_started());

    launcher.error = None;
    launcher.dispatch_startup_launch(&ctx, commandline::LaunchIntent {
        instance_id: instance.id,
        target: None,
        profile: None,
        offline_name: Some("LocalPlayer".into()),
    }, false);
    assert!(launcher.error.as_deref().is_some_and(|error| error.contains("Enable a Minecraft component")));
    assert!(!launcher.test_launch_started());
    Ok(())
}

#[test]
fn offline_ownership_ignores_offline_and_failed_microsoft_states() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::new(dir.path().to_owned())?;
    auth::add_offline(dir.path(), "LocalPlayer")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    assert!(!launcher.has_minecraft_owner());
    launcher.test_seed_minecraft_owner();
    for (state, expected) in [
        (auth::AccountState::Online, true),
        (auth::AccountState::Offline, true),
        (auth::AccountState::Expired, false),
        (auth::AccountState::Gone, false),
        (auth::AccountState::Errored, false),
        (auth::AccountState::Disabled, false),
    ] {
        launcher.account_states.get_mut("ownership-test-account").unwrap().state = state;
        assert_eq!(launcher.has_minecraft_owner(), expected, "{state:?}");
    }
    Ok(())
}

#[test]
fn resolves_offline_and_demo_launch_identities_cleanly() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::new(dir.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);

    assert!(launcher.resolve_launch_account(None, LaunchSessionMode::Normal)?.is_none());
    assert!(
        launcher
            .resolve_launch_account(None, LaunchSessionMode::Offline(Some(String::new())))?
            .is_none()
    );
    assert!(
        launcher
            .resolve_launch_account(None, LaunchSessionMode::Offline(Some("Bad\nName".into())))
            .is_err()
    );

    let offline = launcher
        .resolve_launch_account(None, LaunchSessionMode::Offline(Some("Player".into())))?
        .expect("explicit offline player name");
    assert!(matches!(
        offline,
        ResolvedLaunchAccount::Temporary { ref session, demo: false }
        if session.username == "Player" && session.uuid == auth::offline_session("Player").uuid
    ));

    let demo = launcher
        .resolve_launch_account(None, LaunchSessionMode::Demo("DemoUser".into()))?
        .expect("demo identity");
    assert!(matches!(
        demo,
        ResolvedLaunchAccount::Temporary { ref session, demo: true }
        if session.username == "DemoUser"
    ));

    let saved = auth::add_offline(dir.path(), "SavedAccount")?;
    launcher.accounts = vec![saved.clone()];
    launcher.preferences.active_account = saved.uuid.clone();

    let overridden = launcher
        .resolve_launch_account(None, LaunchSessionMode::Offline(Some("OverridePlayer".into())))?
        .expect("offline name overrides active account");
    assert!(matches!(
        overridden,
        ResolvedLaunchAccount::Temporary { ref session, demo: false }
        if session.username == "OverridePlayer"
    ));

    let fallback = launcher
        .resolve_launch_account(None, LaunchSessionMode::Offline(Some(String::new())))?
        .expect("empty offline name falls back to active account");
    assert!(matches!(
        fallback,
        ResolvedLaunchAccount::Stored { ref uuid, .. } if uuid == &saved.uuid
    ));

    assert!(
        launcher
            .resolve_launch_account(Some("Missing"), LaunchSessionMode::Offline(Some("Player".into())))
            .is_err()
    );
    Ok(())
}

#[test]
fn explicit_launch_profile_prefers_a_saved_account_key_to_a_username() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(dir.path().to_owned())?);
    let chosen = auth::add_offline(dir.path(), "SharedName")?;
    let same_name = auth::Account { username: chosen.username.clone(), uuid: "other".into(), ..Default::default() };
    let matching_name = auth::Account { username: chosen.uuid.clone(), uuid: "also-other".into(), ..Default::default() };
    launcher.accounts = vec![same_name, matching_name, chosen.clone()];

    let account = launcher.resolve_launch_account(Some(chosen.account_key()), LaunchSessionMode::Normal)?;
    assert!(matches!(account, Some(ResolvedLaunchAccount::Stored { uuid, .. }) if uuid == chosen.uuid));
    let by_name = launcher.resolve_launch_account(Some("SharedName"), LaunchSessionMode::Normal)?;
    assert!(matches!(by_name, Some(ResolvedLaunchAccount::Stored { uuid, .. }) if uuid == "other"));
    Ok(())
}

#[test]
fn detached_dialog_close_prioritizes_error_then_icon_picker_then_close() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(dir.path().to_owned())?);
    let draft = IconPickerDraft::new(IconLibrary::read(dir.path().to_owned())?, "grass".into());
    let mut dialog = Dialog::New(Box::new(NewForm {
        icon_picker: Some(draft),
        ..Default::default()
    }));

    launcher.error = Some("Boom".into());
    assert!(launcher.handle_detached_dialog_close(&ctx, &mut dialog));
    assert!(launcher.error.is_none());
    assert!(dialog.is_picking_icon());

    assert!(launcher.handle_detached_dialog_close(&ctx, &mut dialog));
    assert!(!dialog.is_picking_icon());

    assert!(!launcher.handle_detached_dialog_close(&ctx, &mut dialog));
    Ok(())
}

#[test]
fn launch_settings_uses_platform_default_java_executable() -> Result<()> {
    let settings = Preferences::default().launch_settings();
    assert_eq!(settings.java, crate::minecraft::DEFAULT_JAVA_EXECUTABLE);
    if cfg!(windows) {
        assert_eq!(settings.java, "javaw");
        let temp = tempfile::tempdir()?;
        let both = temp.path().join("both");
        let only_java = temp.path().join("only_java");
        fs::create_dir_all(&both)?;
        fs::create_dir_all(&only_java)?;
        let both_java = both.join("java.exe");
        let both_javaw = both.join("javaw.exe");
        fs::write(&both_java, b"java")?;
        fs::write(&both_javaw, b"javaw")?;
        fs::write(only_java.join("java.exe"), b"java")?;

        assert_eq!(
            crate::minecraft::java_executable_with_path(&settings.java, Some(both.as_os_str()))?,
            both_javaw.canonicalize()?
        );
        let mixed = std::env::join_paths([&only_java, &both])?;
        assert_eq!(
            crate::minecraft::java_executable_with_path(&settings.java, Some(&mixed))?,
            Path::new("java")
        );
    } else {
        assert_eq!(settings.java, "java");
    }
    Ok(())
}

#[test]
fn theme_registry_and_context_apply_all_builtin_and_custom_palettes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let custom_dir = root.path().join("themes").join("prism_test");
    fs::create_dir_all(&custom_dir)?;
    fs::write(
        custom_dir.join("theme.json"),
        r##"{
            "name": "Prism Test",
            "widgets": "Fusion",
            "colors": {
                "Window": "#101820",
                "Base": "#0c1218",
                "Highlight": "#fee715",
                "HighlightedText": "#101820"
            }
        }"##,
    )?;

    let ctx = egui::Context::default();
    let store = Store::new(root.path().to_path_buf())?;
    let mut launcher = Launcher::new_with_context(&ctx, store);

    for (theme_name, expected_win, expected_base, expected_hi) in [
        (
            "Dark",
            Color32::from_rgb(49, 49, 49),
            Color32::from_rgb(34, 34, 34),
            Color32::from_rgb(150, 219, 89),
        ),
        (
            "Bright",
            Color32::WHITE,
            Color32::from_rgb(250, 250, 250),
            Color32::from_rgb(137, 207, 84),
        ),
        (
            "Windows Vista",
            Color32::from_rgb(240, 240, 240),
            Color32::WHITE,
            Color32::from_rgb(0, 120, 215),
        ),
        (
            "Windows 9x",
            Color32::from_rgb(212, 208, 200),
            Color32::WHITE,
            Color32::from_rgb(10, 36, 106),
        ),
        (
            "Prism Test",
            Color32::from_rgb(16, 24, 32),
            Color32::from_rgb(12, 18, 24),
            Color32::from_rgb(254, 231, 21),
        ),
    ] {
        launcher.preferences.theme_name = theme_name.into();
        let os_dark = launcher.os_dark_mode(&ctx);
        launcher.apply_theme(&ctx);
        let active = super::theme::ResolvedTheme::from_ctx(&ctx);
        if theme_name == "Windows Vista" && !cfg!(windows) {
            assert!(launcher.theme_registry.canonical_id(theme_name).is_none());
            let system = super::theme::ResolvedTheme::system(os_dark);
            assert_eq!(active.id, system.id);
            assert_eq!(active.active.window, system.active.window);
            assert_eq!(active.active.base, system.active.base);
            assert_eq!(active.active.highlight, system.active.highlight);
            continue;
        }
        assert!(launcher.theme_registry.canonical_id(theme_name).is_some());
        assert_eq!(active.active.window, expected_win, "theme {theme_name}");
        assert_eq!(active.active.base, expected_base, "theme {theme_name}");
        assert_eq!(active.active.highlight, expected_hi, "theme {theme_name}");
    }
    Ok(())
}
