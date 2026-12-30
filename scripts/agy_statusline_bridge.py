#!/usr/bin/env python3
"""Optional Antigravity CLI statusLine bridge for Find Familiar.

Configure in ~/.gemini/antigravity-cli/settings.json:
{
  "statusLine": {
    "type": "command",
    "command": "python3 /path/to/scripts/agy_statusline_bridge.py",
    "stack_with_default": true
  }
}

Reads the official Antigravity CLI statusLine JSON payload from stdin, strips
private fields (such as account email and transcript paths), and atomically
writes a compact state snapshot for Find Familiar's `agy_cli_bridge` provider.
"""

from __future__ import annotations

import json
import os
import sys
import time
from pathlib import Path


def default_state_path() -> Path:
    override = os.environ.get("FIND_FAMILIAR_AGY_CLI_STATE", "").strip()
    if override:
        return Path(override).expanduser()
    if sys.platform == "win32":
        base = Path(os.environ.get("APPDATA") or (Path.home() / "AppData" / "Roaming"))
    elif sys.platform == "darwin":
        base = Path.home() / "Library" / "Application Support"
    else:
        base = Path(os.environ.get("XDG_CONFIG_HOME") or (Path.home() / ".config"))
    return base / "find-familiar" / "agy-cli-state.json"


def sanitize_payload(raw: dict) -> dict:
    model = raw.get("model") if isinstance(raw.get("model"), dict) else None
    ctx = raw.get("context_window") if isinstance(raw.get("context_window"), dict) else None
    quota = raw.get("quota") if isinstance(raw.get("quota"), dict) else {}
    return {
        "schemaVersion": 1,
        "updatedAtMs": int(time.time() * 1000),
        "conversationId": raw.get("conversation_id") or raw.get("session_id") or "",
        "planTier": raw.get("plan_tier") or "",
        "agentState": raw.get("agent_state") or "unknown",
        "model": {
            "id": model.get("id") if model else None,
            "displayName": model.get("display_name") if model else None,
            "effort": model.get("effort") if model else None,
        }
        if model
        else None,
        "contextWindow": {
            "usedPercentage": ctx.get("used_percentage"),
            "remainingPercentage": ctx.get("remaining_percentage"),
            "contextWindowSize": ctx.get("context_window_size"),
        }
        if ctx
        else None,
        "quota": quota,
    }


def main() -> int:
    try:
        text = sys.stdin.read()
        if not text.strip():
            return 0
        payload = json.loads(text)
        if not isinstance(payload, dict):
            return 0
        sanitized = sanitize_payload(payload)
        dest = default_state_path()
        dest.parent.mkdir(parents=True, exist_ok=True)
        tmp = dest.with_suffix(f".json.{os.getpid()}.tmp")
        tmp.write_text(json.dumps(sanitized, ensure_ascii=False), encoding="utf-8")
        os.replace(tmp, dest)
    except Exception:
        # Never fail or block the CLI status line.
        return 0
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
