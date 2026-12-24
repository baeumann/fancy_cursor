#!/usr/bin/env python3
"""Create the platform-independent RubberRingOBSIntegration.zip release asset."""
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "dist" / "RubberRingOBSIntegration.zip"
INCLUDE = [
    "README.md", ".gitignore", "pyproject.toml", "release-manifest.json",
    "examples_send_event.py", "rubber_ring", "obs/browser_source", "obs/companion.py",
    "obs/companion_config.py", "obs/companion_settings.py", "obs/native_plugin",
    "tests", ".github/workflows/verify-release-assets.yml",
    "tools/run_hub.py", "tools/build_obs_apps.py", "tools/package_native_plugin.py",
    "tools/package_integration.py", "tools/validate_release.py", "tools/generate_build_info.py"
]
EXCLUDE_PARTS = {"__pycache__", ".pytest_cache", ".git", ".venv", "build", "dist"}

def main():
    OUT.parent.mkdir(parents=True, exist_ok=True)
    with ZipFile(OUT, "w", ZIP_DEFLATED, compresslevel=8) as archive:
        for entry in INCLUDE:
            path = ROOT / entry
            if not path.exists():
                continue
            paths = [path] if path.is_file() else sorted(p for p in path.rglob("*") if p.is_file())
            for file in paths:
                if EXCLUDE_PARTS.intersection(file.parts):
                    continue
                archive.write(file, file.relative_to(ROOT).as_posix())
    print(OUT)

if __name__ == "__main__": main()
