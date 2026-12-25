"""Tests for the Reminder Scheduler add-on (it owns reminders; the platform only shows toasts)."""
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

    def test_due_reminders_fire_once_per_minute_and_respect_repeat(self):
        from datetime import datetime
        rows = [
            {"title": "Daily", "time": "08:30", "repeat": "daily", "enabled": True},
            {"title": "Weekdays", "time": "08:30", "repeat": "weekdays", "enabled": True},
            {"title": "Once today", "time": "08:30", "repeat": "once", "date": "2026-12-25", "enabled": True},
            {"title": "Once other day", "time": "08:30", "repeat": "once", "date": "2026-12-26", "enabled": True},
            {"title": "Off", "time": "08:30", "repeat": "daily", "enabled": False},
            {"title": "Other time", "time": "09:00", "repeat": "daily", "enabled": True},
            {"title": "", "time": "08:30", "repeat": "daily", "enabled": True},
        ]
        fired = {}
        friday = datetime(2026, 12, 25, 8, 30, 10)  # a Friday
        titles = [row["title"] for row in scheduler.due_reminders(rows, friday, fired)]
        self.assertEqual(titles, ["Daily", "Weekdays", "Once today"])
        self.assertEqual(scheduler.due_reminders(rows, friday.replace(second=50), fired), [])
        saturday = datetime(2026, 12, 26, 8, 30, 0)
        titles = [row["title"] for row in scheduler.due_reminders(rows, saturday, fired)]
        self.assertEqual(titles, ["Daily", "Once other day"])

    def test_finished_one_time_reminder_is_switched_off_in_the_settings(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "config.json"
            once = {"title": "Call", "time": "10:00", "repeat": "once", "date": "2026-12-25", "enabled": True}
            daily = {"title": "Water", "time": "10:00", "repeat": "daily", "enabled": True}
            path.write_text(json.dumps({"reminders": [once, daily]}), encoding="utf-8")
            scheduler.switch_off_finished(path, [once, daily])
            rows = json.loads(path.read_text(encoding="utf-8"))["reminders"]
            self.assertFalse(rows[0]["enabled"])
            self.assertTrue(rows[1]["enabled"])

    def test_old_built_in_reminders_are_taken_over_once(self):
        with tempfile.TemporaryDirectory() as tmp:
            legacy = Path(tmp) / "alerts.json"
            legacy.write_text(json.dumps([
                {"id": "a", "title": "Stretch", "time": "11:00", "repeat": "weekdays", "enabled": True},
                {"id": "b", "title": "Done", "time": "12:00", "repeat": "once", "date": "2026-01-01", "completed": True},
                {"title": " "},
            ]), encoding="utf-8")
            config = Path(tmp) / "config.json"
            self.assertEqual(scheduler.import_legacy_reminders(config, legacy), 2)
            rows = scheduler.load_config(config)["reminders"]
            self.assertEqual([row["title"] for row in rows], ["Stretch", "Done"])
            self.assertTrue(rows[0]["enabled"])
            self.assertFalse(rows[1]["enabled"])
            self.assertFalse(legacy.exists())
            self.assertEqual(scheduler.import_legacy_reminders(config, legacy), 0)

    def test_manifest_is_accepted_by_the_platform(self):
        from rubber_ring.addons import AddonHost
        with tempfile.TemporaryDirectory() as tmp:
            host = AddonHost(Path(tmp) / "addons", Path(tmp) / "config", "http://127.0.0.1:1")
            host.connect_external(scheduler.ADDON_ID, scheduler.ADDON_MANIFEST)
            addon = host.list_addons()["addons"][0]
            self.assertEqual(addon["id"], "scheduler")
            self.assertEqual(addon["settings"][0]["type"], "list")

    def test_reminder_is_shown_through_the_platform_toast_route(self):
        from datetime import datetime
        calls = []
        def fake_request(api_url, route, payload=None, timeout=2.0):
            calls.append((route, payload))
            return {"ok": True}
        row = {"title": "Eat", "time": "12:00", "sound": "chime"}
        with patch.object(scheduler, "request_json", side_effect=fake_request):
            self.assertTrue(scheduler.fire("http://x", row, datetime(2026, 12, 25, 12, 0)))
        self.assertEqual(calls, [("/v1/toast", {"title": "Eat", "label": "REMINDER", "time": "12:00", "sound": "chime"})])


class SchedulerAsARealProgram(unittest.TestCase):
    """The scheduler started by hand: it shows up in the panel, fires a due reminder and closes with Rubber Ring."""

    def test_end_to_end(self):
        import os
        import subprocess
        import sys
        import time
        from datetime import datetime
        sys.path.insert(0, str(ROOT / "tests"))
        from support_server import PlatformServer
        server = PlatformServer().start()
        config = Path(server.tmp.name) / "scheduler.json"
        now = datetime.now()
        config.write_text(json.dumps({"reminders": [
            {"title": "Stand up", "time": now.strftime("%H:%M"), "repeat": "daily", "enabled": True, "sound": "none"}],
            "poll_interval": 0.25}), encoding="utf-8")
        env = {k: v for k, v in os.environ.items() if not k.startswith("RUBBER_RING_")}
        env["PYTHONPATH"] = str(ROOT)
        process = subprocess.Popen([sys.executable, str(ROOT / "scheduler_addon.py"), "--api-url", server.url,
                                    "--config", str(config), "--log-file", str(Path(server.tmp.name) / "s.log")],
                                   env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline and not (server.addon("scheduler") and server.toasts):
                time.sleep(0.1)
            item = server.addon("scheduler")
            self.assertEqual((item["connection"], item["origin"]), ("http", "connection"))
            self.assertEqual(server.toasts[0]["title"], "Stand up")
            self.assertEqual(server.toasts[0]["label"], "REMINDER")
            server.host.close()                                  # Rubber Ring quits
            self.assertEqual(process.wait(timeout=15), 0)         # ... and the add-on has closed itself
        finally:
            if process.poll() is None:
                process.kill()
            server.close()


if __name__ == "__main__":
    unittest.main()
