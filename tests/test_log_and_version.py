"""api_version reporting and the add-on log viewer endpoint."""
from __future__ import annotations

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
sys.path.insert(0, str(Path(__file__).resolve().parent))

from support_server import PlatformServer  # noqa: E402
from rubber_ring.addons import API_VERSION, MAX_LOG_BYTES  # noqa: E402

MANIFEST = {"name": "Logger", "description": "", "settings": [], "actions": []}


class VersionAndLogTests(unittest.TestCase):
    def setUp(self):
        self.server = PlatformServer().start()

    def tearDown(self):
        self.server.close()

    def test_health_and_connect_report_the_api_version(self):
        status, health = self.server.get_status("/v1/health")
        self.assertEqual((status, health["api_version"]), (200, API_VERSION))
        status, body = self.server.post("/v1/addons/connect", {"addon_id": "logger", "manifest": MANIFEST})
        self.assertEqual((status, body["api_version"]), (200, API_VERSION))

    def test_log_of_a_connected_add_on_without_file_is_explained(self):
        self.server.post("/v1/addons/connect", {"addon_id": "logger", "manifest": MANIFEST})
        status, body = self.server.get_status("/addons/logger/log")
        self.assertEqual(status, 200)
        self.assertFalse(body["available"])
        self.assertIn("log", body["note"].lower())

    def test_log_tail_is_limited_by_lines_and_bytes(self):
        self.server.post("/v1/addons/connect", {"addon_id": "logger", "manifest": MANIFEST})
        log = self.server.host.config_dir / "logs" / "logger.log"
        log.parent.mkdir(parents=True, exist_ok=True)
        log.write_text("".join(f"line {number}\n" for number in range(1, 501)), encoding="utf-8")
        status, body = self.server.get_status("/addons/logger/log?lines=3")
        self.assertEqual(status, 200)
        self.assertEqual(body["text"].splitlines(), ["line 498", "line 499", "line 500"])
        self.assertTrue(body["truncated"])
        log.write_text("x" * 10 + "\n" + ("y" * 99 + "\n") * 2000, encoding="utf-8")
        status, body = self.server.get_status("/addons/logger/log?lines=1000")
        self.assertLessEqual(len(body["text"]), MAX_LOG_BYTES)
        self.assertTrue(all(line == "y" * 99 for line in body["text"].splitlines()))   # no half line at the cut

    def test_unknown_or_malformed_ids_are_404(self):
        self.assertEqual(self.server.get_status("/addons/nobody/log")[0], 404)
        self.assertEqual(self.server.get_status("/addons/../log")[0], 404)


if __name__ == "__main__":
    unittest.main()
