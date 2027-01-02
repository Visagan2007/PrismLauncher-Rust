use crate::ui::localization::tr;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use super::modpack_browser::{Request, spawn_request};
use super::{Arc, AtomicBool, Context, Event, Ordering, PathBuf, Ui, dialog_buttons, egui, mpsc};
use crate::curseforge::FlameResolvedFile;
use crate::instances::{PreparedFlamePack, validate_flame_file};

pub(super) struct FlameReview {
    pub pack: PreparedFlamePack,
    pub files: Vec<FlameResolvedFile>,
    pub choices: super::modpack_install::FileReview<u32>,
}

impl FlameReview {
    pub fn has_blocked_files(&self) -> bool {
        self.files.iter().any(|file| file.download_url.is_none())
    }
}

const SCAN_INTERVAL: Duration = Duration::from_secs(2);

pub(super) struct FlameManual {
    files: Vec<FlameResolvedFile>,
    downloads: PathBuf,
    roots: BTreeMap<PathBuf, bool>,
    supplied: BTreeSet<PathBuf>,
    pub found: BTreeMap<u32, PathBuf>,
    scan: Request<BTreeMap<u32, PathBuf>>,
    next_scan: Instant,
    show_folders: bool,
}

impl FlameManual {
    pub fn new(files: &[FlameResolvedFile], mods: PathBuf, downloads: PathBuf) -> Self {
        Self {
            files: files
                .iter()
                .filter(|file| file.download_url.is_none())
                .cloned()
                .collect(),
            downloads: downloads.clone(),
            roots: BTreeMap::from([(downloads, false), (mods, true)]),
            supplied: BTreeSet::new(),
            found: BTreeMap::new(),
            scan: Request::Idle,
            next_scan: Instant::now(),
            show_folders: false,
        }
    }

    pub(super) fn watch_downloads_recursively(&mut self) {
        self.roots.insert(self.downloads.clone(), true);
    }

    pub fn receive(&mut self, id: u64, found: BTreeMap<u32, PathBuf>) {
        if matches!(self.scan, Request::Loading(expected) if expected == id) {
            self.found = found;
            self.scan = Request::Idle;
        }
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        tx: &mpsc::Sender<Event>,
        cancelled: &Arc<AtomicBool>,
    ) -> (bool, bool) {
        ui.strong(tr("Blocked mods found"));
        ui.label(tr("The following files are not available for download in third-party launchers."));
        ui.label(tr("Your configured global mods folder and default downloads folder are automatically checked for the downloaded mods and they will be copied to the instance if found."));
        ui.label(tr("Optionally, you may drag and drop the downloaded mods onto this dialog or add a folder to watch if you did not download the mods to a default location."));
        ui.strong(tr("Click 'Open Missing' to open all the download links in the browser."));
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.show_folders, false, tr("Blocked Mods"));
            ui.selectable_value(&mut self.show_folders, true, tr("Watched Folders"));
        });
        let browser_link = |file: &FlameResolvedFile| {
            file.browser_download_url.clone().filter(|raw| raw.starts_with("https://"))
        };
        let list_height = (ui.available_height() - 114.0).clamp(54.0, 210.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical()
                .id_salt(("blocked_mods", self.show_folders))
                .max_height(list_height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if self.show_folders {
                        for path in self.roots.keys() {
                            let text = super::widgets::display_path(path);
                            if ui.link(text).clicked() && let Err(err) = super::open_path(path) {
                                log::warn!("Could not open watched folder: {err:#}");
                            }
                        }
                    } else {
                        for file in &self.files {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(&file.file_name);
                                if let Some(link) = browser_link(file) {
                                    ui.hyperlink_to(&link, &link);
                                }
                            });
                            ui.horizontal_wrapped(|ui| {
                                ui.label(tr("Hash:"));
                                ui.label(file.sha1.as_deref().or(file.md5.as_deref()).unwrap_or_default());
                                if let Some(path) = self.found.get(&file.file_id) {
                                    ui.colored_label(egui::Color32::from_rgb(36, 155, 65),
                                        format!("{} {}", tr("Found at"), path.display()));
                                } else {
                                    ui.colored_label(ui.visuals().error_fg_color, tr("Not Found"));
                                }
                            });
                            ui.add_space(6.0);
                        }
                    }
                });
        });
        if self.show_folders {
            if ui.button(tr("Add Download Folder")).clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .set_title(tr("Select directory where you downloaded the mods"))
                    .set_directory(&self.downloads).pick_folder()
            {
                self.roots.entry(path).or_insert(false);
                self.next_scan = Instant::now();
            }
        } else if ui.button(tr("Open Missing")).clicked() {
            for link in self.files.iter().filter(|file| !self.found.contains_key(&file.file_id)).filter_map(browser_link) {
                ui.ctx().open_url(egui::OpenUrl::new_tab(link));
            }
        }
        let dropped = if ui.is_enabled() {
            ui.input(|input| {
                input
                    .raw
                    .dropped_files
                    .iter()
                    .filter_map(|file| file.path.clone())
                    .collect::<Vec<_>>()
            })
        } else {
            Vec::new()
        };
        if !dropped.is_empty() && !ui.is_sizing_pass() {
            for path in dropped {
                if path.is_dir() {
                    self.roots.entry(path).or_insert(false);
                } else {
                    self.supplied.insert(path);
                }
            }
            self.next_scan = Instant::now();
        }
        let missing = self.files.len().saturating_sub(self.found.len());
        if missing == 0 {
            return (true, false);
        }

        let scanning = matches!(self.scan, Request::Loading(_));
        if scanning {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr("Checking downloaded files…"));
            });
        } else if Instant::now() >= self.next_scan && !ui.is_sizing_pass() {
            self.start_scan(ui.ctx(), tx, cancelled);
        } else {
            ui.ctx()
                .request_repaint_after(self.next_scan.saturating_duration_since(Instant::now()));
        }

        ui.label(tr("Please download the missing mods."));
        dialog_buttons(ui, |ui| {
            let skip = ui
                .add_enabled(
                    !matches!(self.scan, Request::Loading(_)),
                    egui::Button::new(tr("Skip")),
                )
                .clicked();
            (skip, ui.button(tr("Cancel")).clicked())
        })
    }

    fn start_scan(&mut self, ctx: &Context, tx: &mpsc::Sender<Event>, cancelled: &Arc<AtomicBool>) {
        let files = self.files.clone();
        let roots = self.roots.clone();
        let supplied = self.supplied.clone();
        let cancelled = cancelled.clone();
        self.next_scan = Instant::now() + SCAN_INTERVAL;
        self.scan = spawn_request(ctx, tx, move |id| {
            let mut found = BTreeMap::new();
            for path in supplied {
                match_candidate(&files, &mut found, &path, true, &cancelled);
            }
            for (path, recursive) in roots {
                scan_folder(&files, &mut found, path, recursive, &cancelled);
            }
            Event::FlameManualMatches(id, found)
        });
    }
}

fn scan_folder(
    files: &[FlameResolvedFile],
    found: &mut BTreeMap<u32, PathBuf>,
    root: PathBuf,
    recursive: bool,
    cancelled: &AtomicBool,
) {
    use crate::system::task_batch;
    let workers = task_batch::limit();
    let mut folders = vec![root];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = fs::read_dir(folder) else {
            continue;
        };
        let mut candidates = Vec::new();
        for entry in entries.flatten() {
            if cancelled.load(Ordering::Relaxed) || found.len() == files.len() {
                return;
            }
            if let Ok(kind) = entry.file_type() {
                if kind.is_file() {
                    candidates.push(entry.path());
                } else if recursive && kind.is_dir() {
                    folders.push(entry.path());
                }
            }
        }
        for batch in candidates.chunks(workers) {
            if cancelled.load(Ordering::Relaxed) || found.len() == files.len() {
                return;
            }
            let matches = task_batch::map(batch, workers, |path| {
                let mut matches = BTreeMap::new();
                match_candidate(files, &mut matches, path, false, cancelled);
                Ok(matches)
            }, |_| {});
            match matches {
                Ok(matches) => {
                    for (id, path) in matches.into_iter().flatten() {
                        found.entry(id).or_insert(path);
                    }
                }
                Err(error) => {
                    log::error!("Blocked mod file scan failed: {error:#}");
                    return;
                }
            }
        }
    }
}

fn match_candidate(
    files: &[FlameResolvedFile],
    found: &mut BTreeMap<u32, PathBuf>,
    path: &Path,
    explicit: bool,
    cancelled: &AtomicBool,
) {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    let Ok(metadata) = path.metadata() else {
        return;
    };
    if !metadata.is_file() {
        return;
    }
    for file in files {
        if found.contains_key(&file.file_id) || cancelled.load(Ordering::Relaxed) {
            continue;
        }
        let exact = name.eq_ignore_ascii_case(&file.file_name);
        let hashed = file.sha1.is_some() || file.md5.is_some();
        let similar = hashed && normalized_name(name) == normalized_name(&file.file_name);
        if (exact || similar || explicit && hashed)
            && validate_flame_file(file, path, Some(cancelled)).is_ok()
        {
            found.insert(file.file_id, path.to_owned());
        }
    }
}

#[test]
fn blocked_mod_tabs_show_hashes_and_open_only_missing_links() -> anyhow::Result<()> {
    use super::shell_tests::find_label_recursive;
    let root = tempfile::tempdir()?;
    let mods = root.path().join("mods");
    let downloads = root.path().join("downloads");
    let files = [1, 2].map(|id| FlameResolvedFile {
        project_id: id, project_class_id: None, file_id: id,
        file_name: format!("mod{id}.jar"), target_folder: "mods".into(), size: 5,
        sha1: Some(format!("{id:040}")), md5: None, download_url: None,
        browser_download_url: Some(format!("https://www.curseforge.com/fixture/{id}")),
    });
    let mut manual = FlameManual::new(&files, mods, downloads.clone());
    manual.found.insert(1, downloads.join("mod1.jar"));
    manual.next_scan = Instant::now() + Duration::from_secs(60);
    let ctx = Context::default();
    let (tx, _rx) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let frame = |manual: &mut FlameManual, events| ctx.run(egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0))),
        events, ..Default::default()
    }, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| { manual.show(ui, &tx, &cancelled); });
    });
    let click = |manual: &mut FlameManual, label| -> anyhow::Result<egui::FullOutput> {
        let out = frame(manual, vec![]);
        let pos = find_label_recursive(&out, label)?;
        let button = |pressed| egui::Event::PointerButton {
            pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE,
        };
        let _ = frame(manual, vec![egui::Event::PointerMoved(pos), button(true)]);
        Ok(frame(manual, vec![button(false)]))
    };
    let out = frame(&mut manual, vec![]);
    for label in ["Blocked Mods", "Watched Folders", "Open Missing", "Not Found", "Skip", "Cancel"] {
        find_label_recursive(&out, label)?;
    }
    find_label_recursive(&out, files[1].sha1.as_ref().unwrap())?;
    find_label_recursive(&out, files[0].browser_download_url.as_ref().unwrap())?;
    assert!(find_label_recursive(&out, "Add Download Folder").is_err());
    let out = click(&mut manual, "Open Missing")?;
    let urls = out.platform_output.commands.iter().filter_map(|cmd| match cmd {
        egui::OutputCommand::OpenUrl(url) => Some(url.url.as_str()),
        _ => None,
    }).collect::<Vec<_>>();
    assert_eq!(urls, vec!["https://www.curseforge.com/fixture/2"]);
    click(&mut manual, "Watched Folders")?;
    let out = frame(&mut manual, vec![]);
    find_label_recursive(&out, "Add Download Folder")?;
    find_label_recursive(&out, &super::widgets::display_path(&downloads))?;
    assert!(find_label_recursive(&out, "Open Missing").is_err());
    assert!(find_label_recursive(&out, "Select Files…").is_err());
    Ok(())
}

fn normalized_name(name: &str) -> String {
    name.to_lowercase()
        .replace(['-', '+', '.', '_'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
