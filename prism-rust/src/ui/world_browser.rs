use std::{
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

use anyhow::Result;
use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Ui, pos2, vec2};

use crate::{
    instances::format_epoch_date,
    minecraft::LaunchTarget,
    worlds::{WorldInfo, list_worlds_in_saves},
};

pub(super) enum WorldAction {
    OpenFolder(PathBuf),
    Join(LaunchTarget),
}

#[derive(Default)]
pub(super) struct WorldBrowser {
    saves_dir: Option<PathBuf>,
    worlds: Vec<WorldInfo>,
    selected_world: Option<PathBuf>,
    scan: Option<Receiver<Result<Vec<WorldInfo>>>>,
    error: Option<String>,
}

impl WorldBrowser {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        game_dir: &Path,
        supports_join: bool,
    ) -> Option<WorldAction> {
        let saves_dir = game_dir.join("saves");
        if self.saves_dir.as_deref() != Some(&saves_dir) {
            self.worlds.clear();
            self.selected_world = None;
            self.saves_dir = Some(saves_dir.clone());
            self.refresh(ui.ctx(), saves_dir.clone());
        }
        self.poll_scan();

        let mut action = None;
        ui.horizontal_top(|ui| {
            let toolbar_width = 116.0;
            let table_width =
                (ui.available_width() - toolbar_width - ui.spacing().item_spacing.x).max(40.0);
            ui.vertical(|ui| {
                ui.set_width(table_width);
                ui.set_max_width(table_width);
                action = self.show_table(ui, supports_join);
            });
            ui.vertical(|ui| {
                ui.set_width(toolbar_width);
                ui.spacing_mut().item_spacing.y = 3.0;

                let add_btn = egui::Button::new("Add").min_size(vec2(toolbar_width, 24.0));
                if ui.add(add_btn).clicked()
                    && let Some(picked) = rfd::FileDialog::new()
                        .add_filter("World Zip (*.zip)", &["zip"])
                        .pick_file()
                    {
                        // Could import zip into saves_dir
                        let _ = picked;
                    }

                let target = self
                    .selected_world
                    .as_deref()
                    .and_then(|path| join_target(path, supports_join));
                let join = egui::Button::new("Join").min_size(vec2(toolbar_width, 24.0));
                if ui.add_enabled(target.is_some(), join).clicked() {
                    action = target.map(WorldAction::Join);
                }

                let has_sel = self.selected_world.is_some();
                let rename = egui::Button::new("Rename").min_size(vec2(toolbar_width, 24.0));
                ui.add_enabled(has_sel, rename).clicked();

                let copy = egui::Button::new("Copy").min_size(vec2(toolbar_width, 24.0));
                ui.add_enabled(has_sel, copy).clicked();

                let remove = egui::Button::new("Delete").min_size(vec2(toolbar_width, 24.0));
                if ui.add_enabled(has_sel, remove).clicked()
                    && let Some(path) = self.selected_world.take() {
                        let _ = std::fs::remove_dir_all(path);
                        self.refresh(ui.ctx(), saves_dir.clone());
                    }

                let seed = egui::Button::new("Copy Seed").min_size(vec2(toolbar_width, 24.0));
                if ui.add_enabled(has_sel, seed).clicked() {
                    self.copy_selected_seed(ui.ctx());
                }

                ui.separator();

                let refresh = egui::Button::new("Refresh").min_size(vec2(toolbar_width, 24.0));
                if ui.add_enabled(self.scan.is_none(), refresh).clicked() {
                    self.refresh(ui.ctx(), saves_dir.clone());
                }
                let folder = egui::Button::new("View Folder").min_size(vec2(toolbar_width, 24.0));
                if ui.add(folder).clicked() {
                    action = Some(WorldAction::OpenFolder(saves_dir));
                }
            });
        });
        action
    }

    fn copy_selected_seed(&self, ctx: &egui::Context) {
        if let Some(selected) = self.selected_world.as_ref()
            && let Some(world) = self.worlds.iter().find(|world| &world.path == selected)
        {
            ctx.copy_text(world.seed.to_string());
        }
    }

    fn refresh(&mut self, ctx: &egui::Context, saves_dir: PathBuf) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.scan = None;
        self.error = None;
        match thread::Builder::new()
            .name("world-scan".into())
            .spawn(move || {
                let result = list_worlds_in_saves(&saves_dir);
                let _ = tx.send(result);
                ctx.request_repaint();
            }) {
            Ok(_) => self.scan = Some(rx),
            Err(error) => self.error = Some(format!("Could not load worlds. {error}")),
        }
    }

    fn poll_scan(&mut self) {
        let Some(scan) = &self.scan else {
            return;
        };
        match scan.try_recv() {
            Ok(Ok(worlds)) => {
                self.worlds = worlds;
                if let Some(path) = &self.selected_world
                    && !self.worlds.iter().any(|world| &world.path == path)
                {
                    self.selected_world = None;
                }
            }
            Ok(Err(error)) => self.error = Some(format!("{error:#}")),
            Err(TryRecvError::Disconnected) => self.error = Some("Could not load worlds.".into()),
            Err(TryRecvError::Empty) => return,
        }
        self.scan = None;
    }

    fn show_table(&mut self, ui: &mut Ui, supports_join: bool) -> Option<WorldAction> {
        let width = ui.available_width();
        let (header, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
        for (cell, title) in
            cells(header)
                .into_iter()
                .zip(["Name", "Game Mode", "Last Played", "Size"])
        {
            cell_text(ui, cell, title, 13.0, ui.visuals().strong_text_color());
        }
        ui.separator();
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if self.worlds.is_empty() {
            if self.scan.is_some() {
                ui.spinner();
            } else if self.error.is_none() {
                ui.weak("No worlds found.");
            }
            return None;
        }

        let mut action = None;
        egui::ScrollArea::vertical()
            .id_salt("world_browser_table")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (index, world) in self.worlds.iter().enumerate() {
                    let row = ui.push_id(&world.path, |ui| {
                        ui.allocate_exact_size(vec2(width, 40.0), Sense::click())
                    });
                    let (rect, response) = row.inner;
                    let enter_pressed =
                        response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if response.clicked() || response.secondary_clicked() || enter_pressed {
                        self.selected_world = Some(world.path.clone());
                    }

                    let selected = self.selected_world.as_ref() == Some(&world.path);
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            true,
                            selected,
                            &world.level_name,
                        )
                    });
                    paint_world(
                        ui,
                        rect,
                        world,
                        selected,
                        response.hovered(),
                        index % 2 == 1,
                    );

                    if (response.double_clicked() || enter_pressed)
                        && let Some(target) = join_target(&world.path, supports_join)
                    {
                        action = Some(WorldAction::Join(target));
                    }
                    response
                        .on_hover_text(world.path.display().to_string())
                        .context_menu(|ui| {
                            let target = join_target(&world.path, supports_join);
                            if supports_join
                                && ui
                                    .add_enabled(target.is_some(), egui::Button::new("Join"))
                                    .clicked()
                            {
                                action = target.map(WorldAction::Join);
                                ui.close_menu();
                            }
                            if ui.button("Open World Folder").clicked() {
                                action = Some(WorldAction::OpenFolder(world.path.clone()));
                                ui.close_menu();
                            }
                        });
                }
            });
        action
    }
}

fn join_target(path: &Path, supports_join: bool) -> Option<LaunchTarget> {
    if !supports_join {
        return None;
    }
    Some(LaunchTarget::World(path.file_name()?.to_str()?.to_owned()))
}

fn cells(row: Rect) -> [Rect; 4] {
    let boundaries =
        [0.0, 0.40, 0.61, 0.86, 1.0].map(|fraction| row.left() + row.width() * fraction);
    std::array::from_fn(|index| {
        Rect::from_min_max(
            pos2(boundaries[index], row.top()),
            pos2(boundaries[index + 1], row.bottom()),
        )
    })
}

fn cell_text(ui: &Ui, rect: Rect, value: &str, font_size: f32, color: Color32) {
    let left = (rect.left() + 5.0).min(rect.right());
    let clip = Rect::from_min_max(pos2(left, rect.top()), rect.right_bottom());
    ui.painter().with_clip_rect(clip).text(
        pos2(left, rect.center().y),
        Align2::LEFT_CENTER,
        value,
        FontId::proportional(font_size),
        color,
    );
}

fn paint_world(
    ui: &Ui,
    row: Rect,
    world: &WorldInfo,
    selected: bool,
    hovered: bool,
    alternate: bool,
) {
    let visuals = ui.visuals();
    if selected {
        ui.painter()
            .rect_filled(row, 0.0, visuals.selection.bg_fill);
    } else if hovered {
        ui.painter()
            .rect_filled(row, 0.0, visuals.widgets.hovered.weak_bg_fill);
    } else if alternate {
        ui.painter().rect_filled(row, 0.0, visuals.faint_bg_color);
    }
    let (text, secondary_text) = if selected {
        let foreground = visuals.selection.stroke.color;
        (foreground, foreground)
    } else {
        (visuals.text_color(), visuals.weak_text_color())
    };
    let [name, mode, played, size] = cells(row);
    if world.folder_name == world.level_name {
        cell_text(ui, name, &world.level_name, 13.0, text);
    } else {
        let mut folder = name;
        folder.min.y = name.center().y;
        let mut level_name = name;
        level_name.max.y = name.center().y;
        cell_text(ui, level_name, &world.level_name, 13.0, text);
        cell_text(ui, folder, &world.folder_name, 11.0, secondary_text);
    }
    let game_mode = if world.cheats {
        format!("{} (Cheats)", world.game_mode)
    } else {
        world.game_mode.clone()
    };
    cell_text(ui, mode, &game_mode, 12.0, text);
    let last_played = world
        .last_played
        .and_then(|millis| i64::try_from(millis).ok())
        .map(format_epoch_date);
    if let Some((date, time)) = last_played
        .as_deref()
        .and_then(|value| value.split_once(' '))
    {
        let mut played_time = played;
        played_time.min.y = played.center().y;
        let mut played_date = played;
        played_date.max.y = played.center().y;
        cell_text(ui, played_date, date, 12.0, text);
        cell_text(ui, played_time, time, 11.0, text);
    } else {
        cell_text(ui, played, "Unknown", 12.0, text);
    }
    cell_text(ui, size, &world.formatted_size(), 12.0, text);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_uses_the_exact_folder_basename_and_requires_support() {
        let path = Path::new("saves").join("World copy [2]");
        assert_eq!(join_target(&path, false), None);
        assert_eq!(
            join_target(&path, true),
            Some(LaunchTarget::World("World copy [2]".into())),
        );
        assert_eq!(join_target(Path::new(""), true), None);
    }

    #[test]
    fn copies_the_selected_worlds_signed_seed_to_the_clipboard_output() {
        let world = |name: &str, seed| WorldInfo {
            folder_name: name.into(),
            path: Path::new("saves").join(name),
            level_name: name.into(),
            game_mode: "Survival".into(),
            last_played: None,
            seed,
            hardcore: false,
            cheats: false,
            size_bytes: 0,
        };
        let mut browser = WorldBrowser {
            worlds: vec![world("first", 42), world("selected", i64::MIN)],
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let empty = ctx.run(Default::default(), |ctx| browser.copy_selected_seed(ctx));
        assert!(empty.platform_output.commands.is_empty());

        browser.selected_world = Some(Path::new("saves").join("selected"));
        let output = ctx.run(Default::default(), |ctx| browser.copy_selected_seed(ctx));
        assert!(matches!(output.platform_output.commands.as_slice(),
            [egui::OutputCommand::CopyText(seed)] if seed == &i64::MIN.to_string()));
    }
}
