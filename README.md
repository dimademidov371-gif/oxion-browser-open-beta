# Oxion Browser (`v0.2.0-beta.1`)

Experimental desktop web browser for Windows 11 built with Rust (`tao` + `wry`) and a custom Web-based HUD UI.

> **Status:** Open beta (`v0.2.0-beta.1`). Expect rough edges, UI tweaks, and ongoing changes before `v0.3.0`.

## What's New in `v0.2.0-beta.1`
- **Cyber HUD Interface:** Updated `ui/index.html` and `ui/theme.css` with monospace accents, grid framing, corner brackets, and dynamic theme tokens (`--accent`, `--accent-2`, `--radius`).
- **Live Intro Style Sync:** Fixed `intro_style` synchronization (`cyber_scan`, `pulse_core`, `grid_boot`, `zen_fade`) and animation toggling (`ui_animations`).
- **Smoother Boot & Shutdown Sequences:** Adjusted intro stage timings and lightweight outro transitions to reduce startup/exit hitches.
- **Spaces & Sidebar Workflow:** Workspaces, split-view toggle, sidebar collapse mode, and shield/adblock status indicators.

## Download & Run (Windows 11)
1. Go to **Releases** and download the latest `oxion-v0.2.0-beta.1-win64.zip` archive.
2. Extract all files into a dedicated folder (avoid running directly from inside a zip preview).
3. Launch `oxion.exe`.

## Building from Source
Prerequisites:
- Rust toolchain (`cargo`, `rustc`)
- Microsoft Edge WebView2 Runtime (standard on up-to-date Windows 11)

powershell:
cargo check

cargo build --release

The release binary is produced at target\release\oxion.exe.

Roadmap

v0.2.x: Stability fixes for WebView2 lifecycle, intro/outro polish, settings persistence.

v0.3.0: Additional aesthetic/calm themes and broader UI customization presets.

Documentation

Russian documentation: README_RU.md
