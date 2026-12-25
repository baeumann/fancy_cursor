"""OBS Companion uses the base app API and Browser Source, not another hub."""
from __future__ import annotations

import importlib.util
import sys
import types
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
COMPANION_SCRIPT = ROOT / "obs" / "companion.py"


def load_companion_with_fake_obs(fake_client_factory):
    fake_obs = types.ModuleType("obsws_python")
    fake_obs.ReqClient = fake_client_factory
    fake_obs.EventClient = fake_client_factory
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


class OBSBrowserSourceProvisioningTests(unittest.TestCase):
    def test_creates_transparent_source_using_the_base_apps_single_server(self):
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
                return types.SimpleNamespace(scene_items=[
                    types.SimpleNamespace(source_name="Rubber Ring Cursor", scene_item_id=77),
                    types.SimpleNamespace(source_name="Game Capture", scene_item_id=12),
                ])

            def disconnect(self):
                pass

        module = load_companion_with_fake_obs(FakeClient)
        message = module.add_browser_source({
            "host": "127.0.0.1", "port": 4455, "password": "",
            "api_url": "http://127.0.0.1:8765",
        })
        requests = {name: data for name, data in calls}
        self.assertIn("Added or updated", message)
        self.assertEqual(requests["CreateInput"]["sceneName"], "Gameplay")
        self.assertEqual(requests["CreateInput"]["inputKind"], "browser_source")
        settings = requests["CreateInput"]["inputSettings"]
        self.assertEqual(settings["url"], "http://127.0.0.1:8765/obs/?rr=full-alpha-v3")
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
        module.add_browser_source({"host": "localhost", "port": 4455, "api_url": "http://127.0.0.1:8765"})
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

    def test_obs_client_connection_argument_logs_are_redacted(self):
        module = load_companion_with_fake_obs(lambda **_kwargs: None)
        logger = module.logging.getLogger("obsws_python")
        previous = logger.level
        try:
            logger.setLevel(module.logging.INFO)
            module.configure_obs_client_logging()
            self.assertEqual(logger.level, module.logging.WARNING)
        finally:
            logger.setLevel(previous)

    def test_companion_contributes_full_overlay_action_not_cursor_marker_action(self):
        module = load_companion_with_fake_obs(lambda **_kwargs: None)
        action = module.ADDON_MANIFEST["actions"][0]
        self.assertEqual(action["id"], "add-source")
        self.assertEqual(action["label"], "Add / update full Rubber Ring overlay")
        self.assertIn("animated ring", action["description"].lower())
        self.assertIn("notifications", action["description"].lower())

    def test_companion_default_points_to_base_api_only(self):
        class FakeClient:
            def __init__(self, **kwargs):
                pass
            def get_current_program_scene(self):
                return types.SimpleNamespace(current_program_scene_name="Scene")
            def get_video_settings(self):
                return types.SimpleNamespace(base_width=1920, base_height=1080)
            def get_input_list(self):
                return types.SimpleNamespace(inputs=[])
            def send(self, request, data):
                return types.SimpleNamespace(scene_item_id=1)
            def get_scene_item_list(self, scene_name):
                return types.SimpleNamespace(scene_items=[types.SimpleNamespace(source_name="Rubber Ring Cursor", scene_item_id=1)])
            def disconnect(self):
                pass

        module = load_companion_with_fake_obs(FakeClient)
        self.assertEqual(module.DEFAULTS["api_url"], "http://127.0.0.1:8765")
        self.assertNotIn("event_hub", module.DEFAULTS)

    def test_base_panel_notification_checkboxes_map_to_obs_event_filters(self):
        module = load_companion_with_fake_obs(lambda **kwargs: None)
        config = {
            "enabled": dict(module.DEFAULTS["enabled"]),
            "notify_streaming": False,
            "notify_scene_changes": False,
            "notify_microphone": True,
        }
        module.apply_manifest_settings(config)
        self.assertFalse(config["enabled"]["stream_started"])
        self.assertFalse(config["enabled"]["stream_error"])
        self.assertFalse(config["enabled"]["scene_changed"])
        self.assertTrue(config["enabled"]["mic_muted"])
        self.assertTrue(config["enabled"]["mic_unmuted"])
        self.assertTrue(config["enabled"]["recording_started"])

    def test_companion_keeps_retrying_when_obs_is_unavailable(self):
        def unavailable_client(**_kwargs):
            raise ConnectionError("OBS WebSocket is not listening")

        module = load_companion_with_fake_obs(unavailable_client)
        statuses = []
        module.set_integration = lambda _cfg, status: statuses.append(status)

        class StopAfterFirstRetry:
            def __init__(self):
                self.stopped = False

            def is_set(self):
                return self.stopped

            def wait(self, _seconds):
                self.stopped = True
                return True

        module.run_forever({
            "host": "127.0.0.1", "port": 4455, "password": "", "api_url": "http://127.0.0.1:8765"
        }, StopAfterFirstRetry())

        self.assertEqual(statuses, ["connecting", "reconnecting", "stopped"])

    def test_missing_obs_password_is_reported_as_needs_credentials(self):
        def auth_error_client(**_kwargs):
            raise RuntimeError("authentication enabled but no password provided")

        module = load_companion_with_fake_obs(auth_error_client)
        statuses = []
        module.set_integration = lambda _cfg, status: statuses.append(status)

        class StopAfterFirstRetry:
            def __init__(self):
                self.stopped = False
            def is_set(self):
                return self.stopped
            def wait(self, _seconds):
                self.stopped = True
                return True

        module.run_forever({
            "host": "127.0.0.1", "port": 4455, "password": "", "api_url": "http://127.0.0.1:8765"
        }, StopAfterFirstRetry())
        self.assertEqual(statuses, ["connecting", "needs-credentials", "stopped"])

    def test_missing_obs_dependency_has_a_clear_startup_error(self):
        module = load_companion_with_fake_obs(lambda **_kwargs: None)
        module.obs = None
        module.OBS_IMPORT_ERROR = ModuleNotFoundError("obsws_python")
        with self.assertRaisesRegex(RuntimeError, "OBS WebSocket client could not be loaded"):
            module.require_obsws_python()


if __name__ == "__main__":
    unittest.main()
