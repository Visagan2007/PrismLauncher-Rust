use crate::ui::localization::{tr, tr_args};
use crate::ui::NativeWindowState;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Instant;

use anyhow::Result;
use eframe::egui::{self, Align, Color32, Context, Id, Layout, Sense, Ui, Vec2, pos2, vec2};

use super::resource_browser::{
    BrowserAction, ChangingResource, ProviderTab, ResourceBrowserEvent, ResourceBrowserModal,
    ResourceUpdateCheckEvent, ResourceUpdateDialog, UpdateChannel, UpdateDialogAction,
    spawn_update_check_with_progress,
};
use super::state::{CachedResourceTab, EditorTabCaches, RESOURCE_BG_REVALIDATE_AGE, ResourceIconKey};
use super::widgets;
use super::{
    Event, Launcher, MessageBoxIcon, MessageBoxResult, MessageBoxSpec, MessageBoxState,
    MessageButton, MessageButtonRole,
    show_embedded_message_modal_with_enabled, trash_display_name,
};
use crate::curseforge::CurseForgeClient;
use crate::instances::Instance;
use crate::instances::components::load_instance_components;
use crate::instances::resources::{
    ExportListFormat, ExportListOptions, ResourceColumn, ResourceEntry, ResourceKind,
    add_resource_files, export_mod_list, read_column_sizes, read_column_visibility,
    refresh_resource_tab, remove_resources, reset_update_metadata, scan_resources_cached,
    set_update_lock, toggle_resource_enabled, write_column_sizes, write_column_visibility,
};

mod provider;

const MAX_SYNC_PARSE_COLD: usize = 8;
const MAX_ICON_DECODES_PER_FRAME: usize = 16;
const MAX_FAILED_RESOURCE_ICONS: usize = 2048;
const RESOURCE_INFO_HEIGHT: f32 = 70.0;

// The heading and table must describe the same snapshot within a frame.
pub(super) struct PreparedResourceTab {
    kind: ResourceKind,
    folder: PathBuf,
    visible_cols: Vec<ResourceColumn>,
    pub(super) counts: String,
    selected_count: usize,
}

struct MemoizedResourceView {
    scope_key: (PathBuf, ResourceKind),
    revision: u64,
    search_text: String,
    sort_col: Option<(usize, bool)>,
    visible_cols_keys: Vec<&'static str>,
    index: Arc<ResourceIndex>,
    visible_indices: Arc<Vec<usize>>,
    opposite_order: Option<Arc<Vec<usize>>>,
}

// Search, sorting and column changes do not change the installed resources.
struct ResourceIndex {
    required_by_map: HashMap<String, Vec<String>>,
    installed_internal_ids: HashSet<String>,
    enabled_count: usize,
}

#[derive(Default)]
pub(in crate::ui) struct ResourcesPageState {
    cached_key: Option<(PathBuf, ResourceKind)>,
    entries: Arc<Vec<ResourceEntry>>,
    symlink_paths: Arc<HashSet<PathBuf>>,
    active_revision: u64,
    scan_error: Option<String>,
    selected_paths: BTreeSet<PathBuf>,
    // Qt retains the current details pane until the selection changes. This
    // snapshot is for that pane and Change Version only, never update checks.
    reset_selection: Option<Arc<ResourceEntry>>,
    last_clicked_path: Option<PathBuf>,
    search_text: String,
    sort_col: Option<(usize, bool)>,
    sort_kind: Option<ResourceKind>,
    col_visibility_scope: Option<(PathBuf, ResourceKind)>,
    override_columns: bool,
    show_images: bool,
    hidden_cols: HashSet<String>,
    column_sizes: HashMap<String, f32>,
    dirty_keys: HashSet<(PathBuf, ResourceKind)>,
    view_cache: Option<MemoizedResourceView>,
    next_revision: u64,
    confirm_remove: Option<ConfirmRemoveModal>,
    confirm_dependencies: Option<DependencyToggle>,
    confirm_toggle: Option<(Vec<(PathBuf, bool)>, MessageBoxState)>,
    confirm_reset_meta: Option<(ResourceKind, PathBuf, Vec<ResourceEntry>, MessageBoxState)>,
    confirm_missing_loader: Option<(Instance, ResourceKind, PathBuf, PendingModLoaderAction, MessageBoxState)>,
    confirm_update: Option<PendingRunningUpdate>,
    provider_prompt: Option<provider::Pending>,
    confirm_change_version: Option<PendingRunningChangeVersion>,
    export_dialog: Option<ExportModListModal>,
    pub(in crate::ui) update_check_request: Option<(u64, PathBuf, ResourceKind)>,
    pub(in crate::ui) info_popup: Option<ResourceInfoPopup>,
    full_text_popup: Option<(String, MessageBoxState)>,
}

struct PendingRunningUpdate {
    instance: Instance,
    kind: ResourceKind,
    folder: PathBuf,
    selected: Vec<ResourceEntry>,
    all_entries: Vec<ResourceEntry>,
    loaders: Vec<String>,
    channel: UpdateChannel,
    include_deps: bool,
    flame_client: Option<CurseForgeClient>,
    msg_state: MessageBoxState,
}

struct PendingRunningChangeVersion {
    instance: Instance,
    kind: ResourceKind,
    folder: PathBuf,
    selected: Vec<ResourceEntry>,
    loaders: Vec<String>,
    flame_client: Option<CurseForgeClient>,
    msg_state: MessageBoxState,
}

pub(in crate::ui) struct ResourceInfoPopup {
    pub(in crate::ui) icon: MessageBoxIcon,
    pub(in crate::ui) title: String,
    pub(in crate::ui) body: String,
    pub(in crate::ui) state: MessageBoxState,
}

impl ResourceInfoPopup {
    pub(in crate::ui) fn new(
        icon: MessageBoxIcon,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            icon,
            title: title.into(),
            body: body.into(),
            state: MessageBoxState::default(),
        }
    }
}

fn icon_key_for_entry(folder: &Path, entry: &ResourceEntry, bytes: &[u8]) -> ResourceIconKey {
    let base_name_lower = entry
        .file_name
        .strip_suffix(".disabled")
        .unwrap_or(&entry.file_name)
        .to_ascii_lowercase();
    ResourceIconKey {
        folder: folder.to_path_buf(),
        base_name_lower,
        icon_hash: egui::util::hash(bytes),
    }
}

fn resource_icon(
    ctx: &Context,
    caches: &mut EditorTabCaches,
    folder: &Path,
    entry: &ResourceEntry,
    remaining_decodes: &mut usize,
) -> Option<egui::TextureHandle> {
    let bytes = entry.icon_png.as_ref()?;
    let key = icon_key_for_entry(folder, entry, bytes);
    if let Some(texture) = caches.resource_icons.get(&key) {
        return Some(texture.clone());
    }
    if caches.failed_resource_icons.contains(&key) {
        return None;
    }
    if *remaining_decodes == 0 {
        ctx.request_repaint();
        return None;
    }
    *remaining_decodes -= 1;
    let Some(texture) = decode_icon_texture(ctx, &entry.path, bytes) else {
        if caches.failed_resource_icons.len() >= MAX_FAILED_RESOURCE_ICONS {
            caches.failed_resource_icons.clear();
        }
        caches.failed_resource_icons.insert(key);
        return None;
    };
    caches.insert_resource_icon(key, texture.clone());
    Some(texture)
}

impl ResourcesPageState {
    pub(in crate::ui) fn has_modal(&self) -> bool {
        self.confirm_remove.is_some()
            || self.confirm_dependencies.is_some()
            || self.confirm_toggle.is_some()
            || self.confirm_reset_meta.is_some()
            || self.confirm_missing_loader.is_some()
            || self.confirm_update.is_some()
            || self.provider_prompt.is_some()
            || self.confirm_change_version.is_some()
            || self.export_dialog.is_some()
            || self.info_popup.is_some()
            || self.full_text_popup.is_some()
    }

    pub(in crate::ui) fn invalidate(&mut self) {
        if let Some(key) = self.cached_key.clone() {
            self.dirty_keys.insert(key);
        }
    }

    pub(in crate::ui) fn invalidate_key(&mut self, folder: &Path, kind: ResourceKind) {
        self.dirty_keys.insert((folder.to_path_buf(), kind));
    }

    fn retained_selection(&mut self, selected: &[&ResourceEntry]) -> Option<Arc<ResourceEntry>> {
        let saved = self.reset_selection.as_ref()?;
        if let [current] = selected
            && current.path == saved.path
            && current.size_bytes == saved.size_bytes
            && current.modified_epoch == saved.modified_epoch
            && current.enabled == saved.enabled
            && current.meta.is_none()
        {
            return Some(Arc::clone(saved));
        }
        self.reset_selection = None;
        None
    }

    pub(in crate::ui) fn clear_selection_and_modals(&mut self) {
        self.reset_selection = None;
        self.selected_paths.clear();
        self.last_clicked_path = None;
        self.search_text.clear();
        self.scan_error = None;
        self.confirm_remove = None;
        self.confirm_dependencies = None;
        self.confirm_toggle = None;
        self.confirm_reset_meta = None;
        self.confirm_missing_loader = None;
        self.confirm_update = None;
        self.provider_prompt = None;
        self.confirm_change_version = None;
        self.export_dialog = None;
        self.info_popup = None;
        self.full_text_popup = None;
    }

    pub(in crate::ui) fn reset_view(&mut self) {
        self.cached_key = None;
        self.col_visibility_scope = None;
        self.entries = Arc::default();
        self.symlink_paths = Arc::default();
        self.view_cache = None;
        self.clear_selection_and_modals();
        self.dirty_keys.clear();
    }

    fn bump_revision(&mut self) -> u64 {
        self.next_revision = self.next_revision.wrapping_add(1).max(1);
        self.next_revision
    }

    fn apply_tab_snapshot(&mut self, key: (PathBuf, ResourceKind), tab: &CachedResourceTab) {
        if self.cached_key.as_ref() == Some(&key) && self.active_revision == tab.revision
            && Arc::ptr_eq(&self.entries, &tab.entries) && self.scan_error == tab.scan_error
        {
            return;
        }
        self.cached_key = Some(key);
        self.entries = Arc::clone(&tab.entries);
        self.symlink_paths = Arc::clone(&tab.symlink_paths);
        self.active_revision = tab.revision;
        self.scan_error = tab.scan_error.clone();
        self.view_cache = None;
        if (!self.selected_paths.is_empty() || self.last_clicked_path.is_some())
            && (!tab.entries.is_empty() || tab.scan_error.is_none())
        {
            let existing: HashSet<&PathBuf> = tab.entries.iter().map(|e| &e.path).collect();
            self.selected_paths.retain(|p| existing.contains(p));
            if let Some(last) = &self.last_clicked_path
                && !existing.contains(last)
            {
                self.last_clicked_path = None;
            }
        }
    }

    fn sync_view_cache(
        &mut self,
        folder: &Path,
        kind: ResourceKind,
        visible_cols: &[ResourceColumn],
    ) {
        let entries_ref = &self.entries;
        let previous = self.view_cache.as_mut().filter(|vc| {
            vc.scope_key.0 == folder && vc.scope_key.1 == kind && vc.revision == self.active_revision
        });
        let mut opposite_order = None;
        let index = match previous {
            Some(vc) => {
                if vc.search_text == self.search_text
                    && vc.visible_cols_keys.iter().copied().eq(visible_cols.iter().map(|col| col.key()))
                {
                    if vc.sort_col == self.sort_col {
                        return;
                    }
                    // Cache only the two stable orders of the active column.
                    // Reversing rows directly would also reverse equal keys.
                    if let Some((column, ascending)) = self.sort_col
                        && vc.sort_col == Some((column, !ascending))
                    {
                        if let Some(rows) = &mut vc.opposite_order {
                            std::mem::swap(&mut vc.visible_indices, rows);
                            vc.sort_col = self.sort_col;
                            return;
                        }
                        opposite_order = Some(Arc::clone(&vc.visible_indices));
                    }
                }
                Arc::clone(&vc.index)
            }
            None => Arc::new(ResourceIndex {
                required_by_map: build_required_by_map(entries_ref),
                installed_internal_ids: entries_ref.iter().map(|e| e.internal_id.clone()).collect(),
                enabled_count: entries_ref.iter().filter(|entry| entry.enabled).count(),
            }),
        };
        let mut visible_indices: Vec<usize> = if self.search_text.is_empty() {
            (0..entries_ref.len()).collect()
        } else if let Ok(filter) = crate::instances::PathFilter::new(&self.search_text) {
            entries_ref.iter().enumerate()
                .filter(|(_, entry)| entry.matches_filter(kind, &filter))
                .map(|(idx, _)| idx).collect()
        } else {
            Vec::new()
        };
        if !self.search_text.is_empty() && (!self.selected_paths.is_empty() || self.last_clicked_path.is_some()) {
            let visible_paths: HashSet<&Path> = visible_indices.iter()
                .map(|&index| entries_ref[index].path.as_path()).collect();
            self.selected_paths.retain(|path| visible_paths.contains(path.as_path()));
            if self.last_clicked_path.as_ref().is_some_and(|path| !visible_paths.contains(path.as_path())) {
                self.last_clicked_path = None;
            }
        }
        if let Some((vis_sort_idx, asc)) = self.sort_col
            && let Some(sort_col) = visible_cols.get(vis_sort_idx).copied()
        {
            visible_indices.sort_by(|&ia, &ib| {
                let a = &entries_ref[ia];
                let b = &entries_ref[ib];
                let ord = compare_resource_entries(a, b, kind, sort_col, &index.required_by_map);
                if asc { ord } else { ord.reverse() }
            });
        }
        self.view_cache = Some(MemoizedResourceView {
            scope_key: (folder.to_path_buf(), kind),
            revision: self.active_revision,
            search_text: self.search_text.clone(),
            sort_col: self.sort_col,
            visible_cols_keys: visible_cols.iter().map(|col| col.key()).collect(),
            index,
            visible_indices: Arc::new(visible_indices),
            opposite_order,
        });
    }

    fn selected_count(&self) -> usize {
        if self.selected_paths.is_empty() {
            return 0;
        }
        self.entries.iter().filter(|entry| self.selected_paths.contains(&entry.path)).count()
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_loaded(
        &mut self,
        folder: &Path,
        kind: ResourceKind,
        instance: &Instance,
        global_visibility: Option<&HashMap<String, bool>>,
        caches: &mut EditorTabCaches,
        cache_root: Option<&Path>,
        async_sender: Option<(&Context, &mpsc::Sender<Event>, u64)>,
    ) {
        if !self.col_visibility_scope.as_ref().is_some_and(|(path, loaded_kind)| {
            path == &instance.path && *loaded_kind == kind
        }) {
            self.col_visibility_scope = Some((instance.path.clone(), kind));
            let local = read_column_visibility(instance, kind);
            self.override_columns = local.is_some();
            self.column_sizes = read_column_sizes(instance, kind);
            let visibility = local.as_ref().or(global_visibility);
            self.hidden_cols = kind
                .all_columns()
                .iter()
                .filter(|col| {
                    col.hideable()
                        && !visibility
                            .map(|values| values.get(col.key()).copied().unwrap_or(false))
                            .unwrap_or(!kind.default_hidden(**col))
                })
                .map(|col| col.key().to_owned())
                .collect();
            self.show_images = kind.supports_image()
                && visibility.map(|values| values.get("Image").copied().unwrap_or(false)).unwrap_or(true);
            self.sort_kind = None;
        }
        if self.sort_kind != Some(kind) {
            self.sort_kind = Some(kind);
            let default_col = kind
                .all_columns()
                .iter()
                .filter(|col| !col.hideable() || !self.hidden_cols.contains(col.key()))
                .position(|col| *col == ResourceColumn::Name)
                .unwrap_or(1);
            self.sort_col = Some((default_col, true));
        }

        let key = (folder.to_path_buf(), kind);
        let key_changed = self.cached_key.as_ref() != Some(&key);
        if self.dirty_keys.remove(&key) {
            caches.mark_resource_dirty(folder, kind);
        }

        if let Some(mut tab) = caches.touch_resource_tab(&key).cloned() {
            let refresh_in = RESOURCE_BG_REVALIDATE_AGE.saturating_sub(tab.last_checked.elapsed());
            let bg_due = async_sender.is_some() && refresh_in.is_zero();
            if !refresh_in.is_zero() && tab.in_flight_request.is_none()
                && let Some((ctx, _, _)) = async_sender
            {
                ctx.request_repaint_after(refresh_in);
            }

            if !tab.dirty && !tab.has_unresolved && !bg_due {
                if key_changed || self.active_revision != tab.revision {
                    self.apply_tab_snapshot(key, &tab);
                }
                return;
            }

            // Explicit local mutations (`dirty`) resolve synchronously via incremental cache
            // (parsing only new/modified archives) unless background already handles large unresolved cold batches.
            if tab.dirty {
                let sync_cap = async_sender.as_ref().map(|_| MAX_SYNC_PARSE_COLD);
                match scan_resources_cached(folder, kind, cache_root, Some(&tab.cache), sync_cap) {
                    Ok(outcome) => {
                        let rev = self.bump_revision();
                        let scan_count = tab.scan_count.saturating_add(1);
                        tab = CachedResourceTab {
                            entries: Arc::new(outcome.entries),
                            cache: Arc::new(outcome.cache),
                            symlink_paths: Arc::new(outcome.symlink_paths),
                            scan_error: None,
                            last_checked: Instant::now(),
                            dirty: false,
                            has_unresolved: !outcome.unresolved_paths.is_empty(),
                            in_flight_request: None,
                            scan_count,
                            last_parsed_count: outcome.parsed_count,
                            last_cached_count: outcome.cached_count,
                            revision: rev,
                        };
                    }
                    Err(err) => {
                        let rev = self.bump_revision();
                        tab.entries = Arc::default();
                        tab.symlink_paths = Arc::default();
                        tab.scan_error = Some(format!("{err:#}"));
                        tab.last_checked = Instant::now();
                        tab.dirty = false;
                        tab.has_unresolved = false;
                        tab.in_flight_request = None;
                        tab.scan_count = tab.scan_count.saturating_add(1);
                        tab.last_parsed_count = 0;
                        tab.last_cached_count = 0;
                        tab.revision = rev;
                    }
                }
            }

            if (bg_due || tab.has_unresolved)
                && tab.in_flight_request.is_none()
                && let Some((ctx, tx, req_id)) = async_sender
            {
                tab.in_flight_request = Some(req_id);
                spawn_resource_tab_scan(
                    ctx,
                    tx,
                    req_id,
                    folder.to_path_buf(),
                    kind,
                    cache_root.map(Path::to_path_buf),
                    &tab,
                );
            }

            self.apply_tab_snapshot(key.clone(), &tab);
            caches.upsert_resource_tab(key, tab);
            return;
        }

        // Cold in-memory open: check disk cache + stat cleanly, capping cold uncached archive parses.
        let sync_cap = async_sender.as_ref().map(|_| MAX_SYNC_PARSE_COLD);
        let mut new_tab = match scan_resources_cached(folder, kind, cache_root, None, sync_cap) {
            Ok(outcome) => {
                let rev = self.bump_revision();
                let has_unresolved = !outcome.unresolved_paths.is_empty();
                CachedResourceTab {
                    entries: Arc::new(outcome.entries),
                    cache: Arc::new(outcome.cache),
                    symlink_paths: Arc::new(outcome.symlink_paths),
                    scan_error: None,
                    last_checked: Instant::now(),
                    dirty: false,
                    has_unresolved,
                    in_flight_request: None,
                    scan_count: 1,
                    last_parsed_count: outcome.parsed_count,
                    last_cached_count: outcome.cached_count,
                    revision: rev,
                }
            }
            Err(err) => {
                let rev = self.bump_revision();
                CachedResourceTab {
                    entries: Arc::default(),
                    cache: Arc::default(),
                    symlink_paths: Arc::default(),
                    scan_error: Some(format!("{err:#}")),
                    last_checked: Instant::now(),
                    dirty: false,
                    has_unresolved: false,
                    in_flight_request: None,
                    scan_count: 1,
                    last_parsed_count: 0,
                    last_cached_count: 0,
                    revision: rev,
                }
            }
        };

        if new_tab.has_unresolved
            && let Some((ctx, tx, req_id)) = async_sender
        {
            new_tab.in_flight_request = Some(req_id);
            spawn_resource_tab_scan(
                ctx,
                tx,
                req_id,
                folder.to_path_buf(),
                kind,
                cache_root.map(Path::to_path_buf),
                &new_tab,
            );
        }

        self.apply_tab_snapshot(key.clone(), &new_tab);
        caches.upsert_resource_tab(key, new_tab);
        if let Some((ctx, _, _)) = async_sender {
            ctx.request_repaint_after(RESOURCE_BG_REVALIDATE_AGE);
        }
    }
}

fn spawn_resource_tab_scan(
    ctx: &Context,
    tx: &mpsc::Sender<Event>,
    request_id: u64,
    folder: PathBuf,
    kind: ResourceKind,
    cache_root: Option<PathBuf>,
    tab: &CachedResourceTab,
) {
    let ctx = ctx.clone();
    let tx = tx.clone();
    let previous = Arc::clone(&tab.cache);
    let complete = !tab.has_unresolved && tab.scan_error.is_none() && tab.entries.len() == previous.records.len();
    thread::spawn(move || {
        let result = super::run_guarded(|| {
            if complete {
                refresh_resource_tab(&folder, kind, cache_root.as_deref(), &previous)
            } else {
                scan_resources_cached(&folder, kind, cache_root.as_deref(), Some(&previous), None).map(Some)
            }
        })
        .map_err(|err| format!("{err:#}"));
        let _ = tx.send(Event::ResourceTabScanned {
            folder,
            kind,
            request_id,
            result,
        });
        ctx.request_repaint();
    });
}

#[derive(Clone, Copy)]
enum PendingModLoaderAction {
    Download,
    Update,
    ChangeVersion,
}

struct DependencyToggle {
    selected: Vec<(PathBuf, bool)>,
    related: Vec<(PathBuf, bool, String)>,
    msg_state: MessageBoxState,
}

struct ConfirmRemoveModal {
    folder: PathBuf,
    entries: Vec<ResourceEntry>,
    prompt_kind: RemovePromptKind,
    remaining_prompts: VecDeque<RemovePromptKind>,
    disable_dependents: Vec<ResourceEntry>,
    msg_state: MessageBoxState,
}

enum RemovePromptKind {
    Simple(String, String),
    DependCascade(usize, Vec<String>),
}

struct ExportModListModal {
    instance_name: String,
    entries: Vec<ResourceEntry>,
    format: ExportListFormat,
    version: bool,
    authors: bool,
    url: bool,
    filename: bool,
    custom_template: String,
    template_dirty: bool,
    output: String,
}

impl ExportModListModal {
    fn new(instance_name: String, mut entries: Vec<ResourceEntry>) -> Self {
        entries.sort_by_cached_key(|entry| entry.name.to_lowercase());
        let mut dlg = Self {
            instance_name,
            entries,
            format: ExportListFormat::Html,
            version: false,
            authors: false,
            url: false,
            filename: false,
            custom_template: example_template(ExportListFormat::Html).to_owned(),
            template_dirty: false,
            output: String::new(),
        };
        dlg.refresh();
        dlg
    }

    fn refresh(&mut self) {
        let refs: Vec<&ResourceEntry> = self.entries.iter().collect();
        let opts = ExportListOptions {
            version: self.version,
            authors: self.authors,
            url: self.url,
            filename: self.filename,
            custom_template: self.custom_template.clone(),
        };
        self.output = export_mod_list(&refs, self.format, &opts);
        if !self.template_dirty && self.format != ExportListFormat::Custom {
            self.custom_template = example_template(self.format).to_owned();
        }
    }

    fn preview(&self, ui: &mut Ui) {
        // Only the generated list is rich text. Metadata stays literal even if it contains markup.
        for entry in &self.entries {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.label("• ");
                let url = entry.effective_homepage();
                if self.url && (url.starts_with("https://") || url.starts_with("http://")) {
                    ui.hyperlink_to(&entry.name, url);
                } else {
                    ui.label(&entry.name);
                }
                if self.version && !entry.effective_version().is_empty() {
                    ui.label(format!(" [{}]", entry.effective_version()));
                }
                if self.authors && !entry.authors.is_empty() {
                    ui.label(format!(" by {}", entry.authors.join(", ")));
                }
                if self.filename {
                    ui.label(format!(" ({})", entry.file_name));
                }
            });
        }
    }

    fn extension(&self) -> &'static str {
        match self.format {
            ExportListFormat::Html => ".html",
            ExportListFormat::Markdown => ".md",
            ExportListFormat::Plaintext | ExportListFormat::Custom => ".txt",
            ExportListFormat::Json => ".json",
            ExportListFormat::Csv => ".csv",
        }
    }
}

fn example_template(fmt: ExportListFormat) -> &'static str {
    match fmt {
        ExportListFormat::Html => "<li><a href=\"{url}\">{name}</a> [{version}] by {authors}</li>",
        ExportListFormat::Markdown => "[{name}]({url}) [{version}] by {authors}",
        ExportListFormat::Plaintext => "{name} ({url}) [{version}] by {authors}",
        ExportListFormat::Json => {
            "{\"name\":\"{name}\",\"url\":\"{url}\",\"version\":\"{version}\",\"authors\":\"{authors}\"},"
        }
        ExportListFormat::Csv => "{name},{url},{version},\"{authors}\"",
        ExportListFormat::Custom => "{name} [{version}] by {authors}",
    }
}

#[derive(Clone, Copy)]
enum ResourceAction {
    Download,
    CheckUpdates(Option<UpdateChannel>, bool),
    ResetMetadata,
    ChangeVersion,
    LockUpdates(bool),
    AddFile,
    Remove,
    SetEnabled(bool),
    ViewHomepage,
    ExportList,
    ViewFolder,
    ViewConfigs,
}

impl Launcher {
    fn instance_loaders_for_mods(&self, instance: &Instance) -> Vec<String> {
        if let Ok(settings) = crate::instances::config_overrides::InstanceAllSettings::read_from_instance(instance)
            && settings.override_mod_loaders
        {
            return settings.mod_download_loaders;
        }
        let Ok(comps) = load_instance_components(instance) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for comp in comps {
            if !comp.enabled {
                continue;
            }
            match comp.uid.as_str() {
                "net.fabricmc.fabric-loader" => out.push("fabric".into()),
                "org.quiltmc.quilt-loader" => out.push("quilt".into()),
                "net.minecraftforge" => out.push("forge".into()),
                "net.neoforged" => out.push("neoforge".into()),
                "com.mumfrey.liteloader" => out.push("liteloader".into()),
                _ => {}
            }
        }
        out
    }

    pub(super) fn prepare_resource_tab(
        &mut self,
        ctx: &Context,
        instance: &Instance,
        kind: ResourceKind,
        override_folder: Option<&Path>,
    ) -> Result<PreparedResourceTab, String> {
        let folder = match override_folder {
            Some(p) => p.to_path_buf(),
            None => kind.folder_for(instance).map_err(|err| format!("{err:#}"))?,
        };
        let request_id = self.next_request_id();
        let cache_root = self.store.root.join("cache");
        let page_state = &mut self.editor_page_state.resource_page;
        page_state.ensure_loaded(
            &folder,
            kind,
            instance,
            self.preferences.resource_column_visibility.get(kind.column_settings_id()),
            &mut self.editor_tab_caches,
            Some(&cache_root),
            Some((ctx, &self.tx, request_id)),
        );
        let visible_cols: Vec<ResourceColumn> = kind
            .all_columns()
            .iter()
            .copied()
            .filter(|col| !col.hideable() || !page_state.hidden_cols.contains(col.key()))
            .collect();
        page_state.sync_view_cache(&folder, kind, &visible_cols);
        let selected_count = page_state.selected_count();
        let view_cache = page_state
            .view_cache
            .as_ref()
            .expect("resource view_cache initialized");
        let counts = resource_counts(
            kind, page_state.entries.len(),
            view_cache.index.enabled_count,
            (!page_state.search_text.is_empty()).then_some(view_cache.visible_indices.len()),
            selected_count,
        );
        Ok(PreparedResourceTab { kind, folder, visible_cols, counts, selected_count })
    }

    #[cfg(test)]
    fn editor_resources_tab(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        kind: ResourceKind,
        override_folder: Option<&Path>,
        width: f32,
        height: f32,
    ) {
        let tab = self.prepare_resource_tab(ui.ctx(), instance, kind, override_folder);
        self.draw_resource_tab(ui, instance, tab, width, height);
    }

    pub(super) fn draw_resource_tab(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        tab: Result<PreparedResourceTab, String>,
        width: f32,
        height: f32,
    ) {
        let PreparedResourceTab { kind, folder, visible_cols, selected_count, .. } = match tab {
            Ok(loaded) => loaded,
            Err(err) => {
                ui.colored_label(ui.visuals().error_fg_color, err);
                return;
            }
        };

        let all_cols = kind.all_columns();

        let table_cols: Vec<widgets::DataTableColumn<'static>> = visible_cols
            .iter()
            .map(|col| widgets::DataTableColumn {
                id: col.key(),
                title: if *col == ResourceColumn::Active { "" } else { col.header_label() },
                sizing: match col {
                    ResourceColumn::Active => widgets::ColumnSizing::Fixed(28.0),
                    ResourceColumn::Name => widgets::ColumnSizing::Stretch { min: 110.0 },
                    _ => {
                        let default_width = match col {
                            ResourceColumn::FileName | ResourceColumn::MinecraftVersions
                            | ResourceColumn::LastModified | ResourceColumn::PackFormat => 112.0,
                            _ => 92.0,
                        };
                        let width = self.editor_page_state.resource_page.column_sizes.get(col.key())
                            .copied().filter(|width| width.is_finite() && *width > 0.0)
                            .unwrap_or(default_width);
                        widgets::ColumnSizing::Interactive(width.clamp(36.0, 1200.0))
                    }
                },
                sortable: true,
                tooltip: match col {
                    ResourceColumn::PackFormat => Some(if kind == ResourceKind::DataPacks {
                        "The data pack format ID, as well as the Minecraft versions it was designed for."
                    } else {
                        "The resource pack format ID, as well as the Minecraft versions it was designed for."
                    }),
                    _ => None,
                },
            })
            .collect();

        let show_images = self.editor_page_state.resource_page.show_images;
        let entries_snapshot = Arc::clone(&self.editor_page_state.resource_page.entries);
        let symlink_paths = Arc::clone(&self.editor_page_state.resource_page.symlink_paths);

        let mut remaining_icon_decodes = MAX_ICON_DECODES_PER_FRAME;
        let mut row_textures = Vec::new();

        let state = &mut self.editor_page_state.resource_page;
        let selected_entries: Vec<_> = if state.selected_paths.is_empty() {
            Vec::new()
        } else {
            entries_snapshot.iter().filter(|entry| state.selected_paths.contains(&entry.path)).collect()
        };
        let retained = state.retained_selection(&selected_entries);
        let current_entry = retained.as_deref()
            .or_else(|| state.last_clicked_path.as_ref()
                .and_then(|path| selected_entries.iter().copied().find(|e| &e.path == path)))
            .or_else(|| selected_entries.first().copied());

        let fallback_icon = self.artwork.glyphs.get(match kind {
            ResourceKind::Mods | ResourceKind::CoreMods | ResourceKind::NilMods => "loadermods",
            ResourceKind::DataPacks => "datapacks",
            ResourceKind::ResourcePacks | ResourceKind::TexturePacks => "resourcepacks",
            ResourceKind::ShaderPacks => "shaderpacks",
        }).map(egui::TextureHandle::id);
        let fabric = self.artwork.glyphs.get("fabricmc").map(egui::TextureHandle::id);
        let quilt = self.artwork.glyphs.get("quiltmc").map(egui::TextureHandle::id);
        let neo = self.artwork.glyphs.get("neoforged").map(egui::TextureHandle::id);
        let default_icon = |entry: &ResourceEntry| match entry.mod_loader.as_str() {
            "Fabric" => fabric.or(fallback_icon),
            "Quilt" => quilt.or(fallback_icon),
            "NeoForge" => neo.or(fallback_icon),
            _ => fallback_icon,
        };
        let mut info_content = current_entry.map(resource_info_frame).unwrap_or_default();
        let info_texture = current_entry.and_then(|entry| {
            resource_icon(ui.ctx(), &mut self.editor_tab_caches, &folder, entry, &mut remaining_icon_decodes)
        });
        if current_entry.is_some() {
            info_content.icon = info_texture.as_ref().map(egui::TextureHandle::id).or_else(|| current_entry.and_then(default_icon));
        }

        let mut widebar_buttons = vec![
            kind.download_button_label(),
            "Change Version",
            "Lock Updates",
            "Unlock Updates",
            "Add File",
            "Remove",
            "Enable",
            "Disable",
            "View Homepage",
            "View Folder",
        ];
        if kind.is_mod_like() {
            widebar_buttons.push("Export List");
            widebar_buttons.push("View Configs");
        }
        let widebar_w = widgets::widebar_width(
            ui,
            &widebar_buttons,
            &["Check for Updates"],
            widgets::WIDEBAR_MIN_WIDTH,
        );
        let left_w = (width - widebar_w - 6.0).max(200.0);
        let bottom_rows = if kind.is_mod_like() { 2 } else { 1 };
        let show_incompat = self.preferences.show_mod_incompat;
        let default_channel = UpdateChannel::from_preference(&self.preferences.mod_update_channel);
        let deps_disabled = self.preferences.mod_dependencies_disabled;

        let has_sel = !selected_entries.is_empty();
        let view_cache = self
            .editor_page_state
            .resource_page
            .view_cache
            .as_ref()
            .expect("resource view_cache initialized");
        let visible_indices = Arc::clone(&view_cache.visible_indices);
        let index = Arc::clone(&view_cache.index);
        let ResourceIndex { required_by_map, installed_internal_ids, .. } = index.as_ref();
        let all_sel_locked = has_sel
            && selected_entries
                .iter()
                .all(|e| e.meta.as_ref().is_some_and(|m| m.lock_update));
        let has_unlocked_sel = selected_entries
            .iter()
            .any(|e| e.meta.as_ref().is_some_and(|m| !m.lock_update));
        let has_locked_sel = selected_entries
            .iter()
            .any(|e| e.meta.as_ref().is_some_and(|m| m.lock_update));
        let can_update = !entries_snapshot.is_empty() && !all_sel_locked;
        let can_change_version = selected_entries.len() == 1 && current_entry.is_some_and(|e| e.meta.is_some());
        let has_homepage = selected_entries.iter().any(|e| !e.effective_homepage().is_empty());

        let draw_button = |ui: &mut Ui, width, label, enabled| match width {
            Some(width) => widgets::widebar_button(ui, width, label, enabled).clicked(),
            None => widgets::menu_item_button(ui, enabled, label).clicked(),
        };
        let draw_separator = |ui: &mut Ui, width: Option<f32>| {
            if width.is_some() {
                widgets::widebar_separator(ui);
            } else {
                ui.separator();
            }
        };
        let check_updates = ResourceAction::CheckUpdates(Some(default_channel), false);
        let draw_update_menu = |ui: &mut Ui| {
            let theme = crate::ui::theme::ResolvedTheme::from_ctx(ui.ctx());
            widgets::apply_qt_menu_style(ui.style_mut(), &theme);
            let mut action = widgets::menu_item_button(ui, true, "Check for Updates")
                .clicked()
                .then_some(check_updates);
            if kind.is_mod_like() {
                for (label, channel) in [
                    ("Check for Updates (Release only)", UpdateChannel::ReleasesOnly),
                    ("Check for Updates (Release and Beta)", UpdateChannel::ReleasesAndBetas),
                    ("Check for Updates (Release, Beta and Alpha)", UpdateChannel::AllReleases),
                ] {
                    if widgets::menu_item_button(ui, true, label).clicked() {
                        action = Some(ResourceAction::CheckUpdates(Some(channel), false));
                    }
                }
                if !deps_disabled && widgets::menu_item_button(ui, true, "Verify Dependencies").clicked() {
                    action = Some(ResourceAction::CheckUpdates(Some(default_channel), true));
                }
            }
            if widgets::menu_item_button(ui, has_sel, "Reset Update Metadata").clicked() {
                action = Some(ResourceAction::ResetMetadata);
            }
            if action.is_some() {
                widgets::close_menu_or_popup(ui);
            }
            action
        };
        let draw_actions = |ui: &mut Ui, width| {
            let mut picked = draw_button(ui, width, kind.download_button_label(), true)
                .then_some(ResourceAction::Download);
            if let Some(width) = width {
                let (primary, _) = widgets::widebar_menu_button(
                    ui,
                    "resource_updates",
                    width,
                    "Check for Updates",
                    can_update,
                    |ui| picked = draw_update_menu(ui).or(picked),
                );
                if primary {
                    picked = Some(check_updates);
                }
            } else {
                ui.add_enabled_ui(can_update, |ui| {
                    ui.menu_button(tr("Check for Updates"), |ui| picked = draw_update_menu(ui).or(picked));
                });
            }
            for group in [
                &[
                    ("Change Version", can_change_version, ResourceAction::ChangeVersion),
                    ("Lock Updates", has_unlocked_sel, ResourceAction::LockUpdates(true)),
                    ("Unlock Updates", has_locked_sel, ResourceAction::LockUpdates(false)),
                    ("Add File", true, ResourceAction::AddFile),
                ][..],
                &[
                    ("Remove", has_sel, ResourceAction::Remove),
                    ("Enable", has_sel, ResourceAction::SetEnabled(true)),
                    ("Disable", has_sel, ResourceAction::SetEnabled(false)),
                ][..],
                &[("View Homepage", has_homepage, ResourceAction::ViewHomepage)][..],
            ] {
                for &(label, enabled, action) in group {
                    if draw_button(ui, width, label, enabled) {
                        picked = Some(action);
                    }
                }
                if group.len() > 1 {
                    draw_separator(ui, width);
                }
            }
            if kind.is_mod_like() && draw_button(ui, width, "Export List", !entries_snapshot.is_empty()) {
                picked = Some(ResourceAction::ExportList);
            }
            picked
        };
        let draw_folder_actions = |ui: &mut Ui, width| {
            let view_folder = draw_button(ui, width, "View Folder", true).then_some(ResourceAction::ViewFolder);
            let view_configs = (kind.is_mod_like() && draw_button(ui, width, "View Configs", true))
                .then_some(ResourceAction::ViewConfigs);
            view_configs.or(view_folder)
        };

        let mut pending_action: Option<ResourceAction> = None;
        let mut toggle_single: Option<(PathBuf, bool)> = None;
        let mut clicked_row = None;
        let mut double_clicked_row: Option<PathBuf> = None;

        let mut table_drop_rect = None;

        // Keyboard shortcuts: Delete -> Remove, '+' -> Add File (when search lacks focus)
        let has_modal = self.resource_browser.is_some()
            || self.resource_update_dialog.is_some()
            || self.editor_page_state.resource_page.has_modal();
        let mut table_has_focus = false;

        let (hi_bg, hi_fg, cb_fill) = self.editor_accent_colors(ui.visuals());

        let mut resized_column = None;
        let mut hidden_cols_dirty = false;
        let hidden_cols_snapshot = &mut self.editor_page_state.resource_page.hidden_cols;
        let override_columns = &mut self.editor_page_state.resource_page.override_columns;
        let images_enabled = &mut self.editor_page_state.resource_page.show_images;
        let mut header_menu_cb = |menu_ui: &mut Ui| {
            hidden_cols_dirty |= menu_ui.checkbox(override_columns, tr("Override Columns Visibility")).changed();
            menu_ui.separator();
            menu_ui.label(tr("Show / Hide Columns"));
            if kind.supports_image() {
                hidden_cols_dirty |= menu_ui.checkbox(images_enabled, tr("Image")).changed();
            }
            for col in all_cols {
                if !col.hideable() {
                    continue;
                }
                let mut visible = !hidden_cols_snapshot.contains(col.key());
                if menu_ui.checkbox(&mut visible, col.header_label()).changed() {
                    if visible {
                        hidden_cols_snapshot.remove(col.key());
                    } else {
                        hidden_cols_snapshot.insert(col.key().to_owned());
                    }
                    hidden_cols_dirty = true;
                }
            }
        };

        let icon_bad = self.artwork.glyphs.get("status-bad");
        let icon_linked = self.artwork.glyphs.get("status-linked");
        let icon_locked = self.artwork.glyphs.get("status-locked");

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.allocate_ui_with_layout(vec2(left_w, height), Layout::top_down(Align::Min), |ui| {
                ui.set_width(left_w);
                ui.set_max_width(left_w);
                ui.spacing_mut().item_spacing.y = 4.0;

                if let Some(err) = &self.editor_page_state.resource_page.scan_error {
                    ui.colored_label(ui.visuals().error_fg_color, err);
                }

                let search_h = widgets::EDITOR_SEARCH_HEIGHT;
                let row_spacing = ui.spacing().item_spacing.y;
                let details_space = if info_content.is_empty() {
                    0.0
                } else {
                    RESOURCE_INFO_HEIGHT + row_spacing
                };
                let table_h =
                    (ui.available_height() - details_space - search_h - row_spacing).max(100.0);

                let row_h = if show_images { 38.0_f32 } else { 22.0_f32 };
                let selected_set = &self.editor_page_state.resource_page.selected_paths;

                table_drop_rect = Some(egui::Rect::from_min_size(ui.next_widget_position(), vec2(left_w, table_h)));
                let table_id = format!("res_table_{}_{}", kind.id(), folder.display());
                resized_column = widgets::data_table_frame(
                    ui,
                    widgets::DataTableSpec {
                        id_salt: &table_id,
                        accessible_name: kind.display_name(),
                        multiselect: true,
                        size: vec2(left_w, table_h),
                        columns: &table_cols,
                        empty_hint: None,
                        row_count: visible_indices.len(),
                        row_height: Some(row_h),
                    },
                    &mut self.editor_page_state.resource_page.sort_col,
                    Some(&mut header_menu_cb),
                    |ui, vis_pos, col_widths, row_w| {
                        let entry_idx = visible_indices[vis_pos];
                        let entry = &entries_snapshot[entry_idx];
                        let mut row_icon = default_icon(entry);
                        if show_images
                            && let Some(texture) = resource_icon(
                                ui.ctx(), &mut self.editor_tab_caches, &folder, entry, &mut remaining_icon_decodes,
                            )
                        {
                            row_icon = Some(texture.id());
                            row_textures.push(texture);
                        }
                        let is_sel = selected_set.contains(&entry.path);
                        let is_sym = symlink_paths.contains(&entry.path);
                        let missing_deps = show_incompat
                            && kind.is_mod_like()
                            && entry
                                .requires_ids
                                .iter()
                                .any(|req| !installed_internal_ids.contains(req.as_str()));

                        let (row_rect, row_resp) = ui.allocate_exact_size(
                            vec2(row_w.max(left_w - 8.0), row_h),
                            Sense::click(),
                        );
                        crate::ui::accessibility::selectable(&row_resp, egui::accesskit::Role::Row, &entry.name, is_sel);
                        ui.ctx().accesskit_node_builder(row_resp.id, |node| {
                            node.set_row_index(vis_pos);
                            node.set_description(tr(if entry.enabled { "Enabled" } else { "Disabled" }).into_owned());
                        });
                        let overlay = if is_sel {
                            Some(hi_bg)
                        } else if row_resp.hovered() {
                            Some(ui.visuals().widgets.hovered.bg_fill)
                        } else {
                            None
                        };
                        widgets::paint_table_row_background(
                            ui.painter(),
                            row_rect,
                            &self.active_theme,
                            vis_pos % 2 == 1,
                            overlay,
                        );
                        crate::ui::accessibility::paint_focus(ui, &row_resp);
                        if row_resp.double_clicked() {
                            double_clicked_row = Some(entry.path.clone());
                        } else if row_resp.clicked() {
                            row_resp.request_focus();
                            clicked_row = Some((vis_pos, entry.path.clone(), ui.input(|input| input.modifiers)));
                        } else if row_resp.secondary_clicked() && !is_sel {
                            clicked_row = Some((vis_pos, entry.path.clone(), egui::Modifiers::NONE));
                        }

                        table_has_focus |= row_resp.has_focus();
                        let row_id = row_resp.id;
                        row_resp.context_menu(|menu_ui| {
                            let theme = crate::ui::theme::ResolvedTheme::from_ctx(menu_ui.ctx());
                            widgets::apply_qt_menu_style(menu_ui.style_mut(), &theme);
                            let action = draw_actions(menu_ui, None);
                            menu_ui.separator();
                            if let Some(action) = draw_folder_actions(menu_ui, None).or(action) {
                                pending_action = Some(action);
                                menu_ui.close_menu();
                            }
                        });

                        let text_color = if is_sel {
                            hi_fg
                        } else if !entry.enabled {
                            ui.visuals().weak_text_color()
                        } else {
                            ui.visuals().text_color()
                        };
                        let mut x = row_rect.left();
                        for (c_idx, col) in visible_cols.iter().enumerate() {
                            let cw = col_widths[c_idx];
                            let cell_rect = egui::Rect::from_min_size(pos2(x, row_rect.top()), vec2(cw, row_h));
                            match col {
                                ResourceColumn::Active => {
                                    let cb_rect = egui::Rect::from_center_size(
                                        cell_rect.center(),
                                        vec2(14.0, 14.0),
                                    );
                                    let ctx = ui.ctx().clone();
                                    let resp = ctx.with_accessibility_parent(row_id, || {
                                        let response = ui.interact(cb_rect.expand(4.0), row_id.with("active_cb"), Sense::click());
                                        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, response.enabled(), entry.enabled,
                                            tr_args("Enabled: %1", &[&entry.name])));
                                        response
                                    });
                                    table_has_focus |= resp.has_focus();
                                    if resp.clicked() {
                                        toggle_single = Some((entry.path.clone(), !entry.enabled));
                                    }
                                    let painter = ui.painter();
                                    if entry.enabled {
                                        painter.rect_filled(cb_rect, 3.0, cb_fill);
                                        painter.rect_stroke(
                                            cb_rect,
                                            3.0,
                                            egui::Stroke::new(1.0_f32, cb_fill),
                                            egui::StrokeKind::Inside,
                                        );
                                        let tick_col = if crate::ui::theme::rainbow::luma(cb_fill) > 0.35 {
                                            Color32::BLACK
                                        } else {
                                            Color32::WHITE
                                        };
                                        painter.line_segment(
                                            [cb_rect.left_top() + vec2(3.0, 7.0), cb_rect.left_top() + vec2(5.8, 10.0)],
                                            egui::Stroke::new(1.7_f32, tick_col),
                                        );
                                        painter.line_segment(
                                            [cb_rect.left_top() + vec2(5.8, 10.0), cb_rect.left_top() + vec2(10.8, 3.8)],
                                            egui::Stroke::new(1.7_f32, tick_col),
                                        );
                                    } else {
                                        let outline = if resp.hovered() {
                                            cb_fill
                                        } else {
                                            ui.visuals().widgets.inactive.bg_stroke.color
                                        };
                                        painter.rect_filled(cb_rect, 3.0, ui.visuals().extreme_bg_color);
                                        painter.rect_stroke(
                                            cb_rect,
                                            3.0,
                                            egui::Stroke::new(1.0_f32, outline),
                                            egui::StrokeKind::Inside,
                                        );
                                    }
                                }
                                ResourceColumn::Name => {
                                    let mut tx_left = cell_rect.left() + 6.0;
                                    if missing_deps && let Some(tex) = icon_bad {
                                        egui::Image::new(tex).paint_at(
                                            ui,
                                            egui::Rect::from_min_size(
                                                pos2(tx_left, cell_rect.center().y - 7.0),
                                                Vec2::splat(14.0),
                                            ),
                                        );
                                        tx_left += 16.0;
                                    }
                                    if (is_sym || entry.hard_linked) && let Some(tex) = icon_linked {
                                        egui::Image::new(tex).paint_at(
                                            ui,
                                            egui::Rect::from_min_size(
                                                pos2(tx_left, cell_rect.center().y - 7.0),
                                                Vec2::splat(14.0),
                                            ),
                                        );
                                        tx_left += 16.0;
                                    }
                                    if show_images && let Some(texture) = row_icon {
                                        egui::Image::new((texture, Vec2::splat(32.0))).paint_at(
                                            ui,
                                            egui::Rect::from_min_size(
                                                pos2(tx_left, cell_rect.center().y - 16.0),
                                                Vec2::splat(32.0),
                                            ),
                                        );
                                        tx_left += 36.0;
                                    }
                                    paint_cell_text(
                                        ui,
                                        cell_rect,
                                        tx_left,
                                        &entry.name,
                                        text_color,
                                    );
                                }
                                ResourceColumn::Version => {
                                    let mut tx_left = cell_rect.left() + 6.0;
                                    if entry.meta.as_ref().is_some_and(|m| m.lock_update)
                                        && let Some(icon) = icon_locked
                                    {
                                        egui::Image::new(icon).paint_at(
                                            ui,
                                            egui::Rect::from_min_size(
                                                pos2(tx_left, cell_rect.center().y - 8.0),
                                                Vec2::splat(16.0),
                                            ),
                                        );
                                        tx_left += 18.0;
                                    }
                                    paint_cell_text(
                                        ui,
                                        cell_rect,
                                        tx_left,
                                        &format_column_value(entry, kind, *col, required_by_map),
                                        text_color,
                                    );
                                }
                                _ => {
                                    let text = format_column_value(entry, kind, *col, required_by_map);
                                    paint_cell_text(ui, cell_rect, cell_rect.left() + 6.0, &text, text_color);
                                }
                            }
                            ui.interact(cell_rect, row_id.with(col.key()), Sense::hover())
                                .on_hover_ui(|tip| {
                                    match col {
                                        ResourceColumn::PackFormat => {
                                            tip.label(entry.formatted_pack_format(kind));
                                        }
                                        ResourceColumn::Requires if !entry.requires_ids.is_empty() => {
                                            for required in &entry.requires_ids {
                                                let name = entries_snapshot.iter().find(|item| item.internal_id == *required)
                                                    .map_or(required.as_str(), |item| item.name.as_str());
                                                tip.label(name);
                                            }
                                        }
                                        ResourceColumn::RequiredBy if required_by_map.contains_key(&entry.internal_id) => {
                                            for name in &required_by_map[&entry.internal_id] {
                                                tip.label(name);
                                            }
                                        }
                                        _ => {
                                            tip.label(&entry.internal_id);
                                            if *col == ResourceColumn::Name {
                                                if missing_deps {
                                                    for required in entry.requires_ids.iter().filter(|id| !installed_internal_ids.contains(id.as_str())) {
                                                        tip.label(format!("Missing required mod: {required}"));
                                                    }
                                                }
                                                if is_sym {
                                                    let canonical = entry.path.canonicalize().unwrap_or_else(|_| entry.path.clone());
                                                    tip.label(format!("This resource is symbolically linked from elsewhere. Editing it will also change the original.\nCanonical Path: {}", canonical.display()));
                                                }
                                                if entry.hard_linked {
                                                    tip.label("This resource is hard linked elsewhere. Editing it will also change the original.");
                                                }
                                            }
                                        }
                                    }
                                });
                            x += cw;
                        }
                    },
                );

                if let Some(entry) = current_entry
                    && let Some(full) = widgets::info_frame(
                        ui,
                        ("resource_info", kind.id(), &entry.path),
                        left_w,
                        Some(RESOURCE_INFO_HEIGHT),
                        &info_content,
                    )
                {
                    if full.starts_with("http://") || full.starts_with("https://") {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(full));
                    } else {
                        self.editor_page_state.resource_page.full_text_popup =
                            Some((full, MessageBoxState::default()));
                    }
                }

                let search = &mut self.editor_page_state.resource_page.search_text;
                widgets::editor_search_edit(ui, egui::TextEdit::singleline(search), left_w);
            });

            let widebar_id = format!("res_widebar_{}", kind.id());
            let mut top_action = None;
            let mut bottom_action = None;
            widgets::widebar_split_panel(
                ui,
                &widebar_id,
                widebar_w,
                height,
                bottom_rows,
                |ui, w| top_action = draw_actions(ui, Some(w)),
                |ui, w| bottom_action = draw_folder_actions(ui, Some(w)),
            );
            pending_action = pending_action.or(top_action).or(bottom_action);

        });

        if ui.is_enabled() && !has_modal && pending_action.is_none()
            && (table_has_focus || !ui.ctx().wants_keyboard_input())
        {
            if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)) && has_sel {
                pending_action = Some(ResourceAction::Remove);
            } else if ui.ctx().input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Plus)) {
                pending_action = Some(ResourceAction::AddFile);
            }
        }

        if ui.is_enabled() && !has_modal && let Some(rect) = table_drop_rect && !ui.is_sizing_pass() {
            let dropped = ui.ctx().input(|input| {
                if input.pointer.hover_pos().is_none_or(|pos| rect.contains(pos)) {
                    input.raw.dropped_files.iter().filter_map(|file| file.path.clone()).collect::<Vec<_>>()
                } else {
                    Vec::new()
                }
            });
            if !dropped.is_empty() {
                let accepted: Vec<_> = dropped.iter().filter(|path| kind.accepts_drop(path)).cloned().collect();
                if accepted.is_empty() {
                    let formats = kind.extensions().join(", ");
                    let message = if kind.is_mod_like() {
                        format!("Select a supported file ({formats}).")
                    } else {
                        format!("Select a folder or a supported file ({formats}).")
                    };
                    self.show_error(anyhow::anyhow!(message));
                } else {
                    match add_resource_files(&folder, &accepted) {
                        Ok(count) => {
                            self.invalidate_resource_folder(&folder, kind);
                            self.flash = if accepted.len() < dropped.len() {
                                format!("Added {count} resource(s). Skipped unsupported files.")
                            } else {
                                format!("Added {count} resource(s).")
                            };
                        }
                        Err(error) => self.show_error(error),
                    }
                }
            }
        }

        if let Some((index, width)) = resized_column {
            let sizes = &mut self.editor_page_state.resource_page.column_sizes;
            sizes.insert(visible_cols[index].key().to_owned(), width);
            if let Err(error) = write_column_sizes(instance, kind, sizes) {
                self.show_error(error);
            }
        }

        if hidden_cols_dirty {
            let state = &mut self.editor_page_state.resource_page;
            state.sort_col = state.sort_col.and_then(|(index, ascending)| {
                let column = *visible_cols.get(index)?;
                all_cols.iter()
                    .filter(|column| !column.hideable() || !state.hidden_cols.contains(column.key()))
                    .position(|item| *item == column)
                    .map(|index| (index, ascending))
            });
            let mut visibility: HashMap<String, bool> = all_cols
                .iter()
                .filter(|col| col.hideable())
                .map(|col| (col.key().to_owned(), !state.hidden_cols.contains(col.key())))
                .collect();
            if kind.supports_image() {
                visibility.insert("Image".to_owned(), state.show_images);
            }
            let result = write_column_visibility(instance, kind, state.override_columns.then_some(&visibility));
            if let Err(error) = result {
                state.col_visibility_scope = None;
                self.show_error(error);
            } else if !state.override_columns {
                self.preferences.resource_column_visibility.insert(kind.column_settings_id().to_owned(), visibility);
                self.save_preferences();
            }
        }

        // Apply row selection clicks
        if let Some((vis_pos, path, mods)) = clicked_row {
            let state = &mut self.editor_page_state.resource_page;
            if mods.shift
                && let Some(anchor) = &state.last_clicked_path
                && let Some(anchor_vis) = visible_indices
                    .iter()
                    .position(|&idx| &entries_snapshot[idx].path == anchor)
            {
                let (lo, hi) = if anchor_vis <= vis_pos {
                    (anchor_vis, vis_pos)
                } else {
                    (vis_pos, anchor_vis)
                };
                if !mods.command && !mods.ctrl {
                    state.selected_paths.clear();
                }
                for idx in &visible_indices[lo..=hi] {
                    state.selected_paths.insert(entries_snapshot[*idx].path.clone());
                }
                state.last_clicked_path = Some(path);
            } else if mods.command || mods.ctrl {
                if state.selected_paths.contains(&path) {
                    state.selected_paths.remove(&path);
                } else {
                    state.selected_paths.insert(path.clone());
                }
                state.last_clicked_path = Some(path);
            } else {
                state.selected_paths.clear();
                state.selected_paths.insert(path.clone());
                state.last_clicked_path = Some(path);
            }
        }

        // Apply single checkbox toggle or double-click toggle
        if let Some(toggle) = toggle_single {
            self.toggle_resources(instance, kind, vec![toggle], &entries_snapshot);
        } else if let Some(path) = double_clicked_row {
            let targets = if selected_entries.iter().any(|entry| entry.path == path) {
                selected_entries.iter().map(|entry| (entry.path.clone(), !entry.enabled)).collect()
            } else {
                entries_snapshot.iter().filter(|entry| entry.path == path)
                    .map(|entry| (entry.path.clone(), !entry.enabled)).collect()
            };
            self.toggle_resources(instance, kind, targets, &entries_snapshot);
        }

        // Execute deferred action
        if let Some(action) = pending_action {
            let targets = match (action, retained.as_deref()) {
                (ResourceAction::ChangeVersion, Some(entry)) => vec![entry.clone()],
                _ => selected_entries.into_iter().cloned().collect(),
            };
            self.handle_resource_action(
                ui.ctx(),
                instance,
                kind,
                &folder,
                action,
                &targets,
                &entries_snapshot,
            );
        }

        if resource_view_changed(&self.editor_page_state.resource_page, selected_count) {
            ui.ctx().request_repaint();
        }
        self.render_resource_modals(ui.ctx(), instance, ui.is_enabled());
    }

    fn quick_access_mods_dir(&self) -> anyhow::Result<PathBuf> {
        let start = self.configured_folder(&self.preferences.mods_folder, "mods");
        fs::create_dir_all(&start)?;
        Ok(start)
    }

    fn invalidate_resource_folder(&mut self, folder: &Path, kind: ResourceKind) {
        self.editor_page_state.resource_page.invalidate_key(folder, kind);
        self.editor_tab_caches.mark_resource_dirty(folder, kind);
    }

    fn invalidate_active_resource_folder(&mut self) {
        if let Some((folder, kind)) = self.editor_page_state.resource_page.cached_key.clone() {
            self.invalidate_resource_folder(&folder, kind);
        }
        self.editor_page_state.resource_page.invalidate();
    }

    pub(in crate::ui) fn receive_resource_tab_scanned(
        &mut self,
        ctx: &Context,
        folder: PathBuf,
        kind: ResourceKind,
        request_id: u64,
        result: std::result::Result<Option<crate::instances::resources::ResourceScanOutcome>, String>,
    ) {
        let key = (folder, kind);
        let Some(mut existing) = self.editor_tab_caches.resources.get(&key).cloned() else {
            return;
        };
        if existing.in_flight_request != Some(request_id) {
            return;
        }
        existing.in_flight_request = None;
        existing.last_checked = Instant::now();
        existing.scan_count = existing.scan_count.saturating_add(1);
        let unchanged = matches!(result, Ok(None));
        match result {
            Ok(None) => {
                existing.last_parsed_count = 0;
                existing.last_cached_count = existing.entries.len();
            }
            Ok(Some(outcome)) => {
                existing.has_unresolved = !outcome.unresolved_paths.is_empty();
                existing.scan_error = None;
                existing.last_parsed_count = outcome.parsed_count;
                existing.last_cached_count = outcome.cached_count;
                if outcome.cache_dirty || existing.has_unresolved || existing.entries.len() != outcome.entries.len() {
                    existing.entries = Arc::new(outcome.entries);
                    existing.cache = Arc::new(outcome.cache);
                    existing.symlink_paths = Arc::new(outcome.symlink_paths);
                    existing.revision = self.editor_page_state.resource_page.bump_revision();
                }
            }
            Err(err) => {
                existing.scan_error = Some(err);
                existing.revision = self.editor_page_state.resource_page.bump_revision();
            }
        }
        // The worker already woke the UI. An unchanged scan only resets the
        // refresh deadline, which ensure_loaded schedules during this frame.
        if !unchanged && self.editor_page_state.resource_page.cached_key.as_ref() == Some(&key) {
            self.editor_page_state.resource_page.apply_tab_snapshot(key.clone(), &existing);
            ctx.request_repaint();
        }
        self.editor_tab_caches.upsert_resource_tab(key, existing);
    }

    fn apply_toggle_resource(&mut self, path: &Path, enable: bool) {
        match toggle_resource_enabled(path, enable) {
            Ok(new_path) => {
                let state = &mut self.editor_page_state.resource_page;
                if state.selected_paths.remove(path) {
                    state.selected_paths.insert(new_path.clone());
                }
                if state.last_clicked_path.as_deref() == Some(path) {
                    state.last_clicked_path = Some(new_path.clone());
                }
                let new_file_name = new_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(ToOwned::to_owned);
                if let (Some(key), Some(fname)) = (state.cached_key.clone(), new_file_name)
                    && let Some(mut tab) = self.editor_tab_caches.resources.get(&key).cloned()
                {
                    let mut entries = (*tab.entries).clone();
                    for e in &mut entries {
                        if e.path == path {
                            e.path = new_path.clone();
                            e.file_name = fname.clone();
                            e.enabled = enable;
                        }
                    }
                    for r in &mut Arc::make_mut(&mut tab.cache).records {
                        if r.entry.path == path {
                            r.stamp.file_name = fname.clone();
                            r.stamp.enabled = enable;
                            r.entry.path = new_path.clone();
                            r.entry.file_name = fname.clone();
                            r.entry.enabled = enable;
                        }
                    }
                    tab.entries = Arc::new(entries);
                    if tab.symlink_paths.contains(path) {
                        let mut syms = (*tab.symlink_paths).clone();
                        syms.remove(path);
                        syms.insert(new_path);
                        tab.symlink_paths = Arc::new(syms);
                    }
                    tab.last_parsed_count = 0;
                    tab.in_flight_request = None;
                    tab.revision = state.bump_revision();
                    state.apply_tab_snapshot(key.clone(), &tab);
                    self.editor_tab_caches.upsert_resource_tab(key, tab);
                } else {
                    self.invalidate_active_resource_folder();
                }
            }
            Err(err) => self.show_error(err),
        }
    }

    fn toggle_resources(
        &mut self,
        instance: &Instance,
        kind: ResourceKind,
        targets: Vec<(PathBuf, bool)>,
        entries: &[ResourceEntry],
    ) {
        let related = if kind.is_mod_like() {
            dependency_toggles(&targets, entries)
        } else {
            Vec::new()
        };
        if related.is_empty() {
            self.apply_or_confirm_toggles(instance, targets);
        } else {
            self.editor_page_state.resource_page.confirm_dependencies = Some(DependencyToggle {
                selected: targets,
                related,
                msg_state: MessageBoxState::default(),
            });
        }
    }

    fn apply_or_confirm_toggles(&mut self, instance: &Instance, targets: Vec<(PathBuf, bool)>) {
        if targets.is_empty() {
            return;
        }
        if self.is_instance_running(instance) {
            self.editor_page_state.resource_page.confirm_toggle =
                Some((targets, MessageBoxState::default()));
        } else {
            for (path, enable) in targets {
                self.apply_toggle_resource(&path, enable);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_resource_action(
        &mut self,
        ctx: &Context,
        instance: &Instance,
        kind: ResourceKind,
        folder: &Path,
        action: ResourceAction,
        selected: &[ResourceEntry],
        all_entries: &[ResourceEntry],
    ) {
        let is_running = self.is_instance_running(instance);
        let loaders = self.instance_loaders_for_mods(instance);
        let flame_client = self.curseforge_client().ok();

        match action {
            ResourceAction::Download => {
                if kind.is_mod_like() && loaders.is_empty() {
                    self.editor_page_state.resource_page.confirm_missing_loader = Some((
                        instance.clone(),
                        kind,
                        folder.to_path_buf(),
                        PendingModLoaderAction::Download,
                        MessageBoxState::default(),
                    ));
                    return;
                }
                let installed: HashSet<String> = all_entries
                    .iter()
                    .filter_map(|e| e.meta.as_ref().map(|m| m.project_id.clone()))
                    .filter(|s| !s.is_empty())
                    .collect();
                self.resource_browser = Some(
                    ResourceBrowserModal::new_download(
                        kind,
                        folder.to_path_buf(),
                        instance.version.clone(),
                        loaders,
                        installed,
                        self.preferences.override_mod_download_loaders,
                        flame_client,
                    )
                    .with_installed_resources(all_entries)
                    .with_disclosure_filter(&self.preferences.disclosure_filter)
                    .with_update_channel(UpdateChannel::from_preference(
                        &self.preferences.mod_update_channel,
                    )),
                );
            }
            ResourceAction::CheckUpdates(channel_opt, include_deps) => {
                let channel = channel_opt
                    .unwrap_or_else(|| UpdateChannel::from_preference(&self.preferences.mod_update_channel));
                if kind.is_mod_like() && loaders.is_empty() {
                    self.editor_page_state.resource_page.confirm_missing_loader = Some((
                        instance.clone(),
                        kind,
                        folder.to_path_buf(),
                        PendingModLoaderAction::Update,
                        MessageBoxState::default(),
                    ));
                    return;
                }
                if self.preferences.mod_metadata_disabled {
                    self.editor_page_state.resource_page.info_popup = Some(ResourceInfoPopup::new(
                        MessageBoxIcon::Critical,
                        "Error",
                        metadata_disabled_update_message(kind),
                    ));
                    return;
                }
                if is_running {
                    self.editor_page_state.resource_page.confirm_update = Some(PendingRunningUpdate {
                        instance: instance.clone(),
                        kind,
                        folder: folder.to_path_buf(),
                        selected: selected.to_vec(),
                        all_entries: all_entries.to_vec(),
                        loaders,
                        channel,
                        include_deps,
                        flame_client,
                        msg_state: MessageBoxState::default(),
                    });
                    return;
                }
                self.start_resource_update_check(
                    ctx,
                    instance,
                    kind,
                    folder,
                    selected,
                    all_entries,
                    loaders,
                    channel,
                    include_deps,
                    flame_client,
                );
            }
            ResourceAction::ResetMetadata => {
                if selected.is_empty() {
                    return;
                }
                if selected.len() > 1 {
                    self.editor_page_state.resource_page.confirm_reset_meta = Some((
                        kind,
                        folder.to_path_buf(),
                        selected.to_vec(),
                        MessageBoxState::default(),
                    ));
                } else {
                    let refs: Vec<&ResourceEntry> = selected.iter().collect();
                    match reset_update_metadata(folder, &refs) {
                        Ok(n) => {
                            self.invalidate_resource_folder(folder, kind);
                            if n > 0 {
                                self.editor_page_state.resource_page.reset_selection =
                                    Some(Arc::new(selected[0].clone()));
                            }
                            self.flash = format!("Reset metadata for {n} item(s).");
                        }
                        Err(err) => self.show_error(err),
                    }
                }
            }
            ResourceAction::ChangeVersion => {
                if is_running {
                    self.editor_page_state.resource_page.confirm_change_version =
                        Some(PendingRunningChangeVersion {
                            instance: instance.clone(),
                            kind,
                            folder: folder.to_path_buf(),
                            selected: selected.to_vec(),
                            loaders,
                            flame_client,
                            msg_state: MessageBoxState::default(),
                        });
                    return;
                }
                self.start_resource_change_version(
                    ctx,
                    instance,
                    kind,
                    folder,
                    selected,
                    loaders,
                    flame_client,
                );
            }
            ResourceAction::LockUpdates(locked) => {
                let mut count = 0usize;
                for entry in selected {
                    if let Some(meta) = &entry.meta
                        && let Err(err) = set_update_lock(folder, meta, locked)
                    {
                        self.show_error(err);
                        return;
                    } else if entry.meta.is_some() {
                        count += 1;
                    }
                }
                if count > 0 {
                    self.invalidate_resource_folder(folder, kind);
                    self.flash = if locked {
                        format!("Locked updates for {count} item(s).")
                    } else {
                        format!("Unlocked updates for {count} item(s).")
                    };
                }
            }
            ResourceAction::AddFile => {
                let disabled_extensions = kind.extensions().iter().map(|extension| format!("{extension}.disabled"))
                    .collect::<Vec<_>>();
                let mut picker = rfd::FileDialog::new();
                if kind.is_mod_like() {
                    match self.quick_access_mods_dir() {
                        Ok(start) => picker = picker.set_directory(start),
                        Err(error) => {
                            self.show_error(error);
                            return;
                        }
                    }
                }
                if let Some(files) = picker
                    .set_title(format!("Select {}", kind.display_name()))
                    .add_filter(kind.display_name(), kind.extensions())
                    .add_filter(format!("Disabled {}", kind.display_name()), &disabled_extensions)
                    .pick_files()
                {
                    match add_resource_files(folder, &files) {
                        Ok(n) => {
                            self.invalidate_resource_folder(folder, kind);
                            self.flash = format!("Added {n} item(s).");
                        }
                        Err(err) => self.show_error(err),
                    }
                }
            }
            ResourceAction::Remove => {
                if selected.is_empty() {
                    return;
                }
                let mut prompts = VecDeque::new();
                if selected.len() > 1 || selected.iter().any(|entry| entry.is_dir) {
                    let message = if selected.len() > 1 {
                        format!(
                            "You are about to remove {} items.\nThese items will be sent to your {} if possible - if not they will be permanently gone!\n\nAre you sure?",
                            selected.len(),
                            trash_display_name(),
                        )
                    } else {
                        format!(
                            "You are about to remove the folder \"{}\".\nThis folder will be sent to your {} if possible - if not it will be permanently gone!\n\nAre you sure?",
                            selected[0].file_name,
                            trash_display_name(),
                        )
                    };
                    prompts.push_back(RemovePromptKind::Simple("Confirm Removal".into(), message));
                }
                if is_running {
                    prompts.push_back(RemovePromptKind::Simple(
                        "Confirm Delete".into(),
                        "If you remove this resource while the game is running it may crash your game.\nAre you sure you want to do this?".into(),
                    ));
                }
                let dependents = if kind.is_mod_like() {
                    related_mods(selected.iter(), all_entries, false)
                        .into_iter().cloned().collect()
                } else {
                    Vec::new()
                };
                if !dependents.is_empty() {
                    let names = dependents.iter().map(|entry| format!("- {} ({})", entry.name, entry.internal_id)).collect();
                    prompts.push_back(RemovePromptKind::DependCascade(dependents.len(), names));
                }
                if let Some(prompt_kind) = prompts.pop_front() {
                    self.editor_page_state.resource_page.confirm_remove = Some(ConfirmRemoveModal {
                        folder: folder.to_path_buf(),
                        entries: selected.to_vec(),
                        prompt_kind,
                        remaining_prompts: prompts,
                        disable_dependents: dependents,
                        msg_state: MessageBoxState::default(),
                    });
                    return;
                }
                let refs: Vec<&ResourceEntry> = selected.iter().collect();
                match remove_resources(folder, &refs) {
                    Ok(()) => {
                        self.invalidate_resource_folder(folder, kind);
                        self.flash = "Removed selected item.".into();
                    }
                    Err(err) => self.show_error(err),
                }
            }
            ResourceAction::SetEnabled(enable) => {
                let targets = selected.iter().map(|entry| (entry.path.clone(), enable)).collect();
                self.toggle_resources(instance, kind, targets, all_entries);
            }
            ResourceAction::ViewHomepage => {
                for entry in selected {
                    let url = entry.effective_homepage();
                    if !url.is_empty() {
                        ctx.open_url(egui::OpenUrl::new_tab(url));
                    }
                }
            }
            ResourceAction::ExportList => {
                let items = if selected.is_empty() {
                    all_entries.to_vec()
                } else {
                    selected.to_vec()
                };
                self.editor_page_state.resource_page.export_dialog =
                    Some(ExportModListModal::new(instance.name.clone(), items));
            }
            ResourceAction::ViewFolder => {
                let _ = fs::create_dir_all(folder);
                self.open(folder);
            }
            ResourceAction::ViewConfigs => {
                let cfg = instance.game_dir().join("config");
                let _ = fs::create_dir_all(&cfg);
                self.open(&cfg);
            }
        }
    }

    pub(in crate::ui) fn receive_resource_browser_event(
        &mut self,
        ctx: &Context,
        event: ResourceBrowserEvent,
    ) {
        let finishes_progress = self
            .resource_browser
            .as_ref()
            .is_some_and(|browser| browser.finishes_active_progress(&event));
        let aborted = finishes_progress
            && self
                .active_progress
                .as_ref()
                .is_some_and(|state| state.progress.is_cancelled());
        if finishes_progress {
            self.clear_active_progress();
        }
        let Some(browser) = &mut self.resource_browser else {
            return;
        };
        if let Some(result) = browser.receive(event, ctx, &self.tx) {
            self.resource_browser = None;
            self.invalidate_active_resource_folder();
            self.reload();
            match result {
                Ok(report) => {
                    if !report.blocked.is_empty() {
                        let links: Vec<String> = report
                            .blocked
                            .iter()
                            .map(|(n, f, _)| format!("{n} ({f})"))
                            .collect();
                        let mut body = format!(
                            "Some CurseForge mods disallow third-party downloads:\n{}",
                            links.join("\n")
                        );
                        if !report.warnings.is_empty() {
                            body.push_str("\n\nWarnings:\n");
                            body.push_str(&report.warnings.join("\n"));
                        }
                        self.editor_page_state.resource_page.info_popup = Some(ResourceInfoPopup::new(
                            MessageBoxIcon::Warning,
                            "Blocked Downloads",
                            body,
                        ));
                    } else if !report.warnings.is_empty() {
                        self.editor_page_state.resource_page.info_popup =
                            Some(ResourceInfoPopup::new(
                                MessageBoxIcon::Warning,
                                "Warnings",
                                report.warnings.join("\n"),
                            ));
                    }
                    self.flash = format!("Downloaded {} resource(s).", report.installed);
                }
                Err(_) if aborted => {
                    self.flash = "Download aborted.".into();
                }
                Err(err) => self.show_error(err),
            }
        }
    }

    pub(in crate::ui) fn receive_resource_update_event(&mut self, ctx: &Context, event: ResourceUpdateCheckEvent) {
        let (id, report_opt) = match event {
            ResourceUpdateCheckEvent::Identified(id, entries) => {
                self.finish_provider_lookup(ctx, id, entries);
                return;
            }
            ResourceUpdateCheckEvent::Completed(id, report) => (id, Some(report)),
            ResourceUpdateCheckEvent::Cancelled(id) => (id, None),
        };
        let expected = self
            .editor_page_state
            .resource_page
            .update_check_request
            .as_ref()
            .map(|(r, _, _)| *r);
        if expected != Some(id) {
            return;
        }
        self.editor_page_state.resource_page.update_check_request = None;
        self.editor_page_state.resource_page.provider_prompt = None;
        let aborted = self
            .active_progress
            .as_ref()
            .is_some_and(|state| state.progress.is_cancelled());
        self.clear_active_progress();
        self.flash.clear();

        if aborted {
            self.flash = "Update check aborted.".into();
            return;
        }
        let Some(mut report) = report_opt else {
            self.flash = "Update check aborted.".into();
            return;
        };

        let warnings = std::mem::take(&mut report.warnings);
        if report.updates.is_empty() && report.failed_checks.is_empty() {
            if !warnings.is_empty() {
                self.editor_page_state.resource_page.info_popup = Some(ResourceInfoPopup::new(
                    MessageBoxIcon::Warning,
                    "Warnings",
                    warnings.join("\n"),
                ));
            } else {
                let plural = report.kind.display_name().to_ascii_lowercase();
                let msg = if report.checked_count == 1
                    && let Some(name) = report.first_checked_name
                {
                    format!("'{name}' is up-to-date! :)")
                } else if report.used_all {
                    format!("All {plural} are up-to-date! :)")
                } else {
                    format!("All selected {plural} are up-to-date! :)")
                };
                self.editor_page_state.resource_page.info_popup =
                    Some(ResourceInfoPopup::new(
                        MessageBoxIcon::Information,
                        "Update checker",
                        msg,
                    ));
            }
        } else {
            if !warnings.is_empty() {
                self.editor_page_state.resource_page.info_popup = Some(ResourceInfoPopup::new(
                    MessageBoxIcon::Warning,
                    "Warnings",
                    warnings.join("\n"),
                ));
            }
            self.resource_update_dialog = Some(ResourceUpdateDialog::from_report(report));
        }
    }

    pub(in crate::ui) fn receive_resource_update_applied(&mut self, result: Result<(String, Vec<String>)>) {
        let aborted = self
            .active_progress
            .as_ref()
            .is_some_and(|state| state.progress.is_cancelled());
        self.clear_active_progress();
        self.resource_update_dialog = None;
        self.invalidate_active_resource_folder();
        self.reload();
        match result {
            Ok((msg, warnings)) => {
                self.flash = msg;
                if !warnings.is_empty() {
                    self.editor_page_state.resource_page.info_popup = Some(ResourceInfoPopup::new(
                        MessageBoxIcon::Warning,
                        "Warnings",
                        warnings.join("\n"),
                    ));
                }
            }
            Err(_) if aborted => {
                self.flash = "Update aborted.".into();
            }
            Err(err) => self.show_error(err),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::ui) fn start_resource_update_check(
        &mut self,
        ctx: &Context,
        instance: &Instance,
        kind: ResourceKind,
        folder: &Path,
        selected: &[ResourceEntry],
        all_entries: &[ResourceEntry],
        loaders: Vec<String>,
        channel: UpdateChannel,
        include_deps: bool,
        flame_client: Option<CurseForgeClient>,
    ) {
        let request = PendingRunningUpdate {
            instance: instance.clone(), kind, folder: folder.to_owned(),
            selected: selected.to_vec(), all_entries: all_entries.to_vec(), loaders,
            channel, include_deps, flame_client, msg_state: MessageBoxState::default(),
        };
        let targets = if selected.is_empty() { all_entries } else { selected };
        if targets.iter().any(|e| !e.is_dir && e.meta.is_none()) {
            self.editor_page_state.resource_page.provider_prompt = Some(provider::Pending::new(request));
        } else {
            self.run_resource_update_check(ctx, request, targets.to_vec());
        }
    }

    fn run_resource_update_check(&mut self, ctx: &Context, request: PendingRunningUpdate, targets: Vec<ResourceEntry>) {
        let PendingRunningUpdate {
            instance, kind, folder, selected, all_entries, loaders, channel, include_deps, flame_client, ..
        } = request;
        let use_all = selected.is_empty();
        let req_id = self.next_request_id();
        self.editor_page_state.resource_page.update_check_request =
            Some((req_id, folder.to_path_buf(), kind));
        self.flash = "Checking for updates…".into();
        let progress = self.begin_active_progress(ctx, "Please wait...", "Checking for updates...");
        progress.set_abortable(true, true);
        spawn_update_check_with_progress(
            ctx,
            &self.tx,
            req_id,
            kind,
            folder.to_path_buf(),
            targets,
            all_entries,
            use_all,
            instance.version.clone(),
            loaders,
            channel,
            include_deps,
            flame_client,
            Some(progress),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn start_resource_change_version(
        &mut self,
        ctx: &Context,
        instance: &Instance,
        kind: ResourceKind,
        folder: &Path,
        selected: &[ResourceEntry],
        loaders: Vec<String>,
        flame_client: Option<CurseForgeClient>,
    ) {
        if kind.is_mod_like() && loaders.is_empty() {
            self.editor_page_state.resource_page.confirm_missing_loader = Some((
                instance.clone(),
                kind,
                folder.to_path_buf(),
                PendingModLoaderAction::ChangeVersion,
                MessageBoxState::default(),
            ));
            return;
        }
        if self.preferences.mod_metadata_disabled {
            self.editor_page_state.resource_page.info_popup = Some(ResourceInfoPopup::new(
                MessageBoxIcon::Critical,
                "Error",
                "Version change is unavailable when metadata is disabled!",
            ));
            return;
        }
        let Some(entry) = selected.first() else { return };
        let Some(meta) = &entry.meta else { return };
        let changing = ChangingResource {
            old_path: entry.path.clone(),
            name: entry.name.clone(),
            slug: meta.slug.clone(),
            provider: ProviderTab::from_str(&meta.provider),
            project_id: meta.project_id.clone(),
            installed_version_id: (!meta.version_id.is_empty()).then(|| meta.version_id.clone()),
            installed_sha512: (meta.hash_format == "sha512" && !meta.hash.is_empty())
                .then(|| meta.hash.clone()),
            enabled: entry.enabled,
        };
        self.resource_browser = Some(
            ResourceBrowserModal::new_change_version(
                ctx,
                &self.tx,
                kind,
                folder.to_path_buf(),
                instance.version.clone(),
                loaders,
                changing,
                self.preferences.override_mod_download_loaders,
                flame_client,
            )
            .with_disclosure_filter(&self.preferences.disclosure_filter)
            .with_update_channel(UpdateChannel::from_preference(
                &self.preferences.mod_update_channel,
            )),
        );
    }

    fn render_resource_modals(&mut self, ctx: &Context, instance: &Instance, parent_enabled: bool) {
        if self.editor_page_state.resource_page.provider_prompt.is_some() {
            self.render_provider_prompt(ctx, parent_enabled);
            return;
        }
        if let Some(mut pending) = self.editor_page_state.resource_page.confirm_dependencies.take() {
            let mut enable_lines = Vec::new();
            let mut disable_lines = Vec::new();
            for (_, enable, name) in &pending.related {
                if *enable {
                    enable_lines.push(format!("- {name}"));
                } else {
                    disable_lines.push(format!("- {name}"));
                }
            }
            let mut message = String::from("Toggling these mod(s) will cause changes to other mods.\n");
            let mut details = String::new();
            if !enable_lines.is_empty() {
                message.push_str(&format!("{} mod(s) will be enabled\n", enable_lines.len()));
                details.push_str("The following mods will be enabled:");
                for line in &enable_lines {
                    details.push('\n');
                    details.push_str(line);
                }
            }
            if !disable_lines.is_empty() {
                message.push_str(&format!("{} mod(s) will be disabled\n", disable_lines.len()));
                if !details.is_empty() {
                    details.push_str("\n\n");
                }
                details.push_str("The following mods will be disabled:");
                for line in &disable_lines {
                    details.push('\n');
                    details.push_str(line);
                }
            }
            message.push_str(
                "Do you want to automatically apply these related changes?\nIgnoring them may break the game.",
            );
            let spec = MessageBoxSpec::warning("confirm_mod_dependencies", "Confirm toggle", message)
                .with_buttons([
                    MessageButton::custom("yes", "Toggle Required Mods", MessageButtonRole::Accept),
                    MessageButton::custom("no", "Only Toggle Selected", MessageButtonRole::Reject),
                    MessageButton::cancel(),
                ])
                .with_default("no")
                .with_details(details)
                .with_min_width(480.0);
            match show_embedded_message_modal_with_enabled(
                ctx,
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut pending.msg_state,
                parent_enabled,
            ) {
                MessageBoxResult::Pending => {
                    self.editor_page_state.resource_page.confirm_dependencies = Some(pending);
                }
                MessageBoxResult::Triggered("yes") => {
                    pending
                        .selected
                        .extend(pending.related.into_iter().map(|(path, enable, _)| (path, enable)));
                    pending.selected.sort_by_key(|(_, enable)| *enable);
                    self.apply_or_confirm_toggles(instance, pending.selected);
                }
                MessageBoxResult::Triggered("no") => {
                    pending.selected.sort_by_key(|(_, enable)| *enable);
                    self.apply_or_confirm_toggles(instance, pending.selected);
                }
                MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
            }
        }

        if let Some((targets, mut msg_state)) =
            self.editor_page_state.resource_page.confirm_toggle.take()
        {
            let spec = MessageBoxSpec::warning(
                "confirm_resource_toggle",
                "Confirm toggle",
                "If you enable/disable this resource while the game is running it may crash your game.\nAre you sure you want to do this?",
            )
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
                    self.editor_page_state.resource_page.confirm_toggle =
                        Some((targets, msg_state));
                }
                MessageBoxResult::Triggered("yes") => {
                    for (path, enable) in targets {
                        self.apply_toggle_resource(&path, enable);
                    }
                }
                MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
            }
        }

        // 1. Download / Change Version browser modal
        if let Some(mut browser) = self.resource_browser.take() {
            let mut action = BrowserAction::KeepOpen;
            let mut closed_native_window = false;
            if self.prefer_detached_dialogs() && !ctx.embed_viewports() {
                let key = browser.geometry_key();
                let id = egui::ViewportId::from_hash_of(&key);
                let builder = egui::ViewportBuilder::default()
                    .with_title(browser.title())
                    .with_inner_size([940.0, 620.0])
                    .with_min_inner_size([760.0, 480.0]);
                let mut builder = NativeWindowState::detached_viewport(
                    ctx, id, builder, self.preferences.native_windows.get(&key),
                );
                if let Some(icon) = self.artwork.app_window_icon() {
                    builder = builder.with_icon(icon);
                }
                ctx.show_viewport_immediate(id, builder, |vp_ctx, class| {
                    let native = class != egui::ViewportClass::Embedded;
                    if native {
                        self.capture_native_window(&key, vp_ctx);
                    }
                    action = browser.show_window(
                        vp_ctx, &self.tx, &mut self.artwork, &self.store.root,
                        self.preferences.mod_dependencies_disabled, parent_enabled, native,
                    );
                    if native {
                        closed_native_window = matches!(action, BrowserAction::Close);
                        if closed_native_window {
                            vp_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        } else if vp_ctx.input(|input| input.viewport().close_requested()) {
                            vp_ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                        }
                    }
                });
            } else {
                action = browser.show_with_enabled(
                    ctx, &self.tx, &mut self.artwork, &self.store.root,
                    self.preferences.mod_dependencies_disabled, parent_enabled,
                );
            }
            if closed_native_window || self.preferences.disclosure_filter != browser.filters.exclude_disclosures {
                self.preferences.disclosure_filter.clone_from(&browser.filters.exclude_disclosures);
                self.save_preferences();
            }
            if let Some(progress) = browser.take_pending_progress() {
                self.attach_active_progress(ctx, progress);
            }
            if matches!(action, BrowserAction::KeepOpen) {
                self.resource_browser = Some(browser);
            }
        }

        // 2. ResourceUpdateDialog
        if let Some(mut upd_dlg) = self.resource_update_dialog.take() {
            let flame_client = self.curseforge_client().ok();
            let act = upd_dlg.show_with_enabled(
                ctx,
                &mut self.artwork,
                &self.store.root,
                &self.tx,
                flame_client,
                parent_enabled,
            );
            if let Some(progress) = upd_dlg.take_pending_progress() {
                self.attach_active_progress(ctx, progress);
            }
            match act {
                UpdateDialogAction::KeepOpen => {
                    self.resource_update_dialog = Some(upd_dlg);
                }
                UpdateDialogAction::DisableUnavailableAndApply | UpdateDialogAction::DisableUnavailableOnly => {
                    if let Some(rep) = &upd_dlg.report {
                        // Display names may be shared. Only disable the exact files reported missing.
                        for path in &rep.unavailable_paths {
                            if self.editor_page_state.resource_page.entries.iter()
                                .any(|entry| entry.path == *path && entry.enabled)
                                && let Err(error) = toggle_resource_enabled(path, false)
                            {
                                self.show_error(error);
                            }
                        }
                        self.invalidate_active_resource_folder();
                    }
                    if matches!(act, UpdateDialogAction::DisableUnavailableAndApply) {
                        self.resource_update_dialog = Some(upd_dlg);
                    }
                }
                UpdateDialogAction::Closed => {}
            }
        }

        // 3. Remove confirmation modal (multi/folder/running/dependencies)
        if let Some(mut modal_state) = self.editor_page_state.resource_page.confirm_remove.take() {
            let is_cascade = matches!(
                modal_state.prompt_kind,
                RemovePromptKind::DependCascade(..)
            );
            let spec = match &modal_state.prompt_kind {
                RemovePromptKind::Simple(title, msg) => MessageBoxSpec::warning(
                    "confirm_resource_remove",
                    title.as_str(),
                    msg.as_str(),
                )
                .with_buttons([MessageButton::yes(), MessageButton::no()])
                .with_default("no"),
                RemovePromptKind::DependCascade(count, details) => MessageBoxSpec::warning(
                    "confirm_resource_remove",
                    "Confirm Disable",
                    format!(
                        "The mods you are trying to delete are required by {count} mods.\nDo you want to disable them?"
                    ),
                )
                .with_buttons([
                    MessageButton::yes(),
                    MessageButton::no(),
                    MessageButton::cancel(),
                ])
                .with_default("cancel")
                .with_details(details.join("\n")),
            };
            match show_embedded_message_modal_with_enabled(
                ctx,
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut modal_state.msg_state,
                parent_enabled,
            ) {
                MessageBoxResult::Pending => {
                    self.editor_page_state.resource_page.confirm_remove = Some(modal_state);
                }
                MessageBoxResult::Triggered("yes") => {
                    if let Some(next) = modal_state.remaining_prompts.pop_front() {
                        modal_state.prompt_kind = next;
                        modal_state.msg_state = MessageBoxState::default();
                        self.editor_page_state.resource_page.confirm_remove = Some(modal_state);
                        ctx.request_repaint();
                    } else {
                        if is_cascade {
                            for dep in &modal_state.disable_dependents {
                                if let Err(error) = toggle_resource_enabled(&dep.path, false) {
                                    self.editor_tab_caches.mark_folder_dirty(&modal_state.folder);
                                    self.editor_page_state.resource_page.invalidate();
                                    self.show_error(error.context(format!("Disable {}", dep.name)));
                                    return;
                                }
                            }
                        }
                        let refs: Vec<&ResourceEntry> = modal_state.entries.iter().collect();
                        if let Err(err) = remove_resources(&modal_state.folder, &refs) {
                            self.show_error(err);
                        } else {
                            self.editor_tab_caches.mark_folder_dirty(&modal_state.folder);
                            self.editor_page_state.resource_page.invalidate();
                            self.flash = format!("Removed {} item(s).", modal_state.entries.len());
                        }
                    }
                }
                MessageBoxResult::Triggered("no") if is_cascade => {
                    let refs: Vec<&ResourceEntry> = modal_state.entries.iter().collect();
                    if let Err(err) = remove_resources(&modal_state.folder, &refs) {
                        self.show_error(err);
                    } else {
                        self.editor_tab_caches.mark_folder_dirty(&modal_state.folder);
                        self.editor_page_state.resource_page.invalidate();
                        self.flash = format!("Removed {} item(s).", modal_state.entries.len());
                    }
                }
                MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
            }
        }

        // 4. Reset Update Metadata confirmation
        if let Some((kind, folder, entries, mut msg_state)) =
            self.editor_page_state.resource_page.confirm_reset_meta.take()
        {
            let spec = MessageBoxSpec::warning(
                "confirm_reset_metadata",
                "Confirm Removal",
                format!(
                    "You are about to remove the metadata for {} {}.\nAre you sure?",
                    entries.len(),
                    kind.display_name().to_ascii_lowercase()
                ),
            )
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
                    self.editor_page_state.resource_page.confirm_reset_meta =
                        Some((kind, folder, entries, msg_state));
                }
                MessageBoxResult::Triggered("yes") => {
                    let refs: Vec<&ResourceEntry> = entries.iter().collect();
                    match reset_update_metadata(&folder, &refs) {
                        Ok(n) => {
                            self.invalidate_resource_folder(&folder, kind);
                            self.flash = format!("Removed metadata for {n} item(s).");
                        }
                        Err(err) => self.show_error(err),
                    }
                }
                MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
            }
        }

        // 5. Missing Mod Loader prompt (`ModFolderPage::handleNoModLoader`)
        if let Some((inst, kind, folder, act, mut msg_state)) =
            self.editor_page_state.resource_page.confirm_missing_loader.take()
        {
            let spec = MessageBoxSpec::question(
                "confirm_missing_mod_loader",
                "Missing Mod Loader",
                "You need to install a compatible mod loader before installing mods. Would you like to do so?",
            )
            .with_buttons([MessageButton::yes(), MessageButton::no()])
            .with_default("yes");
            match show_embedded_message_modal_with_enabled(
                ctx,
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut msg_state,
                parent_enabled,
            ) {
                MessageBoxResult::Pending => {
                    self.editor_page_state.resource_page.confirm_missing_loader =
                        Some((inst, kind, folder, act, msg_state));
                }
                MessageBoxResult::Triggered("yes") => {
                    self.open_install_loader_dialog(ctx, &inst.version);
                }
                MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
            }
        }
        // Keep Version's InstallLoader modal functional even from Mods tab
        if self.editor_page_state.version_page.install_loader.is_some() {
            let comps = load_instance_components(instance).unwrap_or_default();
            self.render_version_subdialogs_with_enabled(
                ctx,
                instance,
                &comps,
                &instance.version,
                parent_enabled,
            );
        }

        // 5b. Confirm Update while game is running
        if let Some(mut pending) = self.editor_page_state.resource_page.confirm_update.take() {
            let spec = MessageBoxSpec::warning(
                "confirm_running_resource_update",
                "Confirm Update",
                confirm_update_while_running_body(pending.kind),
            )
            .with_buttons([MessageButton::yes(), MessageButton::no()])
            .with_default("no");
            match show_embedded_message_modal_with_enabled(
                ctx,
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut pending.msg_state,
                parent_enabled,
            ) {
                MessageBoxResult::Pending => {
                    self.editor_page_state.resource_page.confirm_update = Some(pending);
                }
                MessageBoxResult::Triggered("yes") => {
                    self.start_resource_update_check(
                        ctx,
                        &pending.instance,
                        pending.kind,
                        &pending.folder,
                        &pending.selected,
                        &pending.all_entries,
                        pending.loaders,
                        pending.channel,
                        pending.include_deps,
                        pending.flame_client,
                    );
                }
                MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
            }
        }

        // 5c. Confirm Change Version while game is running
        if let Some(mut pending) = self
            .editor_page_state
            .resource_page
            .confirm_change_version
            .take()
        {
            let spec = MessageBoxSpec::warning(
                "confirm_running_resource_change_version",
                "Confirm Change Version",
                confirm_change_version_while_running_body(pending.kind),
            )
            .with_buttons([MessageButton::yes(), MessageButton::no()])
            .with_default("no");
            match show_embedded_message_modal_with_enabled(
                ctx,
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut pending.msg_state,
                parent_enabled,
            ) {
                MessageBoxResult::Pending => {
                    self.editor_page_state.resource_page.confirm_change_version = Some(pending);
                }
                MessageBoxResult::Triggered("yes") => {
                    self.start_resource_change_version(
                        ctx,
                        &pending.instance,
                        pending.kind,
                        &pending.folder,
                        &pending.selected,
                        pending.loaders,
                        pending.flame_client,
                    );
                }
                MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
            }
        }

        // 6. Export To Mod List dialog (`ExportToModListDialog`)
        if let Some(mut exp) = self.editor_page_state.resource_page.export_dialog.take() {
            let mut keep = true;
            let modal_id = Id::new("export_mod_list_modal");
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
                ui.set_width(600.0);
                ui.heading(tr("Export Pack to ModList"));
                ui.separator();

                let old_fmt = exp.format;
                ui.horizontal(|ui| {
                    ui.label(tr("Format"));
                    egui::ComboBox::from_id_salt("export_list_fmt_combo")
                        .selected_text(tr(exp.format.label()))
                        .width(180.0)
                        .show_ui(ui, |ui| {
                            for fmt in ExportListFormat::ALL {
                                ui.selectable_value(&mut exp.format, fmt, tr(fmt.label()));
                            }
                        });
                });
                if old_fmt != exp.format {
                    exp.template_dirty = exp.format == ExportListFormat::Custom;
                    exp.refresh();
                }

                ui.add_space(4.0);
                ui.label(tr("Template"));
                let template = egui::TextEdit::multiline(&mut exp.custom_template)
                    .desired_rows(2)
                    .desired_width(ui.available_width())
                    .show(ui);
                let mut changed = template.response.changed();
                if changed && exp.custom_template != example_template(exp.format) {
                    exp.format = ExportListFormat::Custom;
                    exp.template_dirty = true;
                }
                ui.label(tr("Optional Info"));
                if exp.format == ExportListFormat::Custom {
                    ui.horizontal(|ui| {
                        for (label, tok) in [
                            ("Version", "{version}"),
                            ("Authors", "{authors}"),
                            ("URL", "{url}"),
                            ("Filename", "{filename}"),
                        ] {
                            if ui.button(label).clicked() {
                                use egui::TextBuffer;
                                let mut state = template.state.clone();
                                let end = exp.custom_template.chars().count();
                                let range = state.cursor.char_range()
                                    .map(|cursor| {
                                        let (a, b) = (cursor.primary.index, cursor.secondary.index);
                                        a.min(b)..a.max(b)
                                    })
                                    .unwrap_or(end..end);
                                let start = range.start;
                                exp.custom_template.delete_char_range(range);
                                let inserted = exp.custom_template.insert_text(tok, start);
                                state.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                                    egui::text::CCursor::new(start + inserted),
                                )));
                                state.store(ctx, template.response.id);
                                changed = true;
                            }
                        }
                    });
                } else {
                    ui.horizontal(|ui| {
                        changed |= ui.checkbox(&mut exp.version, tr("Version")).changed();
                        changed |= ui.checkbox(&mut exp.authors, tr("Authors")).changed();
                        changed |= ui.checkbox(&mut exp.url, tr("URL")).changed();
                        changed |= ui.checkbox(&mut exp.filename, tr("Filename")).changed();
                    });
                }
                if changed {
                    exp.refresh();
                }

                ui.add_space(4.0);
                ui.label(tr("Result"));
                let source_id = modal_id.with("source");
                egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                    let mut source = exp.output.as_str();
                    ui.add(
                        egui::TextEdit::multiline(&mut source)
                            .id(source_id)
                            .desired_rows(8)
                            .desired_width(ui.available_width()),
                    );
                });
                if matches!(exp.format, ExportListFormat::Html | ExportListFormat::Markdown) {
                    ui.label(tr("Preview"));
                    egui::ScrollArea::vertical().id_salt("mod_list_rendered_preview")
                        .max_height(110.0)
                        .show(ui, |ui| exp.preview(ui));
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(tr("Copy")).clicked() {
                        ctx.copy_text(exp.output.clone());
                        if let Some(mut state) = egui::TextEdit::load_state(ctx, source_id) {
                            let end = egui::text::CCursor::new(exp.output.chars().count());
                            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::default(), end,
                            )));
                            state.store(ctx, source_id);
                            ctx.memory_mut(|m| m.request_focus(source_id));
                        }
                        self.flash = "Copied mod list to clipboard.".into();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button(tr("Cancel")).clicked() {
                            keep = false;
                        }
                        if ui.button(tr("Save")).clicked() {
                            let default_name = format!(
                                "{}{}",
                                exp.instance_name
                                    .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_"),
                                exp.extension()
                            );
                            if let Some(path) = rfd::FileDialog::new()
                                .set_title(format!("Export {}", exp.instance_name))
                                .set_file_name(&default_name)
                                .add_filter("List", &["txt", "html", "md", "json", "csv"])
                                .save_file()
                            {
                                match fs::write(&path, exp.output.as_bytes()) {
                                    Ok(()) => {
                                        self.flash = format!("Exported list to {}.", path.display());
                                        keep = false;
                                    }
                                    Err(err) => self.show_error(err.into()),
                                }
                            }
                        }
                    });
                });
            });
            if keep && !(parent_enabled && widgets::dialog_escape(ctx, &modal)) {
                self.editor_page_state.resource_page.export_dialog = Some(exp);
            }
        }

        // 7. Generic Info popup (`'...' is up-to-date! :)`, metadata disabled, etc.)
        if let Some(mut popup) = self.editor_page_state.resource_page.info_popup.take() {
            let spec = MessageBoxSpec::new(
                "resource_info_popup",
                &popup.title,
                popup.icon,
                &popup.body,
            )
            .with_buttons([MessageButton::ok()])
            .with_default("ok");
            if show_embedded_message_modal_with_enabled(
                ctx,
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut popup.state,
                parent_enabled,
            ) == MessageBoxResult::Pending
            {
                self.editor_page_state.resource_page.info_popup = Some(popup);
            }
        }

        // 8. Full description / license elided text popup
        if let Some((full, mut msg_state)) =
            self.editor_page_state.resource_page.full_text_popup.take()
        {
            let spec = MessageBoxSpec::new(
                "resource_full_text_popup",
                "",
                MessageBoxIcon::None,
                &full,
            )
            .with_buttons([MessageButton::custom(
                "close",
                "Close",
                MessageButtonRole::Accept,
            )])
            .with_default("close")
            .with_min_width(480.0);
            if show_embedded_message_modal_with_enabled(
                ctx,
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut msg_state,
                parent_enabled,
            ) == MessageBoxResult::Pending
            {
                self.editor_page_state.resource_page.full_text_popup = Some((full, msg_state));
            }
        }
    }
}

fn confirm_update_while_running_body(kind: ResourceKind) -> String {
    if kind == ResourceKind::Mods {
        "Updating mods while the game is running may cause mod duplication and game crashes.\nThe old files may not be deleted as they are in use.\nAre you sure you want to do this?".to_owned()
    } else {
        let kind_plural = kind.display_name().to_ascii_lowercase();
        format!(
            "Updating {kind_plural} while the game is running may cause {kind_plural} duplication and game crashes.\nThe old files may not be deleted as they are in use.\nAre you sure you want to do this?"
        )
    }
}

fn confirm_change_version_while_running_body(kind: ResourceKind) -> String {
    if kind == ResourceKind::Mods {
        "Changing version of mods while the game is running may cause mod duplication and game crashes.\nThe old files may not be deleted as they are in use.\nAre you sure you want to do this?".to_owned()
    } else {
        let kind_plural = kind.display_name().to_ascii_lowercase();
        format!(
            "Changing version of {kind_plural} while the game is running may cause duplication and game crashes.\nThe old files may not be deleted as they are in use.\nAre you sure you want to do this?"
        )
    }
}

fn metadata_disabled_update_message(kind: ResourceKind) -> &'static str {
    match kind {
        ResourceKind::Mods | ResourceKind::CoreMods | ResourceKind::NilMods => {
            "Mod updates are unavailable when metadata is disabled!"
        }
        ResourceKind::ResourcePacks => {
            "Resource pack updates are unavailable when metadata is disabled!"
        }
        ResourceKind::TexturePacks => {
            "Texture pack updates are unavailable when metadata is disabled!"
        }
        ResourceKind::ShaderPacks => {
            "Shader pack updates are unavailable when metadata is disabled!"
        }
        ResourceKind::DataPacks => {
            "Data pack updates are unavailable when metadata is disabled!"
        }
    }
}

fn related_mods<'a>(
    selected: impl Iterator<Item = &'a ResourceEntry>,
    entries: &'a [ResourceEntry],
    enable: bool,
) -> Vec<&'a ResourceEntry> {
    let mut by_id = HashMap::new();
    let mut dependents: HashMap<&str, Vec<&ResourceEntry>> = HashMap::new();
    for entry in entries.iter().filter(|entry| !entry.internal_id.is_empty()) {
        by_id.entry(entry.internal_id.as_str()).or_insert(entry);
        for dependency in &entry.requires_ids {
            dependents.entry(dependency).or_default().push(entry);
        }
    }

    let mut seen = HashSet::new();
    let mut queue = VecDeque::new();
    for entry in selected {
        if !entry.internal_id.is_empty() && seen.insert(entry.internal_id.as_str()) {
            queue.push_back(entry);
        }
    }
    let mut changes = Vec::new();
    while let Some(entry) = queue.pop_front() {
        let mut visit = |related: &'a ResourceEntry| {
            if seen.insert(related.internal_id.as_str()) {
                if related.enabled != enable {
                    changes.push(related);
                }
                queue.push_back(related);
            }
        };
        if enable {
            for requirement in &entry.requires_ids {
                if let Some(required) = by_id.get(requirement.as_str()) {
                    visit(required);
                }
            }
        } else if let Some(requiring) = dependents.get(entry.internal_id.as_str()) {
            for related in requiring {
                visit(related);
            }
        }
    }
    changes
}

fn dependency_toggles(
    targets: &[(PathBuf, bool)],
    entries: &[ResourceEntry],
) -> Vec<(PathBuf, bool, String)> {
    let selected: HashMap<&Path, bool> = targets.iter()
        .map(|(path, enable)| (path.as_path(), *enable))
        .collect();
    let mut affected = BTreeMap::new();
    for enable in [false, true] {
        let seeds = entries.iter().filter(|entry| selected.get(entry.path.as_path()) == Some(&enable));
        for entry in related_mods(seeds, entries, enable) {
            if !selected.contains_key(entry.path.as_path()) {
                affected.insert(entry.path.clone(), (enable, format!("{} ({})", entry.name, entry.internal_id)));
            }
        }
    }
    affected.into_iter().map(|(path, (enable, name))| (path, enable, name)).collect()
}

fn resource_view_changed(state: &ResourcesPageState, previous_selected: usize) -> bool {
    let Some(cache) = state.view_cache.as_ref() else {
        return true;
    };
    // Header clicks and search edits arrive after the current rows were prepared.
    cache.sort_col != state.sort_col || cache.search_text != state.search_text
        || state.selected_count() != previous_selected
}

fn resource_counts(kind: ResourceKind, total: usize, enabled: usize, search_results: Option<usize>, selected: usize) -> String {
    if kind.is_mod_like() {
        let counts = installed_counts(total, enabled);
        return if selected == 0 {
            counts
        } else {
            let count = super::super::localization::tr_plural("%n selected", selected as u64);
            format!("{counts}, {count}")
        };
    }
    if selected > 1 {
        super::super::localization::tr_plural("%n items selected", selected as u64)
    } else if let Some(results) = search_results {
        super::super::localization::tr_plural("%n search results", results as u64)
    } else {
        installed_counts(total, enabled)
    }
}

fn installed_counts(total: usize, enabled: usize) -> String {
    if total == enabled {
        super::super::localization::tr_args("%1 installed and enabled", &[&super::super::localization::number(&total.to_string())])
    } else {
        super::super::localization::tr_args("%1 installed, %2 enabled", &[&super::super::localization::number(&total.to_string()), &super::super::localization::number(&enabled.to_string())])
    }
}

fn build_required_by_map(entries: &[ResourceEntry]) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for entry in entries {
        for req in &entry.requires_ids {
            map.entry(req.clone()).or_default().push(entry.name.clone());
        }
    }
    map
}

fn format_column_value(
    entry: &ResourceEntry,
    kind: ResourceKind,
    col: ResourceColumn,
    required_by: &HashMap<String, Vec<String>>,
) -> String {
    match col {
        ResourceColumn::Active => String::new(),
        ResourceColumn::Name => entry.name.clone(),
        ResourceColumn::Version => {
            let version = entry.effective_version();
            if version.is_empty() && !kind.is_mod_like() && entry.meta.is_none() {
                tr("Unknown").into_owned()
            } else {
                version.to_owned()
            }
        }
        ResourceColumn::PackFormat => entry.formatted_pack_format(kind),
        ResourceColumn::LastModified => {
            if entry.modified == "-" {
                return entry.modified.clone();
            }
            entry.modified_epoch.checked_mul(1000)
                .and_then(|millis| i64::try_from(millis).ok())
                .and_then(super::super::localization::datetime)
                .unwrap_or_else(|| entry.modified.clone())
        }
        ResourceColumn::Provider => entry
            .meta
            .as_ref()
            .map(|m| m.provider_display().to_owned())
            .unwrap_or_else(|| "Unknown".to_owned()),
        ResourceColumn::Size => format_byte_size(entry.size_bytes),
        ResourceColumn::Side => entry
            .meta
            .as_ref()
            .map(|m| capitalize_first(&m.side))
            .unwrap_or_default(),
        ResourceColumn::Loaders => entry
            .meta
            .as_ref()
            .map(|m| m.loaders.join(", "))
            .unwrap_or_default(),
        ResourceColumn::MinecraftVersions => entry
            .meta
            .as_ref()
            .map(|m| m.mc_versions.join(", "))
            .unwrap_or_default(),
        ResourceColumn::ReleaseType => entry
            .meta
            .as_ref()
            .map(|m| capitalize_first(&m.release_type))
            .unwrap_or_default(),
        ResourceColumn::Requires => {
            if entry.requires_ids.is_empty() {
                String::new()
            } else {
                entry.requires_ids.len().to_string()
            }
        }
        ResourceColumn::RequiredBy => {
            let count = required_by
                .get(&entry.internal_id)
                .map_or(entry.required_by_count, Vec::len);
            if count == 0 {
                String::new()
            } else {
                count.to_string()
            }
        }
        ResourceColumn::FileName => entry.file_name.clone(),
    }
}

fn cmp_ignore_case(left: &str, right: &str) -> std::cmp::Ordering {
    if left.is_ascii() && right.is_ascii() {
        left.bytes()
            .map(|b| b.to_ascii_lowercase())
            .cmp(right.bytes().map(|b| b.to_ascii_lowercase()))
    } else {
        left.to_lowercase().cmp(&right.to_lowercase())
    }
}

fn compare_resource_entries(
    a: &ResourceEntry,
    b: &ResourceEntry,
    kind: ResourceKind,
    col: ResourceColumn,
    required_by: &HashMap<String, Vec<String>>,
) -> std::cmp::Ordering {
    match col {
        ResourceColumn::Active => a.enabled.cmp(&b.enabled),
        ResourceColumn::LastModified => a.modified_epoch.cmp(&b.modified_epoch),
        ResourceColumn::Size => a.size_bytes.cmp(&b.size_bytes),
        ResourceColumn::PackFormat => a.pack_format_sort_key().cmp(&b.pack_format_sort_key()),
        ResourceColumn::Requires => a.requires_ids.len().cmp(&b.requires_ids.len()),
        ResourceColumn::RequiredBy => {
            let ca = required_by.get(&a.internal_id).map_or(0, Vec::len);
            let cb = required_by.get(&b.internal_id).map_or(0, Vec::len);
            ca.cmp(&cb)
        }
        ResourceColumn::Name => cmp_ignore_case(&a.name, &b.name),
        ResourceColumn::FileName => cmp_ignore_case(&a.file_name, &b.file_name),
        ResourceColumn::Version => cmp_ignore_case(a.effective_version(), b.effective_version()),
        ResourceColumn::Provider => cmp_ignore_case(
            a.meta.as_ref().map_or("", |m| m.provider.as_str()),
            b.meta.as_ref().map_or("", |m| m.provider.as_str()),
        ),
        _ => {
            let va = format_column_value(a, kind, col, required_by);
            let vb = format_column_value(b, kind, col, required_by);
            cmp_ignore_case(&va, &vb)
        }
    }
    .then_with(|| cmp_ignore_case(&a.name, &b.name))
}

fn paint_cell_text(ui: &Ui, cell_rect: egui::Rect, x: f32, text: &str, color: Color32) {
    if text.is_empty() {
        return;
    }
    let max_w = (cell_rect.right() - x - 4.0).max(8.0);
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat::simple(egui::FontId::proportional(12.0), color),
    );
    job.wrap = egui::epaint::text::TextWrapping {
        max_width: max_w,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = ui.painter().layout_job(job);
    ui.painter().with_clip_rect(cell_rect).galley(
        pos2(x, cell_rect.center().y - galley.size().y * 0.5),
        galley,
        color,
    );
}

fn resource_info_frame(entry: &ResourceEntry) -> widgets::InfoFrameContent {
    widgets::InfoFrameContent {
        name: entry.name.clone(),
        homepage: entry.effective_homepage(),
        authors: entry.authors.clone(),
        description: entry.description.clone(),
        issue_tracker: entry.issue_tracker.clone(),
        licenses: entry
            .licenses
            .iter()
            .map(|l| (l.clone(), String::new(), String::new()))
            .collect(),
        icon: None,
    }
}

fn decode_icon_texture(
    ctx: &Context,
    path: &Path,
    png_bytes: &[u8],
) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(png_bytes).ok()?.to_rgba8();
    let thumb = image::imageops::thumbnail(&img, 48, 48);
    let size = [thumb.width() as usize, thumb.height() as usize];
    let cimg = egui::ColorImage::from_rgba_unmultiplied(size, thumb.as_raw());
    Some(ctx.load_texture(
        format!("res_icon_{}", path.display()),
        cimg,
        egui::TextureOptions::LINEAR,
    ))
}

fn format_byte_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if (bytes as f64) >= MIB {
        format!("{} {}", super::super::localization::number(&format!("{:.1}", bytes as f64 / MIB)), tr("MiB"))
    } else if (bytes as f64) >= KIB {
        format!("{} {}", super::super::localization::number(&format!("{:.1}", bytes as f64 / KIB)), tr("KiB"))
    } else {
        format!("{} {}", super::super::localization::number(&bytes.to_string()), tr("B"))
    }
}


fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::resources::scan_resources;

    #[test]
    fn mod_picker_starts_in_quick_access_and_pack_removal_warns_before_changes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = crate::instances::Store::new(temp.path().into())?;
        let instance = store.create("Pack Test", "", "1.21.1", "default")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.preferences.mods_folder = "Quick Access".into();
        let start = launcher.quick_access_mods_dir()?;
        assert_eq!(start.canonicalize()?, temp.path().join("Quick Access").canonicalize()?);
        let path = start.join("audit.jar");
        fs::write(&path, b"fixture")?;
        let mods = instance.game_dir().join("mods");
        fs::create_dir_all(&mods)?;
        assert_eq!(add_resource_files(&mods, &[path])?, 1);
        let packs = instance.game_dir().join("resourcepacks");
        let dir = packs.join("AuditFolder");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("pack.mcmeta"), br#"{"pack":{"pack_format":1,"description":"test"}}"#)?;
        let entries = scan_resources(&packs, ResourceKind::ResourcePacks)?;
        launcher.handle_resource_action(&ctx, &instance, ResourceKind::ResourcePacks,
            &packs, ResourceAction::Remove, &entries, &entries);
        let modal = launcher.editor_page_state.resource_page.confirm_remove.as_ref().unwrap();
        assert!(matches!(&modal.prompt_kind, RemovePromptKind::Simple(_, msg)
            if msg.contains("AuditFolder") && msg.contains("permanently gone")));
        assert!(dir.join("pack.mcmeta").is_file());
        assert_eq!(fs::read(mods.join("audit.jar"))?, b"fixture");
        Ok(())
    }

    #[test]
    fn mod_list_export_matches_qt_formats_preview_template_and_copy() -> Result<()> {
        use crate::ui::shell_tests::{collect_all_texts, find_label_recursive};
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().into())?;
        let instance = store.create("Mod List", "", "1.21.1", "default")?;
        let mods = instance.game_dir().join("mods");
        fs::create_dir_all(&mods)?;
        fs::write(mods.join("test.jar"), b"fixture")?;
        let mut entries = scan_resources(&mods, ResourceKind::Mods)?;
        let entry = &mut entries[0];
        entry.name = "Audit Mod".into();
        entry.version = "1.0".into();
        entry.homepage = "https://example.org".into();
        assert_eq!(entry.effective_homepage(), "https://example.org");
        entry.meta = Some(crate::instances::resources::PwTomlMetadata {
            provider: "modrinth".into(), project_id: "gvQqBUqZ".into(), ..Default::default()
        });
        assert_eq!(entry.effective_homepage(), "https://modrinth.com/mod/gvQqBUqZ");
        entry.meta = None;
        entry.authors = vec!["Test Author".into()];
        let mut dlg = ExportModListModal::new("Mod List".into(), entries);
        assert!(!dlg.version && !dlg.authors && !dlg.url && !dlg.filename);
        let html = "<html><body><ul>\n\t<li>Audit Mod</li>\n</ul></body></html>";
        assert_eq!(dlg.output, html);
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.editor_page_state.resource_page.export_dialog = Some(dlg);
        let mut render = |events| ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 820.0))),
            events, ..Default::default()
        }, |ctx| launcher.render_resource_modals(ctx, &instance, true));
        let _ = render(vec![]);
        let out = render(vec![]);
        let texts = collect_all_texts(&out);
        assert!(texts.iter().any(|(t, _)| t == "Audit Mod"));
        assert!(texts.iter().any(|(t, _)| t == example_template(ExportListFormat::Html)));
        let pos = find_label_recursive(&out, "Copy")?;
        let click = |pressed| egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
        };
        let _ = render(vec![egui::Event::PointerMoved(pos), click(true)]);
        let out = render(vec![click(false)]);
        assert!(out.platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t == html)));
        let _ = render(vec![]);
        let source = Id::new("export_mod_list_modal").with("source");
        let selection = egui::TextEdit::load_state(&ctx, source).unwrap().cursor.char_range().unwrap();
        assert_eq!(selection.secondary.index, 0);
        assert_eq!(selection.primary.index, html.chars().count());
        dlg = launcher.editor_page_state.resource_page.export_dialog.take().unwrap();
        dlg.url = true;
        dlg.version = true;
        dlg.authors = true;
        dlg.filename = true;
        for (fmt, expected) in [
            (ExportListFormat::Html, "<html><body><ul>\n\t<li><a href=\"https://example.org\">Audit Mod</a> [1.0] by Test Author (test.jar)</li>\n</ul></body></html>"),
            (ExportListFormat::Markdown, r"- [Audit Mod](https://example.org) [1\.0] by Test Author (test\.jar)"),
            (ExportListFormat::Plaintext, "Audit Mod (https://example.org) [1.0] by Test Author (test.jar)"),
            (ExportListFormat::Csv, "Audit Mod,https://example.org,1.0,Test Author,test.jar"),
        ] {
            dlg.format = fmt;
            dlg.refresh();
            assert_eq!(dlg.output, expected);
        }
        dlg.format = ExportListFormat::Json;
        dlg.refresh();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&dlg.output)?, serde_json::json!([{
            "name":"Audit Mod", "authors":["Test Author"], "url":"https://example.org",
            "version":"1.0", "filename":"test.jar"
        }]));
        dlg.format = ExportListFormat::Custom;
        dlg.custom_template = "TEST:{name}{version}{filename}".into();
        dlg.refresh();
        assert_eq!(dlg.output.as_bytes(), b"TEST:Audit Mod1.0test.jar");
        Ok(())
    }

    #[test]
    fn mod_details_keep_a_fixed_height_and_the_actions_visible() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let store = crate::instances::Store::new(profile.path().into())?;
        let instance = store.create("Mods layout fixture", "", "1.21.1", "grass")?;
        let mods = instance.game_dir().join("mods");
        fs::create_dir_all(&mods)?;
        let path = mods.join("example.jar");
        let short_path = mods.join("short.jar");
        let description = "A rendering engine for Minecraft that improves frame rates and reduces \
                           stuttering while fixing graphical issues.";
        let short_description = "A mod with a short description.";
        for (path, metadata) in [
            (&path, serde_json::json!({
                "schemaVersion": 1,
                "id": "example",
                "name": "Example Mod",
                "version": "1.0.0",
                "authors": ["Example Author"],
                "description": description,
                "contact": {"issues": "https://example.com/issues"},
                "license": "MIT"
            })),
            (&short_path, serde_json::json!({
                "schemaVersion": 1,
                "id": "short",
                "name": "Short Mod",
                "version": "1.0.0",
                "description": short_description,
                "license": "MIT"
            })),
        ] {
            let mut jar = zip::ZipWriter::new(fs::File::create(path)?);
            jar.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
            serde_json::to_writer(&mut jar, &metadata)?;
            jar.finish()?;
        }

        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let mut notes = super::super::NotesDraft::load(&launcher.store, &instance);
        let mut page = super::super::EditPage::Mods;
        let mut render = |launcher: &mut Launcher, width, height| {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(width, height));
            ctx.run(
                egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                |ctx| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                        assert!(launcher.edit(ui, &instance, &mut page, &mut notes, height));
                    });
                },
            )
        };
        let find_text = |out: &egui::FullOutput, label: &str| {
            out.shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text.trim() == label => Some((
                        text.galley.rect.translate(text.pos.to_vec2()),
                        shape.clip_rect,
                        text.galley.rows.len(),
                    )),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing {label}"))
        };
        let find_details = |out: &egui::FullOutput, description| {
            let text = find_text(out, description).0;
            out.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect)
                    if rect.rect.contains(text.left_top()) && (rect.rect.left() - text.left()).abs() < 10.0 =>
                {
                    Some(rect.rect)
                }
                _ => None,
            }).expect("Missing mod details frame")
        };
        let find_control = |out: &egui::FullOutput, label, min_width| {
            let text = find_text(out, label).0;
            out.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect)
                    if rect.stroke != egui::Stroke::NONE
                        && rect.rect.width() >= min_width
                        && (16.0..=34.0).contains(&rect.rect.height())
                        && rect.rect.contains(text.center()) => Some(rect.rect),
                _ => None,
            }).min_by(|a, b| a.area().total_cmp(&b.area()))
                .unwrap_or_else(|| panic!("Missing {label} control frame"))
        };

        for (width, height) in [(1008.0, 746.0), (729.0, 561.0), (680.0, 561.0)] {
            launcher.editor_page_state.resource_page.selected_paths.clear();
            let unselected = render(&mut launcher, width, height);
            launcher.editor_page_state.resource_page.selected_paths.insert(path.clone());
            let selected = render(&mut launcher, width, height);
            launcher.editor_page_state.resource_page.selected_paths.clear();
            launcher.editor_page_state.resource_page.selected_paths.insert(short_path.clone());
            let short_selected = render(&mut launcher, width, height);

            let fabric = launcher.artwork.glyphs.get("fabricmc").unwrap().id();
            assert!(launcher.editor_page_state.resource_page.entries.iter().all(|e| e.mod_loader == "Fabric"));
            let meshes = ctx.tessellate(selected.shapes.clone(), selected.pixels_per_point);
            assert!(meshes.iter().any(|m| matches!(&m.primitive,
                egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == fabric)), "Missing Fabric icon at {width}px");
            assert!(crate::ui::shell_tests::collect_all_texts(&selected).iter()
                .any(|(label, _)| label.contains("1 selected")));
            let search_before = find_text(&unselected, "Search").0;
            let search_after = find_text(&selected, "Search").0;
            assert_eq!(search_before, search_after, "Search moved at {width}px");
            let search_box = find_control(&selected, "Search", 150.0);
            let help_box = find_control(&selected, "Help", 40.0);
            let footer_gap = help_box.top() - search_box.bottom();
            assert!(
                (2.0..=9.0).contains(&footer_gap),
                "Search left a {footer_gap}px gap above the footer at {width}px"
            );

            for label in ["Download Mods", "Check for Updates", "View Folder", "View Configs"] {
                let (before, _, _) = find_text(&unselected, label);
                let (after, clip, rows) = find_text(&selected, label);
                assert_eq!(before, after, "{label} moved at {width}px");
                assert!(clip.contains_rect(after), "{label} was clipped at {width}px");
                assert_eq!(rows, 1, "{label} wrapped at {width}px");
            }

            let details = find_details(&selected, description);
            assert_eq!(details, find_details(&short_selected, short_description));
            assert_eq!(details.height(), RESOURCE_INFO_HEIGHT);
            assert_eq!(search_after, find_text(&short_selected, "Search").0);
            let icon = selected.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Mesh(mesh) => {
                    let bounds = mesh.calc_bounds();
                    (bounds.size() == vec2(64.0, 64.0)).then_some(bounds)
                }
                _ => None,
            }).expect("Missing mod details icon");
            assert!(
                (icon.center().y - details.center().y).abs() <= 1.0,
                "Mod details icon was not centered at {width}px"
            );

            let author = find_text(&selected, "by Example Author").0;
            let (description_rect, clip, _) = find_text(&selected, description);
            assert!(description_rect.top() >= author.bottom());
            assert!(description_rect.right() <= clip.right());

            let short_text = find_text(&short_selected, short_description).0;
            let (license, clip, rows) = find_text(&short_selected, "License:");
            assert!(license.top() >= short_text.bottom());
            assert!(clip.contains_rect(license), "Short metadata was clipped at {width}px");
            assert_eq!(rows, 1);
        }
        Ok(())
    }

    #[test]
    fn data_pack_tab_uses_the_instances_relative_folder() -> Result<()> {
        use crate::instances::config_overrides::InstanceAllSettings;

        let profile = tempfile::tempdir()?;
        let store = crate::instances::Store::new(profile.path().into())?;
        let instance = store.create("Custom Data Packs", "", "1.21.1", "grass")?;
        let settings = InstanceAllSettings {
            global_datapacks_enabled: true,
            global_datapacks_path: "shared-packs".into(),
            ..Default::default()
        };
        settings.write_to_instance(&store, &instance)?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                launcher.editor_resources_tab(ui, &instance, ResourceKind::DataPacks, None, 800.0, 600.0);
            });
        });
        let expected = instance.game_dir().join("shared-packs");
        assert_eq!(
            launcher.editor_page_state.resource_page.cached_key,
            Some((expected, ResourceKind::DataPacks)),
        );
        Ok(())
    }

    #[test]
    fn mod_toggle_plan_walks_past_unchanged_dependencies_and_never_repeats_selected_entries() -> Result<()> {
        use std::io::Write;

        let dir = tempfile::tempdir()?;
        for (id, dependency, enabled) in [
            ("root", "middle", false),
            ("middle", "leaf", true),
            ("leaf", "root", false),
            ("dependent", "middle", true),
        ] {
            let filename = format!("{id}.jar{}", if enabled { "" } else { ".disabled" });
            let mut jar = zip::ZipWriter::new(fs::File::create(dir.path().join(filename))?);
            jar.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
            serde_json::to_writer(
                &mut jar,
                &serde_json::json!({
                    "schemaVersion": 1, "id": id, "name": id,
                    "version": "1.0.0", "depends": { (dependency): "*" },
                }),
            )?;
            jar.flush()?;
            jar.finish()?;
        }
        let entries = scan_resources(dir.path(), ResourceKind::Mods)?;
        let get = |id: &str| entries.iter().find(|entry| entry.internal_id == id).unwrap();

        let changes = dependency_toggles(&[(get("root").path.clone(), true)], &entries);
        assert_eq!(changes.len(), 1);
        assert_eq!((&changes[0].0, changes[0].1), (&get("leaf").path, true));

        // The cycle crosses two disabled mods before returning to enabled dependents.
        let changes = dependency_toggles(&[(get("leaf").path.clone(), false)], &entries);
        let paths: BTreeSet<_> = changes.iter().map(|(path, _, _)| path).collect();
        assert_eq!(paths, BTreeSet::from([&get("middle").path, &get("dependent").path]));
        assert!(changes.iter().all(|(_, enable, _)| !enable));

        let selected = [(get("root").path.clone(), true), (get("leaf").path.clone(), false)];
        assert!(dependency_toggles(&selected, &entries).iter()
            .all(|(path, _, _)| selected.iter().all(|(selected, _)| selected != path)));
        Ok(())
    }

    #[test]
    fn counts_prioritize_selection_then_filter_then_enabled_totals() {
        let mods = ResourceKind::Mods;
        let packs = ResourceKind::ResourcePacks;
        assert_eq!(resource_counts(packs, 9, 6, Some(4), 2), "2 items selected");
        assert_eq!(resource_counts(packs, 9, 6, Some(4), 1), "4 search results");
        assert_eq!(resource_counts(mods, 9, 6, Some(0), 0), "9 installed, 6 enabled");
        assert_eq!(resource_counts(mods, 6, 6, None, 1), "6 installed and enabled, 1 selected");
        assert_eq!(resource_counts(mods, 9, 6, None, 2), "9 installed, 6 enabled, 2 selected");
        assert_eq!(resource_counts(mods, 0, 0, None, 0), "0 installed and enabled");
    }

    #[test]
    fn resource_sort_requests_one_refresh_and_preserves_stable_ties() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let folder = directory.path();
        let kind = ResourceKind::Mods;
        for name in ["one.jar", "two.jar", "three.jar"] {
            zip::ZipWriter::new(fs::File::create(folder.join(name))?).finish()?;
        }
        let mut entries = scan_resources(folder, kind)?;
        for (entry, name) in entries.iter_mut().zip(["Alpha", "alpha", "Beta"]) {
            entry.name = name.to_owned();
        }
        let mut state = ResourcesPageState {
            entries: Arc::new(entries),
            sort_col: Some((0, true)),
            ..Default::default()
        };
        let cols = [ResourceColumn::Name, ResourceColumn::FileName];
        state.sync_view_cache(folder, kind, &cols);
        let first = Arc::clone(&state.view_cache.as_ref().unwrap().visible_indices);
        assert_eq!(first.as_slice(), &[0, 1, 2]);
        assert!(!resource_view_changed(&state, 0));
        for ascending in [false, true, false, true] {
            state.sort_col = Some((0, ascending));
            assert!(resource_view_changed(&state, 0));
            state.sync_view_cache(folder, kind, &cols);
            assert!(!resource_view_changed(&state, 0));
            let rows = &state.view_cache.as_ref().unwrap().visible_indices;
            if ascending {
                assert!(Arc::ptr_eq(rows, &first));
            } else {
                assert_eq!(rows.as_slice(), &[2, 0, 1]);
            }
        }
        state.search_text = "^beta$".into();
        state.sort_col = Some((0, false));
        state.sync_view_cache(folder, kind, &cols);
        let filtered = state.view_cache.as_ref().unwrap();
        assert_eq!(filtered.visible_indices.as_slice(), &[2]);
        assert!(filtered.opposite_order.is_none());
        state.sort_col = Some((0, true));
        state.sync_view_cache(folder, kind, &cols);
        assert!(state.view_cache.as_ref().unwrap().opposite_order.is_some());
        state.sync_view_cache(folder, kind, &[ResourceColumn::FileName]);
        assert!(state.view_cache.as_ref().unwrap().opposite_order.is_none());
        Ok(())
    }

    #[test]
    fn reset_metadata_preserves_only_the_current_version_selection() -> Result<()> {
        use crate::instances::resources::{PwTomlMetadata, write_pw_toml};
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().into())?;
        let instance = store.create("Selection", "", "1.21.1", "grass")?;
        let kind = ResourceKind::Mods;
        let folder = kind.folder_for(&instance)?;
        fs::create_dir_all(&folder)?;
        let path = folder.join("sodium.jar");
        fs::write(&path, b"original")?;
        let sidecar = write_pw_toml(&folder, &PwTomlMetadata {
            slug: "sodium".into(), name: "Sodium".into(), filename: "sodium.jar".into(),
            provider: "modrinth".into(), project_id: "AANobbMI".into(), version_id: "v1".into(),
            ..Default::default()
        })?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let entries = scan_resources(&folder, kind)?;
        assert_eq!(entries.len(), 1);
        launcher.handle_resource_action(&ctx, &instance, kind, &folder, ResourceAction::ResetMetadata, &entries, &entries);
        assert!(!sidecar.exists());
        assert_eq!(fs::read(&path)?, b"original");
        let fresh = scan_resources(&folder, kind)?;
        assert!(fresh[0].meta.is_none());
        let state = &mut launcher.editor_page_state.resource_page;
        let selected = state.retained_selection(&[&fresh[0]]).unwrap();
        assert_eq!(selected.meta.as_ref().unwrap().project_id, "AANobbMI");
        assert!(state.retained_selection(&[]).is_none());
        assert!(state.retained_selection(&[&fresh[0]]).is_none());
        state.reset_selection = Some(selected);
        fs::write(&path, b"replacement")?;
        assert!(state.retained_selection(&[&scan_resources(&folder, kind)?[0]]).is_none());
        Ok(())
    }

    #[test]
    fn resource_filter_matches_unicode_metadata_and_clears_hidden_selection() -> Result<()> {
        let directory = tempfile::tempdir()?;
        for (id, name, author, description) in [
            ("alpha", "Ångström Mod", "Élodie", "Graphics engine"),
            ("beta", "Beta Mod", "Other author", "Audio engine"),
        ] {
            let mut jar = zip::ZipWriter::new(fs::File::create(directory.path().join(format!("{id}.jar")))?);
            jar.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
            serde_json::to_writer(&mut jar, &serde_json::json!({
                "schemaVersion": 1, "id": id, "name": name,
                "version": "1.0.0", "authors": [author], "description": description
            }))?;
            jar.finish()?;
        }
        let kind = ResourceKind::Mods;
        let alpha = directory.path().join("alpha.jar");
        let beta = directory.path().join("beta.jar");
        let mut state = ResourcesPageState {
            entries: Arc::new(scan_resources(directory.path(), kind)?),
            selected_paths: BTreeSet::from([alpha.clone(), beta.clone()]),
            last_clicked_path: Some(beta),
            ..Default::default()
        };
        state.search_text = "^ångström".into();
        state.sync_view_cache(directory.path(), kind, kind.all_columns());
        let index = Arc::clone(&state.view_cache.as_ref().unwrap().index);
        assert!(index.installed_internal_ids.contains("beta"));
        assert_eq!(state.view_cache.as_ref().unwrap().visible_indices.len(), 1);
        assert_eq!(state.selected_paths, BTreeSet::from([alpha.clone()]));
        assert!(state.last_clicked_path.is_none());

        for query in ["^élodie$", "^graphics engine$", "alpha\\.jar$"] {
            state.search_text = query.into();
            state.sync_view_cache(directory.path(), kind, kind.all_columns());
            assert_eq!(state.view_cache.as_ref().unwrap().visible_indices.len(), 1, "{query}");
            assert_eq!(state.selected_paths, BTreeSet::from([alpha.clone()]));
        }
        state.search_text = "[".into();
        state.sync_view_cache(directory.path(), kind, kind.all_columns());
        assert!(state.view_cache.as_ref().unwrap().visible_indices.is_empty());
        assert!(state.selected_paths.is_empty());
        state.search_text.clear();
        state.sync_view_cache(directory.path(), kind, kind.all_columns());
        assert_eq!(state.view_cache.as_ref().unwrap().visible_indices.len(), 2);
        assert!(state.selected_paths.is_empty());
        state.sort_col = Some((0, false));
        state.sync_view_cache(directory.path(), kind, kind.all_columns());
        let sorted = state.view_cache.as_ref().unwrap();
        assert!(Arc::ptr_eq(&index, &sorted.index));
        let rows = Arc::clone(&sorted.visible_indices);
        state.sync_view_cache(directory.path(), kind, kind.all_columns());
        assert!(Arc::ptr_eq(&rows, &state.view_cache.as_ref().unwrap().visible_indices));

        let entries = Arc::make_mut(&mut state.entries);
        entries.retain(|entry| entry.internal_id != "beta");
        entries[0].requires_ids = vec!["beta".into()];
        entries[0].enabled = false;
        state.active_revision = state.bump_revision();
        state.sync_view_cache(directory.path(), kind, kind.all_columns());
        let changed = &state.view_cache.as_ref().unwrap().index;
        assert!(!Arc::ptr_eq(&index, changed));
        assert!(!changed.installed_internal_ids.contains("beta"));
        assert_eq!(changed.required_by_map["beta"], ["Ångström Mod"]);
        assert_eq!(changed.enabled_count, 0);
        Ok(())
    }

    #[test]
    fn resource_pack_filter_matches_format_and_mapped_versions() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let pack = directory.path().join("Pack");
        fs::create_dir(&pack)?;
        fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"pack_format":15,"description":"Custom textures"}}"#)?;
        let kind = ResourceKind::ResourcePacks;
        let entries = scan_resources(directory.path(), kind)?;
        assert_eq!(entries.len(), 1);
        assert_eq!(
            format_column_value(&entries[0], kind, ResourceColumn::Version, &HashMap::new()),
            "Unknown"
        );
        for query in ["^15$", "^1\\.20\\.1$", "^custom textures$", r"(?<=custom )textures$", r"^(1)\.20\.\1$"] {
            let filter = crate::instances::PathFilter::new(query)?;
            assert!(entries[0].matches_filter(kind, &filter), "{query}");
        }
        Ok(())
    }

    #[test]
    fn resource_last_modified_uses_the_selected_locale_and_local_time() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = crate::instances::Store::new(directory.path().join("profile"))?;
        let launcher = Launcher::new_with_context(&Context::default(), store);
        let pack = directory.path().join("packs").join("Example");
        fs::create_dir_all(&pack)?;
        fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"pack_format":34,"description":"Example"}}"#)?;
        let kind = ResourceKind::ResourcePacks;
        let mut entry = scan_resources(pack.parent().unwrap(), kind)?.remove(0);
        entry.modified_epoch = 1_700_000_000;
        entry.modified = "legacy UTC display".into();
        let format = |entry: &ResourceEntry| {
            format_column_value(entry, kind, ResourceColumn::LastModified, &HashMap::new())
        };
        let american = {
            let _locale = launcher.localization.activate("en_US", false);
            let expected = super::super::super::localization::datetime(1_700_000_000_000)
                .expect("Localized resource timestamp");
            assert_eq!(format(&entry), expected);
            expected
        };
        let _locale = launcher.localization.activate("en_GB", false);
        assert_ne!(format(&entry), american);
        entry.modified = "-".into();
        assert_eq!(format(&entry), "-");
        Ok(())
    }

    #[test]
    fn column_preferences_follow_global_and_instance_scopes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_owned())?;
        let first = store.create("First", "", "1.5.2", "grass")?;
        let second = store.create("Second", "", "1.5.2", "grass")?;
        let global = HashMap::from([("Image".into(), false), ("Version".into(), true)]);
        let local = HashMap::from([("Image".into(), true), ("Size".into(), true)]);
        let sizes = HashMap::from([("Size".into(), 172.0)]);
        write_column_visibility(&first, ResourceKind::Mods, Some(&local))?;
        write_column_sizes(&first, ResourceKind::Mods, &sizes)?;

        let mut state = ResourcesPageState::default();
        let mut caches = EditorTabCaches::default();
        state.ensure_loaded(
            &first.game_dir().join("coremods"),
            ResourceKind::CoreMods,
            &first,
            Some(&global),
            &mut caches,
            None,
            None,
        );
        assert!(state.override_columns && state.show_images);
        assert!(state.hidden_cols.contains("Version"));
        assert!(!state.hidden_cols.contains("Size"));
        assert_eq!(state.column_sizes, sizes);

        state.ensure_loaded(
            &second.game_dir().join("mods"),
            ResourceKind::Mods,
            &second,
            Some(&global),
            &mut caches,
            None,
            None,
        );
        assert!(!state.override_columns && !state.show_images);
        assert!(!state.hidden_cols.contains("Version"));
        assert!(state.column_sizes.is_empty());

        write_column_visibility(&first, ResourceKind::Mods, None)?;
        state.ensure_loaded(
            &first.game_dir().join("mods"),
            ResourceKind::Mods,
            &first,
            Some(&global),
            &mut caches,
            None,
            None,
        );
        assert!(!state.override_columns && !state.show_images);
        assert_eq!(state.column_sizes, sizes);
        Ok(())
    }

    #[test]
    fn resource_table_rows_with_images_do_not_overlap() -> Result<()> {
        use std::io::Write;
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_owned())?;
        let fixture = store.create("Resource Row Fixture", "", "1.21.1", "grass")?;
        write_column_visibility(&fixture, ResourceKind::Mods, Some(&HashMap::from([("Image".into(), true)])))?;
        let mods_dir = fixture.game_dir().join("mods");
        fs::create_dir_all(&mods_dir)?;

        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image::ImageBuffer::from_pixel(
            4,
            4,
            image::Rgba([80, 190, 80, 255]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png)?;

        for (id, name) in [("alpha", "Alpha Mod"), ("beta", "Beta Mod"), ("gamma", "Gamma Mod")] {
            let mut jar = zip::ZipWriter::new(fs::File::create(mods_dir.join(format!("{id}.jar")))?);
            jar.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
            serde_json::to_writer(
                &mut jar,
                &serde_json::json!({
                    "schemaVersion": 1, "id": id, "name": name, "version": "1.0.0", "icon": "icon.png"
                }),
            )?;
            jar.start_file("icon.png", zip::write::SimpleFileOptions::default())?;
            jar.write_all(&png_bytes)?;
            jar.finish()?;
        }

        let ctx = Context::default();
        let mut launcher = crate::ui::Launcher::new_with_context(&ctx, store);
        let mut notes = crate::ui::instance_editor::NotesDraft::load(&launcher.store, &fixture);
        let mut page = crate::ui::instance_editor::EditPage::Mods;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1008.0, 746.0));

        let label_y = |shapes: &[egui::epaint::ClippedShape], label: &str| {
            shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text)
                        if text.pos.x > 140.0 && text.galley.job.text.trim() == label =>
                    {
                        Some(text.pos.y)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing resource row label {label}"))
        };

        let first = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, 746.0));
            });
        });
        let alpha_y = label_y(&first.shapes, "Alpha Mod");
        let beta_y = label_y(&first.shapes, "Beta Mod");
        let gamma_y = label_y(&first.shapes, "Gamma Mod");
        assert!(
            (beta_y - alpha_y - 38.0).abs() < 1.0 && (gamma_y - beta_y - 38.0).abs() < 1.0,
            "Resource rows with images must advance by 38px without cursor rewind: alpha={alpha_y}, beta={beta_y}, gamma={gamma_y}"
        );

        let click_alpha = pos2(300.0, alpha_y + 4.0);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(click_alpha),
                    egui::Event::PointerButton {
                        pos: click_alpha,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerButton {
                        pos: click_alpha,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, 746.0));
                });
            },
        );

        let third = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(pos2(300.0, beta_y + 4.0))],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, 746.0));
                });
            },
        );
        let mut row_rects: Vec<egui::Rect> = third
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(r)
                    if r.rect.left() > 140.0
                        && r.rect.width() > 300.0
                        && (r.rect.height() - 38.0).abs() < 1.0 =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect();
        row_rects.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
        row_rects.dedup_by(|a, b| (a.min.y - b.min.y).abs() < 0.5 && (a.max.y - b.max.y).abs() < 0.5);
        assert!(row_rects.len() >= 2, "Expected at least 2 painted 38px row rects, got {row_rects:?}");
        for pair in row_rects.windows(2) {
            assert!(
                pair[1].min.y >= pair[0].max.y - 0.5,
                "Resource table 38px rows overlap vertically: {:?} vs {:?}",
                pair[0],
                pair[1]
            );
        }
        Ok(())
    }

    #[test]
    fn unchanged_resource_refresh_keeps_view_and_finishes_partial_scans() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_owned())?;
        let instance = store.create("Refresh", "", "1.21.1", "grass")?;
        let kind = ResourceKind::Mods;
        let folder = kind.folder_for(&instance)?;
        fs::create_dir_all(&folder)?;
        let file = folder.join("fixture.jar");
        zip::ZipWriter::new(fs::File::create(&file)?).finish()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                launcher.editor_resources_tab(ui, &instance, kind, None, 800.0, 300.0);
            });
        });
        let key = (folder.clone(), kind);
        let page = &mut launcher.editor_page_state.resource_page;
        page.selected_paths.insert(file.clone());
        let visible = Arc::clone(&page.view_cache.as_ref().unwrap().visible_indices);
        let (tx, rx) = mpsc::channel();
        for request_id in 1..=2 {
            let tab = launcher.editor_tab_caches.resources.get_mut(&key).unwrap();
            if request_id == 2 {
                // A pending cold parse lost its only file before the worker ran.
                tab.cache = Arc::default();
                tab.has_unresolved = true;
                fs::remove_file(&file)?;
            }
            tab.in_flight_request = Some(request_id);
            spawn_resource_tab_scan(&ctx, &tx, request_id, folder.clone(), kind, None, tab);
            let Event::ResourceTabScanned { result, .. } =
                rx.recv_timeout(std::time::Duration::from_secs(10))? else { panic!("Unexpected event") };
            assert_eq!(result.as_ref().unwrap().is_none(), request_id == 1);
            // Isolate the receiver's repaint from the worker's wakeup.
            let receiver = Context::default();
            for _ in 0..3 {
                let _ = receiver.run(Default::default(), |_| {});
            }
            let mut result = Some(result);
            let output = receiver.run(Default::default(), |ctx| {
                if let Some(result) = result.take() {
                    launcher.receive_resource_tab_scanned(ctx, folder.clone(), kind, request_id, result);
                }
            });
            let delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            assert_eq!(delay.is_zero(), request_id == 2);
            let page = &launcher.editor_page_state.resource_page;
            if request_id == 1 {
                assert!(Arc::ptr_eq(&visible, &page.view_cache.as_ref().unwrap().visible_indices));
                assert!(page.selected_paths.contains(&file));
                assert_eq!(launcher.editor_tab_caches.resources[&key].last_cached_count, 1);
            } else {
                assert!(page.entries.is_empty() && page.selected_paths.is_empty());
                assert!(!launcher.editor_tab_caches.resources[&key].has_unresolved);
            }
        }
        Ok(())
    }

    #[test]
    fn resource_toggle_keeps_a_result_from_before_the_rename_out_of_the_cache() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_owned())?;
        let instance = store.create("Resource Toggle", "", "1.21.1", "grass")?;
        let kind = ResourceKind::Mods;
        let folder = kind.folder_for(&instance)?;
        fs::create_dir_all(&folder)?;
        let path = folder.join("fixture.jar");
        zip::ZipWriter::new(fs::File::create(&path)?).finish()?;
        let old_scan = scan_resources_cached(&folder, kind, None, None, None)?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                launcher.editor_resources_tab(ui, &instance, kind, None, 800.0, 300.0);
            });
        });
        let key = (folder.clone(), kind);
        launcher.editor_tab_caches.resources.get_mut(&key).unwrap().in_flight_request = Some(15);
        launcher.apply_toggle_resource(&path, false);
        launcher.receive_resource_tab_scanned(&ctx, folder, kind, 15, Ok(Some(old_scan)));
        let entries = &launcher.editor_tab_caches.resources[&key].entries;
        assert_eq!(entries[0].file_name, "fixture.jar.disabled");
        assert!(!entries[0].enabled);
        Ok(())
    }

    #[test]
    fn file_drops_apply_to_each_resource_folder_and_respect_a_disabled_editor() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().join("profile"))?;
        let instance = store.create("Resource drop fixture", "", "1.21.1", "grass")?;
        let world_datapacks = instance.game_dir().join("saves/Test/datapacks");
        let unpacked = root.path().join("Unpacked fixture");
        fs::create_dir(&unpacked)?;
        let metadata = br#"{"pack":{"description":"Fixture","pack_format":34}}"#;
        fs::write(unpacked.join("pack.mcmeta"), metadata)?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        for (kind, override_folder) in [
            (ResourceKind::Mods, None),
            (ResourceKind::CoreMods, None),
            (ResourceKind::NilMods, None),
            (ResourceKind::ResourcePacks, None),
            (ResourceKind::TexturePacks, None),
            (ResourceKind::ShaderPacks, None),
            (ResourceKind::DataPacks, None),
            (ResourceKind::DataPacks, Some(world_datapacks.as_path())),
        ] {
            let name = format!("fixture.{}.disabled", kind.extensions()[0]);
            let source = root.path().join(&name);
            fs::write(&source, b"fixture")?;
            let destination = override_folder
                .map(Path::to_path_buf)
                .unwrap_or(kind.folder_for(&instance)?);
            let installed_archive = destination.join(&name);
            let installed_pack = destination.join(unpacked.file_name().unwrap());
            for enabled in [false, true] {
                let _ = ctx.run(egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 720.0))),
                    dropped_files: [&source, &unpacked].into_iter().map(|path| egui::DroppedFile {
                        path: Some(path.to_owned()), ..Default::default()
                    }).collect(),
                    ..Default::default()
                }, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.add_enabled_ui(enabled, |ui| {
                            launcher.editor_resources_tab(ui, &instance, kind, override_folder, 850.0, 500.0);
                        });
                    });
                });
                assert_eq!(installed_archive.is_file(), enabled, "{}", installed_archive.display());
                assert_eq!(installed_pack.is_dir(), enabled && !kind.is_mod_like(), "{}", installed_pack.display());
            }
            assert_eq!(fs::read(installed_archive)?, b"fixture");
            if !kind.is_mod_like() {
                assert_eq!(fs::read(installed_pack.join("pack.mcmeta"))?, metadata);
            }
        }
        Ok(())
    }

    #[test]
    fn open_resource_tab_picks_up_an_externally_added_pack() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_owned())?;
        let instance = store.create("External pack fixture", "", "1.21.1", "grass")?;
        let kind = ResourceKind::ResourcePacks;
        let folder = kind.folder_for(&instance)?;
        let key = (folder.clone(), kind);
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let render = |launcher: &mut Launcher| {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    launcher.editor_resources_tab(ui, &instance, kind, None, 800.0, 400.0);
                });
            });
        };
        render(&mut launcher);
        assert!(launcher.editor_page_state.resource_page.entries.is_empty());

        let pack = folder.join("New Pack");
        fs::create_dir_all(&pack)?;
        fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":"New","pack_format":34}}"#)?;
        launcher.editor_tab_caches.resources.get_mut(&key).unwrap().last_checked =
            Instant::now() - RESOURCE_BG_REVALIDATE_AGE;
        render(&mut launcher);
        let deadline = Instant::now() + std::time::Duration::from_secs(3);
        while launcher.editor_page_state.resource_page.entries.is_empty() && Instant::now() < deadline {
            launcher.events(&ctx);
            thread::sleep(std::time::Duration::from_millis(10));
        }
        let entries = &launcher.editor_page_state.resource_page.entries;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].file_name, "New Pack");
        Ok(())
    }

    #[test]
    fn resource_table_loads_icons_only_for_rendered_rows() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_owned())?;
        let instance = store.create("Visible Icons", "", "1.21.1", "grass")?;
        let kind = ResourceKind::ResourcePacks;
        write_column_visibility(&instance, kind, Some(&HashMap::from([("Image".into(), true)])))?;
        let folder = kind.folder_for(&instance)?;
        for i in 0..8 {
            let pack = folder.join(format!("Pack {i}"));
            fs::create_dir_all(&pack)?;
            fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":"Fixture","pack_format":34}}"#)?;
            image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 100, 0, 255])).save(pack.join("pack.png"))?;
        }

        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 220.0));
        let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                launcher.editor_resources_tab(ui, &instance, kind, None, 800.0, 220.0);
            });
        });
        let icons = &launcher.editor_tab_caches.resource_icons;
        assert!(icons.keys().any(|key| key.base_name_lower == "pack 0"));
        assert!(!icons.keys().any(|key| key.base_name_lower == "pack 7"));
        Ok(())
    }

    #[test]
    fn switching_resource_tabs_preserves_cache_and_decoded_icons_without_rescanning() -> Result<()> {
        use std::io::Write;
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_owned())?;
        let fixture = store.create("Tab Cache Fixture", "", "1.21.1", "grass")?;
        write_column_visibility(&fixture, ResourceKind::Mods, Some(&HashMap::from([("Image".into(), true)])))?;

        let mods_dir = fixture.game_dir().join("mods");
        let rp_dir = fixture.game_dir().join("resourcepacks");
        fs::create_dir_all(&mods_dir)?;
        fs::create_dir_all(&rp_dir)?;

        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image::ImageBuffer::from_pixel(
            4,
            4,
            image::Rgba([80, 190, 80, 255]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png)?;

        {
            let mut jar = zip::ZipWriter::new(fs::File::create(mods_dir.join("alpha.jar"))?);
            jar.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
            serde_json::to_writer(
                &mut jar,
                &serde_json::json!({
                    "schemaVersion": 1, "id": "alpha", "name": "Alpha Mod", "version": "1.0.0", "icon": "icon.png"
                }),
            )?;
            jar.start_file("icon.png", zip::write::SimpleFileOptions::default())?;
            jar.write_all(&png_bytes)?;
            jar.finish()?;
        }
        {
            let mut zw = zip::ZipWriter::new(fs::File::create(rp_dir.join("pack1.zip"))?);
            zw.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())?;
            zw.write_all(br#"{"pack":{"pack_format":34,"description":"Pack 1"}}"#)?;
            zw.finish()?;
        }

        let ctx = Context::default();
        let mut launcher = crate::ui::Launcher::new_with_context(&ctx, store);
        let mut notes = crate::ui::instance_editor::NotesDraft::load(&launcher.store, &fixture);
        let mut page = crate::ui::instance_editor::EditPage::Mods;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1008.0, 746.0));
        let mut render = |launcher: &mut Launcher, page: &mut crate::ui::instance_editor::EditPage| {
            let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    assert!(launcher.edit(ui, &fixture, page, &mut notes, 746.0));
                });
            });
        };

        render(&mut launcher, &mut page);
        let mods_key = (mods_dir, ResourceKind::Mods);
        assert_eq!(launcher.editor_tab_caches.resources.get(&mods_key).unwrap().last_parsed_count, 1);
        assert_eq!(launcher.editor_tab_caches.resource_icons.len(), 1);

        page = crate::ui::instance_editor::EditPage::ResourcePacks;
        render(&mut launcher, &mut page);
        let rp_key = (rp_dir, ResourceKind::ResourcePacks);
        assert!(launcher.editor_tab_caches.resources.contains_key(&mods_key));
        assert!(launcher.editor_tab_caches.resources.contains_key(&rp_key));

        page = crate::ui::instance_editor::EditPage::Mods;
        render(&mut launcher, &mut page);
        let mods_tab = launcher.editor_tab_caches.resources.get(&mods_key).unwrap();
        assert_eq!(mods_tab.scan_count, 1);
        assert_eq!(launcher.editor_tab_caches.resource_icons.len(), 1);
        Ok(())
    }

    #[test]
    fn reopening_edit_instance_reuses_app_level_tab_and_icon_cache() -> Result<()> {
        use std::io::Write;
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_owned())?;
        let fixture = store.create("Reopen Cache Fixture", "", "1.21.1", "grass")?;
        write_column_visibility(&fixture, ResourceKind::Mods, Some(&HashMap::from([("Image".into(), true)])))?;

        let mods_dir = fixture.game_dir().join("mods");
        fs::create_dir_all(&mods_dir)?;
        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image::ImageBuffer::from_pixel(
            4,
            4,
            image::Rgba([20, 120, 220, 255]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png)?;

        let mut jar = zip::ZipWriter::new(fs::File::create(mods_dir.join("beta.jar"))?);
        jar.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
        serde_json::to_writer(
            &mut jar,
            &serde_json::json!({
                "schemaVersion": 1, "id": "beta", "name": "Beta Mod", "version": "1.0.0", "icon": "icon.png"
            }),
        )?;
        jar.start_file("icon.png", zip::write::SimpleFileOptions::default())?;
        jar.write_all(&png_bytes)?;
        jar.finish()?;

        let ctx = Context::default();
        let mut launcher = crate::ui::Launcher::new_with_context(&ctx, store);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1008.0, 746.0));
        let mods_key = (mods_dir, ResourceKind::Mods);

        let mut notes = crate::ui::instance_editor::NotesDraft::load(&launcher.store, &fixture);
        let mut page = crate::ui::instance_editor::EditPage::Mods;
        let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, 746.0));
            });
        });
        assert_eq!(launcher.editor_tab_caches.resources.get(&mods_key).unwrap().scan_count, 1);
        assert_eq!(launcher.editor_tab_caches.resources.get(&mods_key).unwrap().last_parsed_count, 1);

        // Simulate closing Edit Instance and reopening it later (memory cache retained).
        launcher.clear_editor_state();
        launcher.open_edit_log(fixture.clone());
        let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, 746.0));
            });
        });
        assert_eq!(launcher.editor_tab_caches.resources.get(&mods_key).unwrap().scan_count, 1);
        assert_eq!(launcher.editor_tab_caches.resource_icons.len(), 1);

        // Simulate fresh process memory (only disk cache present): reopening parses 0 archives.
        launcher.editor_tab_caches.resources.clear();
        launcher.clear_editor_state();
        launcher.open_edit_log(fixture.clone());
        let _ = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, 746.0));
            });
        });
        let disk_hit = launcher.editor_tab_caches.resources.get(&mods_key).unwrap();
        assert_eq!(disk_hit.last_parsed_count, 0);
        assert_eq!(disk_hit.last_cached_count, 1);
        Ok(())
    }

    #[test]
    fn check_for_updates_widebar_popup_renders_single_line_borderless_qt_menu() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = crate::instances::Store::new(root.path().to_owned())?;
        let fixture = store.create("Popup Menu Parity", "", "1.21.1", "grass")?;
        let mods_dir = fixture.game_dir().join("mods");
        fs::create_dir_all(&mods_dir)?;
        let mut jar = zip::ZipWriter::new(fs::File::create(mods_dir.join("alpha.jar"))?);
        jar.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())?;
        serde_json::to_writer(
            &mut jar,
            &serde_json::json!({
                "schemaVersion": 1,
                "id": "alpha",
                "name": "Alpha Mod",
                "version": "1.0.0"
            }),
        )?;
        jar.finish()?;

        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1008.0, 746.0));
        let mut notes = super::super::NotesDraft::load(&launcher.store, &fixture);
        let mut page = super::super::EditPage::Mods;

        let mut run_frame = |events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                        assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, 746.0));
                    });
                },
            )
        };

        fn collect_texts<'a>(
            shape: &'a egui::Shape,
            clip: egui::Rect,
            out: &mut Vec<(egui::Rect, egui::Rect, &'a egui::epaint::TextShape)>,
        ) {
            match shape {
                egui::Shape::Text(text) => {
                    out.push((text.galley.rect.translate(text.pos.to_vec2()), clip, text));
                }
                egui::Shape::Vec(children) => {
                    for child in children {
                        collect_texts(child, clip, out);
                    }
                }
                _ => {}
            }
        }

        fn collect_rects<'a>(
            shape: &'a egui::Shape,
            out: &mut Vec<&'a egui::epaint::RectShape>,
        ) {
            match shape {
                egui::Shape::Rect(rect) => out.push(rect),
                egui::Shape::Vec(children) => {
                    for child in children {
                        collect_rects(child, out);
                    }
                }
                _ => {}
            }
        }

        fn collect_meshes_and_paths(
            shape: &egui::Shape,
            out: &mut Vec<egui::Rect>,
        ) {
            match shape {
                egui::Shape::Mesh(mesh) => out.push(mesh.calc_bounds()),
                egui::Shape::Path(path) => out.push(path.visual_bounding_rect()),
                egui::Shape::Vec(children) => {
                    for child in children {
                        collect_meshes_and_paths(child, out);
                    }
                }
                _ => {}
            }
        }

        let first = run_frame(Vec::new());
        let mut texts = Vec::new();
        for clipped in &first.shapes {
            collect_texts(&clipped.shape, clipped.clip_rect, &mut texts);
        }
        let check_btn_text = texts
            .iter()
            .find(|(rect, _, text)| {
                rect.left() > 140.0 && text.galley.job.text.trim() == "Check for Updates"
            })
            .expect("Missing WideBar Check for Updates button label")
            .0;

        let mut arrow_bounds = Vec::new();
        for clipped in &first.shapes {
            collect_meshes_and_paths(&clipped.shape, &mut arrow_bounds);
        }
        let arrow_pos = arrow_bounds
            .into_iter()
            .find(|r| {
                r.left() >= check_btn_text.right() - 2.0
                    && r.width() <= 24.0
                    && (r.center().y - check_btn_text.center().y).abs() <= 10.0
            })
            .expect("Missing Check for Updates dropdown arrow shape")
            .center();

        let click = |pos| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };

        let _ = run_frame(click(arrow_pos));
        let _ = run_frame(Vec::new());
        let open_out = run_frame(Vec::new());

        let mut open_texts = Vec::new();
        let mut open_rects = Vec::new();
        for clipped in &open_out.shapes {
            collect_texts(&clipped.shape, clipped.clip_rect, &mut open_texts);
            collect_rects(&clipped.shape, &mut open_rects);
        }

        let expected_items = [
            "Check for Updates",
            "Check for Updates (Release only)",
            "Check for Updates (Release and Beta)",
            "Check for Updates (Release, Beta and Alpha)",
            "Verify Dependencies",
            "Reset Update Metadata",
        ];

        let mut item_rects = Vec::new();
        for label in expected_items {
            let (rect, clip, text) = open_texts
                .iter()
                .find(|(rect, _, text)| {
                    rect.top() > check_btn_text.bottom() && text.galley.job.text.trim() == label
                })
                .copied()
                .unwrap_or_else(|| {
                    let dump: Vec<_> = open_texts
                        .iter()
                        .filter(|(rect, _, _)| rect.top() > check_btn_text.bottom() - 40.0)
                        .map(|(rect, clip, text)| (text.galley.job.text.clone(), *rect, *clip))
                        .collect();
                    panic!("Missing popup item `{label}`; nearby texts: {dump:#?}");
                });
            assert_eq!(
                text.galley.rows.len(),
                1,
                "Popup item `{label}` must stay on a single line, got {} rows",
                text.galley.rows.len()
            );
            assert!(
                rect.left() >= screen.left()
                    && rect.right() <= screen.right()
                    && rect.bottom() <= screen.bottom(),
                "Popup item `{label}` {rect:?} must fit inside screen {screen:?}"
            );
            assert!(
                rect.right() <= clip.right() + 0.5 && rect.left() >= clip.left() - 0.5,
                "Popup item `{label}` {rect:?} clipped by {clip:?}"
            );
            item_rects.push((label, rect));
        }

        let longest_item_rect = item_rects
            .iter()
            .find(|(label, _)| *label == "Check for Updates (Release, Beta and Alpha)")
            .expect("Missing longest update item")
            .1;

        let popup_frame = open_rects
            .iter()
            .filter(|r| {
                r.rect.top() > check_btn_text.bottom()
                    && r.rect.contains(longest_item_rect.center())
                    && r.rect.width() > longest_item_rect.width()
                    && r.rect.height() >= 120.0
            })
            .min_by(|a, b| a.rect.area().total_cmp(&b.rect.area()))
            .expect("Missing popup menu container frame");

        assert!(
            popup_frame.rect.width() > 220.0
                && popup_frame.rect.right() <= screen.right(),
            "Popup frame {:?} must widen beyond WideBar button and stay on screen",
            popup_frame.rect
        );

        let bordered_inner_items: Vec<_> = open_rects
            .iter()
            .filter(|r| {
                r.rect.height() < popup_frame.rect.height() - 10.0
                    && popup_frame.rect.contains(r.rect.center())
                    && r.rect.width() > 40.0
                    && r.rect.height() >= 14.0
                    && r.stroke.width > 0.0
            })
            .map(|r| r.rect)
            .collect();
        assert!(
            bordered_inner_items.is_empty(),
            "Qt popup menu items must remain borderless (especially disabled Reset Update Metadata): {bordered_inner_items:?}"
        );

        // Clicking disabled "Reset Update Metadata" keeps the popup open.
        let reset_pos = item_rects
            .iter()
            .find(|(label, _)| *label == "Reset Update Metadata")
            .expect("Missing Reset Update Metadata")
            .1
            .center();
        let _ = run_frame(click(reset_pos));
        let still_open = run_frame(Vec::new());
        let mut still_texts = Vec::new();
        for clipped in &still_open.shapes {
            collect_texts(&clipped.shape, clipped.clip_rect, &mut still_texts);
        }
        assert!(
            still_texts.iter().any(|(rect, _, text)| {
                rect.top() > check_btn_text.bottom()
                    && text.galley.job.text.trim() == "Check for Updates (Release only)"
            }),
            "Clicking disabled menu item must keep popup open"
        );

        // Clicking an enabled menu item closes the popup immediately.
        let release_only_pos = item_rects
            .iter()
            .find(|(label, _)| *label == "Check for Updates (Release only)")
            .expect("Missing Release only item")
            .1
            .center();
        let _ = run_frame(click(release_only_pos));
        let after_click = run_frame(Vec::new());
        let mut after_texts = Vec::new();
        for clipped in &after_click.shapes {
            collect_texts(&clipped.shape, clipped.clip_rect, &mut after_texts);
        }
        assert!(
            !after_texts.iter().any(|(rect, _, text)| {
                rect.top() > check_btn_text.bottom()
                    && text.galley.job.text.trim() == "Check for Updates (Release only)"
            }),
            "Clicking enabled menu item must close popup menu"
        );

        Ok(())
    }

    #[test]
    fn resource_packs_default_columns_fit_without_clipping_and_show_provider() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = crate::Store::new(dir.path().to_owned())?;
        let instance = store.create("ResourceColumns", "", "1.21.1", "grass")?;
        let rp_dir = instance.game_dir().join("resourcepacks");
        std::fs::create_dir_all(&rp_dir)?;
        std::fs::write(rp_dir.join("faithful.zip"), b"pack")?;

        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.preferences.theme_name = "windows11".into();
        launcher.apply_theme(&ctx);

        // Right content pane width inside an 800pt window (~800 - 140 left nav = 660pt),
        // leaving ~528pt for the resource table next to WideBar.
        let panel_w = 660.0;
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(panel_w, 420.0));
        let mut render = || {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            launcher.editor_resources_tab(
                                ui,
                                &instance,
                                ResourceKind::ResourcePacks,
                                None,
                                panel_w,
                                420.0,
                            );
                        });
                },
            )
        };
        let _ = render();
        let out = render();

        let table_box = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(r) if r.rect.width() > 300.0 && r.rect.height() > 160.0 => {
                    Some(r.rect)
                }
                _ => None,
            })
            .max_by(|a, b| (a.width() * a.height()).total_cmp(&(b.width() * b.height())))
            .expect("Missing resource table box");

        let mut header_texts = Vec::new();
        for clipped in &out.shapes {
            if let egui::Shape::Text(t) = &clipped.shape {
                let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                if rect.top() >= table_box.top() - 1.0 && rect.bottom() <= table_box.top() + 28.0 {
                    header_texts.push((rect, clipped.clip_rect, t.galley.job.text.clone()));
                }
            }
        }

        for expected in ["Name", "Version", "Pack Format", "Last Modified", "Provider"] {
            let (rect, clip, _) = header_texts
                .iter()
                .find(|(_, _, text)| text.trim() == expected)
                .unwrap_or_else(|| {
                    panic!(
                        "Expected ResourcePacks column `{expected}` within {panel_w}pt; saw {:?}",
                        header_texts.iter().map(|h| &h.2).collect::<Vec<_>>()
                    )
                });
            assert!(
                rect.right() <= table_box.right() + 0.5 && clip.right() <= table_box.right() + 0.5,
                "Column `{expected}` clipped or overflowed: rect={rect:?}, clip={clip:?}, table={table_box:?}"
            );
        }

        Ok(())
    }
}
