use anyhow::Result;
use eframe::egui::{Context, ViewportCommand, ViewportId};
use muda::accelerator::{Accelerator, CMD_OR_CTRL, Code};
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use std::cell::Cell;
use std::sync::mpsc::{self, Receiver};

pub struct NativeMenu {
    _menu: Menu,
    events: Receiver<String>,
    launch: MenuItem,
    kill: MenuItem,
    delete: MenuItem,
    check_update: MenuItem,
    instance_actions: [MenuItem; 7],
    enabled: Cell<(bool, bool, bool)>,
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

        let launch = action("launch", "Launch", false, None);
        let kill = action("kill", "Kill", false, Some(Code::KeyK));
        let edit = action("edit", "Edit…", false, Some(Code::KeyI));
        let rename = action("rename", "Rename…", false, None);
        let group = action("group", "Change Group…", false, Some(Code::KeyG));
        let folder = action("folder", "Folder", false, None);
        let export = action("export", "Export…", false, None);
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
                &folder,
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
        let themes = Submenu::with_items(
            "Theme",
            true,
            &[
                &action("theme:system", "System", true, None),
                &action("theme:dark", "Dark", true, None),
                &action("theme:bright", "Bright", true, None),
                &action("theme:windows11", "Windows 11", true, None),
                &action("theme:windowsvista", "Windows Vista", true, None),
                &action("theme:windows", "Windows 9x", true, None),
                &action("theme:fusion", "Fusion", true, None),
            ],
        )?;
        let view = Submenu::with_items(
            "View",
            true,
            &[&themes, &action("status", "Status Bar", true, None)],
        )?;
        let folders = Submenu::with_items(
            "Folders",
            true,
            &[
                &action("root", "Launcher Data", true, None),
                &action("logs", "Launcher Logs", true, None),
                &PredefinedMenuItem::separator(),
                &action("instances", "Instances", true, None),
                &action("icons", "Instance Icons", true, None),
            ],
        )?;
        let accounts = Submenu::with_items(
            "Accounts",
            true,
            &[&action("accounts", "Manage Accounts…", true, None)],
        )?;
        let check_update = action("check-launcher-update", "Check for Updates…", true, None);
        let help = Submenu::with_items(
            "Help",
            true,
            &[
                &check_update,
                &action("news", "More News…", true, None),
                &action("wiki", "Prism Launcher Wiki", true, None),
            ],
        )?;
        let menu = Menu::with_items(&[&app, &file, &edit_menu, &view, &folders, &accounts, &help])?;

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
            events,
            launch,
            kill,
            delete,
            check_update,
            instance_actions: [edit, rename, group, folder, export, copy, shortcut],
            enabled: Cell::new((false, false, false)),
        })
    }

    pub fn events(&self) -> Vec<String> {
        self.events.try_iter().collect()
    }

    pub fn set_update_check_enabled(&self, enabled: bool) {
        if self.check_update.is_enabled() != enabled {
            self.check_update.set_enabled(enabled);
        }
    }

    pub fn set_instance_actions(&self, selected: bool, can_launch: bool, can_kill: bool) {
        let state = (selected, selected && can_launch, can_kill);
        let previous = self.enabled.replace(state);
        if state.0 != previous.0 {
            for item in &self.instance_actions {
                item.set_enabled(state.0);
            }
        }
        if state.1 != previous.1 {
            self.launch.set_enabled(state.1);
            self.delete.set_enabled(state.1);
        }
        if state.2 != previous.2 {
            self.kill.set_enabled(state.2);
        }
    }
}

fn action(id: &str, label: &str, enabled: bool, shortcut: Option<Code>) -> MenuItem {
    MenuItem::with_id(
        id,
        label,
        enabled,
        shortcut.map(|code| Accelerator::new(CMD_OR_CTRL, code)),
    )
}
