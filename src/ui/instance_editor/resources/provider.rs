use super::*;
use crate::ui::resource_browser::discover_resource_metadata;

#[derive(Clone, Copy)]
struct Choice {
    provider: ProviderTab,
    fallback: bool,
}

impl Default for Choice {
    fn default() -> Self {
        Self {
            provider: ProviderTab::Modrinth,
            fallback: true,
        }
    }
}

enum Phase {
    Choosing(Choice),
    Identifying,
    Unmatched(String),
}

pub(super) struct Pending {
    request: PendingRunningUpdate,
    tracked: Vec<ResourceEntry>,
    remaining: VecDeque<ResourceEntry>,
    choices: Vec<(ResourceEntry, Choice)>,
    phase: Phase,
}

impl Pending {
    pub(super) fn new(request: PendingRunningUpdate) -> Self {
        let targets = if request.selected.is_empty() {
            &request.all_entries
        } else {
            &request.selected
        };
        let (tracked, remaining) = targets
            .iter()
            .filter(|entry| !entry.is_dir)
            .cloned()
            .partition::<Vec<_>, _>(|entry| entry.meta.is_some());
        Self {
            request,
            tracked,
            remaining: remaining.into(),
            choices: Vec::new(),
            phase: Phase::Choosing(Choice::default()),
        }
    }

    fn choose(&mut self, confirm: bool, all: bool) {
        let Phase::Choosing(choice) = self.phase else {
            return;
        };
        let count = if all { self.remaining.len() } else { 1 };
        for entry in self.remaining.drain(..count) {
            if confirm {
                self.choices.push((entry, choice));
            }
        }
        self.phase = Phase::Choosing(Choice::default());
    }
}

// Batch primary requests first. Only send unmatched files to a second service
// when that file's choice explicitly permits fallback.
fn identify(
    kind: ResourceKind,
    folder: &Path,
    mut choices: Vec<(ResourceEntry, Choice)>,
    client: Option<&CurseForgeClient>,
    progress: &crate::system::progress::TaskProgress,
) -> Vec<ResourceEntry> {
    for fallback in [false, true] {
        for provider in ProviderTab::ALL {
            if progress.is_cancelled() {
                return Vec::new();
            }
            let indices: Vec<_> = choices
                .iter()
                .enumerate()
                .filter_map(|(i, (entry, choice))| {
                    let selected = if fallback {
                        choice.fallback && choice.provider != provider
                    } else {
                        choice.provider == provider
                    };
                    (selected && entry.meta.is_none()).then_some(i)
                })
                .collect();
            let mr = provider == ProviderTab::Modrinth;
            if indices.is_empty() || (!mr && client.is_none()) {
                continue;
            }
            let batch: Vec<_> = indices.iter().map(|&i| choices[i].0.clone()).collect();
            if let Some(updated) = discover_resource_metadata(
                mr,
                kind,
                folder,
                &batch,
                if mr { None } else { client },
                Some(progress),
                progress.cancelled_flag(),
            ) {
                for (index, entry) in indices.into_iter().zip(updated) {
                    choices[index].0 = entry;
                }
            }
        }
    }
    choices.into_iter().map(|(entry, _)| entry).collect()
}

impl Launcher {
    fn begin_provider_lookup(&mut self, ctx: &Context, mut pending: Pending) {
        let choices = std::mem::take(&mut pending.choices);
        if choices.is_empty() {
            self.run_resource_update_check(ctx, pending.request, pending.tracked);
            return;
        }
        let id = self.next_request_id();
        let kind = pending.request.kind;
        let folder = pending.request.folder.clone();
        let client = pending.request.flame_client.clone();
        let progress =
            self.begin_active_progress(ctx, "Please wait...", "Identifying installed files...");
        progress.set_abortable(true, true);
        let page = &mut self.editor_page_state.resource_page;
        page.update_check_request = Some((id, folder.clone(), kind));
        pending.phase = Phase::Identifying;
        page.provider_prompt = Some(pending);
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = crate::ui::run_guarded(|| {
                Ok(identify(kind, &folder, choices, client.as_ref(), &progress))
            });
            let event = match result {
                Ok(entries) if !progress.is_cancelled() => {
                    ResourceUpdateCheckEvent::Identified(id, entries)
                }
                _ => ResourceUpdateCheckEvent::Cancelled(id),
            };
            let _ = tx.send(crate::ui::Event::ResourceUpdatesChecked(event));
            ctx.request_repaint();
        });
    }

    pub(super) fn finish_provider_lookup(
        &mut self,
        ctx: &Context,
        id: u64,
        entries: Vec<ResourceEntry>,
    ) {
        let page = &mut self.editor_page_state.resource_page;
        if page.update_check_request.as_ref().map(|r| r.0) != Some(id) {
            return;
        }
        page.update_check_request = None;
        let pending = page.provider_prompt.take();
        let aborted = self
            .active_progress
            .as_ref()
            .is_some_and(|p| p.progress.is_cancelled());
        self.clear_active_progress();
        let Some(mut pending) = pending.filter(|_| !aborted) else {
            return;
        };
        let mut failures = Vec::new();
        for entry in entries {
            if entry.meta.is_none() {
                failures.push(format!(
                    "Mod name: {}\nFile name: {}\nReason: No matching resource found.",
                    entry.name, entry.file_name
                ));
            } else {
                if let Some(original) = pending
                    .request
                    .all_entries
                    .iter_mut()
                    .find(|e| e.path == entry.path)
                {
                    original.meta.clone_from(&entry.meta);
                }
                pending.tracked.push(entry);
            }
        }
        self.invalidate_resource_folder(&pending.request.folder, pending.request.kind);
        if failures.is_empty() {
            self.run_resource_update_check(ctx, pending.request, pending.tracked);
        } else {
            pending.phase = Phase::Unmatched(failures.join("\n\n"));
            self.editor_page_state.resource_page.provider_prompt = Some(pending);
        }
    }

    pub(super) fn render_provider_prompt(&mut self, ctx: &Context, enabled: bool) {
        let Some(mut pending) = self.editor_page_state.resource_page.provider_prompt.take() else {
            return;
        };
        match &mut pending.phase {
            Phase::Identifying => {}
            Phase::Unmatched(details) => {
                let spec = MessageBoxSpec::warning(
                    "unmatched_resources", "Metadata generation failed",
                    format!("Could not generate metadata for the following resources:\nDo you wish to proceed without those resources?\n\n{details}"),
                ).with_buttons([MessageButton::ok(), MessageButton::cancel()]).with_default("ok");
                match show_embedded_message_modal_with_enabled(
                    ctx,
                    &mut self.artwork,
                    &self.store.root,
                    &spec,
                    &mut pending.request.msg_state,
                    enabled,
                ) {
                    MessageBoxResult::Pending => {}
                    MessageBoxResult::Triggered("ok") => {
                        self.run_resource_update_check(ctx, pending.request, pending.tracked);
                        return;
                    }
                    _ => return,
                }
            }
            Phase::Choosing(choice) => {
                let Some(entry) = pending.remaining.front() else {
                    return;
                };
                let id = Id::new(("choose_resource_provider", &entry.path));
                let mut response = None;
                let modal = widgets::show_modal_with_enabled(
                    ctx,
                    id,
                    egui::Modal::default_area(id).interactable(enabled),
                    None,
                    None,
                    enabled,
                    |ui| {
                        if !enabled {
                            ui.disable();
                        }
                        ui.set_width(435.0);
                        ui.heading(tr("Choose a mod provider"));
                        ui.label(tr_args("The resource '%1' does not have a metadata yet. We need to generate it in order to track relevant information on how to update this mod. To do this, please select a mod provider which we can use to check for updates for this mod.", &[&entry.name]));
                        ui.add_space(6.0);
                        for provider in ProviderTab::ALL {
                            ui.radio_value(&mut choice.provider, provider, provider.label());
                        }
                        ui.add_space(6.0);
                        widgets::prism_checkbox(
                            ui,
                            &mut choice.fallback,
                            "Try to automatically use other providers if the chosen one fails",
                        );
                        ui.separator();
                        ui.horizontal(|ui| {
                            for (label, confirm, all) in [
                                ("Skip this mod", false, false),
                                ("Skip all", false, true),
                                ("Confirm for all", true, true),
                                ("Confirm", true, false),
                            ] {
                                if ui
                                    .add_sized([96.0, 24.0], egui::Button::new(tr(label)))
                                    .clicked()
                                {
                                    response = Some((confirm, all));
                                }
                            }
                        });
                    },
                );
                if enabled && widgets::dialog_escape(ctx, &modal) {
                    response = Some((false, false));
                }
                if let Some((confirm, all)) = response {
                    pending.choose(confirm, all);
                    if pending.remaining.is_empty() {
                        self.begin_provider_lookup(ctx, pending);
                        return;
                    }
                }
            }
        }
        self.editor_page_state.resource_page.provider_prompt = Some(pending);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{
        Store,
        shell_tests::{collect_all_texts, find_label_recursive},
    };

    #[test]
    fn provider_controls_skip_queue_and_acknowledge_unmatched_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("Providers", "", "1.21.1", "default")?;
        let mods = instance.game_dir().join("mods");
        fs::create_dir_all(&mods)?;
        for file in ["first.jar", "second.jar", "third.jar"] {
            fs::write(mods.join(file), b"synthetic")?;
        }
        let entries = crate::instances::resources::scan_resources(&mods, ResourceKind::Mods)?;
        assert_eq!(entries.len(), 3);
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let frame = |launcher: &mut Launcher, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(860.0, 700.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| launcher.render_resource_modals(ctx, &instance, true),
            )
        };
        let click = |launcher: &mut Launcher, label: &str| -> Result<()> {
            let _ = frame(launcher, vec![]);
            let out = frame(launcher, vec![]);
            let pos = find_label_recursive(&out, label)?;
            let button = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            let _ = frame(launcher, vec![egui::Event::PointerMoved(pos), button(true)]);
            let _ = frame(launcher, vec![button(false)]);
            Ok(())
        };
        let wait = |l: &mut Launcher| -> Result<()> {
            while l.active_progress.is_some() {
                let event = l.rx.recv_timeout(std::time::Duration::from_secs(5))?;
                l.handle_event(&ctx, event);
            }
            Ok(())
        };
        let start = |l: &mut Launcher| {
            l.start_resource_update_check(
                &ctx,
                &instance,
                ResourceKind::Mods,
                &mods,
                &[],
                &entries,
                vec!["fabric".into()],
                UpdateChannel::AllReleases,
                false,
                None,
            );
        };
        start(&mut launcher);
        click(&mut launcher, "Skip this mod")?;
        assert_eq!(
            launcher
                .editor_page_state
                .resource_page
                .provider_prompt
                .as_ref()
                .unwrap()
                .remaining
                .len(),
            2
        );
        click(&mut launcher, "Skip all")?;
        wait(&mut launcher)?;
        assert!(
            launcher
                .editor_page_state
                .resource_page
                .info_popup
                .take()
                .is_some()
        );
        for button in ["Cancel", "OK"] {
            start(&mut launcher);
            click(&mut launcher, "CurseForge")?;
            click(&mut launcher, "Modrinth")?;
            assert!(matches!(
                launcher
                    .editor_page_state
                    .resource_page
                    .provider_prompt
                    .as_ref()
                    .unwrap()
                    .phase,
                Phase::Choosing(Choice {
                    provider: ProviderTab::Modrinth,
                    fallback: true
                })
            ));
            // No CurseForge client and no fallback, so the fixture never leaves this machine.
            for confirm in ["Confirm", "Confirm for all"] {
                click(&mut launcher, "CurseForge")?;
                click(
                    &mut launcher,
                    "Try to automatically use other providers if the chosen one fails",
                )?;
                assert!(matches!(
                    launcher
                        .editor_page_state
                        .resource_page
                        .provider_prompt
                        .as_ref()
                        .unwrap()
                        .phase,
                    Phase::Choosing(Choice {
                        provider: ProviderTab::CurseForge,
                        fallback: false
                    })
                ));
                click(&mut launcher, confirm)?;
            }
            wait(&mut launcher)?;
            let _ = frame(&mut launcher, vec![]);
            let texts = collect_all_texts(&frame(&mut launcher, vec![]));
            for entry in &entries {
                assert!(
                    texts
                        .iter()
                        .any(|(label, _)| label.contains(&entry.file_name))
                );
            }
            click(&mut launcher, button)?;
            wait(&mut launcher)?;
            assert!(
                launcher
                    .editor_page_state
                    .resource_page
                    .provider_prompt
                    .is_none()
            );
            assert_eq!(
                launcher
                    .editor_page_state
                    .resource_page
                    .info_popup
                    .take()
                    .is_some(),
                button == "OK"
            );
        }
        assert!(!mods.join(".index").exists());
        Ok(())
    }
}
