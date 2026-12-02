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
    Launcher::configure_fonts(&ctx);
    // Run a dummy frame to trigger font atlas building
    let _ = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.label("丧尸围城 100 天 军备竞赛");
        });
    });
}

#[cfg(windows)]
#[test]
fn windows_ui_fonts_preserve_the_default_fallback_order() {
    let ctx = Context::default();
    Launcher::configure_fonts(&ctx);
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
    assert_eq!(default_cfg.proxy_mode, crate::system::http::ProxyMode::System);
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
fn editor_io_cache_prunes_stale_entries_without_dropping_fresh_ones() {
    let now = Instant::now();
    let stale_at = now - (IO_CACHE_TTL * 10) - Duration::from_millis(1);
    let fresh_at = now - Duration::from_secs(1);

    let mut cache = EditorIoCache::default();
    cache.listings.insert(
        "stale_mods".into(),
        FolderListing {
            instance: PathBuf::from("inst"),
            path: PathBuf::from("inst/.minecraft/mods"),
            entries: Arc::new(Vec::new()),
            at: stale_at,
        },
    );
    cache.listings.insert(
        "fresh_saves".into(),
        FolderListing {
            instance: PathBuf::from("inst"),
            path: PathBuf::from("inst/.minecraft/saves"),
            entries: Arc::new(Vec::new()),
            at: fresh_at,
        },
    );
    cache.components = Some(CachedComponents {
        instance: PathBuf::from("inst"),
        at: stale_at,
        value: vec![("Minecraft".into(), "1.21.1".into())],
    });
    cache.loader = Some(CachedLoader {
        instance: PathBuf::from("inst"),
        at: fresh_at,
        value: Ok((true, Some("fabric"))),
    });

    cache.prune_stale(now);

    assert!(!cache.listings.contains_key("stale_mods"));
    assert!(cache.listings.contains_key("fresh_saves"));
    assert!(cache.components.is_none());
    assert!(cache.loader.is_some());

    // Stale loader is also pruned while fresh components are preserved.
    cache.components = Some(CachedComponents {
        instance: PathBuf::from("inst"),
        at: fresh_at,
        value: vec![("Minecraft".into(), "1.21.1".into())],
    });
    cache.loader = Some(CachedLoader {
        instance: PathBuf::from("inst"),
        at: stale_at,
        value: Ok((false, None)),
    });
    cache.prune_stale(now);
    assert!(cache.components.is_some());
    assert!(cache.loader.is_none());
}

#[test]
fn log_sink_revision_advances_after_ring_saturation() {
    let sink = LogSink::default();
    let mut log = VecDeque::new();
    let mut log_revision = 0;

    for i in 0..MAX_LOG_LINES {
        assert!(sink.push(format!("[INFO] line {i}")));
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
    }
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
        ResolvedLaunchAccount::Stored { ref uuid } if uuid == &saved.uuid
    ));

    assert!(
        launcher
            .resolve_launch_account(Some("Missing"), LaunchSessionMode::Offline(Some("Player".into())))
            .is_err()
    );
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
        launcher.apply_theme(&ctx);
        let active = super::theme::ResolvedTheme::from_ctx(&ctx);
        assert_eq!(active.active.window, expected_win, "theme {theme_name}");
        assert_eq!(active.active.base, expected_base, "theme {theme_name}");
        assert_eq!(active.active.highlight, expected_hi, "theme {theme_name}");
    }
    Ok(())
}
