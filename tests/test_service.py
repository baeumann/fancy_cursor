"""Tests for the shared, in-process runtime state (no second HTTP server)."""
from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from rubber_ring.profiles import ProfileStore
from rubber_ring.service import RuntimeState


class ServiceRuntimeTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.runtime = RuntimeState(ProfileStore(Path(self.tmp.name) / "profiles.json"))

    def tearDown(self):
        self.runtime.close()
        self.tmp.cleanup()

    def test_health_snapshot_and_source_owned_events(self):
        result = self.runtime.events.submit({
            "source_id": "test-addon", "event": "test", "priority": "high",
            "layers": {"toast": True}, "duration": 2,
        })
        self.assertEqual(result["status"], "active")
        state = self.runtime.snapshot()
        self.assertEqual(state["events"]["active"][0]["source_id"], "test-addon")
        self.runtime.events.clear_source("test-addon")
        self.assertEqual(self.runtime.snapshot()["events"]["active"], [])

    def test_position_updates_and_monitor_profile_selection(self):
        self.runtime.profiles.update({
            "profile_id": "left-4k", "settings": {
                "monitor": {"x": -3840, "y": 0, "width": 3840, "height": 2160},
                "output": {"width": 3840, "height": 2160},
            }, "activate": False,
        })
        self.runtime.set_position({"x": -2000, "y": 400, "buttons": ["left"]})
        state = self.runtime.snapshot()
        self.assertEqual(state["profile"]["monitor"]["x"], -3840)
        self.assertEqual(state["position"]["x"], -2000)
        self.assertEqual(state["position"]["buttons"], ["left"])

    def test_browser_source_heartbeat_is_age_limited(self):
        self.assertFalse(self.runtime.browser_source_active())
        with self.runtime.lock:
            self.runtime.metrics["browser_source_last_seen"] = __import__("time").time()
        self.assertTrue(self.runtime.browser_source_active())

    def test_diagnostics_reports_single_shared_runtime(self):
        diagnostics = self.runtime.diagnostics()
        self.assertEqual(diagnostics["status"], "ok")
        self.assertEqual(diagnostics["api"], "healthy")
        self.assertEqual(diagnostics["active_notifications"], 0)

    def test_stopped_integrations_are_not_reported_as_connected(self):
        with self.runtime.lock:
            self.runtime.integrations["obs-companion"] = {"status": "stopped"}
            self.runtime.integrations["scheduler"] = {"status": "connected"}
        self.assertEqual(self.runtime.diagnostics()["connected_integrations"], ["scheduler"])


if __name__ == "__main__":
    unittest.main()
