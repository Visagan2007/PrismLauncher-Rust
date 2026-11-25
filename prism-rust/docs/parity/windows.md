# Windows runtime evidence

The host ran both launchers on Windows x64 with separate disposable data directories, a dark desktop, the default English UI and 803 × 631 main-window captures. The locale was `en-IN`. Qt reported `windows11` style. The upstream build is the Windows portable MSVC debug artifact in [reference.md](reference.md). The paired Rust discovery captures use debug MSVC executable SHA-256 `c3e4098f713eeffcff24f133c041f565f622ebacf16911c90bbd009a6f13ba88`. The fixture install uses the later Rust 0.1.1 release bundle built with Rust 1.100.0, executable SHA-256 `b4fc39731f942f3e020dd5b2aafa019ab6a249a9d7d1350e95b25597849ef17d`.

Captures are in `C:/Users/Public/Documents/prism-parity-15125f1/windows-pair-6111e353/`. The corresponding data roots are `upstream-data` and `rust-data`. The files contain fixture paths under the public directory. The captures used Windows Graphics Capture through Computer Use. Its JPEG output captures the cursor and does not support pixel-exact parity claims.

| Scenario | Capture files | Observation |
| --- | --- | --- |
| Fresh profile | `upstream-first-launch.jpg` and `rust-main.jpg` | Upstream showed the language and theme setup, then offered account setup. Finish entered the launcher without signing in. Rust entered the main window directly. |
| Main window | `upstream-main.jpg`, `rust-main.jpg` | Both showed a disabled instance sidebar and an Add Instance entry point. Toolbar height, icons, artwork, empty-state copy and footer differ. |
| New Instance, Custom | `upstream-new-instance-custom.jpg`, `rust-new-instance-custom.jpg` | Both opened from Add Instance. The captured Rust frame was still loading version metadata. Dialog geometry, colors, typography, location control and footer differ. |
| Modrinth, no selection | `upstream-modrinth-discovery.jpg`, `rust-modrinth-discovery.jpg` | Both populated relevance results with matching leading projects and artwork. Both disabled OK. Upstream displays a short description with each result. Rust displays the search author. Pane proportions, row and control styling, and dialog headers differ. |
| Modrinth, selected project | `upstream-modrinth-selected.jpg`, `rust-modrinth-selected.jpg` | Selecting Fabulously Optimized suggested its name and selected `15.0.0-beta.4 for 26.3 — [Beta]` in both builds. Both enabled OK. Upstream displayed the project icon in the header and formatted the description. Rust retained its form icon and displayed plain Markdown. |
| Local Modrinth fixture | `upstream-import-prefilled.jpg`, `upstream-import-downloading-game-files.jpg`, `upstream-imported-fixture.jpg`, `rust-imported-fixture.jpg`, `Parity Fixture.mrpack` | The upstream import received the local archive through `--import`. It opened New Instance on the Import page, suggested `Parity Fixture`, and enabled OK. After OK it displayed mod progress, downloaded the game files and published the selected instance in the grid. The Rust bundle accepted the same file path through Add Instance → Import → OK and published it in the instance grid without that game-file phase. |

Whole-window RGB differences above 32 in any channel measure 13.8% for main, 22.2% for Modrinth discovery and 29.3% for Modrinth selected. The corresponding `diff-*.png` files use the decoded JPEG captures. These are baseline mismatch measurements and include the cursor.

To repeat the comparison, launch the pinned upstream executable with `--dir <disposable-upstream-data>` and Rust with `--data-dir <disposable-rust-data>`. Complete upstream setup using the default theme and choose Finish on the account page. Open Add Instance, select Modrinth, let the initial query settle, then select the same project in both result lists. The production index is mutable. Record the chosen project ID and displayed version when repeating the run.

## Local Modrinth archive comparison

With the pinned upstream launcher open on `upstream-data`, invoke the same executable using `--dir <upstream-data> --import <file-URL-to-Parity-Fixture.mrpack>`. The second process returned 0 and the first opened the prefilled dialog. Accept OK and allow upstream to finish downloading the game files. In Rust, open Add Instance → Import, enter the native absolute archive path and choose OK. The upstream archive path was supplied through its CLI because the desktop automation helper reactivated the parent and moved keyboard focus during input to the modal. No sign-in, download skip or game launch was used.

| Check | Upstream persisted state | Rust persisted state |
| --- | --- | --- |
| Pack metadata | `ManagedPack=true`, type `modrinth`, name `Parity Fixture`, empty project and provider version IDs and empty managed version name | Same |
| Pack index and override lists | `mrpack/modrinth.index.json`, `mrpack/overrides.txt`, and `mrpack/client-overrides.txt` all match the Rust files byte for byte | Same |
| Effective client configuration | `minecraft/config/test.txt` contains `client` plus newline. `minecraft/server-only.txt` is absent. | Same |
| Extracted source overrides | `client-overrides/config/test.txt` and `server-overrides/server-only.txt` remain at the instance root. | Both source directories are absent. |
| Component profile | Contains Minecraft 1.21.1 and Fabric Loader 0.16.10, metadata fields, and dependency-only LWJGL 3.3.3 and Intermediary 1.21.1 entries. | Contains the two explicit components with matching versions. |
| Instance identity and icon | The published `instance.cfg` includes a generated UUID. It omits `iconKey` and the grid displays the default grass icon. | `instance.cfg` stores `iconKey=grass` and has no UUID. |
| Game files | The game-file phase exposed Skip, downloaded required libraries and populated all 3,890 objects listed by Minecraft asset index `17.json` at their expected sizes. | The prior Rust install capture showed no game-file download phase before publication. |

Both published under `instances/Parity Fixture/` in their own data root. The capture directory contains `modrinth-fixture-structure.json` with normalized instance configuration, profile components, artifact hashes, file presence and the upstream asset-size check. UUID values were omitted. The asset probe verified presence and size. Launch and optional mod files were outside this fixture's scope. The newer package's export and update comparisons appear below.

## Repository gates

| Command | Result |
| --- | --- |
| `cargo check --manifest-path prism-rust/Cargo.toml` | Passed. |
| `cargo test --manifest-path prism-rust/Cargo.toml` | 44 passed, 3 opted-out live tests, 0 failed. Includes the Modrinth staging, request identity and archive transfer cases and the CurseForge archive preparation cases. |
| `cargo test --manifest-path prism-rust/Cargo.toml modrinth::tests::live_modrinth_modpack_metadata_and_artwork -- --ignored --nocapture` | Passed. Used the production Modrinth search, details, version, category and artwork endpoints. |
| `cargo build --manifest-path prism-rust/Cargo.toml` | Passed. Launched executable through its normal entry point. |
| `git diff --check` | Passed. Git reported line-ending conversion advisories. |
| `powershell -ExecutionPolicy Bypass -File .\scripts\bundle-windows.ps1` | Passed in the isolated `rust-bundle-build/` copy. Launched the bundled executable and verified local Modrinth fixture import through Add Instance → Import → archive path → OK. |
| macOS bundle | Pending on a macOS host. |

The synthetic archive SHA-256 is `7537e9ddb2815fcf6222eb312852baf60fb92ea15cb15cab55e693c7ee00eef6`. It has a root `modrinth.index.json` with format 1, game `minecraft`, name `Parity Fixture`, version ID `fixture-1`, dependencies Minecraft 1.21.1 and Fabric 0.16.10, and an empty file list. It has `overrides/config/test.txt` with `common`, `client-overrides/config/test.txt` with `client` and `server-overrides/server-only.txt` with `server`, each newline-terminated.

Live provider archive installation and game launch remain open. The provider archive and resource downloads use deterministic tests for byte-integrity and staging behavior.

## Work package 2

The Windows bundle rebuilt successfully from the updated source in the disposable build directory. The new executable SHA-256 is `fb3b59bb637dd66a0eea026b2661471f839d982ec711783528aaf4c977664579`. It exited 0 with `--help` and listed the import arguments. The original package 1 executable is preserved as `rust-release-package1.exe` in the capture directory.

### Local CurseForge archive

Both launchers published `CurseForge Fixture` in the instance grid from the same ZIP. The archive SHA-256 is `04dd98e18ed7b2be75c49bc93768bac6825ae515c9ec1a7e569553898513c5ee`. It declares Minecraft 1.21.1, Fabric 0.16.10, an empty resource list and an override at `overrides/config/fixture.cfg`. Upstream opened Import from `--import <file-URL>` and submitted with OK. The packaged Rust executable opened Add Instance → Import, accepted the native absolute ZIP path and submitted with OK. Both suggested the expected instance name.

The upstream profile is `cf-upstream-35f4eff3/upstream-flame-data` and the Rust profile is `rust-flame-data` under the capture directory. The upstream profile was newly initialized using the default theme. Only game asset, library and component metadata caches were copied from the earlier fixture run. The profiles used for this test had no account. Live provider discovery, CurseForge API file resolution, blocked and optional files and game launch were outside the fixture scope.

| Check | Result |
| --- | --- |
| Captures | `upstream-curseforge-import-ready.jpg`, `rust-curseforge-import-ready.jpg`, `upstream-curseforge-imported-fixture.jpg` and `rust-curseforge-imported-fixture.jpg`. |
| On-disk evidence | `curseforge-fixture-structure.json` includes normalized configuration, parsed profiles and hashes. UUID values were omitted. |
| Shared data | The `flame/manifest.json`, `flame/overrides.txt` and `minecraft/config/fixture.cfg` files match byte for byte. Both `instance.cfg` files store managed type `flame` and empty provider project and version fields for the local archive. |
| Component file | Both store Minecraft 1.21.1 and Fabric Loader 0.16.10. Upstream adds resolved LWJGL 3.3.3 and Intermediary 1.21.1 components and their cached metadata. |
| Instance identity and icon | Upstream stores a generated UUID and `iconKey=flame`. Rust stores `iconKey=grass` and has no UUID. |
| Publication | Upstream showed its game-file phase before publication. Rust published without that phase. |

### Modrinth pack export

The pinned upstream build and package 2 each imported the original `Parity Fixture.mrpack` through `--import <file-URL>` and the Import dialog. The export runs used the same upstream profile as the CurseForge test and a fresh `rust-modrinth-roundtrip-data` profile. Both launched the Modrinth export from the selected instance's Export action. The forms showed `Parity Fixture`, default version `1.0.0`, a blank summary and selected config files. Upstream's file tree checks **Mark disabled files as optional** by default. The Rust checkbox starts clear. The fixture has no disabled files or provider references.

Both exports passed ZIP CRC validation. They contain byte-identical `modrinth.index.json` and `overrides/config/test.txt` files and differ as whole ZIP containers. The index declares format 1, game `minecraft`, an empty file list and the original Minecraft and Fabric versions. The override contains the effective client configuration, `client` followed by a newline.

| Evidence | Files |
| --- | --- |
| Export forms | `upstream-modrinth-export-form.jpg`, `rust-modrinth-export-form.jpg` |
| Validated exports | `upstream-exported-parity-fixture.mrpack` with SHA-256 `98f52551caa959e84b95e7d331741afc5aaf9db3ff020ba4d0a9ff812e8f4cfa`, and `rust-exported-parity-fixture.mrpack` with SHA-256 `d1eeec536d3dc740a96ade498997551e710ea5316e98e303e87ce02ece31ade6` |
| Normalized archive contents | `modrinth-export-structure.json` |

### Modrinth update from file

After export, each `Parity Fixture` instance received a synthetic untracked config file at `minecraft/config/user.cfg` and a save marker at `minecraft/saves/ParityWorld/marker.txt`. From the instance editor, open Modrinth upstream or Managed Pack in Rust and choose **Update from File**. Select `Parity Fixture Update.mrpack`, SHA-256 `eeb7047a863942fcc521fa443529d1f8f19720e78de34744452dbec7f0c33349`. The revision keeps the same dependencies and empty file list and changes the index version from `fixture-1` to `fixture-2`. It provides new common, client and server override content at the original paths. Confirm **Yes** upstream and **Update Pack** in Rust with **Keep existing saves** selected.

| Check | Result |
| --- | --- |
| UI result | Upstream reported **Update Successful** and closed the instance editor. Its message omitted a version name for the local archive. Rust reported `Updated Parity Fixture.` and kept the editor open. |
| Instance path | Both updated the original `instances/Parity Fixture/` without creating a second instance. |
| Index and effective config | Both wrote the same byte-identical index for `fixture-2`, matching override lists and `client update` followed by a newline in `minecraft/config/test.txt`. Both kept empty provider project and version fields for the local archive. |
| Untracked content | Both preserved `user.cfg` and the save marker unchanged. Both excluded the server-only override from the game root. Upstream retained the extracted client/server source overrides at the instance root. The Rust instance has no source override directories. |
| Captures | `upstream-modrinth-managed-local.jpg`, `rust-modrinth-managed-local.jpg`, `upstream-modrinth-update-confirm.jpg`, `rust-modrinth-update-confirm.jpg` and `upstream-modrinth-updated.jpg`. |
| On-disk evidence | `modrinth-update-structure.json` contains the archive and index hashes, normalized instance metadata, parsed components and exact fixture file content. UUID values were omitted. |

Cross-import of both produced exports, published-pack version changes, optional mods, failure recovery and real game launch remain open as paired runtime checks.

## Work package 4

The reference remains the pinned Windows portable MSVC debug build. The Rust Windows bundle built from the isolated `rust-bundle-build/` snapshot. Executable SHA-256 `acb759942fa6be1bc61f8e7badc89e948bcf21788fd48ff7dd5a4e60b51848b4`. The bundled executable exited 0 for `--help`. The macOS bundle remains pending on a macOS host.

| Check | Result |
| --- | --- |
| `cargo check --offline --locked --manifest-path prism-rust/Cargo.toml` | Passed. |
| `cargo test --offline --locked --manifest-path prism-rust/Cargo.toml` | 105 passed, 8 opted-out, 0 failed. |
| `cargo test --offline --locked --manifest-path prism-rust/Cargo.toml live_public -- --ignored --skip atlauncher::tests::live_public_catalog` | Three passed. Modern FTB catalog, manifest and artwork, both public FTB Legacy lists, and Technic Platform and Solder metadata. |
| CurseForge without a key | The Windows bundle showed the CurseForge tab in New Instance and its **Open Services Settings** button opened Services. The checked-in UI test also clicks that button. Restart with a synthetic saved key constructed a client. Live discovery remains unverified. |
| Technic ZIP import | Both Windows builds opened Import from `--import`, suggested `Technic Fixture` and published the selected instance on OK. Both stored Minecraft 1.21.1, Fabric Loader 0.16.10 and the fixture config with SHA-256 `e3eb836ebf6281594856feb318feffd8b02932fe685c20a07f7377fbfe10788a`. |

The paired Technic fixture is `technic-slice4/Technic Fixture.zip`. Its SHA-256 is `1159178c74cc1effe9960ad1828a8e1bcd2b609164e79100ceb104f7f1240197`. It contains root `bin/version.json` with `inheritsFrom` 1.21.1 and library `net.fabricmc:fabric-loader:0.16.10`, and `config/fixture.cfg` with `technic fixture` followed by a newline. CRC validation passed. Use a new disposable root for each launcher, pass the fixture file URL to upstream `--import`, pass the native path to Rust `--import`, and submit Import after completing any upstream setup without signing in. Compare effective config bytes, component versions, icon and selected instance.

The completed upstream comparison used the fresh `upstream-paired-d9f97396` profile. Its initial settings contained only language and theme preferences. The owned process used the pinned executable SHA-256 `ff468ebf7875a7b4dfff255d78d3a6d4b0eab2ac588195ea159d4d7778d0e300` and the verified fixture URL. Finish completed setup without signing in. The dialog listed Technic among supported formats. The recorded Rust import copy listed Prism, Modrinth and CurseForge.

Both published `instances/Technic Fixture/` with identical relative file sets, byte-identical `minecraft/bin/version.json` and `minecraft/config/fixture.cfg`, and equivalent parsed `mmc-pack.json` profiles. The serialized component JSON bytes differ. Both store `ConfigVersion=1.3` and `InstanceType=OneSix`. Upstream generates a UUID, leaves `iconKey` unset and shows the default grass icon. The recorded Rust build uses `iconKey=technic` and has no UUID.

Evidence under `technic-slice4/` includes `upstream-technic-import-ready.jpg`, `upstream-technic-imported.jpg`, `rust-technic-imported.jpg`, `rust-curseforge-missing-key.jpg` and `technic-fixture-structure.json`. The normalized record omits UUID values. Private codes, live pack archives, gameplay and the remaining paired provider UI comparisons remain open.

## Work package 5

The release bundle built in the isolated `rust-bundle-build/` copy with executable SHA-256 `5595043fb0211a5a03ec0c3b6f3cbd24e96d58f00ff77af2cd1320792fc74266`. Its `--help` command exited 0. The macOS bundle remains pending on a macOS host.

| Check | Result |
| --- | --- |
| `cargo check --offline --locked --manifest-path prism-rust/Cargo.toml` | Passed. |
| `cargo test --offline --locked --manifest-path prism-rust/Cargo.toml` | 131 passed, 10 opted-out, 0 failed. |
| `cargo test --offline --locked --manifest-path prism-rust/Cargo.toml offline_launch_passes_exact -- --ignored` | Passed. A Rust child recorder received the expected JVM and game argv in an isolated game directory from two cached synthetic launches. It observed the single world argument `A world with spaces` and the single server argument `example.invalid:25566`. |
| `cargo test --offline --locked --manifest-path prism-rust/Cargo.toml live_prism_forge_metadata_preparation -- --ignored` | Passed. The official Prism index digests matched Forge 47.2.6 for Minecraft 1.20.1 and NeoForge 21.1.180 for Minecraft 1.21.1. Both profiles parsed through the production ForgeWrapper preparation rules. The opt-in makes metadata requests. |
| Subprocess CLI pairing | Rust debug executable SHA-256 `7dfcc87f0b889c99e40bcbab9d8cae0269533e07f75604e8b9d43418dac5168b` matched the previously recorded upstream exit codes for `--help` and `--version` (0), and `--world ParityWorld` and an unknown option (1). The product names and error wording differ. Captured outputs are under `rust-slice5-cli/`. |
| Multi-process CLI forwarding | The Rust debug executable forwarded a relative Technic import to a headless receiver, which resolved the file from the sender's working directory. The secondary relayed a synthetic reply status of 23. The release bundle then wrote the expected `live.check` marker on a fresh root and acknowledged a second packaged process's import request with exit 0. The primary was still running at acknowledgement. Logs are under `bundle-peer-63badc73/`. The smoke stopped before submitting the forwarded archive in the Import dialog. |

The current Technic code uses the default grass icon and names Technic in the Import instructions. Those fixes followed the paired capture in work package 4. Game execution with production ForgeWrapper or Minecraft content remains open.

## FTB App Import

The pinned Windows upstream executable and the Rust debug executable with SHA-256 `7dfcc87f0b889c99e40bcbab9d8cae0269533e07f75604e8b9d43418dac5168b` imported the same synthetic local FTB App instance. Both runs used disposable data directories and an isolated child-process profile. The fixture specifies Minecraft 1.20.1, Fabric Loader 0.16.10 through `.ftbapp/version.json`, `totalPlayTime=12567` milliseconds, a JVM argument and a config file. A separate source folder omits `instance.json`.

| Check | Result |
| --- | --- |
| Source discovery | Rust detected the source through the isolated profile’s `.ftba/storage/settings.json`. Upstream’s automatic list was empty under the profile override. Its folder picker accepted the fixture source. |
| Selection and missing metadata | Both listed one valid instance, filled the same name on selection and enabled OK. Upstream showed Minecraft 1.20.1 beneath the name and omitted the malformed folder. Rust displayed a count of one unreadable folder and truncated the row before its Minecraft and pack-version subtitle. |
| Publication | Upstream began downloading game files and published the instance after **Skip**. Rust published immediately. Both selected the imported instance and used the default FTB icon. |
| Files and settings | Both published `instances/FTB App Parity Fixture/` with the same relative file set. The three copied source files were byte-identical to the fixture. Both stored `ftb_logo`, `totalTimePlayed=12`, and the JVM argument `-Dftb.fixture=true` with overrides enabled. |
| Components | Both profiles declared Minecraft 1.20.1 and Fabric Loader 0.16.10. Upstream also persisted resolved LWJGL and Fabric Intermediary entries and cached dependency metadata. The Rust import profile records the two declared components. |

Evidence in `C:/Users/Public/Documents/prism-parity-15125f1/windows-pair-6111e353/ftb-app-pair-6ec52a47/` includes both selection and publication captures, the upstream game-download step, and `ftb-app-import-structure.json` with the executable and fixture hashes, copied file inventory, selected settings and component profiles. No game was launched.

## Windows launch recorder

The pinned upstream Windows executable, SHA-256 `ff468ebf7875a7b4dfff255d78d3a6d4b0eab2ac588195ea159d4d7778d0e300`, started the synthetic Java recorder in the disposable, account-free `launch-recorder-slice6/upstream-data` profile. The recorded instance config points to the generated `java-recorder.exe`, SHA-256 `9bfd35d02b96fb5ed2d3d636df179f20c78b33970df69006c80199bf1574f048`. The recorder answers the Java checker with version `21.0.5`, architecture `amd64` and vendor `Prism Fixture`. In the launch invocation it writes the argument vector, working directory and launch script, then exits without running Java bytecode.

The Minecraft 1.21.1 base patch declares `org.prismfixture:first:1`, `org.prismfixture:shared:1` and `org.prismfixture:last:1` in that order. The overlay declares `org.prismfixture:shared:2` and `org.prismfixture:tail:1`. The patches, synthetic archives and empty asset index are local to the fixture. To reproduce, point the instance's Java override at the generated recorder and run the pinned launcher with `--dir <disposable-root> --launch Launch-Fixture --world "A world with spaces" --show-window`. Finish setup without signing in, decline the account manager, choose **Play Demo**, and confirm the synthetic player name `Fixture`. The pinned process exited after the recorder finished. The disposable profile had no `accounts.json` before or after the run.

| Check | Upstream Windows observation | Rust Windows observation |
| --- | --- | --- |
| Ordered game classpath | `first-1.jar`, `shared-2.jar`, `last-1.jar`, `tail-1.jar`, then the synthetic Minecraft client. `NewLaunch.jar` precedes these entries. | The same game-library and client order. The cached Fabric overlay replaces `shared:1` in its existing position and appends `tail:1`. The losing `shared-1.jar` is absent. |
| JVM and game invocation | The JVM argv ends in `org.prismlauncher.EntryPoint`. The stdin script carries `mainClass fixture.Minecraft`, `param --username`, `param Fixture`, and the demo argument. The observed working directory was the fixture's `minecraft` directory. | Argv contains the JVM settings and classpath, then `fixture.Minecraft`, `--username` and `Fixture`. The test calls the production launcher with a synthetic session. |
| Quick Play | The stdin script has one `worldName A world with spaces` line and advertises the singleplayer and multiplayer Quick Play traits. The synthetic run covered a world target. | One launch passes `--quickPlaySingleplayer` and the single argument `A world with spaces`. A second passes `--quickPlayMultiplayer` and the single argument `example.invalid:25566`. |

The Rust check passed with `cargo test --offline --locked --manifest-path prism-rust/Cargo.toml offline_launch_passes_exact_classpath_and_quick_play_argv -- --ignored`. It uses cached synthetic Minecraft metadata, a synthetic Fabric Loader 0.16.10 profile and inert library inputs. `PrismLauncher/launcher/minecraft/launch/LauncherPartLaunch.cpp` constructs the helper classpath and entrypoint. `PrismLauncher/libraries/launcher/org/prismlauncher/launcher/impl/StandardLauncher.java` adds Quick Play flags from the launch parameters and traits. The shipped `NewLaunch.jar` has SHA-256 `3e16bbe919b39476a3ac318e8e176c9239aae2935e5743a552780f611b1139a5`. REA inventory `ev_29c967daf2271c4452bc0274f8145e975eed168017861d79c03f7dd221d83874` and occurrence view `ev_2d81eccdb4fb95bd75e39f4afbfe2ac5ef4e5bea1bc68581c31d54dcb948ead8` identify its `EntryPoint.class` and `StandardLauncher.class`. Executing the upstream Java helper and launching a real game remain open runtime checks.

Evidence under `C:/Users/Public/Documents/prism-parity-15125f1/windows-pair-6111e353/` includes `launch-recorder-slice6/java_recorder.rs`, `launch-recorder-slice6/upstream-launch-normalized.json` and `launch-graph/newlaunch-rea-evidence.json`. The normalized JSON records observed argv, cwd and the redacted launch script. It also records SHA-256 for raw `fixture.argv` (`b3930104eee6850d9f8e99bbb9599a0fb762bfe407731972f2d490c1c7995aa9`), `fixture.launch-script.txt` (`b14d07cb6912d13fde937d656c1b38f89d58d7d011d594d59899f3ff748bf0b3`) and `fixture.cwd` (`f99ebd78223c6c516ddbd03178ee73096e6d1306db2add77b9855a1489d39d16`).

### Work package 6 checks

| Check | Result |
| --- | --- |
| `cargo check --offline --locked --manifest-path prism-rust/Cargo.toml` | Passed. |
| `cargo test --offline --locked --manifest-path prism-rust/Cargo.toml` | 182 passed, 11 opted-out, 0 failed. The initial working tree passed 170 tests and had six pre-existing modified Rust files. |
| Launch recorder opt-in | Passed. In addition to the effective classpath and Quick Play arguments above, the child interleaves Log4j fragments and plain stderr. The launch log retains the plain line and writes the formatted Log4j message. |
| Forge metadata opt-in | Passed for modern Forge 47.2.6, NeoForge 21.1.180, and Forge 14.23.5.2855 and 14.23.5.2860. The two legacy profiles passed Forge's exact artifact rules for all 19 library declarations apiece. Downloads were limited to the metadata indexes and component JSON. |
| WorldSaveParse opt-in | The four pinned fixture layouts have empty `level.dat` placeholders. The Rust tests compare these as invalid metadata while retaining discoverable saves, and use synthetic gzip/NBT for positive metadata coverage. |
| Windows bundle | The recorder and parser build returned 0 for `--help`, SHA-256 `86edaa0d41ca0257f94842cf91c84d7c4d2ce8137654957d60bbcb6e77de6f14`. The final rebuild includes the console color heuristic integration and also returned 0 for `--help`. Its executable SHA-256 is `88f0de8ad67ff1c2d3b54d7319fa4a071ee6b1c693d8adb374b6e643bd6574f1`. The exact bundle and assets are retained separately under `rust-package-6-retained/`. |
| Graphify | The local structural index covers 51 Rust source files, 2,389 nodes, 7,043 edges and 89 communities. The query found `select_libraries` → `ordered_libraries` as an inferred edge, confirmed in `minecraft.rs`. Graph outputs are in `launch-graph/graphify-out/`. |

The macOS bundle and real client execution remain open. Graphify indexed Rust code with zero semantic token usage. The REA archive evidence establishes shipped class presence, and the recorded Windows process establishes the classpath and stdin handoff.

## Windows custom command recorder

The pinned upstream executable from the launch recorder comparison ran against fresh `launch-hooks-slice7/upstream-success/` and `upstream-pre-failure/` profiles. Both reuse the local Minecraft 1.21.1 patches, library fixtures and empty asset index. The profiles had no `accounts.json` before or after launch. The generated `hook-recorder.exe` has SHA-256 `84f4a10a167528698d4d6a1dd9d9874b79322711cd352286eef867d4080f5041`. It answers the Java checker, records the JVM invocation and accepts the launcher script on stdin. In wrapper mode it accepts only its own executable as the Java child and returns the child's exit status. The fixture runs no Java bytecode.

To reproduce the upstream runs, set `OverrideCommands=true` and `JavaPath` to the fixture executable in `instance.cfg`. Set the three command strings below, substituting the same executable path for `$RECORDER`. Escape interior quotes as `\"` when writing `instance.cfg` directly. Use `--dir <disposable-root> --launch Launch-Fixture --show-window` and confirm the account-free demo with player name `Fixture` as described above.

```text
PreLaunchCommand=$RECORDER pre "hook value" ${INST_NAME} literal:$FIXTURE_UNSET
WrapperCommand=$RECORDER wrapper "wrapper value" ${INST_NAME}
PostExitCommand=$RECORDER post "hook value" ${INST_NAME}
```

| Pinned upstream case | Recorded behavior |
| --- | --- |
| Successful recorder | The phases were `pre → wrapper → java → wrapper-exit → post` in the instance's `minecraft` directory. The pre-launch and post-exit commands received `hook value` and `Launch Fixture` as individual arguments. The unset `$FIXTURE_UNSET` remained literal. |
| Wrapper handoff | The wrapper received `wrapper value`, `Launch Fixture`, the recorder path and the complete JVM argument vector. Its child received exactly that JVM vector, ending in the shipped helper entrypoint. The helper stdin script carried `mainClass fixture.Minecraft`, `param --demo`, `launcher standard` and `launch`. The wrapper reported exit 0. |
| Pre-launch failure | Adding `fail-19` to the pre-launch command produced a single pre-launch event. The console reported `Pre-Launch command failed with code 19.` The wrapper, Java launch and post-exit command did not run. |

The Rust debug executable, SHA-256 `7ae1555b2fb82a0303bce8bcb2d1f9a8b7ec69446df1b0eb866e1f50e57eb47c`, ran the same recorder from a fresh `rust-demo-success/` profile. The profile uses cached synthetic Mojang metadata and the same four effective game libraries. The three command strings are local global preferences in `prism-rust.json`. With `--data-dir <disposable-root>`, select `Launch Fixture`, open the Launch dropdown, choose **Launch Demo**, enter `Fixture` and select **Play Demo**. Rust displayed `Game exited.` and the probe recorded the same phase order, hook arguments, working directory layout, environment fields and wrapper forwarding as the successful upstream run. Rust invoked `fixture.Minecraft` directly with `--username Fixture --demo`. Its classpath contains `first-1.jar`, `shared-2.jar`, `last-1.jar`, `tail-1.jar` and the synthetic client `1.21.1.jar`. No account files were present before or after launch.

The Windows Rust test `minecraft::tests::offline_launch_passes_exact_classpath_and_quick_play_argv` passed after adding custom commands. It exercises the production launch entry point with a synthetic session and cached fixture metadata. It records `pre-load → pre-launch → wrapper → java → wrapper-exit → post-exit` in the game directory. It checks that the expanded `fixture value with spaces` stays one argument, verifies `INST_NAME`, and compares the wrapped child's classpath and complete JVM and game argv for world and server targets. Its nonzero game exit suppresses post-exit. Its pre-launch exit 19 stops after pre-load and the failed pre-launch. The desktop comparison covers success on both launchers and pre-launch failure on upstream. Rust failure handling has automated coverage. Pre-load, game failure and the Rust editor controls remain open for paired desktop comparison.

All recorded processes saw `INST_NAME=Launch Fixture`, `INST_ID=Launch-Fixture`, `INST_MC_DIR` pointing to the working directory, `INST_JAVA` pointing to the recorder and `NO_COLOR=1`. The upstream `Commandline::process` source splits the configured command before expanding variables. `MinecraftInstance::createLaunchTask` places pre-launch after Java validation and schedules post-exit after `LauncherPartLaunch`. `LaunchTask::onStepFinished` advances only after success. The existing Graphify snapshot identifies the Rust `minecraft::launch` call to `run_game` as an extracted edge. The pinned executable comes from the portable package inventoried by REA under `ev_711ef383e33d1c56f63c9e01080abb1b7c3cac42092c5e91d82e8ea4f825d875`. These source, graph and archive records complement the recorder observations.

Retained evidence in `launch-hooks-slice7/` includes `hook_recorder.rs`, `upstream-hook-evidence.json` and `rust-demo-hook-evidence.json`. The upstream JSON, SHA-256 `f2c36b1af6f7aa02093b6ff56c3fc7ff6aadd6f0e4a54dd742a6a1fe3fa9de72`, contains both upstream event sequences, recorded arguments and the demo launch script with session fields omitted. The Rust JSON, SHA-256 `b2776a455bf43ebe45f51abb1e6103e7b9d46fc3f6ba81cee0530124cd552c53`, contains the normalized successful Rust event sequence and complete child arguments. The pinned process exited after the successful case. The owned failed-case and Rust processes were closed after their results were observed.

### Work package 7 checks

| Check | Result |
| --- | --- |
| `cargo check --offline --locked --manifest-path prism-rust/Cargo.toml` | Passed. |
| `cargo test --offline --locked --manifest-path prism-rust/Cargo.toml` | 207 passed, 13 opted-out, 0 failed. |
| Launch recorder opt-in | Passed after the account and window settings changes. The Java recorder observed the demo flag after the game main class, a literal offline access token value, dimensions 864 × 486, world/server arguments and the command phases described above. |
| Legacy FML preparation | Four offline fixtures and `live_official_fml_and_universal_zip_preparation` passed. The live case downloaded and checked the upstream Forge 7.8.1.738 overlay and six legacy libraries for Minecraft 1.5.2. No JAR was executed. |
| Local offline profiles | All seven account tests passed. The Rust account surface contains **Add Offline**. Legacy migration accepts records explicitly marked offline and ignores credential fields. |
| Windows release bundle | Built from the final source snapshot and returned 0 for `--help`. Executable SHA-256 `58b6f5de0a156a787a95288f41abc7a5bb2bae436dc4fc5758fdfff05661a01d`. |
| Graphify | The local AST index covered 56 Rust source files, 2,592 nodes, 7,622 edges and 92 communities. The extracted path from `minecraft::launch` covers `run_game` and the `CommandContext` used for wrapper preparation. |

REA inventoried the pinned `JavaCheck.jar`, SHA-256 `a241ff9865b1864f40abdbfa62ad56e790f46c0906c29abc86b546f7ab09d678`. Inventory `ev_60f1d22495f72e60c399e296b61f1c01a92bc8c82263e44343034be7d98c27ba` and view `ev_75b5fc1cf6a62aa5694dfd2346dd86ec4b564092bb5d4188a579f33346fb405c` identify `JavaCheck.class` and the manifest. The retained bundle is `launch-hooks-slice7/javacheck-rea-evidence.json`. A standalone `java -jar JavaCheck.jar` exited 0 and reported Oracle Java 27.0.1.1, amd64. Its output is saved in the same directory. The paired launch recorder uses synthetic Java checker results. Real gameplay and macOS packaging remain open.

## Windows legacy applet comparison

Work package 8 used Eclipse Temurin 8u512-b09 on Windows x64 and a synthetic client JAR containing two Java classes. The fixture never contacts a server. The published JRE ZIP and its downloaded bytes match SHA-256 `ae1ae12f817d7735477c6555107eece73854da0654da69077309ef9bff0b78bf`. See `legacy-applet-slice8/temurin-java8-provenance.json`. [Eclipse Adoptium release](https://github.com/adoptium/temurin8-binaries/releases/tag/jdk8u512-b09)

REA verified the upstream JAR's `LegacyProxy`, `LegacyLauncher`, `LegacyFrame` and `net.minecraft.Launcher` entries in inventory `ev_9bc4f75198b9aef573bcab5ed41fbc3739c23338b25c972c69918c810f6b226e` and view `ev_50219022b8c0e23196858038afb0821f18ef3c02b09e4373fa7f8f1211def226`. The upstream `NewLaunchLegacy.jar` SHA-256 is `44d8ba17801861ac7acee571e94c0dbf4284888575c8a0ce5ffc8991ad110b4c`. The evidence bundle is `legacy-applet-slice8/newlaunchlegacy-rea-evidence.json`. The Rust helper uses its own Java 8 bytecode and the class and stub shape Early Forge expects.

The paired normal and demo launches matched applet initialization, startup, shutdown, active state, window size, working directory, applet directory and local identity. The normal cases both delivered the synthetic server and port. The demo cases set `demo=true` and omitted server fields. Both normal headless launches fell back to the main class and preserved the argument containing spaces. Upstream passes `haspaid=true` and attempts the same fallback for headless demo. Rust leaves `haspaid` unset and reports demo initialization failure without invoking the fallback. The normalized eight-case results are in `legacy-applet-slice8/Runtime Comparison Final/synthetic-applet-evidence.json`, SHA-256 `eb33094ecb3a598dc2b661eed4edb88b9f9debacad0bbe7cf21ba6311bbe257f`. Replay with `python run-synthetic-applet.py <fresh-output-directory>` from the evidence directory.

The Rust applet path uses the verified Intel portion of the LWJGL 2.9.4 nightly component. Its classpath contains the embedded helper, JInput, JUtils, LWJGL, LWJGL Util and the unmodified or merged client JAR. The pinned upstream Launcher class checks the JVM's private static game directory field and supplies applet parameters. The Rust helper reproduces these local operations. The downloaded artifacts and native extraction passed for the Windows, Linux and macOS selections on the Windows test host. The comparison does not exercise non-Windows runtimes. [Prism Minecraft component](https://meta.prismlauncher.org/v1/net.minecraft/1.5.2.json) · [Prism LWJGL component](https://meta.prismlauncher.org/v1/org.lwjgl/2.9.4-nightly-20150209.json)

The Rust production-path test runs vanilla and Forge 7.8.1.738 with the cached synthetic client and an empty asset index. In the Forge case a later local fixture overlay keeps the synthetic classes intact after the authentic universal ZIP is applied. The test observes the real Java 8 child, an applet at 480 × 270, individual server and port parameters, the close lifecycle and six FML files present in the game directory. The tested launch path uses no account file, starts no Minecraft code and does not execute Forge loader classes. The two certificate and patch-discrepancy properties set by pinned Prism do not appear in the hash-verified 7.8.1.738 source or universal archive. The Rust launch omits both. [Official Forge 1.5.2 archives](https://files.minecraftforge.net/net/minecraftforge/forge/index_1.5.2.html)

To replay the Rust production-path test, use the retained JRE and synthetic JAR from `legacy-applet-slice8/`. The test pins the fixture JAR to SHA-256 `2516c077ee27bcd2d3fe13a10a454c115a5690cd52b699c4b3f33707507d9ddb` and downloads public FML and LWJGL artifacts.

```powershell
$env:PRISM_TEST_LEGACY_APPLET_JAVA8 = '<evidence>/java8-runtime/jdk8u512-b09-jre/bin/java.exe'
$env:PRISM_TEST_LEGACY_APPLET_CLIENT = '<evidence>/synthetic-app/Synthetic Client.jar'
cargo test --offline --locked --manifest-path prism-rust/Cargo.toml launches_the_legacy_applet_with_vanilla_and_fml_preparation -- --ignored
```

The embedded helper's SHA-256 is `7bd2fe3deae32604213006a9243376def37ccc7d26a7667a0555f60667e2c11d`. To regenerate it with the tested JDK 21.0.12, create an empty temporary `classes` directory and run the following from `prism-rust/src/minecraft/legacy_java`. Cargo builds with the checked-in helper and requires no JDK to compile the Rust launcher.

```powershell
javac --release 8 -g:none -d $classes Launcher.java LegacyApplet.java
jar --create --date '2022-01-01T00:00:00Z' --file legacy-applet.jar -C $classes .
```

### Work package 8 checks

| Check | Result |
| --- | --- |
| `cargo check --offline --locked --manifest-path prism-rust/Cargo.toml` | Passed. |
| `cargo test --offline --locked --manifest-path prism-rust/Cargo.toml` | 218 passed, 15 opted-out, 0 failed. |
| Applet and FML | Eight paired helper cases, the Rust production-path synthetic applet test and the verified LWJGL transfer and extraction test passed. The current standard launch recorder also passed. |
| Java Test Settings | Seven focused tests passed. Temurin 8 accepted a quoted property and 128/256 MiB, then rejected an invalid JVM option during the configured settings pass. |
| Console | The bounded buffer and pause/resume tests passed. Desktop scroll and Java settings controls still need paired captures. |
| Windows release bundle | Built with the checkout's `build.rs`, assets, Cargo files and 62 source entries. Executable SHA-256 `91ba367a0fd912d581c649e1cb3eb7d12d50ed1e7bf456f4a276bcddda84ee07`. |
| Graphify | `legacy-applet-slice8/launch-graph/graphify-out/` covers 61 source files, 2,689 nodes, 7,857 edges and 103 communities. The graph inferred the call from `minecraft::launch` to `prepare_legacy_fml`, confirmed directly in source. |

## Work package 9 server targeting and Java settings

The pinned Windows portable package's `Qt6Network.dll` reports version 6.11.2. Prism's `LookupServerAddress` consumes the first ordered SRV record for the default-port server target. Rust uses the system's configured DNS resolver and selects the lowest numeric priority group with Qt's inclusive weighted draw. The original host and port remain the fallback on empty answers, resolver errors or the three-second deadline. The Rust tests inject answers and check priority, weight, default and malformed-port queries, fallback, cancellation and bypass for literals and nondefault ports. The standard launch recorder and the Java 8 synthetic applet test separately verify argument handoff. No live DNS request was needed for these checks. [Qt 6.11.2 DNS ordering](https://github.com/qt/qtbase/blob/v6.11.2/src/network/kernel/qdnslookup.cpp#L74-L132)

Both the pinned `JavaCheck.jar` and the Rust checker reported Temurin 1.8.0_512, major 8, vendor Temurin and amd64 for the verified Windows runtime. Both accepted `-Dprism.fixture="with spaces"` with 128/256 MiB and rejected `-XX:BadPrismFixtureFlag` with the same JVM diagnostic. The Rust launch probe uses the console sibling for a configured `javaw.exe`, applies bounded output and waits, and keeps the selected executable for the game command. The paired checker fixture executes no game or user profile. The normalized results in `java-srv-slice9/java-check-normalized.json` have SHA-256 `ac78eda4dc0f3d8d79f4482356fd7c18d5f83236f3d185749b786a454a27cdd1`. See `verify-java.ps1` and `probe-fixture.rs` beside the results for replay.

Instance Java path, JVM arguments and memory now persist to `instance.cfg` and retain disabled values. Instance Java settings and the launch path apply the same effective overrides. The global compatibility setting and an explicit location-group override control the major-version check. A mismatch is rejected by default. Skipping the check records a warning and proceeds. The launcher continues to enforce the major version from Mojang metadata when compatibility checking is enabled. Desktop interaction and upstream allowed-major metadata remain open.

The Worlds clipboard fixture checks signed seed precedence and the optional world-generation sidecar. The selected synthetic world emits the exact decimal seed through egui. The screenshot fixture checks the native image clipboard command's decoded pixel data and preserves alpha. Both are headless tests. Native clipboard delivery remains open.

| Check | Result |
| --- | --- |
| Offline Cargo check and test | Passed. 233 tests passed, 15 opted-out, 0 failed. |
| Runtime opt-ins | The synthetic vanilla and Forge 7.8.1.738 applet launches passed. The standard launch recorder passed. |
| Windows release bundle | 65 source files matched the verified working copy when the build started. The retained executable returned 0 for `--version`. SHA-256 `668b96c40b6e718d7062fb72a96e66fe79f91b43455c90c76719ec45a86cb340`. Bundle and assets are in `rust-package-9-retained/`. |
| Graphify | The initial index had 64 code files, 2,772 nodes, 8,102 edges and 102 communities. The launch calls to the target resolver and the Java probe were confirmed in source. The graph in `java-srv-slice9/launch-graph/graphify-out/` advances with the working tree. |

## Work package 10 local Java discovery

Global **Detect** and **Installations** now run the bounded Java probe on discovered candidates in the background. The list displays verified vendor, version and JVM architecture. Choosing a result updates the Java path in the dialog. Applying Settings saves it. Candidates include the configured local managed-runtime directory, `JAVA_HOME`, `PATH` and known platform locations. The fixtures cover different JDK layouts, macOS bundles, invalid candidates, version ordering, alias deduplication, cancellation and stale requests.

The command policy blocked the optional host discovery harness before execution. The real Java 8 applet runtime fixture did pass with a configured `javaw.exe`. The actual discovery list and platform-specific location coverage remain open for paired desktop comparison.

| Check | Result |
| --- | --- |
| Offline Cargo check and test | Passed. 237 tests passed, 15 opted-out, 0 failed. |
| Windows release bundle | `rust-package-10-retained/prism-rust.exe` returned 0 for `--version`. SHA-256 `4aa324d54672b96ac480f408f69d322a0d2f99a7e0ab0f9946a3fe13a1479f4c`. |
| Graphify | 65 code files, 2,794 nodes, 8,162 edges and 101 communities. The graph extracted the call from `start_java_discovery` to `discover_java_runtimes`. |

## Work package 11 local runtime selection

Launch retains a usable configured Java at the required major. With automatic Java selection enabled, a missing or incompatible configured runtime can fall back to a verified local installation at the required major. An explicit instance Java path bypasses the search. Pre-load sees the original configured Java and path resolution runs again after the hook. Pre-launch, the wrapper, the game and post-exit receive the selected executable. The Java probe and game both strip ambient JVM options, including `JDK_JAVA_OPTIONS`. The probe retains configured JVM arguments for Test Settings, uses the console sibling only for a resolved `javaw.exe`, and detects 32-bit runtimes for the heap warning.

The Windows Java 8 opt-in uses an injected candidate list and a real Temurin `javaw.exe`, with no host discovery. It checks the failure of a missing configured runtime while detection is disabled and a successful selection of the candidate at the exact Minecraft Java major. It then launches the vanilla and Forge synthetic applets. The original standard launch recorder passed through the production entry point after the changes.

| Check | Result |
| --- | --- |
| Offline Cargo check and test | Passed. 240 tests passed, 15 opted-out, 0 failed. |
| Runtime opt-ins | The automatic Java fallback, synthetic vanilla and Forge applets, and standard launch recorder passed. |
| Windows release bundle | All 66 source files matched the isolated build. `rust-package-11-retained/prism-rust.exe` returned 0 for `--version` and `--help`. SHA-256 `16ea785b101b4c513bb3add0aa22c67b2793ffb585f87c41bfaecfe482e4ca43`. |
| macOS packaging | `bash -n prism-rust/scripts/bundle-macos.sh` passed. This host has the Windows MSVC Rust target. A macOS bundle and runtime check remain open. |
| Graphify | 65 code files, 2,803 nodes, 8,198 edges and 97 communities. The graph extracted the call from `minecraft::launch` to `select_launch_java`. |

## Managed Java installation checkpoint

The Windows x64 `jre-legacy` and `java-runtime-delta` records use Mojang's manifest format. Both component digests match the Prism index. Both manifest digests match their respective runtime records. The Java 8 manifest declares 192 files and 16 directories totaling 150,204,599 bytes. The Java 21 manifest declares 402 files and 82 directories totaling 99,041,788 bytes. Both contain `bin/java.exe` and `bin/javaw.exe`. All raw files have sizes and SHA-1 digests and use `piston-data.mojang.com`. This check fetched metadata only. [Prism Java 8 metadata](https://meta.prismlauncher.org/v1/net.minecraft.java/java8.json) · [Prism Java 21 metadata](https://meta.prismlauncher.org/v1/net.minecraft.java/java21.json)

From `java-managed-slice12/`, run `python verify-managed-metadata.py java8` and `python verify-managed-metadata.py java21` to replay the digest and Windows path checks. Run `python verify-managed-negative-fixtures.py` for synthetic manifest digest, traversal, Windows alias and file-parent rejection cases. The directory retains both official manifests and the verified layout summaries.

## Work package 12 explicit managed Java installation

On Windows x64, select **Settings → Java → Installations → Download**, choose a Mojang Java major and select **Install**. The worker reads the indexed Prism component, verifies its SHA-256, verifies the Mojang manifest's SHA-1 and validates the Windows paths and raw downloads. Every file is checked against its manifest SHA-1 and size. The installer stages the runtime under the selected managed folder, probes the staged Java executable and publishes with a single no-clobber directory move. The installed Java list refreshes after success. The active Java remains the user's selection. The upstream installer opens a separate dialog and also offers archive packages and additional vendors. [Windows no-clobber move API](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-movefilew)

The synthetic Windows staging fixtures covered success, cancellation during staging and after probing, transfer failure, and an existing destination created at publication time. UI state fixtures covered stale results, cancellation after closing Settings and refresh after publication. Network reads are bounded by their transfer timeout. A cancelled install removes its staging directory when the worker returns.

The production installer verified downloads, staged, probed and published each offered runtime in a disposable Windows directory. The Java 17 choice selects Mojang's `java-runtime-gamma`. The retained beta, gamma and gamma-snapshot records share its manifest. The temporary packages were separate from the launcher data directory. See `java-managed-slice12/live-install-evidence.json` for manifest digests and run times. The window interaction still needs a paired desktop capture.

| Java major | Mojang runtime | Verified raw files | Windows Java probe |
| --- | --- | --- | --- |
| 8 | `jre-legacy` | 192 | 1.8.0_51, amd64 |
| 16 | `java-runtime-alpha` | 400 | 16.0.1, amd64 |
| 17 | `java-runtime-gamma` | 403 | 17.0.15, amd64 |
| 21 | `java-runtime-delta` | 402 | 21.0.7, amd64 |
| 25 | `java-runtime-epsilon` | 411 | 25.0.1, amd64 |

```powershell
$env:PRISM_TEST_MANAGED_JAVA_MAJOR = '8'
cargo test --offline --locked --manifest-path prism-rust/Cargo.toml installs_official_managed_java_in_a_disposable_directory -- --ignored --nocapture
```

Set `PRISM_TEST_MANAGED_JAVA_MAJOR` to one of the five majors above to replay a live install. For the offline catalog fixtures, set `PRISM_JAVA_CATALOG_FIXTURES` to the retained `java-managed-slice12/` directory for Java 8 and 21, or its `extended-catalog/` subdirectory for Java 16, 17 and 25. The extended test checks each index-to-manifest digest chain and runs the production parser. Set `PRISM_MANAGED_JAVA_REFERENCE_FIXTURES` to `java-managed-slice12/` for the exact standalone parser counts and digests.

| Check | Result |
| --- | --- |
| Offline Cargo check and test | Passed. 253 tests passed, 19 opted-out, 0 failed. |
| Runtime opt-ins | All five disposable Mojang installs passed, and the older launcher argument recorder passed. |
| Windows release bundle | All 69 source files, Cargo inputs and the build script matched the isolated build. `rust-package-12-retained/prism-rust.exe` returned 0 for `--version` and `--help`. SHA-256 `3f5cce2c6b320b8cd6e0d14741f1120f5e3f72def8ca9e716eb835d8f556a30f`. |
| Graphify | 68 code files, 2,905 nodes, 8,501 edges and 113 communities. The graph in `java-managed-slice12/launch-graph/graphify-out/` extracted the path from `start_managed_java_install` through `install_plan` to publication. |

## Work package 13 automatic Java and main window

On Windows x64 with automatic selection and download enabled, launch installs the exact Mojang component in the Minecraft version metadata when no configured or discovered Java can be used. The manual Java 17 choice remains `java-runtime-gamma`. Launch can also select the verified `java-runtime-beta` or `java-runtime-gamma-snapshot` record when Minecraft asks for it. An explicit instance Java path continues to bypass installation.

The Windows applet opt-in used `PRISM_TEST_AUTOMATIC_MANAGED_JAVA=1`, the existing Java 8 and synthetic client fixture paths, and `cargo test --offline --locked --manifest-path prism-rust/Cargo.toml launches_the_legacy_applet_with_vanilla_and_fml_preparation -- --ignored --nocapture`. The worker used the live Mojang package through the normal install and launch code with an injected empty Java discovery result. It verified and published `jre-legacy` before starting the synthetic vanilla client. The synthetic Forge client then ran with the fixture Java. Both completed without account data.

The 803 × 631 Windows empty-window comparison uses `upstream-main.jpg` and `ui-shell-slice13/rust-baseline-empty.jpg` in the retained reference evidence directory. `ui-shell-slice13/rust-current-empty.jpg` captures the first Rust layout update. It shows the wider sidebar, edge-to-edge instance canvas, visible news strip, zero-playtime label, flat toolbar icons, and accounts fallback. Later refinements use the pinned Settings glyph, grayscale disabled grass, and the Windows Tahoma Bold font for the welcome plaque, selected by comparing the text bounds. Windows Segoe UI remains the regular interface font. The pinned reference uses Qt 6 Widgets, also observed in the executable PE imports through REA record `ev_84aee2992223ffff7df1ce6728a8e606fa5b6d6a4556e61308c2c57b7e9752d3`. The captures still show differences in native chrome, text rendering, button geometry and disabled controls.

| Check | Result |
| --- | --- |
| Offline Cargo check and test | Passed for the main window, Java, Appearance preview and Custom scroll changes. 262 passed, 20 opted out, 0 failed. |
| Runtime opt-ins | The automatic Windows x64 Java 8 install, synthetic vanilla and Forge applets, and standard launcher argument recorder passed. |
| Graphify | 70 code files, 2,964 nodes, 8,651 edges and 119 communities. `ui-shell-slice13/launch-graph/graphify-out/` includes the extracted `launch_with_java_discovery` call to `install_launch_java`. |
| Windows release bundle | All 239 inputs matched the isolated build. `rust-package-13-retained/prism-rust.exe` returned 0 for `--help` and `--version`. SHA-256 `d39829758d275d98a6627205fdc905ec1cc6e8c5ae770d6fb7bf0c1929a94c35`. This build predates the requested cat removal. |
| Packaged desktop | `ui-shell-slice13/rust-release-empty.jpg` captures the refined main window. The package opened the detached Custom dialog and listed Minecraft versions. The automated wheel regression verified the fixed footer and access to the lower loader options. |
| macOS packaging | The bundle script passed Bash syntax checking. Building and running the macOS bundle still require a macOS host. |

## Cat removal and Add Instance checkpoint

The Windows bundle in `rust-package-14-retained/` passed `--help` and `--version` and opened a disposable profile seeded with `EnableCat=true`, `TheCat=true` and prior background settings. The toolbar and canvas stayed cat-free, and Settings → Appearance offered no cat controls. See `ui-shell-slice13/rust-cat-removal-empty.jpg` and `ui-shell-slice13/rust-cat-removal-appearance.jpg`. SHA-256 `a055eb9181b32fa450fcd76b740e439b5cd904605b6e2322c47f8917316bac3e`. The offline suite at the cat-removal checkpoint passed 263 tests, with 20 live or external cases opted out.

The Add Instance header accepts a new group by typing and still lists existing groups. The Custom page updates suggested names after a loader version is selected. The selected loader component is staged with the instance before publication. Offline fixtures check persisted groups, exact component profiles for Fabric, Quilt, Forge, NeoForge and LiteLoader, and invalid loader rejection. F5 refresh reloads the instance list while retaining a valid selection.

`rust-package-15-retained/` was built with 237 verified source and asset inputs and returned 0 for `--help` and `--version`. SHA-256 `ac4ebd3bb190323affa2e2ad2e8ff6c0c80c8fde36466e1f727339e797772651`. The packaged Add Instance dialog measured 733 pixels across including the Windows frame and suggested `26.3 Fabric` after selection of a Fabric release. See `ui-shell-slice13/rust-package-15-custom.jpg`. This capture used the live public version list. The reference Custom capture used an empty version list.

After this bundle, the Rust grid gained the Ungrouped heading, a name-only selection highlight and the default grass icon. The status strip uses the playtime visibility and duration options for the same instance description. The Add Instance name selects the suggested text on first focus and preserves user edits on later focus. The integrated offline suite passed 271 tests, with 20 opted out.

`rust-package-16-retained/` passed `--help` and `--version`. SHA-256 `457a517d8525c23e794c260dbf9914b76fc5dc8e3b1b1ffa4a93e0b086c2b24b`. Compare `ui-shell-slice13/rust-package-16-populated.jpg` with `upstream-imported-fixture.jpg` at 803 × 631 pixels. Both show the Ungrouped header, grass icon, green name-only selection, selected sidebar and Minecraft version in the status strip. The Rust first icon and selection sit about two pixels higher, and text and button glyphs still differ.

Group visibility now uses the upstream `groups.<name>.hidden` and `ungrouped.hidden` fields. The read and write tests preserve existing group metadata. This change passed `cargo check` and the integrated offline suite with 272 passed and 20 opted out.

`rust-package-17-retained/` rebuilt the group visibility checkpoint and passed `--help` and `--version`. SHA-256 `4d3294b7d626d214d1c4ec2eea515c2d57dddd9e699e37efdfe2b3f12cb974e3`. The build opened a fixture seeded with `ungrouped.hidden=true`. Clicking the heading expanded the grid and cleared the saved `hidden` field while preserving extra metadata. See `ui-shell-slice13/rust-group-restored-collapsed.jpg` and `ui-shell-slice13/rust-group-restored-expanded.jpg`.

`rust-package-18-retained/` includes the grid spacing and name wrapping changes. The fixture in `ui-shell-slice13/rust-package-18-wrapped-grid.jpg` shows the single-line selected name and a three-line name with icons aligned along the same row. `--help` and `--version` returned 0. SHA-256 `324d73db8029ed4247dcf4259f713e4697fad30e2ab4402e41645baaba6c3cf5`. The final source passed `cargo check`, 272 offline tests, and `git diff --check`, with 20 opt-in tests skipped.

## Grid actions and Custom templates

The disposable Windows fixture opened the Worlds context menu, then opened Pick Icon with its persisted diamond icon selected. Captures are `grid-actions-slice19/rust-group-menu.jpg` and `grid-actions-slice19/rust-group-icon-picker.jpg`. The fixture executable SHA-256 is `955fab930eb5757016eec92eb9f2a9afcd1ae1fb5baf8884a5de26242dc9777e`. Rename, delete, icon mutation, and menu hit regions are covered by offline tests. Child-process tests exercise the start and exit events behind the tile badges. Checkbox tests drive the actual Custom creation route with and without the template enabled.

`cargo check` and `git diff --check` passed. The integrated test suite passed 281, with 20 opt-in tests skipped. The local Graphify update contains 3,010 nodes, 8,832 edges and 105 communities. REA read the Windows resource table of the pinned upstream executable at SHA-256 `ff468ebf7875a7b4dfff255d78d3a6d4b0eab2ac588195ea159d4d7778d0e300`. Its resource and icon-group observations are saved under evidence `ev_1eda32244182125757ac782df0bf7637b3f4a2c6f077d63ce44dd271ddacc301` in `grid-actions-slice19/reference-pe-resources.json`. The Qt grid controls and tile icons are traced to the supplied source.

The offline release build in `rust-package-19-retained/` returned 0 for `--help` and `--version`. SHA-256 `ba0c316c72fffb9ef3a630b40e70abe0a75f30df854ba10709e017c3ca711ffd`.

## Icon picker and shortcut checkpoint

The shared picker lists the 58 built-in instance icon keys from the pinned Qt resource list, including 39 packaged bitmap files at their original resolutions. It supports local imports, search and categories, file removal, external folder refresh and file drops. Setup for Windows shortcuts now uses the same picker and carries the selected icon into a native `.lnk` file.

The integrated Cargo run passed 310 tests with 22 opt-in cases skipped. The retained shortcut test also passed when run separately. REA examined `shortcut-backend-slice20/World in München.lnk` and confirmed the Unicode title, launcher arguments, working directory and icon path. The production writer's Win32 read-back test passed the argument vector through the launcher's CLI parser. The evidence record is `ev_a130d948e8acdf205449988e6b00c454710d126f42082a936efeb9770af6e25e`, retained in `shortcut-backend-slice20/shortcut-rea-evidence.json`. Fixture SHA-256 `2773c314e4ed4990edd02097d05b93f114274de008416300a8c76ed3af5ad074`. The shortcut targets the test executable and was inspected without execution.

The local code-only Graphify build at `icon-shortcut-slice20/launch-graph/graphify-out/` contains 3,290 nodes, 9,587 edges and 113 communities. It extracted the shared picker call and the connection from shortcut icon export to the bitmap catalog. The Graphify app connection requires reauthentication.

`rust-package-20-retained/` passed `--help` and `--version` at SHA-256 `bf3f196b6343e415271e8385eb887419c6c3622a3ba891079c6c1b76506cd5f5`. `icon-shortcut-slice20/rust-shortcut-dialog.jpg` records Create Instance Shortcut opened from the instance toolbar. Opening its picker revealed a clipped footer in the shorter window. The picker was adjusted to reserve space for the footer before laying out the grid.

## Selective instance copy checkpoint

`rust-package-21-retained/` combines the picker fix with the eight standard Copy Instance choices. It passed `--help` and `--version` at SHA-256 `c6f12a205bbd4da0ee978dc0f965607c8d31720e913729022c132a004c0ee6d0`. In the packaged Windows app, Copy game options was cleared on a disposable instance before confirming. The copy appeared in the grid, its `minecraft/options.txt` was absent, and the original file still contained `guiScale:3`. Captures are `icon-shortcut-slice20/rust-copy-dialog.jpg` and `icon-shortcut-slice20/rust-copy-completed.jpg`.

The combined offline suite passed 312 tests with 22 opt-in cases skipped. It covers selection of all eight copy options across both supported game-directory layouts and the picker footer in a short window. `cargo check` and `git diff --check` passed. The refreshed local graph at `icon-shortcut-slice20/launch-graph/graphify-out/` contains 3,292 nodes, 9,606 edges and 107 communities. Link and reflink copy modes and paired visual comparison remain open.
