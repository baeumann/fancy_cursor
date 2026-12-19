#!/usr/bin/env python3
"""Build Rubber Ring Follower with Nuitka for the current host platform.

Usage (from the folder containing this file and rubber_ring_web.pyw):
    python build_rubber_ring.py

Optional: --standalone, --debug-console, --version 1.2.0.0

Nuitka builds for the OS on which it is running; it does not cross-compile.
Use the included .github/workflows/build-all-platforms.yml workflow to build
Windows, macOS and Linux artifacts on their respective native GitHub runners.

IMPORTANT: The current overlay source still uses Win32 APIs for cursor
tracking, transparent-color keying and click-through window styles. Windows
is the only runtime-supported platform today. The workflow can compile
macOS/Linux artifacts for CI/compiler testing, but those binaries are marked
experimental and will not run as a working cursor overlay until that backend
is ported. The explicit --experimental-nonwindows-build flag is required.
"""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys

APP_NAME = "RubberRingFollower"
PRODUCT_NAME = "Rubber Ring Follower"
FILE_DESCRIPTION = "Rubber Ring Follower desktop overlay and local API"
DEFAULT_VERSION = "1.0.0.0"
SCRIPT_DIR = Path(__file__).resolve().parent
SOURCE_FILE = SCRIPT_DIR / "rubber_ring_web.pyw"
DIST_DIR = SCRIPT_DIR / "dist"


def run(command: list[str], *, description: str) -> None:
    """Run a build command and stream compiler output."""
    print(f"\n[build] {description}", flush=True)
    print("        " + subprocess.list2cmdline(command), flush=True)
    subprocess.run(command, cwd=SCRIPT_DIR, check=True)


def detect_host() -> str:
    """Return a normalized host name used to select Nuitka options."""
    system = platform.system().lower()
    if system == "windows":
        return "windows"
    if system == "darwin":
        return "macos"
    if system == "linux":
        return "linux"
    return system or sys.platform.lower()


def validate_version(version: str) -> str:
    """Nuitka Windows version fields must contain up to four numeric parts."""
    if not re.fullmatch(r"\d+(?:\.\d+){0,3}", version):
        raise argparse.ArgumentTypeError(
            "Version must contain one to four numeric components, e.g. 1.0.0.0"
        )
    return version


def ensure_nuitka(*, skip_install: bool) -> None:
    """Install Nuitka and one-file compression support when needed."""
    check = subprocess.run(
        [sys.executable, "-m", "nuitka", "--version"],
        cwd=SCRIPT_DIR,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    if check.returncode == 0:
        return

    if skip_install:
        raise SystemExit(
            "Nuitka is not installed for this Python interpreter.\n"
            f'Install it with: "{sys.executable}" -m pip install --upgrade nuitka zstandard'
        )

    run(
        [sys.executable, "-m", "pip", "install", "--upgrade", "nuitka", "zstandard"],
        description="Installing/updating Nuitka and one-file compression support",
    )
    run(
        [sys.executable, "-m", "nuitka", "--version"],
        description="Checking Nuitka installation",
    )


def clean_previous_output() -> None:
    """Remove only the previous distribution directory."""
    if DIST_DIR.exists():
        print(f"[build] Removing previous {DIST_DIR}", flush=True)
        shutil.rmtree(DIST_DIR)
    DIST_DIR.mkdir(parents=True, exist_ok=True)


def make_command(
    *,
    host: str,
    standalone: bool,
    debug_console: bool,
    version: str,
) -> list[str]:
    """Create a Nuitka command with options valid for the detected host OS."""
    # Nuitka's app mode is platform-aware: it creates a macOS .app bundle,
    # a Linux desktop application entry plus binary, and a Windows executable.
    # Use standalone when the caller wants a folder-based distribution.
    if standalone:
        mode = "standalone"
    elif host == "windows":
        # Windows users expect one portable .exe.
        mode = "onefile"
    else:
        # macOS app bundle / Linux desktop entry.
        mode = "app"

    output_name = APP_NAME + (".exe" if host == "windows" else "")

    command = [
        sys.executable,
        "-m",
        "nuitka",
        f"--mode={mode}",
        "--enable-plugin=tk-inter",
        "--output-dir=" + str(DIST_DIR),
        "--output-filename=" + output_name,
        "--product-name=" + PRODUCT_NAME,
        "--file-description=" + FILE_DESCRIPTION,
        "--show-progress",
        # CI runners are non-interactive. This also makes local builds simple:
        # Nuitka can fetch its required helpers (e.g. Windows depends.exe)
        # without stopping for a Yes/No prompt.
        "--assume-yes-for-downloads",
        "--remove-output",
    ]

    if host == "windows":
        # Windows requires both fields whenever version information is included.
        command.extend(
            [
                "--include-module=winsound",
                "--product-version=" + version,
                "--file-version=" + version,
                "--windows-console-mode=" + ("force" if debug_console else "disable"),
            ]
        )
        icon_file = SCRIPT_DIR / "rubber_ring.ico"
        if icon_file.is_file():
            command.append("--windows-icon-from-ico=" + str(icon_file))

    elif host == "macos":
        # --mode=app creates a native .app bundle. Standalone mode needs the
        # explicit bundle flag because it otherwise produces a .dist directory.
        if standalone:
            command.append("--macos-create-app-bundle")
        command.extend(
            [
                "--macos-app-version=" + version,
                "--macos-app-console-mode=" + ("force" if debug_console else "disable"),
            ]
        )
        for icon_name in ("rubber_ring.icns", "rubber_ring.png"):
            icon_file = SCRIPT_DIR / icon_name
            if icon_file.is_file():
                command.append("--macos-app-icon=" + str(icon_file))
                break

    elif host == "linux":
        # Nuitka app mode emits a Linux binary plus a desktop entry. The
        # company name forms part of the Linux desktop application ID.
        command.extend(
            [
                "--company-name=RubberRing",
                "--product-version=" + version,
            ]
        )
        icon_file = SCRIPT_DIR / "rubber_ring.png"
        if icon_file.is_file():
            command.append("--linux-app-icon=" + str(icon_file))

    else:
        raise RuntimeError(f"Unsupported build host: {platform.system()}")

    command.append(str(SOURCE_FILE))
    return command


def find_artifact(*, host: str, standalone: bool) -> Path | None:
    """Find the produced executable or app bundle across Nuitka output layouts."""
    if host == "windows":
        candidates = [
            DIST_DIR / f"{APP_NAME}.exe",
            *DIST_DIR.rglob(f"{APP_NAME}.exe"),
        ]
    elif host == "macos":
        candidates = [
            DIST_DIR / f"{PRODUCT_NAME}.app",
            DIST_DIR / f"{APP_NAME}.app",
            *DIST_DIR.rglob("*.app"),
            DIST_DIR / APP_NAME,
            DIST_DIR / f"{APP_NAME}.bin",
            *DIST_DIR.rglob(APP_NAME),
            *DIST_DIR.rglob(f"{APP_NAME}.bin"),
        ]
    else:
        candidates = [
            DIST_DIR / APP_NAME,
            DIST_DIR / f"{APP_NAME}.bin",
            *DIST_DIR.rglob(APP_NAME),
            *DIST_DIR.rglob(f"{APP_NAME}.bin"),
        ]

    for candidate in candidates:
        if candidate.exists() and (candidate.is_file() or candidate.suffix == ".app"):
            return candidate

    # Standalone output may be placed in a Nuitka-generated .dist directory.
    if standalone:
        for candidate in DIST_DIR.rglob(APP_NAME + (".exe" if host == "windows" else "")):
            if candidate.is_file():
                return candidate
    return None


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Build Rubber Ring Follower with Nuitka for the current host OS."
    )
    parser.add_argument(
        "--standalone",
        action="store_true",
        help="Create a folder-based distribution instead of a one-file build.",
    )
    parser.add_argument(
        "--debug-console",
        action="store_true",
        help="Keep/show console output where the host platform supports it.",
    )
    parser.add_argument(
        "--skip-install",
        action="store_true",
        help="Do not install Nuitka automatically if it is missing.",
    )
    parser.add_argument(
        "--version",
        type=validate_version,
        default=DEFAULT_VERSION,
        help=f"Numeric app version (default: {DEFAULT_VERSION}).",
    )
    parser.add_argument(
        "--experimental-nonwindows-build",
        "--skip-runtime-check",
        dest="experimental_nonwindows_build",
        action="store_true",
        help=(
            "EXPERIMENTAL: allow compile-only macOS/Linux builds. The current "
            "cursor overlay remains Windows-only, so these binaries are not "
            "runtime-supported yet. The old --skip-runtime-check alias still works."
        ),
    )
    args = parser.parse_args()

    if not SOURCE_FILE.is_file():
        print(
            f"ERROR: Could not find {SOURCE_FILE.name}.\n"
            "Put build_rubber_ring.py in the same folder as rubber_ring_web.pyw.",
            file=sys.stderr,
        )
        return 2

    host = detect_host()
    if host not in {"windows", "macos", "linux"}:
        print(f"ERROR: Unsupported build host: {platform.system()}", file=sys.stderr)
        return 2

    if host != "windows" and not args.experimental_nonwindows_build:
        print(
            "ERROR: This source is not runtime-portable yet. It uses Windows-specific "
            "cursor APIs, transparent-color window styling, click-through styles, and "
            "winsound. A macOS/Linux binary would compile only with an experimental "
            "override and would not work as a functional overlay.\n\n"
            "Run this builder on Windows for a working Rubber Ring Follower build.\n"
            "Use --experimental-nonwindows-build only to test Nuitka compilation, not to create "
            "a usable non-Windows application.",
            file=sys.stderr,
        )
        return 2

    if host != "windows" and args.experimental_nonwindows_build:
        print(
            "WARNING: EXPERIMENTAL COMPILE ONLY. The generated macOS/Linux binary "
            "will not run as a cursor-following overlay until the Win32 overlay "
            "backend is ported to this platform.",
            file=sys.stderr,
            flush=True,
        )

    print("=" * 68)
    print(" Rubber Ring Follower - Nuitka native build")
    print("=" * 68)
    print(f"Host:    {platform.system()} ({sys.platform})")
    print(f"Python:  {sys.executable}")
    print(f"Source:  {SOURCE_FILE}")
    print(f"Version: {args.version}")
    mode_label = (
        "standalone folder" if args.standalone
        else ("platform-aware app mode" if host in {"macos", "linux"} else "app/one-file")
    )
    print(f"Mode:    {mode_label}")
    print(f"Console: {'debug' if args.debug_console else 'normal GUI/default'}")

    try:
        ensure_nuitka(skip_install=args.skip_install)
        clean_previous_output()
        run(
            make_command(
                host=host,
                standalone=args.standalone,
                debug_console=args.debug_console,
                version=args.version,
            ),
            description=f"Compiling Rubber Ring Follower for {platform.system()}",
        )
    except subprocess.CalledProcessError as error:
        print(
            f"\nERROR: Build command failed with exit code {error.returncode}.",
            file=sys.stderr,
        )
        return error.returncode or 1
    except OSError as error:
        print(f"\nERROR: {error}", file=sys.stderr)
        return 1
    except RuntimeError as error:
        print(f"\nERROR: {error}", file=sys.stderr)
        return 2

    artifact = find_artifact(host=host, standalone=args.standalone)
    if artifact is None:
        print(
            "\nERROR: Nuitka finished, but the expected executable/app bundle "
            f"was not found inside {DIST_DIR}.",
            file=sys.stderr,
        )
        return 1

    print("\n" + "=" * 68)
    print(" BUILD SUCCESSFUL")
    print("=" * 68)
    print(f"Artifact: {artifact}")
    print("When launched, the control panel is configured to open automatically.")
    print("API address: http://127.0.0.1:8765")
    if host != "windows":
        print("WARNING: This is a compile-only experimental artifact; the overlay backend is Windows-only.")
    print(f"Output directory: {DIST_DIR}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
