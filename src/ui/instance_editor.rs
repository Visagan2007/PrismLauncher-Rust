use crate::ui::localization::tr;
use super::*;

mod launcher_logs;
mod log;
mod notes;
mod other_logs;
mod resources;
mod screenshots;
mod servers;
mod settings;
mod version;
mod worlds;

pub(super) use launcher_logs::LauncherLogsDraft;
#[cfg(any(test, not(target_os = "macos")))]
pub(super) use settings::available_memory_mib;
pub(super) use settings::total_memory_mib;

#[derive(Default)]
pub(super) struct EditInstanceState {
    pub(super) confirm_log_upload: Option<log::PendingLogUpload>,
    pub(super) log_upload_result: Option<(String, String, MessageBoxState)>,
    live_log_layout: log::LogViewLayout,
    other_log_layout: log::LogViewLayout,
    pub(super) screenshots_upload_active: bool,
    pub(super) version_page: version::VersionPageState,
    pub(super) resource_page: resources::ResourcesPageState,
    pub(super) worlds_page: worlds::WorldsPageState,
    pub(super) servers_page: servers::ServersPageState,
    pub(super) screenshots_page: screenshots::ScreenshotsPageState,
    pub(super) settings_page: settings::SettingsPageState,
    pub(super) window_icon: Option<Arc<egui::IconData>>,
    was_running: bool,
    last_page: Option<EditPage>,
}

#[derive(Clone)]
pub(super) struct NotesDraft {
    pub(super) saved: String,
    pub(super) text: String,
    pub(super) load_error: Option<String>,
}

impl NotesDraft {
    pub(super) fn load(store: &Store, instance: &Instance) -> Self {
        match store.notes(instance) {
            Ok(text) => Self { saved: text.clone(), text, load_error: None },
            Err(error) => Self {
                saved: String::new(),
                text: String::new(),
                load_error: Some(format!("{error:#}")),
            },
        }
    }

    pub(super) fn dirty(&self) -> bool {
        self.text != self.saved
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum EditPage {
    Log,
    Version,
    ManagedPack,
    Mods,
    CoreMods,
    NilMods,
    ResourcePacks,
    DataPacks,
    TexturePacks,
    ShaderPacks,
    Notes,
    Worlds,
    Servers,
    Screenshots,
    Settings,
    OtherLogs,
}

#[derive(Clone, Copy, Debug)]
struct InstancePageTraits {
    has_forge: bool,
    mc_pre_1_6: bool,
    has_nilmods_dir: bool,
    global_data_packs: bool,
    has_texturepacks_trait: bool,
    has_no_texturepacks_trait: bool,
    unresolved_pack_traits: bool,
}

impl InstancePageTraits {
    fn inspect_cached(instance: &Instance, caches: &mut state::EditorTabCaches) -> Self {
        let mmc_pack_stamp = state::file_stamp_parts(&instance.path.join("mmc-pack.json"));
        let instance_cfg_stamp = state::file_stamp_parts(&instance.path.join("instance.cfg"));
        let patches_stamp = state::patches_dir_stamp(&instance.path.join("patches"));
        let has_nilmods_dir = instance.game_dir().join("nilmods").is_dir();
        let cache = caches.instance_tabs(&instance.path);
        if let Some(cached) = &cache.traits
            && cached.mmc_pack_stamp == mmc_pack_stamp
            && cached.instance_cfg_stamp == instance_cfg_stamp
            && cached.patches_stamp == patches_stamp
            && cached.has_nilmods_dir == has_nilmods_dir
        {
            return Self {
                has_forge: cached.has_forge,
                mc_pre_1_6: cached.mc_pre_1_6,
                has_nilmods_dir: cached.has_nilmods_dir,
                global_data_packs: cached.global_data_packs,
                has_texturepacks_trait: cached.has_texturepacks_trait,
                has_no_texturepacks_trait: cached.has_no_texturepacks_trait,
                unresolved_pack_traits: cached.unresolved_pack_traits,
            };
        }
        let inspected = Self::inspect(instance);
        cache.traits = Some(state::CachedInstanceTraitsEntry {
            mmc_pack_stamp,
            instance_cfg_stamp,
            patches_stamp,
            has_nilmods_dir: inspected.has_nilmods_dir,
            has_forge: inspected.has_forge,
            mc_pre_1_6: inspected.mc_pre_1_6,
            global_data_packs: inspected.global_data_packs,
            has_texturepacks_trait: inspected.has_texturepacks_trait,
            has_no_texturepacks_trait: inspected.has_no_texturepacks_trait,
            unresolved_pack_traits: inspected.unresolved_pack_traits,
        });
        inspected
    }

    fn inspect(instance: &Instance) -> Self {
        let mut has_forge = false;
        let mut mc_pre_1_6 = false;
        let mut has_texturepacks_trait = false;
        let mut has_no_texturepacks_trait = false;
        let mut unresolved_pack_traits = false;
        let mut minecraft_traits_resolved = false;
        let patches_dir = instance.path.join("patches");
        if let Ok(raw) = fs::read_to_string(instance.path.join("mmc-pack.json"))
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
            && let Some(components) = val.get("components").and_then(|v| v.as_array())
        {
            for comp in components {
                let Some(uid) = comp["uid"].as_str() else {
                    continue;
                };
                if comp["disabled"].as_bool() == Some(true) {
                    continue;
                }
                has_forge |= uid == "net.minecraftforge";
                let version = comp["version"].as_str().or_else(|| comp["cachedVersion"].as_str()).unwrap_or_default();
                let patch = crate::instances::components::read_component_patch(&patches_dir, uid);
                let cached_traits = (patch.is_none() && comp["cachedTraits"]["version"].as_str() == Some(version))
                    .then(|| comp["cachedTraits"]["values"].as_array()).flatten();
                unresolved_pack_traits |= cached_traits.is_none() && !version.is_empty() && patch.is_none();
                if uid == "net.minecraft" {
                    minecraft_traits_resolved = cached_traits.is_some()
                        || patch.as_ref().is_some_and(|value| value["+traits"].as_array().is_some());
                    let release = patch
                        .as_ref()
                        .and_then(|patch| patch["releaseTime"].as_str())
                        .and_then(|time| time.parse::<jiff::Timestamp>().ok());
                    // Upstream legacyCutoffDate: 2013-06-25 15:08:56 +02:00.
                    mc_pre_1_6 = release.map_or_else(
                        || is_legacy_pre_1_6_mc(version),
                        |release| release.as_second() < 1_372_165_736,
                    );
                }
                for name in cached_traits.into_iter().flatten().filter_map(serde_json::Value::as_str) {
                    has_texturepacks_trait |= name == "texturepacks";
                    has_no_texturepacks_trait |= name == "no-texturepacks";
                }
                for source in std::iter::once(comp).chain(patch.as_ref()) {
                    if let Some(traits) = source["+traits"].as_array() {
                        for name in traits.iter().filter_map(|entry| entry.as_str()) {
                            has_texturepacks_trait |= name.trim() == "texturepacks";
                            has_no_texturepacks_trait |= name.trim() == "no-texturepacks";
                        }
                    }
                }
            }
        }
        has_texturepacks_trait |= mc_pre_1_6 && !minecraft_traits_resolved;
        let global_data_packs =
            crate::instances::config_overrides::InstanceAllSettings::read_from_instance(instance)
                .is_ok_and(|settings| settings.global_datapacks_enabled);
        let has_nilmods_dir = instance.game_dir().join("nilmods").is_dir();

        Self {
            has_forge,
            mc_pre_1_6,
            has_nilmods_dir,
            global_data_packs,
            has_texturepacks_trait,
            has_no_texturepacks_trait,
            unresolved_pack_traits,
        }
    }
}

fn is_legacy_pre_1_6_mc(ver: &str) -> bool {
    let v = ver.trim();
    if v.starts_with('b') || v.starts_with('a') || v.starts_with('c') || v.starts_with("inf") || v.starts_with("rd-") {
        return true;
    }
    matches!(
        v.split('.').take(2).collect::<Vec<_>>().as_slice(),
        ["1", "0" | "1" | "2" | "3" | "4" | "5"]
    )
}

impl EditPage {
    pub(super) const ALL: [EditPage; 16] = [
        EditPage::Log,
        EditPage::Version,
        EditPage::ManagedPack,
        EditPage::Mods,
        EditPage::CoreMods,
        EditPage::NilMods,
        EditPage::ResourcePacks,
        EditPage::DataPacks,
        EditPage::TexturePacks,
        EditPage::ShaderPacks,
        EditPage::Notes,
        EditPage::Worlds,
        EditPage::Servers,
        EditPage::Screenshots,
        EditPage::Settings,
        EditPage::OtherLogs,
    ];

    fn display_name(self, managed: Option<&ManagedPackEditor>) -> &'static str {
        match self {
            EditPage::Log => "Minecraft Log",
            EditPage::Version => "Version",
            EditPage::ManagedPack => match managed.map(|m| m.provider()) {
                Some("flame") => "CurseForge",
                _ => "Modrinth",
            },
            EditPage::Mods => "Mods",
            EditPage::CoreMods => "Core Mods",
            EditPage::NilMods => "Nilmods",
            EditPage::ResourcePacks => "Resource Packs",
            EditPage::DataPacks => "Data Packs",
            EditPage::TexturePacks => "Texture Packs",
            EditPage::ShaderPacks => "Shader Packs",
            EditPage::Notes => "Notes",
            EditPage::Worlds => "Worlds",
            EditPage::Servers => "Servers",
            EditPage::Screenshots => "Screenshots",
            EditPage::Settings => "Settings",
            EditPage::OtherLogs => "Other Logs",
        }
    }

    fn icon_key(self, managed: Option<&ManagedPackEditor>) -> &'static str {
        match self {
            EditPage::Log | EditPage::OtherLogs => "log",
            EditPage::Version => "star",
            EditPage::ManagedPack => match managed.map(|m| m.provider()) {
                Some("flame") => "flame",
                _ => "modrinth",
            },
            EditPage::Mods => "loadermods",
            EditPage::CoreMods | EditPage::NilMods => "coremods",
            EditPage::ResourcePacks | EditPage::TexturePacks => "resourcepacks",
            EditPage::DataPacks => "datapacks",
            EditPage::ShaderPacks => "shaderpacks",
            EditPage::Notes => "notes",
            EditPage::Worlds => "worlds",
            EditPage::Servers => "server",
            EditPage::Screenshots => "screenshots",
            EditPage::Settings => "instance-settings",
        }
    }

    fn help_page(self, managed: Option<&ManagedPackEditor>) -> &'static str {
        match self {
            EditPage::Log => "Minecraft-Logs",
            EditPage::Version => "Instance-Version",
            EditPage::ManagedPack => match managed.map(|m| m.provider()) {
                Some("flame") => "curseforge-managed-pack",
                Some("modrinth") => "modrinth-managed-pack",
                _ => "",
            },
            EditPage::Mods => "Loader-mods",
            EditPage::CoreMods => "Core-mods",
            EditPage::NilMods => "Nilmods",
            EditPage::ResourcePacks => "Resource-packs",
            EditPage::DataPacks => "Data-packs",
            EditPage::TexturePacks => "Texture-packs",
            EditPage::ShaderPacks => "shader-packs",
            EditPage::Notes => "Notes",
            EditPage::Worlds => "Worlds",
            EditPage::Servers => "Servers-management",
            EditPage::Screenshots => "Screenshots-management",
            EditPage::Settings => "Instance-settings",
            EditPage::OtherLogs => "Other-Logs",
        }
    }

    fn resource_kind(self) -> Option<crate::instances::resources::ResourceKind> {
        use crate::instances::resources::ResourceKind;
        match self {
            EditPage::Mods => Some(ResourceKind::Mods),
            EditPage::CoreMods => Some(ResourceKind::CoreMods),
            EditPage::NilMods => Some(ResourceKind::NilMods),
            EditPage::ResourcePacks => Some(ResourceKind::ResourcePacks),
            EditPage::DataPacks => Some(ResourceKind::DataPacks),
            EditPage::TexturePacks => Some(ResourceKind::TexturePacks),
            EditPage::ShaderPacks => Some(ResourceKind::ShaderPacks),
            _ => None,
        }
    }

    fn should_display(self, traits: &InstancePageTraits, has_managed_pack: bool) -> bool {
        match self {
            EditPage::ManagedPack => has_managed_pack,
            EditPage::CoreMods => traits.has_forge && traits.mc_pre_1_6,
            EditPage::NilMods => traits.has_nilmods_dir,
            EditPage::DataPacks => traits.global_data_packs,
            EditPage::TexturePacks => traits.has_texturepacks_trait,
            EditPage::ResourcePacks => !traits.has_texturepacks_trait && !traits.has_no_texturepacks_trait,
            _ => true,
        }
    }
}

pub(super) fn compute_page_container_heights(body_height: f32, header_used: f32) -> (f32, f32, f32) {
    let container_height = body_height.max(364.0);
    let footer_block_h = 38.0;
    let page_height = (container_height - header_used - footer_block_h).max(160.0);
    (container_height, footer_block_h, page_height)
}

impl Launcher {
    pub(super) fn finish_edit_instance_close(&mut self, instance: &Instance, notes: &mut NotesDraft) -> bool {
        if self.editor_page_state.screenshots_upload_active {
            self.flash = "Wait for the screenshot upload to finish before closing.".into();
            return false;
        }
        (!notes.dirty() || self.save_notes(instance, notes)) && self.save_edit_page_settings()
    }

    fn trigger_edit_kill(&mut self, _ctx: &Context, instance: &Instance, notes: &mut NotesDraft) {
        if notes.dirty() {
            let _ = self.save_notes(instance, notes);
        }
        let _ = self.save_edit_page_settings();
        self.ask_to_kill_instance(Some(instance.id.clone()));
    }

    pub(super) fn save_edit_page_settings(&mut self) -> bool {
        if !self.editor_page_state.servers_page.flush_pending() {
            let message = self.editor_page_state.servers_page.save_error().unwrap_or("Could not save servers.dat.");
            self.show_error(anyhow::anyhow!("{message}"));
            return false;
        }
        if let Some(err) = self
            .editor_page_state
            .settings_page
            .flush_pending(&self.store)
        {
            self.show_error(err);
            return false;
        }
        true
    }

    pub(super) fn edit(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        page: &mut EditPage,
        notes: &mut NotesDraft,
        body_height: f32,
    ) -> bool {
        if !instance.path.is_dir() {
            return false;
        }
        let running = self.is_instance_running(instance);
        if running {
            ui.ctx().request_repaint_after(EDITOR_REPAINT_INTERVAL);
        }
        if running && !self.editor_page_state.was_running
            && (!notes.dirty() || self.save_notes(instance, notes))
        {
            *page = EditPage::Log;
        }
        self.editor_page_state.was_running = running;
        let traits = InstancePageTraits::inspect_cached(instance, &mut self.editor_tab_caches);
        if !cfg!(test) && traits.unresolved_pack_traits
            && self.editor_page_state.version_page.deps_sync_attempted.as_deref() != Some(&instance.path)
            && !ui.is_sizing_pass()
        {
            self.spawn_deps_sync(ui.ctx(), instance, false);
        }
        let has_managed = self.managed_pack.is_some();
        if !page.should_display(&traits, has_managed) {
            *page = EditPage::Log;
        }

        let (highlight_bg, highlight_fg) = self.active_theme.highlight_colors();
        let base_bg = self.active_theme.active.base;
        let win11_sidebar = self.active_theme.uses_windows11_controls();
        let sidebar_bg = if win11_sidebar {
            self.active_theme.active.window
        } else {
            base_bg
        };
        let divider_color = self.active_theme.separator_color();
        let container_height = body_height.max(364.0);
        let mut close_dialog = false;

        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), container_height),
            Layout::left_to_right(Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let min_sidebar_width = if win11_sidebar { 138.0 } else { 124.0 };
                let label_inset = if win11_sidebar || cfg!(target_os = "linux") { 45.0 } else { 38.0 };
                let page_row_height = if win11_sidebar { 38.0 } else { 32.0 };
                let sidebar_height = (container_height - 8.0).max(356.0);
                let navigation_font = widgets::page_navigation_font(ui);
                let visible: Vec<_> = EditPage::ALL.into_iter()
                    .filter(|section| section.should_display(&traits, has_managed))
                    .collect();
                let row_spacing = if win11_sidebar { 1.0 } else { 0.0 };
                let rows_height = visible.len() as f32 * page_row_height
                    + visible.len().saturating_sub(1) as f32 * row_spacing;
                let scroll = &ui.spacing().scroll;
                let scrollbar_width = if rows_height > sidebar_height {
                    scroll.bar_width + scroll.bar_inner_margin + scroll.bar_outer_margin
                } else {
                    0.0
                };
                let content_width = visible.iter()
                    .map(|section| ui.painter().layout_no_wrap(tr(section.display_name(self.managed_pack.as_ref())).into_owned(), navigation_font.clone(), Color32::WHITE).size().x + label_inset)
                    .fold(min_sidebar_width, f32::max);
                let page_list_width = (content_width + scrollbar_width)
                    .min((ui.available_width() * 0.45).max(min_sidebar_width));

                ui.allocate_ui_with_layout(
                    vec2(page_list_width, container_height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(page_list_width);
                        ui.set_max_width(page_list_width);
                        ui.set_min_height(container_height);
                        ui.set_max_height(container_height);
                        let bg_rect = egui::Rect::from_min_size(
                            ui.cursor().min,
                            vec2(page_list_width, container_height),
                        );
                        ui.painter().rect_filled(bg_rect, 0.0, sidebar_bg);
                        ui.painter().vline(
                            bg_rect.right() - 0.5,
                            bg_rect.top()..=bg_rect.bottom(),
                            Stroke::new(1.0_f32, divider_color),
                        );
                        if win11_sidebar { ui.add_space(4.0); }

                        let ctx = ui.ctx().clone();
                        let pages = ui.make_persistent_id("instance_editor_accessibility_pages");
                        crate::ui::accessibility::container(&ctx, pages, egui::accesskit::Role::TabList, &tr("Instance pages"));
                        ctx.with_accessibility_parent(pages, || egui::ScrollArea::vertical()
                            .id_salt("editor_sidebar_scroll")
                            .auto_shrink([false, false])
                            .max_height(sidebar_height)
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = row_spacing;
                                let row_width = (ui.available_width().min(page_list_width - scrollbar_width) - 2.0).max(0.0);
                                let mut requested = None;
                                for (index, &section) in visible.iter().enumerate() {
                                    let is_selected = *page == section;
                                    let (_, rect) = ui.allocate_space(vec2(row_width, page_row_height));
                                    let id = ui.make_persistent_id(("editor-page", section as usize));
                                    let resp = ui.interact(rect, id, Sense::click());
                                    let label = tr(section.display_name(self.managed_pack.as_ref()));
                                    let label = label.as_ref();
                                    crate::ui::accessibility::selectable(&resp, egui::accesskit::Role::Tab, label, is_selected);
                                    if resp.clicked() {
                                        resp.request_focus();
                                        requested = Some(section);
                                    }
                                    if resp.has_focus() && !ui.ctx().memory(|memory| memory.any_popup_open()) {
                                        ui.memory_mut(|memory| memory.set_focus_lock_filter(resp.id, egui::EventFilter {
                                            vertical_arrows: true, ..Default::default()
                                        }));
                                        let next = ui.input_mut(|input| {
                                            let key = |input: &mut egui::InputState, key| {
                                                input.consume_key(egui::Modifiers::NONE, key)
                                            };
                                            if key(input, egui::Key::ArrowUp) {
                                                Some(index.saturating_sub(1))
                                            } else if key(input, egui::Key::ArrowDown) {
                                                Some((index + 1).min(visible.len() - 1))
                                            } else if key(input, egui::Key::Home) {
                                                Some(0)
                                            } else if key(input, egui::Key::End) {
                                                Some(visible.len() - 1)
                                            } else {
                                                None
                                            }
                                        });
                                        if let Some(next) = next {
                                            requested = Some(visible[next]);
                                        }
                                    }
                                    let pill = if win11_sidebar { rect.shrink2(vec2(5.0, 2.0)) } else { rect };
                                    let painter = ui.painter().with_clip_rect(rect);
                                    if win11_sidebar {
                                        let accent = self.editor_accent_colors(ui.visuals()).2;
                                        if is_selected {
                                            painter.rect_filled(
                                                pill,
                                                4.0,
                                                self.active_theme.button_hover_fill(),
                                            );
                                            let bar = egui::Rect::from_center_size(
                                                pos2(pill.left() + 1.5, pill.center().y),
                                                vec2(3.0, 18.0),
                                            );
                                            painter.rect_filled(bar, 1.5, accent);
                                        } else if resp.hovered() {
                                            painter.rect_filled(
                                                pill,
                                                4.0,
                                                self.active_theme.hover_fill(),
                                            );
                                        }
                                    } else if is_selected {
                                        painter.rect_filled(pill, 0.0, highlight_bg);
                                    } else if resp.hovered() {
                                        painter.rect_filled(
                                            pill,
                                            0.0,
                                            ui.visuals().widgets.hovered.bg_fill,
                                        );
                                    }
                                    let icon_size = if win11_sidebar { 22.0 } else { 24.0 };
                                    let icon_rect = egui::Rect::from_min_size(
                                        pos2(
                                            pill.left() + if win11_sidebar { 8.0 } else { 6.0 },
                                            pill.center().y - icon_size * 0.5,
                                        ),
                                        vec2(icon_size, icon_size),
                                    );
                                    if section == EditPage::Version {
                                        let mut child = ui.new_child(
                                            egui::UiBuilder::new().max_rect(icon_rect),
                                        );
                                        child.set_clip_rect(ui.clip_rect().intersect(icon_rect));
                                        self.artwork.instance_icon(
                                            &mut child,
                                            &self.store.root,
                                            &instance.icon,
                                            icon_size,
                                        );
                                    } else if let Some(texture) = self
                                        .artwork
                                        .glyphs
                                        .get(section.icon_key(self.managed_pack.as_ref()))
                                    {
                                        painter.image(
                                            texture.id(),
                                            icon_rect,
                                            egui::Rect::from_min_max(
                                                Pos2::ZERO,
                                                pos2(1.0, 1.0),
                                            ),
                                            Color32::WHITE,
                                        );
                                    }
                                    let text_color = if is_selected && !win11_sidebar {
                                        highlight_fg
                                    } else if is_selected {
                                        Color32::from_gray(244)
                                    } else {
                                        ui.visuals().text_color()
                                    };
                                    painter.text(
                                        pos2(pill.left() + if win11_sidebar { 36.0 } else { 34.0 }, pill.center().y),
                                        Align2::LEFT_CENTER,
                                        label,
                                        navigation_font.clone(),
                                        text_color,
                                    );
                                    if resp.has_focus() {
                                        painter.rect_stroke(pill, 4.0, ui.visuals().selection.stroke, egui::StrokeKind::Inside);
                                        if resp.gained_focus() {
                                            resp.scroll_to_me(None);
                                        }
                                    }
                                }
                                if let Some(section) = requested
                                    && *page != section
                                    && (!notes.dirty() || self.save_notes(instance, notes))
                                    && self.save_edit_page_settings()
                                {
                                    *page = section;
                                    let id = ui.make_persistent_id(("editor-page", section as usize));
                                    ui.memory_mut(|memory| memory.request_focus(id));
                                }
                            }));
                    },
                );

                ui.add_space(if cfg!(target_os = "linux") { 6.0 } else { 8.0 });
                let right_width = (ui.available_width() - 6.0).max(240.0);
                let content_w = right_width;
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.set_width(right_width);
                    ui.set_max_width(right_width);
                    let right_top = ui.cursor().top();
                    ui.add_space(6.0);
                    let base_title = page.display_name(self.managed_pack.as_ref());
                    let heading_title: std::borrow::Cow<'_, str> =
                        if let Some(kind) = page.resource_kind() {
                            match self.prepare_resource_counts(ui.ctx(), instance, kind, None) {
                                Ok((_, counts)) => format!("{base_title} ({counts})").into(),
                                Err(_) => base_title.into(),
                            }
                        } else {
                            base_title.into()
                        };
                    #[cfg(target_os = "linux")]
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        widgets::page_heading_label(ui, heading_title.as_ref());
                    });
                    #[cfg(not(target_os = "linux"))]
                    widgets::page_heading_label(ui, heading_title.as_ref());
                    ui.add_space(6.0);

                    let header_used = (ui.cursor().top() - right_top).max(28.0);
                    let (_, _, page_height) =
                        compute_page_container_heights(container_height, header_used);
                    ui.allocate_ui_with_layout(
                        vec2(content_w, page_height),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_min_height(page_height);
                            ui.set_max_height(page_height);
                            ui.set_width(content_w);
                            ui.set_max_width(content_w);
                            ui.shrink_clip_rect(ui.max_rect());
                            ui.spacing_mut().item_spacing.y = 4.0;
                            let opened = self.editor_page_state.last_page.replace(*page) != Some(*page);
                            match page {
                                EditPage::Log => {
                                    self.editor_log_tab(ui, instance, content_w, page_height);
                                }
                                EditPage::Notes => {
                                    self.editor_notes_tab(ui, instance, notes, content_w, page_height);
                                }
                                EditPage::OtherLogs => {
                                    self.editor_other_logs_tab(ui, instance, content_w, page_height);
                                }
                                EditPage::Version => {
                                    self.editor_version_tab(ui, instance, content_w, page_height);
                                }
                                EditPage::ManagedPack => {
                                    self.managed_pack_page_framed(ui, instance, content_w, page_height);
                                }
                                EditPage::Mods => {
                                    self.editor_resources_tab(
                                        ui,
                                        instance,
                                        crate::instances::resources::ResourceKind::Mods,
                                        None,
                                        content_w,
                                        page_height,
                                    );
                                }
                                EditPage::CoreMods => {
                                    self.editor_resources_tab(
                                        ui,
                                        instance,
                                        crate::instances::resources::ResourceKind::CoreMods,
                                        None,
                                        content_w,
                                        page_height,
                                    );
                                }
                                EditPage::NilMods => {
                                    self.editor_resources_tab(
                                        ui,
                                        instance,
                                        crate::instances::resources::ResourceKind::NilMods,
                                        None,
                                        content_w,
                                        page_height,
                                    );
                                }
                                EditPage::ResourcePacks => {
                                    self.editor_resources_tab(
                                        ui,
                                        instance,
                                        crate::instances::resources::ResourceKind::ResourcePacks,
                                        None,
                                        content_w,
                                        page_height,
                                    );
                                }
                                EditPage::DataPacks => {
                                    self.editor_resources_tab(
                                        ui,
                                        instance,
                                        crate::instances::resources::ResourceKind::DataPacks,
                                        None,
                                        content_w,
                                        page_height,
                                    );
                                }
                                EditPage::TexturePacks => {
                                    self.editor_resources_tab(
                                        ui,
                                        instance,
                                        crate::instances::resources::ResourceKind::TexturePacks,
                                        None,
                                        content_w,
                                        page_height,
                                    );
                                }
                                EditPage::ShaderPacks => {
                                    self.editor_resources_tab(
                                        ui,
                                        instance,
                                        crate::instances::resources::ResourceKind::ShaderPacks,
                                        None,
                                        content_w,
                                        page_height,
                                    );
                                }
                                EditPage::Worlds => {
                                    self.editor_worlds_tab(ui, instance, content_w, page_height);
                                }
                                EditPage::Servers => {
                                    self.editor_servers_tab(ui, instance, content_w, page_height, opened);
                                }
                                EditPage::Screenshots => {
                                    self.editor_screenshots_tab(ui, instance, content_w, page_height);
                                }
                                EditPage::Settings => {
                                    self.editor_settings_tab(ui, instance, content_w, page_height);
                                }
                            }
                        },
                    );

                    ui.add_space(6.0);
                    let parent_enabled = ui.is_enabled();
                    let is_running = self.is_instance_running(instance);
                    if parent_enabled
                        && is_running
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K))
                    {
                        self.trigger_edit_kill(ui.ctx(), instance, notes);
                    }
                    if parent_enabled
                        && !is_running
                        && !self.launch_preparation_active()
                        && !ui.ctx().memory(|memory| memory.any_popup_open())
                    {
                        let launch_mode = ui.input_mut(|input| {
                            if input.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::ALT, egui::Key::O) {
                                Some(2)
                            } else if input.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::O) {
                                Some(1)
                            } else if input.consume_key(egui::Modifiers::COMMAND, egui::Key::O) {
                                Some(0)
                            } else {
                                None
                            }
                        });
                        if let Some(mode) = launch_mode
                            && (!notes.dirty() || self.save_notes(instance, notes))
                        {
                            match mode {
                                2 => self.launch_demo(instance.clone(), None),
                                1 => self.launch_offline(ui.ctx(), instance.clone()),
                                _ => self.launch(ui.ctx(), instance.clone()),
                            }
                        }
                    }
                    ui.allocate_ui_with_layout(
                        vec2(content_w, 26.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.set_width(content_w);
                            ui.set_max_width(content_w);
                            ui.spacing_mut().button_padding = vec2(10.0, 3.0);
                            ui.spacing_mut().interact_size.y = 24.0;
                            let slug = page.help_page(self.managed_pack.as_ref());
                            if ui.add_enabled(!slug.is_empty(), egui::Button::new(tr("Help")).min_size(vec2(75.0, 24.0))).clicked() {
                                ui.ctx().open_url(egui::OpenUrl::new_tab(format!(
                                    "https://prismlauncher.org/wiki/help-pages/{slug}"
                                )));
                            }

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.spacing_mut().button_padding = vec2(10.0, 3.0);
                                ui.spacing_mut().interact_size.y = 24.0;
                                if ui
                                    .add(egui::Button::new(tr("Close")).min_size(vec2(75.0, 24.0)))
                                    .clicked()
                                {
                                    close_dialog = self.finish_edit_instance_close(instance, notes);
                                }
                                if ui
                                    .add_enabled(
                                        is_running,
                                        egui::Button::new(tr("Kill")).min_size(vec2(75.0, 24.0)),
                                    )
                                    .on_hover_text(tr("Kill the running instance (Ctrl+K)"))
                                    .clicked()
                                {
                                    self.trigger_edit_kill(ui.ctx(), instance, notes);
                                }
                                if is_running
                                    && ui
                                        .add_enabled(!self.restart_requested(&instance.id), egui::Button::new(tr("Restart")).min_size(vec2(75.0, 24.0)))
                                        .on_hover_text(tr("Restart the running instance"))
                                        .clicked()
                                {
                                    self.request_instance_restart(instance.clone());
                                }
                                if !is_running && widgets::menu_split_button(
                                    ui,
                                    "instance_window_launch",
                                    "Launch",
                                    vec2(80.0, 24.0),
                                    !self.launch_preparation_active() && !instance.version.is_empty()
                                        && !self.instance_downloads.contains(&instance.id),
                                    true,
                                    |ui| {
                                        if !notes.dirty() || self.save_notes(instance, notes) {
                                            self.launch_menu(ui, instance.clone());
                                        }
                                    },
                                ) && (!notes.dirty() || self.save_notes(instance, notes)) {
                                    self.launch(ui.ctx(), instance.clone());
                                }
                            });
                        },
                    );
                    ui.add_space(6.0);
                });
            },
        );

        let parent_enabled = ui.is_enabled();
        if let Some(mut pending) = self.editor_page_state.confirm_log_upload.take() {
            match pending.stage {
                log::LogUploadStage::ConfirmUpload => {
                    let host = paste_display_host(
                        &self.preferences.pastebin_service,
                        &self.preferences.pastebin_base_url,
                    );
                    let body = format!(
                        "You are about to upload \"{}\" to {host}.\nYou should double-check for personal information.\n\nAre you sure?",
                        pending.title
                    );
                    let spec = MessageBoxSpec::warning(
                        "confirm_log_upload_modal",
                        "Confirm Upload",
                        body,
                    )
                    .with_buttons([MessageButton::yes(), MessageButton::no()])
                    .with_default("no");
                    match show_embedded_message_modal_with_enabled(
                        ui.ctx(),
                        &mut self.artwork,
                        &self.store.root,
                        &spec,
                        &mut pending.msg_state,
                        parent_enabled,
                    ) {
                        MessageBoxResult::Pending => {
                            self.editor_page_state.confirm_log_upload = Some(pending);
                        }
                        MessageBoxResult::Triggered("yes") => {
                            let line_count = pending.text.matches('\n').count();
                            if self.preferences.pastebin_service == "mclo.gs"
                                && line_count > log::MAX_MCLOGS_LINES
                            {
                                pending.stage = log::LogUploadStage::ConfirmTruncation { line_count };
                                pending.msg_state = MessageBoxState::default();
                                self.editor_page_state.confirm_log_upload = Some(pending);
                            } else {
                                self.start_log_upload(ui.ctx(), pending);
                            }
                        }
                        MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {
                            if pending.is_live_log
                                && self.log_instance.as_ref() == Some(&pending.instance_id)
                            {
                                self.append_editor_log_line("Log upload canceled".into());
                            }
                        }
                    }
                }
                log::LogUploadStage::ConfirmTruncation { line_count } => {
                    let body = format!(
                        "The log has {line_count} lines, exceeding mclo.gs' limit of {}.\nThe launcher can keep the first {} and last {} lines, trimming the middle.\n\nIf you choose 'No', mclo.gs will only keep the first {} lines, cutting off potentially useful info like crashes at the end.\n\nProceed with truncation?",
                        log::MAX_MCLOGS_LINES,
                        log::INITIAL_MCLOGS_LINES,
                        log::FINAL_MCLOGS_LINES,
                        log::MAX_MCLOGS_LINES
                    );
                    let spec = MessageBoxSpec::warning(
                        "confirm_log_truncation_modal",
                        "Confirm Truncation",
                        body,
                    )
                    .with_buttons([
                        MessageButton::yes(),
                        MessageButton::no(),
                        MessageButton::cancel(),
                    ])
                    .with_default("no");
                    match show_embedded_message_modal_with_enabled(
                        ui.ctx(),
                        &mut self.artwork,
                        &self.store.root,
                        &spec,
                        &mut pending.msg_state,
                        parent_enabled,
                    ) {
                        MessageBoxResult::Pending => {
                            self.editor_page_state.confirm_log_upload = Some(pending);
                        }
                        MessageBoxResult::Triggered("yes") => {
                            pending.text = log::truncate_log_for_mclogs(&pending.text);
                            self.start_log_upload(ui.ctx(), pending);
                        }
                        MessageBoxResult::Triggered("no") => {
                            self.start_log_upload(ui.ctx(), pending);
                        }
                        MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {
                            if pending.is_live_log
                                && self.log_instance.as_ref() == Some(&pending.instance_id)
                            {
                                self.append_editor_log_line("Log upload canceled".into());
                            }
                        }
                    }
                }
            }
        }
        if self
            .editor_page_state
            .log_upload_result
            .as_ref()
            .is_some_and(|(id, _, _)| *id == instance.id)
            && let Some((id, url, mut state)) = self.editor_page_state.log_upload_result.take()
        {
            let spec = MessageBoxSpec::information("log_upload_result", "Upload finished", "")
                .with_segments([
                    MessageSegment::Text("The ".into()),
                    MessageSegment::Link {
                        label: "link to the uploaded log".into(),
                        url: url.clone(),
                    },
                    MessageSegment::Text(" has been placed in your clipboard.".into()),
                ])
                .with_buttons([MessageButton::ok()])
                .with_default("ok");
            if show_embedded_message_modal_with_enabled(
                ui.ctx(),
                &mut self.artwork,
                &self.store.root,
                &spec,
                &mut state,
                parent_enabled,
            ) == MessageBoxResult::Pending
            {
                self.editor_page_state.log_upload_result = Some((id, url, state));
            }
        }

        !close_dialog
    }

    pub(super) fn save_notes(&mut self, instance: &Instance, notes: &mut NotesDraft) -> bool {
        match self.store.set_notes(instance, &notes.text) {
            Ok(()) => {
                notes.saved.clone_from(&notes.text);
                self.flash = "Saved notes.".into();
                true
            }
            Err(error) => {
                self.show_error(error);
                false
            }
        }
    }
}

fn paste_display_host<'a>(service: &'a str, base_url: &'a str) -> std::borrow::Cow<'a, str> {
    let trimmed = base_url.trim().trim_end_matches('/');
    let default_base = match service {
        "0x0.st" | "nullpointer" => "https://0x0.st",
        "hastebin" => "https://hst.sh",
        "paste.gg" => "https://paste.gg",
        "mclo.gs" => "https://api.mclo.gs",
        _ => "",
    };
    if !trimmed.is_empty()
        && trimmed != default_base
        && let Ok(url) = reqwest::Url::parse(trimmed)
        && let Some(host) = url.host_str()
    {
        return std::borrow::Cow::Owned(host.to_owned());
    }
    if service == "mclo.gs" {
        std::borrow::Cow::Borrowed("mclo.gs")
    } else {
        std::borrow::Cow::Borrowed(service)
    }
}

#[cfg(test)]
mod edit_instance_shell_tests {
    use super::*;

    #[test]
    fn instance_tab_cache_evicts_the_least_recently_used_instance() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_path_buf())?;
        let mut caches = state::EditorTabCaches::default();
        let retained = store.create("Retained", "", "1.21.1", "grass")?;
        let evicted = store.create("Evicted", "", "1.21.1", "grass")?;
        InstancePageTraits::inspect_cached(&retained, &mut caches);
        InstancePageTraits::inspect_cached(&evicted, &mut caches);
        for index in 0..14 {
            let instance = store.create(&format!("Instance {index}"), "", "1.21.1", "grass")?;
            InstancePageTraits::inspect_cached(&instance, &mut caches);
        }
        InstancePageTraits::inspect_cached(&retained, &mut caches);
        let newest = store.create("Newest", "", "1.21.1", "grass")?;
        InstancePageTraits::inspect_cached(&newest, &mut caches);
        assert!(!caches.has_instance_tabs(&evicted.path));
        assert!(caches.has_instance_tabs(&retained.path));
        assert!(caches.has_instance_tabs(&newest.path));
        Ok(())
    }

    #[test]
    fn instance_traits_cache_invalidates_when_patch_file_changes_in_place() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_path_buf())?;
        let instance = store.create("Patched", "", "1.21.1", "grass")?;
        let patches_dir = instance.path.join("patches");
        fs::create_dir_all(&patches_dir)?;
        let patch_path = patches_dir.join("net.minecraft.json");
        fs::write(&patch_path, r#"{"uid":"net.minecraft","version":"1.21.1"}"#)?;

        let mut caches = state::EditorTabCaches::default();
        let initial = InstancePageTraits::inspect_cached(&instance, &mut caches);
        assert!(!initial.has_texturepacks_trait);

        fs::write(
            &patch_path,
            r#"{"uid":"net.minecraft","version":"1.21.1","+traits":["texturepacks"]}"#,
        )?;
        let updated = InstancePageTraits::inspect_cached(&instance, &mut caches);
        assert!(updated.has_texturepacks_trait);
        Ok(())
    }

    #[test]
    fn page_container_height_budget_never_overflows_footer() {
        for body_h in [420.0_f32, 480.0, 540.0, 580.0, 720.0] {
            let (container_h, footer_h, page_h) = compute_page_container_heights(body_h, 30.0);
            assert!(container_h >= 364.0);
            assert!(page_h >= 160.0);
            assert!(page_h + 30.0 + footer_h <= container_h + 0.01);
        }
    }

    #[test]
    fn edit_page_registers_all_sixteen_upstream_pages_in_order() {
        assert_eq!(EditPage::ALL.len(), 16);
        let labels: Vec<&str> = EditPage::ALL
            .iter()
            .map(|p| p.display_name(None))
            .collect();
        assert_eq!(
            labels,
            vec![
                "Minecraft Log",
                "Version",
                "Modrinth",
                "Mods",
                "Core Mods",
                "Nilmods",
                "Resource Packs",
                "Data Packs",
                "Texture Packs",
                "Shader Packs",
                "Notes",
                "Worlds",
                "Servers",
                "Screenshots",
                "Settings",
                "Other Logs",
            ]
        );
        for page in EditPage::ALL {
            assert_eq!(page.help_page(None).is_empty(), page == EditPage::ManagedPack);
        }
    }

    #[test]
    fn conditional_pages_follow_upstream_visibility_rules() {
        let dir = tempfile::tempdir().unwrap();
        let inst_dir = dir.path().join("inst");
        let mc_dir = inst_dir.join(".minecraft");
        fs::create_dir_all(mc_dir.join("logs")).unwrap();
        fs::write(
            inst_dir.join("instance.cfg"),
            "name=Test\nGlobalDataPacksEnabled=true\n",
        )
        .unwrap();
        fs::write(
            inst_dir.join("mmc-pack.json"),
            r#"{"components":[{"uid":"net.minecraft","version":"1.5.2"},{"uid":"net.minecraftforge","version":"7.8.1"}]}"#,
        )
        .unwrap();
        fs::create_dir_all(mc_dir.join("nilmods")).unwrap();

        let inst = Instance {
            id: "inst".into(),
            name: "Test".into(),
            group: String::new(),
            version: "1.5.2".into(),
            icon: "default".into(),
            path: inst_dir,
            total_time_played: 0,
            last_time_played: 0,
            last_launch_time: 0,
            instance_roots: Default::default(),
        };
        let traits = InstancePageTraits::inspect(&inst);
        assert!(EditPage::CoreMods.should_display(&traits, false));
        assert!(EditPage::NilMods.should_display(&traits, false));
        assert!(EditPage::DataPacks.should_display(&traits, false));
        assert!(EditPage::TexturePacks.should_display(&traits, false));
        assert!(!EditPage::ResourcePacks.should_display(&traits, false));
        assert!(!EditPage::ManagedPack.should_display(&traits, false));
        assert!(EditPage::ManagedPack.should_display(&traits, true));
        fs::remove_dir(mc_dir.join("nilmods")).unwrap();
        fs::write(inst.path.join("instance.cfg"), "name=Test\nGlobalDataPacksEnabled=false\n").unwrap();
        fs::write(
            inst.path.join("mmc-pack.json"),
            r#"{"components":[{"uid":"net.minecraft","version":"1.5.2"}]}"#,
        ).unwrap();
        let refreshed = InstancePageTraits::inspect(&inst);
        assert!(!EditPage::CoreMods.should_display(&refreshed, false));
        assert!(!EditPage::NilMods.should_display(&refreshed, false));
        assert!(!EditPage::DataPacks.should_display(&refreshed, false));
        assert!(EditPage::TexturePacks.should_display(&refreshed, false));
    }

    #[test]
    fn refreshed_remote_pack_traits_only_apply_to_the_matching_enabled_component() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::new(root.path().to_owned())?;
        let instance = store.create("Remote traits", "", "1.21.1", "grass")?;
        let path = instance.path.join("mmc-pack.json");
        let mut caches = state::EditorTabCaches::default();
        for (index, (version, disabled, expected)) in [
            ("1.21.1", false, true), ("1.21.2", false, false), ("1.21.1", true, false),
        ].into_iter().enumerate() {
            fs::write(&path, serde_json::to_vec(&serde_json::json!({
                "components": [{
                    "uid": "net.minecraft", "version": version, "disabled": disabled,
                    "cachedTraits": {"version": "1.21.1", "values": ["texturepacks"]}
                }]
            }))?)?;
            fs::OpenOptions::new().write(true).open(&path)?.set_modified(
                std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + index as u64),
            )?;
            let traits = InstancePageTraits::inspect_cached(&instance, &mut caches);
            assert_eq!(EditPage::TexturePacks.should_display(&traits, false), expected);
            assert_eq!(EditPage::ResourcePacks.should_display(&traits, false), !expected);
        }
        Ok(())
    }

    #[test]
    fn texture_pack_visibility_includes_traits_from_enabled_custom_components() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let fixture = store.create("Fixture", "", "1.21.1", "grass")?;
        fs::create_dir_all(fixture.path.join("patches"))?;
        for (trait_name, enabled, texture_packs, resource_packs) in [
            ("texturepacks", true, true, false),
            ("texturepacks", false, false, true),
            ("no-texturepacks", true, false, false),
        ] {
            fs::write(
                fixture.path.join("patches/local.textures.json"),
                serde_json::to_vec(&serde_json::json!({"uid": "local.textures", "+traits": [trait_name]}))?,
            )?;
            fs::write(fixture.path.join("mmc-pack.json"), serde_json::to_vec(&serde_json::json!({
                "components": [
                    {"uid": "net.minecraft", "version": "1.21.1"},
                    {"uid": "local.textures", "version": "1", "disabled": !enabled},
                ],
            }))?)?;
            let traits = InstancePageTraits::inspect(&fixture);
            assert_eq!(EditPage::TexturePacks.should_display(&traits, false), texture_packs);
            assert_eq!(EditPage::ResourcePacks.should_display(&traits, false), resource_packs);
        }
        Ok(())
    }

    #[test]
    fn editor_close_guards_notes_until_screenshot_upload_finishes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let fixture = store.create("Fixture", "", "1.21.1", "grass")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let mut notes = NotesDraft::load(&launcher.store, &fixture);
        notes.text = "New notes".into();
        launcher.editor_page_state.screenshots_upload_active = true;
        assert!(!launcher.finish_edit_instance_close(&fixture, &mut notes));
        assert!(launcher.store.notes(&fixture)?.is_empty());
        launcher.editor_page_state.screenshots_upload_active = false;
        assert!(launcher.finish_edit_instance_close(&fixture, &mut notes));
        assert_eq!(launcher.store.notes(&fixture)?, "New notes");
        assert!(!notes.dirty());
        Ok(())
    }

    #[test]
    fn compatible_profiles_render_all_sixteen_page_views() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let fixture = store.create("Editor fixture", "", "1.5.2", "grass")?;
        let modern = store.create("Modern editor fixture", "", "1.21.1", "grass")?;
        let config_path = fixture.path.join("instance.cfg");
        let mut config = fs::read_to_string(&config_path)?;
        config.push_str("\nManagedPack=true\nManagedPackType=modrinth\nGlobalDataPacksEnabled=true\n");
        fs::write(config_path, config)?;
        fs::write(
            fixture.path.join("mmc-pack.json"),
            r#"{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.5.2","important":true},{"uid":"net.minecraftforge","version":"7.8.1.738"}]}"#,
        )?;
        fs::create_dir_all(fixture.game_dir().join("nilmods"))?;
        store.set_notes(&fixture, "Fixture notes")?;
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.world_join_support.insert(fixture.id.clone(), Request::Ready(false));
        launcher.managed_pack = ManagedPackEditor::open(&fixture)?;
        let mut notes = NotesDraft::load(&launcher.store, &fixture);
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(1008.0, 746.0));
        let mut consumer = None;
        for (mut page, control) in [
            (EditPage::Log, "Keep updating"),
            (EditPage::Version, "Install Loader"),
            (EditPage::ManagedPack, "Update From File"),
            (EditPage::Mods, "Lock Updates"),
            (EditPage::CoreMods, "Download Mods"),
            (EditPage::NilMods, "Unlock Updates"),
            (EditPage::ResourcePacks, "Pack Format"),
            (EditPage::DataPacks, "Pack Format"),
            (EditPage::TexturePacks, "Download Packs"),
            (EditPage::ShaderPacks, "Download Packs"),
            (EditPage::Notes, "Fixture notes"),
            (EditPage::Worlds, "Last Played"),
            (EditPage::Servers, "Online"),
            (EditPage::Screenshots, "Copy Image"),
            (EditPage::Settings, "Open Global Settings"),
            (EditPage::OtherLogs, "Delete Selected"),
        ] {
            let profile = if page == EditPage::ResourcePacks { &modern } else { &fixture };
            let label = page.display_name(launcher.managed_pack.as_ref());
            let expected_heading = if page.resource_kind().is_some() {
                format!("{label} (0 installed and enabled)")
            } else {
                label.to_string()
            };
            let output = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    assert!(launcher.edit(ui, profile, &mut page, &mut notes, 746.0));
                });
            });
            crate::ui::accessibility::verify_tree_update(
                &mut consumer,
                output.platform_output.accesskit_update.clone().expect("Editor accessibility tree"),
            );
            let found = |expected: &str| output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text)
                    if text.pos.x > 100.0 && text.galley.job.text.trim() == expected)
            });
            assert!(found(&expected_heading), "Missing heading `{expected_heading}` for {page:?}");
            assert!(found(control), "Missing {control} on {page:?}");
            assert!(found("Close"), "Missing Close on {page:?}");
        }
        Ok(())
    }

    #[test]
    fn other_logs_reads_plain_and_gzipped_logs() {
        use flate2::{Compression, write::GzEncoder};
        use std::io::Write;

        let dir = tempfile::tempdir().unwrap();
        let gz_path = dir.path().join("2026-11-28-1.log.gz");
        let file = fs::File::create(&gz_path).unwrap();
        let mut enc = GzEncoder::new(file, Compression::default());
        enc.write_all(b"[12:00:00] [main/INFO]: Hello compressed log\n[12:00:01] [main/WARN]: Watch out\n")
            .unwrap();
        enc.finish().unwrap();

        let (lines, truncated) = other_logs::read_other_log_file(&gz_path).unwrap();
        assert!(!truncated);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("Hello compressed log"));
        assert!(lines[1].contains("Watch out"));
        fs::write(&gz_path, b"invalid gzip data").unwrap();
        assert!(other_logs::read_other_log_file(&gz_path).is_err());

        let plain_path = dir.path().join("debug.log");
        fs::write(&plain_path, b"one\n\ntwo\n").unwrap();
        assert_eq!(other_logs::read_other_log_file(&plain_path).unwrap(), (vec!["one".into(), "two".into()], false));
        fs::File::options().write(true).open(&plain_path).unwrap().set_len(MAX_VIEWED_LOG_BYTES + 1).unwrap();
        assert_eq!(other_logs::read_other_log_file(&plain_path).unwrap(), (Vec::new(), true));
    }

    #[test]
    fn edit_instance_sidebar_tabs_do_not_overlap() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let fixture = store.create("Sidebar fixture", "", "1.21.1", "grass")?;
        let config_path = fixture.path.join("instance.cfg");
        let mut config = fs::read_to_string(&config_path)?;
        config.push_str("\nManagedPack=true\nManagedPackType=modrinth\n");
        fs::write(config_path, config)?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.managed_pack = ManagedPackEditor::open(&fixture)?;
        let mut notes = NotesDraft::load(&launcher.store, &fixture);
        let mut page = EditPage::Version;
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(1008.0, 746.0));

        let label_y = |shapes: &[egui::epaint::ClippedShape], label: &str| {
            shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text)
                        if text.pos.x < 140.0 && text.galley.job.text.trim() == label =>
                    {
                        Some(text.pos.y)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing sidebar label {label}"))
        };

        let first = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, 746.0));
            });
        });
        let version_y = label_y(&first.shapes, "Version");
        let modrinth_y = label_y(&first.shapes, "Modrinth");
        let mods_y = label_y(&first.shapes, "Mods");

        let second = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![egui::Event::PointerMoved(egui::pos2(60.0, modrinth_y + 4.0))],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, 746.0));
                });
            },
        );
        let gap_version_to_modrinth = modrinth_y - version_y;
        let gap_modrinth_to_mods = mods_y - modrinth_y;
        let windows11 = launcher.active_theme.uses_windows11_controls();
        let min_pitch = if windows11 { 36.0 } else { 31.0 };
        assert!(
            gap_version_to_modrinth >= min_pitch
                && (gap_version_to_modrinth - gap_modrinth_to_mods).abs() < 1.0,
            "Sidebar tab pitch compressed after Version: version->modrinth={gap_version_to_modrinth}, modrinth->mods={gap_modrinth_to_mods}"
        );

        let expected_height = if windows11 { 34.0 } else { 32.0 };
        let mut pills: Vec<egui::Rect> = second
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect_shape)
                    if rect_shape.rect.left() < 20.0
                        && rect_shape.rect.width() > 90.0
                        && rect_shape.rect.width() < 160.0
                        && (rect_shape.rect.height() - expected_height).abs() < 2.0 =>
                {
                    Some(rect_shape.rect)
                }
                _ => None,
            })
            .collect();
        pills.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
        assert!(pills.len() >= 2, "Expected selected Version and hovered Modrinth pills, got {pills:?}");
        for pair in pills.windows(2) {
            assert!(
                if windows11 { pair[1].min.y > pair[0].max.y + 1.0 } else { pair[1].min.y >= pair[0].max.y - 0.1 },
                "Sidebar tab pills overlap or touch: {:?} vs {:?}",
                pair[0],
                pair[1]
            );
        }
        let short_screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(779.0, 400.0));
        let short = ctx.run(egui::RawInput { screen_rect: Some(short_screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, 400.0));
            });
        });
        let (text, clip) = short.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.pos.x < 140.0 && text.galley.job.text.trim() == "Resource Packs" => {
                Some((text, shape.clip_rect))
            }
            _ => None,
        }).expect("Resource Packs remains visible in the scrolling sidebar");
        assert!(text.pos.x + text.galley.size().x <= clip.max.x + 1.0,
            "Resource Packs is clipped by the sidebar scrollbar");
        Ok(())
    }

    #[test]
    fn widebar_toolbars_and_footer_match_upstream_parity() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let fixture = store.create("Toolbar Parity Fixture", "", "1.21.1", "grass")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.world_join_support.insert(fixture.id.clone(), Request::Ready(true));
        let mut notes = NotesDraft::load(&launcher.store, &fixture);
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(1008.0, 746.0));

        let mut render = |launcher: &mut Launcher, mut page: EditPage| {
            ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, 746.0));
                });
            })
        };
        let find_text = |shapes: &[egui::epaint::ClippedShape], label: &str| {
            shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text)
                        if text.pos.x > 140.0 && text.galley.job.text.trim() == label =>
                    {
                        Some(text.galley.rect.translate(text.pos.to_vec2()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing label {label}"))
        };
        let pane_right = |shapes: &[egui::epaint::ClippedShape]| {
            shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Rect(r)
                        if r.rect.left() > 140.0 && r.rect.width() > 400.0 && r.rect.height() > 200.0 =>
                    {
                        Some(r.rect.right())
                    }
                    _ => None,
                })
                .max_by(|a, b| a.total_cmp(b))
                .expect("Missing left content pane rect")
        };

        // 1. Version toolbar single-line width, spacing, bottom placement, and footer alignment
        let ver = render(&mut launcher, EditPage::Version);
        let ver_bar_w = (screen.right() - 6.0) - (pane_right(&ver.shapes) + 6.0);
        assert!(
            (125.0..=165.0).contains(&ver_bar_w),
            "Version WideBar width should fit single-line labels cleanly in 125..=165px, got {ver_bar_w}"
        );
        let change_ver = find_text(&ver.shapes, "Change Version");
        let move_up = find_text(&ver.shapes, "Move Up");
        let move_down = find_text(&ver.shapes, "Move Down");
        let add_jar = find_text(&ver.shapes, "Add to Minecraft.jar");
        let replace_jar = find_text(&ver.shapes, "Replace Minecraft.jar");
        let import_comps = find_text(&ver.shapes, "Import Components");
        let reload = find_text(&ver.shapes, "Reload");
        let download_all = find_text(&ver.shapes, "Download all");
        for label in [
            "Change Version",
            "Add to Minecraft.jar",
            "Replace Minecraft.jar",
            "Import Components",
            "Open .minecraft",
            "Download all",
        ] {
            let rows = ver
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text)
                        if text.pos.x > 140.0 && text.galley.job.text.trim() == label =>
                    {
                        Some(text.galley.rows.len())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing Version WideBar galley {label}"));
            assert_eq!(rows, 1, "Version WideBar label '{label}' must stay single-line");
        }
        assert!(
            ((move_down.top() - move_up.top()) - widgets::WIDEBAR_BUTTON_HEIGHT - widgets::WIDEBAR_SPACING_Y).abs() < 1.0
                && move_up.top() > change_ver.bottom(),
            "Unexpected Version WideBar button pitch"
        );
        assert!(
            add_jar.height() < 20.0 && replace_jar.height() < 20.0 && import_comps.height() < 20.0,
            "Wrapped Version WideBar labels unexpectedly tall: add={add_jar:?}, replace={replace_jar:?}, import={import_comps:?}"
        );
        assert!(
            replace_jar.left() >= screen.right() - 6.0 - ver_bar_w + 2.0
                && replace_jar.right() <= screen.right() - 8.0,
            "Replace Minecraft.jar clipped outside toolbar: {replace_jar:?} (bar_w={ver_bar_w})"
        );
        assert!(
            reload.top() > replace_jar.bottom() + 60.0 && download_all.bottom() > screen.bottom() - 60.0,
            "Reload/Download all should be pinned at bottom of Version toolbar"
        );

        let help_txt = find_text(&ver.shapes, "Help");
        let launch_txt = find_text(&ver.shapes, "Launch");
        let kill_txt = find_text(&ver.shapes, "Kill");
        let close_txt = find_text(&ver.shapes, "Close");
        assert!(
            help_txt.right() < launch_txt.left()
                && launch_txt.right() < kill_txt.left()
                && kill_txt.right() < close_txt.left(),
            "Footer button order mismatch: help={help_txt:?} launch={launch_txt:?} kill={kill_txt:?} close={close_txt:?}"
        );
        for other in [help_txt, launch_txt, kill_txt] {
            assert!(
                (other.center().y - close_txt.center().y).abs() < 1.0,
                "Footer labels misaligned vertically: {other:?} vs {close_txt:?}"
            );
        }
        assert!(
            screen.right() - close_txt.right() <= 45.0,
            "Close label should sit inside right-aligned footer button: {close_txt:?}"
        );

        // 2. Resources toolbars (Mods, ResourcePacks, ShaderPacks): Check for Updates + Lock/Unlock Updates
        for page in [EditPage::Mods, EditPage::ResourcePacks, EditPage::ShaderPacks] {
            let out = render(&mut launcher, page);
            let res_bar_w = (screen.right() - 6.0) - (pane_right(&out.shapes) + 6.0);
            assert!(
                (112.0..=140.0).contains(&res_bar_w),
                "Resources WideBar width should fit Check for Updates cleanly in 112..=140px on {page:?}, got {res_bar_w}"
            );
            let check_upd_rows = out
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text)
                        if text.pos.x > 140.0 && text.galley.job.text.trim() == "Check for Updates" =>
                    {
                        Some(text.galley.rows.len())
                    }
                    _ => None,
                })
                .expect("Missing Check for Updates galley");
            assert_eq!(
                check_upd_rows, 1,
                "Check for Updates must render on a single line on {page:?}"
            );
            let check_upd = find_text(&out.shapes, "Check for Updates");
            let lock_upd = find_text(&out.shapes, "Lock Updates");
            let unlock_upd = find_text(&out.shapes, "Unlock Updates");
            let view_folder = find_text(&out.shapes, "View Folder");
            assert!(lock_upd.top() < unlock_upd.top());
            assert!(
                check_upd.left() >= screen.right() - 6.0 - res_bar_w + 2.0
                    && check_upd.right() <= screen.right() - 6.0 - 14.0 - 2.0,
                "Check for Updates text crowds dropdown arrow on {page:?}: {check_upd:?}"
            );
            assert!(
                view_folder.top() > unlock_upd.bottom() + 100.0,
                "View Folder should be pinned to bottom on {page:?}"
            );
        }

        // 3. Worlds toolbar: Tools dropdown (no MCEdit), bottom Refresh/View Folder
        let worlds = render(&mut launcher, EditPage::Worlds);
        let worlds_bar_w = (screen.right() - 6.0) - (pane_right(&worlds.shapes) + 6.0);
        assert!(
            (96.0..=112.0).contains(&worlds_bar_w),
            "Worlds WideBar width should be trimmed to 96..=112px, got {worlds_bar_w}"
        );
        let tools = find_text(&worlds.shapes, "Tools");
        let copy_seed = find_text(&worlds.shapes, "Copy Seed");
        let w_refresh = find_text(&worlds.shapes, "Refresh");
        let w_folder = find_text(&worlds.shapes, "View Folder");
        assert!(
            !worlds.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text.trim() == "MCEdit")),
            "Worlds toolbar must use Tools instead of MCEdit"
        );
        assert!(tools.top() < copy_seed.top());
        assert!(w_refresh.top() > copy_seed.bottom() + 80.0 && w_folder.top() > w_refresh.top());

        // 4. Servers toolbar: Refresh sits immediately below Join + separator (upstream ServersPage.ui), NOT at bottom
        let servers = render(&mut launcher, EditPage::Servers);
        let servers_bar_w = (screen.right() - 6.0) - (pane_right(&servers.shapes) + 6.0);
        assert!(
            (96.0..=112.0).contains(&servers_bar_w),
            "Servers WideBar width should be trimmed to 96..=112px, got {servers_bar_w}"
        );
        let join = find_text(&servers.shapes, "Join");
        let s_refresh = find_text(&servers.shapes, "Refresh");
        assert!(
            s_refresh.top() > join.bottom() && (s_refresh.top() - join.bottom()) < 40.0,
            "Servers Refresh must sit immediately below separator after Join: join={join:?}, refresh={s_refresh:?}"
        );

        // 5. Screenshots toolbar: View Folder pinned at bottom
        let shots = render(&mut launcher, EditPage::Screenshots);
        let shots_bar_w = (screen.right() - 6.0) - (pane_right(&shots.shapes) + 6.0);
        assert!(
            (96.0..=112.0).contains(&shots_bar_w),
            "Screenshots WideBar width should be trimmed to 96..=112px, got {shots_bar_w}"
        );
        let rename = find_text(&shots.shapes, "Rename");
        let s_folder = find_text(&shots.shapes, "View Folder");
        assert!(
            s_folder.top() > rename.bottom() + 100.0,
            "Screenshots View Folder must stay pinned at bottom"
        );
        Ok(())
    }

    #[test]
    fn oversized_mclogs_upload_transitions_to_confirm_truncation_modal() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let fixture = store.create("Upload Fixture", "", "1.21.1", "grass")?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        ctx.all_styles_mut(|s| s.animation_time = 0.0);

        let oversized = (0..25_010)
            .map(|i| format!("line-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        launcher.editor_page_state.confirm_log_upload = Some(log::PendingLogUpload {
            title: "Minecraft Log".into(),
            text: oversized,
            instance_id: fixture.id.clone(),
            is_live_log: true,
            stage: log::LogUploadStage::ConfirmUpload,
            msg_state: MessageBoxState::default(),
        });

        let mut page = EditPage::Log;
        let mut notes = NotesDraft::load(&launcher.store, &fixture);
        let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(1008.0, 746.0));
        let mut render = |launcher: &mut Launcher, events: Vec<egui::Event>| {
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
        let label_pos = |out: &egui::FullOutput, needle: &str| {
            out.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == needle => Some(t.pos + t.galley.size() * 0.5),
                _ => None,
            })
        };
        let click = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };

        let _ = render(&mut launcher, vec![]);
        let confirm_out = render(&mut launcher, vec![]);
        label_pos(&confirm_out, &message_viewport_title("Confirm Upload"))
            .context("Missing Confirm Upload title")?;
        label_pos(
            &confirm_out,
            "You are about to upload \"Minecraft Log\" to mclo.gs.\nYou should double-check for personal information.\n\nAre you sure?",
        )
        .context("Missing Confirm Upload body")?;

        let yes_pos = label_pos(&confirm_out, "Yes").context("Missing Yes button")?;
        let _ = render(&mut launcher, vec![egui::Event::PointerMoved(yes_pos), click(yes_pos, true)]);
        let _ = render(&mut launcher, vec![click(yes_pos, false)]);
        let _ = render(&mut launcher, vec![]);
        let trunc_out = render(&mut launcher, vec![]);

        label_pos(&trunc_out, &message_viewport_title("Confirm Truncation"))
            .context("Missing Confirm Truncation title")?;
        label_pos(&trunc_out, "Cancel").context("Missing Cancel button on truncation modal")?;
        assert!(!launcher.log_upload_in_flight);

        let cancel_pos = label_pos(&trunc_out, "Cancel").context("Missing Cancel button")?;
        let _ = render(&mut launcher, vec![egui::Event::PointerMoved(cancel_pos), click(cancel_pos, true)]);
        let _ = render(&mut launcher, vec![click(cancel_pos, false)]);
        assert!(launcher.editor_page_state.confirm_log_upload.is_none());
        assert!(!launcher.log_upload_in_flight);
        Ok(())
    }

    #[test]
    fn edit_instance_bottom_controls_stay_unclipped_across_tabs() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let fixture = store.create("Bottom Clipping Fixture", "", "1.21.1", "grass")?;
        let config_path = fixture.path.join("instance.cfg");
        let mut config = std::fs::read_to_string(&config_path)?;
        config.push_str("\nManagedPack=true\nManagedPackType=modrinth\nManagedPackID=Jkb29YJU\nManagedPackVersionID=3H4vNHWe\n");
        std::fs::write(config_path, config)?;
        let logs_dir = fixture.game_dir().join("logs");
        std::fs::create_dir_all(&logs_dir)?;
        let sample_log = logs_dir.join("latest.log");
        std::fs::write(&sample_log, "[main/INFO]: hello\n[main/WARN]: world\n")?;
        let mods_dir = fixture.game_dir().join("mods");
        std::fs::create_dir_all(&mods_dir)?;
        std::fs::write(mods_dir.join("example-mod-1.0.jar"), b"fake jar bytes")?;

        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.log_instance = Some(fixture.id.clone());
        launcher.log.push_back("[main/INFO]: line 1".into());
        launcher.editor_log_wrap_lines = false;
        launcher.editor_other_log_wrap_lines = false;
        launcher.editor_selected_item = Some(sample_log);
        launcher.editor_selected_log_file = Some("latest.log".into());
        launcher.managed_pack = ManagedPackEditor::open(&fixture)?;
        assert!(launcher.managed_pack.is_some(), "Expected ManagedPackEditor to open");
        let mut notes = NotesDraft::load(&launcher.store, &fixture);

        let mut failures = Vec::new();
        for body_h in [746.0_f32, 540.0_f32] {
            let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(1008.0, body_h));
            let mut render_with = |launcher: &mut Launcher, page_val: EditPage, events: Vec<egui::Event>| {
                let mut page = page_val;
                ctx.run(
                    egui::RawInput { screen_rect: Some(screen), events, ..Default::default() },
                    |ctx| {
                        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                            assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, body_h));
                        });
                    },
                )
            };
            let mut render = |launcher: &mut Launcher, page_val: EditPage| {
                render_with(launcher, page_val, Vec::new())
            };

            let clipped_text = |shapes: &[egui::epaint::ClippedShape], label: &str| {
                shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(text)
                            if text.pos.x > 140.0 && text.galley.job.text.trim() == label =>
                        {
                            Some((text.galley.rect.translate(text.pos.to_vec2()), shape.clip_rect))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };

            let notes_out = render(&mut launcher, EditPage::Notes);
            let expected_help = clipped_text(&notes_out.shapes, "Help")
                .into_iter()
                .next()
                .expect("Missing Help button on Notes baseline");

            let all_pages = [
                EditPage::Log,
                EditPage::Notes,
                EditPage::Version,
                EditPage::ManagedPack,
                EditPage::Mods,
                EditPage::ResourcePacks,
                EditPage::ShaderPacks,
                EditPage::Worlds,
                EditPage::Screenshots,
                EditPage::Settings,
                EditPage::Servers,
                EditPage::OtherLogs,
            ];

            for page in all_pages {
                if page == EditPage::Version {
                    launcher.editor_selected_component = Some(0);
                } else {
                    launcher.editor_selected_component = None;
                }
                if page == EditPage::Mods {
                    let pre = render_with(&mut launcher, page, Vec::new());
                    if let Some(pos) = pre.shapes.iter().find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text)
                            if text.pos.x > 140.0 && text.galley.job.text.contains("example-mod-1.0") =>
                        {
                            Some(text.pos + text.galley.size() * 0.5)
                        }
                        _ => None,
                    }) {
                        let _ = render_with(
                            &mut launcher,
                            page,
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
                            ],
                        );
                    }
                }
                let out = render_with(&mut launcher, page, Vec::new());
                let help = clipped_text(&out.shapes, "Help")
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| panic!("Missing Help button on {page:?} at height {body_h}"));
                let close = clipped_text(&out.shapes, "Close")
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| panic!("Missing Close button on {page:?} at height {body_h}"));

                if (help.0.top() - expected_help.0.top()).abs() >= 1.0 {
                    failures.push(format!(
                        "Tab {page:?}@{body_h} shifted Help footer down by {}px (got {}, baseline {})",
                        help.0.top() - expected_help.0.top(),
                        help.0.top(),
                        expected_help.0.top()
                    ));
                }
                if help.0.bottom() > help.1.bottom() + 0.5 || close.0.bottom() > close.1.bottom() + 0.5 {
                    failures.push(format!(
                        "Footer buttons clipped on {page:?}@{body_h}: help={help:?}, close={close:?}"
                    ));
                }
                if help.0.bottom() > screen.bottom() - 4.0 {
                    failures.push(format!(
                        "Footer Help too close to/past bottom edge on {page:?}@{body_h}: {help:?}"
                    ));
                }

                if matches!(page, EditPage::Log | EditPage::OtherLogs) {
                    for label in ["Search", "Find", "Bottom"] {
                        let matches = clipped_text(&out.shapes, label);
                        if matches.is_empty() {
                            failures.push(format!("Missing footer search control {label} on {page:?}@{body_h}"));
                        }
                        for (rect, clip) in matches {
                            if rect.bottom() > clip.bottom() + 0.5 {
                                failures.push(format!(
                                    "Control {label} bottom-clipped on {page:?}@{body_h}: rect={rect:?}, clip={clip:?}"
                                ));
                            }
                            if rect.right() > clip.right() + 0.5 {
                                failures.push(format!(
                                    "Control {label} right-clipped on {page:?}@{body_h}: rect={rect:?}, clip={clip:?}"
                                ));
                            }
                            if rect.bottom() > help.0.top() - 4.0 {
                                failures.push(format!(
                                    "Control {label} overlaps/crowds Help footer on {page:?}@{body_h}: rect={rect:?}, help={help:?}"
                                ));
                            }
                        }
                    }
                    let bottom_btn_frames: Vec<_> = out
                        .shapes
                        .iter()
                        .filter_map(|shape| match &shape.shape {
                            egui::Shape::Rect(r)
                                if r.rect.left() > 700.0
                                    && r.rect.top() > help.0.top() - 45.0
                                    && r.rect.top() < help.0.top()
                                    && (20.0..=30.0).contains(&r.rect.height()) =>
                            {
                                Some((r.rect, shape.clip_rect))
                            }
                            _ => None,
                        })
                        .collect();
                    if bottom_btn_frames.is_empty() {
                        failures.push(format!("Expected Search/Find/Bottom frame shapes on {page:?}@{body_h}"));
                    }
                    for (rect, clip) in bottom_btn_frames {
                        if rect.bottom() > clip.bottom() + 0.5 || rect.right() > clip.right() + 0.5 {
                            failures.push(format!(
                                "Bottom control frame clipped on {page:?}@{body_h}: rect={rect:?}, clip={clip:?}"
                            ));
                        }
                    }
                } else if matches!(
                    page,
                    EditPage::Version | EditPage::Mods | EditPage::ResourcePacks | EditPage::ShaderPacks
                ) {
                    for (rect, clip) in clipped_text(&out.shapes, "Search") {
                        if rect.bottom() > clip.bottom() + 0.5 {
                            failures.push(format!(
                                "Search hint bottom-clipped on {page:?}@{body_h}: rect={rect:?}, clip={clip:?}"
                            ));
                        }
                    }
                }
            }
        }
        assert!(
            failures.is_empty(),
            "Layout overflows/clipping detected:\n{}",
            failures.join("\n")
        );
        Ok(())
    }

    #[test]
    fn edit_instance_tabs_pixel_alignment_matches_upstream() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let fixture = store.create("Alignment Parity Fixture", "", "1.21.1", "grass")?;
        let mmc_pack = serde_json::json!({
            "formatVersion": 1,
            "components": [
                {
                    "cachedName": "LWJGL 3",
                    "cachedVersion": "3.3.3",
                    "uid": "org.lwjgl3",
                    "version": "3.3.3"
                },
                {
                    "cachedName": "Minecraft",
                    "cachedVersion": "1.21.1",
                    "important": true,
                    "uid": "net.minecraft",
                    "version": "1.21.1"
                }
            ]
        });
        std::fs::write(
            fixture.path.join("mmc-pack.json"),
            serde_json::to_string_pretty(&mmc_pack)?,
        )?;
        let patches_dir = fixture.path.join("patches");
        std::fs::create_dir_all(&patches_dir)?;
        std::fs::write(
            patches_dir.join("org.lwjgl3.json"),
            r#"{"formatVersion":1,"uid":"org.lwjgl3","name":"LWJGL 3","version":"3.3.3"}"#,
        )?;
        std::fs::write(
            patches_dir.join("net.minecraft.json"),
            r#"{"formatVersion":1,"uid":"net.minecraft","name":"Minecraft","version":"1.21.1","requires":[{"uid":"org.lwjgl3","equals":"3.3.3"}]}"#,
        )?;

        let logs_dir = fixture.game_dir().join("logs");
        std::fs::create_dir_all(&logs_dir)?;
        let sample_log = logs_dir.join("latest.log");
        std::fs::write(&sample_log, "[main/INFO]: hello\n[main/WARN]: world\n")?;
        let mods_dir = fixture.game_dir().join("mods");
        std::fs::create_dir_all(&mods_dir)?;
        std::fs::write(mods_dir.join("example-mod-1.0.jar"), b"fake jar bytes")?;

        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        launcher.log_instance = Some(fixture.id.clone());
        launcher.log.push_back("[main/INFO]: line 1".into());
        launcher.editor_log_wrap_lines = false;
        launcher.editor_other_log_wrap_lines = false;
        launcher.editor_selected_item = Some(sample_log);
        launcher.editor_selected_log_file = Some("latest.log".into());
        let mut notes = NotesDraft::load(&launcher.store, &fixture);

        let text_rects = |shapes: &[egui::epaint::ClippedShape], label: &str| {
            shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text)
                        if text.pos.x > 140.0 && text.galley.job.text.trim() == label =>
                    {
                        Some(text.galley.rect.translate(text.pos.to_vec2()))
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        let enclosing_box = |shapes: &[egui::epaint::ClippedShape], inner: egui::Rect, min_w: f32| {
            shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Rect(r)
                        if r.stroke != egui::Stroke::NONE
                            && r.rect.left() > 140.0
                            && r.rect.width() >= min_w
                            && (16.0..=34.0).contains(&r.rect.height())
                            && r.rect.expand(1.0).contains(inner.center()) =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .min_by(|a, b| {
                    (a.width() * a.height())
                        .partial_cmp(&(b.width() * b.height()))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        };

        let main_frame = |shapes: &[egui::epaint::ClippedShape], top_limit: f32, bot_limit: f32| {
            shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Rect(r)
                        if r.stroke != egui::Stroke::NONE
                            && r.rect.left() > 140.0
                            && r.rect.width() > 350.0
                            && r.rect.height() > 100.0
                            && r.rect.top() >= top_limit
                            && r.rect.bottom() <= bot_limit =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .max_by(|a, b| {
                    (a.width() * a.height())
                        .partial_cmp(&(b.width() * b.height()))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        };

        let mut failures = Vec::new();
        for (body_h, ppp) in [
            (746.0_f32, 1.0_f32),
            (746.0, 1.25),
            (860.0, 1.4),
            (746.0, 1.5),
            (746.0, 1.75),
            (746.0, 2.0),
            (540.0, 1.0),
            (540.0, 1.5),
            (540.0, 2.0),
        ] {
            ctx.set_zoom_factor(1.0);
            let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(1008.0, body_h));
            let mut render_with = |launcher: &mut Launcher, page_val: EditPage, events: Vec<egui::Event>| {
                let mut page = page_val;
                let mut raw = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
                raw.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(ppp);
                ctx.run(
                    raw,
                    |ctx| {
                        assert!((ctx.pixels_per_point() - ppp).abs() < 0.01);
                        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                            assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, body_h));
                        });
                    },
                )
            };

            // Warm 2 frames per view so sizing passes settle, then inspect rendered geometry.
            for (tag, page, comp_idx, select_mod) in [
                ("Version(empty-info)", EditPage::Version, Some(0), false),
                ("Version(short-info)", EditPage::Version, Some(1), false),
                ("ResourcePacks", EditPage::ResourcePacks, None, false),
                ("Mods(empty-info)", EditPage::Mods, None, false),
                ("Mods(selected-info)", EditPage::Mods, None, true),
                ("ShaderPacks", EditPage::ShaderPacks, None, false),
                ("Log", EditPage::Log, None, false),
                ("OtherLogs", EditPage::OtherLogs, None, false),
            ] {
                launcher.editor_selected_component = comp_idx;
                if page == EditPage::Mods && !select_mod {
                    launcher.editor_page_state.resource_page.clear_selection_and_modals();
                }
                if select_mod {
                    let pre = render_with(&mut launcher, page, Vec::new());
                    if let Some(pos) = pre.shapes.iter().find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text)
                            if text.pos.x > 140.0 && text.galley.job.text.contains("example-mod-1.0") =>
                        {
                            Some(text.pos + text.galley.size() * 0.5)
                        }
                        _ => None,
                    }) {
                        let _ = render_with(
                            &mut launcher,
                            page,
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
                            ],
                        );
                    }
                }
                let _ = render_with(&mut launcher, page, Vec::new());
                let out = render_with(&mut launcher, page, Vec::new());

                let help_text = text_rects(&out.shapes, "Help")
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| panic!("Missing Help text on {tag}@{body_h}"));
                let close_text = text_rects(&out.shapes, "Close")
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| panic!("Missing Close text on {tag}@{body_h}"));
                let help_box = enclosing_box(&out.shapes, help_text, 40.0)
                    .unwrap_or_else(|| panic!("Missing Help button frame on {tag}@{body_h}"));
                let close_box = enclosing_box(&out.shapes, close_text, 40.0)
                    .unwrap_or_else(|| panic!("Missing Close button frame on {tag}@{body_h}"));

                let search_text = text_rects(&out.shapes, "Search")
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| panic!("Missing Search text on {tag}@{body_h}"));
                let search_box = enclosing_box(&out.shapes, search_text, 150.0)
                    .unwrap_or_else(|| panic!("Missing Search box on {tag}@{body_h}"));

                if (help_box.top() - close_box.top()).abs() > 0.5
                    || (help_box.bottom() - close_box.bottom()).abs() > 0.5
                {
                    failures.push(format!(
                        "{tag}@{body_h}: Help [{:.2}, {:.2}] != Close [{:.2}, {:.2}]",
                        help_box.top(),
                        help_box.bottom(),
                        close_box.top(),
                        close_box.bottom()
                    ));
                }

                if (search_box.height() - 24.0).abs() > 0.5 {
                    failures.push(format!(
                        "{tag}@{body_h}: Search height {:.2} != 24.0",
                        search_box.height()
                    ));
                }

                match page {
                    EditPage::Log | EditPage::OtherLogs => {
                        let log_box = main_frame(&out.shapes, 20.0, search_box.top() + 1.0)
                            .unwrap_or_else(|| panic!("Missing LogView frame on {tag}@{body_h}"));
                        let find_text = text_rects(&out.shapes, "Find")[0];
                        let bottom_text = text_rects(&out.shapes, "Bottom")[0];
                        let find_box = enclosing_box(&out.shapes, find_text, 40.0)
                            .unwrap_or_else(|| panic!("Missing Find button on {tag}@{body_h}"));
                        let bottom_box = enclosing_box(&out.shapes, bottom_text, 40.0)
                            .unwrap_or_else(|| panic!("Missing Bottom button on {tag}@{body_h}"));

                        if (search_box.left() - log_box.left()).abs() > 0.5 {
                            failures.push(format!(
                                "{tag}@{body_h}: Search left {:.2} != LogView left {:.2}",
                                search_box.left(),
                                log_box.left()
                            ));
                        }
                        if (bottom_box.right() - log_box.right()).abs() > 0.5 {
                            failures.push(format!(
                                "{tag}@{body_h}: Bottom right {:.2} != LogView right {:.2}",
                                bottom_box.right(),
                                log_box.right()
                            ));
                        }
                        if (bottom_box.right() - close_box.right()).abs() > 0.5 {
                            failures.push(format!(
                                "{tag}@{body_h}: Bottom right {:.2} != Close right {:.2}",
                                bottom_box.right(),
                                close_box.right()
                            ));
                        }
                        if page == EditPage::OtherLogs {
                            let reload_text = text_rects(&out.shapes, "Reload")[0];
                            let delete_all_text = text_rects(&out.shapes, "Delete All")[0];
                            let reload_box = enclosing_box(&out.shapes, reload_text, 40.0)
                                .unwrap_or_else(|| panic!("Missing Reload button on {tag}@{body_h}"));
                            let delete_all_box = enclosing_box(&out.shapes, delete_all_text, 40.0)
                                .unwrap_or_else(|| panic!("Missing Delete All button on {tag}@{body_h}"));
                            if (reload_box.right() - log_box.right()).abs() > 0.5 {
                                failures.push(format!(
                                    "{tag}@{body_h}: Reload right {:.2} != LogView right {:.2}",
                                    reload_box.right(),
                                    log_box.right()
                                ));
                            }
                            if (delete_all_box.right() - log_box.right()).abs() > 0.5 {
                                failures.push(format!(
                                    "{tag}@{body_h}: Delete All right {:.2} != LogView right {:.2}",
                                    delete_all_box.right(),
                                    log_box.right()
                                ));
                            }
                        }
                        if (find_box.height() - 24.0).abs() > 0.5
                            || (bottom_box.height() - 24.0).abs() > 0.5
                        {
                            failures.push(format!(
                                "{tag}@{body_h}: Find/Bottom height mismatch: find={:.2}, bottom={:.2}",
                                find_box.height(),
                                bottom_box.height()
                            ));
                        }
                        if (search_box.center().y - find_box.center().y).abs() > 0.5
                            || (find_box.center().y - bottom_box.center().y).abs() > 0.5
                        {
                            failures.push(format!(
                                "{tag}@{body_h}: Search row Y centers misaligned: search={:.2}, find={:.2}, bottom={:.2}",
                                search_box.center().y,
                                find_box.center().y,
                                bottom_box.center().y
                            ));
                        }
                        let log_gap = search_box.top() - log_box.bottom();
                        if !(2.0..=6.5).contains(&log_gap) {
                            failures.push(format!(
                                "{tag}@{body_h}: LogView->Search gap {:.2} out of [2, 6.5]",
                                log_gap
                            ));
                        }
                        let footer_gap = help_box.top() - search_box.bottom();
                        if !(2.0..=9.0).contains(&footer_gap) {
                            failures.push(format!(
                                "{tag}@{body_h}: Search->Footer gap {:.2} out of [2, 9]",
                                footer_gap
                            ));
                        }
                    }
                    EditPage::Version => {
                        let table_box = main_frame(&out.shapes, 20.0, search_box.top() + 1.0)
                            .unwrap_or_else(|| panic!("Missing Version table frame on {tag}@{body_h}"));
                        if (table_box.left() - search_box.left()).abs() > 0.5 {
                            failures.push(format!(
                                "{tag}@{body_h}: Search left {:.2} != Table left {:.2}",
                                search_box.left(),
                                table_box.left()
                            ));
                        }
                        if (table_box.right() - search_box.right()).abs() > 0.5 {
                            failures.push(format!(
                                "{tag}@{body_h}: Search right {:.2} != Table right {:.2}",
                                search_box.right(),
                                table_box.right()
                            ));
                        }
                        let table_gap = search_box.top() - table_box.bottom();
                        if !(2.0..=6.5).contains(&table_gap) {
                            failures.push(format!(
                                "{tag}@{body_h}: Table->Search gap {:.2} out of [2, 6.5]",
                                table_gap
                            ));
                        }
                        if comp_idx == Some(0) {
                            let footer_gap = help_box.top() - search_box.bottom();
                            if !(2.0..=9.0).contains(&footer_gap) {
                                failures.push(format!(
                                    "{tag}@{body_h}: Empty-info Search->Footer gap {:.2} out of [2, 9]",
                                    footer_gap
                                ));
                            }
                        } else {
                            let info_box = out
                                .shapes
                                .iter()
                                .filter_map(|shape| match &shape.shape {
                                    egui::Shape::Rect(r)
                                        if r.stroke != egui::Stroke::NONE
                                            && r.rect.left() > 140.0
                                            && r.rect.width() > 350.0
                                            && r.rect.top() >= search_box.bottom() - 1.0
                                            && r.rect.bottom() <= help_box.top() + 1.0 =>
                                    {
                                        Some(r.rect)
                                    }
                                    _ => None,
                                })
                                .max_by(|a, b| {
                                    a.width().partial_cmp(&b.width()).unwrap_or(std::cmp::Ordering::Equal)
                                })
                                .unwrap_or_else(|| {
                                    panic!("Missing InfoFrame on {tag}@{body_h}")
                                });
                            if (info_box.left() - search_box.left()).abs() > 0.5
                                || (info_box.right() - search_box.right()).abs() > 0.5
                            {
                                failures.push(format!(
                                    "{tag}@{body_h}: InfoFrame X [{:.2}, {:.2}] != Search X [{:.2}, {:.2}]",
                                    info_box.left(),
                                    info_box.right(),
                                    search_box.left(),
                                    search_box.right()
                                ));
                            }
                            if info_box.height() <= 24.0 || info_box.height() >= 80.0 {
                                failures.push(format!(
                                    "{tag}@{body_h}: Short InfoFrame height {:.2} expected in (24, 80)",
                                    info_box.height()
                                ));
                            }
                            let search_info_gap = info_box.top() - search_box.bottom();
                            if !(2.0..=6.5).contains(&search_info_gap) {
                                failures.push(format!(
                                    "{tag}@{body_h}: Search->InfoFrame gap {:.2} out of [2, 6.5]",
                                    search_info_gap
                                ));
                            }
                            let info_footer_gap = help_box.top() - info_box.bottom();
                            if !(2.0..=9.0).contains(&info_footer_gap) {
                                failures.push(format!(
                                    "{tag}@{body_h}: InfoFrame->Footer gap {:.2} out of [2, 9]",
                                    info_footer_gap
                                ));
                            }
                        }
                    }
                    EditPage::ResourcePacks | EditPage::Mods | EditPage::ShaderPacks => {
                        let table_box = main_frame(&out.shapes, 20.0, search_box.top() + 1.0)
                            .unwrap_or_else(|| panic!("Missing table frame on {tag}@{body_h}"));
                        if (table_box.left() - search_box.left()).abs() > 0.5 {
                            failures.push(format!(
                                "{tag}@{body_h}: Search left {:.2} != Table left {:.2}",
                                search_box.left(),
                                table_box.left()
                            ));
                        }
                        if (table_box.right() - search_box.right()).abs() > 0.5 {
                            failures.push(format!(
                                "{tag}@{body_h}: Search right {:.2} != Table right {:.2}",
                                search_box.right(),
                                table_box.right()
                            ));
                        }
                        if select_mod {
                            let info_box = out
                                .shapes
                                .iter()
                                .filter_map(|shape| match &shape.shape {
                                    egui::Shape::Rect(r)
                                        if r.stroke != egui::Stroke::NONE
                                            && r.rect.left() > 140.0
                                            && r.rect.width() > 350.0
                                            && r.rect.top() >= table_box.bottom() - 1.0
                                            && r.rect.bottom() <= search_box.top() + 1.0 =>
                                    {
                                        Some(r.rect)
                                    }
                                    _ => None,
                                })
                                .max_by(|a, b| {
                                    a.width().partial_cmp(&b.width()).unwrap_or(std::cmp::Ordering::Equal)
                                })
                                .unwrap_or_else(|| {
                                    panic!("Missing Mods InfoFrame on {tag}@{body_h}")
                                });
                            if (info_box.right() - search_box.right()).abs() > 0.5 {
                                failures.push(format!(
                                    "{tag}@{body_h}: Mods InfoFrame right {:.2} != Search right {:.2}",
                                    info_box.right(),
                                    search_box.right()
                                ));
                            }
                            if (info_box.height() - 70.0).abs() > 1.0 {
                                failures.push(format!(
                                    "{tag}@{body_h}: Mods InfoFrame height {:.2} != 70.0",
                                    info_box.height()
                                ));
                            }
                            let table_info_gap = info_box.top() - table_box.bottom();
                            let info_search_gap = search_box.top() - info_box.bottom();
                            if !(2.0..=6.5).contains(&table_info_gap) || !(2.0..=6.5).contains(&info_search_gap) {
                                failures.push(format!(
                                    "{tag}@{body_h}: Table->Info ({:.2}) / Info->Search ({:.2}) gap out of [2, 6.5]",
                                    table_info_gap,
                                    info_search_gap
                                ));
                            }
                        } else {
                            let table_gap = search_box.top() - table_box.bottom();
                            if !(2.0..=6.5).contains(&table_gap) {
                                failures.push(format!(
                                    "{tag}@{body_h}: Table->Search gap {:.2} out of [2, 6.5]",
                                    table_gap
                                ));
                            }
                        }
                        let footer_gap = help_box.top() - search_box.bottom();
                        if !(2.0..=9.0).contains(&footer_gap) {
                            failures.push(format!(
                                "{tag}@{body_h}: Search->Footer gap {:.2} out of [2, 9]",
                                footer_gap
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        assert!(
            failures.is_empty(),
            "Alignment parity regressions detected:\n{}",
            failures.join("\n")
        );
        Ok(())
    }

    #[test]
    fn resource_pages_match_win11_heading_table_clip_and_widebar_alignment() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = Store::new(directory.path().to_owned())?;
        let fixture = store.create("Resource Parity Fixture", "", "1.21.1", "grass")?;
        let mods_dir = fixture.game_dir().join("mods");
        let rp_dir = fixture.game_dir().join("resourcepacks");
        let sp_dir = fixture.game_dir().join("shaderpacks");
        fs::create_dir_all(&mods_dir)?;
        fs::create_dir_all(&rp_dir)?;
        fs::create_dir_all(&sp_dir)?;
        fs::write(mods_dir.join("alpha.jar"), b"mod-a")?;
        fs::write(mods_dir.join("beta.jar"), b"mod-b")?;
        fs::write(mods_dir.join("gamma.jar.disabled"), b"mod-c")?;
        fs::write(rp_dir.join("pack1.zip"), b"rp-1")?;
        fs::write(rp_dir.join("pack2.zip"), b"rp-2")?;
        fs::write(sp_dir.join("shader1.zip"), b"sp-1")?;
        fs::write(sp_dir.join("shader2.zip.disabled"), b"sp-2")?;

        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, store);
        let windows11 = launcher.theme_registry.canonical_id("windows11").is_some();
        launcher.preferences.theme_name = if windows11 { "windows11" } else { "dark" }.into();
        launcher.apply_theme(&ctx);
        let mut notes = NotesDraft::load(&launcher.store, &fixture);

        for (win_w, win_h, expect_all_cols) in [
            (675.0, 500.0, false),
            (800.0, 600.0, true),
            (1008.0, 746.0, true),
        ] {
            let screen = egui::Rect::from_min_size(Pos2::ZERO, vec2(win_w, win_h));
            for (mut page, expected_heading, forbidden_prefix, expected_cols) in [
                (
                    EditPage::Mods,
                    "Mods (3 installed, 2 enabled)",
                    "3 installed",
                    &["Name", "Version", "Last Modified", "Provider"][..],
                ),
                (
                    EditPage::ResourcePacks,
                    "Resource Packs (2 installed and enabled)",
                    "2 installed",
                    &["Name", "Version", "Pack Format", "Last Modified", "Provider"][..],
                ),
                (
                    EditPage::ShaderPacks,
                    "Shader Packs (2 installed, 1 enabled)",
                    "2 installed",
                    &["Name", "Version", "Last Modified", "Provider"][..],
                ),
            ] {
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
                                    assert!(launcher.edit(ui, &fixture, &mut page, &mut notes, win_h));
                                });
                        },
                    )
                };
                let _ = render();
                let out = render();

                let mut texts = Vec::new();
                fn collect_text(
                    shape: &egui::Shape,
                    clip_rect: egui::Rect,
                    out: &mut Vec<(egui::Rect, egui::Rect, String, egui::FontFamily)>,
                ) {
                    match shape {
                        egui::Shape::Text(t) => {
                            let family = t
                                .galley
                                .job
                                .sections
                                .first()
                                .map_or(egui::FontFamily::Proportional, |s| s.format.font_id.family.clone());
                            out.push((
                                egui::Rect::from_min_size(t.pos, t.galley.size()),
                                clip_rect,
                                t.galley.job.text.clone(),
                                family,
                            ));
                        }
                        egui::Shape::Vec(items) => {
                            for item in items {
                                collect_text(item, clip_rect, out);
                            }
                        }
                        _ => {}
                    }
                }
                for clipped in &out.shapes {
                    collect_text(&clipped.shape, clipped.clip_rect, &mut texts);
                }

                let heading = texts
                    .iter()
                    .find(|(_, _, text, _)| text.trim() == expected_heading)
                    .unwrap_or_else(|| {
                        panic!("Missing inline heading `{expected_heading}` at {win_w}x{win_h}")
                    });
                #[cfg(windows)]
                assert_eq!(
                    heading.3,
                    egui::FontFamily::Name(Arc::from(widgets::WINDOWS_UI_BOLD)),
                    "Page heading `{expected_heading}` should use Segoe UI Bold on Windows"
                );
                assert!(
                    !texts.iter().any(|(r, _, text, _)| {
                        r.left() >= heading.0.left() && text.trim().starts_with(forbidden_prefix)
                    }),
                    "Separate `{forbidden_prefix}` count row should not render above {page:?} table at {win_w}x{win_h}"
                );

                let table_box = out
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Rect(r)
                            if r.rect.left() >= heading.0.left() - 8.0
                                && r.rect.top() > heading.0.bottom() - 2.0
                                && r.rect.width() >= 200.0
                                && r.rect.height() > 160.0 =>
                        {
                            Some(r.rect)
                        }
                        _ => None,
                    })
                    .max_by(|a, b| (a.width() * a.height()).total_cmp(&(b.width() * b.height())))
                    .unwrap_or_else(|| panic!("Missing table frame on {page:?} at {win_w}x{win_h}, heading={:?}", heading.0));

                let widebar_top = out
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::LineSegment { points, .. }
                            if (points[0].y - points[1].y).abs() < 0.25
                                && points[0].x >= table_box.right() - 2.0
                                && (points[1].x - points[0].x) >= 90.0
                                && points[0].y >= heading.0.bottom() - 2.0
                                && points[0].y <= table_box.top() + 30.0 =>
                        {
                            Some((points[0].x, points[0].y))
                        }
                        _ => None,
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1));
                let (widebar_left, widebar_top) = if windows11 {
                    widebar_top.unwrap_or_else(|| {
                        panic!("Missing WideBar top hairline on {page:?}@{win_w}x{win_h}")
                    })
                } else {
                    // Classic/Fusion WideBar starts with an unframed action button.
                    let label = if page == EditPage::Mods { "Download Mods" } else { "Download Packs" };
                    let (_, clip, _, _) = texts.iter().find(|(r, _, text, _)| {
                        r.left() >= table_box.right() && text.trim() == label
                    }).unwrap_or_else(|| panic!("Missing WideBar action on {page:?}@{win_w}x{win_h}"));
                    (clip.left(), clip.top())
                };
                assert!(
                    (table_box.top() - widebar_top).abs() <= 1.5,
                    "{page:?}@{win_w}x{win_h}: table_top={:.2} must align flush with WideBar top={widebar_top:.2}",
                    table_box.top()
                );

                let required_cols: &[&str] = if expect_all_cols {
                    expected_cols
                } else {
                    &["Name", "Version"]
                };
                for &col_title in required_cols {
                    let header_match = texts.iter().find(|(r, _, text, _)| {
                        r.left() >= table_box.left()
                            && r.right() <= table_box.right() + 0.5
                            && r.top() >= table_box.top() - 1.0
                            && r.bottom() <= table_box.top() + 28.0
                            && text.trim() == col_title
                    });
                    let (col_rect, clip_rect, _, _) = header_match.unwrap_or_else(|| {
                        panic!("Header `{col_title}` missing or clipped on {page:?} at {win_w}x{win_h}")
                    });
                    assert!(
                        clip_rect.right() <= table_box.right() + 0.5,
                        "Header `{col_title}` clip_rect right {:.2} overflows table_box right {:.2} on {page:?}@{win_w}x{win_h}",
                        clip_rect.right(),
                        table_box.right()
                    );
                    if col_title == "Name" {
                        let next_col_left = texts
                            .iter()
                            .filter(|(r, _, text, _)| {
                                r.left() > col_rect.right()
                                    && r.top() >= table_box.top() - 1.0
                                    && r.bottom() <= table_box.top() + 28.0
                                    && !text.trim().is_empty()
                            })
                            .map(|(r, _, _, _)| r.left())
                            .fold(table_box.right(), f32::min);
                        fn has_sort_shape(
                            shape: &egui::Shape,
                            table_box: egui::Rect,
                            col_rect: egui::Rect,
                            next_col_left: f32,
                            windows11: bool,
                        ) -> bool {
                            match shape {
                                egui::Shape::Path(path) => {
                                    let pts = &path.points;
                                    let bb = path.visual_bounding_rect();
                                    pts.len() == 3
                                        && bb.top() >= table_box.top()
                                        && bb.right() <= next_col_left
                                        && if windows11 {
                                            pts[1].y < pts[0].y
                                                && bb.bottom() <= col_rect.top() + 3.0
                                                && bb.left() >= col_rect.left()
                                        } else {
                                            pts[2].y < pts[0].y
                                                && (bb.center().y - col_rect.center().y).abs() <= 2.0
                                                && bb.left() >= col_rect.right()
                                        }
                                }
                                egui::Shape::Vec(items) => items.iter().any(|item| {
                                    has_sort_shape(item, table_box, col_rect, next_col_left, windows11)
                                }),
                                _ => false,
                            }
                        }
                        let has_sort_indicator = out.shapes.iter().any(|shape| {
                            has_sort_shape(&shape.shape, table_box, *col_rect, next_col_left, windows11)
                        });
                        assert!(
                            has_sort_indicator,
                            "Missing upward sort indicator for Name on {page:?}@{win_w}x{win_h}"
                        );
                    }
                }

                // Ensure no table header background or cell text bleeds past `table_box.right()` toward WideBar.
                for clipped in &out.shapes {
                    if let egui::Shape::Rect(r) = &clipped.shape
                        && r.rect.left() >= table_box.left() - 1.0
                        && r.rect.left() < widebar_left - 1.0
                        && r.rect.top() >= table_box.top() - 1.0
                        && r.rect.bottom() <= table_box.top() + 28.0
                        && r.rect.height() < 40.0
                    {
                        assert!(
                            r.rect.right() <= table_box.right() + 0.5
                                && clipped.clip_rect.right() <= table_box.right() + 0.5,
                            "Table header shape/clip leaked right of table_box ({:.2}): rect={:?}, clip={:?}",
                            table_box.right(),
                            r.rect,
                            clipped.clip_rect
                        );
                    }
                }
            }
        }
        Ok(())
    }
}
