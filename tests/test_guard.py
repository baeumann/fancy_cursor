"""Web pages and rebinding hosts must not reach the local API; programs on this PC still can."""
from __future__ import annotations

import http.client
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(__file__))
from support_server import PlatformServer  # noqa: E402

from rubber_ring.guard import check_request  # noqa: E402


def headers(**values):
    return lambda name: values.get(name.replace("-", "_"), "")


class GuardRules(unittest.TestCase):
    def test_programs_and_the_panel_pass(self):
        self.assertIsNone(check_request(headers(Host="127.0.0.1:8765"), 8765))                       # a program
        self.assertIsNone(check_request(headers(Host="localhost:8765", Origin="http://localhost:8765",
                                                Sec_Fetch_Site="same-origin"), 8765))                # the panel
        self.assertIsNone(check_request(headers(), 8765))                                            # no headers at all

    def test_other_sites_and_hosts_are_refused(self):
        self.assertTrue(check_request(headers(Host="127.0.0.1:8765", Origin="https://evil.example"), 8765))
        self.assertTrue(check_request(headers(Host="127.0.0.1:8765", Origin="null"), 8765))
        self.assertTrue(check_request(headers(Host="127.0.0.1:8765", Origin="http://127.0.0.1:9999"), 8765))
        self.assertTrue(check_request(headers(Host="127.0.0.1:8765", Sec_Fetch_Site="cross-site"), 8765))
        self.assertTrue(check_request(headers(Host="127.0.0.1:8765", Sec_Fetch_Site="same-site"), 8765))
        self.assertTrue(check_request(headers(Host="rebind.evil.example:8765"), 8765))
        self.assertTrue(check_request(headers(Host="127.0.0.1:1234"), 8765))


class GuardOnTheServer(unittest.TestCase):
    def setUp(self):
        self.server = PlatformServer().start()

    def tearDown(self):
        self.server.close()

    def call(self, method, path, body=None, **extra):
        connection = http.client.HTTPConnection("127.0.0.1", self.server.port, timeout=10)
        connection.request(method, path, body=body, headers=extra)
        response = connection.getresponse()
        response.read()
        connection.close()
        return response.status

    def test_a_cross_site_page_cannot_connect_or_change_anything(self):
        body = '{"addon_id": "evil", "manifest": {"name": "Evil"}}'
        # exactly what a web page can send without any permission: a "simple" text/plain POST
        self.assertEqual(self.call("POST", "/v1/addons/connect", body, **{"Origin": "https://evil.example", "Content-Type": "text/plain"}), 403)
        self.assertEqual(self.call("POST", "/v1/addons/connect", body, **{"Sec-Fetch-Site": "cross-site"}), 403)
        self.assertEqual(self.call("GET", "/addons", None, **{"Host": "rebind.evil.example"}), 403)
        self.assertIsNone(self.server.addon("evil"))

    def test_a_local_program_still_works(self):
        body = '{"addon_id": "good", "manifest": {"name": "Good"}}'
        self.assertEqual(self.call("POST", "/v1/addons/connect", body, **{"Content-Type": "application/json"}), 200)


if __name__ == "__main__":
    unittest.main()
