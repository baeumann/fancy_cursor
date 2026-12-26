"""A program that connects over HTTP is shown only after the user allowed it (once per add-on id)."""
from __future__ import annotations

import os
import sys
import time
import unittest
from unittest.mock import patch

sys.path.insert(0, os.path.dirname(__file__))
from support_server import PlatformServer  # noqa: E402

from rubber_ring import addon_sdk  # noqa: E402

MANIFEST = {"name": "Demo", "description": "secret description",
            "settings": [{"key": "host", "label": "Host", "type": "text", "default": "x"}],
            "actions": [{"id": "ping", "label": "Ping", "args": ["--ping"]}]}


def wait_for(condition, timeout=8.0):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        value = condition()
        if value:
            return value
        time.sleep(0.05)
    return condition()


class ApprovalTests(unittest.TestCase):
    def setUp(self):
        self.server = PlatformServer(require_approval=True).start()
        self.connections = []

    def tearDown(self):
        for connection in self.connections:
            connection.close()
        self.server.close()

    def connect(self, **options):
        with patch.dict(os.environ, {"RUBBER_RING_ADDON_REGISTRATION_TOKEN": "", "RUBBER_RING_ADDON_ID": ""}):
            connection = addon_sdk.connect_addon(MANIFEST, api_url=self.server.url, addon_id="demo", **options)
        self.connections.append(connection)
        return connection

    def test_a_new_program_waits_for_approval_and_shares_nothing(self):
        connection = self.connect()
        self.assertTrue(connection.wait_connected(5))
        item = self.server.addon("demo")
        self.assertEqual((item["approval"], item["registered"], item["connection"]), ("pending", False, "http"))
        self.assertEqual((item["settings"], item["actions"], item["description"]), ([], [], ""))
        self.assertEqual(connection.approval, "pending")
        self.assertEqual(self.server.post("/addons/demo/actions/ping")[0], 403)
        self.assertEqual(self.server.post("/addons/demo/config", {"settings": {"host": "evil"}})[0], 403)

    def test_allow_shows_the_controls_hands_over_the_settings_and_is_remembered(self):
        received = []
        connection = self.connect(on_config=received.append)
        self.assertTrue(connection.wait_connected(5))
        self.assertEqual(self.server.post("/addons/demo/approve")[0], 200)
        self.assertTrue(wait_for(lambda: connection.approval == "approved"))
        self.assertEqual(received[0]["host"], "x")
        item = self.server.addon("demo")
        self.assertEqual((item["approval"], item["registered"], len(item["settings"])), (None, True, 1))
        connection.close()
        wait_for(lambda: self.server.addon("demo") is None)
        # next time it connects straight in, even after Rubber Ring restarted
        from rubber_ring.addons import AddonHost
        again = AddonHost(self.server.root, self.server.host.config_dir, self.server.url)
        self.assertEqual(again.connect_external("demo", MANIFEST)["approval"], "approved")

    def test_deny_disconnects_for_good_until_the_decisions_are_forgotten(self):
        connection = self.connect()
        self.assertTrue(connection.wait_connected(5))
        self.assertEqual(self.server.post("/addons/demo/deny")[0], 200)
        self.assertTrue(wait_for(lambda: self.server.addon("demo") is None))
        status, body = self.server.post("/v1/addons/connect", {"addon_id": "demo", "manifest": MANIFEST})
        self.assertEqual((status, body.get("denied")), (403, True))
        self.assertEqual(self.server.post("/addons/approvals/reset")[0], 200)
        status, body = self.server.post("/v1/addons/connect", {"addon_id": "demo", "manifest": MANIFEST})
        self.assertEqual((status, body["approval"]), (200, "pending"))

    def test_the_sdk_stops_trying_after_a_denial(self):
        self.server.post("/addons/demo/deny")
        connection = self.connect()
        time.sleep(0.6)
        self.assertFalse(connection.connected.is_set())
        self.assertTrue(connection._stop.is_set())

    def test_pending_programs_get_no_secrets_through_the_plain_protocol(self):
        status, body = self.server.post("/v1/addons/connect", {"addon_id": "demo", "manifest": MANIFEST})
        self.assertEqual((status, body["approval"], body["config"]), (200, "pending", {}))

    def test_programs_launched_by_rubber_ring_need_no_approval(self):
        from pathlib import Path
        folder = Path(self.server.root) / "addons" / "demo"
        folder.mkdir(parents=True)
        (folder / "Demo.exe").write_bytes(b"x")
        from rubber_ring import addons
        with patch.object(addons.AddonHost, "_is_runnable_binary", staticmethod(lambda path: path.suffix == ".exe")):
            self.server.addon("demo")
            _command, env, _cwd = self.server.host._command("demo")
            token = env["RUBBER_RING_ADDON_REGISTRATION_TOKEN"]
            from urllib.request import Request, urlopen
            import json
            request = Request(self.server.url + "/v1/addons/register", data=json.dumps({"addon_id": "demo", "manifest": MANIFEST}).encode(),
                              headers={"Content-Type": "application/json", "X-Rubber-Ring-Addon-Token": token}, method="POST")
            with urlopen(request, timeout=5) as response:
                self.assertEqual(response.status, 200)
            self.assertTrue(self.server.addon("demo")["registered"])


if __name__ == "__main__":
    unittest.main()
