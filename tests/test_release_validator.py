import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

MODULE_PATH = Path(__file__).resolve().parents[1] / "tools" / "validate_release.py"
spec = importlib.util.spec_from_file_location("rr_validate_release", MODULE_PATH)
validator = importlib.util.module_from_spec(spec)
spec.loader.exec_module(validator)


class ReleaseValidationTests(unittest.TestCase):
    def test_complete_manifest_writes_checksums(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp); artifacts = root / "dist"; artifacts.mkdir()
            (artifacts / "app.bin").write_bytes(b"application")
            (artifacts / "BUILD_INFO.json").write_text(json.dumps({
                "version": "1.2.0", "revision": "abc123", "built_at_utc": "2026-12-25T00:00:00Z"
            }), encoding="utf-8")
            manifest = root / "manifest.json"
            manifest.write_text(json.dumps({
                "targets": {"windows-x64": ["app.bin", "BUILD_INFO.json"]},
                "policy": {"require_version_metadata": True}
            }), encoding="utf-8")
            files = validator.validate(artifacts, manifest, "windows-x64")
            self.assertEqual(len(files), 2)
            self.assertTrue((artifacts / "SHA256SUMS.txt").is_file())

    def test_missing_asset_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp); manifest = root / "manifest.json"
            manifest.write_text(json.dumps({"targets":{"linux-x64":["missing.tar.gz"]}}), encoding="utf-8")
            with self.assertRaises(FileNotFoundError):
                validator.validate(root, manifest, "linux-x64", write_checksums=False)


if __name__ == "__main__":
    unittest.main()
