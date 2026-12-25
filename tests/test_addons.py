"""Tests for generic add-on discovery, settings UI schema and lifecycle."""
from __future__ import annotations

import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from rubber_ring.addons import AddonManager

ROOT = Path(__file__).resolve().parents[1]


class AddonManagerTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.manifest = self.root / "manifest.json"
        self.manifest.write_text(json.dumps({"addons": [
            {
                "id": "demo-addon", "name": "Demo Add-on", "description": "A test add-on",
                "binary": "demo/Demo.exe", "binary_unix": "demo/Demo.bin",
                "source": "demo.py", "legacy_folder": "demo", "pass_config": True,
                "auto_start": True, "hide_console": True,
                "settings": [
                    {"key": "host", "label": "Host", "type": "text", "default": "localhost"},
                    {"key": "port", "label": "Port", "type": "number", "default": 1234, "min": 1, "max": 65535},
                    {"key": "password", "label": "Password", "type": "password", "default": "", "secret": True},
                    {"key": "enabled", "label": "Enabled", "type": "checkbox", "default": True},
                    {"key": "rules", "label": "Rules", "type": "json", "default": {}},
                ],
                "actions": [{"id": "setup", "label": "Setup", "args": ["--setup"]}],
            }
        ]}), encoding="utf-8")
        self.source = self.root / "demo.py"
        self.source.write_text("print('demo')\n", encoding="utf-8")
        self.manager = AddonManager(self.root, self.root / "user", "http://127.0.0.1:8765", self.manifest)
        self.manager.source_dir = self.root

    def tearDown(self):
        self.manager.close()
        self.tmp.cleanup()

    def test_settings_schema_is_exposed_to_base_control_panel(self):
        response = self.manager.list_addons()
        addon = response["addons"][0]
        self.assertEqual(addon["id"], "demo-addon")
        self.assertEqual([field["key"] for field in addon["settings"]], ["host", "port", "password", "enabled", "rules"])
        self.assertEqual(addon["config"]["host"], "localhost")
        self.assertFalse(addon["running"])

    def test_real_manifest_contributes_obs_and_scheduler_settings(self):
        manager = AddonManager(ROOT, self.root / "manifest-user", "http://127.0.0.1:8765", ROOT / "addons" / "manifest.json")
        try:
            addons = {item["id"]: item for item in manager.list_addons()["addons"]}
            self.assertIn("notify_streaming", [field["key"] for field in addons["obs-companion"]["settings"]])
            self.assertIn("event_styles", [field["key"] for field in addons["obs-companion"]["settings"]])
            scheduler = addons["scheduler"]
            self.assertTrue(scheduler["config"]["auto_start"])
            self.assertEqual(scheduler["settings"][0]["key"], "poll_interval")
        finally:
            manager.close()

    def test_secret_is_preserved_if_blank_and_redacted_from_panel(self):
        public = self.manager.save_config("demo-addon", {
            "auto_start": False,
            "settings": {"password": "never-return-this", "host": "127.0.0.1"},
        })
        self.assertEqual(public["host"], "127.0.0.1")
        self.assertEqual(public["password"], "")
        self.assertTrue(public["password_set"])
        public = self.manager.save_config("demo-addon", {"settings": {"password": ""}})
        stored = json.loads((self.root / "user" / "demo-addon.json").read_text(encoding="utf-8"))
        self.assertEqual(stored["password"], "never-return-this")
        self.assertTrue(public["password_set"])

    def test_numeric_setting_is_validated(self):
        with self.assertRaisesRegex(ValueError, "between 1 and 65535"):
            self.manager.save_config("demo-addon", {"settings": {"port": 70000}})

    def test_json_setting_requires_an_object(self):
        with self.assertRaisesRegex(ValueError, "valid JSON"):
            self.manager.save_config("demo-addon", {"settings": {"rules": "{oops"}})
        with self.assertRaisesRegex(ValueError, "JSON object"):
            self.manager.save_config("demo-addon", {"settings": {"rules": "[]"}})
        saved = self.manager.save_config("demo-addon", {"settings": {"rules": {"stream_started": {"priority": "high"}}}})
        self.assertEqual(saved["rules"]["stream_started"]["priority"], "high")

    def test_addon_command_uses_the_single_base_api_and_contributed_config(self):
        command, env, cwd = self.manager._command("demo-addon")
        self.assertEqual(command[0:2], [os.sys.executable, str(self.source)])
        self.assertIn("http://127.0.0.1:8765", command)
        self.assertIn("--config", command)
        self.assertEqual(env["RUBBER_RING_BASE_URL"], "http://127.0.0.1:8765")
        self.assertEqual(cwd, self.root)

    def test_auto_start_uses_manifest_default(self):
        with patch.object(self.manager, "start", return_value={"running": True, "pid": 1}) as start:
            results = self.manager.start_auto_enabled()
        start.assert_called_once_with("demo-addon")
        self.assertTrue(results[0]["running"])

    def test_auto_start_skips_optional_addon_when_binary_and_source_are_missing(self):
        self.source.unlink()
        with patch.object(self.manager, "start") as start:
            results = self.manager.start_auto_enabled()
        start.assert_not_called()
        self.assertTrue(results[0]["skipped"])

    def test_action_is_declared_by_manifest_and_receives_setup_argument(self):
        with patch.object(self.manager, "_command", return_value=(["demo", "--setup"], {}, self.root)) as command, \
             patch("rubber_ring.addons.subprocess.run") as run:
            run.return_value.returncode = 0
            run.return_value.stdout = "source added"
            result = self.manager.run_action("demo-addon", "setup")
        self.assertTrue(result["ok"])
        self.assertIn("source added", result["output"])
        self.assertEqual(command.call_args.args, ("demo-addon", ["--setup"]))
        run.assert_called_once()


if __name__ == "__main__":
    unittest.main()
