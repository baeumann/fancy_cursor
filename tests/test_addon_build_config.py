from __future__ import annotations

import unittest

import build_rubber_ring as build


class AddonBuildConfigurationTests(unittest.TestCase):
    def test_obs_companion_has_visible_console_for_manual_debug_runs(self):
        command = build.make_obs_companion_command(host="windows", version="1.2.3.4")
        self.assertIn("--windows-console-mode=force", command)
        self.assertIn("--include-package=rubber_ring", command)
        self.assertIn("--include-package=obsws_python", command)

    def test_scheduler_bundles_runtime_registration_sdk(self):
        command = build.make_scheduler_command(host="windows", version="1.2.3.4")
        self.assertIn("--include-package=rubber_ring", command)
        self.assertIn("--windows-console-mode=force", command)


if __name__ == "__main__":
    unittest.main()
