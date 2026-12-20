# Prism Launcher (Rust) README redesign plan

**Purpose**

Give a first-time player a clear route from the [project page](../README.md) to a running Minecraft instance. Give returning players and contributors direct links to the controls, commands and implementation details they need.

## 1. Design around real tasks

| Reader | Question to answer | How to tell the page works |
| --- | --- | --- |
| New player | Which file should I download? | They can identify their OS and processor, choose a package and find a fallback link to the release. |
| Prism user | What happens to my existing worlds? | They can distinguish profile migration, archive import, a separate copy and a linked copy. |
| Modpack player | How do I install a pack and keep it current? | They can pick a provider, deal with missing files and tell which packs have an update page. |
| Server regular | Can I skip the instance picker? | They can adapt a launch command using the same instance name as the screenshot. |
| Contributor | How do I build and investigate a difference from upstream? | A release link lands on runnable build instructions, followed by test commands, the relevant Rust modules and the parity audit. |

## 2. Compose the opening screen

1. **Lead with the existing identity.** Use the [banner](../assets/docs/banner.svg) at the width of the Markdown column. Keep its prism, Rust gear, dark background and spectrum line together. Supply the project name as heading text or an accessible image alternative. Include the name in prose for text-only readers.
2. **Give one concrete reason to use the launcher.** Explain how a player can try a modpack while keeping a survival game separate. Introduce the term *instance* with familiar examples of what it contains.
3. **Make the project relationship clear.** Identify the independent Rust implementation and link upstream. Treat visual and functional parity as the goal. Link the audit where readers can see the verification scope.
4. **Make the primary action obvious.** Center the existing green download button and send it to the latest release. Place a short row of wrapping text links beneath it. Include a way to choose a platform without opening the full list of release assets.
5. **Show a populated launcher.** Use the same selection and grouping in both themes. Put the caption immediately below the image. Carry the selected tile name through the setup walkthrough and commands.

## 3. Use the launcher as the visual guide

| Element | Treatment | Reason |
| --- | --- | --- |
| Header and footer | Use the bundled banner and a single [spectrum divider](../assets/docs/divider.svg) near the footer. | Carry the app's identity through the page without adding decorative sections. |
| Main window | Use a GitHub-compatible `<picture>` with the [dark capture](../assets/docs/launcher-dark.png) for dark mode and the [bright capture](../assets/docs/launcher-light.png) as fallback. | Show the actual Rust app in the reader's preferred color scheme. |
| Icons | Draw from the launcher's own instance, provider and toolbar assets. Keep them small, give decorative icons empty alt text and pair each with a written label. | Help readers recognize the control they will see in the app. |
| Navigation | Use native heading links and intentional aliases for previous bookmarks. Keep useful destinations outside collapsed sections. | Preserve links from other documents and allow direct access on narrow displays. |
| Steps and shortcuts | Bold the visible controls, use arrows for short paths and render keys with `<kbd>`. Put commands in language-tagged fences. | Let readers distinguish a button, a key and a command at a glance. |
| Reference material | Use short Markdown tables and descriptive `<details>` summaries. Keep required steps, update warnings and limitations visible. | Make the main route easy to scan while retaining the detailed reference. |

### Screenshot preparation

1. Build a separate debug executable with the vendored eframe screenshot feature. Use a temporary build directory and launch with an explicit `--dir` pointing to disposable sample data.
2. Populate **Singleplayer**, **With friends** and **Workshop** with six, five and four sample instances. Give each a distinct bundled icon. Select **Cedar Vale** so the right toolbar and status bar have context.
3. Use the same window size, toolbar arrangement, language and selection for both shots. Switch the widget theme between **Bright** and **Dark**. Capture the launcher viewport directly, without a desktop background, personal accounts or overlays.
4. Inspect the labels at the size GitHub displays them. Check the last row, the action column and the status bar for cropping. Use a text caption and an alt description so the screenshot is optional for following the steps.
5. Refresh both captures together when the main window changes. Keep the sample names in sync with the walkthrough and commands.

## 4. Write in reading order

| Section | Content to keep visible | Additional detail to reveal on demand |
| --- | --- | --- |
| Download | Windows installer, macOS disk image and Linux AppImage links for each architecture, with ZIP and Debian alternatives. Explain Apple Silicon and Intel naming. | Linux portable archives, standalone options, checksums and release history. |
| First launch | Optional migration, language, Java, appearance, account choice, **Add Instance** and **Launch**. | Manual Java installation, account management and legacy runtime guidance. |
| Instance tour | Make a separate test copy, add a mod, join a world and locate the game log. | Conditional editor pages, component controls, overrides, shortcuts, resource updates and sharing. |
| Modpacks | Choose a catalog or import an archive. Explain the two managed providers and the **Apply Update** step. | Manual downloads, service configuration, export choices and provider-specific behavior. |
| Storage and updates | Default locations, explicit directory selection and how to update by installation type. | Portable markers, package layout and fallbacks. |
| CLI | Give launch, server, world, editor and import examples. Distinguish read-only updater checks from installation. | Option aliases, instance lookup, updater selection, version targeting and exit codes. |
| Build and contribution | Put prerequisites before Cargo commands. Include checks, the source map, the verification scope and a useful issue-report checklist. | Bundle, stage and smoke-test commands with their platform prerequisites. |
| Credits | Keep the GPL license, artwork adaptation, notices, corresponding source and independence statement easy to find. | Link detailed attribution in the existing notices file. |

### Keep examples connected

Start with **Cedar Vale** as an ordinary custom instance. Set up **Cedar Vale Test** with **Copy files** and **Copy saves**. Explain the effect of links before recommending experiments. Reuse **Cedar Vale** for commands that take an instance name and make it explicit when a world folder or server address must be replaced. Give a separate route for readers who already have a pack archive.

## 5. Check claims against the repository

| Decision | Primary evidence | What to check when updating |
| --- | --- | --- |
| Release assets | [Release workflow](../.github/workflows/release.yml) and [published files](https://github.com/Visagan2007/PrismLauncher-Rust/releases/latest) | Verify every suffix and CPU name. Use moving release links for downloads and a version-specific link only for historical behavior. |
| Wizard and Java | [Quick Setup](../src/ui/setup_wizard.rs), [runtime mapping](../src/java/managed/mod.rs) and [Java dialog](../src/ui/java_discovery.rs) | Match checkbox labels. A supported architecture still needs an available runtime for the chosen version. |
| Profiles and instances | [Migration](../src/ui/profile_migration.rs), [store](../src/instances/mod.rs) and [copy dialog](../src/ui/dialogs.rs) | Check discovery rules, folder precedence, file sharing and the exact copy options. |
| Providers and editor | [New Instance](../src/ui/new_instance_dialog.rs), [editor](../src/ui/instance_editor.rs) and [pack updates](../src/ui/managed_pack.rs) | Separate catalog support from managed updates. Use visible tab names. Check which pages depend on the instance. |
| Commands | [Parser](../src/system/commandline.rs), [startup](../src/main.rs) and local help output | Test basic help and version commands. Check updater availability against the release tag before calling it a released feature. |
| Build and verification | [Manifest](../Cargo.toml), [scripts](../scripts/) and [parity audit](prism-upstream-parity-backlog.md) | Check the binary name, locked dependencies, target platforms and limits of native or live-service verification. |
| Attribution | [License](../LICENSE) and [upstream notices](../UPSTREAM-NOTICES.md) | Keep the application code and artwork terms distinct. Preserve the upstream credits and the Rust gear modification. |

## 6. Acceptance checks

- [x] Render the README in light and dark modes at a typical repository width and a narrow phone width. Confirm the correct screenshot loads and the page has no horizontal overflow.
- [x] Read only the visible sections. A player should be able to install the launcher, create an instance, launch it and find the logs without opening technical references.
- [x] Expand every disclosure. Check tables, fenced commands, shortcut keys, link wrapping and the next heading after each disclosure.
- [x] Check internal fragments, relative paths, image dimensions and alt text. Preserve [the release workflow's build link](../README.md#build-and-run) and [the audit's platform link](../README.md#platforms).
- [x] Compare every direct download target with the assets on the latest release. Keep the release page as a fallback if the naming scheme changes.
- [x] Compare CLI examples to local help and source. Confirm the updater warning appears before any install command. Do not install a release to test the documentation.
- [x] Review the diff for personal data, unintentional source changes and lost guidance. Keep the two screenshots, README and this plan together in the review.
