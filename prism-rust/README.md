# Prism Rust

Prism Rust is a pure Rust reimplementation of [Prism Launcher](https://prismlauncher.org/)'s desktop launcher and instance manager. It provides 1:1 visual and functional parity with the official Prism Launcher Qt interface while leveraging Rust's safety, performance, and cross-platform native rendering.

The Qt Designer forms and C++ implementation from the reference Prism Launcher checkout (`15125f168cb414384e540d6f6370f4868579145a`) provide the ground truth for UI layout, action hierarchies, and instance data schemas.

---

## Features & 1:1 UI Parity

### User Interface & Visuals
* **1:1 Qt Form Cloning**: Recreates the Prism Launcher layout including the top main toolbar, grouped instance grid, right-side instance action sidebar, and status footer.
* **Official Vector Artwork**: Embeds 36+ official vector SVG icons from `pe_colored/scalable` and `multimc/scalable/instances/`. Rendered with `resvg` for pixel-perfect sharpness at any display scaling, including Apple Retina and Windows high-DPI displays.
* **Main Toolbar**:
  * **Add Instance** (`new.svg`): Create Vanilla/Fabric/Quilt instances or import Modrinth modpacks and Prism ZIP exports.
  * **Folders** (`viewfolder.svg`): Dropdown quick-access to the Root Launcher Data and Instances directories.
  * **Settings** (`settings.svg`): Multi-page settings dialog covering Launcher behavior, Java runtime selection, and Microsoft accounts.
  * **Manage Accounts** (`accounts.svg`): Add, refresh, and switch active Minecraft Java accounts.
  * **About** (`about.svg`): 3-tab dialog with **About** info, **Credits**, and full **License** terms.
  * **Update** (`checkupdate.svg`): Quick-action launcher update checker.
  * **CAT Mascot**: Official mascot toolbar icon.
* **Instance Management & Actions**:
  * **Launch** (`launch.svg`) & **Kill** (`kill.svg`): Run Minecraft with live game console streaming or terminate a running instance.
  * **Edit...** (`instance-settings.svg`): Multi-tab instance editor (Version component picker, Notes, Mods, Resource Packs, Shader Packs, Worlds, Screenshots).
  * **Rename...** (`rename.svg`) & **Change Group...** (`tag.svg`): Quick inline rename and instance categorization.
  * **Change Icon...**: Interactive Icon Picker with real-time search filter and a 48px grid showcasing official block and mob icons.
  * **Copy Instance...** (`copy.svg`): Copy dialog with granular options (Keep play time, Copy mods, Copy saves, Copy resource packs, Copy shader packs).
  * **Folder** (`viewfolder.svg`): Directly open the selected instance folder in the native file manager.
  * **Export...** (`export.svg`): Export instances to standard Prism-compatible ZIP archives.
  * **Delete** (`delete.svg`): Safe instance removal with undo/restore capability.
  * **Create Shortcut...** (`shortcut.svg`): Generates native desktop shortcuts to launch instances directly.

### Minecraft Engine & Services
* **Version Management**: Mojang version manifest catalog integration with automated downloading and verification of client JARs, libraries, assets, and native binaries.
* **Mod Loaders**: First-class support for Vanilla, Fabric, and Quilt loader installation and version switching.
* **Modrinth Integration**: In-app mod search, version selection, and automatic resolution of required dependencies.
* **Microsoft Authentication**: Device-code flow for Microsoft Xbox Live authentication and Minecraft Java entitlement verification.
* **Game Execution**: Custom Java runtime detection, JVM argument configuration, and real-time process monitoring with color-coded console logs.

---

## Platform Support

Prism Rust compiles natively for **Windows**, **macOS**, and **Linux**.

### Windows
* **Subsystem Integration**: Window subsystem enabled (`windows_subsystem = "windows"` in release builds) to ensure the GUI launches cleanly without a lingering CMD prompt.
* **Native Desktop Shortcuts**: Creates `.cmd` batch shortcuts with `@start` execution.
* **Standalone Windows Bundle**: Run the PowerShell bundling script to create a distributable directory:
  ```powershell
  .\scripts\bundle-windows.ps1
  ```
  The standalone bundle is written to `target\release\bundle\windows\Prism Rust\`, complete with `prism-rust.exe`, application icon (`prism-rust.ico`), and embedded Windows manifest.
* **Data Directory**: `%APPDATA%\PrismRust`

### macOS
* **Native Cocoa Menu Bar**: Automatically integrates with macOS system menus using `muda` ("Prism Rust", "File", "Edit", "View", "Folders", "Accounts", "Help"). In-canvas menu bars are suppressed to follow macOS Human Interface Guidelines.
* **Native Shortcuts**: Creates `.command` executable POSIX shell scripts configured with `0o700` permissions.
* **macOS App Bundle**: Run the shell packaging script on macOS:
  ```sh
  ./scripts/bundle-macos.sh
  ```
  Produces `target/release/bundle/macos/Prism Rust.app` with an iconset generated from `assets/app-icon.svg` (`AppIcon.icns`), high-DPI `Info.plist`, and ad-hoc code signing.
* **Data Directory**: `~/Library/Application Support/PrismRust`

### Linux
* **Desktop Integration**: Creates standard FreeDesktop `.desktop` shortcut specifications.
* **Display Servers**: Native support for both Wayland and X11 via `eframe`.
* **Data Directory**: `$XDG_DATA_HOME/PrismRust` or `~/.local/share/PrismRust`

---

## Getting Started

### Prerequisites
* Rust 1.85+ (2024 edition) with `cargo`
* A valid Java runtime (JRE/JDK 8, 17, or 21 depending on the Minecraft version)

### Build and Run

```sh
# Run debug build
cargo run --locked

# Run with custom launcher data directory
cargo run --locked -- --data-dir /path/to/launcher-data

# Launch a specific instance directly by ID
cargo run --locked -- --launch "Vanilla 1.21.4"
```

### CLI Options

| Flag | Description |
| :--- | :--- |
| `--data-dir <PATH>` | Set the directory used for launcher settings, instances, and accounts. |
| `--launch <INSTANCE_ID>` | Launch the specified instance directly without opening the main window. |
| `--list-versions` | Print available Mojang Minecraft release versions. |
| `--help`, `-h` | Display help and usage information. |
| `--version`, `-V` | Print version information. |

---

## Verification & Testing

```sh
# Run unit and offline integration tests
cargo test --locked

# Run online integration tests (queries Mojang, Fabric, and Quilt APIs)
cargo test --locked -- --ignored

# Run Clippy lints
cargo clippy --all-targets --locked -- -D warnings
```

---

## License & Attribution

* Licensed under **GPL-3.0-only**. See [LICENSE](LICENSE) for full details.
* See [UPSTREAM-NOTICES.md](UPSTREAM-NOTICES.md) for third-party attributions and icon copyrights from the [Prism Launcher](https://prismlauncher.org/) project.
* Prism Rust is an independent community reimplementation and is not officially affiliated with the upstream Prism Launcher project or Mojang Studios.
