# Prism Launcher (Rust) audit

December 2, 2026. This ledger covers the current working tree at baseline commit `e5d25d5`, including the five uncommitted toolbar files. The Nov. 26 specification and plan are historical context.

## Plan

1. Capture the locked build, test, lint and release baseline. Review the toolbar diff against the upstream Qt implementation.
2. Read each source file under the nine lenses in the brief and record coverage separately from findings. Inventory static assets and generated files by current role.
3. Prioritize confirmed findings and write focused regressions before behavioral edits. Verify and review each subsystem batch.
4. Run the locked final gates and package the Windows release.

## Baseline

- `cargo check --manifest-path prism-rust/Cargo.toml --all-targets --locked` passed.
- `cargo clippy --manifest-path prism-rust/Cargo.toml --all-targets --locked` reported 38 binary warnings and 43 unique warnings across the binary and test targets.
- `cargo test --manifest-path prism-rust/Cargo.toml --locked` passed 517 tests with 22 pre-existing ignored tests.
- 23 explicit lint-suppression attributes were counted in `src` and `build.rs`.
- `cargo build --manifest-path prism-rust/Cargo.toml --release --locked` passed in 4m 07s. The baseline executable was 27,421,184 bytes.
- Graphify extracted 133 source files into 5,335 nodes and 15,600 edges. The graph was used for orientation. Full reads and diff checks are recorded separately below.

## December 3 continuation

The continuation starts from commit `4972c95f`. It contains the prior audited fixes and a new theme system with additional assets. The continuation also starts with 14 uncommitted files relating to instance editor caches and scan behavior. Those changes were reviewed in place. The current inventory includes the new files and carries forward the recorded scope of the earlier pass.

| Priority | Location | Finding and remediation | Status |
| --- | --- | --- | --- |
| P1 | `src/minecraft/loaders.rs` | The official LiteLoader metadata host was blocked by the game artifact origin filter. Loader metadata now has a dedicated bounded same-origin request path. | Verified by the focused Minecraft suite |
| P1 | `src/minecraft/server_ping.rs` | The VarInt decoder shifted groups before validating the encoding width. Validate the final group before shifting. | Regression passed |
| P1 | `src/instances/components.rs` | Component UIDs reached two patch path joins before validation. Both joins now use the validated path helper. | Regression passed |
| P2 | `src/services/news.rs` | An XML entity lookahead sliced text inside a Unicode character. Search ASCII delimiter bytes before slicing. | Red and green verified |
| P2 | `src/services/mclogs.rs` | Proxy header, password and URL credentials could survive log redaction. Redact while retaining the endpoint host. | Red and green verified |
| P2 | `src/ui/state.rs` | Truncating a console line retained its original allocation. Release excess capacity while preserving the bounded ring and UTF-8 cutoff. | Added retained-capacity assertion to existing regression |
| P2 | `src/ui/instance_editor/resources.rs` | Data Packs resolved relative directories against the launcher profile. Reuse `ResourceKind::folder_for` for the instance game directory. | Red and green verified |
| P2 | `src/ui/instance_editor/resources.rs` | Filtered off-screen rows consumed the texture budget and repeatedly evicted textures on large lists. Load icons in the virtualized row callback and retain their handles during the frame. | Red and green verified |
| P2 | `src/ui/instance_editor/resources.rs` | An earlier scan could restore the pre-toggle filename after a successful rename. Invalidate the old in-flight request. | Added an ordinary rename and delayed-result regression |
| P2 | `src/ui/instance_editor/worlds.rs` | The active Worlds tab stopped tracking external saves, and off-screen icons triggered unnecessary uploads and eviction. Revalidate periodically in the background and upload only displayed icons. | Targeted regressions added |
| P2 | `src/platform/mod_meta.rs` | Filename suffix checks could split UTF-8 in metadata fallback and legacy toggles. Check a safe byte boundary before removing the suffix. | Red and green verified |
| P2 | `src/skins/requests.rs` | A non-ASCII malformed UUID could panic during model selection. Parse to a typed UUID and preserve the existing fallback. | Regression added |

### Open follow-up

- `src/ui/instance_editor/version.rs` and `src/ui/instance_editor.rs` do not stamp every input to the component and capability caches, including an in-place patch edit or some `instance.cfg` changes.
- `src/instances/resources.rs` does not include unpacked `pack.mcmeta` or `pack.png` stamps in incremental reuse. Cold mod entries may expose incomplete dependency data before async scan results arrive.
- `src/ui/rich_text/parser.rs` still needs regression coverage and remediation for invalid table handling and mixed HTTP/HTTPS ordering. Provider-wide parse reuse and byte-weighted texture eviction remain open.
- `src/skins/model.rs` validates the accepted dimensions after image decode. `src/skins/list.rs` repeats import reads and decodes. These paths need a shared early decoder bound and a single bounded import read.
- The Windows checks exercise ordinary Rust launcher paths. Cross-platform branches and live provider services need their own runtime verification, and elapsed frame time was not measured.

## Findings and remediation

Initial remediation queue at the December 2 baseline. The status here records the disposition against that snapshot.

| Priority | Location (baseline) | Root cause and planned change | Status |
| --- | --- | --- | --- |
| P1 | `src/instances/archive.rs:70` | Prism ZIP import copies expanded data without an entry or byte budget. Bound the import before publishing its staged instance. | Confirmed |
| P1 | `src/skins/local_server.rs:185,531` | Each connection clones server data and spawns a thread. Header reads can allocate before the size check. Share immutable state, bound live handlers, and bound parsing before allocation. | Confirmed |
| P1 | `src/ui/rich_text/parser.rs:414` | The closing-tag search can return an offset before the opening tag. Scope the search to the contents of the matching anchor. | Confirmed |
| P1 | `src/ui/rich_text/mod.rs:207,243` | Image sizing caps width alone, so tall images can exceed GPU texture limits and leave a permanent loading state. Bound both dimensions. | Confirmed |
| P2 | `src/instances/archive.rs:347` | Windows export recursion checks file types without the existing reparse-point protection. Apply the shared entry check. | Confirmed |
| P2 | `src/instances/servers_dat.rs:260,309` | Skipping an unknown nested compound computes offsets against an unrelated empty slice. Parse recursive tag names without top-level offset bookkeeping. | Confirmed |
| P2 | `src/instances/servers_dat.rs:218` | Serializing an oversized string truncates the byte length and can split a Unicode code point. Reject the write before replacing the file. | Confirmed |
| P2 | `src/instances/jarmods.rs:95` | Main-JAR replacement deletes old files before persisting the profile. Stage the replacement and publish the profile before removing superseded files. | Confirmed |
| P2 | `src/instances/icon.rs:299` | Import removes the previous icon before its replacement has been written. Persist the replacement first. | Confirmed |
| P2 | `src/minecraft/assets_libs.rs:213` | A local checksum cache can take precedence over the checksum in current library metadata. Prefer the authoritative checksum. | Confirmed |
| P2 | `src/minecraft/launch.rs:1122` | A failed reinspection of the first matching Java runtime bypasses valid alternatives. Retry eligible candidates before falling back. | Confirmed |
| P2 | `src/services/imgur.rs:48,83,128` | A cold upload client bypasses launcher proxy configuration, and responses are decoded without a bound. Use a pooled configured client and bounded JSON decoding. | Confirmed |
| P2 | `src/ui/mod.rs:3224` | Horizontal toolbar overflow loses the Launch and Export dropdowns. Preserve the dropdown actions in both layouts. | Confirmed |
| P2 | `src/ui/mod.rs:4258` | Native pointer loss leaves the toolbar drag active and requests continuous repaint. Treat pointer or focus loss as cancellation. | Confirmed |
| P2 | `src/ui/rich_text/mod.rs:138` | Temporary image fetch failures stay cached with no retry window. Expire failed entries after a cooldown. | Confirmed |
| P2 | `src/ui/rich_text/parser.rs:132,884` | An invalid table consumes subsequent text. Mixed HTTP and HTTPS links are found out of sequence. Preserve the input on failed parsing and scan link prefixes in order. | Confirmed |
| P3 | `src/ui/mod.rs:3008` | Horizontal toolbar orders Change Icon before Rename, reversing the upstream order. Match the upstream action sequence. | Confirmed |
| P3 | `src/ui/mod.rs:4092`, `src/ui/preferences.rs:592` | The toolbar allocates lists of three known values on idle frames. Reuse fixed-size representations. | Confirmed |

## Per-file inventory

The current inventory contains 807 files. Generated outputs in `target/` are excluded. A full baseline read applies to the December 2 source snapshot. A changed-path review records a narrower pass on the current file.

| File | Current lines or bytes | Review status |
| --- | ---: | --- |
| `prism-rust/assets/app-icon.ico` | 34599 bytes | Inventoried |
| `prism-rust/assets/app-icon.svg` | 23 | Inventoried |
| `prism-rust/assets/docs/banner.svg` | 71 | Historical context |
| `prism-rust/assets/docs/divider.svg` | 16 | Historical context |
| `prism-rust/assets/docs/ui-layout.svg` | 27 | Historical context |
| `prism-rust/assets/icon-themes/breeze_dark/index.theme` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/about.svg` | 12 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/accounts.svg` | 17 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/appearance.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/bug.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/centralmods.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/checkupdate.svg` | 14 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/copy.svg` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/coremods.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/custom-commands.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/datapacks.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/delete.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/discord.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/export.svg` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/externaltools.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/help.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/instance-settings.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/java.svg` | 10 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/language.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/launch.svg` | 8 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/loadermods.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/log.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/matrix.svg` | 9 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/minecraft.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/new.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/news.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/notes.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/proxy.svg` | 14 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/reddit-alien.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/refresh.svg` | 8 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/rename.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/resourcepacks.svg` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/screenshots.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/server.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/settings.svg` | 17 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/shaderpacks.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/shortcut.svg` | 18 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/star.svg` | 10 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/status-bad.svg` | 9 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/status-good.svg` | 10 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/status-linked.svg` | 18 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/status-locked.svg` | 12 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/status-yellow.svg` | 9 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/tag.svg` | 17 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/viewfolder.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_dark/scalable/worlds.svg` | 16 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/index.theme` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/about.svg` | 12 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/accounts.svg` | 17 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/appearance.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/bug.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/centralmods.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/checkupdate.svg` | 14 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/copy.svg` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/coremods.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/custom-commands.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/datapacks.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/delete.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/discord.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/export.svg` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/externaltools.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/help.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/instance-settings.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/java.svg` | 10 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/language.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/launch.svg` | 8 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/loadermods.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/log.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/matrix.svg` | 9 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/minecraft.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/new.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/news.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/notes.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/proxy.svg` | 14 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/reddit-alien.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/refresh.svg` | 8 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/rename.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/resourcepacks.svg` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/screenshots.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/server.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/settings.svg` | 17 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/shaderpacks.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/shortcut.svg` | 18 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/star.svg` | 10 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/status-bad.svg` | 9 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/status-good.svg` | 10 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/status-linked.svg` | 18 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/status-locked.svg` | 12 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/status-yellow.svg` | 9 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/tag.svg` | 17 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/viewfolder.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/breeze_light/scalable/worlds.svg` | 16 | Inventoried |
| `prism-rust/assets/icon-themes/flat/index.theme` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/about.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/accounts.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/appearance.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/bug.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/cat.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/centralmods.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/checkupdate.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/copy.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/coremods.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/custom-commands.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/datapacks.svg` | 86 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/delete.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/discord.svg` | 4 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/export.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/externaltools.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/help.svg` | 17 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/instance-settings.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/java.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/language.svg` | 103 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/launch.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/loadermods.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/log.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/minecraft.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/new.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/news.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/notes.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/proxy.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/reddit-alien.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/refresh.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/rename.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/resourcepacks.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/screenshot-placeholder.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/screenshots.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/server.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/settings.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/shaderpacks.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/shortcut.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/star.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/status-bad.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/status-good.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/status-linked.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/status-locked.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/status-running.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/status-yellow.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/tag.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/viewfolder.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat/scalable/worlds.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/index.theme` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/about.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/accounts.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/appearance.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/bug.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/cat.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/centralmods.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/checkupdate.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/copy.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/coremods.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/custom-commands.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/datapacks.svg` | 86 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/delete.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/discord.svg` | 4 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/export.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/externaltools.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/help.svg` | 17 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/instance-settings.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/java.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/language.svg` | 103 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/launch.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/loadermods.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/log.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/minecraft.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/new.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/news.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/notes.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/proxy.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/reddit-alien.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/refresh.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/rename.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/resourcepacks.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/screenshot-placeholder.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/screenshots.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/server.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/settings.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/shaderpacks.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/shortcut.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/star.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/status-bad.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/status-good.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/status-linked.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/status-locked.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/status-running.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/status-yellow.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/tag.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/viewfolder.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/flat_white/scalable/worlds.svg` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/128x128/shaderpacks.png` | 10629 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/128x128/unknown_server.png` | 6726 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/bug.png` | 588 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/cat.png` | 509 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/centralmods.png` | 557 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/copy.png` | 396 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/coremods.png` | 654 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/help.png` | 779 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/instance-settings.png` | 829 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/loadermods.png` | 609 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/log.png` | 312 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/minecraft.png` | 741 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/news.png` | 598 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/noaccount.png` | 174 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/refresh.png` | 799 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/resourcepacks.png` | 906 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/screenshots.png` | 533 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/settings.png` | 829 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/star.png` | 628 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/status-bad.png` | 400 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/status-good.png` | 483 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/status-linked.png` | 467 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/status-locked.png` | 388 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/status-running.png` | 475 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/status-yellow.png` | 398 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/viewfolder.png` | 319 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/16x16/worlds.png` | 768 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/bug.png` | 966 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/cat.png` | 713 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/centralmods.png` | 984 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/copy.png` | 441 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/help.png` | 1204 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/instance-settings.png` | 1283 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/news.png` | 932 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/refresh.png` | 1122 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/screenshots.png` | 849 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/settings.png` | 1283 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/status-bad.png` | 561 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/status-good.png` | 724 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/status-linked.png` | 817 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/status-locked.png` | 698 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/status-running.png` | 702 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/status-yellow.png` | 592 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/viewfolder.png` | 463 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/22x22/worlds.png` | 1262 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/24x24/cat.png` | 809 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/24x24/coremods.png` | 1173 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/24x24/loadermods.png` | 1092 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/24x24/log.png` | 582 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/24x24/minecraft.png` | 1425 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/24x24/noaccount.png` | 186 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/24x24/resourcepacks.png` | 1635 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/24x24/star.png` | 1062 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/24x24/status-bad.png` | 632 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/24x24/status-good.png` | 794 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/24x24/status-running.png` | 749 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/24x24/status-yellow.png` | 648 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/256x256/minecraft.png` | 42727 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/bug.png` | 1570 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/cat.png` | 1126 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/centralmods.png` | 1477 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/copy.png` | 777 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/coremods.png` | 1595 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/help.png` | 2161 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/instance-settings.png` | 2230 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/loadermods.png` | 1539 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/log.png` | 783 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/minecraft.png` | 2308 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/news.png` | 1342 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/noaccount.png` | 182 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/refresh.png` | 1919 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/resourcepacks.png` | 2363 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/screenshots.png` | 1387 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/settings.png` | 2230 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/star.png` | 1460 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/status-bad.png` | 876 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/status-good.png` | 1023 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/status-linked.png` | 962 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/status-locked.png` | 877 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/status-running.png` | 1045 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/status-yellow.png` | 907 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/viewfolder.png` | 827 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/32x32/worlds.png` | 2144 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/bug.png` | 2680 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/cat.png` | 1928 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/centralmods.png` | 2497 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/copy.png` | 1262 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/help.png` | 3527 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/instance-settings.png` | 4146 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/log.png` | 1696 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/minecraft.png` | 4526 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/news.png` | 2408 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/noaccount.png` | 183 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/refresh.png` | 3402 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/screenshots.png` | 2469 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/settings.png` | 4146 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/star.png` | 2729 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/status-bad.png` | 1509 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/status-good.png` | 1769 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/status-linked.png` | 1440 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/status-running.png` | 1732 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/status-yellow.png` | 1491 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/viewfolder.png` | 1247 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/48x48/worlds.png` | 3726 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/bug.png` | 3810 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/cat.png` | 2963 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/centralmods.png` | 3588 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/copy.png` | 2072 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/coremods.png` | 4218 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/help.png` | 4351 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/instance-settings.png` | 6346 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/loadermods.png` | 3894 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/log.png` | 2265 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/news.png` | 3446 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/refresh.png` | 5103 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/resourcepacks.png` | 5926 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/screenshots.png` | 3864 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/settings.png` | 6346 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/star.png` | 3851 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/status-bad.png` | 1888 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/status-good.png` | 2258 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/status-linked.png` | 1891 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/status-running.png` | 2408 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/status-yellow.png` | 1891 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/viewfolder.png` | 1430 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/64x64/worlds.png` | 6756 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/8x8/noaccount.png` | 138 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/index.theme` | 57 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/about.svg` | 3928 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/about.svg.license` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/adoptium.svg` | 180 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/appearance.svg` | 2440 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/atlauncher-placeholder.png` | 10528 bytes | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/atlauncher.svg` | 15 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/azul.svg` | 17 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/bug.svg` | 387 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/centralmods.svg` | 346 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/checkupdate.svg` | 1566 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/checkupdate.svg.license` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/custom-commands.svg` | 4339 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/datapacks.svg` | 346 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/delete.svg` | 282 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/discord.svg` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/export.svg` | 466 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/java.svg` | 773 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/language.svg` | 109 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/launch.svg` | 96 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/launcher.svg` | 57 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/matrix.svg` | 7 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/mojang.svg` | 55 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/new.svg` | 602 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/new.svg.license` | 3 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/news.svg` | 296 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/openj9_hex_custom.svg` | 22 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/openj9_hex_custom.svg.license` | 4 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/proxy.svg` | 260 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/reddit-alien.svg` | 189 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/rename.svg` | 437 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/screenshot-placeholder.svg` | 86 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/screenshots.svg` | 1231 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/server.svg` | 9764 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/shortcut.svg` | 199 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/status-bad.svg` | 142 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/status-good.svg` | 201 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/status-linked.svg` | 199 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/status-locked.svg` | 232 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/status-running.svg` | 187 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/status-yellow.svg` | 155 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/tag.svg` | 398 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/technic.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/multimc/scalable/viewfolder.svg` | 122 | Inventoried |
| `prism-rust/assets/icon-themes/noaccount.png` | 186 bytes | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/index.theme` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/about.svg` | 16 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/accounts.svg` | 46 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/appearance.svg` | 65 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/bug.svg` | 47 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/centralmods.svg` | 43 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/checkupdate.svg` | 43 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/copy.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/coremods.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/custom-commands.svg` | 336 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/datapacks.svg` | 345 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/delete.svg` | 70 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/export.svg` | 40 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/externaltools.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/help.svg` | 40 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/instance-settings.svg` | 46 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/java.svg` | 47 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/language.svg` | 46 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/launch.svg` | 20 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/loadermods.svg` | 42 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/log.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/minecraft.svg` | 44 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/new.svg` | 44 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/news.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/notes.svg` | 46 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/proxy.svg` | 45 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/refresh.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/rename.svg` | 19 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/resourcepacks.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/screenshots.svg` | 44 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/server.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/settings.svg` | 46 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/shaderpacks.svg` | 77 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/shortcut.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/star.svg` | 49 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/status-bad.svg` | 10 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/status-good.svg` | 15 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/status-linked.svg` | 48 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/status-locked.svg` | 54 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/status-yellow.svg` | 16 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/tag.svg` | 39 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/viewfolder.svg` | 42 | Inventoried |
| `prism-rust/assets/icon-themes/pe_blue/scalable/worlds.svg` | 63 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/index.theme` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/about.svg` | 19 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/accounts.svg` | 20 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/appearance.svg` | 71 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/bug.svg` | 17 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/centralmods.svg` | 18 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/checkupdate.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/copy.svg` | 16 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/coremods.svg` | 16 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/custom-commands.svg` | 345 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/datapacks.svg` | 347 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/delete.svg` | 70 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/export.svg` | 44 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/externaltools.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/help.svg` | 46 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/instance-settings.svg` | 18 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/java.svg` | 49 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/language.svg` | 44 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/launch.svg` | 23 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/loadermods.svg` | 15 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/log.svg` | 16 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/minecraft.svg` | 14 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/new.svg` | 16 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/news.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/notes.svg` | 21 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/proxy.svg` | 15 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/refresh.svg` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/rename.svg` | 22 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/resourcepacks.svg` | 15 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/screenshots.svg` | 16 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/server.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/settings.svg` | 18 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/shaderpacks.svg` | 83 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/shortcut.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/star.svg` | 49 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/status-bad.svg` | 10 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/status-good.svg` | 15 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/status-linked.svg` | 48 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/status-locked.svg` | 54 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/status-yellow.svg` | 16 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/tag.svg` | 42 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/viewfolder.svg` | 17 | Inventoried |
| `prism-rust/assets/icon-themes/pe_colored/scalable/worlds.svg` | 50 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/index.theme` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/about.svg` | 15 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/accounts.svg` | 46 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/appearance.svg` | 65 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/bug.svg` | 47 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/centralmods.svg` | 40 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/checkupdate.svg` | 12 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/copy.svg` | 40 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/coremods.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/custom-commands.svg` | 335 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/datapacks.svg` | 345 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/delete.svg` | 70 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/export.svg` | 36 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/externaltools.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/help.svg` | 34 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/instance-settings.svg` | 43 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/java.svg` | 48 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/language.svg` | 45 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/launch.svg` | 17 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/loadermods.svg` | 42 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/log.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/minecraft.svg` | 44 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/new.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/news.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/notes.svg` | 46 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/proxy.svg` | 43 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/refresh.svg` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/rename.svg` | 19 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/resourcepacks.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/screenshots.svg` | 44 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/server.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/settings.svg` | 43 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/shaderpacks.svg` | 81 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/shortcut.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/star.svg` | 49 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/status-bad.svg` | 10 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/status-good.svg` | 12 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/status-linked.svg` | 48 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/status-locked.svg` | 54 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/status-yellow.svg` | 16 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/tag.svg` | 30 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/viewfolder.svg` | 39 | Inventoried |
| `prism-rust/assets/icon-themes/pe_dark/scalable/worlds.svg` | 63 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/index.theme` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/about.svg` | 15 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/accounts.svg` | 46 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/appearance.svg` | 66 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/bug.svg` | 47 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/centralmods.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/checkupdate.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/copy.svg` | 40 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/coremods.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/custom-commands.svg` | 336 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/datapacks.svg` | 345 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/delete.svg` | 70 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/export.svg` | 37 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/externaltools.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/help.svg` | 36 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/instance-settings.svg` | 43 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/java.svg` | 49 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/language.svg` | 80 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/launch.svg` | 17 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/loadermods.svg` | 42 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/log.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/minecraft.svg` | 44 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/new.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/news.svg` | 12 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/notes.svg` | 46 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/proxy.svg` | 45 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/refresh.svg` | 11 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/rename.svg` | 19 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/resourcepacks.svg` | 13 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/screenshots.svg` | 44 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/server.svg` | 1 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/settings.svg` | 43 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/shaderpacks.svg` | 81 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/shortcut.svg` | 41 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/star.svg` | 49 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/status-bad.svg` | 10 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/status-good.svg` | 12 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/status-linked.svg` | 48 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/status-locked.svg` | 54 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/status-yellow.svg` | 16 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/tag.svg` | 23 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/viewfolder.svg` | 40 | Inventoried |
| `prism-rust/assets/icon-themes/pe_light/scalable/worlds.svg` | 64 | Inventoried |
| `prism-rust/assets/icon-themes/status-running.png` | 749 bytes | Inventoried |
| `prism-rust/assets/icons/about.svg` | 19 | Inventoried |
| `prism-rust/assets/icons/accounts.svg` | 20 | Inventoried |
| `prism-rust/assets/icons/appearance.svg` | 71 | Inventoried |
| `prism-rust/assets/icons/atlauncher.svg` | 15 | Inventoried |
| `prism-rust/assets/icons/bee.svg` | 136 | Inventoried |
| `prism-rust/assets/icons/bee_legacy.svg` | 159 | Inventoried |
| `prism-rust/assets/icons/brick.svg` | 67 | Inventoried |
| `prism-rust/assets/icons/bug.svg` | 17 | Inventoried |
| `prism-rust/assets/icons/cat.png` | 1126 bytes | Inventoried |
| `prism-rust/assets/icons/cat.svg` | 3 | Inventoried |
| `prism-rust/assets/icons/centralmods.svg` | 18 | Inventoried |
| `prism-rust/assets/icons/checkupdate.svg` | 13 | Inventoried |
| `prism-rust/assets/icons/chicken.svg` | 130 | Inventoried |
| `prism-rust/assets/icons/copy.svg` | 16 | Inventoried |
| `prism-rust/assets/icons/coremods.svg` | 16 | Inventoried |
| `prism-rust/assets/icons/creeper.svg` | 68 | Inventoried |
| `prism-rust/assets/icons/datapacks.svg` | 347 | Inventoried |
| `prism-rust/assets/icons/delete.svg` | 70 | Inventoried |
| `prism-rust/assets/icons/diamond.svg` | 62 | Inventoried |
| `prism-rust/assets/icons/dirt.svg` | 52 | Inventoried |
| `prism-rust/assets/icons/discord.svg` | 11 | Inventoried |
| `prism-rust/assets/icons/enderman.svg` | 96 | Inventoried |
| `prism-rust/assets/icons/enderpearl.svg` | 95 | Inventoried |
| `prism-rust/assets/icons/export.svg` | 44 | Inventoried |
| `prism-rust/assets/icons/externaltools.svg` | 13 | Inventoried |
| `prism-rust/assets/icons/fabricmc.svg` | 71 | Inventoried |
| `prism-rust/assets/icons/flame.svg` | 49 | Inventoried |
| `prism-rust/assets/icons/fox.svg` | 151 | Inventoried |
| `prism-rust/assets/icons/fox_legacy.svg` | 290 | Inventoried |
| `prism-rust/assets/icons/ftb_logo.svg` | 82 | Inventoried |
| `prism-rust/assets/icons/gear.svg` | 68 | Inventoried |
| `prism-rust/assets/icons/gold.svg` | 63 | Inventoried |
| `prism-rust/assets/icons/grass.svg` | 84 | Inventoried |
| `prism-rust/assets/icons/help.svg` | 46 | Inventoried |
| `prism-rust/assets/icons/herobrine.svg` | 111 | Inventoried |
| `prism-rust/assets/icons/instance-settings.svg` | 18 | Inventoried |
| `prism-rust/assets/icons/iron.svg` | 178 | Inventoried |
| `prism-rust/assets/icons/java.svg` | 49 | Inventoried |
| `prism-rust/assets/icons/language.svg` | 44 | Inventoried |
| `prism-rust/assets/icons/launch.svg` | 23 | Inventoried |
| `prism-rust/assets/icons/loadermods.svg` | 15 | Inventoried |
| `prism-rust/assets/icons/log.svg` | 16 | Inventoried |
| `prism-rust/assets/icons/magitech.svg` | 85 | Inventoried |
| `prism-rust/assets/icons/matrix.svg` | 9 | Inventoried |
| `prism-rust/assets/icons/meat.svg` | 121 | Inventoried |
| `prism-rust/assets/icons/minecraft.svg` | 14 | Inventoried |
| `prism-rust/assets/icons/modrinth.svg` | 92 | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/chicken_legacy.png` | 5178 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/creeper_legacy.png` | 7449 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/enderpearl_legacy.png` | 18345 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/flame_legacy.png` | 2888 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/forge.png` | 1552 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/ftb_glow.png` | 11312 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/ftb_logo_legacy.png` | 6664 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/gear_legacy.png` | 16940 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/herobrine_legacy.png` | 4360 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/liteloader.png` | 5579 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/magitech_legacy.png` | 21807 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/meat_legacy.png` | 7876 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/netherstar_legacy.png` | 10037 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/skeleton_legacy.png` | 2882 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/squarecreeper_legacy.png` | 7099 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/128x128/steve_legacy.png` | 3640 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/brick_legacy.png` | 231 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/chicken_legacy.png` | 962 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/creeper_legacy.png` | 1361 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/diamond_legacy.png` | 228 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/dirt_legacy.png` | 211 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/enderpearl_legacy.png` | 1893 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/ftb_glow.png` | 1515 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/ftb_logo_legacy.png` | 1403 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/gear_legacy.png` | 2270 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/gold_legacy.png` | 228 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/grass_legacy.png` | 405 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/herobrine_legacy.png` | 850 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/iron_legacy.png` | 192 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/magitech_legacy.png` | 2503 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/meat_legacy.png` | 1129 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/netherstar_legacy.png` | 1201 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/planks_legacy.png` | 226 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/skeleton_legacy.png` | 442 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/squarecreeper_legacy.png` | 1388 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/steve_legacy.png` | 757 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/stone_legacy.png` | 185 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/32x32/tnt_legacy.png` | 228 bytes | Inventoried |
| `prism-rust/assets/icons/multimc/50x50/enderman_legacy.png` | 1246 bytes | Inventoried |
| `prism-rust/assets/icons/neoforged.svg` | 3 | Inventoried |
| `prism-rust/assets/icons/netherstar.svg` | 81 | Inventoried |
| `prism-rust/assets/icons/new.svg` | 16 | Inventoried |
| `prism-rust/assets/icons/news.svg` | 13 | Inventoried |
| `prism-rust/assets/icons/notes.svg` | 21 | Inventoried |
| `prism-rust/assets/icons/planks.svg` | 93 | Inventoried |
| `prism-rust/assets/icons/prismlauncher.svg` | 23 | Inventoried |
| `prism-rust/assets/icons/proxy.svg` | 15 | Inventoried |
| `prism-rust/assets/icons/quiltmc.svg` | 98 | Inventoried |
| `prism-rust/assets/icons/reddit-alien.svg` | 189 | Inventoried |
| `prism-rust/assets/icons/refresh.svg` | 11 | Inventoried |
| `prism-rust/assets/icons/rename.svg` | 22 | Inventoried |
| `prism-rust/assets/icons/resourcepacks.svg` | 15 | Inventoried |
| `prism-rust/assets/icons/screenshot-placeholder.svg` | 86 | Inventoried |
| `prism-rust/assets/icons/screenshots.svg` | 16 | Inventoried |
| `prism-rust/assets/icons/server.svg` | 1 | Inventoried |
| `prism-rust/assets/icons/settings.svg` | 18 | Inventoried |
| `prism-rust/assets/icons/shaderpacks.svg` | 83 | Inventoried |
| `prism-rust/assets/icons/shortcut.svg` | 13 | Inventoried |
| `prism-rust/assets/icons/skeleton.svg` | 134 | Inventoried |
| `prism-rust/assets/icons/squarecreeper.svg` | 81 | Inventoried |
| `prism-rust/assets/icons/star.svg` | 49 | Inventoried |
| `prism-rust/assets/icons/status-bad.svg` | 10 | Inventoried |
| `prism-rust/assets/icons/status-good.svg` | 15 | Inventoried |
| `prism-rust/assets/icons/status-linked.svg` | 199 | Inventoried |
| `prism-rust/assets/icons/status-locked.svg` | 232 | Inventoried |
| `prism-rust/assets/icons/status-yellow.svg` | 16 | Inventoried |
| `prism-rust/assets/icons/steve.svg` | 154 | Inventoried |
| `prism-rust/assets/icons/stone.svg` | 55 | Inventoried |
| `prism-rust/assets/icons/tag.svg` | 42 | Inventoried |
| `prism-rust/assets/icons/technic.svg` | 13 | Inventoried |
| `prism-rust/assets/icons/tnt.svg` | 126 | Inventoried |
| `prism-rust/assets/icons/unknown_server.png` | 6726 bytes | Inventoried |
| `prism-rust/assets/icons/viewfolder.svg` | 17 | Inventoried |
| `prism-rust/assets/icons/worlds.svg` | 50 | Inventoried |
| `prism-rust/build.rs` | 287 | Full source read |
| `prism-rust/Cargo.lock` | 5876 | Inventoried |
| `prism-rust/Cargo.toml` | 54 | Full source read |
| `prism-rust/docs/superpowers/plans/2026-11-26-codebase-audit-optimization.md` | 353 | Historical context |
| `prism-rust/docs/superpowers/plans/2026-12-02-theme-system-parity.md` | 522 | Historical context |
| `prism-rust/docs/superpowers/plans/2026-12-03-tab-cache-performance.md` | 333 | Historical context |
| `prism-rust/docs/superpowers/specs/2026-11-26-codebase-audit-optimization-design.md` | 158 | Historical context |
| `prism-rust/LICENSE` | 674 | Inventoried |
| `prism-rust/scripts/bundle-macos.sh` | 126 | Full source read |
| `prism-rust/scripts/bundle-windows.ps1` | 90 | Full source read |
| `prism-rust/src/build_config.rs` | 269 | Full source read |
| `prism-rust/src/forge/fml.rs` | 591 | Full source read |
| `prism-rust/src/forge/legacy.rs` | 392 | Full source read |
| `prism-rust/src/forge/mod.rs` | 1764 | Full source read |
| `prism-rust/src/instances/archive.rs` | 463 | Full baseline read; current changes require separate verification |
| `prism-rust/src/instances/atlauncher.rs` | 1063 | Full source read |
| `prism-rust/src/instances/components.rs` | 1428 | Full baseline read; current changes require separate verification |
| `prism-rust/src/instances/config_overrides.rs` | 702 | Full source read |
| `prism-rust/src/instances/flame.rs` | 1998 | Pending full-file read |
| `prism-rust/src/instances/ftb.rs` | 663 | Full source read |
| `prism-rust/src/instances/ftb_app.rs` | 358 | Full source read |
| `prism-rust/src/instances/ftb_legacy.rs` | 524 | Full source read |
| `prism-rust/src/instances/groups.rs` | 235 | Full source read |
| `prism-rust/src/instances/icon.rs` | 637 | Full baseline read; current changes require separate verification |
| `prism-rust/src/instances/ini.rs` | 211 | Full source read |
| `prism-rust/src/instances/jarmods.rs` | 549 | Full baseline read; current changes require separate verification |
| `prism-rust/src/instances/managed.rs` | 133 | Full source read |
| `prism-rust/src/instances/mod.rs` | 1384 | Full baseline read; current changes require separate verification |
| `prism-rust/src/instances/mrpack.rs` | 1965 | Pending full-file read |
| `prism-rust/src/instances/mrpack/update.rs` | 597 | Pending full-file read |
| `prism-rust/src/instances/resources.rs` | 2135 | Full baseline read; current changes require separate verification |
| `prism-rust/src/instances/servers_dat.rs` | 459 | Full baseline read; current changes require separate verification |
| `prism-rust/src/instances/technic.rs` | 485 | Full source read |
| `prism-rust/src/instances/tests.rs` | 1037 | Pending full-file read |
| `prism-rust/src/java/detector.rs` | 1096 | Full source read |
| `prism-rust/src/java/managed/catalog.rs` | 517 | Full baseline read; current changes require separate verification |
| `prism-rust/src/java/managed/manifest.rs` | 371 | Full source read |
| `prism-rust/src/java/managed/mod.rs` | 468 | Full baseline read; current changes require separate verification |
| `prism-rust/src/java/mod.rs` | 9 | Full source read |
| `prism-rust/src/java/version.rs` | 190 | Full source read |
| `prism-rust/src/main.rs` | 223 | Full source read |
| `prism-rust/src/minecraft/assets_libs.rs` | 1030 | Full baseline read; current changes require separate verification |
| `prism-rust/src/minecraft/custom_commands.rs` | 670 | Full source read |
| `prism-rust/src/minecraft/launch.rs` | 1593 | Full baseline read; current changes require separate verification |
| `prism-rust/src/minecraft/legacy_applet.rs` | 144 | Full source read |
| `prism-rust/src/minecraft/legacy_applet/test_runtime.rs` | 271 | Pending full-file read |
| `prism-rust/src/minecraft/legacy_java/Launcher.java` | 57 | Pending full-file read |
| `prism-rust/src/minecraft/legacy_java/legacy-applet.jar` | 5237 bytes | Inventoried |
| `prism-rust/src/minecraft/legacy_java/LegacyApplet.java` | 115 | Pending full-file read |
| `prism-rust/src/minecraft/legacy_lwjgl.rs` | 272 | Full source read |
| `prism-rust/src/minecraft/library_order.rs` | 337 | Full source read |
| `prism-rust/src/minecraft/loaders.rs` | 790 | Full baseline read; current changes require separate verification |
| `prism-rust/src/minecraft/log_format.rs` | 542 | Full source read |
| `prism-rust/src/minecraft/mod.rs` | 50 | Full source read |
| `prism-rust/src/minecraft/models.rs` | 467 | Full baseline read; current changes require separate verification |
| `prism-rust/src/minecraft/profiler.rs` | 118 | Full baseline read; current changes require separate verification |
| `prism-rust/src/minecraft/server_lookup.rs` | 163 | Full source read |
| `prism-rust/src/minecraft/server_ping.rs` | 214 | Full baseline read; current changes require separate verification |
| `prism-rust/src/minecraft/tests.rs` | 1765 | Pending full-file read |
| `prism-rust/src/platform/atlauncher.rs` | 918 | Full source read |
| `prism-rust/src/platform/curseforge.rs` | 1873 | Full source read |
| `prism-rust/src/platform/ftb.rs` | 565 | Full source read |
| `prism-rust/src/platform/ftb_legacy.rs` | 696 | Full source read |
| `prism-rust/src/platform/mod.rs` | 226 | Full source read |
| `prism-rust/src/platform/mod_meta.rs` | 324 | Full source read |
| `prism-rust/src/platform/modrinth.rs` | 1747 | Full source read |
| `prism-rust/src/platform/technic.rs` | 689 | Full source read |
| `prism-rust/src/services/imgur.rs` | 205 | Full baseline read; current changes require separate verification |
| `prism-rust/src/services/mclogs.rs` | 277 | Full baseline read; current changes require separate verification |
| `prism-rust/src/services/meta.rs` | 365 | Full source read |
| `prism-rust/src/services/mod.rs` | 5 | Full source read |
| `prism-rust/src/services/news.rs` | 344 | Full baseline read; current changes require separate verification |
| `prism-rust/src/services/updater.rs` | 746 | Full source read |
| `prism-rust/src/skins/list.rs` | 437 | Full source read |
| `prism-rust/src/skins/local_server.rs` | 801 | Full source read |
| `prism-rust/src/skins/mod.rs` | 4 | Full source read |
| `prism-rust/src/skins/model.rs` | 521 | Full source read |
| `prism-rust/src/skins/requests.rs` | 603 | Full source read |
| `prism-rust/src/system/archive_input.rs` | 581 | Full source read |
| `prism-rust/src/system/auth.rs` | 431 | Full source read |
| `prism-rust/src/system/commandline.rs` | 480 | Full source read |
| `prism-rust/src/system/filesystem.rs` | 47 | Full source read |
| `prism-rust/src/system/http.rs` | 774 | Full source read |
| `prism-rust/src/system/local_peer.rs` | 713 | Full source read |
| `prism-rust/src/system/macos_menu.rs` | 192 | Full source read |
| `prism-rust/src/system/mod.rs` | 10 | Full source read |
| `prism-rust/src/system/self_update.rs` | 562 | Full source read |
| `prism-rust/src/system/shortcut.rs` | 633 | Pending full-file read |
| `prism-rust/src/ui/appearance_preview.rs` | 176 | Pending full-file read |
| `prism-rust/src/ui/artwork.rs` | 654 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/atl_browser.rs` | 355 | Pending full-file read |
| `prism-rust/src/ui/atl_install.rs` | 441 | Pending full-file read |
| `prism-rust/src/ui/browser_ui.rs` | 515 | Pending full-file read |
| `prism-rust/src/ui/custom_commands.rs` | 147 | Pending full-file read |
| `prism-rust/src/ui/custom_icons.rs` | 372 | Pending full-file read |
| `prism-rust/src/ui/dialogs.rs` | 1673 | Pending full-file read |
| `prism-rust/src/ui/flame_browser.rs` | 664 | Pending full-file read |
| `prism-rust/src/ui/flame_install.rs` | 283 | Pending full-file read |
| `prism-rust/src/ui/ftb_app.rs` | 301 | Pending full-file read |
| `prism-rust/src/ui/ftb_browser.rs` | 270 | Pending full-file read |
| `prism-rust/src/ui/ftb_legacy.rs` | 879 | Pending full-file read |
| `prism-rust/src/ui/helper_tests.rs` | 473 | Pending full-file read |
| `prism-rust/src/ui/icon_picker.rs` | 550 | Pending full-file read |
| `prism-rust/src/ui/icon_theme.rs` | 870 | Pending full-file read |
| `prism-rust/src/ui/instance_editor.rs` | 1525 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/instance_editor/log.rs` | 747 | Pending full-file read |
| `prism-rust/src/ui/instance_editor/notes.rs` | 55 | Full source read |
| `prism-rust/src/ui/instance_editor/other_logs.rs` | 513 | Full baseline read; current changes require separate verification |
| `prism-rust/src/ui/instance_editor/resources.rs` | 3381 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/instance_editor/screenshots.rs` | 1079 | Full baseline read; current changes require separate verification |
| `prism-rust/src/ui/instance_editor/servers.rs` | 747 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/instance_editor/settings.rs` | 1568 | Pending full-file read |
| `prism-rust/src/ui/instance_editor/version.rs` | 1924 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/instance_editor/worlds.rs` | 1460 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/instance_icons.rs` | 366 | Pending full-file read |
| `prism-rust/src/ui/instance_java.rs` | 90 | Pending full-file read |
| `prism-rust/src/ui/java_discovery.rs` | 562 | Pending full-file read |
| `prism-rust/src/ui/managed_pack.rs` | 711 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/message_box.rs` | 1827 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/mod.rs` | 4854 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/modpack_browser.rs` | 670 | Pending full-file read |
| `prism-rust/src/ui/modpack_install.rs` | 1835 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/new_instance_dialog.rs` | 1594 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/pack_export.rs` | 1001 | Pending full-file read |
| `prism-rust/src/ui/preferences.rs` | 1041 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/project_item.rs` | 341 | Pending full-file read |
| `prism-rust/src/ui/resource_browser.rs` | 3951 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/rich_text/mod.rs` | 304 | Full baseline read; current changes require separate verification |
| `prism-rust/src/ui/rich_text/parser.rs` | 1386 | Full baseline read; current changes require separate verification |
| `prism-rust/src/ui/rich_text/renderer.rs` | 412 | Full baseline read; current changes require separate verification |
| `prism-rust/src/ui/rich_text/tests.rs` | 499 | Full baseline read; current changes require separate verification |
| `prism-rust/src/ui/screenshot.rs` | 236 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/settings_dialog.rs` | 2450 | Pending full-file read |
| `prism-rust/src/ui/setup_wizard.rs` | 1264 | Pending full-file read |
| `prism-rust/src/ui/shell_tests.rs` | 5653 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/shortcut_dialog.rs` | 608 | Pending full-file read |
| `prism-rust/src/ui/skin_dialog.rs` | 1163 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/skin_preview.rs` | 704 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/state.rs` | 792 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/ui/technic_browser.rs` | 531 | Pending full-file read |
| `prism-rust/src/ui/theme/custom.rs` | 703 | Pending full-file read |
| `prism-rust/src/ui/theme/mod.rs` | 976 | Pending full-file read |
| `prism-rust/src/ui/theme/rainbow.rs` | 349 | Pending full-file read |
| `prism-rust/src/ui/update_dialog.rs` | 611 | Pending full-file read |
| `prism-rust/src/ui/widgets.rs` | 2558 | Changed paths reviewed; full-file read pending |
| `prism-rust/src/worlds/mod.rs` | 1302 | Full baseline read; current changes require separate verification |
| `prism-rust/src/worlds/nbt.rs` | 336 | Full baseline read; current changes require separate verification |
| `prism-rust/UPSTREAM-NOTICES.md` | 428 | Inventoried |
