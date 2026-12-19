use anyhow::{Context as _, Result, ensure};
use eframe::egui::{Context, ViewportCommand, ViewportId};
use muda::accelerator::{Accelerator, CMD_OR_CTRL, Code};
use muda::{CheckMenuItem, Menu, MenuEvent, MenuItem, MenuItemKind, PredefinedMenuItem, Submenu};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver};

pub struct NativeMenu {
    _menu: Menu,
    labels: Vec<(MenuItemKind, String)>,
    events: Receiver<String>,
    launch: Submenu,
    launch_demo: MenuItem,
    launch_as: NativeChoices,
    export: Submenu,
    instance_folders: Submenu,
    kill: MenuItem,
    delete: MenuItem,
    check_update: MenuItem,
    choose_version: MenuItem,
    support_links: [MenuItem; 4],
    templates: MenuItem,
    toolbar_items: [CheckMenuItem; 4],
    themes: NativeChoices,
    accounts: NativeChoices,
    instance_actions: [MenuItem; 5],
    enabled: Cell<(bool, bool, bool, bool)>,
}

struct NativeChoices {
    menu: Submenu,
    items: RefCell<Vec<(String, String, CheckMenuItem)>>,
}

fn collect_labels(items: Vec<MenuItemKind>, labels: &mut Vec<(MenuItemKind, String)>) {
    for item in items {
        let text = match &item {
            MenuItemKind::MenuItem(item) => item.text(),
            MenuItemKind::Check(item) => item.text(),
            MenuItemKind::Submenu(item) => {
                collect_labels(item.items(), labels);
                item.text()
            }
            _ => continue,
        };
        labels.push((item, text));
    }
}

impl NativeChoices {
    fn new(menu: Submenu) -> Self {
        Self {
            menu,
            items: RefCell::default(),
        }
    }

    fn sync(&self, choices: &[(&str, String)], prefix: &str, selected: &str, enabled: bool) {
        let mut items = self.items.borrow_mut();
        let changed = items.len() != choices.len()
            || items
                .iter()
                .zip(choices)
                .any(|((id, label, _), (next_id, next_label))| {
                    id != next_id || label != next_label
                });
        if changed {
            for (_, _, item) in items.drain(..) {
                let _ = self.menu.remove(&item);
            }
            for (index, (id, label)) in choices.iter().enumerate() {
                let item = CheckMenuItem::with_id(
                    format!("{prefix}{id}"),
                    label.replace('&', "&&"),
                    enabled,
                    *id == selected,
                    None,
                );
                if self.menu.insert(&item, index).is_ok() {
                    items.push(((*id).to_owned(), label.clone(), item));
                }
            }
        }
        for (id, _, item) in items.iter() {
            if item.is_enabled() != enabled {
                item.set_enabled(enabled);
            }
            if item.is_checked() != (id == selected) {
                item.set_checked(id == selected);
            }
        }
    }
}

impl NativeMenu {
    pub fn new(ctx: &Context) -> Result<Self> {
        let app = Submenu::with_items(
            "Prism Launcher (Rust)",
            true,
            &[
                &action("about", "About Prism Launcher (Rust)", true, None),
                &PredefinedMenuItem::separator(),
                &action("settings", "Settings…", true, Some(Code::Comma)),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::services(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::hide(Some("Hide Prism Launcher (Rust)")),
                &PredefinedMenuItem::hide_others(None),
                &PredefinedMenuItem::show_all(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::quit(Some("Quit Prism Launcher (Rust)")),
            ],
        )?;

        let launch_demo = action("launch-demo", "Launch Demo", false, None);
        let launch_as = Submenu::new("Launch As", false);
        let launch = Submenu::with_items(
            "Launch",
            false,
            &[
                &action("launch", "Launch", true, Some(Code::KeyO)),
                &action("launch-offline", "Launch Offline", true, None),
                &launch_demo,
                &launch_as,
            ],
        )?;
        let kill = action("kill", "Kill", false, Some(Code::KeyK));
        let edit = action("edit", "Edit…", false, Some(Code::KeyI));
        let rename = action("rename", "Rename…", false, None);
        let group = action("group", "Change Group…", false, Some(Code::KeyG));
        let instance_folders = Submenu::with_items(
            "Folder",
            false,
            &[
                &action("instance-folder:data", "Instance Data", true, None),
                &action("instance-folder:game", ".minecraft", true, None),
                &action("instance-folder:mods", "Mods", true, None),
                &action("instance-folder:config", "Mod Configs", true, None),
                &action("instance-folder:screenshots", "Screenshots", true, None),
            ],
        )?;
        let export = Submenu::with_items(
            "Export",
            false,
            &[
                &action("export-prism", "Prism Launcher (zip)", true, None),
                &action("export-modrinth", "Modrinth (mrpack)", true, None),
                &action("export-curseforge", "CurseForge (zip)", true, None),
            ],
        )?;
        let copy = action("copy", "Copy Instance…", false, Some(Code::KeyD));
        let delete = action("delete", "Delete", false, None);
        let shortcut = action("shortcut", "Create Shortcut…", false, None);
        let file = Submenu::with_items(
            "File",
            true,
            &[
                &action("new", "Add Instance…", true, Some(Code::KeyN)),
                &PredefinedMenuItem::separator(),
                &launch,
                &kill,
                &PredefinedMenuItem::separator(),
                &edit,
                &rename,
                &group,
                &instance_folders,
                &export,
                &copy,
                &delete,
                &shortcut,
                &PredefinedMenuItem::separator(),
                &action("close", "Close Window", true, Some(Code::KeyW)),
            ],
        )?;
        let edit_menu = Submenu::with_items(
            "Edit",
            true,
            &[
                &action("restore", "Undo Last Instance Deletion", true, None),
                &PredefinedMenuItem::separator(),
                &action("native-cut", "Cut", true, Some(Code::KeyX)),
                &action("native-copy", "Copy", true, Some(Code::KeyC)),
                &action("native-paste", "Paste", true, Some(Code::KeyV)),
            ],
        )?;
        let themes = Submenu::new("Theme", true);
        let toolbar_items = [
            CheckMenuItem::with_id("news-toolbar", "News Toolbar", true, true, None),
            CheckMenuItem::with_id("instance-toolbar", "Instance Toolbar", true, true, None),
            CheckMenuItem::with_id("status", "Status Bar", true, true, None),
            CheckMenuItem::with_id("lock-toolbars", "Lock Toolbars", true, false, None),
        ];
        let view = Submenu::with_items(
            "View",
            true,
            &[
                &themes,
                &PredefinedMenuItem::separator(),
                &toolbar_items[0],
                &toolbar_items[1],
                &toolbar_items[2],
                &toolbar_items[3],
            ],
        )?;
        let templates = action("templates", "Templates", false, None);
        let folders = Submenu::with_items(
            "Folders",
            true,
            &[
                &action("root", "Launcher Root", true, None),
                &action("logs", "Launcher Logs", true, None),
                &PredefinedMenuItem::separator(),
                &action("instances", "Instances", true, None),
                &templates,
                &action("icons", "Instance Icons", true, None),
                &action("central-mods", "Central Mods", true, None),
                &action("skins-folder", "Skins", true, None),
                &action("java-folder", "Java", true, None),
                &PredefinedMenuItem::separator(),
                &action("widget-themes", "Widget Themes", true, None),
                &action("icon-themes", "Icon Themes", true, None),
            ],
        )?;
        let accounts = Submenu::with_items(
            "Accounts",
            true,
            &[
                &PredefinedMenuItem::separator(),
                &action("accounts", "Manage Accounts…", true, None),
            ],
        )?;
        let check_update = action("check-launcher-update", "Check for Updates…", true, None);
        let choose_version = action("choose-launcher-version", "Choose Launcher Version…", true, None);
        let support_links = [
            action(
                "report-bug",
                "Report a Bug or Suggest a Feature",
                true,
                None,
            ),
            action("community-matrix", "Matrix Space", true, None),
            action("community-discord", "Discord Guild", true, None),
            action("community-reddit", "Reddit", true, None),
        ];
        let help = Submenu::with_items(
            "Help",
            true,
            &[
                &action("add-to-path", "Add to PATH", true, None),
                &PredefinedMenuItem::separator(),
                &check_update,
                &choose_version,
                &action("clear-metadata", "Clear Metadata Cache", true, None),
                &support_links[0],
                &action("view-launcher-log", "View Log", true, None),
                &PredefinedMenuItem::separator(),
                &support_links[1],
                &support_links[2],
                &support_links[3],
                &PredefinedMenuItem::separator(),
                &action("news", "More News…", true, None),
                &action("wiki", "Prism Launcher Wiki", true, None),
            ],
        )?;
        let menu = Menu::with_items(&[&app, &file, &edit_menu, &view, &folders, &accounts, &help])?;
        let mut labels = Vec::new();
        collect_labels(menu.items(), &mut labels);

        let (sender, events) = mpsc::channel();
        let ctx = ctx.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let command = match event.id.0.as_str() {
                "native-cut" => Some(ViewportCommand::RequestCut),
                "native-copy" => Some(ViewportCommand::RequestCopy),
                "native-paste" => Some(ViewportCommand::RequestPaste),
                _ => None,
            };
            if let Some(command) = command {
                ctx.send_viewport_cmd_to(ViewportId::ROOT, command);
            } else {
                let _ = sender.send(event.id.0);
            }
            ctx.request_repaint();
        }));
        menu.init_for_nsapp();
        help.set_as_help_menu_for_nsapp();
        Ok(Self {
            _menu: menu,
            labels,
            events,
            launch,
            launch_demo,
            launch_as: NativeChoices::new(launch_as),
            export,
            instance_folders,
            kill,
            delete,
            check_update,
            choose_version,
            support_links,
            templates,
            themes: NativeChoices::new(themes),
            accounts: NativeChoices::new(accounts),
            toolbar_items,
            instance_actions: [edit, rename, group, copy, shortcut],
            enabled: Cell::new((false, false, false, false)),
        })
    }

    pub fn events(&self) -> Vec<String> {
        self.events.try_iter().collect()
    }

    pub(crate) fn sync_language(&self, translate: impl Fn(&str) -> String) {
        for (item, source) in &self.labels {
            let text = translate(source);
            match item {
                MenuItemKind::MenuItem(item) if item.text() != text => item.set_text(text.replace('&', "&&")),
                MenuItemKind::Check(item) if item.text() != text => item.set_text(text.replace('&', "&&")),
                MenuItemKind::Submenu(item) if item.text() != text => item.set_text(text.replace('&', "&&")),
                _ => {}
            }
        }
    }

    pub fn set_update_check_enabled(&self, enabled: bool) {
        if self.check_update.is_enabled() != enabled {
            self.check_update.set_enabled(enabled);
        }
        if self.choose_version.is_enabled() != enabled {
            self.choose_version.set_enabled(enabled);
        }
    }

    pub(crate) fn sync_support_links(&self, availability: [bool; 4]) {
        for (item, enabled) in self.support_links.iter().zip(availability) {
            if item.is_enabled() != enabled {
                item.set_enabled(enabled);
            }
        }
    }

    pub(crate) fn sync_themes(&self, choices: &[(&str, String)], selected: &str, enabled: bool) {
        self.themes.sync(choices, "theme:", selected, enabled);
    }

    pub(crate) fn sync_accounts(&self, choices: &[(&str, String)], selected: &str, enabled: bool) {
        self.accounts.sync(choices, "account:", selected, enabled);
    }

    pub(crate) fn sync_launch_modes(
        &self,
        choices: &[(&str, String)],
        selected: &str,
        can_launch: bool,
        supports_demo: bool,
    ) {
        let demo = can_launch && supports_demo;
        if self.launch_demo.is_enabled() != demo {
            self.launch_demo.set_enabled(demo);
        }
        let launch_as = can_launch && choices.len() > 1;
        if self.launch_as.menu.is_enabled() != launch_as {
            self.launch_as.menu.set_enabled(launch_as);
        }
        self.launch_as
            .sync(choices, "launch-as:", selected, launch_as);
    }

    pub(crate) fn sync_view(&self, toggles: [bool; 4], templates_enabled: bool, enabled: bool) {
        for (item, checked) in self.toolbar_items.iter().zip(toggles) {
            if item.is_checked() != checked {
                item.set_checked(checked);
            }
            if item.is_enabled() != enabled {
                item.set_enabled(enabled);
            }
        }
        if self.templates.is_enabled() != templates_enabled {
            self.templates.set_enabled(templates_enabled);
        }
    }

    pub fn set_instance_actions(
        &self,
        selected: bool,
        can_launch: bool,
        can_kill: bool,
        can_delete: bool,
    ) {
        let state = (selected, selected && can_launch, can_kill, can_delete);
        let previous = self.enabled.replace(state);
        if state.0 != previous.0 {
            for item in &self.instance_actions {
                item.set_enabled(state.0);
            }
            self.export.set_enabled(state.0);
            self.instance_folders.set_enabled(state.0);
        }
        if state.1 != previous.1 {
            self.launch.set_enabled(state.1);
        }
        if state.2 != previous.2 {
            self.kill.set_enabled(state.2);
        }
        if state.3 != previous.3 {
            self.delete.set_enabled(state.3);
        }
    }
}

pub(crate) fn add_to_path() -> Result<PathBuf> {
    let executable = std::env::current_exe().context("Locate the launcher executable")?;
    let target = PathBuf::from("/usr/local/bin").join(env!("CARGO_BIN_NAME"));
    let script = r#"
on run argv
    set launcherPath to quoted form of (item 1 of argv)
    set symlinkPath to quoted form of (item 2 of argv)
    do shell script "/bin/mkdir -p /usr/local/bin && /bin/ln -sfn " & launcherPath & " " & symlinkPath with administrator privileges
end run
"#;
    let result = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .arg(&executable)
        .arg(&target)
        .output()
        .context("Start the macOS administrator authorization prompt")?;
    let details = String::from_utf8_lossy(&result.stderr);
    ensure!(
        result.status.success(),
        "osascript returned {}. {}",
        result.status,
        details.trim()
    );
    Ok(target)
}

fn action(id: &str, label: &str, enabled: bool, shortcut: Option<Code>) -> MenuItem {
    MenuItem::with_id(
        id,
        label,
        enabled,
        shortcut.map(|code| Accelerator::new(CMD_OR_CTRL, code)),
    )
}
