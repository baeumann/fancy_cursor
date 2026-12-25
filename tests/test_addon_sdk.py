"""Add-ons talking to a real loopback platform server: started by Rubber Ring, or connected over HTTP."""
from __future__ import annotations

import json
import os
import sys
import time
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, os.path.dirname(__file__))
from support_server import PlatformServer, free_port  # noqa: E402

from rubber_ring import addon_sdk, addons  # noqa: E402

MANIFEST = {
    "name": "Demo Add-on", "description": "Contributed by the add-on itself.",
    "settings": [
        {"key": "host", "label": "Host", "type": "text", "default": "localhost"},
        {"key": "password", "label": "Password", "type": "password", "default": "", "secret": True},
    ],
    "actions": [{"id": "ping", "label": "Ping", "args": ["--ping"]}],
}


ENDED = []   # every time an add-on would have ended its own program (never really exits the test run)


def setUpModule():
    addon_sdk._terminate_program = lambda *args, **kwargs: ENDED.append("ended")


def wait_for(condition, timeout=8.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = condition()
        if value:
            return value
        time.sleep(0.05)
    return condition()


class ConnectOverHttp(unittest.TestCase):
    def setUp(self):
        self.server = PlatformServer().start()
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

    def test_a_running_program_appears_in_the_panel_and_leaves_with_it(self):
        self.assertIsNone(self.server.addon("demo"))
        connection = self.connect()
        self.assertTrue(connection.wait_connected(5))
        item = self.server.addon("demo")
        self.assertEqual((item["name"], item["registered"], item["connection"], item["origin"]),
                         ("Demo Add-on", True, "http", "connection"))
        self.assertTrue(item["running"])
        self.assertFalse(item["launchable"])
        self.assertEqual([f["key"] for f in item["settings"]], ["host", "password"])
        self.assertEqual(item["files"], [])
        connection.close()
        self.assertIsNone(wait_for(lambda: self.server.addon("demo") is None or None) and self.server.addon("demo"))
        self.assertIsNone(self.server.addon("demo"))

    def test_saved_settings_reach_the_program_with_secrets_but_never_the_browser(self):
        received = []
        connection = self.connect(on_config=received.append)
        self.assertTrue(connection.wait_connected(5))
        status, body = self.server.post("/addons/demo/config", {"settings": {"host": "obs.local", "password": "hunter2"}})
        self.assertEqual(status, 200)
        self.assertTrue(body["config"]["_sent_to_addon"])
        self.assertEqual(body["config"]["password"], "")                    # redacted for the browser
        self.assertTrue(body["config"]["password_set"])
        self.assertTrue(wait_for(lambda: received))
        self.assertEqual((received[-1]["host"], received[-1]["password"]), ("obs.local", "hunter2"))
        self.assertEqual(connection.config["host"], "obs.local")
        self.assertNotIn("hunter2", json.dumps(self.server.get("/addons")))

    def test_a_button_in_the_panel_runs_the_programs_handler_and_shows_its_answer(self):
        calls = []

        def handler(action, args):
            calls.append((action, args))
            if args == ["--fail"]:
                raise RuntimeError("not today")
            return "pong"

        connection = self.connect(on_action=handler)
        self.assertTrue(connection.wait_connected(5))
        status, body = self.server.post("/addons/demo/actions/ping")
        self.assertEqual((status, body["output"]), (200, "pong"))
        self.assertEqual(calls, [("ping", ["--ping"])])
        self.server.host._descriptor("demo")["actions"][0]["args"] = ["--fail"]
        status, body = self.server.post("/addons/demo/actions/ping")
        self.assertEqual(status, 400)
        self.assertIn("not today", body["error"])

    def test_disconnect_in_the_panel_removes_it_and_the_program_stays_away(self):
        connection = self.connect()
        self.assertTrue(connection.wait_connected(5))
        status, body = self.server.post("/addons/demo/stop")
        self.assertEqual(status, 200)
        self.assertIsNone(self.server.addon("demo"))
        self.assertTrue(wait_for(lambda: not connection.connected.is_set()))
        time.sleep(0.4)
        self.assertIsNone(self.server.addon("demo"))                        # it does not sneak back in

    def test_a_program_that_stops_answering_disappears(self):
        with patch.object(addons, "CONNECTION_TIMEOUT_SECONDS", 0.4):
            connection = self.connect()
            self.assertTrue(connection.wait_connected(5))
            connection._stop.set()                                           # stop polling without saying goodbye
            self.assertTrue(wait_for(lambda: self.server.addon("demo") is None, 12))

    def test_a_second_program_cannot_take_over_a_live_id(self):
        connection = self.connect()
        self.assertTrue(connection.wait_connected(5))
        status, body = self.server.post("/v1/addons/connect", {"addon_id": "demo", "manifest": {"name": "Impostor"}})
        self.assertEqual(status, 409)
        self.assertEqual(self.server.addon("demo")["name"], "Demo Add-on")

    def test_it_reconnects_after_rubber_ring_forgets_it(self):
        connection = self.connect()
        self.assertTrue(connection.wait_connected(5))
        first = connection.token
        with self.server.host._lock:
            self.server.host._deactivate_runtime("demo")                     # like a base app restart
        self.assertTrue(wait_for(lambda: self.server.addon("demo") is not None and connection.token not in ("", first), 15))

    def test_it_connects_as_soon_as_rubber_ring_starts(self):
        port = free_port()
        late = PlatformServer(port=port)
        try:
            with patch.dict(os.environ, {"RUBBER_RING_ADDON_REGISTRATION_TOKEN": "", "RUBBER_RING_ADDON_ID": ""}), \
                    patch.object(addon_sdk, "RECONNECT_DELAY_SECONDS", 0.2):
                connection = addon_sdk.connect_addon(MANIFEST, api_url=late.url, addon_id="demo")
                self.connections.append(connection)
                time.sleep(0.5)
                self.assertFalse(connection.connected.is_set())
                late.start()
                self.assertTrue(connection.wait_connected(8))
                self.assertEqual(late.addon("demo")["connection"], "http")
        finally:
            late.close()

    def test_a_program_in_the_folder_shows_its_file_and_the_connection_together(self):
        folder = Path(self.server.root) / "addons" / "demo"
        folder.mkdir(parents=True)
        (folder / "Demo.exe").write_bytes(b"x")
        with patch.object(addons.AddonHost, "_is_runnable_binary", staticmethod(lambda path: path.suffix == ".exe")):
            item = self.server.addon("demo")
            self.assertEqual((item["origin"], item["launchable"], item["registered"]), ("folder", True, False))
            connection = self.connect()
            self.assertTrue(connection.wait_connected(5))
            item = self.server.addon("demo")
            self.assertEqual((item["origin"], item["launchable"], item["connection"], item["files"]),
                             ("folder", False, "http", ["demo/Demo.exe"]))
            status, body = self.server.post("/addons/demo/start")
            self.assertEqual(status, 400)
            connection.close()
            wait_for(lambda: not self.server.addon("demo")["registered"])
            item = self.server.addon("demo")
            self.assertEqual((item["registered"], item["launchable"], item["settings"]), (False, True, []))

    def test_the_plain_protocol_works_without_the_sdk(self):
        status, body = self.server.post("/v1/addons/connect", {"addon_id": "curl-demo", "manifest": MANIFEST})
        self.assertEqual(status, 200)
        token = body["token"]
        self.assertEqual(body["config"]["host"], "localhost")

        from urllib.error import HTTPError
        from urllib.request import Request, urlopen
        def call(method, path, payload=None, header=token):
            data = json.dumps(payload).encode() if payload is not None else None
            request = Request(self.server.url + path, data=data, method=method,
                              headers={"Content-Type": "application/json", "X-Rubber-Ring-Addon-Token": header})
            try:
                with urlopen(request, timeout=15) as response:
                    return response.status, json.loads(response.read())
            except HTTPError as error:
                return error.code, json.loads(error.read())

        self.assertEqual(call("GET", "/v1/addons/curl-demo/poll?wait=0")[1]["messages"], [])
        self.assertEqual(call("GET", "/v1/addons/curl-demo/poll?wait=0", header="wrong")[0], 403)
        self.assertEqual(call("GET", "/v1/addons/nobody/poll?wait=0")[0], 410)
        self.assertEqual(call("GET", "/v1/addons/curl-demo/config")[1]["config"]["host"], "localhost")
        self.server.post("/addons/curl-demo/config", {"settings": {"host": "elsewhere"}})
        message = call("GET", "/v1/addons/curl-demo/poll?wait=5")[1]["messages"][0]
        self.assertEqual((message["type"], message["config"]["host"]), ("config", "elsewhere"))

        import threading
        answer = {}
        threading.Thread(target=lambda: answer.update(zip(("status", "body"), self.server.post("/addons/curl-demo/actions/ping"))), daemon=True).start()
        action = call("GET", "/v1/addons/curl-demo/poll?wait=5")[1]["messages"][0]
        self.assertEqual((action["type"], action["action"]), ("action", "ping"))
        self.assertEqual(call("POST", "/v1/addons/curl-demo/results", {"request_id": action["request_id"], "ok": True, "output": "done"})[0], 200)
        self.assertTrue(wait_for(lambda: answer))
        self.assertEqual((answer["status"], answer["body"]["output"]), (200, "done"))
        self.assertEqual(call("POST", "/v1/addons/curl-demo/disconnect", {})[0], 200)
        self.assertIsNone(self.server.addon("curl-demo"))

    def test_a_bad_id_or_schema_is_refused(self):
        self.assertEqual(self.server.post("/v1/addons/connect", {"addon_id": "Bad ID", "manifest": MANIFEST})[0], 400)
        self.assertEqual(self.server.post("/v1/addons/connect", {"addon_id": "ok", "manifest": "nope"})[0], 400)


class ClosingTogetherWithRubberRing(unittest.TestCase):
    def setUp(self):
        ENDED.clear()
        self.server = PlatformServer().start()

    def tearDown(self):
        addon_sdk._close_all()
        self.server.close()

    def hand_started(self, **options):
        with patch.dict(os.environ, {"RUBBER_RING_ADDON_REGISTRATION_TOKEN": "", "RUBBER_RING_ADDON_ID": ""}):
            return addon_sdk.connect_addon(MANIFEST, api_url=self.server.url, addon_id="demo", **options)

    def test_a_hand_started_add_on_is_told_to_close_when_rubber_ring_quits(self):
        calls = []
        connection = self.hand_started(on_shutdown=lambda: calls.append("stop"))
        self.assertTrue(connection.wait_connected(5))
        started = time.monotonic()
        self.server.host.close()
        self.assertLess(time.monotonic() - started, 1.5)       # it heard the message, no need to wait the grace time
        self.assertTrue(wait_for(lambda: calls == ["stop"]))
        self.assertIsNone(self.server.addon("demo"))

    def test_without_a_handler_the_program_is_ended_like_ctrl_c(self):
        connection = self.hand_started()
        self.assertTrue(connection.wait_connected(5))
        self.server.host.close()
        self.assertTrue(wait_for(lambda: ENDED))

    def test_an_add_on_between_two_polls_still_hears_it(self):
        connection = self.hand_started(on_shutdown=lambda: ENDED.append("handler"))
        self.assertTrue(connection.wait_connected(5))
        with patch.object(addon_sdk, "POLL_WAIT_SECONDS", 0.1):
            self.server.host.close(grace=3.0)
        self.assertTrue(wait_for(lambda: "handler" in ENDED))

    def test_losing_rubber_ring_without_a_goodbye_ends_the_add_on_too(self):
        connection = self.hand_started(on_shutdown=lambda: ENDED.append("lost"))
        self.assertTrue(connection.wait_connected(5))
        with patch.object(addon_sdk, "BASE_GONE_SECONDS", 0.6), patch.object(addon_sdk, "RECONNECT_DELAY_SECONDS", 0.1):
            self.server.stop()                                  # crashed: no shutdown message
            self.assertTrue(wait_for(lambda: "lost" in ENDED, 15))

    def test_a_service_can_choose_to_outlive_rubber_ring(self):
        connection = self.hand_started(on_shutdown=lambda: ENDED.append("lost"), exit_with_base=False)
        self.assertTrue(connection.wait_connected(5))
        with patch.object(addon_sdk, "BASE_GONE_SECONDS", 0.3), patch.object(addon_sdk, "RECONNECT_DELAY_SECONDS", 0.1):
            self.server.stop()
            time.sleep(1.5)
        self.assertEqual(ENDED, [])

    def test_an_add_on_waiting_for_a_late_rubber_ring_does_not_give_up(self):
        port = free_port()
        late = PlatformServer(port=port)
        with patch.object(addon_sdk, "BASE_GONE_SECONDS", 0.3), patch.object(addon_sdk, "RECONNECT_DELAY_SECONDS", 0.1), \
                patch.dict(os.environ, {"RUBBER_RING_ADDON_REGISTRATION_TOKEN": "", "RUBBER_RING_ADDON_ID": ""}):
            connection = addon_sdk.connect_addon(MANIFEST, api_url=late.url, addon_id="demo", on_shutdown=lambda: ENDED.append("gave up"))
            try:
                time.sleep(1.0)
                self.assertEqual(ENDED, [])
            finally:
                connection.close()
                late.close()

    def test_a_launched_add_on_ends_when_the_heartbeat_stops_for_good(self):
        folder = Path(self.server.root) / "addons" / "demo"
        folder.mkdir(parents=True)
        (folder / "Demo.exe").write_bytes(b"x")
        with patch.object(addons.AddonHost, "_is_runnable_binary", staticmethod(lambda path: path.suffix == ".exe")):
            self.server.addon("demo")
            _command, env, _cwd = self.server.host._command("demo")
            self.assertEqual(env["RUBBER_RING_PARENT_PID"], str(os.getpid()))
            with patch.dict(os.environ, {k: env[k] for k in env if k.startswith("RUBBER_RING_")}), \
                    patch.object(addon_sdk, "HEARTBEAT_INTERVAL_SECONDS", 0.1), patch.object(addon_sdk, "BASE_GONE_SECONDS", 0.5):
                connection = addon_sdk.connect_addon(MANIFEST, api_url=self.server.url, on_shutdown=lambda: ENDED.append("orphan"))
                self.assertTrue(connection.wait_connected(5))
                self.server.stop()
                self.assertTrue(wait_for(lambda: "orphan" in ENDED, 10))


@unittest.skipIf(os.name == "nt", "uses a POSIX shell script as the fake add-on")
class LaunchedProgramsEndWithRubberRing(unittest.TestCase):
    def test_closing_rubber_ring_ends_the_programs_it_launched(self):
        server = PlatformServer().start()
        folder = Path(server.root) / "addons" / "sleeper"
        folder.mkdir(parents=True)
        script = folder / "Sleeper.bin"
        script.write_text("#!/bin/sh\nexec sleep 60\n", encoding="utf-8")
        script.chmod(0o755)
        try:
            with patch.object(addons.AddonHost, "_is_runnable_binary", staticmethod(lambda path: path.name == "Sleeper.bin")):
                server.addon("sleeper")
                self.assertIn(server.post("/addons/sleeper/start")[0], (200, 202))
                process = server.host._processes["sleeper"]
                self.assertIsNone(process.poll())
                server.host.close()
                self.assertIsNotNone(process.poll())
        finally:
            server.close()


class StartedByRubberRing(unittest.TestCase):
    def test_a_launched_add_on_registers_with_its_token_and_keeps_its_controls_alive(self):
        server = PlatformServer().start()
        folder = Path(server.root) / "addons" / "demo"
        folder.mkdir(parents=True)
        (folder / "Demo.exe").write_bytes(b"x")
        try:
            with patch.object(addons.AddonHost, "_is_runnable_binary", staticmethod(lambda path: path.suffix == ".exe")):
                server.addon("demo")
                _command, env, _cwd = server.host._command("demo")
                with patch.dict(os.environ, {k: env[k] for k in env if k.startswith("RUBBER_RING_")}), \
                        patch.object(addon_sdk, "HEARTBEAT_INTERVAL_SECONDS", 0.1):
                    connection = addon_sdk.connect_addon(MANIFEST, api_url=server.url)
                try:
                    self.assertEqual(connection.mode, "process")
                    self.assertTrue(connection.wait_connected(5))
                    self.assertEqual(server.addon("demo")["connection"], "process")
                    first = server.host._last_heartbeat["demo"]
                    self.assertTrue(wait_for(lambda: server.host._last_heartbeat["demo"] > first))
                finally:
                    connection.close()
        finally:
            server.close()

    def test_register_addon_still_reports_whether_the_controls_are_in_the_panel(self):
        server = PlatformServer().start()
        try:
            with patch.dict(os.environ, {"RUBBER_RING_ADDON_REGISTRATION_TOKEN": "", "RUBBER_RING_ADDON_ID": ""}):
                self.assertTrue(addon_sdk.register_addon(MANIFEST, api_url=server.url, addon_id="legacy"))
            self.assertEqual(server.addon("legacy")["connection"], "http")
        finally:
            addon_sdk._close_all()
            server.close()

    def test_default_config_path_follows_the_panels_folder(self):
        server = PlatformServer().start()
        try:
            with patch.dict(os.environ, {"RUBBER_RING_ADDON_CONFIG": ""}):
                path = addon_sdk.default_config_path("demo", "fallback.json", server.url)
            self.assertEqual(path, Path(server.host.config_dir) / "demo.json")
            with patch.dict(os.environ, {"RUBBER_RING_ADDON_CONFIG": ""}):
                self.assertEqual(addon_sdk.default_config_path("demo", "fallback.json", "http://127.0.0.1:9"), Path("fallback.json"))
        finally:
            server.close()


if __name__ == "__main__":
    unittest.main()
