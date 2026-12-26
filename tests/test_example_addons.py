"""The shipped manifests match the schema, and the samples in other languages really work against the platform."""
from __future__ import annotations

import importlib.util
import json
import os
import shutil
import subprocess
import sys
import time
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "tests"))
from support_server import PlatformServer  # noqa: E402


def wait_for(condition, timeout=15.0):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        value = condition()
        if value:
            return value
        time.sleep(0.05)
    return condition()


def load_manifest(path: Path):
    spec = importlib.util.spec_from_file_location("addon_under_test_" + path.stem, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.ADDON_MANIFEST


class ManifestSchemaTests(unittest.TestCase):
    def setUp(self):
        try:
            import jsonschema
        except ImportError:
            self.skipTest("jsonschema is not installed")
        self.validator = jsonschema.Draft202012Validator(json.loads((ROOT / "addons" / "manifest.schema.json").read_text(encoding="utf-8")))

    def test_every_shipped_add_on_manifest_is_valid(self):
        checked = []
        for relative in ("scheduler_addon.py", "obs/companion.py", "audio_visualizer.py", "twitch_auth.py", "twitch_chat_overlay.py"):
            try:
                manifest = load_manifest(ROOT / relative)
            except (Exception, SystemExit):             # an optional dependency (twitchAPI, ...) is missing here
                continue
            with self.subTest(relative):
                self.assertEqual([error.message for error in self.validator.iter_errors(manifest)], [])
                checked.append(relative)
        self.assertIn("scheduler_addon.py", checked)

    def test_the_schema_rejects_the_obvious_mistakes(self):
        bad = [{}, {"name": "x", "settings": [{"key": "Bad Key", "type": "text"}]},
               {"name": "x", "settings": [{"key": "k", "type": "select"}]},
               {"name": "x", "settings": [{"key": "k", "type": "list"}]},
               {"name": "x", "actions": [{"id": "Not Valid"}]}]
        for manifest in bad:
            self.assertTrue(list(self.validator.iter_errors(manifest)), msg=str(manifest))

    def test_the_platform_accepts_what_the_schema_accepts(self):
        server = PlatformServer().start()
        try:
            manifest = load_manifest(ROOT / "scheduler_addon.py")
            self.assertEqual(server.post("/v1/addons/connect", {"addon_id": "scheduler", "manifest": manifest})[0], 200)
        finally:
            server.close()


class SampleProgramTests(unittest.TestCase):
    """Run a sample as a real program: it connects, is allowed, answers a button press and closes with Rubber Ring."""

    def run_sample(self, command, addon_id):
        server = PlatformServer(require_approval=True).start()
        env = {k: v for k, v in os.environ.items() if not k.startswith("RUBBER_RING_")}
        process = subprocess.Popen(command + [server.url], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        try:
            item = wait_for(lambda: server.addon(addon_id))
            self.assertIsNotNone(item, "the sample did not connect")
            self.assertEqual(item["approval"], "pending")                       # nothing shown before the user allows it
            self.assertEqual(server.post(f"/addons/{addon_id}/approve")[0], 200)
            item = wait_for(lambda: (server.addon(addon_id) or {}).get("registered") and server.addon(addon_id))
            self.assertEqual(item["settings"][0]["key"], "greeting")
            self.assertEqual(server.post(f"/addons/{addon_id}/config", {"settings": {"greeting": "Hi there"}})[0], 200)
            status, body = server.post(f"/addons/{addon_id}/actions/hello")
            self.assertEqual(status, 200, body)
            self.assertIn("Hi there", json.dumps(body))
            self.assertEqual([toast["title"] for toast in server.toasts], ["Hi there"])
            server.host.close()                                                  # Rubber Ring quits
            self.assertEqual(process.wait(timeout=20), 0)                        # the sample closed itself
        finally:
            if process.poll() is None:
                process.kill()
            process.stdout.close()
            server.close()

    @unittest.skipUnless(shutil.which("node"), "Node.js is not installed")
    def test_node_sample(self):
        self.run_sample(["node", str(ROOT / "examples" / "addons" / "node" / "hello-addon.mjs")], "hello-node")

    def test_plain_python_sample(self):
        self.run_sample([sys.executable, str(ROOT / "examples" / "addons" / "python" / "hello_http.py")], "hello-python")

    @unittest.skipUnless(shutil.which("dotnet"), ".NET is not installed (the C# sample is not run here)")
    def test_csharp_sample(self):
        self.run_sample(["dotnet", "run", "--project", str(ROOT / "examples" / "addons" / "csharp"), "--"], "hello-csharp")


if __name__ == "__main__":
    unittest.main()
