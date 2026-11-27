use super::*;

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
    ResourcePacks,
    ShaderPacks,
    Notes,
    Worlds,
    Servers,
    Screenshots,
    Settings,
    OtherLogs,
}



impl Launcher {
    pub(super) fn edit(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        page: &mut EditPage,
        notes: &mut NotesDraft,
        _body_height: f32,
    ) -> bool {
        if !self.io_cache.is_empty() {
            self.io_cache.prune_stale(Instant::now());
        }
        let content_height = (ui.available_height() - 48.0).max(100.0);
        let mut close_dialog = false;

        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), content_height),
            Layout::left_to_right(Align::Min),
            |ui| {
                ui.vertical(|ui| {
                    ui.set_width(148.0);
                    ui.set_max_width(148.0);
                    egui::ScrollArea::vertical()
                        .id_salt("editor_sidebar_scroll")
                        .auto_shrink([false, false])
                        .max_height(content_height)
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(144.0);
                                ui.spacing_mut().item_spacing.y = 2.0;
                                let sections = [
                                    (EditPage::Log, "Minecraft Log", "log"),
                                    (EditPage::Version, "Version", "star"),
                                    (EditPage::ManagedPack, "Managed Pack", "modrinth"),
                                    (EditPage::Mods, "Mods", "loadermods"),
                                    (EditPage::ResourcePacks, "Resource Packs", "resourcepacks"),
                                    (EditPage::ShaderPacks, "Shader Packs", "shaderpacks"),
                                    (EditPage::Notes, "Notes", "notes"),
                                    (EditPage::Worlds, "Worlds", "worlds"),
                                    (EditPage::Servers, "Servers", "server"),
                                    (EditPage::Screenshots, "Screenshots", "screenshots"),
                                    (EditPage::Settings, "Settings", "settings"),
                                    (EditPage::OtherLogs, "Other Logs", "log"),
                                ];
                                for (section, label, icon_key) in sections {
                                    if section == EditPage::ManagedPack && self.managed_pack.is_none() {
                                        continue;
                                    }
                                    let is_selected = *page == section;
                                    let (rect, resp) = ui.allocate_exact_size(vec2(144.0, 28.0), Sense::click());
                                    if is_selected {
                                        let fill = if resp.hovered() {
                                            Color32::from_rgb(55, 145, 128)
                                        } else {
                                            Color32::from_rgb(45, 128, 112)
                                        };
                                        ui.painter().rect_filled(rect, 4.0, fill);
                                    } else if resp.hovered() {
                                        ui.painter().rect_filled(rect, 4.0, Color32::from_rgb(56, 56, 56));
                                    }

                                    if let Some(tex) = self.artwork.glyphs.get(icon_key) {
                                        let icon_rect = egui::Rect::from_min_size(
                                            pos2(rect.left() + 6.0, rect.center().y - 8.0),
                                            vec2(16.0, 16.0),
                                        );
                                        ui.painter().image(
                                            tex.id(),
                                            icon_rect,
                                            egui::Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                                            Color32::WHITE,
                                        );
                                    }

                                    let text_color = if is_selected || resp.hovered() {
                                        Color32::WHITE
                                    } else {
                                        Color32::from_gray(210)
                                    };
                                    ui.painter().text(
                                        pos2(rect.left() + 28.0, rect.center().y),
                                        Align2::LEFT_CENTER,
                                        label,
                                        FontId::proportional(12.0),
                                        text_color,
                                    );
                                    if resp.clicked() {
                                        *page = section;
                                    }
                                }
                            });
                        });
                });
                ui.add_space(6.0);
                vertical_separator(ui, content_height);
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    let right_width = (ui.available_width() - 4.0).max(100.0);
                    ui.set_width(right_width);
                    ui.set_max_width(right_width);
                    match page {
                        EditPage::Version => self.editor_version_tab(ui, instance, content_height),
                        EditPage::ManagedPack => self.managed_pack_page(ui, instance),
                        EditPage::Log => self.editor_log_tab(ui, instance, content_height),
                        EditPage::Mods => self.editor_mods_tab(ui, instance, content_height),
                        EditPage::ResourcePacks => {
                            self.editor_packs_tab(ui, instance, "Resource Packs", "resourcepacks", "zip", content_height)
                        }
                        EditPage::ShaderPacks => {
                            self.editor_packs_tab(ui, instance, "Shader Packs", "shaderpacks", "zip", content_height)
                        }
                        EditPage::Notes => self.editor_notes_tab(ui, instance, notes, content_height),
                        EditPage::Worlds => self.worlds_page(ui, instance),
                        EditPage::Servers => self.editor_servers_tab(ui, instance, content_height),
                        EditPage::Screenshots => self.editor_screenshots_tab(ui, instance, content_height),
                        EditPage::Settings => self.editor_settings_tab(ui, instance, content_height),
                        EditPage::OtherLogs => self.editor_other_logs_tab(ui, instance, content_height),
                    }
                });
            },
        );

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        ui.horizontal(|ui| {
            if ui.button("Help").clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(WIKI));
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().button_padding = vec2(12.0, 4.0);
                if ui.button("Close").clicked() {
                    // Closing used to throw away unsaved notes without a word.
                    // Save them first; stay open if saving fails (the error is shown).
                    close_dialog = !notes.dirty() || self.save_notes(instance, notes);
                }
                let is_running = self.launcher_cancel.is_some();
                if ui
                    .add_enabled(is_running, egui::Button::new("Kill"))
                    .clicked()
                {
                    self.act(ui.ctx(), Action::Kill);
                }
                let launch_popup_id = ui.make_persistent_id("editor_launch_menu");
                let (launch_rect, launch_resp) = ui.allocate_exact_size(vec2(84.0, 24.0), Sense::click());
                let btn_bg = if is_running {
                    ui.visuals().widgets.inactive.bg_fill
                } else if launch_resp.hovered() {
                    ui.visuals().widgets.hovered.bg_fill
                } else {
                    ui.visuals().widgets.inactive.bg_fill
                };
                ui.painter().rect_filled(launch_rect, 4.0, btn_bg);
                ui.painter().rect_stroke(
                    launch_rect,
                    4.0,
                    ui.visuals().widgets.inactive.bg_stroke,
                    egui::StrokeKind::Inside,
                );

                let arrow_w = 18.0;
                let sep_x = launch_rect.right() - arrow_w;
                let arrow_clicked = !is_running
                    && launch_resp.clicked()
                    && launch_resp.interact_pointer_pos().is_some_and(|pos| pos.x >= sep_x);
                let main_clicked = !is_running && launch_resp.clicked() && !arrow_clicked;

                let text_color = if is_running {
                    ui.visuals().weak_text_color()
                } else {
                    ui.visuals().text_color()
                };
                ui.painter().text(
                    pos2(launch_rect.left() + 10.0, launch_rect.center().y),
                    Align2::LEFT_CENTER,
                    "Launch",
                    FontId::proportional(12.0),
                    text_color,
                );
                ui.painter().text(
                    pos2(launch_rect.right() - 8.0, launch_rect.center().y),
                    Align2::CENTER_CENTER,
                    "▾",
                    FontId::proportional(10.0),
                    text_color,
                );

                if !is_running {
                    if arrow_clicked {
                        ui.memory_mut(|m| m.toggle_popup(launch_popup_id));
                    }
                    if main_clicked {
                        self.launch(ui.ctx(), instance.clone());
                    }
                    egui::popup_above_or_below_widget(
                        ui,
                        launch_popup_id,
                        &launch_resp,
                        egui::AboveOrBelow::Above,
                        egui::PopupCloseBehavior::CloseOnClick,
                        |ui| {
                            self.launch_menu(ui, instance.clone());
                        },
                    );
                }
            });
        });

        !close_dialog
    }

    pub(super) fn editor_version_tab(&mut self, ui: &mut Ui, instance: &Instance, height: f32) {
        ui.horizontal(|ui| {
            let left_width = (ui.available_width() - 150.0).max(180.0);
            ui.allocate_ui_with_layout(
                vec2(left_width, height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.heading("Version");
                    ui.separator();
                    ui.add_space(2.0);
                    let comps = self.cached_components(instance);
                    if self.editor_selected_component.is_none() && !comps.is_empty() {
                        self.editor_selected_component = Some(0);
                    }
                    let filter = self.editor_search.to_ascii_lowercase();
                    let scroll_h = (height - 80.0).max(80.0);

                    // Table Header
                    let col_name_w = (left_width - 90.0).max(120.0);
                    ui.horizontal(|ui| {
                        ui.add_space(24.0);
                        ui.add_sized([col_name_w - 24.0, 18.0], egui::Label::new(RichText::new("Name").strong()));
                        ui.add_sized([60.0, 18.0], egui::Label::new(RichText::new("Version").strong()));
                    });
                    ui.separator();

                    egui::ScrollArea::vertical()
                        .id_salt("editor_version_scroll")
                        .auto_shrink([false, false])
                        .max_height(scroll_h)
                        .show(ui, |ui| {
                            let table_w = left_width - 8.0;
                            for (idx, (name, version)) in comps.iter().enumerate() {
                                if !filter.is_empty()
                                    && !contains_ignore_ascii_case(name, &filter)
                                    && !contains_ignore_ascii_case(version, &filter)
                                {
                                    continue;
                                }
                                let is_sel = self.editor_selected_component == Some(idx);
                                let (row_rect, row_resp) = ui.allocate_exact_size(vec2(table_w, 22.0), Sense::click());
                                if is_sel {
                                    ui.painter().rect_filled(row_rect, 2.0, Color32::from_rgb(0, 120, 212));
                                } else if row_resp.hovered() {
                                    ui.painter().rect_filled(row_rect, 2.0, ui.visuals().widgets.hovered.bg_fill);
                                }
                                if row_resp.clicked() {
                                    self.editor_selected_component = Some(idx);
                                }

                                // Checkbox [✓]
                                let cb_rect = egui::Rect::from_center_size(
                                    pos2(row_rect.left() + 12.0, row_rect.center().y),
                                    vec2(14.0, 14.0),
                                );
                                ui.painter().rect_filled(
                                    cb_rect,
                                    2.0,
                                    if is_sel { Color32::from_rgb(0, 90, 180) } else { Color32::from_rgb(30, 140, 90) },
                                );
                                ui.painter().rect_stroke(
                                    cb_rect,
                                    2.0,
                                    Stroke::new(1.0_f32, Color32::from_gray(180)),
                                    egui::StrokeKind::Inside,
                                );
                                let p1 = pos2(cb_rect.left() + 3.0, cb_rect.center().y);
                                let p2 = pos2(cb_rect.left() + 6.0, cb_rect.center().y + 3.0);
                                let p3 = pos2(cb_rect.left() + 11.0, cb_rect.center().y - 3.0);
                                ui.painter().line_segment([p1, p2], Stroke::new(1.4_f32, Color32::WHITE));
                                ui.painter().line_segment([p2, p3], Stroke::new(1.4_f32, Color32::WHITE));

                                let text_color = if is_sel {
                                    Color32::WHITE
                                } else {
                                    ui.visuals().text_color()
                                };
                                ui.painter().text(
                                    pos2(row_rect.left() + 26.0, row_rect.center().y),
                                    Align2::LEFT_CENTER,
                                    name,
                                    FontId::proportional(12.0),
                                    text_color,
                                );
                                ui.painter().text(
                                    pos2(row_rect.right() - 8.0, row_rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    version,
                                    FontId::proportional(12.0),
                                    text_color,
                                );
                            }
                        });

                    ui.add_space(4.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.editor_search)
                            .hint_text("Search")
                            .desired_width(left_width - 8.0),
                    );

                    if self.loader_picker.selected.is_some() {
                        self.loader_settings(ui, instance);
                    }
                },
            );

            ui.add_space(6.0);
            vertical_separator(ui, height);
            ui.add_space(6.0);

            ui.vertical(|ui| {
                ui.set_width(136.0);
                egui::ScrollArea::vertical()
                    .id_salt("editor_version_actions_scroll")
                    .auto_shrink([false, false])
                    .max_height(height)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(136.0);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            let btn_w = 132.0;

                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Change Version")).clicked() {
                                self.flash = "Change Version clicked.".into();
                            }
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Move Up")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Move Down")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Remove")).clicked();

                            ui.separator();

                            ui.add_sized([btn_w, 24.0], egui::Button::new("Customize")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Edit")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Revert")).clicked();

                            ui.separator();

                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Install Loader")).clicked() {
                                if self.loader_picker.selected.is_none() {
                                    self.loader_picker.selected = Some(ModLoaderChoice::Fabric);
                                } else {
                                    self.loader_picker = LoaderPicker::default();
                                }
                            }
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Add to Minecraft.jar")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Replace Minecraft.jar")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Add Agents")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Add Empty")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Import Components")).clicked();

                            ui.separator();

                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Open .minecraft")).clicked()
                                && let Ok(dir) = instance.checked_game_dir() {
                                    self.open(&dir);
                                }
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Open libraries")).clicked() {
                                self.open(&self.store.root.join("libraries"));
                            }

                            ui.separator();

                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Reload")).clicked() {
                                self.reload();
                            }
                            ui.add_enabled(false, egui::Button::new("Download all").min_size(vec2(btn_w, 24.0)))
                                .on_disabled_hover_text("Not available in this build.");
                        });
                    });
            });
        });
    }

    pub(super) fn editor_log_tab(&mut self, ui: &mut Ui, instance: &Instance, height: f32) {
        let owns_log = self.log_instance.as_ref() == Some(&instance.id);
        ui.horizontal(|ui| {
            ui.heading("Minecraft Log");
            ui.add_space(8.0);
            let mut updating = !self.log_sink.paused();
            if ui.add_enabled(
                owns_log || self.log_instance.is_none(),
                egui::Checkbox::new(&mut updating, "Keep updating"),
            ).changed() {
                self.log_sink.set_paused(!updating);
            }
            ui.checkbox(&mut self.editor_log_wrap_lines, "Wrap lines");
            ui.checkbox(&mut self.editor_log_color_lines, "Color lines");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().button_padding = vec2(10.0, 3.0);
                if ui.add_enabled(owns_log, egui::Button::new("Clear")).clicked() {
                    self.log_sink.clear();
                    self.log.clear();
                    self.log_revision = self.log_sink.revision();
                }
                ui.add_enabled(false, egui::Button::new("Upload"))
                    .on_disabled_hover_text("Uploading logs is not available in this build.");
                if ui.add_enabled(owns_log, egui::Button::new("Copy")).clicked() {
                    let mut text = String::with_capacity(self.log.iter().map(|line| line.len() + 1).sum());
                    for (index, line) in self.log.iter().enumerate() {
                        if index > 0 {
                            text.push('\n');
                        }
                        text.push_str(line);
                    }
                    ui.ctx().copy_text(text);
                    self.flash = "Log copied to clipboard.".into();
                }
            });
        });

        ui.add_space(4.0);
        let log_h = (height - 75.0).max(60.0);

        let log_resp = egui::Frame::new()
            .fill(Color32::from_rgb(18, 18, 18))
            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(45, 45, 45)))
            .corner_radius(4.0)
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                if self.log.is_empty() || !owns_log {
                    ui.colored_label(
                        Color32::from_gray(140),
                        "Launch an instance to see its console output here.",
                    );
                    None
                } else {
                    self.editor_log_filter_cache.update(
                        &self.log,
                        self.log_revision,
                        &self.editor_log_search,
                    );
                    let row_h = ui.text_style_height(&egui::TextStyle::Monospace).max(15.0);
                    let filter_cache = &self.editor_log_filter_cache;
                    let log = &self.log;
                    let color_lines = self.editor_log_color_lines;
                    let wrap_lines = self.editor_log_wrap_lines;
                    let count = filter_cache.line_count(log);
                    let scroll = egui::ScrollArea::both()
                        .id_salt(("editor_log_view", &instance.id))
                        .auto_shrink([false, false])
                        .stick_to_bottom(true)
                        .max_height(log_h)
                        .show_rows(ui, row_h, count, |ui, row_range| {
                            for idx in row_range {
                                let Some(line) = filter_cache.line_at(log, idx) else {
                                    continue;
                                };
                                let color = if color_lines {
                                    use minecraft::LogLevel;
                                    match LogLevel::guess(line, LogLevel::Unknown) {
                                        LogLevel::Error | LogLevel::Fatal => Color32::from_rgb(255, 85, 85),
                                        LogLevel::Warning => Color32::from_rgb(255, 170, 0),
                                        LogLevel::Debug => Color32::from_rgb(85, 255, 255),
                                        _ => Color32::from_rgb(215, 215, 215),
                                    }
                                } else {
                                    Color32::from_rgb(215, 215, 215)
                                };
                                let rich = RichText::new(line).monospace().color(color);
                                if wrap_lines {
                                    ui.label(rich);
                                } else {
                                    ui.add(egui::Label::new(rich).truncate());
                                }
                            }
                        });
                    Some(scroll)
                }
            });

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let search_w = (ui.available_width() - 140.0).max(100.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.editor_log_search)
                    .hint_text("Search")
                    .desired_width(search_w),
            );
            ui.button("Find").clicked();
            if ui.add_enabled(log_resp.inner.is_some(), egui::Button::new("Bottom")).clicked()
                && let Some(scroll) = log_resp.inner
            {
                let mut state = scroll.state;
                state.offset.y = (scroll.content_size.y - scroll.inner_rect.height()).max(0.0);
                state.store(ui.ctx(), scroll.id);
                ui.ctx().request_repaint();
            }
        });
    }

    pub(super) fn editor_mods_tab(&mut self, ui: &mut Ui, instance: &Instance, height: f32) {
        let (mods_path, entries) = self.folder_listing(ui.ctx(), instance, "mods");
        let total = entries.len();
        let enabled_count = entries.iter().filter(|e| !e.name.ends_with(".disabled")).count();

        ui.horizontal(|ui| {
            let left_width = (ui.available_width() - 146.0).max(180.0);
            ui.allocate_ui_with_layout(
                vec2(left_width, height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.heading("Mods");
                    ui.separator();
                    ui.label(format!("{total} installed, {enabled_count} enabled"));
                    ui.add_space(2.0);

                    if self.editor_show_mod_downloader {
                        self.mod_browser(ui, instance);
                        ui.add_space(4.0);
                    }

                    let filter = self.editor_search.to_ascii_lowercase();
                    egui::ScrollArea::vertical()
                        .id_salt("editor_mods_scroll")
                        .auto_shrink([false, false])
                        .max_height((height - 75.0).max(60.0))
                        .show(ui, |ui| {
                            egui::Grid::new("editor_mods_grid")
                                .striped(true)
                                .min_col_width(80.0)
                                .spacing([16.0, 4.0])
                                .show(ui, |ui| {
                                    ui.strong("Enable");
                                    ui.strong("Name");
                                    ui.strong("Last Modified");
                                    ui.end_row();

                                    for entry in entries.iter() {
                                        if !filter.is_empty() && !contains_ignore_ascii_case(&entry.name, &filter) {
                                            continue;
                                        }

                                        let mut enabled = !entry.name.ends_with(".disabled");

                                        if ui.checkbox(&mut enabled, "").changed() {
                                            match set_resource_enabled(&entry.path, enabled) {
                                                Ok(new_path) => {
                                                    if self.editor_selected_item.as_ref() == Some(&entry.path) {
                                                        self.editor_selected_item = Some(new_path);
                                                    }
                                                    self.io_cache.invalidate();
                                                }
                                                Err(error) => self.show_error(error),
                                            }
                                        }

                                        let is_sel = self.editor_selected_item.as_ref() == Some(&entry.path);
                                        let clean_name = if entry.name.ends_with(".disabled") {
                                            entry.name.trim_end_matches(".disabled")
                                        } else {
                                            &entry.name
                                        };

                                        if ui.selectable_label(is_sel, clean_name).clicked() {
                                            self.editor_selected_item = Some(entry.path.clone());
                                        }

                                        ui.label(&entry.modified);
                                        ui.end_row();
                                    }
                                });
                        });

                    ui.add_space(4.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.editor_search)
                            .hint_text("Search")
                            .desired_width(left_width - 8.0),
                    );
                },
            );

            ui.add_space(4.0);
            vertical_separator(ui, height);
            ui.add_space(4.0);

            ui.vertical(|ui| {
                ui.set_width(136.0);
                egui::ScrollArea::vertical()
                    .id_salt("editor_mods_actions_scroll")
                    .auto_shrink([false, false])
                    .max_height(height)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(136.0);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            let btn_w = 132.0;

                            let dl_label = if self.editor_show_mod_downloader {
                                "Hide Download"
                            } else {
                                "Download Mods"
                            };
                            if ui.add_sized([btn_w, 24.0], egui::Button::new(dl_label)).clicked() {
                                self.editor_show_mod_downloader = !self.editor_show_mod_downloader;
                            }
                            ui.add_enabled(false, egui::Button::new("Check for Updates ▾").min_size(vec2(btn_w, 24.0)))
                                .on_disabled_hover_text("Not available in this build.");
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Change Version")).clicked();
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Add File")).clicked()
                                && let Some(picked) = rfd::FileDialog::new()
                                    .add_filter("Mods (*.jar;*.zip)", &["jar", "zip"])
                                    .pick_file()
                                {
                                    self.io_cache.invalidate();
                                    if let Err(e) = add_resource(&picked, &mods_path) {
                                        self.show_error(e);
                                    } else {
                                        self.flash = "Added mod.".into();
                                    }
                                }

                            ui.separator();

                            let has_sel = self.editor_selected_item.is_some();
                            if ui.add_enabled(has_sel, egui::Button::new("Remove").min_size(vec2(btn_w, 24.0))).clicked() {
                                self.remove_selected_item();
                            }
                            for (label, enable) in [("Enable", true), ("Disable", false)] {
                                if ui.add_enabled(has_sel, egui::Button::new(label).min_size(vec2(btn_w, 24.0))).clicked()
                                    && let Some(target) = self.editor_selected_item.clone()
                                {
                                    match set_resource_enabled(&target, enable) {
                                        Ok(new_path) => {
                                            self.editor_selected_item = Some(new_path);
                                            self.io_cache.invalidate();
                                        }
                                        Err(error) => self.show_error(error),
                                    }
                                }
                            }

                            ui.separator();

                            ui.add_sized([btn_w, 24.0], egui::Button::new("View Homepage")).clicked();
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Export List")).clicked() {
                                let list = entries
                                    .iter()
                                    .map(|e| e.name.as_str())
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                ui.ctx().copy_text(list);
                                self.flash = "Mod list copied to clipboard.".into();
                            }
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("View Folder")).clicked() {
                                let _ = fs::create_dir_all(&mods_path);
                                self.open(&mods_path);
                            }
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("View Configs")).clicked()
                                && let Ok(cfg_path) = instance_folder(instance, "config") {
                                    let _ = fs::create_dir_all(&cfg_path);
                                    self.open(&cfg_path);
                                }
                        });
                    });
            });
        });
    }

    pub(super) fn editor_packs_tab(
        &mut self,
        ui: &mut Ui,
        instance: &Instance,
        label: &str,
        folder: &str,
        ext: &str,
        height: f32,
    ) {
        let (pack_path, entries) = self.folder_listing(ui.ctx(), instance, folder);
        let total = entries.len();
        let enabled_count = entries.iter().filter(|e| !e.name.ends_with(".disabled")).count();

        ui.horizontal(|ui| {
            let left_width = (ui.available_width() - 146.0).max(180.0);
            ui.allocate_ui_with_layout(
                vec2(left_width, height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.heading(label);
                    ui.separator();
                    ui.label(format!("{total} installed, {enabled_count} enabled"));
                    ui.add_space(2.0);

                    let filter = self.editor_search.to_ascii_lowercase();
                    egui::ScrollArea::vertical()
                        .id_salt(format!("editor_{folder}_scroll"))
                        .auto_shrink([false, false])
                        .max_height((height - 75.0).max(60.0))
                        .show(ui, |ui| {
                            egui::Grid::new(format!("editor_{folder}_grid"))
                                .striped(true)
                                .min_col_width(80.0)
                                .spacing([16.0, 4.0])
                                .show(ui, |ui| {
                                    ui.strong("Enable");
                                    ui.strong("Name");
                                    ui.strong("Last Modified");
                                    ui.end_row();

                                    for entry in entries.iter() {
                                        if !filter.is_empty() && !contains_ignore_ascii_case(&entry.name, &filter) {
                                            continue;
                                        }

                                        let mut enabled = !entry.name.ends_with(".disabled");

                                        if ui.checkbox(&mut enabled, "").changed() {
                                            match set_resource_enabled(&entry.path, enabled) {
                                                Ok(new_path) => {
                                                    if self.editor_selected_item.as_ref() == Some(&entry.path) {
                                                        self.editor_selected_item = Some(new_path);
                                                    }
                                                    self.io_cache.invalidate();
                                                }
                                                Err(error) => self.show_error(error),
                                            }
                                        }

                                        let is_sel = self.editor_selected_item.as_ref() == Some(&entry.path);
                                        let clean_name = if entry.name.ends_with(".disabled") {
                                            entry.name.trim_end_matches(".disabled")
                                        } else {
                                            &entry.name
                                        };

                                        if ui.selectable_label(is_sel, clean_name).clicked() {
                                            self.editor_selected_item = Some(entry.path.clone());
                                        }

                                        ui.label(&entry.modified);
                                        ui.end_row();
                                    }
                                });
                        });

                    ui.add_space(4.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.editor_search)
                            .hint_text("Search")
                            .desired_width(left_width - 8.0),
                    );
                },
            );

            ui.add_space(4.0);
            vertical_separator(ui, height);
            ui.add_space(4.0);

            ui.vertical(|ui| {
                ui.set_width(136.0);
                egui::ScrollArea::vertical()
                    .id_salt(format!("editor_{folder}_actions_scroll"))
                    .auto_shrink([false, false])
                    .max_height(height)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(136.0);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            let btn_w = 132.0;

                            ui.add_sized([btn_w, 24.0], egui::Button::new(format!("Download {label}"))).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Check for Updates ▾")).clicked();
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("Add File")).clicked()
                                && let Some(picked) = rfd::FileDialog::new()
                                    .add_filter(label, &[ext])
                                    .pick_file()
                                {
                                    self.io_cache.invalidate();
                                    if let Err(e) = add_resource(&picked, &pack_path) {
                                        self.show_error(e);
                                    } else {
                                        self.flash = "Added pack.".into();
                                    }
                                }

                            ui.separator();

                            let has_sel = self.editor_selected_item.is_some();
                            if ui.add_enabled(has_sel, egui::Button::new("Remove").min_size(vec2(btn_w, 24.0))).clicked() {
                                self.remove_selected_item();
                            }
                            for (label, enable) in [("Enable", true), ("Disable", false)] {
                                if ui.add_enabled(has_sel, egui::Button::new(label).min_size(vec2(btn_w, 24.0))).clicked()
                                    && let Some(target) = self.editor_selected_item.clone()
                                {
                                    match set_resource_enabled(&target, enable) {
                                        Ok(new_path) => {
                                            self.editor_selected_item = Some(new_path);
                                            self.io_cache.invalidate();
                                        }
                                        Err(error) => self.show_error(error),
                                    }
                                }
                            }

                            ui.separator();

                            ui.add_sized([btn_w, 24.0], egui::Button::new("View Homepage")).clicked();
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("View Folder")).clicked() {
                                let _ = fs::create_dir_all(&pack_path);
                                self.open(&pack_path);
                            }
                        });
                    });
            });
        });
    }

    pub(super) fn editor_notes_tab(&mut self, ui: &mut Ui, instance: &Instance, notes: &mut NotesDraft, height: f32) {
        ui.heading("Notes");
        ui.separator();
        if let Some(error) = &notes.load_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            if ui.button("Retry loading notes").clicked() {
                *notes = NotesDraft::load(&self.store, instance);
            }
            return;
        }
        let _edit_h = (height - 80.0).max(100.0);
        ui.add(
            egui::TextEdit::multiline(&mut notes.text)
                .desired_rows(15)
                .desired_width(ui.available_width()),
        );
        ui.add_space(6.0);
        if ui
            .add_enabled(notes.dirty(), egui::Button::new("Save Notes").min_size(vec2(100.0, 26.0)))
            .clicked()
        {
            self.save_notes(instance, notes);
        }
    }

    pub(super) fn editor_servers_tab(&mut self, ui: &mut Ui, instance: &Instance, height: f32) {
        let game_dir = instance.checked_game_dir().unwrap_or_else(|_| instance.path.clone());
        ui.horizontal(|ui| {
            let left_width = (ui.available_width() - 146.0).max(180.0);
            ui.allocate_ui_with_layout(
                vec2(left_width, height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.heading("Servers");
                    ui.separator();
                    ui.label("Manage multiplayer servers configured for this instance.");
                    ui.add_space(6.0);

                    let list_h = (height - 180.0).max(60.0);
                    group_box(ui, "Server List", |ui| {
                        ui.allocate_ui_with_layout(
                            vec2(ui.available_width(), list_h),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.label("No servers configured or servers.dat is managed in-game.");
                            },
                        );
                    });

                    ui.add_space(6.0);
                    group_box(ui, "Server Details", |ui| {
                        ui.horizontal(|ui| {
                            ui.label("Name:");
                            let mut name = String::new();
                            ui.add(egui::TextEdit::singleline(&mut name).desired_width(180.0));
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label("Address:");
                            let mut addr = String::new();
                            ui.add(egui::TextEdit::singleline(&mut addr).desired_width(180.0));
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label("Resources:");
                            let mut choice = "Ask to download";
                            egui::ComboBox::from_id_salt("server_res_combo")
                                .selected_text(choice)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut choice, "Ask to download", "Ask to download");
                                    ui.selectable_value(&mut choice, "Always download", "Always download");
                                    ui.selectable_value(&mut choice, "Never download", "Never download");
                                });
                        });
                    });
                },
            );

            ui.add_space(4.0);
            vertical_separator(ui, height);
            ui.add_space(4.0);

            ui.vertical(|ui| {
                ui.set_width(136.0);
                egui::ScrollArea::vertical()
                    .id_salt("editor_servers_actions_scroll")
                    .auto_shrink([false, false])
                    .max_height(height)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(136.0);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            let btn_w = 132.0;

                            ui.add_sized([btn_w, 24.0], egui::Button::new("Add")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Remove")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Move Up")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Move Down")).clicked();
                            ui.add_sized([btn_w, 24.0], egui::Button::new("Join")).clicked();

                            ui.separator();

                            ui.add_sized([btn_w, 24.0], egui::Button::new("Refresh")).clicked();
                            if ui.add_sized([btn_w, 24.0], egui::Button::new("View Folder")).clicked() {
                                self.open(&game_dir);
                            }
                        });
                    });
            });
        });
    }

    pub(super) fn editor_screenshots_tab(&mut self, ui: &mut Ui, instance: &Instance, height: f32) {
        let (shots_path, entries) = self.folder_listing(ui.ctx(), instance, "screenshots");
        let total = entries.len();

        ui.horizontal(|ui| {
            let left_width = (ui.available_width() - 146.0).max(180.0);
            ui.allocate_ui_with_layout(
                vec2(left_width, height),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.heading("Screenshots");
                    ui.separator();
                    ui.label(format!("{total} available"));
                    ui.add_space(2.0);

                    if entries.is_empty() {
                        ui.label("No screenshots captured yet. Press F2 in-game to take screenshots.");
                    } else {
                        let filter = self.editor_search.to_ascii_lowercase();
                        egui::ScrollArea::vertical()
                            .id_salt("editor_screenshots_scroll")
                            .auto_shrink([false, false])
                            .max_height((height - 75.0).max(60.0))
                            .show(ui, |ui| {
                                egui::Grid::new("editor_screenshots_grid")
                                    .striped(true)
                                    .min_col_width(120.0)
                                    .spacing([16.0, 4.0])
                                    .show(ui, |ui| {
                                        ui.strong("Filename");
                                        ui.strong("Date Modified");
                                        ui.end_row();

                                        for entry in entries.iter() {
                                            if !filter.is_empty() && !contains_ignore_ascii_case(&entry.name, &filter) {
                                                continue;
                                            }

                                            let is_sel = self.editor_selected_item.as_ref() == Some(&entry.path);
                                            if ui.selectable_label(is_sel, &entry.name).clicked() {
                                                self.editor_selected_item = Some(entry.path.clone());
                                            }
                                            ui.label(&entry.modified);
                                            ui.end_row();
                                        }
                                    });
                            });

                        ui.add_space(4.0);
                        ui.add(
                            egui::TextEdit::singleline(&mut self.editor_search)
                                .hint_text("Search")
                                .desired_width(left_width - 8.0),
                        );
                    }
                },
            );

            ui.add_space(4.0);
            vertical_separator(ui, height);
            ui.add_space(4.0);

            ui.vertical(|ui| {
                ui.set_width(136.0);
                egui::ScrollArea::vertical()
                    .id_salt("editor_screenshots_actions_scroll")
                    .auto_shrink([false, false])
                    .max_height(height)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(136.0);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            let btn_w = 132.0;

                            let has_sel = self.editor_selected_item.is_some();
                            let image_to_copy = entries.iter().find(|entry| {
                                self.editor_selected_item.as_ref() == Some(&entry.path)
                                    && screenshot::is_png(&entry.path)
                            });
                            ui.add_enabled(false, egui::Button::new("Upload").min_size(vec2(btn_w, 24.0)))
                                .on_disabled_hover_text("Uploading screenshots is not available in this build.");
                            if ui.add_enabled(image_to_copy.is_some(), egui::Button::new("Copy Image").min_size(vec2(btn_w, 24.0))).clicked()
                                && let Some(entry) = image_to_copy {
                                    let result = instance_folder(instance, "screenshots").and_then(|folder| {
                                        ensure!(entry.path.parent() == Some(folder.as_path()), "Select an image in this instance's screenshots folder");
                                        screenshot::copy_image(ui.ctx(), &entry.path)
                                    });
                                    match result {
                                        Ok(()) => self.flash = "Screenshot copied to clipboard.".into(),
                                        Err(error) => self.show_error(error.context("Copy screenshot image")),
                                    }
                                }
                            if ui.add_enabled(has_sel, egui::Button::new("Copy File(s)").min_size(vec2(btn_w, 24.0))).clicked()
                                && let Some(target) = &self.editor_selected_item {
                                    ui.ctx().copy_text(target.display().to_string());
                                    self.flash = "File path copied to clipboard.".into();
                                }
                            if ui.add_enabled(has_sel, egui::Button::new("Delete").min_size(vec2(btn_w, 24.0))).clicked() {
                                self.remove_selected_item();
                            }
                            ui.add_enabled(false, egui::Button::new("Rename").min_size(vec2(btn_w, 24.0)))
                                .on_disabled_hover_text("Not available in this build.");

                            ui.separator();

                            if ui.add_sized([btn_w, 24.0], egui::Button::new("View Folder")).clicked() {
                                let _ = fs::create_dir_all(&shots_path);
                                self.open(&shots_path);
                            }
                        });
                    });
            });
        });
    }

    pub(super) fn editor_settings_tab(&mut self, ui: &mut Ui, instance: &Instance, height: f32) {
        egui::ScrollArea::vertical()
            .id_salt(("editor_settings_scroll", &instance.id))
            .max_height(height)
            .show(ui, |ui| {
                ui.heading("Settings");
                ui.separator();
                ui.add_space(2.0);

                ui.horizontal(|ui| {
                    if ui.button("Open Global Settings").clicked() {
                        self.dialog = Some(Dialog::Settings(SettingPage::General));
                    }
                    ui.label(RichText::new("The settings here are overrides for global settings.").italics());
                });
                ui.add_space(6.0);

                self.editor_game_window_settings(ui, instance);

                ui.add_space(8.0);

                self.instance_java_settings(ui, instance);

                ui.add_space(8.0);

                self.instance_custom_commands(ui, instance);
                ui.add_space(8.0);
                group_box(ui, "Game Time", |ui| {
                    let total_dur = crate::instances::prettify_duration(instance.total_time_played, true);
                    ui.label(format!("Total playtime for this instance: {total_dur}"));
                });
            });
    }

    pub(super) fn editor_game_window_settings(&mut self, ui: &mut Ui, instance: &Instance) {
        if self.instance_window_draft.as_ref().is_none_or(|(id, _, _)| id != &instance.id) {
            match instance.launch_overrides() {
                Ok(overrides) => {
                    let window = overrides.window.unwrap_or_else(|| self.preferences.game_window());
                    self.instance_window_draft = Some((instance.id.clone(), overrides.window.is_some(), window));
                }
                Err(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                    return;
                }
            }
        }
        let (_, enabled, window) = self.instance_window_draft.as_mut().unwrap();
        let save = group_box(ui, "Game Window", |ui| {
            ui.checkbox(enabled, "Override global window settings");
            ui.add_enabled_ui(*enabled, |ui| {
                ui.checkbox(&mut window.maximized, "Start Minecraft maximized");
                ui.add_enabled_ui(!window.maximized, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Window size");
                        ui.add(egui::DragValue::new(&mut window.width).range(1..=16_384));
                        ui.label("×");
                        ui.add(egui::DragValue::new(&mut window.height).range(1..=16_384));
                    });
                });
            });
            ui.button("Save Window Settings").clicked()
        });
        if save && !ui.is_sizing_pass() {
            let window = (*enabled).then_some(*window);
            match self.store.set_game_window_override(instance, window) {
                Ok(()) => self.flash = "Window settings saved.".into(),
                Err(error) => self.show_error(error),
            }
        }
    }

    pub(super) fn editor_other_logs_tab(&mut self, ui: &mut Ui, instance: &Instance, height: f32) {
        ui.heading("Other Logs");
        ui.separator();
        ui.add_space(4.0);
        let (logs_folder, log_entries) = self.folder_listing(ui.ctx(), instance, "logs");
        let (_, crash_entries) = self.folder_listing(ui.ctx(), instance, "crash-reports");
        let has_logs = !log_entries.is_empty() || !crash_entries.is_empty();

        ui.horizontal(|ui| {
            let selected_label = self
                .editor_selected_log_file
                .as_deref()
                .unwrap_or(if has_logs { "Select a log file" } else { "No log files found" });

            egui::ComboBox::from_id_salt("other_logs_combo")
                .selected_text(selected_label)
                .width(220.0)
                .show_ui(ui, |ui| {
                    for (prefix, entries) in [("logs", &log_entries), ("crash-reports", &crash_entries)] {
                        for entry in entries.iter() {
                            let label = format!("{prefix}/{}", entry.name);
                            let is_sel = self.editor_selected_log_file.as_deref() == Some(label.as_str());
                            if ui.selectable_label(is_sel, &label).clicked() {
                                self.editor_selected_item = Some(entry.path.clone());
                                self.editor_selected_log_file = Some(label);
                            }
                        }
                    }
                });

            let has_sel = self.editor_selected_item.is_some();
            if ui.add_enabled(has_sel, egui::Button::new("Delete Selected")).clicked() {
                self.remove_selected_item();
                if self.editor_selected_item.is_none() {
                    self.editor_selected_log_file = None;
                    self.editor_cached_other_log = None;
                }
            }
            if ui.button("Delete All").clicked() {
                let mut failures = Vec::new();
                for entry in log_entries.iter().chain(crash_entries.iter()) {
                    if let Err(error) = fs::remove_file(&entry.path) {
                        failures.push(format!("{}: {error}", entry.name));
                    }
                }
                self.io_cache.invalidate();
                self.editor_selected_item = None;
                self.editor_selected_log_file = None;
                self.editor_cached_other_log = None;
                if !failures.is_empty() {
                    self.show_error(anyhow::anyhow!(
                        "Some files could not be removed:\n{}",
                        failures.join("\n")
                    ));
                }
            }
        });

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.editor_log_keep_updating, "Keep updating");
            ui.checkbox(&mut self.editor_log_wrap_lines, "Wrap lines");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled(false, egui::Button::new("Upload"))
                    .on_disabled_hover_text("Uploading logs is not available in this build.");
                if ui.button("Copy").clicked()
                    && let Some(path) = self.editor_selected_item.clone()
                {
                    match fs::read_to_string(&path) {
                        Ok(content) => {
                            ui.ctx().copy_text(content);
                            self.flash = "Log copied to clipboard.".into();
                        }
                        Err(error) => {
                            let context = format!("Reading {}", path.display());
                            self.show_error(anyhow::Error::from(error).context(context));
                        }
                    }
                }
                if ui.button("Open Folder").clicked() {
                    self.open(&logs_folder);
                }
            });
        });

        ui.add_space(4.0);
        let log_h = (height - 110.0).max(60.0);
        let filter = self.editor_log_search.to_ascii_lowercase();

        match self.editor_selected_item.clone() {
            Some(path) => self.refresh_other_log(ui.ctx(), &path),
            None => self.editor_cached_other_log = None,
        }

        let wrap_lines = self.editor_log_wrap_lines;
        let keep_updating = self.editor_log_keep_updating;
        let log_resp = egui::Frame::new()
            .fill(Color32::from_rgb(18, 18, 18))
            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(45, 45, 45)))
            .corner_radius(4.0)
            .inner_margin(Margin::same(6))
            .show(ui, |ui| match &mut self.editor_cached_other_log {
                None => {
                    ui.colored_label(Color32::from_gray(140), "Select a log file above to view its contents.");
                }
                Some(cached) => {
                    if let Some(error) = &cached.error {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            format!("Could not read the selected log file: {error}"),
                        );
                        return;
                    }
                    if cached.truncated {
                        ui.label(RichText::new("Only the last 4 MiB of this file is shown.").weak());
                    }
                    // The search result is memoised, so typing in the box does not rescan
                    // every line on every frame.
                    cached.update_matches(&filter);
                    let cached = &*cached;
                    let row_h = ui.text_style_height(&egui::TextStyle::Monospace).max(15.0);
                    let count = if filter.is_empty() { cached.lines.len() } else { cached.matches.len() };
                    egui::ScrollArea::both()
                        .id_salt("other_log_view_scroll")
                        .auto_shrink([false, false])
                        .stick_to_bottom(keep_updating)
                        .max_height(log_h)
                        .show_rows(ui, row_h, count, |ui, row_range| {
                            for idx in row_range {
                                let line_index = if filter.is_empty() {
                                    idx
                                } else {
                                    match cached.matches.get(idx) {
                                        Some(&line_index) => line_index,
                                        None => continue,
                                    }
                                };
                                let Some(line) = cached.lines.get(line_index) else { continue };
                                let rich = RichText::new(line.as_str())
                                    .monospace()
                                    .color(Color32::from_rgb(215, 215, 215));
                                if wrap_lines {
                                    ui.label(rich);
                                } else {
                                    ui.add(egui::Label::new(rich).truncate());
                                }
                            }
                        });
                }
            });

        if log_resp.response.hovered()
            && ui.input(|i| i.raw_scroll_delta.y > 0.0 || i.smooth_scroll_delta.y > 0.0)
        {
            self.editor_log_keep_updating = false;
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.editor_log_search)
                    .hint_text("Search")
                    .desired_width(180.0),
            );
            ui.button("Find").clicked();
            ui.separator();
            if ui.button("Bottom").clicked() {
                self.editor_log_keep_updating = true;
            }
        });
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

    pub(super) fn worlds_page(&mut self, ui: &mut Ui, instance: &Instance) {
        let game_dir = match instance.checked_game_dir() {
            Ok(path) => path,
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, format!("{error:#}"));
                return;
            }
        };
        let request = self.world_join_support.entry(instance.version.clone()).or_default();
        let retry = match request {
            Request::Idle => true,
            Request::Loading(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Checking Quick Play support…");
                });
                false
            }
            Request::Failed(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                ui.button("Retry Quick Play check").clicked()
            }
            Request::Ready(_) => false,
        };
        if retry && !ui.is_sizing_pass() {
            let (root, version) = (self.store.root.clone(), instance.version.clone());
            *request = spawn_request(ui.ctx(), &self.tx, move |id| {
                let result = minecraft::supports_world_join(&root, &version);
                Event::WorldJoinSupport(version, id, result)
            });
        }
        let show_join = request.ready() == Some(&true) && self.launcher_cancel.is_none();
        match self.world_browser.show(ui, &game_dir, show_join) {
            Some(WorldAction::Join(target)) => {
                if self.accounts.iter().any(|account| account.uuid == self.preferences.active_account) {
                    self.launch_with_target(ui.ctx(), instance.clone(), Some(target), None);
                } else {
                    self.show_error(anyhow::anyhow!(
                        "Select a default account in Settings → Accounts before joining a world."
                    ));
                }
            }
            Some(WorldAction::OpenFolder(path)) => {
                if path == game_dir.join("saves")
                    && let Err(error) = fs::create_dir_all(&path)
                {
                    self.show_error(error.into());
                } else {
                    self.open(&path);
                }
            }
            None => {}
        }
    }

    pub(super) fn loader_settings(&mut self, ui: &mut Ui, instance: &Instance) {
        ui.add_space(9.0);
        ui.separator();
        let has_loader = match self.cached_loader_info(instance) {
            Ok((found, _)) => found,
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                return;
            }
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for loader in ModLoaderChoice::INSTALLABLE {
                let Some(uid) = loader.uid() else { continue };
                if ui
                    .add_enabled(
                        self.launcher_cancel.is_none() && !self.mods.installing,
                        egui::Button::new(format!("Install {}...", loader.name())).min_size(vec2(0.0, 24.0)),
                    )
                    .clicked()
                {
                    let id = self.next_request_id();
                    self.loader_picker = LoaderPicker {
                        selected: Some(loader),
                        working: true,
                        request_id: id,
                        ..Default::default()
                    };
                    let (tx, ctx, version) = (
                        self.tx.clone(),
                        ui.ctx().clone(),
                        instance.version.clone(),
                    );
                    thread::spawn(move || {
                        let result = run_guarded(|| minecraft::loader_version_details(uid, &version));
                        let _ = tx.send(Event::LoaderVersions(id, result));
                        ctx.request_repaint();
                    });
                }
            }
            if has_loader
                && ui
                    .add_enabled(
                        self.launcher_cancel.is_none() && !self.mods.installing,
                        egui::Button::new("Remove Loader").min_size(vec2(0.0, 24.0)),
                    )
                    .clicked()
            {
                match self.store.set_loader(instance, None) {
                    Ok(()) => {
                        self.loader_picker = LoaderPicker::default();
                        self.mods = ModBrowser::default();
                        self.reload();
                        self.flash = "Removed loader.".into();
                    }
                    Err(error) => self.show_error(error),
                }
            }
        });
        let Some(loader) = self.loader_picker.selected else {
            return;
        };
        let Some(uid) = loader.uid() else {
            return;
        };
        if self.loader_picker.working {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading compatible versions…");
            });
        } else if self.loader_picker.available.is_empty() {
            ui.label("No compatible loader versions were found.");
        } else {
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("loader-version")
                    .height(190.0)
                    .selected_text(&self.loader_picker.version)
                    .show_ui(ui, |ui| {
                        for version in &self.loader_picker.available {
                            ui.selectable_value(
                                &mut self.loader_picker.version,
                                version.clone(),
                                version,
                            );
                        }
                    });
                if ui
                    .add_enabled(
                        self.launcher_cancel.is_none() && !self.mods.installing,
                        egui::Button::new("Install"),
                    )
                    .clicked()
                {
                    match self.store.set_loader(
                        instance,
                        Some((uid, &self.loader_picker.version)),
                    ) {
                        Ok(()) => {
                            self.flash = format!(
                                "Installed {} {}.",
                                loader.name(), self.loader_picker.version
                            );
                            self.loader_picker = LoaderPicker::default();
                            self.mods = ModBrowser::default();
                            self.reload();
                        }
                        Err(error) => self.show_error(error),
                    }
                }
            });
        }
    }

    pub(super) fn mod_browser(&mut self, ui: &mut Ui, instance: &Instance) {
        if ui
            .button(if self.mods.visible {
                "Close Modrinth"
            } else {
                "Download Mods..."
            })
            .clicked()
        {
            self.mods.visible = !self.mods.visible;
        }
        if !self.mods.visible {
            return;
        }
        let loader = match self.cached_loader_info(instance) {
            Ok((_, Some(loader))) => loader,
            Ok((_, None)) => {
                ui.label("Install Fabric or Quilt on the Version page to download compatible mods.");
                return;
            }
            Err(error) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                return;
            }
        };
        ui.horizontal_wrapped(|ui| {
            let input = ui.add(
                egui::TextEdit::singleline(&mut self.mods.query)
                    .hint_text("Search Modrinth")
                    .desired_width((ui.available_width() - 96.0).max(100.0)),
            );
            let enter = pressed_enter(ui, &input);
            if ui
                .add_enabled(!self.mods.searching, egui::Button::new("Search"))
                .clicked()
                || (enter && !self.mods.searching)
            {
                let id = self.next_request_id();
                self.mods.searching = true;
                self.mods.request_id = id;
                self.mods.results.clear();
                let (tx, ctx, version, query) = (
                    self.tx.clone(),
                    ui.ctx().clone(),
                    instance.version.clone(),
                    self.mods.query.clone(),
                );
                thread::spawn(move || {
                    let result = run_guarded(|| modrinth::search(&query, &version, loader));
                    let _ = tx.send(Event::ModResults(id, result));
                    ctx.request_repaint();
                });
            }
            if self.mods.searching || self.mods.installing {
                ui.spinner();
            }
        });
        let mut selection = None;
        egui::ScrollArea::vertical()
            .id_salt("modrinth-search")
            .max_height(155.0)
            .show(ui, |ui| {
                for project in &self.mods.results {
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !self.mods.installing && self.launcher_cancel.is_none(),
                                egui::Button::new("Install"),
                            )
                            .clicked()
                        {
                            selection = Some(project.id.clone());
                        }
                        ui.vertical(|ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&project.title).strong()).truncate(),
                            )
                            .on_hover_text(&project.description);
                            ui.add(egui::Label::new(&project.author).truncate());
                        });
                    });
                }
            });
        if let Some(project_id) = selection {
            self.mods.installing = true;
            let (tx, ctx, instance) = (self.tx.clone(), ui.ctx().clone(), instance.clone());
            thread::spawn(move || {
                let result = run_guarded(|| modrinth::install(&instance, &project_id, loader));
                let _ = tx.send(Event::ModInstalled(result));
                ctx.request_repaint();
            });
        }
        ui.separator();
    }
}
