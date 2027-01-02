use crate::ui::localization::tr;
use super::*;
use super::instance_path_warning::{self, FolderChoice};

fn folder_picker_options(root: &Path, field: &str, current: &str) -> (&'static str, PathBuf) {
    let title = match field {
        "Instances:" => "Instance Folder",
        "Instance Template:" => "Instance Template Folder",
        "Instance Icons:" => "Icons Folder",
        "Mods (Quick Access):" => "Mods Folder",
        "Auto Downloaded Java:" => "Java Folder",
        "Skins:" => "Skins Folder",
        "Downloads:" => "Downloads Folder",
        _ => "Additional Instance Folder",
    };
    let start = root.join(current.trim());
    (title, crate::instances::components::strip_windows_verbatim(start))
}

fn settings_folder_path(root: &Path, selected: &Path) -> String {
    use crate::instances::components::strip_windows_verbatim;
    let root = strip_windows_verbatim(root.to_owned());
    let selected = strip_windows_verbatim(selected.to_owned());
    let display = |path: &Path| path.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    if let Ok(relative) = selected.strip_prefix(&root) {
        return if relative.as_os_str().is_empty() { ".".to_owned() } else { display(relative) };
    }
    // Upstream FS::NormalizePath also relativizes siblings sharing the profile name prefix.
    if display(&selected).starts_with(&display(&root))
        && let Some(parent) = root.parent()
        && let Ok(relative) = selected.strip_prefix(parent)
    {
        return format!("../{}", display(relative));
    }
    display(&selected)
}

pub(in crate::ui) enum SettingsMessageModal {
    SelectJava {
        major: Option<u32>,
        list: java_discovery::JavaList,
    },
    ConfirmInstanceFolder {
        choice: FolderChoice,
        warning: &'static str,
        state: MessageBoxState,
    },
    RemoveJava {
        path: PathBuf,
        name: String,
        state: MessageBoxState,
    },
    RemoveAccount {
        uuid: String,
        state: MessageBoxState,
    },
    MissingMsaClientId {
        state: MessageBoxState,
    },
    Notice {
        id: &'static str,
        title: String,
        icon: MessageBoxIcon,
        body: String,
        state: MessageBoxState,
    },
}

#[derive(Clone, Copy)]
enum AccountAction {
    AddMicrosoft,
    AddOffline,
    Refresh,
    Remove,
    SetDefault,
    NoDefault,
    MoveUp,
    MoveDown,
    ManageSkins,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingPage {
    General,
    Language,
    Appearance,
    Minecraft,
    Java,
    Accounts,
    Services,
    Tools,
    Proxy,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum MinecraftSubTab {
    #[default]
    General,
    Tweaks,
    CustomCommands,
    EnvironmentVariables,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum JavaSubTab {
    #[default]
    General,
    Installations,
}

impl Launcher {
    pub(super) fn settings(&mut self, ui: &mut Ui, page: &mut SettingPage, body_height: f32) -> bool {
        if self.settings_initial_pastebin.is_none() {
            self.settings_initial_pastebin = Some(self.preferences.pastebin_service.clone());
        }
        let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
        let (base_bg, _) = Self::prism_base_colors(ui.visuals());
        let frame_border = ui.visuals().widgets.noninteractive.bg_stroke;
        let container_height = body_height.max(364.0);
        let footer_height = 24.0;
        let footer_margin = 6.0;
        let mut footer_action = (false, false, false);
        let modal_open = self.pending_settings_modal.is_some();

        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), container_height),
            Layout::left_to_right(Align::Min),
            |ui| {
                if modal_open {
                    ui.disable();
                }
                ui.spacing_mut().item_spacing.x = 6.0;
                let navigation_font = widgets::page_navigation_font(ui);
                let label_inset = if cfg!(target_os = "linux") { 41.0 } else { 39.0 };
                let page_list_width = ["General", "Language", "Appearance", "Minecraft", "Java", "Accounts", "Services", "Tools", "Proxy"]
                    .iter().map(|label| ui.painter().layout_no_wrap(tr(label).into_owned(), navigation_font.clone(), Color32::WHITE).size().x + label_inset)
                    .fold(118.0_f32, f32::max).min((ui.available_width() * 0.45).max(118.0));
                const PAGE_ROW_HEIGHT: f32 = 32.0;
                egui::Frame::new()
                    .fill(base_bg)
                    .stroke(frame_border)
                    .corner_radius(0.0)
                    .inner_margin(Margin::same(1))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            let ctx = ui.ctx().clone();
                            let navigation = ui.make_persistent_id("settings_pages_accessibility");
                            accessibility::container(&ctx, navigation, egui::accesskit::Role::TabList, "Settings pages");
                            ctx.with_accessibility_parent(navigation, || {
                                let inner_w = page_list_width - 4.0;
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.set_width(inner_w);
                                ui.set_max_width(inner_w);
                                ui.set_min_height((container_height - 4.0).max(360.0));
                                let pages = [
                                    (SettingPage::General, "General", "settings"),
                                    (SettingPage::Language, "Language", "language"),
                                    (SettingPage::Appearance, "Appearance", "appearance"),
                                    (SettingPage::Minecraft, "Minecraft", "minecraft"),
                                    (SettingPage::Java, "Java", "java"),
                                    (SettingPage::Accounts, "Accounts", "accounts"),
                                    (SettingPage::Services, "Services", "worlds"),
                                    (SettingPage::Tools, "Tools", "externaltools"),
                                    (SettingPage::Proxy, "Proxy", "proxy"),
                                ];
                                let mut requested = None;
                                for (index, (section, label, icon)) in pages.iter().copied().enumerate() {
                                    let label = tr(label);
                                    let label = label.as_ref();
                                    let is_selected = *page == section;
                                    let (_, rect) = ui.allocate_space(vec2(inner_w, PAGE_ROW_HEIGHT));
                                    let id = ui.make_persistent_id(("settings-page", index));
                                    let resp = ui.interact(rect, id, Sense::click());
                                    let painter = ui.painter().with_clip_rect(rect);
                                    if is_selected {
                                        painter.rect_filled(rect, 0.0, highlight_bg);
                                    } else if resp.hovered() {
                                        painter.rect_filled(rect, 0.0, ui.visuals().widgets.hovered.bg_fill);
                                    }
                                    let icon_rect = egui::Rect::from_min_size(
                                        pos2(rect.left() + 4.0, rect.center().y - 12.0),
                                        vec2(24.0, 24.0),
                                    );
                                    if let Some(texture) = self.artwork.glyphs.get(icon) {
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
                                        label,
                                        navigation_font.clone(),
                                        text_color,
                                    );
                                    accessibility::selectable(&resp, egui::accesskit::Role::Tab, label, is_selected);
                                    accessibility::paint_focus(ui, &resp);
                                    if resp.clicked() {
                                        resp.request_focus();
                                        requested = Some(index);
                                    }
                                    if resp.has_focus() && !ctx.memory(|memory| memory.any_popup_open()) {
                                        ui.memory_mut(|memory| memory.set_focus_lock_filter(id, egui::EventFilter {
                                            vertical_arrows: true,
                                            ..Default::default()
                                        }));
                                        let next = ui.input_mut(|input| {
                                            if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                                                Some(index.saturating_sub(1))
                                            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                                                Some((index + 1).min(pages.len() - 1))
                                            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::Home) {
                                                Some(0)
                                            } else if input.consume_key(egui::Modifiers::NONE, egui::Key::End) {
                                                Some(pages.len() - 1)
                                            } else {
                                                None
                                            }
                                        });
                                        if next.is_some() {
                                            requested = next;
                                        }
                                    }
                                }
                                if let Some(index) = requested {
                                    *page = pages[index].0;
                                    let id = ui.make_persistent_id(("settings-page", index));
                                    ui.memory_mut(|memory| memory.request_focus(id));
                                }
                            });
                        });
                    });

                let right_width = (ui.available_width() - 6.0).max(240.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.set_width(right_width);
                    ui.set_max_width(right_width);
                    let right_top = ui.cursor().top();
                    let page_title = match page {
                        SettingPage::General => "General",
                        SettingPage::Language => "Language",
                        SettingPage::Appearance => "Appearance",
                        SettingPage::Minecraft => "Minecraft",
                        SettingPage::Java => "Java",
                        SettingPage::Accounts => "Accounts",
                        SettingPage::Services => "Services",
                        SettingPage::Tools => "Tools",
                        SettingPage::Proxy => "Proxy",
                    };
                    ui.add_space(6.0);
                    widgets::page_heading_label(ui, page_title);
                    ui.add_space(6.0);

                    let footer_top = right_top + container_height - footer_height - footer_margin;
                    let page_rect = egui::Rect::from_min_max(
                        ui.cursor().min,
                        pos2(ui.cursor().left() + right_width, footer_top - footer_margin),
                    );
                    let page_height = page_rect.height();
                    {
                        let mut page_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(page_rect)
                                .layout(Layout::top_down(Align::Min)),
                        );
                        page_ui.shrink_clip_rect(page_rect);
                        let ui = &mut page_ui;
                        ui.set_min_height(page_height);
                        ui.set_max_height(page_height);
                        ui.set_width(right_width);
                        ui.set_max_width(right_width);
                        ui.spacing_mut().item_spacing.y = 5.0;
                        match page {
                            SettingPage::General => {
                                settings_scroll_frame(ui, "settings_general_scroll", right_width, page_height, |ui| {
                                    self.general_settings(ui);
                                });
                            }
                            SettingPage::Services => {
                                settings_scroll_frame(ui, "settings_services_scroll", right_width, page_height, |ui| {
                                    self.services_settings(ui);
                                });
                            }
                            SettingPage::Tools => {
                                settings_scroll_frame(ui, "settings_tools_scroll", right_width, page_height, |ui| {
                                    self.tools_settings(ui);
                                });
                            }
                            SettingPage::Language => self.language_settings(ui, right_width, page_height),
                            SettingPage::Appearance => settings_scroll_frame(ui, "settings_appearance_scroll", right_width, page_height, |ui| self.appearance_settings(ui)),
                            SettingPage::Minecraft => self.minecraft_settings(ui, right_width, page_height),
                            SettingPage::Java => self.java_settings(ui, right_width, page_height),
                            SettingPage::Accounts => self.account_settings(ui, right_width, page_height),
                            SettingPage::Proxy => self.proxy_settings(ui),
                        }
                    }
                    if matches!(self.dialog, Some(Dialog::Skins(_))) {
                        return;
                    }

                    let footer_rect = egui::Rect::from_min_size(
                        pos2(page_rect.left(), footer_top),
                        vec2(right_width, footer_height),
                    );
                    footer_action = {
                        let mut footer_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(footer_rect)
                                .layout(Layout::right_to_left(Align::Center)),
                        );
                        let ui = &mut footer_ui;
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.spacing_mut().button_padding = vec2(8.0, 4.0);
                        let btn_size = vec2(78.0, footer_height);
                        let help = ui.add(egui::Button::new(tr("Help")).min_size(btn_size)).clicked();
                        let cancel = ui.add(egui::Button::new(tr("Cancel")).min_size(btn_size)).clicked();
                        let ok = ui.add(egui::Button::new(tr("OK")).min_size(btn_size)).clicked();
                        (help, cancel, ok)
                    };
                    ui.allocate_space(vec2(right_width, (right_top + container_height - ui.cursor().top()).max(0.0)));
                });
            },
        );

        let (help, cancel, ok) = footer_action;
        if matches!(self.dialog, Some(Dialog::Skins(_))) {
            return false;
        }
        if help {
            let slug = match page {
                SettingPage::General | SettingPage::Appearance => "Launcher-settings",
                SettingPage::Language => "Language-settings",
                SettingPage::Minecraft => "Minecraft-settings",
                SettingPage::Java => "Java-settings",
                SettingPage::Accounts => "getting-started/adding-an-account",
                SettingPage::Services => "APIs",
                SettingPage::Tools => "Tools",
                SettingPage::Proxy => "Proxy-settings",
            };
            ui.ctx()
                .open_url(egui::OpenUrl::new_tab(format!("https://prismlauncher.org/wiki/help-pages/{slug}")));
        }
        if cancel {
            self.restore_settings_backup(ui.ctx());
            return false;
        }
        if ok && self.apply_settings_changes() {
            return false;
        }
        self.render_settings_modal(ui.ctx(), page, ui.is_enabled());
        true
    }

    pub(super) fn apply_settings_changes(&mut self) -> bool {
        #[cfg(target_os = "macos")]
        let folder_access = self.folder_access.prepare(&self.store.root, &self.preferences);
        let requested = self.configured_folder(&self.preferences.instances_folder, "instances");
        let replacement_store = if self.store.matches_locations(&requested, &self.preferences.additional_instance_dirs) {
            None
        } else {
            if self.any_launch_active() || !self.instance_downloads.is_empty() || self.modpack_install.is_some() {
                self.show_error(anyhow::anyhow!("Wait for the running instance or download before switching the instances folder"));
                return false;
            }
            if !self.flush_all_native_editors() {
                return false;
            }
            match Store::with_instance_dirs(self.store.root.clone(), requested, &self.preferences.additional_instance_dirs) {
                Ok(store) => Some(store),
                Err(error) => {
                    self.show_error(error.context("Open the configured instances folder"));
                    return false;
                }
            }
        };
        self.preferences.normalize_download_servers();
        #[cfg(target_os = "macos")]
        let previous_bookmarks = folder_access.as_ref().map(|(bookmarks, _)| {
            std::mem::replace(&mut self.preferences.macos_folder_bookmarks, bookmarks.clone())
        });
        match self.preferences.write(&self.store.root) {
            Ok(()) => {
                #[cfg(target_os = "macos")]
                if let Some((_, pending)) = folder_access {
                    self.folder_access.keep(pending);
                }
                self.java_discovery = JavaDiscovery::default();
                let sorting_changed = self.settings_backup.take().is_some_and(|backup| {
                    backup.instance_sorting != self.preferences.instance_sorting
                });
                self.clear_settings_ui_state();
                self.apply_icons_folder();
                self.artwork.invalidate_account_faces();
                self.apply_http_config();
                let switched = replacement_store.is_some();
                if let Some(store) = replacement_store {
                    self.listing_worker = None;
                    self.first_listing_deadline = None;
                    self.store = store;
                    self.instance_uuids.clear();
                    self.instance_listing_stamp = None;
                    self.edit_return = None;
                    self.clear_editor_state();
                    self.editor_tab_caches = EditorTabCaches::default();
                    self.instance_badges.clear();
                }
                // LastLaunch takes effect on the next model load. Saving
                // that preference alone leaves the current grid in place.
                if switched || (sorting_changed && self.preferences.instance_sorting != "By last launched") {
                    self.reload();
                }
                let bad_pinned =
                    unresolvable_pinned_java_paths(&self.preferences.pinned_java_paths);
                if !bad_pinned.is_empty() {
                    let list = bad_pinned
                        .into_iter()
                        .map(|(major, path)| format!("Java {major}: {path}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let body = format!(
                        "The following pinned Java paths could not be found on your system. They were saved anyway, \
                         but instances needing those versions will fall back to the usual detection.\n\n{list}"
                    );
                    let continuation =
                        if self.edit_return.is_some() || self.new_instance_draft.is_some() {
                            MessageContinuation::ResumeAfterSettings
                        } else {
                            MessageContinuation::None
                        };
                    self.open_message_box(
                        MessageBoxSpec::warning(
                            "pinned-java-warning",
                            "Pinned Java Installations",
                            body,
                        )
                        .with_buttons([MessageButton::ok()])
                        .with_default("ok"),
                        continuation,
                    );
                }
                true
            }
            Err(error) => {
                #[cfg(target_os = "macos")]
                if let Some(bookmarks) = previous_bookmarks {
                    self.preferences.macos_folder_bookmarks = bookmarks;
                }
                self.show_error(error.context("Saving launcher settings"));
                false
            }
        }
    }

    pub(super) fn general_settings(&mut self, ui: &mut Ui) {
        settings_group_box(ui, "User Interface", |ui| {
            ui.label(tr("Instance Sorting"));
            for (val, label) in [
                ("By name", "By name"),
                ("By last launched", "By last launched"),
                ("By total time played", "By total time played"),
            ] {
                let mut current = self.preferences.instance_sorting.as_str();
                if prism_radio(ui, &mut current, val, label).changed() {
                    self.preferences.instance_sorting = val.into();
                }
            }
            ui.add_space(4.0);
            ui.label(tr("Instance Renaming"));
            for (val, label) in [
                ("Ask what to do", "Ask what to do"),
                ("Always rename the folder", "Always rename the folder"),
                ("Never rename the folder", "Never rename the folder"),
            ] {
                let mut current = self.preferences.instance_renaming.as_str();
                if prism_radio(ui, &mut current, val, label).changed() {
                    self.preferences.instance_renaming = val.into();
                }
            }
            ui.add_space(4.0);
            prism_checkbox(ui, &mut self.preferences.show_menu_bar, "Replace toolbar with menubar")
                .on_hover_text(tr("The menubar is more friendly for keyboard-driven interaction."));
            prism_checkbox(
                ui,
                &mut self.preferences.edit_instance_on_double_click,
                "Open Edit window on instance double-click",
            )
            .on_hover_text(tr("Opens the edit instance window on double-clicking an instance instead of running the instance."));
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Updater", |ui| {
            prism_checkbox(
                ui,
                &mut self.preferences.check_updates,
                "Check for updates automatically",
            );
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(tr("How Often?"));
                let mut hours = self.preferences.effective_update_interval_hours();
                if settings_spinbox(
                    ui,
                    &mut hours,
                    SpinboxSpec {
                        label: "Update interval",
                        range: 0..=168,
                        width: 136.0,
                        prefix: "Every ",
                        suffix: " hours",
                        zero_label: Some("On Launch"),
                        ..Default::default()
                    },
                ) {
                    self.preferences.set_update_interval_hours(hours);
                }
            })
            .response
            .on_hover_text(tr("Checks on every launch. Set to 0 to turn off repeat checks while the launcher is open."));
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Folders", |ui| {
            let inner_w = ui.available_width();
            let label_w = 136.0_f32;
            let btn_w = 75.0_f32;
            let field_w = (inner_w - label_w - btn_w - 16.0).max(120.0);
            let mut folder_row = |label: &str, tooltip: Option<&str>, path: &mut String, primary: bool| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let lbl = ui.add_sized([label_w, 22.0], egui::Label::new(tr(label)));
                    let label_id = lbl.id;
                    if let Some(tip) = tooltip {
                        lbl.on_hover_text(tr(tip));
                    }
                    ui.add_sized([field_w, 22.0], egui::TextEdit::singleline(path)).labelled_by(label_id);
                    if ui.add_sized([btn_w, 22.0], egui::Button::new(tr("Browse"))).clicked()
                    {
                        let (title, start) = folder_picker_options(&self.store.root, label, path);
                        if let Some(picked) = rfd::FileDialog::new().set_title(tr(title)).set_directory(start).pick_folder() {
                            if primary {
                                return Some(picked);
                            }
                            *path = settings_folder_path(&self.store.root, &picked);
                        }
                    }
                    None
                }).inner
            };
            let picked_primary = folder_row("Instances:", None, &mut self.preferences.instances_folder, true);
            folder_row(
                "Instance Template:",
                Some("Folder that may get copied to new instances on creation, can be toggled per instance. Useful for options.txt."),
                &mut self.preferences.template_folder,
                false,
            );
            folder_row("Instance Icons:", None, &mut self.preferences.icons_folder, false);
            folder_row("Mods (Quick Access):", None, &mut self.preferences.mods_folder, false);
            folder_row(
                "Auto Downloaded Java:",
                Some("Folder where Prism Launcher stores automatically downloaded Java versions. Do NOT set this to your system Java installation."),
                &mut self.preferences.auto_java_folder,
                false,
            );
            folder_row("Skins:", None, &mut self.preferences.skins_folder, false);
            folder_row("Downloads:", None, &mut self.preferences.downloads_folder, false);
            if let Some(picked) = picked_primary {
                self.try_use_primary_instance_dir(picked);
            }
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Additional Instance Folders", |ui| {
            let (base_bg, alt_bg) = Self::prism_base_colors(ui.visuals());
            let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
            let border = ui.visuals().widgets.noninteractive.bg_stroke;
            let list_w = ui.available_width().max(120.0);
            egui::Frame::new()
                .fill(base_bg)
                .stroke(border)
                .corner_radius(0.0)
                .inner_margin(Margin::same(1))
                .show(ui, |ui| {
                    ui.set_width((list_w - 4.0).max(80.0));
                    ui.set_height(92.0);
                    egui::ScrollArea::vertical()
                        .id_salt("additional_inst_dirs_list")
                        .auto_shrink([false, false])
                        .max_height(90.0)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            if self.preferences.additional_instance_dirs.is_empty() {
                                ui.allocate_ui_with_layout(
                                    vec2(ui.available_width(), 88.0),
                                    Layout::centered_and_justified(egui::Direction::TopDown),
                                    |ui| {
                                        ui.label(RichText::new(tr("No additional instance folders.")).weak());
                                    },
                                );
                            } else {
                                for (idx, dir) in self.preferences.additional_instance_dirs.iter().enumerate() {
                                    let is_sel = self.selected_additional_inst_dir == Some(idx);
                                    let (rect, resp) = ui.allocate_exact_size(
                                        vec2(ui.available_width(), 22.0),
                                        Sense::click(),
                                    );
                                    let bg = if is_sel {
                                        highlight_bg
                                    } else if resp.hovered() {
                                        ui.visuals().widgets.hovered.bg_fill
                                    } else if idx % 2 == 1 {
                                        alt_bg
                                    } else {
                                        base_bg
                                    };
                                    ui.painter().rect_filled(rect, 0.0, bg);
                                    let fg = if is_sel { highlight_fg } else { ui.visuals().text_color() };
                                    ui.painter().with_clip_rect(rect).text(
                                        pos2(rect.left() + 6.0, rect.center().y),
                                        Align2::LEFT_CENTER,
                                        dir,
                                        FontId::proportional(12.0),
                                        fg,
                                    );
                                    if resp.clicked() {
                                        self.selected_additional_inst_dir = Some(idx);
                                    }
                                }
                            }
                        });
                });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let can_remove = self
                        .selected_additional_inst_dir
                        .is_some_and(|i| i < self.preferences.additional_instance_dirs.len());
                    if ui
                        .add_enabled(can_remove, egui::Button::new(tr("Remove")).min_size(vec2(75.0, 22.0)))
                        .clicked()
                        && let Some(idx) = self.selected_additional_inst_dir.take()
                        && idx < self.preferences.additional_instance_dirs.len()
                    {
                        self.preferences.additional_instance_dirs.remove(idx);
                    }
                    if ui.add(egui::Button::new(tr("Add")).min_size(vec2(75.0, 22.0))).clicked()
                        && let Some(picked) = rfd::FileDialog::new()
                            .set_title(tr("Additional Instance Folder")).set_directory(&self.store.root).pick_folder()
                    {
                        self.try_add_additional_instance_dir(&picked);
                    }
                });
            });
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Mods and Modpacks", |ui| {
            prism_checkbox(
                ui,
                &mut self.preferences.downloads_dir_watch_recursive,
                "Check subfolders for blocked mods",
            )
            .on_hover_text(tr("When enabled, in addition to the downloads folder, its sub folders will also be searched when looking for resources (e.g. when looking for blocked mods on CurseForge)."));
            prism_checkbox(
                ui,
                &mut self.preferences.downloads_dir_move,
                "Move blocked mods instead of copying them",
            )
            .on_hover_text(tr("When enabled, it will move blocked resources instead of copying them."));
            let mut keep_meta = !self.preferences.mod_metadata_disabled;
            if prism_checkbox(ui, &mut keep_meta, "Keep track of mod metadata")
                .on_hover_text(tr("Store version information provided by mod providers (like Modrinth or CurseForge) for mods."))
                .changed()
            {
                self.preferences.mod_metadata_disabled = !keep_meta;
            }
            if self.preferences.mod_metadata_disabled {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "Warning: Disabling mod metadata may also disable some QoL features, such as mod updating!",
                );
            }
            let mut auto_deps = !self.preferences.mod_dependencies_disabled;
            if prism_checkbox(ui, &mut auto_deps, "Install dependencies automatically")
                .on_hover_text(tr("Automatically detect, install, and update mod dependencies."))
                .changed()
            {
                self.preferences.mod_dependencies_disabled = !auto_deps;
            }
            prism_checkbox(
                ui,
                &mut self.preferences.show_mod_incompat,
                "Detect and show mod incompatibilities (experimental)",
            )
            .on_hover_text(tr("Currently this just shows mods which are not marked as compatible with the current Minecraft version."));
            let mut prompt_update = !self.preferences.skip_modpack_update_prompt;
            if prism_checkbox(
                ui,
                &mut prompt_update,
                "Suggest to update an existing instance during modpack installation",
            )
            .on_hover_text(tr("When creating a new modpack instance, suggest updating an existing instance instead."))
            .changed()
            {
                self.preferences.skip_modpack_update_prompt = !prompt_update;
            }
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(tr("Mod Update Channel:"));
                egui::ComboBox::from_id_salt("mod_update_channel")
                    .selected_text(&self.preferences.mod_update_channel)
                    .width(210.0)
                    .show_ui(ui, |ui| {
                        for opt in &[
                            "All (Release, Beta, Alpha)",
                            "Release only",
                            "Release and Beta",
                        ] {
                            ui.selectable_value(&mut self.preferences.mod_update_channel, (*opt).into(), *opt);
                        }
                    });
            });
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Instance Creation", |ui| {
            prism_checkbox(
                ui,
                &mut self.preferences.download_game_files,
                "Download game files during instance creation",
            )
            .on_hover_text(tr("Downloads required game files while creating the instance. Disable this to skip the initial download and fetch files when the instance is launched instead."));
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Console", |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Log History Limit:"));
                settings_spinbox(
                    ui,
                    &mut self.preferences.console_max_lines,
                    SpinboxSpec {
                        label: "Log history limit",
                        range: 0..=1_000_000,
                        step: 10_000,
                        width: 136.0,
                        suffix: " lines",
                        ..Default::default()
                    },
                );
            });
            prism_checkbox(
                ui,
                &mut self.preferences.console_overflow_stop,
                "Stop logging when log overflows",
            );
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Tasks", |ui| {
            let label_w = 180.0_f32;
            let spin_w = 96.0_f32;
            let mut task_row = |label: &str, val: &mut u32, range: std::ops::RangeInclusive<u32>, suffix: &str, tip: Option<&str>| {
                ui.horizontal(|ui| {
                    let lbl = ui.add_sized([label_w, 22.0], egui::Label::new(label));
                    if let Some(tip) = tip {
                        lbl.on_hover_text(tip);
                    }
                    settings_spinbox(
                        ui,
                        val,
                        SpinboxSpec {
                            label: label.trim_end_matches(':'),
                            range,
                            width: spin_w,
                            suffix,
                            ..Default::default()
                        },
                    );
                });
            };
            task_row("Concurrent Task Limit:", &mut self.preferences.concurrent_tasks, 1..=50, "", None);
            task_row("Concurrent Download Limit:", &mut self.preferences.concurrent_downloads, 1..=50, "", None);
            task_row("Network Retry Limit:", &mut self.preferences.network_retry_limit, 0..=10, "", None);
            task_row(
                "HTTP Timeout:",
                &mut self.preferences.request_timeout_secs,
                1..=600,
                "s",
                Some("Seconds to wait until the requests are terminated"),
            );
        });
    }

    pub(super) fn language_settings(&mut self, ui: &mut Ui, width: f32, height: f32) {
        // Leave room for the regional standards checkbox and its spacing above the footer.
        self.render_language_selector(ui, width, height - 12.0);
    }

    pub(super) fn render_language_selector(&mut self, ui: &mut Ui, width: f32, height: f32) {
        let show_status = self.localization.loading || self.localization.error.is_some()
            || self.localization.languages.iter().any(|lang| lang.id == self.preferences.language && !lang.local);
        let table_h = (height - if show_status { 90.0 } else { 66.0 }).max(140.0);
        let col_comp = 108.0_f32;
        let col_lang = (width - col_comp - 8.0).max(120.0);
        let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
        let (base_bg, alt_bg) = Self::prism_base_colors(ui.visuals());

        let ctx = ui.ctx().clone();
        let list = ui.make_persistent_id("language_accessibility_list");
        accessibility::container(&ctx, list, egui::accesskit::Role::ListBox, &tr("Languages"));
        let languages = self.localization.languages.clone();
        ctx.with_accessibility_parent(list, || settings_table_frame(
            ui,
            TableFrameSpec {
                id_salt: "language_table",
                width,
                height: table_h,
                headers: &[("Language", col_lang), ("Completeness", col_comp)],
                empty_hint: None,
                row_count: languages.len(),
            },
            |ui, idx, row_w| {
                let language = &languages[idx];
                let name = &language.name;
                let pct = language.completeness.map_or_else(|| tr("Local").into_owned(), |pct| format!("{}%", localization::number(&format!("{pct:.1}"))));
                let is_selected = self.preferences.language == language.id;
                let (_, rect) = ui.allocate_space(vec2(row_w, 18.0));
                let resp = ui.interact(rect, list.with(&language.id), Sense::click());
                let bg = if is_selected {
                    highlight_bg
                } else if resp.hovered() {
                    ui.visuals().widgets.hovered.bg_fill
                } else if idx % 2 == 1 {
                    alt_bg
                } else {
                    base_bg
                };
                ui.painter().rect_filled(rect, 0.0, bg);
                let fg = if is_selected { highlight_fg } else { ui.visuals().text_color() };
                ui.painter().text(
                    pos2(rect.left() + 6.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    name,
                    FontId::proportional(12.0),
                    fg,
                );
                ui.painter().text(
                    pos2(rect.left() + col_lang + 6.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    &pct,
                    FontId::proportional(12.0),
                    fg,
                );
                accessibility::selectable(&resp, egui::accesskit::Role::ListBoxOption, name, is_selected);
                ctx.accesskit_node_builder(resp.id, |node| {
                    node.set_description(localization::tr_args("Translation completeness %1", &[&pct]));
                });
                accessibility::paint_focus(ui, &resp);
                if resp.gained_focus() {
                    resp.scroll_to_me(None);
                }
                if resp.clicked() {
                    resp.request_focus();
                    self.localization.select(&mut self.preferences.language, &language.id);
                    ctx.request_repaint();
                }
                if resp.has_focus() {
                    ctx.memory_mut(|memory| memory.set_focus_lock_filter(resp.id, egui::EventFilter {
                        vertical_arrows: true,
                        ..Default::default()
                    }));
                    let target = ui.input_mut(|input| {
                        let key = |input: &mut egui::InputState, key| input.consume_key(egui::Modifiers::NONE, key);
                        if key(input, egui::Key::ArrowUp) {
                            Some(idx.saturating_sub(1))
                        } else if key(input, egui::Key::ArrowDown) {
                            Some((idx + 1).min(languages.len() - 1))
                        } else if key(input, egui::Key::Home) {
                            Some(0)
                        } else if key(input, egui::Key::End) {
                            Some(languages.len() - 1)
                        } else {
                            None
                        }
                    });
                    if let Some(target) = target {
                        let id = &languages[target].id;
                        ctx.memory_mut(|memory| memory.request_focus(list.with(id)));
                        self.localization.select(&mut self.preferences.language, id);
                        ctx.request_repaint();
                    }
                }
            },
        ));
        if show_status {
            ui.horizontal(|ui| {
                if self.localization.loading {
                    ui.spinner();
                    ui.label(tr("Downloading translations..."));
                } else if let Some(error) = &self.localization.error {
                    ui.label(tr("Translation download failed")).on_hover_text(error);
                } else if languages.iter().find(|lang| lang.id == self.preferences.language).is_some_and(|lang| !lang.local) {
                    ui.label(tr("Translation is not downloaded."));
                }
            });
        }
        ui.add_space(6.0);
        rich_text::render(ui, &localization::tr_args(
            "Don't see your language or the quality is poor?<br/><a href=\"%1\">Help us with translations!</a>",
            &["https://hosted.weblate.org/projects/prismlauncher/launcher/"],
        ));
        ui.add_space(4.0);
        prism_checkbox(
            ui,
            &mut self.preferences.use_system_locale,
            "Use system regional standards",
        );
    }

    // Theme changes take effect immediately, independently of the other settings draft.
    fn persist_appearance_selection(&mut self) {
        if let Some(saved) = &mut self.settings_backup {
            saved.theme = self.preferences.theme.clone();
            saved.theme_name.clone_from(&self.preferences.theme_name);
            saved.icon_theme.clone_from(&self.preferences.icon_theme);
            if let Err(err) = saved.write(&self.store.root) {
                self.show_error(err);
            }
        }
    }

    pub(super) fn render_theme_and_icon_selectors(&mut self, ui: &mut Ui) {
        settings_group_box(ui, "", |ui| {
            let inner_w = ui.available_width();
            let label_w = 52.0_f32;
            let btn_w = 92.0_f32;
            let combo_w = (inner_w - label_w - btn_w - 16.0).max(70.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.add_sized([label_w, 22.0], egui::Label::new(tr("Theme:")));
                let selected_id = self
                    .theme_registry
                    .canonical_id(&self.preferences.theme_name)
                    .unwrap_or_else(|| self.active_theme.id.clone());
                let selected_label = self
                    .theme_registry
                    .descriptors()
                    .iter()
                    .find(|d| d.id == selected_id)
                    .map(|d| self.theme_registry.display_name(d).into_owned())
                    .unwrap_or_else(|| self.preferences.theme_name.clone());
                let os_dark = self.os_dark_mode(ui.ctx());
                let descriptors = self.theme_registry.descriptors().to_vec();
                let response = egui::ComboBox::from_id_salt("app_theme")
                    .selected_text(selected_label.clone())
                    .width(combo_w)
                    .show_ui(ui, |ui| {
                        for desc in descriptors {
                            let selected = desc.id == selected_id;
                            let mut resp = ui.selectable_label(selected, self.theme_registry.display_name(&desc));
                            if !desc.tooltip.is_empty() {
                                resp = resp.on_hover_text(tr(&desc.tooltip));
                            }
                            if resp.clicked() {
                                let resolved = self.theme_registry.resolve(&desc.id, os_dark);
                                self.preferences.theme_name = desc.name.clone();
                                self.preferences.theme =
                                    Self::theme_pref_for_id(&desc.id, resolved.color_scheme);
                                self.apply_theme(ui.ctx());
                                self.persist_appearance_selection();
                            }
                        }
                    });
                super::accessibility::combo_value(&response.response, &tr("Theme:"), &selected_label);
                if ui.add_sized([btn_w, 22.0], egui::Button::new(tr("Open Folder"))).clicked() {
                    self.open_subfolder("themes");
                }
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.add_sized([label_w, 22.0], egui::Label::new(tr("Icons:")));
                let selected_icon_id = self
                    .artwork
                    .icon_registry
                    .canonical_id(&self.preferences.icon_theme)
                    .unwrap_or_else(|| self.artwork.icon_theme.id().to_owned());
                let selected_icon_label = self
                    .artwork
                    .icon_registry
                    .descriptors()
                    .iter()
                    .find(|d| d.id == selected_icon_id)
                    .map(|d| if d.is_custom { d.name.clone() } else { tr(&d.name).into_owned() })
                    .unwrap_or_else(|| self.preferences.icon_theme.clone());
                let descriptors = self.artwork.icon_registry.descriptors().to_vec();
                let mut icons_changed = false;
                let response = egui::ComboBox::from_id_salt("app_icons")
                    .selected_text(selected_icon_label.clone())
                    .width(combo_w)
                    .show_ui(ui, |ui| {
                        for desc in descriptors {
                            let selected = desc.id == selected_icon_id;
                            let mut resp = ui.selectable_label(selected, if desc.is_custom { std::borrow::Cow::Borrowed(desc.name.as_str()) } else { tr(&desc.name) });
                            if !desc.comment.is_empty() {
                                resp = resp.on_hover_text(if desc.is_custom { std::borrow::Cow::Borrowed(desc.comment.as_str()) } else { tr(&desc.comment) });
                            }
                            if resp.clicked() {
                                self.preferences.icon_theme = desc.name.clone();
                                icons_changed = true;
                            }
                        }
                    });
                super::accessibility::combo_value(&response.response, &tr("Icons:"), &selected_icon_label);
                if icons_changed {
                    self.artwork.set_icon_theme(ui.ctx(), &self.preferences.icon_theme);
                    self.persist_appearance_selection();
                }
                if ui.add_sized([btn_w, 22.0], egui::Button::new(tr("Open Folder"))).clicked() {
                    self.open_subfolder("iconthemes");
                }
            });
            ui.horizontal(|ui| {
                ui.add_space(label_w + 6.0);
                if ui.add_sized([btn_w, 22.0], egui::Button::new(tr("Reload All"))).clicked() {
                    self.reload_theme_registry();
                    self.artwork.clear_custom_cache();
                    self.apply_theme(ui.ctx());
                    self.flash = "Reloaded themes and icons.".into();
                }
            });
        });
    }

    pub(super) fn appearance_settings(&mut self, ui: &mut Ui) {
        self.render_theme_and_icon_selectors(ui);
        let previous_font = self.preferences.console_font.clone();
        ui.add_space(8.0);
        settings_group_box(ui, "", |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Console Font:"));
                egui::ComboBox::from_id_salt("console_font")
                    .selected_text(&self.preferences.console_font)
                    .width(190.0)
                    .show_ui(ui, |ui| {
                        for font in appearance_preview::console_font_names() {
                            ui.selectable_value(&mut self.preferences.console_font, font.clone(), font);
                        }
                    });
                settings_spinbox(
                    ui,
                    &mut self.preferences.console_font_size,
                    SpinboxSpec {
                        label: "Console font size",
                        range: 5..=16,
                        width: 58.0,
                        ..Default::default()
                    },
                );
            });
        });
        if self.preferences.console_font != previous_font {
            Self::configure_fonts(ui.ctx(), &self.preferences.console_font);
        }
        ui.add_space(8.0);
        settings_group_box(ui, "Preview", |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for icon in &[
                    "new",
                    "centralmods",
                    "viewfolder",
                    "launch",
                    "copy",
                    "export",
                    "delete",
                    "about",
                    "settings",
                ] {
                    self.artwork.glyph(ui, icon, 18.0);
                }
            });
            ui.add_space(6.0);
            let console_width = (ui.available_width() - 4.0).max(240.0);
            appearance_preview::console_with_font(
                ui,
                console_width,
                &self.preferences.console_font,
                self.preferences.console_font_size as f32,
            );
        });
    }

    pub(super) fn minecraft_settings(&mut self, ui: &mut Ui, width: f32, height: f32) {
        ui.spacing_mut().item_spacing.y = 0.0;
        settings_tab_bar(
            ui,
            &mut self.minecraft_subtab,
            &[
                (MinecraftSubTab::General, "General"),
                (MinecraftSubTab::Tweaks, "Tweaks"),
                (MinecraftSubTab::CustomCommands, "Custom Commands"),
                (MinecraftSubTab::EnvironmentVariables, "Environment Variables"),
            ],
            width,
        );
        let pane_h = (height - 25.0).max(120.0);
        settings_tab_pane(ui, width, pane_h, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            let inner_h = ui.available_height().max(100.0);
            let inner_w = ui.available_width().max(100.0);
            match self.minecraft_subtab {
                MinecraftSubTab::General => {
                    settings_scroll_frame(ui, "mc_general_scroll", inner_w, inner_h, |ui| {
                        settings_group_box(ui, "Game Window", |ui| {
                            prism_checkbox(
                                ui,
                                &mut self.preferences.start_maximized,
                                "Start Minecraft maximized",
                            );
                            if self.preferences.start_maximized {
                                ui.colored_label(
                                    ui.visuals().warn_fg_color,
                                    "Warning: The maximized option may not be fully supported on all Minecraft versions.",
                                );
                            }
                            ui.add_space(2.0);
                            ui.horizontal(|ui| {
                                ui.label(tr("Window Size:"));
                                settings_spinbox(
                                    ui,
                                    &mut self.preferences.window_width,
                                    SpinboxSpec {
                                        label: "Game window width",
                                        range: 1..=65_536,
                                        width: 76.0,
                                        ..Default::default()
                                    },
                                );
                                ui.label("×");
                                settings_spinbox(
                                    ui,
                                    &mut self.preferences.window_height,
                                    SpinboxSpec {
                                        label: "Game window height",
                                        range: 1..=65_536,
                                        width: 76.0,
                                        ..Default::default()
                                    },
                                );
                                ui.label(tr("pixels"));
                            });
                            ui.add_space(4.0);
                            prism_checkbox(
                                ui,
                                &mut self.preferences.hide_launcher_on_launch,
                                "When the game window opens, hide the launcher",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.quit_launcher_on_close,
                                "When the game window closes, quit the launcher",
                            );
                        });
                        ui.add_space(8.0);
                        settings_group_box(ui, "Console Window", |ui| {
                            prism_checkbox(
                                ui,
                                &mut self.preferences.show_console_on_launch,
                                "When the game is launched, show the console window",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.show_console_on_crash,
                                "When the game crashes, show the console window",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.hide_console_on_quit,
                                "When the game quits, hide the console window",
                            );
                        });
                        ui.add_space(8.0);
                        settings_group_box(ui, "Game Time", |ui| {
                            prism_checkbox(
                                ui,
                                &mut self.preferences.show_time_spent,
                                "Show time spent playing instances",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.record_time_spent,
                                "Record time spent playing instances",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.show_total_time,
                                "Show the total time played across instances",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.durations_in_hours,
                                "Always show durations in hours",
                            );
                        });
                    });
                }
                MinecraftSubTab::Tweaks => {
                    settings_scroll_frame(ui, "mc_tweaks_scroll", inner_w, inner_h, |ui| {
                        settings_group_box(ui, "Legacy Tweaks", |ui| {
                            prism_checkbox(
                                ui,
                                &mut self.preferences.online_fixes,
                                "Enable online fixes (experimental)",
                            )
                            .on_hover_text(tr("Emulates usages of old online services which are no longer operating. Current fixes include: skin and online mode support."));
                        });
                        ui.add_space(8.0);
                        settings_group_box(ui, "Native Libraries", |ui| {
                            let prefs = &mut self.preferences;
                            native_library_fields(
                                ui,
                                (&mut prefs.use_native_glfw, &mut prefs.glfw_path),
                                (&mut prefs.use_native_openal, &mut prefs.openal_path),
                                (&mut prefs.use_native_sdl, &mut prefs.sdl_path),
                            );
                        });
                        #[cfg(target_os = "linux")]
                        {
                            ui.add_space(8.0);
                            settings_group_box(ui, "Performance", |ui| {
                                prism_checkbox(ui, &mut self.preferences.enable_feral_gamemode, "Enable Feral GameMode");
                                prism_checkbox(ui, &mut self.preferences.enable_mangohud, "Enable MangoHud");
                                ui.add_enabled_ui(!self.preferences.use_zink, |ui| {
                                    prism_checkbox(ui, &mut self.preferences.use_discrete_gpu, "Use discrete GPU")
                                        .on_hover_text(tr("Use the discrete GPU instead of the primary GPU."));
                                });
                                ui.add_enabled_ui(!self.preferences.use_discrete_gpu, |ui| {
                                    prism_checkbox(ui, &mut self.preferences.use_zink, "Use Zink")
                                        .on_hover_text(tr("Use Zink, a Mesa OpenGL driver that implements OpenGL on top of Vulkan. Performance may vary depending on the situation."));
                                });
                            });
                        }
                    });
                }
                MinecraftSubTab::CustomCommands => {
                    egui::ScrollArea::vertical()
                        .id_salt("mc_commands_scroll")
                        .max_height(inner_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.global_custom_commands(ui));
                }
                MinecraftSubTab::EnvironmentVariables => {
                    ui.horizontal(|ui| {
                        let btn_size = vec2(74.0, 22.0);
                        if ui.add(egui::Button::new(tr("Add")).min_size(btn_size)).clicked() {
                            self.selected_env_var_idx = Some(add_environment_variable(&mut self.preferences.env_vars));
                        }
                        if ui.add(egui::Button::new(tr("Remove")).min_size(btn_size)).clicked()
                            && let Some(idx) = self.selected_env_var_idx.take()
                            && idx < self.preferences.env_vars.len()
                        {
                            self.preferences.env_vars.remove(idx);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(egui::Button::new(tr("Clear")).min_size(btn_size)).clicked()
                            {
                                self.preferences.env_vars.clear();
                                self.selected_env_var_idx = None;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    let table_h = (inner_h - 28.0).max(100.0);
                    let col_name = 175.0_f32;
                    let col_val = (inner_w - col_name - 8.0).max(120.0);
                    let (highlight_bg, _) = Self::prism_highlight_colors(ui.visuals());
                    let (base_bg, alt_bg) = Self::prism_base_colors(ui.visuals());
                    let env_len = self.preferences.env_vars.len();
                    settings_table_frame(
                        ui,
                        TableFrameSpec {
                            id_salt: "env_vars_table",
                            width: inner_w,
                            height: table_h,
                            headers: &[("Name", col_name), ("Value", col_val)],
                            empty_hint: None,
                            row_count: env_len,
                        },
                        |ui, idx, row_w| {
                            let is_sel = self.selected_env_var_idx == Some(idx);
                            let bg = if is_sel {
                                highlight_bg.gamma_multiply(0.25)
                            } else if idx % 2 == 1 {
                                alt_bg
                            } else {
                                base_bg
                            };
                            let (k, v) = &mut self.preferences.env_vars[idx];
                            egui::Frame::new().fill(bg).inner_margin(Margin::symmetric(2, 1)).show(ui, |ui| {
                                ui.set_width((row_w - 6.0).max(80.0));
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    let r1 = ui.add_sized([col_name - 8.0, 20.0], egui::TextEdit::singleline(k));
                                    let r2 = ui.add_sized([col_val - 12.0, 20.0], egui::TextEdit::singleline(v));
                                    if r1.gained_focus() || r2.gained_focus() || r1.clicked() || r2.clicked() {
                                        self.selected_env_var_idx = Some(idx);
                                    }
                                });
                            });
                        },
                    );
                }
            }
        });
    }

    pub(super) fn java_settings(&mut self, ui: &mut Ui, width: f32, height: f32) {
        ui.spacing_mut().item_spacing.y = 0.0;
        settings_tab_bar(
            ui,
            &mut self.java_subtab,
            &[
                (JavaSubTab::General, "General"),
                (JavaSubTab::Installations, "Installations"),
            ],
            width,
        );
        let pane_h = (height - 25.0).max(120.0);
        settings_tab_pane(ui, width, pane_h, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            let inner_h = ui.available_height().max(100.0);
            let inner_w = ui.available_width().max(100.0);
            match self.java_subtab {
                JavaSubTab::General => {
                    settings_scroll_frame(ui, "java_general_scroll", inner_w, inner_h, |ui| {
                        settings_group_box(ui, "Java Installation", |ui| {
                            ui.label(tr("Java Executable"));
                            if ui
                                .add(egui::TextEdit::singleline(&mut self.preferences.java).desired_width(ui.available_width()))
                                .changed()
                            {
                                self.java_test_request = None;
                            }
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if ui.add(egui::Button::new(tr("Detect")).min_size(vec2(75.0, 22.0))).clicked() {
                                    self.start_java_discovery(ui.ctx());
                                    self.pending_settings_modal = Some(SettingsMessageModal::SelectJava {
                                        major: None, list: Default::default(),
                                    });
                                }
                                if ui.add(egui::Button::new(tr("Browse")).min_size(vec2(75.0, 22.0))).clicked()
                                    && let Some(picked) = java_discovery::java_file_dialog(None, &self.preferences.java).pick_file()
                                {
                                    self.preferences.java = super::display_path(&picked);
                                    self.java_test_request = None;
                                }
                            });
                            ui.add_space(4.0);
                            prism_checkbox(
                                ui,
                                &mut self.preferences.skip_java_checks,
                                "Skip Java compatibility checks",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.skip_java_wizard,
                                "Skip Java setup prompt on startup",
                            );
                            prism_checkbox(
                                ui,
                                &mut self.preferences.autodetect_java,
                                "Auto-detect Java version",
                            );
                            ui.add_enabled_ui(self.preferences.autodetect_java, |ui| {
                                if !self.preferences.autodetect_java {
                                    self.preferences.autodownload_java = false;
                                }
                                prism_checkbox(
                                    ui,
                                    &mut self.preferences.autodownload_java,
                                    "Auto-download Mojang Java",
                                )
                                .on_hover_text(tr("Automatically downloads and selects the Java build recommended by Mojang."));
                            });
                            ui.add_space(4.0);
                            ui.add_enabled_ui(self.preferences.autodetect_java, |ui| {
                                settings_group_box(ui, "Pinned Java Installations", |ui| {
                                    let label_w = 58.0_f32;
                                    let btn_w = 66.0_f32;
                                    let field_w = (ui.available_width() - label_w - btn_w * 2.0 - 18.0).max(80.0);
                                    for major in [8_u32, 17, 21, 25] {
                                        let key = major.to_string();
                                        let mut path = self
                                            .preferences
                                            .pinned_java_paths
                                            .get(&key)
                                            .cloned()
                                            .unwrap_or_default();
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 5.0;
                                            ui.add_sized([label_w, 22.0], egui::Label::new(localization::tr_args("Java %1:", &[&major.to_string()])));
                                            if ui.add_sized([field_w, 22.0], egui::TextEdit::singleline(&mut path)).changed() {
                                                if path.trim().is_empty() {
                                                    self.preferences.pinned_java_paths.remove(&key);
                                                } else {
                                                    self.preferences.pinned_java_paths.insert(key.clone(), path.clone());
                                                }
                                            }
                                            if ui.add_sized([btn_w, 22.0], egui::Button::new(tr("Browse"))).clicked()
                                                && let Some(picked) = java_discovery::java_file_dialog(Some(major), &path).pick_file()
                                            {
                                                self.preferences.pinned_java_paths.insert(
                                                    key.clone(),
                                                    super::display_path(&picked),
                                                );
                                            }
                                            if ui.add_sized([btn_w, 22.0], egui::Button::new(tr("Detect"))).clicked() {
                                                self.start_java_discovery(ui.ctx());
                                                self.pending_settings_modal = Some(SettingsMessageModal::SelectJava {
                                                    major: Some(major), list: Default::default(),
                                                });
                                            }
                                        });
                                    }
                                });
                            });
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(
                                        self.java_test_request.is_none(),
                                        egui::Button::new(tr("Test Settings")).min_size(vec2(105.0, 22.0)),
                                    )
                                    .clicked()
                                {
                                    if let Some((title, msg)) =
                                        check_jvm_args_warning(&self.preferences.jvm_args)
                                    {
                                        self.pending_settings_modal =
                                            Some(SettingsMessageModal::Notice {
                                                id: "settings-jvm-args-warning",
                                                title: title.to_owned(),
                                                icon: MessageBoxIcon::Warning,
                                                body: msg.to_owned(),
                                                state: MessageBoxState::default(),
                                            });
                                    } else {
                                        let id = self.start_java_test(
                                            ui.ctx(),
                                            self.preferences.launch_settings(),
                                        );
                                        self.java_test_request = Some(id);
                                    }
                                }
                            });
                            if self.java_test_request.is_some() {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(tr("Testing Java…"));
                                });
                            }
                        });
                        ui.add_space(8.0);
                        settings_group_box(ui, "Memory", |ui| {
                            let settings = self.preferences.launch_settings();
                            let mut max = self.preferences.max_mb.unwrap_or(settings.max_mb).clamp(8, 1_048_576);
                            let mut min = self.preferences.min_mb.unwrap_or(settings.min_mb).clamp(8, 1_048_576);
                            let mut permgen = self.preferences.permgen_mb.unwrap_or(128).clamp(4, 1_048_576);
                            let label_w = 175.0_f32;
                            ui.horizontal(|ui| {
                                ui.add_sized([label_w, 22.0], egui::Label::new(tr("Minimum Memory Usage:")));
                                if settings_spinbox(
                                    ui,
                                    &mut min,
                                    SpinboxSpec {
                                        label: "Minimum memory",
                                        range: 8..=1_048_576,
                                        step: 128,
                                        width: 118.0,
                                        suffix: " MiB",
                                        ..Default::default()
                                    },
                                ) {
                                    self.preferences.min_mb = Some(min);
                                    self.java_test_request = None;
                                }
                                ui.label(tr("(-Xms)"));
                            });
                            ui.horizontal(|ui| {
                                ui.add_sized([label_w, 22.0], egui::Label::new(tr("Maximum Memory Usage:")));
                                if settings_spinbox(
                                    ui,
                                    &mut max,
                                    SpinboxSpec {
                                        label: "Maximum memory",
                                        range: 8..=1_048_576,
                                        step: 128,
                                        width: 118.0,
                                        suffix: " MiB",
                                        ..Default::default()
                                    },
                                ) {
                                    self.preferences.max_mb = Some(max);
                                    self.java_test_request = None;
                                }
                                ui.label(tr("(-Xmx)"));
                            });
                            ui.horizontal(|ui| {
                                ui.add_sized([label_w, 22.0], egui::Label::new(tr("PermGen Size:")));
                                if settings_spinbox(
                                    ui,
                                    &mut permgen,
                                    SpinboxSpec {
                                        label: "PermGen memory",
                                        range: 4..=1_048_576,
                                        step: 8,
                                        width: 118.0,
                                        suffix: " MiB",
                                        ..Default::default()
                                    },
                                ) {
                                    self.preferences.permgen_mb = Some(permgen);
                                }
                                ui.label(tr("(-XX:PermSize)"));
                            });
                            ui.add_space(4.0);
                            prism_checkbox(
                                ui,
                                &mut self.preferences.warn_low_memory,
                                "Warn when there is not enough free memory",
                            );
                            if max < min {
                                ui.colored_label(
                                    ui.visuals().warn_fg_color,
                                    "Your maximum memory allocation is below the minimum memory allocation.",
                                );
                            }
                        });
                        ui.add_space(8.0);
                        settings_group_box(ui, "Java Arguments", |ui| {
                            if ui
                                .add(
                                    egui::TextEdit::multiline(&mut self.preferences.jvm_args)
                                        .desired_rows(7)
                                        .desired_width(ui.available_width()),
                                )
                                .changed()
                            {
                                self.java_test_request = None;
                            }
                        });
                    });
                }
                JavaSubTab::Installations => self.java_installations(ui),
            }
        });
    }

    fn account_actions(&self, selected: Option<usize>) -> [(AccountAction, &'static str, bool); 9] {
        use AccountAction::*;
        let account = selected.and_then(|idx| self.accounts.get(idx));
        let ready = account.is_some_and(|account| {
            !self.account_in_use(account)
                && self.account_runtime_state(account) != auth::AccountState::Working
        });
        let online = account.is_some_and(|account| account.account_type == auth::AccountType::Msa);
        let skins_ready = account.is_some_and(|account| self.can_manage_skins(account));
        [
            (AddMicrosoft, "Add Microsoft", true),
            (AddOffline, "Add Offline", true),
            (Refresh, "Refresh", ready && online),
            (Remove, "Remove", ready),
            (SetDefault, "Set Default", ready),
            (NoDefault, "No Default", !self.preferences.active_account.is_empty()),
            (MoveUp, "Move Up", selected.is_some_and(|idx| idx > 0 && idx < self.accounts.len())),
            (MoveDown, "Move Down", selected.is_some_and(|idx| idx + 1 < self.accounts.len())),
            (ManageSkins, "Manage Skins", skins_ready),
        ]
    }

    fn perform_account_action(&mut self, ctx: &Context, action: AccountAction) {
        use AccountAction::*;
        let account = self.selected_account_idx.and_then(|idx| self.accounts.get(idx));
        let key = account.map(|account| account.account_key().to_owned());
        match action {
            AddMicrosoft => {
                if let Some(client_id) = crate::build_config::msa_client_id(Some(&self.preferences.msa_client_id_override)) {
                    self.show_offline_account_input = false;
                    self.start_msa_login(ctx, client_id, msa_login_dialog::MsaLoginContext::SettingsAccounts);
                }
            }
            AddOffline => {
                self.show_offline_account_input = true;
                self.focus_offline_name = true;
                self.offline_name_input.clear();
                self.offline_name_allow_invalid = false;
            }
            Refresh => {
                if let Some(key) = key {
                    if crate::build_config::msa_client_id(Some(&self.preferences.msa_client_id_override)).is_some() {
                        self.account_refresh.request_manual(&key, &self.account_states);
                        ctx.request_repaint();
                    } else {
                        self.pending_settings_modal = Some(SettingsMessageModal::MissingMsaClientId {
                            state: MessageBoxState::default(),
                        });
                    }
                }
            }
            Remove => {
                if let Some(uuid) = key {
                    self.pending_settings_modal = Some(SettingsMessageModal::RemoveAccount {
                        uuid,
                        state: MessageBoxState::default(),
                    });
                }
            }
            SetDefault => {
                if let Some(key) = key {
                    self.set_active_account(key);
                }
            }
            NoDefault => self.set_active_account(String::new()),
            MoveUp => self.move_selected_account(-1),
            MoveDown => self.move_selected_account(1),
            ManageSkins => {
                if account.is_some_and(|account| self.can_manage_skins(account)) {
                    self.open_skin_manager(ctx, key, true);
                }
            }
        }
    }

    pub(super) fn account_settings(&mut self, ui: &mut Ui, width: f32, height: f32) {
        let supports_msa = crate::build_config::msa_client_id(Some(&self.preferences.msa_client_id_override)).is_some();
        let mut pending_action = None;
        let btn_col_w = 102.0_f32;
        let table_w = (width - btn_col_w - 6.0).max(180.0);
        let table_h = height.max(120.0);
        let col_type = 54.0_f32;
        let col_status = 74.0_f32;
        let col_user = (table_w - col_type - col_status - 8.0).max(90.0);
        let (highlight_bg, highlight_fg) = Self::prism_highlight_colors(ui.visuals());
        let (base_bg, alt_bg) = Self::prism_base_colors(ui.visuals());

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.vertical(|ui| {
                ui.set_width(table_w);
                ui.set_max_width(table_w);
                let active_uuid = self.preferences.active_account.clone();
                let skins_dir = self.configured_folder(&self.preferences.skins_folder, "skins");
                let ctx = ui.ctx().clone();
                let acct_len = self.accounts.len();
                let mut toggle_default_uuid: Option<String> = None;
                let mut set_default_uuid: Option<String> = None;
                settings_table_frame(
                    ui,
                    TableFrameSpec {
                        id_salt: "accounts_table",
                        width: table_w,
                        height: table_h,
                        headers: &[
                            ("Username", col_user),
                            ("Type", col_type),
                            ("Status", col_status),
                        ],
                        empty_hint: Some(if supports_msa {
                            "Welcome!\nSelect Add Microsoft or Add Offline to add an account."
                        } else {
                            "Welcome!\nSelect Add Offline to add an account."
                        }),
                        row_count: acct_len,
                    },
                    |ui, idx, row_w| {
                        let account = &self.accounts[idx];
                        let is_sel = self.selected_account_idx == Some(idx);
                        let is_default = account.matches_key(&active_uuid);
                        let state = self.account_runtime_state(account);
                        let display_name = account.display_name(state);
                        let (rect, resp) = ui.allocate_exact_size(vec2(row_w, 24.0), Sense::click());
                        let bg = if is_sel {
                            highlight_bg
                        } else if resp.hovered() {
                            ui.visuals().widgets.hovered.bg_fill
                        } else if idx % 2 == 1 {
                            alt_bg
                        } else {
                            base_bg
                        };
                        ui.painter().rect_filled(rect, 0.0, bg);

                        let check_rect = egui::Rect::from_min_size(
                            pos2(rect.min.x + 6.0, rect.center().y - 6.5),
                            vec2(13.0, 13.0),
                        );
                        let check_resp = ui.interact(
                            check_rect.expand(2.0),
                            ui.make_persistent_id(("acct_default_check", idx)),
                            Sense::click(),
                        );
                        let p = ui.painter();
                        if is_default {
                            p.rect_filled(check_rect, 2.0, highlight_bg);
                            p.rect_stroke(
                                check_rect,
                                2.0,
                                Stroke::new(1.0_f32, highlight_bg),
                                egui::StrokeKind::Inside,
                            );
                            let tick = self.active_theme.checkbox_checkmark_color(highlight_bg, true);
                            p.line_segment(
                                [check_rect.left_top() + vec2(3.0, 6.8), check_rect.left_top() + vec2(5.6, 9.6)],
                                Stroke::new(1.8_f32, tick),
                            );
                            p.line_segment(
                                [check_rect.left_top() + vec2(5.6, 9.6), check_rect.left_top() + vec2(10.2, 3.6)],
                                Stroke::new(1.8_f32, tick),
                            );
                        } else {
                            let outline = self
                                .active_theme
                                .checkbox_border_color(true, check_resp.hovered(), highlight_bg);
                            p.rect_filled(check_rect, 2.0, base_bg);
                            p.rect_stroke(
                                check_rect,
                                2.0,
                                Stroke::new(1.0_f32, outline),
                                egui::StrokeKind::Inside,
                            );
                        }

                        let fg = if is_sel { highlight_fg } else { ui.visuals().text_color() };
                        let face_id = self
                            .artwork
                            .account_face(&ctx, &skins_dir, account)
                            .or_else(|| self.artwork.glyphs.get("accounts").map(|tex| tex.id()));
                        if let Some(tex_id) = face_id {
                            let icon_rect = egui::Rect::from_center_size(
                                pos2(rect.min.x + 32.0, rect.center().y),
                                vec2(16.0, 16.0),
                            );
                            ui.painter().image(
                                tex_id,
                                icon_rect,
                                egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        }
                        let name_clip = egui::Rect::from_min_max(
                            pos2(rect.min.x + 44.0, rect.top()),
                            pos2((rect.min.x + col_user - 4.0).max(rect.min.x + 44.0), rect.bottom()),
                        );
                        let font = FontId::proportional(12.0);
                        ui.painter().with_clip_rect(name_clip).text(
                            pos2(rect.min.x + 44.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            &display_name,
                            font.clone(),
                            fg,
                        );
                        ui.painter().with_clip_rect(rect).text(
                            pos2(rect.min.x + col_user + 6.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            account.account_type.label(),
                            font.clone(),
                            fg,
                        );
                        let status_fg = if !is_sel && state.is_warning() {
                            ui.visuals().error_fg_color
                        } else {
                            fg
                        };
                        ui.painter().with_clip_rect(rect).text(
                            pos2(rect.min.x + col_user + col_type + 6.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            state.label(),
                            font,
                            status_fg,
                        );
                        if let Some(runtime) = self.account_states.get(account.account_key())
                            && let Some(err) = runtime.error.as_deref().filter(|s| !s.trim().is_empty())
                        {
                            let tip = if runtime.network_error {
                                format!("Network error: {err}")
                            } else {
                                err.to_owned()
                            };
                            let _ = resp.clone().on_hover_text(tip);
                        }
                        let acct_key = account.account_key().to_owned();
                        let can_set_default = self.account_actions(Some(idx))
                            .iter().any(|(action, _, enabled)| matches!(action, AccountAction::SetDefault) && *enabled);
                        resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, is_sel, &display_name));
                        resp.context_menu(|ui| {
                            for (action, label, enabled) in self.account_actions(Some(idx)) {
                                if matches!(action, AccountAction::AddMicrosoft) && !supports_msa {
                                    continue;
                                }
                                if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                                    pending_action = Some(action);
                                    ui.close_menu();
                                }
                            }
                        });
                        if resp.secondary_clicked() || pending_action.is_some() && resp.context_menu_opened() {
                            self.selected_account_idx = Some(idx);
                        }
                        if check_resp.clicked() && can_set_default {
                            toggle_default_uuid = Some(if is_default {
                                String::new()
                            } else {
                                acct_key.clone()
                            });
                            self.selected_account_idx = Some(idx);
                        } else if resp.clicked() {
                            self.selected_account_idx = Some(idx);
                        }
                        if can_set_default && (resp.double_clicked()
                            || resp.has_focus() && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)))
                        {
                            set_default_uuid = Some(acct_key);
                        }
                    },
                );
                if let Some(uuid) = toggle_default_uuid.or(set_default_uuid) {
                    self.set_active_account(uuid);
                }
                if self.show_offline_account_input && ui.is_enabled() {
                    let modal = egui::Modal::new(egui::Id::new("account_offline_name")).show(ui.ctx(), |ui| {
                        ui.set_width((ui.ctx().screen_rect().width() - 60.0).clamp(160.0, 350.0));
                        ui.heading(tr("Add Offline Account"));
                        ui.label(tr("Username:"));
                        let edit = super::dialogs::player_name_edit(ui, &mut self.offline_name_input,
                            self.offline_name_allow_invalid, &mut self.focus_offline_name);
                        ui.checkbox(&mut self.offline_name_allow_invalid, tr("Allow invalid usernames"));
                        let valid = auth::valid_demo_name(&self.offline_name_input, self.offline_name_allow_invalid);
                        let enter = pressed_enter(ui, &edit);
                        dialog_buttons(ui, |ui| (
                            (ui.add_enabled(valid, egui::Button::new(tr("OK"))).clicked() || enter) && valid,
                            ui.button(tr("Cancel")).clicked(),
                        ))
                    });
                    let (ok, cancel) = modal.inner;
                    if cancel || super::dialog_escape(ui.ctx(), &modal) {
                        self.show_offline_account_input = false;
                        self.offline_name_input.clear();
                        self.offline_name_allow_invalid = false;
                    } else if ok {
                        match auth::add_offline(&self.store.root, &self.offline_name_input) {
                            Ok(acc) => {
                                self.load_accounts();
                                if self.accounts.len() == 1 && self.accounts[0].uuid == acc.uuid
                                    && self.preferences.active_account.is_empty()
                                {
                                    self.set_active_account(acc.uuid);
                                }
                                self.offline_name_input.clear();
                                self.offline_name_allow_invalid = false;
                                self.show_offline_account_input = false;
                                self.flash = "Offline account added.".into();
                            }
                            Err(err) => self.show_error(err),
                        }
                    }
                }
            });

            ui.vertical(|ui| {
                ui.set_width(btn_col_w);
                ui.spacing_mut().item_spacing.y = 2.0;
                let widebar_btn = |ui: &mut Ui, enabled: bool, label: &str| -> bool {
                    let (rect, resp) = ui.allocate_exact_size(vec2(btn_col_w, 24.0), Sense::click());
                    if enabled && resp.hovered() {
                        ui.painter()
                            .rect_filled(rect, 3.0, ui.visuals().widgets.hovered.bg_fill);
                    }
                    let fg = if enabled {
                        ui.visuals().text_color()
                    } else {
                        ui.visuals().weak_text_color()
                    };
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::proportional(12.5),
                        fg,
                    );
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label)
                    });
                    enabled && resp.clicked()
                };

                for (action, label, enabled) in self.account_actions(self.selected_account_idx) {
                    if matches!(action, AccountAction::AddMicrosoft) && !supports_msa {
                        continue;
                    }
                    if matches!(action, AccountAction::ManageSkins) {
                        ui.add_space(2.0);
                        ui.separator();
                        ui.add_space(2.0);
                    }
                    if widebar_btn(ui, enabled, label) {
                        pending_action = Some(action);
                    }
                }
            });
        });
        if let Some(action) = pending_action {
            self.perform_account_action(ui.ctx(), action);
        }
    }

    pub(super) fn services_settings(&mut self, ui: &mut Ui) {
        settings_group_box(ui, "Pastebin Service", |ui| {
            ui.label(tr("Paste Service Type"));
            egui::ComboBox::from_id_salt("paste_type")
                .selected_text(&self.preferences.pastebin_service)
                .width(160.0)
                .show_ui(ui, |ui| {
                    for opt in &["mclo.gs", "0x0.st", "paste.gg", "hastebin"] {
                        ui.selectable_value(&mut self.preferences.pastebin_service, (*opt).into(), *opt);
                    }
                    if !["mclo.gs", "0x0.st", "paste.gg", "hastebin"]
                        .contains(&self.preferences.pastebin_service.as_str())
                    {
                        let existing = self.preferences.pastebin_service.clone();
                        ui.selectable_value(&mut self.preferences.pastebin_service, existing.clone(), existing);
                    }
                });
            ui.add_space(4.0);
            ui.label(tr("Base URL"));
            let service = &self.preferences.pastebin_service;
            let default_base = crate::services::mclogs::paste_endpoint(service)
                .map_or("", |(base, _)| base);
            let base = &mut self.preferences.pastebin_base_url;
            let edited = ui.horizontal(|ui| {
                let width = ui.available_width() - if base.is_empty() { 0.0 } else { 30.0 };
                let changed = ui.add(egui::TextEdit::singleline(base)
                    .hint_text(default_base).desired_width(width)).changed();
                if !base.is_empty() && ui.small_button("×").on_hover_text(tr("Clear")).clicked() {
                    base.clear();
                    return true;
                }
                changed
            }).inner;
            if edited {
                self.settings_initial_pastebin = Some(service.clone());
            }
            if self.settings_initial_pastebin.as_ref().is_some_and(|original| original != service)
                && !base.trim().is_empty()
            {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(tr("Note: you probably want to change or clear the Base URL after changing the paste service type."))
                        .size(11.5)
                        .color(ui.visuals().weak_text_color()),
                );
            }
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Metadata Server", |ui| {
            ui.label(tr("You can set this to a third-party metadata server to use patched libraries or other hacks."));
            ui.add_space(2.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.metadata_server_url)
                    .hint_text(crate::system::download_servers::METADATA)
                    .desired_width(ui.available_width()),
            );
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Assets Server", |ui| {
            ui.label(tr("You can set this to another server if you have problems with downloading assets."));
            ui.add_space(2.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.assets_server_url)
                    .hint_text(crate::system::download_servers::ASSETS)
                    .desired_width(ui.available_width()),
            );
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Legacy FML Libraries Server", |ui| {
            ui.label(tr("You can set this to another server if you have problems with downloading legacy FML libraries (Minecraft 1.5.2 and earlier)."));
            ui.add_space(2.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.legacy_fml_libs_url)
                    .hint_text(crate::system::download_servers::LEGACY_FML)
                    .desired_width(ui.available_width()),
            );
        });
        ui.add_space(8.0);
        settings_group_box(ui, "User Agent", |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.user_agent)
                    .hint_text(crate::build_config::user_agent())
                    .desired_width(ui.available_width()),
            );
            ui.add_space(2.0);
            ui.label(tr("Enter a custom User Agent here. The special string $LAUNCHER_VER will be replaced with the version of the launcher."));
        });
        ui.add_space(8.0);
        settings_group_box(ui, "API Keys", |ui| {
            ui.label(tr("Microsoft Authentication"));
            let client_id = &mut self.preferences.msa_client_id_override;
            let previous = client_id.clone();
            let id = ui.next_auto_id();
            let previous_state = egui::TextEdit::load_state(ui.ctx(), id);
            if ui.add(egui::TextEdit::singleline(client_id)
                .id(id)
                .hint_text(tr("Use Default"))
                .desired_width(ui.available_width())).changed()
                && !crate::build_config::is_msa_client_id_prefix(client_id)
            {
                *client_id = previous;
                if let Some(state) = previous_state {
                    state.store(ui.ctx(), id);
                }
                ui.ctx().request_repaint();
            }
            ui.weak(tr("Note: you probably don't need to set this if logging in via Microsoft Authentication already works."));
            ui.add_space(6.0);
            ui.label(tr("Modrinth"));
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.modrinth_token)
                    .hint_text(tr("Use None"))
                    .desired_width(ui.available_width()),
            );
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(
                    RichText::new(tr("Note: you only need to set this to access private data. Read the"))
                        .color(ui.visuals().weak_text_color()),
                );
                let _ = ui.hyperlink_to(tr("documentation"), "https://docs.modrinth.com/api/#authentication");
                ui.label(RichText::new(tr("for more information.")).color(ui.visuals().weak_text_color()));
            });
            ui.add_space(6.0);

            ui.label(tr("CurseForge"));
            let has_default_cf_key = crate::build_config::curseforge_api_key().is_some();
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.flame_key_override)
                    .hint_text(tr(if has_default_cf_key { "Use Default" } else { "Enter your CurseForge API key" }))
                    .desired_width(ui.available_width()),
            );
            if has_default_cf_key {
                ui.label(
                    RichText::new(tr("Note: you probably don't need to set this if CurseForge already works."))
                        .color(ui.visuals().weak_text_color()),
                );
            } else {
                ui.label(
                    RichText::new(tr("CurseForge browsing and downloads require an approved API key."))
                        .color(ui.visuals().weak_text_color()),
                );
                ui.hyperlink_to(
                    tr("How to apply for a CurseForge API key"),
                    "https://support.curseforge.com/support/solutions/articles/9000208346-about-the-curseforge-api-and-how-to-apply-for-a-key",
                );
            }
            prism_checkbox(
                ui,
                &mut self.preferences.fallback_mr_blocked_mods,
                "Enable fallback to Modrinth for blocked mods",
            );
            ui.add_space(6.0);

            ui.label(tr("Technic"));
            ui.add(
                egui::TextEdit::singleline(&mut self.preferences.technic_client_id)
                    .hint_text(tr("Use Default"))
                    .desired_width(ui.available_width()),
            );
            ui.label(
                RichText::new(tr("Note: you only need to set this to access private data."))
                    .color(ui.visuals().weak_text_color()),
            );
        });
    }

    pub(super) fn curseforge_client(&self) -> Result<CurseForgeClient> {
        Self::curseforge_client_for(&self.preferences.flame_key_override)
    }

    pub(super) fn curseforge_client_for(key: &str) -> Result<CurseForgeClient> {
        let key = key.trim();
        if key.is_empty() {
            CurseForgeClient::from_config()
        } else {
            CurseForgeClient::new(key)
        }
    }

    pub(super) fn tools_settings(&mut self, ui: &mut Ui) {
        settings_group_box(ui, "Editors", |ui| {
            ui.label(tr("Text Editor"));
            let inner_w = ui.available_width();
            let btn_w = 75.0_f32;
            let field_w = (inner_w - btn_w - 8.0).max(120.0);
            ui.horizontal(|ui| {
                ui.add_sized(
                    [field_w, 22.0],
                    egui::TextEdit::singleline(&mut self.preferences.text_editor_path),
                );
                if ui.add_sized([btn_w, 22.0], egui::Button::new(tr("Browse"))).clicked()
                    && let Some(picked) = rfd::FileDialog::new().set_title(tr("Text Editor")).pick_file()
                {
                    if is_executable_file(&picked) {
                        self.preferences.text_editor_path = picked.to_string_lossy().into_owned();
                    } else {
                        self.pending_settings_modal = Some(SettingsMessageModal::Notice {
                            id: "settings-invalid-editor",
                            title: "Invalid".to_owned(),
                            icon: MessageBoxIcon::Warning,
                            body: "The file chosen does not seem to be an executable".to_owned(),
                            state: MessageBoxState::default(),
                        });
                    }
                }
            });
            ui.label(
                RichText::new(tr("Used to edit component JSON files."))
                    .color(ui.visuals().weak_text_color()),
            );
        });
        ui.add_space(8.0);
        settings_group_box(ui, "Profilers", |ui| {
            ui.label(tr("Profilers are accessible through the Launch dropdown menu."));
            ui.add_space(4.0);
            let label_w = 68.0_f32;
            let btn_w = 75.0_f32;
            let field_w = (ui.available_width() - label_w - btn_w - 14.0).max(110.0);

            ui.horizontal(|ui| {
                ui.add_sized([label_w, 22.0], egui::Label::new(tr("JProfiler")));
                ui.add_sized(
                    [field_w, 22.0],
                    egui::TextEdit::singleline(&mut self.preferences.jprofiler_path),
                );
                if ui.add_sized([btn_w, 22.0], egui::Button::new(tr("Browse"))).clicked()
                    && let Some(picked) = rfd::FileDialog::new().set_title(tr("JProfiler Folder")).pick_folder()
                {
                    let path = super::display_path(&picked);
                    if let Err(reason) = validate_profiler_path("JProfiler", &path) {
                        self.profiler_path_error("JProfiler", reason);
                    } else {
                        self.preferences.jprofiler_path = path;
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.add_space(label_w + 6.0);
                if ui.add_sized([btn_w, 22.0], egui::Button::new(tr("Check"))).clicked() {
                    self.check_profiler_setup("JProfiler");
                }
                ui.add_space(6.0);
                let _ = ui.hyperlink_to(
                    tr("JProfiler Website"),
                    "https://www.ej-technologies.com/products/jprofiler/overview.html",
                );
            });
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                ui.add_sized([label_w, 22.0], egui::Label::new(tr("VisualVM")));
                ui.add_sized(
                    [field_w, 22.0],
                    egui::TextEdit::singleline(&mut self.preferences.visualvm_path),
                );
                if ui.add_sized([btn_w, 22.0], egui::Button::new(tr("Browse"))).clicked()
                    && let Some(picked) = rfd::FileDialog::new().set_title(tr("VisualVM Executable")).pick_file()
                {
                    let path = super::display_path(&picked);
                    if let Err(reason) = validate_profiler_path("VisualVM", &path) {
                        self.profiler_path_error("VisualVM", reason);
                    } else {
                        self.preferences.visualvm_path = path;
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.add_space(label_w + 6.0);
                if ui.add_sized([btn_w, 22.0], egui::Button::new(tr("Check"))).clicked() {
                    self.check_profiler_setup("VisualVM");
                }
                ui.add_space(6.0);
                let _ = ui.hyperlink_to(tr("VisualVM Website"), "https://visualvm.github.io/");
            });
        });
        ui.add_space(8.0);
        settings_group_box(ui, "World Tools", |ui| {
            ui.label(
                "Custom tools launchable on worlds from the instance Worlds menu. \
                Command supports the ${WORLD_PATH} placeholder.",
            );
            ui.add_space(4.0);
            let mut focus_new_name = None;
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(tr("Add")).min_size(vec2(75.0, 22.0))).clicked() {
                    self.preferences.world_tools.push((String::new(), String::new()));
                    self.selected_world_tool_idx = Some(self.preferences.world_tools.len() - 1);
                    focus_new_name = self.selected_world_tool_idx;
                }
                if ui
                    .add(egui::Button::new(tr("Remove")).min_size(vec2(75.0, 22.0)))
                    .clicked()
                    && let Some(idx) = self.selected_world_tool_idx.take()
                    && idx < self.preferences.world_tools.len()
                {
                    self.preferences.world_tools.remove(idx);
                }
            });
            ui.add_space(4.0);
            let table_w = ui.available_width().max(160.0);
            let col_browse = 36.0_f32;
            let col_name = 150.0_f32;
            let col_cmd = (table_w - col_name - col_browse - 8.0).max(100.0);
            let (highlight_bg, _) = Self::prism_highlight_colors(ui.visuals());
            let (base_bg, alt_bg) = Self::prism_base_colors(ui.visuals());
            let tool_len = self.preferences.world_tools.len();
            settings_table_frame(
                ui,
                TableFrameSpec {
                    id_salt: "world_tools_table",
                    width: table_w,
                    height: 128.0,
                    headers: &[("Name", col_name), ("Command", col_cmd), ("", col_browse)],
                    empty_hint: None,
                    row_count: tool_len,
                },
                |ui, idx, row_w| {
                    let is_sel = self.selected_world_tool_idx == Some(idx);
                    let bg = if is_sel {
                        highlight_bg.gamma_multiply(0.25)
                    } else if idx % 2 == 1 {
                        alt_bg
                    } else {
                        base_bg
                    };
                    let mut picked_world_tool_invalid = false;
                    let (name, cmd) = &mut self.preferences.world_tools[idx];
                    egui::Frame::new().fill(bg).inner_margin(Margin::symmetric(2, 1)).show(ui, |ui| {
                        ui.set_width((row_w - 6.0).max(80.0));
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let r1 = ui.add_sized([col_name - 6.0, 20.0], egui::TextEdit::singleline(name));
                            if focus_new_name == Some(idx) {
                                r1.request_focus();
                                r1.scroll_to_me(None);
                            }
                            let r2 = ui.add_sized([col_cmd - 10.0, 20.0], egui::TextEdit::singleline(cmd));
                            if r1.gained_focus() || r2.gained_focus() || r1.clicked() || r2.clicked() {
                                self.selected_world_tool_idx = Some(idx);
                            }
                            if ui.add_sized([30.0, 20.0], egui::Button::new("...")).clicked()
                                && let Some(picked) = world_tool_picker().pick_file()
                            {
                                if is_executable_file(&picked) {
                                    *cmd = format!(
                                        "{} ${{WORLD_PATH}}",
                                        crate::minecraft::custom_commands::quote_argument(
                                            &picked.to_string_lossy(),
                                        ),
                                    );
                                    if name.trim().is_empty()
                                        && let Some(stem) = picked.file_stem()
                                    {
                                        *name = stem.to_string_lossy().into_owned();
                                    }
                                } else {
                                    picked_world_tool_invalid = true;
                                }
                            }
                        });
                    });
                    if picked_world_tool_invalid {
                        self.pending_settings_modal = Some(SettingsMessageModal::Notice {
                            id: "settings-invalid-world-tool",
                            title: "Invalid command".to_owned(),
                            icon: MessageBoxIcon::Warning,
                            body: "The selected file is not executable".to_owned(),
                            state: MessageBoxState::default(),
                        });
                    }
                },
            );
        });
    }

    pub(super) fn proxy_settings(&mut self, ui: &mut Ui) {
        ui.label(tr("This only applies to the launcher. Minecraft does not accept proxy settings."));
        ui.add_space(4.0);
        settings_group_box(ui, "Type", |ui| {
            for (val, label, tip) in [
                (
                    "Use system settings",
                    "Use system settings",
                    Some("Uses your system's default proxy settings."),
                ),
                ("None", "None", None),
                ("SOCKS5", "SOCKS5", None),
                ("HTTP", "HTTP", None),
            ] {
                let mut current = self.preferences.proxy_type.as_str();
                let resp = prism_radio(ui, &mut current, val, label);
                if let Some(tip) = tip {
                    resp.on_hover_text(tip);
                }
                if current != self.preferences.proxy_type {
                    self.preferences.proxy_type = val.into();
                }
            }
        });
        ui.add_space(8.0);
        let enable_editing = matches!(self.preferences.proxy_type.as_str(), "SOCKS5" | "HTTP");
        ui.add_enabled_ui(enable_editing, |ui| {
            settings_group_box(ui, "Address and Port", |ui| {
                let inner_w = ui.available_width();
                let port_w = 82.0_f32;
                let addr_w = (inner_w - port_w - 8.0).max(160.0);
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [addr_w, 22.0],
                        egui::TextEdit::singleline(&mut self.preferences.proxy_addr).hint_text("127.0.0.1"),
                    );
                    let mut port = u32::from(self.preferences.proxy_port);
                    if settings_spinbox(
                        ui,
                        &mut port,
                        SpinboxSpec {
                            label: "Proxy port",
                            range: 0..=65_535,
                            width: port_w,
                            ..Default::default()
                        },
                    ) {
                        self.preferences.proxy_port = port as u16;
                    }
                });
            });
            ui.add_space(8.0);
            settings_group_box(ui, "Authentication", |ui| {
                let label_w = 82.0_f32;
                let field_w = (ui.available_width() - label_w - 8.0).max(140.0);
                ui.horizontal(|ui| {
                    ui.add_sized([label_w, 22.0], egui::Label::new(tr("Username:")));
                    ui.add_sized([field_w, 22.0], egui::TextEdit::singleline(&mut self.preferences.proxy_user));
                });
                ui.horizontal(|ui| {
                    ui.add_sized([label_w, 22.0], egui::Label::new(tr("Password:")));
                    ui.add_sized(
                        [field_w, 22.0],
                        egui::TextEdit::singleline(&mut self.preferences.proxy_pass).password(true),
                    );
                });
                ui.add_space(2.0);
                ui.label(tr("Note: Proxy username and password are stored in plain text inside the launcher's configuration file!"));
            });
        });
    }

    fn render_settings_modal(
        &mut self,
        ctx: &Context,
        page: &mut SettingPage,
        parent_enabled: bool,
    ) {
        let Some(mut modal) = self.pending_settings_modal.take() else {
            return;
        };
        match &mut modal {
            SettingsMessageModal::SelectJava { major, list } => {
                match self.java_picker(ctx, *major, list, parent_enabled) {
                    java_discovery::JavaChoice::Pending => self.pending_settings_modal = Some(modal),
                    java_discovery::JavaChoice::Accept(runtime) => self.apply_java_choice(runtime, *major),
                    java_discovery::JavaChoice::Cancel => {}
                }
            }
            SettingsMessageModal::ConfirmInstanceFolder { choice, warning, state } => {
                let spec = MessageBoxSpec::warning(
                    "settings-confirm-instance-folder",
                    "Instance folder",
                    format!("{warning}\n\nDo you want to use this folder anyway?"),
                ).with_buttons([MessageButton::yes(), MessageButton::no()]).with_default("no");
                match show_embedded_message_modal_with_enabled(
                    ctx, &mut self.artwork, &self.store.root, &spec, state, parent_enabled,
                ) {
                    MessageBoxResult::Pending => self.pending_settings_modal = Some(modal),
                    MessageBoxResult::Triggered("yes") => self.use_instance_dir(choice),
                    MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
                }
            }
            SettingsMessageModal::RemoveAccount { uuid, state } => {
                let spec = MessageBoxSpec::question(
                    "settings-remove-account",
                    "Remove account?",
                    "Do you really want to delete this account?",
                )
                .with_buttons([MessageButton::yes(), MessageButton::no()])
                .with_default("no");
                match show_embedded_message_modal_with_enabled(
                    ctx,
                    &mut self.artwork,
                    &self.store.root,
                    &spec,
                    state,
                    parent_enabled,
                ) {
                    MessageBoxResult::Pending => {
                        self.pending_settings_modal = Some(modal);
                    }
                    MessageBoxResult::Triggered("yes") => {
                        let uuid = uuid.clone();
                        let was_active = self
                            .accounts
                            .iter()
                            .find(|acc| acc.matches_key(&uuid))
                            .map_or(self.preferences.active_account == uuid, |acc| {
                                acc.matches_key(&self.preferences.active_account)
                            });
                        self.account_refresh.discard(&uuid);
                        match auth::remove(&self.store.root, &uuid) {
                            Ok(()) => {
                                self.preferences.account_order.retain(|id| *id != uuid);
                                self.account_states.remove(&uuid);
                                if was_active {
                                    self.set_active_account(String::new());
                                } else {
                                    self.save_account_preferences();
                                }
                                self.load_accounts();
                                self.artwork.invalidate_account_faces();
                                self.selected_account_idx = None;
                            }
                            Err(err) => self.show_error(err),
                        }
                    }
                    MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
                }
            }
            SettingsMessageModal::RemoveJava { path, name, state } => {
                let spec = MessageBoxSpec::warning(
                    "settings-remove-managed-java",
                    "Confirm Deletion",
                    format!("You are about to remove the Java installation named \"{name}\".\nAre you sure?"),
                )
                .with_buttons([MessageButton::yes(), MessageButton::no()])
                .with_default("no");
                match show_embedded_message_modal_with_enabled(
                    ctx, &mut self.artwork, &self.store.root, &spec, state, parent_enabled,
                ) {
                    MessageBoxResult::Pending => self.pending_settings_modal = Some(modal),
                    MessageBoxResult::Triggered("yes") => self.confirm_managed_java_removal(ctx, path),
                    _ => {}
                }
            }
            SettingsMessageModal::MissingMsaClientId { state } => {
                let spec = MessageBoxSpec::information(
                    "settings-missing-msa-client-id",
                    "No Client ID configured",
                    "No Microsoft Authentication Client ID is configured for this build.\nConfigure one under Settings -> Services -> API Keys (Microsoft Authentication), or press Open Services Settings below.",
                )
                .with_buttons([
                    MessageButton::custom("services", "Open Services Settings", MessageButtonRole::Accept),
                    MessageButton::cancel(),
                ])
                .with_default("services");
                match show_embedded_message_modal_with_enabled(
                    ctx,
                    &mut self.artwork,
                    &self.store.root,
                    &spec,
                    state,
                    parent_enabled,
                ) {
                    MessageBoxResult::Pending => {
                        self.pending_settings_modal = Some(modal);
                    }
                    MessageBoxResult::Triggered("services") => {
                        *page = SettingPage::Services;
                    }
                    MessageBoxResult::Triggered(_) | MessageBoxResult::Closed => {}
                }
            }
            SettingsMessageModal::Notice {
                id,
                title,
                icon,
                body,
                state,
            } => {
                let spec = MessageBoxSpec::new(id, title.as_str(), *icon, body.as_str())
                    .with_buttons([MessageButton::ok()])
                    .with_default("ok");
                if show_embedded_message_modal_with_enabled(
                    ctx,
                    &mut self.artwork,
                    &self.store.root,
                    &spec,
                    state,
                    parent_enabled,
                ) == MessageBoxResult::Pending
                {
                    self.pending_settings_modal = Some(modal);
                }
            }
        }
    }

    pub(in crate::ui) fn try_add_additional_instance_dir(&mut self, picked: &Path) {
        let primary = self.configured_folder(&self.preferences.instances_folder, "instances");
        if paths_match(picked, self.store.instances_dir()) {
            self.pending_settings_modal = Some(SettingsMessageModal::Notice {
                id: "settings-duplicate-dir",
                title: "Duplicate directory".to_owned(),
                icon: MessageBoxIcon::Warning,
                body: "This is already your primary instance directory.".to_owned(),
                state: MessageBoxState::default(),
            });
            return;
        }
        let existing: Vec<_> = self.preferences.additional_instance_dirs.iter()
            .map(|dir| self.configured_folder(dir, "instances").to_string_lossy().into_owned())
            .collect();
        match validate_additional_instance_dir(&primary, &existing, picked) {
            Ok(cooked) => {
                if picked.is_dir() {
                    self.confirm_instance_dir(picked, FolderChoice::Additional(cooked));
                } else {
                    self.notice_unavailable_instance_dir();
                }
            }
            Err(msg) => {
                self.pending_settings_modal = Some(SettingsMessageModal::Notice {
                    id: "settings-duplicate-dir",
                    title: "Duplicate directory".to_owned(),
                    icon: MessageBoxIcon::Warning,
                    body: msg.to_owned(),
                    state: MessageBoxState::default(),
                });
            }
        }
    }

    pub(super) fn try_use_primary_instance_dir(&mut self, picked: PathBuf) {
        if !picked.is_dir() {
            self.notice_unavailable_instance_dir();
            return;
        }
        if self.preferences.additional_instance_dirs.iter().any(|dir| {
            paths_match(&picked, &self.configured_folder(dir, "instances"))
        }) {
            self.pending_settings_modal = Some(SettingsMessageModal::Notice {
                id: "settings-duplicate-dir",
                title: "Duplicate directory".to_owned(),
                icon: MessageBoxIcon::Warning,
                body: "This directory has already been added.".to_owned(),
                state: MessageBoxState::default(),
            });
            return;
        }
        self.confirm_instance_dir(&picked, FolderChoice::Primary(picked.clone()));
    }

    fn notice_unavailable_instance_dir(&mut self) {
        self.pending_settings_modal = Some(SettingsMessageModal::Notice {
            id: "settings-unavailable-instance-folder",
            title: "Instance folder".to_owned(),
            icon: MessageBoxIcon::Warning,
            body: "The selected folder is unavailable.".to_owned(),
            state: MessageBoxState::default(),
        });
    }

    fn confirm_instance_dir(&mut self, raw: &Path, choice: FolderChoice) {
        if let Some(warning) = instance_path_warning::picker_warning(raw, instance_path_warning::flatpak()) {
            self.pending_settings_modal = Some(SettingsMessageModal::ConfirmInstanceFolder {
                choice, warning, state: MessageBoxState::default(),
            });
        } else {
            self.use_instance_dir(&choice);
        }
    }

    fn use_instance_dir(&mut self, choice: &FolderChoice) {
        match choice {
            FolderChoice::Primary(path) => self.preferences.instances_folder = settings_folder_path(&self.store.root, path),
            FolderChoice::Additional(path) => {
                let display = settings_folder_path(&self.store.root, Path::new(path));
                self.preferences.additional_instance_dirs.push(display);
                self.selected_additional_inst_dir = Some(self.preferences.additional_instance_dirs.len() - 1);
            }
        }
    }

    pub(in crate::ui) fn check_profiler_setup(&mut self, tool: &str) {
        let configured = match tool {
            "JProfiler" => &self.preferences.jprofiler_path,
            _ => &self.preferences.visualvm_path,
        };
        match validate_profiler_path(tool, configured) {
            Ok(()) => {
                self.pending_settings_modal = Some(SettingsMessageModal::Notice {
                    id: "settings-profiler-check",
                    title: "OK".to_owned(),
                    icon: MessageBoxIcon::Information,
                    body: format!("{tool} setup seems to be OK"),
                    state: MessageBoxState::default(),
                });
            }
            Err(msg) => self.profiler_path_error(tool, msg),
        }
    }

    fn profiler_path_error(&mut self, tool: &str, msg: String) {
        self.pending_settings_modal = Some(SettingsMessageModal::Notice {
            id: "settings-profiler-check",
            title: tr("Error").into_owned(),
            icon: MessageBoxIcon::Critical,
            body: format!("Error while checking {tool} install:\n{msg}"),
            state: MessageBoxState::default(),
        });
    }
}

pub(in crate::ui) fn check_jvm_args_warning(
    jvm_args: &str,
) -> Option<(&'static str, &'static str)> {
    if jvm_args.contains("-XX:PermSize=")
        || jvm_args.contains("-Xmx")
        || jvm_args.contains("-Xms")
        || jvm_args.contains("-XX-MaxHeapSize")
        || jvm_args.contains("-XX:InitialHeapSize")
    {
        return Some((
            "JVM arguments warning",
            "You tried to manually set a JVM memory option (using \"-XX:PermSize\", \"-XX-MaxHeapSize\", \"-XX:InitialHeapSize\", \"-Xmx\" or \"-Xms\").\nThere are dedicated boxes for these in the settings (Java tab, in the Memory group at the top).\nThis message will be displayed until you remove them from the JVM arguments.",
        ));
    }
    if jvm_args.contains("-version:") {
        return Some((
            "JVM arguments warning",
            "You tried to pass required Java version argument to the JVM (using \"-version:xxx\"). This is not safe and will not be allowed.\nThis message will be displayed until you remove this from the JVM arguments.",
        ));
    }
    None
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b))
        && ca == cb
    {
        return true;
    }
    let norm = |p: &Path| {
        let mut s = p.to_string_lossy().replace('\\', "/");
        while s.len() > 1 && s.ends_with('/') {
            s.pop();
        }
        s
    };
    let na = norm(a);
    let nb = norm(b);
    if cfg!(windows) {
        na.eq_ignore_ascii_case(&nb)
    } else {
        na == nb
    }
}

#[test]
fn settings_folder_pickers_use_profile_relative_drafts_and_specific_titles() -> Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("audit");
    let icons = profile.join("icons");
    let extra = root.path().join("audit-extra");
    fs::create_dir_all(&icons)?;
    fs::create_dir_all(&extra)?;
    let ctx = Context::default();
    let mut launcher = Launcher::new_with_context(&ctx, Store::new(profile.clone())?);
    let root = &launcher.store.root;
    for (field, expected) in [
        ("Instances:", "Instance Folder"),
        ("Instance Template:", "Instance Template Folder"),
        ("Instance Icons:", "Icons Folder"),
        ("Mods (Quick Access):", "Mods Folder"),
        ("Auto Downloaded Java:", "Java Folder"),
        ("Skins:", "Skins Folder"),
        ("Downloads:", "Downloads Folder"),
    ] {
        let (title, start) = folder_picker_options(root, field, "icons");
        assert_eq!(title, expected);
        assert_eq!(start.canonicalize()?, icons.canonicalize()?);
        let (_, absolute) = folder_picker_options(root, field, &extra.to_string_lossy());
        assert_eq!(absolute.canonicalize()?, extra.canonicalize()?);
        assert_eq!(settings_folder_path(root, &start), "icons");
    }
    launcher.try_add_additional_instance_dir(&extra);
    launcher.preferences.write(&profile)?;
    let saved = Preferences::read(&profile)?;
    assert_eq!(saved.additional_instance_dirs, ["../audit-extra"]);
    assert_eq!(launcher.configured_folder(&saved.additional_instance_dirs[0], "instances").canonicalize()?, extra.canonicalize()?);
    Ok(())
}

pub(in crate::ui) fn validate_additional_instance_dir(
    primary: &Path,
    existing: &[String],
    candidate: &Path,
) -> std::result::Result<String, &'static str> {
    let cooked = candidate.to_string_lossy().trim().to_owned();
    if cooked.is_empty() {
        return Err("This directory has already been added.");
    }
    let cand_path = Path::new(&cooked);
    if paths_match(cand_path, primary) {
        return Err("This is already your primary instance directory.");
    }
    if existing.iter().any(|d| paths_match(cand_path, Path::new(d))) {
        return Err("This directory has already been added.");
    }
    Ok(cooked)
}

pub(in crate::ui) fn is_resolvable_java_path(trimmed: &str) -> bool {
    crate::java_detector::resolve_test_executable(trimmed).is_some()
}

pub(in crate::ui) fn unresolvable_pinned_java_paths(
    pinned: &BTreeMap<String, String>,
) -> Vec<(String, String)> {
    let mut bad = Vec::new();
    for (major, raw_path) in pinned {
        let trimmed = raw_path.trim();
        if !trimmed.is_empty() && !is_resolvable_java_path(trimmed) {
            bad.push((major.clone(), trimmed.to_owned()));
        }
    }
    bad.sort_by(|(a, _), (b, _)| {
        (a.parse::<u32>().unwrap_or(u32::MAX), a.as_str())
            .cmp(&(b.parse::<u32>().unwrap_or(u32::MAX), b.as_str()))
    });
    bad
}

pub(super) fn add_environment_variable(vars: &mut Vec<(String, String)>) -> usize {
    vars.sort_by(|a, b| a.0.cmp(&b.0));
    let index = vars.partition_point(|(name, _)| name.as_str() <= "ENV_VAR");
    vars.insert(index, ("ENV_VAR".into(), "value".into()));
    index
}

fn world_tool_picker() -> rfd::FileDialog {
    let picker = rfd::FileDialog::new().set_title(tr("Select Executable"));
    #[cfg(windows)]
    let picker = picker.add_filter(tr("Executables"), &["exe", "bat"]);
    picker.add_filter(tr("All Files"), &["*"])
}

pub(super) fn validate_profiler_path(tool: &str, configured: &str) -> std::result::Result<(), String> {
    let trimmed = configured.trim();
    if trimmed.is_empty() {
        return Err(tr("Empty path").into_owned());
    }
    let path = Path::new(trimmed);
    match tool {
        "JProfiler" if !path.is_dir() => Err(tr("Path does not exist").into_owned()),
        "JProfiler" => {
            let bin = path.join("bin");
            if !bin.join("agent.jar").is_file()
                || !(bin.join("jprofiler").is_file() || bin.join("jprofiler.exe").is_file())
            {
                return Err(tr("Invalid JProfiler install").into_owned());
            }
            Ok(())
        }
        "VisualVM" if !is_executable_file(path)
            || !path.file_name().is_some_and(|name| name.to_string_lossy().contains("visualvm")) =>
            Err(tr("Invalid path to VisualVM").into_owned()),
        _ => Ok(()),
    }
}

#[test]
fn profiler_checks_require_upstream_files_and_messages() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_string_lossy();
    for tool in ["VisualVM", "JProfiler"] {
        assert_eq!(validate_profiler_path(tool, "").unwrap_err(), "Empty path");
    }
    assert_eq!(validate_profiler_path("JProfiler", &format!("{root}/absent")).unwrap_err(), "Path does not exist");
    assert_eq!(validate_profiler_path("JProfiler", &root).unwrap_err(), "Invalid JProfiler install");
    let bin = temp.path().join("bin");
    std::fs::create_dir(&bin)?;
    std::fs::write(bin.join("jprofiler.exe"), [])?;
    assert!(validate_profiler_path("JProfiler", &root).is_err());
    std::fs::write(bin.join("agent.jar"), [])?;
    assert!(validate_profiler_path("JProfiler", &root).is_ok());
    for name in ["jprofiler.exe", "missing-visualvm.exe"] {
        assert_eq!(validate_profiler_path("VisualVM", &bin.join(name).to_string_lossy()).unwrap_err(), "Invalid path to VisualVM");
    }
    let executable = bin.join("visualvm.exe");
    std::fs::write(&executable, [])?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755))?;
    }
    assert!(validate_profiler_path("VisualVM", &executable.to_string_lossy()).is_ok());
    Ok(())
}

#[cfg(not(unix))]
fn has_windows_executable_extension(path: &Path, pathext: Option<&std::ffi::OsStr>) -> bool {
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    if ext.is_empty() {
        return false;
    }
    let pathext_cow = pathext.map(|val| val.to_string_lossy());
    let mut entries = pathext_cow
        .as_deref()
        .unwrap_or("")
        .split(';')
        .map(|entry| entry.trim().trim_start_matches('.'))
        .filter(|entry| !entry.is_empty())
        .peekable();
    if entries.peek().is_none() {
        ["exe", "com", "bat", "cmd"]
            .iter()
            .any(|candidate| ext.eq_ignore_ascii_case(candidate))
    } else {
        entries.any(|candidate| ext.eq_ignore_ascii_case(candidate))
    }
}

pub(in crate::ui) fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    #[cfg(not(unix))]
    {
        let pathext = std::env::var_os("PATHEXT");
        if !has_windows_executable_extension(path, pathext.as_deref()) {
            return false;
        }
    }
    true
}

pub(in crate::ui) fn runtime_is_64bit(runtime: &crate::java_detector::JavaRuntime) -> bool {
    let arch = runtime.arch.trim().to_ascii_lowercase();
    if matches!(
        arch.as_str(),
        "x86"
            | "i386"
            | "i486"
            | "i586"
            | "i686"
            | "x86_32"
            | "arm"
            | "arm32"
            | "aarch32"
            | "armv6l"
            | "armv7l"
            | "armv8l"
            | "ppc"
            | "sparc"
            | "s390"
            | "mips"
            | "mipsel"
            | "32"
            | "32-bit"
    ) {
        return false;
    }
    !(arch.contains("32") || (arch.contains("x86") && !arch.contains("64")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_changes_survive_cancel_without_saving_unrelated_edits() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let ctx = Context::default();
        let mut launcher = Launcher::new_with_context(&ctx, Store::new(root.path().into())?);
        let saved_warning = launcher.preferences.warn_low_memory;
        launcher.settings_backup = Some(launcher.preferences.clone());
        launcher.preferences.warn_low_memory = !saved_warning;
        launcher.preferences.theme_name = "Bright".into();
        launcher.preferences.theme = Theme::Light;
        launcher.apply_theme(&ctx);
        launcher.persist_appearance_selection();
        assert_eq!(Preferences::read(root.path())?.theme_name, "Bright");
        launcher.preferences.icon_theme = "Material (White)".into();
        launcher.apply_theme(&ctx);
        launcher.persist_appearance_selection();
        launcher.restore_settings_backup(&ctx);
        for prefs in [&launcher.preferences, &Preferences::read(root.path())?] {
            assert_eq!(prefs.warn_low_memory, saved_warning);
            assert_eq!(prefs.theme_name, "Bright");
            assert_eq!(prefs.icon_theme, "Material (White)");
        }
        Ok(())
    }

    #[test]
    fn jvm_args_warning_detects_heap_and_version_flags() {
        let mem_title = "JVM arguments warning";
        let mem_body = "You tried to manually set a JVM memory option (using \"-XX:PermSize\", \"-XX-MaxHeapSize\", \"-XX:InitialHeapSize\", \"-Xmx\" or \"-Xms\").\nThere are dedicated boxes for these in the settings (Java tab, in the Memory group at the top).\nThis message will be displayed until you remove them from the JVM arguments.";
        for arg in [
            "-Xmx2G",
            "-XX:+UseG1GC -Xms512m",
            "-XX:PermSize=128m",
            "-XX-MaxHeapSize=2G",
            "-XX:InitialHeapSize=512m",
        ] {
            assert_eq!(check_jvm_args_warning(arg), Some((mem_title, mem_body)));
        }

        let ver_body = "You tried to pass required Java version argument to the JVM (using \"-version:xxx\"). This is not safe and will not be allowed.\nThis message will be displayed until you remove this from the JVM arguments.";
        assert_eq!(
            check_jvm_args_warning("-XX:+UseG1GC -version:17"),
            Some((mem_title, ver_body))
        );

        assert_eq!(
            check_jvm_args_warning("-XX:+UseG1GC -XX:+UnlockExperimentalVMOptions"),
            None
        );
        assert_eq!(check_jvm_args_warning(""), None);
    }

    #[test]
    fn duplicate_directory_and_pinned_java_helpers_detect_invalid_inputs() -> Result<()> {
        let root = tempfile::tempdir()?;
        let primary = root.path().join("instances");
        let extra = root.path().join("extra");
        fs::create_dir_all(&primary)?;
        fs::create_dir_all(&extra)?;

        assert_eq!(
            validate_additional_instance_dir(&primary, &[], &primary),
            Err("This is already your primary instance directory.")
        );
        let existing = vec![extra.to_string_lossy().into_owned()];
        assert_eq!(
            validate_additional_instance_dir(&primary, &existing, &extra),
            Err("This directory has already been added.")
        );
        let fresh = root.path().join("fresh");
        fs::create_dir_all(&fresh)?;
        assert!(validate_additional_instance_dir(&primary, &existing, &fresh).is_ok());

        let existing_java = root.path().join(if cfg!(windows) { "javaw.exe" } else { "java" });
        fs::write(&existing_java, b"stub")?;
        let missing_java = root.path().join("missing-java.exe");
        let pinned = BTreeMap::from([
            ("8".to_owned(), String::new()),
            ("17".to_owned(), existing_java.to_string_lossy().into_owned()),
            ("21".to_owned(), missing_java.to_string_lossy().into_owned()),
            ("25".to_owned(), "nonexistent_bare_java_binary_xyz".to_owned()),
        ]);
        let bad = unresolvable_pinned_java_paths(&pinned);
        assert_eq!(
            bad,
            vec![
                ("21".to_owned(), missing_java.to_string_lossy().into_owned()),
                ("25".to_owned(), "nonexistent_bare_java_binary_xyz".to_owned()),
            ]
        );
        Ok(())
    }

    #[test]
    fn executable_file_check_filters_windows_extensions() -> Result<()> {
        let root = tempfile::tempdir()?;
        let txt_path = root.path().join("notes.txt");
        let json_path = root.path().join("config.json");
        let noext_path = root.path().join("plainfile");
        let exe_path = root.path().join("editor.exe");
        let upper_exe_path = root.path().join("TOOL.EXE");
        let cmd_path = root.path().join("runner.cmd");
        let bat_path = root.path().join("script.Bat");
        let dir_path = root.path().join("subdir.exe");

        for file in [
            &txt_path,
            &json_path,
            &noext_path,
            &exe_path,
            &upper_exe_path,
            &cmd_path,
            &bat_path,
        ] {
            fs::write(file, b"stub")?;
        }
        fs::create_dir_all(&dir_path)?;

        assert!(!is_executable_file(&dir_path));
        assert!(!is_executable_file(&root.path().join("missing.exe")));

        #[cfg(not(unix))]
        {
            assert!(!is_executable_file(&txt_path));
            assert!(!is_executable_file(&json_path));
            assert!(!is_executable_file(&noext_path));
            assert!(is_executable_file(&exe_path));
            assert!(is_executable_file(&upper_exe_path));
            assert!(is_executable_file(&cmd_path));
            assert!(is_executable_file(&bat_path));

            use std::ffi::OsStr;
            assert!(has_windows_executable_extension(&exe_path, None));
            assert!(has_windows_executable_extension(&cmd_path, Some(OsStr::new(""))));
            assert!(has_windows_executable_extension(&bat_path, Some(OsStr::new("exe;Cmd;BAT"))));
            assert!(!has_windows_executable_extension(&txt_path, Some(OsStr::new("exe;Cmd;BAT"))));
            assert!(!has_windows_executable_extension(&root.path().join("dot."), Some(OsStr::new(";exe"))));
        }
        Ok(())
    }
}
