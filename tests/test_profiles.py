import tempfile
import unittest
from pathlib import Path
from rubber_ring.profiles import ProfileStore


class ProfileTests(unittest.TestCase):
    def test_profile_save_reload_and_activate(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "profiles.json"
            store = ProfileStore(path)
            saved = store.update({"profile_id": "4k-left", "settings": {
                "monitor": {"x": -3840, "y": 0, "width": 3840, "height": 2160},
                "output": {"width": 3840, "height": 2160}, "scale": 1.8,
                "quality": "smooth", "target_fps": 120
            }})
            self.assertEqual(saved["active"], "4k-left")
            loaded = ProfileStore(path)
            self.assertEqual(loaded.current()["monitor"]["x"], -3840)
            self.assertEqual(loaded.current()["scale"], 1.8)

    def test_scale_is_clamped(self):
        with tempfile.TemporaryDirectory() as tmp:
            store = ProfileStore(Path(tmp) / "profiles.json")
            saved = store.update({"profile_id": "primary", "settings": {"scale": 12}})
            self.assertEqual(saved["settings"]["scale"], 4.0)


if __name__ == "__main__":
    unittest.main()
