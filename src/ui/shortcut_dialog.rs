use crate::ui::localization::{tr, tr_args};
use std::{
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver},
    thread,
};

use anyhow::{Context as _, Result, ensure};
use eframe::egui::{self, Layout, Sense, Ui, WidgetInfo, WidgetType, vec2};
use sha2::{Digest, Sha256};

use crate::{
    auth::Account,
    minecraft::LaunchTarget,
    shortcut,
    worlds::{WorldInfo, list_worlds_in_saves},
};

use super::{
    Artwork, IconLibrary, IconPickerDraft, custom_icons, dialog_buttons, instance_icons,
    pressed_enter,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ShortcutDestination {
    Desktop,
    Applications,
    Other,
}

impl ShortcutDestination {
    fn label(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Applications => "Applications",
            Self::Other => "Other...",
        }
    }

    pub(super) fn folder(self) -> Option<PathBuf> {
        match self {
            Self::Desktop => shortcut::destination_folder(shortcut::Destination::Desktop),
            Self::Applications => shortcut::destination_folder(shortcut::Destination::Applications),
            Self::Other => None,
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct ShortcutRequest {
    pub(super) name: String,
    pub(super) icon: String,
    pub(super) destination: ShortcutDestination,
    pub(super) target: Option<LaunchTarget>,
    pub(super) profile: Option<String>,
}

impl ShortcutRequest {
    pub(super) fn success_message(&self) -> String {
        let kind = match &self.target {
            Some(LaunchTarget::World(_)) => tr("world"),
            Some(LaunchTarget::Server(_)) => tr("server"),
            None => tr("instance"),
        };
        let message = match self.destination {
            ShortcutDestination::Desktop => "Created a shortcut to this %1 on your desktop!",
            ShortcutDestination::Applications => "Created a shortcut to this %1 in your applications folder!",
            ShortcutDestination::Other => "Created a shortcut to this %1!",
        };
        tr_args(message, &[&kind]).to_string()
    }

    pub(super) fn output_path(&self) -> Result<Option<PathBuf>> {
        let name = shortcut::file_name(&self.name);
        if self.destination == ShortcutDestination::Other {
            let mut picker = rfd::FileDialog::new()
                .set_title("Create Shortcut")
                .add_filter("Desktop Entries", &[shortcut::extension()])
                .set_file_name(&name);
            if let Some(desktop) = ShortcutDestination::Desktop.folder() {
                picker = picker.set_directory(desktop);
            }
            return Ok(picker.save_file().map(with_shortcut_extension));
        }

        let folder = self
            .destination
            .folder()
            .context("Shortcut folder is no longer available")?;
        fs::create_dir_all(&folder)
            .with_context(|| format!("Create shortcut folder {}", folder.display()))?;
        Ok(Some(folder.join(name)))
    }
}

fn with_shortcut_extension(path: PathBuf) -> PathBuf {
    let extension = shortcut::extension();
    if path
        .extension()
        .is_some_and(|value| value.eq_ignore_ascii_case(extension))
    {
        return path;
    }
    let mut path = path.into_os_string();
    path.push(".");
    path.push(extension);
    PathBuf::from(path)
}

pub(super) fn save_icon(root: &Path, icons_folder: &Path, key: &str) -> Result<Option<PathBuf>> {
    let (extension, format) = if cfg!(windows) {
        ("ico", image::ImageFormat::Ico)
    } else if cfg!(unix) {
        ("png", image::ImageFormat::Png)
    } else {
        return Ok(None);
    };

    let key = if key.is_empty() || key == "default" {
        "grass"
    } else {
        key
    };
    let imported = IconLibrary::read(icons_folder.to_owned())
        .ok()
        .and_then(|library| library.path(key).map(Path::to_owned))
        .or_else(|| {
            let legacy = root.join("icons");
            if legacy == icons_folder {
                None
            } else {
                custom_icons::find_icon(&legacy, key)
            }
        });
    let side = if cfg!(target_os = "macos") { 256 } else { 64 };
    let raster = if let Some(image) = imported
        .as_deref()
        .and_then(|path| custom_icons::load_image(path).ok())
    {
        image::DynamicImage::ImageRgba8(image)
            .thumbnail(side, side)
            .into_rgba8()
    } else if let Some((_, file_size, bytes)) = instance_icons::bitmap(key, side) {
        let icon = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)?;
        if file_size == side {
            icon.to_rgba8()
        } else {
            icon.thumbnail(side, side).into_rgba8()
        }
    } else {
        let builtin = Artwork::glyphs()
            .iter()
            .find(|(name, _)| *name == key)
            .or_else(|| Artwork::glyphs().iter().find(|(name, _)| *name == "grass"))
            .map(|(_, bytes)| *bytes)
            .context("Bundled shortcut icon is missing")?;
        let pixmap = Artwork::rasterize_svg(builtin, side).context("Render shortcut icon")?;
        let rgba = pixmap
            .pixels()
            .iter()
            .flat_map(|pixel| {
                let color = pixel.demultiply();
                [color.red(), color.green(), color.blue(), color.alpha()]
            })
            .collect();
        image::RgbaImage::from_raw(side, side, rgba).context("Invalid shortcut icon dimensions")?
    };

    let mut canvas = image::RgbaImage::new(side, side);
    let x = i64::from(side.saturating_sub(raster.width()) / 2);
    let y = i64::from(side.saturating_sub(raster.height()) / 2);
    image::imageops::replace(&mut canvas, &raster, x, y);
    let mut encoded = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(canvas).write_to(&mut encoded, format)?;
    let bytes = encoded.into_inner();

    // Each shortcut retains its chosen icon even when another shortcut is made for the same instance.
    let folder = root.join("shortcut-icons");
    fs::create_dir_all(&folder)?;
    let path = folder.join(format!("{:x}.{extension}", Sha256::digest(&bytes)));
    let mut file = tempfile::NamedTempFile::new_in(&folder)?;
    file.write_all(&bytes)?;
    match file.persist_noclobber(&path) {
        Ok(_) => {}
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(&path)?;
            ensure!(
                metadata.is_file()
                    && metadata.len() == bytes.len() as u64
                    && fs::read(&path)? == bytes,
                "Shortcut icon cache file is invalid"
            );
        }
        Err(error) => return Err(error.into()),
    }
    Ok(Some(path))
}

pub(super) enum ShortcutDialogAction {
    KeepOpen,
    PickIcon,
    Create(ShortcutRequest),
    Cancel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum JoinKind {
    World,
    Server,
}

pub(super) struct ShortcutDraft {
    pub(super) icon: String,
    pub(super) icon_picker: Option<IconPickerDraft>,
    name: String,
    destinations: Vec<ShortcutDestination>,
    destination: ShortcutDestination,
    override_account: bool,
    account_index: usize,
    join_target: bool,
    join_kind: Option<JoinKind>,
    world_index: usize,
    worlds: Vec<WorldInfo>,
    world_scan: Option<Receiver<anyhow::Result<Vec<WorldInfo>>>>,
    server: String,
    focus: bool,
}

impl ShortcutDraft {
    pub(super) fn new(
        icon: String,
        destinations: Vec<ShortcutDestination>,
        default_account: Option<usize>,
    ) -> Self {
        Self {
            icon,
            icon_picker: None,
            name: String::new(),
            destination: destinations
                .first()
                .copied()
                .unwrap_or(ShortcutDestination::Other),
            destinations,
            override_account: false,
            account_index: default_account.unwrap_or(0),
            join_target: false,
            join_kind: None,
            world_index: 0,
            worlds: Vec::new(),
            world_scan: None,
            server: String::new(),
            focus: true,
        }
    }

    pub(super) fn scan_worlds(&mut self, ctx: &egui::Context, game: PathBuf) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.world_scan = Some(rx);
        thread::spawn(move || {
            let worlds = list_worlds_in_saves(&game.join("saves")).map(|mut worlds| {
                for world in &mut worlds {
                    // Match World::lastPlayed without doing file I/O while painting the menu.
                    if world.last_played.is_none() {
                        world.last_played = level_dat_time(&world.path);
                    }
                }
                worlds
            });
            let _ = tx.send(worlds);
            ctx.request_repaint();
        });
    }

    fn refresh_worlds(&mut self) {
        let Some(scan) = &self.world_scan else { return };
        match scan.try_recv() {
            Ok(result) => {
                self.worlds = result.unwrap_or_default();
                self.world_scan = None;
            }
            Err(mpsc::TryRecvError::Disconnected) => self.world_scan = None,
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }

    pub(super) fn has_worlds(&mut self) -> bool {
        self.refresh_worlds();
        !self.worlds.is_empty()
    }

    fn world(&self, supported: bool) -> Option<&WorldInfo> {
        supported
            .then(|| self.worlds.get(self.world_index))
            .flatten()
    }

    fn target_kind(&self, supported: bool) -> Option<JoinKind> {
        if supported && !self.worlds.is_empty() {
            self.join_kind
        } else {
            Some(JoinKind::Server)
        }
    }

    fn placeholder(&self, instance_name: &str, supported: bool) -> String {
        match self.target_kind(supported).filter(|_| self.join_target) {
            Some(JoinKind::World) => {
                let world = self.world(supported).map_or("", WorldInfo::display_name);
                tr_args("%1 - %2", &[instance_name, world])
            }
            Some(JoinKind::Server) => tr_args("%1 - Server %2", &[instance_name, &self.server]),
            None => instance_name.to_owned(),
        }
    }

    fn target(&self, supported: bool) -> Option<LaunchTarget> {
        if !self.join_target {
            return None;
        }
        match self.target_kind(supported)? {
            JoinKind::World => self
                .world(supported)
                .map(|world| LaunchTarget::World(world.folder_name.clone())),
            JoinKind::Server => (!self.server.trim().is_empty())
                .then(|| LaunchTarget::Server(self.server.trim().to_owned())),
        }
    }

    fn request(
        &self,
        instance_name: &str,
        accounts: &[Account],
        supported: bool,
    ) -> Option<ShortcutRequest> {
        let target = self.target(supported);
        if self.join_target && target.is_none() {
            return None;
        }
        let profile = if self.override_account {
            let acct = accounts.get(self.account_index)?;
            Some(if acct.account_key().is_empty() {
                acct.username.clone()
            } else {
                acct.account_key().to_owned()
            })
        } else {
            None
        };
        let name = if self.name.trim().is_empty() {
            self.placeholder(instance_name, supported)
        } else {
            self.name.clone()
        };
        Some(ShortcutRequest {
            name,
            icon: self.icon.clone(),
            destination: self.destination,
            target,
            profile,
        })
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        instance_name: &str,
        accounts: &[Account],
        faces: &[Option<egui::TextureId>],
        supported: bool,
        checking_world_support: bool,
        mut icon: impl FnMut(&mut Ui, &str),
    ) -> ShortcutDialogAction {
        let mut pick_icon = false;
        let mut enter = false;
        let placeholder = self.placeholder(instance_name, supported);
        ui.horizontal(|ui| {
            let (rect, button) = ui.allocate_exact_size(vec2(86.0, 86.0), Sense::click());
            ui.painter().rect(
                rect,
                4.0,
                ui.style().interact(&button).bg_fill,
                ui.style().interact(&button).bg_stroke,
                egui::StrokeKind::Inside,
            );
            let mut preview = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
            );
            icon(&mut preview, &self.icon);
            button.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Choose icon"));
            if self.focus && !ui.is_sizing_pass() {
                button.request_focus();
                self.focus = false;
            }
            pick_icon = button.clicked();
            ui.vertical(|ui| {
                let width = (ui.available_width() - 68.0).max(110.0);
                egui::Grid::new("shortcut_details")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label(tr("Save To:"));
                        egui::ComboBox::from_id_salt("shortcut_destination")
                            .width(width)
                            .selected_text(tr(self.destination.label()))
                            .show_ui(ui, |ui| {
                                for &destination in &self.destinations {
                                    ui.selectable_value(
                                        &mut self.destination,
                                        destination,
                                        destination.label(),
                                    );
                                }
                            });
                        ui.end_row();
                        ui.label(tr("Name:"));
                        let name = ui.add(
                            egui::TextEdit::singleline(&mut self.name)
                                .desired_width(width)
                                .hint_text(egui::RichText::new(placeholder).color(ui.visuals().weak_text_color())),
                        );
                        enter = pressed_enter(ui, &name);
                        ui.end_row();
                    });
            });
        });

        ui.add_enabled(
            !accounts.is_empty(),
            egui::Checkbox::new(&mut self.override_account, "Override the default account"),
        )
        .on_hover_text(tr("Use a different account than the default specified."));
        ui.group(|ui| {
            ui.set_min_width(ui.available_width());
            ui.add_enabled_ui(self.override_account && !accounts.is_empty(), |ui| {
                let label = accounts.get(self.account_index).map_or("", |account| {
                    if account.username.trim().is_empty() {
                        "No Minecraft profile"
                    } else {
                        account.username.as_str()
                    }
                });
                egui::ComboBox::from_id_salt("shortcut_account")
                    .width(ui.available_width())
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        for (index, account) in accounts.iter().enumerate() {
                            let item_label = if account.username.trim().is_empty() {
                                "No Minecraft profile"
                            } else {
                                account.username.as_str()
                            };
                            ui.horizontal(|ui| {
                                if let Some(Some(id)) = faces.get(index) {
                                    ui.image((*id, vec2(16.0, 16.0)));
                                }
                                ui.selectable_value(&mut self.account_index, index, item_label);
                            });
                        }
                    });
            });
        });

        ui.checkbox(&mut self.join_target, tr("Select a target to join on launch"))
            .on_hover_text(tr("Specify a world or server to automatically join on launch."));
        ui.group(|ui| {
            ui.set_min_width(ui.available_width());
            ui.add_enabled_ui(self.join_target, |ui| {
                let width = (ui.available_width() - 132.0).max(110.0);
                egui::Grid::new("shortcut_target")
                    .num_columns(2)
                    .show(ui, |ui| {
                        let show_worlds = supported && !self.worlds.is_empty();
                        if show_worlds {
                            ui.radio_value(&mut self.join_kind, Some(JoinKind::World), tr("World:"));
                            ui.add_enabled_ui(self.join_kind == Some(JoinKind::World), |ui| {
                                let label =
                                    self.world(supported).map_or(String::new(), world_label);
                                egui::ComboBox::from_id_salt("shortcut_world")
                                    .width(width)
                                    .truncate()
                                    .selected_text(label)
                                    .show_ui(ui, |ui| {
                                        for (index, world) in self.worlds.iter().enumerate() {
                                            ui.selectable_value(
                                                &mut self.world_index,
                                                index,
                                                world_label(world),
                                            );
                                        }
                                    });
                            });
                            ui.end_row();
                            ui.radio_value(
                                &mut self.join_kind,
                                Some(JoinKind::Server),
                                "Server Address:",
                            );
                        } else {
                            ui.label(tr("Server Address:"));
                        }
                        let server = ui.add_enabled(
                            self.target_kind(supported) == Some(JoinKind::Server),
                            egui::TextEdit::singleline(&mut self.server)
                                .desired_width(width)
                                .hint_text(tr("Server Address")),
                        );
                        if server.changed() {
                            self.join_kind = Some(JoinKind::Server);
                        }
                        enter |= pressed_enter(ui, &server);
                        ui.end_row();
                    });
            });
            if checking_world_support {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr("Checking Quick Play support…"));
                });
            }
        });

        ui.label(tr("Shortcuts must be removed manually after deleting the instance."));
        let request = self.request(instance_name, accounts, supported);
        let (ok, cancel) = dialog_buttons(ui, |ui| {
            let add_ok = |ui: &mut Ui| {
                ui.add_enabled(request.is_some(), egui::Button::new(tr("OK")))
                    .clicked()
            };
            if cfg!(target_os = "macos") {
                (add_ok(ui), ui.button(tr("Cancel")).clicked())
            } else {
                let cancel = ui.button(tr("Cancel")).clicked();
                (add_ok(ui), cancel)
            }
        });
        if cancel {
            ShortcutDialogAction::Cancel
        } else if pick_icon {
            ShortcutDialogAction::PickIcon
        } else if (ok || enter)
            && let Some(request) = request
        {
            ShortcutDialogAction::Create(request)
        } else {
            ShortcutDialogAction::KeepOpen
        }
    }
}

fn level_dat_time(path: &Path) -> Option<u64> {
    let modified = fs::metadata(path.join("level.dat")).ok()?.modified().ok()?;
    modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis().try_into().ok()
}

fn world_label(world: &WorldInfo) -> String {
    let last_played = world.last_played
        .and_then(|millis| i64::try_from(millis).ok())
        .and_then(|millis| jiff::Timestamp::from_millisecond(millis).ok())
        .map(|time| time.to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%Y-%m-%dT%H:%M:%S").to_string())
        .unwrap_or_default();
    tr_args(
        "%1 [%2] - Last Played: %3",
        &[world.display_name(), &tr(&world.game_mode), &last_played],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn shortcut_icon_files_are_stable_across_multiple_link_creations() -> Result<()> {
        let root = tempfile::tempdir()?;
        let icons = root.path().join("icons");
        let path = save_icon(root.path(), &icons, "grass")?.context("missing icon")?;
        let original = fs::read(&path)?;
        let other = save_icon(root.path(), &icons, "diamond")?.context("missing icon")?;
        assert_ne!(path, other);
        assert_eq!(original, fs::read(&path)?);
        assert_eq!(Some(path), save_icon(root.path(), &icons, "default")?);
        Ok(())
    }

    #[test]
    fn shortcut_defaults_to_the_first_location_and_uses_a_fresh_suggestion() {
        let mut draft = ShortcutDraft::new(
            "grass".into(),
            vec![ShortcutDestination::Desktop, ShortcutDestination::Other],
            None,
        );
        let ready = draft.request("Fixture", &[], false).unwrap();
        assert_eq!(ready.name, "Fixture");
        assert_eq!(ready.destination, ShortcutDestination::Desktop);
        assert!(ready.target.is_none());
        assert!(ready.profile.is_none());
        draft.join_target = true;
        assert!(draft.request("Fixture", &[], false).is_none());
        draft.server = "[::1]:20000".into();
        let ready = draft.request("Fixture", &[], false).unwrap();
        assert_eq!(ready.name, "Fixture - Server [::1]:20000");
        assert_eq!(
            ready.target,
            Some(LaunchTarget::Server("[::1]:20000".into()))
        );
        draft.name = "Play With Friends".into();
        assert_eq!(
            draft.request("Fixture", &[], false).unwrap().name,
            "Play With Friends"
        );
    }

    #[test]
    fn shortcut_world_rows_use_local_iso_dates_and_the_selected_save() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut draft = ShortcutDraft::new("grass".into(), vec![ShortcutDestination::Other], None);
        let level = fs::File::create(root.path().join("level.dat"))?;
        let time = 1_755_305_109_000;
        level.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(time))?;
        let fallback = level_dat_time(root.path());
        assert_eq!(fallback, Some(time));
        for name in ["Aurora", "Boreal"] {
            draft.worlds.push(WorldInfo {
                folder_name: name.into(),
                path: root.path().join(name),
                level_name: if name == "Aurora" { name.into() } else { String::new() },
                game_mode: "Survival".into(),
                last_played: fallback,
                seed: 0, hardcore: false, cheats: false, size_bytes: 0,
            });
        }
        let local = jiff::Timestamp::from_millisecond(time as i64)?
            .to_zoned_datetime(jiff::tz::TimeZone::system()).datetime();
        assert_eq!(world_label(&draft.worlds[0]), format!("Aurora [Survival] - Last Played: {local}"));
        assert_eq!(world_label(&draft.worlds[1]), format!("Boreal [Survival] - Last Played: {local}"));
        let ctx = egui::Context::default();
        let frame = |draft: &mut ShortcutDraft, events| {
            let mut action = ShortcutDialogAction::KeepOpen;
            let out = ctx.run(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(630.0, 490.0))),
                events, ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = draft.show(ui, "Audit Copy", &[], &[], true, false, |_, _| {});
                });
            });
            (out, action)
        };
        let click = |draft: &mut ShortcutDraft, label: &str| -> Result<ShortcutDialogAction> {
            let _ = frame(draft, vec![]);
            let (out, _) = frame(draft, vec![]);
            let pos = crate::ui::shell_tests::find_label_recursive(&out, label)?;
            let button = |pressed| egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
            };
            let _ = frame(draft, vec![egui::Event::PointerMoved(pos), button(true)]);
            Ok(frame(draft, vec![button(false)]).1)
        };
        click(&mut draft, "Select a target to join on launch")?;
        click(&mut draft, "World:")?;
        assert_eq!(draft.placeholder("Audit Copy", true), "Audit Copy - Aurora");
        let first = world_label(&draft.worlds[0]);
        let second = world_label(&draft.worlds[1]);
        click(&mut draft, &first)?;
        click(&mut draft, &second)?;
        let (out, _) = frame(&mut draft, vec![]);
        crate::ui::shell_tests::find_label_recursive(&out, "Audit Copy - Boreal")?;
        let ShortcutDialogAction::Create(request) = click(&mut draft, "OK")? else {
            anyhow::bail!("Missing world shortcut request");
        };
        assert_eq!(request.name, "Audit Copy - Boreal");
        assert_eq!(request.target, Some(LaunchTarget::World("Boreal".into())));
        Ok(())
    }

    #[test]
    fn shortcut_joins_the_selected_save_and_overrides_an_offline_profile() {
        let accounts = [
            Account {
                username: "SharedName".into(),
                uuid: "01".into(),
                ..Default::default()
            },
            Account {
                username: "SharedName".into(),
                uuid: "02".into(),
                ..Default::default()
            },
        ];
        let mut draft =
            ShortcutDraft::new("custom".into(), vec![ShortcutDestination::Other], Some(1));
        draft.worlds.push(WorldInfo {
            folder_name: "my-save".into(),
            path: PathBuf::new(),
            level_name: "My World".into(),
            game_mode: "Survival".into(),
            last_played: None,
            seed: 0,
            hardcore: false,
            cheats: false,
            size_bytes: 0,
        });
        draft.join_target = true;
        assert!(draft.request("Fixture", &accounts, true).is_none());
        draft.join_kind = Some(JoinKind::World);
        draft.override_account = true;
        let ready = draft.request("Fixture", &accounts, true).unwrap();
        assert_eq!(ready.name, "Fixture - My World");
        assert_eq!(ready.icon, "custom");
        assert_eq!(ready.target, Some(LaunchTarget::World("my-save".into())));
        assert_eq!(ready.profile.as_deref(), Some("02"));
        assert!(draft.request("Fixture", &accounts, false).is_none());
    }
}
