import json
import tempfile
import threading
import unittest
from http.server import ThreadingHTTPServer
from urllib.request import Request, urlopen
from pathlib import Path
from rubber_ring.service import Handler, RuntimeState
from rubber_ring.profiles import ProfileStore


class ServiceTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        runtime = RuntimeState(ProfileStore(Path(self.tmp.name) / "profiles.json"))
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.runtime = runtime
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.base = f"http://127.0.0.1:{self.server.server_port}"

    def tearDown(self):
        self.server.shutdown(); self.server.server_close(); self.thread.join(timeout=2)
        try: self.server.runtime._udp.close()
        except OSError: pass
        self.tmp.cleanup()

    def request(self, method, path, body=None):
        data = json.dumps(body).encode() if body is not None else None
        req = Request(self.base + path, data=data, method=method,
                      headers={"Content-Type":"application/json"})
        with urlopen(req, timeout=2) as response:
            return response.status, json.loads(response.read() or b"{}")

    def test_health_and_source_owned_events(self):
        status, health = self.request("GET", "/v1/health")
        self.assertEqual(status, 200); self.assertEqual(health["status"], "ok")
        self.request("POST", "/v1/events", {"source_id":"test-addon","event":"test","priority":"high","layers":{"toast":True}})
        _, state = self.request("GET", "/v1/state")
        self.assertEqual(state["events"]["active"][0]["source_id"], "test-addon")
        self.request("DELETE", "/v1/events?source_id=test-addon")
        _, state = self.request("GET", "/v1/state")
        self.assertEqual(state["events"]["active"], [])

    def test_browser_source_and_dashboard_are_served(self):
        with urlopen(self.base + "/obs/", timeout=2) as response:
            html = response.read().decode("utf-8")
            self.assertIn("overlay-script.js", html)
            self.assertIn("overlayFallback", html)
        with urlopen(self.base + "/obs/overlay-script.js", timeout=2) as response:
            script = response.read().decode("utf-8")
            self.assertIn("webgl2", script)
            self.assertIn("gl.drawArrays", script)
        with urlopen(self.base + "/dashboard/", timeout=2) as response:
            self.assertIn("Control Panel", response.read().decode("utf-8"))

    def test_position_can_select_monitor_profile(self):
        self.request("POST", "/v1/profiles", {"profile_id":"left-4k","settings":{
            "monitor":{"x":-3840,"y":0,"width":3840,"height":2160},
            "output":{"width":3840,"height":2160}
        }})
        self.request("POST", "/v1/position", {"x":-2000,"y":400,"profile_id":"left-4k"})
        _, state = self.request("GET", "/v1/state")
        self.assertEqual(state["profile"]["monitor"]["x"], -3840)
        self.assertEqual(state["position"]["x"], -2000)

    def test_position_auto_selects_profile_from_monitor_bounds(self):
        self.request("POST", "/v1/profiles", {"profile_id":"right-4k","settings":{
            "monitor":{"x":1920,"y":0,"width":3840,"height":2160},
            "output":{"width":3840,"height":2160}
        }, "activate":False})
        self.request("POST", "/v1/position", {"x":3000,"y":800})
        _, state = self.request("GET", "/v1/state")
        self.assertEqual(state["profile"]["monitor"]["x"], 1920)
        self.assertEqual(state["position"]["display"], "right-4k")


    def test_specific_monitor_profile_overrides_virtual_desktop_profile(self):
        self.request("POST", "/v1/profiles", {"profile_id":"primary", "settings":{
            "monitor":{"x":-1920,"y":0,"width":5760,"height":2160},
            "output":{"width":1920,"height":1080}
        }})
        self.request("POST", "/v1/profiles", {"profile_id":"capture-monitor", "settings":{
            "monitor":{"x":0,"y":0,"width":2560,"height":1440},
            "output":{"width":1920,"height":1080}
        }, "activate":False})
        self.request("POST", "/v1/position", {"x":1200,"y":700})
        _, state = self.request("GET", "/v1/state")
        self.assertEqual(state["profile"]["monitor"]["width"], 2560)
        self.assertEqual(state["profile"]["monitor"]["height"], 1440)
        self.assertEqual(state["position"]["display"], "capture-monitor")

    def test_global_clear_is_rejected(self):
        try:
            self.request("DELETE", "/v1/events")
        except Exception as exc:
            self.assertIn("HTTP Error 400", str(exc))
        else:
            self.fail("Global event clear should be rejected")


if __name__ == "__main__":
    unittest.main()
