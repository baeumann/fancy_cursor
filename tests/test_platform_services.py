"""Toast validation, the ``list`` setting type and the add-on HTTP routes' edge cases."""
from __future__ import annotations

import os
import sys
import unittest
from datetime import datetime

sys.path.insert(0, os.path.dirname(__file__))
from support_server import PlatformServer  # noqa: E402

from rubber_ring.toast import normalize_toast  # noqa: E402

SOUNDS = ["soothing", "chime"]
LIST_MANIFEST = {
    "name": "Lists",
    "settings": [{"key": "rows", "label": "Rows", "type": "list", "default": [], "max_rows": 3, "columns": [
        {"key": "title", "label": "Title", "type": "text", "max_length": 5},
        {"key": "at", "label": "At", "type": "time"},
        {"key": "day", "label": "Day", "type": "date"},
        {"key": "n", "label": "N", "type": "number", "min": 0, "max": 9},
        {"key": "kind", "label": "Kind", "type": "select", "options": [{"value": "a", "label": "A"}, {"value": "b", "label": "B"}], "default": "a"},
        {"key": "on", "label": "On", "type": "checkbox", "default": True},
    ]}],
    "actions": [],
}


class ToastTests(unittest.TestCase):
    def test_defaults_are_filled_in(self):
        toast = normalize_toast({"title": "  Stretch  "}, SOUNDS, now=datetime(2026, 12, 25, 9, 5))
        self.assertEqual(toast, {"title": "Stretch", "label": "NOTIFICATION", "time": "09:05", "sound": "soothing",
                                 "duration": 12.0, "color": "#00FFAA"})

    def test_duration_and_colour_are_validated_and_normalised(self):
        toast = normalize_toast({"title": "x", "duration": "5.5", "color": "#ff8800"}, SOUNDS)
        self.assertEqual((toast["duration"], toast["color"]), (5.5, "#FF8800"))
        for edge in (1, 60):
            self.assertEqual(normalize_toast({"title": "x", "duration": edge}, SOUNDS)["duration"], float(edge))
        for payload in ({"duration": 0.5}, {"duration": 61}, {"duration": "soon"}, {"duration": True},
                        {"color": "red"}, {"color": "#fff"}, {"color": "#GGGGGG"}):
            with self.assertRaises(ValueError, msg=str(payload)):
                normalize_toast({"title": "x", **payload}, SOUNDS)

    def test_label_is_upper_cased_and_trimmed_and_sound_none_is_allowed(self):
        toast = normalize_toast({"title": "x", "label": "reminder " + "y" * 40, "time": "23:59", "sound": "NONE"}, SOUNDS)
        self.assertTrue(toast["label"].startswith("REMINDER Y"))
        self.assertEqual((len(toast["label"]), toast["time"], toast["sound"]), (24, "23:59", "none"))

    def test_bad_requests_are_refused(self):
        for payload in ("text", {}, {"title": " "}, {"title": "x" * 81}, {"title": "a", "time": "25:00"},
                        {"title": "a", "time": "9:5"}, {"title": "a", "sound": "siren"}):
            with self.assertRaises(ValueError, msg=str(payload)):
                normalize_toast(payload, SOUNDS)


class ListSettingTests(unittest.TestCase):
    def setUp(self):
        self.server = PlatformServer().start()
        status, body = self.server.post("/v1/addons/connect", {"addon_id": "lists", "manifest": LIST_MANIFEST})
        self.assertEqual(status, 200)
        self.token = body["token"]

    def tearDown(self):
        self.server.close()

    def save(self, rows):
        return self.server.post("/addons/lists/config", {"settings": {"rows": rows}})

    def test_valid_rows_are_stored_with_defaults(self):
        status, body = self.save([{"title": "hi", "at": "07:30", "day": "2026-12-25", "n": "4"}])
        self.assertEqual(status, 200)
        self.assertEqual(body["config"]["rows"], [{"title": "hi", "at": "07:30", "day": "2026-12-25", "n": 4, "kind": "a", "on": True}])

    def test_invalid_rows_are_refused(self):
        too_many = [{"title": "a"}] * 4
        for rows in ("nope", [1], [{"title": "toolong"}], [{"at": "7:30"}], [{"day": "25.12.2026"}],
                     [{"n": 12}], [{"kind": "z"}], too_many):
            self.assertEqual(self.save(rows)[0], 400, msg=str(rows))

    def test_saved_rows_reach_the_connected_add_on(self):
        self.save([{"title": "x"}])
        import json
        from urllib.request import Request, urlopen
        request = Request(self.server.url + "/v1/addons/lists/poll?wait=2", headers={"X-Rubber-Ring-Addon-Token": self.token})
        with urlopen(request, timeout=10) as response:
            messages = json.loads(response.read())["messages"]
        self.assertEqual(messages[0]["type"], "config")
        self.assertEqual(messages[0]["config"]["rows"][0]["title"], "x")


class RouteEdgeCases(unittest.TestCase):
    def setUp(self):
        self.server = PlatformServer().start()

    def tearDown(self):
        self.server.close()

    def test_unknown_session_calls_are_refused(self):
        # no such session: "gone" (a program that sees this connects again)
        self.assertEqual(self.server.post("/v1/addons/nobody/results", {"request_id": "1", "ok": True})[0], 410)
        self.assertEqual(self.server.post("/v1/addons/nobody/disconnect")[0], 410)
        # a live session with the wrong token: forbidden
        self.server.post("/v1/addons/connect", {"addon_id": "live", "manifest": {"name": "Live"}})
        self.assertEqual(self.server.post("/v1/addons/live/disconnect")[0], 403)
        self.assertIsNotNone(self.server.addon("live"))

    def test_connect_needs_a_body_with_an_id(self):
        self.assertEqual(self.server.post("/v1/addons/connect", {"manifest": {"name": "x"}})[0], 400)

    def test_other_paths_are_not_add_on_routes(self):
        from rubber_ring import addon_api
        self.assertIsNone(addon_api.route(self.server.host, self.server.runtime, "GET", "/v1/state", "", lambda _n: "", lambda: {}))


if __name__ == "__main__":
    unittest.main()
