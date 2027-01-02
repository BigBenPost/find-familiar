# Changelog

All notable changes to **Find Familiar** are documented here.

## 0.1.0 — 2026-12-30

### Added
- **Cross-platform desktop familiar (Tauri v2 + Rust)**: Always-on-top transparent familiar with a 16-expression mood engine, breathing/sleep/thinking/celebrate/quota-alert animations, poke/pat interactions, four offline sound themes (`dragon`, `boing`, `nya`, `duck`), and instant **English / 简体中文** UI switching.
- **Pluggable quota providers**: Antigravity local RPC (`RetrieveUserQuotaSummary`), Antigravity CLI `statusLine` bridge (`scripts/agy_statusline_bridge.py`), zero-config `agy usage --json` CLI fallback, read-only `cursor-usage-monitor` JSON, offline monthly token/USD budgets, and custom JSON/command providers.
- **Strictly read-only token telemetry**: WAL-reset-safe bundled SQLite snapshots of `~/.agent-usage-dock/usage.db`, live Antigravity transcript tailing, and JSON usage ledgers with canonical-ID deduplication.
- **Lazy secondary windows**: Compact Telemetry Card, 18-week daily token heatmap (`7d`/`14d`/`30d` summaries & per-agent filtering), and 3-tab Settings window (`General`, `Pack & Lines`, `Sources`), created on demand and destroyed on close.
- **Placement & customization**: Free drag with 24px magnetic corner snapping, strict 4-corner snapping, Follow Host Window mode (`Antigravity`, `Cursor`, `Code`, or custom processes), custom character packs (`pack.json`), per-slot expression overrides, and custom dialogue templates.
