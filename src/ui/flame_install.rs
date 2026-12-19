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
    pub enabled_optional: BTreeSet<u32>,
    pub untrusted: Vec<String>,
}

impl FlameReview {
    pub fn show(&mut self, ui: &mut Ui) -> (bool, bool) {
        if !self.untrusted.is_empty() {
            ui.label(tr("This pack contains files bundled in its overrides. Review these files before installing."));
        }
        egui::ScrollArea::vertical()
            .max_height(240.0)
            .show(ui, |ui| {
                for path in &self.untrusted {
                    ui.label(path);
                }
                let optional = self.files.iter().filter(|file| {
                    self.pack
                        .manifest
                        .files
                        .get(&file.file_id)
                        .is_some_and(|entry| !entry.required)
                });
                for file in optional {
                    let mut selected = self.enabled_optional.contains(&file.file_id);
                    let path = format!("{}/{}", file.target_folder, file.file_name);
                    if ui.checkbox(&mut selected, path).changed() {
                        if selected {
                            self.enabled_optional.insert(file.file_id);
                        } else {
                            self.enabled_optional.remove(&file.file_id);
                        }
                    }
                }
            });
        let label = if self.untrusted.is_empty() {
            "Continue"
        } else {
            "Trust and continue"
        };
        dialog_buttons(ui, |ui| {
            (ui.button(label).clicked(), ui.button(tr("Cancel")).clicked())
        })
    }

    pub fn has_blocked_files(&self) -> bool {
        self.files.iter().any(|file| file.download_url.is_none())
    }
}

const SCAN_INTERVAL: Duration = Duration::from_secs(2);

pub(super) struct FlameManual {
    files: Vec<FlameResolvedFile>,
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
            roots: BTreeMap::from([(downloads, false), (mods, true)]),
            supplied: BTreeSet::new(),
            found: BTreeMap::new(),
            scan: Request::Idle,
            next_scan: Instant::now(),
            show_folders: false,
        }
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
        ui.label(tr("The following files are not available for download in third-party launchers. Download them in your browser and add them here."));
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.show_folders, false, tr("Blocked Mods"));
            ui.selectable_value(&mut self.show_folders, true, tr("Watched Folders"));
        });
        egui::ScrollArea::vertical()
            .max_height(235.0)
            .show(ui, |ui| {
                if self.show_folders {
                    for path in self.roots.keys() {
                        ui.label(path.display().to_string());
                    }
                } else {
                    for file in &self.files {
                        ui.horizontal_wrapped(|ui| {
                            if let Some(link) = file
                                .browser_download_url
                                .as_ref()
                                .filter(|url| url.starts_with("https://"))
                            {
                                ui.hyperlink_to(&file.file_name, link);
                            } else {
                                ui.label(&file.file_name);
                            }
                            if self.found.contains_key(&file.file_id) {
                                ui.label(tr("Found"));
                            } else {
                                ui.label(tr("Not found"));
                            }
                        });
                    }
                }
            });
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr("Add Download Folder")).clicked()
                && let Some(path) = rfd::FileDialog::new().pick_folder()
            {
                self.roots.entry(path).or_insert(false);
                self.next_scan = Instant::now();
            }
            if ui.button(tr("Select Files…")).clicked()
                && let Some(paths) = rfd::FileDialog::new().pick_files()
            {
                self.supplied.extend(paths);
                self.next_scan = Instant::now();
            }
        });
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

        dialog_buttons(ui, |ui| {
            let skip = ui
                .add_enabled(
                    !matches!(self.scan, Request::Loading(_)),
                    egui::Button::new(tr("Skip missing files")),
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

fn normalized_name(name: &str) -> String {
    name.to_lowercase()
        .replace(['-', '+', '.', '_'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
