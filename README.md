# Prism Launcher (Rust)

<p align="center">
  <a name="top"></a><a name="overview"></a>
  <img src="assets/docs/banner.svg" width="100%" alt="Prism Launcher (Rust) — a Minecraft instance manager built in pure Rust">
</p>

<p align="center">
  <strong>Try a new modpack without changing your survival world.</strong><br>
  Each Minecraft: Java Edition instance has its own game version, mods, saves and settings.
</p>

<p align="center">
  <a href="https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest"><img src="assets/docs/download-button.svg" alt="Download Prism Rust from the latest GitHub release" width="212"></a>
</p>

<p align="center">
  <a href="https://rustyard.store/apps/prism-launcher-rust/"><img src="https://rustyard.store/badge.svg" alt="Listed on Rustyard" width="155"></a>
</p>

<p align="center">
  <a href="https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest"><img src="https://img.shields.io/github/v/release/Visagan2007/PrismLauncher-Rust?style=flat-square&amp;logo=github&amp;label=Release" alt="Latest release"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-2024-CE422B?style=flat-square&amp;logo=rust&amp;logoColor=white" alt="Rust 2024"></a>
  <a href="https://github.com/emilk/egui"><img src="https://img.shields.io/badge/GUI-egui%20%2B%20eframe-5B8DEF?style=flat-square" alt="egui and eframe"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0--only-238636?style=flat-square" alt="GPL-3.0-only"></a>
  <a href="https://github.com/Visagan2007/PrismLauncher-Rust/actions/workflows/release.yml"><img src="https://img.shields.io/badge/Build-GitHub%20Actions-2088FF?style=flat-square&amp;logo=githubactions&amp;logoColor=white" alt="GitHub Actions builds"></a>
</p>

<p align="center">
  <a href="#download"><img src="https://img.shields.io/badge/Windows-x64%20%7C%20ARM64-0078D4?style=flat-square" alt="Windows x64 and ARM64"></a>
  <a href="#download"><img src="https://img.shields.io/badge/macOS-Intel%20%7C%20Apple%20Silicon-555555?style=flat-square&amp;logo=apple&amp;logoColor=white" alt="macOS Intel and Apple Silicon"></a>
  <a href="#download"><img src="https://img.shields.io/badge/Linux-x64%20%7C%20ARM64-E5A50A?style=flat-square&amp;logo=linux&amp;logoColor=black" alt="Linux x64 and ARM64"></a>
  <a href="#modpacks"><img src="https://img.shields.io/badge/Modrinth-Integrated-1BD96A?style=flat-square&amp;logo=modrinth&amp;logoColor=white" alt="Modrinth integration"></a>
  <a href="#modpacks"><img src="https://img.shields.io/badge/CurseForge-Integrated-F16436?style=flat-square&amp;logo=curseforge&amp;logoColor=white" alt="CurseForge integration"></a>
</p>

<p align="center">
  <a href="#download"><strong>Choose a build</strong></a> &nbsp;·&nbsp;
  <a href="#getting-started">First launch</a> &nbsp;·&nbsp;
  <a href="#modpacks">Modpacks</a> &nbsp;·&nbsp;
  <a href="#shortcuts">Shortcuts</a> &nbsp;·&nbsp;
  <a href="#cli">CLI</a> &nbsp;·&nbsp;
  <a href="#build-and-run">Build&nbsp;guide</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/docs/launcher-dark.png">
    <img src="assets/docs/launcher-light.png" width="100%" alt="Prism Launcher (Rust) showing 15 sample instances in Singleplayer, With friends and Workshop. Cedar Vale is selected, with Launch, Edit and Copy on the right.">
  </picture>
  <br>
  <em>Windows preview</em> · <a href="assets/docs/launcher-light.png">Bright</a> / <a href="assets/docs/launcher-dark.png">Dark</a>
</p>

**Prism Launcher (Rust)** is an independent implementation of [Prism Launcher](https://prismlauncher.org/) built with Rust, `egui` and `eframe`. It aims for 1:1 visual and functional parity with the upstream launcher. This project has no affiliation with or endorsement from the upstream team. [See what has been verified](docs/prism-upstream-parity-backlog.md).

The launcher manages Minecraft: Java Edition. Windows is the primary test platform, with macOS and Linux verification documented by feature in the parity audit.

## Available on Rustyard

Prism Launcher (Rust) is proudly listed on **[Rustyard](https://rustyard.store/)**, a community-driven platform dedicated to discovering and installing applications built with Rust.

A huge thank you to the Rustyard maintainers and contributors for their thoughtful review, valuable feedback, and continued efforts to support the open-source Rust ecosystem. Their work makes it easier for independent developers to share their projects and for users to discover Rust-powered alternatives.

You can discover and install Prism Launcher (Rust) directly through Rustyard.

[**Discover and install Prism Launcher (Rust) on Rustyard →**](https://rustyard.store/apps/prism-launcher-rust/)

## Download

Choose **x64** (`x86_64`) for Intel or AMD processors and **ARM64** (`aarch64`) for Apple Silicon or other 64-bit Arm devices. These links download files from the [latest release][latest].

| OS | Download | Also available |
| --- | --- | --- |
| **Windows** | Installer · [x64][win-x64] / [ARM64][win-arm] | Portable ZIP · [x64][win-portable-x64] / [ARM64][win-portable-arm] |
| **macOS** | DMG · [Intel][mac-x64] / [Apple Silicon][mac-arm] | App ZIP · [Intel][mac-zip-x64] / [Apple Silicon][mac-zip-arm] |
| **Linux** | AppImage · [x64][linux-x64] / [ARM64][linux-arm] | Debian · [x64][deb-x64] / [ARM64][deb-arm] |

- **Windows** — Run the installer or extract the entire portable ZIP to a writable folder before opening the launcher.
- **macOS** — Open the disk image and drag the app to **Applications**, or unzip the app bundle.
- **Linux** — Make the AppImage executable with `chmod +x` followed by its filename, then open it. The `.deb` package adds a desktop entry on Debian and Ubuntu.

<details>
<summary><strong>Linux portable archives, standalone executables and checksums</strong></summary>

The Linux portable archive ([x64][tar-x64] · [ARM64][tar-arm]) keeps launcher data inside the extracted directory. Start it with `./bin/prism-rust` from that directory. An AppImage normally uses your [platform data folder](#platforms). Its `.zsync` file contains update metadata.

[All releases][releases] also list standalone executables named `PrismLauncher-Rust-<os>-<arch>` with an additional `.exe` on Windows. On macOS and Linux, give the downloaded executable permission to run. The current release workflow builds Linux packages on Ubuntu 22.04 (glibc 2.35); older releases may require a newer distribution. For standalone executables and portable archives on X11, install `libxkbcommon-x11-0` for keyboard input. The AppImage bundles these keyboard libraries. Versioned AppImages use `PrismLauncher-Rust-<version>-<arch>.AppImage`; the existing download links continue to use the compatible unversioned filenames.

To check a download, compare its SHA-256 digest with the entry for that exact filename in [SHA256SUMS.txt][checksums] from the same release. For example, in PowerShell on Windows x64, run the following from your download directory.

```powershell
Get-FileHash .\PrismLauncher-Rust-windows-x86_64-setup.exe -Algorithm SHA256
```

</details>

## <a name="getting-started"></a><img src="assets/icons/grass.svg" width="26" alt=""> First launch

**Moving from another launcher?** On a fresh start in the default data folder, Prism Rust can offer to copy an existing Prism Launcher, PolyMC or MultiMC profile. Review the source and destination before copying instances, settings, compatible accounts and downloaded game files. To bring over just one pack, use [Import](#modpacks).

1. **Set up Java.** In **Prism Launcher Quick Setup**, choose your language and memory settings. Enable **Auto-detect Java version** and, where available, **Auto-download Mojang Java**. Then choose your appearance.
2. **Choose an account.** Select **Add Microsoft account** and follow the browser or device-code prompts. For a local profile, choose **Add Offline account**. You can also finish setup and add an account later under **Settings → Accounts**.
3. **Create an instance.** Open **Add Instance → Custom**, choose a Minecraft version and enter a name such as **Cedar Vale**. Leave **Mod Loader** on **None** for vanilla, or select a compatible version of Fabric, Quilt, Forge, NeoForge or LiteLoader. Click **OK**.
4. **Play.** Select the **Cedar Vale** tile and click **Launch**. The first launch downloads the required game files. Open **Edit → Minecraft Log** to follow startup.

<details>
<summary><strong>Choose Java manually, switch accounts or change a skin</strong></summary>

- **Java** — Open **Settings → Java → General** to select an executable and use **Test Settings**. To install a runtime, go to **Java → Installations → Download**, choose a provider and version, then click **Install**. Availability depends on the OS, processor and Java version. Legacy applets need an applet-compatible runtime matching the launcher's architecture.
- **Accounts** — Use **Settings → Accounts → Add Microsoft** or **Add Offline**. For Microsoft sign-in, you can scan the QR code or enter the device code in a browser. Switch saved profiles from the **Accounts** menu and choose **Manage Skins** to change your Minecraft skin.
- **Launch modes** — Open the arrow next to **Launch** for **Launch Offline** or, on supported game versions, **Launch Demo**.

</details>

## <a name="features"></a><a name="ui"></a><img src="assets/icons/diamond.svg" width="26" alt=""> Inside an instance

### Try a mod on a copy

1. Close the game, select **Cedar Vale** and choose **Copy**. Name the new instance **Cedar Vale Test**.
2. Select **Copy saves** and **Copy files** for an independent copy. With hard links or symbolic links, editing a shared file can also change the original. If you use links, check **Keep saves separate**.
3. Select the **test copy**. If it needs a mod loader, open **Edit → Version → Install Loader**. Then open **Mods → Download Mods** and choose a compatible mod.
4. Launch the test copy. If the game fails to start, open **Minecraft Log** in its editor and search for the mod name. Your original instance is still available in the grid.

### Find the right page

| In **Edit** | What you can do |
| --- | --- |
| <img src="assets/icon-themes/pe_colored/scalable/star.svg" width="18" alt=""> **Version** | Change Minecraft or loader versions, customize components and download the instance files. |
| <img src="assets/icon-themes/pe_colored/scalable/loadermods.svg" width="18" alt=""> **Mods** | Browse Modrinth or CurseForge, review dependencies, check for updates and export a mod list. |
| <img src="assets/icon-themes/pe_colored/scalable/worlds.svg" width="18" alt=""> **Worlds** | Import a zipped save, copy a seed, manage a world's data packs or use **Join** with Quick Play. |
| <img src="assets/icon-themes/pe_colored/scalable/server.svg" width="18" alt=""> **Servers** | Edit the server list, check player counts and join a server. |
| <img src="assets/icon-themes/pe_colored/scalable/screenshots.svg" width="18" alt=""> **Screenshots** | Preview, rename and copy images or upload them to Imgur with a configured client ID. |
| <img src="assets/icon-themes/pe_colored/scalable/instance-settings.svg" width="18" alt=""> **Settings** | Override Java, memory, launch commands and environment variables for this instance. |

<a name="shortcuts"></a>

<details>
<summary><strong>More editor pages, library controls and keyboard shortcuts</strong></summary>

The editor chooses from 16 page types based on the instance. For example, old versions can show **Texture Packs** in place of **Resource Packs**. Other pages include **Shader Packs**, **Data Packs**, **Core Mods**, **Nilmods**, **Notes**, **Minecraft Log**, **Other Logs** and the [managed pack page](#modpacks).

Use **Change Group** to organize the grid, **Folder** to browse the selected instance, or **Create Shortcut** to launch it from your desktop. To recover the last deleted instance, open **Edit → Undo Last Instance Deletion** in the main menu.

Use <kbd>Cmd</kbd> in place of <kbd>Ctrl</kbd> on macOS for the shared shortcuts.

| Keys | Action |
| --- | --- |
| <kbd>Ctrl</kbd> + <kbd>N</kbd> / <kbd>O</kbd> / <kbd>I</kbd> | Create an instance, launch the selection or edit it. |
| <kbd>Ctrl</kbd> + <kbd>D</kbd> / <kbd>G</kbd> | Copy the selection or change its group. |
| <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>O</kbd> | Launch offline. |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>O</kbd> | Launch in demo mode where supported. |
| <kbd>Ctrl</kbd> + <kbd>K</kbd> | Stop the running instance. |
| <kbd>Ctrl</kbd> + <kbd>1</kbd> … <kbd>9</kbd> | Select a saved account by position. |
| <kbd>F2</kbd> / <kbd>F5</kbd> | Rename the selection or refresh the grid. |
| <kbd>Enter</kbd> | Follow the focused tile's double-click setting, which can launch or edit. |
| <kbd>Delete</kbd> / <kbd>Backspace</kbd> | Delete the selected instance. |
| <kbd>Ctrl</kbd> + <kbd>Z</kbd> | Undo the last instance deletion on Windows and Linux. |
| <kbd>F10</kbd> | Toggle the menu bar on Windows and Linux. |
| <kbd>Ctrl</kbd> + <kbd>F</kbd> | Search a log. Use <kbd>F3</kbd> for the next match or <kbd>Shift</kbd> + <kbd>F3</kbd> for the previous one. |

</details>

## <a name="modpacks"></a><img src="assets/icons/magitech.svg" width="26" alt=""> Modpacks

Open **Add Instance** and choose a provider in the sidebar. Search for a pack, pick the version you want and click **OK**. If you already have an archive, choose **Import → Browse** or paste a direct download URL. Import accepts supported `.mrpack` and `.zip` files, including Prism and MultiMC exports.

| Source | How it works |
| :---: | --- |
| <img src="assets/icons/modrinth.svg" alt="" width="22"><br>**Modrinth** | Install a catalog version or import a `.mrpack`. Review optional files and update managed packs in place. |
| <img src="assets/icons/flame.svg" alt="" width="22"><br>**CurseForge** | Browse packs or import a ZIP with a `manifest.json`. Managed packs support in-place updates. Some files require a browser download. |
| <img src="assets/icon-themes/multimc/scalable/atlauncher.svg" alt="" width="22"><br>**ATLauncher** | Choose optional mods during installation or use a pack share code. |
| <img src="assets/icons/ftb_logo.svg" alt="" width="22"><br>**FTB** | Browse the current catalog, use **FTB Legacy** for older packs and private codes, or use **FTB App Import** for a local installation. |
| <img src="assets/icon-themes/multimc/scalable/technic.svg" alt="" width="22"><br>**Technic** | Install packs backed by Solder or a standalone pack ZIP. |

**Update a managed pack.** Select the instance, choose **Edit** and open its **Modrinth** or **CurseForge** page. Pick a version and click **Update Pack**. Review **Keep existing saves** before choosing **Apply Update**. For a local archive, use **Update From File**. Some packs also offer **Update From URL**.

**Share your setup.** Open the arrow next to **Export** and choose **Prism Launcher (zip)**, **Modrinth (mrpack)** or **CurseForge (zip)**. Review the file selection before sharing, especially worlds, screenshots and configuration files.

<details>
<summary><strong>Missing CurseForge files, API keys and Imgur uploads</strong></summary>

If a mod author restricts third-party downloads, open the provided browser link and download the requested file. Return to the installer and choose **Select Files** or **Add Download Folder** so it can find the download.

For custom service credentials, open **Settings → Services → API Keys** or set the environment variable before starting the launcher.

- **CurseForge** uses the configured API key. If your build needs a key, enter an approved one or set `PRISM_CURSEFORGE_API_KEY`. Use **Test CurseForge Key** to check access.
- **Microsoft Authentication** accepts a custom OAuth client ID in Settings or through `PRISM_MSA_CLIENT_ID`.
- **Imgur** uploads require an application client ID. Set `PRISM_IMGUR_CLIENT_ID` if the build does not supply one.

</details>

## <a name="platforms"></a><img src="assets/icon-themes/pe_colored/scalable/viewfolder.svg" width="26" alt=""> Data folders and updates

The launcher stores settings, accounts and instances under its data folder. Use **Folder** on a selected instance to open that instance's files.

- **Windows** — `%APPDATA%\PrismRust`
- **macOS** — `~/Library/Application Support/PrismRust`
- **Linux** — `$XDG_DATA_HOME/PrismRust` or `~/.local/share/PrismRust`

To try a separate library, start the launcher with `--dir "./PrismTest"`. An explicit `--dir` takes priority over `PRISM_RUST_DIR`, portable storage and the platform default.

<details>
<summary><strong>Keep data next to the executable</strong></summary>

On Windows and Linux, create a `UserData` directory beside the standalone executable, or add an empty `portable.txt` to use the executable's directory itself. If both exist, `UserData` wins. For a Linux package with a `bin` folder, put the marker at the package root. For an AppImage, put it beside the AppImage.

Windows portable ZIPs and Linux portable tarballs already include `portable.txt`. Extract them to a writable location you intend to keep. If the platform data path is unavailable, the launcher falls back to `PrismRust` in the working directory.

</details>

Use **Update** on the toolbar to check for a new launcher release. Supported installations select the matching package and verify the release checksum. Update system-managed Linux packages through your package manager. For a locally built macOS app, rebuild the bundle from the new source.

## <a name="cli"></a><img src="assets/icon-themes/pe_colored/scalable/custom-commands.svg" width="26" alt=""> Command line

Replace `PrismLauncher-Rust` with the path to your executable. For a local Windows release build, use `.\target\release\PrismLauncher-Rust.exe` in PowerShell. The installed Linux command is `prism-rust`.

```sh
# Open the editor for the sample instance
PrismLauncher-Rust --show "Cedar Vale"

# Launch the instance, join a server or open a world
PrismLauncher-Rust --launch "Cedar Vale"
PrismLauncher-Rust --launch "Cedar Vale" --server play.example.com
PrismLauncher-Rust --launch "Cedar Vale" --world "My World"

# Queue two local archives for import
PrismLauncher-Rust --import "pack.mrpack" --import "backup.zip"
```

Use the instance's folder ID, UUID or exact unique display name. Replace the server address and world **save folder name** with your own. World launch requires a Minecraft version with Quick Play.

<details>
<summary><strong>Launcher flags and aliases</strong></summary>

```text
PrismLauncher-Rust [OPTIONS] [PATH_OR_URL]...
```

| Option | Use |
| --- | --- |
| `-d`, `--dir`, `--data-dir` | Choose the launcher data directory. |
| `-l`, `--launch` | Launch an instance by ID, UUID or name. |
| `-s`, `--server` | Join a server on launch. Takes priority over `--world`. |
| `-w`, `--world` | Open a singleplayer save on launch. |
| `-a`, `--profile` | Select a saved account by player name. |
| `-o`, `--offline` | Launch offline with the supplied player name. |
| `--show`, `--show-window` | Open an instance editor or show the main window, respectively. |
| `-I`, `--import` | Queue a local archive or URL. You can also pass paths and URLs as positional arguments. |
| `--alive` | Write a `live.check` marker after startup. |
| `--list-versions` | Fetch and print the Minecraft version list. |
| `-v`, `-V`, `--version` | Print the launcher version. |
| `-h`, `--help` | Print command-line help. |

`--server`, `--world`, `--profile` and `--offline` require `--launch`. A launcher already running with the same data directory can receive launch, editor and import requests.

</details>

### Launcher updater

> [!IMPORTANT]
> The updater CLI is available starting with v0.8.0. Check your build with `--help`. Put `--updater` first. **Running it alone can install an update.** Use `--list` or `--check-only` to inspect releases without changing launcher data.

```sh
PrismLauncher-Rust --updater --help
PrismLauncher-Rust --updater --list
PrismLauncher-Rust --updater --check-only
```

For `--check-only`, exit code `0` means no update, `100` means an update is available and `1` means an error occurred.

<details>
<summary><strong>Pick a release, install a specific version or include prereleases</strong></summary>

Close the launcher before installing. Use `--updater --select-ui` to open the release picker. For a scripted installation, select a version from `--list` and replace `0.8.0` in this example. Specifying the installed version can reinstall it.

```sh
PrismLauncher-Rust --updater --install-version 0.8.0 --no-restart
```

The updater verifies the matching artifact's checksum. Use `--pre-release` to include prereleases, `--allow-downgrade` to permit an older version and `--no-restart` to leave the launcher closed. Updater mode has its own options, including `--dir` for a custom data folder.

</details>

## Build and run

Install [stable Rust with Cargo](https://rustup.rs/) and your platform's native build tools. Use the repository root, where [Cargo.toml](Cargo.toml), [Cargo.lock](Cargo.lock) and the [patched dependencies](vendor/) live. The upstream C++/Qt checkout is optional for comparison.

- **Windows** — For MSVC builds, install the C++ build tools and Windows SDK. The resource build looks for `rc.exe` or `llvm-rc`.
- **macOS** — Install the Xcode Command Line Tools.
- **Linux** — The launcher supports X11 and Wayland. On Ubuntu, install the packages below before running Cargo.

<details>
<summary><strong>Ubuntu build dependencies</strong></summary>

```bash
sudo apt-get update
sudo apt-get install binutils pkg-config libx11-dev libxi-dev libxcursor-dev \
  libxrandr-dev libxkbcommon-dev libxkbcommon-x11-0 libwayland-dev libgl1-mesa-dev
```

The [release workflow](.github/workflows/release.yml) also uses `strace` for Linux startup checks. The [Nix flake](flake.nix) supports x86-64 and ARM64 Linux with `nix build .#prism-launcher-rust`.

</details>

```sh
git clone https://github.com/Visagan2007/PrismLauncher-Rust.git
cd PrismLauncher-Rust
cargo run --locked
```

For an optimized executable, run `cargo build --release --locked`. Cargo writes `target/release/PrismLauncher-Rust`, with an extra `.exe` on Windows. To start a separate test library from source, run `cargo run --locked -- --dir "./PrismTest"`.

<details>
<summary><strong>Bundle for Windows or macOS</strong></summary>

**Windows** — Package the self-contained executable and notices in `target/release/bundle/windows/`. Native x64 MSVC Release bundles enable full LTO for a smaller executable.

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\bundle-windows.ps1
```

**macOS** — Create a local `Prism Launcher (Rust).app` under `target/release/bundle/macos/`.

```bash
bash ./scripts/bundle-macos.sh
```

</details>

<details>
<summary><strong>Stage and test Linux packages</strong></summary>

After building the release executable, stage the desktop entry, icons, MIME metadata, man page and notices in `./staged`. The version command uses Python 3.11 or later.

```bash
version=$(python3 -c "import tomllib; print(tomllib.load(open('Cargo.toml', 'rb'))['package']['version'])")
sh scripts/install-linux.sh target/release/PrismLauncher-Rust "$version" /usr ./staged
```

To create and smoke-test distributable packages, continue in the same shell on a native Ubuntu 24.04 host.

```bash
sudo apt-get install appstream desktop-file-utils shared-mime-info zsync squashfs-tools
bash scripts/package-linux.sh target/release/PrismLauncher-Rust "$version" dist "$(uname -m)"
bash scripts/smoke-linux-package.sh dist "$version" "$(uname -m)"
```

</details>

## <a name="quality"></a><img src="assets/icons/gear.svg" width="26" alt=""> Troubleshooting and contributing

**Which log do I need?** For a game crash, select the instance and open **Edit → Minecraft Log** or **Other Logs**. For launcher problems, use **Help → View Log** or **Folders → Launcher Logs**. Review personal information before using **Upload** to share a log through a service such as mclo.gs.

When [reporting a bug][issues], include the launcher version, OS, processor architecture, installation type and steps to reproduce it. For game issues, include the Minecraft, Java and loader versions. For a visual difference, add a screenshot with the theme and display scale.

### Run the checks

```sh
cargo check --all-targets --locked
cargo test --locked
```

Some ignored tests need live services, local fixtures or specific platform packages. Inspect their prerequisites before running `cargo test --locked -- --ignored`.

### <a name="architecture"></a>Where to make a change

The Rust 2024 app starts in [`src/main.rs`](src/main.rs). For parity work, compare the affected workflow with a local upstream `PrismLauncher/` checkout. The [parity audit](docs/prism-upstream-parity-backlog.md) and [instance editor notes](docs/edit-instance-parity.md) document the scope of verification. Windows is the primary test platform. Native macOS, Linux and live-service coverage varies by feature.

| Area | Start here |
| --- | --- |
| Windows, menus and dialogs | [`ui/`](src/ui/) contains the `egui` shell, themes, browser views and [instance editor](src/ui/instance_editor.rs). |
| Instances and saves | [`instances/`](src/instances/) handles components, resources and pack formats. [`worlds/`](src/worlds/) reads world data and manages saves. |
| Game startup | [`minecraft/`](src/minecraft/) prepares files and supervises the game. [`java/`](src/java/) handles runtimes and [`forge/`](src/forge/) handles Forge startup. |
| Online features | [`platform/`](src/platform/) contains catalog clients, [`services/`](src/services/) handles metadata, sharing and updates, and [`skins/`](src/skins/) manages skins. |
| Desktop integration | [`system/`](src/system/) handles arguments, accounts, process communication, shortcuts and update installation. |

## <a name="license"></a>License and credits

- **Launcher code** is distributed under [GNU GPL v3.0 only](LICENSE). Each [release][releases] links its corresponding source and build workflow.
- **Launcher artwork** adapts the Prism Launcher Contributors' instance icon by adding the Rust gear. The adaptation is distributed under [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/). See [artwork credits](UPSTREAM-NOTICES.md#launcher-artwork) for the original artwork and the Rust Foundation logo credit.
- **Bundled themes and instance icons** include artwork from Prism Launcher. The [upstream notices](UPSTREAM-NOTICES.md) credit the Prism Launcher, PolyMC and MultiMC contributors and other authors.

Minecraft is a trademark of Mojang Synergies AB / Microsoft Corporation. This independent project is unaffiliated with Mojang Studios and Microsoft and has no endorsement from either company.

<p align="center">
  <img src="assets/docs/divider.svg" alt="" width="100%">
  <a href="#top">Back to top ↑</a> &nbsp;·&nbsp;
  <a href="https://github.com/Visagan2007/PrismLauncher-Rust/releases">Release history</a> &nbsp;·&nbsp;
  <a href="https://github.com/Visagan2007/PrismLauncher-Rust/issues">Report an issue</a>
</p>

[latest]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest
[releases]: https://github.com/Visagan2007/PrismLauncher-Rust/releases
[issues]: https://github.com/Visagan2007/PrismLauncher-Rust/issues
[checksums]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/SHA256SUMS.txt
[win-x64]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/PrismLauncher-Rust-windows-x86_64-setup.exe
[win-arm]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/PrismLauncher-Rust-windows-aarch64-setup.exe
[win-portable-x64]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/PrismLauncher-Rust-windows-x86_64-portable.zip
[win-portable-arm]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/PrismLauncher-Rust-windows-aarch64-portable.zip
[mac-x64]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/PrismLauncher-Rust-macos-x86_64-bundle.dmg
[mac-arm]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/PrismLauncher-Rust-macos-aarch64-bundle.dmg
[mac-zip-x64]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/PrismLauncher-Rust-macos-x86_64-bundle.zip
[mac-zip-arm]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/PrismLauncher-Rust-macos-aarch64-bundle.zip
[linux-x64]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/PrismLauncher-Rust-linux-x86_64.AppImage
[linux-arm]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/PrismLauncher-Rust-linux-aarch64.AppImage
[deb-x64]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/PrismLauncher-Rust-linux-x86_64.deb
[deb-arm]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/PrismLauncher-Rust-linux-aarch64.deb
[tar-x64]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/PrismLauncher-Rust-linux-x86_64-portable.tar.gz
[tar-arm]: https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest/download/PrismLauncher-Rust-linux-aarch64-portable.tar.gz
