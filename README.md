<a id="top"></a>
<div align="center">

<img src="prism-rust/assets/docs/banner.svg" alt="Prism Launcher (Rust): a Minecraft instance manager built in pure Rust" width="100%">

<br>

**Prism Launcher (Rust) is an independent Rust implementation of the [Prism Launcher](https://prismlauncher.org/) Minecraft instance manager.**

This project has no affiliation with or endorsement from the upstream Prism Launcher project.

*Engineered for pure performance, zero bloat, and strict 1:1 visual and functional parity with upstream Prism Launcher.*

<br>

<a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-1.85%2B%20(2024%20edition)-f74c00?style=for-the-badge&logo=rust&logoColor=white&labelColor=15172b" alt="Rust 1.85+ (2024 edition)"></a>
<a href="https://github.com/emilk/egui"><img src="https://img.shields.io/badge/GUI-egui%200.31-6d5dfc?style=for-the-badge&labelColor=15172b" alt="egui 0.31"></a>
<img src="https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Linux-0d9488?style=for-the-badge&labelColor=15172b" alt="Windows, macOS and Linux">
<br>
<a href="LICENSE"><img src="https://img.shields.io/badge/License-GPLv3-3b82f6?style=for-the-badge&labelColor=15172b" alt="GPLv3 license"></a>
<img src="https://img.shields.io/badge/Tests-390%20passing-2ea44f?style=for-the-badge&labelColor=15172b" alt="390 unit and integration tests passing">
<img src="https://img.shields.io/badge/Compiler%20Warnings-0-2ea44f?style=for-the-badge&labelColor=15172b" alt="0 compiler warnings">

<br><br>

<img src="prism-rust/assets/docs/divider.svg" alt="" width="100%">

<br>

<b>
<a href="#getting-started">Get started</a> &nbsp;•&nbsp;
<a href="#features">Features</a> &nbsp;•&nbsp;
<a href="#modpacks">Modpacks</a> &nbsp;•&nbsp;
<a href="#ui">UI</a> &nbsp;•&nbsp;
<a href="#cli">CLI</a> &nbsp;•&nbsp;
<a href="#platforms">Platforms</a> &nbsp;•&nbsp;
<a href="#architecture">Architecture</a> &nbsp;•&nbsp;
<a href="#license">License</a>
</b>

</div>

<br>

## <a id="overview"></a>🌟 Overview

<img align="right" src="prism-rust/assets/app-icon.svg" alt="Prism Launcher (Rust) icon" width="128" height="128">

Built with [`egui`](https://github.com/emilk/egui) and [`eframe`](https://docs.rs/eframe), the Rust launcher follows upstream Prism Launcher’s workflows, layout, and component metadata formats.

<br clear="right">

| ⚡ Fast | 🧩 Loaders | 📦 Modpacks | 🦀 Pure Rust |
| :---: | :---: | :---: | :---: |
| Single-digit-millisecond cold starts with a minimal memory footprint | Vanilla, Fabric, Quilt, NeoForge, Forge & LiteLoader | Modrinth, CurseForge, ATLauncher, FTB & Technic | No C++/Qt dependencies, rock-solid memory safety |

> [!NOTE]
> The upstream C++/Qt reference source (used as ground truth) lives in [`PrismLauncher/`](PrismLauncher/) and is ignored in [`.gitignore`](.gitignore). The Rust application lives within [`prism-rust/`](prism-rust/).

## <a id="getting-started"></a>🚀 Getting Started

### Prerequisites

| | Requirement | Details |
| :-: | :--- | :--- |
| 🦀 | **Rust toolchain** | Rust 1.85 or newer (2024 edition) with `cargo`. Install via [rustup.rs](https://rustup.rs). |
| ☕ | **Java runtime** | JRE/JDK 8, 17, or 21+, depending on the Minecraft versions you want to play (plus built-in Mojang Java discovery/downloading on supported platforms). |

### Build and run

```bash
# Check all targets (bin and tests)
cargo check --manifest-path prism-rust/Cargo.toml --all-targets

# Run the launcher in debug mode
cargo run --manifest-path prism-rust/Cargo.toml

# Build an optimized release executable using the locked dependencies
cargo build --manifest-path prism-rust/Cargo.toml --release --locked
```

On Windows, the release executable is `prism-rust/target/release/PrismLauncher-Rust.exe`.

> [!TIP]
> Want a distributable package? The [platform guides](#platforms) include one-command bundle scripts for Windows and macOS.

### Rebuild the embedded Java helper

The Rust build embeds `legacy-applet.jar`. To regenerate it from the [included Java source](prism-rust/src/minecraft/legacy_java), run these commands from the repository root with JDK 21 and a Bash shell.

```bash
source_dir=prism-rust/src/minecraft/legacy_java
classes_dir=$(mktemp -d)
javac --release 8 -g:none -d "$classes_dir" "$source_dir/Launcher.java" "$source_dir/LegacyApplet.java"
jar --create --file "$source_dir/legacy-applet.jar" --date=2022-01-01T00:00:00Z -C "$classes_dir" .
```

### Optional service credentials

- **CurseForge** requires an approved API key. Enter it under **Settings → Services → CurseForge** or set `PRISM_CURSEFORGE_API_KEY` before starting the launcher. [How to apply for a key](https://support.curseforge.com/support/solutions/articles/9000208346-about-the-curseforge-api-and-how-to-apply-for-a-key)
- **Imgur** screenshot uploads require your own app’s client ID. Set `PRISM_IMGUR_CLIENT_ID` before starting the launcher.

## <a id="features"></a>✨ Features

<table>
<tr>
<td width="50%" valign="top">

**⚡ Pure Rust & Native Performance**

- **Instant Cold Starts**: Launches in single-digit milliseconds with a minimal memory footprint compared to Electron or Qt frameworks.
- **Hardware-Accelerated GUI**: Powered by `egui` and `glow` OpenGL rendering across Windows, macOS, and Linux.
- **Crisp Vector Graphics**: Bundles vector SVG icon themes (`flat`, `flat_white`, Breeze/Flat variants) rendered at native DPI scaling via `resvg` and `tiny-skia`.
- **Single-Instance IPC**: Forwards archive imports and `--show` / launch intents to an already-running launcher process via `local_peer`.

</td>
<td width="50%" valign="top">

**🎮 Comprehensive Instance Management**

- **Full Instance Lifecycle**: Create, launch, kill, edit, rename, group, duplicate, export, create desktop shortcuts, and delete instances.
- **Categorized Grid View**: Organize instances into custom groups with collapsible accordion headers, custom icons, and live status/crash badges.
- **Rich Icon Picker**: Grid browser with live search over bundled block/mob icons alongside custom image imports and drag-and-drop support.
- **Trash Recovery**: Safe instance deletion with an immediate **Undo Last Instance Deletion** restore action.

</td>
</tr>
<tr>
<td width="50%" valign="top">

**🛠️ 16-Page Edit Instance Parity**

- **Full Dialog Architecture**: Upstream-matched sidebar & `PageContainer` hosting **Log**, **Version**, **Managed Pack**, **Mods**, **Core Mods**, **Nil Mods**, **Resource Packs**, **Data Packs**, **Texture Packs**, **Shader Packs**, **Notes**, **Worlds**, **Servers**, **Screenshots**, **Settings**, and **Other Logs**.
- **External Resources & In-App Browser**: Unified Modrinth & CurseForge resource search/download modal, `.index/*.pw.toml` Packwiz metadata, dependency resolution, batch hash/version update checker, version switcher, and 6-format mod list exporter.
- **Minecraft Components (`Version`)**: Reorder, toggle, remove, customize, revert, install mod loaders, add/replace `minecraft.jar` mods, add Java agents, and batch download instance files.

</td>
<td width="50%" valign="top">

**🌐 Unified Modpack Ecosystem**

- **One-Click Workflows**: Download and install modpacks from **Modrinth**, **CurseForge**, **ATLauncher**, **Feed The Beast**, **FTB Legacy**, and **Technic**.
- **FTB App Import**: Scan and import locally installed instances from the official FTB App.
- **Managed Pack Tab**: Switch versions and update Modrinth/CurseForge managed modpacks in-place.
- Full details in the [compatibility matrix](#modpacks).

</td>
</tr>
<tr>
<td width="50%" valign="top">

**🗺️ Worlds, Servers & Screenshots**

- **World Manager**: Zip world import, lossless NBT `level.dat` rename/copy, Quick Play `--quickPlaySingleplayer` **Join**, per-world **Data Packs** manager, custom external `Tools` integration, icon reset, Trash deletion, and clipboard seed copy.
- **Multiplayer Servers (`servers.dat`)**: Binary uncompressed BE NBT editor for server name, address, base64 favicons, `acceptTextures` policy, reordering, **Join**, and async Server List Ping (`SRV` + SLP player counts).
- **Screenshots & Imgur**: Async `256×256` thumbnail grid sorted newest-first, inline `F2` rename, clipboard image/path copy, Trash deletion, and anonymous Imgur single-image / hidden album upload.

</td>
<td width="50%" valign="top">

**🪵 Console, Overrides & Diagnostics**

- **Supervised Subprocesses**: Game processes run in supervised process trees with cancellation, custom commands (`Pre-load`, `Pre-launch`, `Wrapper`, `Post-exit`), and `-Ddiscordfix=net.minecraft.client.main.Main` injection for Discord game detection/overlay compatibility.
- **Real-Time Console & Other Logs**: ANSI color-coded viewer with level filtering, search navigation, and rotated log inspection.
- **Instance Settings Engine**: 5-subtab `instance.cfg` override editor (**General**, **Java**, **Tweaks**, **Custom Commands**, **Environment Variables**) with immediate/debounced persistence and global settings jump-back.
- **Paste to mclo.gs**: One-click log sharing with automatic secret/token/path redaction.

</td>
</tr>
<tr>
<td width="50%" valign="top">

**📖 Rich Description & Markdown Engine**

- **Full In-App Parser**: Custom rich-text engine for rendering modpack and mod descriptions in formatted markdown and HTML.
- **Rich Media**: Embeds images, video links, tables, collapsible spoilers (`<details>`), code blocks, and blockquotes.
- **CurseForge Linkouts**: Automatically unwraps nested `/linkout?remoteUrl=...` redirection URLs cleanly.
- **Async Image Cache**: Non-blocking image retrieval with on-demand decoding and thumbnail resizing.

</td>
<td width="50%" valign="top">

**🛡️ Local Identities & Accounts**

- **Lightweight Profiles**: Manage offline accounts with deterministic UUIDs in `accounts.json` alongside per-instance account overrides.
- **Quick Demo Launch**: Launch any instance directly in demo mode without altering persistent accounts.

</td>
</tr>
</table>

## <a id="modpacks"></a>📦 Modpack Ecosystem

Download and install modpacks across major providers with built-in verification and in-app browsing.

| Provider | Format | Search & Browse | Client Overrides | In-Place Updates | Blocked Mods Flow |
| :--- | :--- | :---: | :---: | :---: | :---: |
| **Modrinth** | `.mrpack` | ✅ | ✅ | ✅ | Optional Approvals |
| **CurseForge** | `.zip` (Flame) | ✅ | ✅ | Manual | ✅ (Browser Assistant) |
| **ATLauncher** | Manifest API | ✅ | ✅ | — | ✅ (Folder Watcher) |
| **FTB** | JSON API | ✅ | ✅ | — | ✅ |
| **FTB Legacy** | XML CDN | ✅ | ✅ | — | Private Codes |
| **Technic** | Solder / Zip | ✅ | ✅ | — | MD5 Checked |
| **Prism / MultiMC** | `.zip` | Export / Import | ✅ | — | Full Backup |

<details>
<summary><b>What each integration supports</b></summary>

<br>

- **Modrinth (`.mrpack`)**: In-app search, version selection, hash verification, client overrides, and in-place updates.
- **CurseForge (`manifest.json`)**: Flame API integration with automated override staging and a dedicated browser assistant for blocked 3rd-party mods.
- **ATLauncher**: Full catalog view, optional mod selection, share-code import, and manual file verification.
- **Feed The Beast (FTB)**: Modern public FTB API manifest parsing and square artwork rendering.
- **FTB Legacy**: Support for classic FTB XML CDN modpacks and private pack codes.
- **Technic**: Solder API integration and standalone zip archives with MD5 integrity validation.
- **FTB App Import**: Scan and import locally installed instances from the official FTB App.

</details>

## <a id="ui"></a>🎨 UI Parity

Prism Launcher (Rust) replicates the exact UI hierarchy and layout of the original Qt Designer forms across the main window, Settings dialog, New Instance wizard, and 16-page Edit Instance window.

<p align="center">
  <img src="prism-rust/assets/docs/ui-layout.svg" alt="Screenshot of the Prism Launcher (Rust) main window with numbered callouts for the toolbar, account pill, instance grid, Instance Actions panel, and status bar" width="831">
  <br>
  <sub>The main window. Callout numbers match the table below.</sub>
</p>

### 1:1 Design Details

| | Element | Details |
| :-: | :--- | :--- |
| ① | **Main Toolbar** | Clean toolbar with action icons: Add Instance, Folders, Settings, Help, and Update. The in-window menu bar is toggleable with <kbd>F10</kbd>. |
| ② | **Right-Aligned Account Pill** | Displays the player's head avatar, username, and dropdown selector. |
| ③ | **Categorized Instance Grid** | Instance tiles organized into custom groups with collapsible accordion headers and status/crash badges. |
| ④ | **Instance Actions** | **Launch**, **Kill**, **Edit...**, **Rename**, **Change Icon...**, **Change Group...**, **Folder**, **Export...**, **Copy...**, **Delete**, and **Create Shortcut**. |
| ⑤ | **Status Bar** | Status text/runtime summary on the left, news link to `prismlauncher.org` on the right. |
| | **Edit Instance Dialog** | 16 upstream pages (`Log`, `Version`, `Managed Pack`, `Mods`, `Core Mods`, `Nil Mods`, `Resource Packs`, `Data Packs`, `Texture Packs`, `Shader Packs`, `Notes`, `Worlds`, `Servers`, `Screenshots`, `Settings`, `Other Logs`) with Qt-matched `WideBar`, `InfoFrame`, `DataTableFrame`, and `QGroupBox` widgets. |
| | **Modal Dialogs** | *New Instance*, *Settings*, *Edit Instance*, *Resource Downloader / Updater*, *Account Manager*, *Export*, and *Shortcuts*. |

<details>
<summary><b>Plain-text wireframe</b></summary>

```text
+-----------------------------------------------------------------------------------------------+
| [+] Add Instance   [v] Folders ▾   [*] Settings   [?] Help ▾   [^] Update        [Face] Accounts ▾ |
+-----------------------------------------------------------------------------------------------+
|                                                                     | INSTANCE ACTIONS        |
|   +-------------------+   +-------------------+                     | [>] Launch              |
|   |   [Grass Block]   |   |    [Diamond]      |                     | [X] Kill                |
|   |   Release 1.21.4  |   |   Fabric 1.21.4   |                     | ----------------------- |
|   +-------------------+   +-------------------+                     | [*] Edit...             |
|                                                                     | [T] Rename / Group      |
|                                                                     | [F] Folder              |
|                                                                     | [E] Export...           |
|                                                                     | [C] Copy...             |
|                                                                     | [D] Delete              |
|                                                                     | [S] Create Shortcut     |
+-----------------------------------------------------------------------------------------------+
| Status: Ready                                                             News: prismlauncher.org |
+-----------------------------------------------------------------------------------------------+
```

</details>

## <a id="shortcuts"></a>⌨️ Keyboard Shortcuts

| Shortcut | Description |
| :--- | :--- |
| <kbd>Enter</kbd> | Launch Selected Instance |
| <kbd>Ctrl</kbd> / <kbd>Cmd</kbd> + <kbd>N</kbd> | Open New Instance Dialog |
| <kbd>Ctrl</kbd> / <kbd>Cmd</kbd> + <kbd>I</kbd> | Edit Selected Instance |
| <kbd>Ctrl</kbd> / <kbd>Cmd</kbd> + <kbd>G</kbd> | Change Instance Group |
| <kbd>Ctrl</kbd> / <kbd>Cmd</kbd> + <kbd>D</kbd> | Copy / Duplicate Selected Instance |
| <kbd>Ctrl</kbd> / <kbd>Cmd</kbd> + <kbd>K</kbd> | Kill Running Instance |
| <kbd>Ctrl</kbd> / <kbd>Cmd</kbd> + <kbd>F</kbd> | Find in Log / Other Logs |
| <kbd>F2</kbd> | Rename Selected Instance or Screenshot |
| <kbd>F5</kbd> | Refresh Instances or Worlds |
| <kbd>Delete</kbd> | Delete Selected Instance, Resource, World, Screenshot, or Env Var |
| <kbd>F10</kbd> | Toggle Menu Bar visibility (Windows & Linux) |
| <kbd>Escape</kbd> | Close active modal dialog or cancel inline edit |

## <a id="cli"></a>💻 Command-Line Interface

The executable includes CLI options for automation, direct instance launching, single-instance IPC, archive imports, and headless version queries:

```text
Usage: PrismLauncher-Rust [OPTIONS] [PATH_OR_URL]...
```

| Flag | Alias / Arg | Description | Example |
| :--- | :--- | :--- | :--- |
| `-d`, `--dir`, `--data-dir` | `<DIRECTORY>` | Use a custom launcher data & instances directory. | `PrismLauncher-Rust --dir D:\MinecraftData` |
| `-l`, `--launch` | `<INSTANCE_ID>` | Launch the specified instance directly. | `PrismLauncher-Rust --launch "1.21.4-Vanilla"` |
| `-s`, `--server` | `<ADDRESS>` | Join a server address after launching an instance. | `PrismLauncher-Rust -l MyInst -s play.example.com` |
| `-w`, `--world` | `<WORLD>` | Open a world on launch where Quick Play is supported. | `PrismLauncher-Rust -l MyInst -w Survival` |
| `-a`, `--profile` | `<PLAYER>` | Select a saved account by player name. | `PrismLauncher-Rust -l MyInst -a Steve` |
| `-o`, `--offline` | `<PLAYER>` | Request an offline launch for that player name. | `PrismLauncher-Rust -l MyInst -o Steve` |
| `--show` | `<INSTANCE_ID>` | Open the Edit Instance dialog for an instance. | `PrismLauncher-Rust --show MyInst` |
| `--show-window` | — | Raise/show the main launcher window. | `PrismLauncher-Rust --show-window` |
| `-I`, `--import` | `<PATH_OR_URL>` | Queue a modpack/archive path or URL for import (repeatable; positional args also supported). | `PrismLauncher-Rust -I pack.mrpack` |
| `--alive` | — | Write a `live.check` marker after startup. | `PrismLauncher-Rust --alive` |
| `--list-versions` | — | Query Mojang's manifest and print available versions to stdout. | `PrismLauncher-Rust --list-versions` |
| `-v`, `-V`, `--version` | — | Display version information and exit. | `PrismLauncher-Rust --version` |
| `-h`, `--help` | — | Display help information and exit. | `PrismLauncher-Rust --help` |

## <a id="platforms"></a>🖥️ Platform Support

| | 🪟 Windows | 🍎 macOS | 🐧 Linux |
| :--- | :--- | :--- | :--- |
| **Default data directory** | `%APPDATA%\PrismRust` | `~/Library/Application Support/PrismRust` | `$XDG_DATA_HOME/PrismRust` (or `~/.local/share/PrismRust`) |

### 🪟 Windows

- **Clean Window Subsystem**: Release builds compile with `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` to prevent opening a redundant console window.
- **Desktop Shortcuts**: Creates native `.cmd` batch shortcuts using `@start` execution.
- **Automated Bundle**: Package a standalone release distribution with executable, legal notices, and assets:

  ```powershell
  powershell -ExecutionPolicy Bypass -File .\prism-rust\scripts\bundle-windows.ps1
  ```

### 🍎 macOS

- **Native Cocoa Menus**: Integrates directly with the Apple menu bar (`muda`), keeping the canvas clutter-free.
- **Retina & Apple Silicon**: Native binaries for ARM64 and Intel x86-64 with high-DPI scaling.
- **Automated Bundle**: Package a `.app` bundle:

  ```bash
  bash ./prism-rust/scripts/bundle-macos.sh
  ```

### 🐧 Linux

- **Display Protocols**: Native support for both **Wayland** and **X11** sessions via `eframe`/`glow`.
- **Desktop Integration**: Creates FreeDesktop `.desktop` shortcuts and integrates Trash support via Freedesktop standards.

## <a id="architecture"></a>🏗️ Architecture

The Rust codebase is organized into modular domain packages with strict separation between IO/protocol codecs and `egui` presentation layers.

```mermaid
flowchart TD
    subgraph UI ["🎨 UI Layer · egui / eframe"]
        MainWin["ui/mod.rs<br/>Main Shell & Menus"]
        InstanceEd["ui/instance_editor/*<br/>16-Page Edit Instance Dialog"]
        ModBrowsers["ui/*_browser.rs<br/>Resource & Modpack Browsers"]
        RichText["ui/rich_text/*<br/>Markdown & HTML Renderer"]
    end

    subgraph Core ["⚙️ Core Domain Engines"]
        InstanceStore["instances/*<br/>Store, Components, Overrides, Resources & servers.dat"]
        MinecraftLaunch["minecraft/*<br/>Launch, Libraries, SLP Ping & Discord Flag"]
        WorldsModule["worlds/*<br/>level.dat NBT, World Ops & Backup"]
    end

    subgraph APIs ["🌐 Platform & Service Clients"]
        PlatformAPIs["platform/*<br/>Modrinth, CurseForge, ATL, FTB & Technic"]
        Services["services/*<br/>Meta API, News, mclo.gs & Imgur"]
    end

    subgraph Runtime ["☕ Runtime, Java & System"]
        JavaRuntime["java/*<br/>Detection, Versions & Managed JRE"]
        ForgeEngine["forge/*<br/>ForgeWrapper, Legacy FML & Tweakers"]
        SystemLayer["system/*<br/>CLI, Auth, HTTP, IPC & Shortcuts"]
    end

    MainWin --> InstanceStore
    MainWin --> MinecraftLaunch
    MainWin --> InstanceEd
    InstanceEd --> InstanceStore
    InstanceEd --> ModBrowsers
    InstanceEd --> WorldsModule
    InstanceEd --> Services
    ModBrowsers --> PlatformAPIs
    MinecraftLaunch --> JavaRuntime
    MinecraftLaunch --> ForgeEngine
    SystemLayer --> MainWin

    classDef ui fill:#7c3aed26,stroke:#a78bfa,stroke-width:1.5px
    classDef core fill:#f74c0026,stroke:#fb923c,stroke-width:1.5px
    classDef api fill:#0ea5e926,stroke:#38bdf8,stroke-width:1.5px
    classDef rt fill:#10b98126,stroke:#34d399,stroke-width:1.5px
    class MainWin,InstanceEd,ModBrowsers,RichText ui
    class InstanceStore,MinecraftLaunch,WorldsModule core
    class PlatformAPIs,Services api
    class JavaRuntime,ForgeEngine,SystemLayer rt
```

### Source Structure (116 Rust Files)

| Directory | Files | Responsibilities |
| :--- | :---: | :--- |
| [`src/`](prism-rust/src/) | 2 | CLI entrypoint ([`main.rs`](prism-rust/src/main.rs)) and centralized endpoints/client IDs ([`build_config.rs`](prism-rust/src/build_config.rs)). |
| [`src/forge/`](prism-rust/src/forge/) | 3 | ForgeWrapper bootstrap, legacy FML staging, and LaunchWrapper tweaker assembly. |
| [`src/instances/`](prism-rust/src/instances/) | 19 | Instance store, INI/config override engine, `mmc-pack.json` components, jar mods, `.pw.toml` resources, `servers.dat` NBT, and modpack import/export (`mrpack`, CurseForge, ATLauncher, FTB, Technic). |
| [`src/java/`](prism-rust/src/java/) | 6 | Java installation detection, version parsing, and Mojang JRE manifest downloader. |
| [`src/minecraft/`](prism-rust/src/minecraft/) | 14 | Manifest & asset/library downloads, launch assembly, custom hooks, legacy LWJGL/applet runner, SRV/SLP server ping, Discord detection flag, and log formatting. |
| [`src/platform/`](prism-rust/src/platform/) | 8 | HTTP API clients and metadata models for Modrinth, CurseForge, ATLauncher, FTB, FTB Legacy, and Technic. |
| [`src/services/`](prism-rust/src/services/) | 5 | Prism Meta v1 client, RSS news feed, `mclo.gs` log upload/redaction, and anonymous Imgur screenshot/album upload. |
| [`src/system/`](prism-rust/src/system/) | 8 | CLI parser, offline auth/UUID helpers, HTTP client config, single-instance IPC (`local_peer`), macOS menu bar hooks, and OS shortcuts. |
| [`src/ui/`](prism-rust/src/ui/) | 49 | All `egui` views, Qt-matched widgets, 16-page `instance_editor/*` tabs, Settings dialog, unified Resource/Modpack browsers, and Markdown/HTML rich-text engine. |
| [`src/worlds/`](prism-rust/src/worlds/) | 2 | Streaming/lossless GZip NBT `level.dat` parser/writer, world rename/copy/zip-install/backup/Trash operations. |

### Built With

| Crate | Role |
| :--- | :--- |
| [`egui`](https://github.com/emilk/egui) / [`eframe`](https://docs.rs/eframe) | GUI framework and native window shell |
| `resvg` + `tiny-skia` | Vector SVG icon & artwork rendering at native DPI scaling |
| `image` + `flate2` + `zip` | Raster image decoding, thumbnail generation, GZip NBT, and archive IO |
| `reqwest` + `tokio` + `hickory-resolver` | Blocking/async HTTP clients and Minecraft DNS `SRV` record resolution |
| `serde` + `serde_json` + `roxmltree` | JSON manifest/config serialization and XML parsing |
| `trash` + `rfd` + `shlex` | Native file dialogs, Trash recovery, and command splitting |
| `muda` (macOS) / `windows` (Windows) | Native platform menus and Windows COM/Shell integration |

## <a id="quality"></a>🧪 Verification & Quality

```bash
# Type-check all binary and test targets with zero compiler warnings
cargo check --manifest-path prism-rust/Cargo.toml --all-targets

# Run unit and offline integration tests (390 passing, 22 ignored)
cargo test --manifest-path prism-rust/Cargo.toml

# Run ignored live-network and fixture integration tests
cargo test --manifest-path prism-rust/Cargo.toml -- --ignored
```

## <a id="license"></a>📜 License, Assets & Attribution

- **Launcher code** is licensed under [GNU GPL v3.0 only](LICENSE). The [upstream notices](prism-rust/UPSTREAM-NOTICES.md) credit Prism Launcher, PolyMC, MultiMC, and other contributors whose material is included.
- **Corresponding source** for each [GitHub Release](https://github.com/Visagan2007/PrismLauncher-Rust/releases) is linked in its release notes, together with the build configuration for that release.
- **Launcher and About artwork** adapts the [Prism Launcher instance icon](https://github.com/PrismLauncher/PrismLauncher/blob/15125f168cb414384e540d6f6370f4868579145a/launcher/resources/multimc/scalable/instances/prismlauncher.svg) by adding a scaled Rust gear. The Prism artwork and this adaptation are distributed under [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/). See the [artwork credits](prism-rust/UPSTREAM-NOTICES.md#launcher-artwork) for the Rust logo credit.
- **Bundled Icon Themes & Artwork Attribution**:
  - The SVGs in `prism-rust/assets/icon-themes/flat/` and `prism-rust/assets/icon-themes/flat_white/` are byte-for-byte copies of the matching `scalable/` entries in the upstream Prism Launcher Qt resource lists at commit `15125f168cb414384e540d6f6370f4868579145a`.
  - `noaccount.png` and `status-running.png` are copied from the same commit's `launcher/resources/multimc/24x24/` fallback theme.
  - The PNGs under `prism-rust/assets/icons/multimc/` come from the `instances/` entries in the same commit's `launcher/resources/multimc/multimc.qrc`, selected at runtime by requested icon size and display scale.

> [!IMPORTANT]
> *Minecraft* is a trademark of Mojang Synergies AB / Microsoft Corporation. Prism Launcher (Rust) is an independent open-source project and is not affiliated with, endorsed by, or associated with Mojang Studios or Microsoft.

<div align="center">

<br>

<img src="prism-rust/assets/docs/divider.svg" alt="" width="100%">

<br>

<a href="#top">↑ Back to top</a>

</div>
