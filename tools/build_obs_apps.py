#!/usr/bin/env python3
"""Build platform-local OBS Companion and settings executables with PyInstaller."""
from __future__ import annotations
import platform
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

def target_suffix() -> str:
    machine = platform.machine().lower()
    if sys.platform == "win32": return "windows-X64"
    if sys.platform == "darwin": return "macos-ARM64" if machine in ("arm64", "aarch64") else "macos-X64"
    return "linux-X64" if machine in ("x86_64", "amd64") else "linux-ARM64"

def build(script: str, name: str, *, windowed: bool = False) -> None:
    cmd = [sys.executable, "-m", "PyInstaller", "--onefile", "--clean", "--noconfirm",
           "--name", f"{name}-{target_suffix()}", "--distpath", str(ROOT/"dist"),
           "--workpath", str(ROOT/"build"/"pyinstaller"), "--specpath", str(ROOT/"build"/"pyinstaller")]
    if windowed: cmd.append("--windowed")
    cmd.append(str(ROOT/"obs"/script))
    subprocess.run(cmd, check=True, cwd=ROOT)

if __name__ == "__main__":
    build("companion.py", "RubberRingOBSCompanion")
    # Windows gets a windowed settings executable; Unix variants retain a console
    # launcher so PyInstaller produces a directly executable one-file artifact.
    build("companion_settings.py", "RubberRingOBSSettings", windowed=(sys.platform == "win32"))
