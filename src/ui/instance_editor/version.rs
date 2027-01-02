use crate::ui::localization::{tr, tr_args};
use super::state::{
    CachedVersionComponentsEntry, EditorTabCaches, file_stamp_parts, patches_dir_stamp,
};
use super::*;
use crate::instances::components::{
    ComponentSeverity, ProfileComponent, load_instance_components,
};
use crate::services::meta::{MetaClient, MetaVersionEntry};

#[derive(Default)]
pub(in crate::ui) struct VersionPageState {
    pub(super) cached_path: Option<PathBuf>,
    pub(super) cached_at: Option<Instant>,
    pub(super) cached: Vec<ProfileComponent>,
    pub(super) cache_error: Option<String>,
    dirty: bool,
    pub(super) deps_sync_attempted: Option<PathBuf>,
    deps_sync_error: Option<String>,
    deps_sync_in_flight: Option<u64>,
    pub(super) waiting_for_graph: bool,
    reload_queued: bool,
    pub(super) change_version: Option<ChangeVersionModal>,
    pub(super) install_loader: Option<InstallLoaderModal>,
    pub(super) add_empty: Option<NewComponentModal>,
    pub(super) confirm_remove: Option<(usize, String, MessageBoxState)>,
    pub(super) confirm_revert: Option<(usize, String, MessageBoxState)>,
}

impl VersionPageState {
    pub(in crate::ui) fn has_modal(&self) -> bool {
        self.change_version.is_some()
            || self.install_loader.is_some()
            || self.add_empty.is_some()
            || self.confirm_remove.is_some()
            || self.confirm_revert.is_some()
    }

    pub(in crate::ui) fn invalidate(&mut self) {
        self.cached_at = None;
        self.dirty = true;
    }

    pub(in crate::ui) fn invalidate_with_deps(&mut self) {
        self.invalidate();
        self.waiting_for_graph = true;
        self.deps_sync_attempted = None;
        self.deps_sync_error = None;
    }

    fn begin_deps_sync(&mut self, path: &Path, id: u64) {
        self.deps_sync_in_flight = Some(id);
        self.deps_sync_attempted = Some(path.to_owned());
    }

    pub(in crate::ui) fn finish_deps_sync(&mut self, id: u64, error: Option<String>) -> bool {
        if self.deps_sync_in_flight != Some(id) {
            return false;
        }
        self.deps_sync_in_flight = None;
        // An edit during the lookup invalidated its snapshot. Resolve again on the next frame.
        if self.deps_sync_attempted.is_none() {
            return false;
        }
        self.waiting_for_graph = false;
        self.deps_sync_error = error;
        self.invalidate();
        true
    }

    pub(super) fn refresh_with_caches(&mut self, instance: &Instance, caches: &mut EditorTabCaches) {
        // The version edit and the dependency resolver write the manifest separately.
        if self.waiting_for_graph {
            return;
        }
        let mmc_stamp = file_stamp_parts(&instance.path.join("mmc-pack.json"));
        let patches_stamp = patches_dir_stamp(&instance.path.join("patches"));

        let cache = caches.instance_tabs(&instance.path);
        if !self.dirty
            && let Some(cached) = &cache.version_components
            && !cached.dirty
            && cached.mmc_pack_stamp == mmc_stamp
            && cached.patches_dir_stamp == patches_stamp
        {
            if self.cached_path.as_ref() != Some(&instance.path) || self.cached_at.is_none() {
                self.cached_path = Some(instance.path.clone());
                self.cached_at = Some(Instant::now());
                self.cached = (*cached.comps).clone();
                self.cache_error = cached.error.clone();
            }
            return;
        }

        self.dirty = false;
        self.cached_path = Some(instance.path.clone());
        self.cached_at = Some(Instant::now());
        let (comps, cache_error) = match load_instance_components(instance) {
            Ok(comps) => (comps, None),
            Err(error) => (Vec::new(), Some(format!("{error:#}"))),
        };
        self.cached = comps.clone();
        self.cache_error = cache_error.clone();
        cache.version_components = Some(CachedVersionComponentsEntry {
            mmc_pack_stamp: mmc_stamp,
            patches_dir_stamp: patches_stamp,
            comps: std::sync::Arc::new(comps),
            error: cache_error,
            dirty: false,
        });
    }

    pub(in crate::ui) fn receive_component_versions(
        &mut self,
        id: u64,
        result: Result<Vec<ComponentVersionEntry>>,
    ) {
        let Some(modal) = &mut self.change_version else {
            return;
        };
        if modal.request_id != id {
            return;
        }
        modal.loading = false;
        match result {
            Ok(entries) => {
                modal.selected_version = entries
                    .iter()
                    .find(|e| e.version == modal.current_version)
                    .or_else(|| entries.iter().find(|e| e.recommended))
                    .or_else(|| entries.first())
                    .map(|e| e.version.clone())
                    .unwrap_or_default();
                modal.scroll_to_selection = !modal.selected_version.is_empty();
                modal.versions = entries;
                modal.error = None;
            }
            Err(error) => {
                modal.versions.clear();
                modal.selected_version.clear();
                modal.scroll_to_selection = false;
                modal.error = Some(format!("{error:#}"));
            }
        }
    }

    pub(in crate::ui) fn has_loader_request(&self, id: u64) -> bool {
        self.install_loader
            .as_ref()
            .is_some_and(|m| m.loading && m.request_id == id)
    }

    pub(in crate::ui) fn receive_loader_versions(
        &mut self,
        id: u64,
        result: Result<Vec<minecraft::LoaderVersionInfo>>,
    ) {
        let Some(modal) = &mut self.install_loader else {
            return;
        };
        if modal.request_id != id {
            return;
        }
        modal.loading = false;
        match result {
            Ok(entries) => {
                // The active instance supplies the installed version at render time.
                modal.selected_version.clear();
                modal.versions = entries;
                modal.error = None;
            }
            Err(error) => {
                modal.versions.clear();
                modal.error = Some(format!("{error:#}"));
            }
        }
    }
}

pub(in crate::ui) struct ChangeVersionModal {
    uid: String,
    component_name: String,
    current_version: String,
    request_id: u64,
    loading: bool,
    filter: String,
    versions: Vec<ComponentVersionEntry>,
    selected_version: String,
    scroll_to_selection: bool,
    error: Option<String>,
}

struct ChangeVersionLookup {
    uid: String,
    component_name: String,
    current_version: String,
    mc_version: String,
    filter: String,
}

impl ChangeVersionModal {
    fn visible_versions(&mut self, search_changed: bool) -> Vec<usize> {
        let query = self.filter.trim();
        let visible: Vec<_> = self.versions.iter().enumerate().filter_map(|(index, entry)| {
            (query.is_empty()
                || contains_ignore_ascii_case(&entry.version, query)
                || contains_ignore_ascii_case(&entry.kind, query)).then_some(index)
        }).collect();
        if (search_changed && !query.is_empty())
            || !visible
                .iter()
                .any(|&index| self.versions[index].version == self.selected_version)
        {
            self.selected_version = visible
                .first()
                .map(|&index| self.versions[index].version.clone())
                .unwrap_or_default();
        }
        visible
    }
}

pub(in crate::ui) struct LoaderConflictItem {
    uid: String,
    version_label: String,
    can_disable: bool,
    can_uninstall: bool,
}

pub(in crate::ui) struct LoaderConflictState {
    target_uid: String,
    target_version_label: String,
    remaining: std::collections::VecDeque<LoaderConflictItem>,
    msg_state: MessageBoxState,
}

pub(in crate::ui) struct InstallLoaderModal {
    choice: ModLoaderChoice,
    request_id: u64,
    loading: bool,
    filter: String,
    versions: Vec<minecraft::LoaderVersionInfo>,
    selected_version: String,
    error: Option<String>,
    conflict: Option<LoaderConflictState>,
}

impl InstallLoaderModal {
    fn visible_versions(&mut self, installed: &str, search_changed: bool) -> Vec<usize> {
        let visible = widgets::filter_loader_versions(&self.versions, &self.filter);
        if search_changed || !visible.iter().any(|&i| self.versions[i].version == self.selected_version) {
            let initial = visible.iter().copied()
                .find(|&i| self.versions[i].version == installed)
                .or_else(|| visible.iter().copied().find(|&i| self.versions[i].recommended));
            let selected = if self.filter.trim().is_empty() { initial } else { None };
            self.selected_version = selected.or_else(|| visible.first().copied())
                .map(|i| self.versions[i].version.clone()).unwrap_or_default();
        }
        visible
    }

    fn can_install(&self) -> bool {
        !self.loading && self.error.is_none() && !self.selected_version.is_empty()
            && contains_ignore_ascii_case(&self.selected_version, &self.filter.trim().to_ascii_lowercase())
            && self.versions.iter().any(|entry| entry.version == self.selected_version)
    }
}

pub(in crate::ui) struct NewComponentModal {
    name: String,
    uid: String,
    focus: bool,
}

impl NewComponentModal {
    fn suggestion(&self) -> String {
        let slug: String = self.name.to_lowercase().chars().filter(char::is_ascii_lowercase).collect();
        if slug.is_empty() { String::new() } else { format!("org.multimc.custom.{slug}") }
    }

    fn candidate(&self, existing: &[ProfileComponent]) -> Option<String> {
        let uid = if self.uid.is_empty() { self.suggestion() } else { self.uid.trim().to_owned() };
        (!self.name.trim().is_empty()
            && crate::instances::is_instance_id(&uid)
            && !existing.iter().any(|component| component.uid == uid)).then_some(uid)
    }
}

fn component_info_frame(comp: &ProfileComponent) -> widgets::InfoFrameContent {
    let mut description_parts = Vec::new();
    if !comp.problems.is_empty() {
        for problem in &comp.problems {
            let prefix = match comp.severity {
                ComponentSeverity::Bad => "§c",
                ComponentSeverity::Yellow => "§e",
                ComponentSeverity::Good => "",
            };
            description_parts.push(format!("{prefix}{problem}§r"));
        }
    }
    if !comp.notes.is_empty() {
        description_parts.push(comp.notes.clone());
    }
    if !comp.requires.is_empty() {
        let req_list: Vec<String> = comp
            .requires
            .iter()
            .map(|(uid, eq)| {
                let name = crate::instances::components::friendly_component_name(uid);
                match eq {
                    Some(ver) => format!("{name} ({ver})"),
                    None => name.to_owned(),
                }
            })
            .collect();
        description_parts.push(format!("Requires: {}", req_list.join(", ")));
    }
    if description_parts.is_empty() {
        return widgets::InfoFrameContent::default();
    }
    widgets::InfoFrameContent {
        name: comp.name.clone(),
        description: description_parts.join("\n"),
        ..Default::default()
    }
}

impl Launcher {
    fn open_component_json(&mut self, path: &Path) {
        let editor = self.preferences.text_editor_path.trim().to_owned();
        if !editor.is_empty() {
            match std::process::Command::new(&editor).arg(path).spawn() {
                Ok(_) => {
                    self.flash = format!("Opened {} in configured editor.", path.display());
                    return;
                }
                Err(err) => {
                    self.show_error(
                        anyhow::Error::from(err).context(format!("Launch text editor {editor}")),
                    );
                    return;
                }
            }
        }
        self.open(path);
    }

    fn spawn_component_version_lookup(
        &mut self,
        ctx: &Context,
        component: &ProfileComponent,
        components: &[ProfileComponent],
        mc_version: String,
    ) {
        self.start_component_version_lookup(
            ctx,
            ChangeVersionLookup {
                uid: component.uid.clone(),
                component_name: component.name.clone(),
                current_version: component.version.clone(),
                mc_version,
                filter: String::new(),
            },
            components,
        );
    }

    fn start_component_version_lookup(
        &mut self,
        ctx: &Context,
        query: ChangeVersionLookup,
        components: &[ProfileComponent],
    ) {
        let ChangeVersionLookup {
            uid,
            component_name,
            current_version,
            mc_version,
            filter,
        } = query;
        let recommended = if matches!(uid.as_str(), "org.lwjgl" | "org.lwjgl3") {
            components
                .iter()
                .find(|entry| entry.uid == "net.minecraft")
                .and_then(|minecraft| minecraft.requires.iter().find(|(dep, _)| dep == &uid))
                .and_then(|(_, version)| version.clone())
        } else {
            None
        };
        let request_id = self.next_request_id();
        self.editor_page_state.version_page.change_version = Some(ChangeVersionModal {
            uid: uid.clone(),
            component_name,
            current_version: current_version.clone(),
            request_id,
            loading: true,
            filter,
            versions: Vec::new(),
            selected_version: current_version,
            scroll_to_selection: false,
            error: None,
        });
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| -> Result<Vec<ComponentVersionEntry>> {
                if uid == "net.minecraft" {
                    let versions = minecraft::versions()?;
                    let latest_release = versions
                        .iter()
                        .find(|v| v.kind == "release")
                        .map(|v| v.id.clone());
                    Ok(versions
                        .into_iter()
                        .map(|v| {
                            let is_recommended = latest_release.as_deref() == Some(v.id.as_str());
                            let released = v
                                .release_time
                                .split('T')
                                .next()
                                .unwrap_or(&v.release_time)
                                .to_owned();
                            ComponentVersionEntry {
                                version: v.id,
                                kind: v.kind,
                                released,
                                recommended: is_recommended,
                            }
                        })
                        .collect())
                } else if matches!(
                    uid.as_str(),
                    "net.fabricmc.fabric-loader"
                        | "org.quiltmc.quilt-loader"
                        | "net.minecraftforge"
                        | "net.neoforged"
                        | "com.mumfrey.liteloader"
                ) {
                    Ok(minecraft::loader_version_details(&uid, &mc_version)?
                        .into_iter()
                        .map(|v| {
                            let kind = if !v.kind.is_empty() {
                                v.kind
                            } else {
                                "release".into()
                            };
                            let released = v
                                .release_time
                                .split('T')
                                .next()
                                .unwrap_or(&v.release_time)
                                .to_owned();
                            ComponentVersionEntry {
                                version: v.version,
                                kind,
                                released,
                                recommended: v.recommended,
                            }
                        })
                        .collect())
                } else {
                    let index = MetaClient::default().fetch_index(&uid)?;
                    Ok(component_version_entries(
                        index.versions,
                        &mc_version,
                        recommended.as_deref(),
                    ))
                }
            });
            let _ = tx.send(Event::ComponentVersions(request_id, result));
            ctx.request_repaint();
        });
    }

    pub(super) fn open_install_loader_dialog(&mut self, ctx: &Context, mc_version: &str) {
        self.spawn_install_loader_lookup(ctx, ModLoaderChoice::Fabric, mc_version);
    }

    fn spawn_install_loader_lookup(&mut self, ctx: &Context, choice: ModLoaderChoice, mc_version: &str) {
        let Some(uid) = choice.uid() else {
            return;
        };
        let request_id = self.next_request_id();
        self.editor_page_state.version_page.install_loader = Some(InstallLoaderModal {
            choice,
            request_id,
            loading: true,
            filter: String::new(),
            versions: Vec::new(),
            selected_version: String::new(),
            error: None,
            conflict: None,
        });
        let (tx, ctx, mc) = (self.tx.clone(), ctx.clone(), mc_version.to_owned());
        thread::spawn(move || {
            let result = super::run_guarded(|| minecraft::loader_version_details(uid, &mc));
            let _ = tx.send(Event::LoaderVersions(request_id, result));
            ctx.request_repaint();
        });
    }

    pub(super) fn spawn_deps_sync(&mut self, ctx: &Context, instance: &Instance, explicit_reload: bool) {
        if self.editor_page_state.version_page.deps_sync_in_flight.is_some() {
            self.editor_page_state.version_page.reload_queued |= explicit_reload;
            return;
        }
        let id = self.next_request_id();
        let page = &mut self.editor_page_state.version_page;
        page.begin_deps_sync(&instance.path, id);
        let explicit_reload = std::mem::take(&mut page.reload_queued) || explicit_reload;
        let store = self.store.clone();
        let instance = instance.clone();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let result = super::run_guarded(|| {
                crate::instances::components::resolve_instance_dependencies(&store, &instance, explicit_reload)
            });
            let _ = tx.send(Event::VersionDepsResolved {
                id,
                explicit_reload,
                result,
            });
            ctx.request_repaint();
        });
    }

    pub(super) fn editor_version_tab(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        width: f32,
        height: f32,
    ) {
        self.editor_page_state
            .version_page
            .refresh_with_caches(instance, &mut self.editor_tab_caches);
        let comps = self.editor_page_state.version_page.cached.clone();
        let page = &self.editor_page_state.version_page;
        let attempted = page.deps_sync_attempted.as_deref() == Some(instance.path.as_path());
        let cache_error = page.cache_error.clone().or_else(|| {
            attempted.then(|| page.deps_sync_error.clone()).flatten()
        });
        let waiting = page.waiting_for_graph;
        if !attempted && (waiting || comps.iter().any(|component| component.enabled)) {
            self.spawn_deps_sync(ui.ctx(), instance, false);
        }
        if waiting {
            ui.centered_and_justified(|ui| ui.spinner());
            return;
        }

        let filter_lower = self.editor_search.to_ascii_lowercase();
        let visible_indices: Vec<usize> = comps
            .iter()
            .enumerate()
            .filter(|(_, component)| {
                filter_lower.is_empty()
                    || contains_ignore_ascii_case(&component.name, &filter_lower)
                    || contains_ignore_ascii_case(&component.version_display(), &filter_lower)
            })
            .map(|(i, _)| i)
            .collect();
        if self.editor_selected_component.is_some_and(|i| !visible_indices.contains(&i)) {
            self.editor_selected_component = None;
        }

        let mc_version = comps
            .iter()
            .find(|c| c.uid == "net.minecraft")
            .map(|c| c.version.clone())
            .unwrap_or_else(|| instance.version.clone());

        let selected_comp = self
            .editor_selected_component
            .and_then(|i| comps.get(i))
            .cloned();

        let info_content = selected_comp
            .as_ref()
            .map(component_info_frame)
            .unwrap_or_default();

        #[derive(Clone, Copy)]
        enum VersionAction {
            Toggle(usize),
            ChangeVersion(usize),
            MoveUp(usize),
            MoveDown(usize),
            Remove(usize),
            Customize(usize),
            Edit(usize),
            Revert(usize),
            InstallLoader,
            AddJarMods,
            ReplaceMainJar,
            AddAgents,
            AddEmpty,
            ImportComponents,
            OpenMinecraft,
            OpenLibraries,
            Reload,
            DownloadAll,
        }

        let idle = !self.instance_downloads.contains(&instance.id);
        let can_download = idle && !self.is_instance_running(instance);
        let draw_actions = |ui: &mut Ui, width: Option<f32>, selected: Option<usize>, bottom| {
            // A disabled component action still occupies its normal place in both menus.
            let index = selected.unwrap_or_default();
            let component = selected.and_then(|index| comps.get(index));
            let mut picked = None;
            let mut item = |ui: &mut Ui, label, tooltip, enabled, action| {
                let response = match width {
                    Some(width) => widgets::widebar_button(ui, width, label, enabled),
                    None => widgets::menu_item_button(ui, enabled, label),
                };
                if response.on_hover_text(tooltip).clicked() {
                    picked = Some(action);
                }
            };
            if bottom {
                item(
                    ui,
                    "Reload",
                    "Reload all components.",
                    idle,
                    VersionAction::Reload,
                );
                item(
                    ui,
                    "Download all",
                    "Download the files needed to launch the instance now.",
                    can_download,
                    VersionAction::DownloadAll,
                );
                return picked;
            }

            let groups = [
                &[
                    ("Change Version", "Change version of the selected component.", idle && component.is_some_and(|component| component.is_version_changeable()), VersionAction::ChangeVersion(index)),
                    ("Move Up", "Make the selected component apply sooner.", idle && component.is_some_and(|component| component.is_moveable()), VersionAction::MoveUp(index)),
                    ("Move Down", "Make the selected component apply later.", idle && component.is_some_and(|component| component.is_moveable()), VersionAction::MoveDown(index)),
                    ("Remove", "Remove selected component from the instance.", idle && component.is_some_and(|component| component.is_removable()), VersionAction::Remove(index)),
                ][..],
                &[
                    ("Customize", "Customize selected component.", idle && component.is_some_and(|component| component.is_customizable()), VersionAction::Customize(index)),
                    ("Edit", "Edit selected component.", idle && component.is_some_and(|component| component.is_custom), VersionAction::Edit(index)),
                    ("Revert", "Revert the selected component to default.", idle && component.is_some_and(|component| component.is_revertible()), VersionAction::Revert(index)),
                ],
                &[
                    ("Install Loader", "Install a mod loader.", idle, VersionAction::InstallLoader),
                    ("Add to Minecraft.jar", "Add a mod into the Minecraft jar file.", idle, VersionAction::AddJarMods),
                    ("Replace Minecraft.jar", "Replace the Minecraft jar file.", idle, VersionAction::ReplaceMainJar),
                    ("Add Agents", "Add Java agents.", idle, VersionAction::AddAgents),
                    ("Add Empty", "Add an empty custom component.", idle, VersionAction::AddEmpty),
                    ("Import Components", "Import existing component JSON files.", idle, VersionAction::ImportComponents),
                ],
                &[
                    ("Open .minecraft", "Open the instance's .minecraft folder.", true, VersionAction::OpenMinecraft),
                    ("Open libraries", "Open the instance's local libraries folder.", true, VersionAction::OpenLibraries),
                ],
            ];
            for (index, group) in groups.into_iter().enumerate() {
                if index > 0 {
                    if width.is_some() {
                        widgets::widebar_separator(ui);
                    } else {
                        ui.separator();
                    }
                }
                for &(label, tooltip, enabled, action) in group {
                    item(ui, label, tooltip, enabled, action);
                }
            }
            picked
        };

        let mut pending_action: Option<VersionAction> = None;
        let mut table_has_focus = false;

        let widebar_w = widgets::widebar_width(
            ui,
            &[
                "Change Version",
                "Move Up",
                "Move Down",
                "Remove",
                "Customize",
                "Edit",
                "Revert",
                "Install Loader",
                "Add to Minecraft.jar",
                "Replace Minecraft.jar",
                "Add Agents",
                "Add Empty",
                "Import Components",
                "Open .minecraft",
                "Open libraries",
                "Reload",
                "Download all",
            ],
            &[],
            widgets::WIDEBAR_MIN_WIDTH,
        );

        ui.allocate_ui_with_layout(vec2(width, height), Layout::left_to_right(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let left_w = (width - widebar_w - 6.0).max(200.0);

            // Left Column: DataTable + Search + collapsible InfoFrame
            ui.allocate_ui_with_layout(
                vec2(left_w, height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(left_w);
                    ui.set_max_width(left_w);
                    ui.set_min_height(height);
                    ui.set_max_height(height);
                    ui.spacing_mut().item_spacing.y = 4.0;

                    let row_gap = ui.spacing().item_spacing.y;
                    let error_h = if cache_error.is_some() {
                        ui.text_style_height(&egui::TextStyle::Body) + row_gap
                    } else {
                        0.0
                    };
                    let search_h = widgets::EDITOR_SEARCH_HEIGHT;
                    let info_h = widgets::measure_info_frame_height(ui, left_w, None, &info_content);
                    let bottom_reserved =
                        row_gap + search_h + if info_h > 0.0 { row_gap + info_h } else { 0.0 };
                    let table_h = (height - error_h - bottom_reserved).max(110.0);

                    if let Some(err) = &cache_error {
                        ui.add(egui::Label::new(RichText::new(err).color(ui.visuals().error_fg_color)).truncate())
                            .on_hover_text(err);
                    }

                    let columns = [
                        widgets::DataTableColumn {
                            id: "name",
                            title: "Name",
                            sizing: widgets::ColumnSizing::Stretch { min: 180.0 },
                            sortable: false,
                            tooltip: None,
                        },
                        widgets::DataTableColumn {
                            id: "version",
                            title: "Version",
                            sizing: widgets::ColumnSizing::Fixed(145.0),
                            sortable: false,
                            tooltip: None,
                        },
                    ];

                    let (highlight_bg, highlight_fg, cb_fill) =
                        self.editor_accent_colors(ui.visuals());
                    let glyphs = &self.artwork.glyphs;
                    let mut no_sort = None;
                    let empty_hint = if comps.is_empty() {
                        Some("No components configured.")
                    } else if visible_indices.is_empty() {
                        Some("No matching components.")
                    } else {
                        None
                    };

                    widgets::data_table_frame(
                        ui,
                        widgets::DataTableSpec {
                            id_salt: "version_components_table",
                            accessible_name: "Components",
                            multiselect: false,
                            size: vec2(left_w, table_h),
                            columns: &columns,
                            empty_hint,
                            row_count: visible_indices.len(),
                            row_height: Some(22.0),
                        },
                        &mut no_sort,
                        None,
                        |ui, vis_idx, col_widths, row_w| {
                            let comp_idx = visible_indices[vis_idx];
                            let comp = &comps[comp_idx];
                            let is_sel = self.editor_selected_component == Some(comp_idx);
                            let (row_rect, row_resp) =
                                ui.allocate_exact_size(vec2(row_w, 22.0), Sense::click());
                            crate::ui::accessibility::selectable(&row_resp, egui::accesskit::Role::Row, &comp.name, is_sel);
                            ui.ctx().accesskit_node_builder(row_resp.id, |node| {
                                node.set_row_index(vis_idx);
                                node.set_description(format!("{}: {}; {}", tr("Version"), comp.version_display(), tr(if comp.enabled { "Enabled" } else { "Disabled" })));
                            });
                            let painter = ui.painter().with_clip_rect(row_rect);
                            let overlay = if is_sel {
                                Some(highlight_bg)
                            } else if row_resp.hovered() {
                                Some(ui.visuals().widgets.hovered.bg_fill)
                            } else {
                                None
                            };
                            widgets::paint_table_row_background(
                                &painter,
                                row_rect,
                                &self.active_theme,
                                vis_idx % 2 == 1,
                                overlay,
                            );
                            crate::ui::accessibility::paint_focus(ui, &row_resp);

                            let cb_rect = egui::Rect::from_center_size(
                                pos2(row_rect.left() + 14.0, row_rect.center().y),
                                vec2(13.0, 13.0),
                            );
                            let can_toggle = idle && comp.can_toggle_enabled();
                            let ctx = ui.ctx().clone();
                            let cb_resp = ctx.with_accessibility_parent(row_resp.id, || {
                                let response = ui.interact(cb_rect.expand(4.0), row_resp.id.with("enabled"),
                                    if can_toggle { Sense::click() } else { Sense::hover() });
                                response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, can_toggle, comp.enabled,
                                    tr_args("Enabled: %1", &[&comp.name])));
                                response
                            });
                            let cb_clicked = cb_resp.clicked() && !cb_resp.double_clicked();
                            if row_resp.clicked() || row_resp.secondary_clicked() || cb_resp.clicked() {
                                self.editor_selected_component = Some(comp_idx);
                            }
                            if row_resp.clicked() { row_resp.request_focus(); }
                            if cb_resp.clicked() { cb_resp.request_focus(); }
                            table_has_focus |= row_resp.has_focus() || cb_resp.has_focus();
                            let keyboard_toggle = row_resp.has_focus() && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Space));
                            if can_toggle && (cb_clicked || row_resp.double_clicked() || keyboard_toggle) {
                                pending_action = Some(VersionAction::Toggle(comp_idx));
                            }
                            row_resp.context_menu(|ui| {
                                let theme = crate::ui::theme::ResolvedTheme::from_ctx(ui.ctx());
                                widgets::apply_qt_menu_style(ui.style_mut(), &theme);
                                let action = draw_actions(ui, None, Some(comp_idx), false);
                                ui.separator();
                                if let Some(action) = draw_actions(ui, None, Some(comp_idx), true).or(action) {
                                    pending_action = Some(action);
                                    ui.close_menu();
                                }
                            });

                            let cb_bg = if comp.enabled {
                                if comp.can_toggle_enabled() {
                                    cb_fill
                                } else {
                                    cb_fill.gamma_multiply(0.85)
                                }
                            } else if !comp.can_toggle_enabled() {
                                ui.visuals().widgets.noninteractive.bg_fill
                            } else {
                                ui.visuals().extreme_bg_color
                            };
                            let cb_stroke_color = if comp.enabled {
                                cb_bg
                            } else {
                                ui.visuals().widgets.inactive.bg_stroke.color
                            };
                            painter.rect_filled(cb_rect, 3.0, cb_bg);
                            painter.rect_stroke(
                                cb_rect,
                                3.0,
                                Stroke::new(1.0_f32, cb_stroke_color),
                                egui::StrokeKind::Inside,
                            );
                            if comp.enabled {
                                let tick_col = if !comp.can_toggle_enabled() {
                                    self.active_theme.muted_text_color()
                                } else if crate::ui::theme::rainbow::luma(cb_fill) > 0.35 {
                                    Color32::BLACK
                                } else {
                                    Color32::WHITE
                                };
                                let p1 = pos2(cb_rect.left() + 2.5, cb_rect.center().y + 0.5);
                                let p2 = pos2(cb_rect.left() + 5.5, cb_rect.center().y + 3.2);
                                let p3 = pos2(cb_rect.right() - 2.5, cb_rect.center().y - 3.0);
                                painter.line_segment([p1, p2], Stroke::new(1.6_f32, tick_col));
                                painter.line_segment([p2, p3], Stroke::new(1.6_f32, tick_col));
                            }
                            crate::ui::accessibility::paint_focus(ui, &cb_resp);

                            let mut name_x = row_rect.left() + 28.0;
                            let status_key = match comp.severity {
                                ComponentSeverity::Bad => Some("status-bad"),
                                ComponentSeverity::Yellow => Some("status-yellow"),
                                ComponentSeverity::Good => Some("status-good"),
                            };
                            if let Some(key) = status_key
                                && let Some(tex) = glyphs.get(key)
                            {
                                let icon_rect = egui::Rect::from_center_size(
                                    pos2(name_x + 7.0, row_rect.center().y),
                                    vec2(14.0, 14.0),
                                );
                                painter.image(
                                    tex.id(),
                                    icon_rect,
                                    egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                                name_x += 18.0;
                            }

                            let text_color = if !comp.enabled && !is_sel {
                                ui.visuals().weak_text_color()
                            } else if is_sel {
                                highlight_fg
                            } else {
                                ui.visuals().text_color()
                            };
                            painter.with_clip_rect(egui::Rect::from_min_max(
                                pos2(name_x, row_rect.top()),
                                pos2(row_rect.left() + col_widths[0] - 4.0, row_rect.bottom()),
                            ))
                            .text(
                                pos2(name_x, row_rect.center().y),
                                Align2::LEFT_CENTER,
                                &comp.name,
                                FontId::proportional(12.0),
                                text_color,
                            );

                            let ver_left = row_rect.left() + col_widths[0] + 6.0;
                            painter.with_clip_rect(egui::Rect::from_min_max(
                                pos2(ver_left, row_rect.top()),
                                pos2(row_rect.right() - 4.0, row_rect.bottom()),
                            ))
                            .text(
                                pos2(ver_left, row_rect.center().y),
                                Align2::LEFT_CENTER,
                                comp.version_display(),
                                FontId::proportional(12.0),
                                text_color,
                            );
                        },
                    );

                    widgets::editor_search_edit(ui, egui::TextEdit::singleline(&mut self.editor_search), left_w);

                    if !info_content.is_empty()
                        && let Some(link) = widgets::info_frame(
                            ui,
                            "version_info_frame",
                            left_w,
                            None,
                            &info_content,
                        )
                    {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(link));
                    }
                },
            );

            let selected = self.editor_selected_component;
            let mut top_action = None;
            let mut bottom_action = None;
            widgets::widebar_split_panel(
                ui,
                "version_widebar",
                widebar_w,
                height,
                2,
                |ui, width| top_action = draw_actions(ui, Some(width), selected, false),
                |ui, width| bottom_action = draw_actions(ui, Some(width), selected, true),
            );
            pending_action = pending_action.or(top_action).or(bottom_action);

        });

        if ui.is_enabled()
            && !self.editor_page_state.version_page.has_modal()
            && pending_action.is_none()
            && (table_has_focus || !ui.ctx().wants_keyboard_input())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete))
            && let Some(idx) = self.editor_selected_component
            && comps.get(idx).is_some_and(|c| c.is_removable())
        {
            pending_action = Some(VersionAction::Remove(idx));
        }

        match pending_action {
            Some(VersionAction::Toggle(idx)) => {
                match self.store.toggle_component_enabled(instance, idx) {
                    Ok(_) => {
                        self.editor_page_state.version_page.invalidate();
                    }
                    Err(error) => self.show_error(error),
                }
            }
            Some(VersionAction::ChangeVersion(idx)) => {
                if let Some(c) = comps.get(idx) {
                    self.spawn_component_version_lookup(
                        ui.ctx(),
                        c,
                        &comps,
                        mc_version.clone(),
                    );
                }
            }
            Some(VersionAction::MoveUp(idx)) => {
                match self.store.move_component(instance, idx, -1) {
                    Ok(next) => {
                        self.editor_selected_component = Some(next);
                        self.editor_page_state.version_page.invalidate();
                    }
                    Err(error) => self.show_error(error),
                }
            }
            Some(VersionAction::MoveDown(idx)) => {
                match self.store.move_component(instance, idx, 1) {
                    Ok(next) => {
                        self.editor_selected_component = Some(next);
                        self.editor_page_state.version_page.invalidate();
                    }
                    Err(error) => self.show_error(error),
                }
            }
            Some(VersionAction::Remove(idx)) => {
                if let Some(c) = comps.get(idx) {
                    if c.is_custom {
                        self.editor_page_state.version_page.confirm_remove =
                            Some((idx, c.name.clone(), MessageBoxState::default()));
                    } else {
                        self.remove_version_component(instance, idx);
                    }
                }
            }
            Some(VersionAction::Customize(idx)) => {
                match self.store.customize_component(instance, idx) {
                    Ok(_) => {
                        self.editor_page_state.version_page.invalidate();
                        self.flash = "Customized component patch.".into();
                    }
                    Err(error) => self.show_error(error),
                }
            }
            Some(VersionAction::Edit(idx)) => {
                if let Some(path) = comps.get(idx).and_then(|c| c.patch_path.as_ref()) {
                    self.open_component_json(path);
                }
            }
            Some(VersionAction::Revert(idx)) => {
                if let Some(c) = comps.get(idx) {
                    self.editor_page_state.version_page.confirm_revert =
                        Some((idx, c.name.clone(), MessageBoxState::default()));
                }
            }
            Some(VersionAction::InstallLoader) => {
                self.spawn_install_loader_lookup(ui.ctx(), ModLoaderChoice::Fabric, &mc_version);
            }
            Some(VersionAction::AddJarMods) => {
                if let Some(files) = rfd::FileDialog::new()
                    .set_title(tr("Select jar mods").as_ref())
                    .add_filter("Minecraft.jar mods", &["zip", "jar"])
                    .pick_files()
                {
                    let mut ok_count = 0;
                    for path in &files {
                        match crate::instances::add_jar_mod(&instance.path, path) {
                            Ok(()) => ok_count += 1,
                            Err(err) => self.show_error(err),
                        }
                    }
                    if ok_count > 0 {
                        self.editor_page_state.version_page.invalidate();
                        self.flash = format!("Added {ok_count} jar mod(s).");
                    }
                }
            }
            Some(VersionAction::ReplaceMainJar) => {
                if let Some(file) = rfd::FileDialog::new()
                    .set_title(tr("Select jar").as_ref())
                    .add_filter("Minecraft.jar replacement", &["jar"])
                    .pick_file()
                {
                    match crate::instances::replace_minecraft_jar(&instance.path, &file) {
                        Ok(()) => {
                            self.editor_page_state.version_page.invalidate();
                            self.flash = "Replaced Minecraft jar.".into();
                        }
                        Err(error) => self.show_error(error),
                    }
                }
            }
            Some(VersionAction::AddAgents) => {
                if let Some(files) = rfd::FileDialog::new()
                    .set_title(tr("Select agents").as_ref())
                    .add_filter("Java agents", &["jar"])
                    .pick_files()
                {
                    match self.store.add_java_agents(instance, &files) {
                        Ok(count) => {
                            self.editor_page_state.version_page.invalidate();
                            self.flash = format!("Added {count} Java agent(s).");
                        }
                        Err(error) => self.show_error(error),
                    }
                }
            }
            Some(VersionAction::AddEmpty) => {
                self.editor_page_state.version_page.add_empty = Some(NewComponentModal {
                    name: String::new(),
                    uid: String::new(),
                    focus: true,
                });
            }
            Some(VersionAction::ImportComponents) => {
                if let Some(files) = rfd::FileDialog::new()
                    .set_title(tr("Select components").as_ref())
                    .add_filter("Components", &["json"])
                    .pick_files()
                {
                    match self.store.import_component_files(instance, &files) {
                        Ok(count) => {
                            self.editor_page_state.version_page.invalidate();
                            self.flash = format!("Imported {count} component(s).");
                        }
                        Err(error) => self.show_error(error),
                    }
                }
            }
            Some(VersionAction::OpenMinecraft) => {
                if let Ok(dir) = instance.checked_game_dir() {
                    let _ = fs::create_dir_all(&dir);
                    self.open(&dir);
                }
            }
            Some(VersionAction::OpenLibraries) => {
                let local_libs = instance.path.join("libraries");
                let _ = fs::create_dir_all(&local_libs);
                self.open(&local_libs);
            }
            Some(VersionAction::Reload) => {
                self.editor_page_state.version_page.invalidate_with_deps();
                self.reload();
                self.spawn_deps_sync(ui.ctx(), instance, true);
                self.flash = "Reloading instance components…".into();
            }
            Some(VersionAction::DownloadAll) => {
                if can_download {
                    self.begin_instance_file_download(ui.ctx(), instance, false);
                }
            }
            None => {}
        }

        // Subdialogs
        self.render_version_subdialogs_with_enabled(
            ui.ctx(),
            instance,
            &comps,
            &mc_version,
            ui.is_enabled(),
        );
    }

    fn remove_version_component(&mut self, instance: &Instance, index: usize) {
        match self.store.remove_component(instance, index) {
            Ok(()) => {
                self.editor_selected_component = None;
                self.editor_page_state.version_page.invalidate_with_deps();
                self.reload();
            }
            Err(error) => self.show_error(error),
        }
    }

    fn resolve_loader_conflict_action(
        &mut self,
        instance: &Instance,
        uid: &str,
        action: &str,
    ) -> bool {
        if action == "keep" {
            return true;
        }
        let live_comps = match load_instance_components(instance) {
            Ok(comps) => comps,
            Err(error) => {
                self.show_error(error);
                return false;
            }
        };
        let target = live_comps
            .iter()
            .find(|c| c.uid == uid && c.enabled && !c.is_custom);
        let Some(comp) = target else {
            return true;
        };
        let result = match action {
            "disable" => self
                .store
                .toggle_component_enabled(instance, comp.index)
                .map(|_| ()),
            "uninstall" => self.store.remove_component(instance, comp.index),
            _ => return false,
        };
        match result {
            Ok(()) => {
                self.editor_page_state.version_page.invalidate();
                self.reload();
                true
            }
            Err(error) => {
                self.show_error(error);
                false
            }
        }
    }

    fn finish_install_loader(
        &mut self,
        instance: &Instance,
        choice: ModLoaderChoice,
        uid: &str,
        selected_version: &str,
    ) {
        match self.store.install_loader_component_allowing_conflicts(
            instance,
            uid,
            selected_version,
        ) {
            Ok(()) => {
                self.editor_page_state.version_page.invalidate_with_deps();
                self.reload();
                self.flash = format!("Installed {} {}.", choice.name(), selected_version);
            }
            Err(error) => self.show_error(error),
        }
    }

    #[cfg(test)]
    pub(super) fn render_version_subdialogs(
        &mut self,
        ctx: &Context,
        instance: &Instance,
        comps: &[ProfileComponent],
        mc_version: &str,
    ) {
        self.render_version_subdialogs_with_enabled(ctx, instance, comps, mc_version, true);
    }

    pub(super) fn render_version_subdialogs_with_enabled(
        &mut self,
        ctx: &Context,
        instance: &Instance,
        comps: &[ProfileComponent],
        mc_version: &str,
        parent_enabled: bool,
    ) {
        if let Some((idx, name, mut msg_state)) =
            self.editor_page_state.version_page.confirm_remove.take()
        {
            let body = format!(
                "You are about to remove \"{name}\".\nThis is permanent and will completely remove the custom component.\n\nAre you sure?"
            );
            let spec = MessageBoxSpec::warning("confirm_remove_component", "Confirm Removal", body)
                .with_buttons([MessageButton::yes(), MessageButton::no()])
                .with_default("no");
            match show_embedded_message_modal_with_enabled(
                ctx,
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut msg_state,
                parent_enabled,
            ) {
                MessageBoxResult::Pending => {
                    self.editor_page_state.version_page.confirm_remove =
                        Some((idx, name, msg_state));
                }
                MessageBoxResult::Triggered("yes") => {
                    self.remove_version_component(instance, idx);
                }
                MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
            }
        }

        if let Some((idx, name, mut msg_state)) =
            self.editor_page_state.version_page.confirm_revert.take()
        {
            let body = format!(
                "You are about to revert \"{name}\".\nThis is permanent and will completely revert your customizations.\n\nAre you sure?"
            );
            let spec = MessageBoxSpec::warning("confirm_revert_component", "Confirm Reversion", body)
                .with_buttons([MessageButton::yes(), MessageButton::no()])
                .with_default("no");
            match show_embedded_message_modal_with_enabled(
                ctx,
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut msg_state,
                parent_enabled,
            ) {
                MessageBoxResult::Pending => {
                    self.editor_page_state.version_page.confirm_revert =
                        Some((idx, name, msg_state));
                }
                MessageBoxResult::Triggered("yes") => {
                    match self.store.revert_component(instance, idx) {
                        Ok(()) => {
                            self.editor_page_state.version_page.invalidate();
                            self.flash = format!("Reverted {name} to default.");
                        }
                        Err(error) => self.show_error(error),
                    }
                }
                MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
            }
        }

        if let Some(mut modal_state) = self.editor_page_state.version_page.add_empty.take() {
            let modal_id = Id::new("new_empty_component_dialog");
            let modal = widgets::show_modal_with_enabled(
                ctx,
                modal_id,
                egui::Modal::default_area(modal_id).interactable(parent_enabled),
                None,
                None,
                parent_enabled,
                |ui| {
                if !parent_enabled {
                    ui.disable();
                }
                ui.set_width(360.0);
                ui.heading(tr("Add Empty Component"));
                ui.separator();
                let mut enter = false;
                egui::Grid::new("component_fields").num_columns(2).show(ui, |ui| {
                    ui.label(tr("Name"));
                    let name = ui.add(egui::TextEdit::singleline(&mut modal_state.name).desired_width(300.0));
                    if parent_enabled && modal_state.focus && !ui.is_sizing_pass() {
                        name.request_focus();
                        modal_state.focus = false;
                    }
                    enter |= pressed_enter(ui, &name);
                    ui.end_row();
                    ui.label(tr("uid"));
                    let suggested = modal_state.suggestion();
                    let uid = ui.add(egui::TextEdit::singleline(&mut modal_state.uid)
                        .hint_text(suggested).desired_width(300.0));
                    enter |= pressed_enter(ui, &uid);
                    ui.end_row();
                });
                let valid = modal_state.candidate(comps).is_some();
                widgets::dialog_buttons(ui, |ui| {
                    let cancel = ui.button(tr("Cancel")).clicked();
                    let ok = ui.add_enabled(valid, egui::Button::new(tr("OK"))).clicked();
                    (ok || (valid && parent_enabled && enter), cancel)
                })
            });
            if modal.inner.0 && let Some(uid) = modal_state.candidate(comps) {
                match self.store.add_empty_component(instance, &uid, &modal_state.name)
                {
                    Ok(()) => {
                        self.editor_page_state.version_page.invalidate();
                    }
                    Err(error) => self.show_error(error),
                }
            } else if !modal.inner.1 && !(parent_enabled && widgets::dialog_escape(ctx, &modal)) {
                self.editor_page_state.version_page.add_empty = Some(modal_state);
            }
        }

        if let Some(mut modal_state) = self.editor_page_state.version_page.change_version.take() {
            let mut commit_version: Option<String> = None;
            let mut reload_requested = false;
            let modal_id = Id::new("change_component_version_dialog");
            let star_tex_id = self.artwork.glyphs.get("star").map(|t| t.id());
            let modal = widgets::show_modal_with_enabled(
                ctx,
                modal_id,
                egui::Modal::default_area(modal_id).interactable(parent_enabled),
                None,
                None,
                parent_enabled,
                |ui| {
                if !parent_enabled {
                    ui.disable();
                }
                const MODAL_W: f32 = 420.0;
                const SECTION_H: f32 = 278.0;
                ui.set_width(MODAL_W);
                ui.heading(tr_args("Change %1 version", &[&modal_state.component_name]));
                ui.separator();
                ui.add_space(4.0);

                let is_intermediary = matches!(
                    modal_state.uid.as_str(),
                    "net.fabricmc.intermediary" | "org.quiltmc.hashed"
                );
                let empty_msg = if is_intermediary {
                    "No intermediary mappings versions are currently available."
                } else {
                    "No versions are currently available."
                };
                let formatted_err = modal_state.error.as_ref().map(|err| {
                    if is_intermediary {
                        format!("Couldn't load or download the intermediary mappings version lists!\n{err}")
                    } else {
                        err.clone()
                    }
                });

                let filtered = modal_state.visible_versions(false);
                let scroll_to_selection = std::mem::take(&mut modal_state.scroll_to_selection);
                let ver_outcome = Self::render_version_select_widget(
                    ui,
                    widgets::VersionSelectSpec {
                        id_salt: "change_component_version_table",
                        accessible_name: "Component versions",
                        width: MODAL_W,
                        section_height: SECTION_H,
                        loading: modal_state.loading,
                        error: formatted_err.as_deref(),
                        empty_message: empty_msg,
                        star_tex_id,
                        allow_manual_entry: false,
                        scroll_to_selection,
                    },
                    &mut modal_state.selected_version,
                    &mut modal_state.filter,
                    filtered.len(),
                    |row_idx| {
                        let entry = &modal_state.versions[filtered[row_idx]];
                        widgets::VersionTableCell {
                            version: &entry.version,
                            release_time: &entry.released,
                            kind: &entry.kind,
                            recommended: entry.recommended,
                            installed: !modal_state.current_version.is_empty()
                                && entry.version == modal_state.current_version,
                        }
                    },
                );
                if ver_outcome.search_changed {
                    let _ = modal_state.visible_versions(true);
                    modal_state.scroll_to_selection = true;
                }
                if ver_outcome.retry_clicked {
                    reload_requested = true;
                }
                if let Some(ver) = ver_outcome.double_clicked {
                    commit_version = Some(ver);
                }

                let can_ok = !modal_state.loading
                    && modal_state
                        .versions
                        .iter()
                        .any(|entry| entry.version == modal_state.selected_version);

                ui.add_space(6.0);
                ui.allocate_ui_with_layout(
                    vec2(MODAL_W, 26.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().button_padding = vec2(14.0, 4.0);
                        ui.spacing_mut().interact_size = vec2(75.0, 24.0);
                        if ui
                            .add_enabled(
                                !modal_state.loading,
                                egui::Button::new(tr("Refresh")).min_size(vec2(75.0, 24.0)),
                            )
                            .on_hover_text(tr("Reloads the version list."))
                            .clicked()
                        {
                            reload_requested = true;
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.spacing_mut().button_padding = vec2(14.0, 4.0);
                            ui.spacing_mut().interact_size = vec2(75.0, 24.0);
                            let pair = [
                                ("OK", widgets::DialogButtonGroup::Accept),
                                ("Cancel", widgets::DialogButtonGroup::Reject),
                            ];
                            let mut ok_clicked = false;
                            let mut cancel_clicked = false;
                            for &(label, group) in widgets::platform_button_order(&pair, |(_, g)| *g) {
                                match group {
                                    widgets::DialogButtonGroup::Accept => {
                                        if ui
                                            .add_enabled(can_ok, egui::Button::new(label).min_size(vec2(75.0, 24.0)))
                                            .clicked()
                                        {
                                            ok_clicked = true;
                                        }
                                    }
                                    widgets::DialogButtonGroup::Reject | widgets::DialogButtonGroup::Destructive => {
                                        if ui.add(egui::Button::new(label).min_size(vec2(75.0, 24.0))).clicked() {
                                            cancel_clicked = true;
                                        }
                                    }
                                }
                            }
                            (ok_clicked, cancel_clicked)
                        })
                        .inner
                    },
                )
                .inner
            });
            let accept_enter = parent_enabled
                && modal.is_top_modal
                && !modal.any_popup_open
                && !modal_state.loading
                && modal_state
                    .versions
                    .iter()
                    .any(|entry| entry.version == modal_state.selected_version)
                && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            if (modal.inner.0 || accept_enter)
                && modal_state
                    .versions
                    .iter()
                    .any(|entry| entry.version == modal_state.selected_version)
            {
                commit_version = Some(modal_state.selected_version.clone());
            }
            if let Some(new_ver) = commit_version {
                match self
                    .store
                    .set_component_version(instance, &modal_state.uid, &new_ver, self.preferences.autodetect_java)
                {
                    Ok(()) => {
                        self.editor_page_state.version_page.invalidate_with_deps();
                        self.editor_page_state.settings_page.invalidate();
                        self.reload();
                        self.spawn_deps_sync(ctx, instance, false);
                        self.flash = format!("Changed version to {new_ver}.");
                    }
                    Err(error) => self.show_error(error),
                }
            } else if reload_requested {
                self.start_component_version_lookup(
                    ctx,
                    ChangeVersionLookup {
                        uid: modal_state.uid,
                        component_name: modal_state.component_name,
                        current_version: modal_state.current_version,
                        mc_version: mc_version.to_owned(),
                        filter: modal_state.filter,
                    },
                    comps,
                );
            } else if !modal.inner.1 && !(parent_enabled && widgets::dialog_escape(ctx, &modal)) {
                self.editor_page_state.version_page.change_version = Some(modal_state);
            }
        }

        if let Some(mut modal_state) = self.editor_page_state.version_page.install_loader.take() {
            let has_conflict = modal_state.conflict.is_some();
            let mut next_choice: Option<ModLoaderChoice> = None;
            let mut confirm_install = false;
            let modal_id = Id::new("install_loader_dialog");
            let modal = widgets::show_modal_with_enabled(
                ctx,
                modal_id,
                egui::Modal::default_area(modal_id).interactable(parent_enabled && !has_conflict),
                None,
                None,
                parent_enabled && !has_conflict,
                |ui| {
                if !parent_enabled || has_conflict {
                    ui.disable();
                }
                let installed = comps.iter()
                    .find(|c| Some(c.uid.as_str()) == modal_state.choice.uid())
                    .map_or("", |c| c.version.as_str());
                let scroll = modal_state.selected_version.is_empty();
                let visible = modal_state.visible_versions(installed, false);
                ui.set_width(520.0);
                ui.heading(tr("Install Loader"));
                ui.separator();
                ui.horizontal_top(|ui| {
                    egui::Frame::new().fill(ui.visuals().extreme_bg_color)
                        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                        .inner_margin(2.0).show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(98.0);
                                ui.set_min_height(271.0);
                                for choice in ModLoaderChoice::INSTALLABLE {
                                    let selected = modal_state.choice == choice;
                                    let row = egui::SelectableLabel::new(selected, choice.name());
                                    if ui.add_sized([98.0, 28.0], row).clicked() && !selected {
                                        next_choice = Some(choice);
                                    }
                                }
                            });
                        });
                    ui.vertical(|ui| {
                        let width = ui.available_width();
                        let empty = tr_args("No versions are currently available for Minecraft %1", &[mc_version]);
                        let outcome = Self::render_version_select_widget(
                            ui,
                            widgets::VersionSelectSpec {
                                id_salt: "install_loader_versions",
                                accessible_name: "Mod loader versions",
                                width,
                                section_height: 276.0,
                                loading: modal_state.loading,
                                error: modal_state.error.as_deref(),
                                empty_message: &empty,
                                star_tex_id: self.artwork.glyphs.get("star").map(|t| t.id()),
                                allow_manual_entry: false,
                                scroll_to_selection: scroll,
                            },
                            &mut modal_state.selected_version,
                            &mut modal_state.filter,
                            visible.len(),
                            |idx| {
                                let item = &modal_state.versions[visible[idx]];
                                widgets::VersionTableCell {
                                    version: &item.version,
                                    kind: &item.kind,
                                    release_time: &item.release_time,
                                    recommended: item.recommended,
                                    installed: item.version == installed,
                                }
                            },
                        );
                        if outcome.search_changed {
                            modal_state.visible_versions(installed, true);
                        }
                        if outcome.retry_clicked {
                            next_choice = Some(modal_state.choice);
                        }
                        confirm_install = outcome.double_clicked.is_some();
                    });
                });
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.add_enabled(!modal_state.loading, egui::Button::new(tr("Refresh"))).clicked() {
                        next_choice = Some(modal_state.choice);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let cancel = ui.add_sized([75.0, 24.0], egui::Button::new(tr("Cancel"))).clicked();
                        let ok = ui.add_enabled(modal_state.can_install(),
                            egui::Button::new(tr("OK")).min_size(vec2(75.0, 24.0))).clicked();
                        (ok, cancel)
                    }).inner
                }).inner
            });

            if let Some(mut conflict_state) = modal_state.conflict.take() {
                if let Some(front) = conflict_state.remaining.front() {
                    let body = format!(
                        "{} is known to conflict with {}, which is enabled on this instance. Having both enabled at the same time will likely break the instance.\n\nWhat would you like to do with {}?",
                        conflict_state.target_version_label,
                        front.version_label,
                        front.version_label
                    );
                    let mut buttons =
                        vec![MessageButton::custom("keep", "Keep it", MessageButtonRole::Accept)];
                    if front.can_disable {
                        buttons.push(MessageButton::custom(
                            "disable",
                            "Disable it",
                            MessageButtonRole::Reject,
                        ));
                    }
                    if front.can_uninstall {
                        buttons.push(MessageButton::custom(
                            "uninstall",
                            "Uninstall it",
                            MessageButtonRole::Destructive,
                        ));
                    }
                    buttons.push(MessageButton::cancel());
                    let spec = MessageBoxSpec::warning(
                        "install_loader_conflict",
                        "Installing a second loader",
                        body,
                    )
                    .with_buttons(buttons)
                    .with_default("cancel");
                    match show_embedded_message_modal_with_enabled(
                        ctx,
                        &mut self.artwork,
                        &self.store.root,
                        &spec,
                        &mut conflict_state.msg_state,
                        parent_enabled,
                    ) {
                        MessageBoxResult::Pending => {
                            modal_state.conflict = Some(conflict_state);
                            self.editor_page_state.version_page.install_loader = Some(modal_state);
                        }
                        MessageBoxResult::Triggered("cancel") | MessageBoxResult::Closed => {
                            self.editor_page_state.version_page.install_loader = Some(modal_state);
                        }
                        MessageBoxResult::Triggered(action) => {
                            let resolved = conflict_state
                                .remaining
                                .pop_front()
                                .expect("front item was just inspected");
                            let action_ok = self.resolve_loader_conflict_action(
                                instance,
                                &resolved.uid,
                                action,
                            );
                            if !action_ok {
                                self.editor_page_state.version_page.install_loader =
                                    Some(modal_state);
                            } else if !conflict_state.remaining.is_empty() {
                                conflict_state.msg_state = MessageBoxState::default();
                                modal_state.conflict = Some(conflict_state);
                                self.editor_page_state.version_page.install_loader =
                                    Some(modal_state);
                                ctx.request_repaint();
                            } else {
                                self.finish_install_loader(
                                    instance,
                                    modal_state.choice,
                                    &conflict_state.target_uid,
                                    &modal_state.selected_version,
                                );
                            }
                        }
                    }
                } else {
                    self.finish_install_loader(
                        instance,
                        modal_state.choice,
                        &conflict_state.target_uid,
                        &modal_state.selected_version,
                    );
                }
            } else {
                if parent_enabled && modal.inner.0 {
                    confirm_install = true;
                }
                if let Some(choice) = next_choice {
                    self.spawn_install_loader_lookup(ctx, choice, mc_version);
                    if choice == modal_state.choice
                        && let Some(fresh) = &mut self.editor_page_state.version_page.install_loader
                    {
                        fresh.filter = modal_state.filter;
                    }
                } else if parent_enabled && confirm_install && modal_state.can_install()
                    && let Some(uid) = modal_state.choice.uid()
                {
                    let conflicts = conflicting_enabled_loaders(uid, comps);
                    if conflicts.is_empty() {
                        self.finish_install_loader(
                            instance,
                            modal_state.choice,
                            uid,
                            &modal_state.selected_version,
                        );
                    } else {
                        let target_version_label =
                            format!("{} {}", modal_state.choice.name(), modal_state.selected_version);
                        let remaining = conflicts
                            .into_iter()
                            .map(|(_, conflict_uid, version_label)| {
                                let comp = comps.iter().find(|c| c.uid == conflict_uid);
                                LoaderConflictItem {
                                    uid: conflict_uid,
                                    version_label,
                                    can_disable: comp.is_some_and(|c| c.can_toggle_enabled()),
                                    can_uninstall: comp.is_some_and(|c| c.is_removable()),
                                }
                            })
                            .collect();
                        modal_state.conflict = Some(LoaderConflictState {
                            target_uid: uid.to_owned(),
                            target_version_label,
                            remaining,
                            msg_state: MessageBoxState::default(),
                        });
                        self.editor_page_state.version_page.install_loader = Some(modal_state);
                    }
                } else if !modal.inner.1 && !(parent_enabled && widgets::dialog_escape(ctx, &modal)) {
                    self.editor_page_state.version_page.install_loader = Some(modal_state);
                }
            }
        }
    }
}

pub(super) fn conflicting_enabled_loaders(
    target_uid: &str,
    comps: &[ProfileComponent],
) -> Vec<(usize, String, String)> {
    comps
        .iter()
        .filter(|comp| comp.enabled && !comp.is_custom
            && crate::instances::components::loader_components_conflict(target_uid, &comp.uid))
        .map(|comp| {
            let label = format!("{} {}", comp.name, comp.version).trim().to_owned();
            (comp.index, comp.uid.clone(), label)
        })
        .collect()
}


fn component_version_entries(
    versions: Vec<MetaVersionEntry>,
    minecraft: &str,
    recommended: Option<&str>,
) -> Vec<ComponentVersionEntry> {
    let mut out: Vec<ComponentVersionEntry> = versions
        .into_iter()
        .filter(|entry| entry.minecraft_parent().is_none_or(|parent| parent == minecraft))
        .map(|entry| ComponentVersionEntry {
            recommended: entry.recommended || recommended == Some(entry.version.as_str()),
            version: entry.version,
            kind: if entry.kind.is_empty() {
                "release".into()
            } else {
                entry.kind
            },
            released: entry
                .release_time
                .as_deref()
                .and_then(|time| time.split('T').next())
                .unwrap_or_default()
                .to_owned(),
        })
        .collect();
    if recommended.is_none()
        && !out.iter().any(|entry| entry.recommended)
        && let Some(first_release) = out.iter_mut().find(|entry| entry.kind == "release")
    {
        first_release.recommended = true;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filtering_component_versions_selects_only_a_visible_version() {
        let mut modal = ChangeVersionModal {
            uid: "org.lwjgl3".into(),
            component_name: "LWJGL 3".into(),
            current_version: "3.2.2".into(),
            request_id: 1,
            loading: false,
            filter: "3.3".into(),
            versions: ["3.2.2", "3.3.1", "3.3.3"]
                .into_iter()
                .map(|version| ComponentVersionEntry {
                    version: version.into(),
                    kind: "release".into(),
                    released: String::new(),
                    recommended: false,
                })
                .collect(),
            selected_version: "3.2.2".into(),
            scroll_to_selection: false,
            error: None,
        };
        assert_eq!(modal.visible_versions(true), [1, 2]);
        assert_eq!(modal.selected_version, "3.3.1");
        modal.filter = "missing".into();
        assert!(modal.visible_versions(true).is_empty());
        assert!(modal.selected_version.is_empty());
        modal.filter.clear();
        assert_eq!(modal.visible_versions(true), [0, 1, 2]);
        assert_eq!(modal.selected_version, "3.2.2");
    }

    #[test]
    fn version_picker_filters_parent_and_marks_external_recommendation() {
        let versions = serde_json::from_value(serde_json::json!([
            {"version": "independent"},
            {"version": "wrong", "requires": [{"uid": "net.minecraft", "equals": "1.20.1"}]},
            {"version": "compatible", "requires": [{"uid": "net.minecraft", "equals": "1.21.1"}]}
        ])).unwrap();
        let entries = component_version_entries(versions, "1.21.1", Some("compatible"));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].version, "independent");
        assert!(!entries[0].recommended);
        assert_eq!(entries[1].version, "compatible");
        assert!(entries[1].recommended);
        assert_eq!(entries[1].kind, "release");
    }

    #[test]
    fn empty_component_suggests_uid_and_saves_only_on_accept() -> Result<()> {
        use crate::ui::shell_tests::find_label_recursive;
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().into())?;
        let instance = store.create("UID Test", "", "1.21.1", "default")?;
        let ctx = Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let comps = load_instance_components(&instance)?;
        let uid = "org.multimc.custom.auditcomponent";
        let mut draft = NewComponentModal { name: "Audit Component 42".into(), uid: String::new(), focus: true };
        assert_eq!(draft.candidate(&comps).as_deref(), Some(uid));
        draft.uid = "net.minecraft".into();
        assert!(draft.candidate(&comps).is_none());
        draft.uid = "local.audit.example".into();
        assert_eq!(draft.candidate(&comps).as_deref(), Some("local.audit.example"));
        draft.name.clear();
        assert!(draft.candidate(&comps).is_none());
        let render = |launcher: &mut Launcher, events| ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
            launcher.render_version_subdialogs(ctx, &instance, &comps, "1.21.1");
        });
        let patch = instance.path.join("patches").join(format!("{uid}.json"));
        for button in ["Cancel", "OK"] {
            launcher.editor_page_state.version_page.add_empty = Some(NewComponentModal {
                name: String::new(), uid: String::new(), focus: true,
            });
            let _ = render(&mut launcher, vec![]);
            let _ = render(&mut launcher, vec![]);
            let _ = render(&mut launcher, vec![egui::Event::Text("Audit Component".into())]);
            let out = render(&mut launcher, vec![]);
            find_label_recursive(&out, uid)?;
            let pos = find_label_recursive(&out, button)?;
            for pressed in [true, false] {
                let _ = render(&mut launcher, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
                }]);
            }
            assert!(launcher.editor_page_state.version_page.add_empty.is_none());
            assert_eq!(patch.exists(), button == "OK");
        }
        let json: serde_json::Value = serde_json::from_slice(&std::fs::read(patch)?)?;
        assert_eq!(json["version"], "1");
        assert_eq!(json["name"], "Audit Component");
        assert!(load_instance_components(&instance)?.iter().any(|c| c.uid == uid && c.is_custom));
        Ok(())
    }

    #[test]
    fn loader_pages_filter_visible_choices_and_mark_installed_before_saving() -> Result<()> {
        use crate::ui::shell_tests::find_label_recursive;
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().into())?;
        let instance = store.create_with_loader("Loader Test", "", "1.21.1", "grass",
            Some(("net.fabricmc.fabric-loader", "0.16.10")), None)?;
        let comps = load_instance_components(&instance)?;
        let ctx = Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let render = |launcher: &mut Launcher, events| ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(900.0, 700.0))),
            events, ..Default::default()
        }, |ctx| launcher.render_version_subdialogs(ctx, &instance, &comps, "1.8.9"));
        let entry = |version: &str, recommended: bool, kind: &str| minecraft::LoaderVersionInfo {
            version: version.into(), recommended, kind: kind.into(), release_time: "2016-04-02T00:00:00Z".into(),
        };
        let set_page = |launcher: &mut Launcher, choice, versions| {
            let page = &mut launcher.editor_page_state.version_page;
            page.install_loader = Some(InstallLoaderModal {
                choice, request_id: 99, loading: true, filter: String::new(), versions: vec![],
                selected_version: String::new(), error: None, conflict: None,
            });
            page.receive_loader_versions(99, Ok(versions));
            let _ = render(launcher, vec![]);
            render(launcher, vec![])
        };
        for choice in [ModLoaderChoice::NeoForge, ModLoaderChoice::Fabric, ModLoaderChoice::Quilt] {
            let out = set_page(&mut launcher, choice, vec![]);
            find_label_recursive(&out, "No versions are currently available for Minecraft 1.8.9")?;
            assert!(!launcher.editor_page_state.version_page.install_loader.as_ref().unwrap().can_install());
            if choice == ModLoaderChoice::Fabric {
                let pos = find_label_recursive(&out, "Refresh")?;
                for pressed in [true, false] {
                    let _ = render(&mut launcher, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                        pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
                    }]);
                }
                let page = &mut launcher.editor_page_state.version_page;
                let refreshed = page.install_loader.as_ref().unwrap();
                assert!(refreshed.loading && refreshed.request_id != 99 && !refreshed.can_install());
                page.receive_loader_versions(99, Ok(vec![entry("stale", true, "release")]));
                assert!(page.install_loader.as_ref().unwrap().versions.is_empty());
            }
        }
        let out = set_page(&mut launcher, ModLoaderChoice::LiteLoader,
            vec![entry("1.8.9-SNAPSHOT", true, "snapshot")]);
        find_label_recursive(&out, "snapshot")?;
        find_label_recursive(&out, "1.8.9-SNAPSHOT")?;
        find_label_recursive(&out, &widgets::format_date("2016-04-02T00:00:00Z"))?;
        let mut last = 0.0;
        for choice in ModLoaderChoice::INSTALLABLE {
            let pos = find_label_recursive(&out, choice.name())?;
            assert!(pos.y > last);
            last = pos.y;
        }
        find_label_recursive(&out, "Refresh")?;
        let _ = set_page(&mut launcher, ModLoaderChoice::Forge, vec![
            entry("11.15.1.2318", true, "release"), entry("11.15.1.1890", false, "release"),
        ]);
        let state = launcher.editor_page_state.version_page.install_loader.as_mut().unwrap();
        assert_eq!(state.selected_version, "11.15.1.2318");
        state.filter = "1890".into();
        assert!(!state.can_install());
        assert_eq!(state.visible_versions("", true), [1]);
        assert_eq!(state.selected_version, "11.15.1.1890");
        state.filter = "missing".into();
        assert!(state.visible_versions("", true).is_empty());
        assert!(!state.can_install());
        let out = set_page(&mut launcher, ModLoaderChoice::Fabric, vec![
            entry("0.20.1", true, "release"), entry("0.16.14", false, "release"), entry("0.16.10", false, "release"),
        ]);
        find_label_recursive(&out, "0.16.10 (installed)")?;
        assert_eq!(launcher.editor_page_state.version_page.install_loader.as_ref().unwrap().selected_version, "0.16.10");
        for label in ["0.16.14", "OK"] {
            let pos = find_label_recursive(&out, label)?;
            for pressed in [true, false] {
                let _ = render(&mut launcher, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
                }]);
            }
        }
        let saved = load_instance_components(&instance)?;
        assert!(saved.iter().any(|c| c.uid == "net.fabricmc.fabric-loader" && c.version == "0.16.14"));
        assert!(saved.iter().any(|c| c.uid == "net.minecraft" && c.version == "1.21.1"));
        Ok(())
    }

    #[test]
    fn install_loader_detects_conflicting_enabled_loaders() -> Result<()> {
        let make_comp = |index: usize, uid: &str, name: &str, version: &str, enabled: bool, is_custom: bool| {
            ProfileComponent {
                index,
                uid: uid.to_owned(),
                name: name.to_owned(),
                version: version.to_owned(),
                enabled,
                important: uid == "net.minecraft",
                dependency_only: false,
                is_custom,
                is_auto_update: false,
                patch_path: None,
                notes: String::new(),
                requires: Vec::new(),
                severity: ComponentSeverity::Good,
                problems: Vec::new(),
                is_local_jarmod: false,
                is_local_agent: false,
            }
        };

        let comps = vec![
            make_comp(0, "net.minecraft", "Minecraft", "1.21.1", true, false),
            make_comp(1, "net.fabricmc.fabric-loader", "Fabric Loader", "0.16.10", true, false),
            make_comp(2, "net.minecraftforge", "Forge", "47.3.0", false, false),
            make_comp(3, "net.neoforged", "NeoForge", "21.1.0", true, true),
        ];

        assert_eq!(
            conflicting_enabled_loaders("org.quiltmc.quilt-loader", &comps),
            vec![(
                1,
                "net.fabricmc.fabric-loader".to_owned(),
                "Fabric Loader 0.16.10".to_owned()
            )]
        );
        assert_eq!(
            conflicting_enabled_loaders("net.neoforged", &comps),
            vec![(
                1,
                "net.fabricmc.fabric-loader".to_owned(),
                "Fabric Loader 0.16.10".to_owned()
            )]
        );
        assert!(conflicting_enabled_loaders("net.fabricmc.fabric-loader", &comps).is_empty());
        assert_eq!(
            conflicting_enabled_loaders("com.mumfrey.liteloader", &comps),
            vec![(1, "net.fabricmc.fabric-loader".to_owned(), "Fabric Loader 0.16.10".to_owned())]
        );

        let forge_comps = vec![
            make_comp(0, "net.minecraft", "Minecraft", "1.21.1", true, false),
            make_comp(1, "net.minecraftforge", "Forge", "52.0.0", true, false),
        ];
        assert_eq!(
            conflicting_enabled_loaders("net.neoforged", &forge_comps),
            vec![(
                1,
                "net.minecraftforge".to_owned(),
                "Forge 52.0.0".to_owned()
            )]
        );
        assert!(conflicting_enabled_loaders("com.mumfrey.liteloader", &forge_comps).is_empty());

        // UI conflict modal verification with real store instance
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().to_owned())?;
        let instance = store.create_with_loader(
            "Conflict Fixture",
            "",
            "1.21.1",
            "default",
            Some(("net.fabricmc.fabric-loader", "0.16.10")),
            None,
        )?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        launcher.editor_page_state.version_page.install_loader = Some(InstallLoaderModal {
            choice: ModLoaderChoice::Quilt,
            request_id: 1,
            loading: false,
            filter: String::new(),
            versions: vec![minecraft::LoaderVersionInfo {
                version: "0.27.1".into(),
                recommended: true,
                kind: String::new(),
                release_time: String::new(),
            }],
            selected_version: "0.27.1".into(),
            error: None,
            conflict: None,
        });
        let comps_live = load_instance_components(&instance)?;
        let render = |launcher: &mut Launcher, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(900.0, 700.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    launcher.render_version_subdialogs(ctx, &instance, &comps_live, "1.21.1");
                },
            )
        };
        let _ = render(&mut launcher, vec![]);
        let out1 = render(&mut launcher, vec![]);
        let ok_pos = out1
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == "OK" => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .context("Missing OK button on InstallLoaderDialog")?;
        let click = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = render(&mut launcher, vec![egui::Event::PointerMoved(ok_pos), click(ok_pos, true)]);
        let _ = render(&mut launcher, vec![click(ok_pos, false)]);
        let _ = render(&mut launcher, vec![]);
        let conflict_out = render(&mut launcher, vec![]);
        let has_text = |needle: &str| {
            conflict_out.shapes.iter().any(|s| match &s.shape {
                egui::Shape::Text(t) => t.galley.job.text == needle,
                _ => false,
            })
        };
        assert!(has_text(&message_viewport_title("Installing a second loader")));
        assert!(has_text("Keep it"));
        assert!(has_text("Disable it"));
        assert!(has_text("Uninstall it"));
        assert!(has_text("Cancel"));
        Ok(())
    }

    #[test]
    fn install_loader_conflict_actions_handle_keep_disable_uninstall_and_index_shifts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().to_owned())?;
        let instance = store.create("Shift Fixture", "", "1.21.1", "default")?;
        std::fs::write(
            instance.path.join("mmc-pack.json"),
            serde_json::to_vec(&serde_json::json!({
                "formatVersion": 1,
                "components": [
                    {"uid": "net.minecraft", "version": "1.21.1", "important": true},
                    {"uid": "net.minecraftforge", "version": "52.0.0"},
                    {"uid": "net.fabricmc.fabric-loader", "version": "0.16.10"}
                ]
            }))?,
        )?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        ctx.all_styles_mut(|s| s.animation_time = 0.0);

        let click = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let label_pos = |out: &egui::FullOutput, label: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == label => Some(t.pos + t.galley.size() * 0.5),
                _ => None,
            })
        };

        launcher.editor_page_state.version_page.install_loader = Some(InstallLoaderModal {
            choice: ModLoaderChoice::Quilt,
            request_id: 1,
            loading: false,
            filter: String::new(),
            versions: vec![minecraft::LoaderVersionInfo {
                version: "0.27.1".into(),
                recommended: true,
                kind: String::new(),
                release_time: String::new(),
            }],
            selected_version: "0.27.1".into(),
            error: None,
            conflict: None,
        });

        let render = |launcher: &mut Launcher, events: Vec<egui::Event>| {
            let live_comps = load_instance_components(&instance).unwrap();
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(900.0, 700.0))),
                    events,
                    ..Default::default()
                },
                |ctx| launcher.render_version_subdialogs(ctx, &instance, &live_comps, "1.21.1"),
            )
        };

        let _ = render(&mut launcher, vec![]);
        let out = render(&mut launcher, vec![]);
        let ok_pos = label_pos(&out, "OK").context("Missing OK")?;
        let _ = render(&mut launcher, vec![egui::Event::PointerMoved(ok_pos), click(ok_pos, true)]);
        let _ = render(&mut launcher, vec![click(ok_pos, false)]);
        let _ = render(&mut launcher, vec![]);
        let prompt1 = render(&mut launcher, vec![]);
        let uninstall_pos = label_pos(&prompt1, "Uninstall it").context("Missing Uninstall it")?;
        let _ = render(&mut launcher, vec![egui::Event::PointerMoved(uninstall_pos), click(uninstall_pos, true)]);
        let _ = render(&mut launcher, vec![click(uninstall_pos, false)]);
        let _ = render(&mut launcher, vec![]);
        let prompt2 = render(&mut launcher, vec![]);
        let disable_pos = label_pos(&prompt2, "Disable it").context("Missing Disable it")?;
        let _ = render(&mut launcher, vec![egui::Event::PointerMoved(disable_pos), click(disable_pos, true)]);
        let _ = render(&mut launcher, vec![click(disable_pos, false)]);

        assert!(launcher.editor_page_state.version_page.install_loader.is_none());
        let after = load_instance_components(&instance)?;
        assert!(after.iter().all(|c| c.uid != "net.minecraftforge"));
        let fabric = after.iter().find(|c| c.uid == "net.fabricmc.fabric-loader").context("Fabric missing")?;
        assert!(!fabric.enabled);
        let quilt = after.iter().find(|c| c.uid == "org.quiltmc.quilt-loader").context("Quilt missing")?;
        assert!(quilt.enabled);
        assert_eq!(quilt.version, "0.27.1");
        Ok(())
    }

    #[test]
    fn fabric_upgrade_never_shows_a_mixed_component_graph() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("Fabric upgrade", "", "1.20.1", "grass")?;
        let manifest = instance.path.join("mmc-pack.json");
        let write_graph = |mc: &str, lwjgl: &str| -> Result<()> {
            let pack = serde_json::json!({"formatVersion":1,"components":[
                {"uid":"org.lwjgl3","version":lwjgl,"dependencyOnly":true},
                {"uid":"net.minecraft","version":mc,"important":true},
                {"uid":"net.fabricmc.intermediary","version":mc,"dependencyOnly":true,
                 "cachedVersion":mc,"cachedRequires":[{"uid":"net.minecraft","equals":mc}]},
                {"uid":"net.fabricmc.fabric-loader","version":"0.20.1",
                 "cachedVersion":"0.20.1","cachedRequires":[{"uid":"net.fabricmc.intermediary"}]}
            ]});
            std::fs::write(&manifest, serde_json::to_vec(&pack)?)?;
            Ok(())
        };
        write_graph("1.20.1", "3.3.1")?;
        let mut caches = EditorTabCaches::default();
        let mut page = VersionPageState::default();
        page.refresh_with_caches(&instance, &mut caches);
        page.begin_deps_sync(&instance.path, 1);
        store.set_component_version(&instance, "net.minecraft", "26.4.1", true)?;
        page.invalidate_with_deps();
        page.refresh_with_caches(&instance, &mut caches);
        assert_eq!(page.cached[1].version, "1.20.1", "published a partially resolved graph");
        assert!(!page.finish_deps_sync(1, Some("superseded lookup".into())));
        assert!(page.deps_sync_attempted.is_none());
        assert!(page.deps_sync_error.is_none());
        write_graph("26.4.1", "3.4.3-mojang")?;
        page.begin_deps_sync(&instance.path, 2);
        assert!(!page.finish_deps_sync(1, None));
        assert!(page.finish_deps_sync(2, None));
        page.refresh_with_caches(&instance, &mut caches);
        assert_eq!(
            page.cached.iter().map(|row| row.version.as_str()).collect::<Vec<_>>(),
            ["3.4.3-mojang", "26.4.1", "26.4.1", "0.20.1"]
        );
        assert!(page.cached.iter().all(|row| row.severity == ComponentSeverity::Good));
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.editor_page_state.version_page = page;
        launcher.editor_selected_component = Some(2);
        launcher.editor_search = "fabric".into();
        let render = |launcher: &mut Launcher| {
            ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    launcher.editor_version_tab(ui, &instance, 850.0, 540.0);
                });
            })
        };
        let output = render(&mut launcher);
        let labels = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        }).collect::<Vec<_>>();
        assert!(labels.contains(&"Fabric Loader"));
        assert!(!labels.contains(&"Intermediary Mappings"));
        launcher.editor_search.clear();
        let _ = render(&mut launcher);
        assert!(launcher.editor_selected_component.is_none());
        Ok(())
    }

    #[test]
    #[ignore = "uses official Prism metadata for the audited Fabric upgrade"]
    fn live_fabric_upgrade_refreshes_the_editor_without_input() -> Result<()> {
        check_live_upgrade("1.20.1", Some(("net.fabricmc.fabric-loader", "0.20.1")),
            &["3.4.3-mojang", "26.4.1", "26.4.1", "0.20.1"])
    }

    #[test]
    #[ignore = "uses official Prism metadata for the audited vanilla upgrade"]
    fn live_vanilla_upgrade_refreshes_the_editor_without_input() -> Result<()> {
        check_live_upgrade("1.12.2", None, &["3.4.3-mojang", "26.4.1"])
    }

    fn check_live_upgrade(from: &str, loader: Option<(&str, &str)>, expected: &[&str]) -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create_with_loader("Upgrade", "", from, "grass", loader, None)?;
        crate::instances::components::resolve_instance_dependencies(&store, &instance, false)?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let render = |launcher: &mut Launcher| {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                launcher.events(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    launcher.editor_version_tab(ui, &instance, 850.0, 540.0);
                });
            });
        };
        render(&mut launcher);
        let before = &launcher.editor_page_state.version_page.cached;
        assert!(before.iter().any(|row| row.uid == "net.minecraft" && row.version == from));
        if loader.is_some() {
            assert_eq!(before[2].version, from);
        } else {
            assert!(before.iter().any(|row| row.uid == "org.lwjgl"));
        }
        launcher.store.set_component_version(&instance, "net.minecraft", "26.4.1", true)?;
        launcher.editor_page_state.version_page.invalidate_with_deps();
        launcher.spawn_deps_sync(&ctx, &instance, false);
        let start = Instant::now();
        while launcher.editor_page_state.version_page.waiting_for_graph {
            assert!(start.elapsed().as_secs() < 60, "dependency sync timed out");
            thread::sleep(std::time::Duration::from_millis(30));
            render(&mut launcher);
        }
        let page = &launcher.editor_page_state.version_page;
        assert!(page.deps_sync_error.is_none(), "{:?}", page.deps_sync_error);
        for rows in [&page.cached, &load_instance_components(&instance)?] {
            assert_eq!(
                rows.iter().map(|row| row.version.as_str()).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(rows[0].uid, "org.lwjgl3");
            assert!(rows.iter().all(|row| row.severity == ComponentSeverity::Good));
        }
        Ok(())
    }

    #[test]
    fn version_components_cache_invalidates_when_patch_file_changes_in_place() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().to_owned())?;
        let instance = store.create("Version Patch Fixture", "", "1.21.1", "default")?;
        let patches_dir = instance.path.join("patches");
        std::fs::create_dir_all(&patches_dir)?;
        let patch_path = patches_dir.join("net.minecraft.json");
        std::fs::write(
            &patch_path,
            r#"{"formatVersion":1,"uid":"net.minecraft","name":"Minecraft","version":"1.21.1"}"#,
        )?;

        let mut caches = EditorTabCaches::default();
        let mut page = VersionPageState::default();
        page.refresh_with_caches(&instance, &mut caches);
        assert_eq!(page.cached[0].version, "1.21.1");

        std::fs::write(
            &patch_path,
            r#"{"formatVersion":1,"uid":"net.minecraft","name":"Minecraft","version":"1.21.4-custom"}"#,
        )?;
        page.refresh_with_caches(&instance, &mut caches);
        assert_eq!(page.cached[0].version, "1.21.4-custom");
        Ok(())
    }

    #[test]
    fn customized_lwjgl_keeps_version_choice_and_removal_warning() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().to_owned())?;
        let instance = store.create("Custom LWJGL", "", "1.21.1", "default")?;
        store.set_component_version(&instance, "org.lwjgl3", "3.3.3", false)?;
        let patches = instance.path.join("patches");
        std::fs::create_dir_all(&patches)?;
        let patch = patches.join("org.lwjgl3.json");
        let contents = br#"{"uid":"org.lwjgl3","name":"LWJGL 3","version":"3.3.3","libraries":[]}"#;
        std::fs::write(&patch, contents)?;
        let comps = load_instance_components(&instance)?;
        let component = comps.iter().find(|c| c.uid == "org.lwjgl3").context("LWJGL component")?;
        assert!(component.is_custom && component.is_version_changeable() && component.is_revertible());
        assert!(!component.is_customizable());
        let ctx = Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.editor_page_state.version_page.confirm_remove =
            Some((component.index, component.name.clone(), MessageBoxState::default()));
        let mut frame = |events| ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| {
            launcher.render_version_subdialogs_with_enabled(ctx, &instance, &comps, "1.21.1", true);
        });
        let _ = frame(vec![]);
        let out = frame(vec![]);
        assert!(crate::ui::shell_tests::collect_all_texts(&out).iter().any(|(text, _)|
            text.contains("permanent and will completely remove the custom component")));
        let no = crate::ui::shell_tests::find_label_recursive(&out, "No")?;
        for pressed in [true, false] {
            let _ = frame(vec![egui::Event::PointerMoved(no), egui::Event::PointerButton {
                pos: no, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert!(launcher.editor_page_state.version_page.confirm_remove.is_none());
        launcher.store.set_component_version(&instance, "org.lwjgl3", "3.3.4", false)?;
        assert_eq!(std::fs::read(&patch)?, contents);
        launcher.store.revert_component(&instance, component.index)?;
        let reverted = load_instance_components(&instance)?;
        assert!(reverted.iter().any(|c| c.uid == "org.lwjgl3" && c.version == "3.3.4" && !c.is_custom));
        Ok(())
    }

    #[test]
    fn intermediary_and_hashed_mappings_enable_change_version() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().to_owned())?;
        let instance = store.create("Mappings Fixture", "", "26.3", "default")?;
        std::fs::write(
            instance.path.join("mmc-pack.json"),
            serde_json::to_vec(&serde_json::json!({
                "formatVersion": 1,
                "components": [
                    {"uid": "org.lwjgl3", "version": "3.4.3", "dependencyOnly": true},
                    {"uid": "net.minecraft", "version": "26.3", "important": true},
                    {"uid": "net.fabricmc.intermediary", "version": "26.3", "dependencyOnly": true},
                    {"uid": "org.quiltmc.hashed", "version": "26.3", "dependencyOnly": true},
                    {"uid": "net.fabricmc.fabric-loader", "version": "0.20.1"}
                ]
            }))?,
        )?;
        let comps = load_instance_components(&instance)?;
        for uid in [
            "org.lwjgl3",
            "net.minecraft",
            "net.fabricmc.intermediary",
            "org.quiltmc.hashed",
            "net.fabricmc.fabric-loader",
        ] {
            let comp = comps
                .iter()
                .find(|c| c.uid == uid)
                .with_context(|| format!("Missing component {uid}"))?;
            assert!(
                comp.is_version_changeable(),
                "{uid} must allow Change Version"
            );
        }

        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.editor_selected_component = Some(2); // net.fabricmc.intermediary
        let mut notes = NotesDraft::load(&launcher.store, &instance);
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(1008.0, 746.0));
        let out = ctx.run(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    let mut page = crate::ui::EditPage::Version;
                    assert!(launcher.edit(ui, &instance, &mut page, &mut notes, 746.0));
                });
            },
        );
        let disabled_text = ctx.style().visuals.weak_text_color();
        let change_btn_text = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t)
                    if t.pos.x > 700.0 && t.galley.job.text.trim() == "Change Version" =>
                {
                    Some(t.galley.job.sections[0].format.color)
                }
                _ => None,
            })
            .context("Missing Change Version button on Version WideBar")?;
        assert_ne!(
            change_btn_text, disabled_text,
            "Change Version button must be enabled when Intermediary Mappings is selected"
        );
        Ok(())
    }

    #[test]
    fn change_version_modal_matches_upstream_version_select_dialog_parity() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().to_owned())?;
        let instance = store.create("Picker Parity", "", "26.4", "default")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        ctx.all_styles_mut(|s| s.animation_time = 0.0);

        launcher.editor_page_state.version_page.change_version = Some(ChangeVersionModal {
            uid: "org.lwjgl3".into(),
            component_name: "LWJGL 3".into(),
            current_version: "3.4.3-mojang".into(),
            request_id: 42,
            loading: true,
            filter: String::new(),
            versions: Vec::new(),
            selected_version: String::new(),
            scroll_to_selection: false,
            error: None,
        });
        let entries = component_version_entries(
            serde_json::from_value(serde_json::json!([
                {"version": "3.4.3-mojang", "releaseTime": "2026-12-03T00:00:00+00:00", "type": "release"},
                {"version": "3.4.3", "releaseTime": "2026-09-01T00:00:00+00:00", "type": "release"},
                {"version": "3.4.2-snapshot", "releaseTime": "2026-07-21T00:00:00+00:00", "type": "snapshot"}
            ]))?,
            "26.4",
            Some("3.4.3-mojang"),
        );
        launcher
            .editor_page_state
            .version_page
            .receive_component_versions(42, Ok(entries));
        let comps = load_instance_components(&instance)?;

        let render = |launcher: &mut Launcher, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(900.0, 700.0))),
                    events,
                    ..Default::default()
                },
                |ctx| launcher.render_version_subdialogs(ctx, &instance, &comps, "26.4"),
            )
        };
        let _ = render(&mut launcher, vec![]);
        let out = render(&mut launcher, vec![]);

        let find_text = |needle: &str| {
            out.shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text.trim() == needle => {
                        Some(t.galley.rect.translate(t.pos.to_vec2()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        assert!(!find_text("Change LWJGL 3 version").is_empty());
        let h_ver = find_text("Version")[0];
        let h_rel = find_text("Released")[0];
        let h_typ = find_text("Type")[0];
        assert!(h_ver.right() < h_rel.left() && h_rel.right() < h_typ.left());
        assert!((h_ver.center().y - h_rel.center().y).abs() < 0.5);
        assert!((h_rel.center().y - h_typ.center().y).abs() < 0.5);

        // Installed suffix, formatted dd-MM-yyyy date, and non-overlapping release type
        assert!(!find_text("3.4.3-mojang (installed)").is_empty());
        let date_r = find_text("03-12-2026")[0];
        let type_r = find_text("release")[0];
        assert!(
            date_r.right() <= type_r.left() - 2.0,
            "Released ({date_r:?}) overlaps Type ({type_r:?})"
        );
        assert!(
            find_text("recommended").is_empty(),
            "Recommended badge must be rendered as a star icon, not 'recommended' text in Type column"
        );
        assert!(!find_text("snapshot").is_empty());

        // Search box sits BELOW the table, and aligns horizontally with the table
        let search_txt = find_text("Search")[0];
        assert!(search_txt.top() > h_ver.bottom() + 40.0, "Search must be below table");
        let table_frame = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r)
                    if r.stroke != egui::Stroke::NONE
                        && r.rect.height() > 150.0
                        && r.rect.contains(h_ver.center()) =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .min_by(|a, b| a.width().total_cmp(&b.width()))
            .context("Missing VersionSelectWidget table frame")?;
        let search_frame = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r)
                    if r.stroke != egui::Stroke::NONE
                        && (r.rect.height() - 23.0).abs() <= 2.0
                        && r.rect.contains(search_txt.center()) =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .next()
            .context("Missing Search frame")?;
        assert!((search_frame.left() - table_frame.left()).abs() <= 1.5);
        assert!((search_frame.right() - table_frame.right()).abs() <= 1.5);
        assert!(search_frame.top() > table_frame.bottom());

        // Footer: Refresh left, OK left of Cancel on Windows/Linux
        let refresh_txt = find_text("Refresh")[0];
        let ok_txt = find_text("OK")[0];
        let cancel_txt = find_text("Cancel")[0];
        let enclosing = |inner: egui::Rect| {
            out.shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Rect(r)
                        if r.stroke != egui::Stroke::NONE
                            && r.rect.height() < 36.0
                            && r.rect.width() < 120.0
                            && r.rect.contains(inner.center()) =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .min_by(|a, b| a.width().total_cmp(&b.width()))
                .expect("footer button rect")
        };
        let refresh_btn = enclosing(refresh_txt);
        let ok_btn = enclosing(ok_txt);
        let cancel_btn = enclosing(cancel_txt);
        assert!((refresh_btn.left() - table_frame.left()).abs() <= 1.5);
        assert!((cancel_btn.right() - table_frame.right()).abs() <= 1.5);
        assert!(refresh_btn.right() < ok_btn.left());
        if !cfg!(target_os = "macos") {
            assert!(ok_btn.right() < cancel_btn.left(), "OK must sit left of Cancel");
        }
        Ok(())
    }
}
