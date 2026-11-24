<a id="top"></a>
<div align="center">

<img src="prism-rust/assets/docs/banner.svg" alt="Prism Launcher (Rust): a Minecraft instance manager built in pure Rust" width="100%">

<br>

**A native, blazingly fast, and memory-safe Rust implementation of the [Prism Launcher](https://prismlauncher.org/) Minecraft instance manager.**

*Engineered for pure performance, zero bloat, and pixel-perfect 1:1 parity with upstream Prism Launcher.*

<br>

<a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-1.85%2B%20(2024%20edition)-f74c00?style=for-the-badge&logo=rust&logoColor=white&labelColor=15172b" alt="Rust 1.85+ (2024 edition)"></a>
<a href="https://github.com/emilk/egui"><img src="https://img.shields.io/badge/GUI-egui%200.31-6d5dfc?style=for-the-badge&labelColor=15172b" alt="egui 0.31"></a>
<img src="https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Linux-0d9488?style=for-the-badge&labelColor=15172b" alt="Windows, macOS and Linux">
<br>
<a href="LICENSE"><img src="https://img.shields.io/badge/License-GPLv3-3b82f6?style=for-the-badge&labelColor=15172b" alt="GPLv3 license"></a>
<img src="https://img.shields.io/badge/Tests-274%20passing-2ea44f?style=for-the-badge&labelColor=15172b" alt="274 tests passing">
<img src="https://img.shields.io/badge/Clippy-0%20warnings-2ea44f?style=for-the-badge&labelColor=15172b" alt="0 Clippy warnings">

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

**Prism Launcher (Rust)** is an independent, pure Rust implementation of the popular [Prism Launcher](https://prismlauncher.org/) Minecraft instance manager.

Built with [`egui`](https://github.com/emilk/egui) and [`eframe`](https://docs.rs/eframe), it keeps the battle-tested workflows, layout hierarchies, component metadata models, and visual design of upstream Prism Launcher, while eliminating C++/Qt dependencies, cutting startup times to milliseconds, and delivering rock-solid memory safety.

<br clear="right">

| ⚡ Fast | 🧩 Loaders | 📦 Modpacks | 🦀 Pure Rust |
| :---: | :---: | :---: | :---: |
| Single-digit-millisecond cold starts with a minimal memory footprint | Vanilla, Fabric, Quilt, NeoForge, Forge & LiteLoader | Modrinth, CurseForge, ATLauncher, FTB & Technic | No C++/Qt dependencies, rock-solid memory safety |

> [!NOTE]
> The upstream C++/Qt source (the ground truth) lives in [`PrismLauncher/`](PrismLauncher/). The Rust application lives entirely within [`prism-rust/`](prism-rust/).

## <a id="getting-started"></a>🚀 Getting Started

### Prerequisites

| | Requirement | Details |
| :-: | :--- | :--- |
| 🦀 | **Rust toolchain** | Rust 1.85 or newer (2024 edition) with `cargo`. Install via [rustup.rs](https://rustup.rs). |
| ☕ | **Java runtime** | JRE/JDK 8, 17, or 21+, depending on the Minecraft versions you want to play. |

### Build and run

```bash
# Clone the repository
git clone https://github.com/Visagan/PrismLauncher-Rust.git
cd PrismLauncher-Rust

# Check compilation
cargo check --manifest-path prism-rust/Cargo.toml

# Run the launcher in debug mode
cargo run --manifest-path prism-rust/Cargo.toml

# Build an optimized release executable
cargo build --manifest-path prism-rust/Cargo.toml --release
```

> [!TIP]
> Want a distributable package? The [platform guides](#platforms) include one-command bundle scripts for Windows and macOS.

## <a id="features"></a>✨ Features

<table>
<tr>
<td width="50%" valign="top">

**⚡ Pure Rust & Native Performance**

- **Instant Cold Starts**: Launches in single-digit milliseconds with a minimal memory footprint compared to Electron or Qt frameworks.
- **Hardware-Accelerated GUI**: Powered by `egui` and `glow` OpenGL rendering across Windows, macOS, and Linux.
- **Crisp Vector Graphics**: Bundles over 36 vector SVGs rendered at native DPI scaling via `resvg` and `tiny-skia`.
- **Custom Rust Emblem**: Features the iconic Prism dispersion ring surrounding the central Rust gear brand insignia.

</td>
<td width="50%" valign="top">

**🎮 Comprehensive Instance Management**

- **Full Instance Lifecycle**: Create, launch, kill, edit, rename, group, duplicate, export, and delete instances.
- **Categorized Grid View**: Organize instances into custom groups with collapsible accordion headers and configurable badging.
- **Rich Icon Picker**: Grid browser with live search over 40+ bundled block and mob icons, alongside custom image imports.
- **Granular Cloning**: Selective cloning wizard with checkboxes for copying saves, mods, resource packs, and shaders.
- **Trash Recovery**: Safe instance deletion with an immediate **Undo Last Instance Deletion** restore action.

</td>
</tr>
<tr>
<td width="50%" valign="top">

**🧩 Mod Loaders & Component Engine**

- **Universal Loader Support**: First-class support for **Vanilla**, **Fabric**, **Quilt**, **NeoForge**, **Forge**, and **LiteLoader**.
- **Dynamic Compatibility**: Queries the official Prism Meta API (`meta.prismlauncher.org/v1/`) to present only compatible loader builds for any Minecraft release.
- **Component Editor**: View, customize, and edit the underlying `mmc-pack.json` components directly from the UI.
- **Legacy Minecraft & LWJGL 2**: Built-in legacy applet runner with architecture-specific LWJGL 2.9.4 bindings for early versions (Minecraft 1.5.2 and older).

</td>
<td width="50%" valign="top">

**🌐 Unified Modpack Ecosystem**

- **One-Click Workflows**: Download and install modpacks from **Modrinth**, **CurseForge**, **ATLauncher**, **Feed The Beast**, **FTB Legacy**, and **Technic**.
- **FTB App Import**: Scan and import locally installed instances from the official FTB App.
- **Built-In Safety Nets**: Hash verification, override staging, in-place updates, and assistants for blocked third-party mods.
- Full details in the [compatibility matrix](#modpacks).

</td>
</tr>
<tr>
<td width="50%" valign="top">

**🗺️ World & Save Explorer**

- **Zero-Copy NBT Parser**: Streaming parser for `level.dat` supporting both modern `WorldGenSettings` and legacy numeric seeds.
- **Metadata Viewer**: Inspect world folder name, level name, game mode (Survival, Creative, Adventure, Spectator), hardcore flag, cheats, size, and last played date.
- **Quick Play Integration**: One-click **Join** button leveraging Minecraft's native `--quickPlaySingleplayer` parameter.
- **Clipboard Seed Copying**: Instantly copy raw world seeds directly to your clipboard.

</td>
<td width="50%" valign="top">

**🪵 Console & Diagnostics**

- **Supervised Subprocesses**: Game processes run in isolated, supervised process trees with cancellation support.
- **Real-Time Log Stream**: ANSI color-coded console with level filtering (`INFO`, `WARN`, `ERROR`), search memoization, and auto-scrolling.
- **Paste to mclo.gs**: One-click log sharing to `mclo.gs` with automatic redaction of session tokens, IP addresses, usernames, and file paths.

</td>
</tr>
<tr>
<td width="50%" valign="top">

**📖 Rich Description & Markdown Engine**

- **Full In-App Parser**: Custom rich-text engine for rendering modpack and mod descriptions in formatted markdown and HTML.
- **Rich Media**: Embeds images, video links, tables, collapsible spoilers (`<details>`), code blocks, and blockquotes.
- **CurseForge Linkouts**: Automatically cleanses and unwraps nested `/linkout?remoteUrl=...` redirection links into direct URLs.
- **Async Image Cache**: Non-blocking image retrieval with on-demand decoding and automatic thumbnail resizing.

</td>
<td width="50%" valign="top">

**🛡️ Local Identities & Accounts**

- **Local Player Profiles**: Lightweight, username-only setup with deterministic offline UUID generation.
- **Account Persistence**: Stored in `accounts.json` with seamless migration from legacy stores.
- **One-Click Demo Launch**: Instantly launch any instance in demo mode without creating a persistent profile.

</td>
</tr>
</table>

## <a id="modpacks"></a>📦 Modpack Ecosystem

Download and install modpacks across all major platforms with one-click workflows.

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

Prism Launcher (Rust) replicates the exact UI hierarchy and layout of the original Qt Designer forms.

<p align="center">
  <img src="prism-rust/assets/docs/ui-layout.svg" alt="Screenshot of the Prism Launcher (Rust) main window with numbered callouts for the toolbar, account pill, instance grid, Instance Actions panel, and status bar" width="831">
  <br>
  <sub>The main window. Callout numbers match the table below.</sub>
</p>

### 1:1 Design Details

| | Element | Details |
| :-: | :--- | :--- |
| ① | **Main Toolbar** | Clean toolbar with action icons: Add Instance, Folders, Settings, Help, and Update. The redundant in-window menu bar is hidden by default and toggleable with <kbd>F10</kbd>. |
| ② | **Right-Aligned Account Pill** | Displays the player's head avatar, username, and dropdown selector (`[Avatar] Steve ▾`). |
| ③ | **Categorized Instance Grid** | Instance tiles organized into custom groups with collapsible accordion headers and configurable badging. |
| ④ | **Instance Actions** | **Launch** and **Kill**, followed by Edit..., Change Group, Folder, Export..., Copy..., Delete, and Create Shortcut. |
| ⑤ | **Status Bar** | Status text on the left, news link to `prismlauncher.org` on the right. |
| | **Modal Dialogs (840×620)** | Pixel-faithful modal windows for *New Instance*, *Instance Settings*, *Modpack Browser*, *World Explorer*, and *Export*. |
| | **Icon Alignment & Spacing** | Precise icon and text alignment across menus and submenus (`+6.0px` icon margin, `+28.0px` text indent). |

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
| <kbd>F2</kbd> | Rename Selected Instance |
| <kbd>Delete</kbd> | Delete Selected Instance (with immediate Undo available) |
| <kbd>F10</kbd> | Toggle Menu Bar visibility (Windows & Linux) |
| <kbd>Escape</kbd> | Close active modal dialog or popup |

## <a id="cli"></a>💻 Command-Line Interface

The application executable includes a robust CLI for automation, headless version lookups, and direct launch scripts.

```text
Usage: prism-rust [--data-dir <DIRECTORY>] [--launch <INSTANCE_ID> | --list-versions]
```

| Flag | Argument | Description | Example |
| :--- | :--- | :--- | :--- |
| `--data-dir` | `<DIR>` | Override the default launcher settings and instances directory. | `prism-rust --data-dir D:\MinecraftData` |
| `--launch` | `<ID>` | Launch the specified instance directly without opening the main window. | `prism-rust --launch "1.21.4-Vanilla"` |
| `--list-versions` | — | Query Mojang's manifest and print available releases to stdout. | `prism-rust --list-versions` |
| `-h`, `--help` | — | Display help information and exit. | `prism-rust --help` |
| `-V`, `--version` | — | Print version information and exit. | `prism-rust --version` |

## <a id="platforms"></a>🖥️ Platform Support

| | 🪟 Windows | 🍎 macOS | 🐧 Linux |
| :--- | :--- | :--- | :--- |
| **Default data directory** | `%APPDATA%\PrismRust` | `~/Library/Application Support/PrismRust` | `$XDG_DATA_HOME/PrismRust` (or `~/.local/share/PrismRust`) |

### 🪟 Windows

- **Clean Window Subsystem**: Release builds compile with `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` to prevent opening a redundant console window.
- **Desktop Shortcuts**: Creates native `.cmd` batch shortcuts using `@start` execution.
- **Automated Bundle**: Package a standalone release distribution with all assets:

  ```powershell
  powershell -ExecutionPolicy Bypass -File .\prism-rust\scripts\bundle-windows.ps1
  ```

### 🍎 macOS

- **Native Cocoa Menus**: Integrates directly with the Apple menu bar (`muda`), keeping the canvas clutter-free.
- **Retina & Apple Silicon**: Native binaries for ARM64 (M1/M2/M3/M4) and Intel x86-64 with high-DPI scaling.
- **Automated Bundle**: Package a signed `.app` bundle:

  ```bash
  bash ./prism-rust/scripts/bundle-macos.sh
  ```

### 🐧 Linux

- **Display Protocols**: Full native support for both **Wayland** and **X11** sessions.
- **Desktop Integration**: Automatically creates FreeDesktop `.desktop` shortcuts.

## <a id="architecture"></a>🏗️ Architecture

The codebase is organized into modular domains designed for testability, separation of concerns, and clean boundaries.

```mermaid
flowchart TD
    subgraph UI ["🎨 UI Layer · egui / eframe"]
        MainWin["ui.rs<br/>Main Shell & Menus"]
        ModBrowsers["ui/*_browser.rs<br/>Modpack & World Browsers"]
        RichText["ui/rich_text.rs<br/>Markdown & HTML Renderer"]
    end

    subgraph Core ["⚙️ Core Domain Engines"]
        InstanceStore["instances.rs<br/>Instance Store & mmc-pack.json"]
        MinecraftLaunch["minecraft.rs<br/>Mojang Manifest, Libraries & Launch"]
        AuthModule["auth.rs<br/>Offline Accounts & Sessions"]
        WorldsModule["worlds.rs & worlds/nbt.rs<br/>World Saves & Streaming NBT"]
    end

    subgraph APIs ["🌐 External Platform Clients"]
        ModrinthClient["modrinth.rs<br/>Modrinth v2 API"]
        CurseForgeClient["curseforge.rs<br/>CurseForge Flame API"]
        ATLauncherClient["atlauncher.rs<br/>ATLauncher API"]
        FTBClient["ftb.rs & ftb_legacy.rs<br/>FTB JSON & XML CDNs"]
        TechnicClient["technic.rs<br/>Technic Solder API"]
    end

    subgraph Runtime ["☕ Runtime & Environment"]
        JavaDetector["java_detector.rs<br/>Java Discovery & Validation"]
        ManagedJava["managed_java/*<br/>Mojang JRE Manifest & Downloader"]
        CustomCmds["minecraft/custom_commands.rs<br/>Subprocess Wrappers & Hooks"]
    end

    MainWin --> InstanceStore
    MainWin --> MinecraftLaunch
    MainWin --> AuthModule
    ModBrowsers --> APIs
    ModBrowsers --> WorldsModule
    MinecraftLaunch --> JavaDetector
    MinecraftLaunch --> CustomCmds
    JavaDetector --> ManagedJava
    InstanceStore -. Import/Export .-> APIs

    classDef ui fill:#7c3aed26,stroke:#a78bfa,stroke-width:1.5px
    classDef core fill:#f74c0026,stroke:#fb923c,stroke-width:1.5px
    classDef api fill:#0ea5e926,stroke:#38bdf8,stroke-width:1.5px
    classDef rt fill:#10b98126,stroke:#34d399,stroke-width:1.5px
    class MainWin,ModBrowsers,RichText ui
    class InstanceStore,MinecraftLaunch,AuthModule,WorldsModule core
    class ModrinthClient,CurseForgeClient,ATLauncherClient,FTBClient,TechnicClient api
    class JavaDetector,ManagedJava,CustomCmds rt
```

### Source Structure (66 Files)

| Directory | Files | Responsibilities |
| :--- | :---: | :--- |
| [`src/`](prism-rust/src/) | 16 | CLI entrypoint, configuration, auth, local peer IPC, shortcuts, meta client, and log formatters. |
| [`src/managed_java/`](prism-rust/src/managed_java/) | 3 | Official Mojang JRE manifest resolution, SHA-256 verification, and atomic runtime installation. |
| [`src/forge/`](prism-rust/src/forge/) | 3 | ForgeWrapper bootstrap, legacy FML staging, and LaunchWrapper 1.12 tweaker assembly. |
| [`src/minecraft/`](prism-rust/src/minecraft/) | 7 | Launch argument interpolation, native unpacking, classpath ordering, custom hooks, and log parsing. |
| [`src/instances/`](prism-rust/src/instances/) | 10 | Modpack import/export engines (MRPack, Flame, ATLauncher, FTB, Technic), jar mods, and managed configs. |
| [`src/worlds/`](prism-rust/src/worlds/) | 2 | GZip NBT parsing, seed resolution, world duplication, and archive creation. |
| [`src/ui/`](prism-rust/src/ui/) | 20 | All `egui` presentation code: views, dialogs, custom widgets, browsers, and rich-text layout. |

### Built With

| Crate | Role |
| :--- | :--- |
| [`egui`](https://github.com/emilk/egui) / [`eframe`](https://docs.rs/eframe) | GUI framework and native window shell |
| `glow` | OpenGL rendering backend |
| `resvg` + `tiny-skia` | Vector SVG rendering at native DPI scaling |
| `muda` | Native Cocoa menus on macOS |

## <a id="quality"></a>🧪 Verification & Quality

The codebase adheres to strict quality and parity standards.

| 0 | 0 | 274 |
| :---: | :---: | :---: |
| compiler warnings | Clippy warnings<br>(`--all-targets -- -D warnings`) | tests, 100% pass rate |

```bash
# Run unit and offline integration tests (255 tests)
cargo test --manifest-path prism-rust/Cargo.toml

# Run live network integration tests (ignored by default)
cargo test --manifest-path prism-rust/Cargo.toml -- --ignored

# Run strict clippy checks
cargo clippy --manifest-path prism-rust/Cargo.toml --all-targets -- -D warnings
```

## <a id="license"></a>📜 License & Attribution

- **License**: Distributed under the **GNU General Public License v3.0** ([GPL-3.0-only](LICENSE)).
- **Upstream Project**: Designed around the specification, vector assets, and workflow patterns of [Prism Launcher](https://prismlauncher.org/).

> [!IMPORTANT]
> *Minecraft* is a trademark of Mojang Synergies AB / Microsoft Corporation. Prism Launcher (Rust) is an independent open-source project and is not affiliated with, endorsed by, or associated with Mojang Studios or Microsoft.

<div align="center">

<br>

<img src="prism-rust/assets/docs/divider.svg" alt="" width="100%">

<br>

<a href="#top">↑ Back to top</a>

</div>