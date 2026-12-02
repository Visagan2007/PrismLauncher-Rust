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
- Release build in progress at initial inventory.

## Findings and remediation

Initial remediation queue. Reviews of the remaining files are in progress.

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

Inventory includes repository files under `prism-rust/` and the two local Nov. 26 documents. `target/` contains generated Cargo outputs and is outside the source review. The status of each source file advances only after a full read.

| File | Baseline lines or bytes | Review status |
| --- | ---: | --- |
| `prism-rust/assets/app-icon.ico` | 34599 bytes | Pending |
| `prism-rust/assets/app-icon.svg` | 23 | Pending |
| `prism-rust/assets/docs/banner.svg` | 71 | Pending |
| `prism-rust/assets/docs/divider.svg` | 16 | Pending |
| `prism-rust/assets/docs/ui-layout.svg` | 27 | Pending |
| `prism-rust/assets/icon-themes/flat_white/about.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/accounts.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/appearance.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat_white/bug.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/centralmods.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/checkupdate.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/copy.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/coremods.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/datapacks.svg` | 86 | Pending |
| `prism-rust/assets/icon-themes/flat_white/delete.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat_white/discord.svg` | 4 | Pending |
| `prism-rust/assets/icon-themes/flat_white/export.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat_white/externaltools.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/help.svg` | 17 | Pending |
| `prism-rust/assets/icon-themes/flat_white/java.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/language.svg` | 103 | Pending |
| `prism-rust/assets/icon-themes/flat_white/launch.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat_white/loadermods.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat_white/log.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/new.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/news.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/notes.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/proxy.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/reddit-alien.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/refresh.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/rename.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat_white/resourcepacks.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat_white/screenshot-placeholder.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/screenshots.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/server.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat_white/settings.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/shaderpacks.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat_white/shortcut.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/star.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/status-bad.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/status-good.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/status-linked.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat_white/status-locked.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat_white/status-running.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/status-yellow.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/tag.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat_white/viewfolder.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat_white/worlds.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/about.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/accounts.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/appearance.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat/bug.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/centralmods.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/checkupdate.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/copy.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/coremods.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/datapacks.svg` | 86 | Pending |
| `prism-rust/assets/icon-themes/flat/delete.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat/discord.svg` | 4 | Pending |
| `prism-rust/assets/icon-themes/flat/export.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat/externaltools.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/help.svg` | 17 | Pending |
| `prism-rust/assets/icon-themes/flat/java.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/language.svg` | 103 | Pending |
| `prism-rust/assets/icon-themes/flat/launch.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat/loadermods.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat/log.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/new.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/news.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/notes.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/proxy.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/reddit-alien.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/refresh.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/rename.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat/resourcepacks.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat/screenshot-placeholder.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/screenshots.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/server.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat/settings.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/shaderpacks.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat/shortcut.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/star.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/status-bad.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/status-good.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/status-linked.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat/status-locked.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat/status-running.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/status-yellow.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/tag.svg` | 1 | Pending |
| `prism-rust/assets/icon-themes/flat/viewfolder.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/flat/worlds.svg` | 3 | Pending |
| `prism-rust/assets/icon-themes/noaccount.png` | 186 bytes | Pending |
| `prism-rust/assets/icon-themes/status-running.png` | 749 bytes | Pending |
| `prism-rust/assets/icons/about.svg` | 19 | Pending |
| `prism-rust/assets/icons/accounts.svg` | 20 | Pending |
| `prism-rust/assets/icons/appearance.svg` | 71 | Pending |
| `prism-rust/assets/icons/atlauncher.svg` | 15 | Pending |
| `prism-rust/assets/icons/bee_legacy.svg` | 159 | Pending |
| `prism-rust/assets/icons/bee.svg` | 136 | Pending |
| `prism-rust/assets/icons/brick.svg` | 67 | Pending |
| `prism-rust/assets/icons/bug.svg` | 17 | Pending |
| `prism-rust/assets/icons/cat.png` | 1126 bytes | Pending |
| `prism-rust/assets/icons/cat.svg` | 3 | Pending |
| `prism-rust/assets/icons/centralmods.svg` | 18 | Pending |
| `prism-rust/assets/icons/checkupdate.svg` | 13 | Pending |
| `prism-rust/assets/icons/chicken.svg` | 130 | Pending |
| `prism-rust/assets/icons/copy.svg` | 16 | Pending |
| `prism-rust/assets/icons/coremods.svg` | 16 | Pending |
| `prism-rust/assets/icons/creeper.svg` | 68 | Pending |
| `prism-rust/assets/icons/datapacks.svg` | 347 | Pending |
| `prism-rust/assets/icons/delete.svg` | 70 | Pending |
| `prism-rust/assets/icons/diamond.svg` | 62 | Pending |
| `prism-rust/assets/icons/dirt.svg` | 52 | Pending |
| `prism-rust/assets/icons/discord.svg` | 11 | Pending |
| `prism-rust/assets/icons/enderman.svg` | 96 | Pending |
| `prism-rust/assets/icons/enderpearl.svg` | 95 | Pending |
| `prism-rust/assets/icons/export.svg` | 44 | Pending |
| `prism-rust/assets/icons/externaltools.svg` | 13 | Pending |
| `prism-rust/assets/icons/fabricmc.svg` | 71 | Pending |
| `prism-rust/assets/icons/flame.svg` | 49 | Pending |
| `prism-rust/assets/icons/fox_legacy.svg` | 290 | Pending |
| `prism-rust/assets/icons/fox.svg` | 151 | Pending |
| `prism-rust/assets/icons/ftb_logo.svg` | 82 | Pending |
| `prism-rust/assets/icons/gear.svg` | 68 | Pending |
| `prism-rust/assets/icons/gold.svg` | 63 | Pending |
| `prism-rust/assets/icons/grass.svg` | 84 | Pending |
| `prism-rust/assets/icons/help.svg` | 46 | Pending |
| `prism-rust/assets/icons/herobrine.svg` | 111 | Pending |
| `prism-rust/assets/icons/instance-settings.svg` | 18 | Pending |
| `prism-rust/assets/icons/iron.svg` | 178 | Pending |
| `prism-rust/assets/icons/java.svg` | 49 | Pending |
| `prism-rust/assets/icons/language.svg` | 44 | Pending |
| `prism-rust/assets/icons/launch.svg` | 23 | Pending |
| `prism-rust/assets/icons/loadermods.svg` | 15 | Pending |
| `prism-rust/assets/icons/log.svg` | 16 | Pending |
| `prism-rust/assets/icons/magitech.svg` | 85 | Pending |
| `prism-rust/assets/icons/matrix.svg` | 9 | Pending |
| `prism-rust/assets/icons/meat.svg` | 121 | Pending |
| `prism-rust/assets/icons/minecraft.svg` | 14 | Pending |
| `prism-rust/assets/icons/modrinth.svg` | 92 | Pending |
| `prism-rust/assets/icons/multimc/128x128/chicken_legacy.png` | 5178 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/creeper_legacy.png` | 7449 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/enderpearl_legacy.png` | 18345 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/flame_legacy.png` | 2888 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/forge.png` | 1552 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/ftb_glow.png` | 11312 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/ftb_logo_legacy.png` | 6664 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/gear_legacy.png` | 16940 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/herobrine_legacy.png` | 4360 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/liteloader.png` | 5579 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/magitech_legacy.png` | 21807 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/meat_legacy.png` | 7876 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/netherstar_legacy.png` | 10037 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/skeleton_legacy.png` | 2882 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/squarecreeper_legacy.png` | 7099 bytes | Pending |
| `prism-rust/assets/icons/multimc/128x128/steve_legacy.png` | 3640 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/brick_legacy.png` | 231 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/chicken_legacy.png` | 962 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/creeper_legacy.png` | 1361 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/diamond_legacy.png` | 228 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/dirt_legacy.png` | 211 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/enderpearl_legacy.png` | 1893 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/ftb_glow.png` | 1515 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/ftb_logo_legacy.png` | 1403 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/gear_legacy.png` | 2270 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/gold_legacy.png` | 228 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/grass_legacy.png` | 405 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/herobrine_legacy.png` | 850 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/iron_legacy.png` | 192 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/magitech_legacy.png` | 2503 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/meat_legacy.png` | 1129 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/netherstar_legacy.png` | 1201 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/planks_legacy.png` | 226 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/skeleton_legacy.png` | 442 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/squarecreeper_legacy.png` | 1388 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/steve_legacy.png` | 757 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/stone_legacy.png` | 185 bytes | Pending |
| `prism-rust/assets/icons/multimc/32x32/tnt_legacy.png` | 228 bytes | Pending |
| `prism-rust/assets/icons/multimc/50x50/enderman_legacy.png` | 1246 bytes | Pending |
| `prism-rust/assets/icons/neoforged.svg` | 3 | Pending |
| `prism-rust/assets/icons/netherstar.svg` | 81 | Pending |
| `prism-rust/assets/icons/new.svg` | 16 | Pending |
| `prism-rust/assets/icons/news.svg` | 13 | Pending |
| `prism-rust/assets/icons/notes.svg` | 21 | Pending |
| `prism-rust/assets/icons/planks.svg` | 93 | Pending |
| `prism-rust/assets/icons/prismlauncher.svg` | 23 | Pending |
| `prism-rust/assets/icons/proxy.svg` | 15 | Pending |
| `prism-rust/assets/icons/quiltmc.svg` | 98 | Pending |
| `prism-rust/assets/icons/reddit-alien.svg` | 189 | Pending |
| `prism-rust/assets/icons/refresh.svg` | 11 | Pending |
| `prism-rust/assets/icons/rename.svg` | 22 | Pending |
| `prism-rust/assets/icons/resourcepacks.svg` | 15 | Pending |
| `prism-rust/assets/icons/screenshot-placeholder.svg` | 86 | Pending |
| `prism-rust/assets/icons/screenshots.svg` | 16 | Pending |
| `prism-rust/assets/icons/server.svg` | 1 | Pending |
| `prism-rust/assets/icons/settings.svg` | 18 | Pending |
| `prism-rust/assets/icons/shaderpacks.svg` | 83 | Pending |
| `prism-rust/assets/icons/shortcut.svg` | 13 | Pending |
| `prism-rust/assets/icons/skeleton.svg` | 134 | Pending |
| `prism-rust/assets/icons/squarecreeper.svg` | 81 | Pending |
| `prism-rust/assets/icons/star.svg` | 49 | Pending |
| `prism-rust/assets/icons/status-bad.svg` | 10 | Pending |
| `prism-rust/assets/icons/status-good.svg` | 15 | Pending |
| `prism-rust/assets/icons/status-linked.svg` | 199 | Pending |
| `prism-rust/assets/icons/status-locked.svg` | 232 | Pending |
| `prism-rust/assets/icons/status-yellow.svg` | 16 | Pending |
| `prism-rust/assets/icons/steve.svg` | 154 | Pending |
| `prism-rust/assets/icons/stone.svg` | 55 | Pending |
| `prism-rust/assets/icons/tag.svg` | 42 | Pending |
| `prism-rust/assets/icons/technic.svg` | 13 | Pending |
| `prism-rust/assets/icons/tnt.svg` | 126 | Pending |
| `prism-rust/assets/icons/unknown_server.png` | 6726 bytes | Pending |
| `prism-rust/assets/icons/viewfolder.svg` | 17 | Pending |
| `prism-rust/assets/icons/worlds.svg` | 50 | Pending |
| `prism-rust/build.rs` | 287 | Pending |
| `prism-rust/Cargo.lock` | 5876 | Pending |
| `prism-rust/Cargo.toml` | 54 | Pending |
| `prism-rust/docs/superpowers/plans/2026-11-26-codebase-audit-optimization.md` | 353 | Pending |
| `prism-rust/docs/superpowers/specs/2026-11-26-codebase-audit-optimization-design.md` | 158 | Pending |
| `prism-rust/LICENSE` | 674 | Pending |
| `prism-rust/scripts/bundle-macos.sh` | 126 | Pending |
| `prism-rust/scripts/bundle-windows.ps1` | 90 | Pending |
| `prism-rust/src/build_config.rs` | 269 | Pending |
| `prism-rust/src/forge/fml.rs` | 591 | Pending |
| `prism-rust/src/forge/legacy.rs` | 392 | Pending |
| `prism-rust/src/forge/mod.rs` | 1764 | Pending |
| `prism-rust/src/instances/archive.rs` | 383 | Pending |
| `prism-rust/src/instances/atlauncher.rs` | 1063 | Pending |
| `prism-rust/src/instances/components.rs` | 1398 | Pending |
| `prism-rust/src/instances/config_overrides.rs` | 702 | Pending |
| `prism-rust/src/instances/flame.rs` | 1998 | Pending |
| `prism-rust/src/instances/ftb_app.rs` | 358 | Pending |
| `prism-rust/src/instances/ftb_legacy.rs` | 524 | Pending |
| `prism-rust/src/instances/ftb.rs` | 663 | Pending |
| `prism-rust/src/instances/groups.rs` | 235 | Pending |
| `prism-rust/src/instances/icon.rs` | 589 | Pending |
| `prism-rust/src/instances/ini.rs` | 211 | Pending |
| `prism-rust/src/instances/jarmods.rs` | 508 | Pending |
| `prism-rust/src/instances/managed.rs` | 133 | Pending |
| `prism-rust/src/instances/mod.rs` | 1388 | Pending |
| `prism-rust/src/instances/mrpack.rs` | 1965 | Pending |
| `prism-rust/src/instances/mrpack/update.rs` | 597 | Pending |
| `prism-rust/src/instances/resources.rs` | 1554 | Pending |
| `prism-rust/src/instances/servers_dat.rs` | 423 | Pending |
| `prism-rust/src/instances/technic.rs` | 485 | Pending |
| `prism-rust/src/instances/tests.rs` | 1037 | Pending |
| `prism-rust/src/java/detector.rs` | 1096 | Pending |
| `prism-rust/src/java/managed/catalog.rs` | 515 | Pending |
| `prism-rust/src/java/managed/manifest.rs` | 371 | Pending |
| `prism-rust/src/java/managed/mod.rs` | 467 | Pending |
| `prism-rust/src/java/mod.rs` | 9 | Pending |
| `prism-rust/src/java/version.rs` | 190 | Pending |
| `prism-rust/src/main.rs` | 223 | Pending |
| `prism-rust/src/minecraft/assets_libs.rs` | 964 | Pending |
| `prism-rust/src/minecraft/custom_commands.rs` | 670 | Pending |
| `prism-rust/src/minecraft/launch.rs` | 1624 | Pending |
| `prism-rust/src/minecraft/legacy_applet.rs` | 144 | Pending |
| `prism-rust/src/minecraft/legacy_applet/test_runtime.rs` | 271 | Pending |
| `prism-rust/src/minecraft/legacy_java/Launcher.java` | 57 | Pending |
| `prism-rust/src/minecraft/legacy_java/legacy-applet.jar` | 5237 bytes | Pending |
| `prism-rust/src/minecraft/legacy_java/LegacyApplet.java` | 115 | Pending |
| `prism-rust/src/minecraft/legacy_lwjgl.rs` | 272 | Pending |
| `prism-rust/src/minecraft/library_order.rs` | 337 | Pending |
| `prism-rust/src/minecraft/loaders.rs` | 731 | Pending |
| `prism-rust/src/minecraft/log_format.rs` | 542 | Pending |
| `prism-rust/src/minecraft/mod.rs` | 50 | Pending |
| `prism-rust/src/minecraft/models.rs` | 467 | Pending |
| `prism-rust/src/minecraft/profiler.rs` | 118 | Pending |
| `prism-rust/src/minecraft/server_lookup.rs` | 163 | Pending |
| `prism-rust/src/minecraft/server_ping.rs` | 201 | Pending |
| `prism-rust/src/minecraft/tests.rs` | 1702 | Pending |
| `prism-rust/src/platform/atlauncher.rs` | 918 | Pending |
| `prism-rust/src/platform/curseforge.rs` | 1873 | Pending |
| `prism-rust/src/platform/ftb_legacy.rs` | 696 | Pending |
| `prism-rust/src/platform/ftb.rs` | 565 | Pending |
| `prism-rust/src/platform/mod_meta.rs` | 298 | Pending |
| `prism-rust/src/platform/mod.rs` | 226 | Pending |
| `prism-rust/src/platform/modrinth.rs` | 1747 | Pending |
| `prism-rust/src/platform/technic.rs` | 689 | Pending |
| `prism-rust/src/services/imgur.rs` | 231 | Pending |
| `prism-rust/src/services/mclogs.rs` | 252 | Pending |
| `prism-rust/src/services/meta.rs` | 365 | Pending |
| `prism-rust/src/services/mod.rs` | 5 | Pending |
| `prism-rust/src/services/news.rs` | 336 | Pending |
| `prism-rust/src/services/updater.rs` | 746 | Pending |
| `prism-rust/src/skins/list.rs` | 437 | Pending |
| `prism-rust/src/skins/local_server.rs` | 759 | Pending |
| `prism-rust/src/skins/mod.rs` | 4 | Pending |
| `prism-rust/src/skins/model.rs` | 515 | Pending |
| `prism-rust/src/skins/requests.rs` | 598 | Pending |
| `prism-rust/src/system/archive_input.rs` | 581 | Pending |
| `prism-rust/src/system/auth.rs` | 431 | Pending |
| `prism-rust/src/system/commandline.rs` | 480 | Pending |
| `prism-rust/src/system/filesystem.rs` | 42 | Pending |
| `prism-rust/src/system/http.rs` | 774 | Pending |
| `prism-rust/src/system/local_peer.rs` | 713 | Pending |
| `prism-rust/src/system/macos_menu.rs` | 188 | Pending |
| `prism-rust/src/system/mod.rs` | 10 | Pending |
| `prism-rust/src/system/self_update.rs` | 562 | Pending |
| `prism-rust/src/system/shortcut.rs` | 633 | Pending |
| `prism-rust/src/ui/appearance_preview.rs` | 107 | Pending |
| `prism-rust/src/ui/artwork.rs` | 512 | Pending |
| `prism-rust/src/ui/atl_browser.rs` | 355 | Pending |
| `prism-rust/src/ui/atl_install.rs` | 441 | Pending |
| `prism-rust/src/ui/browser_ui.rs` | 520 | Pending |
| `prism-rust/src/ui/custom_commands.rs` | 147 | Pending |
| `prism-rust/src/ui/custom_icons.rs` | 372 | Pending |
| `prism-rust/src/ui/dialogs.rs` | 1685 | Pending |
| `prism-rust/src/ui/flame_browser.rs` | 664 | Pending |
| `prism-rust/src/ui/flame_install.rs` | 283 | Pending |
| `prism-rust/src/ui/ftb_app.rs` | 301 | Pending |
| `prism-rust/src/ui/ftb_browser.rs` | 270 | Pending |
| `prism-rust/src/ui/ftb_legacy.rs` | 879 | Pending |
| `prism-rust/src/ui/helper_tests.rs` | 407 | Pending |
| `prism-rust/src/ui/icon_picker.rs` | 550 | Pending |
| `prism-rust/src/ui/icon_theme.rs` | 215 | Pending |
| `prism-rust/src/ui/instance_editor.rs` | 1464 | Pending |
| `prism-rust/src/ui/instance_editor/log.rs` | 797 | Pending |
| `prism-rust/src/ui/instance_editor/notes.rs` | 55 | Pending |
| `prism-rust/src/ui/instance_editor/other_logs.rs` | 483 | Pending |
| `prism-rust/src/ui/instance_editor/resources.rs` | 2772 | Pending |
| `prism-rust/src/ui/instance_editor/screenshots.rs` | 968 | Pending |
| `prism-rust/src/ui/instance_editor/servers.rs` | 749 | Pending |
| `prism-rust/src/ui/instance_editor/settings.rs` | 1578 | Pending |
| `prism-rust/src/ui/instance_editor/version.rs` | 1887 | Pending |
| `prism-rust/src/ui/instance_editor/worlds.rs` | 1164 | Pending |
| `prism-rust/src/ui/instance_icons.rs` | 366 | Pending |
| `prism-rust/src/ui/instance_java.rs` | 90 | Pending |
| `prism-rust/src/ui/java_discovery.rs` | 562 | Pending |
| `prism-rust/src/ui/managed_pack.rs` | 710 | Pending |
| `prism-rust/src/ui/message_box.rs` | 1827 | Pending |
| `prism-rust/src/ui/mod.rs` | 4773 | Pending |
| `prism-rust/src/ui/modpack_browser.rs` | 670 | Pending |
| `prism-rust/src/ui/modpack_install.rs` | 1838 | Pending |
| `prism-rust/src/ui/new_instance_dialog.rs` | 1595 | Pending |
| `prism-rust/src/ui/pack_export.rs` | 996 | Pending |
| `prism-rust/src/ui/preferences.rs` | 915 | Pending |
| `prism-rust/src/ui/project_item.rs` | 340 | Pending |
| `prism-rust/src/ui/resource_browser.rs` | 3948 | Pending |
| `prism-rust/src/ui/rich_text/mod.rs` | 285 | Pending |
| `prism-rust/src/ui/rich_text/parser.rs` | 1384 | Pending |
| `prism-rust/src/ui/rich_text/renderer.rs` | 411 | Pending |
| `prism-rust/src/ui/rich_text/tests.rs` | 462 | Pending |
| `prism-rust/src/ui/screenshot.rs` | 234 | Pending |
| `prism-rust/src/ui/settings_dialog.rs` | 2438 | Pending |
| `prism-rust/src/ui/setup_wizard.rs` | 1257 | Pending |
| `prism-rust/src/ui/shell_tests.rs` | 5562 | Pending |
| `prism-rust/src/ui/shortcut_dialog.rs` | 608 | Pending |
| `prism-rust/src/ui/skin_dialog.rs` | 1165 | Pending |
| `prism-rust/src/ui/skin_preview.rs` | 706 | Pending |
| `prism-rust/src/ui/state.rs` | 472 | Pending |
| `prism-rust/src/ui/technic_browser.rs` | 531 | Pending |
| `prism-rust/src/ui/update_dialog.rs` | 611 | Pending |
| `prism-rust/src/ui/widgets.rs` | 2564 | Pending |
| `prism-rust/src/worlds/mod.rs` | 1100 | Pending |
| `prism-rust/src/worlds/nbt.rs` | 336 | Pending |
| `prism-rust/UPSTREAM-NOTICES.md` | 428 | Pending |
