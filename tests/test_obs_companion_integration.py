"""Tests for the OBS add-on manager and WebSocket source provisioning."""
from __future__ import annotations

import importlib.util
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest.mock import patch

from rubber_ring.obs_companion import OBSCompanionManager

ROOT = Path(__file__).resolve().parents[1]
COMPANION_SCRIPT = ROOT / "obs" / "companion.py"


def load_companion_with_fake_obs(fake_client_factory):
    fake_obs = types.ModuleType("obsws_python")
    fake_obs.ReqClient = fake_client_factory
    fake_obs.Subs = types.SimpleNamespace(LOW_VOLUME=15)
    old_module = sys.modules.get("obsws_python")
    sys.modules["obsws_python"] = fake_obs
    try:
        spec = importlib.util.spec_from_file_location("rr_obs_companion_under_test", COMPANION_SCRIPT)
        module = importlib.util.module_from_spec(spec)
        assert spec and spec.loader
        spec.loader.exec_module(module)
        return module
    finally:
        if old_module is None:
            sys.modules.pop("obsws_python", None)
        else:
            sys.modules["obsws_python"] = old_module


class OBSCompanionManagerTests(unittest.TestCase):
    def test_password_is_preserved_when_ui_submits_blank_and_never_returned(self):
        with tempfile.TemporaryDirectory() as tmp:
            manager = OBSCompanionManager(Path(tmp) / "obs.json", ROOT)
            manager.save_config({"password": "local-secret", "host": "127.0.0.1"})
            public = manager.save_config({"password": "", "port": 4455})
            stored = manager.load_config()
            self.assertEqual(stored["password"], "local-secret")
            self.assertTrue(public["password_set"])
            self.assertNotIn("password", public)

    def test_rejects_invalid_port(self):
        with tempfile.TemporaryDirectory() as tmp:
            manager = OBSCompanionManager(Path(tmp) / "obs.json", ROOT)
            with self.assertRaisesRegex(ValueError, "between 1 and 65535"):
                manager.save_config({"port": 70000})

    def test_finds_local_non_windows_companion_bin(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            companion_dir = root / "dist" / "obs-companion"
            companion_dir.mkdir(parents=True)
            executable = companion_dir / "RubberRingOBSCompanion.bin"
            executable.write_bytes(b"not-a-real-executable")
            manager = OBSCompanionManager(root / "user" / "obs.json", root)
            with patch("rubber_ring.obs_companion.os.name", "posix"):
                found = manager._companion_executable()
            self.assertEqual(found, executable)

    def test_add_browser_source_uses_companion_one_shot_command(self):
        with tempfile.TemporaryDirectory() as tmp:
            manager = OBSCompanionManager(Path(tmp) / "obs.json", ROOT)
            with patch.object(manager, "_command", return_value=["companion"]), patch(
                "rubber_ring.obs_companion.subprocess.run",
                return_value=subprocess.CompletedProcess(["companion"], 0, stdout="ok"),
            ) as run:
                message = manager.add_browser_source()
            self.assertIn("Rubber Ring Cursor", message)
            self.assertEqual(run.call_args.args[0], ["companion", "--add-source"])


class OBSBrowserSourceProvisioningTests(unittest.TestCase):
    def test_creates_transparent_browser_source_for_active_scene_canvas(self):
        calls = []

        class FakeClient:
            def __init__(self, **kwargs):
                self.kwargs = kwargs

            def get_current_program_scene(self):
                return types.SimpleNamespace(current_program_scene_name="Gameplay")

            def get_video_settings(self):
                return types.SimpleNamespace(base_width=2560, base_height=1440)

            def get_input_list(self):
                return types.SimpleNamespace(inputs=[])

            def send(self, request, data):
                calls.append((request, data))
                return types.SimpleNamespace(scene_item_id=77)

            def get_scene_item_list(self, scene_name):
                self.assert_scene = scene_name
                return types.SimpleNamespace(scene_items=[
                    types.SimpleNamespace(source_name="Rubber Ring Cursor", scene_item_id=77),
                    types.SimpleNamespace(source_name="Game Capture", scene_item_id=12),
                ])

            def disconnect(self):
                pass

        module = load_companion_with_fake_obs(FakeClient)
        message = module.add_browser_source({
            "host": "127.0.0.1", "port": 4455, "password": "", "event_hub": "http://127.0.0.1:8766"
        })
        requests = {name: data for name, data in calls}
        self.assertIn("Added or updated", message)
        self.assertEqual(requests["CreateInput"]["sceneName"], "Gameplay")
        self.assertEqual(requests["CreateInput"]["inputKind"], "browser_source")
        settings = requests["CreateInput"]["inputSettings"]
        self.assertEqual(settings["url"], "http://127.0.0.1:8766/obs/")
        self.assertEqual((settings["width"], settings["height"]), (2560, 1440))
        self.assertIn("SetSceneItemEnabled", requests)
        self.assertEqual(requests["SetSceneItemIndex"]["sceneItemIndex"], 1)
        self.assertNotIn("chroma", str(settings).lower())

    def test_updates_existing_browser_source_without_duplicate_input(self):
        calls = []

        class FakeClient:
            def __init__(self, **kwargs):
                pass

            def get_current_program_scene(self):
                return types.SimpleNamespace(current_program_scene_name="Scene")

            def get_video_settings(self):
                return types.SimpleNamespace(base_width=1920, base_height=1080)

            def get_input_list(self):
                return types.SimpleNamespace(inputs=[
                    types.SimpleNamespace(input_name="Rubber Ring Cursor", input_kind="browser_source")
                ])

            def send(self, request, data):
                calls.append((request, data))
                return types.SimpleNamespace(scene_item_id=8)

            def get_scene_item_list(self, scene_name):
                return types.SimpleNamespace(scene_items=[
                    types.SimpleNamespace(source_name="Rubber Ring Cursor", scene_item_id=8)
                ])

            def disconnect(self):
                pass

        module = load_companion_with_fake_obs(FakeClient)
        module.add_browser_source({"host": "localhost", "port": 4455, "event_hub": "http://127.0.0.1:8766"})
        request_names = [name for name, _ in calls]
        self.assertIn("SetInputSettings", request_names)
        self.assertNotIn("CreateInput", request_names)

    def test_refuses_to_overwrite_a_non_browser_input_with_reserved_name(self):
        class FakeClient:
            def __init__(self, **kwargs):
                pass

            def get_current_program_scene(self):
                return types.SimpleNamespace(current_program_scene_name="Scene")

            def get_video_settings(self):
                return types.SimpleNamespace(base_width=1920, base_height=1080)

            def get_input_list(self):
                return types.SimpleNamespace(inputs=[
                    types.SimpleNamespace(input_name="Rubber Ring Cursor", input_kind="game_capture")
                ])

            def disconnect(self):
                pass

        module = load_companion_with_fake_obs(FakeClient)
        with self.assertRaisesRegex(RuntimeError, "not a Browser Source"):
            module.add_browser_source({"host": "localhost", "port": 4455})


if __name__ == "__main__":
    unittest.main()
