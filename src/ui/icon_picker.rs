use crate::ui::localization::tr;
use std::path::PathBuf;

use eframe::egui::{
    self, Align, Color32, Key, Layout, Modifiers, Rect, Sense, StrokeKind, Ui, UiBuilder,
    WidgetInfo, WidgetType, vec2,
};

const CELL_WIDTH: f32 = 100.0;
const CELL_HEIGHT: f32 = 78.0;
const ICON_SIZE: f32 = 48.0;
const GRID_SPACING: f32 = 5.0;

pub(super) struct IconEntry {
    pub(super) key: String,
    pub(super) label: String,
    pub(super) builtin: bool,
    pub(super) removable: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Category {
    #[default]
    All,
    Modern,
    Legacy,
    Modpacks,
    Custom,
}

impl Category {
    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Modern => "Modern",
            Self::Legacy => "Legacy",
            Self::Modpacks => "Modpacks",
            Self::Custom => "Custom",
        }
    }

    fn of(entry: &IconEntry, lower_label: &str) -> Self {
        if entry.builtin {
            if lower_label.ends_with("_legacy") {
                Self::Legacy
            } else {
                Self::Modern
            }
        } else if ["curseforge_", "modrinth_", "ftb_", "technic_", "atl_"]
            .iter()
            .any(|prefix| lower_label.starts_with(prefix))
        {
            Self::Modpacks
        } else {
            Self::Custom
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum IconPickerAction {
    Accept,
    Cancel,
    Add,
    Remove,
    OpenFolder,
    Drop(Vec<PathBuf>),
}

#[derive(Clone, Debug, Default)]
pub(super) struct IconPicker {
    selected: String,
    search: String,
    category: Category,
    scroll_to_selection: bool,
    removed_selection: bool,
}

impl IconPicker {
    pub(super) fn new(selected: String) -> Self {
        Self {
            selected,
            scroll_to_selection: true,
            ..Self::default()
        }
    }

    pub(super) fn selected(&self) -> &str {
        &self.selected
    }

    pub(super) fn select(&mut self, key: String) {
        self.selected = key;
        self.removed_selection = false;
        self.scroll_to_selection = true;
    }

    pub(super) fn selection_removed(&mut self) {
        self.selected.clear();
        // Qt leaves the button active until the next selectionChanged signal
        // with a non-empty selection. Never reuse a deleted file as the target.
        self.removed_selection = true;
        self.scroll_to_selection = false;
    }

    fn visible_entries<'a>(&self, entries: &'a [IconEntry]) -> Vec<&'a IconEntry> {
        let search = self.search.trim();
        let lower_search = (!search.is_ascii()).then(|| search.to_lowercase());
        entries
            .iter()
            .filter(|entry| {
                let matches_search = if search.is_empty() {
                    true
                } else if let Some(needle) = &lower_search {
                    entry.label.to_lowercase().contains(needle)
                } else if entry.label.is_ascii() {
                    let needle = search.as_bytes();
                    entry
                        .label
                        .as_bytes()
                        .windows(needle.len())
                        .any(|window| window.eq_ignore_ascii_case(needle))
                } else {
                    entry.label.to_lowercase().contains(&search.to_ascii_lowercase())
                };
                if !matches_search {
                    return false;
                }
                self.category == Category::All
                    || self.category == Category::of(entry, &entry.label.to_ascii_lowercase())
            })
            .collect()
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        entries: &[IconEntry],
        max_height: f32,
        mut paint_icon: impl FnMut(&mut Ui, &str, f32),
    ) -> Option<IconPickerAction> {
        let top = ui.cursor().top();
        let height = max_height.min(ui.available_height());
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("icon-picker-category")
                .selected_text(tr(self.category.label()))
                .width(104.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.category, Category::All, tr("All"));
                    ui.separator();
                    for category in [
                        Category::Modern,
                        Category::Legacy,
                        Category::Modpacks,
                        Category::Custom,
                    ] {
                        ui.selectable_value(&mut self.category, category, tr(category.label()));
                    }
                })
                .response
                .widget_info(|| WidgetInfo::labeled(WidgetType::ComboBox, true, "Icon category"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.search.is_empty()
                    && ui.small_button("×").on_hover_text(tr("Clear search")).clicked()
                {
                    self.search.clear();
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .desired_width(200.0)
                        .hint_text(tr("Search Icons...")),
                );
            });
        });

        let visible = self.visible_entries(entries);
        let grid_id = ui.make_persistent_id("icon-picker-grid");
        let scroll_pending = self.scroll_to_selection;
        if scroll_pending
            && visible.iter().any(|entry| entry.key == self.selected)
            && ui.memory(|memory| {
                memory.focused().is_some_and(|focused| {
                    visible
                        .iter()
                        .any(|entry| focused == grid_id.with(&entry.key))
                })
            })
        {
            ui.memory_mut(|memory| memory.request_focus(grid_id.with(&self.selected)));
        }
        let mut action = None;
        let mut grid_has_focus = false;
        let header = ui.cursor().top() - top;
        let footer = ui.spacing().interact_size.y + 2.0 * ui.spacing().item_spacing.y;
        let grid_height = (height - header - footer).max(CELL_HEIGHT);
        let scroll = egui::ScrollArea::vertical()
            .id_salt(grid_id)
            .max_height(grid_height)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(GRID_SPACING, GRID_SPACING);
                let columns = ((ui.available_width() + GRID_SPACING) / (CELL_WIDTH + GRID_SPACING))
                    .floor()
                    .max(1.0) as usize;
                for (row_index, row) in visible.chunks(columns).enumerate() {
                    ui.horizontal(|ui| {
                        for (column, entry) in row.iter().enumerate() {
                            let (rect, _) = ui
                                .allocate_exact_size(vec2(CELL_WIDTH, CELL_HEIGHT), Sense::hover());
                            let id = grid_id.with(&entry.key);
                            let response = ui.interact(rect, id, Sense::click());
                            let selected = self.selected == entry.key;
                            if selected && self.scroll_to_selection && !ui.is_sizing_pass() {
                                ui.scroll_to_rect(rect, None);
                                self.scroll_to_selection = false;
                            }
                            let focused = response.has_focus();
                            grid_has_focus |= focused;
                            if focused {
                                ui.memory_mut(|memory| {
                                    memory.set_focus_lock_filter(
                                        id,
                                        egui::EventFilter {
                                            horizontal_arrows: true,
                                            vertical_arrows: true,
                                            ..Default::default()
                                        },
                                    )
                                });
                                // In Qt, arrow keys move the focus and selection together.
                                if response.gained_focus() && !scroll_pending {
                                    self.selected.clone_from(&entry.key);
                                }
                                let index = row_index * columns + column;
                                if ui.is_enabled()
                                    && let Some(target) =
                                        arrow_target(ui, index, columns, visible.len())
                                {
                                    let next = visible[target];
                                    self.select(next.key.clone());
                                    ui.memory_mut(|memory| {
                                        memory.request_focus(grid_id.with(&next.key))
                                    });
                                }
                            }
                            if response.clicked() {
                                self.selected.clone_from(&entry.key);
                                if response.double_clicked() {
                                    action = Some(IconPickerAction::Accept);
                                }
                            }
                            let selected = self.selected == entry.key;
                            response.widget_info(|| {
                                WidgetInfo::selected(
                                    WidgetType::SelectableLabel,
                                    true,
                                    selected,
                                    &entry.label,
                                )
                            });
                            if ui.is_rect_visible(rect) {
                                draw_cell(
                                    ui,
                                    rect,
                                    entry,
                                    selected,
                                    response.hovered(),
                                    focused,
                                    &mut paint_icon,
                                );
                            }
                            response.on_hover_text(&entry.label);
                        }
                    });
                }
            });

        if !self.selected.is_empty() {
            self.removed_selection = false;
        }
        let removable = entries
            .iter()
            .any(|entry| entry.key == self.selected && entry.removable);
        if ui.is_enabled() && grid_has_focus {
            if removable && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Delete)) {
                action = Some(IconPickerAction::Remove);
            } else if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Plus)) {
                action = Some(IconPickerAction::Add);
            } else if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter)) {
                action = Some(IconPickerAction::Accept);
            }
        }

        let dropped = if ui.is_enabled() {
            ui.input_mut(|input| {
                if input
                    .pointer
                    .hover_pos()
                    .is_some_and(|pointer| scroll.inner_rect.contains(pointer))
                {
                    std::mem::take(&mut input.raw.dropped_files)
                        .into_iter()
                        .filter_map(|item| item.path)
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                }
            })
        } else {
            Vec::new()
        };
        if !dropped.is_empty() {
            action = Some(IconPickerAction::Drop(dropped));
        }

        ui.horizontal(|ui| {
            if ui.button(tr("Add Icon")).clicked() {
                action = Some(IconPickerAction::Add);
            }
            if ui
                .add_enabled(removable || self.removed_selection, egui::Button::new(tr("Remove Icon")))
                .clicked() && removable
            {
                action = Some(IconPickerAction::Remove);
            }
            if ui.button(tr("Open Folder")).clicked() {
                action = Some(IconPickerAction::OpenFolder);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(tr("Cancel")).clicked() {
                    action = Some(IconPickerAction::Cancel);
                }
                if ui.button(tr("OK")).clicked() {
                    action = Some(IconPickerAction::Accept);
                }
            });
        });
        action
    }
}

fn arrow_target(ui: &Ui, index: usize, columns: usize, length: usize) -> Option<usize> {
    if !ui.is_enabled() {
        return None;
    }
    ui.input_mut(|input| {
        for (key, target) in [
            (Key::ArrowLeft, index.checked_sub(1)),
            (Key::ArrowRight, Some(index + 1)),
            (Key::ArrowUp, index.checked_sub(columns)),
            (Key::ArrowDown, Some(index + columns)),
        ] {
            if input.consume_key(Modifiers::NONE, key) {
                return target.filter(|&target| target < length);
            }
        }
        None
    })
}

fn draw_cell(
    ui: &mut Ui,
    rect: Rect,
    entry: &IconEntry,
    selected: bool,
    hovered: bool,
    focused: bool,
    paint_icon: &mut impl FnMut(&mut Ui, &str, f32),
) {
    let visuals = ui.visuals();
    let fill = if selected {
        if visuals.dark_mode { Color32::from_gray(76) } else { Color32::from_gray(220) }
    } else if hovered {
        visuals.widgets.hovered.bg_fill
    } else {
        Color32::TRANSPARENT
    };
    let text = visuals.text_color();
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, 2.0, fill);
    if focused {
        painter.rect_stroke(rect, 2.0, visuals.selection.stroke, StrokeKind::Inside);
    }

    let art_rect = Rect::from_center_size(
        egui::pos2(rect.center().x, rect.top() + ICON_SIZE / 2.0 + 2.0),
        vec2(ICON_SIZE, ICON_SIZE),
    );
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(art_rect)
            .layout(Layout::top_down(Align::Center)),
    );
    paint_icon(&mut child, &entry.key, ICON_SIZE);

    let mut caption = egui::text::LayoutJob::simple(
        entry.label.clone(),
        egui::TextStyle::Small.resolve(ui.style()),
        text,
        rect.width(),
    );
    caption.halign = Align::Center;
    caption.wrap.max_rows = 2;
    let galley = painter.layout_job(caption);
    painter.galley(
        egui::pos2(rect.center().x, art_rect.bottom() + 2.0),
        galley,
        text,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_icon_picker_keeps_file_actions_and_confirmation_visible() {
        let ctx = egui::Context::default();
        let mut picker = IconPicker::new("icon 25".to_owned());
        let entries: Vec<_> = (0..40).map(|i| entry(&format!("icon {i}"), true)).collect();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(450.0, 360.0));
        let output = ctx.run(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                picker.show(ui, &entries, 360.0, |_, _, _| {});
            });
        });
        for label in ["Add Icon", "Remove Icon", "Open Folder", "OK", "Cancel"] {
            assert!(output.shapes.iter().any(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    screen.intersect(shape.clip_rect).contains_rect(text.visual_bounding_rect())
                }
                _ => false,
            }), "Missing or clipped {label}");
        }
    }

    fn entry(label: &str, builtin: bool) -> IconEntry {
        IconEntry {
            key: label.to_owned(),
            label: label.to_owned(),
            builtin,
            removable: !builtin,
        }
    }

    #[test]
    fn icon_picker_filters_on_reference_categories_and_case_insensitive_literal_search() {
        let entries = [
            entry("default", true),
            entry("Grass_Legacy", true),
            entry("CurseForge_Cat", false),
            entry("Personal[Cat]", false),
            entry("ftb_builtin", true),
        ];
        let mut picker = IconPicker::new("default".to_owned());
        for (category, expected) in [
            (Category::Modern, vec!["default", "ftb_builtin"]),
            (Category::Legacy, vec!["Grass_Legacy"]),
            (Category::Modpacks, vec!["CurseForge_Cat"]),
            (Category::Custom, vec!["Personal[Cat]"]),
        ] {
            picker.category = category;
            let actual = picker
                .visible_entries(&entries)
                .into_iter()
                .map(|entry| entry.key.as_str());
            assert_eq!(actual.collect::<Vec<_>>(), expected);
        }
        picker.category = Category::All;
        picker.search = "[CAT]".to_owned();
        assert_eq!(picker.visible_entries(&entries)[0].key, "Personal[Cat]");
        assert_eq!(picker.selected(), "default");
        picker.select("Personal[Cat]".to_owned());
        assert_eq!(picker.selected(), "Personal[Cat]");
    }

    #[test]
    fn removing_filtered_icon_keeps_button_active_without_a_second_deletion() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut picker = IconPicker::new("Parity Image".into());
        picker.search = "Parity".into();
        let render = |picker: &mut IconPicker, entries: &[IconEntry], events| {
            let mut action = None;
            let out = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(540.0, 460.0))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = picker.show(ui, entries, 420.0, |_, _, _| {});
                });
            });
            let enabled = out.platform_output.accesskit_update.as_ref().unwrap().nodes.iter()
                .any(|(_, node)| node.label() == Some("Remove Icon") && !node.is_disabled());
            (out, action, enabled)
        };
        let entries = [entry("grass", true), entry("Parity Image", false)];
        assert!(render(&mut picker, &entries, vec![]).2);
        picker.selection_removed();
        let (out, _, enabled) = render(&mut picker, &entries[..1], vec![]);
        assert!(enabled && picker.selected().is_empty());
        let pos = crate::ui::shell_tests::find_label_recursive(&out, "Remove Icon").unwrap();
        for pressed in [true, false] {
            let (_, action, _) = render(&mut picker, &entries[..1], vec![
                egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                    pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
                },
            ]);
            assert!(action.is_none());
        }
        picker.select("grass".into());
        assert!(!render(&mut picker, &entries[..1], vec![]).2);
    }

    #[test]
    fn icon_picker_keyboard_actions_follow_the_focused_entry() {
        let context = egui::Context::default();
        let entries = [entry("grass", true), entry("lake", false)];
        let mut picker = IconPicker::new("grass".to_owned());
        let render = |picker: &mut IconPicker, focus: bool, key: Option<Key>| {
            let events = key
                .into_iter()
                .map(|key| egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                })
                .collect();
            let mut action = None;
            let _ = context.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if focus {
                            let id = ui
                                .make_persistent_id("icon-picker-grid")
                                .with(picker.selected());
                            ui.memory_mut(|memory| memory.request_focus(id));
                        }
                        action = picker.show(ui, &entries, 200.0, |_, _, _| {});
                    });
                },
            );
            action
        };
        assert_eq!(render(&mut picker, true, None), None);
        assert_eq!(render(&mut picker, false, Some(Key::Delete)), None);
        assert_eq!(render(&mut picker, false, Some(Key::ArrowRight)), None);
        assert_eq!(picker.selected(), "lake");
        assert_eq!(
            render(&mut picker, false, Some(Key::Delete)),
            Some(IconPickerAction::Remove)
        );
        assert_eq!(
            render(&mut picker, false, Some(Key::Plus)),
            Some(IconPickerAction::Add)
        );
        assert_eq!(
            render(&mut picker, false, Some(Key::Enter)),
            Some(IconPickerAction::Accept)
        );
    }

    #[test]
    fn icon_picker_accepts_only_local_files_dropped_on_the_grid() {
        let context = egui::Context::default();
        let mut picker = IconPicker::default();
        let path = PathBuf::from("custom.png");
        let render = |picker: &mut IconPicker, pos| {
            let mut action = None;
            let _ = context.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(640.0, 480.0))),
                    events: vec![egui::Event::PointerMoved(pos)],
                    dropped_files: vec![
                        egui::DroppedFile {
                            path: Some(path.clone()),
                            ..Default::default()
                        },
                        egui::DroppedFile {
                            name: "in-memory".to_owned(),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        action = picker.show(ui, &[], 200.0, |_, _, _| {});
                    });
                },
            );
            action
        };
        assert_eq!(
            render(&mut picker, egui::pos2(100.0, 120.0)),
            Some(IconPickerAction::Drop(vec![path.clone()]))
        );
        assert_eq!(render(&mut picker, egui::pos2(100.0, 450.0)), None);
    }
}
