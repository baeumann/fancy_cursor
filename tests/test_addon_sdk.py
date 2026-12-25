from __future__ import annotations

import json
import os
import unittest
from unittest.mock import patch

from rubber_ring import addon_sdk


class _Response:
    def __init__(self, value: dict):
        self.value = value
    def __enter__(self): return self
    def __exit__(self, *_args): return False
    def read(self): return json.dumps(self.value).encode("utf-8")


class AddonSdkTests(unittest.TestCase):
    def test_registration_posts_runtime_manifest_with_manager_token(self):
        captured = {}
        def fake_urlopen(request, timeout=0):
            captured["url"] = request.full_url
            captured["headers"] = dict(request.header_items())
            captured["body"] = json.loads(request.data.decode("utf-8"))
            captured["timeout"] = timeout
            return _Response({"registered": True, "schema_revision": 1})

        with patch.dict(os.environ, {
            "RUBBER_RING_ADDON_ID": "demo-addon",
            "RUBBER_RING_ADDON_REGISTRATION_TOKEN": "test-token",
            "RUBBER_RING_BASE_URL": "http://127.0.0.1:8765",
        }, clear=False), patch.object(addon_sdk, "urlopen", side_effect=fake_urlopen), \
             patch.object(addon_sdk, "_start_heartbeat") as start_heartbeat:
            registered = addon_sdk.register_addon({"name": "Demo", "settings": [], "actions": []})
        start_heartbeat.assert_called_once_with("http://127.0.0.1:8765", "demo-addon", "test-token")
        self.assertTrue(registered)
        self.assertEqual(captured["url"], "http://127.0.0.1:8765/v1/addons/register")
        self.assertEqual(captured["body"]["addon_id"], "demo-addon")
        self.assertEqual(captured["body"]["manifest"]["name"], "Demo")
        self.assertEqual(captured["headers"]["X-rubber-ring-addon-token"], "test-token")

    def test_heartbeat_uses_the_same_manager_token(self):
        captured = {}
        def fake_urlopen(request, timeout=0):
            captured["url"] = request.full_url
            captured["headers"] = dict(request.header_items())
            captured["body"] = json.loads(request.data.decode("utf-8"))
            return _Response({"ok": True})
        with patch.object(addon_sdk, "urlopen", side_effect=fake_urlopen):
            self.assertTrue(addon_sdk._send_heartbeat("http://127.0.0.1:8765", "demo-addon", "token"))
        self.assertEqual(captured["url"], "http://127.0.0.1:8765/v1/addons/heartbeat")
        self.assertEqual(captured["body"]["addon_id"], "demo-addon")
        self.assertEqual(captured["headers"]["X-rubber-ring-addon-token"], "token")

    def test_manual_launch_without_manager_token_skips_registration(self):
        with patch.dict(os.environ, {
            "RUBBER_RING_ADDON_ID": "demo-addon",
            "RUBBER_RING_ADDON_REGISTRATION_TOKEN": "",
        }, clear=False), patch.object(addon_sdk, "urlopen") as urlopen:
            self.assertFalse(addon_sdk.register_addon({"name": "Demo", "settings": [], "actions": []}))
        urlopen.assert_not_called()


if __name__ == "__main__":
    unittest.main()
