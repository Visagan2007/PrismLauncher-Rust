<a id="top"></a>
<div align="center">

<img src="assets/docs/banner.svg" alt="Prism Launcher (Rust): a Minecraft instance manager built in pure Rust" width="100%">

<br>

**Prism Launcher (Rust) is an independent Rust implementation of the [Prism Launcher](https://prismlauncher.org/) Minecraft instance manager.**

This project has no affiliation with or endorsement from the upstream Prism Launcher project.

*The goal is 1:1 visual and functional parity with upstream Prism Launcher.*

<br>

<a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Rust-2024%20edition-f74c00?style=for-the-badge&logo=rust&logoColor=white&labelColor=15172b" alt="Rust 2024 edition"></a>
<a href="https://github.com/emilk/egui"><img src="https://img.shields.io/badge/GUI-egui%200.31-6d5dfc?style=for-the-badge&labelColor=15172b" alt="egui 0.31"></a>
<img src="https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Linux-0d9488?style=for-the-badge&labelColor=15172b" alt="Windows, macOS and Linux">
<br>
<a href="LICENSE"><img src="https://img.shields.io/badge/License-GPLv3-3b82f6?style=for-the-badge&labelColor=15172b" alt="GPLv3 license"></a>

<p><img src="assets/docs/divider.svg" alt="" width="100%"></p>

<p><a href="https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest"><img src="assets/docs/download-button.svg" alt="Download Prism Rust (Latest Release)"></a></p>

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

<img align="right" src="assets/app-icon.svg" alt="Prism Launcher (Rust) icon" width="128" height="128">

Built with [`egui`](https://github.com/emilk/egui) and [`eframe`](https://docs.rs/eframe), the Rust launcher follows upstream Prism Launcher’s workflows, layout, and component metadata formats.

<br clear="right">

| 🗂️ Instances | 🧩 Loaders | 📦 Modpacks | 👤 Accounts |
| :---: | :---: | :---: | :---: |
| Separate game files and settings for each instance | Vanilla, Fabric, Quilt, NeoForge, Forge & LiteLoader | Modrinth, CurseForge, ATLauncher, FTB & Technic | Microsoft sign-in, offline profiles, and skins |

> [!NOTE]
> Run Cargo from the repository root. Contributors can use a local `PrismLauncher/` checkout as the C++/Qt reference for parity.

## <a id="getting-started"></a>🚀 Getting Started

### Download

GitHub releases contain standalone executables for Windows, macOS, and Linux on x86-64 and ARM64. Use `chmod +x` before running a downloaded macOS or Linux executable. For releases after v0.6.1, the release workflow also builds Windows installers and portable ZIPs, macOS app ZIPs and disk images, and Linux portable tarballs, Debian packages, AppImages and zsync files. [GitHub Releases](https://github.com/Visagan2007/PrismLauncher-Rust/releases)

### Prerequisites

| | Requirement | Details |
| :-: | :--- | :--- |
| 🦀 | **Rust toolchain** | Use stable Rust with `cargo` to build from source. [Install Rust](https://rustup.rs) |
| ☕ | **Java runtime** | Use the Java version required by your Minecraft instance. The launcher detects installed Java runtimes and can download Mojang runtimes on Windows x86-64. |

### Build and run

```bash
# Run the launcher in debug mode
cargo run --locked

# Build an optimized release executable using the locked dependencies
cargo build --release --locked
```

The release executable is `target/release/PrismLauncher-Rust` with an `.exe` suffix on Windows. For Linux build dependencies and local bundle scripts, see [Platform Support](#platforms).

### Sign in

Open **Settings → Accounts → Add Microsoft** to sign in through your browser or use the QR code and device code shown in the launcher. Once signed in, use **Manage Skins** to view or change your Minecraft skin. **Add Offline** creates a local profile for offline play.

### Legacy Minecraft applets

The launcher hosts legacy Minecraft applets using the selected Java runtime. Choose an applet-compatible Java runtime that matches the launcher's architecture.

### Optional service credentials

- **CurseForge** requires an approved API key. Enter it under **Settings → Services → API Keys → CurseForge** or set `PRISM_CURSEFORGE_API_KEY` before starting the launcher. Use **Test CurseForge Key** to verify modpack search access. [How to apply for a key](https://support.curseforge.com/support/solutions/articles/9000208346-about-the-curseforge-api-and-how-to-apply-for-a-key)
- **Imgur** screenshot uploads require your own app’s client ID. Set `PRISM_IMGUR_CLIENT_ID` before starting the launcher.
- **Microsoft Authentication** supports an optional OAuth client ID override under **Settings → Services → API Keys → Microsoft Authentication** or through `PRISM_MSA_CLIENT_ID`.

## <a id="features"></a>✨ Features

<table>
<tr>
<td width="50%" valign="top">

**⚙️ Desktop Launcher**

- **Hardware-Accelerated GUI**: Powered by `egui` and `glow` OpenGL rendering across Windows, macOS, and Linux.
- **Appearance** supports built-in and custom widget and icon themes, with scalable SVG icons rendered via `resvg` and `tiny-skia`.
- **Single-Instance IPC**: Forwards archive imports and `--show` / launch intents to an already-running launcher process via `local_peer`.
- **Launcher Updates** checks for new GitHub releases in the background on each launch when automatic checks are enabled. It can verify the executable’s SHA-256 checksum and restart into the update on supported standalone installations.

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

**🛠️ 16-Page Edit Instance**

- **Full Dialog Architecture**: Sidebar and page container hosting **Log**, **Version**, **Managed Pack**, **Mods**, **Core Mods**, **Nil Mods**, **Resource Packs**, **Data Packs**, **Texture Packs**, **Shader Packs**, **Notes**, **Worlds**, **Servers**, **Screenshots**, **Settings**, and **Other Logs**.
- **External Resources & In-App Browser**: Unified Modrinth & CurseForge resource search/download modal, `.index/*.pw.toml` Packwiz metadata, Modrinth dependency lookup, batch hash/version update checker, version switcher, and 6-format mod list exporter.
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

**👤 Accounts & Skins**

- **Microsoft accounts** support browser and device-code sign-in, saved sessions, and Minecraft profile setup for eligible accounts.
- **Offline launch** can use a saved offline account or a temporary name-based identity. Instances can select a saved account or use the launcher’s default account.
- **Demo launches** are available for Minecraft versions that support demo mode.

</td>
</tr>
</table>

## <a id="modpacks"></a>📦 Modpack Ecosystem

Download and install modpacks across major providers with built-in verification and in-app browsing.

| Provider | Format | Search & Browse | Client Overrides | In-Place Updates | Blocked Mods Flow |
| :--- | :--- | :---: | :---: | :---: | :---: |
| **Modrinth** | `.mrpack` | ✅ | ✅ | ✅ | Optional Approvals |
| **CurseForge** | `.zip` (Flame) | ✅ | ✅ | ✅ | ✅ (Browser Assistant) |
| **ATLauncher** | Manifest API | ✅ | ✅ | — | ✅ (Folder Watcher) |
| **FTB** | JSON API | ✅ | ✅ | — | ✅ |
| **FTB Legacy** | XML CDN | ✅ | ✅ | — | Private Codes |
| **Technic** | Solder / Zip | ✅ | ✅ | — | MD5 Checked |
| **Prism / MultiMC** | `.zip` | Export / Import | ✅ | — | Full Backup |

<details>
<summary><b>What each integration supports</b></summary>

<br>

- **Modrinth (`.mrpack`)**: In-app search, version selection, hash verification, client overrides, and in-place updates.
- **CurseForge (`manifest.json`)** supports in-place updates, automated override staging, and a browser assistant for blocked third-party mods.
- **ATLauncher**: Full catalog view, optional mod selection, share-code import, and manual file verification.
- **Feed The Beast (FTB)**: Modern public FTB API manifest parsing and square artwork rendering.
- **FTB Legacy**: Support for classic FTB XML CDN modpacks and private pack codes.
- **Technic**: Solder API integration and standalone zip archives with MD5 integrity validation.
- **FTB App Import**: Scan and import locally installed instances from the official FTB App.

</details>

The launcher supports CurseForge-format import and export, along with in-place updates for managed CurseForge packs. Windows is the primary test platform. The [parity backlog](docs/prism-upstream-parity-backlog.md) tracks remaining native UI, live-service, and platform verification.

## <a id="ui"></a>🎨 UI Parity

The main window, Settings dialog, New Instance wizard, and 16-page Edit Instance window follow the hierarchy and layout of the upstream Qt Designer forms.

<p align="center">
  <img src="assets/docs/ui-layout.svg" alt="Screenshot of the Prism Launcher (Rust) main window with numbered callouts for the toolbar, account pill, instance grid, Instance Actions panel, and status bar" width="831">
  <br>
  <sub>The main window. Callout numbers match the table below.</sub>
</p>

### Launcher Layout

| | Element | Details |
| :-: | :--- | :--- |
| ① | **Main Toolbar** | Clean toolbar with action icons: Add Instance, Folders, Settings, Help, and Update. The in-window menu bar is toggleable with <kbd>F10</kbd>. |
| ② | **Right-Aligned Account Pill** | Displays the player's head avatar, username, and dropdown selector. |
| ③ | **Categorized Instance Grid** | Instance tiles organized into custom groups with collapsible accordion headers and status/crash badges. |
| ④ | **Instance Actions** | **Launch**, **Kill**, **Edit...**, **Rename**, **Change Icon...**, **Change Group...**, **Folder**, **Export...**, **Copy...**, **Delete**, and **Create Shortcut**. |
| ⑤ | **Status Bar and News Toolbar** | Status text and runtime summary, plus headlines and links from the Rust project's GitHub releases. |
| | **Edit Instance Dialog** | 16 upstream pages (`Log`, `Version`, `Managed Pack`, `Mods`, `Core Mods`, `Nil Mods`, `Resource Packs`, `Data Packs`, `Texture Packs`, `Shader Packs`, `Notes`, `Worlds`, `Servers`, `Screenshots`, `Settings`, `Other Logs`) with egui counterparts for the upstream toolbar, tables, info panels, and group boxes. |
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
| Status: Ready                                                      Release headline | More News |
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

Use `--dir <directory>` or set `PRISM_RUST_DIR` to choose where the launcher stores instances, accounts, and settings. On Windows and Linux, place a `UserData/` directory next to a standalone executable to keep that data portable, or place an empty `portable.txt` there to use the executable’s directory. Packages with a `bin/` directory can place either at the package root. If the platform data directory is unavailable, the launcher uses `PrismRust/` under the working directory.

### 🪟 Windows

- **Clean Window Subsystem**: Release builds compile with `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` to prevent opening a redundant console window.
- **Desktop Shortcuts**: Creates native Windows `.lnk` shortcuts with the selected instance icon and launch options.
- **Automated Bundle**: Package a standalone release distribution with executable, legal notices, and assets:

  ```powershell
  powershell -ExecutionPolicy Bypass -File .\scripts\bundle-windows.ps1
  ```

### 🍎 macOS

- **Native Cocoa Menus**: Integrates directly with the Apple menu bar (`muda`), keeping the canvas clutter-free.
- **Retina & Apple Silicon**: Native binaries for ARM64 and Intel x86-64 with high-DPI scaling.
- Use the bundle script to package a local `.app`. To update it, rebuild the bundle from the new release’s source.

  ```bash
  bash ./scripts/bundle-macos.sh
  ```

### 🐧 Linux

- **Display Protocols**: Native support for both **Wayland** and **X11** sessions via `eframe`/`glow`.
- **Desktop Integration**: Creates FreeDesktop `.desktop` shortcuts and integrates Trash support via Freedesktop standards.

The current release workflow targets glibc 2.39 on x86-64 and ARM64. The published v0.5.3 x86-64 binary requires glibc 2.43. On Ubuntu 24.04, X11 sessions need `libxkbcommon-x11-0` for keyboard input. [v0.5.3 release](https://github.com/Visagan2007/PrismLauncher-Rust/releases/tag/v0.5.3)

On Ubuntu, install the system packages used by the release workflow before building from source.

```bash
sudo apt-get install binutils pkg-config libx11-dev libxi-dev libxcursor-dev \
  libxrandr-dev libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libgl1-mesa-dev
```

For a native installation from a locally built executable, stage the application, desktop entry, MIME metadata, icons, man page, and notices with the installation script. An empty final argument installs directly in the selected prefix. Use a staging directory when building distro packages.

```bash
version=$(python3 -c "import tomllib; print(tomllib.load(open('Cargo.toml', 'rb'))['package']['version'])")
sh scripts/install-linux.sh target/release/PrismLauncher-Rust "$version" /usr ./staged
```

The portable tarball contains a `bin/prism-rust` executable and an empty `portable.txt`, so its data stays inside the extracted directory. AppImages use the usual Linux data directory, with optional portable data next to the AppImage. Debian packages register the launcher with standard desktop and MIME databases.

To build and smoke-test the distributable packages on a native Ubuntu 24.04 host, install `appstream`, `desktop-file-utils`, `shared-mime-info`, `zsync`, and `squashfs-tools`, then run:

```bash
bash scripts/package-linux.sh target/release/PrismLauncher-Rust "$version" dist "$(uname -m)"
bash scripts/smoke-linux-package.sh dist "$version" "$(uname -m)"
```

The Nix flake defines packages for x86-64 and ARM64 Linux. Use `nix build .#prism-launcher-rust` from a checkout containing the packaging files.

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
        Services["services/*<br/>Metadata, News, Sharing & Release Updates"]
    end

    subgraph Runtime ["☕ Runtime, Java & System"]
        JavaRuntime["java/*<br/>Detection, Versions & Managed JRE"]
        ForgeEngine["forge/*<br/>ForgeWrapper, Legacy FML & Tweakers"]
        SystemLayer["system/*<br/>CLI, Microsoft Auth, IPC & Update Installation"]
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

### Source Structure

| Directory | Responsibilities |
| :--- | :--- |
| [`src/`](src/) | Launcher entry point and shared build configuration. |
| [`src/forge/`](src/forge/) | ForgeWrapper bootstrap, legacy FML staging, and LaunchWrapper tweaker assembly. |
| [`src/instances/`](src/instances/) | Instance storage, settings overrides, components, resources, `servers.dat`, and modpack import and export. |
| [`src/java/`](src/java/) | Java detection, version parsing, and Mojang runtime downloads. |
| [`src/minecraft/`](src/minecraft/) | Game files, launch commands, process supervision, legacy launching, and server pings. |
| [`src/platform/`](src/platform/) | Mod and modpack provider clients. |
| [`src/services/`](src/services/) | Prism metadata, news, log and screenshot sharing, and update downloads. |
| [`src/skins/`](src/skins/) | Minecraft profiles, skin imports, previews, and requests. |
| [`src/system/`](src/system/) | CLI, Microsoft authentication, account storage, HTTP, single-instance IPC, shortcuts, and update installation. |
| [`src/ui/`](src/ui/) | `egui` views, dialogs, themes, and the Markdown and HTML renderer. |
| [`src/worlds/`](src/worlds/) | World NBT parsing, import, copy, rename, backup, and Trash integration. |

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
# Type-check the launcher and its tests
cargo check --all-targets --locked

# Run the default test suite
cargo test --locked

# Run ignored tests, including live-network and fixture tests
cargo test --locked -- --ignored
```

## <a id="license"></a>📜 License, Assets & Attribution

- **Launcher code** is licensed under [GNU GPL v3.0 only](LICENSE). The [upstream notices](UPSTREAM-NOTICES.md) credit Prism Launcher, PolyMC, MultiMC, and other contributors whose material is included.
- **Corresponding source** for each [GitHub Release](https://github.com/Visagan2007/PrismLauncher-Rust/releases) is linked in its release notes, together with the build configuration for that release.
- **Launcher and About artwork** adapts the [Prism Launcher instance icon](https://github.com/PrismLauncher/PrismLauncher/blob/15125f168cb414384e540d6f6370f4868579145a/launcher/resources/multimc/scalable/instances/prismlauncher.svg) by adding a scaled Rust gear. The Prism artwork and this adaptation are distributed under [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/). See the [artwork credits](UPSTREAM-NOTICES.md#launcher-artwork) for the Rust logo credit.
- **Bundled icon themes and instance artwork** include resources from upstream Prism Launcher. The `flat` and `flat_white` SVGs and the instance PNGs under `assets/icons/multimc/` come from the Qt resource lists at commit `15125f168cb414384e540d6f6370f4868579145a`. See the [upstream notices](UPSTREAM-NOTICES.md) for theme credits.

> [!IMPORTANT]
> *Minecraft* is a trademark of Mojang Synergies AB / Microsoft Corporation. Prism Launcher (Rust) is an independent open-source project and is not affiliated with, endorsed by, or associated with Mojang Studios or Microsoft.

<div align="center">

<br>

<img src="assets/docs/divider.svg" alt="" width="100%">

<br>

<a href="#top">↑ Back to top</a>

</div>
