use super::*;
use crate::modrinth;
use eframe::App;
use egui::containers::panel::PanelState;

#[test]
fn offscreen_tiles_keep_keyboard_scroll_and_accessible_menus() -> Result<()> {
    use egui::accesskit::{Action, ActionRequest, HasPopup, Role};

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    for n in 0..8 {
        store.create(&format!("Tile {n}"), "", "1.21.1", "default")?;
    }
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(180.0, 190.0));
    let draw = |launcher: &mut Launcher, events| {
        ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.instance_grid(ui));
        }).platform_output.accesskit_update.expect("AccessKit tree")
    };
    let last = launcher.instances[7].id.clone();
    let tile = Id::new(("instance_tile", &last));
    let initial = draw(&mut launcher, vec![]);
    assert!(!screen.intersects(ctx.read_response(tile).context("Last tile")?.rect));
    let (target, item) = accessibility_node(&initial, Role::ListItem, "Tile 7")?;
    assert_eq!(item.has_popup(), Some(HasPopup::Menu));
    assert_eq!(item.is_expanded(), Some(false));
    assert_eq!(item.description(), Some("Minecraft 1.21.1"));
    draw(&mut launcher, vec![egui::Event::AccessKitActionRequest(ActionRequest {
        target, action: Action::ShowContextMenu, data: None,
    })]);
    let opened = draw(&mut launcher, vec![]);
    accessibility_node(&opened, Role::MenuItem, "Rename")?;
    assert_eq!(launcher.selected.as_ref(), Some(&last));
    draw(&mut launcher, vec![group_dialog_key(egui::Key::Escape, true)]);
    draw(&mut launcher, vec![group_dialog_key(egui::Key::Escape, false)]);
    launcher.select(launcher.instances[6].id.clone());
    draw(&mut launcher, vec![group_dialog_key(egui::Key::ArrowDown, true)]);
    assert_eq!(launcher.selected.as_ref(), Some(&last));
    for _ in 0..30 {
        draw(&mut launcher, vec![]);
    }
    let response = ctx.read_response(tile).context("Scrolled tile")?;
    assert!(response.has_focus());
    assert!(screen.contains(response.rect.center()));
    Ok(())
}

#[test]
fn accesskit_exposes_instance_grid_selection_and_context_actions() -> Result<()> {
    use egui::accesskit::{Action, ActionRequest, Live, Role};

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let first = store.create("First", "Mine", "1.20.1", "default")?;
    let second = store.create("Second", "Mine", "1.21.1", "default")?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.select(first.id);
    let draw = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(720.0, 500.0))),
            events,
            ..Default::default()
        }, |ctx| {
            egui::TopBottomPanel::bottom("accessibility_footer").show(ctx, |ui| launcher.footer(ui));
            egui::CentralPanel::default().show(ctx, |ui| launcher.instance_grid(ui));
        }).platform_output.accesskit_update.expect("AccessKit tree")
    };
    let action = |target, action| egui::Event::AccessKitActionRequest(ActionRequest { action, target, data: None });
    let initial = draw(&mut launcher, vec![]);
    let (_, grid) = accessibility_node(&initial, Role::Grid, "Instances")?;
    assert_eq!(grid.row_count(), Some(1));
    assert_eq!(grid.column_count(), Some(2));
    accessibility_node(&initial, Role::RowGroup, "Mine")?;
    let (group, heading) = accessibility_node(&initial, Role::DisclosureTriangle, "Mine")?;
    assert_eq!(heading.is_expanded(), Some(true));
    let (_, first_item) = accessibility_node(&initial, Role::ListItem, "First")?;
    let (second_id, second_item) = accessibility_node(&initial, Role::ListItem, "Second")?;
    assert_eq!(first_item.is_selected(), Some(true));
    assert_eq!(second_item.is_selected(), Some(false));
    let (_, second_cell) = initial.nodes.iter().find(|(_, node)| {
        node.role() == Role::Cell && node.children().contains(&second_id)
    }).context("Second instance has no accessible grid cell")?;
    assert_eq!(second_cell.row_index(), Some(0));
    assert_eq!(second_cell.column_index(), Some(1));
    assert!(initial.nodes.iter().any(|(_, node)| node.role() == Role::Status && node.live() == Some(Live::Polite)));

    draw(&mut launcher, vec![action(second_id, Action::ShowContextMenu)]);
    let opened = draw(&mut launcher, vec![]);
    assert_eq!(launcher.selected.as_ref(), Some(&second.id));
    accessibility_node(&opened, Role::MenuItem, "Rename")?;
    assert!(accessibility_node(&opened, Role::MenuItem, "Kill")?.1.is_disabled());
    draw(&mut launcher, vec![group_dialog_key(egui::Key::Escape, true)]);
    let closed = draw(&mut launcher, vec![group_dialog_key(egui::Key::Escape, false)]);
    assert!(accessibility_node(&closed, Role::MenuItem, "Rename").is_err());

    draw(&mut launcher, vec![action(group, Action::Collapse)]);
    let collapsed = draw(&mut launcher, vec![]);
    assert_eq!(accessibility_node(&collapsed, Role::DisclosureTriangle, "Mine")?.1.is_expanded(), Some(false));
    assert!(accessibility_node(&collapsed, Role::ListItem, "Second").is_err());
    draw(&mut launcher, vec![action(group, Action::Expand)]);
    let expanded = draw(&mut launcher, vec![]);
    // A collapsed group clears the sidebar. Expanding must not silently select the old tile.
    assert!(launcher.selected.is_none());
    assert_eq!(accessibility_node(&expanded, Role::ListItem, "Second")?.1.is_selected(), Some(false));
    Ok(())
}

#[test]
fn accesskit_exposes_settings_pages_tabs_language_and_spin_buttons() -> Result<()> {
    use egui::accesskit::{Action, ActionRequest, Role};

    let root = tempfile::tempdir()?;
    write_translation_index_fixture(root.path())?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let render = |launcher: &mut Launcher, page: &mut SettingPage, events| {
        ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(960.0, 730.0))),
            events,
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.settings(ui, page, 720.0));
        }).platform_output.accesskit_update.expect("AccessKit tree")
    };
    let action = |target| egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::Click, target, data: None,
    });
    let mut page = SettingPage::General;
    let general = render(&mut launcher, &mut page, vec![]);
    assert_eq!(accessibility_node(&general, Role::Tab, "General")?.1.is_selected(), Some(true));
    accessibility_node(&general, Role::Group, "Folders")?;
    let (language, _) = accessibility_node(&general, Role::Tab, "Language")?;
    let (increase, _) = accessibility_node(&general, Role::Button, "Increase Log history limit")?;
    launcher.preferences.console_max_lines = 100_000;
    render(&mut launcher, &mut page, vec![action(increase)]);
    assert_eq!(launcher.preferences.console_max_lines, 110_000);
    launcher.preferences.check_updates = false;
    launcher.preferences.set_update_interval_hours(0);
    let manual = render(&mut launcher, &mut page, vec![]);
    let (increase, _) = accessibility_node(&manual, Role::Button, "Increase Update interval")?;
    render(&mut launcher, &mut page, vec![action(increase)]);
    assert_eq!(launcher.preferences.effective_update_interval_hours(), 1);
    assert!(!launcher.preferences.check_updates);
    render(&mut launcher, &mut page, vec![action(language)]);
    let languages = render(&mut launcher, &mut page, vec![]);
    assert_eq!(accessibility_node(&languages, Role::Tab, "Language")?.1.is_selected(), Some(true));
    render(&mut launcher, &mut page, vec![group_dialog_key(egui::Key::ArrowDown, true)]);
    let appearance = render(&mut launcher, &mut page, vec![group_dialog_key(egui::Key::ArrowDown, false)]);
    assert_eq!(accessibility_node(&appearance, Role::Tab, "Appearance")?.1.is_selected(), Some(true));
    render(&mut launcher, &mut page, vec![group_dialog_key(egui::Key::ArrowUp, true)]);
    let languages = render(&mut launcher, &mut page, vec![group_dialog_key(egui::Key::ArrowUp, false)]);
    assert_eq!(accessibility_node(&languages, Role::Tab, "Language")?.1.is_selected(), Some(true));
    let (australian, option) = accessibility_node(&languages, Role::ListBoxOption, "Australian English")?;
    assert!(option.description().is_some_and(|value| value.contains('%')));
    render(&mut launcher, &mut page, vec![action(australian)]);
    assert_eq!(launcher.preferences.language, "en_AU");

    let mut page = SettingPage::Minecraft;
    let minecraft = render(&mut launcher, &mut page, vec![]);
    let (tab, _) = accessibility_node(&minecraft, Role::Tab, "Tweaks")?;
    render(&mut launcher, &mut page, vec![action(tab)]);
    let tweaks = render(&mut launcher, &mut page, vec![]);
    assert_eq!(accessibility_node(&tweaks, Role::Tab, "Tweaks")?.1.is_selected(), Some(true));
    Ok(())
}

fn accessibility_node<'a>(
    update: &'a egui::accesskit::TreeUpdate,
    role: egui::accesskit::Role,
    label: &str,
) -> Result<(egui::accesskit::NodeId, &'a egui::accesskit::Node)> {
    update.nodes.iter().find(|(_, node)| node.role() == role && node.label() == Some(label))
        .map(|(id, node)| (*id, node))
        .with_context(|| format!("Missing {role:?} named {label}"))
}

#[test]
fn idle_listing_observes_changes_across_a_large_library() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    for i in 0..250 {
        let dir = store.instances_dir().join(format!("Item-{i:03}"));
        fs::create_dir(&dir)?;
        fs::write(dir.join("instance.cfg"), format!("[General]\nname=Item {i}\nuuid={:032x}\n", i+1))?;
        fs::write(dir.join("mmc-pack.json"), r#"{"components":[]}"#)?;
    }
    let original = store.list_with_group_visibility()?.stamp;
    let mut poll = store.listing_poller();
    for _ in 0..6 {
        assert_eq!(poll()?, original);
    }
    fs::write(store.instances_dir().join("Item-249/mmc-pack.json"), "{}")?;
    let updated = poll()?;
    assert_ne!(original, updated);
    assert_eq!(updated, store.list_with_group_visibility()?.stamp);
    Ok(())
}

#[test]
fn listing_worker_reuses_thread_and_wakes_for_external_edits() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store.clone());
    let (tx, rx) = mpsc::channel();
    let main = thread::current().id();
    ctx.set_request_repaint_callback(move |info| {
        let id = thread::current().id();
        if id != main {
            let _ = tx.send((id, info.delay));
        }
    });
    let prepare = || {
        for _ in 0..3 {
            let _ = ctx.run(Default::default(), |_| {});
        }
    };
    let next_edit = |launcher: &mut Launcher| -> Result<_> {
        let (worker, delay) = rx.recv_timeout(Duration::from_secs(10))?;
        assert_eq!(delay, Duration::ZERO);
        launcher.poll_instance_listing(&ctx);
        Ok(worker)
    };
    prepare();
    launcher.poll_instance_listing(&ctx);
    // An unchanged scan must not ask the grid to redraw for the next check.
    assert!(matches!(rx.recv_timeout(Duration::from_millis(1500)), Err(mpsc::RecvTimeoutError::Timeout)));
    let external = store.create("External", "", "1.21.1", "default")?;
    let first = next_edit(&mut launcher)?;
    assert_eq!(launcher.instances[0].id, external.id);
    prepare();
    fs::rename(&external.path, external.path.with_file_name("Moved"))?;
    let second = next_edit(&mut launcher)?;
    assert_eq!(launcher.instances[0].id, "Moved");
    assert_eq!(first, second);

    launcher.preferences.instances_folder = "replacement".into();
    assert!(launcher.apply_settings_changes());
    assert!(launcher.instances.is_empty());
    prepare();
    let replacement = launcher.store.create("Replacement", "", "1.21.1", "default")?;
    launcher.poll_instance_listing(&ctx);
    let third = next_edit(&mut launcher)?;
    assert_ne!(first, third);
    assert_eq!(launcher.instances.len(), 1);
    assert_eq!(launcher.instances[0].path, replacement.path);
    Ok(())
}

#[test]
fn fresh_startup_listing_defers_only_the_redundant_poll() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let before = Instant::now();
    let mut launcher = Launcher::new_with_context(&ctx, store.clone());
    let deadline = launcher.first_listing_deadline.context("Initial listing deadline")?;
    assert!((before + ListingWorker::INTERVAL..=Instant::now() + ListingWorker::INTERVAL).contains(&deadline));
    let instance = store.create("Between load and worker", "", "1.21.1", "default")?;
    launcher.poll_instance_listing(&ctx);
    assert!(launcher.first_listing_deadline.is_none());
    let worker = launcher.listing_worker.as_ref().unwrap();
    let stamp = worker.changes.recv_timeout(Duration::from_secs(10))?;
    assert!(Instant::now() >= deadline);
    launcher.receive_listing_stamp(stamp);
    assert_eq!(launcher.instances[0].path, instance.path);
    Ok(())
}

#[test]
fn instance_listing_waits_for_the_scan_deadline_without_early_repaints() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    for _ in 0..3 {
        let _ = ctx.run(Default::default(), |_| {});
    }
    for predicted_dt in [1.0 / 60.0, 0.25] {
        let output = ctx.run(egui::RawInput { predicted_dt, ..Default::default() }, |ctx| {
            launcher.poll_instance_listing(ctx);
        });
        assert_eq!(output.viewport_output[&egui::ViewportId::ROOT].repaint_delay, Duration::MAX);
    }
    Ok(())
}

#[test]
fn instance_listing_events_refresh_external_additions_renames_edits_and_removals() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let other = store.clone();
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    assert_eq!(launcher.instance_listing_stamp, Some(other.listing_stamp()?));
    let refresh = |launcher: &mut Launcher| -> Result<()> {
        launcher.receive_listing_stamp(other.listing_stamp()?);
        Ok(())
    };
    launcher.world_join_support.insert("cached-capability".into(), Request::Idle);
    refresh(&mut launcher)?;
    assert!(launcher.world_join_support.contains_key("cached-capability"));
    let instance = other.create("Added externally", "Fixture group", "1.21.1", "default")?;
    refresh(&mut launcher)?;
    assert_eq!(launcher.instances.len(), 1);
    assert!(launcher.world_join_support.is_empty());
    launcher.select(instance.id.clone());
    launcher.open_edit_log(instance.clone());
    launcher.log_instance = Some(instance.id.clone());
    launcher.active_launch = Some(ActiveLaunchSession {
        instance_id: instance.id.clone(),
        worker_instance_id: instance.id.clone(),
        instance_uuid: instance.persisted_uuid(),
        account_key: None,
        started_at: Some(Instant::now() - Duration::from_secs(3)),
        close_after_launch: false,
        quit_after_game_stop: false,
        show_console_on_launch: false,
        show_console_on_error: false,
        auto_close_console: false,
        record_game_time: true,
    });
    launcher.instance_badges.insert(instance.id.clone(), TileBadge::Running);

    let moved = instance.path.with_file_name("Moved externally");
    fs::rename(&instance.path, &moved)?;
    refresh(&mut launcher)?;
    assert_eq!(launcher.selected_instance().unwrap().path, moved);
    assert_eq!(launcher.selected_instance().unwrap().group, "Fixture group");
    assert!(matches!(&launcher.dialog, Some(Dialog::Edit(open, EditPage::Log, _)) if open.path == moved));
    let moved_id = launcher.selected_instance().unwrap().id.clone();
    assert_eq!(launcher.log_instance.as_deref(), Some(moved_id.as_str()));
    assert_eq!(launcher.instance_badges.get(&moved_id), Some(&TileBadge::Running));
    launcher.tx.send(Event::Exited(instance.id, Ok(())))?;
    launcher.events(&ctx);
    assert!(launcher.active_launch.is_none());
    assert!(!launcher.instance_badges.contains_key(&moved_id));
    assert!(launcher.selected_instance().unwrap().total_time_played >= 3);

    other.rename(launcher.selected_instance().unwrap(), "Externally edited label")?;
    refresh(&mut launcher)?;
    assert_eq!(launcher.selected_instance().unwrap().name, "Externally edited label");

    fs::write(moved.join("mmc-pack.json"), b"{invalid")?;
    refresh(&mut launcher)?;
    assert!(launcher.selected_instance().unwrap().version.is_empty());

    fs::remove_dir_all(moved)?;
    refresh(&mut launcher)?;
    assert!(launcher.selected.is_none());
    assert!(launcher.instances.is_empty());
    assert!(launcher.dialog.is_none());
    Ok(())
}


#[test]
fn custom_icon_drop_updates_the_picker_and_applies_to_the_instance() -> Result<()> {
    let root = tempfile::tempdir()?;
    let source = root.path().join("orchid.png");
    image::RgbaImage::from_pixel(16, 16, image::Rgba([127, 48, 155, 255])).save(&source)?;
    let store = Store::new(root.path().join("profile"))?;
    let instance = store.create("Fixture", "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.select(instance.id.clone());
    launcher.act(&ctx, Action::Icon);
    let mut dialog = launcher.dialog.take().context("Missing icon picker")?;
    assert!(dialog.is_picking_icon());

    let _ = ctx.run(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(675.0, 555.0))),
        events: vec![egui::Event::PointerMoved(pos2(180.0, 120.0))],
        dropped_files: vec![egui::DroppedFile { path: Some(source), ..Default::default() }],
        ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            assert!(launcher.render_dialog_contents(ui, &mut dialog, 450.0));
        });
    });

    let Dialog::InstanceIcon(_, draft) = dialog else { anyhow::bail!("Unexpected dialog") };
    assert!(draft.library.path("orchid").is_some());
    assert_eq!(draft.picker.selected(), "orchid");
    assert!(launcher.apply_text(Action::Icon, &instance, draft.picker.selected()));
    assert_eq!(launcher.store.list()?[0].icon, "orchid");
    assert!(launcher.queued_imports.is_empty());
    Ok(())
}

#[test]
fn group_icon_chooser_and_header_follow_persisted_selection() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    store.create("A world", "Worlds", "1.21.1", "grass")?;
    store.set_group_icon("Worlds", "creeper")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.choose_group_icon("Worlds");
    assert!(matches!(&launcher.dialog, Some(Dialog::GroupIcon(_, draft))
        if draft.picker.selected() == "creeper" && draft.entries.iter().any(|entry| entry.key == "creeper")));
    launcher.dialog = None;
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(600.0, 400.0));
    let render = |launcher: &mut Launcher| {
        ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.instance_grid(ui));
        })
    };
    let icon = launcher.artwork.base_glyphs["creeper"].id();
    let has_icon = |output: egui::FullOutput| {
        output.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Rect(rect) if rect.brush.as_ref().is_some_and(|brush| brush.fill_texture_id == icon)))
    };
    assert!(has_icon(render(&mut launcher)));
    launcher.remove_group_icon("Worlds");
    assert!(!has_icon(render(&mut launcher)));
    assert!(launcher.store.list_with_group_visibility()?.group_icons.is_empty());
    Ok(())
}

#[test]
fn custom_template_uses_the_saved_folder_and_is_checked_by_default() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let default = launcher.store.root.join("instance-template");
    assert_eq!(launcher.instance_template_directory(), Some(default.clone()));
    assert!(!default.exists());
    assert!(NewForm::default().use_instance_template);
    launcher.preferences.template_folder = "fixtures/world template".to_owned();
    launcher.preferences.write(&launcher.store.root)?;
    launcher.preferences = Preferences::read(&launcher.store.root)?;
    assert_eq!(
        launcher.instance_template_directory(),
        Some(launcher.store.root.join("fixtures/world template"))
    );
    launcher.preferences.template_folder.clear();
    assert_eq!(launcher.instance_template_directory(), None);
    Ok(())
}

#[test]
fn custom_template_checkbox_controls_what_creation_copies() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let template = store.root.join("instance-template");
    fs::create_dir(&template)?;
    fs::write(template.join("options.txt"), "music:0.5")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 650.0));
    let mut render = |form: &mut NewForm, events| {
        ctx.run(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, form, 555.0));
        })
    };
    let find = |output: &egui::FullOutput, label: &str| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == label => {
                Some(text.pos + text.galley.size() * 0.5)
            }
            _ => None,
        }).with_context(|| format!("Missing {label}"))
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
    };
    for (name, copy) in [("Omit template", false), ("Use template", true)] {
        let mut form = NewForm {
            version: "1.21.1".into(),
            name: name.into(),
            name_customized: true,
            ..Default::default()
        };
        let _ = render(&mut form, vec![]);
        let output = render(&mut form, vec![]);
        if !copy {
            let checkbox = find(&output, "Use instance template")?;
            let _ = render(&mut form, vec![egui::Event::PointerMoved(checkbox), click(checkbox, true)]);
            let _ = render(&mut form, vec![click(checkbox, false)]);
            assert!(!form.use_instance_template);
        }
        let ok = find(&output, "OK")?;
        let _ = render(&mut form, vec![egui::Event::PointerMoved(ok), click(ok, true)]);
        let _ = render(&mut form, vec![click(ok, false)]);
    }
    let instances = launcher.store.list()?;
    assert_eq!(instances.len(), 2);
    for instance in instances {
        assert_eq!(instance.game_dir().join("options.txt").is_file(), instance.name == "Use template");
    }
    Ok(())
}

#[test]
fn grid_context_actions_follow_the_clicked_region() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    store.create("Fixture instance", "Worlds", "1.21.1", "default")?;
    store.set_group_icon("Worlds", "grass")?;
    for (pos, expected, excluded) in [
        (pos2(80.0, 18.0), "Rename group", "Rename"),
        (pos2(250.0, 70.0), "Delete group icon", "Rename"),
        (pos2(40.0, 65.0), "Rename", "Rename group"),
        (pos2(250.0, 400.0), "Create instance", "Rename group"),
    ] {
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().to_owned())?);
        let mut render = |events| ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(640.0, 500.0))),
            events,
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().frame(Frame::new()).show(ctx, |ui| launcher.instance_grid(ui));
        });
        let right_button = |pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE,
        };
        let _ = render(Vec::new());
        let _ = render(vec![egui::Event::PointerMoved(pos), right_button(true)]);
        let _ = render(vec![right_button(false)]);
        let menu = render(Vec::new());
        let has_label = |label: &str| menu.shapes.iter().any(|item| {
            matches!(&item.shape, egui::Shape::Text(text) if text.galley.job.text == label)
        });
        assert!(has_label(expected), "Missing {expected} at {pos:?}");
        assert!(!has_label(excluded), "Unexpected {excluded} at {pos:?}");
    }
    Ok(())
}

#[test]
fn change_group_dialog_selects_existing_groups_clears_or_creates_them() -> Result<()> {
    use egui::accesskit::{Action as AccessAction, ActionRequest, Role};

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Fixture", "Worlds", "1.21.1", "default")?;
    store.create("Second", "Servers", "1.21.1", "default")?;
    store.create("Third", "Worlds", "1.21.1", "default")?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.select(instance.id.clone());
    let click = |output: &egui::FullOutput, label| -> Result<egui::Event> {
        let tree = output.platform_output.accesskit_update.as_ref().context("Missing accessibility tree")?;
        let (target, _) = accessibility_node(tree, Role::Button, label)?;
        Ok(egui::Event::AccessKitActionRequest(ActionRequest { action: AccessAction::Click, target, data: None }))
    };

    for (option, accept, expected) in [
        ("Servers", true, "Servers"),
        ("Worlds", false, "Servers"),
        ("No group", true, ""),
    ] {
        launcher.act(&ctx, Action::Group);
        group_dialog_frame(&ctx, &mut launcher, vec![]);
        let dialog = group_dialog_frame(&ctx, &mut launcher, vec![]);
        let ok = group_dialog_label(&dialog, "OK")?;
        let cancel = group_dialog_label(&dialog, "Cancel")?;
        assert_eq!(ok.x > cancel.x, cfg!(target_os = "macos"));
        group_dialog_label(&dialog, "Enter a new group name.")?;
        group_dialog_frame(&ctx, &mut launcher, vec![click(&dialog, "Choose an existing group")?]);
        let dropdown = group_dialog_frame(&ctx, &mut launcher, vec![]);
        group_dialog_frame(&ctx, &mut launcher, vec![click(&dropdown, option)?]);
        let dialog = group_dialog_frame(&ctx, &mut launcher, vec![]);
        group_dialog_frame(&ctx, &mut launcher, vec![click(&dialog, if accept { "OK" } else { "Cancel" })?]);
        assert!(launcher.dialog.is_none());
        assert_eq!(launcher.selected_instance().unwrap().group, expected);
    }

    launcher.act(&ctx, Action::Group);
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::Text(" Old   Worlds ".into())]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    assert_eq!(launcher.selected_instance().unwrap().group, "Old Worlds");
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);

    launcher.act(&ctx, Action::Group);
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::Text(" New   Worlds ".into())]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    assert!(launcher.dialog.is_none());
    assert_eq!(launcher.selected_instance().unwrap().group, "New Worlds");
    Ok(())
}

#[test]
fn group_rename_selects_the_previous_name_and_validates_the_submitted_name() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    store.create("Fixture", "Worlds", "1.21.1", "default")?;
    store.create("Second", "Other", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);

    for (replacement, warning) in [
        (None, Some("Cannot set empty name.")),
        (Some(" oTHER "), Some("Group already exists. :/")),
        (Some(" World   Saves  "), None),
    ] {
        launcher.dialog = Some(Dialog::RenameGroup {
            group: "Worlds".into(),
            name: "Worlds".into(),
            focus: true,
        });
        group_dialog_frame(&ctx, &mut launcher, vec![]);
        let output = group_dialog_frame(&ctx, &mut launcher, vec![]);
        let ok = group_dialog_label(&output, "OK")?;
        let cancel = group_dialog_label(&output, "Cancel")?;
        assert_eq!(ok.x > cancel.x, cfg!(target_os = "macos"));
        let edit = replacement.map_or_else(
            || group_dialog_key(egui::Key::Backspace, true),
            |name| egui::Event::Text(name.to_owned()),
        );
        group_dialog_frame(&ctx, &mut launcher, vec![edit]);
        group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
        if let Some(expected) = warning {
            assert!(matches!(&launcher.dialog, Some(Dialog::RenameGroupWarning { message, .. }) if message == expected));
            let output = group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);
            let output = if group_dialog_label(&output, expected).is_ok() {
                output
            } else {
                group_dialog_frame(&ctx, &mut launcher, vec![])
            };
            group_dialog_label(&output, expected)?;
            group_dialog_label(&output, &message_viewport_title("Cannot rename group"))?;
            group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
            assert!(launcher.dialog.is_none());
            group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);
            assert_eq!(launcher.store.list()?.iter().find(|instance| instance.name == "Fixture").unwrap().group, "Worlds");
        }
    }
    assert!(launcher.dialog.is_none());
    assert_eq!(launcher.store.list()?.iter().find(|instance| instance.name == "Fixture").unwrap().group, "World Saves");
    Ok(())
}

#[test]
fn group_delete_confirm_or_dismiss_updates_membership_only_when_accepted() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Fixture", "Worlds", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    for action in ["No", "Escape", "Enter"] {
        launcher.dialog = Some(Dialog::DeleteGroup { group: instance.group.clone(), focus: true });
        group_dialog_frame(&ctx, &mut launcher, vec![]);
        let output = group_dialog_frame(&ctx, &mut launcher, vec![]);
        group_dialog_label(&output, "Are you sure you want to delete the group 'Worlds'?")?;
        let yes = group_dialog_label(&output, "Yes")?;
        let no = group_dialog_label(&output, "No")?;
        assert_eq!(yes.x > no.x, cfg!(target_os = "macos"));
        if action == "No" {
            let click = |pressed| egui::Event::PointerButton {
                pos: no,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(no), click(true)]);
            group_dialog_frame(&ctx, &mut launcher, vec![click(false)]);
        } else {
            let key = if action == "Escape" { egui::Key::Escape } else { egui::Key::Enter };
            group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(key, true)]);
            group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(key, false)]);
        }
        assert!(launcher.dialog.is_none());
        let saved = launcher.store.list()?;
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].group, if action == "Enter" { "" } else { "Worlds" });
        assert!(saved[0].path.is_dir());
    }
    Ok(())
}

fn group_dialog_frame(ctx: &Context, launcher: &mut Launcher, events: Vec<egui::Event>) -> egui::FullOutput {
    ctx.run(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
        events,
        ..Default::default()
    }, |ctx| {
        launcher.show_dialog(ctx);
    })
}

fn group_dialog_label(output: &egui::FullOutput, label: &str) -> Result<Pos2> {
    output.shapes.iter().find_map(|item| match &item.shape {
        egui::Shape::Text(text) if text.galley.job.text == label => {
            Some(text.pos + text.galley.size() / 2.0)
        }
        _ => None,
    }).with_context(|| format!("Missing {label}"))
}

fn group_dialog_key(key: egui::Key, pressed: bool) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn main_window_mod_drop_installs_only_to_the_selected_instance() -> Result<()> {
    use std::io::Write;
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().join("launcher"))?;
    let first = store.create("First Target", "", "1.21.1", "default")?;
    let other = store.create("Other Target", "", "1.21.1", "default")?;
    let source = root.path().join("fixture.jar");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&source)?);
    zip.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
    zip.write_all(br#"{"id":"testmod"}"#)?;
    zip.finish()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let _ = ctx.run(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
        dropped_files: vec![egui::DroppedFile { path: Some(source.clone()), ..Default::default() }],
        ..Default::default()
    }, |ctx| launcher.handle_archive_input(ctx));
    assert!(matches!(launcher.dialog, Some(Dialog::ImportResource(_))));
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let frame = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let select = group_dialog_label(&frame, "Other Target")?;
    let mouse = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(select), mouse(select, true)]);
    let frame = group_dialog_frame(&ctx, &mut launcher, vec![mouse(select, false)]);
    let ok = group_dialog_label(&frame, "OK")?;
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(ok), mouse(ok, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![mouse(ok, false)]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while launcher.active_progress.is_some() {
        launcher.events(&ctx);
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(!first.game_dir().join("mods/fixture.jar").exists());
    assert_eq!(fs::read(other.game_dir().join("mods/fixture.jar"))?, fs::read(source)?);
    assert!(launcher.dialog.is_none());
    Ok(())
}

#[test]
fn resource_drop_explains_missing_instances_and_world_scoped_data_packs() -> Result<()> {
    use crate::instances::resource_import::{FileSource, ImportKind, ResourceImport};
    use crate::instances::resources::ResourceKind;
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let resource = || ResourceImport {
        kind: ImportKind::Resource(ResourceKind::DataPacks),
        filename: "example.zip".into(),
        source: FileSource::Local(root.path().join("example.zip")),
        metadata: None,
    };
    let mut launcher = Launcher::new_with_context(&ctx, store.clone());
    launcher.open_resource_import(resource());
    assert!(matches!(launcher.dialog, Some(Dialog::Message(ref dialog)) if dialog.spec.id == "resource-import-no-instance"));
    store.create("Receiver", "", "1.21.1", "default")?;
    launcher.reload();
    launcher.open_resource_import(resource());
    assert!(matches!(launcher.dialog, Some(Dialog::Message(ref dialog)) if dialog.spec.id == "resource-import-datapack"));
    Ok(())
}

fn wait_for_instance_trash_task(ctx: &Context, launcher: &mut Launcher) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while launcher.active_progress.is_some() {
        launcher.events(ctx);
        assert!(std::time::Instant::now() < deadline, "Instance trash worker timed out");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn ungrouped_instances_show_a_header_and_name_only_selection() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Parity Fixture", "", "1.21.1", "default")?;
    let long_name = "This Minecraft instance has a longer name";
    store.create(long_name, "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.theme = Theme::Dark;
    launcher.preferences.theme_name = "Dark".into();
    launcher.apply_theme(&ctx);
    launcher.select(instance.id);
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(640.0, 500.0));
    let mut render = |events| ctx.run(
        egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
        |ctx| {
            egui::CentralPanel::default().frame(Frame::new()).show(ctx, |ui| launcher.instance_grid(ui));
        },
    );
    let first = render(vec![]);
    let header = first.shapes.iter().find_map(|item| match &item.shape {
        egui::Shape::Text(text) if text.galley.job.text == "Ungrouped" => Some(text.pos),
        _ => None,
    }).context("Missing Ungrouped header")?;
    assert!(first.shapes.iter().any(|item| matches!(&item.shape, egui::Shape::Rect(rect)
        if rect.fill == Color32::from_rgb(150, 219, 89) && rect.rect.size() == vec2(100.0, 22.0))));
    assert!(first.shapes.iter().any(|item| matches!(&item.shape, egui::Shape::Text(text)
        if text.galley.job.text == long_name && text.galley.rows.len() > 1 && !text.galley.elided)));

    let pos = header + vec2(12.0, 4.0);
    let left_button = |pressed| egui::Event::PointerButton {
        pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
    };
    let _ = render(vec![egui::Event::PointerMoved(pos), left_button(true)]);
    let _ = render(vec![left_button(false)]);
    let collapsed = render(vec![]);
    assert!(!collapsed.shapes.iter().any(|item| matches!(&item.shape, egui::Shape::Text(text)
        if text.galley.job.text == "Parity Fixture")));
    let saved_visibility =
        Store::new(root.path().to_owned())?.list_with_group_visibility()?.collapsed_groups;
    assert!(saved_visibility.contains(""));
    Ok(())
}

#[test]
fn new_instance_name_selects_once_until_the_suggestion_changes() {
    let ctx = Context::default();
    let mut form = NewForm { name: "München 世界".into(), ..Default::default() };
    let render = |form: &mut NewForm, focus: Option<(Id, bool)>, events| {
        let mut id = None;
        let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
            if let Some((id, focused)) = focus {
                ctx.memory_mut(|memory| {
                    if focused { memory.request_focus(id); } else { memory.surrender_focus(id); }
                });
            }
            egui::CentralPanel::default().show(ctx, |ui| {
                id = Some(form.name_input(ui, 300.0).id);
            });
        });
        id.unwrap()
    };
    let id = render(&mut form, None, vec![]);
    let selection = || egui::TextEdit::load_state(&ctx, id).unwrap()
        .cursor.char_range().unwrap().sorted().map(|cursor| cursor.index);
    assert_eq!(selection(), [0, form.name.chars().count()]);

    render(&mut form, None, vec![egui::Event::Key {
        key: egui::Key::ArrowLeft, physical_key: None, pressed: true,
        repeat: false, modifiers: egui::Modifiers::NONE,
    }]);
    let caret = selection();
    assert_eq!(caret[0], caret[1]);
    render(&mut form, Some((id, false)), vec![]);
    render(&mut form, Some((id, true)), vec![]);
    assert_eq!(selection(), caret);

    render(&mut form, Some((id, false)), vec![]);
    form.name = "1.21.1 Fabric".into();
    render(&mut form, Some((id, true)), vec![]);
    assert_eq!(selection(), [0, form.name.chars().count()]);
    render(&mut form, None, vec![egui::Event::Text("Personal".into())]);
    assert_eq!(form.name, "Personal");
    assert!(form.name_customized);
}

#[test]
fn selection_survives_restart_but_a_missing_selection_stays_empty() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let first = store.create("First", "", "1.21.1", "default")?;
    let second = store.create("Second", "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().to_owned())?);
    assert!(launcher.selected_instance().is_none());
    launcher.select(second.id.clone());
    launcher.flush_pending_saves(&ctx, true);

    let mut reopened = Launcher::new_with_context(&ctx, Store::new(root.path().to_owned())?);
    assert_eq!(reopened.selected_instance().map(|item| &item.id), Some(&second.id));
    store.delete_with_local_undo(&second)?;
    reopened.reload();
    assert!(reopened.selected_instance().is_none());
    assert!(reopened.preferences.last_instance.is_empty());
    assert_eq!(reopened.instances[0].id, first.id);
    Ok(())
}

#[test]
fn editor_sidebar_keyboard_navigation_saves_notes_before_switching_pages() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Editor keyboard", "", "1.21.1", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let mut page = EditPage::Log;
    let mut notes = NotesDraft::load(&launcher.store, &instance);
    let frame = |events, launcher: &mut Launcher, page: &mut EditPage, notes: &mut NotesDraft| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1008.0, 746.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    assert!(launcher.edit(ui, &instance, page, notes, 690.0));
                });
            },
        )
    };
    let output = frame(Vec::new(), &mut launcher, &mut page, &mut notes);
    let pos = group_dialog_label(&output, "Notes")?;
    for pressed in [true, false] {
        let events = vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }];
        let _ = frame(events, &mut launcher, &mut page, &mut notes);
    }
    assert_eq!(page, EditPage::Notes);
    notes.text = Arc::new("Notes saved from keyboard navigation".into());
    let _ = frame(vec![group_dialog_key(egui::Key::ArrowDown, true)], &mut launcher, &mut page, &mut notes);
    assert_eq!(page, EditPage::Worlds);
    assert_eq!(NotesDraft::load(&launcher.store, &instance).text, notes.text);
    Ok(())
}

#[test]
fn windows_audit_actions_and_group_visibility() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::new(temp.path().into())?;
    let inst = store.create("Sample", "Audit Filters", "1.8.9", "grass")?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.select(inst.id.clone());
    assert!(!launcher.enabled(Action::Restore));
    assert!(!launcher.enabled(Action::Kill));
    assert!(launcher.enabled(Action::Folder));
    assert_eq!(COMMUNITY_LINKS[1].1, "https://discord.gg/ArX2nafFz2");
    assert_eq!(COMMUNITY_LINKS[2].3, "Subreddit");
    launcher.news_checked = true;
    launcher.news_articles = vec![crate::news::NewsItem {
        title: "Test article".into(), link: "https://example.com".into(), content: "Body".into(),
    }];
    let frame = |launcher: &mut Launcher, page, events| ctx.run(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(790.0, 600.0))),
        events, ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| match page {
            0 => launcher.instance_grid(ui),
            1 => launcher.news_toolbar(ui),
            _ => launcher.instance_folder_submenu(ui),
        });
    });
    let click = |launcher: &mut Launcher, page, label| -> Result<()> {
        let _ = frame(launcher, page, vec![]);
        let out = frame(launcher, page, vec![]);
        let pos = find_label_recursive(&out, label)?;
        for pressed in [true, false] {
            let _ = frame(launcher, page, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            }]);
        }
        Ok(())
    };
    if cfg!(windows) {
        let out = frame(&mut launcher, 2, vec![]);
        find_label_recursive(&out, "Folder")?;
        assert!(find_label_recursive(&out, "Instance Data").is_err());
        let mods = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
        let out = ctx.run(egui::RawInput {
            modifiers: mods,
            events: vec![egui::Event::Key {
                key: egui::Key::F4, physical_key: None, pressed: true, repeat: false, modifiers: mods,
            }], ..Default::default()
        }, |ctx| launcher.shortcuts(ctx));
        assert!(out.viewport_output.values().any(|vp| vp.commands.iter().any(|cmd| matches!(cmd, egui::ViewportCommand::Close))));
    }
    click(&mut launcher, 0, "Audit Filters")?;
    assert!(launcher.collapsed.contains("Audit Filters"));
    assert!(launcher.selected.is_none());
    click(&mut launcher, 0, "Audit Filters")?;
    assert!(!launcher.collapsed.contains("Audit Filters"));
    for source in ["Test article", "More News"] {
        click(&mut launcher, 1, source)?;
        assert!(matches!(launcher.dialog, Some(Dialog::News { show_articles: true, .. })));
        let size = vec2(920.0, 650.0);
        click_dialog_text(&ctx, &mut launcher, size, "Hide article list");
        assert!(matches!(launcher.dialog, Some(Dialog::News { show_articles: false, .. })));
        click_dialog_text(&ctx, &mut launcher, size, "Show article list");
        assert!(matches!(launcher.dialog, Some(Dialog::News { show_articles: true, .. })));
        launcher.dialog = None;
    }
    launcher.dialog = None;
    launcher.store.delete_with_local_undo(&inst)?;
    assert!(launcher.enabled(Action::Restore));
    launcher.store.restore_last_deleted()?;
    assert!(!launcher.enabled(Action::Restore));
    Ok(())
}

#[test]
fn folder_menu_paths_use_the_existing_legacy_game_root() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Legacy", "", "1.5.2", "grass")?;
    let legacy = instance.path.join(".minecraft");
    fs::rename(instance.game_dir(), &legacy)?;
    let ctx = Context::default();
    let launcher = Launcher::new_with_context(&ctx, store);
    assert_eq!(launcher.open_instance_folder_path(&instance, None)?, instance.path);
    for subfolder in ["", "mods", "config", "screenshots"] {
        let path = launcher.open_instance_folder_path(&instance, Some(subfolder))?;
        assert_eq!(path, legacy.join(subfolder));
        assert!(path.is_dir());
    }
    assert!(!instance.path.join("minecraft").exists());
    Ok(())
}

#[test]
fn refresh_shortcut_reloads_instances_and_keeps_selection() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let first = store.create("First", "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.select(first.id.clone());
    let second = launcher.store.create("Second", "", "1.21.1", "default")?;
    assert_eq!(launcher.instances.len(), 1);

    let _ = ctx.run(
        egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::F5,
                physical_key: Some(egui::Key::F5),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| launcher.shortcuts(ctx),
    );
    assert_eq!(launcher.selected.as_deref(), Some(first.id.as_str()));
    assert!(launcher.instances.iter().any(|instance| instance.id == second.id));
    Ok(())
}

#[test]
fn new_instance_group_accepts_and_persists_a_new_group() -> Result<()> {
    let ctx = Context::default();
    let mut form = NewForm::default();
    for (focus, events) in [
        (true, vec![]),
        (false, vec![egui::Event::Text("New worlds".into())]),
    ] {
        let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let edit = new_instance_group_field(ui, &mut form.group, &[], 220.0);
                    if focus {
                        edit.request_focus();
                    }
                });
            });
        });
    }
    assert_eq!(form.group, "New worlds");

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().into())?;
    store.create("New instance", &form.group, "1.21.1", "default")?;
    let reloaded = store.list()?;
    assert_eq!(reloaded[0].group, "New worlds");
    Ok(())
}

#[test]
fn custom_instance_suggestion_tracks_a_selected_loader_and_preserves_edits() {
    let mut form = NewForm {
        version: "1.21.1".to_owned(),
        mod_loader: ModLoaderChoice::Fabric,
        ..Default::default()
    };
    assert!(form.update_custom_name());
    assert_eq!(form.name, "1.21.1");

    form.loader_version = "0.16.10".to_owned();
    assert!(form.update_custom_name());
    assert_eq!(form.name, "1.21.1 Fabric");
    assert!(!form.update_custom_name());

    form.mod_loader = ModLoaderChoice::None;
    form.loader_version.clear();
    assert!(form.update_custom_name());
    assert_eq!(form.name, "1.21.1");

    form.name = "My worlds".to_owned();
    form.name_customized = true;
    form.version = "1.20.1".to_owned();
    form.mod_loader = ModLoaderChoice::Forge;
    form.loader_version = "47.2.6".to_owned();
    assert!(!form.update_custom_name());
    assert_eq!(form.name, "My worlds");
}

#[test]
fn explicit_fabric_build_survives_quilt_and_unavailable_liteloader_until_replaced() -> Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
    launcher.preferences.download_game_files = false;
    let game = "1.16_combat-1";
    launcher.versions = serde_json::from_value(serde_json::json!([{
        "id": game, "type": "experiment", "url": "https://example.invalid/game.json"
    }]))?;
    let build = |version: &str, date: &str, recommended| minecraft::LoaderVersionInfo {
        version: version.into(), release_time: date.into(), recommended,
        kind: if recommended { "release" } else { "beta" }.into(),
    };
    let mut form = NewForm {
        version: game.into(), filter_releases: false, filter_experiments: true,
        mod_loader: ModLoaderChoice::Fabric, loader_version: "0.20.1".into(), loader_request_id: 566,
        available_loaders: vec![build("0.20.1", "2026-01-01", true), build("0.20.0", "2025-12-31", false)],
        ..Default::default()
    };
    let frame = |launcher: &mut Launcher, form: &mut NewForm, events| ctx.run(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(920.0, 810.0))),
        events, ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, form, 730.0));
    });
    let click = |launcher: &mut Launcher, form: &mut NewForm, label| -> Result<()> {
        frame(launcher, form, vec![]);
        let pos = find_label_recursive(&frame(launcher, form, vec![]), label)?;
        for pressed in [true, false] {
            frame(launcher, form, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            }]);
        }
        Ok(())
    };
    click(&mut launcher, &mut form, "0.20.0")?;
    assert_eq!(form.chosen_build.as_ref().unwrap().2, "0.20.0");
    let receive = |launcher: &mut Launcher, mut form: NewForm, loader, versions| -> Result<NewForm> {
        form.mod_loader = loader;
        form.loader_version.clear();
        form.loaders_loading = true;
        form.loader_request_id = 567;
        launcher.dialog = Some(Dialog::New(Box::new(form)));
        launcher.handle_event(&ctx, Event::LoaderVersions(567, Ok(versions)));
        let Some(Dialog::New(mut form)) = launcher.dialog.take() else { anyhow::bail!("missing draft") };
        frame(launcher, &mut form, vec![]);
        Ok(*form)
    };
    let quilt = || vec![build("0.30.2", "2026-01-01", true), build("0.31.0-beta.1", "2026-01-02", false)];
    let form = receive(&mut launcher, form, ModLoaderChoice::Quilt, quilt())?;
    assert_eq!(form.available_loaders[0].version, "0.31.0-beta.1");
    assert!(form.available_loaders[1].recommended);
    assert_eq!(form.name, "1.16_combat-1 Fabric");
    assert!(form.can_create_custom());
    let mut form = receive(&mut launcher, form, ModLoaderChoice::LiteLoader, vec![])?;
    assert_eq!(form.name, "1.16_combat-1 Fabric");
    click(&mut launcher, &mut form, "OK")?;
    let created = launcher.store.list()?;
    assert_eq!(created.len(), 1);
    let pack: serde_json::Value = serde_json::from_slice(&fs::read(created[0].path.join("mmc-pack.json"))?)?;
    assert_eq!(pack["components"].as_array().unwrap().len(), 2);
    assert_eq!(pack["components"][1]["uid"], "net.fabricmc.fabric-loader");
    assert_eq!(pack["components"][1]["version"], "0.20.0");
    let mut form = receive(&mut launcher, form, ModLoaderChoice::Quilt, quilt())?;
    click(&mut launcher, &mut form, "0.30.2")?;
    assert_eq!(form.name, "1.16_combat-1 Quilt");
    assert!(matches!(form.selected_build(), Some((ModLoaderChoice::Quilt, "0.30.2"))));
    form.mod_loader = ModLoaderChoice::None;
    launcher.load_loaders(&ctx, &mut form);
    assert!(form.selected_build().is_none() && form.chosen_build.is_none());
    Ok(())
}

#[test]
fn custom_instance_page_scrolls_to_the_bottom_loader_controls() -> Result<()> {
    fn visible_label(output: &egui::FullOutput, label: &str) -> Option<Pos2> {
        output.shapes.iter().find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.job.text == label => {
                let center = text.pos + text.galley.rect.center().to_vec2();
                clipped.clip_rect.contains(center).then_some(center)
            }
            _ => None,
        })
    }

    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
    launcher.versions = serde_json::from_value(serde_json::json!([{
        "id": "1.21.1", "type": "release", "url": "https://example.invalid/version.json",
        "releaseTime": "2024-08-08T00:00:00Z"
    }]))?;
    let mut form = NewForm { version: "1.21.1".into(), ..Default::default() };
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(700.0, 460.0));
    let pointer = pos2(660.0, 150.0);
    let mut render = |time, events| {
        ctx.run(egui::RawInput { screen_rect: Some(screen), time: Some(time), events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                launcher.render_custom_tab(ui, &mut form, 245.0);
                ui.label("Dialog footer");
            });
        })
    };
    let first = render(0.0, vec![egui::Event::PointerMoved(pointer)]);
    assert!(visible_label(&first, "LiteLoader").is_none());
    let footer = visible_label(&first, "Dialog footer").context("Missing footer")?;
    let _ = render(0.1, vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -800.0),
        modifiers: egui::Modifiers::NONE,
    }]);
    let after = render(0.6, Vec::new());
    let bottom = visible_label(&after, "LiteLoader").context("Bottom loader control stayed clipped")?;
    assert!(bottom.y < footer.y);
    assert_eq!(visible_label(&after, "Dialog footer"), Some(footer));
    Ok(())
}

#[test]
fn new_instance_refresh_clears_highlights_and_keeps_fabric_version_on_disk() -> Result<()> {
    use egui::accesskit::Role;

    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
    launcher.dialog = Some(Dialog::New(Box::new(NewForm {
        name: "Refresh Probe".into(),
        name_customized: true,
        version: "26.4.1".into(),
        version_highlight_cleared: true,
        mod_loader: ModLoaderChoice::Fabric,
        loader_version: "0.20.0".into(),
        loader_highlight_cleared: true,
        loaders_loading: true,
        loader_request_id: 42,
        ..Default::default()
    })));
    launcher.tx.send(Event::Versions(Ok(serde_json::from_value(serde_json::json!([{
        "id": "26.4.1", "type": "release", "url": "https://example.invalid/version.json",
        "releaseTime": "2026-12-01T00:00:00Z"
    }]))?)))?;
    let loader = |version: &str, recommended| minecraft::LoaderVersionInfo {
        version: version.into(), release_time: String::new(), kind: "release".into(), recommended,
    };
    launcher.tx.send(Event::LoaderVersions(42, Ok(vec![loader("0.20.1", true), loader("0.20.0", false)])))?;
    launcher.events(&ctx);
    let Some(Dialog::New(mut form)) = launcher.dialog.take() else {
        anyhow::bail!("Expected custom instance draft");
    };
    let mut render = |events| ctx.run(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(760.0, 710.0))),
        events, ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
    });
    let _ = render(vec![]);
    let out = render(vec![]);
    let tree = out.platform_output.accesskit_update.as_ref().context("New instance tree")?;
    for version in ["26.4.1", "0.20.1", "0.20.0"] {
        assert_eq!(accessibility_node(tree, Role::ListBoxOption, version)?.1.is_selected(), Some(false));
    }
    for button in ["Help", "OK"] {
        let pos = find_label_recursive(&out, button)?;
        for pressed in [true, false] {
            let result = render(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            }]);
            if button == "Help" && !pressed {
                assert!(result.platform_output.commands.iter().any(|cmd| matches!(cmd,
                    egui::OutputCommand::OpenUrl(url) if url.url == "https://prismlauncher.org/wiki/help-pages/Vanilla-platform"
                )));
            }
        }
    }
    let instance = launcher.instances.iter().find(|i| i.name == "Refresh Probe").context("Missing saved draft")?;
    let pack: serde_json::Value = serde_json::from_slice(&fs::read(instance.path.join("mmc-pack.json"))?)?;
    let components = pack["components"].as_array().context("Missing components")?;
    for (uid, version) in [("net.minecraft", "26.4.1"), ("net.fabricmc.fabric-loader", "0.20.0")] {
        assert!(components.iter().any(|c| c["uid"] == uid && c["version"] == version), "{pack}");
    }
    Ok(())
}

#[test]
fn new_instance_shell_renders_location_combobox_full_height_sidebar_and_recommended_loader() -> Result<()> {
    let root = tempfile::tempdir()?;
    let alt_dir = root.path().join("alt-instances");
    fs::create_dir_all(&alt_dir)?;
    let alt_dir_str = alt_dir.display().to_string();

    let store = Store::new(root.path().join("profile"))?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.theme = Theme::Dark;
    launcher.preferences.theme_name = "Dark".into();
    launcher.apply_theme(&ctx);
    launcher.preferences.additional_instance_dirs = vec![alt_dir_str.clone()];
    launcher.preferences.last_used_inst_dir = alt_dir_str.clone();
    launcher.versions = serde_json::from_value(serde_json::json!([{
        "id": "1.21.1", "type": "release", "url": "https://example.invalid/version.json",
        "releaseTime": "2024-08-08T00:00:00Z"
    }]))?;

    launcher.open_new_instance(&ctx, String::new());
    let Some(Dialog::New(mut form)) = launcher.dialog.take() else {
        anyhow::bail!("Expected New dialog");
    };
    assert_eq!(form.selected_inst_dir, alt_dir_str);

    // Event::LoaderVersions must select the recommended version rather than blindly taking index 0
    form.mod_loader = ModLoaderChoice::Forge;
    form.loaders_loading = true;
    form.loader_request_id = 77;
    launcher.dialog = Some(Dialog::New(form));
    launcher.tx.send(Event::LoaderVersions(
        77,
        Ok(vec![
            minecraft::LoaderVersionInfo {
                version: "47.2.9".into(),
                release_time: "2024-08-10T00:00:00Z".into(),
                kind: "release".into(),
                recommended: false,
            },
            minecraft::LoaderVersionInfo {
                version: "47.2.6".into(),
                release_time: "2024-08-01T00:00:00Z".into(),
                kind: "release".into(),
                recommended: true,
            },
        ]),
    ))?;
    launcher.events(&ctx);
    let Some(Dialog::New(mut form)) = launcher.dialog.take() else {
        anyhow::bail!("Expected New dialog after event");
    };
    assert_eq!(form.loader_version, "47.2.6");
    form.loader_search = "audit-missing".into();
    form.loader_version.clear();
    form.update_custom_name();
    assert!(form.can_create_custom());
    assert_eq!(form.name, form.version);
    form.loader_search.clear();
    assert!(!form.can_create_custom());
    form.loader_version = "47.2.6".into();
    form.update_custom_name();

    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(730.0, 710.0));
    let output = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
    });
    let tree = output.platform_output.accesskit_update.as_ref().context("New Instance accessibility tree")?;
    use egui::accesskit::Role;
    accessibility_node(tree, Role::TabList, "New instance pages")?;
    assert_eq!(accessibility_node(tree, Role::Tab, "Custom")?.1.is_selected(), Some(true));
    assert_eq!(accessibility_node(tree, Role::ListBoxOption, "1.21.1")?.1.is_selected(), Some(true));
    assert_eq!(accessibility_node(tree, Role::ListBoxOption, "47.2.6")?.1.is_selected(), Some(true));

    // Sidebar spans full height beside the footer buttons ("Technic" left of "OK") and has no blue bar
    let find_text_rect = |label: &str| {
        output.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text == label => {
                Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
            }
            _ => None,
        })
    };
    let ok_rect = find_text_rect("OK").context("Missing OK button")?;
    let custom_tab_rect = find_text_rect("Custom").context("Missing Custom sidebar tab")?;
    let import_tab_rect = find_text_rect("Import").context("Missing Import sidebar tab")?;
    let technic_tab_rect = find_text_rect("Technic").context("Missing Technic sidebar tab")?;
    assert!(import_tab_rect.top() > custom_tab_rect.bottom(), "Sidebar items must stack vertically");
    assert!(technic_tab_rect.top() > import_tab_rect.bottom(), "Sidebar items must stack vertically");
    assert!(technic_tab_rect.right() < 160.0, "Sidebar must stay constrained inside left column");

    let location_text = find_text_rect(&alt_dir_str).context("Missing Location ComboBox value")?;
    assert!(location_text.width() > 0.0);

    let has_blue_bar = output.shapes.iter().any(|s| match &s.shape {
        egui::Shape::Rect(r) => r.fill == Color32::from_rgb(0, 120, 212),
        _ => false,
    });
    assert!(!has_blue_bar, "Unexpected Windows blue accent inside New Instance dialog");

    let has_prism_green = output.shapes.iter().any(|s| match &s.shape {
        egui::Shape::Rect(r) => r.fill == Color32::from_rgb(150, 219, 89),
        _ => false,
    });
    assert!(has_prism_green, "Expected upstream #96DB59 green selection highlight");
    assert!(ok_rect.bottom() > 500.0);

    // Verify Name, Group, and Location right edges align within 2px and Location hides when additional_instance_dirs is empty
    fn push_rects(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(r) if r.fill != Color32::TRANSPARENT || r.stroke != Stroke::NONE => {
                out.push(r.rect);
            }
            egui::Shape::Vec(items) => {
                for item in items {
                    push_rects(item, out);
                }
            }
            _ => {}
        }
    }
    let mut all_rects = Vec::new();
    for s in &output.shapes {
        push_rects(&s.shape, &mut all_rects);
    }
    let mut header_input_rects: Vec<egui::Rect> = all_rects
        .iter()
        .copied()
        .filter(|r| {
            (r.height() - 23.0).abs() <= 2.0 && r.width() > 300.0 && r.top() < 110.0
        })
        .collect();
    header_input_rects.sort_by(|a, b| a.top().total_cmp(&b.top()));
    header_input_rects.dedup_by(|a, b| (a.top() - b.top()).abs() < 2.0);
    assert_eq!(
        header_input_rects.len(),
        3,
        "Expected Name, Group, and Location 23px header rects, got {:?}; wide header rects: {:?}",
        header_input_rects,
        all_rects.iter().copied().filter(|r| r.width() > 300.0 && r.top() < 120.0).collect::<Vec<_>>()
    );
    let name_right = header_input_rects[0].right();
    for rect in &header_input_rects[1..] {
        assert!(
            (rect.right() - name_right).abs() <= 2.0,
            "Header input right edges misaligned: expected {name_right}, got {}",
            rect.right()
        );
    }

    launcher.preferences.additional_instance_dirs.clear();
    let no_loc_output = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
    });
    let has_location_label = no_loc_output.shapes.iter().any(|s| match &s.shape {
        egui::Shape::Text(t) => t.galley.job.text == "Location:",
        _ => false,
    });
    assert!(has_location_label, "The upstream dialog displays its default location even without additional folders");

    form.loader_version.clear();
    form.available_loaders.clear();
    form.loaders_loading = true;
    form.loader_request_id = 78;
    launcher.dialog = Some(Dialog::New(form));
    launcher.tx.send(Event::LoaderVersions(77, Err(anyhow::anyhow!("Stale loader error"))))?;
    launcher.tx.send(Event::LoaderVersions(78, Err(anyhow::anyhow!("Loader service unavailable"))))?;
    launcher.events(&ctx);
    let Some(Dialog::New(mut form)) = launcher.dialog.take() else {
        anyhow::bail!("Expected the New dialog to remain open after a loader error");
    };
    assert_eq!(form.loader_error.as_deref(), Some("Loader service unavailable"));
    assert!(!form.loaders_loading);
    assert!(!form.can_create_custom());
    let failure = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
    });
    for label in ["Loader service unavailable", "Retry"] {
        assert!(failure.shapes.iter().any(|shape| matches!(&shape.shape,
            egui::Shape::Text(text) if text.galley.job.text == label)));
    }
    form.mod_loader = ModLoaderChoice::None;
    launcher.load_loaders(&ctx, &mut form);
    assert!(form.loader_error.is_none());
    assert!(form.can_create_custom());
    Ok(())
}

#[test]
fn custom_page_renders_dual_version_select_widgets_with_aligned_rows_and_full_visibility() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().join("profile"))?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.versions = serde_json::from_value(serde_json::json!([
        {
            "id": "26.3", "type": "release", "url": "https://example.invalid/26.3.json",
            "releaseTime": "2026-09-15T12:00:00Z"
        },
        {
            "id": "26.2", "type": "release", "url": "https://example.invalid/26.2.json",
            "releaseTime": "2026-06-16T12:00:00Z"
        }
    ]))?;

    let mut form = NewForm {
        version: "26.3".into(),
        mod_loader: ModLoaderChoice::Forge,
        loader_version: "66.1.8".into(),
        loader_request_id: 1,
        available_loaders: vec![
            minecraft::LoaderVersionInfo {
                version: "66.1.8".into(),
                release_time: "2026-09-16T10:00:00Z".into(),
                kind: "release".into(),
                recommended: true,
            },
            minecraft::LoaderVersionInfo {
                version: "66.1.9".into(),
                release_time: "2026-09-18T10:00:00Z".into(),
                kind: "release".into(),
                recommended: false,
            },
        ],
        ..Default::default()
    };

    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(730.0, 710.0));
    let output = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
    });

    let find_all = |label: &str| -> Vec<(Pos2, egui::Rect)> {
        output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == label => {
                    let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                    s.clip_rect.contains(rect.center()).then_some((t.pos, rect))
                }
                _ => None,
            })
            .collect()
    };

    // Both top and bottom tables render "Version", "Released", "Type" headers and NO "<Loader> Versions for ..." label
    assert_eq!(find_all("Version").len(), 2, "Expected 2 Version column headers");
    assert_eq!(find_all("Released").len(), 2, "Expected 2 Released column headers");
    assert_eq!(find_all("Type").len(), 2, "Expected 2 Type column headers");
    assert!(find_all("Forge Versions for 26.3").is_empty(), "Must remove old non-upstream header");
    assert!(find_all("Search").len() == 2 && output.shapes.iter().any(|s| match &s.shape {
        egui::Shape::Text(t) => t.galley.job.text == "Search",
        _ => false,
    }));

    // Starred recommended row ("26.3") and non-starred row ("26.2") must align horizontally at exact same X
    let mc_top = find_all("26.3");
    let mc_second = find_all("26.2");
    assert!(!mc_top.is_empty() && !mc_second.is_empty());
    assert!((mc_top[0].0.x - mc_second[0].0.x).abs() < 0.5, "Non-starred MC row X must match starred row X");

    let loader_rec = find_all("66.1.8");
    let loader_second = find_all("66.1.9");
    assert!(!loader_rec.is_empty() && !loader_second.is_empty());
    assert!((loader_rec[0].0.x - loader_second[0].0.x).abs() < 0.5, "Non-starred loader row X must match starred row X");

    // All Filter + Mod Loader controls + both Refresh buttons + full cell text are visible unclipped at 730x710
    assert_eq!(find_all("Releases").len(), 1);
    assert_eq!(find_all("Snapshots").len(), 1);
    assert_eq!(find_all("Experiments").len(), 1);
    assert_eq!(find_all("LiteLoader").len(), 1);
    assert_eq!(find_all("Mod Loader").len(), 1);
    assert_eq!(find_all("Refresh").len(), 2);
    assert!(!find_all("08-08-2024").is_empty() || !find_all("15-09-2026").is_empty());
    assert!(!find_all("release").is_empty());

    // Strict 1:1 pixel geometry assertions for footer buttons, sidebar, and Search vs table right edge
    for btn_label in ["OK", "Cancel", "Help"] {
        let text_pos = find_all(btn_label).into_iter().next().expect("footer button text").1;
        let btn_rect = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.rect.contains(text_pos.center()) && r.rect.width() < 120.0 && r.rect.height() < 40.0 => Some(r.rect),
                _ => None,
            })
            .next()
            .expect("footer button rect");
        assert!(
            (btn_rect.width() - 78.0).abs() <= 2.0 && (btn_rect.height() - 24.0).abs() <= 2.0,
            "Footer button {btn_label} expected ~78x24, got {:?}",
            btn_rect.size()
        );
    }
    let sidebar_ftb = find_all("FTB App Import");
    assert_eq!(sidebar_ftb.len(), 1, "FTB App Import must fit unclipped inside 134px sidebar");
    assert!(sidebar_ftb[0].1.right() <= 146.0, "Sidebar label overflowed 134px column");
    fn collect_rects(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(r) if r.fill != Color32::TRANSPARENT || r.stroke != Stroke::NONE => {
                out.push(r.rect);
            }
            egui::Shape::Vec(items) => {
                for item in items {
                    collect_rects(item, out);
                }
            }
            _ => {}
        }
    }
    let mut painted_rects = Vec::new();
    for s in &output.shapes {
        collect_rects(&s.shape, &mut painted_rects);
    }
    let top_search = find_all("Search")[0].1;
    let search_frame = painted_rects
        .iter()
        .copied()
        .find(|r| r.contains(top_search.center()) && (r.height() - 23.0).abs() <= 2.0)
        .unwrap_or_else(|| {
            let near: Vec<_> = painted_rects.iter().copied().filter(|r| r.contains(top_search.center())).collect();
            panic!("Missing 23px top Search frame rect; containing rects: {near:?}");
        });
    let top_table_header = find_all("Version")[0].1;
    let table_frame = painted_rects
        .iter()
        .copied()
        .filter(|r| r.contains(top_table_header.center()) && r.height() > 100.0 && r.left() > 100.0)
        .min_by(|a, b| a.width().total_cmp(&b.width()))
        .expect("top table frame rect");
    assert!(
        (search_frame.right() - table_frame.right()).abs() <= 1.0,
        "Search box right ({}) must align flush with Version table right ({})",
        search_frame.right(),
        table_frame.right()
    );

    // Even on compact 555px body heights (e.g. 125%-150% DPI displays), all 6 loader radios + Refresh stay visible
    let compact = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(730.0, 580.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 540.0));
        },
    );
    let compact_liteloader = compact.shapes.iter().filter(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.job.text == "LiteLoader" => {
            s.clip_rect.contains(t.pos + t.galley.size() * 0.5)
        }
        _ => false,
    }).count();
    let compact_refreshes = compact.shapes.iter().filter(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.job.text == "Refresh" => {
            s.clip_rect.contains(t.pos + t.galley.size() * 0.5)
        }
        _ => false,
    }).count();
    let compact_searches = compact.shapes.iter().filter(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.job.text == "Search" => {
            s.clip_rect.contains(t.pos + t.galley.size() * 0.5)
        }
        _ => false,
    }).count();
    assert_eq!(compact_liteloader, 1, "LiteLoader must remain visible even at compact 580px window height");
    assert_eq!(compact_refreshes, 2, "Both Refresh buttons must remain visible even at compact 580px window height");
    assert_eq!(compact_searches, 2, "Both Search boxes must remain visible even at compact 580px window height");

    // At Prism Launcher's 730x626 window height, sidebar bottom and OK button align flush with zero dead void below Custom frame
    let exact_screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(730.0, 626.0));
    let exact_out = ctx.run(
        egui::RawInput {
            screen_rect: Some(exact_screen),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(Margin::same(11)))
                .show(ctx, |ui| {
                    let avail_h = ui.available_height();
                    launcher.new_instance(ui, &mut form, avail_h)
                });
        },
    );
    let mut exact_rects = Vec::new();
    for s in &exact_out.shapes {
        collect_rects(&s.shape, &mut exact_rects);
    }
    let exact_find = |label: &str| -> Vec<egui::Rect> {
        exact_out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == label => {
                    let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                    s.clip_rect.contains(rect.center()).then_some(rect)
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(exact_find("Refresh").len(), 2, "Both Refresh buttons must be unclipped at 730x626");
    assert_eq!(exact_find("Search").len(), 2, "Both Search bars must be unclipped at 730x626");
    assert_eq!(exact_find("LiteLoader").len(), 1, "LiteLoader must be unclipped at 730x626");
    let custom_tab_y = exact_find("Custom")[0].center().y;
    let technic_tab_y = exact_find("Technic")[0].center().y;
    assert!(
        (technic_tab_y - custom_tab_y - 320.0).abs() <= 4.0,
        "Sidebar items must use 40px row pitch (expected ~320px span across 8 steps, got {})",
        technic_tab_y - custom_tab_y
    );
    let sidebar_rect = exact_rects
        .iter()
        .copied()
        .find(|r| (r.width() - 134.0).abs() <= 2.0 && r.height() > 360.0)
        .expect("sidebar frame rect at 730x626");
    let ok_text = exact_find("OK")[0];
    let ok_btn = exact_rects
        .iter()
        .copied()
        .find(|r| r.contains(ok_text.center()) && (r.height() - 24.0).abs() <= 2.0)
        .expect("OK button rect at 730x626");
    assert!(
        (sidebar_rect.bottom() - ok_btn.bottom()).abs() <= 3.0,
        "Sidebar bottom ({}) must align flush with OK button bottom ({})",
        sidebar_rect.bottom(),
        ok_btn.bottom()
    );
    let custom_frame = exact_rects
        .iter()
        .copied()
        .find(|r| r.left() > 140.0 && r.width() > 500.0 && r.height() > 300.0)
        .expect("Custom ScrollArea frame rect at 730x626");
    assert!(
        (ok_btn.top() - custom_frame.bottom()).abs() <= 9.0,
        "Custom frame bottom ({}) should sit right above OK ({}) without dead void",
        custom_frame.bottom(),
        ok_btn.top()
    );
    let template_label = exact_find("Use instance template")
        .into_iter()
        .next()
        .expect("Use instance template checkbox on footer row");
    assert!(
        (template_label.center().y - ok_btn.center().y).abs() <= 3.0 && template_label.right() < ok_btn.left(),
        "Use instance template ({template_label:?}) must sit on the left of the footer row left of OK ({ok_btn:?})"
    );

    // Selecting None renders rounded paintInfoLabel plaque with "No mod loader is selected."
    form.mod_loader = ModLoaderChoice::None;
    form.available_loaders.clear();
    form.loader_version.clear();
    let none_output = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
    });
    assert!(none_output.shapes.iter().any(|s| match &s.shape {
        egui::Shape::Text(t) => t.galley.job.text == "No mod loader is selected.",
        _ => false,
    }));
    assert!(none_output.shapes.iter().any(|s| match &s.shape {
        egui::Shape::Rect(r) => r.corner_radius == egui::CornerRadius::same(5),
        _ => false,
    }));
    Ok(())
}

#[test]
fn gamescope_toolbar_close_sends_a_viewport_close_command() -> Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().to_owned())?);
    let mut render = |gamescope, events| {
        launcher.gamescope = gamescope;
        ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 500.0))),
            events,
            ..Default::default()
        }, |ctx| {
            egui::TopBottomPanel::top("tb").show(ctx, |ui| launcher.toolbars(ui));
        })
    };
    let close_position = |output: &egui::FullOutput| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == "Close Window" => {
                Some(text.pos + text.galley.size() * 0.5)
            }
            _ => None,
        })
    };
    assert!(close_position(&render(false, vec![])).is_none());
    let pos = close_position(&render(true, vec![])).context("Missing Gamescope close button")?;
    let click = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = render(true, vec![egui::Event::PointerMoved(pos), click(true)]);
    let result = render(true, vec![click(false)]);
    assert!(result.viewport_output[&egui::ViewportId::ROOT].commands.iter()
        .any(|cmd| matches!(cmd, egui::ViewportCommand::Close)));
    Ok(())
}

#[test]
fn view_menu_orders_themes_status_and_toolbar_lock() -> Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
    let mut frame = |events| {
        ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
            events,
            ..Default::default()
        }, |ctx| {
            egui::TopBottomPanel::top("menu").show(ctx, |ui| launcher.menu_bar(ui));
        })
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
    };
    let view = setup_label(&frame(vec![]), "View").context("View")?;
    frame(vec![egui::Event::PointerMoved(view), click(view, true)]);
    frame(vec![click(view, false)]);
    let menu = frame(vec![]);
    let themes = setup_label(&menu, "Themes").context("Themes")?;
    let status = setup_label(&menu, "Status Bar").context("Status Bar")?;
    let lock = setup_label(&menu, "Lock Toolbars").context("Lock Toolbars")?;
    assert!(themes.y < status.y && status.y < lock.y);
    assert!(setup_label(&menu, "Show Launcher Toolbar").is_none());
    frame(vec![egui::Event::PointerMoved(themes)]);
    frame(vec![]);
    let bright = setup_label(&frame(vec![]), "Bright").context("Bright")?;
    frame(vec![egui::Event::PointerMoved(bright), click(bright, true)]);
    frame(vec![click(bright, false)]);
    assert_eq!(launcher.preferences.theme_name, "Bright");
    assert_eq!(Preferences::read(root.path())?.theme_name, "Bright");
    Ok(())
}

#[test]
fn toolbar_folders_dropdown_matches_compact_upstream_menu_metrics() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 500.0));

    let closed = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
        egui::TopBottomPanel::top("tb").show(ctx, |ui| launcher.toolbars(ui));
    });
    let folders_pos = closed
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text == "Folders" => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
        .context("Missing Folders toolbar button")?;

    let click = |pressed| egui::Event::PointerButton {
        pos: folders_pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::PointerMoved(folders_pos), click(true)],
            ..Default::default()
        },
        |ctx| {
            egui::TopBottomPanel::top("tb").show(ctx, |ui| launcher.toolbars(ui));
        },
    );
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![click(false)],
            ..Default::default()
        },
        |ctx| {
            egui::TopBottomPanel::top("tb").show(ctx, |ui| launcher.toolbars(ui));
        },
    );
    let open = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            egui::TopBottomPanel::top("tb").show(ctx, |ui| launcher.toolbars(ui));
        },
    );

    let text_center_y = |label: &str| -> Result<f32> {
        open.shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == label => {
                    Some(t.pos.y + t.galley.size().y * 0.5)
                }
                _ => None,
            })
            .with_context(|| format!("Missing menu item {label}"))
    };

    let y_root = text_center_y("Launcher Data")?;
    let y_logs = text_center_y("Launcher Logs")?;
    let y_inst = text_center_y("Instances")?;
    let y_widgets = text_center_y("Widget Themes")?;
    let y_icons = text_center_y("Icon Themes")?;
    assert!((y_logs - y_root - 24.0).abs() <= 0.5, "Row pitch expected 24px, got {}", y_logs - y_root);
    assert!((y_inst - y_logs - 27.0).abs() <= 0.5, "Separator pitch expected 27px, got {}", y_inst - y_logs);
    assert!((y_icons - y_widgets - 24.0).abs() <= 0.5, "Icon Themes should occupy one menu row");
    let mut previous = y_inst;
    for label in ["Instance Template", "Instance Icons", "Mods (Quick Access)", "Skins",
        "Auto Downloaded Java", "Widget Themes", "Icon Themes"] {
        let y = text_center_y(label)?;
        assert!(y > previous, "Unexpected order for {label}");
        previous = y;
    }
    text_center_y("Instance Template")?;
    text_center_y("Mods (Quick Access)")?;
    text_center_y("Auto Downloaded Java")?;

    fn collect_popup_rects(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(r) if r.fill != Color32::TRANSPARENT || r.stroke != Stroke::NONE => out.push(r.rect),
            egui::Shape::Vec(items) => items.iter().for_each(|s| collect_popup_rects(s, out)),
            _ => {}
        }
    }
    let mut rects = Vec::new();
    for s in &open.shapes {
        collect_popup_rects(&s.shape, &mut rects);
    }
    let popup_rect = rects
        .into_iter()
        .find(|r| r.height() > 200.0 && r.width() > 90.0 && r.width() < 200.0)
        .context("Missing Folders dropdown popup rect")?;
    assert!(popup_rect.width() <= 190.0, "Folders dropdown too wide: {}", popup_rect.width());
    assert!(popup_rect.height() <= 286.0, "Folders dropdown too tall: {}", popup_rect.height());
    Ok(())
}

#[test]
fn custom_page_search_filters_and_routes_arrow_keys_with_empty_loader_fallback() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().join("profile"))?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.versions = serde_json::from_value(serde_json::json!([
        {
            "id": "26.3", "type": "release", "url": "https://example.invalid/26.3.json",
            "releaseTime": "2026-09-15T12:00:00Z"
        },
        {
            "id": "26.2", "type": "release", "url": "https://example.invalid/26.2.json",
            "releaseTime": "2026-06-16T12:00:00Z"
        }
    ]))?;

    let mut form = NewForm {
        version: "26.3".into(),
        mod_loader: ModLoaderChoice::LiteLoader,
        loaders_loading: false,
        loader_request_id: 2,
        ..Default::default()
    };

    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(730.0, 710.0));
    let first_out = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
    });

    // Empty loader list after loading finishes keeps <mc> name & allows Vanilla creation
    assert!(first_out.shapes.iter().any(|s| match &s.shape {
        egui::Shape::Text(t) => t.galley.job.text.contains("No versions are currently available for Minecraft 26.3"),
        _ => false,
    }));
    assert_eq!(form.name, "26.3");

    // Pressing Down Arrow while top Search box has focus moves selection from 26.3 -> 26.2
    let top_search_id = Id::new("custom_versions_table_search");
    ctx.memory_mut(|m| m.request_focus(top_search_id));
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::Key {
                key: egui::Key::ArrowDown,
                physical_key: Some(egui::Key::ArrowDown),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
        },
    );
    assert_eq!(form.version, "26.2");

    // Loader fetch started when switching 26.3 -> 26.2; complete it with 0 builds
    let req_id = form.loader_request_id;
    launcher.dialog = Some(Dialog::New(Box::new(form)));
    launcher.tx.send(Event::LoaderVersions(req_id, Ok(Vec::new())))?;
    launcher.events(&ctx);
    let Some(Dialog::New(mut form)) = launcher.dialog.take() else {
        anyhow::bail!("Expected New dialog after loader event");
    };

    // Search filtering updates the filtered visible list cleanly
    form.search = "26.2".into();
    let filtered_indices = launcher.filter_versions(&form);
    assert_eq!(filtered_indices, vec![1]);
    form.search.clear();

    // Clicking OK creates a Vanilla instance when loader has 0 compatible builds
    let ready_out = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
        },
    );
    let ok_pos = ready_out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text == "OK" => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
        .context("Missing OK button")?;
    let click = |pressed| egui::Event::PointerButton {
        pos: ok_pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::PointerMoved(ok_pos), click(true)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
        },
    );
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![click(false)],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
        },
    );
    let created = launcher.store.list()?;
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].version, "26.2");
    Ok(())
}

#[test]
fn empty_instance_grid_centers_and_wraps_the_welcome_plaque() -> Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);

    for width in [640.0, 260.0] {
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(width, 400.0));
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.instance_grid(ui));
        });
        let text = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text.starts_with("Welcome!") => Some(text),
            _ => None,
        }).context("Missing welcome text")?;
        let plaque = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect) if rect.corner_radius == egui::CornerRadius::same(5) => Some(rect),
            _ => None,
        }).context("Missing welcome plaque")?;

        assert_eq!(text.galley.job.text, "Welcome!\nClick \"Add Instance\" to get started.");
        #[cfg(windows)]
        if fs::File::open(windows_fonts_dir().join("tahomabd.ttf")).is_ok() {
            assert_eq!(text.galley.job.sections[0].format.font_id.family,
                egui::FontFamily::Name(Arc::from(WINDOWS_WELCOME_BOLD)));
            let passes = output.shapes.iter().filter(|shape| matches!(&shape.shape,
                egui::Shape::Text(text) if text.galley.job.text.starts_with("Welcome!"))).count();
            assert_eq!(passes, 1);
        }
        assert!((plaque.rect.center() - screen.center()).length() < 1.0);
        assert!((plaque.rect.size() - text.galley.size() - vec2(20.0, 20.0)).length() < 1.0);
        assert!(screen.contains_rect(plaque.rect));
        if width < 300.0 {
            assert!(text.galley.rows.len() > 2);
        }
    }
    Ok(())
}

#[test]
fn curseforge_tab_and_key_guidance_are_visible_without_a_client() -> Result<()> {
    fn find_text(shape: &egui::Shape, text: &str, exact: bool) -> Option<Pos2> {
        match shape {
            egui::Shape::Text(shape) => {
                let label = &shape.galley.job.text;
                let matches = if exact { label == text } else { label.contains(text) };
                matches.then(|| shape.pos + shape.galley.size() * 0.5)
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find_text(shape, text, exact)),
            _ => None,
        }
    }

    let temporary = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(temporary.path().into())?);
    launcher.dialog = Some(Dialog::New(Box::new(NewForm {
        tab: NewInstanceTab::CurseForge,
        name: "Draft modpack".to_owned(),
        name_customized: true,
        ..Default::default()
    })));
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
    let mut positions = [None; 3];
    for _ in 0..2 {
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        }, |ctx| {
            launcher.show_dialog(ctx);
        });
        for (position, (text, exact)) in positions.iter_mut().zip([
            ("CurseForge", true),
            ("requires a configured API key", false),
            ("Open Services Settings", true),
        ]) {
            if let Some(found) = output.shapes.iter().find_map(|shape| find_text(&shape.shape, text, exact)) {
                *position = Some(found);
            }
        }
    }
    assert!(positions.iter().all(Option::is_some));
    let button = positions[2].unwrap();
    for pressed in [true, false] {
        let _ = ctx.run(egui::RawInput {
            screen_rect: Some(screen),
            events: vec![
                egui::Event::PointerMoved(button),
                egui::Event::PointerButton {
                    pos: button,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        }, |ctx| {
            launcher.show_dialog(ctx);
        });
    }
    assert!(matches!(launcher.dialog, Some(Dialog::Settings(SettingPage::Services))));
    assert!(launcher.request_close_dialog(&ctx));
    assert!(matches!(&launcher.dialog, Some(Dialog::New(form))
        if form.tab == NewInstanceTab::CurseForge && form.name == "Draft modpack"));
    Ok(())
}

#[test]
fn saved_curseforge_key_is_loaded_on_launcher_startup() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let key = "fixture-cf-key";
    for alias in ["FlameKeyOverride", "CFKeyOverride"] {
        fs::write(
            temporary.path().join("prism-rust.json"),
            serde_json::to_vec(&BTreeMap::from([(alias, key)]))?,
        )?;
        let preferences = Preferences::read(temporary.path())?;
        assert_eq!(preferences.flame_key_override, key);
        preferences.write(temporary.path())?;
    }

    let launcher = Launcher::new_with_context(
        &Context::default(),
        Store::new(temporary.path().into())?,
    );
    assert_eq!(launcher.preferences.flame_key_override, key);
    assert!(launcher.curseforge_client().is_ok());
    Ok(())
}

#[test]
fn curseforge_uses_default_key_out_of_the_box_when_unconfigured() -> Result<()> {
    let _guard = crate::build_config::tests::EnvVarGuard::remove("PRISM_CURSEFORGE_API_KEY");
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    assert!(launcher.preferences.flame_key_override.is_empty());
    assert!(launcher.curseforge_client().is_ok());
    launcher.open_new_instance(&ctx, String::new());
    let Some(Dialog::New(form)) = launcher.dialog.take() else {
        anyhow::bail!("Expected Dialog::New to open");
    };
    assert!(
        form.flame.is_ok(),
        "New Instance -> CurseForge must work out of the box with Prism Launcher's default key: {:?}",
        form.flame.as_ref().err()
    );
    Ok(())
}

#[test]
fn custom_version_filters_keep_selection_in_the_visible_list() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.versions = [
        ("1.21.1", "release"),
        ("24w20a", "snapshot"),
        ("b1.8.1", "old_beta"),
        ("a1.2.6", "old_alpha"),
        ("experimental-1", "experiment"),
    ].into_iter().map(|(id, kind)| serde_json::from_value(serde_json::json!({
        "id": id, "type": kind, "url": "https://example.test/version.json"
    }))).collect::<std::result::Result<_, _>>()?;
    let mut form = NewForm { version: "1.21.1".into(), ..Default::default() };
    assert_eq!(launcher.filter_versions(&form), vec![0]);

    let render = |launcher: &mut Launcher, form: &mut NewForm| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 660.0))),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, form, 620.0));
        });
    };

    form.filter_releases = false;
    for (kind, index) in [("snapshot", 1), ("old_beta", 2), ("old_alpha", 3), ("experiment", 4)] {
        form.filter_snapshots = kind == "snapshot";
        form.filter_betas = kind == "old_beta";
        form.filter_alphas = kind == "old_alpha";
        form.filter_experiments = kind == "experiment";
        assert_eq!(launcher.filter_versions(&form), vec![index]);
        render(&mut launcher, &mut form);
        assert_eq!(form.version, launcher.versions[index].id);
    }

    form.filter_experiments = false;
    assert_eq!(launcher.filter_versions(&form), vec![0, 1, 2, 3, 4]);
    form.search = "no matching version".into();
    render(&mut launcher, &mut form);
    assert!(form.version.is_empty());
    form.search.clear();
    render(&mut launcher, &mut form);
    assert_eq!(form.version, "1.21.1");
    Ok(())
}

#[test]
fn custom_filter_deselecting_alphas_keeps_the_nearest_experiment() -> Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
    launcher.versions = [
        ("1.21.11_unobfuscated", "experiment"),
        ("1.16_combat-1", "experiment"),
        ("1.14 combat-212796", "experiment"),
        ("a1.2.6", "old_alpha"),
    ].into_iter().map(|(id, kind)| serde_json::from_value(serde_json::json!({
        "id": id, "type": kind, "url": "https://example.test/version.json"
    }))).collect::<std::result::Result<_, _>>()?;
    let mut form = NewForm {
        version: "a1.2.6".into(), filter_releases: false, filter_alphas: true,
        filter_experiments: true, ..Default::default()
    };
    let mut frame = |events| ctx.run(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(820.0, 720.0))),
        events, ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| launcher.new_instance(ui, &mut form, 630.0));
    });
    frame(vec![]);
    let pos = find_label_recursive(&frame(vec![]), "Alphas")?;
    for pressed in [true, false] {
        frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
        }]);
    }
    assert!(!form.filter_alphas && form.filter_experiments);
    assert_eq!(form.version, "1.14 combat-212796");
    Ok(())
}

#[test]
fn version_picker_exposes_selection_and_moves_it_with_the_keyboard() -> Result<()> {
    use egui::accesskit::{Action, ActionRequest, Role};
    let ctx = Context::default();
    ctx.enable_accesskit();
    let versions = ["1.21.4", "1.21.3", "1.21.2"];
    let mut selected = versions[1].to_owned();
    let mut search = String::new();
    let render = |selected: &mut String, search: &mut String, events| {
        ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(600.0, 360.0))),
            events,
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                Launcher::render_version_select_widget(ui, VersionSelectSpec {
                    id_salt: "accessible_test_versions", accessible_name: "Minecraft versions", width: 500.0, section_height: 250.0,
                    loading: false, error: None, empty_message: "No versions", star_tex_id: None,
                    allow_manual_entry: true, scroll_to_selection: false,
                }, selected, search, versions.len(), |index| VersionTableCell {
                    version: versions[index], release_time: "2025-01-01T00:00:00Z", kind: "release",
                    recommended: index == 0, installed: false,
                });
            });
        }).platform_output.accesskit_update.expect("AccessKit tree")
    };
    let tree = render(&mut selected, &mut search, vec![]);
    let (target, option) = accessibility_node(&tree, Role::ListBoxOption, "1.21.3")?;
    assert_eq!(option.is_selected(), Some(true));
    render(&mut selected, &mut search, vec![egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::Click, target, data: None,
    })]);
    render(&mut selected, &mut search, vec![group_dialog_key(egui::Key::ArrowDown, true)]);
    assert_eq!(selected, "1.21.2");
    let tree = render(&mut selected, &mut search, vec![]);
    assert_eq!(accessibility_node(&tree, Role::ListBoxOption, "1.21.2")?.1.is_selected(), Some(true));
    Ok(())
}

#[test]
fn new_instance_all_tabs_render_headers_pinned_footer_and_framed_panes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_path_buf())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(780.0, 620.0));

    let find_all_in = |shapes: &[egui::epaint::ClippedShape], needle: &str, exact: bool| -> Vec<egui::Rect> {
        shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t)
                    if (exact && t.galley.job.text == needle)
                        || (!exact && t.galley.job.text.contains(needle)) =>
                {
                    let r = egui::Rect::from_min_size(t.pos, t.galley.size());
                    s.clip_rect.contains(r.center()).then_some(r)
                }
                _ => None,
            })
            .collect()
    };

    let tabs = [
        NewInstanceTab::Custom,
        NewInstanceTab::Import,
        NewInstanceTab::AtLauncher,
        NewInstanceTab::CurseForge,
        NewInstanceTab::Ftb,
        NewInstanceTab::FtbLegacy,
        NewInstanceTab::FtbAppImport,
        NewInstanceTab::Modrinth,
        NewInstanceTab::Technic,
    ];
    let mut baseline_ok_top: Option<f32> = None;

    for tab in tabs {
        let mut form = NewForm {
            tab,
            ..Default::default()
        };
        // A layout test must not start a search against another test's loopback server.
        form.modrinth.seed_test_state("", vec![], None);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    launcher.new_instance(ui, &mut form, 540.0);
                });
            },
        );

        let ok_rects = find_all_in(&output.shapes, "OK", true);
        assert_eq!(ok_rects.len(), 1, "Expected 1 OK button on {:?}", tab.title());
        let ok_rect = ok_rects[0];
        if let Some(expected_y) = baseline_ok_top {
            assert!(
                (ok_rect.top() - expected_y).abs() <= 1.5,
                "Tab {:?} footer OK shifted vertically ({} vs {})",
                tab.title(),
                ok_rect.top(),
                expected_y
            );
        } else {
            baseline_ok_top = Some(ok_rect.top());
        }

        let headers = find_all_in(&output.shapes, tab.title(), true);
        assert!(
            headers.iter().any(|r| r.left() > 140.0 && r.top() < 155.0),
            "Missing PageContainer header '{}' in right column (found: {headers:?})",
            tab.title()
        );

        match tab {
            NewInstanceTab::Import => {
                assert!(
                    !find_all_in(&output.shapes, "Local file or link to a direct download:", false).is_empty(),
                    "Import tab missing upstream label"
                );
                assert!(
                    find_all_in(&output.shapes, "Import from Zip or Modpack", true).is_empty(),
                    "Import tab kept stale non-upstream heading"
                );
            }
            NewInstanceTab::Ftb => {
                assert!(
                    !find_all_in(&output.shapes, "Many recent FTB modpacks", false).is_empty(),
                    "FTB tab missing upstream CurseForge note"
                );
            }
            NewInstanceTab::FtbAppImport => {
                assert!(
                    !find_all_in(&output.shapes, "Sort by Game Version", true).is_empty(),
                    "FTB App Import missing Sort by Game Version combo"
                );
                assert!(
                    find_all_in(&output.shapes, "Refresh", true).is_empty(),
                    "FTB App Import should not have a Refresh button"
                );
            }
            _ => {}
        }

        if matches!(
            tab,
            NewInstanceTab::AtLauncher
                | NewInstanceTab::Ftb
                | NewInstanceTab::FtbLegacy
                | NewInstanceTab::Modrinth
                | NewInstanceTab::Technic
        ) {
            let ver_labels = find_all_in(&output.shapes, "Version selected:", true);
            assert_eq!(
                ver_labels.len(),
                1,
                "Expected visible 'Version selected:' label even unselected on {}",
                tab.title()
            );
            assert!(
                ver_labels[0].bottom() < ok_rect.top(),
                "Tab {} 'Version selected:' overlapped footer OK ({} vs {})",
                tab.title(),
                ver_labels[0].bottom(),
                ok_rect.top()
            );
        }
    }

    // Verify Modrinth seeded with 2 packs stacks list items & description vertically,
    // keeps left-pane items strictly inside the left pane, and aligns Search flush with right edge.
    let mut form = NewForm {
        tab: NewInstanceTab::Modrinth,
        ..Default::default()
    };
    form.modrinth.seed_test_state(
        "",
        vec![
            modrinth::PackProject {
                id: "fo".into(),
                title: "Fabulously Optimized".into(),
                description: "Performance pack".into(),
                slug: Some("fabulously-optimized".into()),
                icon_url: None,
                author: Some("robotkoer".into()),
                body: Some("A simple Minecraft modpack.".into()),
                status: None,
                issues_url: None,
                source_url: None,
                wiki_url: None,
                discord_url: None,
                client_side: None,
                server_side: None,
                donation_urls: Vec::new(),
            },
            modrinth::PackProject {
                id: "spartan".into(),
                title: "Spartan Pack".into(),
                description: "Second pack".into(),
                slug: Some("spartan-pack".into()),
                icon_url: None,
                author: Some("tester".into()),
                body: None,
                status: None,
                issues_url: None,
                source_url: None,
                wiki_url: None,
                discord_url: None,
                client_side: None,
                server_side: None,
                donation_urls: Vec::new(),
            },
        ],
        Some("Cobblemon Official Modpack [Fabric] 1.8.4 for 1.21.1 — [Release]"),
    );
    let mr_out = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                launcher.new_instance(ui, &mut form, 540.0);
            });
        },
    );
    let fo_texts = find_all_in(&mr_out.shapes, "Fabulously Optimized", true);
    let spartan_texts = find_all_in(&mr_out.shapes, "Spartan Pack", true);
    let author_texts = find_all_in(&mr_out.shapes, "by robotkoer", true);
    let load_more_texts = find_all_in(&mr_out.shapes, "Load more", true);
    assert_eq!(fo_texts.len(), 2, "Expected Fabulously Optimized in list AND description");
    assert_eq!(spartan_texts.len(), 1, "Expected Spartan Pack in list");
    assert_eq!(author_texts.len(), 1, "Expected 'by robotkoer' in description");
    assert!(load_more_texts.is_empty());

    let (fo_list, fo_desc) = if fo_texts[0].left() < fo_texts[1].left() {
        (fo_texts[0], fo_texts[1])
    } else {
        (fo_texts[1], fo_texts[0])
    };
    assert!(
        (fo_list.left() - spartan_texts[0].left()).abs() <= 1.0
            && fo_list.bottom() < spartan_texts[0].top(),
        "Pack rows must stack strictly vertically (fo: {fo_list:?}, spartan: {:?})",
        spartan_texts[0]
    );
    assert!(
        fo_desc.bottom() <= author_texts[0].top()
            && (fo_desc.left() - author_texts[0].left()).abs() <= 2.0,
        "Description title and author must stack vertically (title: {fo_desc:?}, author: {:?})",
        author_texts[0]
    );
    let search_hint = find_all_in(&mr_out.shapes, "Search and filter...", true)[0];
    let mut mr_rects = Vec::new();
    fn collect_mr_rects(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(r) if r.fill != Color32::TRANSPARENT || r.stroke != Stroke::NONE => {
                out.push(r.rect);
            }
            egui::Shape::Vec(v) => {
                for s in v {
                    collect_mr_rects(s, out);
                }
            }
            _ => {}
        }
    }
    for s in &mr_out.shapes {
        collect_mr_rects(&s.shape, &mut mr_rects);
    }
    let search_box = mr_rects
        .iter()
        .copied()
        .find(|r| r.contains(search_hint.center()) && (r.height() - 23.0).abs() <= 2.0)
        .expect("Modrinth search frame rect");
    let desc_box = mr_rects
        .iter()
        .copied()
        .filter(|r| r.contains(fo_desc.center()) && r.height() > 150.0 && r.width() < 450.0)
        .min_by(|a, b| a.width().total_cmp(&b.width()))
        .expect("Modrinth description frame rect");
    assert!(
        (search_box.right() - desc_box.right()).abs() <= 2.0,
        "Search bar right ({}) must align flush with description box right ({})",
        search_box.right(),
        desc_box.right()
    );
    let sort_text = find_all_in(&mr_out.shapes, "Sort by Relevance", true)[0];
    let ver_label = find_all_in(&mr_out.shapes, "Version selected:", true)[0];
    assert!(
        sort_text.left() >= search_box.left() - 98.0,
        "Sort combo was pushed/clipped off the left edge: {sort_text:?}"
    );
    assert!(
        sort_text.right() + 18.0 <= ver_label.left(),
        "Long version string pushed 'Version selected:' ({ver_label:?}) into 'Sort by Relevance' ({sort_text:?})"
    );
    Ok(())
}

#[test]
fn curseforge_uses_configured_key_and_renders_cleanly() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.flame_key_override = "fixture-cf-key".into();
    launcher.open_new_instance(&ctx, String::new());
    let Some(Dialog::New(mut form)) = launcher.dialog.take() else {
        anyhow::bail!("Expected Dialog::New to open");
    };
    assert!(
        form.flame.is_ok(),
        "New Instance -> CurseForge must initialize with the configured key: {:?}",
        form.flame.as_ref().err()
    );
    form.tab = NewInstanceTab::CurseForge;
    let client = launcher.curseforge_client()?;
    let mut browser = FlameBrowser::new(client);
    browser.seed_categories_for_test(
        (1..=12)
            .map(|id| crate::curseforge::FlameCategory {
                id,
                name: format!("Category {id}"),
            })
            .collect(),
    );
    browser.seed_test_state(
        "",
        serde_json::from_value(serde_json::json!([
            {
                "id": 925200,
                "name": "All the Mods 10",
                "slug": "all-the-mods-10",
                "summary": "ATM10 modpack",
                "downloadCount": 1000,
                "authors": [{"name": "ATMTeam"}, {"name": "Contributors"}],
                "description": "<p>Official ATM10 pack.</p>",
                "classId": crate::curseforge::MODPACK_CLASS_ID,
                "allowModDistribution": true
            },
            {
                "id": 1738031,
                "name": "Souls of Lunareth",
                "slug": "souls-of-lunareth",
                "summary": "Adventure pack",
                "downloadCount": 500,
                "classId": crate::curseforge::MODPACK_CLASS_ID,
                "allowModDistribution": false
            }
        ]))?,
        Some("All the Mods 10 - 8.6.0 for 1.21.1"),
    );
    form.flame = Ok(browser);

    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(780.0, 620.0));
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                launcher.new_instance(ui, &mut form, 540.0);
            });
        },
    );

    let find_all_in = |shapes: &[egui::epaint::ClippedShape], needle: &str, exact: bool| -> Vec<egui::Rect> {
        shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t)
                    if (exact && t.galley.job.text == needle)
                        || (!exact && t.galley.job.text.contains(needle)) =>
                {
                    let r = egui::Rect::from_min_size(t.pos, t.galley.size());
                    s.clip_rect.contains(r.center()).then_some(r)
                }
                _ => None,
            })
            .collect()
    };

    assert_eq!(find_all_in(&output.shapes, "All the Mods 10", true).len(), 1, "only the result row should repeat the pack name");
    assert_eq!(find_all_in(&output.shapes, "Souls of Lunareth", true).len(), 1);
    assert!(find_all_in(&output.shapes, "Load more", true).is_empty());
    assert_eq!(find_all_in(&output.shapes, "Open Services Settings", true).len(), 0);
    let sort_text = find_all_in(&output.shapes, "Sort by Featured", true)[0];
    let ver_label = find_all_in(&output.shapes, "Version selected:", true)[0];
    assert!(
        sort_text.right() + 18.0 <= ver_label.left(),
        "CurseForge sort combo overlapped 'Version selected:' ({sort_text:?} vs {ver_label:?})"
    );

    let click_at = |ctx: &Context,
                    launcher: &mut Launcher,
                    form: &mut NewForm,
                    pos: Pos2|
     -> egui::FullOutput {
        let mut last = egui::FullOutput::default();
        for pressed in [true, false] {
            last = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        launcher.new_instance(ui, form, 540.0);
                    });
                },
            );
        }
        last
    };

    // Categories come first. Check the ten-category limit, scroll down,
    // enter a Minecraft version without blurring, then collapse Filter options.
    let filter_btn = find_all_in(&output.shapes, "Filter options", true)[0].center();
    let mut filter_out = click_at(&ctx, &mut launcher, &mut form, filter_btn);
    let filter_anchor = find_all_in(&filter_out.shapes, "Categories", true)[0].center();
    for idx in 1..=11 {
        let label = format!("Category {idx}");
        let mut attempts = 0;
        while find_all_in(&filter_out.shapes, &label, true).is_empty() && attempts < 10 {
            attempts += 1;
            filter_out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(filter_anchor),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: vec2(0.0, -60.0),
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        launcher.new_instance(ui, &mut form, 540.0);
                    });
                },
            );
        }
        let cat_pos = find_all_in(&filter_out.shapes, &label, true)
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("Missing {label} in CurseForge filter pane"))
            .center();
        filter_out = click_at(&ctx, &mut launcher, &mut form, cat_pos);
    }
    let mut attempts = 0;
    while find_all_in(&filter_out.shapes, "Any version", true).is_empty() && attempts < 10 {
        attempts += 1;
        filter_out = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(filter_anchor),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: vec2(0.0, -120.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    launcher.new_instance(ui, &mut form, 540.0);
                });
            },
        );
    }
    let mc_pos = find_all_in(&filter_out.shapes, "Any version", true)[0].center();
    let _ = click_at(&ctx, &mut launcher, &mut form, mc_pos);
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::Text("1.20.1".into())],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                launcher.new_instance(ui, &mut form, 540.0);
            });
        },
    );
    // Collapse Filter options while Minecraft version field still has focus.
    let _ = click_at(&ctx, &mut launcher, &mut form, filter_btn);
    let filters = form.flame.as_ref().expect("active browser").active_filters();
    assert_eq!(filters.categories.len(), 10);
    assert_eq!(filters.minecraft_version.as_deref(), Some("1.20.1"));
    Ok(())
}

#[test]
fn instance_tile_badge_follows_child_state_and_uses_the_top_right_corner() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Badge fixture", "", "1.21.1", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    seed_preparing_launch(&mut launcher, &ctx, &instance);
    let running = launcher.artwork.glyphs["status-running"].id();
    let crashed = launcher.artwork.glyphs["status-bad"].id();
    let id = Id::new(("instance_tile", &instance.id));

    for (state, expected) in [
        (None, None),
        (Some(GameProcessState::Started), Some(running)),
        (
            Some(GameProcessState::Crashed),
            Some(crashed),
        ),
        (Some(GameProcessState::Exited { code: 0 }), None),
    ] {
        if let Some(state) = state {
            launcher.tx.send(Event::GameProcess(instance.id.clone(), state))?;
        }
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            launcher.events(ctx);
            egui::CentralPanel::default().show(ctx, |ui| launcher.instance_tile(ui, 0, 100.0, (0, 0)));
        });
        let tile = ctx.read_response(id).expect("Tile response").rect;
        let badges: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Mesh(mesh) if [running, crashed].contains(&mesh.texture_id) => {
                Some((mesh.texture_id, mesh.calc_bounds()))
            }
            _ => None,
        }).collect();
        let bounds =
            egui::Rect::from_min_size(tile.right_top() - vec2(24.0, 0.0), Vec2::splat(24.0));
        assert_eq!(badges, expected.map(|key| (key, bounds)).as_slice());
    }

    let cancelled = Arc::new(AtomicBool::new(true));
    launcher.launcher_cancel = Some(cancelled);
    launcher.tx.send(Event::GameProcess(instance.id.clone(), GameProcessState::Started))?;
    launcher.tx.send(Event::Exited(instance.id, Err(anyhow::anyhow!("Cancellation fixture"))))?;
    launcher.events(&ctx);
    assert!(launcher.instance_badges.is_empty());
    Ok(())
}

#[test]
fn footer_leaves_the_instance_grid_room_at_default_and_minimum_sizes() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(temporary.path().into())?);
    launcher.preferences.show_news_toolbar = false;
    let mut frame = eframe::Frame::_new_kittest();

    for size in [vec2(800.0, 600.0), vec2(620.0, 430.0)] {
        for hide_status in [false, true] {
            launcher.preferences.hide_status = hide_status;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                launcher.update(ctx, &mut frame);
                let footer = PanelState::load(ctx, Id::new("status"));
                let actions = PanelState::load(ctx, Id::new("instance_toolbar"))
                    .unwrap()
                    .rect;
                let grid = ctx.available_rect();

                if !hide_status {
                    let footer_rect = footer.unwrap().rect;
                    assert!(footer_rect.height() <= FOOTER_ROW_HEIGHT + 10.0);
                    assert!((footer_rect.bottom() - screen.bottom()).abs() <= 1.0);
                    assert!(actions.bottom() <= footer_rect.top() + 1.0);
                } else {
                    assert!(actions.bottom() <= screen.bottom() + 1.0);
                }
                assert!(grid.height() >= screen.height() - 115.0);
                assert!((actions.width() - INSTANCE_TOOLBAR_WIDTH).abs() <= 1.0);
                assert!(grid.width() >= screen.width() - INSTANCE_TOOLBAR_WIDTH - 1.0);
            });
        }
    }
    Ok(())
}

#[test]
fn instance_toolbar_matches_windows11_and_compact_layout() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let store = Store::new(temporary.path().into())?;
    let instance = store.create("26.3 Fabric", "", "1.21.1", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.select(instance.id);
    launcher.preferences.lock_toolbars = true;
    launcher.preferences.hide_status = true;
    launcher.preferences.theme = Theme::Dark;
    let windows11 = launcher.theme_registry.canonical_id("Windows 11").is_some();
    let (name, panel, background) = if windows11 {
        ("Windows 11", Color32::from_gray(32), Color32::from_gray(44))
    } else {
        ("Dark", Color32::from_gray(49), Color32::from_gray(34))
    };
    launcher.preferences.theme_name = name.into();
    launcher.apply_theme(&ctx);
    assert_eq!(ctx.style().visuals.panel_fill, panel);
    assert_eq!(ctx.style().visuals.extreme_bg_color, background);

    assert!(launcher.artwork.disabled_glyphs.contains_key("status-bad"));
    let disabled_kill = launcher.artwork.disabled_glyphs["status-bad"].id();

    let mut frame = eframe::Frame::_new_kittest();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))),
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| {
        launcher.update(ctx, &mut frame);
    });
    let toolbar = PanelState::load(&ctx, Id::new("instance_toolbar"))
        .unwrap()
        .rect;
    assert!((toolbar.width() - 120.0).abs() <= 1.0);

    let mut texts: Vec<(String, egui::Rect)> = Vec::new();
    let mut disabled_kill_drawn = false;
    for clipped in &output.shapes {
        match &clipped.shape {
            egui::Shape::Text(text) => {
                texts.push((text.galley.text().to_string(), clipped.shape.visual_bounding_rect()));
            }
            egui::Shape::Mesh(mesh) if mesh.texture_id == disabled_kill => {
                disabled_kill_drawn = true;
            }
            _ => {}
        }
    }
    assert!(disabled_kill_drawn, "Disabled Kill button should draw grayscale status-bad glyph");
    let launch_rect = texts.iter().find(|(t, _)| t == "Launch").map(|(_, r)| *r).unwrap();
    let kill_rect = texts.iter().find(|(t, _)| t == "Kill").map(|(_, r)| *r).unwrap();
    let edit_rect = texts.iter().find(|(t, _)| t == "Edit").map(|(_, r)| *r).unwrap();
    let shortcut_rect = texts
        .iter()
        .find(|(t, _)| t == "Create Shortcut")
        .map(|(_, r)| *r)
        .unwrap();
    assert!(((kill_rect.center().y - launch_rect.center().y) - ACTION_ROW_HEIGHT).abs() <= 1.0);
    assert!(
        (launch_rect.left() - (toolbar.left() + 25.0)).abs() <= 2.0,
        "Launch label x={} expected near toolbar.left()+25={}",
        launch_rect.left(),
        toolbar.left() + 25.0
    );
    assert!(shortcut_rect.right() <= toolbar.right());
    assert!(edit_rect.center().y - kill_rect.center().y <= 30.0);

    launcher.preferences.theme_name = "Dark".into();
    launcher.apply_theme(&ctx);
    assert_eq!(ctx.style().visuals.panel_fill, Color32::from_gray(49));
    assert_eq!(ctx.style().visuals.extreme_bg_color, Color32::from_gray(34));

    // Hovering the sidebar icon slot paints the same rounded highlight as the name box.
    launcher.preferences.lock_toolbars = false;
    let size = vec2(800.0, 600.0);
    setup_frame(&ctx, &mut launcher, size, vec![], false);
    let grip = ctx.read_response(Id::new(("toolbar_grip", DockToolbar::Instance))).unwrap().rect;
    let icon_center = pos2(grip.center().x, grip.bottom() + INSTANCE_ICON_SLOT_HEIGHT * 0.5);
    let hovered_output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events: vec![egui::Event::PointerMoved(icon_center)],
            ..Default::default()
        },
        |ctx| launcher.update(ctx, &mut frame),
    );
    let expected_hover = ctx.style().visuals.widgets.hovered.bg_fill;
    let has_icon_highlight = hovered_output.shapes.iter().any(|clipped| {
        matches!(
            &clipped.shape,
            egui::Shape::Rect(rect)
                if rect.fill == expected_hover
                    && (rect.rect.height() - INSTANCE_ICON_SLOT_HEIGHT).abs() <= 1.0
                    && (rect.rect.width() - (toolbar.width() - 8.0)).abs() <= 2.0
                    && (0.0..=3.0).contains(&(rect.rect.top() - grip.bottom()))
        )
    });
    assert!(has_icon_highlight, "Sidebar icon hover should paint a rounded highlight just below the grip");
    Ok(())
}

#[test]
fn inline_instance_rename_edits_in_grid_without_opening_modal() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let store = Store::new(temporary.path().into())?;
    let instance = store.create("26.3 Fabric", "", "1.21.1", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.select(instance.id);
    launcher.preferences.lock_toolbars = true;
    launcher.preferences.hide_status = true;
    // Default "Ask what to do" opens the "Rename instance folder" confirmation matching InstanceDirUpdate.cpp:80.
    launcher.preferences.instance_renaming = "Never rename the folder".into();

    let mut frame = eframe::Frame::_new_kittest();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0));
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| launcher.update(ctx, &mut frame),
    );
    let toolbar = PanelState::load(&ctx, Id::new("instance_toolbar"))
        .unwrap()
        .rect;
    let sidebar_name = output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.text() == "26.3 Fabric" => {
                let rect = clipped.shape.visual_bounding_rect();
                (rect.left() >= toolbar.left()).then_some(rect.center())
            }
            _ => None,
        })
        .next()
        .expect("Sidebar instance name label");

    for pressed in [true, false] {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(sidebar_name),
                    egui::Event::PointerButton {
                        pos: sidebar_name,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| launcher.update(ctx, &mut frame),
        );
    }
    assert!(launcher.dialog.is_none(), "Renaming must stay inline without a separate modal");
    assert!(launcher.inline_rename.is_some());

    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| launcher.update(ctx, &mut frame),
    );
    assert!(ctx.wants_keyboard_input());

    // Escape cancels inline editing without changing the instance name.
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| launcher.update(ctx, &mut frame),
    );
    assert!(launcher.inline_rename.is_none());
    assert_eq!(launcher.instances[0].name, "26.3 Fabric");

    // Trigger rename again via F2, type a new name, and press Enter.
    for _ in 0..2 {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: if launcher.inline_rename.is_none() {
                    vec![egui::Event::Key {
                        key: egui::Key::F2,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }]
                } else {
                    vec![]
                },
                ..Default::default()
            },
            |ctx| launcher.update(ctx, &mut frame),
        );
    }
    assert!(launcher.dialog.is_none());
    assert!(launcher.inline_rename.is_some());

    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![
                egui::Event::Text("Dawn 1.21.11".into()),
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        },
        |ctx| launcher.update(ctx, &mut frame),
    );
    assert!(launcher.inline_rename.is_none());
    assert!(launcher.dialog.is_none());
    assert_eq!(launcher.instances[0].name, "Dawn 1.21.11");
    Ok(())
}

#[test]
fn instance_tile_wraps_full_name_before_during_and_after_rename() -> Result<()> {
    let long_name = "COBBLEVERSE - Pokemon Adventure [Cobblemon]";
    let updated_name = "Audit Name Check";
    let temporary = tempfile::tempdir()?;
    let store = Store::new(temporary.path().into())?;
    let instance = store.create(long_name, "", "1.21.1", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.select(instance.id.clone());
    launcher.preferences.instance_renaming = "Never rename the folder".into();
    let tile_id = Id::new(("instance_tile", &instance.id));

    let output = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| launcher.instance_tile(ui, 0, 100.0, (0, 0)));
    });
    let tile_rect = ctx.read_response(tile_id).expect("Tile response").rect;
    assert!(tile_rect.height() > 75.0);
    let label_galley = output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.text() == long_name => Some(&text.galley),
            _ => None,
        })
        .expect("Wrapped tile name shape");
    assert!(label_galley.rows.len() > 1);
    assert!(!label_galley.elided);
    assert!(tile_rect.height() >= 53.0 + label_galley.size().y);

    launcher.act(&ctx, Action::Rename);
    let mut rename_output = egui::FullOutput::default();
    for _ in 0..2 {
        rename_output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.instance_tile(ui, 0, 100.0, (0, 0)));
        });
    }
    assert!(launcher.inline_rename.is_some());
    assert!(ctx.wants_keyboard_input());
    let rename_galley = rename_output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.text() == long_name => Some(text),
            _ => None,
        })
        .expect("Inline rename text shape");
    assert!(
        rename_galley.galley.rows.len() > 1,
        "Inline rename editor must wrap the full name across multiple rows, got rows: {:?}",
        rename_galley
            .galley
            .rows
            .iter()
            .map(|row| row.text())
            .collect::<Vec<_>>()
    );
    let rendered_without_whitespace: String = rename_galley
        .galley
        .rows
        .iter()
        .flat_map(|row| row.glyphs.iter().map(|glyph| glyph.chr))
        .filter(|ch| !ch.is_whitespace())
        .collect();
    let expected_without_whitespace: String =
        long_name.chars().filter(|ch| !ch.is_whitespace()).collect();
    assert_eq!(rendered_without_whitespace, expected_without_whitespace);
    assert!(
        rename_galley
            .galley
            .rows
            .iter()
            .all(|row| !row.text().contains('…')),
        "Inline rename editor must show full name without ellipsis"
    );
    let icon_rect = ctx.read_response(tile_id).expect("Tile response").rect;
    assert!(
        rename_galley.galley.size().y > 22.0,
        "Inline rename editor height should grow for wrapped lines, got {}",
        rename_galley.galley.size().y
    );
    assert!(
        rename_galley.galley.rect.height() <= rename_galley.galley.size().y + 1.0
            && icon_rect.left() <= rename_galley.pos.x,
        "Inline rename text should fit inside tile bounds"
    );

    let _ = ctx.run(
        egui::RawInput {
            events: vec![
                egui::Event::Text(updated_name.into()),
                egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.instance_tile(ui, 0, 100.0, (0, 0)));
        },
    );
    assert!(launcher.inline_rename.is_none());
    assert_eq!(launcher.instances[0].name, updated_name);

    let mut post_tile_rect = egui::Rect::NOTHING;
    let post_rename_output = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            launcher.instance_tile(ui, 0, 100.0, (0, 0));
            post_tile_rect = ui.ctx().read_response(tile_id).expect("Tile response").rect;
        });
    });
    assert!(post_tile_rect.height() > 75.0);
    let post_galley = post_rename_output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text) if text.galley.text() == updated_name => Some(&text.galley),
            _ => None,
        })
        .expect("Post-rename wrapped tile shape");
    assert!(post_galley.rows.len() > 1);
    assert!(!post_galley.elided);
    assert!(post_tile_rect.height() >= 53.0 + post_galley.size().y);
    assert_eq!(launcher.instances[0].id, instance.id);
    Ok(())
}

#[test]
fn detach_dialogs_preference_persists_and_can_be_toggled() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let mut preferences = Preferences::read(temporary.path())?;
    assert!(!preferences.detach_dialogs);
    preferences.detach_dialogs = true;
    preferences.write(temporary.path())?;

    let reloaded = Preferences::read(temporary.path())?;
    assert!(reloaded.detach_dialogs);
    Ok(())
}

#[test]
fn settings_ignore_retired_cat_preferences() -> Result<()> {
    let root = tempfile::tempdir()?;
    let config = root.path().join("prism-rust.json");
    fs::write(
        &config,
        r#"{"EnableCat":true,"TheCat":true,"cat_pack":"Prism Cat","cat_opacity":0.5,"cat_scaling":"Center","language":"French"}"#,
    )?;
    let preferences = Preferences::read(root.path())?;
    assert_eq!(preferences.language, "French");
    preferences.write(root.path())?;
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&config)?)?;
    for key in ["EnableCat", "TheCat", "enable_cat", "the_cat", "cat_pack", "cat_opacity", "cat_scaling"] {
        assert!(saved.get(key).is_none(), "{key}");
    }
    assert!(!super::icon_theme::ICON_KEYS.contains(&"cat"));
    Ok(())
}

#[test]
fn replacing_unreadable_preferences_preserves_the_original_bytes() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path();
    let unreadable = b"{\"theme\": \"Dar";
    fs::write(root.join("prism-rust.json"), unreadable)?;

    let preferences = Preferences::default();
    preferences.write(root)?;
    preferences.write(root)?;
    assert!(Preferences::read(root).is_ok());

    let backups: Vec<_> = fs::read_dir(root)?
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("prism-rust-invalid-"))
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(backups[0].path())?, unreadable.to_vec());
    Ok(())
}

#[test]
fn toolbar_context_menu_toggles_and_news_loading() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(temporary.path().into())?);
    let mut frame = eframe::Frame::_new_kittest();

    // Default toolbar state
    assert!(launcher.preferences.show_news_toolbar);
    assert!(!launcher.preferences.hide_instance_toolbar);
    assert!(!launcher.preferences.hide_status);
    assert!(!launcher.preferences.lock_toolbars);

    launcher.news_checked = true;
    launcher.news_articles = vec![crate::news::NewsItem {
        title: "Test News Headline".into(),
        link: "https://example.com/news".into(),
        content: "First article body".into(),
    }];

    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        ..Default::default()
    };
    let _ = ctx.run(input.clone(), |ctx| {
        launcher.update(ctx, &mut frame);
        assert!(PanelState::load(ctx, Id::new("news_toolbar")).is_some());
        assert!(PanelState::load(ctx, Id::new("status")).is_some());
        assert!(PanelState::load(ctx, Id::new("instance_toolbar")).is_some());
    });

    // Hide status and instance toolbar with a fresh frame context
    launcher.preferences.hide_status = true;
    launcher.preferences.hide_instance_toolbar = true;
    let ctx2 = Context::default();
    let _ = ctx2.run(input, |ctx| {
        launcher.update(ctx, &mut frame);
        assert!(PanelState::load(ctx, Id::new("news_toolbar")).is_some());
        assert!(PanelState::load(ctx, Id::new("status")).is_none());
        assert!(PanelState::load(ctx, Id::new("instance_toolbar")).is_none());
    });

    Ok(())
}

#[test]
fn about_tabs_keep_close_visible_and_stationary() -> Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
    launcher.preferences.detach_dialogs = false;
    launcher.dialog = Some(Dialog::About(AboutTab::About));
    for size in [vec2(800.0, 700.0), vec2(480.0, 440.0)] {
        let out = run_dialog_frame(&ctx, &mut launcher, size, vec![]);
        let close = group_dialog_label(&out, "Close")?;
        assert!(close.y < size.y);
        for (label, expected) in [
            ("Credits", "Prism Launcher Developers"),
            ("License", "GNU General Public License v3.0 (GPL-3.0-only)"),
            ("About", "Build target"),
        ] {
            let out = click_dialog_text(&ctx, &mut launcher, size, label);
            assert_eq!(group_dialog_label(&out, "Close")?, close);
            assert!(group_dialog_label(&out, expected)?.y < close.y);
            if label == "License" {
                let texts = collect_all_texts(&out);
                assert!(texts.iter().any(|(t, _)| t.contains("END OF TERMS AND CONDITIONS")));
                assert!(!texts.iter().any(|(t, _)| t == "Full GPL license"));
            }
        }
    }
    let size = vec2(800.0, 700.0);
    run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    click_dialog_text(&ctx, &mut launcher, size, "Credits");
    click_dialog_text(&ctx, &mut launcher, size, "About Qt");
    assert!(matches!(launcher.dialog, Some(Dialog::Message(_))));
    let out = run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    let texts = collect_all_texts(&out);
    for text in ["Qt 6.11.2", "upstream Prism Launcher", "egui, eframe and Glow", "About Qt"] {
        assert!(texts.iter().any(|(t, _)| t.contains(text)), "Missing {text}");
    }
    click_dialog_text(&ctx, &mut launcher, size, "OK");
    assert!(matches!(launcher.dialog, Some(Dialog::About(AboutTab::Credits))));
    run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    click_dialog_text(&ctx, &mut launcher, size, "Close");
    assert!(launcher.dialog.is_none());
    Ok(())
}

#[test]
fn news_article_blocks_stack_inside_the_article_pane() -> Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
    let articles = ["Release news", "Prism Launcher (Rust) 0.7.2 is available", "Earlier release"]
        .into_iter()
        .map(|title| crate::news::NewsItem {
            title: title.into(),
            link: "https://example.com/news".into(),
            content: "## Changes\n\nFirst paragraph\n\n- First item".into(),
        })
        .collect::<Vec<_>>();

    ctx.style_mut(|style| style.animation_time = 0.0);
    for (size, show_articles, article_count) in [
        (vec2(380.0, 260.0), false, 3),
        (vec2(380.0, 260.0), true, 3),
        (vec2(800.0, 600.0), true, 3),
        (vec2(800.0, 600.0), true, 1),
        (vec2(380.0, 260.0), true, 16),
    ] {
        launcher.news_articles = articles.iter().cycle().take(article_count).cloned().collect();
        let mut dialog = Dialog::News { selected: 0, show_articles };
        let screen = egui::Rect::from_min_size(Pos2::ZERO, size);
        let mut render = |events| {
            let mut input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(1.5);
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(11)).show(ctx, |ui| {
                    assert!(launcher.render_dialog_contents(ui, &mut dialog, ui.available_height()));
                });
            })
        };
        // The scroll area measures the content on the first frame.
        render(vec![]);
        let output = render(vec![]);

        let text_rect = |label: &str, list: bool| -> Result<egui::Rect> {
            let (rect, clip) = output.shapes.iter().filter_map(|item| match &item.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some((text.galley.rect.translate(text.pos.to_vec2()), item.clip_rect))
                }
                _ => None,
            }).find(|(_, clip)| (clip.right() < size.x / 2.0) == list)
                .with_context(|| format!("Missing {label}"))?;
            assert!(clip.contains_rect(rect), "{label} is clipped");
            Ok(rect)
        };
        let toggle = text_rect(if show_articles { "Hide article list" } else { "Show article list" }, false)?;
        let close = text_rect("Close", false)?;
        let button = |text: egui::Rect| -> Result<egui::Rect> {
            output.shapes.iter().find_map(|item| match &item.shape {
                egui::Shape::Rect(r) if r.rect.contains_rect(text) && r.rect.width() < 200.0
                    && r.rect.height() < 40.0 => Some(r.rect),
                _ => None,
            }).context("Missing footer button")
        };
        let left = button(toggle)?;
        let right = button(close)?;
        assert_eq!(left.y_range(), right.y_range());
        let link = text_rect("More News", false)?;
        assert!((link.center().y - left.center().y).abs() < 1.0);
        assert!((link.left() - left.right() - 6.0).abs() < 1.0);
        for rect in [left, right] {
            let hovered = render(vec![egui::Event::PointerMoved(rect.center())]);
            let fill = ctx.style().visuals.widgets.hovered.weak_bg_fill;
            assert!(hovered.shapes.iter().any(|item| {
                matches!(&item.shape, egui::Shape::Rect(r) if r.rect == rect && r.fill == fill)
                    && item.clip_rect.contains_rect(rect)
            }), "Hover changed the footer button bounds or clipped its border");
        }
        assert!((left.left() - (size.x - right.right())).abs() < 1.0, "{size:?} {left:?} {right:?}");
        assert!((left.left() - (size.y - right.bottom())).abs() < 1.0, "{size:?} {left:?} {right:?}");

        if show_articles {
            let selection = output.shapes.iter().find_map(|item| match &item.shape {
                egui::Shape::Rect(r) if r.fill == ctx.style().visuals.selection.bg_fill => Some(r.rect),
                _ => None,
            }).context("Missing selected row")?;
            let list = output.shapes.iter().rev().find_map(|item| match &item.shape {
                egui::Shape::Rect(r) if r.rect.contains_rect(selection) && r.rect.height() > 100.0 => Some(r.rect),
                _ => None,
            }).context("Missing article list")?;
            assert!((selection.left() - list.left() - 3.0).abs() < 1.0);
            let mut scroll = ctx.style().spacing.scroll;
            scroll.floating = false;
            let gutter = if article_count > 3 { scroll.allocated_width() } else { 0.0 };
            assert!((list.right() - selection.right() - 3.0 - gutter).abs() < 1.0, "{selection:?} {list:?}");
            assert!((list.bottom() - (left.top() - left.left())).abs() < 1.0);
            let mut previous_bottom = 0.0;
            let mut widest_title = 0.0_f32;
            for article in launcher.news_articles.iter().take(3) {
                let rect = text_rect(&article.title, true)?;
                assert!(rect.top() >= previous_bottom);
                assert!((rect.left() - toggle.left()).abs() < 1.0, "List and footer text should align");
                assert!(rect.right() <= selection.right() - 7.0, "Missing right padding for {}", article.title);
                widest_title = widest_title.max(rect.width());
                previous_bottom = rect.bottom();
            }
            if article_count == 1 {
                assert!((list.width() - widest_title - 22.0).abs() < 1.5, "Extra space beside the title");
            }
        }
        let mut previous_bottom = 0.0;
        for label in ["Release news", "Changes", "First paragraph", "First item"] {
            let rect = text_rect(label, false)?;
            assert!(rect.top() >= previous_bottom, "{label} overlaps the previous block");
            previous_bottom = rect.bottom();
        }
        let heading = text_rect("Changes", false)?;
        let pane = output.shapes.iter().rev().find_map(|item| match &item.shape {
            egui::Shape::Rect(r) if r.rect.contains(heading.center()) && r.rect.height() > 100.0 => Some(r.rect),
            _ => None,
        }).context("Missing article pane")?;
        assert!((left.top() - pane.bottom() - left.left()).abs() < 1.0, "{left:?} {pane:?}");
    }
    Ok(())
}

#[test]
fn settings_dialog_matches_upstream_page_container_and_general_layout() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().join("profile"))?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.theme = Theme::Dark;
    launcher.preferences.theme_name = "Dark".into();
    launcher.apply_theme(&ctx);
    let mut page = SettingPage::General;

    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(640.0, 680.0));
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::central_panel(&ctx.style())
                        .fill(ctx.style().visuals.panel_fill)
                        .inner_margin(Margin::ZERO),
                )
                .show(ctx, |ui| {
                    let avail_h = ui.available_height();
                    assert!(launcher.settings(ui, &mut page, avail_h));
                });
        },
    );

    let find_text = |needle: &str| -> Option<egui::Rect> {
        output.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text == needle => {
                Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
            }
            _ => None,
        })
    };

    // Left sidebar items stacked vertically and right-hand General controls visible without blue highlight
    let general_r = find_text("General").context("Missing General label")?;
    let proxy_r = find_text("Proxy").context("Missing Proxy label")?;
    assert!(proxy_r.top() > general_r.bottom());
    assert!(proxy_r.right() < 125.0);

    let ok_r = find_text("OK").context("Missing OK footer button")?;
    let help_r = find_text("Help").context("Missing Help footer button")?;
    assert!(ok_r.bottom() > 645.0 && ok_r.bottom() <= 680.0);
    assert!(help_r.left() > ok_r.right());

    assert!(find_text("By total time played").is_some(), "Missing playtime sort radio");
    assert!(find_text("Open Edit window on instance double-click").is_some());
    assert!(find_text("Every 24 hours").is_some(), "Missing Qt SpinBox updater interval");
    assert!(find_text("Additional Instance Folders").is_some());

    let has_blue_highlight = output.shapes.iter().any(|s| match &s.shape {
        egui::Shape::Rect(r) => r.fill == Color32::from_rgb(0, 120, 212),
        _ => false,
    });
    assert!(!has_blue_highlight, "Unexpected Windows #0078D4 accent inside Settings");

    let has_prism_green = output.shapes.iter().any(|s| match &s.shape {
        egui::Shape::Rect(r) => r.fill == Color32::from_rgb(150, 219, 89),
        _ => false,
    });
    assert!(has_prism_green, "Expected upstream #96DB59 green selection highlight");

    // Ensure Folder textboxes expand cleanly and never shrink-wrap into "instan"
    assert!(
        find_text("instan").is_none(),
        "Folders textbox must not truncate 'instances'"
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn instance_native_library_controls_use_dll_hints_and_persist_paths() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Native Test", "", "1.21.1", "default")?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.detach_dialogs = false;
    let notes = NotesDraft::load(&launcher.store, &instance);
    launcher.dialog = Some(Dialog::Edit(instance.clone(), EditPage::Settings, notes));
    let size = vec2(1024.0, 840.0);
    let _ = run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    let out = click_dialog_text(&ctx, &mut launcher, size, "Tweaks");
    assert!(find_label_recursive(&out, "Browse").is_err());
    assert!(find_label_recursive(&out, "Performance").is_err());
    click_dialog_text(&ctx, &mut launcher, size, "Native Libraries");
    for (name, dll) in [("GLFW", "glfw.dll"), ("OpenAL", "OpenAL.dll"), ("SDL", "SDL3.dll")] {
        click_dialog_text(&ctx, &mut launcher, size, &format!("Use system installation of {name}"));
        click_dialog_text(&ctx, &mut launcher, size, &format!("Path to {dll} library file"));
        run_dialog_frame(&ctx, &mut launcher, size, vec![egui::Event::Text(format!("audit-{name}"))]);
    }
    assert!(launcher.save_edit_page_settings());
    let cfg = fs::read_to_string(instance.path.join("instance.cfg"))?;
    for name in ["GLFW", "OpenAL", "SDL"] {
        assert!(cfg.contains(&format!("UseNative{name}=true")), "{cfg}");
        assert!(cfg.contains(&format!("Custom{name}Path=audit-{name}")), "{cfg}");
    }
    Ok(())
}

#[test]
fn services_use_provider_placeholders_and_validate_microsoft_before_legacy_keys() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.pastebin_base_url = "https://api.mclo.gs".into();
    launcher.preferences.write(root.path())?;
    launcher.preferences = Preferences::read(root.path())?;
    assert!(launcher.preferences.pastebin_base_url.is_empty());
    launcher.preferences.modrinth_token = "dummy-MR".into();
    launcher.preferences.flame_key_override = "dummy-CF".into();
    let render = |launcher: &mut Launcher, events| ctx.run(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 1400.0))),
        events, ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| launcher.services_settings(ui));
    });
    let click = |launcher: &mut Launcher, pos| {
        for pressed in [true, false] {
            let _ = render(launcher, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            }]);
        }
    };
    let _ = render(&mut launcher, vec![]);
    let out = render(&mut launcher, vec![]);
    for label in ["https://api.mclo.gs", "https://meta.prismlauncher.org/v1/",
        "https://resources.download.minecraft.net/", "https://files.prismlauncher.org/fmllibs/",
        crate::build_config::user_agent(), "dummy-MR", "dummy-CF"] {
        find_label_recursive(&out, label)?;
    }
    let headings = ["Microsoft Authentication", "Modrinth", "CurseForge", "Technic"];
    let mut y = 0.0;
    for heading in headings {
        let pos = find_label_recursive(&out, heading)?;
        assert!(pos.y > y);
        y = pos.y;
    }
    click(&mut launcher, find_label_recursive(&out, "mclo.gs")?);
    let popup = render(&mut launcher, vec![]);
    click(&mut launcher, find_label_recursive(&popup, "0x0.st")?);
    let out = render(&mut launcher, vec![]);
    let base = find_label_recursive(&out, "https://0x0.st")?;
    click(&mut launcher, base);
    let _ = render(&mut launcher, vec![egui::Event::Paste("https://custom.invalid".into())]);
    assert_eq!(launcher.preferences.pastebin_base_url, "https://custom.invalid");
    let out = render(&mut launcher, vec![]);
    click(&mut launcher, find_label_recursive(&out, "×")?);
    assert!(launcher.preferences.pastebin_base_url.is_empty());
    click(&mut launcher, find_label_recursive(&out, "Use Default")?);
    for invalid in ["audit38", "11111111-2222-3333-4444-555555555555"] {
        let _ = render(&mut launcher, vec![egui::Event::Paste(invalid.into())]);
        assert!(launcher.preferences.msa_client_id_override.is_empty());
    }
    let valid = "11111111-2222-4333-8444-555555555555";
    let _ = render(&mut launcher, vec![egui::Event::Paste(valid.into())]);
    assert_eq!(launcher.preferences.msa_client_id_override, valid);
    Ok(())
}

#[test]
fn settings_all_pages_and_tabs_render_with_upstream_controls() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().join("profile"))?;
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.theme = Theme::Dark;
    launcher.preferences.theme_name = "Dark".into();
    launcher.apply_theme(&ctx);
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(640.0, 680.0));

    let mut consumer = None;
    let mut collect_page = |ctx: &Context, launcher: &mut Launcher, mut page: SettingPage| -> (Vec<(String, egui::Rect)>, bool) {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::central_panel(&ctx.style())
                            .fill(ctx.style().visuals.panel_fill)
                            .inner_margin(Margin::ZERO),
                    )
                    .show(ctx, |ui| {
                        let h = ui.available_height();
                        launcher.settings(ui, &mut page, h);
                    });
            },
        );
        super::accessibility::verify_tree_update(
            &mut consumer,
            output.platform_output.accesskit_update.clone().expect("Settings accessibility tree"),
        );
        for label in ["OK", "Cancel", "Help"] {
            let text = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
                }
                _ => None,
            }).expect("Settings footer label");
            let button = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.rect.contains(text.center())
                    && rect.rect.width() >= 78.0 && rect.rect.width() < 120.0
                    && rect.rect.height() < 40.0 => Some(rect.rect),
                _ => None,
            }).expect("Settings footer button");
            assert!(button.bottom() <= screen.bottom() - 5.0, "{label}: {button:?}");
            assert!(button.right() <= screen.right() - 5.0, "{label}: {button:?}");
        }
        if page == SettingPage::Language {
            let regional = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == "Use system regional standards" => {
                    Some((egui::Rect::from_min_size(text.pos, text.galley.size()), shape.clip_rect))
                }
                _ => None,
            }).expect("Regional standards checkbox");
            assert!(regional.1.contains_rect(regional.0), "Regional standards text clipped: {regional:?}");
        }
        let mut texts = Vec::new();
        let mut has_blue = false;
        for shape in &output.shapes {
            match &shape.shape {
                egui::Shape::Text(t) => texts.push((
                    t.galley.job.text.clone(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                egui::Shape::Rect(r) if r.fill == Color32::from_rgb(0, 120, 212) => {
                    has_blue = true;
                }
                _ => {}
            }
        }
        (texts, has_blue)
    };

    let (lang_texts, lang_blue) = collect_page(&ctx, &mut launcher, SettingPage::Language);
    assert!(!lang_blue);
    assert!(lang_texts.iter().any(|(t, _)| t == "Completeness"));
    assert!(lang_texts.iter().any(|(t, _)| t == "Use system regional standards"));
    assert!(!lang_texts.iter().any(|(t, _)| t == "Refresh"));

    let (app_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Appearance);
    assert!(app_texts.iter().any(|(t, _)| t == "Reload All"));
    assert!(app_texts.iter().any(|(t, _)| t == "Console Font:"));
    assert!(app_texts.iter().any(|(t, _)| t == "Preview"));

    launcher.minecraft_subtab = MinecraftSubTab::Tweaks;
    let (mc_tweaks_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Minecraft);
    assert!(mc_tweaks_texts.iter().any(|(t, _)| t == "Native Libraries"));
    assert_eq!(mc_tweaks_texts.iter().any(|(t, _)| t == "Performance"), cfg!(target_os = "linux"));
    assert!(!mc_tweaks_texts.iter().any(|(t, _)| t == "Browse"));
    if cfg!(windows) {
        for dll in ["glfw.dll", "OpenAL.dll", "SDL3.dll"] {
            let expected = format!("Path to {dll} library file");
            assert!(mc_tweaks_texts.iter().any(|(text, _)| *text == expected), "{mc_tweaks_texts:?}");
        }
        assert!(!mc_tweaks_texts.iter().any(|(text, _)| matches!(text.as_str(), "Use discrete GPU" | "Use Zink")));
    }

    launcher.minecraft_subtab = MinecraftSubTab::CustomCommands;
    let (mc_cmd_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Minecraft);
    assert!(mc_cmd_texts.iter().any(|(t, _)| t == "Pre-load Command"));
    assert!(mc_cmd_texts.iter().any(|(t, _)| t.contains("$INST_NAME")));

    launcher.minecraft_subtab = MinecraftSubTab::EnvironmentVariables;
    let (mc_env_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Minecraft);
    assert!(mc_env_texts.iter().any(|(t, _)| t == "Clear"));

    launcher.java_subtab = JavaSubTab::General;
    let (java_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Java);
    assert!(java_texts.iter().any(|(t, _)| t == "Pinned Java Installations"));
    assert!(java_texts.iter().any(|(t, _)| t == "Java 25:"));

    let (acct_texts, acct_blue) = {
        // Keep the default-ID fixture independent of parallel missing-ID tests.
        let _env = crate::build_config::EnvVarGuard::set_many(&[
            ("PRISM_MSA_CLIENT_ID", None),
            ("PRISM_MSA_BUILD_CLIENT_ID", None),
        ]);
        collect_page(&ctx, &mut launcher, SettingPage::Accounts)
    };
    assert!(!acct_blue);
    assert!(acct_texts.iter().any(|(t, _)| t == "Add Microsoft"));
    assert!(acct_texts.iter().any(|(t, _)| t == "Add Offline"));
    assert!(acct_texts.iter().any(|(t, _)| t == "Manage Skins"));
    let acct_ok_bottom = acct_texts
        .iter()
        .find(|(t, _)| t == "OK")
        .context("Accounts OK")?
        .1
        .bottom();
    assert!(
        acct_ok_bottom > 645.0 && acct_ok_bottom <= 680.0,
        "Accounts OK footer must align at bottom: {acct_ok_bottom}"
    );

    let (svc_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Services);
    assert!(svc_texts.iter().any(|(t, _)| t == "API Keys"));
    assert!(svc_texts.iter().any(|(t, _)| t == "Enable fallback to Modrinth for blocked mods"));
    let mut svc_scrolled = egui::FullOutput::default();
    for _ in 0..3 {
        svc_scrolled = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(pos2(420.0, 350.0)),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: vec2(0.0, -400.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut page = SettingPage::Services;
                    let h = ui.available_height();
                    launcher.settings(ui, &mut page, h);
                });
            },
        );
    }
    let svc_scrolled_texts: Vec<String> = collect_all_texts(&svc_scrolled)
        .into_iter()
        .map(|(t, _)| t)
        .collect();
    assert!(svc_scrolled_texts.iter().any(|t| t == "Microsoft Authentication"));
    assert!(!svc_scrolled_texts.iter().any(|t| t == "Test CurseForge Key"));

    let (tools_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Tools);
    assert!(tools_texts.iter().any(|(t, _)| t == "World Tools"));
    assert!(!tools_texts.iter().any(|(t, _)| t == "MCEdit"));

    let (proxy_texts, _) = collect_page(&ctx, &mut launcher, SettingPage::Proxy);
    assert!(proxy_texts.iter().any(|(t, _)| t.contains("plain text")));
    let proxy_ok_bottom = proxy_texts
        .iter()
        .find(|(t, _)| t == "OK")
        .context("Proxy OK")?
        .1
        .bottom();
    assert!(
        (proxy_ok_bottom - acct_ok_bottom).abs() <= 2.0,
        "Proxy footer ({proxy_ok_bottom}) must align with Accounts footer ({acct_ok_bottom})"
    );
    Ok(())
}

#[test]
fn instance_name_sort_compares_numeric_runs() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    for name in ["1.12.2", "1.20.1", "1.8.9"] {
        store.create(name, "", name, "default")?;
    }
    let instances = store.list_instances(false)?.instances;
    assert_eq!(instances.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["1.8.9", "1.12.2", "1.20.1"]);
    Ok(())
}

#[test]
fn settings_new_preferences_round_trip_and_playtime_sort_works() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let store = Store::new(temporary.path().to_owned())?;
    let mut a = store.create("Alpha", "", "1.21.1", "grass")?;
    let mut b = store.create("Beta", "", "1.21.1", "grass")?;
    a.total_time_played = 120;
    b.total_time_played = 3600;
    fs::write(a.path.join("instance.cfg"), "totalTimePlayed=120\n")?;
    fs::write(b.path.join("instance.cfg"), "totalTimePlayed=3600\n")?;

    let mut prefs = Preferences {
        instance_sorting: "By total time played".into(),
        edit_instance_on_double_click: true,
        additional_instance_dirs: vec!["D:/ExtraInstances".into()],
        pinned_java_paths: [("21".into(), "C:/Java21/bin/javaw.exe".into())].into(),
        world_tools: vec![("NBTExplorer".into(), "nbt.exe ${WORLD_PATH}".into())],
        mod_metadata_disabled: true,
        fallback_mr_blocked_mods: false,
        console_max_lines: 50_000,
        concurrent_tasks: 4,
        ..Default::default()
    };
    prefs.set_update_interval_hours(0);
    prefs.write(temporary.path())?;

    let reloaded_prefs = Preferences::read(temporary.path())?;
    assert_eq!(reloaded_prefs.effective_update_interval_hours(), 0);
    assert_eq!(reloaded_prefs.update_interval, "On Launch");
    assert!(reloaded_prefs.edit_instance_on_double_click);
    assert_eq!(reloaded_prefs.pinned_java_paths.get("21").map(String::as_str), Some("C:/Java21/bin/javaw.exe"));
    assert_eq!(reloaded_prefs.world_tools.len(), 1);
    assert!(reloaded_prefs.mod_metadata_disabled);
    assert!(!reloaded_prefs.fallback_mr_blocked_mods);
    assert_eq!(reloaded_prefs.console_max_lines, 50_000);
    assert_eq!(reloaded_prefs.concurrent_tasks, 4);

    let launcher = Launcher::new_with_context(&Context::default(), store);
    assert_eq!(launcher.instances[0].name, "Beta");
    assert_eq!(launcher.instances[1].name, "Alpha");
    let _ = (&a, &b);
    Ok(())
}

#[test]
fn last_launch_sort_and_selected_duration_refresh_on_model_and_selection_changes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().into())?;
    let alpha = store.create("Audit", "", "1.21.1", "grass")?;
    let second = store.create("Second", "", "1.21.1", "grass")?;
    for (instance, time) in [(&alpha, 100), (&second, 200)] {
        let path = instance.path.join("instance.cfg");
        let text = fs::read_to_string(&path)?;
        fs::write(&path, format!("{text}\nlastLaunchTime={time}\ntotalTimePlayed=90060\n"))?;
    }
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.show_time_spent = true;
    launcher.preferences.show_total_time = false;
    launcher.preferences.durations_in_hours = false;
    launcher.select(alpha.id.clone());
    let status = |launcher: &mut Launcher| {
        launcher.flash.clear();
        let out = ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1100.0, 120.0))),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.footer(ui));
        });
        collect_all_texts(&out).into_iter().map(|(text, _)| text).collect::<Vec<_>>().join(" ")
    };
    assert!(status(&mut launcher).contains("1d 1h 1min"));
    launcher.settings_backup = Some(launcher.preferences.clone());
    launcher.preferences.instance_sorting = "By last launched".into();
    launcher.preferences.durations_in_hours = true;
    assert!(launcher.apply_settings_changes());
    assert_eq!(Preferences::read(root.path())?.instance_sorting, "By last launched");
    assert_eq!(launcher.instances[0].id, alpha.id);
    assert!(status(&mut launcher).contains("1d 1h 1min"));
    launcher.select(second.id.clone());
    launcher.select(alpha.id.clone());
    assert!(status(&mut launcher).contains("25h 1min"));
    let reopened = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
    assert_eq!(reopened.instances[0].id, second.id);
    Ok(())
}

#[test]
fn last_launch_sort_uses_first_positive_raw_time_and_reloads_grid_order() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::new(temp.path().to_owned())?;
    let alpha = store.create("Alpha", "Group", "1.21.1", "grass")?;
    let beta = store.create("Beta", "Group", "1.21.1", "grass")?;
    let gamma = store.create("Gamma", "Group", "1.21.1", "grass")?;
    for (instance, timestamps) in [
        (&alpha, "[Other]\nlastLaunchTime=20\n[General]\nlastLaunchTime=999\n"),
        (&beta, "[Other]\nlastLaunchTime=0\nlastLaunchTime=18446744073709551615\n"),
        (&gamma, "lastLaunchTime=\"999\"\nlastLaunchTime=20\n"),
    ] {
        let path = instance.path.join("instance.cfg");
        let config = fs::read_to_string(&path)?;
        fs::write(path, format!("{config}\n{timestamps}"))?;
    }
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let render = |launcher: &mut Launcher| {
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.instance_grid(ui));
        });
    };
    render(&mut launcher);
    let name_groups = Arc::clone(launcher.instance_groups.get().unwrap());
    render(&mut launcher);
    assert!(Arc::ptr_eq(&name_groups, launcher.instance_groups.get().unwrap()));
    launcher.preferences.instance_sorting = "By last launched".into();
    launcher.reload();
    assert!(launcher.instance_groups.get().is_none());
    assert_eq!(launcher.instances.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), ["Beta", "Alpha", "Gamma"]);

    launcher.store.set_group(&beta, "Moved")?;
    launcher.reload();
    render(&mut launcher);
    let groups = launcher.instance_groups.get().unwrap();
    assert_eq!(groups["Moved"], [0]);
    assert_eq!(groups["Group"], [1, 2]);
    Ok(())
}

#[test]
fn skin_manager_renders_controls_and_returns_to_settings() -> Result<()> {
    use image::{ImageFormat, Rgba, RgbaImage};

    let temp = tempfile::tempdir()?;
    let store = Store::new(temp.path().to_owned())?;
    let account = auth::add_offline(temp.path(), "SkinPlayer")?;
    let skins_dir = temp.path().join("skins");
    fs::create_dir_all(skins_dir.join("capes"))?;

    let skin_img = RgbaImage::from_pixel(64, 64, Rgba([80, 140, 200, 255]));
    let mut skin_buf = std::io::Cursor::new(Vec::new());
    skin_img.write_to(&mut skin_buf, ImageFormat::Png)?;
    fs::write(skins_dir.join("Builder.png"), skin_buf.into_inner())?;

    let cape_img = RgbaImage::from_pixel(64, 32, Rgba([200, 40, 60, 255]));
    let mut cape_buf = std::io::Cursor::new(Vec::new());
    cape_img.write_to(&mut cape_buf, ImageFormat::Png)?;
    fs::write(skins_dir.join("capes").join("Migrator.png"), cape_buf.into_inner())?;

    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.detach_dialogs = false;
    launcher.preferences.active_account = account.uuid.clone();
    launcher.accounts = auth::accounts(temp.path())?;
    launcher.open_skin_manager(&ctx, Some(account.uuid), true);
    assert!(matches!(launcher.dialog, Some(Dialog::Skins(_))));

    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1100.0, 820.0))),
        ..Default::default()
    };
    fn collect_shapes_text(shapes: &[egui::epaint::ClippedShape], out: &mut Vec<(String, egui::Rect)>) {
        fn visit_shape(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.job.text.clone(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                egui::Shape::Vec(children) => {
                    for child in children {
                        visit_shape(child, out);
                    }
                }
                _ => {}
            }
        }
        for clipped in shapes {
            visit_shape(&clipped.shape, out);
        }
    }

    let mut out_texts = Vec::new();
    let _ = ctx.run(raw, |ctx| {
        launcher.show_dialog(ctx);
        ctx.memory(|_| {});
    });
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1100.0, 820.0))),
            ..Default::default()
        },
        |ctx| {
            launcher.show_dialog(ctx);
        },
    );
    collect_shapes_text(&output.shapes, &mut out_texts);
    for expected in [
        "Model",
        "Classic",
        "Slim",
        "Cape",
        "Preview Elytra",
        "No Cape",
        "Open Folder",
        "Reset Skin",
        "Import URL",
        "Import user",
        "Import File",
        "OK",
        "Cancel",
        "Builder",
    ] {
        assert!(
            out_texts.iter().any(|(text, _)| text == expected),
            "Missing skin dialog label: {expected}; got {:?}",
            out_texts.iter().map(|(t, _)| t.as_str()).collect::<Vec<_>>()
        );
    }

    assert!(launcher.request_close_dialog(&ctx));
    assert!(matches!(
        launcher.dialog,
        Some(Dialog::Settings(SettingPage::Accounts))
    ));
    Ok(())
}

#[test]
fn skin_manager_long_cape_name_truncates_inside_left_column_without_shifting_grid() -> Result<()> {
    use image::{ImageFormat, Rgba, RgbaImage};

    let temp = tempfile::tempdir()?;
    let store = Store::new(temp.path().to_owned())?;
    let long_cape_id = "7c418dfbd37412a55e9f1425c9807a591ad10cf71b1edb576a587be9114c277f";

    let skins_dir = temp.path().join("skins");
    fs::create_dir_all(skins_dir.join("capes"))?;

    let mut skin_buf = std::io::Cursor::new(Vec::new());
    RgbaImage::from_pixel(64, 64, Rgba([80, 140, 200, 255]))
        .write_to(&mut skin_buf, ImageFormat::Png)?;
    fs::write(skins_dir.join("Builder.png"), skin_buf.into_inner())?;
    fs::write(
        skins_dir.join("index.json"),
        serde_json::to_vec(&serde_json::json!({
            "skins": [
                { "name": "Builder", "capeId": long_cape_id, "url": "", "model": "SLIM" }
            ]
        }))?,
    )?;

    let mut cape_buf = std::io::Cursor::new(Vec::new());
    RgbaImage::from_pixel(64, 32, Rgba([200, 40, 60, 255]))
        .write_to(&mut cape_buf, ImageFormat::Png)?;
    fs::write(
        skins_dir.join("capes").join(format!("{long_cape_id}.png")),
        cape_buf.into_inner(),
    )?;

    let account = auth::add_offline(temp.path(), "SkinPlayer")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.detach_dialogs = false;
    launcher.preferences.active_account = account.uuid.clone();
    launcher.accounts = auth::accounts(temp.path())?;
    launcher.open_skin_manager(&ctx, Some(account.uuid), false);

    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1100.0, 820.0));
    let mut collect = |texts: &mut Vec<(String, egui::Rect)>| {
        fn visit(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.job.text.clone(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                egui::Shape::Vec(children) => {
                    for child in children {
                        visit(child, out);
                    }
                }
                _ => {}
            }
        }
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                launcher.show_dialog(ctx);
            },
        );
        texts.clear();
        for clipped in &output.shapes {
            visit(&clipped.shape, texts);
        }
    };

    let mut out_texts = Vec::new();
    collect(&mut out_texts);
    collect(&mut out_texts);

    let builder_rect = out_texts
        .iter()
        .find(|(t, _)| t == "Builder")
        .context("Builder item")?
        .1;
    let cape_text_rect = out_texts
        .iter()
        .find(|(t, _)| t.starts_with("7c418dfbd37"))
        .context("Truncated cape combo label")?
        .1;
    // ComboBox label must stay inside the left column and never overlap or shove the right skin grid
    assert!(
        cape_text_rect.right() < builder_rect.left(),
        "Cape combo ({cape_text_rect:?}) overflowed toward right skin grid ({builder_rect:?})"
    );
    assert!(
        builder_rect.left() < 430.0,
        "Right skin grid was pushed too far right: {builder_rect:?}"
    );
    Ok(())
}

fn find_shape_recursive<'a, T>(
    output: &'a egui::FullOutput,
    matcher: &mut impl FnMut(&'a egui::Shape) -> Option<T>,
) -> Option<T> {
    fn visit<'a, T>(
        shape: &'a egui::Shape,
        matcher: &mut impl FnMut(&'a egui::Shape) -> Option<T>,
    ) -> Option<T> {
        if let Some(found) = matcher(shape) {
            return Some(found);
        }
        if let egui::Shape::Vec(children) = shape {
            for child in children {
                if let Some(found) = visit(child, matcher) {
                    return Some(found);
                }
            }
        }
        None
    }
    output.shapes.iter().find_map(|item| visit(&item.shape, matcher))
}

#[test]
fn instance_delete_defaults_to_no_and_shows_warning_chrome() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Dawn 1.21.11", "", "1.21.11", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    launcher.select(instance.id);

    launcher.act(&ctx, Action::Delete);
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let output = group_dialog_frame(&ctx, &mut launcher, vec![]);

    let caption = message_viewport_title("Confirm Deletion");
    group_dialog_label(&output, &caption)?;
    let trash_name = if cfg!(windows) { "Recycle Bin" } else { "Trash" };
    let expected_body = format!("You are about to delete \"Dawn 1.21.11\".\nThe instance will be sent to your {trash_name} if possible. If this fails the instance will be permanently deleted!\n\nAre you sure?");
    let body_pos = group_dialog_label(&output, &expected_body)?;
    let yes = group_dialog_label(&output, "Yes")?;
    let no = group_dialog_label(&output, "No")?;
    assert_eq!(yes.x > no.x, cfg!(target_os = "macos"));

    let warning_fill = Color32::from_rgb(0xFF, 0xC8, 0x00);
    let icon_rect = find_shape_recursive(&output, &mut |shape| match shape {
        egui::Shape::Path(path) if path.fill == warning_fill => {
            Some(path.visual_bounding_rect())
        }
        _ => None,
    })
    .context("Missing warning triangle icon")?;
    assert!(icon_rect.right() < body_pos.x);

    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);
    assert!(launcher.dialog.is_none());
    assert_eq!(launcher.store.list()?.len(), 1);

    launcher.act(&ctx, Action::Delete);
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let output = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let yes = group_dialog_label(&output, "Yes")?;
    let click = |pressed| egui::Event::PointerButton {
        pos: yes,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(yes), click(true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![click(false)]);
    wait_for_instance_trash_task(&ctx, &mut launcher);
    assert!(launcher.dialog.is_none());
    assert!(launcher.store.list()?.is_empty());
    assert_eq!(launcher.store.restore_last_deleted()?.instance.name, "Dawn 1.21.11");
    Ok(())
}

#[test]
fn instance_delete_permanently_requires_confirmation_and_keeps_shared_version() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Dawn", "", "1.21.11", "default")?;
    let version = store.root.join("versions").join("1.21.11");
    std::fs::create_dir_all(&version)?;
    let metadata = version.join("1.21.11.json");
    std::fs::write(&metadata, b"{}")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    launcher.select(instance.id);
    launcher.act(&ctx, Action::Delete);

    let size = vec2(800.0, 600.0);
    let out = click_dialog_text(&ctx, &mut launcher, size, "Delete Permanently…");
    group_dialog_label(&out, &message_viewport_title("Permanently Delete Instance"))?;
    assert!(instance.path.is_dir());
    assert!(launcher.active_progress.is_none());

    click_dialog_text(&ctx, &mut launcher, size, "Yes");
    wait_for_instance_trash_task(&ctx, &mut launcher);
    assert!(launcher.dialog.is_none());
    assert!(launcher.store.list()?.is_empty());
    assert!(!instance.path.exists());
    assert_eq!(std::fs::read(metadata)?, b"{}");
    Ok(())
}

#[test]
fn instance_delete_while_running_shows_cannot_delete_running_instance_warning() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Dawn 1.21.11", "", "1.21.11", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.select(instance.id.clone());
    launcher.launcher_cancel = Some(Arc::new(AtomicBool::new(false)));
    launcher.active_launch = Some(ActiveLaunchSession {
        worker_instance_id: instance.id.clone(),
        instance_uuid: None,
        instance_id: instance.id,
        account_key: None,
        started_at: None,
        close_after_launch: false,
        quit_after_game_stop: false,
        show_console_on_launch: false,
        show_console_on_error: false,
        auto_close_console: false,
        record_game_time: false,
    });

    assert!(launcher.enabled(Action::Delete));
    launcher.act(&ctx, Action::Delete);
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let output = group_dialog_frame(&ctx, &mut launcher, vec![]);

    group_dialog_label(&output, &message_viewport_title("Cannot Delete Running Instance"))?;
    group_dialog_label(
        &output,
        "The selected instance is currently running and cannot be deleted. Please stop the instance before attempting to delete it.",
    )?;
    group_dialog_label(&output, "OK")?;
    assert!(group_dialog_label(&output, "Yes").is_err());

    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);
    assert!(launcher.dialog.is_none());
    assert_eq!(launcher.store.list()?.len(), 1);
    Ok(())
}

#[test]
fn detached_message_dialog_formats_title_and_uses_app_icon() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);

    assert_eq!(
        message_viewport_title("Confirm Deletion"),
        format!("Confirm Deletion - Prism Launcher {}", env!("CARGO_PKG_VERSION"))
    );
    assert!(launcher.artwork.app_window_icon().is_some());

    let spec = MessageBoxSpec::warning(
        "delete-instance",
        "Confirm Deletion",
        "You are about to delete \"Dawn 1.21.11\".\nThis may be permanent and will completely delete the instance.\n\nAre you sure?",
    )
    .with_buttons([MessageButton::yes(), MessageButton::no()])
    .with_default("no")
    .with_details("Line 1\nLine 2");
    let mut state = MessageBoxState::default();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        let compact = detached_message_box_size(ctx, &spec, &state);
        assert_eq!(compact.x, 430.0);
        assert!(
            compact.y >= 140.0 && compact.y <= 220.0,
            "Unexpected compact height: {compact:?}"
        );
        state.details_expanded = true;
        let expanded = detached_message_box_size(ctx, &spec, &state);
        assert!(expanded.y > compact.y + 100.0);
    });
    Ok(())
}

#[test]
fn error_dialog_renders_critical_icon_and_selectable_text() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);

    launcher.show_error(anyhow::anyhow!("Failed to launch"));
    let render = |launcher: &mut Launcher, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                events,
                ..Default::default()
            },
            |ctx| launcher.show_error_dialog(ctx),
        )
    };
    let _ = render(&mut launcher, vec![]);
    let output = render(&mut launcher, vec![]);

    group_dialog_label(&output, &message_viewport_title("Error"))?;
    let body_pos = group_dialog_label(&output, "Failed to launch")?;
    let ok_pos = group_dialog_label(&output, "OK")?;
    assert!(group_dialog_label(&output, "Prism Launcher").is_err());

    let critical_fill = Color32::from_rgb(0xE8, 0x11, 0x23);
    assert!(
        find_shape_recursive(&output, &mut |shape| match shape {
            egui::Shape::Circle(circle)
                if circle.fill == critical_fill && circle.radius >= 12.0 =>
            {
                Some(())
            }
            _ => None,
        })
        .is_some(),
        "Missing critical error icon circle"
    );

    let hover_out = render(&mut launcher, vec![egui::Event::PointerMoved(body_pos)]);
    assert_eq!(hover_out.platform_output.cursor_icon, egui::CursorIcon::Text);

    let click = |pressed| egui::Event::PointerButton {
        pos: ok_pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = render(&mut launcher, vec![egui::Event::PointerMoved(ok_pos), click(true)]);
    let _ = render(&mut launcher, vec![click(false)]);
    assert!(launcher.error.is_none());
    assert!(launcher.error_title.is_none());
    assert_eq!(launcher.error_icon, MessageBoxIcon::Critical);
    assert_eq!(launcher.error_state, MessageBoxState::default());

    launcher.show_error_box("Custom Warning", MessageBoxIcon::Warning, "Check settings");
    let _ = render(&mut launcher, vec![]);
    let custom_out = render(&mut launcher, vec![]);
    group_dialog_label(&custom_out, &message_viewport_title("Custom Warning"))?;
    group_dialog_label(&custom_out, "Check settings")?;
    launcher.show_error(anyhow::anyhow!("Critical override"));
    assert!(launcher.error_title.is_none());
    assert_eq!(launcher.error_icon, MessageBoxIcon::Critical);
    assert!(launcher.clear_error());
    assert!(launcher.error.is_none());
    Ok(())
}

#[test]
fn instance_downloads_survive_editor_changes_and_finish_independently() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let first = store.create("First download", "", "1.21.1", "default")?;
    let second = store.create("Second download", "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher
        .instance_downloads
        .extend([first.id.clone(), second.id.clone()]);
    launcher.editor_page_state = Default::default();
    launcher.select(second.id.clone());
    assert!(!launcher.enabled(Action::Launch));
    assert!(!launcher.enabled(Action::Delete));
    launcher
        .tx
        .send(Event::DownloadAllFinished(first.id.clone(), Ok(())))?;
    launcher.events(&ctx);
    assert!(!launcher.instance_downloads.contains(&first.id));
    assert!(launcher.instance_downloads.contains(&second.id));
    assert!(!launcher.enabled(Action::Launch));
    launcher
        .tx
        .send(Event::DownloadAllFinished(second.id, Ok(())))?;
    launcher.events(&ctx);
    assert!(launcher.instance_downloads.is_empty());
    assert!(launcher.enabled(Action::Launch));
    Ok(())
}

pub(super) fn find_label_recursive(output: &egui::FullOutput, label: &str) -> Result<Pos2> {
    find_shape_recursive(output, &mut |shape| match shape {
        egui::Shape::Text(text) if text.galley.job.text == label => {
            Some(text.pos + text.galley.rect.center().to_vec2())
        }
        _ => None,
    })
    .with_context(|| format!("Missing {label}"))
}

#[test]
fn removing_account_in_settings_requires_confirmation_and_defaults_to_no() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let acc = auth::add_offline(root.path(), "Steve")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    assert_eq!(launcher.accounts.len(), 1);
    launcher.selected_account_idx = Some(0);
    launcher.settings_backup = Some(launcher.preferences.clone());
    launcher.dialog = Some(Dialog::Settings(SettingPage::Accounts));

    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let remove_pos = find_label_recursive(&out, "Remove")?;
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(remove_pos), click(remove_pos, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![click(remove_pos, false)]);
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let confirm_out = group_dialog_frame(&ctx, &mut launcher, vec![]);

    assert_eq!(launcher.accounts.len(), 1, "Account must not be removed before confirmation");
    find_label_recursive(&confirm_out, &message_viewport_title("Remove account?"))?;
    find_label_recursive(&confirm_out, "Do you really want to delete this account?")?;
    let yes_pos = find_label_recursive(&confirm_out, "Yes")?;
    let no_pos = find_label_recursive(&confirm_out, "No")?;
    assert_eq!(yes_pos.x > no_pos.x, cfg!(target_os = "macos"));

    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    let after_enter = group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);
    assert_eq!(launcher.accounts.len(), 1, "Enter must trigger safe No default");
    assert!(find_label_recursive(&after_enter, "Do you really want to delete this account?").is_err());

    launcher.selected_account_idx = Some(0);
    let out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let remove_pos = find_label_recursive(&out, "Remove")?;
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(remove_pos), click(remove_pos, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![click(remove_pos, false)]);
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let confirm_out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let yes_pos = find_label_recursive(&confirm_out, "Yes")?;
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(yes_pos), click(yes_pos, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![click(yes_pos, false)]);

    assert!(launcher.accounts.is_empty(), "Confirming Yes must delete account");
    assert!(launcher.preferences.active_account.is_empty());
    let _ = acc;
    Ok(())
}


#[test]
fn instance_folder_picker_prompts_before_changing_either_path() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|styles| styles.animation_time = 0.0);
    let primary = launcher.preferences.instances_folder.clone();
    launcher.settings_backup = Some(launcher.preferences.clone());
    launcher.dialog = Some(Dialog::Settings(SettingPage::General));
    let candidate = root.path().join("folder!");
    fs::create_dir(&candidate)?;

    launcher.try_use_primary_instance_dir(candidate.clone());
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&out, "No")?;
    assert_eq!(launcher.preferences.instances_folder, primary);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);
    assert!(launcher.pending_settings_modal.is_none());
    assert_eq!(launcher.preferences.instances_folder, primary);

    launcher.try_add_additional_instance_dir(&candidate);
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    assert!(launcher.preferences.additional_instance_dirs.is_empty());
    let yes = find_label_recursive(&out, "Yes")?;
    let click = |pressed| egui::Event::PointerButton {
        pos: yes,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(yes), click(true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![click(false)]);
    assert_eq!(launcher.preferences.additional_instance_dirs, ["folder!"]);
    assert_eq!(launcher.configured_folder(&launcher.preferences.additional_instance_dirs[0], "instances").canonicalize()?,
        candidate.canonicalize()?);
    Ok(())
}

#[test]
fn running_instance_prompts_before_mod_update_or_version_change() -> Result<()> {
    use std::io::Write;

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Modded Run", "", "1.21.1", "default")?;
    fs::write(
        instance.path.join("mmc-pack.json"),
        serde_json::to_vec(&serde_json::json!({
            "formatVersion": 1,
            "components": [
                { "uid": "net.minecraft", "version": "1.21.1" },
                { "uid": "net.fabricmc.fabric-loader", "version": "0.16.10" }
            ]
        }))?,
    )?;
    let mods_dir = instance.game_dir().join("mods");
    fs::create_dir_all(mods_dir.join(".index"))?;
    let mod_path = mods_dir.join("sodium.jar");
    {
        let mut jar = zip::ZipWriter::new(fs::File::create(&mod_path)?);
        jar.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
        jar.write_all(br#"{"schemaVersion":1,"id":"sodium","name":"Sodium","version":"0.6.0"}"#)?;
        jar.finish()?;
    }
    fs::write(
        mods_dir.join(".index/sodium.pw.toml"),
        "filename = \"sodium.jar\"\nname = \"Sodium\"\nside = \"both\"\n\n[download]\nhash-format = \"sha512\"\nhash = \"abc\"\nmode = \"url\"\nurl = \"https://example.invalid/sodium.jar\"\n\n[update.modrinth]\nmod-id = \"AANobbMI\"\nversion = \"ver1\"\n",
    )?;

    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    launcher.launcher_cancel = Some(Arc::new(AtomicBool::new(false)));
    launcher.active_launch = Some(ActiveLaunchSession {
        worker_instance_id: instance.id.clone(),
        instance_uuid: None,
        instance_id: instance.id.clone(),
        account_key: None,
        started_at: None,
        close_after_launch: false,
        quit_after_game_stop: false,
        show_console_on_launch: false,
        show_console_on_error: false,
        auto_close_console: false,
        record_game_time: false,
    });

    let mut page = EditPage::Mods;
    let mut notes = NotesDraft::load(&launcher.store, &instance);
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(1008.0, 746.0));
    let mut sim_time = 1.0_f64;
    let mut render = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        sim_time += if events.is_empty() { 1.0 } else { 0.02 };
        ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                time: Some(sim_time),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(Frame::NONE)
                    .show(ctx, |ui| {
                        assert!(launcher.edit(ui, &instance, &mut page, &mut notes, 746.0));
                    });
            },
        )
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    let log_out = render(&mut launcher, vec![]);
    let mods_tab_pos = find_label_recursive(&log_out, "Mods")?;
    let _ = render(&mut launcher, vec![egui::Event::PointerMoved(mods_tab_pos), click(mods_tab_pos, true)]);
    let _ = render(&mut launcher, vec![click(mods_tab_pos, false)]);
    let out = render(&mut launcher, vec![]);
    let sodium_pos = find_label_recursive(&out, "Sodium")?;
    let _ = render(&mut launcher, vec![egui::Event::PointerMoved(sodium_pos), click(sodium_pos, true)]);
    let _ = render(&mut launcher, vec![click(sodium_pos, false)]);
    let out = render(&mut launcher, vec![]);

    // 1. Check for Updates while running
    let check_pos = find_label_recursive(&out, "Check for Updates")?;
    let _ = render(&mut launcher, vec![egui::Event::PointerMoved(check_pos), click(check_pos, true)]);
    let _ = render(&mut launcher, vec![click(check_pos, false)]);
    let _ = render(&mut launcher, vec![]);
    let upd_warn = render(&mut launcher, vec![]);

    assert!(launcher.editor_page_state.resource_page.update_check_request.is_none());
    find_label_recursive(&upd_warn, &message_viewport_title("Confirm Update"))?;
    find_label_recursive(
        &upd_warn,
        "Updating mods while the game is running may cause mod duplication and game crashes.\nThe old files may not be deleted as they are in use.\nAre you sure you want to do this?",
    )?;
    let _ = render(&mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    let after_upd_enter = render(&mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);
    assert!(launcher.editor_page_state.resource_page.update_check_request.is_none());
    assert!(find_label_recursive(&after_upd_enter, &message_viewport_title("Confirm Update")).is_err());

    // 2. Change Version while running
    let change_pos = find_label_recursive(&after_upd_enter, "Change Version")?;
    let _ = render(&mut launcher, vec![egui::Event::PointerMoved(change_pos), click(change_pos, true)]);
    let _ = render(&mut launcher, vec![click(change_pos, false)]);
    let _ = render(&mut launcher, vec![]);
    let chg_warn = render(&mut launcher, vec![]);

    assert!(launcher.resource_browser.is_none());
    find_label_recursive(&chg_warn, &message_viewport_title("Confirm Change Version"))?;
    find_label_recursive(
        &chg_warn,
        "Changing version of mods while the game is running may cause mod duplication and game crashes.\nThe old files may not be deleted as they are in use.\nAre you sure you want to do this?",
    )?;
    let _ = render(&mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    let after_chg_enter = render(&mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);
    assert!(launcher.resource_browser.is_none());
    assert!(find_label_recursive(&after_chg_enter, &message_viewport_title("Confirm Change Version")).is_err());
    Ok(())
}

#[test]
fn skin_delete_in_use_shows_delete_error_modal() -> Result<()> {
    use image::{ImageFormat, Rgba, RgbaImage};

    let temp = tempfile::tempdir()?;
    let store = Store::new(temp.path().to_owned())?;
    let account = auth::add_offline(temp.path(), "SkinPlayer")?;
    let skins_dir = temp.path().join("skins");
    fs::create_dir_all(&skins_dir)?;
    let mut skin_buf = std::io::Cursor::new(Vec::new());
    RgbaImage::from_pixel(64, 64, Rgba([80, 140, 200, 255]))
        .write_to(&mut skin_buf, ImageFormat::Png)?;
    fs::write(skins_dir.join("ActiveSkin.png"), skin_buf.into_inner())?;

    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    launcher.preferences.detach_dialogs = false;
    launcher.accounts = auth::accounts(temp.path())?;
    launcher.open_skin_manager(&ctx, Some(account.uuid), false);
    if let Some(Dialog::Skins(state)) = &mut launcher.dialog {
        state.active_skin_key = Some("ActiveSkin".into());
        state.selected_key = Some("ActiveSkin".into());
    }

    let _ = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![]);
    // Press Delete while ActiveSkin is selected and active
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Delete, true)]);
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Delete, false)]);
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let out = group_dialog_frame(&ctx, &mut launcher, vec![]);

    assert!(launcher.error.is_none(), "In-use delete guard must render embedded Delete error modal");
    find_label_recursive(&out, &message_viewport_title("Delete error"))?;
    find_label_recursive(&out, "Can not delete skin that is in use.")?;
    find_label_recursive(&out, "OK")?;
    Ok(())
}

#[test]
fn resource_browser_confirm_close_defaults_to_no_and_yes_closes() -> Result<()> {
    use super::resource_browser::{
        BrowserAction, ResourceBrowserModal, SelectedDownload, UnifiedProject, UnifiedVersion,
    };

    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut artwork = Artwork::new(&ctx);
    let (tx, _rx) = mpsc::channel();
    let mut browser = ResourceBrowserModal::new_download(
        crate::instances::resources::ResourceKind::Mods,
        root.path().join("mods"),
        "1.21.1".into(),
        vec!["fabric".into()],
        HashSet::new(),
        false,
        None,
    );
    browser.search_request = Request::Ready(());
    browser.mr_categories = Request::Ready(Vec::new());
    browser.selected_downloads.push(SelectedDownload {
        provider: super::resource_browser::ProviderTab::Modrinth,
        project: UnifiedProject {
            provider: super::resource_browser::ProviderTab::Modrinth,
            id: "mod1".into(),
            slug: "mod1".into(),
            title: "Test Mod".into(),
            description: String::new(),
            author: String::new(),
            icon_url: None,
            website_url: None,
        },
        version: UnifiedVersion {
            id: "ver1".into(),
            project_id: "mod1".into(),
            name: "1.0.0".into(),
            version_number: "1.0.0".into(),
            version_type: "release".into(),
            game_versions: vec!["1.21.1".into()],
            loaders: vec!["fabric".into()],
            changelog: None,
            filename: "test.jar".into(),
            size: 128,
            download_url: None,
            browser_download_url: None,
            sha1: None,
            sha512: None,
            md5: None,
            curseforge_file_id: None,
            dependencies: Vec::new(),
        },
        target_folder: root.path().join("mods"),
        kind: crate::instances::resources::ResourceKind::Mods,
        enabled: true,
    });

    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 720.0));
    let mut sim_time = 1.0_f64;
    let mut render = |browser: &mut ResourceBrowserModal, events: Vec<egui::Event>| {
        sim_time += if events.is_empty() { 1.0 } else { 0.02 };
        let mut action = BrowserAction::KeepOpen;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                time: Some(sim_time),
                ..Default::default()
            },
            |ctx| {
                action =
                    browser.show(ctx, &tx, &mut artwork, root.path(), false);
            },
        );
        (output, action)
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    let _ = render(&mut browser, vec![]);
    let (out, _) = render(&mut browser, vec![]);
    let cancel_pos = find_label_recursive(&out, "Cancel")?;
    let _ = render(
        &mut browser,
        vec![egui::Event::PointerMoved(cancel_pos), click(cancel_pos, true)],
    );
    let _ = render(&mut browser, vec![click(cancel_pos, false)]);
    let _ = render(&mut browser, vec![]);
    let (confirm, action) = render(&mut browser, vec![]);
    assert!(matches!(action, BrowserAction::KeepOpen));
    find_label_recursive(&confirm, &message_viewport_title("Confirmation Needed"))?;
    find_label_recursive(
        &confirm,
        "You have 1 selected resources.\nAre you sure you want to close this dialog?",
    )?;
    find_label_recursive(&confirm, "Yes")?;
    find_label_recursive(&confirm, "No")?;

    // Enter triggers default ("no"): dismisses confirmation while keeping browser open
    let _ = render(&mut browser, vec![group_dialog_key(egui::Key::Enter, true)]);
    let _ = render(&mut browser, vec![group_dialog_key(egui::Key::Enter, false)]);
    let (after_enter, action) = render(&mut browser, vec![]);
    assert!(matches!(action, BrowserAction::KeepOpen));
    assert!(find_label_recursive(&after_enter, &message_viewport_title("Confirmation Needed")).is_err());

    // Cancel again, then click Yes -> BrowserAction::Close
    let cancel_pos = find_label_recursive(&after_enter, "Cancel")?;
    let _ = render(
        &mut browser,
        vec![egui::Event::PointerMoved(cancel_pos), click(cancel_pos, true)],
    );
    let _ = render(&mut browser, vec![click(cancel_pos, false)]);
    let _ = render(&mut browser, vec![]);
    let (confirm, _) = render(&mut browser, vec![]);
    let yes_pos = find_label_recursive(&confirm, "Yes")?;
    let _ = render(
        &mut browser,
        vec![egui::Event::PointerMoved(yes_pos), click(yes_pos, true)],
    );
    let (_, action) = render(&mut browser, vec![click(yes_pos, false)]);
    assert!(matches!(action, BrowserAction::Close));
    Ok(())
}

#[test]
fn resource_browser_page_container_project_item_filter_and_review_parity() -> Result<()> {
    use super::resource_browser::{
        ProviderTab, ResourceBrowserModal, SelectedDownload, UnifiedProject, UnifiedVersion,
        UpdateChannel,
    };

    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut artwork = Artwork::new(&ctx);
    let (tx, _rx) = mpsc::channel();

    let mut installed = HashSet::new();
    installed.insert("AANobbMI".to_owned());

    let mut browser = ResourceBrowserModal::new_download(
        crate::instances::resources::ResourceKind::Mods,
        root.path().join("mods"),
        "1.21.1".into(),
        vec!["fabric".into()],
        installed,
        false,
        None,
    )
    .with_update_channel(UpdateChannel::ReleasesOnly);
    browser.search_request = Request::Ready(());
    browser.submitted_query = Some(String::new());
    browser.mr_categories = Request::Ready(vec![
        ("optimization".into(), "Optimization".into()),
        ("library".into(), "Library".into()),
    ]);
    browser.projects = vec![
        UnifiedProject {
            provider: ProviderTab::Modrinth,
            id: "AANobbMI".into(),
            slug: "sodium".into(),
            title: "Sodium".into(),
            description: "Modern rendering engine and client-side optimization mod for Minecraft."
                .into(),
            author: "jellysquid3".into(),
            icon_url: None,
            website_url: Some("https://modrinth.com/mod/sodium".into()),
        },
        UnifiedProject {
            provider: ProviderTab::Modrinth,
            id: "P7dR8mSH".into(),
            slug: "fabric-api".into(),
            title: "Fabric API".into(),
            description: "Essential hooks for Fabric mods.".into(),
            author: "modmuss50".into(),
            icon_url: None,
            website_url: Some("https://modrinth.com/mod/fabric-api".into()),
        },
    ];
    browser.selected_downloads.push(SelectedDownload {
        provider: ProviderTab::Modrinth,
        project: browser.projects[1].clone(),
        version: UnifiedVersion {
            id: "fapi-1".into(),
            project_id: "P7dR8mSH".into(),
            name: "Fabric API 0.100.0".into(),
            version_number: "0.100.0".into(),
            version_type: "Release".into(),
            game_versions: vec!["1.21.1".into()],
            loaders: vec!["fabric".into()],
            changelog: None,
            filename: "fabric-api-0.100.0.jar".into(),
            size: 1024,
            download_url: Some("https://cdn.modrinth.com/fapi.jar".into()),
            browser_download_url: None,
            sha1: None,
            sha512: None,
            md5: None,
            curseforge_file_id: None,
            dependencies: Vec::new(),
        },
        target_folder: root.path().join("mods"),
        kind: crate::instances::resources::ResourceKind::Mods,
        enabled: true,
    });

    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(1100.0, 740.0));
    let mut sim_time = 1.0_f64;
    let mut render = |browser: &mut ResourceBrowserModal, events: Vec<egui::Event>| {
        sim_time += if events.is_empty() { 1.0 } else { 0.02 };
        ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                time: Some(sim_time),
                ..Default::default()
            },
            |ctx| {
                let _ = browser.show(ctx, &tx, &mut artwork, root.path(), false);
            },
        )
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    let _ = render(&mut browser, vec![]);
    let out = render(&mut browser, vec![]);

    fn collect_text_rects(output: &egui::FullOutput, label: &str) -> Vec<egui::Rect> {
        fn visit(shape: &egui::Shape, label: &str, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    out.push(text.galley.rect.translate(text.pos.to_vec2()));
                }
                egui::Shape::Vec(items) => {
                    for item in items {
                        visit(item, label, out);
                    }
                }
                _ => {}
            }
        }
        let mut rects = Vec::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, label, &mut rects);
        }
        rects
    }

    // 1. PageContainer vertical sidebar: Modrinth above CurseForge (x aligned, y strictly below)
    let mr_rects = collect_text_rects(&out, "Modrinth");
    assert!(mr_rects.len() >= 2, "expected sidebar + header 'Modrinth'");
    let sidebar_mr = mr_rects
        .iter()
        .min_by(|a, b| a.min.x.total_cmp(&b.min.x))
        .copied()
        .unwrap();
    let header_mr = mr_rects
        .iter()
        .max_by(|a, b| a.min.x.total_cmp(&b.min.x))
        .copied()
        .unwrap();
    let cf_rect = collect_text_rects(&out, "CurseForge")[0];
    assert!(
        (cf_rect.min.x - sidebar_mr.min.x).abs() < 4.0,
        "sidebar providers must align vertically: mr={sidebar_mr:?}, cf={cf_rect:?}"
    );
    assert!(
        cf_rect.min.y > sidebar_mr.max.y,
        "CurseForge must sit vertically below Modrinth: mr={sidebar_mr:?}, cf={cf_rect:?}"
    );
    assert!(
        header_mr.min.x > sidebar_mr.max.x + 20.0,
        "Right header must sit in right column beside sidebar"
    );

    // Help / Sort / Version selected controls
    find_label_recursive(&out, "Help")?;
    find_label_recursive(&out, "Sort by Relevance")?;
    find_label_recursive(&out, "Version selected:")?;

    // 2. ProjectItemDelegate parity: [installed] suffix, no [Selected] prefix, no "by author — "
    find_label_recursive(&out, "Sodium [installed]")?;
    find_label_recursive(&out, "Fabric API")?;
    assert!(find_label_recursive(&out, "[Selected] Fabric API").is_err());
    assert!(find_label_recursive(&out, "by modmuss50 —").is_err());
    assert!(find_label_recursive(&out, "Select mod for download").is_ok());

    // 3. ModFilterWidget parity: toggle Filter options, Show More, Hide installed items
    let filter_btn = find_label_recursive(&out, "Filter options")?;
    let _ = render(&mut browser, vec![egui::Event::PointerMoved(filter_btn), click(filter_btn, true)]);
    let _ = render(&mut browser, vec![click(filter_btn, false)]);
    let f_out = render(&mut browser, vec![]);
    for expected in [
        "Categories",
        "Optimization",
        "Loaders",
        "NeoForge",
        "Forge",
        "Fabric",
        "Quilt",
        "Show More",
        "Versions",
        "Show all versions",
        "Environments",
        "Client",
        "Server",
        "Hide installed items",
        "Open source only",
        "Release type",
        "Release",
        "Beta",
        "Alpha",
        "Unknown",
        "Advanced exclusions",
        "AI content",
        "Archived",
    ] {
        find_label_recursive(&f_out, expected)?;
    }

    let show_more_pos = find_label_recursive(&f_out, "Show More")?;
    let _ = render(&mut browser, vec![egui::Event::PointerMoved(show_more_pos), click(show_more_pos, true)]);
    let _ = render(&mut browser, vec![click(show_more_pos, false)]);
    let _ = render(&mut browser, vec![]);

    // Scroll filter panel down so "Hide installed items" is comfortably inside ScrollArea clip rect
    for _ in 0..4 {
        let _ = render(
            &mut browser,
            vec![
                egui::Event::PointerMoved(show_more_pos),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -80.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    let f_more = render(&mut browser, vec![]);
    for extra_loader in ["LiteLoader", "Babric", "BTA (Babric)", "Legacy Fabric", "Ornithe", "Rift"] {
        find_label_recursive(&f_more, extra_loader)?;
    }

    let hide_inst_pos = find_label_recursive(&f_more, "Hide installed items")?;
    let _ = render(&mut browser, vec![egui::Event::PointerMoved(hide_inst_pos), click(hide_inst_pos, true)]);
    let _ = render(&mut browser, vec![click(hide_inst_pos, false)]);
    let hidden_out = render(&mut browser, vec![]);
    assert!(
        find_label_recursive(&hidden_out, "Sodium [installed]").is_err(),
        "Hide installed items should filter out Sodium"
    );
    find_label_recursive(&hidden_out, "Fabric API")?;

    // 4. ReviewMessageBox parity: Review and confirm opens Confirm mods to download tree
    let review_pos = find_label_recursive(&hidden_out, "Review and confirm")?;
    let _ = render(&mut browser, vec![egui::Event::PointerMoved(review_pos), click(review_pos, true)]);
    let _ = render(&mut browser, vec![click(review_pos, false)]);
    let _ = render(&mut browser, vec![]);
    let rev_out = render(&mut browser, vec![]);
    find_label_recursive(&rev_out, "Confirm mods to download")?;
    find_label_recursive(&rev_out, "You're about to download the following mods:")?;
    find_label_recursive(&rev_out, "Filename: fabric-api-0.100.0.jar")?;
    find_label_recursive(&rev_out, "Provider: Modrinth")?;
    find_label_recursive(&rev_out, "Version Type: Release")?;
    find_label_recursive(&rev_out, "Only mods with a check will be downloaded!")?;

    // Test DependenciesResolved event -> Toggle Dependencies in ReviewMessageBox
    let dep_item = super::resource_browser::ReviewItem {
        download: SelectedDownload {
            provider: ProviderTab::Modrinth,
            project: UnifiedProject {
                provider: ProviderTab::Modrinth,
                id: "dep1".into(),
                slug: "dep1".into(),
                title: "Cloth Config".into(),
                description: "Config library".into(),
                author: "shedaniel".into(),
                icon_url: None,
                website_url: None,
            },
            version: UnifiedVersion {
                id: "dep-v1".into(),
                project_id: "dep1".into(),
                name: "15.0.0".into(),
                version_number: "15.0.0".into(),
                version_type: "Release".into(),
                game_versions: vec!["1.21.1".into()],
                loaders: vec!["fabric".into()],
                changelog: None,
                filename: "cloth-config-15.0.0.jar".into(),
                size: 512,
                download_url: Some("https://cdn.modrinth.com/cloth.jar".into()),
                browser_download_url: None,
                sha1: None,
                sha512: None,
                md5: None,
                curseforge_file_id: None,
                dependencies: Vec::new(),
            },
            target_folder: root.path().join("mods"),
            kind: crate::instances::resources::ResourceKind::Mods,
            enabled: true,
        },
        required_by: vec!["Fabric API".into()],
        maybe_installed: false,
        expanded: true,
    };
    let rev_cancel = collect_text_rects(&rev_out, "Cancel")
        .last()
        .map(|r| r.center())
        .context("Missing review Cancel")?;
    let _ = render(&mut browser, vec![egui::Event::PointerMoved(rev_cancel), click(rev_cancel, true)]);
    let _ = render(&mut browser, vec![click(rev_cancel, false)]);
    let _ = render(&mut browser, vec![]);
    let back_out = render(&mut browser, vec![]);
    assert!(find_label_recursive(&back_out, "Confirm mods to download").is_err());

    // Simulate dependency resolution finishing via Receive
    browser.selected_downloads[0].version.dependencies.push(
        super::resource_browser::UnifiedDependency {
            project_id: Some("dep1".into()),
            version_id: None,
            dep_type: "required".into(),
        },
    );
    let rev_pos2 = find_label_recursive(&back_out, "Review and confirm")?;
    let _ = render(&mut browser, vec![egui::Event::PointerMoved(rev_pos2), click(rev_pos2, true)]);
    let _ = render(&mut browser, vec![click(rev_pos2, false)]);
    let dep_prog = browser
        .take_pending_progress()
        .context("Review and confirm with unresolved deps must stage TaskProgress")?;
    let dep_snap = dep_prog.snapshot();
    assert_eq!(dep_snap.title, "Please wait...");
    assert!(
        dep_snap.status.contains("Searching for dependencies")
            || dep_snap.status.contains("Checking for dependencies"),
        "unexpected dep status: {:?}",
        dep_snap.status
    );
    assert!(dep_snap.show_abort);
    assert!(dep_snap.can_abort);
    let _ = render(&mut browser, vec![]);
    let dep_wait_out = render(&mut browser, vec![]);
    assert!(
        find_label_recursive(&dep_wait_out, "Download dependencies").is_err(),
        "Legacy dependency modal must be replaced by ProgressDialog"
    );
    assert!(find_label_recursive(&dep_wait_out, "Skip").is_err());

    // Deliver DependenciesResolved(req_id = 1)
    let base_item = super::resource_browser::ReviewItem {
        download: browser.selected_downloads[0].clone(),
        required_by: Vec::new(),
        maybe_installed: false,
        expanded: true,
    };
    let _ = browser.receive(
        super::resource_browser::ResourceBrowserEvent::DependenciesResolved(
            1,
            vec![base_item, dep_item],
            Vec::new(),
        ),
        &ctx,
        &tx,
    );
    let _ = render(&mut browser, vec![]);
    let rev_with_deps = render(&mut browser, vec![]);
    find_label_recursive(&rev_with_deps, "Confirm mods to download")?;
    find_label_recursive(&rev_with_deps, "Cloth Config")?;
    find_label_recursive(&rev_with_deps, "Required by: Fabric API")?;
    let toggle_deps_pos = find_label_recursive(&rev_with_deps, "Toggle Dependencies")?;
    let _ = render(
        &mut browser,
        vec![egui::Event::PointerMoved(toggle_deps_pos), click(toggle_deps_pos, true)],
    );
    let _ = render(&mut browser, vec![click(toggle_deps_pos, false)]);
    let deps_toggled_out = render(&mut browser, vec![]);
    find_label_recursive(&deps_toggled_out, "Required by: Fabric API")?;
    assert_eq!(browser.review_checks(), vec![true, false]);
    let root_pos = find_label_recursive(&deps_toggled_out, "Resources")?;
    for expected in [true, false, true] {
        let _ = render(&mut browser, vec![egui::Event::PointerMoved(root_pos), click(root_pos, true)]);
        let _ = render(&mut browser, vec![click(root_pos, false)]);
        assert_eq!(browser.review_checks(), vec![expected, expected]);
    }

    // 5. Provider switching keeps search term & CurseForge shows compact filter set
    let rev_cancel2 = collect_text_rects(&deps_toggled_out, "Cancel")
        .last()
        .map(|r| r.center())
        .context("Missing second review Cancel")?;
    let _ = render(&mut browser, vec![egui::Event::PointerMoved(rev_cancel2), click(rev_cancel2, true)]);
    let _ = render(&mut browser, vec![click(rev_cancel2, false)]);
    let _ = render(&mut browser, vec![]);
    let main_out = render(&mut browser, vec![]);
    browser.search_query = "sodium".into();
    let cf_tab = find_label_recursive(&main_out, "CurseForge")?;
    let _ = render(&mut browser, vec![egui::Event::PointerMoved(cf_tab), click(cf_tab, true)]);
    let _ = render(&mut browser, vec![click(cf_tab, false)]);
    let cf_out = render(&mut browser, vec![]);
    assert_eq!(browser.search_query, "sodium");
    assert_eq!(browser.active_provider, ProviderTab::CurseForge);
    assert!(!browser.filters_open && !browser.filters.hide_installed);
    // CurseForge omits Modrinth-only Extended Loaders / Environments / Open source / Advanced exclusions
    assert!(find_label_recursive(&cf_out, "Show More").is_err());
    assert!(find_label_recursive(&cf_out, "Environments").is_err());
    assert!(find_label_recursive(&cf_out, "Open source only").is_err());
    assert!(find_label_recursive(&cf_out, "Advanced exclusions").is_err());

    // 6. Standalone ProjectItem checkbox geometry & non-mod supportsFiltering == false
    let cb_ctx = Context::default();
    let mut item_cb_center = None;
    let _ = cb_ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(400.0, 100.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let r = super::ProjectItem::new(
                    "Fabric API",
                    "Essential hooks",
                    None,
                    vec2(40.0, 40.0),
                    true,
                )
                .with_checkbox(true)
                .with_installed(false)
                .with_multiline_description(true)
                .with_sharp_selection(true)
                .show_interactive(ui);
                item_cb_center = r.checkbox_rect.map(|cb| cb.center());
            });
        },
    );
    assert!(item_cb_center.is_some());

    let rp_ctx = Context::default();
    rp_ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut rp_artwork = Artwork::new(&rp_ctx);
    let mut rp_browser = ResourceBrowserModal::new_download(
        crate::instances::resources::ResourceKind::ResourcePacks,
        root.path().join("resourcepacks"),
        "1.21.1".into(),
        Vec::new(),
        HashSet::new(),
        false,
        None,
    );
    rp_browser.search_request = Request::Ready(());
    rp_browser.submitted_query = Some(String::new());
    for _ in 0..2 {
        let rp_out = rp_ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                let _ = rp_browser.show(
                    ctx,
                    &tx,
                    &mut rp_artwork,
                    root.path(),
                    false,
                );
            },
        );
        if rp_out
            .shapes
            .iter()
            .any(|s| format!("{:?}", s.shape).contains("Download resource packs"))
        {
            find_label_recursive(&rp_out, "Download resource packs")?;
            assert!(find_label_recursive(&rp_out, "Filter options").is_err());
        }
    }

    Ok(())
}

#[test]
fn new_instance_loads_more_modpacks_at_list_end() -> Result<()> {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let _override = crate::build_config::tests::EnvVarGuard::set_many(&[
        ("PRISM_MODRINTH_API_URL", Some(&endpoint)),
    ]);
    let server = thread::spawn(move || -> Result<()> {
        for (parameter, body) in [
            (
                "offset=20",
                r#"{"hits":[{"project_id":"next","title":"Next Modrinth Pack","description":""}],"total_hits":21}"#,
            ),
            (
                "index=25",
                r#"{"data":[{"id":50,"name":"Next CurseForge Pack"}],"pagination":{"totalCount":26}}"#,
            ),
        ] {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut request = BufReader::new(&stream);
            let mut line = String::new();
            request.read_line(&mut line)?;
            ensure!(line.contains(parameter), "Unexpected page request: {line}");
            loop {
                line.clear();
                if request.read_line(&mut line)? == 0 || line == "\r\n" {
                    break;
                }
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len(),
            )?;
        }
        Ok(())
    });
    let client = CurseForgeClient::with_builder(
        "fixture-key",
        &endpoint,
        crate::system::http::direct_test_client_builder(Duration::from_secs(5)),
    )?;
    let mut modrinth = ModpackBrowser::default();
    modrinth.seed_test_state("", serde_json::from_value(serde_json::json!(
        (0..20).map(|i| serde_json::json!({
            "project_id": format!("pack-{i}"), "title": format!("Pack {i}"), "description": "",
        })).collect::<Vec<_>>()
    ))?, None);
    modrinth.seed_next_page_for_test(20);
    let mut flame = FlameBrowser::new(client);
    flame.seed_test_state("", serde_json::from_value(serde_json::json!(
        (0..25).map(|i| serde_json::json!({
            "id": i + 1, "name": format!("Pack {i}"),
        })).collect::<Vec<_>>()
    ))?, None);
    flame.seed_next_page_for_test(25);

    let (tx, rx) = mpsc::channel();
    for (is_curseforge, appended) in [(false, "Next Modrinth Pack"), (true, "Next CurseForge Pack")] {
        let ctx = Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let mut query = String::new();
        let mut time = 1.0;
        let mut render = |modrinth: &mut ModpackBrowser, flame: &mut FlameBrowser, events| {
            time += 0.05;
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(780.0, 540.0))),
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if is_curseforge {
                            flame.show(ui, &tx, &mut query, 540.0);
                        } else {
                            modrinth.show(ui, &tx, &mut query, 540.0);
                        }
                    });
                },
            )
        };
        let _ = render(&mut modrinth, &mut flame, vec![]);
        let top = render(&mut modrinth, &mut flame, vec![]);
        assert!(modrinth.loading_status().is_none() && flame.loading_status().is_none());
        let pointer = find_label_recursive(&top, "Pack 0")?;
        let scroll = || vec![
            egui::Event::PointerMoved(pointer),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -300.0),
                modifiers: egui::Modifiers::NONE,
            },
        ];
        for _ in 0..10 {
            let _ = render(&mut modrinth, &mut flame, scroll());
        }
        let _ = render(&mut modrinth, &mut flame, vec![]);
        match rx.recv_timeout(Duration::from_secs(5))? {
            Event::ModpackBrowser(event) if !is_curseforge => modrinth.receive(event, &ctx, &tx),
            Event::FlameBrowser(event) if is_curseforge => flame.receive(event, &ctx, &tx),
            _ => anyhow::bail!("Unexpected event when loading the next page"),
        }
        for _ in 0..3 {
            let _ = render(&mut modrinth, &mut flame, scroll());
        }
        let bottom = render(&mut modrinth, &mut flame, vec![]);
        find_label_recursive(&bottom, appended)?;
        assert!(modrinth.loading_status().is_none() && flame.loading_status().is_none());
        assert!(rx.try_recv().is_err());
    }
    server.join().unwrap()?;
    Ok(())
}

#[test]
fn resource_browser_auto_fetches_next_page_at_list_end() -> Result<()> {
    use super::resource_browser::{ProviderTab, ResourceBrowserModal, UnifiedProject};

    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut artwork = Artwork::new(&ctx);
    let (tx, _rx) = mpsc::channel();

    let mut browser = ResourceBrowserModal::new_download(
        crate::instances::resources::ResourceKind::Mods,
        root.path().join("mods"),
        "1.21.1".into(),
        vec!["fabric".into()],
        HashSet::new(),
        false,
        None,
    );
    browser.search_request = Request::Ready(());
    browser.submitted_query = Some(String::new());
    browser.next_offset = Some(20);
    browser.projects = (0..12)
        .map(|i| UnifiedProject {
            provider: ProviderTab::Modrinth,
            id: format!("mod-{i}"),
            slug: format!("mod-{i}"),
            title: format!("Mod Item {i}"),
            description: format!("Description for mod {i}"),
            author: "tester".into(),
            icon_url: None,
            website_url: None,
        })
        .collect();

    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 720.0));
    let mut sim_time = 1.0_f64;
    let mut render = |browser: &mut ResourceBrowserModal, events: Vec<egui::Event>| {
        sim_time += 0.05;
        ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                time: Some(sim_time),
                ..Default::default()
            },
            |ctx| {
                let _ = browser.show(ctx, &tx, &mut artwork, root.path(), false);
            },
        )
    };

    let _ = render(&mut browser, vec![]);
    let out = render(&mut browser, vec![]);

    // 1. No "Load more" button rendered, and not fetched yet while scrolled at top
    assert!(find_label_recursive(&out, "Load more").is_err());
    assert!(matches!(browser.search_request, super::modpack_browser::Request::Ready(())));
    assert_eq!(browser.search_offset, 0);

    // 2. Scroll to bottom of list -> automatically fetches page at offset 20
    let list_pos = find_label_recursive(&out, "Mod Item 0")?;
    for _ in 0..8 {
        let _ = render(
            &mut browser,
            vec![
                egui::Event::PointerMoved(list_pos),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, -120.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    let _ = render(&mut browser, vec![]);

    assert!(
        matches!(browser.search_request, super::modpack_browser::Request::Loading(_)),
        "reaching the end of the list must automatically trigger fetching the next page"
    );
    assert_eq!(browser.search_offset, 20);

    // 3. Details pane preserves search-hit author ("opekope2") when Modrinth /project/{id} omits author
    //    and renders project title with blue hyperlink color.
    let mut details_browser = ResourceBrowserModal::new_download(
        crate::instances::resources::ResourceKind::Mods,
        root.path().join("mods"),
        "1.21.1".into(),
        vec!["fabric".into()],
        HashSet::new(),
        false,
        None,
    );
    details_browser.search_request = Request::Ready(());
    details_browser.submitted_query = Some(String::new());
    let proj = UnifiedProject {
        provider: ProviderTab::Modrinth,
        id: "optigui".into(),
        slug: "optigui".into(),
        title: "OptiGUI".into(),
        description: "OptiGUI is a client-side mod".into(),
        author: "opekope2".into(),
        icon_url: None,
        website_url: Some("https://modrinth.com/mod/optigui".into()),
    };
    details_browser.projects = vec![proj];
    details_browser.active_provider = ProviderTab::Modrinth;

    let d_ctx = Context::default();
    d_ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut d_artwork = Artwork::new(&d_ctx);
    let _ = d_ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            let _ = details_browser.show(ctx, &tx, &mut d_artwork, root.path(), false);
        },
    );
    let list_out = d_ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            let _ = details_browser.show(ctx, &tx, &mut d_artwork, root.path(), false);
        },
    );
    let opti_pos = find_label_recursive(&list_out, "OptiGUI")?;
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = d_ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::PointerMoved(opti_pos), click(opti_pos, true)],
            ..Default::default()
        },
        |ctx| {
            let _ = details_browser.show(ctx, &tx, &mut d_artwork, root.path(), false);
        },
    );
    let _ = d_ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![click(opti_pos, false)],
            ..Default::default()
        },
        |ctx| {
            let _ = details_browser.show(ctx, &tx, &mut d_artwork, root.path(), false);
        },
    );
    let _ = details_browser.receive(
        super::resource_browser::ResourceBrowserEvent::Details(
            1,
            ProviderTab::Modrinth,
            "optigui".into(),
            Ok(super::resource_browser::UnifiedDetails {
                title: "OptiGUI".into(),
                authors: Vec::new(),
                body: "Body text".into(),
                website_url: Some("https://modrinth.com/mod/optigui".into()),
                issues_url: None,
                wiki_url: None,
                source_url: None,
                discord_url: None,
                donations: Vec::new(),
                archived: false,
            }),
        ),
        &d_ctx,
        &tx,
    );
    let details_out = d_ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| {
            let _ = details_browser.show(ctx, &tx, &mut d_artwork, root.path(), false);
        },
    );
    find_label_recursive(&details_out, "opekope2")?;
    find_label_recursive(&details_out, "by ")?;

    // Verify details title hyperlink uses hyperlink_color (not strong white override)
    let expected_link = d_ctx.style().visuals.hyperlink_color;
    let mut found_blue_title = false;
    let _ = find_shape_recursive(&details_out, &mut |shape| {
        if let egui::Shape::Text(t) = shape
            && t.galley.job.text == "OptiGUI"
            && t.pos.x > 400.0
            && (t.override_text_color == Some(expected_link)
                || t.fallback_color == expected_link
                || t.galley
                    .job
                    .sections
                    .iter()
                    .any(|s| s.format.color == expected_link))
        {
            found_blue_title = true;
            return Some(());
        }
        None
    });
    assert!(found_blue_title, "details header 'OptiGUI' should render in hyperlink color");

    Ok(())
}

#[test]
fn modpack_install_confirm_remote_and_selecting_warning_and_update_successful() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    launcher.preferences.detach_dialogs = false;

    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(900.0, 680.0));
    let render = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| {
                launcher.show_modpack_install(ctx);
                launcher.show_error_dialog(ctx);
            },
        )
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    // 1. ConfirmRemote uses standard message modal ("Download" / "Cancel")
    launcher.confirm_remote_import(
        "https://example.invalid/pack.mrpack".parse()?,
        "Remote Pack".into(),
        String::new(),
        String::new(),
        None,
        None,
    );
    let _ = render(&mut launcher, vec![]);
    let remote_out = render(&mut launcher, vec![]);
    find_label_recursive(&remote_out, &message_viewport_title("Remote Pack"))?;
    find_label_recursive(&remote_out, "Download and import a modpack from example.invalid?")?;
    find_label_recursive(&remote_out, "Download")?;
    let cancel_pos = find_label_recursive(&remote_out, "Cancel")?;
    let _ = render(
        &mut launcher,
        vec![egui::Event::PointerMoved(cancel_pos), click(cancel_pos, true)],
    );
    let _ = render(&mut launcher, vec![click(cancel_pos, false)]);
    assert!(launcher.modpack_install.is_none());
    assert_eq!(launcher.flash, "Modpack installation cancelled.");

    // 2. Selecting with untrusted overrides paints warning icon (36x36)
    let mut mrpack_buf = std::io::Cursor::new(Vec::new());
    {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(&mut mrpack_buf);
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("modrinth.index.json", opts)?;
        zip.write_all(br#"{"formatVersion":1,"game":"minecraft","versionId":"1.0","name":"Untrusted Pack","dependencies":{"minecraft":"1.21.1"},"files":[]}"#)?;
        zip.start_file("overrides/mods/bundled.jar", opts)?;
        zip.write_all(b"override")?;
        zip.finish()?;
    }
    let mrpack_path = root.path().join("untrusted.mrpack");
    fs::write(&mrpack_path, mrpack_buf.into_inner())?;
    let inst = launcher.store.create("Updated Pack", "", "1.21.1", "default")?;
    launcher.start_modrinth_update(
        &ctx,
        super::modpack_install::ModrinthUpdate {
            instance: inst.clone(),
            project_id: "proj".into(),
            source: super::modpack_install::ModrinthUpdateSource::File(mrpack_path),
            keep_saves: true,
            allow_missing_index: true,
        },
    );
    let mut select_out = render(&mut launcher, vec![]);
    for _ in 0..100 {
        launcher.events(&ctx);
        select_out = render(&mut launcher, vec![]);
        if find_label_recursive(&select_out, "Easy There!").is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    find_label_recursive(&select_out, "Easy There!")?;
    let warning_fill = Color32::from_rgb(0xFF, 0xC8, 0x00);
    let icon_rect = find_shape_recursive(&select_out, &mut |shape| match shape {
        egui::Shape::Path(path) if path.fill == warning_fill => Some(path.visual_bounding_rect()),
        _ => None,
    })
    .context("Missing warning triangle on untrusted modpack selection")?;
    assert!(icon_rect.width() >= 24.0 && icon_rect.height() >= 24.0);

    // 3. Updating finishes with Information "Update Successful" error box
    launcher.finish_modpack_install(&ctx, Ok(inst));
    let _ = render(&mut launcher, vec![]);
    let ok_out = render(&mut launcher, vec![]);
    find_label_recursive(&ok_out, &message_viewport_title("Update Successful"))?;
    find_label_recursive(&ok_out, "The instance updated successfully.")?;
    let info_fill = Color32::from_rgb(0x00, 0x78, 0xD4);
    assert!(
        find_shape_recursive(&ok_out, &mut |shape| match shape {
            egui::Shape::Circle(c) if c.fill == info_fill => Some(()),
            _ => None,
        })
        .is_some(),
        "Update Successful must display Information icon"
    );
    Ok(())
}

#[test]
fn tools_and_environment_edit_controls_match_qt_selection() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(temp.path().to_owned())?);
    launcher.minecraft_subtab = MinecraftSubTab::EnvironmentVariables;
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let frame = |launcher: &mut Launcher, tools: bool, events| ctx.run(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 780.0))),
        events, ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            if tools { launcher.tools_settings(ui); }
            else { launcher.minecraft_settings(ui, 750.0, 670.0); }
        });
    });
    let click = |launcher: &mut Launcher, tools, label| -> Result<()> {
        let out = frame(launcher, tools, vec![]);
        let pos = find_label_recursive(&out, label)?;
        for pressed in [true, false] {
            let _ = frame(launcher, tools, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            }]);
        }
        Ok(())
    };
    click(&mut launcher, false, "Remove")?;
    click(&mut launcher, false, "Add")?;
    launcher.preferences.env_vars[0].0 = "PRISM_UI_AUDIT".into();
    click(&mut launcher, false, "Add")?;
    assert_eq!(launcher.preferences.env_vars[0].0, "ENV_VAR");
    assert_eq!(launcher.selected_env_var_idx, Some(0));
    click(&mut launcher, false, "Remove")?;
    assert_eq!(launcher.preferences.env_vars[0].0, "PRISM_UI_AUDIT");
    click(&mut launcher, false, "Clear")?;
    click(&mut launcher, false, "Clear")?;
    assert!(launcher.preferences.env_vars.is_empty());
    click(&mut launcher, true, "Add")?;
    let _ = frame(&mut launcher, true, vec![egui::Event::Text("Audit Folder".into())]);
    assert_eq!(launcher.preferences.world_tools[0].0, "Audit Folder");
    click(&mut launcher, true, "Remove")?;
    click(&mut launcher, true, "Remove")?;
    assert!(launcher.preferences.world_tools.is_empty());
    Ok(())
}

#[test]
fn settings_java_test_results_profiler_check_and_pinned_java_modals() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    launcher.preferences.detach_dialogs = false;
    launcher.settings_backup = Some(launcher.preferences.clone());
    launcher.dialog = Some(Dialog::Settings(SettingPage::Java));

    // 1. JavaTestFinished success & failure show notice modal while Settings is active
    launcher.java_test_request = Some(77);
    let _ = launcher.tx.send(Event::JavaTestFinished(77, true, "Java 21 OK".into()));
    launcher.events(&ctx);
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let ok_out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&ok_out, &message_viewport_title("Java test success"))?;
    find_label_recursive(&ok_out, "Java 21 OK")?;
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);

    let after = group_dialog_frame(&ctx, &mut launcher, vec![]);
    assert!(find_label_recursive(&after, "Java 21 OK").is_err());
    launcher.java_test_request = Some(78);
    let _ = launcher.tx.send(Event::JavaTestFinished(78, false, "Exited 1".into()));
    launcher.events(&ctx);
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let fail_out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&fail_out, &message_viewport_title("Java test failure"))?;
    find_label_recursive(&fail_out, "Exited 1")?;
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);

    // 2. Profiler setup check error modal
    launcher.preferences.jprofiler_path = root.path().join("missing-jprofiler").to_string_lossy().into();
    launcher.check_profiler_setup("JProfiler");
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let prof_out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&prof_out, &message_viewport_title("Error"))?;
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);

    // 3. Settings OK with unresolvable pinned Java paths opens Pinned Java Installations modal
    launcher
        .preferences
        .pinned_java_paths
        .insert("21".into(), root.path().join("no-such-java").to_string_lossy().into());
    let settings_out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let ok_btn = find_label_recursive(&settings_out, "OK")?;
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = group_dialog_frame(
        &ctx,
        &mut launcher,
        vec![egui::Event::PointerMoved(ok_btn), click(ok_btn, true)],
    );
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![click(ok_btn, false)]);
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let pinned_out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&pinned_out, &message_viewport_title("Pinned Java Installations"))?;
    Ok(())
}

#[test]
fn managed_pack_invalid_url_shows_critical_error_box() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Managed Fixture", "", "1.21.1", "default")?;
    let cfg_path = instance.path.join("instance.cfg");
    let mut cfg = fs::read_to_string(&cfg_path)?;
    cfg.push_str("\nManagedPack=true\nManagedPackType=modrinth\nManagedPackID=fixture\n");
    fs::write(cfg_path, cfg)?;

    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    launcher.preferences.detach_dialogs = false;
    launcher.managed_pack = super::ManagedPackEditor::open(&instance)?;
    launcher.managed_pack.as_mut().unwrap().seed_empty_versions();

    let mut page = EditPage::ManagedPack;
    let mut notes = NotesDraft::load(&launcher.store, &instance);
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(1008.0, 746.0));
    let mut sim_time = 1.0_f64;
    let mut render = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        sim_time += if events.is_empty() { 1.0 } else { 0.02 };
        ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                time: Some(sim_time),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(Frame::NONE)
                    .show(ctx, |ui| {
                        assert!(launcher.edit(ui, &instance, &mut page, &mut notes, 746.0));
                    });
                launcher.show_error_dialog(ctx);
            },
        )
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    let _ = render(&mut launcher, vec![]);
    let out = render(&mut launcher, vec![]);
    let url_btn = find_label_recursive(&out, "Update From URL")?;
    let _ = render(&mut launcher, vec![egui::Event::PointerMoved(url_btn), click(url_btn, true)]);
    let _ = render(&mut launcher, vec![click(url_btn, false)]);
    render(&mut launcher, vec![]);
    let url_out = render(&mut launcher, vec![]);
    find_label_recursive(&url_out, "Enter the download URL of the modpack file:")?;
    render(&mut launcher, vec![egui::Event::Text("file:///audit.mrpack".into())]);
    let filled_out = render(&mut launcher, vec![]);
    let cont_pos = find_label_recursive(&filled_out, "OK")?;
    let _ = render(&mut launcher, vec![egui::Event::PointerMoved(cont_pos), click(cont_pos, true)]);
    let _ = render(&mut launcher, vec![click(cont_pos, false)]);
    let _ = render(&mut launcher, vec![]);
    let err_out = render(&mut launcher, vec![]);

    find_label_recursive(&err_out, &message_viewport_title("Invalid URL"))?;
    find_label_recursive(&err_out, "Please enter a valid HTTP(S) URL.")?;
    let crit_fill = Color32::from_rgb(0xE8, 0x11, 0x23);
    assert!(
        find_shape_recursive(&err_out, &mut |shape| match shape {
            egui::Shape::Circle(c) if c.fill == crit_fill => Some(()),
            _ => None,
        })
        .is_some(),
        "Invalid URL must use Critical icon"
    );
    Ok(())
}

#[test]
fn kill_action_prompts_before_cancelling_launch() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let _instance = store.create("Running Pack", "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let cancel = Arc::new(AtomicBool::new(false));
    launcher.launcher_cancel = Some(cancel.clone());

    launcher.act(&ctx, Action::Kill);
    assert!(
        !cancel.load(Ordering::Relaxed),
        "Action::Kill must prompt before cancelling the launch"
    );

    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&out, &message_viewport_title("Kill Minecraft?"))?;
    find_label_recursive(
        &out,
        "This can cause the instance to get corrupted and should only be used if Minecraft is frozen for some reason",
    )?;
    let yes_pos = find_label_recursive(&out, "Yes")?;
    let no_pos = find_label_recursive(&out, "No")?;
    assert_eq!(yes_pos.x > no_pos.x, cfg!(target_os = "macos"));

    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(no_pos), click(no_pos, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![click(no_pos, false)]);
    assert!(launcher.dialog.is_none());
    assert!(!cancel.load(Ordering::Relaxed), "Clicking No must not cancel");

    launcher.act(&ctx, Action::Kill);
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);
    assert!(launcher.dialog.is_none());
    assert!(cancel.load(Ordering::Relaxed), "Default Yes on Enter must cancel");
    assert_eq!(launcher.flash, "Stopping Minecraft…");
    Ok(())
}

#[test]
fn help_menu_matches_shared_actions_and_omits_standalone_picker() -> Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
    let output = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| launcher.help_menu(ui, true));
    });
    let labels = collect_all_texts(&output);
    assert!(!labels.iter().any(|(label,_)| label.starts_with("Choose Launcher Version")));
    for name in ["Clear Metadata Cache","View logs","More News...","Prism Launcher Wiki"] {
        assert!(labels.iter().any(|(label,_)| label==name), "{name}");
    }
    Ok(())
}

#[test]
fn account_menu_orders_and_disables_skin_management_without_microsoft() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    for empty in [true, false] {
        if !empty {
            let local = auth::add_offline(root.path(), "AuditLocal")?;
            launcher.load_accounts();
            launcher.preferences.active_account = local.uuid;
        }
        let mut render = |events| ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| launcher.account_menu(ui));
        });
        let out = render(vec![]);
        assert_eq!(find_label_recursive(&out, "No accounts added!").is_ok(), empty);
        let pos = find_label_recursive(&out, "Manage Skins...")?;
        assert!(pos.y < find_label_recursive(&out, "Manage Accounts...")?.y);
        for pressed in [true, false] {
            let _ = render(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert!(launcher.dialog.is_none());
    }
    Ok(())
}

#[test]
fn offline_only_profiles_choose_local_account_from_editor_and_sidebar_then_allow_demo() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Local Demo", "", "1.21.1", "grass")?;
    for name in ["AuditRed", "AuditBlue", "AuditGreen"] {
        auth::add_offline(root.path(), name)?;
    }
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.select(instance.id.clone());
    launcher.preferences.detach_dialogs = false;
    launcher.preferences.warn_low_memory = false;
    launcher.preferences.custom_commands_enabled = true;
    launcher.preferences.pre_load_cmd = "missing-test-hook".into();
    let size = vec2(1024.0, 768.0);
    for editor in [false, true] {
        if editor {
            let notes = NotesDraft::load(&launcher.store, &instance);
            launcher.dialog = Some(Dialog::Edit(instance.clone(), EditPage::Notes, notes));
            run_dialog_frame(&ctx, &mut launcher, size, vec![]);
            click_dialog_text(&ctx, &mut launcher, size, "Launch");
        } else {
            launcher.act(&ctx, Action::Launch);
        }
        assert!(matches!(&launcher.dialog, Some(Dialog::ChooseLaunchAccount(d)) if d.selected.is_some()));
        assert!(!launcher.test_launch_started());
        launcher.request_close_dialog(&ctx);
        assert!(launcher.preferences.active_account.is_empty());
    }
    launcher.dialog = None;
    let key = launcher.accounts[0].account_key().to_owned();
    launcher.set_active_account(key.clone());
    for mode in [LaunchSessionMode::Normal, LaunchSessionMode::Offline(None)] {
        let mut reopened = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
        assert_eq!(reopened.preferences.active_account, key);
        assert!(matches!(reopened.resolve_launch_account(None, mode.clone())?,
            Some(ResolvedLaunchAccount::Stored { uuid, .. }) if uuid == key));
        reopened.launch_with_mode(&ctx, instance.clone(), None, None, mode);
        let started = reopened.test_launch_started();
        reopened.test_cancel_and_wait_launch();
        assert!(started);
        assert!(reopened.msa_login.is_none());
    }
    launcher.launch_demo(instance, None);
    run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    click_dialog_text(&ctx, &mut launcher, size, "Allow invalid usernames");
    click_dialog_text(&ctx, &mut launcher, size, "Player");
    if let Some(Dialog::Demo(_, draft)) = &mut launcher.dialog {
        draft.focus = true;
    }
    run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    run_dialog_frame(&ctx, &mut launcher, size, vec![egui::Event::Paste("a b".into())]);
    assert!(matches!(&launcher.dialog, Some(Dialog::Demo(_, d)) if d.allow_invalid && d.name == "a b"));
    click_dialog_text(&ctx, &mut launcher, size, "OK");
    let started = launcher.test_launch_started();
    launcher.test_cancel_and_wait_launch();
    assert!(started);
    assert_eq!(Preferences::read(root.path())?.last_offline_player_name, "a b");
    Ok(())
}

#[test]
fn launch_without_accounts_requires_a_choice_before_any_download() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("No Account Pack", "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.detach_dialogs = false;
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let size = vec2(860.0, 680.0);
    for target in [None, Some(LaunchTarget::World("WorldA".into())), Some(LaunchTarget::Server("localhost".into()))] {
        launcher.launch_with_target(&ctx, instance.clone(), target.clone(), None);
        assert!(matches!(&launcher.dialog, Some(Dialog::Message(q)) if q.spec.title == "No Accounts"));
        assert!(!launcher.test_launch_started());
        run_dialog_frame(&ctx, &mut launcher, size, vec![]);
        click_dialog_text(&ctx, &mut launcher, size, "No");
        assert!(matches!(&launcher.dialog, Some(Dialog::Message(q))
            if matches!(&q.continuation, MessageContinuation::OfferDemoLaunch(_, actual) if actual == &target)));
        click_dialog_text(&ctx, &mut launcher, size, "Cancel");
        assert!(launcher.dialog.is_none());
    }
    launcher.launch_offline(&ctx, instance.clone());
    run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    click_dialog_text(&ctx, &mut launcher, size, "Yes");
    assert!(matches!(launcher.dialog, Some(Dialog::Settings(SettingPage::Accounts))));
    launcher.request_close_dialog(&ctx);
    run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    click_dialog_text(&ctx, &mut launcher, size, "Play Demo");
    assert!(matches!(&launcher.dialog, Some(Dialog::Demo(_, draft)) if draft.name == "Player"));
    launcher.request_close_dialog(&ctx);
    launcher.launch_demo(instance, None);
    run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    click_dialog_text(&ctx, &mut launcher, size, "No");
    assert!(matches!(&launcher.dialog, Some(Dialog::Demo(_, draft)) if draft.name == "Player"));
    run_dialog_frame(&ctx, &mut launcher, size, vec![egui::Event::Paste("a b".into())]);
    assert!(matches!(&launcher.dialog, Some(Dialog::Demo(_, draft)) if draft.name == "Player"));
    run_dialog_frame(&ctx, &mut launcher, size, vec![egui::Event::Paste("ValidName".into())]);
    assert!(matches!(&launcher.dialog, Some(Dialog::Demo(_, draft)) if draft.name == "ValidName"));
    click_dialog_text(&ctx, &mut launcher, size, "Allow invalid usernames");
    assert!(matches!(&launcher.dialog, Some(Dialog::Demo(_, draft)) if draft.allow_invalid));
    if let Some(Dialog::Demo(_, draft)) = &mut launcher.dialog { draft.focus = true; }
    run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    run_dialog_frame(&ctx, &mut launcher, size, vec![egui::Event::Paste("A B".into())]);
    assert!(matches!(&launcher.dialog, Some(Dialog::Demo(_, draft)) if draft.name=="A B"));
    click_dialog_text(&ctx, &mut launcher, size, "Cancel");
    assert!(!launcher.test_launch_started());
    launcher.preferences.warn_low_memory = false;
    launcher.choose_demo_name(launcher.instances[0].clone(), None);
    run_dialog_frame(&ctx,&mut launcher,size,vec![]);
    click_dialog_text(&ctx, &mut launcher, size, "OK");
    let started = launcher.test_launch_started();
    launcher.test_cancel_and_wait_launch();
    assert!(started);
    assert!(!root.path().join("accounts.json").exists());
    Ok(())
}

#[test]
fn rename_instance_folder_ask_what_to_do_updates_preference_when_remember_checked() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Old Name", "GroupA", "1.21.1", "default")?;
    store.set_group_icon("GroupA", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    launcher.select(instance.id.clone());
    launcher.preferences.applied_instance_commands.insert(
        instance.id.clone(),
        LaunchCommands {
            pre_launch: "echo ok".into(),
            ..Default::default()
        },
    );
    assert_eq!(launcher.preferences.instance_renaming, "Ask what to do");

    assert!(launcher.apply_text(Action::Rename, &instance, "New Name"));
    assert!(matches!(&launcher.dialog, Some(Dialog::Message(q)) if q.spec.default_button == Some("yes")));
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&out, &message_viewport_title("Rename instance folder"))?;
    find_label_recursive(
        &out,
        "Would you also like to rename the instance folder?\n\nOld name: Old Name\nNew name: New Name",
    )?;
    let remember_pos = find_label_recursive(&out, "Remember my choice")?;
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    group_dialog_frame(
        &ctx,
        &mut launcher,
        vec![egui::Event::PointerMoved(remember_pos), click(remember_pos, true)],
    );
    group_dialog_frame(&ctx, &mut launcher, vec![click(remember_pos, false)]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);

    assert!(launcher.dialog.is_none());
    assert!(launcher.store.instances_dir().join("New Name").is_dir());
    assert!(!launcher.store.instances_dir().join("Old Name").exists());
    assert_eq!(launcher.preferences.instance_renaming, "Always rename the folder");
    assert_eq!(launcher.selected.as_deref(), Some("New Name"));
    assert_eq!(
        launcher.instances.iter().find(|i| i.id == "New Name").map(|i| i.group.as_str()),
        Some("GroupA")
    );
    assert_eq!(launcher.group_icons.get("GroupA").map(String::as_str), Some("grass"));
    assert!(launcher.preferences.applied_instance_commands.contains_key("New Name"));
    assert!(!launcher.preferences.applied_instance_commands.contains_key("Old Name"));
    Ok(())
}

#[test]
fn broken_instance_edit_shows_instance_not_editable_critical_dialog() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Broken Pack", "", "1.21.1", "default")?;
    // An instance missing mmc-pack.json loads in the grid ("too old" / incomplete)
    // and must be rejected as non-editable when Action::Edit is triggered.
    fs::remove_file(instance.path.join("mmc-pack.json"))?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    launcher.select(instance.id.clone());

    launcher.act(&ctx, Action::Edit);
    assert!(!matches!(launcher.dialog, Some(Dialog::Edit(..))));

    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&out, &message_viewport_title("Instance not editable"))?;
    find_label_recursive(
        &out,
        "This instance is not editable. It may be broken, invalid, or too old. Check logs for details.",
    )?;
    let crit_fill = Color32::from_rgb(0xE8, 0x11, 0x23);
    assert!(
        find_shape_recursive(&out, &mut |shape| match shape {
            egui::Shape::Circle(c) if c.fill == crit_fill => Some(()),
            _ => None,
        })
        .is_some(),
        "Instance not editable must display Critical icon"
    );
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);
    assert!(launcher.dialog.is_none());

    // Corrupting mmc-pack.json after startup also blocks editing cleanly.
    fs::write(instance.path.join("mmc-pack.json"), "{broken json")?;
    launcher.act(&ctx, Action::Edit);
    assert!(matches!(launcher.dialog, Some(Dialog::Message(_))));
    Ok(())
}

#[test]
#[cfg(not(target_os = "macos"))]
fn alt_release_toggles_a_temporary_menu_without_changing_the_launcher_toolbar() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.show_menu_bar = false;
    launcher.news_checked = true;
    let mut render = |modifiers| ctx.run(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(900.0, 620.0))),
        modifiers,
        ..Default::default()
    }, |ctx| launcher.update_shell(ctx));
    assert!(find_label_recursive(&render(egui::Modifiers::NONE), "File").is_err());
    assert!(find_label_recursive(&render(egui::Modifiers::ALT), "File").is_err());
    let out = render(egui::Modifiers::NONE);
    find_label_recursive(&out, "File")?;
    find_label_recursive(&out, "Add Instance")?;
    assert!(find_label_recursive(&render(egui::Modifiers::ALT | egui::Modifiers::CTRL), "File").is_ok());
    assert!(find_label_recursive(&render(egui::Modifiers::NONE), "File").is_ok());
    let _ = render(egui::Modifiers::ALT);
    assert!(find_label_recursive(&render(egui::Modifiers::NONE), "File").is_err());
    assert!(!launcher.preferences.show_menu_bar);
    Ok(())
}

#[test]
fn installed_custom_themes_survive_startup_and_missing_packs_offer_appearance_setup() -> Result<()> {
    let root = tempfile::tempdir()?;
    auth::add_offline(root.path(), "ThemeTester")?;
    let widget_dir = root.path().join("themes/custom_one");
    let icon_dir = root.path().join("iconthemes/my_pack");
    fs::create_dir_all(&widget_dir)?;
    fs::write(widget_dir.join("theme.json"), br#"{"name":"Custom One","widgets":"Fusion"}"#)?;
    fs::create_dir_all(icon_dir.join("scalable"))?;
    fs::write(icon_dir.join("index.theme"), "[Icon Theme]\nName=My Pack\nInherits=pe_colored\nDirectories=scalable\n")?;
    fs::write(icon_dir.join("scalable/launch.svg"), br#"<svg viewBox="0 0 16 16"><rect width="16" height="16"/></svg>"#)?;
    let prefs = Preferences {
        setup_completed: true,
        skip_java_wizard: true,
        language: "en_US".into(),
        theme_name: "custom_one".into(),
        icon_theme: "my_pack".into(),
        ..Preferences::default()
    };
    prefs.write(root.path())?;
    let ctx = Context::default();
    let store = Store::new(root.path().to_owned())?;
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.init_setup_wizard_for_startup(&ctx);
    assert!(launcher.setup_wizard.is_none(), "Valid custom themes must not reopen setup");
    assert_eq!(launcher.active_theme.id, "custom_one");
    assert_eq!(launcher.preferences.icon_theme, "my_pack");

    fs::rename(widget_dir.join("theme.json"), widget_dir.join("disabled.json"))?;
    fs::rename(icon_dir.join("index.theme"), icon_dir.join("disabled.theme"))?;
    let store = Store::new(root.path().to_owned())?;
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.init_setup_wizard_for_startup(&ctx);
    assert!(launcher.setup_wizard.is_some());
    let _ = ctx.run(egui::RawInput { system_theme: Some(egui::Theme::Dark), ..Default::default() }, |ctx| {
        let _ = launcher.show_setup_wizard(ctx);
    });
    assert_eq!(
        launcher.preferences.theme_name,
        if cfg!(target_os = "linux") { "System" } else { "Dark" }
    );
    assert!(matches!(launcher.preferences.icon_theme.as_str(), "Material (White)" | "Breeze (White)"));
    launcher.finish_setup_wizard(&ctx, true);
    let saved = Preferences::read(root.path())?;
    assert_eq!(saved.theme_name, launcher.preferences.theme_name);
    assert_eq!(saved.icon_theme, launcher.preferences.icon_theme);
    Ok(())
}

#[test]
fn help_view_log_opens_launcher_history_and_reloads() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let log_dir = root.path().join("logs");
    fs::create_dir_all(&log_dir)?;
    let current = log_dir.join("PrismLauncher-0.log");
    let previous = log_dir.join("PrismLauncher-1.log");
    fs::write(&current, "Current session fixture\n")?;
    fs::write(&previous, "Previous session fixture\n")?;

    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.detach_dialogs = false;
    let size = vec2(890.0, 650.0);
    let mut help_frame = |events| ctx.run(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
        events,
        ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| launcher.help_menu(ui, false));
    });
    help_frame(vec![]);
    let position = find_label_recursive(&help_frame(vec![]), "View logs")?;
    for pressed in [true, false] {
        help_frame(vec![egui::Event::PointerMoved(position), egui::Event::PointerButton {
            pos: position, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        }]);
    }
    assert!(matches!(launcher.dialog, Some(Dialog::LauncherLogs(_))));
    run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    let output = run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    find_label_recursive(&output, "Current session fixture")?;

    for label in ["Current logs","Clear","Keep updating","Copy","Upload","Find","Bottom","Delete Selected","Delete All"] {
        find_label_recursive(&output,label)?;
    }
    let output = click_dialog_text(&ctx, &mut launcher, size, "Clear");
    find_label_recursive(&output, "No log entries to display.")?;
    assert_eq!(fs::read_to_string(&current)?, "Current session fixture\n");
    fs::write(&current, "Current session fixture\nUpdated session fixture\n")?;
    thread::sleep(Duration::from_millis(350));
    let output = run_dialog_frame(&ctx,&mut launcher,size,vec![]);
    find_label_recursive(&output, "Updated session fixture")?;
    assert!(find_label_recursive(&output,"Current session fixture").is_err());
    click_dialog_text(&ctx,&mut launcher,size,"Upload");
    run_dialog_frame(&ctx,&mut launcher,size,vec![]);
    click_dialog_text(&ctx,&mut launcher,size,"No");
    assert!(!launcher.log_upload_in_flight);
    assert!(current.is_file() && previous.is_file());
    Ok(())
}

#[test]
fn help_clear_metadata_cache_empties_managed_caches_and_retains_other_data() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let purged = [
        "meta/minecraft/index.json",
        "assets/indexes/legacy.json",
        "libraries/org/example/library.jar",
        "cache/metadata.json",
        "mods/minecraftforge/libs/library.jar",
        "translations/index.json",
        "loader-profiles/net.fabricmc.fabric-loader/1.21.1/0.16.5.json",
        "versions/version_manifest_v2.json",
        "versions/.http-validators/version_manifest_v2.json",
    ];
    let retained = [
        "assets/objects/00/object",
        "mods/my-mod.jar",
        "java/managed-runtime",
        "instances/my-instance/instance.cfg",
        "versions/1.21.1/1.21.1.jar",
    ];
    for file in purged.iter().chain(&retained) {
        let path = store.root.join(file);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, b"fixture")?;
    }
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.world_join_support.insert("1.21".into(), Request::Ready(true));
    let mut render = |events: Vec<egui::Event>| ctx.run(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))),
        events,
        ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| launcher.help_menu(ui, false));
    });
    let _ = render(Vec::new());
    let out = render(Vec::new());
    let pos = find_label_recursive(&out, "Clear Metadata Cache")?;
    for pressed in [true, false] {
        let _ = render(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
            },
        ]);
    }
    for file in purged {
        assert!(!root.path().join(file).exists(), "{file} should be evicted");
    }
    for folder in ["meta", "assets/indexes", "libraries", "cache", "mods/minecraftforge/libs", "translations", "loader-profiles", "versions"] {
        assert!(root.path().join(folder).is_dir(), "{folder} should be retained");
    }
    for file in retained {
        assert!(root.path().join(file).is_file(), "{file} should be retained");
    }
    assert!(launcher.world_join_support.is_empty());
    Ok(())
}

#[test]
fn native_open_reveals_the_root_and_queues_valid_requests_in_order() -> Result<()> {
    use crate::system::desktop_open::DesktopOpen;

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let archive = root.path().join("日本語 pack.mrpack");
    fs::write(&archive, b"fixture")?;
    let file_url = reqwest::Url::from_file_path(&archive)
        .map_err(|_| anyhow::anyhow!("Invalid test archive path"))?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let exit_status = Arc::new(std::sync::atomic::AtomicI32::new(1));
    launcher.standalone_exit = Some(Arc::clone(&exit_status));
    launcher.game_window_state = GameWindowState::ClosedByUser;

    let out = ctx.run(egui::RawInput::default(), |ctx| {
        launcher.handle_desktop_open(ctx, DesktopOpen::Reopen);
    });
    let commands = &out.viewport_output[&egui::ViewportId::ROOT].commands;
    assert!(commands.contains(&egui::ViewportCommand::Minimized(false)));
    assert!(commands.contains(&egui::ViewportCommand::Visible(true)));
    assert!(commands.contains(&egui::ViewportCommand::Focus));
    assert_eq!(exit_status.load(Ordering::Relaxed), 0);
    assert!(launcher.standalone_exit.is_none());
    assert!(launcher.queued_imports.is_empty());

    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        launcher.handle_desktop_open(
            ctx,
            DesktopOpen::Import(vec![
                file_url.as_str().into(),
                "unknown-protocol://nothing".into(),
                "modrinth://modpack/fabulously-optimized".into(),
            ]),
        );
    });
    assert!(matches!(launcher.queued_imports.pop_front(), Some(ArchiveInput::Local(path)) if path == archive));
    assert!(matches!(launcher.queued_imports.pop_front(), Some(ArchiveInput::Modrinth(slug)) if slug == "fabulously-optimized"));
    assert!(launcher.queued_imports.is_empty());
    assert!(launcher.error.is_some());
    Ok(())
}

#[test]
fn startup_editor_resolves_instance_id_uuid_and_unique_display_name() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let original = store.create("Original Folder", "", "1.21.1", "grass")?;
    store.rename(&original, "Renamed Display Name")?;
    let id = original.id.clone();
    let config = fs::read_to_string(original.path.join("instance.cfg"))?;
    let uuid = config.lines().find_map(|line| line.strip_prefix("uuid="))
        .context("Missing instance UUID")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    for key in [id.as_str(), uuid, "Renamed Display Name"] {
        launcher.show_instance_on_startup(&ctx, key.into());
        assert!(matches!(&launcher.dialog, Some(Dialog::Edit(instance, ..)) if instance.id == id), "{key}");
        launcher.dialog = None;
        launcher.error = None;
    }
    let other = launcher.store.create("Another Folder", "", "1.21.1", "grass")?;
    launcher.store.rename(&other, "Renamed Display Name")?;
    launcher.instances = launcher.store.list()?;
    launcher.show_instance_on_startup(&ctx, "Renamed Display Name".into());
    assert!(launcher.dialog.is_none(), "An ambiguous name must not pick an instance");
    assert!(launcher.error.is_some());
    Ok(())
}

#[test]
fn clear_metadata_cache_while_running_shows_warning() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let meta_dir = store.root.join("meta");
    fs::create_dir_all(&meta_dir)?;
    let marker = meta_dir.join("marker.txt");
    fs::write(&marker, "keep")?;

    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    launcher.preferences.show_menu_bar = false;
    launcher.launcher_cancel = Some(Arc::new(AtomicBool::new(false)));

    let mut frame = eframe::Frame::_new_kittest();
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
    let mut render = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| launcher.update(ctx, &mut frame),
        )
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    let _ = render(&mut launcher, vec![]);
    let out = render(&mut launcher, vec![]);
    let help_pos = find_label_recursive(&out, "Help")?;
    let _ = render(&mut launcher, vec![egui::Event::PointerMoved(help_pos), click(help_pos, true)]);
    let _ = render(&mut launcher, vec![click(help_pos, false)]);
    let menu_out = render(&mut launcher, vec![]);
    let clear_pos = find_label_recursive(&menu_out, "Clear Metadata Cache")?;
    let _ = render(&mut launcher, vec![egui::Event::PointerMoved(clear_pos), click(clear_pos, true)]);
    let _ = render(&mut launcher, vec![click(clear_pos, false)]);
    let _ = render(&mut launcher, vec![]);
    let warn_out = render(&mut launcher, vec![]);

    assert!(marker.is_file(), "Metadata cache must not be deleted while running");
    assert!(launcher.error.is_none(), "Running warning must use Dialog::Message, not error field");
    find_label_recursive(&warn_out, &message_viewport_title("Error"))?;
    find_label_recursive(
        &warn_out,
        "Wait for Minecraft to finish before clearing the metadata cache.",
    )?;
    let warning_fill = Color32::from_rgb(0xFF, 0xC8, 0x00);
    assert!(
        find_shape_recursive(&warn_out, &mut |shape| match shape {
            egui::Shape::Path(path) if path.fill == warning_fill => Some(()),
            _ => None,
        })
        .is_some(),
        "Clear Metadata Cache running guard must display Warning icon"
    );
    Ok(())
}

#[test]
fn new_instance_unavailable_directory_shows_directory_unavailable_warning() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let missing_dir = root.path().join("removed-inst-dir");
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);

    let mut form = NewForm {
        version: "1.21.1".into(),
        name: "Custom Dir Test".into(),
        name_customized: true,
        selected_inst_dir: missing_dir.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 650.0));
    let render = |launcher: &mut Launcher, form: &mut NewForm, events: Vec<egui::Event>| {
        let mut keep_open = true;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    keep_open = launcher.new_instance(ui, form, 555.0);
                });
            },
        );
        (output, keep_open)
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    let _ = render(&mut launcher, &mut form, vec![]);
    let (out, keep_open) = render(&mut launcher, &mut form, vec![]);
    assert!(keep_open);
    let ok_pos = find_label_recursive(&out, "OK")?;
    let _ = render(
        &mut launcher,
        &mut form,
        vec![egui::Event::PointerMoved(ok_pos), click(ok_pos, true)],
    );
    let (_, keep_open) = render(&mut launcher, &mut form, vec![click(ok_pos, false)]);
    assert!(keep_open, "NewInstance dialog must remain open on unavailable directory");
    let _ = render(&mut launcher, &mut form, vec![]);
    let (warn_out, _) = render(&mut launcher, &mut form, vec![]);

    find_label_recursive(&warn_out, &message_viewport_title("Directory unavailable"))?;
    let expected = format!(
        "The instance directory \"{}\" is no longer accessible. Please choose another location.",
        missing_dir.display()
    );
    find_label_recursive(&warn_out, &expected)?;
    Ok(())
}

#[test]
fn profiler_prompt_releases_launch_and_can_disable_the_saved_profiler() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Profiled", "", "1.21.1", "default")?;
    store.set_instance_profiler(&instance, "generic")?;
    let ctx = Context::default();
    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.launcher_cancel = Some(Arc::new(AtomicBool::new(false)));
    launcher.active_launch = Some(ActiveLaunchSession {
        instance_id: instance.id.clone(), worker_instance_id: instance.id.clone(),
        instance_uuid: instance.persisted_uuid(), account_key: None, started_at: None,
        close_after_launch: false, quit_after_game_stop: false, show_console_on_launch: false,
        show_console_on_error: false, auto_close_console: false, record_game_time: false,
    });
    launcher.begin_active_progress(&ctx, "Please wait", "Starting Java");
    launcher.active_launch_progress_instance = Some(instance.id.clone());
    let prompt = crate::minecraft::profiler::ProfilerPrompt::new("Started process: 417".into(), 417);
    launcher.tx.send(Event::GameProcess(instance.id.clone(), GameProcessState::ProfilerReady(prompt.clone())))?;
    launcher.events(&ctx);
    assert!(!prompt.launch_selected());
    assert!(launcher.active_progress.is_none());
    assert!(launcher.active_launch.as_ref().is_some_and(|launch| launch.started_at.is_none()));
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let frame = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let checkbox = group_dialog_label(&frame, "Disable profiler on next launch")?;
    let press = |pos, pressed| egui::Event::PointerButton {
        pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
    };
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(checkbox), press(checkbox, true)]);
    let frame = group_dialog_frame(&ctx, &mut launcher, vec![press(checkbox, false)]);
    let launch = group_dialog_label(&frame, "Launch")?;
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(launch), press(launch, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![press(launch, false)]);
    assert!(prompt.launch_selected());
    assert!(instance.profiler()?.is_empty());
    Ok(())
}

#[test]
fn restore_failure_shows_failed_to_undo_trashing_instance_warning() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Trashed Pack", "", "1.21.1", "default")?;
    store.delete_with_local_undo(&instance)?;
    let trash_root = store.instances_dir().join(".prism-rust-trash");
    for entry in fs::read_dir(&trash_root)? {
        let cfg = entry?.path().join("instance").join("instance.cfg");
        if cfg.exists() {
            fs::remove_file(cfg)?;
        }
    }

    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);

    launcher.act(&ctx, Action::Restore);
    wait_for_instance_trash_task(&ctx, &mut launcher);
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&out, &message_viewport_title("Failed to undo trashing instance"))?;
    find_label_recursive(
        &out,
        "Some instances and shortcuts could not be restored.\nPlease check your trashbin to manually restore them.",
    )?;
    Ok(())
}

#[test]
fn macos_pressure_levels_use_the_correct_launch_warnings() {
    assert_eq!(macos_memory_pressure("1\n"), None);
    assert_eq!(macos_memory_pressure("unknown"), None);
    let warning = macos_memory_pressure("2\n").unwrap();
    let critical = macos_memory_pressure("4\n").unwrap();
    assert_eq!(warning, MemoryPressureKind::MacWarning);
    assert_eq!(critical, MemoryPressureKind::MacCritical);
    assert!(warning.prompt().2.contains("increased memory pressure"));
    assert!(critical.prompt().2.contains("critical memory pressure"));
    assert_eq!(warning.diagnostic(), critical.diagnostic());
}

#[test]
fn low_free_memory_launch_warning_pauses_and_resumes_the_worker() -> Result<()> {
    assert!(matches!(
        check_memory_pressure(4096, Some(2000), Some(16384)),
        Some(MemoryPressureKind::LowFreeMemory {
            allocated_mib: 4096,
            free_mib: 2000,
            total_mib: 16384,
        })
    ));

    assert!(check_memory_pressure(4096, Some(0), Some(16384)).is_none());
    assert!(check_memory_pressure(4096, None, Some(16384)).is_none());
    assert!(check_memory_pressure(2000, Some(2000), Some(16384)).is_none());

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Memory Test", "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let request_warning = |launcher: &mut Launcher| {
        let progress = seed_preparing_launch(launcher, &ctx, &instance);
        let (reply, answer) = mpsc::channel();
        launcher.receive_launch_memory_warning(
            instance.id.clone(),
            MemoryPressureKind::LowFreeMemory {
                allocated_mib: 1_048_576, free_mib: 2000, total_mib: 16384,
            },
            reply,
        );
        assert!(launcher.active_progress.is_none());
        (progress, answer)
    };
    let (progress, answer) = request_warning(&mut launcher);

    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&out, &message_viewport_title("Low free memory"))?;
    let warning_fill = Color32::from_rgb(0xFF, 0xC8, 0x00);
    assert!(
        find_shape_recursive(&out, &mut |shape| match shape {
            egui::Shape::Path(path) if path.fill == warning_fill => Some(()),
            _ => None,
        })
        .is_some(),
        "Low free memory must display Warning icon"
    );
    assert!(
        find_shape_recursive(&out, &mut |shape| match shape {
            egui::Shape::Text(text)
                if text.galley.job.text.contains("Maximum allocated: 1048576 MiB")
                    && text
                        .galley
                        .job
                        .text
                        .contains("Launch anyway? This may cause slowdowns in the game and your system.") =>
            {
                Some(())
            }
            _ => None,
        })
        .is_some(),
        "Missing Low free memory body text"
    );

    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);
    assert!(launcher.dialog.is_none());
    assert!(!answer.try_recv()?);
    assert!(progress.is_cancelled());
    launcher.tx.send(Event::Exited(instance.id.clone(), Err(anyhow::anyhow!("Launch was canceled"))))?;
    launcher.events(&ctx);
    assert!(launcher.launcher_cancel.is_none());

    let (progress, answer) = request_warning(&mut launcher);
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let yes_pos = find_label_recursive(&out, "Yes")?;
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(yes_pos), click(yes_pos, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![click(yes_pos, false)]);
    assert!(launcher.dialog.is_none());
    assert!(answer.try_recv()?);
    assert!(Arc::ptr_eq(&progress, &launcher.active_progress.as_ref().unwrap().progress));
    assert!(!progress.is_cancelled());
    Ok(())
}

fn seed_preparing_launch(launcher: &mut Launcher, ctx: &Context, instance: &Instance) -> Arc<TaskProgress> {
    let progress = launcher.begin_active_progress(ctx, "Please wait...", "Preparing Minecraft...");
    launcher.launcher_cancel = Some(progress.cancelled_arc());
    launcher.active_launch_progress_instance = Some(instance.id.clone());
    launcher.active_launch = Some(ActiveLaunchSession {
        instance_id: instance.id.clone(),
        worker_instance_id: instance.id.clone(),
        instance_uuid: instance.persisted_uuid(),
        account_key: None,
        started_at: None,
        close_after_launch: false,
        quit_after_game_stop: false,
        show_console_on_launch: false,
        show_console_on_error: false,
        auto_close_console: false,
        record_game_time: false,
    });
    progress
}

#[test]
fn missing_java_uses_the_launch_console_or_falls_back_to_a_dialog() -> Result<()> {
    for show_console in [true, false] {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().into())?;
        let instance = store.create("Missing Java", "", "1.21.1", "grass")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.preferences.detach_dialogs = false;
        let _progress = seed_preparing_launch(&mut launcher, &ctx, &instance);
        launcher.active_launch.as_mut().unwrap().show_console_on_error = show_console;
        let settings = LaunchSettings {
            java: root.path().join("missing/java.exe").to_string_lossy().into_owned(),
            instance_java_override: true,
            ..Default::default()
        };
        let missing = minecraft::MissingJava::new(&settings);
        assert!(missing.to_string().contains("Please fix the Java path override"));
        assert!(missing.to_string().ends_with("Java path is not valid."));
        launcher.handle_event(&ctx, Event::Exited(instance.id.clone(), Err(missing.into())));
        assert_eq!(launcher.error.is_none(), show_console);
        assert_eq!(matches!(launcher.dialog, Some(Dialog::Edit(_, EditPage::Log, _))), show_console);
        assert!(launcher.active_launch.is_none() && launcher.active_progress.is_none());
    }
    Ok(())
}

#[test]
fn independently_supervised_launches_keep_account_leases_and_targeted_cancellation() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let first = store.create("First running", "", "1.21.1", "default")?;
    let second = store.create("Second running", "", "1.21.1", "grass")?;
    let account = auth::add_offline(root.path(), "SharedPlayer")?;
    let key = account.account_key().to_owned();
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let claim = |launcher: &mut Launcher, instance: &Instance| -> Result<()> {
        let (reply, result) = mpsc::channel();
        launcher.handle_event(&ctx, Event::ClaimLaunchAccount {
            worker_id: instance.id.clone(), key: key.clone(), reply,
        });
        assert!(result.recv_timeout(Duration::from_secs(1))?);
        Ok(())
    };
    let first_progress = seed_preparing_launch(&mut launcher, &ctx, &first);
    claim(&mut launcher, &first)?;
    launcher.active_launch.as_mut().unwrap().record_game_time = true;
    launcher.handle_event(&ctx, Event::GameProcess(first.id.clone(), GameProcessState::Started));
    launcher.active_launch.as_mut().unwrap().started_at = Some(Instant::now() - Duration::from_secs(5));
    assert!(launcher.is_instance_running(&first));
    assert!(!launcher.launch_preparation_active());
    launcher.preserve_running_launch();
    let second_progress = seed_preparing_launch(&mut launcher, &ctx, &second);
    claim(&mut launcher, &second)?;
    launcher.active_launch.as_mut().unwrap().record_game_time = true;
    launcher.active_launch.as_mut().unwrap().quit_after_game_stop = true;
    launcher.handle_event(&ctx, Event::GameProcess(second.id.clone(), GameProcessState::Started));
    launcher.active_launch.as_mut().unwrap().started_at = Some(Instant::now() - Duration::from_secs(3));
    assert!(launcher.is_instance_running(&first) && launcher.is_instance_running(&second));
    assert!(launcher.account_in_use(&account));
    assert!(launcher.any_launch_active());
    launcher.confirm_kill_minecraft(Some(&second.id));
    assert!(second_progress.is_cancelled());
    assert!(!first_progress.is_cancelled());
    launcher.handle_event(&ctx, Event::Exited(second.id.clone(), Ok(())));
    assert!(launcher.is_instance_running(&first));
    assert!(!launcher.is_instance_running(&second));
    assert!(launcher.account_in_use(&account));
    assert!(launcher.any_launch_active());
    assert!(launcher.instance_badges.contains_key(&first.id));
    assert!(launcher.store.refresh_for_launch(&second)?.total_time_played >= 3);
    launcher.request_instance_restart(first.clone());
    assert!(first_progress.is_cancelled());
    assert!(launcher.restart_requested(&first.id));
    // A different modal can delay publishing a new launch, but the restart remains queued.
    launcher.dialog = Some(Dialog::Settings(SettingPage::General));
    launcher.handle_event(&ctx, Event::Exited(first.id.clone(), Ok(())));
    assert!(!launcher.account_in_use(&account));
    assert!(!launcher.any_launch_active());
    assert!(launcher.restart_requested(&first.id));
    assert!(launcher.store.refresh_for_launch(&first)?.total_time_played >= 5);
    launcher.handle_event(&ctx, Event::GameProcess(second.id.clone(), GameProcessState::Started));
    assert!(!launcher.instance_badges.contains_key(&second.id));
    Ok(())
}

#[test]
fn two_native_game_workers_can_run_exit_and_cancel_independently() -> Result<()> {
    use sha1::{Digest, Sha1};
    use std::process::Command;

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let version = "1.21.1";
    let first = store.create("Native worker A", "", version, "default")?;
    let second = store.create("Native worker B", "", version, "default")?;
    let version_dir = root.path().join("versions").join(version);
    let indexes = root.path().join("assets/indexes");
    fs::create_dir_all(&version_dir)?;
    fs::create_dir_all(&indexes)?;
    let index = br#"{"objects":{}}"#;
    let client = b"Native game process fixture";
    fs::write(indexes.join("fixture.json"), index)?;
    fs::write(version_dir.join(format!("{version}.jar")), client)?;
    let metadata = serde_json::to_vec(&serde_json::json!({
        "id": version, "type": "release", "mainClass": "fixture.Minecraft",
        "javaVersion": {"majorVersion": 21},
        "assetIndex": {
            "id": "fixture", "url": "https://piston-meta.mojang.com/fixture-index",
            "sha1": format!("{:x}", Sha1::digest(index)), "size": index.len()
        },
        "downloads": {"client": {
            "url": "https://piston-data.mojang.com/fixture-client.jar",
            "sha1": format!("{:x}", Sha1::digest(client)), "size": client.len()
        }},
        "libraries": [],
        "minecraftArguments": "--username ${auth_player_name}"
    }))?;
    fs::write(version_dir.join(format!("{version}.json")), &metadata)?;
    fs::write(root.path().join("versions/version_manifest_v2.json"), serde_json::to_vec(&serde_json::json!({
        "versions": [{"id": version, "type": "release", "url": "https://piston-meta.mojang.com/fixture-version",
            "sha1": format!("{:x}", Sha1::digest(&metadata))}]
    }))?)?;
    let source = root.path().join("game-stub.rs");
    fs::write(&source, r#"
use std::{env, fs, thread, time::{Duration, Instant}};
fn main() {
    if env::args().nth(1).as_deref() == Some("-XshowSettings:properties") {
        eprintln!("java.version = 21.0.1\njava.vendor = Prism fixture\nos.arch = x86_64");
        return;
    }
    fs::write("started", std::process::id().to_string()).unwrap();
    println!("Started fixture {}", env::current_dir().unwrap().display());
    let end = Instant::now() + Duration::from_secs(60);
    while !std::path::Path::new("finish").exists() && Instant::now() < end {
        thread::sleep(Duration::from_millis(25));
    }
    println!("Exited fixture");
}
"#)?;
    let java = root.path().join(format!("game-stub{}", std::env::consts::EXE_SUFFIX));
    let compiler = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    anyhow::ensure!(Command::new(compiler).arg(&source).arg("-o").arg(&java).status()?.success());
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let pending = |instance: Instance| PendingLaunch {
        instance,
        resolved: ResolvedLaunchAccount::Temporary { session: Box::new(auth::offline_session("Fixture")), demo: false },
        settings: LaunchSettings {
            java: java.to_string_lossy().into_owned(),
            ignore_java_compatibility: true,
            cache_only: true,
            min_mb: 512, max_mb: 1024,
            ..Default::default()
        },
        close_after_launch: false,
        quit_after_game_stop: false,
        show_console_on_launch: false,
        show_console_on_error: false,
        auto_close_console: false,
        record_game_time: true,
        warn_low_memory: false,
    };
    let wait_for = |launcher: &mut Launcher, done: &dyn Fn(&Launcher) -> bool| -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            launcher.events(&ctx);
            if let Some(error) = &launcher.error {
                anyhow::bail!("Fixture launch failed: {error}");
            }
            if done(launcher) { return Ok(()); }
            anyhow::ensure!(Instant::now() < deadline, "Timed out supervising fixture processes: {}", launcher.flash);
            thread::sleep(Duration::from_millis(20));
        }
    };
    let result = (|| -> Result<()> {
        launcher.spawn_prepared_launch(&ctx, pending(first.clone()));
        wait_for(&mut launcher, &|launcher| launcher.launch_session(&first.id).is_some_and(|entry| entry.started_at.is_some())
            && first.game_dir().join("started").is_file())?;
        launcher.spawn_prepared_launch(&ctx, pending(second.clone()));
        wait_for(&mut launcher, &|launcher| launcher.launch_session(&second.id).is_some_and(|entry| entry.started_at.is_some())
            && second.game_dir().join("started").is_file())?;
        assert!(launcher.is_instance_running(&first) && launcher.is_instance_running(&second));
        assert_ne!(fs::read_to_string(first.game_dir().join("started"))?, fs::read_to_string(second.game_dir().join("started"))?);
        let original_pid = fs::read_to_string(first.game_dir().join("started"))?;
        launcher.request_instance_restart(first.clone());
        wait_for(&mut launcher, &|launcher| {
            launcher.launch_session(&first.id).is_some_and(|entry| entry.started_at.is_some())
                && fs::read_to_string(first.game_dir().join("started")).is_ok_and(|pid| pid != original_pid)
        })?;
        assert!(launcher.is_instance_running(&second));
        launcher.confirm_kill_minecraft(Some(&first.id));
        wait_for(&mut launcher, &|launcher| !launcher.is_instance_running(&first))?;
        assert!(launcher.is_instance_running(&second));
        assert!(launcher.any_launch_active());
        fs::write(second.game_dir().join("finish"), b"finish")?;
        wait_for(&mut launcher, &|launcher| !launcher.any_launch_active())?;
        assert!(launcher.instance_consoles[&second.id].lines.iter().any(|line| line.contains("Exited fixture")));
        assert!(launcher.log.iter().any(|line| line.contains("Started fixture")));
        Ok(())
    })();
    // Release both disposable children even if an assertion or preparation fails.
    let _ = fs::write(first.game_dir().join("finish"), b"finish");
    let _ = fs::write(second.game_dir().join("finish"), b"finish");
    for id in [&first.id, &second.id] {
        if let Some(cancelled) = launcher.launch_cancel_for(id) { cancelled.store(true, Ordering::Relaxed); }
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    while launcher.any_launch_active() && Instant::now() < deadline {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(20));
    }
    result
}

#[test]
fn copy_and_shortcut_icon_children_only_commit_accepted_previews() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Picker", "", "1.21.1", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.detach_dialogs = false;
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    for parent in ["Copy", "Shortcut", "New"] {
        let mut draft = if parent == "New" {
            Dialog::New(Box::new(NewForm { icon: "grass".into(), ..Default::default() }))
        } else if parent == "Shortcut" {
            Dialog::Shortcut(instance.clone(), ShortcutDraft::new("grass".into(), vec![ShortcutDestination::Other], None))
        } else {
            Dialog::Copy(CopyForm::new(instance.clone()))
        };
        for (key, expected) in [(egui::Key::Escape, "grass"), (egui::Key::Enter, "diamond")] {
            *draft.nested_icon_picker().unwrap() = launcher.open_icon_picker("diamond");
            launcher.dialog = Some(draft);
            group_dialog_frame(&ctx, &mut launcher, vec![]);
            let output = group_dialog_frame(&ctx, &mut launcher, vec![]);
            find_label_recursive(&output, "Pick icon")?;
            if parent != "New" {
                find_label_recursive(&output, if parent == "Shortcut" { "Save To:" } else { "Instance Copy Options" })?;
            }
            if key == egui::Key::Escape {
                group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::Key {
                    key, physical_key: Some(key), pressed: true, repeat: false, modifiers: Default::default()
                }]);
            } else {
                let row = find_label_recursive(&output, "Add Icon")?;
                let pos = collect_all_texts(&output).into_iter()
                    .find(|(name, rect)| name == "OK" && (rect.center().y - row.y).abs() < 3.0)
                    .context("picker OK")?.1.center();
                group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default() }]);
                }
            }
            draft = launcher.dialog.take().context("parent should stay open")?;
            assert!(!draft.is_picking_icon(), "{parent} {key:?}");
            let icon = match &draft {
                Dialog::New(form) => {
                    assert_eq!(form.icon_customized, expected == "diamond");
                    &form.icon
                }
                Dialog::Copy(form) => &form.icon,
                Dialog::Shortcut(_, form) => &form.icon,
                _ => unreachable!(),
            };
            assert_eq!(icon, expected);
            assert_eq!(launcher.instances[0].icon, "grass");
        }
    }
    Ok(())
}

#[test]
fn shortcut_creation_shows_create_shortcut_information_dialog() -> Result<()> {
    let root = tempfile::tempdir()?;
    let shortcut_dir = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Shortcut Pack", "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);

    let request = ShortcutRequest {
        name: "Shortcut Pack".into(),
        icon: "default".into(),
        destination: ShortcutDestination::Other,
        target: None,
        profile: None,
    };
    let dest = shortcut_dir.path().join(shortcut::file_name(&request.name));
    launcher.create_instance_shortcut_at(&dest, &instance, &request)?;
    assert!(dest.exists());

    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&out, &message_viewport_title("Create Shortcut"))?;
    find_label_recursive(&out, "Created a shortcut to this instance!")?;
    let mut request = request;
    request.target = Some(crate::minecraft::LaunchTarget::World("Boreal".into()));
    assert_eq!(request.success_message(), "Created a shortcut to this world!");
    request.target = Some(crate::minecraft::LaunchTarget::Server("localhost".into()));
    request.destination = ShortcutDestination::Desktop;
    assert_eq!(request.success_message(), "Created a shortcut to this server on your desktop!");
    let info_fill = Color32::from_rgb(0x00, 0x78, 0xD4);
    assert!(
        find_shape_recursive(&out, &mut |shape| match shape {
            egui::Shape::Circle(c) if c.fill == info_fill => Some(()),
            _ => None,
        })
        .is_some(),
        "Create Shortcut confirmation must display Information icon"
    );
    Ok(())
}

#[test]
fn rename_instance_folder_guards_conflict_and_running_and_remember_no() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let first = store.create("First", "", "1.21.1", "default")?;
    let _existing = store.create("Taken", "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);

    // 1. Folder conflict -> "Cannot rename instance"
    assert!(launcher.apply_text(Action::Rename, &first, "Taken"));
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let conflict_out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&conflict_out, &message_viewport_title("Cannot rename instance"))?;
    assert!(launcher.store.instances_dir().join(&first.id).is_dir());
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);

    // 2. Running -> "Cannot rename instance folder"
    let renamed_first = launcher.instances.iter().find(|i| i.id == first.id).unwrap().clone();
    launcher.launcher_cancel = Some(Arc::new(AtomicBool::new(false)));
    launcher.active_launch = Some(ActiveLaunchSession {
        worker_instance_id: renamed_first.id.clone(),
        instance_uuid: None,
        instance_id: renamed_first.id.clone(),
        account_key: None,
        started_at: None,
        close_after_launch: false,
        quit_after_game_stop: false,
        show_console_on_launch: false,
        show_console_on_error: false,
        auto_close_console: false,
        record_game_time: false,
    });
    assert!(launcher.apply_text(Action::Rename, &renamed_first, "Running Rename"));
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let running_out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&running_out, &message_viewport_title("Cannot rename instance folder"))?;
    find_label_recursive(
        &running_out,
        "The instance folder cannot be renamed while the instance is running.\n\nOnly the instance name will be changed. The folder will keep its current name.",
    )?;
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);

    // 3. Stopped + Ask what to do + Remember my choice + No -> "Never rename the folder"
    launcher.active_launch = None;
    launcher.launcher_cancel = None;
    let renamed_first = launcher.instances.iter().find(|i| i.id == first.id).unwrap().clone();
    assert!(launcher.apply_text(Action::Rename, &renamed_first, "Final Name"));
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let ask_out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let remember_pos = find_label_recursive(&ask_out, "Remember my choice")?;
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(remember_pos), click(remember_pos, true)]);
    let out = group_dialog_frame(&ctx, &mut launcher, vec![click(remember_pos, false)]);
    let no = find_label_recursive(&out, "No")?;
    group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(no), click(no, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![click(no, false)]);

    assert_eq!(launcher.preferences.instance_renaming, "Never rename the folder");
    assert!(launcher.store.instances_dir().join(&first.id).is_dir());
    assert!(!launcher.store.instances_dir().join("Final Name").exists());
    Ok(())
}

#[test]
fn rename_instance_folder_escape_and_close_do_not_save_remember_choice() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Original", "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    assert_eq!(launcher.preferences.instance_renaming, "Ask what to do");

    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    // 1. Check "Remember my choice" + press Escape -> preference stays "Ask what to do", folder untouched
    assert!(launcher.apply_text(Action::Rename, &instance, "Escaped Name"));
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let ask_out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let remember_pos = find_label_recursive(&ask_out, "Remember my choice")?;
    group_dialog_frame(
        &ctx,
        &mut launcher,
        vec![egui::Event::PointerMoved(remember_pos), click(remember_pos, true)],
    );
    group_dialog_frame(&ctx, &mut launcher, vec![click(remember_pos, false)]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Escape, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![group_dialog_key(egui::Key::Escape, false)]);

    assert!(launcher.dialog.is_none());
    assert_eq!(
        launcher.preferences.instance_renaming,
        "Ask what to do",
        "Escape must not save 'Never rename the folder'"
    );
    assert!(launcher.store.instances_dir().join(&instance.id).is_dir());
    assert!(!launcher.store.instances_dir().join("Escaped Name").exists());

    // 2. Check "Remember my choice" + click embedded caption [×] -> preference stays "Ask what to do", folder untouched
    let updated_instance = launcher.instances.iter().find(|i| i.id == instance.id).unwrap().clone();
    assert!(launcher.apply_text(Action::Rename, &updated_instance, "Closed Name"));
    group_dialog_frame(&ctx, &mut launcher, vec![]);
    let ask_out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let remember_pos = find_label_recursive(&ask_out, "Remember my choice")?;
    group_dialog_frame(
        &ctx,
        &mut launcher,
        vec![egui::Event::PointerMoved(remember_pos), click(remember_pos, true)],
    );
    let after_check = group_dialog_frame(&ctx, &mut launcher, vec![click(remember_pos, false)]);
    let modal_rect = find_shape_recursive(&after_check, &mut |shape| match shape {
        egui::Shape::Rect(rect)
            if rect.rect.width() >= 400.0
                && rect.rect.height() >= 100.0
                && rect.corner_radius == CornerRadius::same(8) =>
        {
            Some(rect.rect)
        }
        _ => None,
    })
    .context("Missing embedded message modal rect")?;
    let close_pos = pos2(modal_rect.right() - 18.0, modal_rect.top() + 16.0);
    let hover_out = group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(close_pos)]);
    let hover_red = Color32::from_rgb(0xE8, 0x11, 0x23);
    assert!(
        find_shape_recursive(&hover_out, &mut |shape| match shape {
            egui::Shape::Rect(rect) if rect.fill == hover_red && rect.rect.contains(close_pos) => Some(()),
            _ => None,
        })
        .is_some(),
        "Expected caption close button hover fill at {close_pos:?}"
    );
    group_dialog_frame(&ctx, &mut launcher, vec![click(close_pos, true)]);
    group_dialog_frame(&ctx, &mut launcher, vec![click(close_pos, false)]);

    assert!(launcher.dialog.is_none());
    assert_eq!(
        launcher.preferences.instance_renaming,
        "Ask what to do",
        "Clicking caption close must not save 'Never rename the folder'"
    );
    assert!(launcher.store.instances_dir().join(&instance.id).is_dir());
    assert!(!launcher.store.instances_dir().join("Closed Name").exists());
    Ok(())
}

#[test]
fn launch_without_a_default_prompts_for_an_account_and_persists_the_choice() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Account choice", "", "1.21.1", "grass")?;
    let account = auth::add_offline(root.path(), "Steve")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.detach_dialogs = false;
    launcher.preferences.warn_low_memory = false;

    launcher.test_seed_minecraft_owner();
    launcher.launch(&ctx, instance.clone());
    assert!(matches!(&launcher.dialog, Some(Dialog::ChooseLaunchAccount(draft))
        if draft.instance.id == instance.id && draft.selected.as_deref() == Some(account.uuid.as_str())));
    launcher.request_close_dialog(&ctx);
    assert!(matches!(&launcher.dialog, Some(Dialog::Message(message))
        if matches!(message.continuation, MessageContinuation::OfferDemoLaunch(..))));

    launcher.dialog = None;
    launcher.launch(&ctx, instance.clone());
    let Some(Dialog::ChooseLaunchAccount(draft)) = &mut launcher.dialog else {
        anyhow::bail!("Missing launch account selector");
    };
    assert_eq!(draft.selected.as_deref(), Some(account.uuid.as_str()));
    draft.make_default = true;
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let output = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&output, "Use as default?")?;
    let pos = find_label_recursive(&output, "OK")?;
    for pressed in [true, false] {
        let _ = group_dialog_frame(&ctx, &mut launcher, vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE },
        ]);
    }
    let started = launcher.test_launch_started();
    launcher.test_cancel_and_wait_launch();
    assert!(started);
    assert_eq!(launcher.preferences.active_account, account.uuid);
    assert_eq!(Preferences::read(root.path())?.active_account, account.uuid);
    Ok(())
}
#[test]
fn kill_from_edit_dialog_persists_unsaved_settings_edits() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Edit Kill Fixture", "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    launcher.select(instance.id.clone());

    let cancel = Arc::new(AtomicBool::new(false));
    launcher.launcher_cancel = Some(cancel.clone());
    launcher.active_launch = Some(ActiveLaunchSession {
        worker_instance_id: instance.id.clone(),
        instance_uuid: None,
        instance_id: instance.id.clone(),
        account_key: None,
        started_at: None,
        close_after_launch: false,
        quit_after_game_stop: false,
        show_console_on_launch: false,
        show_console_on_error: false,
        auto_close_console: false,
        record_game_time: false,
    });
    launcher.selected_editor = Some(instance.id.clone());
    launcher.dialog = Some(Dialog::Edit(
        instance.clone(),
        EditPage::Log,
        NotesDraft::load(&launcher.store, &instance),
    ));

    let render_edit_frame = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1008.0, 746.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                launcher.show_dialog(ctx);
            },
        )
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let click_label = |launcher: &mut Launcher, out: &egui::FullOutput, label: &str| -> Result<egui::FullOutput> {
        let pos = find_label_recursive(out, label)?;
        let hover_out = render_edit_frame(launcher, vec![egui::Event::PointerMoved(pos)]);
        let pos = find_label_recursive(&hover_out, label).unwrap_or(pos);
        let _ = render_edit_frame(launcher, vec![click(pos, true)]);
        let _ = render_edit_frame(launcher, vec![click(pos, false)]);
        Ok(render_edit_frame(launcher, vec![]))
    };

    let _ = render_edit_frame(&mut launcher, vec![]);
    let out = render_edit_frame(&mut launcher, vec![]);
    let _ = click_label(&mut launcher, &out, "Settings")?;
    let settings_out = render_edit_frame(&mut launcher, vec![]);

    // Enable Global Data Packs and type a debounced Folder Path edit that hasn't flushed yet.
    let dp_out = click_label(&mut launcher, &settings_out, "Global Data Packs")?;
    let cfg_enabled = fs::read_to_string(instance.path.join("instance.cfg"))?;
    assert!(
        cfg_enabled.contains("GlobalDataPacksEnabled=true"),
        "Clicking Global Data Packs header must enable override, got:\n{cfg_enabled}"
    );
    let _ = click_label(&mut launcher, &dp_out, "datapacks")?;
    let edited_out = render_edit_frame(&mut launcher, vec![egui::Event::Text("unsaved_packs".into())]);

    let cfg_before = fs::read_to_string(instance.path.join("instance.cfg"))?;
    assert!(
        !cfg_before.contains("GlobalDataPacksPath=unsaved_packs"),
        "Debounced edit should still be pending before Kill"
    );

    // 1. Click footer Kill button -> cancel with No -> setting must be saved to disk and preserved.
    let _ = click_label(&mut launcher, &edited_out, "Kill")?;
    let kill_out = render_edit_frame(&mut launcher, vec![]);
    find_label_recursive(&kill_out, &message_viewport_title("Kill Minecraft?"))?;
    let resumed_out = click_label(&mut launcher, &kill_out, "No")?;

    assert!(!cancel.load(Ordering::Relaxed));
    let cfg_after_cancel = fs::read_to_string(instance.path.join("instance.cfg"))?;
    assert!(
        cfg_after_cancel.contains("GlobalDataPacksPath=unsaved_packs"),
        "Cancelling Kill from Dialog::Edit must preserve unsaved settings edits, got:\n{cfg_after_cancel}"
    );
    assert!(matches!(launcher.dialog, Some(Dialog::Edit(..))));

    // 2. Re-open Settings tab (confirming persisted text reloads), edit again, and press Ctrl+K -> confirm Yes.
    let _ = click_label(&mut launcher, &resumed_out, "Settings")?;
    let settings_again_out = render_edit_frame(&mut launcher, vec![]);
    let _ = click_label(&mut launcher, &settings_again_out, "unsaved_packs")?;
    let _ = render_edit_frame(&mut launcher, vec![egui::Event::Text("replaced_packs".into())]);
    let cfg_before_ctrl_k = fs::read_to_string(instance.path.join("instance.cfg"))?;
    assert!(
        !cfg_before_ctrl_k.contains("GlobalDataPacksPath=replaced_packs"),
        "Second debounced edit should still be pending before Ctrl+K"
    );
    let _ = render_edit_frame(
        &mut launcher,
        vec![
            egui::Event::Key {
                key: egui::Key::K,
                physical_key: Some(egui::Key::K),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
            egui::Event::Key {
                key: egui::Key::K,
                physical_key: Some(egui::Key::K),
                pressed: false,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
        ],
    );
    let _ = render_edit_frame(&mut launcher, vec![]);
    let kill2_out = render_edit_frame(&mut launcher, vec![]);
    find_label_recursive(&kill2_out, &message_viewport_title("Kill Minecraft?"))?;
    render_edit_frame(&mut launcher, vec![group_dialog_key(egui::Key::Enter, true)]);
    render_edit_frame(&mut launcher, vec![group_dialog_key(egui::Key::Enter, false)]);

    assert!(cancel.load(Ordering::Relaxed));
    let cfg_after_confirm = fs::read_to_string(instance.path.join("instance.cfg"))?;
    assert!(
        cfg_after_confirm.contains("GlobalDataPacksPath=replaced_packs"),
        "Confirming Ctrl+K Kill from Dialog::Edit must preserve unsaved settings edits, got:\n{cfg_after_confirm}"
    );
    Ok(())
}

#[test]
fn launch_memory_warning_returns_to_the_previous_editor() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("LowMem Edit Launch", "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    launcher.selected_editor = Some(instance.id.clone());
    launcher.dialog = Some(Dialog::Edit(
        instance.clone(),
        EditPage::Settings,
        NotesDraft::load(&launcher.store, &instance),
    ));

    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let progress = seed_preparing_launch(&mut launcher, &ctx, &instance);
    let (reply, answer) = mpsc::channel();
    launcher.receive_launch_memory_warning(
        instance.id.clone(),
        MemoryPressureKind::LowFreeMemory { allocated_mib: 4096, free_mib: 2000, total_mib: 16384 },
        reply,
    );
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![]);
    let warn_out = group_dialog_frame(&ctx, &mut launcher, vec![]);
    find_label_recursive(&warn_out, &message_viewport_title("Low free memory"))?;

    let yes_pos = find_label_recursive(&warn_out, "Yes")?;
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![egui::Event::PointerMoved(yes_pos), click(yes_pos, true)]);
    let _ = group_dialog_frame(&ctx, &mut launcher, vec![click(yes_pos, false)]);

    assert!(answer.try_recv()?);
    assert!(matches!(launcher.dialog, Some(Dialog::Edit(_, EditPage::Settings, _))));
    assert!(launcher.edit_return.is_none());
    assert!(Arc::ptr_eq(&progress, &launcher.active_progress.as_ref().unwrap().progress));
    launcher.tx.send(Event::Exited(instance.id, Ok(())))?;
    launcher.events(&ctx);

    assert!(launcher.request_close_dialog(&ctx));
    assert!(launcher.dialog.is_none());

    launcher.settings_backup = Some(launcher.preferences.clone());
    launcher.dialog = Some(Dialog::Settings(SettingPage::Minecraft));
    assert!(launcher.request_close_dialog(&ctx));
    assert!(
        launcher.dialog.is_none(),
        "Closing Settings after the launch must not reopen the old instance editor"
    );
    Ok(())
}


fn setup_frame(
    ctx: &Context,
    launcher: &mut Launcher,
    size: Vec2,
    events: Vec<egui::Event>,
    close: bool,
) -> egui::FullOutput {
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
        system_theme: Some(egui::Theme::Dark),
        events,
        ..Default::default()
    };
    if close {
        input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().events.push(egui::ViewportEvent::Close);
    }
    ctx.run(input, |ctx| launcher.update_shell(ctx))
}

fn setup_label(output: &egui::FullOutput, label: &str) -> Option<Pos2> {
    let mut position = None;
    find_shape_recursive(output, &mut |shape| {
        if let egui::Shape::Text(text) = shape
            && text.galley.job.text == label
        {
            let center = text.pos + text.galley.size() * 0.5;
            if position.is_none_or(|previous: Pos2| center.y > previous.y) {
                position = Some(center);
            }
        }
        None::<()>
    });
    position
}

fn setup_click_release(ctx: &Context, launcher: &mut Launcher, label: &str) -> egui::FullOutput {
    let frame = |launcher: &mut Launcher, events| {
        setup_frame(ctx, launcher, vec2(620.0, 660.0), events, false)
    };
    let output = frame(launcher, vec![]);
    let pos = setup_label(&output, label).unwrap_or_else(|| panic!("Missing setup control {label:?}"));
    let click = |pressed| vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        },
    ];
    frame(launcher, click(true));
    frame(launcher, click(false))
}

fn setup_click(ctx: &Context, launcher: &mut Launcher, label: &str) -> egui::FullOutput {
    setup_click_release(ctx, launcher, label);
    setup_frame(ctx, launcher, vec2(620.0, 660.0), vec![], false)
}

fn write_translation_index_fixture(profile: &std::path::Path) -> Result<()> {
    let translations = profile.join("translations");
    fs::create_dir_all(&translations)?;
    let entry = serde_json::json!({
        "file": "fixture.class", "sha1": "0000000000000000000000000000000000000000",
        "size": 1000, "translated": 97, "untranslated": 2, "fuzzy": 1
    });
    let index = serde_json::json!({
        "file_type": "MMC-TRANSLATION-INDEX", "version": 2,
        "languages": { "de": entry.clone(), "en_AU": entry }
    });
    fs::write(translations.join("index_v2.json"), serde_json::to_vec(&index)?)?;
    Ok(())
}

#[test]
fn language_settings_save_regional_standards_without_extra_refresh_button() -> Result<()> {
    let profile = tempfile::tempdir()?;
    write_translation_index_fixture(profile.path())?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    launcher.preferences.detach_dialogs = false;
    launcher.preferences.use_system_locale = false;
    launcher.settings_backup = Some(launcher.preferences.clone());
    launcher.dialog = Some(Dialog::Settings(SettingPage::Language));
    let size = vec2(1000.0, 760.0);
    let out = click_dialog_text(&ctx, &mut launcher, size, "Use system regional standards");
    assert!(setup_label(&out, "Refresh").is_none());
    assert!(launcher.preferences.use_system_locale);
    click_dialog_text(&ctx, &mut launcher, size, "OK");
    assert!(launcher.dialog.is_none());
    assert!(Preferences::read(profile.path())?.use_system_locale);
    Ok(())
}

#[test]
fn live_language_switch_repaints_existing_launcher_and_settings() -> Result<()> {
    let profile = tempfile::tempdir()?;
    write_translation_index_fixture(profile.path())?;
    fs::write(profile.path().join("translations/de.po"), r#"
msgid "Add Instance"
msgstr "Instanz hinzufügen"

msgid "File"
msgstr "Datei"

msgid "General"
msgstr "Allgemein"

msgid "Language"
msgstr "Sprache"
"#)?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    launcher.news_checked = true;
    launcher.preferences.setup_completed = true;
    launcher.preferences.detach_dialogs = false;
    launcher.localization.select(&mut launcher.preferences.language, DEFAULT_LANGUAGE);
    let output = setup_frame(&ctx, &mut launcher, vec2(1000.0, 720.0), vec![], false);
    assert!(setup_label(&output, "Add Instance").is_some());
    launcher.localization.select(&mut launcher.preferences.language, "de");
    let output = setup_frame(&ctx, &mut launcher, vec2(1000.0, 720.0), vec![], false);
    assert!(setup_label(&output, "Instanz hinzufügen").is_some());
    launcher.preferences.show_menu_bar = true;
    let output = setup_frame(&ctx, &mut launcher, vec2(1000.0, 720.0), vec![], false);
    assert!(setup_label(&output, "Datei").is_some());
    launcher.act(&ctx, Action::Settings);
    let _ = setup_frame(&ctx, &mut launcher, vec2(1000.0, 720.0), vec![], false);
    let output = setup_frame(&ctx, &mut launcher, vec2(1000.0, 720.0), vec![], false);
    assert!(setup_label(&output, "Allgemein").is_some(), "{:?}", collect_all_texts(&output).iter().map(|(text, _)| text).collect::<Vec<_>>());
    assert!(setup_label(&output, "Sprache").is_some());
    launcher.localization.select(&mut launcher.preferences.language, DEFAULT_LANGUAGE);
    let output = setup_frame(&ctx, &mut launcher, vec2(1000.0, 720.0), vec![], false);
    assert!(setup_label(&output, "General").is_some());
    assert!(setup_label(&output, "Language").is_some());
    Ok(())
}

#[test]
fn setup_wizard_runs_once_on_fresh_profile_and_skips_after_finish() -> Result<()> {
    let profile = tempfile::tempdir()?;
    write_translation_index_fixture(profile.path())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    launcher.news_checked = true;
    launcher.init_setup_wizard_for_startup(&ctx);

    let output = setup_frame(&ctx, &mut launcher, vec2(620.0, 660.0), vec![], false);
    let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
    assert!(commands.contains(&egui::ViewportCommand::Title("Prism Launcher Quick Setup".into())));
    assert!(commands.contains(&egui::ViewportCommand::InnerSize(vec2(620.0, 660.0))));
    assert!(commands.contains(&egui::ViewportCommand::MinInnerSize(vec2(300.0, 400.0))));
    for label in ["Language", "Select the language to use in Prism Launcher", "Refresh", "< Back", "Next >"] {
        assert!(setup_label(&output, label).is_some(), "{label}");
    }
    assert!(!launcher.preferences.use_system_locale);
    let mut refresh_count = 0;
    find_shape_recursive(&output, &mut |shape| {
        if let egui::Shape::Text(text) = shape && text.galley.job.text == "Refresh" {
            refresh_count += 1;
        }
        None::<()>
    });
    assert_eq!(refresh_count, 1);
    let link = setup_click_release(&ctx, &mut launcher, "Help us with translations!");
    assert!(link.platform_output.commands.iter().any(|command| matches!(
        command, egui::OutputCommand::OpenUrl(url) if url.url == "https://hosted.weblate.org/projects/prismlauncher/launcher/"
    )));
    for label in ["Cancel", "Finish", "Add Instance"] {
        assert!(setup_label(&output, label).is_none(), "{label}");
    }

    setup_click(&ctx, &mut launcher, "< Back");
    launcher.localization.take_refresh_request();
    let output = setup_click(&ctx, &mut launcher, "Refresh");
    assert!(launcher.localization.take_refresh_request());
    assert!(setup_label(&output, "Language list is up to date.").is_none());
    setup_click(&ctx, &mut launcher, "Deutsch");
    let expected = launcher.localization.languages.first().unwrap().id.clone();
    setup_frame(&ctx, &mut launcher, vec2(620.0, 660.0), vec![egui::Event::Key {
        key: egui::Key::Home,
        physical_key: Some(egui::Key::Home),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }], false);
    assert_eq!(launcher.preferences.language, expected);
    setup_click(&ctx, &mut launcher, "Deutsch");
    let output = setup_click(&ctx, &mut launcher, "Next >");
    for label in ["Java", "Memory", "Autodetect Java", "Refresh", "< Back"] {
        assert!(setup_label(&output, label).is_some(), "{label}");
    }
    let mut output = setup_click(&ctx, &mut launcher, "Next >");
    if setup_label(&output, &message_viewport_title("No Java version selected")).is_some() {
        output = setup_click(&ctx, &mut launcher, "Yes");
    }
    for label in ["Appearance", "Theme:", "Icons:", "Open Folder", "Reload All", "Preview", "Example instance"] {
        assert!(setup_label(&output, label).is_some(), "{label}");
    }
    for label in ["Refresh", "Console Font:"] {
        assert!(setup_label(&output, label).is_none(), "{label}");
    }

    let theme = launcher.preferences.theme_name.clone();
    setup_click(&ctx, &mut launcher, &theme);
    setup_click(&ctx, &mut launcher, "Bright");
    assert!(!ctx.style().visuals.dark_mode);
    let icons = launcher.preferences.icon_theme.clone();
    setup_click(&ctx, &mut launcher, &icons);
    setup_click(&ctx, &mut launcher, "Simple (Colored)");
    let default_preview_icon = launcher.artwork.glyph_for("new", true).unwrap().id();
    setup_click(&ctx, &mut launcher, "Simple (Colored)");
    let preview = setup_click(&ctx, &mut launcher, "Material (Black)");
    let light_preview_icon = launcher.artwork.glyph_for("new", true).unwrap().id();
    assert_ne!(default_preview_icon, light_preview_icon);
    assert!(find_shape_recursive(&preview, &mut |shape| match shape {
        egui::Shape::Rect(rect) if rect.brush.as_ref().is_some_and(|brush| brush.fill_texture_id == light_preview_icon) => Some(()),
        _ => None,
    }).is_some());
    let output = setup_click(&ctx, &mut launcher, "Next >");
    for label in ["Account", "Add Offline account", "Finish", "< Back"] {
        assert!(setup_label(&output, label).is_some(), "{label}");
    }
    assert!(setup_label(&output, "Add Microsoft account").is_some());
    assert!(setup_label(&output, "Refresh").is_none(), "Refresh");

    assert!(launcher.accounts.is_empty());
    let output = setup_click(&ctx, &mut launcher, "Add Offline account");
    assert!(setup_label(&output, "Username:").is_some());
    setup_frame(&ctx, &mut launcher, vec2(620.0, 660.0), vec![egui::Event::Text("  FirstPlayer  ".into())], false);
    let out = setup_frame(&ctx, &mut launcher, vec2(620.0, 660.0), vec![], false);
    assert!(setup_label(&out, "  FirstPlayer  ").is_none());
    setup_frame(&ctx, &mut launcher, vec2(620.0, 660.0), vec![egui::Event::Text("FirstPlayer".into())], false);
    assert!(!profile.path().join("prism-rust.json").exists());
    assert!(!profile.path().join("accounts.json").exists());

    let output = setup_click(&ctx, &mut launcher, "OK");
    assert!(launcher.setup_wizard.is_none());
    assert!(setup_label(&output, "Add Instance").is_some());
    assert!(setup_label(&output, "FirstPlayer").is_some());
    let saved = Preferences::read(profile.path())?;
    let accounts = auth::accounts(profile.path())?;
    assert!(saved.setup_completed);
    assert_eq!(saved.last_hostname, current_hostname());
    assert_eq!(saved.language, "de");
    assert!(saved.theme == Theme::Light);
    assert_eq!(saved.theme_name, "Bright");
    assert_eq!(saved.icon_theme, "Material (Black)");
    assert_eq!(accounts.len(), 1);
    assert_eq!(saved.active_account, accounts[0].uuid);
    assert_eq!(accounts[0].username, "FirstPlayer");
    assert_eq!(accounts[0].account_type, auth::AccountType::Offline);

    let ctx = Context::default();
    let mut reopened = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    reopened.init_setup_wizard_for_startup(&ctx);
    assert!(reopened.setup_wizard.is_none());
    Ok(())
}

#[test]
fn setup_wizard_finish_saves_a_fresh_offline_account() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    launcher.news_checked = true;
    launcher.setup_wizard = SetupWizardState::from_trigger(
        SetupWizardTrigger { account: true, ..Default::default() },
        &launcher.preferences,
    );

    setup_click(&ctx, &mut launcher, "Add Offline account");
    setup_frame(&ctx, &mut launcher, vec2(620.0, 660.0), vec![egui::Event::Text("LocalPlayer".into())], false);
    setup_click(&ctx, &mut launcher, "Finish");

    assert!(launcher.setup_wizard.is_none());
    let mut reopened = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    reopened.init_setup_wizard_for_startup(&ctx);
    assert!(reopened.setup_wizard.is_none());
    assert_eq!(reopened.accounts.len(), 1);
    let account = &reopened.accounts[0];
    assert_eq!(account.account_type, auth::AccountType::Offline);
    assert_eq!(account.username, "LocalPlayer");
    assert_eq!(reopened.preferences.active_account, account.uuid);
    Ok(())
}

#[test]
fn setup_wizard_close_button_transitions_to_main_window() -> Result<()> {
    let profile = tempfile::tempdir()?;
    write_translation_index_fixture(profile.path())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    launcher.news_checked = true;
    launcher.init_setup_wizard_for_startup(&ctx);
    setup_click(&ctx, &mut launcher, "Deutsch");
    assert_eq!(launcher.preferences.language, "de");

    let output = setup_frame(&ctx, &mut launcher, vec2(620.0, 660.0), vec![], true);
    let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
    assert!(commands.contains(&egui::ViewportCommand::CancelClose));
    assert!(commands.contains(&egui::ViewportCommand::Title(format!(
        "Prism Launcher (Rust) {}",
        crate::build_config::APP_VERSION,
    ))));
    assert!(commands.contains(&egui::ViewportCommand::InnerSize(vec2(800.0, 600.0))));
    assert!(commands.contains(&egui::ViewportCommand::MinInnerSize(vec2(620.0, 430.0))));
    assert!(launcher.setup_wizard.is_none());
    assert!(!launcher.preferences.setup_completed);
    assert_eq!(launcher.preferences.language, DEFAULT_LANGUAGE);
    assert!(!profile.path().join("prism-rust.json").exists());

    let output = setup_frame(&ctx, &mut launcher, vec2(800.0, 600.0), vec![], false);
    assert!(setup_label(&output, "Add Instance").is_some());
    let output = setup_frame(&ctx, &mut launcher, vec2(800.0, 600.0), vec![], true);
    assert!(!output.viewport_output[&egui::ViewportId::ROOT].commands.contains(&egui::ViewportCommand::CancelClose));
    Ok(())
}

#[test]
fn headless_cli_launch_bypasses_setup_wizard() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let store = Store::new(profile.path().into())?;
    let instance = store.create("Offline Fixture", "", "1.21.1", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    assert!(!launcher.preferences.setup_completed);
    launcher.preferences.warn_low_memory = false;
    let command = commandline::parse(["--launch", &instance.id, "--offline", "Player"].map(std::ffi::OsString::from))?;
    crate::apply_initial_startup(&mut launcher, &ctx, command, Vec::new(), Default::default());
    let started = launcher.test_launch_started();
    launcher.test_cancel_and_wait_launch();
    assert!(launcher.setup_wizard.is_none());
    assert!(started);
    Ok(())
}

#[test]
fn standalone_launch_closes_with_the_worker_result_and_reports_a_missing_id() -> Result<()> {
    for succeeded in [true, false] {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
        let status = Arc::new(std::sync::atomic::AtomicI32::new(-1));
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            if succeeded {
                launcher.begin_standalone_startup(ctx, true, Arc::clone(&status));
                launcher.tx.send(Event::Exited("fixture".into(), Ok(()))).unwrap();
            } else {
                let command = commandline::parse(["--launch", "missing"].map(std::ffi::OsString::from)).unwrap();
                crate::apply_initial_startup(&mut launcher, ctx, command, Vec::new(), Arc::clone(&status));
            }
            launcher.update_shell(ctx);
        });
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(commands.contains(&egui::ViewportCommand::Close));
        assert_eq!(status.load(Ordering::Relaxed), i32::from(!succeeded));
        assert!(launcher.setup_wizard.is_none());
    }
    Ok(())
}

#[test]
fn standalone_show_holds_open_only_for_the_instance_editor() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().into())?;
    let instance = store.create("Edit Fixture", "", "1.21.1", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let status = Arc::new(std::sync::atomic::AtomicI32::new(-1));
    let command = commandline::parse(["--show", &instance.id].map(std::ffi::OsString::from))?;
    crate::apply_initial_startup(&mut launcher, &ctx, command, Vec::new(), Arc::clone(&status));
    assert!(launcher.prefer_detached_dialogs());
    assert!(matches!(&launcher.dialog, Some(Dialog::Edit(open, ..)) if open.id == instance.id));
    let open = ctx.run(egui::RawInput::default(), |ctx| launcher.update_shell(ctx));
    assert!(!open.viewport_output[&egui::ViewportId::ROOT].commands.contains(&egui::ViewportCommand::Close));
    launcher.dialog = None;
    let closed = ctx.run(egui::RawInput::default(), |ctx| launcher.update_shell(ctx));
    assert!(closed.viewport_output[&egui::ViewportId::ROOT].commands.contains(&egui::ViewportCommand::Close));
    assert_eq!(status.load(Ordering::Relaxed), 0);
    Ok(())
}


#[test]
fn setup_migrations_are_compact_and_later_full_pages_restore_their_size() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    launcher.news_checked = true;
    launcher.setup_wizard = SetupWizardState::from_trigger(
        SetupWizardTrigger { auto_java: true, paste: true, appearance: true, ..Default::default() },
        &launcher.preferences,
    );
    let size = vec2(320.0, 172.0);
    let viewport = egui::ViewportId::ROOT;
    let auto_java = setup_frame(&ctx, &mut launcher, size, vec![], false);
    assert!(auto_java.viewport_output[&viewport].commands.contains(&egui::ViewportCommand::InnerSize(vec2(500.0, 188.0))));
    assert!(setup_label(&auto_java, "Next >").is_some());
    assert!(setup_label(&auto_java, "Disable Auto-Download").is_some());

    launcher.setup_wizard.as_mut().unwrap().advance();
    let paste = setup_frame(&ctx, &mut launcher, size, vec![], false);
    assert!(!paste.viewport_output[&viewport].commands.iter().any(|command| matches!(command, egui::ViewportCommand::InnerSize(_))));
    for label in ["Use new default service", "Keep previous settings", "< Back", "Next >"] {
        let position = setup_label(&paste, label).with_context(|| format!("Missing {label}"))?;
        assert!(position.x < size.x && position.y < size.y, "{label} was outside the compact window");
    }

    launcher.setup_wizard.as_mut().unwrap().advance();
    let appearance = setup_frame(&ctx, &mut launcher, size, vec![], false);
    assert!(appearance.viewport_output[&viewport].commands.contains(&egui::ViewportCommand::InnerSize(vec2(620.0, 400.0))));
    Ok(())
}

#[test]
fn setup_wizard_account_page_skips_and_keeps_footer_visible_at_minimum_size() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    launcher.news_checked = true;
    launcher.preferences.msa_client_id_override = "11111111-2222-4333-8444-555555555555".into();
    launcher.preferences.skip_java_wizard = true;
    launcher.setup_wizard = SetupWizardState::from_trigger(
        SetupWizardTrigger { account: true, ..Default::default() },
        &launcher.preferences,
    );

    let output = setup_frame(&ctx, &mut launcher, vec2(300.0, 400.0), vec![], false);
    let finish = setup_label(&output, "Finish").context("Missing Finish")?;
    assert!(finish.x < 300.0 && (360.0..400.0).contains(&finish.y), "{finish:?}");
    assert!(setup_label(&output, "Cancel").is_none());
    assert!(setup_label(&output, "Refresh").is_none());
    setup_click(&ctx, &mut launcher, "Finish");
    assert!(launcher.setup_wizard.is_none());
    assert!(Preferences::read(profile.path())?.setup_completed);
    assert!(auth::accounts(profile.path())?.is_empty());
    assert!(!profile.path().join("accounts.json").exists());
    let mut reopened = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    reopened.init_setup_wizard_for_startup(&ctx);
    let output = setup_frame(&ctx, &mut reopened, vec2(620.0, 660.0), vec![], false);
    assert!(setup_label(&output, "Add Offline account").is_some());
    setup_click(&ctx, &mut reopened, "Finish");
    assert!(reopened.setup_wizard.is_none());
    assert!(!profile.path().join("accounts.json").exists());
    Ok(())
}

#[test]
fn setup_wizard_manual_java_confirmation_allows_no_help_and_yes() -> Result<()> {
    let profile = tempfile::tempdir()?;
    auth::add_offline(profile.path(), "JavaTester")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    launcher.news_checked = true;
    launcher.preferences.setup_completed = true;
    launcher.preferences.autodownload_java = false;
    launcher.preferences.min_mb = Some(1024);
    launcher.preferences.max_mb = Some(512);
    launcher.init_setup_wizard_for_startup(&ctx);
    launcher.java_discovery = JavaDiscovery::Finished(Ok(vec![]));

    let output = setup_click(&ctx, &mut launcher, "Finish");
    let title = message_viewport_title("No Java version selected");
    for label in [title.as_str(), "Yes", "No", "Help"] {
        assert!(setup_label(&output, label).is_some(), "{label}");
    }
    let output = setup_click(&ctx, &mut launcher, "No");
    assert!(setup_label(&output, &title).is_none());
    assert!(setup_label(&output, "Download Java").is_some());
    let browse = setup_label(&output, "Browse").context("Missing Browse")?;
    let finish = setup_label(&output, "Finish").context("Missing Finish")?;
    assert!(browse.y < finish.y - 28.0, "Browse should be above the footer: {browse:?}");

    setup_click(&ctx, &mut launcher, "Finish");
    let output = setup_click_release(&ctx, &mut launcher, "Help");
    assert!(output.platform_output.commands.iter().any(|command| matches!(
        command, egui::OutputCommand::OpenUrl(url) if url.url == "https://prismlauncher.org/wiki/help-pages/java-wizard"
    )));
    assert!(launcher.setup_wizard.is_some());
    setup_click(&ctx, &mut launcher, "Finish");
    setup_click(&ctx, &mut launcher, "Yes");
    assert!(launcher.setup_wizard.is_none());
    let saved = Preferences::read(profile.path())?;
    assert_eq!((saved.min_mb, saved.max_mb), (Some(512), Some(1024)));
    assert!(saved.java.is_empty());
    assert!(!saved.autodownload_java);
    Ok(())
}

fn drag_toolbar_grip(
    ctx: &Context,
    launcher: &mut Launcher,
    size: Vec2,
    toolbar: DockToolbar,
    dest: Pos2,
    release: bool,
) -> egui::FullOutput {
    let _ = setup_frame(ctx, launcher, size, vec![], false);
    let grip = ctx
        .read_response(Id::new(("toolbar_grip", toolbar)))
        .unwrap_or_else(|| panic!("Missing drag handle for {toolbar:?}"));
    let start = grip.rect.center();
    let _ = setup_frame(
        ctx,
        launcher,
        size,
        vec![
            egui::Event::PointerMoved(start),
            egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        false,
    );
    let nudge = start + vec2(if dest.x < start.x { -10.0 } else { 10.0 }, if dest.y < start.y { -10.0 } else { 10.0 });
    let _ = setup_frame(ctx, launcher, size, vec![egui::Event::PointerMoved(nudge)], false);
    let preview = setup_frame(ctx, launcher, size, vec![egui::Event::PointerMoved(dest)], false);
    if !release {
        return preview;
    }
    let _ = setup_frame(
        ctx,
        launcher,
        size,
        vec![egui::Event::PointerButton {
            pos: dest,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
        false,
    );
    setup_frame(ctx, launcher, size, vec![], false)
}

#[test]
fn instance_grid_drag_moves_the_instance_to_another_group() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = Store::new(temp.path().to_owned())?;
    let source = store.create("Source instance", "First group", "1.21.1", "grass")?;
    store.create("Target instance", "Second group", "1.21.1", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    let size = vec2(950.0, 700.0);
    setup_frame(&ctx, &mut launcher, size, vec![], false);
    let out = setup_frame(&ctx, &mut launcher, size, vec![], false);
    let start = ctx.read_response(Id::new(("instance_tile", &source.id))).context("Source instance tile")?.rect.center();
    let target = find_label_recursive(&out, "Second group")?;
    let button = |pos, pressed| egui::Event::PointerButton {
        pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
    };
    setup_frame(&ctx, &mut launcher, size, vec![egui::Event::PointerMoved(start), button(start, true)], false);
    setup_frame(&ctx, &mut launcher, size, vec![egui::Event::PointerMoved(start + vec2(0.0, 15.0))], false);
    setup_frame(&ctx, &mut launcher, size, vec![egui::Event::PointerMoved(target)], false);
    setup_frame(&ctx, &mut launcher, size, vec![button(target, false)], false);
    let moved = launcher.store.list()?.into_iter().find(|instance| instance.id == source.id).context("Moved instance")?;
    assert_eq!(moved.group, "Second group");
    Ok(())
}

#[test]
fn movable_toolbars_drag_between_their_allowed_dock_areas() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let store = Store::new(profile.path().into())?;
    let instance = store.create("Test Pack", "", "1.21.1", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.theme = Theme::Dark;
    launcher.preferences.theme_name = "Dark".into();
    launcher.apply_theme(&ctx);
    launcher.select(instance.id);
    launcher.news_checked = true;
    launcher.news_articles = vec![crate::news::NewsItem {
        title: "Headline".into(),
        link: "https://example.com".into(),
        content: String::new(),
    }];
    let size = vec2(1200.0, 700.0);
    let _ = setup_frame(&ctx, &mut launcher, size, vec![], false);
    assert!(ctx.read_response(Id::new(("toolbar_grip", DockToolbar::Main))).is_some());
    assert!(ctx.read_response(Id::new(("toolbar_grip", DockToolbar::Instance))).is_some());
    assert!(ctx.read_response(Id::new(("toolbar_grip", DockToolbar::News))).is_some());

    // Pressing Escape during an active drag cancels without changing dock area.
    let mid = drag_toolbar_grip(&ctx, &mut launcher, size, DockToolbar::Main, pos2(600.0, 640.0), false);
    assert!(setup_label(&mid, "Main Toolbar").is_some(), "Floating drag badge should appear");
    let _ = setup_frame(
        &ctx,
        &mut launcher,
        size,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        false,
    );
    assert_eq!(launcher.preferences.toolbar_area(DockToolbar::Main), ToolbarArea::Top);

    // Drag News Toolbar from Bottom to Top (above Main Toolbar).
    let _ = drag_toolbar_grip(&ctx, &mut launcher, size, DockToolbar::News, pos2(500.0, 8.0), true);
    assert_eq!(launcher.preferences.toolbar_area(DockToolbar::News), ToolbarArea::Top);
    let news_rect = PanelState::load(&ctx, Id::new("news_toolbar")).unwrap().rect;
    let main_rect = PanelState::load(&ctx, Id::new("launcher_toolbar")).unwrap().rect;
    assert!(news_rect.bottom() <= main_rect.top() + 1.0, "News should dock above Main");

    // Drag Main Toolbar from Top to Bottom.
    let _ = drag_toolbar_grip(&ctx, &mut launcher, size, DockToolbar::Main, pos2(500.0, 650.0), true);
    assert_eq!(launcher.preferences.toolbar_area(DockToolbar::Main), ToolbarArea::Bottom);
    let main_rect = PanelState::load(&ctx, Id::new("launcher_toolbar")).unwrap().rect;
    let status_rect = PanelState::load(&ctx, Id::new("status")).unwrap().rect;
    assert!(main_rect.bottom() <= status_rect.top() + 1.0);
    assert!(main_rect.top() > 600.0);

    // Drag Instance Toolbar from Right to Left.
    let _ = drag_toolbar_grip(&ctx, &mut launcher, size, DockToolbar::Instance, pos2(40.0, 350.0), true);
    assert_eq!(launcher.preferences.toolbar_area(DockToolbar::Instance), ToolbarArea::Left);
    let inst_left = PanelState::load(&ctx, Id::new("instance_toolbar")).unwrap().rect;
    assert!(inst_left.left() <= 1.0);
    assert!((inst_left.width() - INSTANCE_TOOLBAR_WIDTH).abs() <= 1.0);

    for dest in [pos2(500.0, 35.0), pos2(500.0, 620.0)] {
        let _ = drag_toolbar_grip(&ctx, &mut launcher, size, DockToolbar::Instance, dest, true);
        assert_eq!(launcher.preferences.toolbar_area(DockToolbar::Instance), ToolbarArea::Left);
        assert_eq!(PanelState::load(&ctx, Id::new("instance_toolbar")).unwrap().rect, inst_left);
    }

    let _ = drag_toolbar_grip(&ctx, &mut launcher, size, DockToolbar::Instance, pos2(1160.0, 350.0), true);
    assert_eq!(launcher.preferences.toolbar_area(DockToolbar::Instance), ToolbarArea::Right);
    let inst_right = PanelState::load(&ctx, Id::new("instance_toolbar")).unwrap().rect;
    assert!((inst_right.right() - size.x).abs() <= 1.0);
    assert!((inst_right.width() - INSTANCE_TOOLBAR_WIDTH).abs() <= 1.0);
    let saved = Preferences::read(profile.path())?;
    assert_eq!(saved.toolbar_area(DockToolbar::Main), ToolbarArea::Bottom);
    assert_eq!(saved.toolbar_area(DockToolbar::News), ToolbarArea::Top);
    assert_eq!(saved.toolbar_area(DockToolbar::Instance), ToolbarArea::Right);
    Ok(())
}

#[test]
fn locked_toolbars_hide_handles_and_block_dragging() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    launcher.news_checked = true;
    launcher.preferences.lock_toolbars = true;
    let size = vec2(800.0, 600.0);
    let _ = setup_frame(&ctx, &mut launcher, size, vec![], false);
    for tb in DockToolbar::ALL {
        assert!(ctx.read_response(Id::new(("toolbar_grip", tb))).is_none(), "{tb:?}");
    }
    Ok(())
}

#[test]
fn toolbar_drag_clears_when_the_pointer_leaves_the_window() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    launcher.news_checked = true;
    let size = vec2(1200.0, 700.0);

    let _ = drag_toolbar_grip(&ctx, &mut launcher, size, DockToolbar::Main, pos2(500.0, 620.0), false);
    assert!(launcher.toolbar_drag.is_some());
    let _ = setup_frame(&ctx, &mut launcher, size, vec![egui::Event::PointerGone], false);
    assert!(launcher.toolbar_drag.is_none());
    assert_eq!(launcher.preferences.toolbar_area(DockToolbar::Main), ToolbarArea::Top);
    Ok(())
}

#[test]
fn saved_horizontal_instance_toolbar_placement_uses_the_right_side() -> Result<()> {
    let profile = tempfile::tempdir()?;
    let store = Store::new(profile.path().into())?;
    let instance = store.create("Test Pack", "", "1.21.1", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.select(instance.id);
    launcher.news_checked = true;
    let size = vec2(1200.0, 700.0);
    for area in [ToolbarArea::Top, ToolbarArea::Bottom] {
        launcher.preferences.instance_toolbar_area = area;
        let output = setup_frame(&ctx, &mut launcher, size, vec![], false);
        let panel = PanelState::load(&ctx, Id::new("instance_toolbar")).unwrap().rect;
        assert!((panel.right() - size.x).abs() <= 1.0);
        assert!((panel.width() - INSTANCE_TOOLBAR_WIDTH).abs() <= 1.0);
        assert!(panel.contains(setup_label(&output, "Launch").unwrap()));
    }
    Ok(())
}

#[test]
fn toolbar_pop_out_and_settle_animation_curves_and_lifecycle() -> Result<()> {
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 700.0));
    let grip = pos2(10.0, 19.0);
    let dest = pos2(540.0, 520.0);
    let base = toolbar_floating_card_size(DockToolbar::Main);

    let at_start = floating_toolbar_card_rect(screen, dest, grip, DockToolbar::Main, 0.0);
    let at_peak = floating_toolbar_card_rect(screen, dest, grip, DockToolbar::Main, 0.55);
    let at_end = floating_toolbar_card_rect(screen, dest, grip, DockToolbar::Main, 1.0);

    assert!(at_start.contains(grip), "{at_start:?}");
    assert!(at_start.width() < base.x);
    assert!(at_peak.width() > at_end.width(), "pop-out should peak past steady scale");
    assert!((at_end.width() - base.x).abs() <= 1.0);
    assert_eq!(at_end.left(), dest.x - 12.0);
    assert_eq!(at_end.center().y, dest.y - 5.0);

    let sidebar = floating_toolbar_card_rect(screen, screen.right_bottom(), grip, DockToolbar::Instance, 0.55);
    assert!(sidebar.height() > sidebar.width());
    assert!(screen.contains_rect(sidebar));
    let narrow = egui::Rect::from_min_size(screen.min, vec2(165.0, 110.0));
    let edge = floating_toolbar_card_rect(narrow, narrow.right_bottom(), grip, DockToolbar::Main, 0.55);
    assert!(narrow.contains_rect(edge));

    let profile = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    launcher.news_checked = true;
    let _ = setup_frame(&ctx, &mut launcher, screen.size(), vec![], false);
    let grip = ctx.read_response(Id::new(("toolbar_grip", DockToolbar::Main))).unwrap().rect.center();
    let dragging = drag_toolbar_grip(&ctx, &mut launcher, screen.size(), DockToolbar::Main, dest, false);
    let active_drag = launcher.toolbar_drag.as_ref().expect("active drag");
    assert_eq!(active_drag.grip_pos, grip);
    assert!(active_drag.animated_preview.is_some());
    assert!(setup_label(&dragging, "Main Toolbar").is_some());

    let landing = setup_frame(
        &ctx,
        &mut launcher,
        screen.size(),
        vec![egui::Event::PointerButton {
            pos: dest,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
        false,
    );
    assert!(launcher.toolbar_drag.is_none());
    assert!(setup_label(&landing, "Main Toolbar").is_some());
    let settle = launcher.toolbar_settle.as_mut().expect("landing animation");
    settle.started_at = Instant::now() - Duration::from_secs(1);
    let settled = setup_frame(&ctx, &mut launcher, screen.size(), vec![], false);
    assert!(launcher.toolbar_settle.is_none());
    assert!(setup_label(&settled, "Main Toolbar").is_none());

    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let moved = drag_toolbar_grip(
        &ctx,
        &mut launcher,
        screen.size(),
        DockToolbar::Instance,
        pos2(35.0, 350.0),
        true,
    );
    assert_eq!(launcher.preferences.toolbar_area(DockToolbar::Instance), ToolbarArea::Left);
    assert!(launcher.toolbar_settle.is_none());
    assert!(setup_label(&moved, "Instance Toolbar").is_none());
    Ok(())
}

#[test]
fn new_instance_loading_spinner_renders_in_footer_and_search_bar_does_not_overlap_panes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.flame_key_override = "fixture-cf-key".into();
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(740.0, 540.0));

    let find_all_in = |shapes: &[egui::epaint::ClippedShape], target: &str| -> Vec<egui::Rect> {
        let mut out = Vec::new();
        fn walk(shape: &egui::Shape, target: &str, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text.trim() == target => {
                    out.push(text.galley.rect.translate(text.pos.to_vec2()));
                }
                egui::Shape::Vec(items) => {
                    for s in items {
                        walk(s, target, out);
                    }
                }
                _ => {}
            }
        }
        for shape in shapes {
            walk(&shape.shape, target, &mut out);
        }
        out
    };
    let collect_rects = |shapes: &[egui::epaint::ClippedShape]| -> Vec<egui::Rect> {
        let mut out = Vec::new();
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(r) if r.stroke != Stroke::NONE || r.fill != Color32::TRANSPARENT => {
                    out.push(r.rect);
                }
                egui::Shape::Vec(items) => {
                    for s in items {
                        walk(s, out);
                    }
                }
                _ => {}
            }
        }
        for shape in shapes {
            walk(&shape.shape, &mut out);
        }
        out
    };

    let cases: &[(NewInstanceTab, &str)] = &[
        (NewInstanceTab::Modrinth, "Searching Modrinth…"),
        (NewInstanceTab::CurseForge, "Searching CurseForge…"),
        (NewInstanceTab::AtLauncher, "Loading ATLauncher packs…"),
        (NewInstanceTab::Ftb, "Loading FTB packs… 0"),
        (NewInstanceTab::FtbLegacy, "Loading FTB Legacy packs…"),
        (NewInstanceTab::FtbAppImport, "Finding FTB App instances…"),
        (NewInstanceTab::Technic, "Loading Technic packs…"),
    ];

    let mut failures = Vec::new();
    for &(tab, expected_status) in cases {
        launcher.open_new_instance(&ctx, String::new());
        let Some(Dialog::New(mut form)) = launcher.dialog.take() else {
            anyhow::bail!("Expected Dialog::New to open");
        };
        form.tab = tab;
        match tab {
            NewInstanceTab::Modrinth => form.modrinth.seed_loading_for_test(),
            NewInstanceTab::CurseForge => {
                form.flame.as_mut().expect("CurseForge browser").seed_loading_for_test();
            }
            NewInstanceTab::AtLauncher => form.atl.seed_loading_for_test(),
            NewInstanceTab::Ftb => form.ftb.seed_loading_for_test(),
            NewInstanceTab::FtbLegacy => form.ftb_legacy.seed_loading_for_test(),
            NewInstanceTab::FtbAppImport => form.ftb_app.seed_loading_for_test(),
            NewInstanceTab::Technic => form.technic.seed_loading_for_test(),
            _ => {}
        }

        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    launcher.new_instance(ui, &mut form, 540.0);
                });
            },
        );

        let ok_rect = find_all_in(&out.shapes, "OK")[0];
        let rects = collect_rects(&out.shapes);
        let search_hint = find_all_in(&out.shapes, "Search and filter...")[0];
        let search_box = rects
            .iter()
            .copied()
            .find(|r| r.contains(search_hint.center()) && r.height() <= 30.0 && r.width() > 150.0)
            .expect("Search input box");
        let pane_box = rects
            .iter()
            .copied()
            .filter(|r| r.left() > 140.0 && r.height() > 150.0 && r.top() > 100.0)
            .min_by(|a, b| a.top().total_cmp(&b.top()))
            .expect("List/description pane frame");

        if search_box.bottom() > pane_box.top() - 3.0 {
            failures.push(format!(
                "{}: search bar overlapped pane top (search_box={search_box:?}, pane_box={pane_box:?})",
                tab.title()
            ));
        }
        if matches!(tab, NewInstanceTab::Modrinth | NewInstanceTab::CurseForge) {
            let filter_lbl = find_all_in(&out.shapes, "Filter options")[0];
            let filter_btn = rects
                .iter()
                .copied()
                .find(|r| r.contains(filter_lbl.center()) && r.height() <= 30.0 && r.width() >= 80.0)
                .expect("Filter options button rect");
            if filter_btn.bottom() > pane_box.top() - 3.0 {
                failures.push(format!(
                    "{}: 'Filter options' overlapped pane top (filter_btn={filter_btn:?}, pane_box={pane_box:?})",
                    tab.title()
                ));
            }
        }

        let status_rects = find_all_in(&out.shapes, expected_status);
        if status_rects.len() != 1 {
            failures.push(format!(
                "{}: expected 1 footer status '{expected_status}', got {status_rects:?}",
                tab.title()
            ));
        } else {
            let status_rect = status_rects[0];
            if (status_rect.center().y - ok_rect.center().y).abs() > 4.0
                || status_rect.top() <= pane_box.bottom()
                || status_rect.right() >= ok_rect.left()
            {
                failures.push(format!(
                    "{}: status '{expected_status}' not in footer left slot (status={status_rect:?}, ok={ok_rect:?}, pane={pane_box:?})",
                    tab.title()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));

    // Verify Modrinth OK button stays pinned horizontally & vertically between Ready and Loading states.
    launcher.open_new_instance(&ctx, String::new());
    let Some(Dialog::New(mut form)) = launcher.dialog.take() else {
        anyhow::bail!("Expected Dialog::New to open");
    };
    form.tab = NewInstanceTab::Modrinth;
    form.modrinth.seed_test_state("", vec![], None);
    let ready_out = ctx.run(
        egui::RawInput { screen_rect: Some(screen), ..Default::default() },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                launcher.new_instance(ui, &mut form, 540.0);
            });
        },
    );
    let ok_ready = find_all_in(&ready_out.shapes, "OK")[0];
    assert_eq!(find_all_in(&ready_out.shapes, "No modpacks found.").len(), 1);
    assert!(find_all_in(&ready_out.shapes, "Searching Modrinth…").is_empty());

    form.modrinth.seed_loading_for_test();
    let loading_out = ctx.run(
        egui::RawInput { screen_rect: Some(screen), ..Default::default() },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                launcher.new_instance(ui, &mut form, 540.0);
            });
        },
    );
    let ok_loading = find_all_in(&loading_out.shapes, "OK")[0];
    assert!(
        (ok_ready.left() - ok_loading.left()).abs() <= 0.5
            && (ok_ready.top() - ok_loading.top()).abs() <= 0.5,
        "Footer loading status must not shift OK button: ready={ok_ready:?} loading={ok_loading:?}"
    );
    Ok(())
}

#[test]
fn browser_project_lists_paint_sharp_alternating_row_colors() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(740.0, 540.0));

    let make_pack = |id: &str, title: &str| modrinth::PackProject {
        id: id.into(),
        title: title.into(),
        description: format!("{title} description"),
        slug: Some(id.into()),
        icon_url: None,
        author: Some("tester".into()),
        body: None,
        status: None,
        issues_url: None,
        source_url: None,
        wiki_url: None,
        discord_url: None,
        client_side: None,
        server_side: None,
        donation_urls: Vec::new(),
    };

    launcher.open_new_instance(&ctx, String::new());
    let Some(Dialog::New(mut form)) = launcher.dialog.take() else {
        anyhow::bail!("Expected Dialog::New to open");
    };
    form.tab = NewInstanceTab::Modrinth;
    form.modrinth.seed_test_state(
        "",
        vec![
            make_pack("p0", "Pack Zero"),
            make_pack("p1", "Pack One"),
            make_pack("p2", "Pack Two"),
            make_pack("p3", "Pack Three"),
        ],
        None,
    );
    let mr_out = ctx.run(
        egui::RawInput { screen_rect: Some(screen), ..Default::default() },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                launcher.new_instance(ui, &mut form, 540.0);
            });
        },
    );

    let find_text_left = |shapes: &[egui::epaint::ClippedShape], label: &str| -> egui::Rect {
        let mut found = Vec::new();
        fn walk(shape: &egui::Shape, label: &str, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Text(t) if t.galley.job.text.trim() == label => {
                    out.push(t.galley.rect.translate(t.pos.to_vec2()));
                }
                egui::Shape::Vec(v) => {
                    for s in v {
                        walk(s, label, out);
                    }
                }
                _ => {}
            }
        }
        for s in shapes {
            walk(&s.shape, label, &mut found);
        }
        found.into_iter().min_by(|a, b| a.left().total_cmp(&b.left())).expect(label)
    };

    let collect_row_fills = |shapes: &[egui::epaint::ClippedShape]| -> Vec<(egui::Rect, Color32, f32)> {
        let mut out = Vec::new();
        fn walk(shape: &egui::Shape, out: &mut Vec<(egui::Rect, Color32, f32)>) {
            match shape {
                egui::Shape::Rect(r)
                    if r.rect.left() > 140.0
                        && r.rect.width() > 180.0
                        && (r.rect.height() - 58.0).abs() <= 1.0
                        && r.fill != Color32::TRANSPARENT =>
                {
                    out.push((r.rect, r.fill, r.corner_radius.nw as f32));
                }
                egui::Shape::Vec(v) => {
                    for s in v {
                        walk(s, out);
                    }
                }
                _ => {}
            }
        }
        for s in shapes {
            walk(&s.shape, &mut out);
        }
        out
    };

    let alt_bg = launcher.active_theme.active.alternate_base;
    let sel_bg = launcher.active_theme.active.highlight;
    let p0 = find_text_left(&mr_out.shapes, "Pack Zero");
    let p1 = find_text_left(&mr_out.shapes, "Pack One");
    let p2 = find_text_left(&mr_out.shapes, "Pack Two");
    let p3 = find_text_left(&mr_out.shapes, "Pack Three");
    let fills = collect_row_fills(&mr_out.shapes);

    // Row 0 is selected; rows 1 and 3 must render alternate_base with sharp (0px) corners; row 2 has base (no extra fill).
    let row0 = fills.iter().find(|(r, _, _)| r.contains(p0.center())).expect("Selected row 0 background");
    assert_eq!(row0.1, sel_bg, "Row 0 should use theme selection highlight");
    assert_eq!(row0.2, 0.0, "Modrinth selection row should have sharp corners");

    let row1 = fills.iter().find(|(r, _, _)| r.contains(p1.center())).expect("Odd row 1 must have alternate_base fill");
    assert_eq!(row1.1, alt_bg, "Row 1 should use theme alternate_base");
    assert_eq!(row1.2, 0.0, "Alternating row should have sharp corners");

    assert!(
        !fills.iter().any(|(r, _, _)| r.contains(p2.center())),
        "Even unselected row 2 should keep base pane background"
    );

    let row3 = fills.iter().find(|(r, _, _)| r.contains(p3.center())).expect("Odd row 3 must have alternate_base fill");
    assert_eq!(row3.1, alt_bg, "Row 3 should use theme alternate_base");
    assert!((row1.0.top() - row0.0.bottom()).abs() <= 0.5, "Rows must stack cleanly without vertical gap");

    // Verify ResourceBrowser also alternates filtered rows and keeps sharp corners.
    use super::resource_browser::{ProviderTab, ResourceBrowserModal, UnifiedProject};
    let res_ctx = Context::default();
    res_ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let res_theme = launcher.active_theme.clone();
    res_theme.store_in_ctx(&res_ctx);
    res_ctx.style_mut(|s| res_theme.apply_to_egui_visuals(&mut s.visuals));
    let res_screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(960.0, 620.0));
    let mut artwork = Artwork::new(&res_ctx);
    let (tx, _rx) = mpsc::channel();
    let mut res_browser = ResourceBrowserModal::new_download(
        crate::instances::resources::ResourceKind::Mods,
        root.path().join("mods"),
        "1.21.1".into(),
        Vec::new(),
        HashSet::new(),
        false,
        None,
    );
    let make_res = |id: &str, title: &str| UnifiedProject {
        provider: ProviderTab::Modrinth,
        id: id.into(),
        slug: id.into(),
        title: title.into(),
        description: format!("{title} mod"),
        author: "dev".into(),
        icon_url: None,
        website_url: Some(format!("https://modrinth.com/mod/{id}")),
    };
    res_browser.search_request = Request::Ready(());
    res_browser.submitted_query = Some(String::new());
    res_browser.projects = vec![
        make_res("m0", "Mod Zero"),
        make_res("m1", "Mod One"),
        make_res("m2", "Mod Two"),
    ];
    let mut run_res = || {
        res_ctx.run(
            egui::RawInput { screen_rect: Some(res_screen), ..Default::default() },
            |ctx| {
                let _ = res_browser.show(
                    ctx,
                    &tx,
                    &mut artwork,
                    root.path(),
                    false,
                );
            },
        )
    };
    let _ = run_res();
    let res_out = run_res();
    let m0 = find_text_left(&res_out.shapes, "Mod Zero");
    let m1 = find_text_left(&res_out.shapes, "Mod One");
    let m2 = find_text_left(&res_out.shapes, "Mod Two");
    let res_fills = collect_row_fills(&res_out.shapes);
    assert!(!res_fills.iter().any(|(r, _, _)| r.contains(m0.center())));
    let res_row1 = res_fills.iter().find(|(r, _, _)| r.contains(m1.center())).expect("Odd ResourceBrowser row 1 alternate_base");
    assert_eq!(res_row1.1, res_theme.active.alternate_base);
    assert_eq!(res_row1.2, 0.0);
    assert!(!res_fills.iter().any(|(r, _, _)| r.contains(m2.center())));

    Ok(())
}

pub(super) fn collect_all_texts(output: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
    fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(text) => {
                out.push((
                    text.galley.job.text.clone(),
                    egui::Rect::from_min_size(text.pos, text.galley.size()),
                ));
            }
            egui::Shape::Vec(items) => {
                for item in items {
                    walk(item, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for clipped in &output.shapes {
        walk(&clipped.shape, &mut out);
    }
    out
}

fn run_dialog_frame(
    ctx: &Context,
    launcher: &mut Launcher,
    size: Vec2,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    if events.is_empty() {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            },
            |ctx| {
                launcher.show_dialog(ctx);
                launcher.show_msa_login_dialog(ctx);
                launcher.show_error_dialog(ctx);
            },
        );
    }
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
            events,
            ..Default::default()
        },
        |ctx| {
            launcher.show_dialog(ctx);
            launcher.show_msa_login_dialog(ctx);
            launcher.show_error_dialog(ctx);
        },
    )
}

fn click_dialog_text(
    ctx: &Context,
    launcher: &mut Launcher,
    size: Vec2,
    label: &str,
) -> egui::FullOutput {
    let out = run_dialog_frame(ctx, launcher, size, vec![]);
    let texts = collect_all_texts(&out);
    let pos = texts
        .iter()
        .find(|(t, _)| t == label)
        .map(|(_, rect)| rect.center())
        .unwrap_or_else(|| panic!("Missing dialog text {label:?} in {texts:?}"));
    let events = |pressed| {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    };
    let _ = run_dialog_frame(ctx, launcher, size, events(true));
    let _ = run_dialog_frame(ctx, launcher, size, events(false));
    run_dialog_frame(ctx, launcher, size, vec![])
}

#[test]
fn settings_accounts_shows_add_microsoft_and_offline_and_live_msa_status() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);

    // Other tests temporarily disable the build's client ID.
    let _env = crate::build_config::EnvVarGuard::set_many(&[
        ("PRISM_MSA_CLIENT_ID", None),
        ("PRISM_MSA_BUILD_CLIENT_ID", None),
    ]);
    launcher.dialog = Some(Dialog::Settings(SettingPage::Accounts));
    let out = run_dialog_frame(&ctx, &mut launcher, vec2(720.0, 680.0), vec![]);
    let texts: Vec<String> = collect_all_texts(&out).into_iter().map(|(t, _)| t).collect();
    assert!(
        texts.iter().any(|t| t == "Add Microsoft"),
        "Expected Add Microsoft toolbar button: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "Add Offline"),
        "Expected Add Offline toolbar button to stay unlocked: {texts:?}"
    );

    // Add MSA account + profileless MSA skin cache test.
    let skin_png = image::RgbaImage::from_pixel(64, 64, image::Rgba([0, 200, 120, 255]));
    let cache_path = auth::msa_skin_cache_path(&launcher.store.root, "msa-acct-1");
    fs::create_dir_all(cache_path.parent().context("skin cache parent")?)?;
    skin_png.save(&cache_path)?;

    let msa = Account {
        id: "msa-acct-1".into(),
        account_type: auth::AccountType::Msa,
        uuid: "0123456789abcdef0123456789abcdef".into(),
        username: "MsaHero".into(),
        validity: auth::Validity::Certain,
        skin: Some(auth::AccountSkin {
            path: Some(cache_path.to_string_lossy().into_owned()),
            ..Default::default()
        }),
        ..Default::default()
    };
    auth::upsert_msa(&launcher.store.root, msa)?;

    // Profileless MSA account sharing empty UUID must still cache its face separately by account_key().
    let cache_path_2 = auth::msa_skin_cache_path(&launcher.store.root, "msa-acct-2");
    image::RgbaImage::from_pixel(64, 64, image::Rgba([220, 40, 40, 255])).save(&cache_path_2)?;
    let no_prof_a = Account {
        id: "msa-acct-1".into(),
        account_type: auth::AccountType::Msa,
        skin: Some(auth::AccountSkin {
            path: Some(cache_path.to_string_lossy().into_owned()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let no_prof_b = Account {
        id: "msa-acct-2".into(),
        account_type: auth::AccountType::Msa,
        skin: Some(auth::AccountSkin {
            path: Some(cache_path_2.to_string_lossy().into_owned()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let tex_a = launcher.artwork.account_face(&ctx, &launcher.store.root, &no_prof_a);
    let tex_b = launcher.artwork.account_face(&ctx, &launcher.store.root, &no_prof_b);
    assert!(tex_a.is_some() && tex_b.is_some() && tex_a != tex_b);

    launcher.load_accounts();
    launcher.selected_account_idx = Some(0);
    launcher.account_states.insert(
        "msa-acct-1".into(),
        AccountRuntimeState {
            state: auth::AccountState::Expired,
            error: Some("Session expired".into()),
            network_error: false,
            server_unavailable: false,
            validity: auth::Validity::None,
            in_use: true,
        },
    );

    let out = run_dialog_frame(&ctx, &mut launcher, vec2(720.0, 680.0), vec![]);
    let texts: Vec<String> = collect_all_texts(&out).into_iter().map(|(t, _)| t).collect();
    for expected in ["MSA", "Expired", "⚠ MsaHero"] {
        assert!(
            texts.iter().any(|t| t == expected),
            "Expected {expected:?} in MSA Accounts table: {texts:?}"
        );
    }

    // While in_use == true, Remove / Manage Skins / Refresh must be disabled (no modal / dialog switch).
    let _ = click_dialog_text(&ctx, &mut launcher, vec2(720.0, 680.0), "Remove");
    assert!(launcher.pending_settings_modal.is_none());
    let _ = click_dialog_text(&ctx, &mut launcher, vec2(720.0, 680.0), "Manage Skins");
    assert!(matches!(launcher.dialog, Some(Dialog::Settings(SettingPage::Accounts))));

    // Clear in_use & mark Online -> Status shows "Ready" and no warning prefix.
    if let Some(st) = launcher.account_states.get_mut("msa-acct-1") {
        st.in_use = false;
        st.state = auth::AccountState::Online;
    }
    let out = run_dialog_frame(&ctx, &mut launcher, vec2(720.0, 680.0), vec![]);
    let texts: Vec<String> = collect_all_texts(&out).into_iter().map(|(t, _)| t).collect();
    assert!(texts.iter().any(|t| t == "Ready"));
    assert!(texts.iter().any(|t| t == "MsaHero"));
    assert!(!texts.iter().any(|t| t == "⚠ MsaHero"));
    Ok(())
}

#[test]
fn settings_accounts_add_offline_without_microsoft() -> Result<()> {
    let _env = crate::build_config::EnvVarGuard::set_many(&[
        ("PRISM_MSA_CLIENT_ID", None),
        ("PRISM_MSA_BUILD_CLIENT_ID", Some("")),
    ]);
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.msa_client_id_override.clear();
    launcher.act(&ctx, Action::Accounts);

    let out = run_dialog_frame(&ctx, &mut launcher, vec2(720.0, 680.0), vec![]);
    let texts: Vec<String> = collect_all_texts(&out).into_iter().map(|(t, _)| t).collect();
    assert!(texts.iter().all(|text| text != "Add Microsoft"));
    assert!(texts.iter().any(|text| text == "Add Offline"));
    assert!(launcher.accounts.is_empty());

    let size = vec2(720.0, 680.0);
    click_dialog_text(&ctx, &mut launcher, size, "Manage Skins");
    assert!(matches!(launcher.dialog, Some(Dialog::Settings(SettingPage::Accounts))));
    click_dialog_text(&ctx, &mut launcher, size, "Add Offline");
    run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    let out = run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    assert!(setup_label(&out, "Username:").is_some());
    run_dialog_frame(&ctx, &mut launcher, size, vec![egui::Event::Paste("bad name".into())]);
    assert!(launcher.offline_name_input.is_empty());
    run_dialog_frame(&ctx, &mut launcher, size, vec![egui::Event::Text("LocalPlayer".into())]);
    let output = run_dialog_frame(&ctx, &mut launcher, size, vec![]);
    let pos = collect_all_texts(&output).into_iter().rev().find(|(label,_)| label=="OK").unwrap().1.center();
    for pressed in [true,false] {
        run_dialog_frame(&ctx,&mut launcher,size,vec![egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {pos, pressed, button:egui::PointerButton::Primary,modifiers:Default::default()}]);
    }

    let accounts = auth::accounts(root.path())?;
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].username, "LocalPlayer");
    assert_eq!(accounts[0].account_type, auth::AccountType::Offline);
    assert_eq!(launcher.preferences.active_account, accounts[0].uuid);
    assert!(launcher.msa_login.is_none());
    launcher.request_close_dialog(&ctx);
    let reopened = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
    assert_eq!(reopened.accounts.len(), 1);
    assert_eq!(reopened.preferences.active_account, accounts[0].uuid);
    assert!(reopened.has_launch_account());
    assert!(!reopened.has_minecraft_owner());
    Ok(())
}

#[test]
fn settings_accounts_add_microsoft_uses_default_client_id_out_of_the_box() -> Result<()> {
    let srv = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = srv.local_addr()?.port();
    drop(srv);
    let dc_url = format!("http://127.0.0.1:{port}/devicecode");
    let tok_url = format!("http://127.0.0.1:{port}/token");
    let _env = crate::build_config::EnvVarGuard::set_many(&[
        ("PRISM_MSA_CLIENT_ID", None),
        ("PRISM_MSA_BUILD_CLIENT_ID", None),
        ("PRISM_MSA_DEVICECODE_URL", Some(dc_url.as_str())),
        ("PRISM_MSA_TOKEN_URL", Some(tok_url.as_str())),
    ]);
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.msa_client_id_override.clear();
    launcher.dialog = Some(Dialog::Settings(SettingPage::Accounts));

    let _ = click_dialog_text(&ctx, &mut launcher, vec2(720.0, 680.0), "Add Microsoft");
    assert!(
        launcher.msa_login.is_some(),
        "Expected Add Microsoft to open MSALoginDialog using default Client ID"
    );
    assert!(
        launcher.pending_settings_modal.is_none(),
        "Expected no missing Client ID modal when using built-in default"
    );
    if let Some(mut login) = launcher.msa_login.take() {
        login.cancel();
    }
    Ok(())
}

#[test]
fn setup_wizard_account_page_offers_microsoft_and_offline_and_qr_login() -> Result<()> {
    let _env = crate::build_config::EnvVarGuard::set_many(&[
        ("PRISM_MSA_CLIENT_ID", None),
        ("PRISM_MSA_BUILD_CLIENT_ID", Some("")),
    ]);
    let profile = tempfile::tempdir()?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
    launcher.news_checked = true;
    launcher.init_setup_wizard_for_startup(&ctx);

    let _ = setup_click(&ctx, &mut launcher, "Next >");
    let _ = setup_click(&ctx, &mut launcher, "Next >");
    let out = setup_click(&ctx, &mut launcher, "Next >");
    assert!(setup_label(&out, "Account").is_some());
    assert!(setup_label(&out, "Add Microsoft account").is_some());
    assert!(setup_label(&out, "Add Offline account").is_some());
    assert!(setup_label(&out, "Finish").is_some());

    // Without Client ID configured, clicking Add Microsoft account expands inline UUID entry cleanly.
    let out = setup_click(&ctx, &mut launcher, "Add Microsoft account");
    assert!(launcher.msa_login.is_none());
    let texts: Vec<String> = collect_all_texts(&out).into_iter().map(|(t, _)| t).collect();
    assert!(
        texts.iter().any(|t| t.contains("Client ID")),
        "Expected inline Client ID entry in Setup Wizard: {texts:?}"
    );
    assert!(setup_label(&out, "Add Offline account").is_some());

    // Once Client ID is set, clicking Add Microsoft account opens full dual Browser + QR login dialog.
    launcher.preferences.msa_client_id_override = "11111111-2222-4333-8444-555555555555".into();
    let out = setup_click(&ctx, &mut launcher, "Add Microsoft account");
    assert!(launcher.msa_login.is_some());
    assert!(setup_label(&out, "Add Offline account").is_none());
    assert_eq!(
        launcher.msa_login.as_ref().map(|d| d.origin),
        Some(msa_login_dialog::MsaLoginContext::SetupWizard)
    );
    launcher
        .tx
        .send(Event::MsaLoginProgress {
            branch_id: 2,
            progress: crate::system::msa::MsaProgress::DeviceCodeReady {
                verification_uri: "https://www.microsoft.com/link".into(),
                user_code: "WIZR-9999".into(),
                expires_in: 900,
            },
        })
        .ok();
    launcher.events(&ctx);
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(620.0, 660.0))),
            ..Default::default()
        },
        |ctx| {
            launcher.show_msa_login_dialog(ctx);
        },
    );
    let texts: Vec<String> = collect_all_texts(&out).into_iter().map(|(t, _)| t).collect();
    assert!(texts.iter().any(|t| t == "Add Microsoft Account"));
    assert!(texts.iter().any(|t| t == "Or"));
    assert!(texts.iter().any(|t| t == "WIZR-9999"));
    assert!(texts.iter().any(|t| t == "Cancel"));
    Ok(())
}

#[test]
fn modified_launch_shortcuts_take_precedence_and_gate_demo_by_version() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let modern = store.create("Demo fixture", "", "1.3.1", "default")?;
    let legacy = store.create("Legacy fixture", "", "1.2.5", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.test_seed_minecraft_owner();
    let press_demo = |launcher: &mut Launcher| {
        let modifiers = egui::Modifiers::COMMAND | egui::Modifiers::ALT;
        let input = egui::RawInput {
            modifiers,
            events: vec![egui::Event::Key {
                key: egui::Key::O,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| launcher.shortcuts(ctx));
    };

    launcher.select(modern.id.clone());
    press_demo(&mut launcher);
    assert!(matches!(&launcher.dialog, Some(Dialog::Demo(instance, _)) if instance.id == modern.id));
    launcher.dialog = None;

    launcher.select(legacy.id);
    press_demo(&mut launcher);
    assert!(launcher.dialog.is_none());
    Ok(())
}

#[test]
fn launch_msa_preflight_handles_reauth_offline_fallback_and_demo_gating() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("MSA Preflight Pack", "", "1.21.1", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);

    let msa = Account {
        id: "msa-preflight".into(),
        account_type: auth::AccountType::Msa,
        uuid: "0123456789abcdef0123456789abcdef".into(),
        username: "PreflightHero".into(),
        msa_client_id: "11111111-2222-4333-8444-555555555555".into(),
        msa_token: Some(auth::StoredToken {
            token: "msa-tok".into(),
            refresh_token: "ref-tok".into(),
            not_after: i64::MAX / 2,
            ..Default::default()
        }),
        yggdrasil_token: Some(auth::StoredToken {
            token: "mc-tok".into(),
            not_after: i64::MAX / 2,
            ..Default::default()
        }),
        entitlement: auth::MinecraftEntitlement {
            owns_minecraft: true,
            can_play_minecraft: true,
            validity: auth::Validity::Certain,
        },
        validity: auth::Validity::Certain,
        ..Default::default()
    };
    auth::upsert_msa(&launcher.store.root, msa)?;
    launcher.load_accounts();
    launcher.set_active_account("msa-preflight".into());

    // 1. Offline MSA account -> Normal launch opens ChooseOfflineNameDialog cleanly.
    let target = Some(LaunchTarget::Server("localhost:25565".into()));
    launcher.preferences.last_offline_player_name = "Remembered".into();
    launcher.account_states.insert(
        "msa-preflight".into(),
        AccountRuntimeState {
            state: auth::AccountState::Offline,
            error: Some("Network offline".into()),
            network_error: true,
            server_unavailable: false,
            validity: auth::Validity::Certain,
            in_use: false,
        },
    );
    let account = launcher.accounts[0].clone();
    let offline = launcher.account_states[account.account_key()].clone();
    assert!(!launcher.finish_msa_launch_checks(&ctx, instance.clone(), target.clone(), &account, &offline));
    assert!(
        matches!(&launcher.dialog, Some(Dialog::ChooseOfflineName(draft))
            if draft.name == "Remembered" && draft.reason == OfflineLaunchReason::ConnectionLost
                && draft.account_key.as_deref() == Some(account.account_key())
                && matches!(&draft.target, Some(LaunchTarget::Server(address)) if address == "localhost:25565")),
        "Expected ChooseOfflineName dialog on Offline MSA normal launch"
    );
    let outage = AccountRuntimeState { server_unavailable: true, ..offline };
    assert!(!launcher.finish_msa_launch_checks(&ctx, instance.clone(), target.clone(), &account, &outage));
    assert!(matches!(&launcher.dialog, Some(Dialog::ChooseOfflineName(draft))
        if draft.reason == OfflineLaunchReason::AuthenticationUnavailable));
    let resolved = launcher.resolve_launch_account(Some(account.account_key()), LaunchSessionMode::Offline(Some("Remembered".into())))?;
    assert!(matches!(resolved, Some(ResolvedLaunchAccount::Stored { uuid, offline_name: Some(name) })
        if uuid == account.account_key() && name == "Remembered"));
    launcher.dialog = None;

    // 2. Expired / Errored MSA account -> prompts re-auth MessageBox.
    launcher.account_states.insert(
        "msa-preflight".into(),
        AccountRuntimeState {
            state: auth::AccountState::Expired,
            error: Some("Token expired".into()),
            network_error: false,
            server_unavailable: false,
            validity: auth::Validity::None,
            in_use: false,
        },
    );
    launcher.launch_with_target(&ctx, instance.clone(), None, None);
    assert!(
        matches!(
            &launcher.dialog,
            Some(Dialog::Message(q)) if q.spec.title.contains("Re-Auth") || q.spec.title.contains("Expired") || matches!(q.continuation, MessageContinuation::ReauthMsaAndLaunch(_))
        ),
        "Expected re-auth prompt on Expired MSA launch"
    );
    launcher.dialog = None;

    // 3. Explicit Launch Offline on Online MSA account opens ChooseOfflineNameDialog cleanly.
    launcher.account_states.insert(
        "msa-preflight".into(),
        AccountRuntimeState {
            state: auth::AccountState::Online,
            error: None,
            network_error: false,
            server_unavailable: false,
            validity: auth::Validity::Certain,
            in_use: false,
        },
    );
    launcher.launch_offline(&ctx, instance.clone());
    assert!(
        matches!(&launcher.dialog, Some(Dialog::ChooseOfflineName(draft))
            if draft.reason == OfflineLaunchReason::Explicit && draft.name == "Remembered"),
        "Expected ChooseOfflineName dialog on Launch Offline with MSA account"
    );
    launcher.dialog = None;

    // 4. Online MSA account with verified !owns_minecraft -> offers Demo mode.
    let mut no_game = launcher.accounts[0].clone();
    no_game.entitlement = auth::MinecraftEntitlement {
        owns_minecraft: false,
        can_play_minecraft: false,
        validity: auth::Validity::Certain,
    };
    no_game.uuid.clear();
    no_game.username.clear();
    auth::upsert_msa(&launcher.store.root, no_game)?;
    launcher.load_accounts();
    launcher.account_states.insert(
        "msa-preflight".into(),
        AccountRuntimeState {
            state: auth::AccountState::Online,
            error: None,
            network_error: false,
            server_unavailable: false,
            validity: auth::Validity::Certain,
            in_use: false,
        },
    );
    launcher.launch_with_target(&ctx, instance.clone(), target, None);
    let Some(Dialog::Message(q)) = launcher.dialog.take() else { anyhow::bail!("Expected No Accounts") };
    let MessageContinuation::NoAccounts(request) = q.continuation else { anyhow::bail!("Expected account prompt") };
    launcher.continue_account_launch(&ctx, *request);
    assert!(
        matches!(
            &launcher.dialog,
            Some(Dialog::Message(q)) if matches!(&q.continuation,
                MessageContinuation::OfferDemoLaunch(_, Some(LaunchTarget::Server(address))) if address == "localhost:25565")
        ),
        "Expected Demo offer prompt when !owns_minecraft"
    );
    launcher.dialog = None;

    // 5. Owns Minecraft + !has_profile() -> opens ProfileSetupDialog.
    let mut no_prof = launcher.accounts[0].clone();
    no_prof.entitlement = auth::MinecraftEntitlement {
        owns_minecraft: true,
        can_play_minecraft: true,
        validity: auth::Validity::Certain,
    };
    auth::upsert_msa(&launcher.store.root, no_prof)?;
    launcher.load_accounts();
    launcher.account_states.insert(
        "msa-preflight".into(),
        AccountRuntimeState {
            state: auth::AccountState::Online,
            error: None,
            network_error: false,
            server_unavailable: false,
            validity: auth::Validity::Certain,
            in_use: false,
        },
    );
    launcher.launch_with_target(&ctx, instance.clone(), None, None);
    assert!(
        matches!(launcher.dialog, Some(Dialog::ProfileSetup(_))),
        "Expected ProfileSetup dialog when owns_minecraft && !has_profile()"
    );
    launcher.dialog = None;

    // 6. The worker claims the account after preparation and releases it on exit.
    seed_preparing_launch(&mut launcher, &ctx, &instance);
    assert!(!launcher.account_in_use(&launcher.accounts[0]));
    let (reply, answer) = mpsc::channel();
    launcher.tx.send(Event::ClaimLaunchAccount {
        worker_id: instance.id.clone(),
        key: "msa-preflight".into(),
        reply,
    })?;
    launcher.events(&ctx);
    assert!(answer.try_recv()?);
    assert!(launcher.account_in_use(&launcher.accounts[0]));
    launcher.tx.send(Event::Exited(instance.id, Ok(())))?;
    launcher.events(&ctx);
    assert!(
        !launcher.account_in_use(&launcher.accounts[0]),
        "Expected in_use released on Event::Exited"
    );
    Ok(())
}

#[test]
fn msa_skin_dialog_performs_differential_sync_and_preserves_gallery() -> Result<()> {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let base = format!("http://{addr}");
    let base_srv = base.clone();

    let put_cape_hits = Arc::new(AtomicUsize::new(0));
    let post_skin_hits = Arc::new(AtomicUsize::new(0));
    let delete_skin_hits = Arc::new(AtomicUsize::new(0));
    let put_cape_hits_s = put_cape_hits.clone();
    let post_skin_hits_s = post_skin_hits.clone();
    let delete_skin_hits_s = delete_skin_hits.clone();

    let skin_png_bytes = {
        let mut buf = Vec::new();
        let img = image::RgbaImage::from_pixel(64, 64, image::Rgba([20, 140, 200, 255]));
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)?;
        buf
    };
    let cape_png_bytes = {
        let mut buf = Vec::new();
        let img = image::RgbaImage::from_pixel(64, 32, image::Rgba([200, 50, 50, 255]));
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)?;
        buf
    };

    let _server = thread::spawn(move || {
        let mut active_cape = String::new();
        let mut active_variant = "CLASSIC".to_owned();
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut req_buf = [0u8; 32768];
            let n = stream.read(&mut req_buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&req_buf[..n]);
            let first = req.lines().next().unwrap_or("");
            let (status, ctype, body): (&str, &str, Vec<u8>) = if first
                .starts_with("PUT /minecraft/profile/capes/active")
            {
                put_cape_hits_s.fetch_add(1, Ordering::Relaxed);
                active_cape = "cape-migrator".into();
                ("200 OK", "application/json", b"{}".to_vec())
            } else if first.starts_with("DELETE /minecraft/profile/capes/active") {
                active_cape.clear();
                ("200 OK", "application/json", b"{}".to_vec())
            } else if first.starts_with("POST /minecraft/profile/skins") {
                post_skin_hits_s.fetch_add(1, Ordering::Relaxed);
                active_variant = "SLIM".into();
                ("200 OK", "application/json", b"{}".to_vec())
            } else if first.starts_with("DELETE /minecraft/profile/skins/active") {
                delete_skin_hits_s.fetch_add(1, Ordering::Relaxed);
                ("200 OK", "application/json", b"{}".to_vec())
            } else if first.starts_with("GET /minecraft/profile ") {
                let cape_state = if active_cape == "cape-migrator" {
                    "ACTIVE"
                } else {
                    "INACTIVE"
                };
                (
                    "200 OK",
                    "application/json",
                    format!(
                        r#"{{"id":"0123456789abcdef0123456789abcdef","name":"SkinHero","skins":[{{"id":"s1","state":"ACTIVE","url":"{base_srv}/skin.png","variant":"{active_variant}"}}],"capes":[{{"id":"cape-migrator","state":"{cape_state}","url":"{base_srv}/cape.png","alias":"Migrator"}}]}}"#
                    )
                    .into_bytes(),
                )
            } else if first.starts_with("GET /skin.png ") {
                ("200 OK", "image/png", skin_png_bytes.clone())
            } else if first.starts_with("GET /cape.png ") {
                ("200 OK", "image/png", cape_png_bytes.clone())
            } else {
                ("404 Not Found", "application/json", b"{}".to_vec())
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.write_all(&body);
        }
    });

    let profile_url = format!("{base}/minecraft/profile");
    let _guard = crate::build_config::EnvVarGuard::set("PRISM_MC_PROFILE_URL", &profile_url);
    let _http_guard = crate::system::http::test_config_guard();

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.proxy_type = "None".into();
    launcher.apply_http_config();

    let cache_path = auth::msa_skin_cache_path(&launcher.store.root, "msa-skin-1");
    fs::create_dir_all(cache_path.parent().context("msa skin cache parent")?)?;
    image::RgbaImage::from_pixel(64, 64, image::Rgba([20, 140, 200, 255])).save(&cache_path)?;

    let msa = Account {
        id: "msa-skin-1".into(),
        account_type: auth::AccountType::Msa,
        uuid: "0123456789abcdef0123456789abcdef".into(),
        username: "SkinHero".into(),
        validity: auth::Validity::Certain,
        yggdrasil_token: Some(auth::StoredToken {
            token: "mc-tok".into(),
            not_after: i64::MAX / 2,
            ..Default::default()
        }),
        skin: Some(auth::AccountSkin {
            model: "CLASSIC".into(),
            url: format!("{base}/skin.png"),
            cape_id: String::new(),
            path: Some(cache_path.to_string_lossy().into_owned()),
            ..Default::default()
        }),
        capes: vec![auth::AccountCape {
            id: "cape-migrator".into(),
            alias: "Migrator".into(),
            url: format!("{base}/cape.png"),
            path: String::new(),
        }],
        ..Default::default()
    };
    auth::upsert_msa(&launcher.store.root, msa)?;
    launcher.load_accounts();

    // 1. Opening Manage Skins loads virtual active skin from .msa_cache without polluting SkinList gallery.
    launcher.open_skin_manager(&ctx, Some("msa-skin-1".into()), false);
    let cape_wait = Instant::now() + Duration::from_secs(3);
    while Instant::now() < cape_wait && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    let Some(Dialog::Skins(state)) = &launcher.dialog else {
        anyhow::bail!("Expected SkinManage dialog open");
    };
    assert_eq!(state.account_key.as_deref(), Some("msa-skin-1"));
    assert!(
        state.list.skins.is_empty(),
        "MSA cache skin must NOT appear in top-level SkinList gallery"
    );
    assert!(
        state.virtual_active_skin.is_some(),
        "Expected virtual active skin loaded from .msa_cache"
    );

    // 2. Clicking OK with zero edits triggers zero HTTP calls.
    let _ = click_dialog_text(&ctx, &mut launcher, vec2(1020.0, 760.0), "OK");
    assert!(launcher.dialog.is_none());
    assert_eq!(put_cape_hits.load(Ordering::Relaxed), 0);
    assert_eq!(post_skin_hits.load(Ordering::Relaxed), 0);
    assert_eq!(delete_skin_hits.load(Ordering::Relaxed), 0);

    // 3. Re-open, change cape ONLY -> sends PUT /capes/active only (no skin upload).
    launcher.open_skin_manager(&ctx, Some("msa-skin-1".into()), false);
    if let Some(Dialog::Skins(state)) = &mut launcher.dialog
        && let Some(virt) = &mut state.virtual_active_skin
    {
        virt.cape_id = "cape-migrator".into();
    }
    let _ = click_dialog_text(&ctx, &mut launcher, vec2(1020.0, 760.0), "OK");
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.dialog.is_some() {
        launcher.events(&ctx);
        let _ = run_dialog_frame(&ctx, &mut launcher, vec2(1020.0, 760.0), vec![]);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.dialog.is_none());
    assert_eq!(put_cape_hits.load(Ordering::Relaxed), 1);
    assert_eq!(post_skin_hits.load(Ordering::Relaxed), 0);

    // 4. Add a gallery skin, select it with Slim model, OK -> uploads skin PNG.
    let custom_skin = launcher.store.root.join("skins").join("Custom.png");
    image::RgbaImage::from_pixel(64, 64, image::Rgba([90, 90, 210, 255])).save(&custom_skin)?;
    launcher.open_skin_manager(&ctx, Some("msa-skin-1".into()), false);
    if let Some(Dialog::Skins(state)) = &mut launcher.dialog {
        state.select_skin("Custom".into());
        if let Some(skin) = state.list.get_mut("Custom") {
            skin.set_model(crate::skins::model::SkinArmModel::Slim);
        }
    }
    let _ = click_dialog_text(&ctx, &mut launcher, vec2(1020.0, 760.0), "OK");
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.dialog.is_some() {
        launcher.events(&ctx);
        let _ = run_dialog_frame(&ctx, &mut launcher, vec2(1020.0, 760.0), vec![]);
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(post_skin_hits.load(Ordering::Relaxed), 1);

    // 5. Reset Skin -> DELETE /minecraft/profile/skins/active.
    launcher.open_skin_manager(&ctx, Some("msa-skin-1".into()), false);
    let _ = click_dialog_text(&ctx, &mut launcher, vec2(1020.0, 760.0), "Reset Skin");
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.dialog.is_some() {
        launcher.events(&ctx);
        let _ = run_dialog_frame(&ctx, &mut launcher, vec2(1020.0, 760.0), vec![]);
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(delete_skin_hits.load(Ordering::Relaxed), 1);
    let cape_file = launcher
        .store
        .root
        .join("skins")
        .join("capes")
        .join("cape-migrator.png");
    let cape_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < cape_deadline && !cape_file.is_file() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        cape_file.is_file(),
        "Expected lazy cape image cached to skins/capes/cape-migrator.png"
    );

    // 6. Offline account continues saving locally with zero HTTP requests.
    let offline = auth::add_offline(&launcher.store.root, "LocalHero")?;
    launcher.load_accounts();
    launcher.open_skin_manager(&ctx, Some(offline.account_key().to_owned()), false);
    if let Some(Dialog::Skins(state)) = &mut launcher.dialog {
        state.select_skin("Custom".into());
    }
    let _ = click_dialog_text(&ctx, &mut launcher, vec2(1020.0, 760.0), "OK");
    assert!(launcher.dialog.is_none());
    assert_eq!(post_skin_hits.load(Ordering::Relaxed), 1);
    let updated_off = auth::accounts(&launcher.store.root)?
        .into_iter()
        .find(|a| a.matches_key(offline.account_key()))
        .context("updated offline account")?;
    assert_eq!(updated_off.skin.as_ref().map(|s| s.name.as_str()), Some("Custom"));
    Ok(())
}

#[test]
fn msa_review_regressions_preflight_tokens_keys_and_gating() -> Result<()> {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let base = format!("http://{addr}");
    let base_srv = base.clone();

    let put_cape_hits = Arc::new(AtomicUsize::new(0));
    let post_skin_hits = Arc::new(AtomicUsize::new(0));
    let put_cape_hits_s = put_cape_hits.clone();
    let post_skin_hits_s = post_skin_hits.clone();
    let (hold_tx, hold_rx) = std::sync::mpsc::channel::<()>();

    let cape_png_bytes = {
        let mut buf = Vec::new();
        let img = image::RgbaImage::from_pixel(64, 32, image::Rgba([200, 50, 50, 255]));
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)?;
        buf
    };

    let _server = thread::spawn(move || {
        let mut active_cape = String::new();
        while let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut req_buf = [0u8; 32768];
            let n = stream.read(&mut req_buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&req_buf[..n]);
            let first = req.lines().next().unwrap_or("");
            let (status, ctype, body): (&str, &str, Vec<u8>) = if first
                .starts_with("PUT /minecraft/profile/capes/active")
            {
                put_cape_hits_s.fetch_add(1, Ordering::Relaxed);
                active_cape = "cape-migrator".into();
                ("200 OK", "application/json", b"{}".to_vec())
            } else if first.starts_with("DELETE /minecraft/profile/capes/active") {
                let _ = hold_rx.recv_timeout(Duration::from_secs(3));
                ("500 Internal Server Error", "application/json", b"{}".to_vec())
            } else if first.starts_with("POST /minecraft/profile/skins") {
                post_skin_hits_s.fetch_add(1, Ordering::Relaxed);
                ("200 OK", "application/json", b"{}".to_vec())
            } else if first.starts_with("GET /minecraft/profile ") {
                let cape_state = if active_cape == "cape-migrator" {
                    "ACTIVE"
                } else {
                    "INACTIVE"
                };
                (
                    "200 OK",
                    "application/json",
                    format!(
                        r#"{{"id":"0123456789abcdef0123456789abcdef","name":"SkinHero","skins":[],"capes":[{{"id":"cape-migrator","state":"{cape_state}","url":"{base_srv}/cape.png","alias":"Migrator"}}]}}"#
                    )
                    .into_bytes(),
                )
            } else if first.starts_with("GET /cape.png ") {
                ("200 OK", "image/png", cape_png_bytes.clone())
            } else {
                ("404 Not Found", "application/json", b"{}".to_vec())
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.write_all(&body);
        }
    });

    let profile_url = format!("{base}/minecraft/profile");
    let _env = crate::build_config::EnvVarGuard::set_many(&[
        ("PRISM_MSA_CLIENT_ID", None),
        ("PRISM_MSA_BUILD_CLIENT_ID", Some("")),
        ("PRISM_MC_PROFILE_URL", Some(profile_url.as_str())),
    ]);
    let _http_guard = crate::system::http::test_config_guard();

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Regression Pack", "", "1.21.1", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.proxy_type = "None".into();
    launcher.preferences.msa_client_id_override.clear();
    launcher.apply_http_config();

    // 1. Unset MSA Client ID + Validity::Assumed / AccountState::Unchecked refuses unauthenticated
    //    online launch, marks Disabled, and prompts OpenServicesSettings.
    let msa = Account {
        id: "msa-reg-1".into(),
        account_type: auth::AccountType::Msa,
        uuid: "0123456789abcdef0123456789abcdef".into(),
        username: "RegHero".into(),
        msa_client_id: String::new(),
        msa_token: Some(auth::StoredToken {
            token: "msa-tok".into(),
            refresh_token: "msa-ref".into(),
            not_after: i64::MAX / 2,
            ..Default::default()
        }),
        yggdrasil_token: Some(auth::StoredToken {
            token: "mc-tok".into(),
            not_after: i64::MAX / 2,
            ..Default::default()
        }),
        entitlement: auth::MinecraftEntitlement {
            owns_minecraft: true,
            can_play_minecraft: true,
            validity: auth::Validity::Certain,
        },
        validity: auth::Validity::Assumed,
        capes: vec![auth::AccountCape {
            id: "cape-migrator".into(),
            alias: "Migrator".into(),
            url: format!("{base}/cape.png"),
            path: String::new(),
        }],
        ..Default::default()
    };
    auth::upsert_msa(&launcher.store.root, msa)?;
    let no_prof = Account {
        id: "msa-noprof-2".into(),
        account_type: auth::AccountType::Msa,
        uuid: String::new(),
        username: String::new(),
        msa_client_id: "11111111-2222-4333-8444-555555555555".into(),
        validity: auth::Validity::Certain,
        ..Default::default()
    };
    auth::upsert_msa(&launcher.store.root, no_prof)?;
    let offline = auth::add_offline(&launcher.store.root, "LocalOff")?;
    launcher.load_accounts();
    launcher.set_active_account("msa-reg-1".into());
    launcher.account_states.insert(
        "msa-reg-1".into(),
        AccountRuntimeState {
            state: auth::AccountState::Unchecked,
            error: None,
            network_error: false,
            server_unavailable: false,
            validity: auth::Validity::Assumed,
            in_use: false,
        },
    );

    launcher.launch_with_target(&ctx, instance.clone(), None, None);
    assert!(
        launcher.launcher_cancel.is_none(),
        "Online launch must not proceed with Assumed validity and missing Client ID"
    );
    assert_eq!(
        launcher.account_states.get("msa-reg-1").map(|s| s.state),
        Some(auth::AccountState::Disabled)
    );
    assert!(
        matches!(
            &launcher.dialog,
            Some(Dialog::Message(q)) if matches!(q.continuation, MessageContinuation::OpenServicesSettings)
        ),
        "Expected OpenServicesSettings prompt on unconfigured MSA launch"
    );
    launcher.dialog = None;

    // 2. Empty/whitespace Offline launch override on an MSA account opens ChooseOfflineNameDialog.
    launcher.test_seed_minecraft_owner();
    launcher.launch_with_mode(
        &ctx,
        instance,
        None,
        None,
        LaunchSessionMode::Offline(Some("   ".into())),
    );
    assert!(
        matches!(launcher.dialog, Some(Dialog::ChooseOfflineName(_))),
        "Expected ChooseOfflineNameDialog for blank Offline launch on MSA account"
    );
    assert!(launcher.launcher_cancel.is_none());
    launcher.dialog = None;

    // 3. Ctrl+<n> on profileless MSA keeps active_account == account_key();
    //    Settings -> Accounts disables "Refresh" for Offline accounts and disables
    //    "Manage Skins" when no row is selected while the active account is in_use.
    let idx_noprof = launcher
        .accounts
        .iter()
        .position(|a| a.matches_key("msa-noprof-2"))
        .context("msa-noprof-2 index")?;
    let shortcut_key = [
        egui::Key::Num1,
        egui::Key::Num2,
        egui::Key::Num3,
        egui::Key::Num4,
        egui::Key::Num5,
        egui::Key::Num6,
        egui::Key::Num7,
        egui::Key::Num8,
        egui::Key::Num9,
    ]
    .get(idx_noprof)
    .copied()
    .context("shortcut key slot")?;
    let key_events = vec![egui::Event::Key {
        key: shortcut_key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    }];
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            events: key_events,
            ..Default::default()
        },
        |ctx| {
            launcher.shortcuts(ctx);
        },
    );
    assert_eq!(launcher.preferences.active_account, "msa-noprof-2");
    launcher.set_active_account("msa-reg-1".into());

    launcher.dialog = Some(Dialog::Settings(SettingPage::Accounts));
    let off_idx = launcher
        .accounts
        .iter()
        .position(|a| a.matches_key(offline.account_key()))
        .context("offline index")?;
    launcher.selected_account_idx = Some(off_idx);
    let out = click_dialog_text(&ctx, &mut launcher, vec2(720.0, 680.0), "Refresh");
    let texts: Vec<String> = collect_all_texts(&out).into_iter().map(|(t, _)| t).collect();
    assert!(!texts.iter().any(|t| t == "Working"));
    assert_ne!(
        launcher
            .account_states
            .get(offline.account_key())
            .map(|s| s.state),
        Some(auth::AccountState::Working)
    );

    launcher.selected_account_idx = None;
    if let Some(st) = launcher.account_states.get_mut("msa-reg-1") {
        st.in_use = true;
    }
    let _ = click_dialog_text(&ctx, &mut launcher, vec2(720.0, 680.0), "Manage Skins");
    assert!(
        matches!(launcher.dialog, Some(Dialog::Settings(SettingPage::Accounts))),
        "Manage Skins must remain disabled when no row is selected and active account is in_use"
    );
    if let Some(st) = launcher.account_states.get_mut("msa-reg-1") {
        st.in_use = false;
    }
    launcher.dialog = None;

    // 4. Skin dialog on MSA with selected_key == None supports cape-only edits and differential sync.
    launcher.preferences.msa_client_id_override = "11111111-2222-4333-8444-555555555555".into();
    launcher.open_skin_manager(&ctx, Some("msa-reg-1".into()), false);
    let cape_wait = Instant::now() + Duration::from_secs(3);
    while Instant::now() < cape_wait && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    if let Some(Dialog::Skins(state)) = &mut launcher.dialog {
        assert!(state.selected_key.is_none());
        assert!(state.virtual_active_skin.is_none());
        state.pending_cape_id = "cape-migrator".into();
    } else {
        anyhow::bail!("Expected SkinManage dialog open");
    }
    let _ = click_dialog_text(&ctx, &mut launcher, vec2(1020.0, 760.0), "OK");
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.dialog.is_some() {
        launcher.events(&ctx);
        let _ = run_dialog_frame(&ctx, &mut launcher, vec2(1020.0, 760.0), vec![]);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.dialog.is_none());
    assert_eq!(put_cape_hits.load(Ordering::Relaxed), 1);
    assert_eq!(post_skin_hits.load(Ordering::Relaxed), 0);

    // 5. Hard failure in Event::MsaSkinSynced clears tokens on disk, marks Expired, and preserves in_use.
    launcher.open_skin_manager(&ctx, Some("msa-reg-1".into()), false);
    if let Some(Dialog::Skins(state)) = &mut launcher.dialog {
        state.pending_cape_id.clear();
    }
    let _ = click_dialog_text(&ctx, &mut launcher, vec2(1020.0, 760.0), "OK");
    let req_id = match &launcher.dialog {
        Some(Dialog::Skins(state)) => state
            .busy_request
            .as_ref()
            .map(|(id, _)| *id)
            .context("expected active busy_request on cape clear")?,
        _ => anyhow::bail!("Expected SkinManage dialog waiting on sync"),
    };
    if let Some(st) = launcher.account_states.get_mut("msa-reg-1") {
        st.in_use = true;
    }
    launcher
        .tx
        .send(Event::MsaSkinSynced {
            request_id: req_id,
            result: Err(crate::system::msa::MsaSkinSyncError {
                message: "Auth revoked".into(),
                hard_failure: true,
                network_error: false,
                server_unavailable: false,
            }),
        })
        .ok();
    launcher.events(&ctx);
    let runtime = launcher
        .account_states
        .get("msa-reg-1")
        .context("runtime state after hard skin sync failure")?;
    assert_eq!(runtime.state, auth::AccountState::Expired);
    assert!(runtime.in_use, "Hard sync failure must preserve in_use flag");
    let persisted = auth::accounts(&launcher.store.root)?
        .into_iter()
        .find(|a| a.matches_key("msa-reg-1"))
        .context("persisted msa-reg-1")?;
    assert_eq!(persisted.validity, auth::Validity::None);
    assert!(
        persisted
            .msa_token
            .as_ref()
            .is_none_or(|t| t.refresh_token.is_empty()),
        "Hard skin sync failure must clear persisted refresh token"
    );

    let _ = hold_tx.send(());
    Ok(())
}

#[test]
fn active_progress_preserves_and_disables_settings_and_edit_resource_modals() -> Result<()> {
    use super::resource_browser::{
        PendingResourceUpdate, ProviderTab, ResourceBrowserModal, ResourceUpdateDialog,
        ResourceUpdateReport, UnifiedVersion,
    };

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let _instance = store.create("Modded Fixture", "", "1.21.1", "default")?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    launcher.preferences.detach_dialogs = false;
    launcher.preferences.hide_status = false;

    let run_shell = |launcher: &mut Launcher, size: Vec2, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        )
    };
    let click_at = |launcher: &mut Launcher, size: Vec2, pos: Pos2| {
        let press = |pressed| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let _ = run_shell(launcher, size, press(true));
        let _ = run_shell(launcher, size, press(false));
        run_shell(launcher, size, vec![])
    };

    // 1. Settings open + active_progress open -> Settings preserved & disabled, ProgressDialog on top.
    launcher.settings_backup = Some(launcher.preferences.clone());
    launcher.dialog = Some(Dialog::Settings(SettingPage::General));
    let _ = run_shell(&mut launcher, vec2(960.0, 760.0), vec![]);
    let settings_baseline = run_shell(&mut launcher, vec2(960.0, 760.0), vec![]);
    let settings_cancel_pos = find_label_recursive(&settings_baseline, "Cancel")?;

    let first_progress = launcher.begin_active_progress(&ctx, "Task Title", "Working...");
    first_progress.set_abortable(true, true);
    assert!(launcher.shell_busy());
    assert!(launcher.active_progress.is_some());
    assert!(matches!(launcher.dialog, Some(Dialog::Settings(_))));

    let _ = run_shell(&mut launcher, vec2(960.0, 760.0), vec![]);
    let with_progress = run_shell(&mut launcher, vec2(960.0, 760.0), vec![]);
    find_label_recursive(&with_progress, "Working...")?;
    find_label_recursive(&with_progress, "Abort")?;

    // Clicking background Settings Cancel button cannot dismiss Settings while ProgressDialog is open.
    let _ = click_at(&mut launcher, vec2(960.0, 760.0), settings_cancel_pos);
    assert!(matches!(launcher.dialog, Some(Dialog::Settings(_))));
    assert!(launcher.active_progress.is_some());

    // Escape aborts active_progress rather than closing Settings underneath.
    let _ = run_shell(
        &mut launcher,
        vec2(960.0, 760.0),
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(first_progress.is_cancelled());
    assert!(matches!(launcher.dialog, Some(Dialog::Settings(_))));

    // Replacing an existing active_progress finishes the prior TaskProgress cleanly.
    let second_progress = launcher.begin_active_progress(&ctx, "Replacement", "Step 2");
    assert!(first_progress.is_finished());
    assert!(!second_progress.is_finished());
    launcher.clear_active_progress();
    assert!(second_progress.is_finished());
    assert!(launcher.active_progress.is_none());
    launcher.dialog = None;
    launcher.settings_backup = None;
    assert!(!launcher.shell_busy());
    let standalone_progress = launcher.begin_active_progress(&ctx, "Standalone", "Working...");
    assert!(launcher.shell_busy());
    let _ = run_shell(&mut launcher, vec2(960.0, 760.0), vec![]);
    launcher.clear_active_progress();
    assert!(standalone_progress.is_finished());
    assert!(!launcher.shell_busy());

    // 2. Dialog::Edit + ResourceBrowserModal under active_progress (both embedded & detached).
    for detach in [false, true] {
        let test_ctx = Context::default();
        test_ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let test_root = tempfile::tempdir()?;
        let test_store = Store::new(test_root.path().to_owned())?;
        let test_inst = test_store.create("Modded Fixture", "", "1.21.1", "default")?;
        let mut l = Launcher::new_with_context(&test_ctx, test_store);
        l.news_checked = true;
        l.preferences.detach_dialogs = detach;

        let mut browser = ResourceBrowserModal::new_download(
            crate::instances::resources::ResourceKind::Mods,
            test_inst.game_dir().join("mods"),
            "1.21.1".into(),
            vec!["fabric".into()],
            HashSet::new(),
            false,
            None,
        );
        browser.search_request = Request::Ready(());
        browser.mr_categories = Request::Ready(Vec::new());
        l.resource_browser = Some(browser);
        l.dialog = Some(Dialog::Edit(
            test_inst.clone(),
            EditPage::Mods,
            NotesDraft::load(&l.store, &test_inst),
        ));

        let run_edit = |l: &mut Launcher, events: Vec<egui::Event>| {
            test_ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1160.0, 820.0))),
                    events,
                    ..Default::default()
                },
                |ctx| l.update_shell(ctx),
            )
        };

        let _ = run_edit(&mut l, vec![]);
        let baseline = run_edit(&mut l, vec![]);
        let cancel_pos = collect_all_texts(&baseline)
            .into_iter()
            .filter(|(text, _)| text == "Cancel")
            .map(|(_, rect)| rect.center())
            .next_back()
            .context("Missing ResourceBrowserModal Cancel button")?;

        let prog = l.begin_active_progress(&test_ctx, "Installing", "Downloading mods...");
        assert!(l.shell_busy());
        let _ = run_edit(&mut l, vec![]);
        let overlay_out = run_edit(&mut l, vec![]);
        find_label_recursive(&overlay_out, "Downloading mods...")?;

        // Trying to click ResourceBrowserModal Cancel cannot close browser or Edit dialog.
        let _ = run_edit(
            &mut l,
            vec![
                egui::Event::PointerMoved(cancel_pos),
                egui::Event::PointerButton {
                    pos: cancel_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let _ = run_edit(
            &mut l,
            vec![egui::Event::PointerButton {
                pos: cancel_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(l.resource_browser.is_some());
        assert!(matches!(l.dialog, Some(Dialog::Edit(..))));

        // Also test ResourceUpdateDialog disabled & preserved under active_progress.
        l.resource_browser = None;
        l.resource_update_dialog = Some(ResourceUpdateDialog::from_report(ResourceUpdateReport {
            checked_count: 1,
            first_checked_name: Some("Sodium".into()),
            used_all: true,
            kind: crate::instances::resources::ResourceKind::Mods,
            updates: vec![PendingResourceUpdate {
                name: "Sodium".into(),
                provider: ProviderTab::Modrinth,
                old_path: test_inst.game_dir().join("mods/sodium.jar"),
                old_version: "0.5.0".into(),
                slug: "sodium".into(),
                enabled: true,
                maybe_installed: false,
                new_version: UnifiedVersion {
                    id: "v2".into(),
                    project_id: "sodium".into(),
                    name: "0.6.0".into(),
                    version_number: "0.6.0".into(),
                    version_type: "release".into(),
                    game_versions: vec!["1.21.1".into()],
                    loaders: vec!["fabric".into()],
                    changelog: None,
                    filename: "sodium-0.6.0.jar".into(),
                    size: 1024,
                    download_url: Some("https://example.invalid/sodium.jar".into()),
                    browser_download_url: None,
                    sha1: None,
                    sha512: None,
                    md5: None,
                    curseforge_file_id: None,
                    dependencies: Vec::new(),
                },
                required_by: Vec::new(),
                checked: true,
                target_folder: test_inst.game_dir().join("mods"),
            }],
            failed_checks: Vec::new(),
            unavailable_paths: Vec::new(),
            skipped_no_metadata: Vec::new(),
            warnings: Vec::new(),
        }));
        let _ = run_edit(&mut l, vec![]);
        let upd_out = run_edit(&mut l, vec![]);
        let upd_cancel = find_label_recursive(&upd_out, "Cancel")?;
        let _ = run_edit(
            &mut l,
            vec![
                egui::Event::PointerMoved(upd_cancel),
                egui::Event::PointerButton {
                    pos: upd_cancel,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let _ = run_edit(
            &mut l,
            vec![egui::Event::PointerButton {
                pos: upd_cancel,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(l.resource_update_dialog.is_some());
        assert!(matches!(l.dialog, Some(Dialog::Edit(..))));

        l.clear_active_progress();
        assert!(prog.is_finished());
    }

    Ok(())
}

#[test]
fn active_progress_in_setup_wizard_renders_overlay_and_disables_wizard_controls() -> Result<()> {
    for detach in [false, true] {
        let profile = tempfile::tempdir()?;
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(profile.path().into())?);
        launcher.news_checked = true;
        launcher.preferences.detach_dialogs = detach;
        launcher.init_setup_wizard_for_startup(&ctx);

        let _ = setup_frame(&ctx, &mut launcher, vec2(620.0, 660.0), vec![], false);
        let baseline = setup_frame(&ctx, &mut launcher, vec2(620.0, 660.0), vec![], false);
        let next_pos = setup_label(&baseline, "Next >").context("Missing Next >")?;
        let refresh_pos = setup_label(&baseline, "Refresh").context("Missing Refresh")?;

        let progress = launcher.begin_active_progress(&ctx, "Installing Java", "Downloading JDK...");
        let _ = setup_frame(&ctx, &mut launcher, vec2(620.0, 660.0), vec![], false);
        let out = setup_frame(&ctx, &mut launcher, vec2(620.0, 660.0), vec![], false);
        find_label_recursive(&out, "Downloading JDK...")?;

        // Background SetupWizard controls cannot be triggered while active_progress is open.
        for pos in [refresh_pos, next_pos] {
            let _ = setup_frame(
                &ctx,
                &mut launcher,
                vec2(620.0, 660.0),
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                false,
            );
            let _ = setup_frame(
                &ctx,
                &mut launcher,
                vec2(620.0, 660.0),
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                false,
            );
        }
        assert_eq!(
            launcher.setup_wizard.as_ref().map(|w| w.current_page()),
            Some(super::setup_wizard::WizardPage::Language)
        );
        let after_bg_clicks = setup_frame(&ctx, &mut launcher, vec2(620.0, 660.0), vec![], false);
        assert!(setup_label(&after_bg_clicks, "Language list is up to date.").is_none());

        // Close request while active_progress is unfinished does not dismiss SetupWizard.
        let close_out = setup_frame(&ctx, &mut launcher, vec2(620.0, 660.0), vec![], true);
        assert!(
            close_out.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );
        assert!(launcher.setup_wizard.is_some());
        assert!(launcher.active_progress.is_some());

        launcher.clear_active_progress();
        assert!(progress.is_finished());

        // Once active_progress clears, Next > advances SetupWizard normally.
        let _ = setup_click(&ctx, &mut launcher, "Next >");
        assert_eq!(
            launcher.setup_wizard.as_ref().map(|w| w.current_page()),
            Some(super::setup_wizard::WizardPage::Java)
        );
    }

    Ok(())
}

#[test]
fn active_progress_detached_allow_error_host_routes_error_to_topmost_viewport_only() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Detached Fixture", "", "1.21.1", "default")?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    launcher.preferences.detach_dialogs = true;
    launcher.dialog = Some(Dialog::Edit(
        instance.clone(),
        EditPage::Log,
        NotesDraft::load(&launcher.store, &instance),
    ));
    let _progress = launcher.begin_active_progress(&ctx, "Working", "Fetching...");
    launcher.show_error(anyhow::anyhow!("Topmost failure"));

    // 1. Lower detached Dialog::Edit with allow_error_host=false must NOT host Launcher.error.
    let mut dialog_hosted = false;
    let dialog_out = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
            ..Default::default()
        },
        |ctx| {
            dialog_hosted = launcher.show_dialog_layered(ctx, false, true);
        },
    );
    assert!(!dialog_hosted);
    assert!(
        !collect_all_texts(&dialog_out)
            .iter()
            .any(|(t, _)| t == "Topmost failure"),
        "Lower detached dialog must not render Launcher.error when allow_error_host is false"
    );

    // 2. Topmost detached active_progress with allow_error_host=true hosts Launcher.error.
    let mut run_detached_progress = || {
        let mut hosted = false;
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(600.0, 320.0))),
                ..Default::default()
            },
            |ctx| {
                hosted = launcher.show_active_progress(ctx, true);
            },
        );
        (hosted, out)
    };
    let (progress_hosted_f1, _) = run_detached_progress();
    assert!(progress_hosted_f1);
    let (progress_hosted_f2, progress_out) = run_detached_progress();
    assert!(progress_hosted_f2);
    assert_eq!(
        collect_all_texts(&progress_out)
            .iter()
            .filter(|(t, _)| t == "Topmost failure")
            .count(),
        1
    );

    // 3. Full update_shell with detached Dialog::Edit + active_progress renders the error exactly once.
    let shell_out = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
            ..Default::default()
        },
        |ctx| launcher.update_shell(ctx),
    );
    assert_eq!(
        collect_all_texts(&shell_out)
            .iter()
            .filter(|(t, _)| t == "Topmost failure")
            .count(),
        1,
        "Detached update_shell must host error only in topmost viewport"
    );
    assert!(matches!(launcher.dialog, Some(Dialog::Edit(..))));

    // 4. SetupWizard + detached active_progress + error renders the error exactly once too.
    launcher.dialog = None;
    launcher.init_setup_wizard_for_startup(&ctx);
    let wiz_out = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(620.0, 660.0))),
            ..Default::default()
        },
        |ctx| launcher.update_shell(ctx),
    );
    assert_eq!(
        collect_all_texts(&wiz_out)
            .iter()
            .filter(|(t, _)| t == "Topmost failure")
            .count(),
        1
    );
    assert!(launcher.setup_wizard.is_some());

    Ok(())
}

#[test]
fn main_window_close_keeps_the_game_supervised_and_reveals_failures() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Window lifecycle", "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let closed_frame = |launcher: &mut Launcher| {
        let mut input = egui::RawInput::default();
        input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().events.push(egui::ViewportEvent::Close);
        ctx.run(input, |ctx| launcher.protect_dialog_on_close(ctx)).viewport_output
            .remove(&egui::ViewportId::ROOT).unwrap().commands
    };

    for (failed, reactivate, quit_after_game_stop, close_after_launch, detached_console) in [
        (false, false, false, false, false),
        (true, false, false, false, false),
        (false, true, false, false, false),
        (false, true, true, false, false),
        (false, false, false, true, false),
        (false, false, true, true, false),
        (true, false, false, true, false),
        (false, false, false, false, true),
    ] {
        launcher.game_window_state = GameWindowState::Visible;
        launcher.dialog = None;
        launcher.launcher_cancel = Some(Arc::new(AtomicBool::new(false)));
        launcher.active_launch = Some(ActiveLaunchSession {
            instance_id: instance.id.clone(),
            worker_instance_id: instance.id.clone(),
            instance_uuid: instance.persisted_uuid(),
            account_key: None,
            started_at: Some(Instant::now()),
            close_after_launch,
            quit_after_game_stop,
            show_console_on_launch: false,
            show_console_on_error: true,
            auto_close_console: false,
            record_game_time: false,
        });

        launcher.preferences.detach_dialogs = detached_console;
        if detached_console {
            launcher.open_edit_log(instance.clone());
        }
        if close_after_launch {
            launcher.tx.send(Event::GameProcess(instance.id.clone(), GameProcessState::Started))?;
            let started = ctx.run(egui::RawInput::default(), |ctx| launcher.events(ctx));
            let commands = &started.viewport_output[&egui::ViewportId::ROOT].commands;
            assert_eq!(commands.contains(&egui::ViewportCommand::Minimized(true)), !cfg!(windows));
            assert_eq!(commands.contains(&egui::ViewportCommand::Visible(false)), cfg!(windows));
            assert!(launcher.game_window_state == GameWindowState::HiddenAfterLaunch);
        } else {
            let commands = closed_frame(&mut launcher);
            assert!(commands.contains(&egui::ViewportCommand::CancelClose));
            assert_eq!(commands.contains(&egui::ViewportCommand::Minimized(true)), !cfg!(windows));
            assert_eq!(commands.contains(&egui::ViewportCommand::Visible(false)), cfg!(windows));
            assert!(launcher.game_window_state == GameWindowState::ClosedByUser);
            assert_eq!(launcher.dialog.is_some(), detached_console);
        }
        #[cfg(windows)]
        {
            // A focus event queued before the hide must not undo a closed window.
            let hidden_state = launcher.game_window_state;
            let mut input = egui::RawInput { focused: true, ..Default::default() };
            input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().minimized = Some(false);
            let _ = ctx.run(input, |ctx| launcher.update_shell(ctx));
            assert!(launcher.game_window_state == hidden_state);
        }
        assert!(!launcher.launcher_cancel.as_ref().unwrap().load(Ordering::Relaxed));
        if reactivate {
            let reopened = ctx.run(egui::RawInput::default(), |ctx| launcher.reveal_main_window(ctx));
            assert!(reopened.viewport_output[&egui::ViewportId::ROOT].commands.contains(&egui::ViewportCommand::Visible(true)));
            launcher.open_edit_log(instance.clone());
        }
        let result = if failed { Err(anyhow::anyhow!("Fixture game failed")) } else { Ok(()) };
        launcher.tx.send(Event::Exited(instance.id.clone(), result))?;
        let exited = ctx.run(egui::RawInput::default(), |ctx| launcher.update_shell(ctx));
        let commands = &exited.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(launcher.active_launch.is_none());
        assert_eq!(commands.contains(&egui::ViewportCommand::Close), quit_after_game_stop
            || (!failed && !reactivate && !close_after_launch && !detached_console));
        if close_after_launch {
            assert_eq!(commands.contains(&egui::ViewportCommand::Visible(true)), !quit_after_game_stop);
        }
        if detached_console {
            assert!(matches!(&launcher.dialog, Some(Dialog::Edit(_, EditPage::Log, _))));
            assert!(launcher.request_close_dialog(&ctx));
            let closed = ctx.run(egui::RawInput::default(), |ctx| launcher.update_shell(ctx));
            assert!(closed.viewport_output[&egui::ViewportId::ROOT].commands.contains(&egui::ViewportCommand::Close));
        }
        if failed {
            assert!(commands.contains(&egui::ViewportCommand::Visible(true)));
            assert_eq!(launcher.error.as_deref(), Some("Fixture game failed"));
            assert!(matches!(&launcher.dialog, Some(Dialog::Edit(_, EditPage::Log, _))));
            launcher.clear_error();
        }
        if quit_after_game_stop {
            assert!(!closed_frame(&mut launcher).contains(&egui::ViewportCommand::CancelClose));
        }
    }
    Ok(())
}

#[test]
fn active_progress_vetoes_main_and_dialog_close_until_finished_or_cleared() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.settings_backup = Some(launcher.preferences.clone());
    launcher.dialog = Some(Dialog::Settings(SettingPage::General));

    let progress = launcher.begin_active_progress(&ctx, "Busy", "Working...");

    // While !finished: request_close_dialog returns false without dropping dialog or active_progress.
    assert!(!launcher.request_close_dialog(&ctx));
    assert!(matches!(launcher.dialog, Some(Dialog::Settings(_))));
    assert!(launcher.active_progress.is_some());

    // protect_dialog_on_close vetoes main window close while !finished (both with and without Dialog).
    let run_protect = |launcher: &mut Launcher| {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .events
            .push(egui::ViewportEvent::Close);
        ctx.run(input, |ctx| launcher.protect_dialog_on_close(ctx))
    };

    let out_with_dlg = run_protect(&mut launcher);
    assert!(
        out_with_dlg.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose)
    );
    assert!(launcher.dialog.is_some());
    assert!(launcher.active_progress.is_some());

    // Detached parent dialog close is also vetoed while !finished.
    launcher.preferences.detach_dialogs = true;
    launcher.settings_backup = Some(launcher.preferences.clone());
    let mut close_input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
        ..Default::default()
    };
    close_input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .events
        .push(egui::ViewportEvent::Close);
    let detached_out = ctx.run(close_input, |ctx| {
        let _ = launcher.show_dialog_layered(ctx, false, true);
    });
    assert!(
        detached_out.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose)
    );
    assert!(launcher.dialog.is_some());
    assert!(launcher.active_progress.is_some());
    let mut temp_dialog = Dialog::Settings(SettingPage::General);
    assert!(launcher.handle_detached_dialog_close(&ctx, &mut temp_dialog));

    let saved_dialog = launcher.dialog.take();
    let out_no_dlg = run_protect(&mut launcher);
    assert!(
        out_no_dlg.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose)
    );
    assert!(launcher.active_progress.is_some());
    launcher.dialog = saved_dialog;

    // Detached Dialog::Message also respects allow_error_host=false and vetoes close under active_progress.
    let mut msg_launcher = Launcher::new_with_context(&ctx, Store::new(tempfile::tempdir()?.path().to_owned())?);
    msg_launcher.preferences.detach_dialogs = true;
    msg_launcher.open_message_box(
        MessageBoxSpec::information("msg-under-progress", "Notice", "Still here")
            .with_buttons([MessageButton::ok()]),
        MessageContinuation::None,
    );
    let _msg_prog = msg_launcher.begin_active_progress(&ctx, "Busy", "Running...");
    msg_launcher.show_error(anyhow::anyhow!("Progress error"));
    let mut msg_close_input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
        ..Default::default()
    };
    msg_close_input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .events
        .push(egui::ViewportEvent::Close);
    let mut msg_hosted_error = false;
    let msg_out = ctx.run(msg_close_input, |ctx| {
        msg_hosted_error = msg_launcher.show_dialog_layered(ctx, false, true);
    });
    assert!(!msg_hosted_error);
    assert!(
        msg_out.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose)
    );
    assert!(msg_launcher.dialog.is_some());
    assert!(msg_launcher.error.is_some());
    msg_launcher.clear_active_progress();

    // Once finished (or cleared), dialog and main close succeed normally.
    progress.finish();
    assert!(launcher.request_close_dialog(&ctx));
    assert!(launcher.dialog.is_none());

    launcher.clear_active_progress();
    assert!(launcher.active_progress.is_none());
    let out_after_clear = run_protect(&mut launcher);
    assert!(
        !out_after_clear.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose)
    );

    Ok(())
}

#[test]
fn active_progress_under_embedded_screenshot_inline_rename_lets_escape_abort_progress() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Shot Rename Fixture", "", "1.21.1", "default")?;
    let shots_dir = instance.game_dir().join("screenshots");
    fs::create_dir_all(&shots_dir)?;
    let shot_path = shots_dir.join("alpha.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([60, 140, 220, 255])).save(&shot_path)?;

    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    launcher.preferences.detach_dialogs = false;
    launcher.dialog = Some(Dialog::Edit(
        instance.clone(),
        EditPage::Screenshots,
        NotesDraft::load(&launcher.store, &instance),
    ));

    let run_shell = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
                events,
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        )
    };

    let _ = run_shell(&mut launcher, vec![]);
    let out = run_shell(&mut launcher, vec![]);
    let alpha_pos = find_label_recursive(&out, "alpha")?;
    let _ = run_shell(
        &mut launcher,
        vec![
            egui::Event::PointerMoved(alpha_pos),
            egui::Event::PointerButton {
                pos: alpha_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    let _ = run_shell(
        &mut launcher,
        vec![egui::Event::PointerButton {
            pos: alpha_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    let _ = run_shell(
        &mut launcher,
        vec![egui::Event::Key {
            key: egui::Key::F2,
            physical_key: Some(egui::Key::F2),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    let _ = run_shell(&mut launcher, vec![]);
    assert!(launcher.editor_page_state.screenshots_page.has_inline_rename());
    assert!(ctx.wants_keyboard_input());

    let progress = launcher.begin_active_progress(&ctx, "Uploading", "Uploading screenshot...");
    progress.set_abortable(true, true);
    let _ = run_shell(&mut launcher, vec![]);
    let _ = run_shell(&mut launcher, vec![]);
    assert!(
        launcher.editor_page_state.screenshots_page.has_inline_rename(),
        "Disabling Dialog::Edit for active_progress must not lose/commit inline rename"
    );
    assert!(shot_path.is_file());

    // Pressing Escape must abort active_progress instead of being consumed by disabled rename editor.
    let _ = run_shell(
        &mut launcher,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(
        progress.is_cancelled(),
        "Escape must abort active_progress rather than being swallowed by disabled screenshot rename"
    );
    assert!(
        launcher.editor_page_state.screenshots_page.has_inline_rename(),
        "Disabled inline rename must remain intact when Escape aborts active_progress"
    );
    assert!(shot_path.is_file());

    launcher.clear_active_progress();
    Ok(())
}

#[test]
fn active_progress_over_legacy_ftb_private_dialogs_blocks_controls_and_escape() -> Result<()> {
    use std::collections::BTreeSet;

    let click_at = |ctx: &Context, launcher: &mut Launcher, pos: Pos2| {
        let mut run = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
                    events,
                    ..Default::default()
                },
                |ctx| launcher.update_shell(ctx),
            )
        };
        let _ = run(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let _ = run(vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        run(vec![])
    };
    let press_escape = |ctx: &Context, launcher: &mut Launcher| {
        let mut run = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
                    events,
                    ..Default::default()
                },
                |ctx| launcher.update_shell(ctx),
            )
        };
        let _ = run(vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        run(vec![])
    };

    // 1. PrivateDialog::Add under active_progress
    {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.news_checked = true;
        launcher.preferences.detach_dialogs = false;

        let mut form = NewForm {
            tab: super::new_instance_dialog::NewInstanceTab::FtbLegacy,
            ..Default::default()
        };
        form.ftb_legacy.seed_loading_for_test();
        launcher.dialog = Some(Dialog::New(Box::new(form)));

        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        );
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        );
        let private_tab = find_label_recursive(&out, "Private")?;
        let out = click_at(&ctx, &mut launcher, private_tab);
        let add_pack_btn = find_label_recursive(&out, "Add Pack")?;
        let out = click_at(&ctx, &mut launcher, add_pack_btn);
        find_label_recursive(&out, "Add FTB pack")?;
        let add_cancel_pos = collect_all_texts(&out)
            .into_iter()
            .filter(|(t, _)| t == "Cancel")
            .map(|(_, r)| r.center())
            .next_back()
            .context("Missing Add FTB pack Cancel button")?;

        let progress = launcher.begin_active_progress(&ctx, "Busy", "Working...");
        progress.set_abortable(true, true);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        );
        let after_click = click_at(&ctx, &mut launcher, add_cancel_pos);
        find_label_recursive(&after_click, "Add FTB pack")?;

        let after_esc = press_escape(&ctx, &mut launcher);
        assert!(progress.is_cancelled());
        find_label_recursive(&after_esc, "Add FTB pack")?;

        launcher.clear_active_progress();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        );
        let after_clear_esc = press_escape(&ctx, &mut launcher);
        assert!(
            !collect_all_texts(&after_clear_esc)
                .iter()
                .any(|(t, _)| t == "Add FTB pack")
        );
        assert!(matches!(launcher.dialog, Some(Dialog::New(_))));
    }

    // 2. PrivateDialog::Remove under active_progress
    {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        crate::ftb_legacy::write_private_codes(
            store.root.as_path(),
            &BTreeSet::from(["secret-code".into()]),
        )?;
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.news_checked = true;
        launcher.preferences.detach_dialogs = false;

        let mut form = NewForm {
            tab: super::new_instance_dialog::NewInstanceTab::FtbLegacy,
            ..Default::default()
        };
        form.ftb_legacy.seed_private_pack_for_test("secret-code");
        launcher.dialog = Some(Dialog::New(Box::new(form)));

        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        );
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        );
        let remove_pack_btn = find_label_recursive(&out, "Remove Pack")?;
        let out = click_at(&ctx, &mut launcher, remove_pack_btn);
        find_label_recursive(&out, "Are you sure you want to remove pack Fixture pack?")?;
        let yes_pos = find_label_recursive(&out, "Yes")?;
        let no_pos = find_label_recursive(&out, "No")?;

        let progress = launcher.begin_active_progress(&ctx, "Busy", "Working...");
        progress.set_abortable(true, true);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        );

        let after_yes = click_at(&ctx, &mut launcher, yes_pos);
        find_label_recursive(&after_yes, "Are you sure you want to remove pack Fixture pack?")?;
        assert_eq!(
            crate::ftb_legacy::read_private_codes(&launcher.store.root)?,
            BTreeSet::from(["secret-code".into()])
        );

        let after_no = click_at(&ctx, &mut launcher, no_pos);
        find_label_recursive(&after_no, "Are you sure you want to remove pack Fixture pack?")?;

        let after_esc = press_escape(&ctx, &mut launcher);
        assert!(progress.is_cancelled());
        find_label_recursive(&after_esc, "Are you sure you want to remove pack Fixture pack?")?;

        launcher.clear_active_progress();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1024.0, 768.0))),
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        );
        let after_clear_esc = press_escape(&ctx, &mut launcher);
        assert!(
            !collect_all_texts(&after_clear_esc)
                .iter()
                .any(|(t, _)| t == "Are you sure you want to remove pack Fixture pack?")
        );
        assert_eq!(
            crate::ftb_legacy::read_private_codes(&launcher.store.root)?,
            BTreeSet::from(["secret-code".into()])
        );
    }

    Ok(())
}

#[test]
fn active_progress_blocks_background_shortcuts_across_edit_tabs_and_skins() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Shortcut Guard Fixture", "", "1.21.1", "default")?;
    store.add_empty_component(&instance, "test.comp", "Test Comp")?;
    let mods_dir = instance.game_dir().join("mods");
    fs::create_dir_all(&mods_dir)?;
    fs::write(mods_dir.join("sodium.jar"), b"jar")?;
    let world_dir = instance.game_dir().join("saves").join("WorldOne");
    fs::create_dir_all(&world_dir)?;
    fs::write(world_dir.join("level.dat"), b"world-fixture")?;
    let shots_dir = instance.game_dir().join("screenshots");
    fs::create_dir_all(&shots_dir)?;
    image::RgbaImage::from_pixel(8, 8, image::Rgba([60, 140, 220, 255]))
        .save(shots_dir.join("shot.png"))?;

    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    launcher.preferences.detach_dialogs = false;

    let run_shell = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1160.0, 820.0))),
                events,
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        )
    };
    let click_at = |launcher: &mut Launcher, pos: Pos2| {
        let _ = run_shell(
            launcher,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let _ = run_shell(
            launcher,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run_shell(launcher, vec![])
    };
    let press_key = |launcher: &mut Launcher, key: egui::Key, modifiers: egui::Modifiers| {
        run_shell(
            launcher,
            vec![egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers,
            }],
        )
    };

    // 1. EditPage::Mods -> Delete must not open confirm_remove under active_progress
    launcher.dialog = Some(Dialog::Edit(
        instance.clone(),
        EditPage::Mods,
        NotesDraft::load(&launcher.store, &instance),
    ));
    let _ = run_shell(&mut launcher, vec![]);
    let out = run_shell(&mut launcher, vec![]);
    let mod_pos = find_label_recursive(&out, "sodium")?;
    let _ = click_at(&mut launcher, mod_pos);

    let _progress = launcher.begin_active_progress(&ctx, "Working", "Busy...");
    let _ = run_shell(&mut launcher, vec![]);
    let _ = press_key(&mut launcher, egui::Key::Delete, egui::Modifiers::NONE);
    assert!(
        !launcher.editor_page_state.resource_page.has_modal(),
        "Delete on disabled Mods tab must not open confirm_remove"
    );
    assert!(mods_dir.join("sodium.jar").exists());
    launcher.clear_active_progress();
    let _ = run_shell(&mut launcher, vec![group_dialog_key(egui::Key::Delete, false)]);
    let out = run_shell(&mut launcher, vec![]);
    let mod_pos = find_label_recursive(&out, "sodium")?;
    let _ = click_at(&mut launcher, mod_pos);
    let _ = press_key(&mut launcher, egui::Key::Delete, egui::Modifiers::NONE);
    assert!(!mods_dir.join("sodium.jar").exists(), "Delete must reach the focused mod row");
    let _ = run_shell(&mut launcher, vec![group_dialog_key(egui::Key::Delete, false)]);

    // 2. EditPage::Version -> Delete must not open confirm_remove under active_progress
    launcher.clear_active_progress();
    if let Some(Dialog::Edit(_, page, _)) = &mut launcher.dialog {
        *page = EditPage::Version;
    }
    let _ = run_shell(&mut launcher, vec![]);
    let out = run_shell(&mut launcher, vec![]);
    let comp_pos = find_label_recursive(&out, "Test Comp")?;
    let _ = click_at(&mut launcher, comp_pos);
    let _ = press_key(&mut launcher, egui::Key::Delete, egui::Modifiers::NONE);
    assert!(launcher.editor_page_state.version_page.has_modal(),
        "Delete must reach the focused version_page row");
    let _ = run_shell(&mut launcher, vec![group_dialog_key(egui::Key::Delete, false)]);
    let _ = press_key(&mut launcher, egui::Key::Escape, egui::Modifiers::NONE);
    let _ = run_shell(&mut launcher, vec![group_dialog_key(egui::Key::Escape, false)]);
    assert!(!launcher.editor_page_state.version_page.has_modal());
    let _ = click_at(&mut launcher, comp_pos);

    let _progress = launcher.begin_active_progress(&ctx, "Working", "Busy...");
    let _ = run_shell(&mut launcher, vec![]);
    let _ = press_key(&mut launcher, egui::Key::Delete, egui::Modifiers::NONE);
    assert!(
        !launcher.editor_page_state.version_page.has_modal(),
        "Delete on disabled Version tab must not open confirm_remove"
    );

    // 3. EditPage::Worlds -> Delete must not open worlds modal under active_progress
    launcher.clear_active_progress();
    if let Some(Dialog::Edit(_, page, _)) = &mut launcher.dialog {
        *page = EditPage::Worlds;
    }
    let _ = run_shell(&mut launcher, vec![]);
    let out = run_shell(&mut launcher, vec![]);
    let world_pos = find_label_recursive(&out, "WorldOne")?;
    let _ = click_at(&mut launcher, world_pos);
    let _ = press_key(&mut launcher, egui::Key::Delete, egui::Modifiers::NONE);
    assert!(launcher.editor_page_state.worlds_page.has_modal(),
        "Delete must reach the focused worlds_page row");
    let _ = run_shell(&mut launcher, vec![group_dialog_key(egui::Key::Delete, false)]);
    let _ = press_key(&mut launcher, egui::Key::Escape, egui::Modifiers::NONE);
    let _ = run_shell(&mut launcher, vec![group_dialog_key(egui::Key::Escape, false)]);
    assert!(!launcher.editor_page_state.worlds_page.has_modal());
    let _ = click_at(&mut launcher, world_pos);

    let _progress = launcher.begin_active_progress(&ctx, "Working", "Busy...");
    let _ = run_shell(&mut launcher, vec![]);
    let _ = press_key(&mut launcher, egui::Key::Delete, egui::Modifiers::NONE);
    assert!(
        !launcher.editor_page_state.worlds_page.has_modal(),
        "Delete on disabled Worlds tab must not open confirm_delete"
    );

    // 4. EditPage::Screenshots -> Delete / F2 must not open modal or inline_rename under active_progress
    launcher.clear_active_progress();
    if let Some(Dialog::Edit(_, page, _)) = &mut launcher.dialog {
        *page = EditPage::Screenshots;
    }
    let _ = run_shell(&mut launcher, vec![]);
    let out = run_shell(&mut launcher, vec![]);
    let shot_pos = find_label_recursive(&out, "shot")?;
    let _ = click_at(&mut launcher, shot_pos);
    let _progress = launcher.begin_active_progress(&ctx, "Working", "Busy...");
    let _ = run_shell(&mut launcher, vec![]);
    let _ = press_key(&mut launcher, egui::Key::Delete, egui::Modifiers::NONE);
    let _ = press_key(&mut launcher, egui::Key::F2, egui::Modifiers::NONE);
    assert!(
        !launcher.editor_page_state.screenshots_page.has_modal(),
        "Delete on disabled Screenshots tab must not open confirm_delete"
    );
    assert!(
        !launcher.editor_page_state.screenshots_page.has_inline_rename(),
        "F2 on disabled Screenshots tab must not open inline_rename"
    );

    // 5. EditPage::Settings -> Environment Variables Delete must not remove selected env var
    launcher.clear_active_progress();
    if let Some(Dialog::Edit(_, page, _)) = &mut launcher.dialog {
        *page = EditPage::Settings;
    }
    let _ = run_shell(&mut launcher, vec![]);
    let out = run_shell(&mut launcher, vec![]);
    let env_tab_pos = find_label_recursive(&out, "Environment Variables")?;
    let out = click_at(&mut launcher, env_tab_pos);
    let override_pos = find_label_recursive(&out, "Override Global Settings")?;
    let out = click_at(&mut launcher, override_pos);
    let add_env_pos = find_label_recursive(&out, "Add")?;
    let out = click_at(&mut launcher, add_env_pos);
    assert!(
        collect_all_texts(&out)
            .iter()
            .any(|(t, _)| t == "ENV_VAR"),
        "Expected an env var row after clicking Add"
    );
    let _progress = launcher.begin_active_progress(&ctx, "Working", "Busy...");
    let _ = run_shell(&mut launcher, vec![]);
    let after_del = press_key(&mut launcher, egui::Key::Delete, egui::Modifiers::NONE);
    assert!(
        collect_all_texts(&after_del)
            .iter()
            .any(|(t, _)| t == "ENV_VAR"),
        "Delete on disabled Settings tab must not remove env var"
    );

    // 6. Dialog::Skins -> F2 / Delete / ArrowRight must not mutate selection or open sub_modal
    launcher.clear_active_progress();
    launcher.dialog = None;
    let skins_dir = launcher.store.root.join("skins");
    fs::create_dir_all(&skins_dir)?;
    image::RgbaImage::from_pixel(64, 64, image::Rgba([20, 40, 60, 255]))
        .save(skins_dir.join("alpha.png"))?;
    image::RgbaImage::from_pixel(64, 64, image::Rgba([80, 100, 120, 255]))
        .save(skins_dir.join("beta.png"))?;
    launcher.open_skin_manager(&ctx, None, false);
    let _ = run_shell(&mut launcher, vec![]);
    let out = run_shell(&mut launcher, vec![]);
    let alpha_skin_pos = find_label_recursive(&out, "alpha")?;
    let _ = click_at(&mut launcher, alpha_skin_pos);
    let _progress = launcher.begin_active_progress(&ctx, "Working", "Busy...");
    let _ = run_shell(&mut launcher, vec![]);
    let _ = press_key(&mut launcher, egui::Key::F2, egui::Modifiers::NONE);
    let _ = press_key(&mut launcher, egui::Key::Delete, egui::Modifiers::NONE);
    let _ = press_key(&mut launcher, egui::Key::ArrowRight, egui::Modifiers::NONE);
    let Some(Dialog::Skins(skin_state)) = &launcher.dialog else {
        anyhow::bail!("Expected Dialog::Skins open");
    };
    assert!(
        !skin_state.has_sub_modal(),
        "F2/Delete on disabled Dialog::Skins must not open sub_modal"
    );
    assert_eq!(
        skin_state.selected_key.as_deref(),
        Some("alpha"),
        "ArrowRight on disabled Dialog::Skins must not change selected_key"
    );

    launcher.clear_active_progress();
    Ok(())
}

#[test]
fn launch_refresh_waits_for_the_active_account_and_ignores_superseded_results() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Refresh contention", "", "1.21.1", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    let fixture = |id: &str, uuid: &str| Account {
        id: id.into(),
        uuid: uuid.into(),
        username: "RefreshFixture".into(),
        entitlement: auth::MinecraftEntitlement { owns_minecraft: true, ..Default::default() },
        account_type: auth::AccountType::Msa,
        msa_client_id: "11111111-2222-4333-8444-555555555555".into(),
        msa_token: Some(auth::StoredToken { refresh_token: "fixture".into(), ..Default::default() }),
        ..Default::default()
    };
    let first = auth::upsert_msa(root.path(), fixture("refresh-first", "1234567890abcdef1234567890abcdef"))?;
    let second = auth::upsert_msa(root.path(), fixture("refresh-second", "abcdef1234567890abcdef1234567890"))?;
    launcher.load_accounts();
    let first = launcher.accounts.iter().find(|account| account.matches_key(first.account_key())).unwrap().clone();
    let second_key = second.account_key();
    launcher.preferences.msa_client_id_override = "a1111111-2222-4333-8444-555555555555".into();
    launcher.set_active_account(second_key.into());
    let old_request = Arc::new(AtomicBool::new(false));
    launcher.account_refresh.claim_active(first.account_key(), old_request.clone());

    let target = Some(LaunchTarget::Server("localhost:25565".into()));
    launcher.launch_with_target(&ctx, instance.clone(), target.clone(), None);
    assert!(launcher.account_refresh.owns_request(first.account_key(), &old_request));
    let queued = launcher.launch_refresh_wait.as_ref().context("Launch should queue for the active refresh")?;
    assert_eq!(queued.account_key, second_key);
    queued.cancel.store(true, Ordering::Relaxed);
    launcher.poll_launch_refresh_abort();
    assert!(!old_request.load(Ordering::Relaxed));
    assert!(launcher.launch_refresh_wait.is_none());

    launcher.launch_with_target(&ctx, instance, target, None);
    launcher.set_active_account(first.account_key().into());
    launcher.account_refresh.discard(first.account_key());
    let replacement = Arc::new(AtomicBool::new(false));
    launcher.account_refresh.claim_active(first.account_key(), replacement.clone());
    let outcome = |state| crate::system::msa::AuthFlowOutcome {
        account: first.clone(),
        state,
        error: Some("Fixture account refresh ended".into()),
        network_error: false,
        server_unavailable: false,
    };
    launcher.tx.send(Event::AccountRefreshFinished {
        original: Box::new(first.clone()), request: old_request,
        outcome: outcome(auth::AccountState::Expired),
    })?;
    launcher.events(&ctx);
    assert!(launcher.account_refresh.owns_request(first.account_key(), &replacement));
    assert!(auth::accounts(root.path())?[0].msa_token.as_ref().is_some_and(|token| token.refresh_token == "fixture"));

    launcher.tx.send(Event::AccountRefreshFinished {
        original: Box::new(first.clone()), request: replacement,
        outcome: outcome(auth::AccountState::Gone),
    })?;
    launcher.events(&ctx);
    assert_eq!(launcher.account_runtime_state(&first), auth::AccountState::Gone);
    launcher.pump_account_refresh(&ctx);
    assert_eq!(launcher.account_refresh.active.as_deref(), Some(second_key));
    let deadline = Instant::now() + Duration::from_secs(3);
    while launcher.launch_refresh_wait.is_some() && Instant::now() < deadline {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(launcher.preferences.active_account, first.account_key());
    assert!(launcher.launch_refresh_wait.is_none());
    assert!(launcher.active_progress.is_none());
    assert_eq!(launcher.account_runtime_state(&second), auth::AccountState::Disabled);
    assert!(matches!(&launcher.dialog, Some(Dialog::Message(dialog))
        if matches!(&dialog.continuation, MessageContinuation::ReauthMsaAndLaunch(request)
            if request.2 == second_key && matches!(&request.1,
                Some(LaunchTarget::Server(address)) if address == "localhost:25565"))));
    Ok(())
}

#[test]
fn launch_refresh_and_prepared_launch_wire_active_progress_and_clear_on_start() -> Result<()> {
    let srv = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = srv.local_addr()?.port();
    let held_token = format!("http://127.0.0.1:{port}/token");
    let _env = crate::build_config::EnvVarGuard::set("PRISM_MSA_TOKEN_URL", &held_token);
    let _http_guard = crate::system::http::test_config_guard();

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Launch Flow Pack", "", "1.21.1", "grass")?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    launcher.preferences.detach_dialogs = false;
    launcher.preferences.proxy_type = "None".into();
    launcher.preferences.msa_client_id_override = "11111111-2222-4333-8444-555555555555".into();
    launcher.apply_http_config();

    let msa = Account {
        id: "msa-refresh-flow".into(),
        account_type: auth::AccountType::Msa,
        uuid: "0123456789abcdef0123456789abcdef".into(),
        username: "RefreshHero".into(),
        msa_client_id: "11111111-2222-4333-8444-555555555555".into(),
        msa_token: Some(auth::StoredToken {
            token: "msa-tok".into(),
            refresh_token: "ref-tok".into(),
            not_after: 1, // expired -> triggers pre-launch refresh
            ..Default::default()
        }),
        yggdrasil_token: Some(auth::StoredToken {
            token: "mc-tok".into(),
            not_after: 1,
            ..Default::default()
        }),
        entitlement: auth::MinecraftEntitlement {
            owns_minecraft: true,
            can_play_minecraft: true,
            validity: auth::Validity::Certain,
        },
        validity: auth::Validity::Certain,
        ..Default::default()
    };
    auth::upsert_msa(&launcher.store.root, msa)?;
    launcher.load_accounts();
    launcher.set_active_account("msa-refresh-flow".into());
    launcher.account_states.insert(
        "msa-refresh-flow".into(),
        AccountRuntimeState {
            state: auth::AccountState::Online,
            error: None,
            network_error: false,
            server_unavailable: false,
            validity: auth::Validity::Certain,
            in_use: false,
        },
    );

    // 1. Pre-launch MSA refresh opens ProgressDialog ("Refreshing Account...", Abort) instead of launch_refresh_wait dialog.
    launcher.launch_with_target(&ctx, instance.clone(), None, None);
    assert!(launcher.launch_refresh_wait.is_some());
    let refresh_state = launcher
        .active_progress
        .as_ref()
        .context("Pre-launch MSA refresh must open active_progress")?;
    let refresh_snap = refresh_state.progress.snapshot();
    assert_eq!(refresh_snap.title, "Please wait...");
    assert_eq!(refresh_snap.status, "Refreshing Account...");
    assert!(refresh_snap.show_abort);
    assert!(refresh_snap.can_abort);
    assert_eq!(refresh_snap.abort_label, "Skip");
    assert!(launcher.shell_busy());

    let run_shell = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(960.0, 760.0))),
                events,
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        )
    };
    let _ = run_shell(&mut launcher, vec![]);
    let out = run_shell(&mut launcher, vec![]);
    find_label_recursive(&out, "Refreshing Account...")?;
    let skip_pos = find_label_recursive(&out, "Skip")?;

    // Skipping pre-launch refresh cancels the pending launch.
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let _ = run_shell(
        &mut launcher,
        vec![egui::Event::PointerMoved(skip_pos), click(skip_pos, true)],
    );
    let _ = run_shell(&mut launcher, vec![click(skip_pos, false)]);
    let _ = run_shell(&mut launcher, vec![]);
    assert!(launcher.active_progress.is_none());
    assert!(launcher.launch_refresh_wait.is_none());
    assert_eq!(launcher.flash, "Launch aborted.");
    drop(srv);

    // Wait briefly for background refresh attempt to finish and drain event cleanly.
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && launcher.account_refresh.active.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    launcher.clear_error();

    // 2. spawn_prepared_launch attaches active_progress sharing launcher_cancel, and GameProcessState::Started clears it.
    drop(_http_guard);
    drop(_env);
    let held_manifest = std::net::TcpListener::bind("127.0.0.1:0")?;
    let held_addr = held_manifest.local_addr()?;
    let held_url = format!("http://{held_addr}/version_manifest_v2.json");
    let _manifest_env = crate::build_config::EnvVarGuard::set("PRISM_MOJANG_MANIFEST_URL", &held_url);
    let _http_guard = crate::system::http::test_config_guard();
    launcher.apply_http_config();
    let pending = PendingLaunch {
        instance: instance.clone(),
        resolved: ResolvedLaunchAccount::Stored {
            uuid: "msa-refresh-flow".into(),
            offline_name: None,
        },
        settings: LaunchSettings {
            min_mb: 512,
            max_mb: 1024,
            ..Default::default()
        },
        close_after_launch: false,
        quit_after_game_stop: false,
        show_console_on_launch: false,
        show_console_on_error: false,
        auto_close_console: false,
        record_game_time: false,
        warn_low_memory: false,
    };
    launcher.spawn_prepared_launch(&ctx, pending);
    let launch_prog = Arc::clone(
        &launcher
            .active_progress
            .as_ref()
            .context("spawn_prepared_launch must open active_progress")?
            .progress,
    );
    let launch_snap = launch_prog.snapshot();
    assert_eq!(launch_snap.title, "Please wait...");
    assert_eq!(launch_snap.status, "Preparing to launch Launch Flow Pack...");
    assert!(launch_snap.show_abort);
    assert!(launch_snap.can_abort);
    assert_eq!(
        launcher.active_launch_progress_instance.as_deref(),
        Some(instance.id.as_str())
    );
    let cancel_arc = launcher
        .launcher_cancel
        .as_ref()
        .context("launcher_cancel must be set")?
        .clone();
    assert!(
        Arc::ptr_eq(&cancel_arc, &launch_prog.cancelled_arc()),
        "launcher_cancel and TaskProgress::cancelled_arc() must share the same AtomicBool"
    );

    // GameProcessState::Started closes ProgressDialog immediately without cancelling the running game.
    launcher
        .tx
        .send(Event::GameProcess(instance.id.clone(), GameProcessState::Started))?;
    launcher.events(&ctx);
    assert!(launcher.active_progress.is_none());
    assert!(launch_prog.is_finished());
    assert!(!cancel_arc.load(Ordering::Relaxed));
    assert!(launcher.active_launch.is_some());

    // Finish cleanly via Event::Exited, then unblock and drain the background thread before tempdir cleanup.
    launcher.tx.send(Event::Exited(instance.id, Ok(())))?;
    launcher.events(&ctx);
    assert!(launcher.active_launch.is_none());
    assert!(launcher.launcher_cancel.is_none());
    cancel_arc.store(true, Ordering::Relaxed);
    drop(held_manifest);
    while let Ok(ev) = launcher.rx.recv_timeout(Duration::from_secs(2)) {
        if matches!(ev, Event::Exited(..)) {
            break;
        }
    }
    Ok(())
}

#[test]
fn creation_download_respects_preference_skip_and_failure() -> Result<()> {
    let _env = crate::build_config::EnvVarGuard::set_many(&[
        ("PRISM_MOJANG_MANIFEST_URL", Some("http://127.0.0.1:1/unavailable.json")),
        ("PRISM_META_URL", Some("http://127.0.0.1:1/v1/")),
    ]);
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Skip fixture", "", "1.8.9", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.download_game_files = false;
    launcher.download_created_instance(&ctx, &instance);
    assert!(launcher.active_progress.is_none());
    assert!(launcher.instance_downloads.is_empty());
    launcher.preferences.download_game_files = true;
    launcher.seed_modpack_progress_for_test(&ctx, "FTB import", modpack_install::InstallStageKindForTest::Installing);
    launcher.finish_modpack_install(&ctx, Ok(instance.clone()));
    let progress = launcher.active_progress.as_ref().unwrap().progress.clone();
    assert_eq!(progress.snapshot().abort_label, "Skip");
    assert!(launcher.instance_downloads.contains(&instance.id));
    progress.abort();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
    while launcher.instance_downloads.contains(&instance.id) {
        launcher.events(&ctx);
        anyhow::ensure!(std::time::Instant::now() < deadline, "creation worker did not stop");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.error.is_none());
    launcher.instance_downloads.insert(instance.id.clone());
    launcher.handle_event(&ctx, Event::CreationDownloadFinished(instance.id.clone(), Err(anyhow::anyhow!("fixture"))));
    assert!(launcher.error.is_some());
    assert!(instance.path.join("mmc-pack.json").is_file());
    Ok(())
}

#[test]
#[ignore = "downloads Minecraft 1.8.9 into a disposable profile without launching"]
fn live_creation_download_populates_uncached_189_client() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Download fixture", "", "1.8.9", "default")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.preferences.download_game_files = true;
    let client = root.path().join("versions/1.8.9/1.8.9.jar");
    assert!(!client.exists());
    launcher.download_created_instance(&ctx, &instance);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(240);
    loop {
        let event = launcher.rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))?;
        if let Event::CreationDownloadFinished(id, result) = event {
            assert_eq!(id, instance.id);
            result?;
            launcher.handle_event(&ctx, Event::CreationDownloadFinished(id, Ok(())));
            break;
        }
    }
    assert!(client.metadata()?.len() > 1_000_000);
    assert!(launcher.active_progress.is_none());
    assert!(launcher.instance_downloads.is_empty());
    Ok(())
}

#[test]
fn version_download_all_without_microsoft_opens_abortable_progress_and_clears_on_finish() -> Result<()> {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let manifest_url = format!("http://{addr}/version_manifest_v2.json");
    let _env = crate::build_config::EnvVarGuard::set("PRISM_MOJANG_MANIFEST_URL", &manifest_url);
    let _http_guard = crate::system::http::test_config_guard();

    // Hold the manifest connection open until released so background DownloadAll stays active deterministically.
    listener.set_nonblocking(true)?;
    let (accepted_tx, accepted_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let accepted = Arc::new(AtomicBool::new(false));
    let accepted_s = Arc::clone(&accepted);
    let server = thread::spawn(move || {
        let accept_deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    accepted_s.store(true, Ordering::Relaxed);
                    let _ = accepted_tx.send(());
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut reader = BufReader::new(&mut stream);
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                        line.clear();
                    }
                    let _ = release_rx.recv_timeout(Duration::from_secs(3));
                    let _ = stream.write_all(
                        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= accept_deadline {
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Dawn 1.21.1", "", "1.21.1", "default")?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    launcher.preferences.detach_dialogs = false;
    launcher.preferences.proxy_type = "None".into();
    launcher.apply_http_config();

    assert!(launcher.accounts.is_empty());

    let notes = NotesDraft::load(&launcher.store, &instance);
    launcher.dialog = Some(Dialog::Edit(instance.clone(), EditPage::Version, notes));

    let run_shell = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1008.0, 746.0))),
                events,
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        )
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    let _ = run_shell(&mut launcher, vec![]);
    let out = run_shell(&mut launcher, vec![]);
    let download_all_pos = find_label_recursive(&out, "Download all")?;
    assert!(launcher.accounts.is_empty());
    let _ = run_shell(
        &mut launcher,
        vec![
            egui::Event::PointerMoved(download_all_pos),
            click(download_all_pos, true),
        ],
    );
    let _ = run_shell(&mut launcher, vec![click(download_all_pos, false)]);
    let _ = run_shell(&mut launcher, vec![]);
    let progress_out = run_shell(&mut launcher, vec![]);

    assert!(launcher.instance_downloads.contains(&instance.id));
    assert_eq!(
        launcher.active_download_all_instance.as_deref(),
        Some(instance.id.as_str())
    );
    let dl_prog = Arc::clone(
        &launcher
            .active_progress
            .as_ref()
            .context("Version -> Download All must open active_progress")?
            .progress,
    );
    let dl_snap = dl_prog.snapshot();
    assert_eq!(dl_snap.title, "Please wait...");
    assert!(matches!(dl_snap.status.as_str(),
        "Downloading files for Dawn 1.21.1..." | "Reading Minecraft 1.21.1 metadata..."));
    assert!(dl_snap.show_abort);
    assert!(dl_snap.can_abort);
    assert!(matches!(
        launcher.dialog,
        Some(Dialog::Edit(_, EditPage::Version, _))
    ));
    assert!(find_label_recursive(&progress_out, "Downloading files for Dawn 1.21.1...").is_ok()
        || find_label_recursive(&progress_out, "Reading Minecraft 1.21.1 metadata...").is_ok());
    find_label_recursive(&progress_out, "Abort")?;

    // Unrelated instance finishing must NOT clear this instance's active_progress.
    launcher
        .tx
        .send(Event::DownloadAllFinished("other-instance".into(), Ok(())))?;
    launcher.events(&ctx);
    assert!(launcher.active_progress.is_some());

    if accepted_rx.recv_timeout(Duration::from_secs(3)).is_err() {
        launcher.events(&ctx);
        anyhow::bail!(
            "Mock manifest server never received request (instance_downloads={:?}, error={:?}, flash={:?})",
            launcher.instance_downloads,
            launcher.error,
            launcher.flash
        );
    }
    let progress_out = run_shell(&mut launcher, vec![]);

    // Clicking Abort marks the shared TaskProgress cancelled, and DownloadAllFinished clears active_progress cleanly without error dialog.
    let abort_pos = find_label_recursive(&progress_out, "Abort")?;
    let _ = run_shell(
        &mut launcher,
        vec![egui::Event::PointerMoved(abort_pos), click(abort_pos, true)],
    );
    let _ = run_shell(&mut launcher, vec![click(abort_pos, false)]);
    assert!(dl_prog.is_cancelled());

    let _ = release_tx.send(());
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.instance_downloads.contains(&instance.id) {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    server.join().unwrap();
    assert!(accepted.load(Ordering::Relaxed));
    assert!(!launcher.instance_downloads.contains(&instance.id));
    assert!(launcher.active_progress.is_none());
    assert!(launcher.active_download_all_instance.is_none());
    assert!(dl_prog.is_finished());
    assert!(
        launcher.error.is_none(),
        "Aborting Download All via ProgressDialog must not pop an error dialog: {:?}",
        launcher.error
    );
    Ok(())
}

#[test]
fn modpack_install_progress_stages_render_progress_dialog_and_veto_close() -> Result<()> {
    for detach in [false, true] {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.news_checked = true;
        launcher.preferences.detach_dialogs = detach;

        let run_shell = |launcher: &mut Launcher, events: Vec<egui::Event>, close_root: bool| {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(960.0, 720.0))),
                events,
                ..Default::default()
            };
            if close_root {
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .events
                    .push(egui::ViewportEvent::Close);
            }
            ctx.run(input, |ctx| launcher.update_shell(ctx))
        };
        let click = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };

        // 1. InspectingLocal renders ProgressDialog with show_abort = false and vetoes Escape & window close.
        launcher.seed_modpack_progress_for_test(
            &ctx,
            "Local Pack",
            super::modpack_install::InstallStageKindForTest::InspectingLocal,
        );
        assert_eq!(
            launcher
                .modpack_install
                .as_ref()
                .unwrap()
                .task_progress()
                .snapshot()
                .title,
            "Please wait..."
        );
        let _ = run_shell(&mut launcher, vec![], false);
        let inspect_out = run_shell(&mut launcher, vec![], false);
        find_label_recursive(&inspect_out, "Importing instance...")?;
        assert!(
            find_label_recursive(&inspect_out, "Local Pack").is_err(),
            "InspectingLocal must not display instance name"
        );
        assert!(
            !collect_all_texts(&inspect_out)
                .iter()
                .any(|(t, _)| t == "Abort"),
            "InspectingLocal must hide Abort button"
        );
        // Escape does NOT abort InspectingLocal.
        let _ = run_shell(
            &mut launcher,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: Some(egui::Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            false,
        );
        assert!(
            !launcher
                .modpack_install
                .as_ref()
                .unwrap()
                .is_cancelled_for_test()
        );
        // Main window close vetoed while InspectingLocal is unfinished.
        let veto_out = run_shell(&mut launcher, vec![], true);
        assert!(
            veto_out.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose)
        );
        assert!(launcher.modpack_install.is_some());

        // 2. ResolvingCurseForge renders ProgressDialog with "Resolving CurseForge files..." & Abort.
        launcher.seed_modpack_progress_for_test(
            &ctx,
            "CF Pack",
            super::modpack_install::InstallStageKindForTest::ResolvingCurseForge,
        );
        assert_eq!(
            launcher
                .modpack_install
                .as_ref()
                .unwrap()
                .task_progress()
                .snapshot()
                .title,
            "Please wait..."
        );
        let _ = run_shell(&mut launcher, vec![], false);
        let resolve_out = run_shell(&mut launcher, vec![], false);
        find_label_recursive(&resolve_out, "Resolving CurseForge files...")?;
        find_label_recursive(&resolve_out, "Abort")?;
        assert!(
            find_label_recursive(&resolve_out, "CF Pack").is_err(),
            "ResolvingCurseForge must not display instance name"
        );

        // 3. Downloading renders ProgressDialog and Escape triggers abort().
        launcher.seed_modpack_progress_for_test(
            &ctx,
            "Download Pack",
            super::modpack_install::InstallStageKindForTest::Downloading,
        );
        assert_eq!(
            launcher
                .modpack_install
                .as_ref()
                .unwrap()
                .task_progress()
                .snapshot()
                .title,
            "Please wait..."
        );
        let _ = run_shell(&mut launcher, vec![], false);
        let dl_out = run_shell(&mut launcher, vec![], false);
        find_label_recursive(&dl_out, "Downloading modpack...")?;
        find_label_recursive(&dl_out, "Abort")?;
        assert!(
            find_label_recursive(&dl_out, "Download Pack").is_err(),
            "Downloading must not display instance name"
        );
        if detach {
            let mut close_req = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(960.0, 720.0))),
                ..Default::default()
            };
            close_req
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .events
                .push(egui::ViewportEvent::Close);
            let detached_close_out = ctx.run(close_req, |ctx| {
                let _ = launcher.show_modpack_install_layered(ctx, true, false);
            });
            assert!(
                detached_close_out.viewport_output[&egui::ViewportId::ROOT]
                    .commands
                    .contains(&egui::ViewportCommand::CancelClose)
            );
        }
        let _ = run_shell(
            &mut launcher,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: Some(egui::Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            false,
        );
        assert!(
            launcher
                .modpack_install
                .as_ref()
                .unwrap()
                .is_cancelled_for_test()
        );

        // 4. Installing multi-step renders SubTaskProgressBar + "{done} out of {total} complete" & Abort click cancels.
        launcher.seed_modpack_progress_for_test(
            &ctx,
            "Install Pack",
            super::modpack_install::InstallStageKindForTest::Installing,
        );
        let prog = launcher.modpack_install.as_ref().unwrap().task_progress();
        assert_eq!(prog.snapshot().title, "Please wait...");
        prog.set_status("Downloading mods...");
        prog.set_multi_step(true);
        prog.set_progress(1, Some(2));
        prog.set_details("1 out of 2 complete");
        let _step = prog.begin_step("Requesting https://cdn.modrinth.com/mod.jar");

        let _ = run_shell(&mut launcher, vec![], false);
        let inst_out = run_shell(&mut launcher, vec![], false);
        find_label_recursive(&inst_out, "Downloading mods...")?;
        find_label_recursive(&inst_out, "1 out of 2 complete")?;
        find_label_recursive(&inst_out, "Requesting https://cdn.modrinth.com/mod.jar")?;
        assert!(
            find_label_recursive(&inst_out, "Install Pack").is_err(),
            "Installing must not display instance name"
        );
        let abort_pos = find_label_recursive(&inst_out, "Abort")?;
        let _ = run_shell(
            &mut launcher,
            vec![egui::Event::PointerMoved(abort_pos), click(abort_pos, true)],
            false,
        );
        let _ = run_shell(&mut launcher, vec![click(abort_pos, false)], false);
        assert!(prog.is_cancelled());
        launcher.modpack_install = None;
    }
    Ok(())
}

#[test]
fn modpack_install_interactive_stages_honor_detach_dialogs_and_error_host() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    launcher.preferences.detach_dialogs = true;

    // 1. Detached ConfirmRemote opens detached viewport, routes error when allow_error_host=true, vetoes close when false.
    launcher.confirm_remote_import(
        "https://example.invalid/pack.mrpack".parse()?,
        "Remote Detached".into(),
        String::new(),
        String::new(),
        None,
        None,
    );
    launcher.show_error(anyhow::anyhow!("Remote import notice"));

    let mut close_input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(900.0, 680.0))),
        ..Default::default()
    };
    close_input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .events
        .push(egui::ViewportEvent::Close);
    let mut hosted_denied = false;
    let denied_out = ctx.run(close_input, |ctx| {
        hosted_denied = launcher.show_modpack_install_layered(ctx, false, true);
    });
    assert!(!hosted_denied);
    assert!(
        denied_out.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose)
    );
    assert!(launcher.modpack_install.is_some());

    let mut hosted_ok = false;
    let mut render_confirm = || {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(900.0, 680.0))),
                ..Default::default()
            },
            |ctx| {
                hosted_ok = launcher.show_modpack_install_layered(ctx, true, false);
            },
        )
    };
    let _ = render_confirm();
    let confirm_out = render_confirm();
    assert!(hosted_ok);
    find_label_recursive(&confirm_out, "Remote import notice")?;
    launcher.error = None;
    launcher.modpack_install = None;

    // 2. Detached Selecting renders in "modpack-install-dialog" viewport and hosts error only when allow_error_host=true.
    let mut mrpack_buf = std::io::Cursor::new(Vec::new());
    {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(&mut mrpack_buf);
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("modrinth.index.json", opts)?;
        zip.write_all(br#"{"formatVersion":1,"game":"minecraft","versionId":"1.0","name":"Detached Pack","dependencies":{"minecraft":"1.21.1"},"files":[]}"#)?;
        zip.start_file("overrides/mods/bundled.jar", opts)?;
        zip.write_all(b"override")?;
        zip.finish()?;
    }
    let mrpack_path = root.path().join("detached.mrpack");
    fs::write(&mrpack_path, mrpack_buf.into_inner())?;
    let inst = launcher.store.create("Detached Pack", "", "1.21.1", "default")?;
    launcher.start_modrinth_update(
        &ctx,
        super::modpack_install::ModrinthUpdate {
            instance: inst,
            project_id: "proj".into(),
            source: super::modpack_install::ModrinthUpdateSource::File(mrpack_path),
            keep_saves: true,
            allow_missing_index: true,
        },
    );
    let mut select_out = Default::default();
    for _ in 0..100 {
        launcher.events(&ctx);
        select_out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(900.0, 680.0))),
                ..Default::default()
            },
            |ctx| {
                let _ = launcher.show_modpack_install_layered(ctx, true, false);
            },
        );
        if find_label_recursive(&select_out, "Easy There!").is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    find_label_recursive(&select_out, "Easy There!")?;

    let mut sel_denied = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(900.0, 680.0))),
        ..Default::default()
    };
    sel_denied
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .events
        .push(egui::ViewportEvent::Close);
    let mut hosted_sel_denied = false;
    let sel_denied_out = ctx.run(sel_denied, |ctx| {
        hosted_sel_denied = launcher.show_modpack_install_layered(ctx, false, true);
    });
    assert!(!hosted_sel_denied);
    assert!(
        sel_denied_out.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose)
    );
    assert!(launcher.modpack_install.is_some());

    launcher.show_error(anyhow::anyhow!("Detached selecting error"));
    let mut hosted_sel = false;
    let err_out = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(900.0, 680.0))),
            ..Default::default()
        },
        |ctx| {
            hosted_sel = launcher.show_modpack_install_layered(ctx, true, false);
        },
    );
    assert!(hosted_sel);
    find_label_recursive(&err_out, "Detached selecting error")?;
    Ok(())
}

#[test]
fn resource_browser_and_update_flows_attach_and_clear_active_progress() -> Result<()> {
    use super::resource_browser::{
        PendingResourceUpdate, ProviderTab, ResourceBrowserModal, ResourceUpdateDialog,
        ResourceUpdateReport, SelectedDownload, UnifiedDependency, UnifiedProject, UnifiedVersion,
    };
    use crate::instances::resources::{PwTomlMetadata, ResourceEntry, ResourceKind};
    use sha2::{Digest, Sha512};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let inst = store.create("Res Flow Pack", "", "1.21.1", "default")?;
    let mods_dir = inst.game_dir().join("mods");
    fs::create_dir_all(&mods_dir)?;

    let dep_jar = b"dep1-jar-bytes";
    let dep_sha = format!("{:x}", Sha512::digest(dep_jar));
    let mod_jar = b"root-mod-bytes";
    let mod_sha = format!("{:x}", Sha512::digest(mod_jar));

    // Held HTTP server for Modrinth API + download endpoints.
    let api_listener = TcpListener::bind("127.0.0.1:0")?;
    let api_addr = api_listener.local_addr()?;
    api_listener.set_nonblocking(true)?;
    let (api_accept_tx, api_accept_rx) = mpsc::channel::<String>();
    let api_held = Arc::new(AtomicBool::new(true));
    let api_held_s = Arc::clone(&api_held);
    let api_stop = Arc::new(AtomicBool::new(false));
    let api_stop_s = Arc::clone(&api_stop);
    let api_server = thread::spawn(move || {
        while !api_stop_s.load(Ordering::Relaxed) {
            match api_listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    let _ = reader.read_line(&mut req_line);
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                        line.clear();
                    }
                    let _ = api_accept_tx.send(req_line.clone());
                    let hold_deadline = Instant::now() + Duration::from_secs(4);
                    while api_held_s.load(Ordering::Relaxed)
                        && !api_stop_s.load(Ordering::Relaxed)
                        && Instant::now() < hold_deadline
                    {
                        thread::sleep(Duration::from_millis(10));
                    }
                    if req_line.contains("/v2/project/dep1/version") {
                        let body = serde_json::json!([{
                            "id": "dep1-v1",
                            "project_id": "dep1",
                            "name": "1.0.0",
                            "version_number": "1.0.0",
                            "version_type": "release",
                            "date_published": "2026-01-01T00:00:00Z",
                            "game_versions": ["1.21.1"],
                            "loaders": ["fabric"],
                            "files": [{
                                "filename": "dep1.jar",
                                "primary": true,
                                "size": dep_jar.len(),
                                "url": format!("http://{api_addr}/files/dep1.jar"),
                                "hashes": {"sha512": dep_sha}
                            }]
                        }])
                        .to_string();
                        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                    } else if req_line.contains("/v2/project/dep1") {
                        let body = serde_json::json!({
                            "id": "dep1",
                            "title": "Dep One",
                            "description": "Dep",
                            "slug": "dep1"
                        })
                        .to_string();
                        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                    } else if req_line.contains("/files/root.jar") || req_line.contains("/files/dep1.jar") || req_line.contains("/files/upd.jar") {
                        let _ = stream.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    } else {
                        let body = serde_json::json!({}).to_string();
                        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let modrinth_api = format!("http://{api_addr}/v2");
    let _env = crate::build_config::EnvVarGuard::set("PRISM_MODRINTH_API_URL", &modrinth_api);
    let _http_guard = crate::system::http::test_config_guard();

    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    launcher.preferences.detach_dialogs = false;
    launcher.preferences.proxy_type = "None".into();
    launcher.apply_http_config();

    let run_shell = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1160.0, 820.0))),
                events,
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        )
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    let mut browser = ResourceBrowserModal::new_download(
        ResourceKind::Mods,
        mods_dir.clone(),
        "1.21.1".into(),
        vec!["fabric".into()],
        HashSet::new(),
        false,
        None,
    );
    browser.search_request = Request::Ready(());
    browser.submitted_query = Some(String::new());
    browser.mr_categories = Request::Ready(Vec::new());
    browser.selected_downloads.push(SelectedDownload {
        provider: ProviderTab::Modrinth,
        project: UnifiedProject {
            provider: ProviderTab::Modrinth,
            id: "root-mod".into(),
            slug: "root-mod".into(),
            title: "Root Mod".into(),
            description: "Root".into(),
            author: "tester".into(),
            icon_url: None,
            website_url: None,
        },
        version: UnifiedVersion {
            id: "v1".into(),
            project_id: "root-mod".into(),
            name: "1.0.0".into(),
            version_number: "1.0.0".into(),
            version_type: "Release".into(),
            game_versions: vec!["1.21.1".into()],
            loaders: vec!["fabric".into()],
            changelog: None,
            filename: "root.jar".into(),
            size: mod_jar.len() as u64,
            download_url: Some(format!("http://{api_addr}/files/root.jar")),
            browser_download_url: None,
            sha1: None,
            sha512: Some(mod_sha.clone()),
            md5: None,
            curseforge_file_id: None,
            dependencies: vec![UnifiedDependency {
                project_id: Some("dep1".into()),
                version_id: None,
                dep_type: "required".into(),
            }],
        },
        target_folder: mods_dir.clone(),
        kind: ResourceKind::Mods,
        enabled: true,
    });

    launcher.resource_browser = Some(browser);
    launcher.dialog = Some(Dialog::Edit(
        inst.clone(),
        EditPage::Mods,
        NotesDraft::load(&launcher.store, &inst),
    ));

    // 1. Flow 2a: Review and confirm with unresolved dep opens ProgressDialog and Abort stays in Resource Browser.
    let _ = run_shell(&mut launcher, vec![]);
    let base_out = run_shell(&mut launcher, vec![]);
    let rev_pos = find_label_recursive(&base_out, "Review and confirm")?;
    let _ = run_shell(&mut launcher, vec![egui::Event::PointerMoved(rev_pos), click(rev_pos, true)]);
    let _ = run_shell(&mut launcher, vec![click(rev_pos, false)]);
    let dep_prog = Arc::clone(
        &launcher
            .active_progress
            .as_ref()
            .context("Dep resolve must attach active_progress")?
            .progress,
    );
    let _ = run_shell(&mut launcher, vec![]);
    let dep_out = run_shell(&mut launcher, vec![]);
    let abort_pos = find_label_recursive(&dep_out, "Abort")?;
    let _ = api_accept_rx.recv_timeout(Duration::from_secs(3)).context("dep1 request")?;
    let _ = run_shell(&mut launcher, vec![egui::Event::PointerMoved(abort_pos), click(abort_pos, true)]);
    let _ = run_shell(&mut launcher, vec![click(abort_pos, false)]);
    assert!(dep_prog.is_cancelled());
    api_held.store(false, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.error.is_none());
    assert!(launcher.resource_browser.is_some());
    let after_abort = run_shell(&mut launcher, vec![]);
    assert!(find_label_recursive(&after_abort, "Confirm mods to download").is_err());

    // 2. Flow 2a -> Confirming -> Flow 2b (batch download) attaches active_progress and Abort clears cleanly without error.
    while api_accept_rx.try_recv().is_ok() {}
    let rev_pos2 = find_label_recursive(&after_abort, "Review and confirm")?;
    let _ = run_shell(&mut launcher, vec![egui::Event::PointerMoved(rev_pos2), click(rev_pos2, true)]);
    let _ = run_shell(&mut launcher, vec![click(rev_pos2, false)]);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    let _ = run_shell(&mut launcher, vec![]);
    let rev_out = run_shell(&mut launcher, vec![]);
    find_label_recursive(&rev_out, "Confirm mods to download")?;
    find_label_recursive(&rev_out, "Dep One")?;
    while api_accept_rx.try_recv().is_ok() {}
    api_held.store(true, Ordering::Relaxed);
    let ok_pos = find_label_recursive(&rev_out, "OK")?;
    let _ = run_shell(&mut launcher, vec![egui::Event::PointerMoved(ok_pos), click(ok_pos, true)]);
    let _ = run_shell(&mut launcher, vec![click(ok_pos, false)]);
    let dl_prog = Arc::clone(
        &launcher
            .active_progress
            .as_ref()
            .context("Batch download must attach active_progress")?
            .progress,
    );
    let _ = api_accept_rx.recv_timeout(Duration::from_secs(3)).context("download request")?;
    let _ = run_shell(&mut launcher, vec![]);
    let dl_out = run_shell(&mut launcher, vec![]);
    let dl_abort = find_label_recursive(&dl_out, "Abort")?;
    let _ = run_shell(&mut launcher, vec![egui::Event::PointerMoved(dl_abort), click(dl_abort, true)]);
    let _ = run_shell(&mut launcher, vec![click(dl_abort, false)]);
    assert!(dl_prog.is_cancelled());
    api_held.store(false, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.resource_browser.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Download aborted.");

    // 3. Flow 2c: Update check attaches active_progress and Abort cancels cleanly; Apply Updates attaches and clears.
    while api_accept_rx.try_recv().is_ok() {}
    api_held.store(true, Ordering::Relaxed);
    let old_path = mods_dir.join("upd.jar");
    fs::write(&old_path, b"old-upd")?;
    let entry = ResourceEntry {
        hard_linked: false,
        mod_loader: String::new(),
        path: old_path.clone(),
        file_name: "upd.jar".into(),
        internal_id: "upd".into(),
        name: "Upd Mod".into(),
        version: "1.0.0".into(),
        pack_format: None,
        modified: String::new(),
        modified_epoch: 0,
        size_bytes: 7,
        enabled: true,
        is_dir: false,
        authors: Vec::new(),
        description: String::new(),
        homepage: String::new(),
        issue_tracker: String::new(),
        licenses: Vec::new(),
        icon_png: None,
        requires_ids: Vec::new(),
        required_by_count: 0,
        meta: Some(PwTomlMetadata {
            slug: "upd".into(),
            name: "Upd Mod".into(),
            filename: "upd.jar".into(),
            side: "both".into(),
            loaders: vec!["fabric".into()],
            mc_versions: vec!["1.21.1".into()],
            release_type: "release".into(),
            version_number: "1.0.0".into(),
            dependencies: Vec::new(),
            lock_update: false,
            download_mode: "url".into(),
            download_url: String::new(),
            hash_format: "sha512".into(),
            hash: mod_sha.clone(),
            provider: "modrinth".into(),
            project_id: "upd".into(),
            version_id: "v1".into(),
        }),
    };
    let entries = [entry];
    launcher.start_resource_update_check(
        &ctx,
        &inst,
        ResourceKind::Mods,
        &mods_dir,
        &entries,
        &entries,
        vec!["fabric".into()],
        super::resource_browser::UpdateChannel::AllReleases,
        false,
        None,
    );
    let chk_prog = Arc::clone(
        &launcher
            .active_progress
            .as_ref()
            .context("Update check must attach active_progress")?
            .progress,
    );
    assert_eq!(chk_prog.snapshot().status, "Checking for updates...");
    let _ = api_accept_rx.recv_timeout(Duration::from_secs(3)).context("update check request")?;
    let _ = run_shell(&mut launcher, vec![]);
    let chk_out = run_shell(&mut launcher, vec![]);
    let chk_abort = find_label_recursive(&chk_out, "Abort")?;
    let _ = run_shell(&mut launcher, vec![egui::Event::PointerMoved(chk_abort), click(chk_abort, true)]);
    let _ = run_shell(&mut launcher, vec![click(chk_abort, false)]);
    assert!(chk_prog.is_cancelled());
    api_held.store(false, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.resource_update_dialog.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Update check aborted.");

    // Apply updates flow attaches active_progress and clears cleanly on finish/abort.
    while api_accept_rx.try_recv().is_ok() {}
    api_held.store(true, Ordering::Relaxed);
    launcher.resource_update_dialog = Some(ResourceUpdateDialog::from_report(ResourceUpdateReport {
        checked_count: 1,
        first_checked_name: Some("Upd Mod".into()),
        used_all: false,
        kind: ResourceKind::Mods,
        updates: vec![PendingResourceUpdate {
            name: "Upd Mod".into(),
            old_path,
            enabled: true,
            provider: ProviderTab::Modrinth,
            old_version: "1.0.0".into(),
            new_version: UnifiedVersion {
                id: "v2".into(),
                project_id: "upd".into(),
                name: "2.0.0".into(),
                version_number: "2.0.0".into(),
                version_type: "Release".into(),
                game_versions: vec!["1.21.1".into()],
                loaders: vec!["fabric".into()],
                changelog: None,
                filename: "upd.jar".into(),
                size: mod_jar.len() as u64,
                download_url: Some(format!("http://{api_addr}/files/upd.jar")),
                browser_download_url: None,
                sha1: None,
                sha512: Some(mod_sha),
                md5: None,
                curseforge_file_id: None,
                dependencies: Vec::new(),
            },
            slug: "upd".into(),
            required_by: Vec::new(),
            maybe_installed: false,
            checked: true,
            target_folder: mods_dir,
        }],
        failed_checks: Vec::new(),
        unavailable_paths: Vec::new(),
        skipped_no_metadata: Vec::new(),
        warnings: Vec::new(),
    }));
    let _ = run_shell(&mut launcher, vec![]);
    let upd_out = run_shell(&mut launcher, vec![]);
    let upd_ok = find_label_recursive(&upd_out, "OK")?;
    let _ = run_shell(&mut launcher, vec![egui::Event::PointerMoved(upd_ok), click(upd_ok, true)]);
    let _ = run_shell(&mut launcher, vec![click(upd_ok, false)]);
    let upd_prog = Arc::clone(
        &launcher
            .active_progress
            .as_ref()
            .context("Apply updates must attach active_progress")?
            .progress,
    );
    let _ = api_accept_rx.recv_timeout(Duration::from_secs(3)).context("apply update request")?;
    let _ = run_shell(&mut launcher, vec![]);
    let upd_prog_out = run_shell(&mut launcher, vec![]);
    let upd_abort = find_label_recursive(&upd_prog_out, "Abort")?;
    let _ = run_shell(&mut launcher, vec![egui::Event::PointerMoved(upd_abort), click(upd_abort, true)]);
    let _ = run_shell(&mut launcher, vec![click(upd_abort, false)]);
    assert!(upd_prog.is_cancelled());
    api_held.store(false, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.resource_update_dialog.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Update aborted.");

    api_stop.store(true, Ordering::Relaxed);
    let _ = api_server.join();
    Ok(())
}

#[test]
fn launcher_self_update_check_and_download_render_progress_dialog_and_clear_on_abort() -> Result<()> {
    use crate::build_config::EnvVarGuard;
    use sha2::{Digest, Sha256};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let base = format!("http://{}", listener.local_addr()?);
    let releases_api = format!("{base}/releases");
    let _env = EnvVarGuard::set("PRISM_UPDATER_RELEASES_API_URL", &releases_api);
    let _http_guard = crate::system::http::test_config_guard();

    let (req_tx, req_rx) = mpsc::channel::<String>();
    let held = Arc::new(AtomicBool::new(true));
    let held_s = Arc::clone(&held);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_s = Arc::clone(&stop);
    let binary_payload = b"MZ-self-update-fixture-bytes".to_vec();
    let binary_sha = format!("{:x}", Sha256::digest(&binary_payload));
    let binary_s = binary_payload.clone();

    let server = thread::spawn(move || {
        while !stop_s.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    let _ = reader.read_line(&mut req_line);
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                        line.clear();
                    }
                    let _ = req_tx.send(req_line.clone());
                    let hold_deadline = Instant::now() + Duration::from_secs(4);
                    while held_s.load(Ordering::Relaxed)
                        && !stop_s.load(Ordering::Relaxed)
                        && Instant::now() < hold_deadline
                    {
                        thread::sleep(Duration::from_millis(10));
                    }
                    if req_line.contains("/binary") {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            binary_s.len()
                        );
                        let _ = stream.write_all(&binary_s);
                    } else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    launcher.preferences.detach_dialogs = false;
    launcher.preferences.proxy_type = "None".into();
    launcher.apply_http_config();

    let run_shell = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(960.0, 720.0))),
                events,
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        )
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    // 1. Manual update check opens ProgressDialog ("Checking for updates..." + Abort) and Abort clears cleanly.
    launcher.trigger_manual_update_check(&ctx);
    let chk_prog = Arc::clone(
        &launcher
            .active_progress
            .as_ref()
            .context("Manual update check must open active_progress")?
            .progress,
    );
    assert!(launcher.dialog.is_none());
    assert_eq!(chk_prog.snapshot().status, "Checking for updates...");
    assert!(chk_prog.snapshot().show_abort);
    assert!(chk_prog.snapshot().can_abort);

    let _ = req_rx.recv_timeout(Duration::from_secs(3)).context("releases request")?;
    let _ = run_shell(&mut launcher, vec![]);
    let chk_out = run_shell(&mut launcher, vec![]);
    find_label_recursive(&chk_out, "Checking for updates...")?;
    let chk_abort = find_label_recursive(&chk_out, "Abort")?;
    let _ = run_shell(&mut launcher, vec![egui::Event::PointerMoved(chk_abort), click(chk_abort, true)]);
    let _ = run_shell(&mut launcher, vec![click(chk_abort, false)]);
    assert!(chk_prog.is_cancelled());

    held.store(false, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.dialog.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Update check aborted.");

    // 2. Install Update from UpdateAvailable opens ProgressDialog and Abort clears cleanly without error modal.
    while req_rx.try_recv().is_ok() {}
    held.store(true, Ordering::Relaxed);
    let mut update = crate::services::updater::test_update();
    update.set_test_download(
        format!("{base}/binary"),
        binary_payload.len() as u64,
        binary_sha,
    );
    launcher.dialog = Some(Dialog::UpdateAvailable(Box::new(update)));
    let _ = run_shell(&mut launcher, vec![]);
    let avail_out = run_shell(&mut launcher, vec![]);
    let install_pos = find_label_recursive(&avail_out, "Install Update")?;
    let _ = run_shell(&mut launcher, vec![egui::Event::PointerMoved(install_pos), click(install_pos, true)]);
    let _ = run_shell(&mut launcher, vec![click(install_pos, false)]);

    let dl_prog = Arc::clone(
        &launcher
            .active_progress
            .as_ref()
            .context("Install Update must open active_progress")?
            .progress,
    );
    assert!(launcher.dialog.is_none());
    assert!(dl_prog.snapshot().show_abort);
    assert!(dl_prog.snapshot().can_abort);

    let _ = req_rx.recv_timeout(Duration::from_secs(3)).context("binary request")?;
    let _ = run_shell(&mut launcher, vec![]);
    let dl_out = run_shell(&mut launcher, vec![]);
    let dl_abort = find_label_recursive(&dl_out, "Abort")?;
    let _ = run_shell(&mut launcher, vec![egui::Event::PointerMoved(dl_abort), click(dl_abort, true)]);
    let _ = run_shell(&mut launcher, vec![click(dl_abort, false)]);
    assert!(dl_prog.is_cancelled());

    held.store(false, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.dialog.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Update download aborted.");

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();
    Ok(())
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn managed_java_install_opens_abortable_active_progress_across_settings_edit_and_setup_wizard()
-> Result<()> {
    use crate::build_config::EnvVarGuard;
    use sha1::{Digest, Sha1};
    use sha2::Sha256;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let meta_url = format!("http://{addr}/v1/");
    let _env = EnvVarGuard::set("PRISM_META_URL", &meta_url);
    let _http_guard = crate::system::http::test_config_guard();
    let Some(platform) = crate::managed_java::platform_name() else { return Ok(()) };
    let manifest_hash = format!("{:x}", Sha1::digest(br#"{"files":{}}"#));
    let manifest_path = format!("/v1/packages/{manifest_hash}/manifest.json");
    let component = serde_json::to_vec(&serde_json::json!({
        "formatVersion": 1, "uid": "net.minecraft.java", "version": "java21",
        "runtimes": [{
            "name": "java-runtime-fixture", "vendor": "mojang", "runtimeOS": platform,
            "downloadType": "manifest", "packageType": "jre",
            "url": format!("http://{addr}{manifest_path}"),
            "checksum": {"type": "sha1", "hash": manifest_hash},
            "version": {"name": "21.0.7", "major": 21}
        }]
    }))?;
    let package = serde_json::to_vec(&serde_json::json!({
        "formatVersion": 1, "name": "Java", "uid": "net.minecraft.java",
        "versions": [{"version": "java21", "sha256": format!("{:x}", Sha256::digest(&component))}]
    }))?;
    let catalog = serde_json::to_vec(&serde_json::json!({
        "formatVersion": 1,
        "packages": [{"uid": "net.minecraft.java", "sha256": format!("{:x}", Sha256::digest(&package))}]
    }))?;

    let (req_tx, req_rx) = mpsc::channel::<String>();
    let held = Arc::new(AtomicBool::new(true));
    let held_s = Arc::clone(&held);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_s = Arc::clone(&stop);

    let server = thread::spawn(move || {
        while !stop_s.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    let _ = reader.read_line(&mut req_line);
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        if line == "\r\n" || line == "\n" {
                            break;
                        }
                        line.clear();
                    }
                    let path = req_line.split_whitespace().nth(1).unwrap_or_default();
                    let body = match path {
                        "/v1/index.json" => Some(&catalog),
                        "/v1/net.minecraft.java/index.json" => Some(&package),
                        "/v1/net.minecraft.java/java21.json" => Some(&component),
                        _ => None,
                    };
                    if let Some(body) = body {
                        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = stream.write_all(body);
                        continue;
                    }
                    if path != manifest_path {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        continue;
                    }
                    let _ = req_tx.send(req_line);
                    let hold_deadline = Instant::now() + Duration::from_secs(4);
                    while held_s.load(Ordering::Relaxed)
                        && !stop_s.load(Ordering::Relaxed)
                        && Instant::now() < hold_deadline
                    {
                        thread::sleep(Duration::from_millis(10));
                    }
                    let _ = stream.write_all(
                        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let inst = store.create("Java Flow Pack", "", "1.21.1", "default")?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    launcher.preferences.detach_dialogs = false;
    launcher.preferences.proxy_type = "None".into();
    launcher.apply_http_config();

    let run_shell = |launcher: &mut Launcher, size: Vec2, events: Vec<egui::Event>, close: bool| {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        if close {
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .events
                .push(egui::ViewportEvent::Close);
        }
        ctx.run(input, |ctx| launcher.update_shell(ctx))
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let click_label = |launcher: &mut Launcher, size: Vec2, out: &egui::FullOutput, label: &str| -> Result<()> {
        let pos = collect_all_texts(out).into_iter().rev().find(|(text, _)| text == label)
            .with_context(|| format!("Missing {label}"))?.1.center();
        let _ = run_shell(launcher, size, vec![egui::Event::PointerMoved(pos), click(pos, true)], false);
        let _ = run_shell(launcher, size, vec![click(pos, false)], false);
        Ok(())
    };
    let wait_for_catalog = |launcher: &mut Launcher, size: Vec2| -> Result<egui::FullOutput> {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let output = run_shell(launcher, size, vec![], false);
            if find_label_recursive(&output, "java-runtime-fixture").is_ok() {
                return Ok(output);
            }
            anyhow::ensure!(Instant::now() < deadline, "Java fixture catalog did not load");
            thread::sleep(Duration::from_millis(20));
        }
    };

    // 1. Settings -> Java -> Installations -> Download -> Install opens ProgressDialog (no inline progress bar) and Abort clears cleanly.
    launcher.settings_backup = Some(launcher.preferences.clone());
    launcher.dialog = Some(Dialog::Settings(SettingPage::Java));
    launcher.java_subtab = JavaSubTab::Installations;
    launcher.java_discovery = JavaDiscovery::Finished(Ok(Vec::new()));
    let size = vec2(960.0, 760.0);
    let _ = run_shell(&mut launcher, size, vec![], false);
    let out = run_shell(&mut launcher, size, vec![], false);
    click_label(&mut launcher, size, &out, "Download")?;
    let _ = run_shell(&mut launcher, size, vec![], false);
    let dl_panel_out = wait_for_catalog(&mut launcher, size)?;
    click_label(&mut launcher, size, &dl_panel_out, "Download")?;
    assert!(launcher.active_progress.is_none(), "must explicitly select a build");
    click_label(&mut launcher, size, &dl_panel_out, "java-runtime-fixture")?;
    let selected = run_shell(&mut launcher, size, vec![], false);
    click_label(&mut launcher, size, &selected, "Download")?;

    let prog1 = Arc::clone(
        &launcher
            .active_progress
            .as_ref()
            .context("Settings Install Java must open active_progress")?
            .progress,
    );
    assert_eq!(prog1.snapshot().status, crate::managed_java::METADATA_STATUS);
    assert!(prog1.snapshot().show_abort);
    let _ = req_rx.recv_timeout(Duration::from_secs(3)).context("settings java meta request")?;
    let _ = run_shell(&mut launcher, size, vec![], false);
    let prog_out = run_shell(&mut launcher, size, vec![], false);
    find_label_recursive(&prog_out, crate::managed_java::METADATA_STATUS)?;
    assert!(find_label_recursive(&prog_out, "Downloading Java files").is_err());
    click_label(&mut launcher, size, &prog_out, "Abort")?;
    assert!(prog1.is_cancelled());

    held.store(false, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Java installation aborted.");
    assert!(matches!(launcher.dialog, Some(Dialog::Settings(SettingPage::Java))));
    launcher.dialog = None;
    launcher.settings_backup = None;
    launcher.managed_java_install.close();

    // 2. Dialog::Edit -> Settings -> Java -> Open Java Downloader -> Install opens ProgressDialog and Abort clears cleanly.
    while req_rx.try_recv().is_ok() {}
    held.store(true, Ordering::Relaxed);
    launcher.dialog = Some(Dialog::Edit(
        inst.clone(),
        EditPage::Settings,
        NotesDraft::load(&launcher.store, &inst),
    ));
    let edit_size = vec2(1024.0, 768.0);
    let _ = run_shell(&mut launcher, edit_size, vec![], false);
    let edit_tabs_out = run_shell(&mut launcher, edit_size, vec![], false);
    click_label(&mut launcher, edit_size, &edit_tabs_out, "Java")?;
    let _ = run_shell(&mut launcher, edit_size, vec![], false);
    let edit_java_out = run_shell(&mut launcher, edit_size, vec![], false);
    click_label(&mut launcher, edit_size, &edit_java_out, "Java Installation")?;
    let _ = run_shell(&mut launcher, edit_size, vec![], false);
    let edit_out = run_shell(&mut launcher, edit_size, vec![], false);
    click_label(&mut launcher, edit_size, &edit_out, "Open Java Downloader")?;
    let _ = run_shell(&mut launcher, edit_size, vec![], false);
    let modal_out = wait_for_catalog(&mut launcher, edit_size)?;
    click_label(&mut launcher, edit_size, &modal_out, "java-runtime-fixture")?;
    let selected = run_shell(&mut launcher, edit_size, vec![], false);
    click_label(&mut launcher, edit_size, &selected, "Download")?;

    let prog2 = Arc::clone(
        &launcher
            .active_progress
            .as_ref()
            .context("Edit Settings Install Java must open active_progress")?
            .progress,
    );
    assert_eq!(prog2.snapshot().status, crate::managed_java::METADATA_STATUS);
    let _ = req_rx.recv_timeout(Duration::from_secs(3)).context("edit java meta request")?;
    let _ = run_shell(&mut launcher, edit_size, vec![], false);
    let prog_out2 = run_shell(&mut launcher, edit_size, vec![], false);
    click_label(&mut launcher, edit_size, &prog_out2, "Abort")?;
    assert!(prog2.is_cancelled());

    held.store(false, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Java installation aborted.");
    assert!(matches!(launcher.dialog, Some(Dialog::Edit(_, EditPage::Settings, _))));
    launcher.dialog = None;
    launcher.clear_editor_state();
    launcher.managed_java_install.close();

    // 3. SetupWizard -> Java -> uncheck Auto-download -> Download Java -> Install opens ProgressDialog, vetoes close, and Abort clears cleanly.
    while req_rx.try_recv().is_ok() {}
    held.store(true, Ordering::Relaxed);
    launcher.init_setup_wizard_for_startup(&ctx);
    let wiz_size = vec2(620.0, 660.0);
    let _ = setup_frame(&ctx, &mut launcher, wiz_size, vec![], false);
    let _ = setup_click(&ctx, &mut launcher, "Next >");
    assert_eq!(
        launcher.setup_wizard.as_ref().map(|w| w.current_page()),
        Some(super::setup_wizard::WizardPage::Java)
    );
    launcher.java_discovery = JavaDiscovery::Finished(Ok(Vec::new()));
    let _ = setup_click(&ctx, &mut launcher, "Auto-download Mojang Java");
    let _ = setup_click(&ctx, &mut launcher, "Download Java");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let output = setup_frame(&ctx, &mut launcher, wiz_size, vec![], false);
        if setup_label(&output, "java-runtime-fixture").is_some() { break; }
        anyhow::ensure!(Instant::now() < deadline, "Setup Java fixture catalog did not load");
        thread::sleep(Duration::from_millis(20));
    }
    let _ = setup_click(&ctx, &mut launcher, "java-runtime-fixture");
    let _ = setup_click(&ctx, &mut launcher, "Download");

    let prog3 = Arc::clone(
        &launcher
            .active_progress
            .as_ref()
            .context("SetupWizard Install Java must open active_progress")?
            .progress,
    );
    assert_eq!(prog3.snapshot().status, crate::managed_java::METADATA_STATUS);
    let _ = req_rx.recv_timeout(Duration::from_secs(3)).context("wizard java meta request")?;
    let _ = setup_frame(&ctx, &mut launcher, wiz_size, vec![], false);
    let wiz_prog_out = setup_frame(&ctx, &mut launcher, wiz_size, vec![], false);
    find_label_recursive(&wiz_prog_out, crate::managed_java::METADATA_STATUS)?;
    let close_out = setup_frame(&ctx, &mut launcher, wiz_size, vec![], true);
    assert!(
        close_out.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose)
    );
    click_label(&mut launcher, wiz_size, &wiz_prog_out, "Abort")?;
    assert!(prog3.is_cancelled());

    held.store(false, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Java installation aborted.");
    assert!(launcher.setup_wizard.is_some());

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();
    Ok(())
}

#[test]
fn pack_export_and_copy_instance_run_in_background_under_progress_dialog() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let inst = store.create("Export Source", "GroupA", "1.21.1", "grass")?;
    let game = inst.game_dir();
    fs::create_dir_all(game.join("config"))?;
    fs::write(game.join("config/test.cfg"), b"key=value")?;

    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    launcher.preferences.detach_dialogs = false;

    let size = vec2(960.0, 760.0);
    let run_shell = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        )
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let click_label =
        |launcher: &mut Launcher, out: &egui::FullOutput, label: &str| -> Result<egui::FullOutput> {
            let pos = find_label_recursive(out, label)?;
            let _ = run_shell(launcher, vec![egui::Event::PointerMoved(pos), click(pos, true)]);
            Ok(run_shell(launcher, vec![click(pos, false)]))
        };

    // 1. Prism ZIP export runs via active_progress keeping Dialog::Export open/disabled until Event::PackExported.
    let zip_dest = root.path().join("prism-export.zip");
    let mut zip_form = PackExportForm::new_with_format(inst.clone(), super::pack_export::Format::PrismZip);
    zip_form.test_destination = Some(zip_dest.clone());
    launcher.dialog = Some(Dialog::Export(zip_form));
    let _ = run_shell(&mut launcher, vec![]);
    let zip_out = run_shell(&mut launcher, vec![]);
    let _ = click_label(&mut launcher, &zip_out, "OK")?;

    assert!(launcher.active_progress.is_some());
    assert!(matches!(launcher.dialog, Some(Dialog::Export(_))));
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.dialog.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Exported Export Source.");
    assert!(zip_dest.is_file());

    // 2. CurseForge ZIP fallback export runs via active_progress.
    let cf_dest = root.path().join("cf-export.zip");
    let mut cf_form = PackExportForm::new_with_format(inst.clone(), super::pack_export::Format::CurseForge);
    cf_form.test_destination = Some(cf_dest.clone());
    launcher.dialog = Some(Dialog::Export(cf_form));
    let _ = run_shell(&mut launcher, vec![]);
    let cf_out = run_shell(&mut launcher, vec![]);
    let _ = click_label(&mut launcher, &cf_out, "OK")?;

    assert!(launcher.active_progress.is_some());
    assert!(matches!(launcher.dialog, Some(Dialog::Export(_))));
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.dialog.is_none());
    assert!(launcher.error.is_none());
    assert!(cf_dest.is_file());

    // 3. Modrinth .mrpack export runs via active_progress (no inline progress bar) and abort event keeps Dialog::Export open.
    let mrpack_dest = root.path().join("modrinth-export.mrpack");
    let mut mr_form = PackExportForm::new_with_format(inst.clone(), super::pack_export::Format::Modrinth);
    mr_form.test_destination = Some(mrpack_dest.clone());
    launcher.dialog = Some(Dialog::Export(mr_form));
    let _ = run_shell(&mut launcher, vec![]);
    let mr_out = run_shell(&mut launcher, vec![]);
    let overlay_out = click_label(&mut launcher, &mr_out, "OK")?;

    assert!(launcher.active_progress.is_some());
    assert!(matches!(launcher.dialog, Some(Dialog::Export(_))));
    assert!(find_label_recursive(&overlay_out, "Exporting modpack…").is_err());
    find_label_recursive(&overlay_out, "Abort")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.dialog.is_none());
    assert!(launcher.error.is_none());
    assert!(mrpack_dest.is_file());

    // Verify Dialog::Export underneath active_progress is disabled (Cancel click ignored) and Abort -> Event::PackExported(Err) clears active_progress cleanly.
    let mut abort_form = PackExportForm::new_with_format(inst.clone(), super::pack_export::Format::PrismZip);
    abort_form.working = true;
    launcher.dialog = Some(Dialog::Export(abort_form));
    let _ = run_shell(&mut launcher, vec![]);
    let pre_overlay_export = run_shell(&mut launcher, vec![]);
    let export_cancel_pos = find_label_recursive(&pre_overlay_export, "Cancel")?;
    let export_prog = launcher.begin_active_progress(&ctx, "Please wait...", "Searching for files...");
    export_prog.set_abortable(true, true);
    let _ = run_shell(&mut launcher, vec![]);
    let abort_out = run_shell(&mut launcher, vec![]);
    let _ = run_shell(
        &mut launcher,
        vec![egui::Event::PointerMoved(export_cancel_pos), click(export_cancel_pos, true)],
    );
    let _ = run_shell(&mut launcher, vec![click(export_cancel_pos, false)]);
    assert!(matches!(launcher.dialog, Some(Dialog::Export(_))));
    let _ = click_label(&mut launcher, &abort_out, "Abort")?;
    assert!(export_prog.is_cancelled());
    let _ = launcher.tx.send(Event::PackExported(Err(anyhow::anyhow!("Instance export cancelled"))));
    launcher.events(&ctx);
    assert!(launcher.active_progress.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Export cancelled.");
    assert!(matches!(launcher.dialog, Some(Dialog::Export(ref f)) if !f.is_working()));
    launcher.dialog = None;

    // 4. Copy Instance submits background job under active_progress, renders ProgressDialog over disabled Dialog::Copy, and handles success & abort.
    let mut copy_form = CopyForm::new(inst.clone());
    copy_form.name = "Copied Pack".into();
    launcher.dialog = Some(Dialog::Copy(copy_form));
    let _ = run_shell(&mut launcher, vec![]);
    let copy_out = run_shell(&mut launcher, vec![]);
    let copy_overlay = click_label(&mut launcher, &copy_out, "OK")?;

    let copy_prog = Arc::clone(
        &launcher
            .active_progress
            .as_ref()
            .context("Copy Instance must open active_progress")?
            .progress,
    );
    assert!(copy_prog.snapshot().status.starts_with("Copying instance "));
    assert!(copy_prog.snapshot().show_abort);
    assert!(copy_prog.snapshot().can_abort);
    assert!(matches!(launcher.dialog, Some(Dialog::Copy(_))));
    find_label_recursive(&copy_overlay, "Abort")?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.dialog.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Copied to Copied Pack.");
    assert_eq!(launcher.instances.len(), 2);
    assert_eq!(
        launcher.selected_instance().map(|i| i.name.as_str()),
        Some("Copied Pack")
    );

    // Verify Dialog::Copy underneath active_progress is disabled (Cancel click ignored) and Abort -> Event::InstanceCopied(Err) clears active_progress cleanly.
    let mut abort_copy = CopyForm::new(inst);
    abort_copy.name = "Cancelled Copy".into();
    abort_copy.working = true;
    launcher.dialog = Some(Dialog::Copy(abort_copy));
    let _ = run_shell(&mut launcher, vec![]);
    let pre_overlay_copy = run_shell(&mut launcher, vec![]);
    let copy_cancel_pos = find_label_recursive(&pre_overlay_copy, "Cancel")?;
    let abort_copy_prog =
        launcher.begin_active_progress(&ctx, "Please wait...", "Copying instance Export Source");
    abort_copy_prog.set_abortable(true, true);
    let _ = run_shell(&mut launcher, vec![]);
    let abort_copy_out = run_shell(&mut launcher, vec![]);
    let _ = run_shell(
        &mut launcher,
        vec![egui::Event::PointerMoved(copy_cancel_pos), click(copy_cancel_pos, true)],
    );
    let _ = run_shell(&mut launcher, vec![click(copy_cancel_pos, false)]);
    assert!(matches!(launcher.dialog, Some(Dialog::Copy(_))));
    let _ = click_label(&mut launcher, &abort_copy_out, "Abort")?;
    assert!(abort_copy_prog.is_cancelled());
    let _ = launcher.tx.send(Event::InstanceCopied(Err(anyhow::anyhow!("Instance copy cancelled"))));
    launcher.events(&ctx);
    assert!(launcher.active_progress.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Instance copy cancelled.");
    assert!(matches!(launcher.dialog, Some(Dialog::Copy(ref f)) if !f.working));
    Ok(())
}

#[test]
fn skin_manager_capes_and_actions_use_active_progress_without_inline_spinner_and_honor_abort() -> Result<()> {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let cape_png = {
        let mut buf = Vec::new();
        image::RgbaImage::from_pixel(64, 32, image::Rgba([200, 50, 50, 255]))
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)?;
        buf
    };
    let skin_png = {
        let mut buf = Vec::new();
        image::RgbaImage::from_pixel(64, 64, image::Rgba([40, 140, 220, 255]))
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)?;
        buf
    };

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}", listener.local_addr()?);
    let (cape_gate_tx, cape_gate_rx) = mpsc::channel::<()>();
    let (hit_tx, hit_rx) = mpsc::channel::<()>();
    let hold_gate = Arc::new(AtomicBool::new(true));
    let hold_gate_srv = Arc::clone(&hold_gate);
    let cape_png_s = cape_png;
    let skin_png_s = skin_png;

    let _server = thread::spawn(move || {
        let cape_gate_rx = Arc::new(std::sync::Mutex::new(cape_gate_rx));
        while let Ok((stream, _)) = listener.accept() {
            let cape_gate_rx = Arc::clone(&cape_gate_rx);
            let hit_tx = hit_tx.clone();
            let hold_gate_s = Arc::clone(&hold_gate_srv);
            let cape_png_s = cape_png_s.clone();
            let skin_png_s = skin_png_s.clone();
            thread::spawn(move || {
                let mut stream = stream;
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut req_buf = [0u8; 16384];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let (status, ctype, body): (&str, &str, Vec<u8>) = if first.starts_with("GET /cape.png ") {
                    if let Ok(rx) = cape_gate_rx.lock() {
                        let _ = rx.recv_timeout(Duration::from_secs(3));
                    }
                    ("200 OK", "image/png", cape_png_s)
                } else if first.starts_with("GET /url_skin.png ") {
                    ("200 OK", "image/png", skin_png_s)
                } else if first.starts_with("GET /held_skin.png ")
                    || first.starts_with("GET /minecraft/profile/lookup/name/")
                    || first.starts_with("POST /minecraft/profile/skins")
                    || first.starts_with("DELETE /minecraft/profile/skins/active")
                {
                    let _ = hit_tx.send(());
                    let deadline = Instant::now() + Duration::from_secs(3);
                    while hold_gate_s.load(Ordering::Relaxed) && Instant::now() < deadline {
                        thread::sleep(Duration::from_millis(5));
                    }
                    ("500 Internal Server Error", "application/json", b"{}".to_vec())
                } else {
                    ("404 Not Found", "application/json", b"{}".to_vec())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(&body);
            });
        }
    });

    let profile_url = format!("{base}/minecraft/profile");
    let _env = crate::build_config::EnvVarGuard::set("PRISM_MC_PROFILE_URL", &profile_url);
    let _http_guard = crate::system::http::test_config_guard();

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    launcher.preferences.detach_dialogs = false;
    launcher.preferences.proxy_type = "None".into();
    launcher.apply_http_config();

    let msa = Account {
        id: "msa-ui-1".into(),
        account_type: auth::AccountType::Msa,
        uuid: "0123456789abcdef0123456789abcdef".into(),
        username: "UiSkinHero".into(),
        validity: auth::Validity::Certain,
        msa_token: Some(auth::StoredToken {
            token: "msa-tok".into(),
            refresh_token: "keep-ref".into(),
            not_after: i64::MAX / 2,
            ..Default::default()
        }),
        yggdrasil_token: Some(auth::StoredToken {
            token: "mc-tok".into(),
            not_after: i64::MAX / 2,
            ..Default::default()
        }),
        capes: vec![auth::AccountCape {
            id: "cape-ui".into(),
            alias: "UiCape".into(),
            url: format!("{base}/cape.png"),
            path: String::new(),
        }],
        ..Default::default()
    };
    auth::upsert_msa(&launcher.store.root, msa)?;
    launcher.load_accounts();
    launcher.account_states.insert(
        "msa-ui-1".into(),
        AccountRuntimeState {
            state: auth::AccountState::Online,
            error: None,
            network_error: false,
            server_unavailable: false,
            validity: auth::Validity::Certain,
            in_use: false,
        },
    );

    let screen = vec2(1020.0, 760.0);
    let run_shell = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, screen)),
                events,
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        )
    };
    let click = |pos: Pos2, pressed: bool| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let click_label = |launcher: &mut Launcher, out: &egui::FullOutput, label: &str| -> Result<egui::FullOutput> {
        let pos = find_label_recursive(out, label)?;
        let _ = run_shell(launcher, vec![egui::Event::PointerMoved(pos), click(pos, true)]);
        Ok(run_shell(launcher, vec![click(pos, false)]))
    };

    // 1. open_skin_manager attaches active_progress for missing capes and clears on Event::CapesFetchFinished.
    launcher.open_skin_manager(&ctx, Some("msa-ui-1".into()), false);
    assert!(launcher.active_progress.is_some());
    assert_eq!(
        launcher.active_progress.as_ref().unwrap().progress.snapshot().status,
        "Fetching capes..."
    );
    let _ = run_shell(&mut launcher, vec![]);
    let cape_overlay = run_shell(&mut launcher, vec![]);
    assert!(
        collect_all_texts(&cape_overlay)
            .iter()
            .any(|(t, _)| t == "Fetching capes..." || t.contains("cape.png")),
        "Expected cape fetch progress dialog text"
    );
    find_label_recursive(&cape_overlay, "Abort")?;
    let _ = cape_gate_tx.send(());
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    let Some(Dialog::Skins(state)) = &launcher.dialog else {
        anyhow::bail!("Expected SkinManage dialog open");
    };
    assert!(state.capes.iter().any(|c| c.id == "cape-ui" && c.image.is_some()));

    // Verify manual Event::CapesFetchFinished also clears active_progress cleanly.
    let _manual_cape_prog = launcher.begin_active_progress(&ctx, "Please wait...", "Fetching capes...");
    let _ = launcher.tx.send(Event::CapesFetchFinished);
    launcher.events(&ctx);
    assert!(launcher.active_progress.is_none());

    // 2. ImportUrl happy path attaches active_progress ("Download skin"), renders NO inline spinner, and clears cleanly.
    if let Some(Dialog::Skins(state)) = &mut launcher.dialog {
        state.url_input = format!("{base}/url_skin.png");
    }
    let _ = run_shell(&mut launcher, vec![]);
    let skin_out = run_shell(&mut launcher, vec![]);
    let _ = click_label(&mut launcher, &skin_out, "Import URL")?;
    assert!(launcher.active_progress.is_some());
    let import_status = launcher
        .active_progress
        .as_ref()
        .unwrap()
        .progress
        .snapshot()
        .status;
    assert!(
        import_status == "Download skin" || import_status.starts_with("Requesting http://"),
        "Unexpected URL skin import status: {import_status}"
    );
    assert!(launcher.active_progress.as_ref().unwrap().progress.snapshot().show_abort);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.error.is_none());
    let Some(Dialog::Skins(state)) = &launcher.dialog else {
        anyhow::bail!("Expected SkinManage dialog open");
    };
    assert!(state.busy_request.is_none());
    assert_eq!(state.selected_key.as_deref(), Some("url_skin"));

    // Verify SkinManageState::show emits NO inline ui.spinner() while busy_request is active.
    if let Some(Dialog::Skins(state)) = &mut launcher.dialog {
        fn count_path_shapes(shape: &egui::Shape) -> usize {
            match shape {
                egui::Shape::Path(_) => 1,
                egui::Shape::Vec(children) => children.iter().map(count_path_shapes).sum(),
                _ => 0,
            }
        }
        state.clear_busy_request();
        let idle_out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, screen)),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = state.show(ui, &mut launcher.artwork, &launcher.store.root, None, 680.0);
                });
            },
        );
        let idle_paths: usize = idle_out.shapes.iter().map(|c| count_path_shapes(&c.shape)).sum();
        state.busy_request = Some((999, "Busy...".into()));
        let spinner_out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, screen)),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = state.show(ui, &mut launcher.artwork, &launcher.store.root, None, 680.0);
                });
            },
        );
        let busy_paths: usize = spinner_out.shapes.iter().map(|c| count_path_shapes(&c.shape)).sum();
        assert_eq!(
            busy_paths, idle_paths,
            "SkinManageState must not render inline ui.spinner() when ProgressDialog owns progress"
        );
        state.clear_busy_request();
    }

    // 3. ImportUrl Abort clears active_progress + busy_request and suppresses error popup.
    while hit_rx.try_recv().is_ok() {}
    hold_gate.store(true, Ordering::Relaxed);
    if let Some(Dialog::Skins(state)) = &mut launcher.dialog {
        state.url_input = format!("{base}/held_skin.png");
    }
    let _ = run_shell(&mut launcher, vec![]);
    let out_url_abort = run_shell(&mut launcher, vec![]);
    let _ = click_label(&mut launcher, &out_url_abort, "Import URL")?;
    hit_rx.recv_timeout(Duration::from_secs(3)).context("ImportUrl request")?;
    let _ = run_shell(&mut launcher, vec![]);
    let overlay_url = run_shell(&mut launcher, vec![]);
    let url_prog = Arc::clone(&launcher.active_progress.as_ref().unwrap().progress);
    let _ = click_label(&mut launcher, &overlay_url, "Abort")?;
    assert!(url_prog.is_cancelled());
    hold_gate.store(false, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Skin import cancelled.");
    if let Some(Dialog::Skins(s)) = &launcher.dialog {
        assert!(s.busy_request.is_none());
    }

    // 4. ImportUser Abort clears active_progress + busy_request and suppresses error popup.
    while hit_rx.try_recv().is_ok() {}
    hold_gate.store(true, Ordering::Relaxed);
    if let Some(Dialog::Skins(state)) = &mut launcher.dialog {
        state.url_input = "Notch".into();
    }
    let _ = run_shell(&mut launcher, vec![]);
    let out_user = run_shell(&mut launcher, vec![]);
    let _ = click_label(&mut launcher, &out_user, "Import user")?;
    hit_rx.recv_timeout(Duration::from_secs(3)).context("ImportUser request")?;
    let _ = run_shell(&mut launcher, vec![]);
    let overlay_user = run_shell(&mut launcher, vec![]);
    let user_prog = Arc::clone(&launcher.active_progress.as_ref().unwrap().progress);
    let user_status = user_prog.snapshot().status;
    assert!(
        matches!(user_status.as_str(), "Download user skin" | "Downloading skin for Notch..."),
        "Unexpected user skin status: {user_status}"
    );
    let _ = click_label(&mut launcher, &overlay_user, "Abort")?;
    assert!(user_prog.is_cancelled());
    hold_gate.store(false, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Skin import cancelled.");
    if let Some(Dialog::Skins(s)) = &launcher.dialog {
        assert!(s.busy_request.is_none());
    }

    // 5. SyncMsa & ResetMsa attach active_progress and on Abort suppress error popup and do NOT mutate account_states/tokens.
    while hit_rx.try_recv().is_ok() {}
    hold_gate.store(true, Ordering::Relaxed);
    if let Some(Dialog::Skins(state)) = &mut launcher.dialog {
        state.select_skin("url_skin".into());
    }
    let _ = run_shell(&mut launcher, vec![]);
    let out_sync = run_shell(&mut launcher, vec![]);
    let _ = click_label(&mut launcher, &out_sync, "OK")?;
    hit_rx.recv_timeout(Duration::from_secs(3)).context("SyncMsa request")?;
    let _ = run_shell(&mut launcher, vec![]);
    let overlay_sync = run_shell(&mut launcher, vec![]);
    let sync_prog = Arc::clone(&launcher.active_progress.as_ref().unwrap().progress);
    let sync_status = sync_prog.snapshot().status;
    assert!(
        matches!(sync_status.as_str(), "Change skin" | "Uploading skin..."),
        "Unexpected sync status: {sync_status}"
    );
    let _ = click_label(&mut launcher, &overlay_sync, "Abort")?;
    assert!(sync_prog.is_cancelled());
    hold_gate.store(false, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Skin update cancelled.");
    assert_eq!(
        launcher.account_states.get("msa-ui-1").map(|s| s.state),
        Some(auth::AccountState::Online),
        "Aborted sync must not mark account Expired/Errored"
    );
    let persisted = auth::accounts(&launcher.store.root)?
        .into_iter()
        .find(|a| a.matches_key("msa-ui-1"))
        .context("persisted msa-ui-1")?;
    assert_eq!(
        persisted.msa_token.as_ref().map(|t| t.refresh_token.as_str()),
        Some("keep-ref"),
        "Aborted sync must not clear persisted MSA refresh token"
    );

    while hit_rx.try_recv().is_ok() {}
    hold_gate.store(true, Ordering::Relaxed);
    let _ = run_shell(&mut launcher, vec![]);
    let out_reset = run_shell(&mut launcher, vec![]);
    let _ = click_label(&mut launcher, &out_reset, "Reset Skin")?;
    hit_rx.recv_timeout(Duration::from_secs(3)).context("ResetMsa request")?;
    let _ = run_shell(&mut launcher, vec![]);
    let overlay_reset = run_shell(&mut launcher, vec![]);
    let reset_prog = Arc::clone(&launcher.active_progress.as_ref().unwrap().progress);
    let reset_status = reset_prog.snapshot().status;
    assert!(
        matches!(reset_status.as_str(), "Reset skin" | "Deleting active skin..."),
        "Unexpected reset status: {reset_status}"
    );
    let _ = click_label(&mut launcher, &overlay_reset, "Abort")?;
    assert!(reset_prog.is_cancelled());
    hold_gate.store(false, Ordering::Relaxed);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(launcher.active_progress.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Skin update cancelled.");
    if let Some(Dialog::Skins(s)) = &launcher.dialog {
        assert!(s.busy_request.is_none());
    }
    Ok(())
}

#[test]
fn screenshots_imgur_upload_uses_active_progress_and_suppresses_error_on_abort() -> Result<()> {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let api_base = format!("http://{}/", listener.local_addr()?);
    let (gate_tx, gate_rx) = mpsc::channel::<()>();

    let _server = thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let mut content_len = 0_usize;
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':')
                    && k.eq_ignore_ascii_case("Content-Length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
                line.clear();
            }
            let mut body = vec![0_u8; content_len];
            let _ = reader.read_exact(&mut body);
            let _ = gate_rx.recv_timeout(Duration::from_secs(3));
            let resp_json =
                r#"{"data":{"id":"shot1","link":"https://i.imgur.com/shot1.png","deletehash":"dh1"}}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_json.len(),
                resp_json
            );
        }
    });

    let _env = crate::build_config::EnvVarGuard::set_many(&[
        ("PRISM_IMGUR_API_URL", Some(api_base.as_str())),
        ("PRISM_IMGUR_CLIENT_ID", Some("test-imgur-client")),
    ]);
    let _http_guard = crate::system::http::test_config_guard();

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let inst = store.create("Screenshots Pack", "", "1.21.1", "grass")?;
    let shots_dir = inst.game_dir().join("screenshots");
    fs::create_dir_all(&shots_dir)?;
    image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 80, 40, 255]))
        .save(shots_dir.join("2026-01-01_shot.png"))?;

    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    launcher.preferences.detach_dialogs = false;
    launcher.preferences.proxy_type = "None".into();
    launcher.apply_http_config();
    launcher.dialog = Some(Dialog::Edit(
        inst.clone(),
        EditPage::Screenshots,
        NotesDraft::load(&launcher.store, &inst),
    ));

    let screen = vec2(1160.0, 820.0);
    let run_shell = |launcher: &mut Launcher, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, screen)),
                events,
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        )
    };
    let click = |pos: Pos2, pressed: bool| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let click_label = |launcher: &mut Launcher, out: &egui::FullOutput, label: &str| -> Result<egui::FullOutput> {
        let texts = collect_all_texts(out);
        let (_, rect) = texts
            .iter()
            .rfind(|(t, _)| t == label)
            .cloned()
            .with_context(|| {
                let labels: Vec<&str> = texts.iter().map(|(t, _)| t.as_str()).collect();
                format!("Missing {label}; texts={labels:?}")
            })?;
        let pos = rect.center();
        let _ = run_shell(launcher, vec![egui::Event::PointerMoved(pos), click(pos, true)]);
        Ok(run_shell(launcher, vec![click(pos, false)]))
    };

    let _ = run_shell(&mut launcher, vec![]);
    let out = run_shell(&mut launcher, vec![]);
    let _ = click_label(&mut launcher, &out, "2026-01-01_shot")?;
    let out = run_shell(&mut launcher, vec![]);
    let _ = click_label(&mut launcher, &out, "Upload")?;
    let _ = run_shell(&mut launcher, vec![]);
    let confirm_out = run_shell(&mut launcher, vec![]);
    let _ = click_label(&mut launcher, &confirm_out, "Yes")?;
    let _ = run_shell(&mut launcher, vec![]);
    let progress_overlay = run_shell(&mut launcher, vec![]);

    assert!(launcher.editor_page_state.screenshots_upload_active);
    let prog = Arc::clone(
        &launcher
            .active_progress
            .as_ref()
            .context("Imgur upload must attach active_progress")?
            .progress,
    );
    assert_eq!(prog.snapshot().status, "Uploading screenshot...");
    assert!(prog.snapshot().show_abort);
    find_label_recursive(&progress_overlay, "Uploading screenshot...")?;
    find_label_recursive(&progress_overlay, "Abort")?;

    // Happy path finishes and presents UploadResult modal.
    let _ = gate_tx.send(());
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(launcher.active_progress.is_none());
    assert!(!launcher.editor_page_state.screenshots_upload_active);
    assert!(launcher.editor_page_state.screenshots_page.has_modal());
    let _ = run_shell(&mut launcher, vec![]);
    let res_out = run_shell(&mut launcher, vec![]);
    assert!(
        collect_all_texts(&res_out)
            .iter()
            .any(|(t, _)| t.contains("Upload finished")),
        "Expected Upload finished modal title"
    );
    find_label_recursive(&res_out, "Copy URL")?;
    let _ = click_label(&mut launcher, &res_out, "OK")?;
    assert!(!launcher.editor_page_state.screenshots_page.has_modal());

    // Abort path suppresses Failed to upload screenshots! modal and sets flash.
    let out = run_shell(&mut launcher, vec![]);
    let _ = click_label(&mut launcher, &out, "Upload")?;
    let _ = run_shell(&mut launcher, vec![]);
    let confirm_out2 = run_shell(&mut launcher, vec![]);
    let _ = click_label(&mut launcher, &confirm_out2, "Yes")?;
    let _ = run_shell(&mut launcher, vec![]);
    let abort_overlay = run_shell(&mut launcher, vec![]);
    let abort_prog = Arc::clone(&launcher.active_progress.as_ref().unwrap().progress);
    let _ = click_label(&mut launcher, &abort_overlay, "Abort")?;
    assert!(abort_prog.is_cancelled());
    let _ = gate_tx.send(());
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.active_progress.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(launcher.active_progress.is_none());
    assert!(!launcher.editor_page_state.screenshots_upload_active);
    assert!(!launcher.editor_page_state.screenshots_page.has_modal());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Screenshot upload cancelled.");
    Ok(())
}

#[test]
fn worlds_tab_guards_drops_under_modals_and_uses_active_progress_for_import_and_copy() -> Result<()> {
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};

    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().join("store"))?;
    let inst = store.create("Worlds Flow Pack", "", "1.21.1", "grass")?;
    let saves_dir = inst.game_dir().join("saves");
    let origin = saves_dir.join("Origin");
    fs::create_dir_all(&origin)?;
    fs::write(origin.join("level.dat"), b"placeholder")?;

    let zip_path = root.path().join("packed.zip");
    {
        let mut zw = ZipWriter::new(fs::File::create(&zip_path)?);
        let opts = SimpleFileOptions::default();
        zw.start_file("wrapper/PackedWorld/level.dat", opts)?;
        zw.write_all(b"packed")?;
        zw.finish()?;
    }

    let ctx = Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut launcher = Launcher::new_with_context(&ctx, store);
    launcher.news_checked = true;
    launcher.preferences.detach_dialogs = false;
    launcher.world_join_support.insert(inst.id.clone(), Request::Ready(false));
    launcher.dialog = Some(Dialog::Edit(
        inst.clone(),
        EditPage::Worlds,
        NotesDraft::load(&launcher.store, &inst),
    ));

    let screen = vec2(1160.0, 820.0);
    let run_shell = |launcher: &mut Launcher, events: Vec<egui::Event>, dropped_files: Vec<egui::DroppedFile>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, screen)),
                events,
                dropped_files,
                ..Default::default()
            },
            |ctx| launcher.update_shell(ctx),
        )
    };
    let click = |pos: Pos2, pressed: bool| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let click_label = |launcher: &mut Launcher, out: &egui::FullOutput, label: &str| -> Result<egui::FullOutput> {
        let texts = collect_all_texts(out);
        let (_, rect) = texts
            .iter()
            .rfind(|(t, _)| t == label)
            .cloned()
            .with_context(|| {
                let labels: Vec<&str> = texts.iter().map(|(t, _)| t.as_str()).collect();
                format!("Missing {label}; texts={labels:?}")
            })?;
        let pos = rect.center();
        let _ = run_shell(launcher, vec![egui::Event::PointerMoved(pos), click(pos, true)], vec![]);
        let _ = run_shell(launcher, vec![click(pos, false)], vec![]);
        Ok(run_shell(launcher, vec![], vec![]))
    };
    let wait_for_world_task = |launcher: &mut Launcher| {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && launcher.active_progress.is_some() {
            launcher.events(&ctx);
            thread::sleep(Duration::from_millis(10));
        }
        assert!(launcher.active_progress.is_none());
        assert!(launcher.error.is_none());
    };

    // 1. Open Copy InputName modal -> dropped .zip must be IGNORED while worlds_page.has_modal().
    let _ = run_shell(&mut launcher, vec![], vec![]);
    let out = run_shell(&mut launcher, vec![], vec![]);
    let out = click_label(&mut launcher, &out, "Origin")?;
    click_label(&mut launcher, &out, "Data Packs")?;
    assert!(launcher.editor_page_state.worlds_page.data_packs_open());
    let packs = run_shell(&mut launcher, vec![], vec![]);
    assert!(collect_all_texts(&packs).iter().any(|(t, _)| t.starts_with("Data packs for Origin")));
    let out = click_label(&mut launcher, &packs, "Close")?;
    assert!(!launcher.editor_page_state.worlds_page.has_modal());
    assert!(matches!(launcher.dialog, Some(Dialog::Edit(_, EditPage::Worlds, _))));
    assert!(origin.join("datapacks").is_dir());
    let modal_out = click_label(&mut launcher, &out, "Copy")?;
    assert!(launcher.editor_page_state.worlds_page.has_modal());

    let _ = run_shell(
        &mut launcher,
        vec![],
        vec![egui::DroppedFile {
            path: Some(zip_path.clone()),
            ..Default::default()
        }],
    );
    assert!(launcher.active_progress.is_none());
    assert!(!saves_dir.join("PackedWorld").exists());

    let _ = click_label(&mut launcher, &modal_out, "Cancel")?;
    assert!(!launcher.editor_page_state.worlds_page.has_modal());

    // 2. Dropped .zip must be IGNORED when active_progress disables the Worlds tab (!ui.is_enabled()).
    let _busy_prog = launcher.begin_active_progress(&ctx, "Please wait...", "Other work");
    let _ = run_shell(
        &mut launcher,
        vec![],
        vec![egui::DroppedFile {
            path: Some(zip_path.clone()),
            ..Default::default()
        }],
    );
    assert_eq!(
        launcher.active_progress.as_ref().unwrap().progress.snapshot().status,
        "Other work"
    );
    assert!(!saves_dir.join("PackedWorld").exists());
    launcher.clear_active_progress();
    let _ = run_shell(&mut launcher, vec![], vec![]);

    // 3. Dropped .zip when enabled & modal-free attaches active_progress ("Importing world...") and refreshes worlds.
    let _ = run_shell(
        &mut launcher,
        vec![],
        vec![egui::DroppedFile {
            path: Some(zip_path),
            ..Default::default()
        }],
    );
    assert!(launcher.active_progress.is_some());
    assert_eq!(
        launcher.active_progress.as_ref().unwrap().progress.snapshot().status,
        "Importing world..."
    );
    assert!(launcher.active_progress.as_ref().unwrap().progress.snapshot().show_abort);
    wait_for_world_task(&mut launcher);
    assert_eq!(launcher.flash, "Imported world 'PackedWorld'.");
    assert!(saves_dir.join("PackedWorld").is_dir());
    let after_import_out = run_shell(&mut launcher, vec![], vec![]);
    find_label_recursive(&after_import_out, "PackedWorld")?;

    let click_label_2 = |launcher: &mut Launcher, out: &egui::FullOutput, label: &str| -> Result<egui::FullOutput> {
        let texts = collect_all_texts(out);
        let (_, rect) = texts
            .iter()
            .rfind(|(t, _)| t == label)
            .cloned()
            .with_context(|| {
                let labels: Vec<&str> = texts.iter().map(|(t, _)| t.as_str()).collect();
                format!("Missing {label}; texts={labels:?}")
            })?;
        let pos = rect.center();
        let _ = run_shell(launcher, vec![egui::Event::PointerMoved(pos), click(pos, true)], vec![]);
        Ok(run_shell(launcher, vec![click(pos, false)], vec![]))
    };

    // 4. Copy world OK runs in background under active_progress ("Copying world...") and refreshes worlds.
    let out = click_label(&mut launcher, &after_import_out, "Origin")?;
    assert!(launcher.editor_page_state.worlds_page.has_selected_world());
    let icon = find_label_recursive(&out, "Reset Icon")?;
    let reset_view = run_shell(&mut launcher, vec![egui::Event::PointerMoved(icon)], vec![]);
    let button_color = |label| reset_view.shapes.iter().find_map(|item| match &item.shape {
        egui::Shape::Text(t) if t.galley.text() == label => Some(t.override_text_color.unwrap_or(t.fallback_color)),
        _ => None,
    });
    assert!(button_color("Reset Icon").is_some());
    assert_eq!(button_color("Reset Icon"), button_color("Copy Seed"));
    let _ = click_label(&mut launcher, &reset_view, "Copy")?;
    let _ = run_shell(&mut launcher, vec![], vec![]);
    let copy_modal_out = run_shell(
        &mut launcher,
        vec![
            egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
            egui::Event::Text("DupeWorld".into()),
        ],
        vec![],
    );
    let copy_prog_out = click_label_2(&mut launcher, &copy_modal_out, "OK")?;
    assert!(launcher.active_progress.is_some());
    assert_eq!(
        launcher.active_progress.as_ref().unwrap().progress.snapshot().status,
        "Copying world..."
    );
    find_label_recursive(&copy_prog_out, "Abort")?;
    wait_for_world_task(&mut launcher);
    assert_eq!(launcher.flash, "Copied world 'DupeWorld'.");
    assert!(!launcher.editor_page_state.worlds_page.has_selected_world());
    assert!(saves_dir.join("DupeWorld").is_dir());
    let after_copy_out = run_shell(&mut launcher, vec![], vec![]);
    find_label_recursive(&after_copy_out, "DupeWorld")?;

    // A folder drop imports the world by its NBT name and preserves the source.
    let source_folder = root.path().join("External World");
    fs::create_dir(&source_folder)?;
    let mut level = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    level.write_all(b"\x0A\x00\x00\x0A\x00\x04Data\x08\x00\x09LevelName\x00\x0CFolder World\x00\x00")?;
    let level = level.finish()?;
    fs::write(source_folder.join("level.dat"), &level)?;
    let marker = b"world data fixture";
    fs::write(source_folder.join("playerdata.dat"), marker)?;
    let drop_folder = |launcher: &mut Launcher, path: &Path| {
        let _ = run_shell(
            launcher,
            vec![],
            vec![egui::DroppedFile { path: Some(path.to_owned()), ..Default::default() }],
        );
        assert!(launcher.active_progress.is_some());
        wait_for_world_task(launcher);
    };
    drop_folder(&mut launcher, &source_folder);
    assert_eq!(launcher.flash, "Imported world 'Folder World'.");
    let imported_folder = saves_dir.join("Folder World");
    let after_folder_drop = run_shell(&mut launcher, vec![], vec![]);
    find_label_recursive(&after_folder_drop, "Folder World")?;

    let saves_count = fs::read_dir(&saves_dir)?.count();
    drop_folder(&mut launcher, &imported_folder);
    assert_eq!(fs::read_dir(&saves_dir)?.count(), saves_count);
    for folder in [&source_folder, &imported_folder] {
        assert_eq!(fs::read(folder.join("level.dat"))?, level);
        assert_eq!(fs::read(folder.join("playerdata.dat"))?, marker);
    }

    // Aborted Event::WorldTaskFinished clears active_progress and suppresses error modal.
    let abort_prog = launcher.begin_active_progress(&ctx, "Please wait...", "Copying world...");
    abort_prog.abort();
    let _ = launcher.tx.send(Event::WorldTaskFinished {
        saves_dir: saves_dir.clone(),
        kind: WorldTaskKind::Copy,
        imported: Vec::new(),
        errors: vec!["World copy cancelled".into()],
        aborted: true,
    });
    launcher.events(&ctx);
    assert!(launcher.active_progress.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "World operation cancelled.");

    // Partially-committed multi-zip abort invalidates worlds_page + cache and flashes summary.
    let partial_prog = launcher.begin_active_progress(&ctx, "Please wait...", "Importing worlds...");
    partial_prog.abort();
    let _ = launcher.tx.send(Event::WorldTaskFinished {
        saves_dir: saves_dir.clone(),
        kind: WorldTaskKind::Import,
        imported: vec![saves_dir.join("PackedWorld")],
        errors: Vec::new(),
        aborted: true,
    });
    launcher.events(&ctx);
    assert!(launcher.active_progress.is_none());
    assert!(launcher.error.is_none());
    assert_eq!(launcher.flash, "Imported 1 world(s); remaining import cancelled.");
    assert!(
        launcher
            .editor_tab_caches
            .worlds
            .get(&saves_dir)
            .is_some_and(|tab| tab.dirty)
    );
    Ok(())
}

#[test]
fn msa_login_default_account_reauth_replacement_and_refresh_race_guards() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let instance = store.create("Reauth Pack", "", "1.21.1", "grass")?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);

    let first_msa = Account {
        id: "msa-first".into(),
        account_type: auth::AccountType::Msa,
        uuid: "11111111111111111111111111111111".into(),
        username: "FirstUser".into(),
        msa_client_id: "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb".into(),
        validity: auth::Validity::Certain,
        ..Default::default()
    };
    launcher.finish_msa_login(
        &ctx,
        super::msa_login_dialog::MsaLoginContext::SettingsAccounts,
        first_msa,
    );
    assert_eq!(launcher.preferences.active_account, "msa-first");

    // Adding a 2nd account must NOT hijack active_account from the 1st default account.
    let second_msa = Account {
        id: "msa-second".into(),
        account_type: auth::AccountType::Msa,
        uuid: "22222222222222222222222222222222".into(),
        username: "SecondUser".into(),
        msa_client_id: "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb".into(),
        validity: auth::Validity::Certain,
        ..Default::default()
    };
    launcher.finish_msa_login(
        &ctx,
        super::msa_login_dialog::MsaLoginContext::SettingsAccounts,
        second_msa,
    );
    assert_eq!(launcher.accounts.len(), 2);
    assert_eq!(launcher.preferences.active_account, "msa-first");

    // Cancelled refresh restores Unchecked without stamping Errored, and stale outcomes for removed accounts are ignored.
    let first = launcher.accounts[0].clone();
    launcher.apply_account_refresh_outcome(
        &ctx,
        &first,
        crate::system::msa::AuthFlowOutcome {
            account: launcher.accounts[0].clone(),
            state: auth::AccountState::Errored,
            error: Some("Authentication canceled.".into()),
            network_error: false,
            server_unavailable: false,
        },
    );
    assert_eq!(
        launcher.account_states.get("msa-first").map(|s| s.state),
        Some(auth::AccountState::Unchecked)
    );
    let ghost = launcher.accounts[1].clone();
    auth::remove(&launcher.store.root, "msa-second")?;
    launcher.load_accounts();
    launcher.apply_account_refresh_outcome(
        &ctx,
        &ghost,
        crate::system::msa::AuthFlowOutcome {
            account: ghost.clone(),
            state: auth::AccountState::Online,
            error: None,
            network_error: false,
            server_unavailable: false,
        },
    );
    assert_eq!(launcher.accounts.len(), 1);

    // ReauthAndLaunch signing in as a new account replaces the expired default account and transfers default.
    launcher.pending_reauth_launch = Some((instance, None, "msa-first".into()));
    let replacement = Account {
        id: "msa-third".into(),
        account_type: auth::AccountType::Msa,
        uuid: "33333333333333333333333333333333".into(),
        username: "ThirdUser".into(),
        msa_client_id: "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb".into(),
        yggdrasil_token: Some(auth::StoredToken {
            token: "mc-live".into(),
            not_after: i64::MAX / 2,
            ..Default::default()
        }),
        entitlement: auth::MinecraftEntitlement {
            owns_minecraft: true,
            can_play_minecraft: true,
            validity: auth::Validity::Certain,
        },
        validity: auth::Validity::Certain,
        ..Default::default()
    };
    launcher.finish_msa_login(
        &ctx,
        super::msa_login_dialog::MsaLoginContext::ReauthAndLaunch,
        replacement,
    );
    assert_eq!(launcher.accounts.len(), 1);
    assert_eq!(launcher.accounts[0].account_key(), "msa-third");
    assert_eq!(launcher.preferences.active_account, "msa-third");
    if let Some(cancel) = &launcher.launcher_cancel {
        cancel.store(true, Ordering::Relaxed);
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && launcher.launcher_cancel.is_some() {
        launcher.events(&ctx);
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[test]
fn export_dialogs_match_upstream_layout_chrome_and_scoped_trees() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::new(root.path().to_owned())?;
    let inst = store.create("26.3 SMP", "GroupA", "1.21.1", "grass")?;
    fs::write(inst.path.join("prism-rust-launch.log"), "launch log")?;
    fs::create_dir_all(inst.game_dir().join("config"))?;
    fs::write(inst.game_dir().join("config/client.toml"), "ok = true")?;
    fs::create_dir_all(inst.game_dir().join("coremods"))?;
    fs::write(inst.game_dir().join("coremods/dummy.txt"), "x")?;
    fs::create_dir_all(inst.game_dir().join("mods/.index"))?;
    fs::write(inst.game_dir().join("mods/.index/sodium.pw.toml"), "slug = \"sodium\"")?;
    fs::write(inst.game_dir().join("mods/sodium.jar"), "jar")?;
    fs::write(inst.game_dir().join("extra.pw.toml"), "toml")?;
    fs::write(inst.path.join(".packignore"), "minecraft/coremods\n")?;

    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, store);
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    launcher.preferences.max_mb = Some(10_096);

    let render_at_size = |launcher: &mut Launcher, size: Vec2, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ctx| {
                launcher.show_dialog(ctx);
            },
        )
    };
    let collect_all_texts = |output: &egui::FullOutput| -> Vec<(String, egui::Rect)> {
        fn walk(shapes: &[egui::epaint::ClippedShape], out: &mut Vec<(String, egui::Rect)>) {
            for item in shapes {
                walk_shape(&item.shape, out);
            }
        }
        fn walk_shape(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(t) => {
                    out.push((
                        t.galley.job.text.clone(),
                        egui::Rect::from_min_size(t.pos, t.galley.rect.size()),
                    ));
                }
                egui::Shape::Vec(children) => {
                    for ch in children {
                        walk_shape(ch, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(&output.shapes, &mut out);
        out
    };
    let click = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };

    // 1. Detached viewport titles, exact upstream dimensions, and window button chrome (no _ / []).
    launcher.preferences.detach_dialogs = true;
    for (format, expected_title, expected_size) in [
        (
            super::pack_export::Format::PrismZip,
            super::message_box::message_viewport_title("Export Instance"),
            vec2(720.0, 625.0),
        ),
        (
            super::pack_export::Format::Modrinth,
            super::message_box::message_viewport_title("Export Modrinth Pack"),
            vec2(650.0, 532.0),
        ),
        (
            super::pack_export::Format::CurseForge,
            super::message_box::message_viewport_title("Export CurseForge Pack"),
            vec2(650.0, 532.0),
        ),
    ] {
        let form = PackExportForm::new_with_format(inst.clone(), format);
        let builder = Launcher::export_viewport_builder(&form);
        assert_eq!(builder.title.as_deref(), Some(expected_title.as_str()));
        assert_eq!(builder.inner_size, Some(expected_size));
        assert_eq!(builder.minimize_button, Some(false));
        assert_eq!(builder.maximize_button, Some(false));
        assert_eq!(builder.resizable, Some(true));
        launcher.dialog = Some(Dialog::Export(form));
        let _ = render_at_size(&mut launcher, vec2(1024.0, 800.0), vec![]);
    }
    launcher.preferences.detach_dialogs = false;

    // 2. Export Instance (PrismZip): Name/Size header, auto-expanded minecraft, no tofu glyph, aligned footer.
    launcher.dialog = Some(Dialog::Export(PackExportForm::new_with_format(
        inst.clone(),
        super::pack_export::Format::PrismZip,
    )));
    let _ = render_at_size(&mut launcher, vec2(900.0, 720.0), vec![]);
    let zip_out = render_at_size(&mut launcher, vec2(900.0, 720.0), vec![]);
    let zip_texts = collect_all_texts(&zip_out);
    let has_text = |texts: &[(String, egui::Rect)], s: &str| texts.iter().any(|(t, _)| t == s);
    assert!(has_text(&zip_texts, "Name"));
    assert!(has_text(&zip_texts, "Size"));
    assert!(has_text(&zip_texts, "minecraft"));
    assert!(has_text(&zip_texts, "config"));
    assert!(has_text(&zip_texts, "coremods"));
    assert!(has_text(&zip_texts, "instance.cfg"));
    assert!(has_text(&zip_texts, "mmc-pack.json"));
    assert!(!has_text(&zip_texts, "▸") && !has_text(&zip_texts, "▾"));
    let zip_ok = find_label_recursive(&zip_out, "OK")?;
    let zip_cancel = find_label_recursive(&zip_out, "Cancel")?;
    assert!((zip_ok.y - zip_cancel.y).abs() < 2.0);
    if !cfg!(target_os = "macos") {
        assert!(zip_ok.x < zip_cancel.x);
    }

    // 3. Export Modrinth Pack: Description + full-width Options, Summary (no colon), QTreeView at game_dir(), no Select all.
    launcher.dialog = Some(Dialog::Export(PackExportForm::new_with_format(
        inst.clone(),
        super::pack_export::Format::Modrinth,
    )));
    let _ = render_at_size(&mut launcher, vec2(900.0, 720.0), vec![]);
    let mr_out = render_at_size(&mut launcher, vec2(900.0, 720.0), vec![]);
    let mr_texts = collect_all_texts(&mr_out);
    for required in [
        "Description",
        "Options",
        "Name:",
        "Version:",
        "Summary",
        "Files",
        "Mark disabled files as optional",
        "26.3 SMP",
        "1.0.0",
        "config",
        "mods",
        "OK",
        "Cancel",
    ] {
        assert!(has_text(&mr_texts, required), "Missing Modrinth label `{required}`");
    }
    for forbidden in [
        "Summary:",
        "Author:",
        "Recommended Memory:",
        "Select all",
        "Clear selection",
        "minecraft",
        "instance.cfg",
        "prism-rust-launch.log",
        ".index",
        "extra.pw.toml",
    ] {
        assert!(!has_text(&mr_texts, forbidden), "Unexpected Modrinth label `{forbidden}`");
    }
    // Verify Description and Options GroupBoxes both span full width cleanly (no half-width Options box).
    let collect_stroked_boxes = |output: &egui::FullOutput| -> Vec<egui::Rect> {
        let mut rects = Vec::new();
        for item in &output.shapes {
            if let egui::Shape::Rect(r) = &item.shape
                && r.stroke != egui::Stroke::NONE
                && r.rect.width() > 300.0
                && r.rect.height() > 100.0
            {
                rects.push(r.rect);
            }
        }
        rects
    };
    let mr_boxes = collect_stroked_boxes(&mr_out);
    let desc_box = mr_boxes
        .iter()
        .find(|r| r.contains(mr_texts.iter().find(|(t, _)| t == "Summary").unwrap().1.center()))
        .copied()
        .context("Missing Description GroupBox stroke rect")?;
    let opts_box = mr_boxes
        .iter()
        .find(|r| r.contains(mr_texts.iter().find(|(t, _)| t == "Files").unwrap().1.center()))
        .copied()
        .context("Missing Options GroupBox stroke rect")?;
    assert!((desc_box.width() - opts_box.width()).abs() < 2.0);
    assert!((desc_box.left() - opts_box.left()).abs() < 2.0);
    assert!(opts_box.width() > 580.0, "Options box should span full dialog width");

    // Clicking config checkbox in Modrinth unchecks config via pointer click.
    let (_, config_rect) = mr_texts
        .iter()
        .find(|(t, _)| t == "config")
        .context("Missing config row")?;
    let config_chk_pos = pos2(config_rect.left() - 32.0, config_rect.center().y);
    let _ = render_at_size(
        &mut launcher,
        vec2(900.0, 720.0),
        vec![egui::Event::PointerMoved(config_chk_pos), click(config_chk_pos, true)],
    );
    let _ = render_at_size(
        &mut launcher,
        vec2(900.0, 720.0),
        vec![click(config_chk_pos, false)],
    );
    let _ = render_at_size(&mut launcher, vec2(900.0, 720.0), vec![]);
    if let Some(Dialog::Export(ref mut form)) = launcher.dialog {
        assert!(form.can_export());
        form.save_choices(&launcher.store)?;
        assert!(launcher.store.export_settings(&inst).is_ok());
        assert!(
            fs::read_to_string(inst.path.join(".packignore"))?
                .lines()
                .any(|line| line == "minecraft/config"),
            "Clicking config checkbox must block minecraft/config in .packignore"
        );
    }

    // Check Name header sorts Modrinth folders in descending order when clicked (config < coremods < mods -> mods first).
    let (_, name_hdr_rect) = mr_texts
        .iter()
        .find(|(t, _)| t == "Name")
        .context("Missing Name header")?
        .clone();
    let _ = render_at_size(
        &mut launcher,
        vec2(900.0, 720.0),
        vec![egui::Event::PointerMoved(name_hdr_rect.center()), click(name_hdr_rect.center(), true)],
    );
    let mr_sorted = render_at_size(
        &mut launcher,
        vec2(900.0, 720.0),
        vec![click(name_hdr_rect.center(), false)],
    );
    let sorted_texts = collect_all_texts(&mr_sorted);
    let mods_y = sorted_texts.iter().find(|(t, _)| t == "mods").unwrap().1.min.y;
    let config_y = sorted_texts.iter().find(|(t, _)| t == "config").unwrap().1.min.y;
    assert!(mods_y < config_y, "Clicking Name header twice/once should flip config/mods order");

    // 4. Export CurseForge Pack: Description with Author:, Options with 10096 MiB spinbox + scoped tree, Cancel saves choices.
    launcher.dialog = Some(Dialog::Export(PackExportForm::new_with_format(
        inst.clone(),
        super::pack_export::Format::CurseForge,
    )));
    let _ = render_at_size(&mut launcher, vec2(900.0, 720.0), vec![]);
    let cf_out = render_at_size(&mut launcher, vec2(900.0, 720.0), vec![]);
    let cf_texts = collect_all_texts(&cf_out);
    for required in [
        "Description",
        "Options",
        "Name:",
        "Version:",
        "Author:",
        "Recommended Memory:",
        "10096 MiB",
        "Files",
        "Mark disabled files as optional",
        "config",
        "mods",
        "OK",
        "Cancel",
    ] {
        assert!(has_text(&cf_texts, required), "Missing CurseForge label `{required}`");
    }
    for forbidden in [
        "Summary",
        "minecraft",
        "instance.cfg",
        "prism-rust-launch.log",
        ".index",
        "extra.pw.toml",
    ] {
        assert!(!has_text(&cf_texts, forbidden), "Unexpected CurseForge label `{forbidden}`");
    }

    // Cancel persists settings cleanly matching QDialog::done().
    let cancel_pos = find_label_recursive(&cf_out, "Cancel")?;
    let _ = render_at_size(
        &mut launcher,
        vec2(900.0, 720.0),
        vec![egui::Event::PointerMoved(cancel_pos), click(cancel_pos, true)],
    );
    let _ = render_at_size(
        &mut launcher,
        vec2(900.0, 720.0),
        vec![click(cancel_pos, false)],
    );
    assert!(launcher.dialog.is_none());
    let saved_cfg = launcher.store.export_settings(&inst)?;
    assert_eq!(saved_cfg.get("ExportVersion").as_deref(), Some("1.0.0"));
    assert_eq!(saved_cfg.get("ExportOptionalFiles").as_deref(), Some("true"));
    Ok(())
}

