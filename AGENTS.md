# Repository Guidelines: Prism Launcher (Rust)

## Project Overview
This repository contains **Prism Launcher (Rust)**, an independent, pure Rust implementation of the Prism Launcher Minecraft instance manager.

- Ground truth upstream C++/Qt source code is located in `PrismLauncher/`.
- The Rust application is located at the repository root.
- UI is built with `eframe` and `egui`.
- Follow strict 1:1 visual and functional parity with Prism Launcher.

## Development Commands
- `cargo check`
- `cargo test`
- Windows bundle: `powershell -ExecutionPolicy Bypass -File .\scripts\bundle-windows.ps1`
- macOS bundle: `bash ./scripts/bundle-macos.sh`
