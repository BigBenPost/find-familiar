import io
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import agy_statusline_bridge as bridge  # noqa: E402


class TestAgyStatuslineBridge(unittest.TestCase):
    def test_sanitize_drops_private_fields_and_keeps_quota(self) -> None:
        raw = {
            "conversation_id": "conv-123",
            "plan_tier": "Pro",
            "agent_state": "working",
            "account_email": "secret@example.com",
            "transcript_path": "/private/path/transcript.jsonl",
            "model": {"id": "gemini-neon", "display_name": None, "effort": "high"},
            "context_window": {"used_percentage": 42.5, "context_window_size": 1000000},
            "quota": {"gemini-5h": {"remaining_fraction": 0.7}},
        }
        out = bridge.sanitize_payload(raw)
        self.assertEqual(out["conversationId"], "conv-123")
        self.assertEqual(out["planTier"], "Pro")
        self.assertEqual(out["agentState"], "working")
        self.assertEqual(out["model"]["id"], "gemini-neon")
        self.assertIsNone(out["model"]["displayName"])
        self.assertEqual(out["contextWindow"]["usedPercentage"], 42.5)
        self.assertIn("gemini-5h", out["quota"])
        serialized = json.dumps(out)
        self.assertNotIn("secret@example.com", serialized)
        self.assertNotIn("transcript.jsonl", serialized)

    def test_default_state_path_honors_env_override(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            override = str(Path(tmp) / "custom-state.json")
            with mock.patch.dict(os.environ, {"FIND_FAMILIAR_AGY_CLI_STATE": override}):
                self.assertEqual(bridge.default_state_path(), Path(override))

    def test_main_writes_atomically_to_env_path(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "state.json"
            payload = json.dumps(
                {
                    "conversation_id": "conv-xyz",
                    "agent_state": "idle",
                    "quota": {"gemini-5h": {"remaining_fraction": 0.8}},
                }
            )
            with mock.patch.dict(os.environ, {"FIND_FAMILIAR_AGY_CLI_STATE": str(dest)}):
                with mock.patch.object(sys, "stdin", io.StringIO(payload)):
                    rc = bridge.main()
            self.assertEqual(rc, 0)
            self.assertTrue(dest.is_file())
            written = json.loads(dest.read_text(encoding="utf-8"))
            self.assertEqual(written["conversationId"], "conv-xyz")
            self.assertEqual(written["agentState"], "idle")


if __name__ == "__main__":
    unittest.main()
