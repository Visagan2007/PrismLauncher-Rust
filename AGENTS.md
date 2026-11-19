# Repository Guidelines: Prism Launcher (Rust)

## Project Overview
This repository contains **Prism Launcher (Rust)**, an independent, pure Rust implementation of the Prism Launcher Minecraft instance manager.

- Ground truth upstream C++/Qt source code is located in `PrismLauncher/`.
- The Rust application is located in `prism-rust/`.
- UI is built with `eframe` and `egui`.
- Follow strict 1:1 visual and functional parity with Prism Launcher.

## Development Commands
- `cargo check --manifest-path prism-rust/Cargo.toml`
- `cargo test --manifest-path prism-rust/Cargo.toml`
- Windows bundle: `powershell -ExecutionPolicy Bypass -File .\prism-rust\scripts\bundle-windows.ps1`
- macOS bundle: `bash ./prism-rust/scripts/bundle-macos.sh`
