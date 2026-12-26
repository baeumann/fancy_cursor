from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]


class MacOSReleaseWorkflowTests(unittest.TestCase):
    def test_core_workflow_no_longer_allocates_macos_runners(self):
        workflow = (ROOT / ".github/workflows/build.yml").read_text(encoding="utf-8")
        self.assertNotIn("runner: macos-latest", workflow)
        self.assertIn("--platform core", workflow)
        self.assertIn("gh workflow run macos-release.yml", workflow)
        self.assertIn("actions: write", workflow)

    def test_macos_workflow_builds_all_components_on_one_arm64_runner(self):
        workflow = (ROOT / ".github/workflows/macos-release.yml").read_text(encoding="utf-8")
        self.assertIn("runs-on: ${{ inputs.runner_label }}", workflow)
        self.assertIn("if [[ \"$arch\" != \"arm64\" ]]", workflow)
        for target in (
            "--main-only --experimental-nonwindows-build",
            "--twitch-addon",
            "--twitch-chat",
            "--audio-visualizer",
            "--obs-companion",
            "--scheduler",
        ):
            self.assertIn(target, workflow)
        self.assertIn("python tools/validate_release.py --dir release-assets --platform all", workflow)

    def test_release_verifier_does_not_race_full_macos_checksums(self):
        workflow = (ROOT / ".github/workflows/verify-release-assets.yml").read_text(encoding="utf-8")
        self.assertIn("--platform core", workflow)
        self.assertNotIn("Upload checksum manifest", workflow)

    def test_retry_workflow_only_watches_separate_macos_build(self):
        workflow = (ROOT / ".github/workflows/retry-unstarted-macos.yml").read_text(encoding="utf-8")
        self.assertIn("Build macOS ARM64 release assets", workflow)
        self.assertIn('gh run rerun "$RUN_ID"', workflow)
        self.assertIn('((.steps // []) | length) == 0', workflow)


if __name__ == "__main__":
    unittest.main()
