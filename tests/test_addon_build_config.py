from __future__ import annotations

import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from zipfile import ZipFile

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

    def test_windows_standalone_archive_includes_drop_in_addon_files(self):
        with tempfile.TemporaryDirectory() as temp_dir:
            root = Path(temp_dir)
            bundle = root / "RubberRingFollower.dist"
            bundle.mkdir()
            main_exe = bundle / "RubberRingFollower.exe"
            main_exe.write_bytes(b"main-binary")
            addons_dir = root / "dist" / "addons" / "example-addon"
            addons_dir.mkdir(parents=True)
            addon_exe = addons_dir / "ExampleAddon.exe"
            addon_exe.write_bytes(b"addon-binary")
            addon_dll = addons_dir / "helper.dll"
            addon_dll.write_bytes(b"dependency")

            with patch.object(build, "DIST_DIR", root / "dist"), \
                 patch.object(build, "ADDONS_RUNTIME_DIR", root / "dist" / "addons"), \
                 patch.object(build.platform, "system", return_value="Windows"), \
                 patch.object(build.platform, "machine", return_value="AMD64"):
                archive = build.package_windows_standalone(main_exe, "1.2.3.4")

            with ZipFile(archive) as package:
                names = set(package.namelist())
            self.assertIn("RubberRingFollower/addons/example-addon/ExampleAddon.exe", names)
            self.assertIn("RubberRingFollower/addons/example-addon/helper.dll", names)


if __name__ == "__main__":
    unittest.main()
