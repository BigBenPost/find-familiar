<div align="center">

# Find Familiar

**A quiet desktop familiar that keeps watch over your AI agent quotas and local token usage.**

Floats gently on your macOS or Windows desktop, reads local agent logs strictly read-only, and reacts with expressive moods and dialogue as your AI assistants think, finish turns, or approach quota limits.

![Version](https://img.shields.io/badge/Version-0.1.0-5B6EA6?style=flat-square)
![Platform](https://img.shields.io/badge/Platform-macOS%20%7C%20Windows-5B6EA6?style=flat-square)
![Built With](https://img.shields.io/badge/Built%20With-Tauri%20v2%20%2B%20Rust-6E5D9E?style=flat-square)
![Access](https://img.shields.io/badge/Access-Strictly%20Read--Only-3E7C6B?style=flat-square)
![License](https://img.shields.io/badge/License-GPL--3.0--or--later-8C6F9E?style=flat-square)

<br>

<img src="assets/packs/dragon-default/pet.png" width="210" alt="White-Haired Dragon Familiar" />

<br><br>

<table align="center">
  <tr>
    <th align="center">Idle</th>
    <th align="center">Thinking</th>
    <th align="center">Turn Complete</th>
    <th align="center">Low Quota</th>
    <th align="center">Critical</th>
    <th align="center">Sleepy</th>
  </tr>
  <tr>
    <td align="center"><img src="assets/packs/dragon-default/expressions/expression-01.png" width="88" alt="Idle expression" /></td>
    <td align="center"><img src="assets/packs/dragon-default/expressions/expression-06.png" width="88" alt="Thinking expression" /></td>
    <td align="center"><img src="assets/packs/dragon-default/expressions/expression-14.png" width="88" alt="Celebrate expression" /></td>
    <td align="center"><img src="assets/packs/dragon-default/expressions/expression-08.png" width="88" alt="Low quota warning expression" /></td>
    <td align="center"><img src="assets/packs/dragon-default/expressions/expression-05.png" width="88" alt="Critical quota expression" /></td>
    <td align="center"><img src="assets/packs/dragon-default/expressions/expression-09.png" width="88" alt="Sleepy expression" /></td>
  </tr>
</table>

</div>

---

## Why Find Familiar

- **Ambient awareness without context switching** — Keep an eye on remaining quotas, context fill, and active agent state right at the edge of your screen instead of hunting through dashboards or terminal status lines.
- **Expressive on your desk, light on your machine** — Powered by a native Rust core and Tauri v2, only the compact transparent familiar stays resident at idle. Secondary windows open on demand and are destroyed as soon as you close them.
- **Multi-tool visibility, strictly read-only** — Pairs pluggable quota providers with read-only local token readers across Antigravity, Cursor, Claude Code, Codex, OpenCode, and DSH—never modifying your tools' databases or logs.
- **Warm, bilingual, and yours to shape** — Ships with an expressive 16-frame dragon familiar, four offline sound themes, custom dialogue templates, swappable character packs, and instant **English / 简体中文** switching.

---

## Everyday Tour

### Your Desktop Familiar
A borderless, always-on-top companion that responds naturally to your coding rhythm:

- **16-expression mood engine** — Breathes softly at idle, drifts to sleep after 15 minutes away, animates while your agent is thinking or using tools, celebrates finished turns with an optional 10-second turn-cost bubble, and surfaces subtle percentage alerts when remaining quota drops to `40%` (warning) or `15%` (critical).
- **Calm 3-stage click bubble** — Left-click the familiar to cycle cleanly through **Quota & Context Bars → Familiar Dialogue → Collapse**. Hovering pauses auto-hide so you can read at your own pace.
- **Playful details** — Poke the familiar for bounce reactions, pat tracking, and a rapid 3-poke combo easter egg, paired with four built-in offline sound themes (`dragon`, `boing`, `nya`, `duck`) or silent mode.
- **Flexible placement** — Float globally across your desktop with free drag and 24px magnetic corner snap (or enable strict 4-corner snapping), or switch to **Follow Host Window** to stay tucked beside your editor (`Antigravity`, `Cursor`, `Code`, or custom process names) and hide automatically when the window minimizes.

### Telemetry Card & 18-Week Heatmap
Right-click the familiar—or click its system tray / macOS menu bar icon—whenever you want a closer look:

- **Telemetry Card** — A compact glanceable card showing live quota buckets, active session metrics, one-click quota provider switching, and quick toggles for host-window following and launch at login.
- **18-Week Daily Token Heatmap** — A visual calendar of your AI usage rhythm with **7-day**, **14-day**, and **30-day** summaries, active-day and session counts, cache hit rate, and per-agent source filtering.

### Settings & Personalization
A tidy three-tab Settings window keeps customization straightforward:

- **General** — Adjust familiar size, opacity, window mode, free drag vs. corner snapping, the global **Show remaining quota** toggle (switching bubble, status card, alert pill, turn-end delta, and dialogue between remaining and used views), bubble auto-hide delay, sound theme and volume, turn-cost alerts, and UI language (**English** or **简体中文**).
- **Pack & Lines** — Switch character packs, override individual expression slots with your own images, or write custom lines using live placeholders such as `{quota_primary}`, `{tokens_today}`, `{cache_hit}`, and `{model}`.
- **Sources** — Choose a quota provider (or let automatic multi-source merging and fallback handle it), set optional monthly token or USD budgets, pick your daily rollup timezone (`Local`, `UTC`, or `SGT`), and inspect live health across your read-only usage sources.

---

## Supported Quotas & Token Sources

Find Familiar separates **live quota status** from **historical token usage**, so you can mix and match the tools you already use.

### Pluggable Quota Providers

| Provider | What it reads |
| --- | --- |
| **Antigravity Local RPC** | Live quota buckets from an explicitly configured local Antigravity endpoint (`ANTIGRAVITY_LS_ADDRESS` and `ANTIGRAVITY_CSRF_TOKEN`). |
| **Antigravity CLI Bridge** | Live quota, context window fill, and agent state fed from an optional official Antigravity CLI `statusLine` hook ([`scripts/agy_statusline_bridge.py`](scripts/agy_statusline_bridge.py)). |
| **Antigravity CLI (`agy usage`)** | Automatic zero-config fallback polling official `agy usage --json` (async, 60s cache) on Antigravity-only hosts when no higher-priority live provider is active. |
| **Cursor Usage Monitor** | Read-only view of `~/.cursor-usage-monitor/usage.json`, tracking spend limits, included pools, and billing cycle countdowns. |
| **Local Monthly Budget** | Fully offline monthly token or USD budget progress calculated directly from your local usage totals. |
| **Custom Command or JSON** | Point Settings at any local script or JSON file emitting a compact status snapshot—no recompilation required. |

### Read-Only Token Sources

| Source | Coverage |
| --- | --- |
| **`agent-usage-dock` SQLite** | Short-lived read-only WAL snapshots of `~/.agent-usage-dock/usage.db` covering **Antigravity**, **DSH**, **Claude Code**, **Codex**, **OpenCode**, and **Cursor**. |
| **Live Antigravity Sessions** | Incrementally tails active transcripts and session metadata under `~/.gemini/antigravity/` for real-time token and context updates. |
| **JSON Ledgers** | Native read-only support for `cursor-usage-monitor` (`usage.json`) and legacy daily JSON usage stores. |

When multiple sources cover the same agent (for example, `agent-usage-dock` alongside live Antigravity transcripts or Cursor Monitor), canonical record IDs deduplicate overlapping entries automatically so your totals are never double-counted.

---

## Quick Start

### Prerequisites

- **macOS (Apple Silicon or Intel):** Xcode Command Line Tools (`xcode-select --install`), [Node.js 22+](https://nodejs.org/), and [Rustup](https://rustup.rs/).
- **Windows 10 / 11:** [Node.js 22+](https://nodejs.org/), [Rustup](https://rustup.rs/) (`stable-x86_64-pc-windows-msvc`), Microsoft C++ Build Tools (*Desktop development with C++* workload), and Microsoft Edge WebView2 Runtime (pre-installed on Windows 11).

### Try Demo Mode or Build from Source

Clone the repository and launch **Demo Mode** to explore every mood, bubble, card, and heatmap view with synthetic live telemetry (burns zero quota and needs no AI tools configured):

```sh
git clone https://github.com/BigBenPost/find-familiar.git
cd find-familiar
npm ci
npm run tauri dev -- -- -- --demo
```

Run with your real local sources, or build a native release bundle (`.app` / `.dmg` on macOS, `.exe` / `.msi` on Windows):

```sh
# Launch in development mode with live local sources
npm run tauri dev

# Build native release installers
npm run tauri build

# On macOS without Finder Automation permission (e.g. non-interactive shells), build the .app directly
npm run tauri build -- --bundles app
```

<details>
<summary><strong>Optional: Connect the Antigravity CLI <code>statusLine</code> bridge</strong></summary>

To feed live Antigravity CLI quota, context fill, and agent state into Find Familiar, add the bundled bridge script to `~/.gemini/antigravity-cli/settings.json`:

```json
{
  "statusLine": {
    "type": "command",
    "command": "python3 /path/to/find-familiar/scripts/agy_statusline_bridge.py",
    "stack_with_default": true
  }
}
```

The bridge strips private fields (such as account email and transcript paths) before atomically writing a compact status file to your Find Familiar config directory.

</details>

<details>
<summary><strong>Optional: Custom quota provider &amp; character packs</strong></summary>

**Custom quota provider:** In **Settings → Sources**, point the custom JSON path or custom command field at any file or script outputting a `QuotaSnapshot` v1 object (use absolute paths in custom commands because GUI-launched apps receive a minimal `PATH`, and confirm the prompt when saving a shell command).

**Antigravity Local RPC (macOS GUI launch):** Shell profile exports (`~/.zshrc`) are not inherited by Finder or LaunchAgent launches. Either launch from a terminal with `ANTIGRAVITY_LS_ADDRESS` (loopback only: `127.0.0.1`, `::1`, or `localhost`) and `ANTIGRAVITY_CSRF_TOKEN` set, or register them via `launchctl setenv`.

```json
{
  "providerId": "my_provider",
  "providerLabel": "My Quota",
  "planLabel": "Pro",
  "fetchedAtMs": 1798588800000,
  "stale": false,
  "availability": "live",
  "buckets": [
    {
      "id": "5h",
      "label": "5h Quota",
      "remainingPct": 78.5,
      "usedPct": 21.5,
      "unit": "percent",
      "resetText": "5h 0m",
      "status": "ok"
    }
  ],
  "activeModel": "my-model",
  "agentState": "idle",
  "contextUsedPct": 18.2
}
```

**Custom character packs:** Drop a new pack folder with a `pack.json` manifest (see [`assets/packs/dragon-default/pack.json`](assets/packs/dragon-default/pack.json) as a template) into the `packs/` directory inside your Find Familiar config folder, then select it from **Settings → Pack & Lines**. You can also override individual expression slots directly from Settings without creating a full pack.

</details>

---

## Privacy, Storage & Architecture

- **Strictly read-only by design** — Find Familiar never writes to, migrates, or holds long-lived locks on external databases or logs. External SQLite stores are opened read-only (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`) with a WAL-reset-safe bundled SQLite build (`>= 3.51.3`) and released immediately after each snapshot.
- **Local-only preferences** — Zero cloud telemetry or analytics. Only your own preferences are saved locally in `prefs.json` under your OS config directory (`~/Library/Application Support/find-familiar/` on macOS, `%APPDATA%\find-familiar\` on Windows).
- **Clean separation of concerns** — A UI-agnostic Rust core crate (`crates/familiar-core`) handles state transitions, character packs, quota providers, and usage aggregation; `src-tauri` manages the Tauri v2 shell, system tray, lazy secondary windows, and native window tracking; `src` renders the lightweight TypeScript + Vite views.

### Verification Commands

```sh
npm run check
npm test
npm run build
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

---

## Credits & License

- **Default Dragon Familiar Artwork, Cursors & Sounds** — The bundled character pack (`assets/packs/dragon-default/`, including the 16 white-haired dragon familiar expression sprites, pet icons, custom cursors, and offline WAV sound effects) was created by **`bschili`** in [`778262/codex-dragon-pet`](https://github.com/778262/codex-dragon-pet) and is reused under the **MIT License**. See [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) for the full upstream license text.
- **License** — Find Familiar is licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**. See [`LICENSE`](LICENSE).
