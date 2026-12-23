# Prism Launcher (Rust) optimization report

The most recent optimization pass is recorded in [section N](#n-third-optimization-pass). Sections A–M retain the original audit and the previous optimization measurements for comparison.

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

<!-- round3-build-and-measurements -->

<!-- round3-verification -->
