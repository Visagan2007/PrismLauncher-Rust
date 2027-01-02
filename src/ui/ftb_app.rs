use crate::ui::localization::{number, tr, tr_args};
use super::browser_ui::{IconCache, insert_icon_request};
use super::modpack_browser::{Request, spawn_request};
use super::{Context, Event, PathBuf, Result, Ui, egui, mpsc};
use crate::instances::{FtbAppPack, FtbAppScan, scan_ftb_app};

pub(super) enum FtbAppEvent {
    Scanned(u64, Result<FtbAppScan>),
    Artwork(PathBuf, u64, Result<Option<image::RgbaImage>>),
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Sort {
    #[default]
    GameVersion,
    Name,
}

impl Sort {
    fn label(self) -> &'static str {
        match self {
            Self::GameVersion => "Sort by Game Version",
            Self::Name => "Sort by Name",
        }
    }
}

#[derive(Default)]
pub(super) struct FtbAppBrowser {
    packs: Request<FtbAppScan>,
    sort: Sort,
    selected: Option<PathBuf>,
    icons: IconCache<PathBuf, Request<Option<egui::TextureHandle>>>,
}

impl FtbAppBrowser {
    pub(super) fn selection(&self) -> Option<&FtbAppPack> {
        self.packs
            .ready()?
            .packs
            .iter()
            .find(|pack| Some(&pack.path) == self.selected.as_ref())
    }

    pub(super) fn loading_status(&self) -> Option<&'static str> {
        matches!(self.packs, Request::Idle | Request::Loading(_))
            .then_some("Finding FTB App instances…")
    }

    #[cfg(test)]
    pub(super) fn seed_loading_for_test(&mut self) {
        self.packs = Request::Loading(999);
    }

    pub(super) fn receive(&mut self, event: FtbAppEvent, ctx: &Context) {
        match event {
            FtbAppEvent::Scanned(id, result) => self.packs.receive(id, result),
            FtbAppEvent::Artwork(path, id, result) => {
                let matches_pending = matches!(
                    self.icons.peek(&path),
                    Some(Request::Loading(expected)) if *expected == id
                );
                if matches_pending && let Some(request) = self.icons.get_mut(&path) {
                    request.receive(
                        id,
                        result.map(|image| {
                            image.map(|rgba| {
                                let size = [rgba.width() as usize, rgba.height() as usize];
                                let pixels =
                                    egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                                ctx.load_texture(
                                    path.to_string_lossy(),
                                    pixels,
                                    egui::TextureOptions::LINEAR,
                                )
                            })
                        }),
                    );
                }
            }
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        tx: &mpsc::Sender<Event>,
        query: &mut String,
        configured: &mut Option<PathBuf>,
        folder_icon: Option<&egui::TextureHandle>,
        _height: f32,
    ) -> bool {
        let mut rescan = matches!(self.packs, Request::Idle);
        let mut changed = false;
        super::browser_ui::centered_italic_note(
            ui,
            "Note: Many recent FTB modpacks are also available from CurseForge! Also, if your FTB instances are not in the default location, select it using the button next to search.",
        );
        ui.add_space(4.0);

        let btn_w = 28.0_f32;
        let row_w = ui.available_width();
        ui.allocate_ui_with_layout(
            egui::vec2(row_w, 24.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_height(24.0);
                ui.spacing_mut().item_spacing.x = 6.0;
                let search_w = (row_w - btn_w - 6.0).max(80.0);
                super::browser_ui::search_input(ui, query, search_w, "Search and filter...");
                let btn = match folder_icon {
                    Some(tex) => ui.add_sized(
                        [btn_w, 22.0],
                        egui::Button::image(egui::Image::new((tex.id(), egui::vec2(16.0, 16.0)))),
                    ),
                    None => ui.add_sized([btn_w, 22.0], egui::Button::new("📁")),
                };
                let tooltip = match configured.as_deref().or_else(|| {
                    self.packs
                        .ready()
                        .and_then(|scan| scan.default_root.as_deref())
                }) {
                    Some(folder) => {
                        format!("{}\n{}", tr("Select FTBApp instances directory"), folder.display())
                    }
                    None => tr("Select FTBApp instances directory").into_owned(),
                };
                if btn.on_hover_text(tooltip).clicked() {
                    let folder = configured.as_deref().or_else(|| {
                        self.packs
                            .ready()
                            .and_then(|scan| scan.default_root.as_deref())
                    });
                    let dialog =
                        rfd::FileDialog::new().set_title(tr("Select FTB App instances directory"));
                    let dialog = match folder {
                        Some(folder) => dialog.set_directory(folder),
                        None => dialog,
                    };
                    if let Some(path) = dialog.pick_folder() {
                        *configured = Some(path);
                        changed = true;
                        rescan = true;
                    }
                }
            },
        );
        ui.add_space(4.0);

        let pattern = query.trim().to_lowercase();
        let mut visible = Vec::new();
        let pane_height = (ui.available_height() - super::browser_ui::BOTTOM_BAR_TOTAL).max(80.0);
        let pane_w = ui.available_width();
        super::browser_ui::single_pane_frame(
            ui,
            "ftb_app_list",
            pane_w,
            pane_height,
            egui::Margin::same(2),
            |ui| match &self.packs {
                Request::Idle | Request::Loading(_) => {}
                Request::Failed(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                Request::Ready(scan) => {
                    if scan.unreadable > 0 {
                        let count = number(&scan.unreadable.to_string());
                        ui.label(tr_args(if scan.unreadable == 1 {
                            "%1 folder could not be read as an FTB App instance."
                        } else {
                            "%1 folders could not be read as FTB App instances."
                        }, &[&count]));
                    }
                    let mut packs = scan
                        .packs
                        .iter()
                        .filter(|pack| pack.name.to_lowercase().contains(&pattern))
                        .collect::<Vec<_>>();
                    packs.sort_by(|left, right| {
                        match self.sort {
                            Sort::GameVersion => {
                                natural_compare(&right.minecraft, &left.minecraft)
                            }
                            Sort::Name => natural_compare(&left.name, &right.name),
                        }
                        .then_with(|| left.path.cmp(&right.path))
                    });
                    if self
                        .selected
                        .as_ref()
                        .is_some_and(|path| !packs.iter().any(|pack| &pack.path == path))
                    {
                        self.selected = None;
                    }
                    super::browser_ui::show_project_rows(ui, packs.len(), |ui, rows| {
                        for row_idx in rows {
                            let pack = packs[row_idx];
                            let icon = self
                                .icons
                                .get(&pack.path)
                                .and_then(Request::ready)
                                .and_then(Option::as_ref);
                            let subtitle = tr_args("Minecraft %1", &[&pack.minecraft]);
                            let row = ui.push_id(&pack.path, |ui| {
                                super::ProjectItem::new(
                                    &pack.name, &subtitle, icon, egui::vec2(48.0, 48.0),
                                    self.selected.as_deref() == Some(&pack.path),
                                )
                                .with_alternate_row(row_idx % 2 == 1)
                                .with_sharp_selection(true)
                                .show(ui)
                            }).inner;
                            super::accessibility::selectable(
                                &row,
                                egui::accesskit::Role::ListBoxOption,
                                &pack.name,
                                self.selected.as_deref() == Some(&pack.path),
                            );
                            row.ctx.accesskit_node_builder(row.id, |node| {
                                node.set_description(format!(
                                    "{} · {}",
                                    tr_args("Minecraft %1", &[&pack.minecraft]),
                                    pack.version,
                                ));
                            });
                            if row.clicked() {
                                row.request_focus();
                                self.selected = Some(pack.path.clone());
                            }
                            if ui.is_rect_visible(row.rect) && !self.icons.contains_key(&pack.path) {
                                visible.push(pack.clone());
                            }
                        }
                    });
                }
            },
        );
        ui.add_space(4.0);
        egui::ComboBox::from_id_salt("ftb_app_sort")
            .selected_text(tr(self.sort.label()))
            .width(265.0)
            .truncate()
            .icon(super::browser_ui::combo_chevron_icon)
            .show_ui(ui, |ui| {
                for sort in [Sort::GameVersion, Sort::Name] {
                    ui.selectable_value(&mut self.sort, sort, tr(sort.label()));
                }
            });

        if !ui.is_sizing_pass() {
            if rescan {
                self.selected = None;
                self.icons.clear();
                let preferred = configured.clone();
                self.packs = spawn_request(ui.ctx(), tx, move |id| {
                    Event::FtbApp(FtbAppEvent::Scanned(id, scan_ftb_app(preferred)))
                });
            } else {
                self.load_visible_artwork(ui.ctx(), tx, visible);
            }
        }
        changed
    }

    fn load_visible_artwork(
        &mut self,
        ctx: &Context,
        tx: &mpsc::Sender<Event>,
        visible: Vec<FtbAppPack>,
    ) {
        let in_flight = self
            .icons
            .values()
            .filter(|request| matches!(request, Request::Loading(_)))
            .count();
        for pack in visible.into_iter().take(3_usize.saturating_sub(in_flight)) {
            let key = pack.path.clone();
            insert_icon_request(&mut self.icons, key, || {
                spawn_request(ctx, tx, move |id| {
                    let artwork = pack
                        .artwork()
                        .map(|image| image.map(|rgba| image::imageops::thumbnail(&rgba, 84, 84)));
                    Event::FtbApp(FtbAppEvent::Artwork(pack.path, id, artwork))
                })
            });
        }
    }
}

fn natural_compare(left: &str, right: &str) -> std::cmp::Ordering {
    let mut left = left
        .as_bytes()
        .chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit());
    let mut right = right
        .as_bytes()
        .chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit());
    loop {
        match (left.next(), right.next()) {
            (Some(a), Some(b)) => {
                let order = if a[0].is_ascii_digit() && b[0].is_ascii_digit() {
                    let a = normalized_number(a);
                    let b = normalized_number(b);
                    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
                } else {
                    a.cmp(b)
                };
                if !order.is_eq() {
                    return order;
                }
            }
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (None, None) => return std::cmp::Ordering::Equal,
        }
    }
}

fn normalized_number(input: &[u8]) -> &[u8] {
    let first_nonzero = input
        .iter()
        .position(|digit| *digit != b'0')
        .unwrap_or(input.len());
    &input[first_nonzero..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::shell_tests::find_label_recursive;

    #[test]
    fn ftb_app_search_clear_and_version_subtitle() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut packs = Vec::new();
        for name in ["Alpha", "Bravo Audit", "Charlie"] {
            let path = root.path().join(name);
            std::fs::create_dir_all(&path)?;
            std::fs::write(path.join("instance.json"), serde_json::to_vec(&serde_json::json!({
                "name": name, "uuid": name, "id": 1, "versionId": 2, "version": "1.0",
                "mcVersion": "1.12.2", "totalPlayTime": 0, "modLoader": "forge-14.23"
            }))?)?;
            packs.push(FtbAppPack::fixture(path)?);
        }
        let ctx = Context::default();
        let (tx, _rx) = mpsc::channel();
        let mut configured = Some(root.path().to_owned());
        let mut query = "bravo".to_owned();
        let mut browser = FtbAppBrowser {
            packs: Request::Ready(FtbAppScan { default_root: configured.clone(), packs, unreadable: 0 }),
            ..Default::default()
        };
        let mut frame = |query: &mut String, events| ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(760.0, 540.0))),
            events, ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                browser.show(ui, &tx, query, &mut configured, None, 500.0);
            });
        });
        let _ = frame(&mut query, vec![]);
        let out = frame(&mut query, vec![]);
        let name = find_label_recursive(&out, "Bravo Audit")?;
        assert!(find_label_recursive(&out, "Minecraft 1.12.2")?.y > name.y);
        assert!(find_label_recursive(&out, "Alpha").is_err());
        let clear = find_label_recursive(&out, "×")?;
        let click = |pressed| egui::Event::PointerButton {
            pos: clear, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
        };
        let _ = frame(&mut query, vec![egui::Event::PointerMoved(clear), click(true)]);
        let _ = frame(&mut query, vec![click(false)]);
        assert!(query.is_empty());
        find_label_recursive(&frame(&mut query, vec![]), "Charlie")?;
        let out = frame(&mut "unmatched".to_string(), vec![]);
        assert!(find_label_recursive(&out, "No FTB App instances found.").is_err());
        assert!(find_label_recursive(&out, "Bravo Audit").is_err());
        Ok(())
    }
}
