"""Tests for the standalone reminder worker using the base API only."""
from __future__ import annotations

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("rr_scheduler_addon", ROOT / "scheduler_addon.py")
scheduler = importlib.util.module_from_spec(SPEC)
assert SPEC and SPEC.loader
SPEC.loader.exec_module(scheduler)


class SchedulerAddonTests(unittest.TestCase):
    def test_manual_scheduler_launch_has_visible_console_logging(self):
        import io
        with tempfile.TemporaryDirectory() as tmp:
            handlers = scheduler.create_log_handlers(Path(tmp) / "scheduler.log", io.StringIO())
            self.assertEqual(len(handlers), 2)
            self.assertIsInstance(handlers[0], scheduler.logging.FileHandler)
            self.assertIsInstance(handlers[1], scheduler.logging.StreamHandler)
            for handler in handlers:
                handler.close()

    def test_interval_is_clamped(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "config.json"
            path.write_text(json.dumps({"poll_interval": 100}), encoding="utf-8")
            self.assertEqual(scheduler.load_config(path)["poll_interval"], 10.0)

    def test_scheduler_uses_existing_base_api_health_and_due_routes(self):
        responses = [{"status": "ok"}, {"fired": 2}]
        calls = []
        def fake_request(api_url, route, payload=None, timeout=2.0):
            calls.append((api_url, route, payload))
            return responses.pop(0)
        class FakeStop:
            def __init__(self):
                self._set = False
            def is_set(self):
                return self._set
            def wait(self, _interval):
                self._set = True
                return True
        with patch.object(scheduler, "request_json", side_effect=fake_request), \
             patch.object(scheduler, "STOP", FakeStop()):
            scheduler.run("http://127.0.0.1:8765", {"poll_interval": 0.25})
        self.assertEqual(calls[0][1], "/health")
        self.assertEqual(calls[1], ("http://127.0.0.1:8765", "/alerts/claim-due", {}))


if __name__ == "__main__":
    unittest.main()
