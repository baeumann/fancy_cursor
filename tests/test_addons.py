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

    def register_demo(self):
        _command, env, _cwd = self.manager._command("demo-addon")
        schema = {
            "name": "Demo Add-on", "description": "A test add-on",
            "settings": [
                {"key": "host", "label": "Host", "type": "text", "default": "localhost"},
                {"key": "port", "label": "Port", "type": "number", "default": 1234, "min": 1, "max": 65535},
                {"key": "password", "label": "Password", "type": "password", "default": "", "secret": True},
                {"key": "enabled", "label": "Enabled", "type": "checkbox", "default": True},
                {"key": "rules", "label": "Rules", "type": "json", "default": {}},
            ],
            "actions": [{"id": "setup", "label": "Setup", "args": ["--setup"]}],
        }
        self.manager.register_runtime("demo-addon", env["RUBBER_RING_ADDON_REGISTRATION_TOKEN"], schema)

    def test_manifest_catalogue_does_not_show_controls_before_addon_connects(self):
        response = self.manager.list_addons()
        addon = response["addons"][0]
        self.assertEqual(addon["id"], "demo-addon")
        self.assertEqual(addon["settings"], [])
        self.assertEqual(addon["actions"], [])
        self.assertFalse(addon["registered"])
        self.assertFalse(addon["running"])

    def test_addons_contribute_controls_only_after_runtime_registration(self):
        manager = AddonManager(ROOT, self.root / "manifest-user", "http://127.0.0.1:8765", ROOT / "addons" / "manifest.json")
        try:
            initial = {item["id"]: item for item in manager.list_addons()["addons"]}
            self.assertEqual(initial["obs-companion"]["settings"], [])
            self.assertFalse(initial["obs-companion"]["registered"])
            _command, env, _cwd = manager._command("obs-companion")
            obs_ui = {"name": "OBS Studio Companion", "description": "OBS integration", "settings": [
                {"key": "notify_streaming", "label": "Streaming notifications", "type": "checkbox", "default": True},
                {"key": "event_styles", "label": "Event styles", "type": "json", "default": {}},
            ], "actions": [{"id": "add-source", "label": "Add cursor source", "args": ["--add-source"]}]}
            manager.register_runtime("obs-companion", env["RUBBER_RING_ADDON_REGISTRATION_TOKEN"], obs_ui)
            _command, env, _cwd = manager._command("scheduler")
            from scheduler_addon import ADDON_MANIFEST as SCHEDULER_UI
            manager.register_runtime("scheduler", env["RUBBER_RING_ADDON_REGISTRATION_TOKEN"], SCHEDULER_UI)
            addons = {item["id"]: item for item in manager.list_addons()["addons"]}
            self.assertIn("notify_streaming", [field["key"] for field in addons["obs-companion"]["settings"]])
            self.assertIn("event_styles", [field["key"] for field in addons["obs-companion"]["settings"]])
            self.assertEqual(addons["obs-companion"]["actions"][0]["id"], "add-source")
            scheduler = addons["scheduler"]
            self.assertTrue(scheduler["config"]["auto_start"])
            self.assertEqual(scheduler["settings"][0]["key"], "poll_interval")
            self.assertTrue(scheduler["registered"])
        finally:
            manager.close()

    def test_runtime_registration_rejects_wrong_token(self):
        _command, env, _cwd = self.manager._command("demo-addon")
        with self.assertRaises(PermissionError):
            self.manager.register_runtime("demo-addon", "wrong-token", {"name": "Injected", "settings": [], "actions": []})

    def test_runtime_controls_do_not_survive_base_app_restart_but_config_does(self):
        _command, env, _cwd = self.manager._command("demo-addon")
        schema = {"name": "Demo Controls", "description": "Runtime controls", "settings": [
            {"key": "enabled", "label": "Enabled", "type": "checkbox", "default": True}
        ], "actions": []}
        self.manager.register_runtime("demo-addon", env["RUBBER_RING_ADDON_REGISTRATION_TOKEN"], schema)
        self.manager.save_config("demo-addon", {"settings": {"enabled": False}})
        self.manager.close()
        next_manager = AddonManager(self.root, self.root / "user", "http://127.0.0.1:8765", self.manifest)
        try:
            addon = next_manager.list_addons()["addons"][0]
            self.assertFalse(addon["registered"])
            self.assertEqual(addon["settings"], [])
            self.assertEqual(addon["name"], "Demo Add-on")
            self.assertTrue(addon["config"]["enabled"] is False)
        finally:
            next_manager.close()

    def test_controls_are_removed_when_heartbeat_expires(self):
        _command, env, _cwd = self.manager._command("demo-addon")
        schema = {"name": "Live Demo", "description": "Live", "settings": [
            {"key": "enabled", "label": "Enabled", "type": "checkbox", "default": True}
        ], "actions": [{"id": "refresh", "label": "Refresh", "args": []}]}
        token = env["RUBBER_RING_ADDON_REGISTRATION_TOKEN"]
        self.manager.register_runtime("demo-addon", token, schema)
        active = self.manager.list_addons()["addons"][0]
        self.assertTrue(active["registered"])
        self.assertEqual(len(active["settings"]), 1)
        self.manager._last_heartbeat["demo-addon"] -= 20
        inactive = self.manager.list_addons()["addons"][0]
        self.assertFalse(inactive["registered"])
        self.assertEqual(inactive["settings"], [])
        self.assertEqual(inactive["actions"], [])
        self.assertEqual(inactive["name"], "Demo Add-on")

    def test_stopped_addon_loses_dynamic_controls_immediately(self):
        _command, env, _cwd = self.manager._command("demo-addon")
        schema = {"name": "Live Demo", "description": "Live", "settings": [
            {"key": "enabled", "label": "Enabled", "type": "checkbox", "default": True}
        ], "actions": []}
        token = env["RUBBER_RING_ADDON_REGISTRATION_TOKEN"]
        self.manager.register_runtime("demo-addon", token, schema)
        self.manager.stop("demo-addon")
        addon = self.manager.list_addons()["addons"][0]
        self.assertFalse(addon["registered"])
        self.assertEqual(addon["settings"], [])

    def test_secret_is_preserved_if_blank_and_redacted_from_panel(self):
        self.register_demo()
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

    def test_secret_is_redacted_even_after_runtime_controls_disappear(self):
        _command, env, _cwd = self.manager._command("demo-addon")
        schema = {"name": "Demo", "description": "", "settings": [
            {"key": "password", "label": "Password", "type": "password", "default": "", "secret": True}
        ], "actions": []}
        self.manager.register_runtime("demo-addon", env["RUBBER_RING_ADDON_REGISTRATION_TOKEN"], schema)
        self.manager.save_config("demo-addon", {"settings": {"password": "hidden-value"}})
        self.manager._deactivate_runtime("demo-addon")
        public = self.manager.list_addons()["addons"][0]["config"]
        self.assertEqual(public["password"], "")
        self.assertTrue(public["password_set"])

    def test_numeric_setting_is_validated(self):
        self.register_demo()
        with self.assertRaisesRegex(ValueError, "between 1 and 65535"):
            self.manager.save_config("demo-addon", {"settings": {"port": 70000}})

    def test_json_setting_requires_an_object(self):
        self.register_demo()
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
        self.register_demo()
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
