# Find Familiar Development Guide

**Find Familiar** is a cross-platform (macOS + Windows) transparent desktop pet and local AI quota/token companion built with **Tauri v2** and a UI-agnostic Rust core crate (`crates/familiar-core`).

## Architecture

- `crates/familiar-core`: UI-agnostic Rust engine owning normalized telemetry models (`models.rs`), preferences (`config.rs`), character pack loading (`pack.rs`), pure emotion/turn-end state machine (`state_machine.rs`), pluggable `QuotaProvider` adapters (`quota/`), and strictly read-only `UsageSource` adapters (`usage/`).
- `src-tauri`: Tauri v2 desktop shell, background polling loop, system tray / macOS menu bar controller, lazy secondary window management (creating telemetry card, heatmap, and settings windows on demand and destroying them on close), IPC commands, and OS window-tracking helpers (`platform/windows.rs`, `platform/macos.rs`).
- `src/`: Lightweight TypeScript + Vite multi-window frontend (`pet`, `card`, `heatmap`, `settings`) with zero heavy framework runtime and instant `English` / `简体中文` UI switching.
- `assets/packs/dragon-default/`: Default character pack (MIT-licensed dragon sprites, cursors, and WAV sounds; see `THIRD_PARTY_NOTICES.md`).

## Core Invariants

- **Strictly read-only external storage**: Never write to, mutate, or hold long-lived read locks on `~/.agent-usage-dock/usage.db`, `~/.gemini/antigravity/`, `~/.cursor-usage-monitor/usage.json`, or legacy JSON usage stores.
- **SQLite WAL safety**: Bundled SQLite must satisfy `>= 3.51.3` (WAL-reset safe) and open external databases with `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`, releasing connections promptly after snapshot reads.
- **Zero-double-count aggregation**: Canonical record IDs (`antigravity:<cid>:<stepIndex>`, `cursor:<ts>:<sha256_10>`) prevent duplicate counting when overlapping sources (e.g., `usage.db` + live `agy` transcripts, or `usage.db` + `cursor-usage-monitor/usage.json`) are enabled simultaneously.
- **Lazy secondary WebViews**: Only the pet floating window remains resident at idle; secondary windows are created on demand and destroyed on close to keep WebView memory low.
- **Pure public open-source hygiene**: Keep all code, comments, documentation, filenames, and commit messages strictly in English. Never commit personal machine paths, account credentials, or private company data.
- **Git workflow**: Default ongoing development targets the `develop` branch (or short-lived feature/fix branches off `develop`); `main` is reserved for verified releases merged from `develop` and tagged `vX.Y.Z`. Stage named paths, review diffs, and use a single-line Conventional Commits subject (`type[(scope)][!]: description`, no body or trailers). Push only with explicit user authorization.

## Common Commands

```sh
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
npm run check
npm test
npm run build
npm run tauri dev -- -- -- --demo
```
