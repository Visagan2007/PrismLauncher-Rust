# Prism Launcher (Rust) optimization report

The [section AE candidate](#ae-twentieth-optimization-pass) fixed the one-second CPU regression in the 250-instance Windows idle test. In four matched background rounds, the median peak fell from 109.38 to 23.44 ms. Section AE also records the higher bursts observed when the launcher gained focus. The [section Z distribution](#z-fifteenth-optimization-pass) remains in place.

## Task status

The most recent seven items are the fixed checklist. Prior opportunities in section K are historical. A smaller allocation count alone does not establish lower process CPU or RAM.

| Item | Status | Evidence or remaining work |
| --- | --- | --- |
| Reduce temporary allocations | Verified in scan tests | At 250 instances the listing requested 60.23% fewer bytes and startup recovery requested 98.83% fewer. See section AB. |
| Reduce unnecessary redraws | Verified | Unchanged resource refreshes no longer request an additional redraw. Changed rows still repaint. |
| Improve 250-instance startup and scanning | Verified in paired trials | Lower median CPU and readiness time in section AC. Four of six pairs improved. |
| Resolve idle CPU spikes | Verified for 250-instance Windows idle scans | Section AE reduced the one-second peak versus AD in all four matched background rounds. Quiet foreground sampling also improved. Separate foreground UI bursts remain unexplained. |
| Share cached mod icons | Verified | Fresh and reopened rows share icon data. Settled private memory fell in every pair. |
| Improve first-time Mods loading | Verified | Section AD reduced first-row time by 33.74% and CPU time by 22.97% for 1,000 uncached mods. All six pairs improved. |
| Further compiler and linker tuning | Experiment complete | Five folding passes saved zero bytes. Kept the existing settings. |

Earlier completed work includes reuse of startup settings (T), grid indices (O), off-screen tile work reduction (U), worker reuse, conditional sorting and keyboard focus checks (V), dependency index reuse (W), resource comparisons (X) and screenshot row reuse (Z). Earlier proposals for extended cache retention testing and world scan profiling remain unverified.

## Detached-window fix

Saved geometry now applies only at window creation. The previous Edit Instance window alternated between two sizes after a single resize. On the fixed release, Edit Instance, Settings and New Instance each held one rectangle for 80 samples after opening and 80 after resizing. All 961 active tests passed, with 57 ignored. The regression test covers fractional scaling at 125% and 150%.

The detached-window build used as the section Q baseline has EXE SHA-256 `8f6b3e49fd724cb23e68c884df3db2b6bf720099a7b9b67ad1340d9ae60a49e4` and portable ZIP SHA-256 `2b1e311b040695e7723c19e6271f5460605382a1dad5695b0429b959250341fd`.

## A. Executive summary and scope

- Baseline commit `dbde3009e2388e542bc3debb987efddd23b7738a`. The working tree was clean when the audit began.
- Windows x86_64 MSVC, Rust 1.100.0, LLVM 23.1.5, Cargo 1.100.0. The application is a single Rust 2024 binary using eframe/egui 0.31.1, Glow and platform accessibility support.
- The changes concentrate on application artwork startup, screenshot decoding, skin lookups, the Windows bundle and Release code generation. The exercised features retain their expected behavior. Data formats, licenses, dependency versions and target-specific implementations are retained.
- The selected Windows Release EXE decreased from 42,810,880 to 32,253,440 bytes (24.66%). The local bundle decreased by 30.92% and the portable ZIP by 21.50%. A fresh Release target rebuilt the same EXE size in 358.37 seconds.
- The native Windows host permits local tests and Release execution. Live provider accounts, game installations, all accessibility interactions, clean Windows VM installation, and native Linux/macOS packaging are unverified. The existing upstream parity backlog is broader than this optimization audit.

## B. Baseline and final metrics

Measurements use the application Rust sources (`src/**/*.rs` and `build.rs`), locked dependencies and byte lengths. Source bytes normalize CRLF to LF to eliminate differences caused by the local Git checkout settings. Physical lines include tests and comments. Nonblank lines include comments. Function declarations are counted by a line-based expression, so multiline or differently spelled declarations may be omitted.

| Source/graph metric | Baseline | Final | Savings (before − after) |
| --- | ---: | ---: | ---: |
| Rust files | 184 | 184 | 0 (0%) |
| Normalized source bytes | 7,270,660 | 7,269,313 | 1,347 (0.02%) |
| Physical lines | 184,674 | 184,650 | 24 (0.01%) |
| Nonblank lines | 174,835 | 174,805 | 30 (0.02%) |
| Function declarations | 4,992 | 4,999 | −7 (−0.14%) |
| Production lines in three changed Rust files | 1,365 | 1,289 | 76 (5.57%) |
| Production bytes in three changed Rust files | 54,752 | 50,478 | 4,274 (7.81%) |
| Duplicate source windows (extra occurrences) | 332 | 315 | 17 (5.12%) |
| Distinct duplicate source windows | 288 | 271 | 17 (5.90%) |
| Direct normal dependencies, all targets | 52 | 52 | 0 (0%) |
| Windows normal graph packages including root | 356 | 356 | 0 (0%) |
| Total lockfile packages | 623 | 623 | 0 (0%) |

The duplication screen counts exact overlapping ten-line windows after trimming whitespace and removing blank/comment-only lines, retaining windows whose combined length exceeds 250 characters. Both snapshots include tests. This is a comparable screening count, with 105,478 eligible windows at baseline and 105,511 at final. It does not quantify semantic duplication. Production line counts exclude the three files' trailing unit-test modules.

| Windows production metric | Baseline | Final | Savings |
| --- | ---: | ---: | ---: |
| EXE bytes | 42,810,880 | 32,253,440 | 10,557,440 (24.66%) |
| Local bundle bytes | 46,772,216 | 32,312,333 | 14,459,883 (30.92%) |
| Local bundle files | 573 | 3 | 570 (99.48%) |
| Portable ZIP bytes | 16,160,972 | 12,686,116 | 3,474,856 (21.50%) |
| Portable ZIP files | 4 | 4 | 0 (0.00%) |
| Packaged DLL bytes | 0 | 0 | 0 (N/A) |
| Legal notice bytes | 58,893 | 58,893 | 0 (0.00%) |

The original local bundle size is the measured original EXE, two notices, and the complete 570-file source asset tree summed exactly as the original bundle script copied them. The final bundle was built directly with the updated script. The ZIPs were both actually produced using the same compression implementation and payload entries. Installer and installed size are NOT MEASURED because NSIS and an isolated Windows installation environment were unavailable.

| Release variant | EXE bytes | Build time | Configuration |
| --- | ---: | ---: | --- |
| A / C original speed profile | 42,810,880 | 442.84 s | Clean Release target, all crates opt 3, thin LTO |
| D size/speed application trial | 34,547,712 | 282.71 s | Existing Release dependency artifacts, app opt s, thin LTO |
| B smaller application trial / selected | 32,253,440 | 270.17 s | Existing Release dependency artifacts, app opt z, thin LTO |
| B selected clean rebuild | 32,253,440 | 358.37 s | New Release target, app opt z, thin LTO |

The two application-only recompiles have different cache states from the original clean build. The observed clean Release duration decreased by 84.48 seconds (19.08%) in a fresh target directory. Both builds reused downloaded crate sources, and concurrent audit activity differed, so a repeatable isolated build-speed improvement is unverified. The size-s trial includes the artwork/skin improvements and precedes screenshot decoder consolidation. A cached Release build for the final bundle took 0.80 s (1.29 s including copy/notice packaging).

The app-only opt 2, full LTO, whole-dependency opt s/z and alternative codegen unit counts remain NOT MEASURED. The selected profile keeps thin LTO, one codegen unit, existing symbol stripping and panic behavior. It delivered the smallest measured EXE while preserving the tested behavior and without a meaningful initialization regression in the measured profiles. Further size-profile trials require more workload and native-target coverage.

## C. Discovery, dead-code review and asset inventory

| Area | Role and review |
| --- | --- |
| `src/main.rs`, `src/build_config.rs`, `src/system/` | Internal hosts and helper modes, CLI, native GUI startup, configuration, account and token storage, HTTP/TLS/proxy/cache, filesystem, desktop integration and updater. Reviewed entry points, dependency use, compiler diagnostics and test results. |
| `src/ui/` | eframe shell, dialogs, instance editor, provider pages, custom widgets, appearance, accessibility and locale. 72 Rust files, approximately 4 MB including UI test modules. Focused comparison of artwork and screenshot pipelines. |
| `src/instances/`, `src/worlds/`, `src/skins/` | Persistent instances, resources, import/export, legacy formats, INI and NBT, icons, worlds and skin/cape management. Reviewed dependency use and tests, plus borrowed-name lookup paths. |
| `src/minecraft/`, `src/forge/`, `src/java/` | Managed Java, game metadata, loaders, downloads, assets/libraries, Java process hosts, logs and legacy compatibility. Reviewed module structure, duplicated paths and regression status. |
| `src/platform/`, `src/services/` | Pack/resource providers, updater, news, paste/upload services and catalog metadata. Reviewed duplicate transfer patterns and tests. |
| `assets/` | 570 files, 3,902,443 bytes. Theme icons, instance images, app icons and README illustrations. Launcher-owned runtime assets are embedded through `include_bytes!` and `include_str!`. Source files preserve their existing layout and attribution. |
| `vendor/` | 53 files, 600,718 bytes. Local eframe and AccessKit accessibility fixes and Linux `zbus_xml` compatibility/security parser patch. Preserve all three patches. |
| `scripts/`, `packaging/`, `.github/workflows/` | Windows bundle, NSIS installer, portable ZIP, native Linux packages and AppImage, macOS bundle and release workflow. Release workflow remains intact. |
| `PrismLauncher/`, `graphify-out/`, `target/`, `output/` | Upstream reference, generated graphs, generated build products and local outputs respectively. Excluded from application source metrics. |

The baseline compiler and Clippy emitted no dead-code or unused-import diagnostics. The final `cargo clippy --locked --bin PrismLauncher-Rust -- -W unused_crate_dependencies` emitted no unused dependency diagnostic and the same 31 regular warnings. A repository-wide identifier scan of Rust public function declarations found no functions with a unique name occurrence. This is a screening result because macro expansion, same-name methods, target-specific code and tests can conceal unused code. The scan produced no proven unused standalone functions suitable for removal.

| Removed or consolidated | Evidence and reason | Verification |
| --- | --- | --- |
| `src/ui/artwork.rs::load_png_toned` | Private callers all requested normal/disabled pairs with linear filtering. The previous implementation decoded the same bytes twice. Replaced by the paired loader. | Exact RGBA and texture-filter comparison, including partially transparent pixels. |
| `src/ui/artwork.rs::new`, `set_icon_theme` duplicated SVG/PNG branches | Normal and disabled artwork share a deterministic raster and differ only in the established grayscale transformation. Custom and embedded payloads use the same pair uploader. | Independent render comparison for every startup SVG, theme/shell tests. |
| `src/ui/screenshot.rs::decode_thumbnail_rgba` and `decode_image` duplicated PNG decoding | Both paths had identical file metadata, bounded reads, image limits, pixel count and decoder validation. A shared `decode_bounded_png` preserves the different extension errors and clipboard alpha handling. | Invalid and oversized PNG tests plus thumbnail dimensions, RGBA bytes and clipboard payload. |
| `scripts/bundle-windows.ps1` recursive copy of the source assets tree | The official NSIS/portable release payload already contains the executable and the two notices. Launcher runtime art is embedded and source illustrations are documentation resources. | Bundle payload inventory and isolated native startup from the packaged executable. |

There are 92 groups of byte-identical assets containing 366,486 redundant source bytes by SHA-256. Their names encode themes, sizes and fallbacks and may be consumed by asset tooling. Runtime SVGs contain zero nonlocal `href` references in a lexical scan. The assets are retained. No user data, vendor file, source asset, generated output or test was deleted.

## D. Consolidated implementations and equivalence

- `Artwork::load_svg_pair` renders at the existing 96 px size, uploads the original premultiplied pixels, and applies the original Qt-compatible disabled grayscale curve to that buffer. PNG uses the existing unmultiplied conversion and disabled curve. SVG-only grayscale and native Windows stock behavior retain their previous math. Custom file paths and texture names remain the same.
- `Artwork::load_icon_pair` consolidates static, custom and macOS stock texture insertion. Invalid assets retain their fallback behavior. The tests compare both paired textures with independently rasterized originals, including texture options and alpha.
- `decode_bounded_png` centralizes screenshot PNG validation and decoding. The same 64 MiB file-size, maximum dimensions, pixel count, and decoder allocation bounds are enforced on both paths. Clipboard image copy retains the original straight-alpha representation, and thumbnails retain their existing resizing method.
- `SkinList` uses the existing borrowed `SkinModel::name_str()` for read-only comparisons and lowercase keys. It preserves case handling, first-match lookup order, and ownership of names passed to persistence and UI state.

## E. Dependency audit

There are 41 unconditional direct declarations and 52 distinct direct normal dependency names across all target tables, plus two distinct development dependency names (`windows` adds test-only features). The locked graph contains 623 package entries, including 356 unique native Windows normal package entries when counting the application root.

| Dependency families | Existing consumers and rationale |
| --- | --- |
| `eframe`, `image`, `resvg`, `rfd`, `raw-window-handle`, `accesskit_consumer`, platform clipboard/menu/Windows/Objective-C crates | GUI, icon and skin decoding, custom SVGs/text/raster assets, file dialogs, assistive technology, native messages and clipboard. Retain format, accessibility and platform features. |
| `reqwest`, `tokio`, `mio`, `hickory-resolver`, `base64`, `rsa`, hash implementations, `rand`, `uuid` | HTTPS, HTTP/2, SOCKS and certificate roots, DNS SRV, loopback services, authentication, archive checksums, IDs and cryptographic verification. Retain established security and compatibility paths. |
| `zip`, `flate2`, `lzma-rust2`, `tar`, `tempfile`, `trash`, `cesu8` | Game/runtime/pack formats, bounded extraction, atomic persistence, trash and NBT/Java encoding. Formats are part of compatibility. |
| `serde`, `serde_json`, `toml_edit`, `roxmltree`, `regex`, `semver`, `anyhow`, `log`, `shlex`, `qrcode` | Metadata, local settings, catalogs, loaders, diagnostics, shell argument handling and login QR codes. |
| `jiff`, `sys-locale`, `icu_locale`, `icu_decimal`, `icu_datetime` | Regional number, date, time and locale formatting, including translated UI. ICU data is important for offline regional formatting. |
| `jni`, `sysinfo`, `libc`, `libloading`, `zbus`, `muda`, platform libraries | Legacy Java launch, memory detection, native file/process operations, Linux desktop and macOS menu integrations. |

All direct dependencies have source references when target-specific code and the hyphen/underscore crate aliases are included. No crate version, feature or lockfile was changed. Duplicate transitive versions of digest, SHA, image ecosystem, Windows interfaces and related crates have independent consumers with fixed API versions. Removing or merging them would require compatibility work beyond the evidence collected. No dependency savings are claimed.

## F. Executable and distribution composition

The original profile used `opt-level = 3`, thin LTO, one codegen unit and stripping. Trials applied size optimization only to the application crate, keeping the existing speed optimization on dependencies such as the TLS, compression and image libraries. Panic behavior and Windows executable resources remain at their existing settings.

| PE section / component | Baseline bytes | Final bytes | Savings |
| --- | ---: | ---: | ---: |
| .text | 30,163,968 | 20,229,632 | 9,934,336 (32.93%) |
| .rdata | 11,655,680 | 11,055,616 | 600,064 (5.15%) |
| .data | 19,968 | 19,968 | 0 (0.00%) |
| .pdata | 835,584 | 808,960 | 26,624 (3.19%) |
| .rsrc | 35,840 | 35,840 | 0 (0.00%) |
| .reloc | 98,816 | 102,400 | -3,584 (-3.63%) |
| Headers/alignment/other | 1,024 | 1,024 | 0 (0.00%) |

The .text reduction accounts for most of the EXE savings. The ordinary PE DLL import set is identical (34 imported names), including system Windows APIs and VCRUNTIME140.dll. No DLLs are shipped in either ZIP or local bundle. Dynamic loading and clean-machine runtime prerequisites are unverified. The Windows resource section containing icon/version metadata has the same raw byte size. The final local PDB is 7,294,976 bytes and remains outside distribution. Build debug information, caches and audit logs are excluded.

| Final local bundle / portable contents | Uncompressed bytes |
| --- | ---: |
| PrismLauncher-Rust.exe | 32,253,440 |
| LICENSE | 35,823 |
| UPSTREAM-NOTICES.md | 23,070 |
| portable.txt (ZIP only) | 0 |

The final executable SHA-256 is 833488eea24aa01a3ef72660ace18b3a56d16d945888c211e2775beae8e08036. The ZIP SHA-256 is a62583f9057446b9b65063dbf102c94623872cda5a7fe3941554c81b472f136e. The extracted executable, both notices and the bundled executable were checked by SHA-256.

The independent clean build produced the same executable byte length. Its SHA-256 is 385bea2a803b3405a4fccbff5fde31b0a0a27f67319944f231f96dd65762ec6c. Build timestamps and linker/PDB paths differ across the two output locations. The benchmarked and packaged executable remains the deliverable.

## G. Runtime optimizations and trade-offs

The former built-in startup artwork initialization rasterized the 81-entry SVG list twice, once per tone, and then rendered a separate grayscale grass icon. Each themed normal/disabled pair now performs one parse and rasterization. Within `Artwork::new`, the deterministic SVG render count is reduced from 163 to 82 (81 fewer, 49.69%). One full PNG decode is also eliminated per theme pair, with byte-for-byte texture checks. The path consumes already owned RGBA images to avoid cloning buffers when the decoder returns native RGBA8.

Screenshot decoder deduplication shares bounded I/O and validation code. A user-requested full-resolution clipboard copy still performs its own decode. Skin comparisons avoid allocating a `String` per candidate when a borrowed path stem is sufficient.

The portable/archive release workflow uses the existing optimal ZIP compression, required notices and empty `portable.txt` marker. The optional `-PortableOnly` flag allows the same non-installer archive to be generated on a Windows build host without NSIS. Installer builds still use the existing NSIS script by default.

Both packaged executables were started from extracted portable ZIPs, using fresh scratch profiles and scratch working directories. Each scenario ran five samples per executable. Returning profiles use the same minimal initialized preferences. The populated scenario adds 250 valid synthetic instance configs and component files before the timer starts. The marker measures initialization, including the instance reload, without measuring first frame presentation. CPU time is the process CPU accumulated in a two-second window after two seconds of settling. Reported values are median [minimum–maximum]. The Windows filesystem cache was uncontrolled, and the small sample and background tasks limit fine-grained conclusions. Negative savings indicate an increase.

| Profile | Metric | Baseline median [range] | Final median [range] | Median savings |
| --- | --- | ---: | ---: | ---: |
| Fresh | Initialization ms | 368.84 [326.84–380.66] | 377.16 [327.33–848.87] | -8.32 (-2.26%) |
| Fresh | Startup working set MiB | 140.21 [125.02–148.51] | 143.54 [124.11–159.29] | -3.33 (-2.38%) |
| Fresh | Post-settle working set MiB | 187.25 [187.20–187.62] | 187.38 [170.55–200.96] | -0.13 (-0.07%) |
| Fresh | Peak working set MiB | 190.90 [189.44–191.72] | 190.62 [188.39–200.98] | 0.28 (0.15%) |
| Fresh | Post-settle CPU ms | 78.12 [62.50–609.38] | 62.50 [62.50–78.12] | 15.62 (19.99%) |
| Fresh | Threads | 19.00 [19.00–19.00] | 19.00 [19.00–19.00] | 0.00 (0.00%) |
| Fresh | Shutdown ms | 1,155.87 [1,135.51–1,164.63] | 1,153.83 [1,142.90–1,178.17] | 2.04 (0.18%) |
| Returning | Initialization ms | 354.58 [337.36–405.75] | 296.29 [261.87–365.78] | 58.29 (16.44%) |
| Returning | Startup working set MiB | 155.28 [127.32–161.50] | 152.05 [148.22–172.38] | 3.23 (2.08%) |
| Returning | Post-settle working set MiB | 185.12 [184.72–185.95] | 185.19 [16.01–186.52] | -0.07 (-0.04%) |
| Returning | Peak working set MiB | 186.43 [185.54–186.74] | 185.73 [185.63–186.54] | 0.70 (0.37%) |
| Returning | Post-settle CPU ms | 62.50 [31.25–109.38] | 78.12 [31.25–125.00] | -15.62 (-24.99%) |
| Returning | Threads | 20.00 [20.00–20.00] | 20.00 [20.00–20.00] | 0.00 (0.00%) |
| Returning | Shutdown ms | 132.06 [124.55–157.39] | 127.42 [114.95–148.53] | 4.64 (3.51%) |
| 250 instances | Initialization ms | 749.69 [569.62–1,734.13] | 772.17 [713.94–924.54] | -22.48 (-3.00%) |
| 250 instances | Startup working set MiB | 142.18 [124.62–158.73] | 135.84 [132.18–141.36] | 6.33 (4.45%) |
| 250 instances | Post-settle working set MiB | 185.23 [184.94–185.94] | 185.03 [16.97–185.80] | 0.20 (0.11%) |
| 250 instances | Peak working set MiB | 185.25 [185.11–185.96] | 185.66 [185.64–185.81] | -0.41 (-0.22%) |
| 250 instances | Post-settle CPU ms | 203.12 [187.50–250.00] | 250.00 [187.50–296.88] | -46.88 (-23.08%) |
| 250 instances | Threads | 20.00 [20.00–20.00] | 20.00 [20.00–20.00] | 0.00 (0.00%) |
| 250 instances | Shutdown ms | 131.40 [120.28–134.49] | 126.62 [123.24–160.26] | 4.78 (3.64%) |

All 15 packaged baseline and 15 final samples reached the marker and subsequently closed gracefully with exit 0. The selected build improved returning-profile initialization by 58.29 ms (16.44%). Fresh and 250-instance medians increased by 8.32 ms and 22.48 ms respectively, well within observed ranges. Post-settle RAM medians are effectively unchanged. CPU time varies in both directions with small absolute differences and overlapping ranges, including a 46.88 ms increase for the 250-instance scenario. Large ongoing workload performance is unverified.

The preliminary opt-s trial had a 210.25 ms returning-profile median against the earlier 241.60 ms original median. That trial used the repository working directory before the audit script began using scratch working directories. Its figures are retained as preliminary evidence and excluded from the packaged comparisons.

## H. Feature and regression matrix

The table uses native Windows test results by module. PASS marks exercised tests, with ignored or externally dependent scenarios marked UNVERIFIED. The generated `target/optimization-audit/test-matrix.csv` records all 1,011 individual tests and their baseline/final status. Passing tests do not establish complete GUI, upstream, live service or cross-platform parity. See `docs/prism-upstream-parity-backlog.md` for the more granular upstream behavior inventory.

| Feature group and entry point | Implementation and test family | Baseline | Final |
| --- | --- | --- | --- |
| CLI help/version, import arguments, marker and Internal host dispatch | `main.rs`, `system/commandline.rs`, `main::tests`, `system::commandline::tests` | PASS in covered tests | PASS in covered tests |
| Default credentials/configuration, version and build information | `build_config.rs::tests` | 13 PASS | 13 PASS |
| Forge and NeoForge install/prepare, legacy FML | `forge::tests`, `forge::fml::tests`, `forge::legacy::tests` | 17 PASS, 1 PRE-EXISTING FAILURE, 2 UNVERIFIED | 18 PASS, 2 UNVERIFIED |
| Instance creation, clone, deletion, group, settings, components, all pack import/export, resources and icons | `instances::tests` and nested archive/provider/component tests | 134 PASS, 6 UNVERIFIED | 134 PASS, 6 UNVERIFIED |
| Java discovery, version selection and managed runtime extraction | `java::detector`, `java::managed`, `java::version` tests | 41 PASS, 9 UNVERIFIED | 41 PASS, 9 UNVERIFIED |
| Minecraft launch, legacy applet, offline preparation, downloads, assets, libraries, server lookups and logs | `minecraft::tests`, `minecraft::assets_libs`, loader and applet tests | 77 PASS, 20 UNVERIFIED | 77 PASS, 20 UNVERIFIED |
| Provider browsing, metadata, pack resolution and file verification | `platform::modrinth`, `curseforge`, `atlauncher`, `ftb`, `technic`, `mod_meta` tests | 46 PASS, 9 UNVERIFIED | 46 PASS, 9 UNVERIFIED |
| Launcher update, news, logs paste, metadata and image upload | `services` tests | 34 PASS | 34 PASS |
| Skin/cape gallery, storage, offline service and preview | `skins::model`, `skins::list`, local server and requests tests | 13 PASS, 2 UNVERIFIED | 13 PASS, 2 UNVERIFIED |
| Auth, Microsoft tokens, HTTP, proxy, retries, cancellation, cache, IPC, desktop and update integration | `system` tests | 140 PASS, 4 UNVERIFIED | 140 PASS, 4 UNVERIFIED |
| Shell menus, toolbar, shortcuts, dialogs, settings, setup wizard, accessibility nodes, localization, instance editor, resource pages, theme, screenshots | `ui::shell_tests`, helper and per-module tests | 418 PASS, 3 UNVERIFIED | 420 PASS, 3 UNVERIFIED |
| World archives, NBT, quick play data, import/copy/delete | `worlds` tests | 16 PASS, 1 UNVERIFIED | 16 PASS, 1 UNVERIFIED |
| Release execution, packaging and native lifecycle | Standalone binary and portable ZIP smoke on Windows | PASS | PASS |
| Actual native main window and Settings dialog accessibility | Windows UI Automation control enumeration and Settings InvokePattern | PASS, 22 main and 113 post-invocation named controls | PASS, exact same names, control types and enabled states |
| Live Microsoft/Minecraft/provider services and real external game processes | Network-dependent/ignored integration paths | UNVERIFIED | UNVERIFIED |
| Full Windows fresh-install/upgrade/uninstall, macOS/Linux/ARM64 native execution and installers | `scripts/smoke-windows-package.ps1`, `smoke-linux-package.sh`, release CI | UNVERIFIED | UNVERIFIED |

## I. Build diagnostics and test results

- Baseline `cargo test --locked` recorded 952 passed, 1 failed and 56 ignored (1,009 total). The failure was `forge::tests::prepares_modern_forge_and_neoforge_with_verified_support_files`, reporting a missing metadata mirror-cache file. A following complete run on the changed source passed that test. The existing parallel test behavior can vary. The same Forge implementation was exercised in both runs.
- Two new artwork characterization tests and expanded screenshot tests validate exact output and bounds. Final `cargo test --locked` ran 1,011 tests (955 passed, 56 ignored, zero failures).
- The baseline and final Clippy invocations each produced 31 binary warnings and 43 test-target warnings (29 duplicates). Final `cargo check --all-targets --locked`, `cargo clippy --all-targets --locked` and `cargo test --locked` exited successfully. Existing warnings are retained where correction would be unrelated or risky.
- Raw logs and measurements are stored under the ignored `target/optimization-*` paths. The source audit helper reports JSON and keeps isolated profile directories for inspection.

**Packaged Release smoke tests passed.** Original and optimized stdout/stderr matched byte-for-byte for --version, --help, --updater --help and an invalid import URL. The first three commands exited 0. The invalid URL exited 1 with the original missing-URL diagnostic. The optimized extracted executable restarted with a previously used 250-instance scratch profile, published its marker, then exited 0. All 500 instance config/component file hashes were unchanged across restart. The separate package test confirmed notice contents and exact executable hashes. The independent clean Release build also matched the original version output and passed a returning-profile launch/exit smoke (294.57 ms to initialization). The original and optimized app-owned tests and compiler diagnostics are logged in target/optimization-baseline-* and target/optimization-final-*.

The released binaries were also exercised through the actual Windows UI Automation provider. An initial main-window snapshot with live news/update enabled had asynchronous news and update control differences as requests completed. With both profiles using the same supported settings to hide the news toolbar and disable automatic update checks, the main window's 22 named controls and the 113 named controls after invoking Settings matched exactly for control type, name and enabled state. Both processes exited 0. Snapshots are in `target/optimization-audit/native-ui/`. Full desktop visual parity, keyboard navigation across all dialogs and assistive-technology integration remain unverified.

## J. Preserved uncertain components and limitations

- Full reachability of public methods, dynamic native APIs, macros, serialization, platform-specific branches and generated/bundled assets requires more than absence from the native compiler's dead-code warnings. No uncertain components were removed.
- Reviewed duplicate provider request/status/transfer blocks and Forge preparation paths. Their error mapping, integrity metadata algorithms, progress callbacks, origin validation, offline fallback and scheduling differ. They are retained pending equivalent cross-provider fixture coverage.
- Theme assets, image codecs, ICU data, TLS and cryptographic libraries, JNI, patched accessibility libraries, Linux display/protocol adapters and native OS bridges require supported-platform or live compatibility checks before further reduction.
- Metrics remaining NOT MEASURED include parser-aware logical LOC, average/max cyclomatic complexity, linker symbol attribution/individual crate contribution, cold boot filesystem cache state, true time-to-interactive, GUI frame-time distribution, sustained game/download throughput, peak heap allocation, disk I/O and leak profiling. The available launch marker is initialization completion inside `main.rs`, before the first fully presented UI. PE sections measure bytes, with no exact crate/data attribution.
- Build times reflect the actual cache state and host contention described in section B. Cross-platform builds, package installations on clean machines, and all ignored tests remain UNVERIFIED. There is no claim of complete repository source review or full upstream visual parity.

## K. Remaining opportunities

This is the initial audit backlog. See [task status](#task-status) for current progress.

| Priority | Opportunity | Benefit / risk / effort |
| --- | --- | --- |
| P1 | Compare entire-dependency size profiles and thin/full LTO in native cross-platform build matrix with launch and realistic workload profiling | Potentially high binary-size benefit, medium runtime and build-time risk, high build effort. |
| P1 | Obtain per-symbol/section build reports and split immutable data attribution, especially ICU and embedded artwork | High diagnostic value, low change risk, medium tooling effort. |
| P1 | Prove two-provider transfer and Forge preparation equivalence with network-failure, cancellation and integrity fixtures before sharing code | Moderate LOC savings, medium/high compatibility risk and effort. |
| P2 | Profile real large instance lists, modpack downloads, world scans, Java detection, translation/date formatting and screenshot browsing | Potentially high runtime savings, medium change risk, high fixture and measurement effort. |
| P2 | Add isolated native Windows/macOS/Linux install, upgrade, restart, accessibility and live provider checks | High feature-verification value, low application change risk, high environment effort. |

## L. Reproduction and repeat audit

Run from the repository root on Windows with the existing Rust MSVC toolchain and PowerShell. Use a clean checkout of the recorded baseline revision with its original Cargo profile to reproduce the baseline. Preserve the resulting binary before changing the checkout. No application data directory is required for the benchmarks.

```powershell
rustc -Vv
cargo -V
cargo tree --locked --edges normal
cargo check --all-targets --locked
cargo clippy --all-targets --locked
cargo clippy --locked --bin PrismLauncher-Rust -- -W unused_crate_dependencies
cargo test --locked
cargo build --release --locked
cargo build --release --locked --target-dir target/optimization-clean-repeat
pwsh -NoProfile -File scripts/bundle-windows.ps1
pwsh -NoProfile -File scripts/package-windows.ps1 -Executable target/release/PrismLauncher-Rust.exe -OutputDirectory target/optimization-distribution -Architecture x86_64 -Version 0.8.0 -PortableOnly
pwsh -NoProfile -File scripts/audit-windows.ps1 -Executable target/release/PrismLauncher-Rust.exe -OutputDirectory target/optimization-audit/repeat -Samples 5 -IdleSeconds 2
pwsh -NoProfile -File scripts/audit-windows.ps1 -Executable target/release/PrismLauncher-Rust.exe -OutputDirectory target/optimization-audit/returning -Samples 5 -IdleSeconds 2 -InitializedProfile
pwsh -NoProfile -File scripts/audit-windows.ps1 -Executable target/release/PrismLauncher-Rust.exe -OutputDirectory target/optimization-audit/fixture -Samples 5 -IdleSeconds 2 -InitializedProfile -FixtureInstances 250
pwsh -NoProfile -File scripts/audit-windows.ps1 -Executable target/release/PrismLauncher-Rust.exe -OutputDirectory target/optimization-audit/inventory -Samples 0 -BundleDirectory 'target/release/bundle/windows/Prism Launcher (Rust)' -MaxExecutableBytes 33000000
git diff --check
```

`audit-windows.ps1` supports `-Samples 0` for inventory without launching the app, `-BundleDirectory` for packaged file count/size, and `-MaxExecutableBytes` as an explicit size budget. It uses the launcher `--dir` and `--alive` entry point, creating fresh scratch profiles under its own output directory. The optional `-InitializedProfile` and `-FixtureInstances` parameters provide reproducible returning and populated profiles. The native installer requires NSIS. Remove `-PortableOnly` to produce both installer and ZIP. Run the existing Windows package smoke script only under an isolated Windows account or VM because the script exercises registry associations and install/uninstall.

Native macOS and Linux release packages are produced using the existing repository scripts `scripts/bundle-macos.sh`, `scripts/package-macos.sh`, `scripts/package-linux.sh` and `scripts/smoke-linux-package.sh`, with their corresponding native hosts and release arguments. The Windows-only measurements cannot substitute for those checks.

## M. Second optimization pass

This pass uses the verified 32,253,440-byte Windows Release EXE from sections B–I as its baseline (SHA-256 `833488eea24aa01a3ef72660ace18b3a56d16d945888c211e2775beae8e08036`). The binary is preserved at `target/optimization-round2-baseline.exe`. The original baseline and first-pass measurements remain above for historical comparison.

### Changes and safety checks

| Area | Change | Verification |
| --- | --- | --- |
| System CJK and catalogue-language fonts | Give egui borrowed, immutable fallback font bytes held for the process lifetime. The renderer can construct a borrowed font face instead of cloning every owned font collection. The same filenames, font bytes, face indices and family fallback order are retained. | Existing system CJK and UI font tests, exact backing-byte and family membership assertions, and identical mixed-script text layouts and font atlas coverage against owned font data. |
| Regional number and date formatting | Cache the three ICU formatter objects for one active locale per thread. Construct each lazily, replace the cache when the region changes, and continue resolving the system time zone for timestamp formatting. The ICU library, data, and formatter fieldsets are preserved. | Exact comparison against independently constructed ICU formatters across different locales, invalid input, nested locale scopes and restoration. |
| Instance-list polling | Reuse the regular `instance.cfg` metadata already obtained during path discovery. Each identified instance requires one fewer metadata lookup per poll. Avoid copying the existing path while constructing the stamp. | Existing linked/multi-root and instance listing tests, extended external config-label edit regression, and the populated-profile benchmark. Original directory, file and link validation rules are preserved. |
| Benchmark harness | Record private committed process memory and process CPU time at initialization. An optional quiet returning-profile preset uses the launcher’s existing settings to disable automatic update checks and hide the news toolbar for comparable idle measurements. The preset seeds a valid empty cached translation catalogue and selects English. These settings apply only to synthetic test profiles. | Tested against packaged native binaries using isolated scratch profiles. |

Egui 0.31.1's local `epaint` implementation calls `FontVec::try_from_vec_and_index(bytes.clone(), ...)` for owned font data, and `FontRef::try_from_slice_and_index` for borrowed static data. On the measured Windows host the existing selected CJK fonts alone contain 33,163,548 bytes (Microsoft YaHei and Malgun Gothic). Process-lifetime system fallback snapshots align with the application's existing process-lifetime font database. Reopening the application refreshes its system font inventory.

### Build and runtime comparison

| Trial | EXE bytes | Empty startup ms | Empty private memory MB | 250-instance startup ms | 250-instance private memory MB | 250-instance settled CPU ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Previous Release | 32,253,440 | 354.79 | 197.69 | 899.48 | 196.15 | 234.38 |
| New source, thin LTO | 32,264,192 | 382.13 | 155.23 | 929.89 | 152.91 | 156.25 |
| Previous source, experimental full LTO | 31,532,544 | 367.48 | 198.27 | 901.74 | 195.92 | 250.00 |
| New source, full LTO (selected) | 31,542,784 | 348.50 | 153.81 | 822.76 | 153.77 | 187.50 |

All three trials used extracted Windows portable executables with five independent scratch profiles per scenario. Quiet returning-user profiles use the existing settings for English, hidden news toolbar and no automatic update check. A valid empty cached translation catalogue avoids variability from translation retrieval. Measurements allow three seconds after initialization for settling and then capture process CPU over the following three seconds. MB is decimal. Full runtime metrics and sample ranges are available in the corresponding `target/optimization-audit/round2-*` metrics.json files. The previous-source full-LTO trial used a final-crate rustc linker override, with the previous source revision. It completed in 470.99 seconds and its portable ZIP contains 12,438,838 bytes. The new-source thin-LTO build took 336 seconds with concurrent validation and produced 12,689,899 portable ZIP bytes. Its 10,752-byte increase is 0.033% of the first-pass executable.

The selected full-LTO build combines the new source with the measured executable size reduction. The native x86_64 Windows MSVC bundle script and release workflow use the exact validated profile setting, CARGO_PROFILE_RELEASE_LTO=fat. Ordinary Cargo Release builds, other Windows architectures, Linux and macOS retain thin LTO. No dependency versions, codec features, accessibility patches, verification controls, installer logic or panic behavior were altered. The existing Windows package script generated the final ZIP. The native bundle script was also exercised in PowerShell 7 and Windows PowerShell 5.1 against the separate full-LTO target directory, including a repeated bundle and exact hash verification. An initial PowerShell 5.1 native-argument quoting failure was corrected by passing the profile setting through the environment.

| Distribution metric | First-pass baseline | Selected second pass | Savings | Since original audit baseline |
| --- | ---: | ---: | ---: | ---: |
| EXE bytes | 32,253,440 | 31,542,784 | 710,656 (2.20%) | 26.32% smaller |
| Local bundle bytes | 32,312,333 | 31,601,677 | 710,656 (2.20%) | 32.43% smaller |
| Portable ZIP bytes | 12,686,116 | 12,450,866 | 235,250 (1.85%) | 22.96% smaller |

The full-LTO build took 534.01 seconds, including a dependency rebuild and concurrent validation. The 336-second thin-LTO application rebuild had a different cache state. The selected profile trades build time for a smaller distribution, and normal Cargo releases still support the faster thin-LTO setting. Both builds retain speed optimization on dependencies. The portable archive contains four files, with the executable and two notices plus an empty portable marker. The local bundle contains three files. The standard PE imports remained identical at 34 DLL names.

| PE component | Previous bytes | Selected bytes | Savings |
| --- | ---: | ---: | ---: |
| .text | 20,229,632 | 20,150,272 | 79,360 |
| .rdata | 11,055,616 | 10,498,560 | 557,056 |
| .data | 19,968 | 7,680 | 12,288 |
| .pdata | 808,960 | 765,952 | 43,008 |
| .rsrc | 35,840 | 35,840 | 0 |
| .reloc | 102,400 | 83,456 | 18,944 |

The distinctly scoped source metric now includes 184,837 physical Rust lines (previous 184,650), 174,982 nonblank lines (previous 174,805), and 7,278,153 normalized bytes (previous 7,269,313). The increase includes the new regression tests and the opt-in microbenchmark test. The exact duplicate-window count remains 315, and the Windows dependency graph and lockfile remain 356 and 623 packages respectively.

### Measured runtime savings against the first-pass build

All figures below are medians [minimum–maximum], with five samples per binary and scenario. Private memory is process private committed bytes, which is less affected by working-set trimming. The separate accessible-readiness scenario polls the Windows UI Automation main-window Add Instance control until enabled. It is a practical native UI readiness proxy, with different instrumentation and a one-second settling interval. Its CPU and startup values are kept separate from the three-second quiet-profile comparison.

| Profile | Metric | Previous median [range] | Selected median [range] | Median savings |
| --- | --- | ---: | ---: | ---: |
| Empty returning | Initialization ms | 354.79 [286.37–433.46] | 348.50 [323.02–825.87] | 6.29 (1.77%) |
| Empty returning | CPU at initialization ms | 312.50 [265.62–390.62] | 328.12 [281.25–375.00] | -15.62 (-5.00%) |
| Empty returning | Private memory at initialization MB | 173.14 [152.23–173.90] | 137.01 [135.53–162.58] | 36.13 (20.87%) |
| Empty returning | Settled private memory MB | 197.69 [196.40–200.58] | 153.81 [152.64–155.90] | 43.88 (22.20%) |
| Empty returning | Settled working set MB | 186.97 [186.42–187.04] | 143.32 [15.65–157.23] | 43.66 (23.35%) |
| Empty returning | Peak working set MB | 192.08 [192.02–192.19] | 148.19 [148.14–157.35] | 43.89 (22.85%) |
| Empty returning | Settled CPU ms | 78.12 [46.88–109.38] | 78.12 [62.50–93.75] | 0.00 (0.00%) |
| Empty returning | Shutdown ms | 121.21 [116.53–138.00] | 134.44 [126.67–143.62] | -13.23 (-10.91%) |
| 250 instances | Initialization ms | 899.48 [830.77–1,871.80] | 822.76 [682.54–1,820.14] | 76.72 (8.53%) |
| 250 instances | CPU at initialization ms | 453.12 [343.75–578.12] | 406.25 [359.38–578.12] | 46.87 (10.34%) |
| 250 instances | Private memory at initialization MB | 166.19 [152.78–180.31] | 134.01 [132.93–154.74] | 32.18 (19.36%) |
| 250 instances | Settled private memory MB | 196.15 [193.14–199.70] | 153.77 [152.97–154.08] | 42.39 (21.61%) |
| 250 instances | Settled working set MB | 186.45 [16.61–187.32] | 142.86 [17.86–143.03] | 43.59 (23.38%) |
| 250 instances | Peak working set MB | 187.24 [186.67–187.43] | 143.04 [142.74–143.07] | 44.21 (23.61%) |
| 250 instances | Settled CPU ms | 234.38 [187.50–250.00] | 187.50 [140.62–203.12] | 46.88 (20.00%) |
| 250 instances | Shutdown ms | 143.00 [126.92–151.09] | 140.13 [130.90–154.46] | 2.87 (2.01%) |
| Native readiness | Initialization ms | 345.65 [215.10–374.03] | 362.85 [224.13–371.72] | -17.20 (-4.98%) |
| Native readiness | Enabled Add Instance control ms | 448.88 [264.56–472.71] | 420.74 [268.31–442.58] | 28.14 (6.27%) |
| Native readiness | CPU at initialization ms | 343.75 [187.50–390.62] | 328.12 [218.75–375.00] | 15.63 (4.55%) |
| Native readiness | Settled private memory MB | 197.44 [196.35–199.48] | 152.46 [151.36–153.06] | 44.98 (22.78%) |

All 40 individual launch/exit samples across the four ordinary variants and both empty and 250-instance scenarios reached the startup marker and exited normally. The additional ten accessible-readiness samples also reached an enabled Add Instance control and exited normally. Native quiet-profile thread counts remained 15, or 16 with the accessibility probe. The selected build reduces settled private memory by approximately 42–44 MB and reduces populated-profile CPU use by 20.0% over the measured three-second interval. Empty-profile settled CPU was unchanged. Initialization timing varied across samples. Empty-profile median CPU at initialization and shutdown time increased slightly in the ordinary test. Native readiness improved by 6.27%, and populated initialization improved by 8.53%. The absolute differences and observed ranges are retained above. Large game transfers, true first-pixel latency and sustained GUI frame-time remain unverified.

The manually executed regional formatter microbenchmark used five iterations of 2,000 number/date pairs in the debug test profile. Reconstructing ICU formatters had a 97.70 ms median and the cached path had an 11.15 ms median (88.59% lower). This measures the formatting hot path, and does not measure whole-application CPU. For a 250-instance listing stamp, the production metadata-query path removes 250 redundant instance.cfg metadata reads per poll while retaining all path validation. The measured integrated populated-profile CPU benefit includes the font, formatting, listing and compiler changes.

### Current artifacts

- Verified standalone EXE, target/optimization-distribution/PrismLauncher-Rust.exe. SHA-256 3eb54925beddc1a1586ce302637bf237623eb1f01816a18b6fafb0d2ee464837.
- Verified portable ZIP, target/optimization-distribution/PrismLauncher-Rust-windows-x86_64-portable.zip. SHA-256 289162c7303a765718e87fdf04c8fe84e2ec5608714368143e1cfda75250f4b0.
- Updated local bundle at target/release/bundle/windows/Prism Launcher (Rust)/. The full-LTO build and its matching PDB are in target/optimization-clean-final/release/. The ordinary target/release Cargo artifact was built with thin LTO. The separately preserved first-pass EXE and ZIP are in target/optimization-round2-baseline.exe and target/optimization-audit/round2-baseline-package/.

### Repeat the second pass

```powershell
cargo test --locked
cargo check --all-targets --locked
cargo clippy --all-targets --locked
cargo test --locked ui::localization::tests::regional_formatter_reuse_benchmark -- --ignored --exact --nocapture
pwsh -NoProfile -File scripts/bundle-windows.ps1
pwsh -NoProfile -File scripts/package-windows.ps1 -Executable target/release/PrismLauncher-Rust.exe -OutputDirectory target/optimization-distribution -Architecture x86_64 -Version 0.8.0 -PortableOnly
Copy-Item target/release/PrismLauncher-Rust.exe target/optimization-distribution/PrismLauncher-Rust.exe
pwsh -NoProfile -File scripts/audit-windows.ps1 -Executable target/release/PrismLauncher-Rust.exe -OutputDirectory target/optimization-audit/repeat -Samples 0 -MaxExecutableBytes 32000000
```

For runtime measurement use the standalone or an extracted portable EXE, not the ZIP. Pass -InitializedProfile -QuietProfile -Samples 5 -IdleSeconds 3. Add -FixtureInstances 250 for the populated scenario. Add -MeasureAccessibleReady with -IdleSeconds 1 for the separate native UI readiness measurement. Pass -Samples 0 -MaxExecutableBytes 32000000 to verify the size budget.

### Verification and remaining scope

- Full native Windows suite on the final source passed 957 tests, with zero failures and 57 ignored (1,014 tests total). The added manual performance test was separately executed successfully. A concurrent full-suite run encountered Windows socket error 10035 in the existing legacy native companion fixture. Its focused rerun and the isolated full rerun passed. The affected networking implementation and test were retained.
- Cargo check and Clippy completed successfully. Clippy reported the same 31 binary and 43 test-target warnings as the first pass. Cargo.lock was checked byte-for-byte through Git and has no diff.
- The exact mixed-script font layout and font atlas test passed. In addition to the regional formatter and instance polling regressions, the native UI Automation smoke test matched all 22 main-window and 113 Settings-dialog named controls, including names, control types, and enabled states.
- The selected extracted EXE had byte-identical stdout/stderr and equal exit codes for --help, --version, --updater --help and an invalid import URL. Restarted the selected executable with an existing 250-instance scratch profile and verified all 500 instance configuration/component file hashes remained unchanged.
- Bundle generation, portable payload notice hashes, executable hashes and the 32,000,000-byte audit budget passed. The changed release YAML was parsed locally. CI execution and non-x64 native builds remain UNVERIFIED.
- Raw logs and samples are retained under target/optimization-round2-*. The individual regression test baseline and final statuses are recorded in target/optimization-audit/round2-test-matrix.csv. Accessibility snapshots are in target/optimization-audit/round2-native-ui/.

The previously flagged provider and Forge transfer paths, cryptographic and ICU data dependencies, native compatibility branches, asset formats, installer workflow and other uncertain components identified in section J remain intact. Whole-dependency size optimization remains unverified due to its potential impact on network, compression and graphics throughput.

## N. Third optimization pass

The baseline is the exact verified second-pass 31,542,784-byte full-LTO Windows x64 executable (SHA-256 `3eb54925beddc1a1586ce302637bf237623eb1f01816a18b6fafb0d2ee464837`). It is preserved at `target/optimization-round3-baseline.exe` with its portable ZIP under `target/optimization-audit/round3-baseline-package/`. The benchmark uses newly extracted copies and identical isolated profiles, including a new 1,000-instance workload.

### Implementation and correctness

| Area | Change | Verification |
| --- | --- | --- |
| Instance profile I/O | Reuse the same bounded, validated INI document for instance fields and the persisted UUID in the listing. The ordinary persisted UUID accessor still reads the latest on-disk value when it is called independently. Missing and invalid UUIDs retain the existing lock, recheck, migration and linked/read-only behavior. | Listing, legacy UUID migration, multiple roots, external edit/removal and linked-copy tests. |
| Initial listing refresh | Compute a stamp from discovered profile metadata and both current and legacy group-file locations before reading the listing contents. A successful UI reload adopts that snapshot. An unchanged first poll skips the duplicate reload and retains the capability and artwork caches. An edit, rename, broken pack, group-file edit or UUID migration changes the next observed stamp and triggers the original reload path. | Regression asserts initial stamp equivalence, unchanged event cache preservation, changed event refresh and migration pre-read stamp. |
| Windows UI font storage | Share immutable Segoe UI, Segoe UI Bold (including the Semibold fallback) and Tahoma Bold bytes with egui's borrowed font data. This extends the prior CJK and locale-font technique. The existing file choices, face indices and font family order are preserved. | Font fallback and mixed-script layout/atlas comparison against owned data, including both named bold families. |
| Translation initialization | Capture the local file stamp after language normalization and before reading the catalogue or override. First sync avoids reloading unchanged local translations. Concurrent file edits and canonical language changes remain detectable by the regular scan. | Existing QM, PO override, region-switch and live local edit tests, plus pointer equality for the unchanged initial sync. |

The listing change eliminates one config-file metadata/read/parse sequence per discovered profile from a full list refresh. The previously observed initial redundant full reload is skipped when all stamped files remain unchanged. The regular 1,250 ms background poll and all file, reparse-point and path validation checks remain in use. Including the legacy group path also covers edits to a fallback group catalogue that the prior stamp did not track.

### Selected build and measurements

The selected Windows x64 MSVC profile retains full LTO and the existing app size optimization. Four window-integration crates (eframe, egui-winit, glutin-winit and rfd) now use opt-level z through scripts/windows-x64-release.toml. Other target profiles and the lockfile are unchanged. The native bundle and x64 release workflow select this configuration. The resumed build completed in 502.52 seconds. The local bundle command reused the compiled profile and produced the exact benchmarked executable.

| Distribution metric | Second pass | Third pass | Savings |
| --- | ---: | ---: | ---: |
| EXE bytes | 31,542,784 | 31,407,104 | 135,680 (0.43%) |
| Bundle bytes | 31,601,677 | 31,465,997 | 135,680 (0.43%) |
| Portable ZIP bytes | 12,450,866 | 12,453,547 | -2,681 (-0.02%) |

Individual sample results and variation are preserved in the round3-* metrics.json files. This pass uses the same isolated quiet English profiles and three-second settled CPU window as the prior pass. Separate UI Automation readiness samples use a one-second settling interval. All 54 baseline and candidate launch/exit samples completed gracefully (40 initial and readiness samples, plus 14 repeat samples). The 250-instance repeat was conducted because the first comparison had a slower wall-clock median with identical initialization CPU.

| Scenario | Metric | Previous median [range] | New median [range] | Reduction |
| --- | --- | ---: | ---: | ---: |
| Empty | Initialization ms | 396.83 [358.08–779.30] | 404.26 [324.56–1,664.70] | -1.87% |
| Empty | CPU at initialization ms | 375.00 [343.75–406.25] | 375.00 [281.25–421.88] | 0.00% |
| Empty | Settled private memory MB | 153.72 [152.10–154.40] | 150.48 [149.83–151.99] | 2.11% |
| Empty | Settled CPU ms | 109.38 [93.75–703.12] | 78.12 [62.50–93.75] | 28.58% |
| Empty | Shutdown ms | 134.69 [122.53–152.70] | 157.21 [147.64–163.62] | -16.72% |
| 250 instances | Initialization ms | 851.46 [586.43–1,127.80] | 987.42 [772.13–2,032.17] | -15.97% |
| 250 instances | CPU at initialization ms | 437.50 [375.00–531.25] | 437.50 [359.38–546.88] | 0.00% |
| 250 instances | Settled private memory MB | 152.92 [150.73–154.51] | 148.87 [147.52–150.16] | 2.65% |
| 250 instances | Settled CPU ms | 234.38 [125.00–1,000.00] | 203.12 [171.88–234.38] | 13.34% |
| 250 instances | Shutdown ms | 141.27 [115.21–164.18] | 154.66 [117.79–159.32] | -9.48% |
| 1,000 instances | Initialization ms | 3,828.57 [3,324.42–7,069.81] | 3,136.87 [2,417.39–4,475.90] | 18.07% |
| 1,000 instances | CPU at initialization ms | 1,046.88 [890.62–1,250.00] | 859.38 [750.00–906.25] | 17.91% |
| 1,000 instances | Settled private memory MB | 150.24 [149.94–152.22] | 149.28 [148.26–149.72] | 0.64% |
| 1,000 instances | Settled CPU ms | 546.88 [515.62–1,578.12] | 546.88 [515.62–562.50] | 0.00% |
| 1,000 instances | Shutdown ms | 124.84 [102.17–141.52] | 160.52 [146.51–183.08] | -28.58% |
| Accessible readiness | Initialization ms | 388.07 [335.20–398.60] | 360.58 [222.49–393.82] | 7.08% |
| Accessible readiness | Accessible control ready ms | 470.70 [428.93–563.75] | 426.05 [328.50–483.47] | 9.49% |
| Accessible readiness | CPU at initialization ms | 390.62 [281.25–406.25] | 328.12 [218.75–359.38] | 16.00% |
| Accessible readiness | Settled private memory MB | 152.97 [151.75–154.68] | 151.18 [149.21–153.40] | 1.17% |
| Accessible readiness | Settled CPU ms | 31.25 [0.00–62.50] | 31.25 [31.25–296.88] | 0.00% |
| Accessible readiness | Shutdown ms | 126.14 [115.96–127.62] | 135.41 [94.65–159.41] | -7.35% |
| 250 instances (repeat) | Initialization ms | 1,188.72 [727.41–2,201.35] | 907.55 [763.81–1,070.05] | 23.65% |
| 250 instances (repeat) | CPU at initialization ms | 500.00 [421.88–656.25] | 500.00 [468.75–578.12] | 0.00% |
| 250 instances (repeat) | Settled private memory MB | 152.46 [151.38–153.52] | 149.28 [148.08–149.91] | 2.09% |
| 250 instances (repeat) | Settled CPU ms | 187.50 [187.50–250.00] | 171.88 [171.88–218.75] | 8.33% |
| 250 instances (repeat) | Shutdown ms | 148.66 [124.29–156.50] | 151.01 [125.85–164.31] | -1.58% |

The 1,000-instance median initialization improved by 18.07%, and the repeat 250-instance median improved by 23.65%. Empty-profile initialization varied by 1.87% in the unfavorable direction in the ordinary test. The first 250-instance measurement was 15.97% slower, with identical median CPU and overlapping timing ranges. Repeated measurement supported the selected build. Private-memory medians fell in every scenario. Some shutdown medians increased by tens of milliseconds, and the final ZIP increased by 2,681 bytes. Sustained game transfer and other native targets remain unverified. The EXE is 26.64% smaller than the original 42,810,880-byte baseline.

### Current artifacts

- target/optimization-distribution/PrismLauncher-Rust-windows-x86_64-portable.zip (12,453,547 bytes). SHA-256 97906a85eaa5cb61c28372f923b883c622ee02ddd0c56f1ef527d7a5df5acca5.
- target/optimization-distribution/PrismLauncher-Rust.exe (31,407,104 bytes). SHA-256 d959d5ba1d7ccfc0c75026fabd4c4233702a617fd952a6142bb076f0778045df.

The ordinary local Windows bundle under target/release/bundle/windows/Prism Launcher (Rust)/ has the same verified executable. The prior verified binary and ZIP are preserved in the round3 baseline paths.

Reproduce the x64 Release profile with the existing scripts/bundle-windows.ps1 command, or pass --config scripts/windows-x64-release.toml to Cargo with CARGO_PROFILE_RELEASE_LTO=fat. Use the existing audit-windows.ps1 with -InitializedProfile -QuietProfile -Samples 5 -IdleSeconds 3 and -FixtureInstances 250 or 1000. The readiness comparison uses -MeasureAccessibleReady -IdleSeconds 1.

### Verification

- All 958 active native Windows tests passed, with zero failures and 57 ignored. Cargo check and Clippy completed with the same existing warnings as the second pass. The linked-instance validations and previously flagged transfer, authentication, codec, ICU-data and installer paths were preserved.
- The font comparison including both named bold families returned identical layout and font atlas results. The listing and localization regression tests passed.
- Native Windows Automation matched all 22 main-window and 113 Settings named controls, and both packaged binaries opened and cancelled the native Select Folder dialog.
- Packaged CLI help, updater help and invalid import diagnostics matched exactly. Version and exit status matched, with the expected difference in embedded Git revision after the intervening source commit.
- Restart with the existing 1,000-instance scratch profile passed and all 2,000 configuration/component file hashes were unchanged. Portable payload and notices were verified against the source hashes.
- The Windows PowerShell 5.1 bundle command rebuilt the exact full-profile hash from the tracked Cargo configuration. Non-x64 execution, the installer and CI execution remain UNVERIFIED.
- The benchmark/session logs and test results are under target/optimization-round3-* and target/optimization-audit/round3-*.

## O. Fourth optimization pass

The baseline is the third-pass Windows x64 MSVC EXE, 31,407,104 bytes, with SHA-256 `d959d5ba1d7ccfc0c75026fabd4c4233702a617fd952a6142bb076f0778045df`. Both benchmark executables were extracted from portable ZIPs and used identical isolated profiles. The new Windows x64 binary uses the same full-LTO Cargo profile and locked dependencies. Its Release build completed in 434.42 seconds with dependencies recompiled.

### Changes

- Last-launch sorting now derives its key from the INI snapshot already read during listing. It keeps the first positive raw unsigned timestamp, even outside `[General]`, and preserves the existing group, name and ID tie order. This removes one additional file open and read per profile when sorting by last launch.
- The main grid reuses its group-to-instance indices until the next successful listing reload. It retains the same tile layout, keyboard focus, row and group accessibility nodes and collapse behavior.
- Each background listing scan still checks live disk state on the 1,250 ms schedule. Changed stamps wake the root window promptly. An unchanged scan publishes its result for the next scheduled check, saving the extra repaint.
- Portable ZIP packaging uses standard Deflate at `SmallestSize` where the runtime exposes that level. Windows PowerShell 5.1 uses its existing `Optimal` level. Both paths produced the same executable, notice and portable-marker payloads.

### Distribution

| Metric | Third pass | Fourth pass | Savings |
| --- | ---: | ---: | ---: |
| EXE bytes | 31,407,104 | 31,404,544 | 2,560 (0.01%) |
| Local bundle bytes | 31,465,997 | 31,463,437 | 2,560 (0.01%) |
| Portable ZIP bytes, PowerShell 7 | 12,453,547 | 12,015,326 | 438,221 (3.52%) |

The EXE is 26.64% smaller and the portable ZIP is 25.65% smaller than the original audit baseline. The Windows `.text` section decreased by 3,072 bytes and `.rdata` increased by 512 bytes. The remaining measured raw section sizes were unchanged. The PowerShell 7 compression-only trial on the exact third-pass payload saved 436,310 bytes, with measured archive creation time increasing from 0.44 to 1.11 seconds. The latest PowerShell 5.1 portable ZIP is 12,069,424 bytes.

An exact-byte scan of repository `assets/` files of at least 64 bytes attributed 2,841,021 distinct bytes of the prior EXE's `.rdata` and 10,265 bytes of its `.rsrc` to matching payloads. No matched payload appeared twice in `.rdata`. Transformed assets, small files and library data are outside this measurement. The match offsets are recorded in `target/optimization-audit/round4-embedded-asset-attribution.json`.

### Runtime

Seven baseline and seven candidate samples per scenario completed and exited normally, for 42 launches total. The three workloads use quiet returning English profiles and a three-second settling and CPU measurement interval. Empty-profile runs additionally wait for the enabled Add Instance control through Windows UI Automation. MB denotes decimal private committed memory. Values are medians [minimum–maximum].

| Scenario | Metric | Previous | New | Median reduction |
| --- | --- | ---: | ---: | ---: |
| 1,000 by name | Initialization (ms) | 681.37 [482.85–815.49] | 624.11 [522.94–809.12] | 8.40% |
| 1,000 by name | CPU at initialization (ms) | 640.62 [421.88–875.00] | 656.25 [546.88–843.75] | -2.44% |
| 1,000 by name | Settled private memory (MB) | 148.14 [147.10–150.41] | 148.48 [147.24–149.63] | -0.23% |
| 1,000 by name | Settled CPU (ms) | 562.50 [484.38–593.75] | 531.25 [515.62–562.50] | 5.56% |
| 1,000 by name | Shutdown (ms) | 133.38 [130.32–152.18] | 139.13 [115.76–150.79] | -4.31% |
| Empty | Initialization (ms) | 358.80 [244.94–384.95] | 359.51 [246.46–374.16] | -0.20% |
| Empty | CPU at initialization (ms) | 343.75 [234.38–375.00] | 328.12 [281.25–375.00] | 4.55% |
| Empty | Accessible control ready (ms) | 431.18 [311.87–451.61] | 425.03 [369.21–442.52] | 1.43% |
| Empty | Settled private memory (MB) | 151.44 [149.64–152.02] | 150.39 [150.03–153.18] | 0.70% |
| Empty | Settled CPU (ms) | 62.50 [46.88–125.00] | 31.25 [15.62–31.25] | 50.00% |
| Empty | Shutdown (ms) | 140.44 [123.81–154.27] | 136.41 [107.90–154.80] | 2.87% |
| 1,000 by last launch | Initialization (ms) | 663.88 [529.57–772.32] | 570.13 [504.42–644.57] | 14.12% |
| 1,000 by last launch | CPU at initialization (ms) | 656.25 [562.50–796.88] | 531.25 [468.75–609.38] | 19.05% |
| 1,000 by last launch | Settled private memory (MB) | 148.12 [147.33–149.99] | 147.72 [147.33–149.52] | 0.27% |
| 1,000 by last launch | Settled CPU (ms) | 546.88 [468.75–578.12] | 453.12 [312.50–531.25] | 17.14% |
| 1,000 by last launch | Shutdown (ms) | 141.27 [119.64–152.02] | 136.37 [129.05–153.89] | 3.47% |

With 1,000 profiles sorted by last launch, median initialization fell by 14.12%, initialization CPU by 19.05%, and settled CPU by 17.14%. Empty-profile readiness improved by 1.43%, with a 0.71 ms increase in the initialization median. The by-name workload showed 8.40% lower median initialization time, a 15.63 ms increase in initialization CPU and 0.34 MB higher settled private memory. Its ranges overlap. These timings compare binaries within this pass. Filesystem caching and host activity differ across passes.

### Verification and current artifacts

- `cargo check --locked`, `cargo clippy --locked --all-targets` and `cargo test --locked` completed. All 959 active tests passed, with 57 ignored. Clippy warnings matched the third pass.
- Native Windows Automation matched 48 main-window controls and 139 controls with Settings open. Both builds discovered external instance creation, rename and removal on successive idle scans. A restart preserved all 50 fixture file hashes.
- Both extracted EXEs returned identical output and exit codes for launcher help, version, updater help and invalid-import diagnostics. The Windows PowerShell 5.1 bundle command reproduced the benchmarked EXE hash. Portable ZIPs from PowerShell 7 and Windows PowerShell 5.1 were extracted and their entry sets and payload hashes verified.
- Latest Windows x64 EXE at `target/optimization-distribution/PrismLauncher-Rust.exe`. SHA-256 `789e22166b4e77cbdfb3d37ff41245a91b33757592f45094ca45f480d21f3183`.
- Latest portable ZIP at `target/optimization-distribution/PrismLauncher-Rust-windows-x86_64-portable.zip`. SHA-256 `60972cce7994853f97764d0773e3a3a16271c8d6c92eda614188154680f22506`.
- The third-pass EXE and ZIP remain available under `target/optimization-round3-size-candidate.exe` and `target/optimization-audit/round3-candidate-package/`. The current benchmark records are under `target/optimization-audit/round4-*`.

Rebuild with `powershell -ExecutionPolicy Bypass -File .\scripts\bundle-windows.ps1`. Package the resulting EXE with `scripts/package-windows.ps1 -Executable <exe> -Architecture x86_64 -Version 0.8.0 -OutputDirectory <dir> -PortableOnly`. Repeat timings with `scripts/audit-windows.ps1 -Executable <exe> -OutputDirectory <dir> -InitializedProfile -QuietProfile -Samples 7 -IdleSeconds 3`. Add `-MeasureAccessibleReady` for the empty profile, or `-FixtureInstances 1000` for a populated profile. Add `-SortByLastLaunch` for the last-launch workload.

Non-x64 builds, installer execution, CI and live provider and gameplay workloads remain unverified in this pass.

## P. Fifth optimization pass

The new Windows x64 MSVC build uses the fourth-pass release profile. Its baseline is the verified 31,404,544-byte executable from section O. Both executables were extracted from their respective portable packages. The reference ZIP and EXE remain available under `target/optimization-audit/round4-candidate-package/` and `target/optimization-audit/round4-candidate-unpacked/`.

### Changes and trade-offs

- The default artwork loader previously rasterized all 81 embedded SVG entries and uploaded 162 normal and disabled textures during construction. `src/ui/artwork.rs` now loads a pair on first use. The active theme and base icon views share the cached pair. The first use of each new icon pays its rendering cost. Opening every tool can reduce long-session memory savings. Assets and theme overrides retain the existing sources and pixel transformations.
- `Launcher::selected_instance` returns immediately when there is no selection, skipping scans of the full instance vector in shell controls.
- The audit script measures CPU and private memory again when the enabled Add Instance control appears. This accounts for work deferred past the launcher's initialization marker. This readiness proxy covers the main window. First-use latency across all dialogs is unverified.
- The worker-slot regression test now passes an isolated atomic counter to the same acquire and release operations as production. Production still shares the six-slot counter across image workers. The original test assumed exclusive use of all six slots and failed twice in parallel while passing in isolation.

### Distribution and build

| Windows x64 metric | Fourth pass | Fifth pass | Increase |
| --- | ---: | ---: | ---: |
| EXE bytes | 31,404,544 | 31,407,616 | 3,072 (0.01%) |
| Bundle bytes | 31,463,437 | 31,466,509 | 3,072 (0.01%) |
| Portable ZIP bytes, PowerShell 7 | 12,015,326 | 12,018,645 | 3,319 (0.03%) |

The initial isolated Release build took 439.79 seconds. The final build incorporating the worker test fix took 605.35 seconds including time waiting for the first build's Cargo lock. The bundle command reproduced the final executable hash. Windows PowerShell 5.1 produced a 12,071,749-byte archive. Both ZIP formats passed extraction, notice, marker and executable hash checks.

### Runtime

Seven launches per build and scenario with fresh quiet returning profiles. The 250-instance and empty scenarios use the UI Automation readiness probe. The 1,000-instance workload uses the initialization marker. Settled CPU is process CPU time over three seconds after a three-second settling interval. Memory is measured in decimal MB. Each row gives the median [minimum–maximum] and the difference between medians. Comparisons use the same workload within each pair.

| Instances | Metric | Fourth pass | Fifth pass | Savings |
| --- | --- | ---: | ---: | ---: |
| Empty | Initialization (ms) | 391.23 [387.72–406.05] | 335.86 [222.03–358.20] | 55.37 (14.15%) |
| Empty | CPU at initialization (ms) | 359.38 [312.50–421.88] | 343.75 [218.75–359.38] | 15.63 (4.35%) |
| Empty | Private memory at initialization (MB) | 146.28 [132.30–159.77] | 128.34 [126.12–143.41] | 17.93 (12.26%) |
| Empty | Control ready (ms) | 470.32 [459.11–538.26] | 410.31 [274.86–423.72] | 60.01 (12.76%) |
| Empty | CPU at readiness (ms) | 421.88 [390.62–656.25] | 375.00 [250.00–437.50] | 46.88 (11.11%) |
| Empty | Private memory at readiness (MB) | 155.65 [153.80–156.96] | 144.20 [143.77–145.12] | 11.46 (7.36%) |
| Empty | Settled CPU (ms) | 31.25 [0.00–62.50] | 31.25 [0.00–125.00] | 0.00 (0.00%) |
| Empty | Settled private memory (MB) | 151.59 [150.34–153.05] | 140.25 [138.26–140.67] | 11.34 (7.48%) |
| Empty | Peak working set (MB) | 145.41 [145.33–145.50] | 135.87 [135.70–136.20] | 9.54 (6.56%) |
| Empty | Shutdown (ms) | 135.39 [128.13–167.59] | 133.02 [127.86–150.56] | 2.37 (1.75%) |
| 250 | Initialization (ms) | 362.83 [324.70–520.82] | 300.04 [271.31–402.88] | 62.79 (17.31%) |
| 250 | CPU at initialization (ms) | 359.38 [296.88–562.50] | 296.88 [250.00–406.25] | 62.50 (17.39%) |
| 250 | Private memory at initialization (MB) | 140.85 [134.63–152.78] | 130.21 [124.35–135.20] | 10.64 (7.55%) |
| 250 | Control ready (ms) | 504.04 [465.11–726.80] | 436.58 [380.89–583.74] | 67.46 (13.38%) |
| 250 | CPU at readiness (ms) | 593.75 [531.25–921.88] | 546.88 [453.12–578.12] | 46.87 (7.89%) |
| 250 | Private memory at readiness (MB) | 151.27 [149.86–153.43] | 137.89 [136.27–138.31] | 13.39 (8.85%) |
| 250 | Settled CPU (ms) | 156.25 [78.12–968.75] | 109.38 [78.12–125.00] | 46.87 (30.00%) |
| 250 | Settled private memory (MB) | 150.20 [147.92–151.09] | 137.83 [135.52–138.09] | 12.37 (8.24%) |
| 250 | Peak working set (MB) | 141.39 [141.26–144.11] | 135.58 [134.98–135.85] | 5.82 (4.11%) |
| 250 | Shutdown (ms) | 136.75 [110.23–156.59] | 126.46 [122.15–133.96] | 10.29 (7.52%) |
| 1,000 | Initialization (ms) | 806.57 [475.12–1116.06] | 737.34 [569.58–807.52] | 69.23 (8.58%) |
| 1,000 | CPU at initialization (ms) | 750.00 [437.50–843.75] | 703.12 [578.12–812.50] | 46.88 (6.25%) |
| 1,000 | Private memory at initialization (MB) | 139.89 [128.48–152.72] | 127.74 [120.21–135.79] | 12.15 (8.68%) |
| 1,000 | Settled CPU (ms) | 296.88 [250.00–343.75] | 281.25 [250.00–1953.12] | 15.63 (5.26%) |
| 1,000 | Settled private memory (MB) | 149.81 [148.09–150.81] | 137.16 [135.16–142.04] | 12.64 (8.44%) |
| 1,000 | Peak working set (MB) | 142.10 [141.78–142.35] | 135.70 [135.38–140.45] | 6.40 (4.50%) |
| 1,000 | Shutdown (ms) | 147.64 [131.51–155.95] | 141.27 [122.29–152.08] | 6.37 (4.31%) |
| 1,000 repeat | Initialization (ms) | 620.85 [466.69–827.20] | 644.63 [511.94–1018.81] | -23.78 (-3.83%) |
| 1,000 repeat | CPU at initialization (ms) | 515.62 [468.75–703.12] | 593.75 [421.88–781.25] | -78.13 (-15.15%) |
| 1,000 repeat | Private memory at initialization (MB) | 140.30 [132.06–152.98] | 128.41 [122.73–135.97] | 11.88 (8.47%) |
| 1,000 repeat | Settled CPU (ms) | 296.88 [203.12–765.62] | 234.38 [218.75–359.38] | 62.50 (21.05%) |
| 1,000 repeat | Settled private memory (MB) | 149.41 [147.27–151.80] | 137.03 [135.06–137.86] | 12.39 (8.29%) |
| 1,000 repeat | Peak working set (MB) | 141.51 [141.21–141.92] | 135.51 [135.08–135.82] | 6.00 (4.24%) |
| 1,000 repeat | Shutdown (ms) | 123.22 [109.34–135.27] | 130.08 [115.64–174.91] | -6.86 (-5.57%) |

All 56 launches exited cleanly. Median time to the enabled control improved by 12.76% on the empty profile and 13.38% with 250 instances. Settled private memory fell by 11.34–12.64 MB across the comparisons. Idle CPU was unchanged for the empty profile and lower at the populated-profile medians.

One candidate sample used 1,953.12 ms of CPU during the 1,000-instance settled interval. Repeating the scenario with the baseline first yielded a candidate maximum of 359.38 ms. The cause of the spike is unverified. Median initialization in the first 1,000-instance comparison improved by 8.58%, but the repeat took 3.83% longer and used 15.15% more startup CPU. The large-profile timings overlap, so the evidence for faster startup there is mixed. The selected build trades a 3 KB increase in EXE size for the consistent memory reduction and faster measured readiness in both UI Automation workloads.

### Checks and artifacts

- The first-use test reproduced eager texture uploads before the change and passed afterward. Tests covered disabled-first lookup, shared texture IDs, missing glyphs, theme override and restoration, and exact normal and disabled pixel and filter comparisons against independent rasters for all embedded SVG entries.
- `cargo check --locked` and `cargo clippy --locked --all-targets` completed with the prior warning set. Two consecutive final `cargo test --locked` runs each passed 960 tests with 57 ignored. An earlier run hit Windows socket error 10035 in the legacy native companion loopback test. That test passed independently and in both subsequent full runs.
- Packaged executables matched in four CLI comparisons, 48 main-window controls and 139 controls with Settings open. Both picked up external additions, renames and removals and preserved all 50 fixture file hashes after restart. The installer, other targets, live providers and full game launches remain unverified.
- The verified `target/optimization-distribution/PrismLauncher-Rust.exe` has SHA-256 `4b03e60a231edc28542c0bcfeb3893eead75def7712e0dc6bf1d5e8534818703`.
- The verified `target/optimization-distribution/PrismLauncher-Rust-windows-x86_64-portable.zip` has SHA-256 `6563e381c2bc20ec31512f801e016227c83fbdbf7258b8478aa38b650c43d390`.

Use the section O build and package commands with `CARGO_TARGET_DIR` set to `target/optimization-round5-release` for the isolated build. Run the same profile audit with `-MeasureAccessibleReady` for 0 and 250 instances and the ordinary marker for 1,000 instances. Use separate output directories per build and workload. Measurements and verification logs are under `target/optimization-audit/round5-*` and `target/optimization-round5-*.log`.

## Q. Sixth optimization pass

### Editor snapshots and detached windows

The native editor keeps a backup of the dialog so child dialogs can return to unsaved edits. That backup copied both the saved and current notes on every frame, even on the log tab. The two versions now share an `Arc<String>` until an edit occurs. The egui text field borrows that string through `Cow` and returns an owned buffer when edited. A successful save shares the edited buffer with the saved version. Editing a large note still incurs a copy. Storage, retry and save-on-leave behavior are unchanged.

The regression test failed on the previous implementation. It now verifies shared storage across cloning and painting, independent Unicode edits and exact saved content. The Windows release passed nine launches on the 150% display. Edit Instance, Settings and New Instance each held one rectangle for 80 readings at 20 ms intervals per state. The six states were initial opening, manual resize, maximized, reopened maximized, restored and reopened restored. Each window returned to (117, 84) at 1153 × 823. The automated geometry test also covers 125% and 150%. The reporting user's display and mixed-monitor transitions remain unverified.

### Measurements

The baseline was the detached-window fix above. Each editor row uses the median of five isolated launches per build and note size. The fixture opened on the console tab. Readiness means the Notes control appeared in UI Automation. After two seconds at 1153 × 823, the test widened the window by one pixel 40 times at 50 ms intervals and waited 300 ms. CPU covers this resize interval. The fixture configuration hash stayed unchanged on every run.

| Metric | Baseline | Selected | Difference |
| --- | ---: | ---: | ---: |
| EXE bytes | 31,408,640 | 31,412,736 | +4,096 (+0.013%) |
| Portable ZIP bytes | 12,018,865 | 12,018,937 | +72 (+0.0006%) |
| 2 MiB notes, ready ms | 596.10 | 546.00 | −50.10 (−8.40%) |
| 2 MiB notes, resize CPU ms | 546.88 | 312.50 | −234.38 (−42.86%) |
| 2 MiB notes, private bytes before resizing | 149,839,872 | 147,685,376 | −2,154,496 (−1.44%) |
| 2 MiB notes, private bytes after resizing | 154,247,168 | 152,612,864 | −1,634,304 (−1.06%) |
| 2 MiB notes, peak working set bytes | 148,242,432 | 142,024,704 | −6,217,728 (−4.19%) |
| 256 B notes, ready ms | 487.53 | 505.64 | +18.11 (+3.71%) |
| 256 B notes, resize CPU ms | 375.00 | 359.38 | −15.62 (−4.17%) |
| 256 B notes, private bytes before resizing | 147,136,512 | 146,501,632 | −634,880 (−0.43%) |
| 256 B notes, private bytes after resizing | 149,852,160 | 150,908,928 | +1,056,768 (+0.71%) |
| 256 B notes, peak working set bytes | 139,620,352 | 139,771,904 | +151,552 (+0.11%) |

With 2 MiB notes, all five resize CPU readings (250–391 ms) were below the previous range (469–1,406 ms) over similar elapsed times (2,964 vs 2,974 ms median). Peak working set also fell in every large-note sample. Short-note results and editor readiness ranges overlap. The size increase buys a measurable benefit for large drafts. There is no clear improvement for typical short notes.

The initialized empty main-window profile ran seven times per build in each order, with a three-second idle interval. All 28 samples exited cleanly.

| Median | Baseline first, baseline → selected | Selected first, baseline → selected |
| --- | ---: | ---: |
| Initialization ms | 335.32 → 344.77 (+9.45, +2.82%) | 346.71 → 348.97 (+2.26, +0.65%) |
| Accessible readiness ms | 406.94 → 419.33 (+12.39, +3.04%) | 417.13 → 424.85 (+7.72, +1.85%) |
| CPU through readiness ms | 375 → 375 (0%) | 390.62 → 375 (−15.62, −4.00%) |
| Idle CPU ms | 31.25 → 31.25 (0%) | 31.25 → 31.25 (0%) |
| Idle private bytes | 139,051,008 → 139,522,048 (+471,040, +0.34%) | 138,969,088 → 139,681,792 (+712,704, +0.51%) |

Main-window readiness medians were slightly slower in both orders. The ranges overlap substantially, so a small regression is possible. No startup improvement is claimed. This change targets the instance editor.

### Verification and artifacts

- `cargo check --locked` passed. `cargo clippy --locked --all-targets` produced the prior warning set. `cargo test --locked` passed 962 tests with 57 ignored. The lockfile and section J components were unchanged.
- The Windows release build took 5 min 56 s with cached dependencies and concurrent checks. The 31,471,629-byte bundle and both PowerShell portable packages matched the release EXE and notice hashes. Both portable packages contained an empty `portable.txt`. The four CLI cases matched output and exit status. Native checks matched 48 main-window and 139 Settings control entries, detected external changes and preserved 50 files across restart.
- EXE SHA-256 `04106bb018ae77f7ba078fc0822525fa4c91e34d981f752e5b5e421ec73ffd79`.
- Portable ZIP SHA-256 `7c828048ceb5acc7ea50f00f66c85bd95a3c584c9e64f724b71332d25bd56e4b`.
- Use the section P build target and section O package commands. The selected files are in `target/optimization-distribution`. The previous build and raw measurements are under `target/optimization-audit/round6-*`. The following local PowerShell checks use generated helpers in `target` and require fresh output directories.

```powershell
$exe = 'target/optimization-distribution/PrismLauncher-Rust.exe'
powershell.exe -NoProfile -ExecutionPolicy Bypass -File target/window-restart.ps1 -Binary $exe -Folder target/recheck-window
foreach ($size in 256,2097152) {
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File target/notes-measure.ps1 -Binary $exe -Folder "target/recheck-notes-$size" -Size $size -Runs 5
}
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/audit-windows.ps1 -Executable $exe -OutputDirectory target/recheck-empty -InitializedProfile -QuietProfile -Samples 7 -IdleSeconds 3 -FixtureInstances 0 -MeasureAccessibleReady
```

## R. Seventh optimization pass

The instance list now extracts the displayed fields, UUID and sort timestamp in one pass over the same size-limited configuration file. It skips allocating editable copies of unrelated settings and notes. Opening Notes reads only the last applicable value, with the original unquoting rules. Edits still use the complete INI document. Section J components and the lockfile remain unchanged.

An isolated release harness compared both readers on 1,000 generated configurations. Profile values, sort keys, editable lookups and notes matched. With 60 additional settings and a 2 MiB note, median elapsed time for 40 profile reads fell from 105.918 to 56.214 ms (−49.704 ms, −46.93%). With a 256-byte note, 2,000 reads fell from 184.547 to 163.773 ms (−20.774 ms, −11.26%), with high variance. These are seven alternating-order batches including local file reads.

I removed an experimental startup font worker. In 12 alternating pairs per workload, it won only six readiness comparisons in each workload and median CPU through readiness rose by 11.11% on empty profiles and 7.81% with 250 instances. The selected build keeps the existing font initialization.

### Windows release comparison

The baseline was the section Q distribution. Concurrent group-dialog changes entered the workspace during the first build. Package verification caught the resulting EXE mismatch. The selected release was rebuilt and repackaged with those edits intact. Whole-application differences include those changes. Six pairs per workload used fresh quiet profiles and reversed launch order every pair. Populated profiles used last-launch sorting. Readiness means UI Automation found the enabled Add Instance control. Idle CPU covers three seconds.

| Median | Empty, previous → selected | 250 instances, previous → selected |
| --- | ---: | ---: |
| Initialization ms | 343.070 → 332.580 (−10.490, −3.06%) | 338.745 → 291.055 (−47.690, −14.08%) |
| Ready ms | 415.045 → 406.830 (−8.215, −1.98%) | 454.330 → 384.075 (−70.255, −15.46%) |
| CPU through readiness ms | 406.250 → 382.810 (−23.440, −5.77%) | 554.685 → 484.375 (−70.310, −12.68%) |
| Idle CPU ms | 31.250 → 31.250 (0%) | 101.565 → 132.810 (+31.245, +30.76%) |
| Idle private bytes | 138,698,752 → 138,868,736 (+169,984, +0.12%) | 137,420,800 → 136,818,688 (−602,112, −0.44%) |
| Peak working set bytes | 135,073,792 → 135,112,704 (+38,912, +0.03%) | 134,834,176 → 134,944,768 (+110,592, +0.08%) |

The selected build reached readiness sooner in five of six pairs in each workload. RAM differences were small. The separate five-run 2 MiB editor workload showed mixed results. Median editor readiness increased from 447.17 to 575.01 ms (+127.84 ms, +28.6%), resize CPU fell from 406.25 to 375 ms (−31.25 ms, −7.7%) and peak working set fell from 141,987,840 to 141,824,000 bytes (−163,840, −0.12%). The ranges overlap. The isolated reader improvement does not establish a speedup for opening the editor.

A follow-up with 250 instances, four alternating pairs and a three-second settling period showed higher median CPU over ten idle seconds (960.935 → 1,101.565 ms, +140.630 ms, +14.63%). Two pairs favored each build. Private memory rose by 1,976,320 bytes (+1.43%) and readiness was slower (434.22 → 463.74 ms, +6.80%). Startup results are mixed and idle CPU may have regressed. The reader runs on loading or reloading, outside the unchanged metadata poll. The measurements do not isolate the cause.

### Selected files and checks

- The EXE grew from 31,412,736 to 31,436,288 bytes (+23,552, +0.075%). The ZIP grew from 12,018,937 to 12,026,087 bytes (+7,150, +0.059%). The bundle totals 31,495,181 bytes.
- The Windows release rebuilt in 5 min 27 s. Locked check and Clippy passed with the previous warnings. Tests passed 964 with 57 ignored. All four CLI comparisons, both portable payload checks, 48 main and 139 Settings control comparisons, external file changes and 50 restart file hashes passed. All 18 detached-window stability checks passed across nine launches.
- EXE SHA-256 `7beb2f4f4cc0f4b86f165675a7d156652a0bb22d3086f3435a31bdcd569c31ed`.
- ZIP SHA-256 `59aaa2cd07c13bf454a4e2a05c2df6d99ccbd8d2c6a09b6a81658268c6a51c9b`.
- Repeat section Q using the selected distribution. Local comparison scripts and raw results are in `target/optimization-audit/round7-selected-*`. Use fresh output paths for the pairs and idle scripts. The parser harness and batch timings are in `target/optimization-audit/round7-parser`. Other platforms, the installer and live services remain unverified.

## S. Eighth optimization pass

### Scope and checks

The previous distribution in section R is the baseline. Two changes address unnecessary work in the application UI. No dependency, asset, installer, provider, file format, native integration or section J change was made.

- **Instance polling.** egui 0.31.1 subtracts a predicted frame from each delayed repaint. A regression test reproduced a wake after 1,233.33 ms for a 1,250 ms deadline. The launcher then redrew the grid before it could start a scan. Both the worker and UI now compensate for that lead time on delayed listing requests. The 1,250 ms schedule, immediate notifications for changes, other redraw requests and live filesystem checks remain intact. The regression checks both a full interval and a wait shorter than the predicted frame, plus immediate repaint.
- **Other Logs.** The editor used to allocate a string for every nonempty line, then remove unwanted lines while retaining the vector's full capacity. A three-line view could retain room for over 10,000 entries. Filtering borrowed lines from the beginning or end before copying bounds allocation by the display limit. Stop mode still replaces the final visible line with the original overflow warning only when another nonempty line exists. Tail mode preserves chronological order. The byte limit and full read remain in place, including gzip validation. The separate launcher log viewer retains its original behavior.

### Opening Other Logs

Five fresh launches per build and setting used a local 10,400,000-byte plain log with 400,000 nonempty lines. Windows UI Automation selected Other Logs from the instance console and measured time and process CPU until the Delete Selected control appeared. The harness checked that Copy was enabled, closed the launcher and verified the source log hash on every run. Added private memory is the median within-process change from before selection to 700 ms after the controls appeared. These are grouped samples, baseline first. Window scheduling and machine load can affect time and memory.

| Median | 100,000 lines, stop (default) | 500 lines, stop | 500 lines, keep tail |
| --- | ---: | ---: | ---: |
| Open ms | 365.11 → 345.79 (−19.32, −5.29%) | 124.67 → 70.33 (−54.34, −43.59%) | 119.58 → 63.63 (−55.95, −46.79%) |
| CPU ms | 343.75 → 265.62 (−78.13, −22.73%) | 93.75 → 62.50 (−31.25, −33.33%) | 93.75 → 62.50 (−31.25, −33.33%) |
| Added private bytes | 18,341,888 → 8,679,424 (−9,662,464, −52.68%) | 13,135,872 → 5,505,024 (−7,630,848, −58.09%) | 13,516,800 → 5,230,592 (−8,286,208, −61.30%) |
| Process peak working set bytes | 174,792,704 → 153,268,224 (−21,524,480, −12.31%) | 170,582,016 → 152,694,784 (−17,887,232, −10.49%) | 169,967,616 → 152,748,032 (−17,219,584, −10.13%) |

### Main window

Each comparison alternated launch order within a pair and used isolated, initialized English profiles with news and automatic updates off. The short test used six pairs per workload and measured three idle seconds after a 150 ms settling period. The main-window readiness proxy is the appearance of the enabled Add Instance control.

| Median | Empty, previous → selected | 250 instances, previous → selected |
| --- | ---: | ---: |
| Initialization ms | 304.660 → 330.950 (+26.290, +8.63%) | 347.135 → 330.220 (−16.915, −4.87%) |
| Ready ms | 405.090 → 410.920 (+5.830, +1.44%) | 441.305 → 457.815 (+16.510, +3.74%) |
| CPU through readiness ms | 437.500 → 453.125 (+15.625, +3.57%) | 531.250 → 515.625 (−15.625, −2.94%) |
| Three-second idle CPU ms | 125.000 → 54.685 (−70.315, −56.25%) | 125.000 → 703.130 (+578.130, +462.50%) |
| Idle private bytes | 139,436,032 → 139,696,128 (+260,096, +0.19%) | 136,542,208 → 139,548,672 (+3,006,464, +2.20%) |
| Peak working set bytes | 135,837,696 → 135,804,928 (−32,768, −0.02%) | 135,221,248 → 137,517,056 (+2,295,808, +1.70%) |

The selected 250-instance CPU readings split into two groups. Three were 62.50–109.38 ms and three were 1,296.88–1,734.38 ms. The earlier build with just the scheduling change gave mixed results over ten seconds (empty 140.62 → 78.12 ms, populated 625 → 640.62 ms). The following repeat fixed both windows at the same position and size, used five pairs per workload and measured ten idle seconds after three seconds of settling. An initial test profile had malformed geometry JSON and opened the setup wizard. That run timed out before measurement. The corrected harness checks the nested settings on disk before launch.

| Median at 800 × 600, position (20, 20) | Empty, previous → selected | 250 instances, previous → selected |
| --- | ---: | ---: |
| Initialization ms | 311.75 → 295.40 (−16.35, −5.24%) | 397.53 → 393.62 (−3.91, −0.98%) |
| Ready ms | 399.71 → 417.50 (+17.79, +4.45%) | 497.52 → 519.17 (+21.65, +4.35%) |
| Ten-second idle CPU ms | 187.50 → 62.50 (−125.00, −66.67%) | 671.88 → 593.75 (−78.13, −11.63%) |
| Idle private bytes | 142,639,104 → 139,292,672 (−3,346,432, −2.35%) | 136,933,376 → 136,945,664 (+12,288, +0.01%) |
| Peak working set bytes | 139,501,568 → 135,598,080 (−3,903,488, −2.80%) | 135,565,312 → 135,946,240 (+380,928, +0.28%) |

Idle CPU fell in all five empty pairs and four of five populated pairs with fixed geometry. The short-test spikes did not recur during that comparison. Their cause remains unresolved. Readiness medians were slower in both final comparisons, so there may be a small startup regression. No general startup or RAM improvement is claimed. The strongest result is the reduction in memory used when opening large logs.

### Verification and files

- The timing regression and retained-capacity regression failed on their respective prior implementations. Both now pass. Tests include exact and exceeded line limits, one-line limits, mixed line endings, Unicode, blank lines, invalid UTF-8 and gzip, plus the existing size and decoding checks. All 30 measured editor runs kept the source log unchanged.
- `cargo check --locked` and `cargo clippy --locked --all-targets` passed with the prior warning set. `cargo test --locked` passed 967 tests with 57 ignored. The Windows release built in 7 min 52 s with cached dependencies. The lockfile stayed unchanged.
- The four CLI comparisons matched expected exits and byte-for-byte output. The 48 main and 139 Settings controls matched. External additions, renames and removals appeared within one scan interval and all 50 fixture hashes survived restart. Edit Instance, Settings and New Instance held steady for 80 readings in each of 18 states across nine launches. Other operating systems, a clean installer run, live providers and game launches remain unverified.
- The EXE changed from 31,436,288 to 31,438,336 bytes (+2,048, +0.0065%). The bundle changed from 31,495,181 to 31,497,229 bytes (+2,048, +0.0065%). The portable ZIP changed from 12,026,087 to 12,026,914 bytes (+827, +0.0069%). Both PowerShell packaging paths produced the expected executable, empty portable marker and identical license and upstream notices.
- EXE SHA-256 `8164b8a6804f99a774efe14f1869219e9f765b130eea38065e2f63636cb52ec0`.
- Portable ZIP SHA-256 `0fe12e1cde829655454b9b75ae6d86b4d9230dd08bd2c95467b2ef9709f5269b`.

Use the section P build target and section Q checks. The local baseline is under `target/optimization-audit/round8-baseline`, the timer experiment uses `round8-*` and the combined package and launch tests use `round8b-*`. The scripts `round8b-pairs.ps1` and `round8b-placed.ps1` measure short and longer intervals respectively. The log runs are in `round8-logs-{baseline,candidate}-{default,stop,tail}`. To repeat the default log case with the generated local harness, use a fresh folder per run and replace the executable with the baseline for comparison.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File target/round8-log-measure.ps1 -Binary target/optimization-distribution/PrismLauncher-Rust.exe -Folder target/recheck-other-logs -Size 400000 -Runs 5 -Limit 100000 -StopOnOverflow 1
```

For the other cases set `-Limit 500` and use `-StopOnOverflow 1` for the warning or `-StopOnOverflow 0` for the tail.

## T. Ninth optimization pass

### Settings and startup

- Normal startup uses the native settings already parsed for instance directories to place the main window. When that snapshot has no native window state, the default viewport suffices. Both fallback folder lookups can share one legacy configuration read. The launcher still checks for fresh settings during UI initialization. An edit between the directory lookup and window creation can affect the UI while the initial position reflects the earlier snapshot. Migration keeps its separate load. A standalone editor drops the startup snapshot before creating its hidden root.
- Preference saves now buffer the pretty JSON and final newline, explicitly flush, sync the temporary file, preserve the existing unreadable-file backup check and atomically replace the original. This reduces write operations without dropping fields or changing persistence timing. The pass leaves section J components and dependencies untouched.

### Comparison with section S

Tested both unpacked portable executables with isolated English profiles, fixed 800 × 600 geometry at (20, 20), and alternating launch order. Empty profiles and 250 synthetic instances sorted by last launch each had two cases. The **update** profile needed the one-time window preference save. The **returning** profile started with a complete settings file from the previous build. Initialization ends at `--alive`. Ready means Windows UI Automation found the enabled Add Instance control. Neither measures cold boot or time to a fully presented interactive frame.

The first run used six pairs per condition. After three seconds to settle, each process idled for three seconds. The two 250-instance cases then had four more pairs each with ten seconds of idle sampling. Startup measurements precede both idle periods. All comparisons below run from section S to T. Percent changes use the unrounded medians.

**Process writes.** Windows `GetProcessIoCounters` recorded exactly the same counts across repeats for each build and case, independent of instance count. All 64 launches exited cleanly. For each condition, every saved settings file had the same SHA-256 across both builds.

| Profile | Through initialization | Through process exit |
| --- | ---: | ---: |
| Update | 1,092 → 122 (−970, −88.83%) | 2,078 → 138 (−1,940, −93.36%) |
| Returning | 121 → 121 (unchanged) | 1,107 → 137 (−970, −87.62%) |

These counters cover the whole process. Median bytes written through initialization stayed within 3 bytes in the first comparison. Fewer operations do not imply less physical data written. A returning profile only saved on exit.

**Launch and memory.** Medians combine all launches for each condition. Ready p90 uses nearest rank, which is the maximum for the six-pair cases. Peak working set is sampled before shutdown.

| Metric | Update, empty | Returning, empty |
| --- | ---: | ---: |
| Initialization ms | 290.61 → 266.69 (−8.23%) | 345.98 → 348.94 (+0.86%) |
| Ready ms | 369.38 → 361.56 (−2.11%) | 408.40 → 405.86 (−0.62%) |
| Ready p90 ms | 1,557.25 → 2,190.14 | 427.39 → 491.68 |
| CPU through ready ms | 359.38 → 367.19 (+2.17%) | 351.56 → 367.19 (+4.44%) |
| Idle private bytes | 137,713,664 → 137,695,232 (−0.01%) | 137,048,064 → 136,820,736 (−0.17%) |
| Peak working set bytes | 135,407,616 → 135,194,624 (−0.16%) | 135,378,944 → 135,292,928 (−0.06%) |

| Metric | Update, 250 instances | Returning, 250 instances |
| --- | ---: | ---: |
| Initialization ms | 405.75 → 345.20 (−14.92%) | 412.30 → 328.08 (−20.43%) |
| Ready ms | 527.28 → 471.45 (−55.83, −10.59%) | 533.04 → 436.73 (−96.31, −18.07%) |
| Ready p90 ms | 679.81 → 521.21 | 604.16 → 485.81 |
| CPU through ready ms | 601.56 → 601.57 (+0.01, <0.01%) | 609.38 → 500.00 (−109.38, −17.95%) |
| Idle private bytes | 136,175,616 → 136,540,160 (+364,544, +0.27%) | 136,474,624 → 136,916,992 (+442,368, +0.32%) |
| Peak working set bytes | 134,844,416 → 134,868,992 (+0.02%) | 134,486,016 → 134,891,520 (+0.30%) |

**Idle CPU.** These are milliseconds of process CPU time over the stated interval. The shortest empty-profile readings are close to the observed 15.6 ms CPU timer step.

| Profile | Three seconds, six pairs | Ten seconds, four pairs |
| --- | ---: | ---: |
| Update, empty | 7.81 → 15.62 (+7.81) | Unmeasured |
| Returning, empty | 15.62 → 31.25 (+15.63) | Unmeasured |
| Update, 250 | 132.81 → 171.88 (+29.42%) | 578.13 → 554.69 (−4.05%) |
| Returning, 250 | 156.25 → 132.81 (−15.00%) | 695.32 → 570.32 (−17.98%) |

The populated update case was slower to ready in the first batch by 13.04 ms and faster in the second by 139.91 ms. Overall, readiness improved in seven of ten populated update pairs and eight of ten populated returning pairs. The ten-second CPU comparison favored the new build in three of four pairs for each populated case. Timing varied considerably and the slowest empty launches took longer. The reliable result is fewer writes per save. There is no general RAM reduction or guarantee of faster startup on other systems.

### Validation and artifacts

- `cargo check --locked`, `cargo clippy --locked --all-targets` and `cargo test --locked` passed with the prior Clippy warnings, 971 passed tests, 0 failed and 57 ignored. Four additional tests cover settings reuse and later edits, invalid settings, legacy folder fallback and exact JSON output including a payload larger than the buffer. The dependency lockfile is unchanged. The Windows release took 7 min 13 s with cached dependencies and concurrent checks.
- Four CLI cases matched the prior build byte for byte with expected exit codes. All 48 main and 139 Settings controls matched. External additions, renames and removals appeared within one scan interval. All 50 fixture hashes survived restart.
- Edit Instance, Settings and New Instance each passed opening, resizing, maximizing, restarting and restoring at 150% scaling. All 18 sampled states across nine launches held one rectangle for 80 readings each. Standalone `--show fixture01` also held steady for 80 samples on each build, exited cleanly and preserved the main window geometry and fixture. The initial baseline check compared decimal coordinates as strings and failed on `920.0` versus `920`. Both builds passed numeric comparison.
- EXE 31,438,336 → 31,440,896 bytes (+2,560, +0.0081%). Uncompressed bundle 31,497,229 → 31,499,789 bytes (+2,560, +0.0081%). PowerShell 7 portable ZIP 12,026,914 → 12,027,243 bytes (+329, +0.0027%). The extra 2.5 KiB in the EXE buys fewer operations on every preference save. PowerShell 5.1 also packaged the verified executable. The portable payload includes the license, notices and empty portable marker.
- The latest files are in `target/optimization-distribution`. EXE SHA-256 `EE213351D8B15C102382FF19C94FB7CDE030DCE4A0A4C00041D95365806CB67E`. Portable ZIP SHA-256 `F25B09CCB0A0DEF72944889AFE11FC6F7E2B8886A1A021FE8D6B8F8EFEC7C496`. The previous files are preserved under `target/optimization-audit/round9-baseline`.
- Other platforms, clean installation, ignored tests, live providers and game launches remain unverified. Physical disk writes and heap allocation remain unmeasured.

The local comparison harnesses and raw `pairs.json` files are under `target/optimization-audit/round9-{pairs,returning,long-pairs,long-returning}` with each script beside its results directory. To repeat on this machine with the same saved inputs and fresh output directories, run the following from the repository root.

```powershell
$root = 'target/optimization-audit'
foreach ($mode in 'pairs', 'returning', 'long-pairs', 'long-returning') {
    $source = Get-Content -Raw -LiteralPath "$root/round9-$mode.ps1"
    $run = "repeat-$mode-" + [guid]::NewGuid().ToString('N')
    $script = "$root/$run.ps1"
    Set-Content -LiteralPath $script -Encoding utf8 -Value ($source.Replace("round9-$mode", $run))
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File $script
    if ($LASTEXITCODE) { throw "Failed $mode" }
}
```

## U. Tenth optimization pass

### Instance scans and grid interactions

- Directory discovery processes each entry as it arrives. It sorts validated IDs in the original filename order within each root, preserving duplicate precedence. It retains only the configuration length and modification time alongside each ID and path. On Windows, the read-only poll uses the directory entry’s non-following metadata, with a fresh lookup on error. Loading instances and checking paths for actions still query the filesystem separately. Both paths check reparse points and canonical targets. The listing hash reuses one path buffer for pack metadata. There is no cross-scan cache. The 1,250 ms schedule, file checks, primary-root precedence, link validation, group files and migration behavior are unchanged.
- Every expanded tile still registers its layout rectangle, interactions, focus and accessibility data. The grid skips tooltip timing checks unless a tile is hovered, already has a tooltip or the UI is showing everything. Clickable controls skip egui's pointer menu processing when unhovered and closed. Open menus, keyboard requests, accessibility actions and widgets that need click registration retain their handlers. Off-screen rows remain available for keyboard navigation and UI Automation.
- This pass changes `src/instances/mod.rs`, `src/ui/mod.rs`, `src/ui/widgets.rs` and two test files. Section J components, the scan interval, dependencies and release settings are unchanged.

### Temporary memory per scan

A standalone Rust harness extracted both versions of the listing scan and its helpers. It ran against the same synthetic directories with the system allocator instrumented for requested sizes. Each case used one warmup and five measured scans of each version. The harness checked matching listing hashes and zero remaining temporary bytes after each scan. Every repeat produced the same counts. Test scaffolding supplied a single root and no additional directories. This measures the scan's temporary Rust allocations separately from the UI and OS caches.

| Instances | Peak live scan bytes | Allocation and reallocation calls | Total bytes requested |
| ---: | ---: | ---: | ---: |
| 0 | 1,362 → 1,362 | 37 → 37 | 7,208 → 7,208 |
| 250 | 244,180 → 77,546 (−166,634, −68.24%) | 8,811 → 7,804 (−11.43%) | 2,131,288 → 1,691,341 (−20.64%) |
| 1,000 | 975,316 → 309,650 (−665,666, −68.25%) | 35,067 → 31,058 (−11.43%) | 8,512,404 → 6,744,303 (−20.77%) |

### First trial and revision

The first build used the same tile changes but collected names and queried each directory separately. Across six alternating pairs per populated profile, median ten-second idle CPU rose from 281.25 to 343.75 ms (+22.22%) with 250 instances and fell from 898.44 to 867.19 ms (−3.48%) with 1,000. Peak temporary scan memory fell by 66%, but Windows process I/O operation counts stayed almost identical. This build was held back. The revision above avoids a separate directory metadata query on the ordinary Windows polling path. Both trials use the same section T baseline.

### Packaged Windows comparison

Compared the section T and U executables unpacked from the portable ZIPs on the same machine. All launches used fresh isolated copies of a complete returning-user profile with English UI, news and automatic updates off, and fixed 800 × 600 geometry at (20, 20). Populated profiles used last-launch sorting. The order alternated within each set of pairs. After the enabled Add Instance control appeared, each process settled for three seconds and then idled for ten seconds. Initialization uses the `--alive` marker. The ready time uses the accessible control and does not establish cold-boot or full interaction latency. All comparisons run from section T to U.

The following medians use six pairs per populated workload and four empty pairs. Windows `GetProcessIoCounters` reports operations other than reads and writes under `OtherOperationCount`. This process-wide number includes metadata operations. It does not measure physical disk traffic.

| Metric | Empty | 250 instances | 1,000 instances |
| --- | ---: | ---: | ---: |
| Idle CPU ms, 10 s | 85.94 → 70.31 (−18.18%) | 296.88 → 328.12 (+10.52%) | 992.19 → 648.44 (−34.65%) |
| Idle CPU range ms | 62.50–125 → 62.50–125 | 218.75–421.88 → 234.38–875 | 796.88–1,937.50 → 593.75–750 |
| Other I/O operations, 10 s | 210 → 210 | 24,258 → 16,258 (−32.98%) | 96,410 → 64,410 (−33.19%) |
| Idle private bytes | 138,817,536 → 139,220,992 (+0.29%) | 136,833,024 → 136,472,576 (−0.26%) | 139,794,432 → 138,938,368 (−0.61%) |
| Idle working set bytes | 134,606,848 → 134,453,248 (−0.11%) | 134,334,464 → 134,156,288 (−0.13%) | 136,716,288 → 136,427,520 (−0.21%) |
| Peak working set bytes | 135,411,712 → 135,309,312 (−0.08%) | 135,116,800 → 134,746,112 (−0.27%) | 139,282,432 → 138,242,048 (−0.75%) |
| Initialization ms | 195.27 → 200.76 (+2.81%) | 245.71 → 255.26 (+3.89%) | 417.83 → 413.06 (−1.14%) |
| Ready ms | 280.37 → 270.65 (−3.47%) | 344.20 → 344.62 (+0.12%) | 514.98 → 502.47 (−2.43%) |
| CPU through ready ms | 320.31 → 296.88 (−7.32%) | 406.25 → 421.88 (+3.85%) | 632.82 → 679.69 (+7.41%) |

With 1,000 instances, idle CPU fell in all six pairs (median reduction 343.75 ms per ten seconds). Private bytes fell in five pairs (median reduction 856,064 bytes). The peak working set fell in every pair (median reduction 1,040,384 bytes). With 250 instances, idle CPU was lower in three pairs and higher in three. The median was 31.24 ms higher, including a run at 875 ms. Both builds recorded the same empty-case CPU range. The small differences in startup time and whole-process memory varied with workload.

**Longer 250-instance check.** To investigate the higher ten-second median, another four pairs used 30 seconds of idle time and reversed the starting order. CPU fell in all four pairs, from a median of 882.81 to 687.50 ms (−195.31 ms, −22.12%). The ranges were 859.38–906.25 and 609.38–781.25 ms. Other I/O operations fell from 72,774 to 48,774 (−24,000, −32.98%). Private bytes fell in every pair, from 138,371,072 to 137,885,696 (−485,376, −0.35%). The median peak working set fell from 135,647,232 to 134,803,456 bytes (−0.62%). End-of-test working sets varied from 13,287,424 to 135,770,112 bytes across the two builds despite similar private memory. The reason is unresolved. The large difference between those working-set medians is too variable to attribute to the change.

The repeat shows a benefit during sustained idle time on this host. The ten-second result remains mixed at 250 instances. Across the 32 first-trial launches and 40 final comparison launches, all processes exited cleanly and the saved preferences had one matching hash per workload.

### Verification and reproduction

- Both new regression tests passed on the original implementation and after the changes. They cover multi-root duplicate precedence and fallback, configuration and pack edits, accessible off-screen menu activation, selection and keyboard scrolling into view. Existing drag-and-drop, inline rename, context menu, group, link and migration tests also passed. `cargo check --locked`, `cargo clippy --locked --all-targets` and `cargo test --locked` passed with the prior warning set. There were 973 passing tests, 0 failures and 57 ignored. The lockfile is unchanged.
- The first local verification script still referenced the section S hash and stopped before packaging. After checking the archived and unpacked baseline against section T, the script was corrected. The first native Settings snapshot on the baseline captured the 48 main controls. The harness now requires two identical Settings snapshots containing the page list and OK button. Stable captures matched for 48 main and 139 Settings controls. External additions, renames and removals appeared within one scan interval. All 50 fixture file hashes survived restart.
- Each release exposed all 250 sorted tiles. The last tile could be selected through Windows UI Automation while off-screen, and an external same-length configuration edit was detected. A separate junction fixture excluded an alias inside the instance root, displayed a valid external instance and detected a rename through that link. The external file retained the expected bytes. All four CLI cases matched the baseline’s exit status and output. Across nine launches, Edit Instance, Settings and New Instance held one rectangle for 80 samples in each of 18 states at 150% scaling.
- The Windows release built in 5 min 12 s with cached dependencies. The EXE grew from 31,440,896 to 31,445,504 bytes (+4,608, +0.015%). The uncompressed bundle grew from 31,499,789 to 31,504,397 bytes (+4,608, +0.015%). The PowerShell 7 portable ZIP grew from 12,027,243 to 12,028,528 bytes (+1,285, +0.011%). Packaging with PowerShell 5.1 produced the same EXE. The license, notices, file counts and empty portable marker were verified.
- Verified files in `target/optimization-distribution` have EXE SHA-256 `EDE30A61D2E55F5349EC7C8BBA40F475FE00735F2C65175D893D4D45BF1A1319` and portable ZIP SHA-256 `BCA7DB080B3BB408320C1D5CDF73F925065AF1A2767A9AEE4C8903EFA49467A1`.
- Other operating systems, clean installation, ignored tests, live providers and game launches remain unverified. Neither the isolated allocation counts nor process private bytes measure the whole application’s peak heap usage.

The section T baseline is under `target/optimization-audit/round10-baseline`. Both trials retain their raw `pairs.json` files in `round10-idle` and `round10b-idle`. The additional 30-second results are in `round10b-sustained`. The allocation harness uses the saved original source and the current scan code. To repeat the final comparison on this Windows machine with the local test inputs and a fresh output directory, run from the repository root.

```powershell
$root = 'target/optimization-audit'
python "$root/round10b-alloc.py"
if ($LASTEXITCODE) { throw 'Allocation comparison failed' }
$run = 'repeat-idle-' + [guid]::NewGuid().ToString('N')
$source = Get-Content -Raw -LiteralPath "$root/round10b-idle.ps1"
Set-Content -LiteralPath "$root/$run.ps1" -Encoding utf8 -Value ($source.Replace('round10b-idle', $run))
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$root/$run.ps1"
if ($LASTEXITCODE) { throw 'Idle benchmark failed' }
python "$root/round10-summary.py" "$root/$run/pairs.json"
```

For the 30-second comparison, change both occurrences of `round10b-idle` in that script to `round10b-sustained` and use `repeat-sustained-` as the run prefix.

## V. Eleventh optimization pass

### Instance scans and grid focus

- The launcher starts one worker on the first poll. It checks the current store every 1,250 ms, with one scan at a time and a bounded notification channel. It wakes the main window when the listing changes. A reload updates the worker’s comparison stamp without restarting its timer. A failed scan leaves the displayed list intact and the worker retries at the next deadline. Dropping the launcher or replacing its store disconnects the worker. The next poll after a folder switch uses the new store. This trades repeated thread starts for one extra sleeping thread.
- Instance discovery reserves space for duplicate IDs once. When validated paths are already in ID order, the stamp calculation reads them directly. Interleaved roots still use a sorted list of references to preserve root precedence and stamp order. No path validation or file checks were removed.
- The instance grid only searches for the focused tile when a navigation key is pressed. It checks focus before consuming the key. Other controls retain their keyboard input. All tiles still register for keyboard navigation and accessibility.
- The changes are in `src/instances/mod.rs`, `src/ui/mod.rs`, `src/ui/settings_dialog.rs`, `src/ui/state.rs` and `src/ui/shell_tests.rs`. Section J items, dependencies and build settings are unchanged.

### Comparison with section U

The scan-only harness compared the previous and current implementations against the same directories. One warmup and five measured scans per case produced identical hashes across implementations and stable allocation counts. The additional two-root fixture included overlapping IDs, mixed case and Unicode. Its hashes also matched. Peak requested memory is specific to the isolated scan, excluding the GUI, sleeping worker, OS and allocator bookkeeping.

| Instances | Peak live scan bytes | Allocation and reallocation calls | Total requested bytes |
| ---: | ---: | ---: | ---: |
| 0 | 1,362 → 1,362 | 37 → 37 | 7,208 → 7,208 |
| 250 | 77,546 → 71,430 (−6,116, −7.89%) | 7,804 → 7,796 | 1,691,341 → 1,676,529 (−0.88%) |
| 1,000 | 309,650 → 285,270 (−24,380, −7.87%) | 31,058 → 31,048 | 6,744,303 → 6,685,059 (−0.88%) |

### First trial

The first candidate reused the worker but left the UI responsible for initiating each scan. Across six alternating pairs per populated profile, median ten-second idle CPU fell 10.53% with 1,000 instances but rose 6.25% with 250. At 250 instances the four-pair 30-second repeat also increased from 664.07 to 703.13 ms (+5.88%). Private memory dropped 1.24% in that repeat. A regression test showed the unchanged scan was still scheduling a grid repaint. This candidate was held back. The revised worker runs its own timer and sends only changes to the UI.

### Final packaged comparison

The section U and V portable executables ran with separate English returning profiles, fixed 800 × 600 geometry, news and automatic updates off and last-launch sorting for populated profiles. Launch order alternated by pair. Each process settled for three seconds after the enabled Add Instance control appeared. The first batch measured ten idle seconds. The second measured 30 seconds at 250 instances, sampling CPU every second with the starting order reversed. Initialization uses `--alive` and readiness uses the Windows UI Automation control. Neither measures cold boot. Figures are medians from section U to V.

| Metric | Empty, four pairs | 250 instances, six pairs | 1,000 instances, six pairs |
| --- | ---: | ---: | ---: |
| Idle CPU ms in 10 s | 101.56 → 7.81 (−93.75 ms) | 156.25 → 203.12 (+46.88 ms, +30.00%) | 757.82 → 640.62 (−117.19 ms, −15.46%) |
| Idle CPU range ms | 15.62–281.25 → 0–46.88 | 125–296.88 → 156.25–281.25 | 593.75–921.88 → 500–796.88 |
| Idle private bytes | 139,567,104 → 138,162,176 (−1.01%) | 136,341,504 → 134,998,016 (−0.99%) | 139,960,320 → 137,164,800 (−2.00%) |
| Peak working set bytes | 135,460,864 → 135,206,912 (−0.19%) | 134,694,912 → 134,244,352 (−0.33%) | 138,962,944 → 137,728,000 (−0.89%) |
| Initialization ms | 224.52 → 205.11 (−8.65%) | 264.20 → 253.58 (−4.02%) | 434.13 → 440.12 (+1.38%) |
| Ready ms | 306.64 → 279.19 (−8.95%) | 364.69 → 341.68 (−6.31%) | 533.29 → 541.25 (+1.49%) |
| CPU through ready ms | 351.56 → 257.81 (−26.67%) | 406.25 → 398.44 (−1.92%) | 679.68 → 679.69 (<0.01%) |

All six 1,000-instance pairs used less idle CPU, private memory and peak working set. End-of-test working set was variable, rising from a median of 77,684,736 to 135,356,416 bytes in this workload, with three pairs in each direction. The cause of the variation is unresolved. The peak working set and private byte measurements are more consistent in these runs. All four empty pairs used less idle CPU. Some empty readings were below the observed 15.6 ms CPU timer step. The 250-instance case used more idle CPU in five of six ten-second pairs. Median thread count after ten seconds increased from 16 to 17 in every workload.

**Longer check at 250 instances.** Idle CPU fell in all four 30-second pairs, from a median of 718.75 to 531.25 ms (−187.50 ms, −26.09%). Ranges were 640.62–843.75 and 515.62–562.50 ms. Across 120 one-second samples per build, median CPU was 15.625 ms for both. The nearest-rank 95th percentile fell from 46.875 to 31.25 ms and the maximum from 62.50 to 46.875 ms. These samples do not establish the cause of past spikes.

Private memory fell in all four pairs, from 138,409,984 to 135,391,232 bytes (−3,018,752, −2.18%). Peak working set fell from 134,873,088 to 134,178,816 bytes (−0.51%). End-of-test working set rose from 19,701,760 to 133,586,944 bytes at the median, with three increases in four pairs. Windows residency readings varied widely across both batches, including one zero baseline reading at 1,000 instances. These readings are retained in the raw results. There is no claim that resident memory fell across workloads.

In this longer batch, time to ready rose in all four pairs, from a median of 328.12 to 358.16 ms (+30.03 ms, +9.15%). The shorter batch showed faster readiness at this size. The revised build was retained for the sustained idle CPU and private memory improvements and the consistent 1,000-instance results. Short idle periods at 250 instances may use more CPU. All 40 final comparison launches exited cleanly and saved preferences matched byte for byte for each workload.

### Verification and files

- A new test failed on section U because two consecutive scans ran on different threads. It passed after the change, including immediate notification for a changed stamp, loading the external instance and replacing the worker after switching folders. The expanded test failed on the first trial’s unnecessary scheduled repaint. The revised worker passed all six focused checks, including the scan deadline, legacy group changes, UUID migration, multi-root edits and off-screen menu and keyboard navigation.
- `cargo check --locked`, `cargo clippy --locked --all-targets` and `cargo test --locked` passed with the previous Clippy warning set. There were 974 passing tests, zero failures and 57 ignored. The release build took 4 min 46 s with cached dependencies. The lockfile is unchanged.
- All four command-line cases matched byte for byte with the expected exit status. Native checks matched 48 main and 139 Settings controls. The new build detected external additions, renames and removals in 965, 750 and 784 ms. All 50 fixture hashes survived restart. In another fixture five consecutive edits appeared in 759–1,027 ms. While the primary folder was unavailable for 2.8 s, the list stayed visible. After restoration the external edit appeared in 679 ms and its contents survived shutdown. The linked directory and 250-tile off-screen selection checks passed. Edit Instance, Settings and New Instance held steady for 80 samples in each of 18 states over nine launches at 150% scaling.
- EXE 31,445,504 → 31,456,768 bytes (+11,264, +0.036%). Uncompressed bundle 31,504,397 → 31,515,661 bytes (+11,264, +0.036%). PowerShell 7 portable ZIP 12,028,528 → 12,034,753 bytes (+6,225, +0.052%). The PowerShell 5.1 and 7 packages contained the same EXE, license, notices and empty portable marker.
- The verified files in `target/optimization-distribution` have EXE SHA-256 `27EAF1A530BFA5B936FED402861CB9A381B939E9D17087687F5118DD1AF815AC` and portable ZIP SHA-256 `6E64962916D273E4923574EA24E729F1358DF4D8EA8EA3F2CF7021E12F2AEE46`. The previous release is preserved under `target/optimization-audit/round11-baseline`.
- Cross-platform behavior, a clean installer run, ignored tests, game launches and live providers remain unverified. The timing results describe these local workloads. The tests do not separate the individual contributions of thread reuse, sorting and keyboard handling.

The local scripts use the archived source, both unpacked packages and the saved synthetic returning profile in `target/optimization-audit`. The raw comparisons are in `round11b-idle/pairs.json` and `round11b-sustained/pairs.json`. Run the following from the project root for fresh measurements with the same local inputs.

```powershell
$root = 'target/optimization-audit'
foreach ($probe in 'alloc','multi') {
    python "$root/round11-$probe.py"
    if ($LASTEXITCODE) { throw "Failed $probe" }
}
foreach ($mode in 'idle','sustained') {
    $run = "repeat-$mode-" + [guid]::NewGuid().ToString('N')
    $source = Get-Content -Raw -LiteralPath "$root/round11b-$mode.ps1"
    Set-Content -LiteralPath "$root/$run.ps1" -Encoding utf8 -Value ($source.Replace("round11b-$mode", $run))
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$root/$run.ps1"
    if ($LASTEXITCODE) { throw "Failed $mode" }
    python "$root/round11-summary.py" "$root/$run/pairs.json"
    if ($LASTEXITCODE) { throw "Inconsistent $mode measurements" }
}
```

## W. Twelfth optimization pass

### Instance editor and opening large libraries

Compared the new Windows x64 release with the saved, hash-checked section V executable. Both ran from their unpacked portable archives in fresh, initialized English test profiles, with news and update checks disabled. Each pair alternated launch order. Results are medians of process CPU time, wall time or memory across runs. CPU time is cumulative across threads. Windows process “Other” I/O includes metadata and control operations and does not measure physical disk reads.

- **Opening a library.** A successful initial load already computes the listing stamp. The worker now waits until 1,250 ms from the start of that load before its first poll. An overdue or missing deadline permits an immediate scan. Later polls retain their cadence. An external edit immediately after loading may wait until that first deadline. A new test creates an instance during this gap and checks that it appears.
- **Screenshots.** Windows supplies regular file sizes and timestamps during directory enumeration. The scanner uses those values and follows the existing path lookup for reparse points and metadata errors. Other platforms retain the path lookup. An empty selection skips unnecessary lookups and selection bookkeeping. The two-second refresh interval and thumbnail decoding are unchanged. Tests cover same-size edits with a changed timestamp, non-ASCII names, uppercase extensions, a directory named like a PNG, selection cleanup and rename cancellation.
- **Mods and other resource lists.** Rows and dependency data are shared across redraws. A resource revision or folder/type change invalidates the index. Search, sorting and column changes reuse it. Empty filters avoid compiling a regex. Selected records are borrowed until the user requests an action. Tests exercise filtering, sorting, cache reuse and invalidation.

### Opening and idle measurements

The 250-instance runs combine six pairs with 10 seconds idle, four with 30 seconds idle, and 12 startup-only pairs. The usable window measurement ends when Windows UI Automation finds an enabled Add Instance control. The first-second sample was taken at median 1,009 and 1,011 ms respectively.

| 250 instances, 22 pairs | Section V | New release | Pairs lower |
| --- | ---: | ---: | ---: |
| First-second CPU | 437.50 ms | 382.81 ms | 14 |
| First-second Other operations | 11,193 | 9,167 | 22 |
| CPU through usable window | 406.25 ms | 359.38 ms | 14 |
| Wall time through usable window | 360.18 ms | 357.56 ms | 13 |
| Private bytes at usable window | 137,371,648 | 136,804,352 | 16 |
| Wall time to startup marker | 271.19 ms | 275.02 ms | 13 |

Median opening CPU decreased 12.5% and mean opening CPU decreased from 418.32 to 389.91 ms. Wall time varied. Mean usable-window time increased from 366.10 to 373.55 ms and the slowest new run took 588.44 ms. There is no reliable wall-time improvement.

| 250 instances | Section V | New release |
| --- | ---: | ---: |
| 10 s idle CPU | 195.31 ms | 210.94 ms |
| 10 s idle private bytes | 135,690,240 | 135,479,296 |
| 10 s idle working set | 133,591,040 | 124,698,624 |
| 30 s idle CPU | 835.93 ms | 828.13 ms |
| 30 s idle private bytes | 137,275,392 | 136,650,752 |
| 30 s idle working set | 75,022,336 | 80,640,000 |

Idle CPU was mixed. The 10-second result rose 8% with 16,238 Other operations on each build. Both builds had a 30-second sample above 2,400 ms CPU. Private memory changed by less than 0.5% in these runs and working sets varied considerably.

Two full pairs plus eight startup-only pairs per additional library size gave these results.

| Instances | First-second CPU | Other operations | Usable window | Private bytes at usable window |
| --- | ---: | ---: | ---: | ---: |
| 0 | 265.63 → 281.25 ms | 2,177 → 2,157 | 253.72 → 270.40 ms | 142,798,848 → 143,378,432 |
| 1,000 | 625.00 → 507.81 ms | 38,269 → 30,224 | 503.91 → 504.48 ms | 139,501,568 → 139,032,576 |

Empty-profile startup was slower, with only three of ten pairs using less CPU. At 1,000 instances eight of ten used less CPU. One earlier 1,000-instance candidate exited roughly seven seconds after launch, before the scripted close. Its log said “Launcher exited” and the original harness did not capture the exit code. The cause is unresolved. That entire incomplete pair was excluded. All ten fresh pairs at that size passed the shutdown checks with additional exit diagnostics.

### Editor measurements

Four alternating pairs loaded 500 synthetic Fabric archives with dependencies and 1,500 small PNGs per profile. The harness checked the displayed count, verified the first visible row after each of 20 Name sort toggles, and waited for the newest screenshot. The 16,000 fixture file hashes matched across the eight profiles before and after testing.

| Median per run | Section V | New release |
| --- | ---: | ---: |
| Open Mods, CPU / wall | 70.31 / 73.58 ms | 62.50 / 74.34 ms |
| 20 sorts including waits, CPU / wall | 304.69 / 2,934.61 ms | 296.88 / 2,978.53 ms |
| Private bytes after sorts | 165,183,488 | 165,236,736 |
| Open Screenshots, CPU / wall | 78.12 / 77.69 ms | 31.25 / 58.99 ms |
| Open Screenshots, Other operations | 6,526.5 | 579 |
| Screenshots idle for about 4.6 s, Other operations | 10,730 | 274 |
| Screenshots idle private bytes | 171,198,464 | 169,682,944 |

Screenshot opening CPU decreased in all four pairs. Idle screenshot CPU ranged from 15.62 to 656.25 ms before and 0 to 15.62 ms after. Zero is below the process timer resolution. Sort CPU improved in only one pair, tied in one and included a 1,062.50 ms candidate outlier. Sort wall time increased in all four pairs. The short measurements include scheduler noise and automation overhead.

A separate optimized Rust probe extracted the redraw statements and dependency builder from both sources and counted allocations for copying or sharing those three cached collections. With 500 synthetic mods the old block requested 109,297 bytes in 2,001 allocations, with 2,000 mods 437,125 bytes in 8,001 allocations. The new block allocated zero in both cases. This isolates temporary allocation traffic and excludes other UI work and retained memory.

The live candidate also detected external mod removal and restoration in 5.00 and 5.05 seconds. Screenshot addition, rename and removal each appeared within a second in this run. The final fixture hash matched.

### Verification and distribution

- All 13 focused tests passed. The first parallel suite failed the “Add Microsoft” text assertion in `settings_all_pages_and_tabs_render_with_upstream_controls`. It passed alone and both serial and parallel full reruns passed 976 tests with 57 ignored. The intermittent failure remains unexplained. Locked check and Clippy passed with the previous 31 binary and 43 test warnings. No dependency or section J changes.
- Four CLI comparisons matched output and exit codes. Main and Settings matched at 48 and 139 controls, with 50 restart files checked. Five external instance edits, missing-root recovery, junction handling, off-screen selection and timestamp editing with 250 tiles passed. The editor, Settings and New Instance passed 18 geometry checks of 80 samples each on this Windows display. Other display setups, non-Windows builds, live provider services and ignored tests remain unverified.
- PowerShell 7 and Windows PowerShell 5.1 packaging passed file set and payload checks. Relative to section V the EXE and three-file bundle each shrank by 1,024 bytes to 31,455,744 and 31,514,637 bytes. The distributed ZIP grew 16 bytes to 12,034,769. The old artifacts remain in `target/optimization-audit/round12-baseline`. The new distribution hashes are below.

| File in `target/optimization-distribution` | SHA-256 |
| --- | --- |
| `PrismLauncher-Rust.exe` | `1CB4639D558F6DB19A3596DF815B79B3ADA312F081281E9B641181615ED6B9BC` |
| `PrismLauncher-Rust-windows-x86_64-portable.zip` | `EEAE1E899CD4D52B1359E4060B5B2F2A64F2A3875AD251AA423165DB26B916CD` |

### Local reproduction

Use PowerShell 7 at the repository root with the local audit files retained under `target`. These scratch harnesses and saved binaries are outside version control. The first verification script packaged and compared the releases, ran native checks and editor pairs and obtained the six completed 250-instance pairs in the idle snapshot. It stopped at the interrupted 1,000-instance pair. The separate open, sustained, scale and repeat-scale scripts completed the measurements. The following commands recheck the source and summarize saved measurements.

```powershell
cargo check --locked
cargo clippy --locked --all-targets
cargo test --locked -- --test-threads=1
cargo test --locked
$env:CARGO_TARGET_DIR = Join-Path $PWD 'target/optimization-round5-release'
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/bundle-windows.ps1
$root = 'target/optimization-audit'
python "$root/round12-copy.py"
python target/round12-editor-summary.py
python "$root/round12-summary.py" "$root/round12-idle/snapshot.json"
python "$root/round12-summary.py" "$root/round12-sustained/pairs.json"
python "$root/round12-summary.py" "$root/round12-scale/pairs.json"
python "$root/round12-open-summary.py"
python "$root/round12-scale-summary.py"
Get-FileHash target/optimization-distribution/PrismLauncher-Rust*
git -c core.safecrlf=false diff --check
git diff --exit-code -- Cargo.lock
```

To repeat timings against the saved portable releases, use fresh output directories. Run only one native harness at a time. The editor and live checks use `target/round12-fixtures.py` and `target/window-helpers.ps1`.

```powershell
$root = 'target/optimization-audit'
$run = 'repeat-' + [guid]::NewGuid().ToString('N')
foreach ($mode in 'editors','idle','open','sustained','repeat-scale') {
    $key = if ($mode -eq 'editors') { 'editor-' } else { $mode }
    $source = Get-Content "$root/round12-$mode.ps1" -Raw
    $source = $source.Replace("round12-$key", "$run-$key")
    Set-Content "$root/$run-$mode.ps1" $source -Encoding utf8
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$root/$run-$mode.ps1"
    if ($LASTEXITCODE) { throw "Failed $mode" }
}
powershell.exe -NoProfile -ExecutionPolicy Bypass -File target/round12-live.ps1 -Binary "$root/round12-candidate/unpacked/PrismLauncher-Rust.exe" -Folder "$root/$run-live" -Size 500
```

Next priorities are reproducing the unexpected exit with exit-code logging, isolating empty-library launch cost, and measuring sort CPU with larger real mod sets. The latter two are low-risk measurements. Changes to refresh cadence or file tracking would need additional parity tests.

## X. Thirteenth optimization pass

### Changes and decisions

- The editor still checks resources every five seconds. A complete tab now compares current entries against the in-memory cache before copying records, including icons. An unchanged scan keeps the sorted rows and dependency index. An edit rebuilds the list in the same directory order before sorting, and recalculates dependency counts. The full scan still handles cold loads, partial results, launch checks and recovery after a scan error. A missing folder clears a populated list. No changes to parsing, codecs, dependency resolution or the disk cache format.
- Game folder selection and validation now share the non-following metadata from a successful lookup within one call. The legacy folder needs only one query, and a failed primary lookup is retried after checking the fallback. Links still go through the existing validation. The listing poll interval and file checks are unchanged.
- Kept this build for its lower 250-instance startup CPU and smaller temporary memory increases in the editor. The results do not establish a general reduction in idle CPU, resident RAM or sorting cost. No section J reductions or dependency changes.

### Windows comparisons

The baseline was the exact section W portable release. The two saved EXEs ran in alternating order with separate initialized English profiles. The fixtures used fixed 800 × 600 main windows, disabled news and update checks and last-launch sorting for populated libraries. Compare each result within this pass. Host load and absolute timings differed from section W. The figures are per-build medians, in baseline → new order. CPU is process time across threads. Readiness ends at an enabled Add Instance control. Windows Other I/O counts include control and metadata operations.

| Library | Pairs | CPU in first second | First-second Other operations | Time to usable window |
| --- | ---: | ---: | ---: | ---: |
| 250 instances | 26 | 539.06 → 500.00 ms | 9,167 → 8,917 | 485.54 → 455.57 ms |
| 250 with existing minecraft folders | 6 | 515.62 → 507.81 ms | 10,167 → 9,167 | 453.70 → 414.85 ms |
| 1,000 instances | 16 | 750.00 → 726.56 ms | 30,224 → 29,224 | 692.56 → 690.91 ms |
| Empty library | 4 | 414.06 → 414.06 ms | 2,156 → 2,157 | 384.56 → 374.71 ms |

For the standard 250-instance workload, first-second CPU dropped 7.25% by median and 3.06% by mean, with lower CPU in 14 of 26 pairs and fewer Other operations in all 26. CPU through readiness fell from 500.00 to 421.88 ms. Private bytes at readiness rose from 137,082,880 to 137,242,624. The first 1,000-instance batch was slower. Across all 16 pairs at that size, eight improved and mean opening CPU rose from 742.19 to 747.07 ms. All 52 startup pairs closed normally. The unexpected exit recorded in section W did not recur, and its cause remains unknown.

Eight 250-instance pairs included a 10-second idle sample. Median CPU rose from 312.50 to 328.12 ms (+5%), private bytes from 134,537,216 to 135,391,232 (+0.63%) and Other operations stayed at 16,238. Two 1,000-instance idle pairs gave 1,390.62 → 1,375.00 ms CPU and 137,998,336 → 137,365,504 private bytes.

### Instance editor

Ten paired runs used 1,000 synthetic Fabric JARs with dependencies and 64 × 64 icons, plus 3,000 PNGs per profile. All 80,000 payloads across 20 profiles matched the fixture digest after testing. These fixtures are heavier than those in section W. Each run checked the count and first visible row after opening Mods, verified 20 alternating Name sorts and waited for the newest screenshot on switching tabs.

| Measure | Section W build | New build |
| --- | ---: | ---: |
| Open Mods CPU | 695.31 ms | 617.19 ms |
| Open Mods wall time | 264.42 ms | 261.31 ms |
| CPU for 20 sorts | 367.19 ms | 406.25 ms |
| Wall time for 20 sorts including waits | 4,040.12 ms | 4,063.33 ms |
| Mods idle CPU over 11.2 s | 203.12 ms | 187.50 ms |
| Mods idle private bytes at end | 199,450,624 | 197,255,168 |
| Mods idle working set at end | 167,643,136 | 175,915,008 |
| Largest sampled increase in private bytes during Mods idle, median | 9,547,776 | 0 |
| Open Screenshots CPU | 54.69 ms | 62.50 ms |
| Open Screenshots wall time | 60.50 ms | 66.82 ms |
| Screenshots idle CPU over 4.6 s | 31.25 ms | 31.25 ms |
| Screenshots idle private bytes at end | 204,447,744 | 201,752,576 |

The sampled increase in private bytes fell in every pair. A zero median means the sampler saw no increase above the starting value in at least half the runs. Sampling at roughly 25 ms intervals can miss brief peaks and does not measure heap allocations. Two new-build idle runs took 1,125 and 750 ms of CPU, so mean idle CPU rose from 203.12 to 325.00 ms. Across six follow-up pairs with timed CPU samples, median idle CPU fell from 218.75 to 187.50 ms. The two outliers remain unexplained. Sorting and screenshot opening cost more CPU in this workload. Screenshot scanning code was unchanged this pass.

### Verification and release

- Locked check and Clippy completed with the same warning summaries as section W (31 binary, 43 test). Both parallel and serial runs passed 978 tests, with 57 ignored. All 11 targeted tests passed after fixing a test's comparison of canonical and ordinary Windows path spellings. Coverage includes primary/legacy folder precedence, invalid files, unchanged view reuse, partial-load removal, external toggles, Packwiz overlays, dependency counts, in-place pack edits and deletion.
- The initial 1,000-mod pilot needed the localized count label. One later candidate run timed out waiting for the first mod row at the shorter click interval. The incomplete pair was excluded. A diagnostic retry succeeded. All ten measured pairs passed with 125 ms between completed sort actions and the next click. The timeout's cause remains unresolved.
- The live editor detected mod removal and restoration within 5.14 seconds each and screenshot addition, rename and removal within 1.98 seconds each. Final content hashes matched. Four CLI cases, five sequential instance edits, missing-root recovery, junctions, off-screen tile selection and editing, 18 geometry checks, 48 main controls, 139 Settings controls and 50 restart files passed. Window tests cover this Windows display. Other platforms, live providers, real modpacks and ignored tests remain unverified.
- The bundle and both PowerShell portable packages passed payload checks. The distributed EXE grew 2,048 bytes and the ZIP grew 1,325 bytes. The Windows bundle totals 31,516,685 bytes. The previous package is preserved in `target/optimization-audit/round13-baseline`.

| File in `target/optimization-distribution` | Bytes | SHA-256 |
| --- | ---: | --- |
| `PrismLauncher-Rust.exe` | 31,457,792 | `D3331D6767C08B03698FFDFBD37391CFD1CB429704ADF0237EFE32566FB001CA` |
| `PrismLauncher-Rust-windows-x86_64-portable.zip` | 12,036,094 | `C11EE87F3BAF6229C27686052FE6BAEB10543170B61F04E8449437680DBBA010` |

### Reproduction

Use PowerShell 7 at the repository root. The local scripts and captured samples under `target` are outside version control. The original `round13-verify-and-measure.ps1` packaged both archives and ran CLI and native checks through the first editor timeout. The idle and replacement editor scripts ran separately afterward. These commands rebuild, verify the source and summarize all retained samples.

```powershell
cargo check --locked
cargo clippy --locked --all-targets
cargo test --locked -- incremental_scan unpacked_pack_reloads unchanged_resource_refresh game_directory_uses listing_stamp resource_toggle resource_filter switching_resource_tabs last_launch_sort
cargo test --locked
cargo test --locked -- --test-threads=1
$env:CARGO_TARGET_DIR = Join-Path $PWD 'target/optimization-round5-release'
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/bundle-windows.ps1
$root = 'target/optimization-audit'
& scripts/package-windows.ps1 -Executable "$env:CARGO_TARGET_DIR/release/PrismLauncher-Rust.exe" -OutputDirectory "$root/package-$([guid]::NewGuid())" -Architecture x86_64 -Version 0.8.0 -PortableOnly
python "$root/round13-all.py"
python target/round13-editor-all.py
python target/round13-trace-summary.py
Get-FileHash target/optimization-distribution/PrismLauncher-Rust*
git -c core.safecrlf=false diff --check
git diff --exit-code -- Cargo.lock
```

To repeat the native timings against the preserved releases with fresh profiles, run the following in the same shell. The directory names include a fresh run ID. The summary scripts above read the original profiles.

```powershell
$run = 'repeat-' + [guid]::NewGuid().ToString('N')
foreach ($mode in 'open','populated','idle','repeat-open','repeat-idle') {
    $source = Get-Content "$root/round13-$mode.ps1" -Raw
    Set-Content "$root/$run-$mode.ps1" ($source.Replace("round13-$mode","$run-$mode")) -Encoding utf8
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$root/$run-$mode.ps1"
    if ($LASTEXITCODE) { throw "Failed $mode" }
}
foreach ($batch in 'b','c') {
    $source = Get-Content "$root/round13$batch-editors.ps1" -Raw
    Set-Content "$root/$run-$batch.ps1" ($source.Replace("round13$batch-editor-","$run-$batch-editor-")) -Encoding utf8
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$root/$run-$batch.ps1"
    if ($LASTEXITCODE) { throw "Failed batch $batch" }
}
powershell.exe -NoProfile -ExecutionPolicy Bypass -File target/round13-live.ps1 -Binary "$root/round13-candidate/unpacked/PrismLauncher-Rust.exe" -Folder "$root/$run-live" -Size 500
```

Next priorities are tracing the intermittent idle spikes, profiling sort redraws separately from the five-second checks, and isolating CPU during the transition from Mods to Screenshots.

## Y. Fourteenth optimization pass

### Editor changes and verification checkpoint

The heading and table now use one prepared resource view per draw, including the world data pack dialog. This removes a second folder lookup, column list construction and heading calculation. The editor requests a repaint when a sort changes after the current rows were prepared. Once both orders have been used on a column, switching direction reuses its stable row order, including ties. This retains one additional index per visible result on the active sort (about 8 KB per 1,000 results on x64). Switching column, filter, folder, kind or resource revision invalidates that order.

The new test covers the repaint decision, equal case-insensitive names, alternating orders, search and column invalidation. All 13 focused tests passed. The round14c source snapshot passed locked check, Clippy and full serial and parallel reruns (981 passed, 57 ignored). Prior concurrent runs intermittently failed the Forge metadata fixture and the Settings “Add Microsoft” assertion. Both passed alone. One parallel retry encountered a linker lock on the test EXE. The causes of the intermittent test failures remain unresolved. No changes to flagged areas.

The latest verified section X distribution remains in place. Other work changed the dialog and shell test files during release compilation. The separate candidate includes concurrent UI work and predates further changes to those two files. Its results cannot isolate the editor changes. The candidate under `target/optimization-audit/round14-candidate` passed package payload comparisons, four CLI cases, five external edits, missing-root recovery, junctions, and off-screen selection and editing. The live editor detected external mod removal and restoration within 5.07 s each and screenshot addition, rename and removal within 1.98 s each. Fixture contents matched afterward.

| Separate candidate | Bytes | SHA-256 |
| --- | ---: | --- |
| EXE | 31,472,128 | `ADDF1A8BF4778DD799CC7B18C74D09572E19EBABA3FD8251F6ABA658B0ACD246` |
| ZIP | 12,041,227 | `7FF715C8D56AADE68AF58E0D7DDDF0D9442EDE8D9A313CEABDFE4F04262170E1` |

Against the section X release in fresh alternating profiles, median first-second CPU for 250 instances went from 562.50 to 546.88 ms. Median wall time to the enabled Add Instance control rose from 399.50 to 429.89 ms. Only three of six pairs improved on each metric. At 1,000 instances two pairs gave 828.12 → 820.31 ms CPU and 783.30 → 763.85 ms wall time. These samples do not establish a startup improvement.

The local scripts and results remain under `target`. The release used the section X build command. The verification driver was `target/optimization-audit/round14-focused.ps1`. To recheck the source and startup figures in PowerShell, run the following.

```powershell
cargo check --locked
cargo clippy --locked --all-targets
cargo test --locked -- resource_sort resource_filter resource_pages resource_table resource_tab data_pack datapack counts_prioritize unchanged_resource_refresh compatible_profiles_render
cargo test --locked -- --test-threads=1
cargo test --locked
python target/optimization-audit/round14-summary.py
git -c core.safecrlf=false diff --check
git diff --exit-code -- Cargo.lock
```

## Z. Fifteenth optimization pass

### What changed

- Screenshot rechecks still examine every PNG every two seconds. A saved index maps the directory order to the newest-first gallery. If the names, sizes, timestamps and order all match, the editor reuses the current rows. A difference rebuilds the list, preserving directory order for equal sort keys. Folder changes, explicit invalidations and previous errors still trigger fresh scans. The additional index takes about 24 KB per 3,000 cached screenshots on x64. Reparse points still use target metadata.
- An instance scan with strictly increasing IDs skips building a set of copied IDs. On Windows this shortcut requires ASCII IDs in strictly increasing case-insensitive order. Other cases retain the existing first-match behavior for Unicode, duplicate IDs and interleaved roots. No polling interval changed.
- This release includes the section Y editor work and existing changes to the browser, dialogs and editor UI. No section J components were removed or altered in this pass. The measured app differences include all changes since section X.

### Scans in isolation

The local optimized Rust probe extracted the old and new scan functions, used a counting allocator, and checked the resulting rows against a 3,000-PNG fixture. The old screenshot scanner matched the section X source. The new scanner returned the unchanged result on all 20 warm checks. Timings are wall time for the isolated scan. Requested bytes count allocation traffic, separate from retained memory.

| Work | Previous | New |
| --- | ---: | ---: |
| Unchanged screenshot scan, allocation calls | 12,017 | 3,005 |
| Unchanged screenshot scan, requested bytes | 2,150,442 | 39,906 |
| Unchanged screenshot scan, median wall time | 2.52 ms | 1.56 ms |
| Initial screenshot scan, requested bytes | 2,150,442 | 2,351,618 |
| Deduplicate 250 ordered IDs, allocations / bytes | 251 / 15,816 | 0 / 0 |
| Deduplicate 1,000 ordered IDs, allocations / bytes | 1,001 / 63,216 | 0 / 0 |

### Final Windows release compared with section X

Both executables ran from their portable archives in alternating order with isolated English returning-user profiles. Results below use only the final build (`round15b`) and the previously distributed section X EXE. The opening CPU measurement covers approximately the first second. Readiness is the first enabled Add Instance control reported by Windows UI Automation. All figures are medians unless specified.

| Workload | Section X | Final build |
| --- | ---: | ---: |
| 250 instances, first-second CPU, 8 pairs | 546.88 ms | 531.25 ms |
| 250 instances, time to usable window | 515.00 ms | 480.90 ms |
| 250 instances, CPU through readiness | 507.81 ms | 492.19 ms |
| 250 instances, private bytes at readiness | 137,459,712 | 137,189,376 |
| 250 instances, 10 s idle CPU, 2 pairs | 343.75 ms | 335.94 ms |
| 250 instances, private bytes after idle | 135,036,928 | 134,748,160 |
| 1,000 instances, first-second CPU, 2 pairs | 812.50 ms | 687.50 ms |
| 1,000 instances, time to usable window | 734.54 ms | 656.34 ms |

Only three of eight 250-instance pairs used less first-second CPU and both means were 541.02 ms. The two 1,000-instance pairs split. The allocation reductions did not establish consistent whole-process startup or idle savings.

### Editor comparisons

The editor loaded 1,000 synthetic Fabric JARs with icons and dependencies and 3,000 PNGs per profile. Four pairs opened Mods, verified the visible first row after 20 Name sort toggles, idled for 11.2 seconds and switched to Screenshots. Four independent pairs opened Screenshots directly and idled there for 12.6 seconds. Both sets passed the original content digest checks, covering 64,000 fixture files across 16 profiles.

| Workload | Section X | Final build |
| --- | ---: | ---: |
| Open Mods, CPU / wall | 445.31 / 178.72 ms | 468.75 / 210.78 ms |
| 20 sorts, CPU / wall including waits | 1,101.56 / 4,298.73 ms | 585.94 / 4,170.73 ms |
| Mods idle CPU, median / mean | 125.00 / 179.69 ms | 93.75 / 390.63 ms |
| Mods private bytes after idle | 197,330,944 | 196,007,936 |
| Open Screenshots after Mods, CPU / wall | 23.43 / 89.45 ms | 54.69 / 91.62 ms |
| Screenshots after Mods, 8.6 s idle CPU | 46.87 ms | 70.31 ms |
| Screenshots after Mods, idle private bytes | 201,345,024 | 199,395,328 |
| Open Screenshots directly, CPU / wall | 78.12 / 77.72 ms | 46.88 / 87.41 ms |
| Direct Screenshots, 12.6 s idle CPU | 242.19 ms | 54.69 ms |
| Direct Screenshots, idle private bytes | 164,614,144 | 162,871,296 |

Sorting used less CPU in all four pairs. Direct screenshot opening also used less CPU in all four pairs, while the transition from Mods used more in all four. Direct opening took longer in three pairs. One new-build Mods idle sample reached 1,328.12 ms CPU and the baseline included a 1,656.25 ms direct gallery idle sample. The short trials and bursts on both builds limit general conclusions. The cause of the bursts remains unresolved.

### Verification and artifacts

- Recovered the two section Y editor pairs and confirmed all 16,000 files were intact. An initial new build passed release checks, but seven UI files changed during measurement. Its timings were kept separately in `round15` and excluded from the final comparison. The final rebuild used matching source manifests before and after verification.
- Locked check and Clippy passed with the same warning summaries (31 binary and 43 test). All 34 focused tests passed, including unchanged gallery reuse, edits, removal, ordering and duplicate handling. The final parallel and serial suites each passed 983 tests with 57 ignored. An earlier parallel run hit Windows socket error 10035 in a legacy native companion cache test. The isolated retry and both subsequent suites passed.
- Four CLI cases matched. The main and Settings control trees matched at 48 and 139 controls. All 18 window geometry checks, restart checks on 50 files, linked instances, missing-root recovery, external edits and off-screen tile operations passed. The final live editor saw mod removal and restoration within 5.16 s each, and screenshot addition, rename and removal in under 0.1 s in that trial. These are observations within the existing refresh intervals.
- Both PowerShell packaging paths passed payload checks. The Windows bundle totals 31,540,237 bytes. The distributed EXE grew 23,552 bytes and the ZIP grew 7,877 bytes. The prior release is retained in `target/optimization-audit/round15-baseline`. Non-Windows builds, other display configurations, live provider operations, ignored tests and real modpack workloads remain unverified.

| File in `target/optimization-distribution` | Bytes | SHA-256 |
| --- | ---: | --- |
| `PrismLauncher-Rust.exe` | 31,481,344 | `0407E33B29382597716105BED3178E59913A61813205B2023841FB5DE15DCA6D` |
| `PrismLauncher-Rust-windows-x86_64-portable.zip` | 12,043,971 | `80988102D4E63CBC76413F8AEFC25A1E6A0DA04242FB82298770F179FB040078` |

### Local reproduction

The Windows harnesses and measurements under `target` are local and outside version control. These PowerShell 7 commands check the source, rebuild, and summarize saved native samples. The scan probe uses a section Y fixture directory.

```powershell
cargo check --locked
cargo clippy --locked --all-targets
cargo test --locked -- ordered_instance_ids multiple_instance_roots listing_stamp game_directory_uses screenshot unchanged_gallery resource_sort resource_filter resource_pages resource_table resource_tab data_pack datapack counts_prioritize unchanged_resource_refresh compatible_profiles_render
cargo test --locked
cargo test --locked -- --test-threads=1
$env:CARGO_TARGET_DIR = Join-Path $PWD 'target/optimization-round5-release'
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/bundle-windows.ps1
$root = 'target/optimization-audit'
& scripts/package-windows.ps1 -Executable "$env:CARGO_TARGET_DIR/release/PrismLauncher-Rust.exe" -OutputDirectory "$root/package-$([guid]::NewGuid())" -Architecture x86_64 -Version 0.8.0 -PortableOnly
python "$root/round15-probe.py"
python "$root/round15b-summary.py"
python target/round15b-editor-summary.py
python target/round15b-gallery-summary.py
python target/round15b-trace-summary.py
Get-FileHash target/optimization-distribution/PrismLauncher-Rust*
git -c core.safecrlf=false diff --check
git diff --exit-code -- Cargo.lock
```

The original native driver was `target/optimization-audit/round15b-verify-and-measure.ps1`. Repeat the timings against the preserved executables with fresh output folders in the same shell.

```powershell
$run = 'repeat-' + [guid]::NewGuid().ToString('N')
foreach ($mode in 'open','idle','editors','galleries') {
    $key = switch ($mode) { 'editors' { 'editor-' } 'galleries' { 'gallery-' } default { $mode } }
    $src = Get-Content "$root/round15b-$mode.ps1" -Raw
    Set-Content "$root/$run-$mode.ps1" ($src.Replace("round15b-$key","$run-$key")) -Encoding utf8
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$root/$run-$mode.ps1"
    if ($LASTEXITCODE) { throw "Failed $mode" }
}
powershell.exe -NoProfile -ExecutionPolicy Bypass -File target/round13-live.ps1 -Binary "$root/round15b-candidate/unpacked/PrismLauncher-Rust.exe" -Folder "$root/$run-live" -Size 500
```

Next priorities are to isolate redraw activity during idle CPU bursts and profile the cost of leaving Mods separately from opening Screenshots. Both need more evidence before changing redraw or refresh behavior.

## AA. Sixteenth optimization pass

### Mods cache and refresh

Only `src/instances/resources.rs` changed in the launcher since section Z. The version 4 JSON object still has the same top-level fields. Reading the two record lists directly avoids Serde's intermediate representation of every icon byte during flattening. The lists move into the in-memory cache. An unchanged sequence of directory entries now matches cache records in order, with the same metadata, path and Packwiz checks. At the first stamp mismatch the scanner builds the previous name lookup for the remaining records and handles toggles, additions and reordering as before. A leftover suffix counts as a removal. The scanner still checks every directory entry. No changes to the UI, polling intervals, dependencies, lockfile or section J components.

The previous editor trace showed about 1,140 ms CPU in the 6–8 second interval. The smaller increases near 5 and 10 seconds coincided with scheduled refreshes. The trace did not identify the cause of the larger burst.

### Isolated cache measurements

The optimized local Rust probe used the previous and new cache readers and unchanged-scan code on the same 1,000 JARs and 26,448,817-byte JSON file. It checked 1,000 cache hits, no changes, and byte-for-byte identical serialized records. The fixture has no Packwiz index. Allocation traffic is the sum of requested sizes, including replacement allocations. It does not measure peak or retained RAM. Timings include allocator instrumentation and other host activity.

| Median | Section Z | New | Change |
| --- | ---: | ---: | ---: |
| Cache read, 4 runs, allocation calls | 35,020 | 24,018 | −11,002 (−31.4%) |
| Cache read, bytes requested | 564,981,303 | 45,145,175 | −519,836,128 (−92.0%) |
| Cache read, wall time | 235.50 ms | 69.11 ms | −166.40 ms (−70.7%) |
| Unchanged scan, 48 runs, allocation calls | 17,023 | 14,014 | −3,009 (−17.7%) |
| Unchanged scan, bytes requested | 2,454,378 | 2,291,690 | −162,688 (−6.6%) |
| Unchanged scan, wall time | 1.1825 ms | 1.0465 ms | −0.1360 ms (−11.5%) |

### Windows comparison against the section Z distribution

Both launchers ran from the extracted portable packages. Two clean editor profiles contained identical sets of 1,000 JARs with icons and 3,000 PNGs. Each build populated one profile's disk cache. The next four launches of each profile used the previous, new, new and previous EXEs in that order. The first run that populated each cache is excluded below. The test timed selection of Mods through Windows UI Automation finding the correct count and first named row. Peak working set is the whole process high-water mark through 1.2 seconds after that point. Settled memory is process private bytes sampled then. Both cache hashes stayed unchanged across reopens and all 8,000 fixture files matched their input hashes.

| 1,000 cached mods, 4 pairs, medians | Section Z | New | Change |
| --- | ---: | ---: | ---: |
| Time to first named row | 324.19 ms | 171.99 ms | −152.20 ms (−46.95%) |
| Process CPU time | 296.875 ms | 140.625 ms | −156.25 ms (−52.63%) |
| Peak working set | 419,436,544 B | 171,517,952 B | −247,918,592 B (−59.11%) |
| Settled private memory | 177,852,416 B | 174,927,872 B | −2,924,544 B (−1.64%) |

All four pairs improved on each measure. Most of the memory savings occur while the disk cache is being read. The magnitude depends on the number and size of icons. These figures do not describe first-time archive inspection or a visit to an already open tab.

### Startup and uncached editor runs

The launcher tests alternated portable releases with isolated returning-user profiles. The readiness marker was the first enabled Add Instance control. Opening CPU covers about one second. Separate editor runs used four pairs of fresh profiles with the same fixture counts as above. All 32,000 files matched their input hashes. Values are medians and deltas use unrounded samples.

| Workload | Section Z | New | Change | Lower in |
| --- | ---: | ---: | ---: | ---: |
| 250 instances, opening CPU | 375.00 ms | 375.00 ms | 0 ms (0%) | 5/8 |
| 250 instances, ready | 325.28 ms | 316.51 ms | −8.77 ms (−2.70%) | 4/8 |
| 250 instances, private bytes when ready | 137,549,824 | 136,689,664 | −860,160 (−0.63%) | 4/8 |
| 1,000 instances, opening CPU | 476.56 ms | 476.56 ms | 0 ms (0%) | 0/2 |
| 1,000 instances, ready | 442.68 ms | 460.32 ms | +17.64 ms (+3.98%) | 1/2 |
| Uncached Mods, first named row | 167.46 ms | 175.81 ms | +8.35 ms (+4.99%) | 1/4 |
| Uncached Mods, opening CPU | 367.19 ms | 335.94 ms | −31.25 ms (−8.51%) | 2/4 |
| Mods, 20 sorts CPU | 273.44 ms | 164.06 ms | −109.38 ms (−40.00%) | 1/4 |
| Mods, 11.2 s idle CPU | 132.81 ms | 109.38 ms | −23.44 ms (−17.65%) | 2/4 |
| Mods, idle private bytes | 197,117,952 | 197,160,960 | +43,008 (+0.02%) | 2/4 |
| Mods, idle working set | 103,163,904 B | 176,039,936 B | +72,876,032 B (+70.64%) | 1/4 |
| Screenshots after Mods, first row | 53.65 ms | 54.34 ms | +0.68 ms (+1.28%) | 1/4 |
| Screenshots after Mods, opening CPU | 62.50 ms | 46.88 ms | −15.62 ms (−24.99%) | 2/4 |
| Screenshots, idle private bytes | 200,583,168 | 200,282,112 | −301,056 (−0.15%) | 3/4 |

The uncached opening time and the 1,000-instance readiness time were slower at the median. Sorting results varied widely and only one pair used less CPU. The earlier idle burst did not recur during the editor trials. Two previous-build Mods working sets fell below 30 MB while private memory remained near 197 MB. The idle comparison did not track minimization in those editor runs. These observations do not establish sustained idle, startup, or sorting savings.

In the first two 250-instance ten-second idle pairs, CPU was 109.38 → 62.50 ms (−46.88 ms, −42.86%), private memory 135,208,960 → 135,129,088 B (−79,872 B, −0.06%) and working set 73,080,832 → 133,515,264 B (+60,434,432 B, +82.70%). One previous-build working set fell to 12,652,544 B.

### Follow-up on idle measurements

Each repeat used four alternating pairs of 250-instance profiles. The driver sampled window visibility and minimization during idle. The same-folder tests copied and verified each EXE at one common path before launch and recorded foreground status. The ten-second same-folder run reversed the previous launch order. The extra process sampling and copying can affect results, so the series are separate.

| Idle series, medians | Section Z | New | Change | Lower in |
| --- | ---: | ---: | ---: | ---: |
| 10 s visible, CPU | 281.25 ms | 312.50 ms | +31.25 ms (+11.11%) | 0/4 |
| 10 s visible, working set | 11,980,800 B | 133,412,864 B | +121,432,064 B (+1,013.56%) | 0/4 |
| 10 s visible, private memory | 134,983,680 B | 135,155,712 B | +172,032 B (+0.13%) | 2/4 |
| 10 s same folder, CPU | 351.56 ms | 390.62 ms | +39.06 ms (+11.11%) | 2/4 |
| 10 s same folder, working set | 125,460,480 B | 133,396,480 B | +7,936,000 B (+6.33%) | 0/4 |
| 10 s same folder, private memory | 134,627,328 B | 136,065,024 B | +1,437,696 B (+1.07%) | 0/4 |
| 30 s same folder, CPU | 1,000.00 ms | 1,046.87 ms | +46.87 ms (+4.69%) | 1/4 |
| 30 s same folder, working set | 16,388,096 B | 74,352,640 B | +57,964,544 B (+353.70%) | 2/4 |
| 30 s same folder, private memory | 135,364,608 B | 135,211,008 B | −153,600 B (−0.11%) | 2/4 |

No sampled window was hidden or minimized. All sampled same-folder windows were in the background. A ten-second candidate run used 1,359.38 ms CPU. During the 30-second series both builds had abrupt working-set drops, including a previous-build drop around 20 seconds and a candidate drop around 28 seconds. Private memory remained similar. All eight longer runs recorded 48,724 other I/O operations. The series used different host conditions from the initial startup test. For example, the longer trials reached the Add Instance marker at 972–1,083 ms across both builds. The observed differences do not establish a cause. No sustained idle CPU improvement is claimed.

**Decision.** Keep the source improvement and the smaller verified Windows candidate for the demonstrated Mods cache benefit. Keep the section Z binaries in `target/optimization-distribution` because the follow-up idle CPU medians were higher in all three series. Before promotion, profile thread CPU and redraws with fixed focus and comparable host load, then check first-time and cached opening on real modpacks.

### Verification and packaging

- **PASS** on locked check, 38 focused tests, and both parallel and serial full runs. Each full run passed 984, failed 0 and ignored 57. Clippy completed with the previous 31 binary and 43 test warnings. The new JSON compatibility and ordering checks ran on the previous implementation before the change. Tests also cover a trailing removal, cache corruption, toggles, additions, removals, Packwiz edits and unpacked pack changes.
- **PASS** on four CLI comparisons, five consecutive external edits, missing-folder recovery, linked instances, off-screen tile selection and timestamp update. The native checks matched 48 main and 139 Settings controls and checked 50 files across restart. A live editor saw removal and restoration of a mod within 5.06 seconds each. Screenshot addition, rename and removal each appeared within 1.98 seconds. File checks passed.
- **PASS on this display** for 18 geometry checks per build, including opening, resizing, maximizing and restoring the editor, Settings and New Instance through restarts. The first two UI Automation runs returned null bounds. One direct run recorded minimized coordinates and another explicitly detected minimization. These interrupted runs are excluded. The completed runs sampled the native window rectangle 80 times per check and verified restoration within one pixel. No window code changed. The cause of the interruptions remains unverified.
- Both PowerShell 7 and Windows PowerShell 5.1 packaging checks passed. Windows bundle size fell from 31,540,237 to 31,518,221 bytes (−22,016 B, −0.07%). The earlier distribution is preserved under `target/optimization-audit/round16-baseline`. Non-Windows targets, other display configurations, live provider operations, ignored tests and real modpacks remain **UNVERIFIED**.

| File under `target/optimization-audit/round16-candidate` | Bytes | Change | SHA-256 |
| --- | ---: | ---: | --- |
| `unpacked/PrismLauncher-Rust.exe` | 31,459,328 | −22,016 (−0.07%) | `3EBF6E34DC2A02AA6D1A929726A2266D05BC2621F6AA723179B292F83EAEC08B` |
| `PrismLauncher-Rust-windows-x86_64-portable.zip` | 12,033,480 | −10,491 (−0.09%) | `F64D1606BB3C33E55309E45DA0D0DF42BA8A44D788E8E05BAC803D5B66EC9929` |

### Local reproduction

The measurement harnesses, preserved baseline and fixtures live under the local `target` directory. The probe uses the section Z editor fixture and the old source in `round16-baseline`. The PowerShell 7 commands below rebuild and summarize the saved runs.

```powershell
cargo check --locked
cargo test --locked -- resource_tests resource_tab resource_sort resource_filter unchanged_resource_refresh resource_pages resource_table data_pack datapack screenshot ordered_instance_ids
cargo clippy --locked --all-targets
cargo test --locked
cargo test --locked -- --test-threads=1
$env:CARGO_TARGET_DIR = Join-Path $PWD 'target/optimization-round5-release'
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/bundle-windows.ps1
$root = 'target/optimization-audit'
python "$root/round16-probe.py"
python target/round16-warm-summary.py
python "$root/round16-summary.py"
python target/round16-editor-summary.py
python target/round16-trace-summary.py
python target/round16-compare.py
python target/round16-compare-controlled.py
python target/round16-compare-long.py
Get-FileHash "$root/round16-candidate/unpacked/*.exe","$root/round16-candidate/*.zip",target/optimization-distribution/PrismLauncher-Rust*
git -c core.safecrlf=false diff --check
git diff --exit-code -- Cargo.lock
```

The original packaging and verification driver was `target/optimization-audit/round16-verify-and-measure.ps1`. After interrupted window sampling, verification continued with `target/round16d-geometry.ps1` and `target/optimization-audit/round16-remaining.ps1`. To repeat the native measurements on the preserved builds with fresh output folders, continue in the same shell.

```powershell
$run = 'repeat-' + [guid]::NewGuid().ToString('N')
$old = "$root/round16-baseline/unpacked/PrismLauncher-Rust.exe"
$new = "$root/round16-candidate/unpacked/PrismLauncher-Rust.exe"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File target/round16d-geometry.ps1 -Binary $new -Folder "$root/$run-geometry"
if ($LASTEXITCODE) { throw 'Geometry check failed' }
foreach ($seed in 'baseline','candidate') {
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File target/round16-warm.ps1 -Binary $old -Other $new -Seed $seed -Folder "$root/$run-warm-$seed"
    if ($LASTEXITCODE) { throw "Failed $seed cache" }
}
foreach ($mode in 'open','idle','visible','controlled','long','editors') {
    $key = if ($mode -eq 'editors') { 'editor-' } else { $mode }
    $src = Get-Content "$root/round16-$mode.ps1" -Raw
    Set-Content "$root/$run-$mode.ps1" ($src.Replace("round16-$key","$run-$key")) -Encoding utf8
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$root/$run-$mode.ps1"
    if ($LASTEXITCODE) { throw "Failed $mode" }
}
```

## AB. Seventeenth optimization pass

Before edits, one 30-second trace per EXE at 250 instances attributed 609 of 656 ms CPU (Z) and 703 of 797 ms (AA) to the thread active during the regular directory I/O bursts. Both recorded 48,724 other I/O operations. This identifies a recurring cost but does not explain intermittent spikes.

In `src/instances/mod.rs` the listing now reuses native buffers for the two fixed filenames. Startup sorts only matching staging entries and links in its recovery checks. The scan still queries both files per valid instance every 1,250 ms. No change to the section J components. Section AA is the source baseline.

| Isolated operation | Previous | Current | Difference |
| --- | ---: | ---: | ---: |
| 250 instances, allocation calls per listing | 7,545 | 3,048 | −4,497 (−59.60%) |
| 250 instances, requested bytes per listing | 1,660,713 | 660,538 | −1,000,175 (−60.23%) |
| 250 instances, peak live listing bytes | 56,903 | 56,992 | +89 (+0.16%) |
| 250 instances, startup recovery enumeration bytes requested | 643,156 | 7,556 | −635,600 (−98.83%) |
| 1,000 instances, requested bytes per listing | 6,621,843 | 2,619,418 | −4,002,425 (−60.44%) |
| 1,000 instances, startup recovery enumeration bytes requested | 2,573,356 | 16,556 | −2,556,800 (−99.36%) |

The local Rust probe used ordinary single-root fixtures with no backups or links. Listing hashes and candidate counts matched for 0, 250 and 1,000 instances over five measured scans per size. The figures describe allocator requests during these operations. Whole-process CPU, startup, retained RAM and native UI behavior on this revision remain unverified. The distribution is unchanged.

Locked check and 34 focused tests passed. Parallel and serial suites each passed 986 tests, failed 0 and ignored 57. Clippy showed the same warning list. Reproduction from this workspace uses `python target/optimization-audit/round17-alloc.py`, `cargo check --locked`, `cargo clippy --locked --all-targets`, `cargo test --locked` and `cargo test --locked -- --test-threads=1`.

## AC. Eighteenth optimization pass

Compared the combined section AB and editor changes against AA. Rows and cached records share immutable icon bytes through Arc and Serde rc, preserving v4 JSON. Fabric metadata now uses one bounded read for both parsers. An unchanged resource scan no longer requests a second redraw.

| Windows medians | AA | AC | Difference |
| --- | ---: | ---: | ---: |
| 250 instances opening CPU, six pairs | 609.38 ms | 531.25 ms | −78.13 ms (−12.82%) |
| Add Instance enabled | 558.26 ms | 484.45 ms | −73.81 ms (−13.22%) |
| Uncached 1,000 mods, four pairs, first row | 276.63 ms | 283.63 ms | +7 ms (+2.53%) |
| Uncached peak working set | 207,007,744 B | 195,844,096 B | −11,163,648 B (−5.39%) |
| Uncached settled private memory | 192,849,920 B | 177,408,000 B | −15,441,920 B (−8.01%) |
| Cached settled private memory | 173,697,024 B | 165,748,736 B | −7,948,288 B (−4.58%) |

Locked check, 51 focused tests, CLI, Windows packaging, geometry, external edits, links, off-screen selection, live refresh and cross-version cache checks passed. Parallel and serial runs each passed 986 with 57 ignored. Clippy retained 31 binary and 43 test warnings. Both default MSVC linking and /OPT:REF,ICF=5 produced 31,461,888 bytes. The first linker capture collided during parallel builds. A serial build succeeded. Portable ZIP 12,035,530 bytes. Section J untouched. Non-Windows and real modpacks unverified.

Local reproduction uses the section AB checks, scripts/bundle-windows.ps1 and the round18-verify-and-measure.ps1 driver under target/optimization-audit. Local summaries use python target/round18-cold-summary.py, python target/round18-warm-summary.py and the round18-summary.py and round18-threads.py scripts under target/optimization-audit.

The final 250-instance idle test rotated Z, AA and AC over three matched runs each, 12.5 seconds per run. Median CPU was 375, 421.88 and 406.25 ms respectively. AC was 31.25 ms higher than Z (+8.33%) and 15.63 ms below AA (−3.70%). All three recorded a median 20,302 other I/O operations. The busiest scan-associated thread used 359.375, 390.625 and 390.625 ms. These short tests cannot rule out rare spikes. Keep Z as the distribution. Idle spikes and uncached opening latency remain unresolved.

Verified candidate under target/optimization-audit/round18-candidate. EXE SHA-256 4AEA1295FE14247B268BD9070EBB4A530248FEE8FDF2B3244B6CFBA33F037965. ZIP SHA-256 048A791ADEE415E95D10A5B1672B5ACE5901AC6E1B735018F53D0C7B84B7367C.

## AD. Nineteenth optimization pass

Compared the section AC x64 Windows build with the same release configuration after changes to the two outstanding checklist items. The section Z distribution remains in place. All results below refer to the candidate.

### First-time Mods loading

The resource cache writer encodes an icon in one buffered write using precomputed decimal digits. It reuses scratch space for icons up to 64 KiB and falls back to the standard formatter for larger inputs. The v4 JSON format, read path, icon decoding and work completed before displaying the list are unchanged.

| Windows medians for 1,000 mods | AC | AD | Difference |
| --- | ---: | ---: | ---: |
| First opening, time to first named row | 242.52 ms | 160.69 ms | −81.82 ms (−33.74%) |
| First opening, process CPU | 578.12 ms | 445.31 ms | −132.81 ms (−22.97%) |
| First opening, peak working set | 196,354,048 B | 190,078,976 B | −6,275,072 B (−3.20%) |
| First opening, settled private memory | 181,067,776 B | 177,338,368 B | −3,729,408 B (−2.06%) |
| Cached reopening, time to first named row | 217.44 ms | 227.13 ms | +9.69 ms (+4.46%) |
| Cached reopening, process CPU | 179.69 ms | 203.12 ms | +23.44 ms (+13.04%) |
| Cached reopening, settled private memory | 168,773,632 B | 166,440,960 B | −2,332,672 B (−1.38%) |

UI Automation timed the Mods selection until the correct enabled count and Test Mod 0000 appeared. Fresh profiles had no launcher resource cache. The OS file cache was uncontrolled. All six alternating pairs improved in time and CPU. The first four used 64 × 64 icons (254.43 → 169.76 ms). The other two mixed 16, 32 and 64 pixel icons (167.34 → 131.90 ms). Peak working set improved in five pairs and settled private memory in three. Fixture hashes matched and the resulting 1,000-record caches agreed after normalizing paths and timestamps. Both builds reopened each other's caches without rewriting them. The candidate was slower in three of four cached comparisons. These synthetic fixtures do not establish performance on real modpacks.

### Idle CPU with 250 instances

In an 80-second AC trace, intervals with I/O bursts accounted for 2,796.88 of 2,828.12 ms of process CPU. The busiest thread spent 2,593.75 ms in kernel mode. The Windows listing worker now spreads metadata checks across at most eight batches, at least 64 checks per full batch. Deadlines are 32 ms apart from the start of each poll. The worker skips waits when already behind. The 1,250 ms polling interval, initial load, full reloads and checks for every file remain intact. The last batch can start up to 224 ms later by design, plus scheduler variation. A live off-screen edit appeared in 1,475 ms.

Each series used four alternating pairs, identical preferences and 20 polls per 25-second run after settling. The first series resumed with both halves of the interrupted pair repeated. No hidden or minimized windows were sampled. Process cycles are measured separately from Windows CPU time, which advanced in 15.625 ms increments. For each poll, the analysis found the busiest sampled window up to 100 ms overlapping a burst of more than 50 other I/O operations. Run maxima include all intervals. Differences use unrounded values.

| First series | AC | AD | Difference |
| --- | ---: | ---: | ---: |
| Typical 100 ms peak per poll, million cycles | 80.02 | 41.37 | −38.66 (−48.30%) |
| 95th percentile of those peaks, million cycles | 147.52 | 68.37 | −79.15 (−53.65%) |
| Median of run maxima over 100 ms, million cycles | 117.05 | 66.28 | −50.77 (−43.37%) |
| Median of run maxima over 1 s, CPU time | 62.50 ms | 109.38 ms | +46.88 ms (+75.00%) |
| Median CPU time per 25 s | 781.25 ms | 679.68 ms | −101.57 ms (−13.00%) |
| Median total million cycles per 25 s | 1,943.41 | 2,112.50 | +169.10 (+8.70%) |
| Median private memory | 135,542,784 B | 136,065,024 B | +522,240 B (+0.39%) |

The candidate's first run had 63 foreground samples out of 1,459. The baseline stayed in the background. The candidate peaked at 336.34 million cycles in 100 ms, including a separate 331.04 million cycle window without scan I/O. The trace cannot establish the cause of this burst. The other three pairs had matching focus. Median other I/O remained 40,605 operations per run. The one-second CPU maxima increased in all four pairs.

The second series tracked foreground state at each sample. Seven runs stayed in front. One AC run changed focus twice. Another AC run stayed in front yet reached 343.80 million cycles over 100 ms with just one other I/O operation. Median per-poll peak cycles fell from 77.67 to 36.31 million (−53.25%). All 160 polls per build across both series were accounted for.

| Both series, median across eight runs per build | AC | AD | Difference | Pairs lower |
| --- | ---: | ---: | ---: | ---: |
| Maximum million cycles over 100 ms | 117.05 | 55.91 | −61.14 (−52.24%) | 7/8 |
| Maximum other I/O operations over 100 ms | 2,036 | 1,025.5 | −1,010.5 (−49.63%) | 8/8 |
| Maximum CPU time over 100 ms | 54.69 ms | 62.50 ms | +7.81 ms (+14.29%) | 3/8 |
| Maximum CPU time over 1 s | 62.50 ms | 109.38 ms | +46.88 ms (+75.00%) | 2/8 |
| Total CPU time over 25 s | 781.25 ms | 648.43 ms | −132.82 ms (−17.00%) | 4/8 |
| Total million cycles over 25 s | 1,943.41 | 1,837.11 | −106.30 (−5.47%) | 2/8 |
| Private memory | 135,542,784 B | 135,641,088 B | +98,304 B (+0.07%) | 3/8 |

The candidate spread out the recurring scan work. Total CPU varied, and the one-second CPU peak regressed in six pairs. Keep this as a candidate only. The intermittent spikes remain unresolved.

A separate 45-second thread trace per build recorded 73,091 other I/O operations each. AC used 953.12 ms of process CPU, including 828.12 ms on the scan-associated thread and 46.88 ms on the main window thread. AD used 937.50 ms, including 921.88 ms on the scan-associated thread and no measurable main window CPU. Neither reproduced the large burst outside scanning. These two runs cannot identify the responsible thread for that burst.

### Verification and artifacts

- Source hashes differed from AC in `src/instances/mod.rs`, `src/instances/resources.rs`, `src/ui/mod.rs` and `src/ui/shell_tests.rs` only. Section J components, dependencies and the lockfile stayed unchanged.
- Locked check and 53 focused tests passed, including 500 metadata checkpoints, an edit during a scan, batch bounds, all icon byte values, empty and oversized icons, and v4 cache compatibility. Parallel and serial suites each passed 988 with 0 failures and 57 ignored. Clippy completed with the previous 31 binary and 43 test warnings.
- Windows release build, bundle and PowerShell 7 and 5.1 portable payload checks passed. Four CLI cases matched AC byte for byte with expected exits. Five consecutive external changes, missing-root recovery, linked instances, off-screen selection and timestamp edits passed. Compared 48 main and 139 Settings controls and checked 50 files across restart. All 18 detached-window geometry checks passed on this display. Live Mods removal and restoration each appeared within 5.07 s and screenshot changes within 1.98 s. Additional displays, non-Windows targets, ignored tests and live providers remain unverified.
- Local x64 artifacts under `target/optimization-audit/round19-candidate` compared with `round19-baseline`. EXE 31,461,888 → 31,468,032 B (+6,144 B, +0.020%). PowerShell 7 ZIP 12,035,530 → 12,036,820 B (+1,290 B, +0.011%).
- EXE SHA-256 `54D46145E47E427B54C6DE7432AC55094C3C5CA8380FBF8203A99EB41A4983C3`
- ZIP SHA-256 `B761B9EBD096AB99173577B300285854D87FC8EDFFC1883CF75B3096DC036845`

Run from the workspace root in PowerShell. The local audit scripts and traces reside under `target`. The native driver `round19-verify-and-measure.ps1` uses fresh output directories, so preserve existing measurements before collecting another series. The Python commands below analyze the saved runs.

```powershell
cargo check --locked
cargo clippy --locked --all-targets
cargo test --locked
cargo test --locked -- --test-threads=1
$env:CARGO_TARGET_DIR = Join-Path $PWD 'target/optimization-round5-release'
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/bundle-windows.ps1
$root = 'target/optimization-audit'
python "$root/round19-compare.py" cold idle
python target/round19-warm-summary.py
python "$root/round19-compare-steady.py" idle
python "$root/round19-per-poll.py" round19-threads round19-steady
python "$root/round19-both.py"
python "$root/round19-focus.py" pairs.json
python "$root/round19-attribution.py" pairs.json
```

## AE. Twentieth optimization pass

The Windows listing worker no longer sleeps between eight batches of metadata calls. It checks a directory-change notification at the existing 1,250 ms deadline. It arms the watch before a full scan and discards the snapshot on an error. A change signal, root change, group file change or mismatch triggers a full scan. Each quiet poll directly rechecks up to one quarter of the profiles, rounded up. This includes directory validation, instance.cfg and mmc-pack.json. An edit to a cached file that produces no notification may take four polls (about five seconds plus scheduling and disk time) to detect. Startup, full reloads and UI repaint rules remain unchanged.

The optimization applies to a single canonical Windows drive path. Multi-root libraries, linked instance directories, incomplete profile directories, UNC paths and unavailable watches use direct scans. Other platforms use direct scans. The change uses the existing Windows dependency in the instance listing code. It leaves the section J components, existing platform bridges, dependencies, lockfile and release settings untouched.

### Windows measurements

Each round rotated the three x64 release builds in the same executable directory with identical preferences. AC preceded the regression, AD added timed batches and AE is the new build. Every run used a fresh returning-user profile with 250 instances. Sampling started after UI readiness and settling, then covered 25 seconds. The peak is the largest process CPU delta in any sampled sliding window up to one second. Windows CPU time advances in 15.625 ms increments. Values below are medians across runs. Cycle counts corroborate the timing independently.

**All four original rounds.** Median one-second CPU peak was 54.69 ms for AC, 101.56 ms for AD and 46.88 ms for AE (−54.69 ms or −53.85% from AD). Total idle CPU was 796.87, 593.75 and 367.19 ms respectively (−226.56 ms or −38.16% from AD). AE improved over AD in three of four rounds on both measures.

**The focus change.** Only the fourth AE run gained focus, from 10.10 to 12.25 seconds. Its peak was 281.25 ms of CPU. The main window thread accounted for 653 of 874 million cycles in the peak second. The busiest part of the burst between 11.2 and 11.4 seconds had no other I/O. This identifies a UI-thread burst during the foreground interval. It does not establish what triggered it or prove all foreground spikes are gone.

**Background comparison.** We repeated the entire fourth round in the same order. All 12 windows in the matched set stayed visible, unminimized and in the background. This table retains the first three rounds and uses the repeat for all three builds in the fourth. The original results above include the foreground outlier.

| Metric | AC | AD | AE | AE change from AD |
| --- | ---: | ---: | ---: | ---: |
| Peak CPU in 1 s | 46.88 ms | 109.38 ms | 23.44 ms | −85.94 ms (−78.57%) |
| Peak million cycles in 1 s | 155.64 | 134.58 | 68.82 | −65.77 (−48.87%) |
| Peak million cycles in 100 ms | 141.56 | 60.76 | 55.00 | −5.75 (−9.47%) |
| Total CPU in 25 s | 812.50 ms | 765.62 ms | 257.81 ms | −507.81 ms (−66.33%) |
| Total million cycles | 2,532.21 | 2,061.57 | 944.56 | −1,117.01 (−54.18%) |
| Other I/O operations | 40,605 | 40,605 | 15,465 | −25,140 (−61.91%) |
| Private memory | 134,795,264 B | 135,137,280 B | 135,618,560 B | +481,280 B (+0.36%) |
| Working set | 73,771,008 B | 73,859,072 B | 74,020,864 B | +161,792 B (+0.22%) |

AE had lower one-second CPU peaks than AD in all four matched rounds and lower peaks than AC in three. Total idle CPU and peak cycles improved against both builds in every matched round. Median private memory rose by 470 KiB versus AD.

### Longer run and foreground checks

A separate 90-second AE run used 2,468.75 ms of CPU. Its peak reached 843.75 ms during one of two short foreground intervals. The UI thread used 2,066.5 of 2,668.3 million cycles in the peak second. The longest continuous background interval lasted 71.4 seconds and peaked at 46.88 ms. In a 30-second focus test with stationary window bounds, the peaks were 390.63 ms on AE and 906.25 ms on AD. Both peaks overlapped foreground activity. These runs did not record input idle state, so they cannot establish whether the window was idle during those bursts.

A final 45-second test per build recorded a Boolean when the launcher was in front and Windows reported at least one second since the last input. It recorded no keys or pointer positions. During the continuous foreground interval meeting that criterion, AE peaked at 15.63 ms of CPU over one second (40.8 s observed) and AD peaked at 78.13 ms (45.0 s observed). Across the full 45 seconds AE used 343.75 ms versus 906.25 ms on AD. This single comparison supports the background result. The recurring scan spikes and one-second regression are resolved in the tested idle workloads. The exact trigger of intermittent foreground UI bursts remains unverified.

### Verification and artifacts

- `cargo check --locked`, 10 focused listing tests, `cargo clippy --locked --all-targets`, `cargo test --locked` and `cargo test --locked -- --test-threads=1` passed. Each full suite passed 990 tests with no failures and 57 ignored. Clippy retained the previous 31 binary and 43 test warnings. The focused tests covered snapshot rotation without signals, external edits outside the current slice, groups, missing-root replacement, reloads, and switching locations.
- Windows PowerShell 5.1 and PowerShell 7 packaging, payload hashes and four CLI comparisons passed. Native checks passed for five consecutive external edits (711–1,033 ms), missing-root recovery (694 ms), a linked-instance rename (397 ms), and off-screen selection and a timestamp edit (1,353 ms). All 18 window geometry checks passed on this display. The 48 main and 139 Settings controls matched AD. Restart checks covered 50 files. Live Mods and screenshot changes appeared within 5.06 s and 1.96 s respectively.
- The 189 build inputs were checked against the release manifest. Changes from AD were confined to `src/instances/listing_poll.rs`, `src/instances/mod.rs`, `src/ui/mod.rs` and `src/ui/shell_tests.rs`. Non-Windows targets, other displays, network shares, live providers and the ignored tests remain unverified. The section Z distribution is unchanged.
- Candidate under `target/optimization-audit/round20-candidate`. Windows EXE 31,468,032 → 31,472,640 B (+4,608 B, +0.015%). Portable ZIP 12,036,820 → 12,038,374 B (+1,554 B, +0.013%).
- EXE SHA-256 `1A0AB46EEFE53976361B565D59EA277473E828965EA17059992D49FE8A62FB4D`
- ZIP SHA-256 `FDDB486A589B85FF31073AEB03E8D2BC7DE5FBDA654A245885077C17F26217CD`

The Windows build used the same bundle command and target directory as AD. The local PowerShell drivers under `target/optimization-audit` are `round20-verify.ps1`, `round20-idle.ps1`, `round20-repeat.ps1`, `round20-long.ps1`, `round20-foreground.ps1` and `round20-quiet.ps1`. They require fresh output directories and the earlier local fixtures. To analyze the saved samples from the workspace root, run

```powershell
$root = 'target/optimization-audit'
python "$root/round20-compare.py"
python "$root/round20-compare.py" round20-background
python "$root/round20-focus.py"
python "$root/round20-quiet.py"
```
