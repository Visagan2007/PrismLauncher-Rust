use super::*;

mod log;
mod notes;
mod other_logs;
mod resources;
mod screenshots;
mod servers;
mod settings;
mod version;
mod worlds;

#[derive(Default)]
pub(super) struct EditInstanceState {
    pub(super) confirm_log_upload: Option<log::PendingLogUpload>,
    pub(super) screenshots_upload_active: bool,
    pub(super) version_page: version::VersionPageState,
    pub(super) resource_page: resources::ResourcesPageState,
    pub(super) worlds_page: worlds::WorldsPageState,
    pub(super) servers_page: servers::ServersPageState,
    pub(super) screenshots_page: screenshots::ScreenshotsPageState,
    pub(super) settings_page: settings::SettingsPageState,
}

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
}

impl InstancePageTraits {
    fn inspect(instance: &Instance) -> Self {
        let mut has_forge = false;
        let mut mc_pre_1_6 = false;
        let mut has_texturepacks_trait = false;
        if let Ok(raw) = fs::read_to_string(instance.path.join("mmc-pack.json"))
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
            && let Some(components) = val.get("components").and_then(|v| v.as_array())
        {
            for comp in components {
                let uid = comp.get("uid").and_then(|v| v.as_str()).unwrap_or_default();
                let ver = comp.get("version").and_then(|v| v.as_str()).unwrap_or_default();
                if uid == "net.minecraftforge" {
                    has_forge = true;
                }
                if uid == "net.minecraft" {
                    mc_pre_1_6 = is_legacy_pre_1_6_mc(ver);
                }
            }
        }
        let mc_patch_path = instance.path.join("patches/net.minecraft.json");
        if let Ok(raw) = fs::read_to_string(&mc_patch_path)
            && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        {
            if let Some(release_time) = val.get("releaseTime").and_then(|v| v.as_str())
                && release_time < "2013-07-01"
            {
                mc_pre_1_6 = true;
            }
            if let Some(traits) = val.get("+traits").and_then(|v| v.as_array())
                && traits.iter().any(|t| t.as_str() == Some("texturepacks"))
            {
                has_texturepacks_trait = true;
            }
        }
        if mc_pre_1_6 {
            has_texturepacks_trait = true;
        }
        let global_data_packs = fs::read_to_string(instance.path.join("instance.cfg"))
            .ok()
            .is_some_and(|cfg| {
                cfg.lines()
                    .any(|line| line.trim() == "GlobalDataPacksEnabled=true")
            });
        let has_nilmods_dir = instance.game_dir().join("nilmods").is_dir();

        Self {
            has_forge,
            mc_pre_1_6,
            has_nilmods_dir,
            global_data_packs,
            has_texturepacks_trait,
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
            EditPage::ResourcePacks | EditPage::DataPacks | EditPage::TexturePacks => "resourcepacks",
            EditPage::ShaderPacks => "shaderpacks",
            EditPage::Notes => "notes",
            EditPage::Worlds => "worlds",
            EditPage::Servers => "server",
            EditPage::Screenshots => "screenshots",
            EditPage::Settings => "settings",
        }
    }

    fn help_page(self, managed: Option<&ManagedPackEditor>) -> &'static str {
        match self {
            EditPage::Log => "Minecraft-Logs",
            EditPage::Version => "Instance-Version",
            EditPage::ManagedPack => match managed.map(|m| m.provider()) {
                Some("flame") => "curseforge-managed-pack",
                _ => "modrinth-managed-pack",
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

    fn should_display(self, traits: &InstancePageTraits, has_managed_pack: bool) -> bool {
        match self {
            EditPage::ManagedPack => has_managed_pack,
            EditPage::CoreMods => traits.has_forge && traits.mc_pre_1_6,
            EditPage::NilMods => traits.has_nilmods_dir,
            EditPage::DataPacks => traits.global_data_packs,
            EditPage::TexturePacks => traits.has_texturepacks_trait,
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
        if notes.dirty() && !self.save_notes(instance, notes) {
            return false;
        }
        self.editor_page_state.servers_page.flush_pending();
        if let Some(err) = self
            .editor_page_state
            .settings_page
            .flush_pending(&self.store)
        {
            self.show_error(err);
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
        if !self.io_cache.is_empty() {
            self.io_cache.prune_stale(Instant::now());
        }
        let traits = InstancePageTraits::inspect(instance);
        let has_managed = self.managed_pack.is_some();
        if !page.should_display(&traits, has_managed) {
            *page = EditPage::Log;
        }

        let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
        let (base_bg, _) = Self::prism_base_colors(ui.visuals());
        let frame_border = ui.visuals().widgets.noninteractive.bg_stroke;
        let container_height = body_height.max(364.0);
        let mut close_dialog = false;

        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), container_height),
            Layout::left_to_right(Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                const PAGE_LIST_WIDTH: f32 = 132.0;
                const PAGE_ROW_HEIGHT: f32 = 32.0;

                egui::Frame::new()
                    .fill(base_bg)
                    .stroke(frame_border)
                    .corner_radius(0.0)
                    .inner_margin(Margin::same(1))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            let inner_w = PAGE_LIST_WIDTH - 4.0;
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.set_width(inner_w);
                            ui.set_max_width(inner_w);
                            ui.set_min_height((container_height - 4.0).max(360.0));

                            egui::ScrollArea::vertical()
                                .id_salt("editor_sidebar_scroll")
                                .auto_shrink([false, false])
                                .max_height((container_height - 4.0).max(360.0))
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    for section in EditPage::ALL {
                                        if !section.should_display(&traits, has_managed) {
                                            continue;
                                        }
                                        let is_selected = *page == section;
                                        let (rect, resp) = ui.allocate_exact_size(
                                            vec2(inner_w, PAGE_ROW_HEIGHT),
                                            Sense::click(),
                                        );
                                        let painter = ui.painter().with_clip_rect(rect);
                                        if is_selected {
                                            painter.rect_filled(rect, 0.0, highlight_bg);
                                        } else if resp.hovered() {
                                            painter.rect_filled(
                                                rect,
                                                0.0,
                                                ui.visuals().widgets.hovered.bg_fill,
                                            );
                                        }
                                        let icon_rect = egui::Rect::from_min_size(
                                            pos2(rect.left() + 4.0, rect.center().y - 12.0),
                                            vec2(24.0, 24.0),
                                        );
                                        if section == EditPage::Version {
                                            ui.allocate_new_ui(
                                                egui::UiBuilder::new().max_rect(icon_rect),
                                                |ui| {
                                                    self.artwork.instance_icon(
                                                        ui,
                                                        &self.store.root,
                                                        &instance.icon,
                                                        24.0,
                                                    );
                                                },
                                            );
                                        } else if let Some(texture) =
                                            self.artwork.glyphs.get(section.icon_key(self.managed_pack.as_ref()))
                                        {
                                            painter.image(
                                                texture.id(),
                                                icon_rect,
                                                egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                                                Color32::WHITE,
                                            );
                                        }
                                        let text_color = if is_selected {
                                            highlight_fg
                                        } else {
                                            ui.visuals().text_color()
                                        };
                                        painter.text(
                                            pos2(rect.left() + 32.0, rect.center().y),
                                            Align2::LEFT_CENTER,
                                            section.display_name(self.managed_pack.as_ref()),
                                            FontId::proportional(12.5),
                                            text_color,
                                        );
                                        if resp.clicked() && *page != section {
                                            if *page == EditPage::Notes && notes.dirty() {
                                                let _ = self.save_notes(instance, notes);
                                            }
                                            *page = section;
                                        }
                                    }
                                });
                        });
                    });

                let right_width = (ui.available_width() - 8.0).max(240.0);
                let content_w = (right_width - 8.0).max(220.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.set_width(right_width);
                    ui.set_max_width(right_width);
                    let right_top = ui.cursor().top();
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(page.display_name(self.managed_pack.as_ref()))
                            .size(15.5)
                            .strong(),
                    );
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
                            ui.spacing_mut().item_spacing.y = 4.0;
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
                                    self.editor_servers_tab(ui, instance, content_w, page_height);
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
                    let is_running = self.launcher_cancel.is_some();
                    if is_running
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K))
                    {
                        self.act(ui.ctx(), Action::Kill);
                    }
                    ui.allocate_ui_with_layout(
                        vec2(content_w, 24.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.set_width(content_w);
                            ui.set_max_width(content_w);
                            ui.spacing_mut().button_padding = vec2(10.0, 3.0);
                            if ui.add(egui::Button::new("Help").min_size(vec2(74.0, 24.0))).clicked() {
                                let slug = page.help_page(self.managed_pack.as_ref());
                                ui.ctx().open_url(egui::OpenUrl::new_tab(format!(
                                    "https://prismlauncher.org/wiki/help-pages/{slug}/"
                                )));
                            }

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.spacing_mut().button_padding = vec2(10.0, 3.0);
                                if ui
                                    .add(egui::Button::new("Close").min_size(vec2(74.0, 24.0)))
                                    .clicked()
                                {
                                    close_dialog = self.finish_edit_instance_close(instance, notes);
                                }
                                if ui
                                    .add_enabled(
                                        is_running,
                                        egui::Button::new("Kill").min_size(vec2(74.0, 24.0)),
                                    )
                                    .on_hover_text("Kill the running instance (Ctrl+K)")
                                    .clicked()
                                {
                                    self.act(ui.ctx(), Action::Kill);
                                }
                                if is_running
                                    && ui
                                        .add(egui::Button::new("Restart").min_size(vec2(74.0, 24.0)))
                                        .on_hover_text("Stop and immediately relaunch this instance")
                                        .clicked()
                                {
                                    self.restart_queued = Some(instance.clone());
                                    if let Some(cancelled) = &self.launcher_cancel {
                                        cancelled.store(true, Ordering::Relaxed);
                                        self.flash = "Restarting Minecraft…".into();
                                    }
                                }
                                let launch_id = format!("instance_window_launch_{}", instance.id);
                                let launch_clicked = widgets::menu_split_button(
                                    ui,
                                    &launch_id,
                                    "Launch",
                                    86.0,
                                    24.0,
                                    !is_running,
                                    true,
                                    |ui| {
                                        self.launch_menu(ui, instance.clone());
                                    },
                                );
                                if launch_clicked {
                                    self.launch(ui.ctx(), instance.clone());
                                }
                            });
                        },
                    );
                    ui.add_space(6.0);
                });
            },
        );

        if let Some(pending) = self.editor_page_state.confirm_log_upload.clone() {
            let decision = egui::Modal::new(Id::new("confirm_log_upload_modal"))
                .show(ui.ctx(), |ui| {
                    ui.set_width(380.0);
                    ui.heading("Confirm Upload");
                    ui.separator();
                    ui.label(format!(
                        "You are about to upload \"{}\" to mclo.gs.\nThis link will be public; anyone with the link will be able to read it.\n\nAre you sure?",
                        pending.title
                    ));
                    widgets::dialog_buttons(ui, |ui| {
                        let yes = ui.button("Yes").clicked();
                        let no = ui.button("No").clicked();
                        (yes, no)
                    })
                });
            if decision.inner.0 {
                self.editor_page_state.confirm_log_upload = None;
                self.start_log_upload(ui.ctx(), pending);
            } else if decision.inner.1 || widgets::dialog_escape(ui.ctx(), &decision) {
                self.editor_page_state.confirm_log_upload = None;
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

#[cfg(test)]
mod edit_instance_shell_tests {
    use super::*;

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
            assert!(!page.help_page(None).is_empty());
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
        };
        let traits = InstancePageTraits::inspect(&inst);
        assert!(EditPage::CoreMods.should_display(&traits, false));
        assert!(EditPage::NilMods.should_display(&traits, false));
        assert!(EditPage::DataPacks.should_display(&traits, false));
        assert!(EditPage::TexturePacks.should_display(&traits, false));
        assert!(!EditPage::ManagedPack.should_display(&traits, false));
        assert!(EditPage::ManagedPack.should_display(&traits, true));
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
    }
}
