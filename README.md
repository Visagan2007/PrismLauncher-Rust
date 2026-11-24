<div align="center">

<img src="prism-rust/assets/app-icon.svg" alt="Prism Launcher (Rust) Logo" width="128" height="128" />

# Prism Launcher (Rust)

**A native Rust implementation of Prism Launcher with local offline player identities.**

*Fast, memory-safe, lightweight, and cross-platform native execution for Windows, macOS, and Linux.*

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg?style=flat-square)](LICENSE)
[![Rust: 1.85+](https://img.shields.io/badge/Rust-1.85%2B%20(2024%20edition)-orange.svg?style=flat-square&logo=rust)](https://www.rust-lang.org)
[![Platform](https://img.shields.io/badge/Platform-Windows%20%7C%20macOS%20%7C%20Linux-brightgreen.svg?style=flat-square)]()
[![UI: egui](https://img.shields.io/badge/GUI-egui%200.31-9cf.svg?style=flat-square)]()
[![Parity tracking](https://img.shields.io/badge/Parity-In%20progress-blueviolet.svg?style=flat-square)](prism-rust/docs/parity/coverage.md)

[Features](#key-features) · [UI Parity](#ui-parity) · [Getting Started](#getting-started) · [Platform Guides](#platform-support) · [CLI Usage](#command-line-interface) · [Architecture](#architecture) · [License](#license--attribution)

</div>

---

## Overview

**Prism Launcher (Rust)** is an independent, native Rust desktop instance manager and Minecraft launcher. It follows the upstream interface and workflows for instance management, modpacks and launching Minecraft with local player identities. See the [parity coverage matrix](prism-rust/docs/parity/coverage.md) for verified workflows and open comparisons.

Upstream Qt Designer forms, C++ logic, and resource bundles from Prism Launcher serve as the ground truth for widget layouts, action hierarchies, component schemas, and design semantics.

---

## Key Features

### 🖥️ Native Desktop Experience
* **Pure Rust GUI**: Powered by `egui` and `eframe` with hardware-accelerated OpenGL (`glow`) rendering on Windows, macOS, and Linux.
* **Pixel-Perfect Vector Artwork**: Over 36 official vector SVG icons rendered crisp at any DPI scale with `resvg` and `tiny-skia`.
* **Custom Rust Brand Emblem**: Featuring the official Prism Launcher dispersion ring surrounding the iconic Rust gear and insignia in the center.
* **Instant Cold Starts**: Starts in milliseconds with a fraction of the memory footprint of Qt/Chromium-based launchers.

### 🎮 Instance Management
* **Complete Lifecycle**: Create, launch, kill, edit, rename, categorize, clone, export, and delete instances.
* **Categorized Instance Grid**: Group instances with custom headers, collapsible accordions, and custom grid icons.
* **Rich Icon Picker**: Grid browser with live search over 40+ bundled block and mob icons, plus custom image file import.
* **Granular Instance Cloning**: Copy dialog with checkboxes to selectively copy worlds, mods, resource packs, and shader packs.
* **Archive & Modpack Support**: Export standard Prism-compatible `.zip` packages; import both Prism `.zip` archives and Modrinth `.mrpack` bundles.
* **Recycle Bin & Safe Recovery**: Delete instances with an instant "Undo Last Instance Deletion" restore action.

### ⚡ Mod Loaders & Component Engine
* **Minecraft Components**: Browse compatible releases for **Vanilla**, **Fabric Loader**, **Quilt Loader**, **NeoForge**, **Forge**, and **LiteLoader**. The [launch coverage matrix](prism-rust/docs/parity/coverage.md) lists the verified launch paths and remaining work.
* **Automatic Compatibility**: Dynamically queries loader meta APIs to present only valid loader releases compatible with the selected Minecraft version.
* **Component Matrix**: Inspect and customize `mmc-pack.json` components directly within the instance editor.

### 🌐 Direct Modrinth Integration
* **In-App Mod Browser**: Search hundreds of thousands of mods and modpacks directly inside the launcher.
* **Automatic Dependency Resolution**: Automatically pulls required libraries, fabric-api, and engine dependencies.
* **Version Switching**: Toggle, enable, disable, and update mods with one click.

### 👤 Local Player Identities
* **Username-Only Setup**. Add an offline player from Settings → Accounts, then select it as the default for regular launches. Each local profile has its own stored player UUID.
* **Account Persistence**. `accounts.json` stores local usernames and UUIDs. Existing offline profiles can migrate from the legacy `microsoft-accounts.json` file using the same two fields.
* **Launch Demo**. Choose **Launch Demo** from the instance's Launch menu and enter a player name. This works without creating a saved profile.

The launcher uses local identities for singleplayer and multiplayer servers that accept offline identities. Servers and services that require an authenticated Minecraft account are outside this workflow. Minecraft metadata, game files, libraries, assets, and mods still download over the network when needed.

### 🚀 Process Supervision & Console
* **Isolated Process Supervision**: Spawns Java in a separate supervised process family.
* **Live Game Log Streaming**: Dedicated live console window with ANSI color coding, error highlighting, and exportable logs.
* **Runtime Customization**: Configure memory bounds (Min/Max MB), Java runtime paths, and custom JVM arguments per-instance or globally. Use **Test Settings** to check the global Java executable, memory limits, and arguments.
* **Managed Java on Windows x64**. In **Settings → Java → Installations**, choose **Download** to install a verified Mojang Java 8, 16, 17, 21, or 25 runtime. During launch, automatic selection can install the exact Mojang runtime requested by Minecraft if no compatible local Java is available and automatic download is enabled.

---

## UI Parity

The interface follows the pinned Prism Launcher Qt forms. See the visual captures and open comparisons in the [Windows parity log](prism-rust/docs/parity/windows.md).

```
+-----------------------------------------------------------------------------------------------+
| [+] Add Instance   [v] Folders ▾   [*] Settings   [?] Help ▾   [^] Update        [Face] Accounts ▾ |
+-----------------------------------------------------------------------------------------------+
|                                                                     | INSTANCE ACTIONS        |
|   +-------------------+   +-------------------+                     | [>] Launch              |
|   |   [Grass Block]   |   |    [Diamond]      |                     | [X] Kill                |
|   |   Release 1.21.4  |   |   Fabric 1.21.4   |                     | ----------------------- |
|   +-------------------+   +-------------------+                     | [*] Edit...             |
|                                                                     | [T] Change Group        |
|                                                                     | [F] Folder              |
|                                                                     | [E] Export...           |
|                                                                     | [C] Copy...             |
|                                                                     | [D] Delete              |
|                                                                     | [S] Create Shortcut     |
+-----------------------------------------------------------------------------------------------+
| Status: Ready                                                             News: prismlauncher.org |
+-----------------------------------------------------------------------------------------------+
```

### Main Window Toolbar
* **Clean Toolbar Layout**: Redundant in-window menu bar (`File Edit View Folders Accounts Help`) is suppressed by default on Windows/Linux (toggleable at any time with <kbd>F10</kbd> or in Settings), exactly like upstream.
* **Action Buttons**: `Add Instance`, `Folders ▾`, `Settings`, `Help ▾`, and `Update` with dynamic sizing to prevent label elision.
* **Account Selector Pill**: Right-aligned player head avatar + username + dropdown chevron (`[Avatar] Dragons_V ▾` / `No Account ▾`).

### New Instance Dialog (840x620 Modal)
* **Header Bar**: 72x72 square icon button (default 3D `grass` block; opens the interactive Icon Picker), `Name:` text input auto-populating with the selected version, and `Group:` dropdown (default `"No group"`).
* **Left Sidebar**: 9 navigation tabs featuring official vector logos:
  1. `Custom` (Minecraft grass icon)
  2. `Import` (Zip folder icon)
  3. `ATLauncher` (Official ATLauncher logo)
  4. `CurseForge` (Official flame logo)
  5. `FTB` (Official FTB logo)
  6. `FTB Legacy` (FTB logo)
  7. `FTB App Import` (FTB logo)
  8. `Modrinth` (Official Modrinth logo)
  9. `Technic` (Official Technic logo)
* **Custom Tab Architecture**:
  * **Version Table**: Columns for `Version` | `Released` | `Type`, gold star (`⭐`) for latest releases, `DD-MM-YYYY` date formatting, and blue (`#0078d4`) full-row selection highlight.
  * **Search Bar**: Dedicated filter input placed directly below the table.
  * **Filter Panel**: Checkboxes for `[x] Releases`, `[ ] Snapshots`, `[ ] Betas`, `[ ] Alphas`, and `[ ] Experiments` with a `Refresh` button.
  * **Mod Loader Section**: Centered prominent card with **`No mod loader is selected.`** banner when None is chosen, or an asynchronous version list when Fabric or Quilt is selected.
  * **Mod Loader Selector**: Radio group with `(o) None`, `( ) NeoForge`, `( ) Forge`, `( ) Fabric`, `( ) Quilt`, `( ) LiteLoader` + `Refresh` button.
* **Dialog Actions**: Right-aligned `[ OK ]` `[ Cancel ]` `[ Help ]`.

---

## Getting Started

### Prerequisites
* **Rust Toolchain**: Rust 1.85 or newer (2024 edition) with `cargo`. Install via [rustup.rs](https://rustup.rs).
* **Java Runtime**: JRE/JDK 8, 17, or 21 depending on the Minecraft versions you intend to run.

### Build and Run from Source

```bash
# Clone the repository
git clone https://github.com/Visagan/PrismLauncher-Rust.git
cd PrismLauncher-Rust

# Run directly from workspace root
cargo run --manifest-path prism-rust/Cargo.toml
cargo run --manifest-path prism-rust/Cargo.toml --release

# Or navigate into the crate directory
cd prism-rust
cargo run
cargo run --release
```

---

## Platform Support

Prism Launcher (Rust) runs natively on Windows, macOS, and Linux without external runtime dependencies.

### Windows
* **Subsystem Flag**: Configured with `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` so release builds launch cleanly without an orphaned console window.
* **Native Desktop Shortcuts**: Creates `.cmd` batch shortcuts with `@start` execution.
* **Automated Packaging**: Run the PowerShell bundle script:
  ```powershell
  .\prism-rust\scripts\bundle-windows.ps1
  ```
  Produces a standalone distribution directory at:
  ```
  prism-rust/target/release/bundle/windows/Prism Launcher (Rust)/
  ├── prism-rust.exe
  └── assets/
      ├── app-icon.ico
      ├── app-icon.svg
      └── icons/
  ```
* **Default Data Directory**: `%APPDATA%\PrismRust`

### macOS
* **Native Cocoa Menu Bar**: Automatically integrates with the native macOS menu bar using `muda` (`Prism Launcher (Rust)`, `File`, `Edit`, `View`, `Folders`, `Accounts`, `Help`). In-canvas menu bars are suppressed to comply with Apple Human Interface Guidelines.
* **Retina High-DPI Support**: Native rendering on Apple Silicon (M1/M2/M3/M4) and Intel Macs.
* **POSIX Shortcuts**: Generates executable `.command` scripts with `0o700` permissions.
* **macOS App Bundle**: Run the shell packaging script:
  ```bash
  ./prism-rust/scripts/bundle-macos.sh
  ```
  Produces `Prism Launcher (Rust).app` with high-DPI `AppIcon.icns`, `Info.plist`, and ad-hoc code signing.
* **Default Data Directory**: `~/Library/Application Support/PrismRust`

### Linux
* **Display Protocols**: Native support for both **Wayland** and **X11** display servers.
* **Desktop Integration**: Creates standard FreeDesktop `.desktop` shortcut specifications.
* **Default Data Directory**: `$XDG_DATA_HOME/PrismRust` or `~/.local/share/PrismRust`

---

## Command-Line Interface

The application executable includes a full command-line interface for scripting, headless version queries, and external launcher integration:

```text
Usage: prism-rust [--data-dir DIRECTORY] [--launch INSTANCE_ID | --list-versions]
```

| Flag | Description | Example |
| :--- | :--- | :--- |
| `--data-dir <DIR>` | Use a custom directory for launcher settings, instances, and accounts. | `prism-rust --data-dir D:\MinecraftData` |
| `--launch <ID>` | Launch the specified instance directly without opening the GUI. | `prism-rust --launch "1.21.4-Vanilla"` |
| `--list-versions` | Query Mojang's manifest and print available release versions to stdout. | `prism-rust --list-versions` |
| `--help`, `-h` | Display help and usage information. | `prism-rust --help` |
| `--version`, `-V` | Print version information. | `prism-rust --version` |

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| <kbd>F10</kbd> | Toggle Menu Bar visibility (Windows & Linux) |
| <kbd>Ctrl</kbd> / <kbd>Cmd</kbd> + <kbd>N</kbd> | Open New Instance Dialog |
| <kbd>Ctrl</kbd> / <kbd>Cmd</kbd> + <kbd>I</kbd> | Edit Selected Instance |
| <kbd>Ctrl</kbd> / <kbd>Cmd</kbd> + <kbd>G</kbd> | Change Instance Group |
| <kbd>Ctrl</kbd> / <kbd>Cmd</kbd> + <kbd>D</kbd> | Copy / Duplicate Selected Instance |
| <kbd>Ctrl</kbd> / <kbd>Cmd</kbd> + <kbd>K</kbd> | Kill Running Instance |
| <kbd>Enter</kbd> | Launch Selected Instance |
| <kbd>F2</kbd> | Rename Selected Instance |
| <kbd>Delete</kbd> | Delete Selected Instance (with undo available) |
| <kbd>Escape</kbd> | Close active modal dialog |

---

## Architecture

The project follows a modular, decoupled domain design:

```mermaid
flowchart TD
    Main[main.rs\nCLI & Window Entrypoint] --> UI[ui.rs\negui Presentation & Form Layouts]
    UI --> Instances[instances.rs\nInstance Store & mmc-pack.json]
    UI --> Minecraft[minecraft.rs\nMojang Manifest, Libraries, Launch]
    UI --> Auth[auth.rs\nOffline Accounts & Local Sessions]
    UI --> Modrinth[modrinth.rs\nModrinth v2 API Client]
    UI --> Shortcut[shortcut.rs\nDesktop Shortcut Engine]
    UI -. macOS .-> MacMenu[macos_menu.rs\nNative Cocoa Menus]
```

### Source File Breakdown

| File | Purpose |
| :--- | :--- |
| [main.rs](file:///prism-rust/src/main.rs) | CLI argument processing, window options, app icon rasterization, and entrypoint. |
| [ui.rs](file:///prism-rust/src/ui.rs) | All `egui` presentation code: toolbars, 1:1 New Instance modal, instance grid, settings, and dialogs. |
| [meta.rs](file:///prism-rust/src/meta.rs) | Official Prism Meta API (`meta.prismlauncher.org/v1/`) client for Forge, NeoForge, Fabric, Quilt, and LiteLoader. |
| [minecraft.rs](file:///prism-rust/src/minecraft.rs) | Mojang manifest parsing, SHA-1 asset and library verification, loader resolution, and launch command builder. |
| [instances.rs](file:///prism-rust/src/instances.rs) | `mmc-pack.json` parser/writer, instance directory management, `.mrpack` and `.zip` import/export. |
| [auth.rs](file:///prism-rust/src/auth.rs) | Offline account creation, local sessions, account persistence, and migration of existing offline profiles. |
| [modrinth.rs](file:///prism-rust/src/modrinth.rs) | Modrinth API v2 integration for mod searches, version resolutions, and downloads. |
| [curseforge.rs](file:///prism-rust/src/curseforge.rs) | CurseForge Flame API search client, modpack downloader, and `manifest.json` override parser. |
| [mclogs.rs](file:///prism-rust/src/mclogs.rs) | Sensitive log anonymization (paths, tokens, UUIDs) and direct upload to `api.mclo.gs/1/log`. |
| [worlds.rs](file:///prism-rust/src/worlds.rs) | GZip NBT `level.dat` parsing (game modes, hardcore, last played), ZIP world backups, and duplication. |
| [mod_meta.rs](file:///prism-rust/src/mod_meta.rs) | Multi-loader mod JAR metadata extractor (Fabric, Quilt, Forge, NeoForge), toggler, and Markdown exporter. |
| [java_detector.rs](file:///prism-rust/src/java_detector.rs) | Java discovery and two-pass validation of the executable and configured JVM settings. |
| [news.rs](file:///prism-rust/src/news.rs) | RSS/Atom feed reader for `prismlauncher.org/feed/feed.xml` streaming live community updates. |
| [macos_menu.rs](file:///prism-rust/src/macos_menu.rs) | Native macOS system menu integration with Cocoa keyboard accelerators. |
| [shortcut.rs](file:///prism-rust/src/shortcut.rs) | Cross-platform desktop shortcut generation (`.cmd`, `.command`, `.desktop`). |

---

## Verification & Testing

The project maintains a comprehensive offline and online test suite:

```bash
# Run all unit tests and offline integration suites (30 tests)
cargo test --manifest-path prism-rust/Cargo.toml

# Run online integration tests (queries Mojang, Fabric, and Quilt APIs)
cargo test --manifest-path prism-rust/Cargo.toml -- --ignored

# Build and package Windows release bundle
powershell -ExecutionPolicy Bypass -File .\prism-rust\scripts\bundle-windows.ps1
```

---

## License & Attribution

* Distributed under the **GNU General Public License v3.0** ([GPL-3.0-only](LICENSE)).
* Based on design specifications, vector assets, and workflow patterns from the [Prism Launcher](https://prismlauncher.org/) project.
* Minecraft is a trademark of Mojang AB / Microsoft Corporation. Prism Launcher (Rust) is an independent open-source project and is not affiliated with or endorsed by Mojang Studios or Microsoft.
