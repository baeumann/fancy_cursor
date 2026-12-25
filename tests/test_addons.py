"""Tests for filesystem-discovered add-ons and their live UI registrations."""
from __future__ import annotations

import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from rubber_ring.addons import AddonHost


class AddonHostTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.addon_folder = self.root / "addons" / "demo-addon"
        self.addon_folder.mkdir(parents=True)
        self.binary = self.addon_folder / "DemoAddon.exe"
        self.binary.write_bytes(b"not-a-real-executable-test-fixture")
        self._runnable_patch = patch.object(AddonHost, "_is_runnable_binary", staticmethod(lambda path: path.suffix.lower() == ".exe"))
        self._runnable_patch.start()
        self.host = AddonHost(self.root, self.root / "user", "http://127.0.0.1:8765")

    def tearDown(self):
        self.host.close()
        self._runnable_patch.stop()
        self.tmp.cleanup()

    def schema(self):
        return {
            "name": "Demo Add-on",
            "description": "Controls contributed by the add-on process.",
            "settings": [
                {"key": "host", "label": "Host", "type": "text", "default": "localhost"},
                {"key": "port", "label": "Port", "type": "number", "default": 1234, "min": 1, "max": 65535},
                {"key": "password", "label": "Password", "type": "password", "default": "", "secret": True},
                {"key": "enabled", "label": "Enabled", "type": "checkbox", "default": True},
                {"key": "rules", "label": "Rules", "type": "json", "default": {}},
            ],
            "actions": [{"id": "setup", "label": "Setup", "args": ["--setup"]}],
        }

    def registration_context(self):
        _command, env, _cwd = self.host._command("demo-addon")
        return env

    def register_demo(self):
        env = self.registration_context()
        self.host.register_runtime("demo-addon", env["RUBBER_RING_ADDON_REGISTRATION_TOKEN"], self.schema())
        return env

    def test_only_filesystem_entries_are_discovered_and_have_no_controls_yet(self):
        result = self.host.list_addons()
        self.assertEqual(len(result["addons"]), 1)
        addon = result["addons"][0]
        self.assertEqual(addon["id"], "demo-addon")
        self.assertEqual(addon["name"], "Demo Add-on")
        self.assertTrue(addon["launchable"])
        self.assertFalse(addon["registered"])
        self.assertEqual(addon["settings"], [])
        self.assertEqual(addon["actions"], [])
        self.assertEqual(result["folder"], str(self.root / "addons"))

    def test_no_manifest_or_builtin_catalogue_is_required(self):
        self.host.refresh_discovery()
        self.assertEqual([x["id"] for x in self.host.list_addons()["addons"]], ["demo-addon"])
        # A supplied legacy manifest is deliberately ignored.
        manager = AddonHost(self.root, self.root / "other-user", "http://127.0.0.1:8765", self.root / "does-not-exist.json")
        try:
            self.assertEqual([x["id"] for x in manager.list_addons()["addons"]], ["demo-addon"])
        finally:
            manager.close()

    def test_addon_contributes_its_own_controls_when_it_registers(self):
        env = self.register_demo()
        addon = self.host.list_addons()["addons"][0]
        self.assertTrue(addon["registered"])
        self.assertEqual(addon["name"], "Demo Add-on")
        self.assertEqual({field["key"] for field in addon["settings"]}, {"host", "port", "password", "enabled", "rules"})
        self.assertEqual(addon["actions"][0]["id"], "setup")
        self.assertEqual(addon["config"]["host"], "localhost")
        self.host.heartbeat("demo-addon", env["RUBBER_RING_ADDON_REGISTRATION_TOKEN"])

    def test_runtime_registration_rejects_wrong_token(self):
        self.registration_context()
        with self.assertRaises(PermissionError):
            self.host.register_runtime("demo-addon", "wrong-token", self.schema())

    def test_controls_are_removed_when_heartbeat_expires(self):
        self.register_demo()
        self.host._last_heartbeat["demo-addon"] -= 20
        addon = self.host.list_addons()["addons"][0]
        self.assertFalse(addon["registered"])
        self.assertEqual(addon["settings"], [])
        self.assertEqual(addon["actions"], [])
        # The file row remains, allowing the user to start it again.
        self.assertTrue(addon["launchable"])

    def test_controls_are_removed_when_binary_disappears(self):
        self.register_demo()
        self.binary.unlink()
        result = self.host.list_addons()
        self.assertEqual(result["addons"], [])
        self.assertNotIn("demo-addon", self.host._registration_tokens)

    def test_nested_package_files_stay_grouped_under_the_addon_folder(self):
        nested = self.addon_folder / "lib" / "nested"
        nested.mkdir(parents=True)
        helper = nested / "helper.dll"
        helper.write_bytes(b"nested helper")
        result = self.host.list_addons()["addons"]
        self.assertEqual(len(result), 1)
        self.assertEqual(result[0]["id"], "demo-addon")
        self.assertIn("demo-addon/lib/nested/helper.dll", result[0]["files"])

    def test_native_dll_is_detected_as_a_package_file_not_mistaken_for_an_exe(self):
        self.binary.unlink()
        dll = self.addon_folder / "renderer.dll"
        dll.write_bytes(b"native-module-fixture")
        result = self.host.list_addons()["addons"]
        self.assertEqual(len(result), 1)
        self.assertFalse(result[0]["launchable"])
        self.assertEqual(result[0]["native_modules"], ["renderer.dll"])

    def test_files_in_same_addon_folder_are_grouped_as_one_addon(self):
        (self.addon_folder / "helper.dll").write_bytes(b"helper")
        result = self.host.list_addons()["addons"]
        self.assertEqual(len(result), 1)
        self.assertEqual(set(result[0]["files"]), {"demo-addon/DemoAddon.exe", "demo-addon/helper.dll"})

    def test_secret_is_preserved_if_blank_and_redacted_from_panel(self):
        self.register_demo()
        public = self.host.save_config("demo-addon", {"settings": {"password": "hidden-secret", "host": "127.0.0.1"}})
        self.assertEqual(public["host"], "127.0.0.1")
        self.assertEqual(public["password"], "")
        self.assertTrue(public["password_set"])
        public = self.host.save_config("demo-addon", {"settings": {"password": ""}})
        stored = json.loads((self.root / "user" / "demo-addon.json").read_text(encoding="utf-8"))
        self.assertEqual(stored["password"], "hidden-secret")
        self.assertTrue(public["password_set"])

    def test_secret_is_redacted_after_registration_controls_disappear(self):
        self.register_demo()
        self.host.save_config("demo-addon", {"settings": {"password": "hidden-secret"}})
        self.host._deactivate_runtime("demo-addon")
        public = self.host.list_addons()["addons"][0]["config"]
        self.assertEqual(public["password"], "")
        self.assertTrue(public["password_set"])

    def test_numeric_setting_is_validated(self):
        self.register_demo()
        with self.assertRaisesRegex(ValueError, "between 1 and 65535"):
            self.host.save_config("demo-addon", {"settings": {"port": 70000}})

    def test_json_setting_requires_valid_object(self):
        self.register_demo()
        with self.assertRaisesRegex(ValueError, "valid JSON"):
            self.host.save_config("demo-addon", {"settings": {"rules": "{oops"}})
        with self.assertRaisesRegex(ValueError, "JSON object"):
            self.host.save_config("demo-addon", {"settings": {"rules": "[]"}})
        saved = self.host.save_config("demo-addon", {"settings": {"rules": {"stream_started": {"priority": "high"}}}})
        self.assertEqual(saved["rules"]["stream_started"]["priority"], "high")

    def test_restart_of_base_app_does_not_restore_stale_ui_but_keeps_config(self):
        self.register_demo()
        self.host.save_config("demo-addon", {"settings": {"enabled": False}})
        self.host.close()
        next_host = AddonHost(self.root, self.root / "user", "http://127.0.0.1:8765")
        next_host._is_runnable_binary = lambda path: path.suffix.lower() == ".exe"
        try:
            addon = next_host.list_addons()["addons"][0]
            self.assertFalse(addon["registered"])
            self.assertEqual(addon["settings"], [])
            self.assertEqual(addon["config"]["enabled"], False)
        finally:
            next_host.close()

    def test_addon_process_command_receives_base_api_registration_token_and_config(self):
        command, env, cwd = self.host._command("demo-addon")
        self.assertEqual(command[0], str(self.binary.resolve()))
        self.assertIn("--api-url", command)
        self.assertIn("--config", command)
        self.assertEqual(env["RUBBER_RING_BASE_URL"], "http://127.0.0.1:8765")
        self.assertEqual(env["RUBBER_RING_ADDON_ID"], "demo-addon")
        self.assertTrue(env["RUBBER_RING_ADDON_REGISTRATION_TOKEN"])
        self.assertEqual(cwd, self.addon_folder)

    def test_action_is_declared_by_the_addon_and_executes_with_arguments(self):
        self.register_demo()
        with patch.object(self.host, "_command", return_value=( ["demo", "--setup"], {}, self.root)) as command, \
             patch("rubber_ring.addons.subprocess.run") as run:
            run.return_value.returncode = 0
            run.return_value.stdout = "source added"
            result = self.host.run_action("demo-addon", "setup")
        self.assertTrue(result["ok"])
        self.assertIn("source added", result["output"])
        self.assertEqual(command.call_args.args, ("demo-addon", ["--setup"]))
        run.assert_called_once()


if __name__ == "__main__":
    unittest.main()
