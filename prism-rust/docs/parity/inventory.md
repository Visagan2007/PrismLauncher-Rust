# Upstream parity inventory

The [reference baseline](reference.md) pins the supplied source and the exact Windows reference package. The [coverage matrix](coverage.md) records implementation work and paired results. This inventory is an initial source audit. Each ID identifies an action or state family to exercise through the listed entry point. Paths in the upstream column are relative to `PrismLauncher/launcher/`, except where prefixed with `PrismLauncher/`. Rust paths are relative to `prism-rust/src/`.

**Source** names the present upstream entry point and an expected scenario. **Rust** identifies the baseline implementation where one exists. **Result** uses `Partial` for an existing subset, `Missing` for a known missing workflow, `Open` where the Rust routing or applicable source cases still need inspection, and `Out of scope` for upstream capabilities excluded from the Rust target. Paired progress is recorded in the coverage matrix. The exact Windows CLI probes in [reference.md](reference.md#observations-and-limits) establish the upstream side for A-05 and A-06.

## Source inventory

| Source scope | Files | Selected file types |
| --- | --- | --- |
| `launcher/` | 1,507 | 361 C++, 417 headers, 64 Qt forms, 12 Qt resource collections |
| `launcher/ui/` | 369 | 146 C++, 159 headers, 63 forms |
| `launcher/ui/dialogs/` | 88 | 32 C++, 32 headers, 24 forms |
| `launcher/ui/setupwizard/` | 17 | 6 C++, 8 headers, 3 forms |
| `launcher/ui/pages/global/` | 22 | 7 C++, 9 headers, 6 forms |
| `launcher/ui/pages/instance/` | 45 | 17 C++, 19 headers, 9 forms |
| `launcher/ui/pages/modplatform/` | 86 | 36 C++, 38 headers, 12 forms |
| `launcher/resources/` | 654 | 12 QRC files with 621 file entries and 21 explicit aliases |
| `launcher/modplatform/` | 74 | 36 C++, 38 headers |
| `launcher/minecraft/auth/` | 29 | 14 C++, 15 headers |
| `launcher/net/`, `tasks/`, `archive/` | 26, 8, 8 | 7, 4, 4 C++ |
| `launcher/meta/`, `java/`, `updater/` | 10, 18, 14 | 5, 9, 5 C++ |
| `libraries/`, `program_info/`, `tests/` | 53, 30, 79 | 23 C++ test files in the supplied export |

All 778 unique literal C++, Objective-C++, header, form and resource paths in `launcher/CMakeLists.txt` resolved in the supplied export. This count covers whole-line path literals. The build also uses Qt automatic UI and resource processing, generated files, conditional targets and external submodules. The record count from direct XML parsing is 117 declared actions across eight forms. The action index below retains their widget IDs. Other entry points come from C++ signals, programmatic menus, forms whose controls are widgets instead of actions, OS events and CLI routing.

## A. Startup, main window and instances

| ID | Upstream source and scenario | Rust baseline | Result |
| --- | --- | --- | --- |
| A-01 | `Application.cpp`, `isPortable` and data-root initialization. Compare normal and portable boot, `--dir`, environment override, working directory and unwritable root. Include Windows marker and OS defaults. | `main.rs`, `instances::default_root` | Partial |
| A-02 | `DataMigrationTask.cpp`, `InstanceDirUpdate.cpp`, `Application.cpp` startup. Migrate an existing fixture and recover after failed rename or concurrent startup. | `Store::new`, `Store::list` | Partial |
| A-03 | `ApplicationMessage.cpp`, `PrismLauncher/libraries/LocalPeer/`, `Application.cpp`. Start twice on the same root and forward a launch, import or show message to the primary process. | `main.rs` | Missing |
| A-04 | `ui/setupwizard/SetupWizard.cpp`, `Application.cpp`. Record language, Java selection or automatic install, first-run setup and paste-service prompts, then restart. | Existing Java and local account settings in `ui.rs` | Partial. Upstream first-run Microsoft sign-in is out of scope. |
| A-05 | `Application.cpp`, `Commandline.cpp`, `main.cpp`. Compare help, version, aliases and exit behavior with the exact Windows reference. | `commandline.rs`, `main.rs` | Partial, CLI-01 |
| A-06 | `Application.cpp` command parser. Exercise launch/profile/world/server/offline combinations, `--alive`, `--show`, `--show-window`, repeated imports, positional URLs and invalid arguments. | `commandline.rs`, `local_peer.rs`, `launch_on_startup` | Partial, CLI-01 and CLI-PEER-01 |
| A-07 | `ui/MainWindow.ui`, `ui/MainWindow.cpp`, `ui/instanceview/`. Compare menu, toolbar, folders, selected and disabled actions, account and news controls, status and split-area sizing. | `ui.rs`, `instance_tools`, `ui/icon_theme.rs` | Partial, UI-MAIN-01 and UI-REFRESH-01 |
| A-08 | `ui/instanceview/InstanceView.cpp`, `InstanceProxyModel.cpp`, `AccessibleInstanceView.cpp`. Check selection, navigation, double-click, focus, grouping, sorting, context menus and drag/drop. | `instance_grid`, `instance_tile` | Partial |
| A-09 | `ui/MainWindow.cpp` group actions. Compare rename, icon change, dismissal and removal and persist the results across a refresh and restart. | `Store::set_group`, group grid | Partial |
| A-10 | `ui/dialogs/IconPickerDialog.cpp`, `icons/IconList.cpp`. Pick built-ins and import, select or remove custom icons. Exercise duplicates and broken images. | `Store::set_icon`, `ui/icon_picker.rs`, `ui/custom_icons.rs` | Partial, UI-ICON-PICKER-01 and UI-GROUP-ICON-01 |
| A-11 | `ui/MainWindow.cpp`, `InstanceList.cpp`. Rename display name or folder and update selection. Test same-spelling and case-only collisions and external folder moves. | `Store::rename` | Partial |
| A-12 | `ui/dialogs/CopyInstanceDialog.cpp`, `InstanceCopyTask.cpp`, `InstanceCopyPrefs.cpp`. Compare each checkbox, linked and copied content, playtime, excluded files and an interrupted copy. | `Store::copy_with_options`, `ui/mod.rs` | Partial, UI-COPY-01 |
| A-13 | `ui/MainWindow.cpp`, `InstanceList.cpp`. Delete, cancel or undo trash and recover from a renamed, missing or occupied destination. | `Store::delete`, `restore_last_deleted` | Partial |
| A-14 | `ui/dialogs/CreateShortcutDialog.cpp`, `minecraft/ShortcutUtils.cpp`, `DesktopServices.cpp`. Compare per-platform icon, name and launch arguments. | `ui/shortcut_dialog.rs`, `system/shortcut.rs` | Partial, UI-SHORTCUT-01 |
| A-15 | `ui/themes/ThemeManager.cpp`, `SystemTheme.cpp` and `CustomTheme.cpp`. Change themes at runtime and restart. Exercise built-in, system, custom, broken and missing assets. | `appearance_settings` | Partial. Cat packs are out of scope. |
| A-16 | `ui/MainWindow.cpp` and `KonamiCode.cpp`. Check status and news lifecycle, theme controls, keyboard easter egg and platform-specific menus. | `ui.rs`, `macos_menu.rs`, `news.rs` | Open. Cat controls are out of scope. |

## B. New Instance, providers and import

| ID | Upstream source and scenario | Rust baseline | Result |
| --- | --- | --- | --- |
| B-01 | `ui/dialogs/NewInstanceDialog.cpp`. Switch pages and compare name/group/target/icon values, readiness, manual name override, cancellation and persisted last group and target. | `new_instance`, `NewForm` | Partial |
| B-02 | `ui/pages/modplatform/CustomPage.cpp`, `ui/widgets/VersionSelectWidget.cpp`. Filter versions, change loader, refresh and compare recommendations and release ordering. | `render_custom_tab`, `minecraft::versions`, `loader_versions` | Partial |
| B-03 | `minecraft/VanillaInstanceCreationTask.cpp`, `InstanceTask.cpp`. Create from blank and template, check copied template settings and determine collision results. | `Store::create` | Partial |
| B-04 | `ui/pages/modplatform/atlauncher/AtlPage.cpp`, `ATLPackIndex.cpp`, `ATLShareCode.cpp` under `modplatform/atlauncher/`. Query packs, versions and a share code, including invalid codes. | `atlauncher.rs`, `ui/atl_browser.rs`, `ui/atl_install.rs` | Partial, ATL-01 |
| B-05 | `modplatform/atlauncher/ATLPackInstallTask.cpp`, `AtlOptionalModDialog.ui`. Select optional files, cancel or retry a transfer and verify install and launch metadata. | `instances/atlauncher.rs`, `ui/atl_install.rs` | Partial, ATL-02 |
| B-06 | `ui/pages/modplatform/flame/FlamePage.cpp`, `modplatform/flame/FlameAPI.cpp`. Compare credential gate, search/pagination, version selection, errors and pack metadata. | `curseforge.rs`, `ui/flame_browser.rs`, `ui.rs` | Partial, CF-ACCESS-01 and CF-SEARCH-01 |
| B-07 | `modplatform/flame/FlameInstanceCreationTask.cpp`, `FileResolvingTask.cpp`, `PackManifest.cpp`. Resolve required and optional file IDs, unpack overrides and validate the staged runtime profile. | `curseforge.rs`, `instances/flame.rs`, `ui/modpack_install.rs` | Partial, CF-INSTALL-01 |
| B-08 | `ui/dialogs/BlockedModsDialog.cpp`, `ResourceDownloadTask.cpp`. Compare manual acquisition, incorrect or missing local file, cancellation and successful resumption. | `ui/flame_install.rs` and staged Store install | Partial, CF-INSTALL-02 |
| B-09 | `ui/pages/modplatform/ftb/FtbPage.cpp`, `modplatform/ftb/FTBPackInstallTask.cpp`. Browse current releases, parse FTB metadata, install and update. | `ftb.rs`, `instances/ftb.rs`, `ui/ftb_browser.rs` | Partial, FTB-01 |
| B-10 | `ui/pages/modplatform/legacy_ftb/Page.cpp`, `modplatform/legacy_ftb/PackFetchTask.cpp`, `PrivatePackManager.cpp`. Load public lists and private codes and recover from failed lookups. | `ftb_legacy.rs`, `ui/ftb_legacy.rs` | Implemented awaiting paired verification, FTB-LEGACY-01 and FTB-LEGACY-02 |
| B-11 | `modplatform/legacy_ftb/PackInstallTask.cpp`. Install a legacy pack and verify legacy file layout and a supported launch. | `instances/ftb_legacy.rs`, `ui/modpack_install.rs` | Partial, FTB-LEGACY-03 |
| B-12 | `ui/pages/modplatform/import_ftb/ImportFTBPage.cpp`, `modplatform/import_ftb/PackInstallTask.cpp`. Detect FTB App instances, browse alternatives and copy a selected instance with valid or incomplete metadata. | `instances/ftb_app.rs`, `ui/ftb_app.rs` | Partial, FTB-APP-01 |
| B-13 | `ui/pages/modplatform/technic/TechnicPage.cpp`, `modplatform/technic/TechnicPackProcessor.cpp`. Search and select a pack and version, test missing release and network error. | `technic.rs`, `ui/technic_browser.rs` | Implemented awaiting paired verification, TECHNIC-01 |
| B-14 | `modplatform/technic/SolderPackInstallTask.cpp`. Install Solder metadata and dependencies, verify version and corrupt or missing archive recovery. | `technic.rs`, `instances/technic.rs`, `ui/modpack_install.rs` | Partial, TECHNIC-02 |
| B-15 | `modplatform/technic/SingleZipPackInstallTask.cpp`. Install standalone ZIP and verify legacy layout and invalid format rejection. | `instances/technic.rs`, `ui/modpack_install.rs` | Partial, TECHNIC-03 |
| B-16 | `ui/pages/modplatform/ImportPage.cpp`, `ui/MainWindow.cpp::processURLs`. Compare local picker, drop and remote URL routing, host confirmation and Prism/provider link handling. | `archive_input.rs`, `render_import_tab`, `ui/modpack_install.rs` | Partial, IMPORT-02 |
| B-17 | `InstanceImportTask.cpp`. Exercise archive sniffing order for Prism/MultiMC, Modrinth, Flame and Technic, nested roots, collisions, invalid format and staging cleanup. | `Store::inspect_archive`, `Store::import_zip`, `instances/mrpack.rs`, `instances/technic.rs` | Partial, TECHNIC-03 |

See the [coverage matrix](coverage.md) for Modrinth and implementation evidence.

## C. Managed packs, export and interoperability

| ID | Upstream source and scenario | Rust baseline | Result |
| --- | --- | --- | --- |
| C-01 | `ui/pages/instance/ManagedPackPage.cpp`, `BaseInstance.cpp`. Inspect provider, installed ID/version, links, changelog and generic-source variants. | `instances/managed.rs`, `ui/managed_pack.rs` | Partial, MR-MANAGED-01 |
| C-02 | `ManagedPackPage.cpp`, `modplatform/flame/FlameCheckUpdate.cpp`. Test remote check and explicit older or newer release selection, retried and skipped prompts. | Availability requires routing audit | Open |
| C-03 | `InstanceList.cpp`, `modplatform/helpers/OverrideUtils.cpp`. Replace tracked files on update, preserve user files, honor optional selections, and retry a failed in-place or copy update. | Modrinth in-place route in `instances/mrpack/update.rs` | Partial, MR-MANAGED-02 |
| C-04 | `ui/dialogs/ExportInstanceDialog.cpp`, `archive/ExportToZipTask.cpp`. Compare selected-file tree, defaults, exclusions and a Prism ZIP import/export round trip. | `Store::export_zip` | Partial |
| C-05 | `ui/dialogs/ExportPackDialog.cpp`, `modplatform/flame/FlamePackExportTask.cpp`. Validate pack ZIP manifest identity, file references, overrides, manual selections and redistribution prompts. | Availability requires routing audit | Open |
| C-06 | `ui/dialogs/ExportToModListDialog.cpp`, `modplatform/helpers/ExportToModList.cpp`. Test supported output formats and included metadata and files. | Availability requires routing audit | Open |
| C-07 | `modplatform/packwiz/Packwiz.cpp`, `PrismLauncher/tests/Packwiz_test.cpp`. Compare indexing, local metadata and resource model effects from the same fixture. | Availability requires routing audit | Open |

## D. Mods, resources and instance content

| ID | Upstream source and scenario | Rust baseline | Result |
| --- | --- | --- | --- |
| D-01 | `InstancePageProvider.h` and each page's display predicate. Check 16 page positions, labels and hidden branches for the selected profile and loader. | Instance editor in `ui.rs` | Partial |
| D-02 | `ui/pages/instance/ExternalResourcesPage.cpp`, `minecraft/mod/ResourceFolderModel.cpp`. Add files and folders by drop or picker, enable/disable and remove matching and missing items. | Resource page controls in `ui.rs` | Partial |
| D-03 | `ui/pages/modplatform/ResourcePage.cpp` and concrete pages. Check which providers are offered for mods, data packs, resource packs, texture packs and shaders. | `modrinth.rs`, `curseforge.rs`, `ui.rs` | Partial |
| D-04 | `ResourceDownloadTask.cpp`, `minecraft/mod/tasks/GetModDependenciesTask.cpp`, `ui/dialogs/ResourceDownloadDialog.cpp`. Compare dependency preview, duplicate/shared/cyclic dependencies, incompatibility, untrusted files and manual acquisition. | `mod_meta.rs`, provider clients | Open |
| D-05 | `modplatform/EnsureMetadataTask.cpp`, `minecraft/mod/tasks/LocalResourceUpdateTask.cpp`. Verify hashes, cache, compatibility filters, batch updates, version switch, lock/unlock and preserved disabled naming. | `mod_meta.rs`, `ui.rs` | Open |
| D-06 | `ui/pages/instance/WorldListPage.cpp`, `minecraft/World.cpp`, `WorldTasks.cpp`. Compare NBT metadata and malformed saves, rename, import, copy and deletion. | `worlds/nbt.rs`, `worlds.rs` and instance editor | Partial, WORLD-META-01 |
| D-07 | `WorldListPage.cpp`, `minecraft/launch/MinecraftTarget.cpp`. Compare world data packs, seed clipboard, icon reset, external tool and launch into a chosen world. | `ui/world_browser.rs`, `worlds.rs`, `minecraft.rs` | Partial, LAUNCH-TARGET-01 |
| D-08 | `ui/pages/instance/ServersPage.cpp`. Add, edit, reorder, remove and reload `servers.dat`. Compare address/SRV/ping result, resource-pack policy and quick play. | Instance editor in `ui.rs` | Open |
| D-09 | `ui/pages/instance/ScreenshotsPage.cpp`, `screenshots/ImgurAPI.cpp`. Check thumbnail, file actions, clipboard, upload prompt and error from a controlled service. | Instance editor and `ui/screenshot.rs` | Partial, SCREENSHOT-COPY-01 |
| D-10 | `ui/pages/instance/NotesPage.cpp`. Save or cancel multiline edits and reload after external change. | `Store::notes`, `set_notes` | Partial |
| D-11 | `ui/pages/instance/OtherLogsPage.cpp`, `ui/ViewLogWindow.cpp`. List and inspect history and crash logs, compare refresh and unavailable files. | `game_log`, instance editor | Partial |

## E. Components, metadata and Java

| ID | Upstream source and scenario | Rust baseline | Result |
| --- | --- | --- | --- |
| E-01 | `meta/Index.cpp`, `meta/VersionList.cpp`, `meta/Version.cpp`. Fetch, refresh and use cached/offline metadata. Compare automatic latest-release or snapshot selection and download error behavior. | `meta.rs`, `minecraft::versions` | Partial |
| E-02 | `minecraft/PackProfile.cpp`, `Component.cpp`, `ComponentUpdateTask.cpp`. Resolve dependencies and ordering, locked versions and conflicts. Compare effective merged profiles and `mmc-pack.json`. | `instances.rs`, `minecraft.rs`, `minecraft/library_order.rs` | Partial, LAUNCH-LIB-01 |
| E-03 | `ui/pages/instance/VersionPage.cpp`. Edit, customize, revert, move, remove and import components, and add jar mods, replacement JARs and agents. | `loader_settings`, `Store::set_loader` | Partial |
| E-04 | `minecraft/LaunchProfile.cpp`, `MojangVersionFormat.cpp`, `minecraft/update/LibrariesTask.cpp`. Launch accepted legacy and modern vanilla profiles with observed library and native sets. | `minecraft::launch` | Partial |
| E-05 | `minecraft/ComponentUpdateTask.cpp`, `minecraft/update/LibrariesTask.cpp`. Compare Fabric and Quilt intermediary and library resolution and actual launches. | `minecraft::read_loader_profile`, `install_loader_libraries` | Partial |
| E-06 | `minecraft/update/LibrariesTask.cpp`, `ui/dialogs/InstallLoaderDialog.cpp`. Verify Forge and NeoForge metadata, installer/post-processing and launch. | `forge.rs`, `forge/legacy.rs`, `minecraft.rs`, loader selector | Partial, LAUNCH-FORGE-01 and LAUNCH-FORGE-02 |
| E-07 | `minecraft/ComponentUpdateTask.cpp`, `minecraft/update/LegacyFMLLibrariesTask.cpp`. Verify supported LiteLoader and older loader/library cases. | `forge/fml.rs` and loader selector | Partial, LAUNCH-FML-01 |
| E-08 | `java/JavaUtils.cpp`, `java/JavaChecker.cpp`, `JavaCommon.cpp`. Verify OS-specific discovery, custom paths, vendor/version/architecture, bad executable and pinning. | `java_detector.rs`, `java_version.rs`, `minecraft::inspect_java` | Partial, JAVA-VERSION-01 and JAVA-SETTINGS-01 |
| E-09 | `ui/java/InstallJavaDialog.cpp`, `java/download/`, `minecraft/launch/AutoInstallJava.cpp`. Compare manual download, auto-switch/install, overrides and errors on gated builds. | `managed_java`, `ui/java_discovery.rs` and `minecraft::select_launch_java` | Partial, JAVA-MANAGED-01, LAUNCH-JAVA-02 and LAUNCH-JAVA-03 |

## F. Accounts and skins

Rust account and launch parity covers persistent local offline identities and named demo sessions. The source routes for Microsoft sign-in and authenticated Minecraft services remain in the upstream inventory for reference.

| ID | Upstream source and scenario | Rust baseline | Result |
| --- | --- | --- | --- |
| F-01 | `ui/pages/global/AccountListPage.cpp`, `minecraft/auth/AccountList.cpp`. Add, remove, move and choose a default offline identity. Verify UUID and restart across legacy and current stores. | `auth.rs`, `account_settings` | Partial |
| F-02 | `ui/dialogs/MSALoginDialog.cpp`, `minecraft/auth/steps/MSAStep.cpp`. Browser OAuth, callback, rejected auth, cancellation and timeout under the configured-client gate. | Local offline identity | Out of scope |
| F-03 | `minecraft/auth/steps/MSADeviceCodeStep.cpp`. Device code, polling and expiry under the configured-client gate. | Local offline identity | Out of scope |
| F-04 | `minecraft/auth/AuthFlow.cpp`, `minecraft/auth/steps/`. Xbox/XSTS, Minecraft session and entitlements and profile-setup failure branches. | Local offline identity | Out of scope |
| F-05 | `minecraft/auth/MinecraftAccount.cpp`, `AccountData.cpp`, `AccountList.cpp`. Token persistence, refresh, reauthentication and network downtime. | Local offline identity | Out of scope |
| F-06 | `LaunchController.cpp`, `ProfileSelectDialog.cpp`, `ChooseOfflineNameDialog.cpp`. Compare local profile selection, per-instance identity and named demo launches. | `auth::session`, `auth::demo_session`, `ui.rs` | Partial. Cached Microsoft login is out of scope. |
| F-07 | `ui/dialogs/skins/SkinManageDialog.cpp`, `minecraft/skins/SkinRequests.cpp`. Browse, import, rename, delete and apply skin variants. Verify invalid file and stale profile errors. | Availability requires routing audit | Local handling open. Authenticated skin synchronization is out of scope. |

## G. Launch, update and process supervision

| ID | Upstream source and scenario | Rust baseline | Result |
| --- | --- | --- | --- |
| G-01 | `LaunchController.cpp`, `minecraft/MinecraftInstance.cpp`. Compare normal, offline, demo, update-only and profiler task steps and lifecycle. | `minecraft::launch`, `launch_on_startup`, `minecraft/legacy_applet.rs` | Partial, LAUNCH-APPLET-01 and LAUNCH-FML-01 |
| G-02 | `minecraft/launch/MinecraftTarget.cpp`, `launch/steps/LookupServerAddress.cpp`. Observe DNS SRV and Minecraft-version-specific world and server arguments. | `minecraft::resolve_launch_target`, `minecraft/server_lookup.rs`, `minecraft::append_target_arguments`, `ui/world_browser.rs` | Partial, LAUNCH-TARGET-01 |
| G-03 | `minecraft/launch/VerifyJavaInstall.cpp`, `EnsureAvailableMemory.cpp`, `EnsureOfflineLibraries.cpp`. Compare warnings and progress on cached, missing, incompatible and cancelled launches. | `java_detector::launch_java_properties`, `minecraft::inspect_java`, `minecraft::launch` | Partial, LAUNCH-JAVA-01 |
| G-04 | `minecraft/update/AssetUpdateTask.cpp`, `minecraft/launch/ReconstructAssets.cpp`, `ExtractNatives.cpp`, `ModMinecraftJar.cpp`. Compare assets, natives, jar modifications, cache reuse and integrity failures. | `install_assets`, `extract_natives`, `instances/jarmods.rs` | Partial, LAUNCH-JARMOD-01 |
| G-05 | `launch/steps/LaunchCommand.cpp`, `LoggedProcess.cpp`, `PrismLauncher/libraries/launcher/`. Record argument arrays, classpath, working directory, environment, wrapping and pre-/post-command order with a fixture Java executable. | `minecraft/custom_commands.rs`, `launch_arguments`, `run_game` | Partial, LAUNCH-COMMANDS-01 |
| G-06 | `launch/LaunchTask.cpp`, `launch/steps/QuitAfterGameStop.cpp`, `BaseInstance.cpp`. Compare abort, kill, crash, multiple instances, last/total playtime and reopen/relaunch state. | Worker and state handling in `ui.rs` | Partial |
| G-07 | `logs/LogParser.cpp`, `launch/LogModel.cpp`, `ui/pages/instance/LogPage.cpp`. Compare XML/text parsing, filter/search, wrap, scroll, limit, save and secret redaction. | `minecraft/log_format.rs`, `minecraft::run_game`, console UI | Partial, LAUNCH-LOG-01 and LAUNCH-LOG-02 |
| G-08 | `net/PasteUpload.cpp`, `logs/AnonymizeLog.cpp`. Compare uploader confirmation, service availability, redaction, failure and links against controlled inputs. | `mclogs.rs` | Partial |

## H. Settings and platforms

| ID | Upstream source and scenario | Rust baseline | Result |
| --- | --- | --- | --- |
| H-01 | `Application.cpp`, `ui/pages/global/LauncherPage.cpp`. Verify defaults and aliases, directories, additional roots, alternate paths, geometry, layout and restart persistence. | `general_settings`, preferences in `ui.rs` | Partial |
| H-02 | `settings/INIFile.cpp`, `INISettingsObject.cpp`, `OverrideSetting.cpp`, `BaseInstance.cpp`. Compare INI write/read, unknown values, per-instance overrides, reset, apply and cancel. | INI handling in `instances.rs`, `ui.rs` | Partial |
| H-03 | `ui/widgets/JavaSettingsWidget.cpp`, `MinecraftSettingsWidget.cpp`, `EnvironmentVariables.cpp`, `CustomCommands.cpp`. Compare global and per-instance JVM, window, memory, native libraries, GPU, command and environment settings. | `java_settings`, `minecraft_settings`, `ui/custom_commands.rs`, `Instance::launch_overrides` | Partial, LAUNCH-WINDOW-01 and LAUNCH-COMMANDS-01 |
| H-04 | `ui/pages/global/ProxyPage.cpp`, `APIPage.cpp`, `ExternalToolsPage.cpp`. Compare proxy, provider overrides, profiler paths and reload timing. | `proxy_settings`, `services_settings`, `tools_settings` | Partial |
| H-05 | `translations/TranslationsModel.cpp`, `ui/pages/global/LanguagePage.cpp`. Verify system locale, download, language change, long copy and fallback. | `language_settings` | Partial |
| H-06 | `updater/prismupdater/PrismUpdater.cpp`, `PrismExternalUpdater.cpp`, `updater/MacSparkleUpdater.mm`. Compare release/channel choice, verification, staging and handoff with a controlled release feed on each applicable package. | Availability requires package and route audit | Open |
| H-07 | `news/NewsChecker.cpp`, `ui/dialogs/NewsDialog.cpp`. Check refresh and network/parse failure, display, per-user read state and external navigation. | `news.rs`, footer in `ui.rs` | Partial |
| H-08 | `DesktopServices.cpp`, `filelink/`, `PrismLauncher/program_info/`. Verify URL and MIME handlers, window activation, Finder events and Windows PATH/file links across installed and portable layouts. | `shortcut.rs`, `macos_menu.rs` | Open |
| H-09 | `PrismLauncher/CMakeLists.txt`, `PrismLauncher/.github/actions/package/`, `PrismLauncher/program_info/`. Compare Windows portable and installer, macOS bundle, Linux desktop/AppImage packaging and OS flags. | `prism-rust/scripts/bundle-*` | Partial |

## I. Background work and file operations

| ID | Upstream source and scenario | Rust baseline | Result |
| --- | --- | --- | --- |
| I-01 | `tasks/Task.cpp`, `SequentialTask.cpp`, `ConcurrentTask.cpp`, `MultipleOptionsTask.cpp`. Observe job, progress and cancel across nested, parallel and fallback tasks. | Per-flow workers in `ui.rs` | Partial |
| I-02 | `net/Request.cpp`, `NetJob.cpp`, `HttpMetaCache.cpp`. Compare retries, timeout, redirects, cache validators, proxy and concurrency behavior with a fixture server. | Provider requests and download code in `minecraft.rs` | Partial |
| I-03 | `ResourceDownloadTask.cpp`, `net/ChecksumValidator.h`, `net/FileSink.cpp`. Exercise mirrors, checksum failure, interrupted transfer and retry before publish. | `minecraft::verified_download`, pack paths | Partial |
| I-04 | `archive/ArchiveReader.cpp`, `ExtractZipTask.cpp`, `FileSystem.cpp`, `InstanceTask.cpp`. Test rejected outside-root paths, duplicates, write/permission failures, cleanup and consistent staged replacement. | `instances.rs`, `instances/mrpack.rs` | Partial |
| I-05 | `ui/dialogs/ProgressDialog.cpp`, `NetworkJobFailedDialog.cpp`. Compare late result identity and UI responsiveness as requests finish out of order, are cancelled or retried. | Worker handling in `ui.rs` | Partial |

## Qt action index

Action IDs use the form and declared Qt action names. Every action below has source evidence in its form. The related rows describe the expected behavior, Rust baseline and evidence still needed. Form text preserves `&` as Qt's mnemonic marker. Shortcuts in C++ and system menus require a separate runtime check.

### `ui/MainWindow.ui`

| Stable ID | Form text | Declared shortcut | Scenario |
| --- | --- | --- | --- |
| `QT-MainWindow-actionMoreNews` | More News... | - | H-07 |
| `QT-MainWindow-actionCAT` | &Meow | - | A-16 |
| `QT-MainWindow-actionToggleStatusBar` | Status Bar | - | A-07 |
| `QT-MainWindow-actionLockToolbars` | Lock Toolbars | - | A-07 |
| `QT-MainWindow-actionUndoTrashInstance` | &Undo Last Instance Deletion | - | A-13 |
| `QT-MainWindow-actionAddInstance` | Add Instanc&e... | - | B-01 |
| `QT-MainWindow-actionCheckUpdate` | &Update... | - | H-06 |
| `QT-MainWindow-actionSettings` | Setti&ngs... | - | H-01 |
| `QT-MainWindow-actionManageSkins` | Manage &Skins... | - | F-07 |
| `QT-MainWindow-actionManageAccounts` | &Manage Accounts... | - | F-01 |
| `QT-MainWindow-actionLaunchInstance` | &Launch | - | G-01 |
| `QT-MainWindow-actionKillInstance` | &Kill | Ctrl+K | G-06 |
| `QT-MainWindow-actionRenameInstance` | Rename | - | A-11 |
| `QT-MainWindow-actionChangeInstGroup` | &Change Group... | Ctrl+G | A-09 |
| `QT-MainWindow-actionChangeInstIcon` | Change Icon | - | A-10 |
| `QT-MainWindow-actionEditInstance` | &Edit... | Ctrl+I | D-01 |
| `QT-MainWindow-actionViewSelectedInstFolder` | &Folder | - | A-07 |
| `QT-MainWindow-actionDeleteInstance` | Dele&te | - | A-13 |
| `QT-MainWindow-actionCopyInstance` | Cop&y... | Ctrl+D | A-12 |
| `QT-MainWindow-actionExportInstance` | E&xport... | - | C-04 |
| `QT-MainWindow-actionExportInstanceZip` | Prism Launcher (zip) | - | C-04 |
| `QT-MainWindow-actionExportInstanceMrPack` | Modrinth (mrpack) | - | C-04 |
| `QT-MainWindow-actionExportInstanceFlamePack` | CurseForge (zip) | - | C-05 |
| `QT-MainWindow-actionCreateInstanceShortcut` | Create Shortcut | - | A-14 |
| `QT-MainWindow-actionNoAccountsAdded` | No accounts added! | - | F-01 |
| `QT-MainWindow-actionNoDefaultAccount` | No Default Account | Ctrl+0 | F-01 |
| `QT-MainWindow-actionCloseWindow` | Close &Window | - | A-07 |
| `QT-MainWindow-actionViewInstanceFolder` | I&nstances | - | A-07 |
| `QT-MainWindow-actionViewLauncherRootFolder` | Launcher &Data | - | A-07 |
| `QT-MainWindow-actionViewCentralModsFolder` | &Mods (Quick Access) | - | A-07 |
| `QT-MainWindow-actionViewSkinsFolder` | &Skins | - | A-07 |
| `QT-MainWindow-actionViewIconsFolder` | Instance &Icons | - | A-07 |
| `QT-MainWindow-actionViewLogsFolder` | Launcher &Logs | - | A-07 |
| `QT-MainWindow-actionChangeTheme` | Themes | - | A-15 |
| `QT-MainWindow-actionReportBug` | Report a Bug or Suggest a Feature | - | A-07 |
| `QT-MainWindow-actionDISCORD` | &Discord Guild | - | A-07 |
| `QT-MainWindow-actionMATRIX` | &Matrix Space | - | A-07 |
| `QT-MainWindow-actionREDDIT` | Sub&reddit | - | A-07 |
| `QT-MainWindow-actionAbout` | &About %1 | - | A-07 |
| `QT-MainWindow-actionClearMetadata` | &Clear Metadata Cache | - | E-01 |
| `QT-MainWindow-actionViewLog` | View logs | - | D-11 |
| `QT-MainWindow-actionAddToPATH` | Install to &PATH | - | H-08 |
| `QT-MainWindow-actionFoldersButton` | Folders | - | A-07 |
| `QT-MainWindow-actionHelpButton` | Help | - | A-07 |
| `QT-MainWindow-actionAccountsButton` | Accounts | - | A-07 |
| `QT-MainWindow-actionOpenWiki` | %1 &Wiki | - | A-07 |
| `QT-MainWindow-actionViewWidgetThemeFolder` | &Widget Themes | - | A-15 |
| `QT-MainWindow-actionViewIconThemeFolder` | I&con Themes | - | A-15 |
| `QT-MainWindow-actionViewCatPackFolder` | &Cat Packs | - | A-15 |
| `QT-MainWindow-actionViewJavaFolder` | &Auto Downloaded Java | - | E-09 |
| `QT-MainWindow-actionViewTemplateFolder` | Instance &Template | - | B-03 |

### `ui/dialogs/skins/SkinManageDialog.ui`

| Stable ID | Form text | Declared shortcut | Scenario |
| --- | --- | --- | --- |
| `QT-SkinManageDialog-action_Delete_Skin` | &Delete Skin | Del | F-07 |
| `QT-SkinManageDialog-action_Rename_Skin` | &Rename Skin | F2 | F-07 |

### `ui/pages/global/AccountListPage.ui`

| Stable ID | Form text | Declared shortcut | Scenario |
| --- | --- | --- | --- |
| `QT-AccountListPage-actionSetDefault` | &Set Default | - | F-01 |
| `QT-AccountListPage-actionNoDefault` | &No Default | - | F-01 |
| `QT-AccountListPage-actionManageSkins` | &Manage Skins | - | F-07 |
| `QT-AccountListPage-actionAddMicrosoft` | &Add Microsoft | - | F-02 |
| `QT-AccountListPage-actionAddOffline` | Add &Offline | - | F-01 |
| `QT-AccountListPage-actionRefresh` | &Refresh | - | F-05 |
| `QT-AccountListPage-actionRemove` | Remo&ve | - | F-01 |
| `QT-AccountListPage-actionMoveUp` | Move &Up | - | F-01 |
| `QT-AccountListPage-actionMoveDown` | Move &Down | - | F-01 |

### `ui/pages/instance/ExternalResourcesPage.ui`

| Stable ID | Form text | Declared shortcut | Scenario |
| --- | --- | --- | --- |
| `QT-ExternalResourcesPage-actionAddItem` | &Add File | - | D-02 |
| `QT-ExternalResourcesPage-actionRemoveItem` | &Remove | - | D-02 |
| `QT-ExternalResourcesPage-actionEnableItem` | &Enable | - | D-02 |
| `QT-ExternalResourcesPage-actionDisableItem` | &Disable | - | D-02 |
| `QT-ExternalResourcesPage-actionViewConfigs` | View &Configs | - | D-02 |
| `QT-ExternalResourcesPage-actionViewFolder` | View &Folder | - | D-02 |
| `QT-ExternalResourcesPage-actionDownloadItem` | &Download | - | D-03 |
| `QT-ExternalResourcesPage-actionUpdateItem` | Check for &Updates | - | D-05 |
| `QT-ExternalResourcesPage-actionResetItemMetadata` | Reset Update Metadata | - | D-05 |
| `QT-ExternalResourcesPage-actionVerifyItemDependencies` | Verify Dependencies | - | D-04 |
| `QT-ExternalResourcesPage-actionExportMetadata` | Export List | - | C-06 |
| `QT-ExternalResourcesPage-actionChangeVersion` | Change Version | - | D-05 |
| `QT-ExternalResourcesPage-actionViewHomepage` | View Homepage | - | D-05 |
| `QT-ExternalResourcesPage-actionLockUpdates` | Lock Updates | - | D-05 |
| `QT-ExternalResourcesPage-actionUnlockUpdates` | Unlock Updates | - | D-05 |

### `ui/pages/instance/ScreenshotsPage.ui`

| Stable ID | Form text | Declared shortcut | Scenario |
| --- | --- | --- | --- |
| `QT-ScreenshotsPage-actionUpload` | Upload | - | D-09 |
| `QT-ScreenshotsPage-actionDelete` | Delete | - | D-09 |
| `QT-ScreenshotsPage-actionRename` | Rename | - | D-09 |
| `QT-ScreenshotsPage-actionView_Folder` | View Folder | - | D-09 |
| `QT-ScreenshotsPage-actionCopy_Image` | Copy Image | - | D-09 |
| `QT-ScreenshotsPage-actionCopy_File_s` | Copy File(s) | - | D-09 |

### `ui/pages/instance/ServersPage.ui`

| Stable ID | Form text | Declared shortcut | Scenario |
| --- | --- | --- | --- |
| `QT-ServersPage-actionAdd` | Add | - | D-08 |
| `QT-ServersPage-actionRemove` | Remove | - | D-08 |
| `QT-ServersPage-actionMove_Up` | Move Up | - | D-08 |
| `QT-ServersPage-actionMove_Down` | Move Down | - | D-08 |
| `QT-ServersPage-actionJoin` | Join | - | D-08 |
| `QT-ServersPage-actionRefresh` | Refresh | - | D-08 |

### `ui/pages/instance/VersionPage.ui`

| Stable ID | Form text | Declared shortcut | Scenario |
| --- | --- | --- | --- |
| `QT-VersionPage-actionChange_version` | Change Version | - | E-03 |
| `QT-VersionPage-actionMove_up` | Move Up | - | E-03 |
| `QT-VersionPage-actionMove_down` | Move Down | - | E-03 |
| `QT-VersionPage-actionRemove` | Remove | - | E-03 |
| `QT-VersionPage-actionCustomize` | Customize | - | E-03 |
| `QT-VersionPage-actionEdit` | Edit | - | E-03 |
| `QT-VersionPage-actionRevert` | Revert | - | E-03 |
| `QT-VersionPage-actionInstall_Loader` | Install Loader | - | E-03 |
| `QT-VersionPage-actionAdd_to_Minecraft_jar` | Add to Minecraft.jar | - | E-03 |
| `QT-VersionPage-actionReplace_Minecraft_jar` | Replace Minecraft.jar | - | E-03 |
| `QT-VersionPage-actionAdd_Agents` | Add Agents | - | E-03 |
| `QT-VersionPage-actionAdd_Empty` | Add Empty | - | E-03 |
| `QT-VersionPage-actionReload` | Reload | - | E-03 |
| `QT-VersionPage-actionDownload_All` | Download all | - | E-03 |
| `QT-VersionPage-actionMinecraftFolder` | Open .minecraft | - | E-03 |
| `QT-VersionPage-actionLibrariesFolder` | Open libraries | - | E-03 |
| `QT-VersionPage-actionImport_Components` | Import Components | - | E-03 |

### `ui/pages/instance/WorldListPage.ui`

| Stable ID | Form text | Declared shortcut | Scenario |
| --- | --- | --- | --- |
| `QT-WorldListPage-actionAdd` | Add | - | D-06 |
| `QT-WorldListPage-actionJoin` | Join | - | D-07 |
| `QT-WorldListPage-actionRename` | Rename | - | D-06 |
| `QT-WorldListPage-actionCopy` | Copy | - | D-06 |
| `QT-WorldListPage-actionRemove` | Delete | - | D-06 |
| `QT-WorldListPage-actionCopy_Seed` | Copy Seed | - | D-07 |
| `QT-WorldListPage-actionRefresh` | Refresh | - | D-06 |
| `QT-WorldListPage-actionView_Folder` | View Folder | - | D-06 |
| `QT-WorldListPage-actionReset_Icon` | Reset Icon | - | D-07 |
| `QT-WorldListPage-actionWorldTools` | Tools | - | D-07 |
| `QT-WorldListPage-actionData_Packs` | Data Packs | - | D-07 |
