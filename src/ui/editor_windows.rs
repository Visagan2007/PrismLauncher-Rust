use super::*;

type EditorId = uuid::Uuid;

#[derive(Default)]
struct EditorState {
    selected_editor: Option<String>,
    managed_pack: Option<ManagedPackEditor>,
    resource_browser: Option<resource_browser::ResourceBrowserModal>,
    resource_update_dialog: Option<resource_browser::ResourceUpdateDialog>,
    editor_search: String,
    editor_selected_component: Option<usize>,
    editor_selected_item: Option<PathBuf>,
    editor_log_wrap_lines: bool,
    editor_log_color_lines: bool,
    editor_log_search: String,
    editor_log_scroll_to_match: bool,
    editor_log_scroll_to_bottom: bool,
    editor_log_focus_search: bool,
    editor_show_mod_downloader: bool,
    editor_selected_log_file: Option<String>,
    editor_cached_other_log: Option<CachedLog>,
    editor_other_log_wrap_lines: bool,
    editor_other_log_color_lines: bool,
    editor_other_log_search: String,
    editor_other_log_scroll_to_match: bool,
    editor_other_log_scroll_to_bottom: bool,
    editor_other_log_focus_search: bool,
    editor_other_log_confirm_delete_all: Option<(Vec<(PathBuf, String)>, MessageBoxState)>,
    editor_other_log_confirm_delete_one: Option<(PathBuf, MessageBoxState)>,
    log_upload_in_flight: bool,
    editor_page_state: EditInstanceState,
    java_test_status: Option<String>,
    java_test_ok: bool,
    java_test_request: Option<u64>,
    java_discovery: JavaDiscovery,
    managed_java_install: ManagedJavaInstall,
}

impl EditorState {
    fn swap(&mut self, launcher: &mut Launcher) {
        macro_rules! swap {
            ($($field:ident),* $(,)?) => {
                $(std::mem::swap(&mut self.$field, &mut launcher.$field);)*
            };
        }
        swap!(
            selected_editor,
            managed_pack,
            resource_browser,
            resource_update_dialog,
            editor_search,
            editor_selected_component,
            editor_selected_item,
            editor_log_wrap_lines,
            editor_log_color_lines,
            editor_log_search,
            editor_log_scroll_to_match,
            editor_log_scroll_to_bottom,
            editor_log_focus_search,
            editor_show_mod_downloader,
            editor_selected_log_file,
            editor_cached_other_log,
            editor_other_log_wrap_lines,
            editor_other_log_color_lines,
            editor_other_log_search,
            editor_other_log_scroll_to_match,
            editor_other_log_scroll_to_bottom,
            editor_other_log_focus_search,
            editor_other_log_confirm_delete_all,
            editor_other_log_confirm_delete_one,
            log_upload_in_flight,
            editor_page_state,
            java_test_status,
            java_test_ok,
            java_test_request,
            java_discovery,
            managed_java_install,
        );
    }
}

pub(super) struct EditorWindow {
    dialog: Dialog,
    state: EditorState,
    sender: mpsc::Sender<Event>,
    identity: Option<uuid::Uuid>,
    focus: bool,
    pending_dialog: Option<Dialog>,
}

impl EditorWindow {
    fn instance(&self) -> &Instance {
        let Dialog::Edit(instance, _, _) = &self.dialog else {
            unreachable!()
        };
        instance
    }

    fn backup_dialog(&self) -> Dialog {
        let Dialog::Edit(instance, page, notes) = &self.dialog else {
            unreachable!()
        };
        Dialog::Edit(instance.clone(), *page, notes.clone())
    }
}

pub(super) fn viewport_id(id: EditorId) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("instance-editor", id))
}

impl Launcher {
    pub(super) fn open_instance_editor(&mut self, ctx: &Context, instance: Instance, log: bool) {
        if self.focus_native_editor(ctx, &instance.id, log) {
            return;
        }
        // Embedded integrations and standalone CLI editors keep their existing single-dialog flow.
        if !self.prefer_detached_dialogs()
            || ctx.embed_viewports()
            || self.standalone_exit.is_some()
        {
            self.open_edit_log(instance);
            return;
        }
        self.open_native_editor(ctx, instance);
    }

    pub(super) fn open_native_editor(&mut self, ctx: &Context, instance: Instance) {
        if self.focus_native_editor(ctx, &instance.id, false) {
            return;
        }
        let id = uuid::Uuid::new_v4();
        let (sender, receiver) = mpsc::channel::<Event>();
        let global = self.root_event_sender.clone();
        let wake = ctx.clone();
        if let Err(error) = thread::Builder::new()
            .name("instance-editor-events".into())
            .spawn(move || {
                for event in receiver {
                    if global
                        .send(Event::EditorScoped(id, Box::new(event)))
                        .is_err()
                    {
                        break;
                    }
                    wake.request_repaint_of(egui::ViewportId::ROOT);
                }
            })
        {
            self.show_error(error.into());
            return;
        }
        let managed_pack = match ManagedPackEditor::open(&instance) {
            Ok(editor) => editor,
            Err(error) => {
                self.show_error(error.context("Read managed pack metadata"));
                None
            }
        };
        let notes = NotesDraft::load(&self.store, &instance);
        let state = EditorState {
            selected_editor: Some(instance.id.clone()),
            managed_pack,
            editor_log_wrap_lines: true,
            editor_log_color_lines: true,
            editor_other_log_wrap_lines: true,
            editor_other_log_color_lines: true,
            java_test_ok: true,
            ..Default::default()
        };
        self.native_editors.insert(
            id,
            EditorWindow {
                identity: instance.persisted_uuid(),
                dialog: Dialog::Edit(instance, EditPage::Log, notes),
                state,
                sender,
                focus: true,
                pending_dialog: None,
            },
        );
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    pub(super) fn focus_native_editor(
        &mut self,
        ctx: &Context,
        instance_id: &str,
        log: bool,
    ) -> bool {
        if let Some(id) = self.rendering_editor
            && self.selected_editor.as_deref() == Some(instance_id)
        {
            if log && let Some(Dialog::Edit(_, page, _)) = &mut self.dialog {
                *page = EditPage::Log;
            }
            ctx.send_viewport_cmd_to(viewport_id(id), egui::ViewportCommand::Focus);
            return true;
        }
        for (id, editor) in &mut self.native_editors {
            if editor.instance().id == instance_id {
                if log && let Dialog::Edit(_, page, _) = &mut editor.dialog {
                    *page = EditPage::Log;
                }
                editor.focus = true;
                ctx.send_viewport_cmd_to(viewport_id(*id), egui::ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd_to(viewport_id(*id), egui::ViewportCommand::Focus);
                return true;
            }
        }
        false
    }

    pub(super) fn native_editor_log_open(&self, instance_id: &str) -> bool {
        self.native_editors.values().any(|editor| {
            matches!(&editor.dialog,
            Dialog::Edit(instance, EditPage::Log, _) if instance.id == instance_id)
        })
    }

    pub(super) fn native_editor_automatic_java_changed(&mut self, instance_id: &str) {
        for editor in self.native_editors.values_mut() {
            if editor.instance().id == instance_id {
                editor.state.editor_page_state.settings_page.automatic_java_changed(instance_id);
            }
        }
    }

    pub(super) fn rebind_native_editors(&mut self, old: &str, new: &Instance) {
        for editor in self.native_editors.values_mut() {
            if let Dialog::Edit(instance, _, _) = &mut editor.dialog
                && instance.id == old
            {
                instance.clone_from(new);
                editor.state.selected_editor = Some(new.id.clone());
                editor
                    .state
                    .editor_page_state
                    .settings_page
                    .instance_moved(old, new);
                editor
                    .state
                    .editor_page_state
                    .servers_page
                    .instance_moved(old, new);
                editor.state.resource_browser = None;
                editor.state.resource_update_dialog = None;
            }
        }
    }

    // Render and dispatch through the existing editor entry points while holding just this
    // editor's selection, drafts and request state in the launcher.
    fn with_native_editor(&mut self, id: EditorId, action: impl FnOnce(&mut Self)) {
        let Some(mut editor) = self.native_editors.remove(&id) else {
            return;
        };
        let backup = editor.backup_dialog();
        let instance_id = editor.instance().id.clone();
        let main_dialog = self.dialog.take();
        let main_selection = self.selected.replace(instance_id.clone());
        let main_sender = std::mem::replace(&mut self.tx, editor.sender.clone());
        editor.state.swap(self);
        self.selected_editor = Some(instance_id.clone());
        let previous_editor = self.rendering_editor.replace(id);
        let previous_restore = self.editor_restore.take();
        let had_error = self.error.is_some();
        self.dialog = Some(editor.dialog);
        action(self);
        let returned = self.dialog.take();
        let restored = self.editor_restore.take();
        self.rendering_editor = previous_editor;
        self.editor_restore = previous_restore;
        if !had_error && self.error.is_some() {
            self.editor_error_owner = Some(id);
        }
        self.tx = main_sender;
        self.selected =
            main_selection.filter(|id| self.instances.iter().any(|item| &item.id == id));
        editor.state.swap(self);
        self.dialog = main_dialog;

        match returned {
            Some(dialog @ Dialog::Edit(..)) => editor.dialog = dialog,
            Some(child) => {
                editor.dialog = restored.unwrap_or(backup);
                self.edit_return = None;
                if self.dialog.is_none() {
                    self.dialog = Some(child);
                    self.editor_modal_owner = Some(id);
                } else {
                    editor.pending_dialog = Some(child);
                }
            }
            None => return,
        }
        self.native_editors.insert(id, editor);
    }

    pub(super) fn show_native_editors(&mut self, ctx: &Context) -> bool {
        let mut error_shown = false;
        let ids: Vec<_> = self.native_editors.keys().copied().collect();
        for id in ids {
            let Some(editor) = self.native_editors.get_mut(&id) else {
                continue;
            };
            let current = self
                .instances
                .iter()
                .find(|instance| instance.id == editor.instance().id);
            if current.is_none_or(|instance| {
                self.instance_uuids.get(&instance.id).copied() != editor.identity
            }) {
                self.native_editors.remove(&id);
                ctx.send_viewport_cmd_to(viewport_id(id), egui::ViewportCommand::Close);
                continue;
            }
            if self.dialog.is_none()
                && let Some(child) = editor.pending_dialog.take()
            {
                self.dialog = Some(child);
                self.editor_modal_owner = Some(id);
            }
            let focus = std::mem::take(&mut editor.focus);
            let blocked = self.dialog.is_some()
                || self.active_progress.is_some()
                || self.modpack_install.is_some()
                || self.msa_login.is_some()
                || self.error.is_some();
            let error_host = self.editor_error_owner == Some(id)
                && self.dialog.is_none()
                && self.active_progress.is_none()
                && self.modpack_install.is_none()
                && self.msa_login.is_none();
            self.with_native_editor(id, |launcher| {
                error_shown |= launcher.show_dialog_layered(ctx, error_host, blocked);
                if focus {
                    ctx.send_viewport_cmd_to(
                        viewport_id(id),
                        egui::ViewportCommand::Minimized(false),
                    );
                    ctx.send_viewport_cmd_to(viewport_id(id), egui::ViewportCommand::Focus);
                }
            });
        }
        if self.error.is_none() {
            self.editor_error_owner = None;
        }
        error_shown
    }

    pub(super) fn dispatch_editor_event(&mut self, ctx: &Context, id: EditorId, event: Event) {
        if self.native_editors.contains_key(&id) {
            if self.editor_modal_owner == Some(id)
                && matches!(self.dialog, Some(Dialog::Settings(_)))
                && matches!(
                    &event,
                    Event::JavaTestFinished(..)
                        | Event::JavaDiscovered(..)
                        | Event::ManagedJavaCatalog(..)
                        | Event::ManagedJavaFinished(..)
                )
            {
                self.with_editor_modal(id, |launcher| launcher.handle_event(ctx, event));
            } else {
                self.with_native_editor(id, |launcher| launcher.handle_event(ctx, event));
            }
            ctx.request_repaint_of(viewport_id(id));
        } else if !matches!(
            event,
            Event::LoaderVersions(..)
                | Event::ComponentVersions(..)
                | Event::ResourceBrowser(..)
                | Event::ResourceUpdatesChecked(..)
                | Event::ManagedPack(..)
                | Event::ServersPinged { .. }
                | Event::JavaTestFinished(..)
                | Event::JavaDiscovered(..)
                | Event::ManagedJavaCatalog(..)
        ) {
            // Process-wide work, such as a running game, survives closing its editor.
            self.handle_event(ctx, event);
        }
    }

    pub(super) fn show_editor_owned_dialog(
        &mut self,
        ctx: &Context,
        allow_error: bool,
        blocked: bool,
    ) -> bool {
        let Some(id) = self.editor_modal_owner else {
            return self.show_dialog_layered(ctx, allow_error, blocked);
        };
        self.with_editor_modal(id, |launcher| {
            launcher.show_dialog_layered(ctx, allow_error, blocked)
        })
    }

    fn with_editor_modal<R>(&mut self, id: EditorId, action: impl FnOnce(&mut Self) -> R) -> R {
        let Some(mut editor) = self.native_editors.remove(&id) else {
            self.editor_modal_owner = None;
            return action(self);
        };
        let main_selection = self.selected.replace(editor.instance().id.clone());
        let main_sender = std::mem::replace(&mut self.tx, editor.sender.clone());
        editor.state.swap(self);
        let previous_editor = self.rendering_editor.replace(id);
        let result = action(self);
        self.rendering_editor = previous_editor;
        self.tx = main_sender;
        self.selected = main_selection;
        editor.state.swap(self);
        self.native_editors.insert(id, editor);
        if self.dialog.is_none() {
            self.editor_modal_owner = None;
        }
        result
    }

    pub(super) fn close_native_editor(&mut self, ctx: &Context, instance_id: &str) -> bool {
        let Some(id) = self
            .native_editors
            .iter()
            .find_map(|(id, editor)| (editor.instance().id == instance_id).then_some(*id))
        else {
            return true;
        };
        self.with_native_editor(id, |launcher| {
            let Some(Dialog::Edit(instance, page, mut notes)) = launcher.dialog.take() else {
                return;
            };
            if !launcher.finish_edit_instance_close(&instance, &mut notes) {
                launcher.dialog = Some(Dialog::Edit(instance, page, notes));
            }
        });
        if self.native_editors.contains_key(&id) {
            false
        } else {
            ctx.send_viewport_cmd_to(viewport_id(id), egui::ViewportCommand::Close);
            true
        }
    }

    pub(super) fn close_all_native_editors(&mut self, ctx: &Context) -> bool {
        let ids: Vec<_> = self
            .native_editors
            .values()
            .map(|editor| editor.instance().id.clone())
            .collect();
        ids.into_iter().all(|id| self.close_native_editor(ctx, &id))
    }

    pub(super) fn flush_native_editor(&mut self, instance_id: &str) -> bool {
        let Some(id) = self
            .native_editors
            .iter()
            .find_map(|(id, editor)| (editor.instance().id == instance_id).then_some(*id))
        else {
            return true;
        };
        let mut saved = false;
        self.with_native_editor(id, |launcher| {
            let Some(Dialog::Edit(instance, page, mut notes)) = launcher.dialog.take() else {
                return;
            };
            saved = launcher.finish_edit_instance_close(&instance, &mut notes);
            launcher.dialog = Some(Dialog::Edit(instance, page, notes));
        });
        saved
    }

    pub(super) fn flush_all_native_editors(&mut self) -> bool {
        let ids: Vec<_> = self
            .native_editors
            .values()
            .map(|editor| editor.instance().id.clone())
            .collect();
        ids.into_iter().all(|id| self.flush_native_editor(&id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launching_another_instance_preserves_the_previous_console_and_producer() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let first = store.create("First", "", "1.21.1", "default")?;
        let second = store.create("Second", "", "1.21.1", "default")?;
        let mut launcher = Launcher::new_with_context(&Context::default(), store);
        launcher.begin_instance_console(&first.id);
        let first_producer = launcher.log_sink.clone();
        first_producer.push("first output".into());
        launcher.begin_instance_console(&second.id);
        launcher.log_sink.push("second output".into());
        first_producer.push("late first output".into());
        launcher.append_instance_log_line(&first.id, "first upload completed".into());
        assert_eq!(launcher.log, VecDeque::from(["second output".to_owned()]));
        assert_eq!(launcher.instance_consoles[&first.id].lines,
            VecDeque::from(["first output".to_owned(), "late first output".to_owned(), "first upload completed".to_owned()]));
        launcher.instance_consoles[&first.id].sink.set_paused(true);
        assert!(!launcher.log_sink.paused());
        Ok(())
    }

    #[test]
    fn independent_editors_preserve_drafts_focus_requests_and_scoped_events() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let first = store.create("First editor", "", "1.21.1", "grass")?;
        let second = store.create("Second editor", "", "1.21.1", "default")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.select(second.id.clone());
        launcher.open_native_editor(&ctx, first.clone());
        launcher.open_native_editor(&ctx, second.clone());
        assert!(launcher.dialog.is_none());
        assert!(!launcher.shell_busy());
        let first_id = launcher
            .native_editors
            .iter()
            .find(|(_, e)| e.instance().id == first.id)
            .unwrap()
            .0
            .to_owned();
        let second_id = launcher
            .native_editors
            .iter()
            .find(|(_, e)| e.instance().id == second.id)
            .unwrap()
            .0
            .to_owned();
        assert_ne!(viewport_id(first_id), viewport_id(second_id));
        launcher.with_native_editor(first_id, |launcher| {
            let Some(Dialog::Edit(_, page, notes)) = &mut launcher.dialog else {
                panic!("First editor")
            };
            *page = EditPage::Notes;
            notes.text = Arc::new("first unsaved notes".into());
            launcher.editor_search = "first search".into();
            launcher.log_upload_in_flight = true;
        });
        launcher.with_native_editor(second_id, |launcher| {
            let Some(Dialog::Edit(_, page, notes)) = &mut launcher.dialog else {
                panic!("Second editor")
            };
            *page = EditPage::Version;
            notes.text = Arc::new("second unsaved notes".into());
            launcher.editor_search = "second search".into();
            launcher.log_upload_in_flight = true;
        });
        assert_eq!(launcher.selected.as_deref(), Some(second.id.as_str()));
        assert!(launcher.focus_native_editor(&ctx, &first.id, false));
        launcher.open_native_editor(&ctx, first.clone());
        assert_eq!(launcher.native_editors.len(), 2);
        assert!(matches!(
            launcher.native_editors[&first_id].dialog,
            Dialog::Edit(_, EditPage::Notes, _)
        ));
        launcher.native_editors[&first_id]
            .sender
            .send(Event::LogUploaded {
                instance_id: first.id.clone(),
                is_live_log: false,
                result: Err(anyhow::anyhow!("fixture upload failed")),
            })?;
        let deadline = Instant::now() + Duration::from_secs(3);
        while launcher.native_editors[&first_id]
            .state
            .log_upload_in_flight
            && Instant::now() < deadline
        {
            launcher.events(&ctx);
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !launcher.native_editors[&first_id]
                .state
                .log_upload_in_flight
        );
        assert!(
            launcher.native_editors[&second_id]
                .state
                .log_upload_in_flight
        );
        assert_eq!(
            launcher.native_editors[&first_id].state.editor_search,
            "first search"
        );
        assert_eq!(
            launcher.native_editors[&second_id].state.editor_search,
            "second search"
        );
        launcher.clear_error();
        launcher.with_native_editor(first_id, |launcher| {
            launcher.dialog = Some(Dialog::Settings(SettingPage::General));
        });
        assert_eq!(launcher.editor_modal_owner, Some(first_id));
        assert!(matches!(&launcher.native_editors[&first_id].dialog,
            Dialog::Edit(_, EditPage::Notes, notes) if notes.text.as_str() == "first unsaved notes"));
        launcher.dialog = None;
        launcher.editor_modal_owner = None;
        let moved = launcher
            .store
            .rename_instance_folder(&first, "Renamed first")?;
        launcher.reload();
        assert_eq!(
            launcher.native_editors[&first_id].instance().path,
            moved.path
        );
        assert!(launcher.close_native_editor(&ctx, &moved.id));
        assert_eq!(launcher.store.notes(&moved)?, "first unsaved notes");
        assert_eq!(launcher.store.notes(&second)?, "");
        assert_eq!(launcher.native_editors.len(), 1);
        assert!(launcher.close_native_editor(&ctx, &second.id));
        assert_eq!(launcher.store.notes(&second)?, "second unsaved notes");
        assert!(launcher.native_editors.is_empty());
        Ok(())
    }
}
