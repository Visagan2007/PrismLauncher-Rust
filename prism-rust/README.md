# Prism Rust

Prism Rust is an unofficial Rust reimplementation of Prism Launcher's desktop
workflow. The reference is the supplied Prism Launcher checkout at
`15125f168cb414384e540d6f6370f4868579145a`. REA 6.9.0 inventoried the source.
The [REA reference report](rea-reference.json) records the inventory, digest
and exclusions. The Qt Designer forms and C++ implementation provide the
reference for layout, labels and data formats.

## Build and run

```sh
cargo run --locked
```

On macOS, build a double-clickable app with `./scripts/bundle-macos.sh`. The
bundle is written to `target/release/bundle/macos/Prism Rust.app`.

The default macOS data directory is
`~/Library/Application Support/PrismRust`. Use
`cargo run --locked -- --data-dir /path/to/launcher-data` to open another data
directory. The launcher can edit instances in that directory. To try it with
existing Prism data, use a copy or export a Prism ZIP and import it in
**Add Instance → Import**.

## Implemented workflows

- Grouped instance grid, create, copy, rename, change group or icon,
  reversible deletion, Prism ZIP import and export, and Modrinth modpack
  import for Vanilla, Fabric and Quilt.
- Mojang version catalog and verified installation of game files, libraries,
  assets and natives. Launch support for Vanilla, Fabric and Quilt uses an
  installed Java runtime and streams the game console.
- Instance component view, notes, mods, resource packs, shader packs, worlds
  and screenshots. The Version page can add or remove Fabric or Quilt.
- Modrinth mod search and download, including required compatible dependencies.
- Microsoft device sign-in, Minecraft Java entitlement checks and account
  refresh. In **Settings → Accounts**, enter a Microsoft application ID
  approved for third-party Minecraft Java service access. You can also set
  `PRISM_RUST_MICROSOFT_CLIENT_ID`. The app uses its own registration and account store. Choose a Java executable in **Settings → Java** if needed.
  An approved application ID and entitled account are required to test
  authenticated launch.

Full visual and feature parity remains incomplete. The interface uses egui
and separate branding. Outstanding workflows include Forge and NeoForge,
other modpack providers, bundled Java management, translations and updates.

## Verification

```sh
cargo test --locked
cargo test --locked -- --ignored
cargo clippy --all-targets --locked -- -D warnings
```

The ignored tests use public Mojang, Fabric and Quilt services.

## License

GPL-3.0-only. See [LICENSE](LICENSE) and
[UPSTREAM-NOTICES.md](UPSTREAM-NOTICES.md) for attribution, including the
Prism Launcher toolbar artwork from `launcher/resources/pe_colored/scalable`.
Prism Rust is independent of the [Prism Launcher project](https://prismlauncher.org/).
