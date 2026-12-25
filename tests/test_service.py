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

    def test_overlay_layer_snapshot_is_deep_copied_for_obs_source(self):
        layers = {
            "ring": {"visible": True, "text": "RUBBER", "nodes": [{"x": 12.5, "y": -3.0}]},
            "pixel_map": {"visible": True, "nodes": [{"x": 40, "y": 8, "color": "#FF00AA"}]},
            "particles": [{"x": 1, "y": 2, "opacity": 0.5}],
        }
        self.runtime.set_overlay_layers(layers)
        layers["ring"]["nodes"][0]["x"] = 999
        snapshot = self.runtime.snapshot()
        self.assertEqual(snapshot["overlay_layers"]["ring"]["nodes"][0]["x"], 12.5)
        snapshot["overlay_layers"]["pixel_map"]["nodes"].clear()
        self.assertEqual(len(self.runtime.snapshot()["overlay_layers"]["pixel_map"]["nodes"]), 1)

    def test_overlay_layer_payload_is_bounded(self):
        with self.assertRaisesRegex(ValueError, "512 KiB"):
            self.runtime.set_overlay_layers({"message": "x" * (513 * 1024)})

    def test_stopped_integrations_are_not_reported_as_connected(self):
        with self.runtime.lock:
            self.runtime.integrations["obs-companion"] = {"status": "stopped"}
            self.runtime.integrations["scheduler"] = {"status": "connected"}
        self.assertEqual(self.runtime.diagnostics()["connected_integrations"], ["scheduler"])


if __name__ == "__main__":
    unittest.main()
