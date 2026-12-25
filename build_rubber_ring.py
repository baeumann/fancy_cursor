#!/usr/bin/env python3
"""Build Rubber Ring Follower with Nuitka for the current host platform.

Usage (from the folder containing this file):
    python build_rubber_ring.py                    # build all five executables
    python build_rubber_ring.py --main-only        # build only the desktop overlay
    python build_rubber_ring.py --twitch-addon     # build the Twitch alerts connector
    python build_rubber_ring.py --twitch-chat      # build the optional chat overlay connector
    python build_rubber_ring.py --audio-visualizer # build only the audio visualizer
    python build_rubber_ring.py --obs-companion    # build the OBS WebSocket companion

The main app uses a batched Pyglet/OpenGL renderer when available and keeps
its original Tk canvas as an automatic fallback.

Optional: --onefile (default on Windows), --standalone (ZIP/folder bundle), --debug-console, --version 1.2.0.0

Nuitka builds for the OS on which it is running; it does not cross-compile.
Use .github/workflows/build.yml to build Windows, macOS and Linux artifacts
on their respective native GitHub runners.

IMPORTANT: The current overlay source still uses Win32 APIs for cursor
tracking, transparent-color keying and click-through window styles. Windows
is the only runtime-supported platform today. The workflow can compile
macOS/Linux artifacts for CI/compiler testing, but those binaries are marked
experimental and will not run as a working cursor overlay until that backend
is ported. The explicit --experimental-nonwindows-build flag is required.
"""

from __future__ import annotations

import argparse
import hashlib
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
from zipfile import ZIP_DEFLATED, ZipFile

APP_NAME = "RubberRingFollower"
PRODUCT_NAME = "Rubber Ring Follower"
FILE_DESCRIPTION = "Rubber Ring Follower desktop overlay and local API"
TWITCH_APP_NAME = "RubberRingTwitchAddon"
TWITCH_PRODUCT_NAME = "Rubber Ring Twitch Add-on"
TWITCH_FILE_DESCRIPTION = "Twitch EventSub connector for Rubber Ring Follower"
TWITCH_CHAT_APP_NAME = "RubberRingTwitchChat"
TWITCH_CHAT_PRODUCT_NAME = "Rubber Ring Twitch Chat Add-on"
TWITCH_CHAT_FILE_DESCRIPTION = "Optional Twitch chat bubble overlay for Rubber Ring Follower"
TWITCH_API_VERSION = "4.6.1"
SOUNDCARD_VERSION = "0.4.6"
NUMPY_REQUIREMENT = "numpy>=1.26,<2.5"
CFFI_REQUIREMENT = "cffi>=1.16"
NUITKA_VERSION = "4.4.4"
PYGLET_VERSION = "2.1.19"
DEFAULT_VERSION = "1.0.0.0"
SCRIPT_DIR = Path(__file__).resolve().parent
SOURCE_FILE = SCRIPT_DIR / "rubber_ring_web.pyw"
GPU_RENDERER_SOURCE_FILE = SCRIPT_DIR / "gpu_renderer.py"
TWITCH_SOURCE_FILE = SCRIPT_DIR / "twitch_auth.py"
TWITCH_CHAT_SOURCE_FILE = SCRIPT_DIR / "twitch_chat_overlay.py"
DIST_DIR = SCRIPT_DIR / "dist"
TWITCH_DIST_DIR = DIST_DIR / "twitch-addon"
TWITCH_CHAT_DIST_DIR = DIST_DIR / "twitch-chat-addon"
AUDIO_VISUALIZER_SOURCE_FILE = SCRIPT_DIR / "audio_visualizer.py"
AUDIO_VISUALIZER_APP_NAME = "RubberRingAudioVisualizer"
AUDIO_VISUALIZER_PRODUCT_NAME = "Rubber Ring Audio Visualizer"
AUDIO_VISUALIZER_DIST_DIR = DIST_DIR / "audio-visualizer"
OBS_COMPANION_SOURCE_FILE = SCRIPT_DIR / "obs" / "companion.py"
OBS_COMPANION_APP_NAME = "RubberRingOBSCompanion"
OBS_COMPANION_PRODUCT_NAME = "Rubber Ring OBS Companion"
OBS_COMPANION_FILE_DESCRIPTION = "OBS WebSocket integration for Rubber Ring Follower"
OBS_COMPANION_VERSION = "1.8.0"
OBS_COMPANION_DIST_DIR = DIST_DIR / "obs-companion"
SCHEDULER_SOURCE_FILE = SCRIPT_DIR / "scheduler_addon.py"
SCHEDULER_APP_NAME = "RubberRingScheduler"
SCHEDULER_PRODUCT_NAME = "Rubber Ring Reminder Scheduler"
SCHEDULER_FILE_DESCRIPTION = "Reminder scheduling add-on for Rubber Ring Follower"
SCHEDULER_DIST_DIR = DIST_DIR / "scheduler-addon"
ADDONS_RUNTIME_DIR = DIST_DIR / "addons"


def run(command: list[str], *, description: str) -> None:
    """Run a build command and stream compiler output."""
    print(f"\n[build] {description}", flush=True)
    print("        " + subprocess.list2cmdline(command), flush=True)
    subprocess.run(command, cwd=SCRIPT_DIR, check=True)


def install_addon_artifact(artifact: Path, addon_id: str) -> Path:
    """Install a freshly built add-on into the drop-in runtime directory."""
    target_dir = ADDONS_RUNTIME_DIR / addon_id
    target_dir.mkdir(parents=True, exist_ok=True)
    target = target_dir / artifact.name
    shutil.copy2(artifact, target)
    if artifact.suffix.lower() == ".bin":
        target.chmod(target.stat().st_mode | 0o111)
    print(f"[build] Installed add-on for runtime discovery: {target}", flush=True)
    return target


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
    """Use a pinned Nuitka version so local and CI builds stay reproducible."""
    check = subprocess.run(
        [
            sys.executable,
            "-c",
            "import importlib.metadata as metadata, sys; "
            f"sys.exit(0 if metadata.version('Nuitka') == '{NUITKA_VERSION}' else 1)",
        ],
        cwd=SCRIPT_DIR,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    if check.returncode == 0:
        return

    if skip_install:
        raise SystemExit(
            f"Nuitka {NUITKA_VERSION} is not installed for this Python interpreter.\n"
            f'Install it with: "{sys.executable}" -m pip install "nuitka=={NUITKA_VERSION}" zstandard'
        )

    run(
        [
            sys.executable, "-m", "pip", "install", "--upgrade",
            f"nuitka=={NUITKA_VERSION}", "zstandard",
        ],
        description=f"Installing pinned Nuitka {NUITKA_VERSION} and one-file compression support",
    )


def ensure_gpu_renderer(*, skip_install: bool) -> None:
    """Install the pinned Pyglet renderer used by the main desktop overlay."""
    check = subprocess.run(
        [
            sys.executable,
            "-c",
            "from importlib.metadata import version; "
            f"assert version('pyglet') == '{PYGLET_VERSION}'",
        ],
        cwd=SCRIPT_DIR,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    if check.returncode == 0:
        return

    if skip_install:
        raise SystemExit(
            f"Pyglet {PYGLET_VERSION} is not installed for this Python interpreter.\n"
            f'Install it with: "{sys.executable}" -m pip install "pyglet=={PYGLET_VERSION}"'
        )

    run(
        [sys.executable, "-m", "pip", "install", "--upgrade", f"pyglet=={PYGLET_VERSION}"],
        description=f"Installing GPU renderer dependency Pyglet {PYGLET_VERSION}",
    )


def clean_previous_output() -> None:
    """Clean the main app output without deleting a previously built Twitch add-on."""
    DIST_DIR.mkdir(parents=True, exist_ok=True)
    for child in DIST_DIR.iterdir():
        if child.resolve() in {
            TWITCH_DIST_DIR.resolve(),
            TWITCH_CHAT_DIST_DIR.resolve(),
            AUDIO_VISUALIZER_DIST_DIR.resolve(),
            OBS_COMPANION_DIST_DIR.resolve(),
            SCHEDULER_DIST_DIR.resolve(),
            ADDONS_RUNTIME_DIR.resolve(),
        }:
            continue
        print(f"[build] Removing previous build output: {child}", flush=True)
        if child.is_dir():
            shutil.rmtree(child)
        else:
            child.unlink()


def clean_twitch_output() -> None:
    """Clean only the Twitch add-on output, preserving the main app build."""
    if TWITCH_DIST_DIR.exists():
        print(f"[build] Removing previous {TWITCH_DIST_DIR}", flush=True)
        shutil.rmtree(TWITCH_DIST_DIR)
    TWITCH_DIST_DIR.mkdir(parents=True, exist_ok=True)


def ensure_twitch_api(*, skip_install: bool) -> None:
    """Install the pinned Twitch API dependency required by the add-on build."""
    check = subprocess.run(
        [
            sys.executable,
            "-c",
            "from importlib.metadata import version; "
            f"assert version('twitchAPI') == '{TWITCH_API_VERSION}'",
        ],
        cwd=SCRIPT_DIR,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    if check.returncode == 0:
        return

    if skip_install:
        raise SystemExit(
            f"twitchAPI {TWITCH_API_VERSION} is not installed for this Python interpreter.\n"
            f'Install it with: "{sys.executable}" -m pip install "twitchAPI=={TWITCH_API_VERSION}"'
        )

    run(
        [
            sys.executable,
            "-m",
            "pip",
            "install",
            "--upgrade",
            f"twitchAPI=={TWITCH_API_VERSION}",
        ],
        description=f"Installing Twitch API {TWITCH_API_VERSION}",
    )


def make_twitch_command(*, host: str, version: str) -> list[str]:
    """Create a console-enabled, one-file Nuitka build for the Twitch listener."""
    output_name = TWITCH_APP_NAME + (".exe" if host == "windows" else ".bin")
    command = [
        sys.executable,
        "-m",
        "nuitka",
        "--mode=onefile",
        "--output-dir=" + str(TWITCH_DIST_DIR),
        "--output-filename=" + output_name,
        "--product-name=" + TWITCH_PRODUCT_NAME,
        "--file-description=" + TWITCH_FILE_DESCRIPTION,
        "--include-package=twitchAPI",
        "--include-package-data=certifi",
        "--include-package=rubber_ring",
        "--show-progress",
        "--assume-yes-for-downloads",
        "--remove-output",
    ]

    if host == "windows":
        # The add-on needs a visible terminal for first-run credential entry,
        # OAuth status, logs, and Ctrl+C shutdown.
        command.extend(
            [
                "--windows-console-mode=force",
                "--product-version=" + version,
                "--file-version=" + version,
            ]
        )

    command.append(str(TWITCH_SOURCE_FILE))
    return command


def find_twitch_artifact(*, host: str) -> Path | None:
    """Find the one-file Twitch executable generated by Nuitka."""
    expected_name = TWITCH_APP_NAME + (".exe" if host == "windows" else ".bin")
    expected = TWITCH_DIST_DIR / expected_name
    if expected.is_file():
        return expected

    for candidate in TWITCH_DIST_DIR.rglob(expected_name):
        if candidate.is_file():
            return candidate
    return None


def build_twitch_addon(*, host: str, version: str, skip_install: bool) -> int:
    """Build the Twitch add-on without deleting an existing main-app build."""
    if not TWITCH_SOURCE_FILE.is_file():
        print(
            f"ERROR: Could not find {TWITCH_SOURCE_FILE.name} beside this builder.",
            file=sys.stderr,
        )
        return 2

    print("=" * 68)
    print(" Rubber Ring Follower - Twitch add-on build")
    print("=" * 68)
    print(f"Host:    {platform.system()} ({sys.platform})")
    print(f"Python:  {sys.executable}")
    print(f"Source:  {TWITCH_SOURCE_FILE}")
    print(f"Version: {version}")
    print("Mode:    one-file executable (console enabled)")

    try:
        ensure_nuitka(skip_install=skip_install)
        ensure_twitch_api(skip_install=skip_install)
        clean_twitch_output()
        run(
            make_twitch_command(host=host, version=version),
            description=f"Compiling Twitch add-on for {platform.system()}",
        )
    except subprocess.CalledProcessError as error:
        print(
            f"\nERROR: Twitch add-on build failed with exit code {error.returncode}.",
            file=sys.stderr,
        )
        return error.returncode or 1
    except OSError as error:
        print(f"\nERROR: {error}", file=sys.stderr)
        return 1
    except RuntimeError as error:
        print(f"\nERROR: {error}", file=sys.stderr)
        return 2

    artifact = find_twitch_artifact(host=host)
    if artifact is None:
        print(
            "\nERROR: Nuitka finished, but the Twitch executable was not found inside "
            f"{TWITCH_DIST_DIR}.",
            file=sys.stderr,
        )
        return 1

    install_addon_artifact(artifact, "twitch-alerts")
    print("\n" + "=" * 68)
    print(" TWITCH ADD-ON BUILD SUCCESSFUL")
    print("=" * 68)
    print(f"Artifact: {artifact}")
    print("Run this executable in a terminal; it handles first-run Twitch authentication.")
    print("Output directory: " + str(TWITCH_DIST_DIR))
    return 0


def clean_twitch_chat_output() -> None:
    """Clean only the optional Twitch chat add-on output directory."""
    if TWITCH_CHAT_DIST_DIR.exists():
        print(f"[build] Removing previous {TWITCH_CHAT_DIST_DIR}", flush=True)
        shutil.rmtree(TWITCH_CHAT_DIST_DIR)
    TWITCH_CHAT_DIST_DIR.mkdir(parents=True, exist_ok=True)


def make_twitch_chat_command(*, host: str, version: str) -> list[str]:
    """Build the optional Twitch chat connector as its own console executable."""
    output_name = TWITCH_CHAT_APP_NAME + (".exe" if host == "windows" else ".bin")
    command = [
        sys.executable,
        "-m",
        "nuitka",
        "--mode=onefile",
        "--output-dir=" + str(TWITCH_CHAT_DIST_DIR),
        "--output-filename=" + output_name,
        "--product-name=" + TWITCH_CHAT_PRODUCT_NAME,
        "--file-description=" + TWITCH_CHAT_FILE_DESCRIPTION,
        "--include-package=twitchAPI",
        "--include-package-data=certifi",
        "--include-package=rubber_ring",
        "--show-progress",
        "--assume-yes-for-downloads",
        "--remove-output",
    ]
    if host == "windows":
        command.extend([
            "--windows-console-mode=force",
            "--product-version=" + version,
            "--file-version=" + version,
        ])
    command.append(str(TWITCH_CHAT_SOURCE_FILE))
    return command


def find_twitch_chat_artifact(*, host: str) -> Path | None:
    expected_name = TWITCH_CHAT_APP_NAME + (".exe" if host == "windows" else ".bin")
    expected = TWITCH_CHAT_DIST_DIR / expected_name
    if expected.is_file():
        return expected
    return next((item for item in TWITCH_CHAT_DIST_DIR.rglob(expected_name) if item.is_file()), None)


def build_twitch_chat_addon(*, host: str, version: str, skip_install: bool) -> int:
    """Build the optional, separately launched Twitch chat bubble connector."""
    if not TWITCH_CHAT_SOURCE_FILE.is_file():
        print(f"ERROR: Could not find {TWITCH_CHAT_SOURCE_FILE.name} beside this builder.", file=sys.stderr)
        return 2
    print("=" * 68)
    print(" Rubber Ring Follower - optional Twitch chat add-on build")
    print("=" * 68)
    print(f"Host:    {platform.system()} ({sys.platform})")
    print(f"Python:  {sys.executable}")
    print(f"Source:  {TWITCH_CHAT_SOURCE_FILE}")
    print(f"Version: {version}")
    print("Mode:    one-file executable (console enabled)")
    try:
        ensure_nuitka(skip_install=skip_install)
        ensure_twitch_api(skip_install=skip_install)
        clean_twitch_chat_output()
        run(
            make_twitch_chat_command(host=host, version=version),
            description=f"Compiling optional Twitch chat add-on for {platform.system()}",
        )
    except subprocess.CalledProcessError as error:
        print(f"\nERROR: Twitch chat add-on build failed with exit code {error.returncode}.", file=sys.stderr)
        return error.returncode or 1
    except (OSError, RuntimeError) as error:
        print(f"\nERROR: {error}", file=sys.stderr)
        return 1

    artifact = find_twitch_chat_artifact(host=host)
    if artifact is None:
        print(f"ERROR: Twitch chat executable was not found inside {TWITCH_CHAT_DIST_DIR}.", file=sys.stderr)
        return 1
    install_addon_artifact(artifact, "twitch-chat")
    print("\nTWITCH CHAT ADD-ON BUILD SUCCESSFUL")
    print(f"Artifact: {artifact}")
    print("Run this executable separately when you want chat bubbles beside the cursor.")
    print(f"Output directory: {TWITCH_CHAT_DIST_DIR}")
    return 0


def ensure_audio_dependencies(*, skip_install: bool) -> None:
    """Install and verify SoundCard, NumPy and CFFI before compiling.

    SoundCard uses CFFI for its native audio backends. Verify that both the
    Python package and its compiled _cffi_backend extension can be imported.
    This gives a clear dependency error before Nuitka starts compiling.
    """
    check_code = (
        "from importlib.metadata import version; "
        "import cffi, _cffi_backend; "
        "parts=tuple(int(part) for part in version('numpy').split('.')[:2]); "
        f"assert version('SoundCard') == '{SOUNDCARD_VERSION}' and " 
        "(1, 26) <= parts < (2, 5) and "
        f"version('cffi') >= '{CFFI_REQUIREMENT.split('>=', 1)[1]}'"
    )
    check = subprocess.run(
        [sys.executable, "-c", check_code],
        cwd=SCRIPT_DIR,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    if check.returncode == 0:
        return

    install_hint = (
        f'"{sys.executable}" -m pip install '
        f'"soundcard=={SOUNDCARD_VERSION}" "{NUMPY_REQUIREMENT}" '
        f'"{CFFI_REQUIREMENT}"'
    )
    if skip_install:
        raise SystemExit(
            "Audio dependencies are missing or incompatible. Install them with: "
            + install_hint
        )

    run(
        [
            sys.executable,
            "-m",
            "pip",
            "install",
            "--upgrade",
            f"soundcard=={SOUNDCARD_VERSION}",
            NUMPY_REQUIREMENT,
            CFFI_REQUIREMENT,
        ],
        description=(
            f"Installing SoundCard {SOUNDCARD_VERSION}, compatible NumPy "
            f"({NUMPY_REQUIREMENT}) and CFFI ({CFFI_REQUIREMENT})"
        ),
    )

    verify = subprocess.run(
        [sys.executable, "-c", check_code],
        cwd=SCRIPT_DIR,
        check=False,
    )
    if verify.returncode != 0:
        raise RuntimeError(
            "Audio dependencies were installed, but CFFI or its native backend "
            "could not be imported. Run this command and check for errors: "
            + install_hint
        )


def clean_audio_visualizer_output() -> None:
    if AUDIO_VISUALIZER_DIST_DIR.exists():
        print(f"[build] Removing previous {AUDIO_VISUALIZER_DIST_DIR}", flush=True)
        shutil.rmtree(AUDIO_VISUALIZER_DIST_DIR)
    AUDIO_VISUALIZER_DIST_DIR.mkdir(parents=True, exist_ok=True)


def make_audio_visualizer_command(*, host: str, version: str) -> list[str]:
    """Create a console-enabled executable with native audio backends."""
    output_name = AUDIO_VISUALIZER_APP_NAME + (".exe" if host == "windows" else ".bin")
    command = [
        sys.executable, "-m", "nuitka", "--mode=onefile",
        "--output-dir=" + str(AUDIO_VISUALIZER_DIST_DIR),
        "--output-filename=" + output_name,
        "--product-name=" + AUDIO_VISUALIZER_PRODUCT_NAME,
        "--file-description=Real-time system audio and microphone spectrum visualizer",
        "--include-package=soundcard",
        "--include-package-data=soundcard",
        "--include-package=numpy",
        "--include-package=cffi",
        "--include-package=rubber_ring",
        "--show-progress",
        "--assume-yes-for-downloads",
        "--remove-output",
    ]
    if host == "windows":
        command.extend([
            "--windows-console-mode=force",
            "--product-version=" + version,
            "--file-version=" + version,
            "--include-module=soundcard.mediafoundation",
        ])
    elif host == "linux":
        command.append("--include-module=soundcard.pulseaudio")
    elif host == "macos":
        command.append("--include-module=soundcard.coreaudio")
    command.append(str(AUDIO_VISUALIZER_SOURCE_FILE))
    return command


def find_audio_visualizer_artifact(*, host: str) -> Path | None:
    expected_name = AUDIO_VISUALIZER_APP_NAME + (".exe" if host == "windows" else ".bin")
    expected = AUDIO_VISUALIZER_DIST_DIR / expected_name
    if expected.is_file():
        return expected
    for candidate in AUDIO_VISUALIZER_DIST_DIR.rglob(expected_name):
        if candidate.is_file():
            return candidate
    return None


def build_audio_visualizer(*, host: str, version: str, skip_install: bool) -> int:
    if not AUDIO_VISUALIZER_SOURCE_FILE.is_file():
        print(f"ERROR: Could not find {AUDIO_VISUALIZER_SOURCE_FILE.name} beside this builder.", file=sys.stderr)
        return 2
    print("=" * 68)
    print(" Rubber Ring Follower - audio visualizer build")
    print("=" * 68)
    print(f"Host:    {platform.system()} ({sys.platform})")
    print(f"Python:  {sys.executable}")
    print(f"Source:  {AUDIO_VISUALIZER_SOURCE_FILE}")
    print(f"Version: {version}")
    print("Mode:    one-file executable (console enabled)")
    try:
        ensure_nuitka(skip_install=skip_install)
        ensure_audio_dependencies(skip_install=skip_install)
        clean_audio_visualizer_output()
        run(
            make_audio_visualizer_command(host=host, version=version),
            description=f"Compiling audio visualizer for {platform.system()}",
        )
    except subprocess.CalledProcessError as error:
        print(f"\nERROR: Audio visualizer build failed with exit code {error.returncode}.", file=sys.stderr)
        return error.returncode or 1
    except (OSError, RuntimeError) as error:
        print(f"\nERROR: {error}", file=sys.stderr)
        return 1

    artifact = find_audio_visualizer_artifact(host=host)
    if artifact is None:
        print(f"ERROR: Audio visualizer executable was not found inside {AUDIO_VISUALIZER_DIST_DIR}.", file=sys.stderr)
        return 1
    install_addon_artifact(artifact, "audio-visualizer")
    print("\nAUDIO VISUALIZER BUILD SUCCESSFUL")
    print(f"Artifact: {artifact}")
    print("Run with --list-devices to inspect capture devices; --demo tests the overlay without audio.")
    return 0


def ensure_obs_companion_dependency(*, skip_install: bool) -> None:
    """Install the pinned OBS WebSocket v5 client used by the companion."""
    check = subprocess.run(
        [
            sys.executable, "-c",
            "from importlib.metadata import version; "
            f"assert version('obsws-python') == '{OBS_COMPANION_VERSION}'",
        ],
        cwd=SCRIPT_DIR,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )
    if check.returncode == 0:
        return
    install = f'"{sys.executable}" -m pip install "obsws-python=={OBS_COMPANION_VERSION}"'
    if skip_install:
        raise SystemExit(
            f"obsws-python {OBS_COMPANION_VERSION} is not installed. Install it with: {install}"
        )
    run(
        [sys.executable, "-m", "pip", "install", "--upgrade", f"obsws-python=={OBS_COMPANION_VERSION}"],
        description=f"Installing OBS WebSocket client {OBS_COMPANION_VERSION}",
    )


def clean_obs_companion_output() -> None:
    if OBS_COMPANION_DIST_DIR.exists():
        print(f"[build] Removing previous {OBS_COMPANION_DIST_DIR}", flush=True)
        shutil.rmtree(OBS_COMPANION_DIST_DIR)
    OBS_COMPANION_DIST_DIR.mkdir(parents=True, exist_ok=True)


def make_obs_companion_command(*, host: str, version: str) -> list[str]:
    """Create a one-file executable with visible manual diagnostics.

    The generic add-on host launches this executable without a console window on
    Windows, while direct Command Prompt launches remain attached and readable.
    """
    output_name = OBS_COMPANION_APP_NAME + (".exe" if host == "windows" else ".bin")
    command = [
        sys.executable, "-m", "nuitka", "--mode=onefile",
        "--output-dir=" + str(OBS_COMPANION_DIST_DIR),
        "--output-filename=" + output_name,
        "--product-name=" + OBS_COMPANION_PRODUCT_NAME,
        "--file-description=" + OBS_COMPANION_FILE_DESCRIPTION,
        "--include-package=obsws_python",
        "--include-package=websocket",
        "--include-package=rubber_ring",
        "--show-progress", "--assume-yes-for-downloads", "--remove-output",
    ]
    if host == "windows":
        command.extend([
            # A console makes manual launches diagnosable and keeps the CMD
            # session attached. The base app still hides managed add-ons with
            # CREATE_NO_WINDOW when it starts them from the control panel.
            "--windows-console-mode=force",
            "--product-version=" + version,
            "--file-version=" + version,
        ])
    command.append(str(OBS_COMPANION_SOURCE_FILE))
    return command


def find_obs_companion_artifact(*, host: str) -> Path | None:
    name = OBS_COMPANION_APP_NAME + (".exe" if host == "windows" else ".bin")
    expected = OBS_COMPANION_DIST_DIR / name
    if expected.is_file():
        return expected
    return next((item for item in OBS_COMPANION_DIST_DIR.rglob(name) if item.is_file()), None)


def build_obs_companion(*, host: str, version: str, skip_install: bool) -> int:
    """Build the optional OBS Companion executable discovered from the main app's addons/ directory."""
    if not OBS_COMPANION_SOURCE_FILE.is_file():
        print(f"ERROR: Missing {OBS_COMPANION_SOURCE_FILE}", file=sys.stderr)
        return 2
    print("=" * 68)
    print(" Rubber Ring Follower - OBS Companion build")
    print("=" * 68)
    print(f"Host:    {platform.system()} ({sys.platform})")
    print(f"Python:  {sys.executable}")
    print(f"Source:  {OBS_COMPANION_SOURCE_FILE}")
    print(f"Version: {version}")
    try:
        ensure_nuitka(skip_install=skip_install)
        ensure_obs_companion_dependency(skip_install=skip_install)
        clean_obs_companion_output()
        run(
            make_obs_companion_command(host=host, version=version),
            description=f"Compiling OBS Companion for {platform.system()}",
        )
    except subprocess.CalledProcessError as error:
        print(f"\nERROR: OBS Companion build failed with exit code {error.returncode}.", file=sys.stderr)
        return error.returncode or 1
    except (OSError, RuntimeError) as error:
        print(f"\nERROR: {error}", file=sys.stderr)
        return 1

    artifact = find_obs_companion_artifact(host=host)
    if artifact is None:
        print(f"ERROR: OBS Companion executable was not found inside {OBS_COMPANION_DIST_DIR}.", file=sys.stderr)
        return 1
    install_addon_artifact(artifact, "obs-companion")
    print("\nOBS COMPANION BUILD SUCCESSFUL")
    print(f"Artifact: {artifact}")
    print("The executable is also copied to dist/addons/obs-companion/ for automatic discovery.")
    print(f"Output directory: {OBS_COMPANION_DIST_DIR}")
    return 0



def clean_scheduler_output() -> None:
    if SCHEDULER_DIST_DIR.exists():
        print(f"[build] Removing previous {SCHEDULER_DIST_DIR}", flush=True)
        shutil.rmtree(SCHEDULER_DIST_DIR)
    SCHEDULER_DIST_DIR.mkdir(parents=True, exist_ok=True)


def make_scheduler_command(*, host: str, version: str) -> list[str]:
    """Build the reminder timer as a quiet, independent add-on process."""
    output_name = SCHEDULER_APP_NAME + (".exe" if host == "windows" else ".bin")
    command = [
        sys.executable, "-m", "nuitka", "--mode=onefile",
        "--output-dir=" + str(SCHEDULER_DIST_DIR),
        "--output-filename=" + output_name,
        "--product-name=" + SCHEDULER_PRODUCT_NAME,
        "--file-description=" + SCHEDULER_FILE_DESCRIPTION,
        "--include-package=rubber_ring",
        "--show-progress", "--assume-yes-for-downloads", "--remove-output",
    ]
    if host == "windows":
        command.extend([
            "--windows-console-mode=force",
            "--product-version=" + version,
            "--file-version=" + version,
        ])
    command.append(str(SCHEDULER_SOURCE_FILE))
    return command


def build_scheduler_addon(*, host: str, version: str, skip_install: bool) -> int:
    """Build the scheduler without adding another server or UI process."""
    if not SCHEDULER_SOURCE_FILE.is_file():
        print(f"ERROR: Missing {SCHEDULER_SOURCE_FILE}", file=sys.stderr)
        return 2
    try:
        ensure_nuitka(skip_install=skip_install)
        clean_scheduler_output()
        run(make_scheduler_command(host=host, version=version),
            description=f"Compiling Reminder Scheduler add-on for {platform.system()}")
    except subprocess.CalledProcessError as error:
        print(f"\nERROR: Reminder Scheduler build failed with exit code {error.returncode}.", file=sys.stderr)
        return error.returncode or 1
    except (OSError, RuntimeError) as error:
        print(f"\nERROR: {error}", file=sys.stderr)
        return 1

    name = SCHEDULER_APP_NAME + (".exe" if host == "windows" else ".bin")
    artifact = SCHEDULER_DIST_DIR / name
    if not artifact.is_file():
        print(f"ERROR: Reminder Scheduler executable not found: {artifact}", file=sys.stderr)
        return 1
    install_addon_artifact(artifact, "scheduler")
    print("\nREMINDER SCHEDULER ADD-ON BUILD SUCCESSFUL")
    print(f"Artifact: {artifact}")
    return 0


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
        # Explicit --onefile opt-in. Windows defaults to standalone.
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
        "--include-module=gpu_renderer",
        "--include-package=pyglet",
        "--include-package-data=pyglet",
        "--include-package=rubber_ring",
        "--include-data-dir=" + str(SCRIPT_DIR / "obs" / "browser_source") + "=obs/browser_source",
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



def package_windows_standalone(artifact: Path, version: str) -> Path:
    """Zip the complete Nuitka standalone directory and write its SHA-256."""
    if platform.system().lower() != "windows":
        raise RuntimeError("Windows standalone packaging can only run on Windows.")

    bundle_dir = artifact.parent
    if bundle_dir == DIST_DIR or not bundle_dir.is_dir():
        raise RuntimeError(
            "Nuitka standalone output folder was not found. Expected the executable "
            "inside a .dist directory."
        )

    release_dir = DIST_DIR / "release"
    release_dir.mkdir(parents=True, exist_ok=True)
    archive_stem = f"RubberRingFollower-windows-{platform.machine().lower()}-v{version}"
    archive_path = release_dir / f"{archive_stem}.zip"

    if archive_path.exists():
        archive_path.unlink()

    with ZipFile(archive_path, "w", ZIP_DEFLATED) as package:
        for path in sorted(bundle_dir.rglob("*")):
            if path.is_file():
                package.write(path, Path(APP_NAME) / path.relative_to(bundle_dir))

        # Include discovered add-ons beside the standalone app so the same
        # drop-in folder architecture works in the ZIP distribution.
        if ADDONS_RUNTIME_DIR.is_dir():
            for path in sorted(ADDONS_RUNTIME_DIR.rglob("*")):
                if path.is_file():
                    destination = Path(APP_NAME) / "addons" / path.relative_to(ADDONS_RUNTIME_DIR)
                    package.write(path, destination)

    digest = hashlib.sha256(archive_path.read_bytes()).hexdigest()
    checksum_path = archive_path.with_suffix(archive_path.suffix + ".sha256")
    checksum_path.write_text(
        f"{digest}  {archive_path.name}\n",
        encoding="utf-8",
    )
    print(f"Standalone package: {archive_path}")
    print(f"SHA-256: {digest}")
    return archive_path

def build_main_application(
    *,
    host: str,
    standalone: bool,
    debug_console: bool,
    version: str,
    skip_install: bool,
    experimental_nonwindows_build: bool,
) -> int:
    """Build the main desktop overlay for the current host platform."""
    missing_sources = [
        path.name for path in (SOURCE_FILE, GPU_RENDERER_SOURCE_FILE) if not path.is_file()
    ]
    if missing_sources:
        print(
            "ERROR: Missing required main-application source file(s): "
            + ", ".join(missing_sources)
            + ". Put build_rubber_ring.py, rubber_ring_web.pyw and gpu_renderer.py in the same folder.",
            file=sys.stderr,
        )
        return 2

    if host != "windows" and not experimental_nonwindows_build:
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

    if host != "windows" and experimental_nonwindows_build:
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
    print(f"Version: {version}")
    mode_label = (
        "standalone folder" if standalone
        else ("platform-aware app mode" if host in {"macos", "linux"} else "app/one-file")
    )
    print(f"Mode:    {mode_label}")
    print(f"Console: {'debug' if debug_console else 'normal GUI/default'}")

    try:
        ensure_nuitka(skip_install=skip_install)
        ensure_gpu_renderer(skip_install=skip_install)
        clean_previous_output()
        run(
            make_command(
                host=host,
                standalone=standalone,
                debug_console=debug_console,
                version=version,
            ),
            description=f"Compiling Rubber Ring Follower for {platform.system()}",
        )
    except subprocess.CalledProcessError as error:
        print(
            f"\nERROR: Main application build failed with exit code {error.returncode}.",
            file=sys.stderr,
        )
        return error.returncode or 1
    except OSError as error:
        print(f"\nERROR: {error}", file=sys.stderr)
        return 1
    except RuntimeError as error:
        print(f"\nERROR: {error}", file=sys.stderr)
        return 2

    artifact = find_artifact(host=host, standalone=standalone)
    if artifact is None:
        print(
            "\nERROR: Nuitka finished, but the expected executable/app bundle "
            f"was not found inside {DIST_DIR}.",
            file=sys.stderr,
        )
        return 1

    package_path = None
    if host == "windows" and standalone:
        try:
            package_path = package_windows_standalone(artifact, version)
        except (OSError, RuntimeError) as error:
            print(f"\nERROR: Could not package Windows standalone build: {error}", file=sys.stderr)
            return 1

    print("\nMAIN APPLICATION BUILD SUCCESSFUL")
    print(f"Artifact: {artifact}")
    if package_path is not None:
        print(f"Download package: {package_path}")
        print("Run RubberRingFollower.exe from the extracted RubberRingFollower folder; keep the other bundled files beside it.")
    print("When launched, the control panel is configured to open automatically.")
    print("Renderer: batched OpenGL (GPU where supported), with Tk fallback.")
    print("Set RUBBER_RING_RENDERER=tk to force the fallback renderer.")
    print("API address: http://127.0.0.1:8765")
    if host != "windows":
        print("WARNING: This is a compile-only experimental artifact; the overlay backend is Windows-only.")
    print(f"Output directory: {DIST_DIR}")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(
        description=(
            "Build all Rubber Ring Follower executables for the current host OS. "
            "With no target option, the main app and all optional add-ons are built."
        ),
        formatter_class=argparse.ArgumentDefaultsHelpFormatter,
    )
    targets = parser.add_mutually_exclusive_group()
    targets.add_argument(
        "--all",
        action="store_true",
        help="Build the main app and all five optional add-ons (this is also the default).",
    )
    targets.add_argument(
        "--main-only",
        action="store_true",
        help="Build only RubberRingFollower.",
    )
    targets.add_argument(
        "--twitch-addon",
        action="store_true",
        help="Build only twitch_auth.py as a one-file console executable.",
    )
    targets.add_argument(
        "--audio-visualizer",
        action="store_true",
        help="Build only audio_visualizer.py as a one-file console executable.",
    )
    targets.add_argument(
        "--twitch-chat",
        action="store_true",
        help="Build only twitch_chat_overlay.py as a separate one-file console executable.",
    )
    targets.add_argument(
        "--obs-companion",
        action="store_true",
        help="Build only the optional OBS WebSocket Companion executable.",
    )
    targets.add_argument(
        "--scheduler",
        action="store_true",
        help="Build only the independent reminder scheduler add-on.",
    )
    packaging_mode = parser.add_mutually_exclusive_group()
    packaging_mode.add_argument(
        "--standalone",
        action="store_true",
        help="Use a folder-based distribution for the main app (Windows defaults to one EXE).",
    )
    packaging_mode.add_argument(
        "--onefile",
        action="store_true",
        help="Opt in to a self-extracting one-file Windows executable. Not recommended for public downloads.",
    )
    parser.add_argument(
        "--debug-console",
        action="store_true",
        help="Keep/show console output for the main app where supported.",
    )
    parser.add_argument(
        "--skip-install",
        action="store_true",
        help="Do not install missing or incompatible build/runtime dependencies automatically.",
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
            "Allow the Windows-only main overlay to be compile-tested on macOS/Linux. "
            "This does not make the overlay runtime-compatible with those systems."
        ),
    )
    args = parser.parse_args()

    host = detect_host()
    if host not in {"windows", "macos", "linux"}:
        print(f"ERROR: Unsupported build host: {platform.system()}", file=sys.stderr)
        return 2
    if args.onefile and host != "windows":
        parser.error("--onefile is an opt-in Windows packaging mode only.")

    # No target selector means build the main app and every optional add-on.
    build_all = not (args.main_only or args.twitch_addon or args.audio_visualizer or args.twitch_chat or args.obs_companion or args.scheduler)
    if build_all:
        selected_targets = ["main", "twitch", "twitch-chat", "audio", "obs", "scheduler"]
    elif args.main_only:
        selected_targets = ["main"]
    elif args.twitch_addon:
        selected_targets = ["twitch"]
    elif args.twitch_chat:
        selected_targets = ["twitch-chat"]
    elif args.obs_companion:
        selected_targets = ["obs"]
    elif args.scheduler:
        selected_targets = ["scheduler"]
    else:
        selected_targets = ["audio"]

    if selected_targets != ["main"] and (args.standalone or args.onefile or args.debug_console):
        if not build_all:
            parser.error("--standalone and --debug-console apply only to the main application.")
        print(
            "[build] Note: --standalone/--onefile/--debug-console apply only to the main app; "
            "the companion executables keep their normal console settings.",
            flush=True,
        )

    if "main" in selected_targets:
        # Windows defaults to one self-contained EXE. The folder-based
        # standalone distribution (and its ZIP packaging) is opt-in only.
        use_standalone = bool(args.standalone)
        result = build_main_application(
            host=host,
            standalone=use_standalone,
            debug_console=args.debug_console,
            version=args.version,
            skip_install=args.skip_install,
            experimental_nonwindows_build=args.experimental_nonwindows_build,
        )
        if result != 0:
            return result

    if "twitch" in selected_targets:
        result = build_twitch_addon(
            host=host,
            version=args.version,
            skip_install=args.skip_install,
        )
        if result != 0:
            return result

    if "twitch-chat" in selected_targets:
        result = build_twitch_chat_addon(
            host=host,
            version=args.version,
            skip_install=args.skip_install,
        )
        if result != 0:
            return result

    if "audio" in selected_targets:
        result = build_audio_visualizer(
            host=host,
            version=args.version,
            skip_install=args.skip_install,
        )
        if result != 0:
            return result

    if "obs" in selected_targets:
        result = build_obs_companion(
            host=host,
            version=args.version,
            skip_install=args.skip_install,
        )
        if result != 0:
            return result

    if "scheduler" in selected_targets:
        result = build_scheduler_addon(
            host=host,
            version=args.version,
            skip_install=args.skip_install,
        )
        if result != 0:
            return result

    # The main standalone build is performed before the add-on builds. Repack
    # after all targets finish so the ZIP contains the complete drop-in addons/
    # tree rather than only whichever add-ons happened to exist beforehand.
    if build_all and host == "windows" and args.standalone:
        main_artifact = find_artifact(host=host, standalone=True)
        if main_artifact is None:
            print("ERROR: Main standalone executable disappeared before final packaging.", file=sys.stderr)
            return 1
        try:
            final_package = package_windows_standalone(main_artifact, args.version)
            print(f"[build] Final standalone package refreshed with all add-ons: {final_package}", flush=True)
        except (OSError, RuntimeError) as error:
            print(f"ERROR: Could not package final standalone build: {error}", file=sys.stderr)
            return 1

    print("\n" + "=" * 68)
    print(" ALL REQUESTED BUILDS COMPLETED SUCCESSFULLY")
    print("=" * 68)
    print(f"Host platform: {platform.system()}")
    print(f"Targets: {', '.join(selected_targets)}")
    print(f"Output directory: {DIST_DIR}")
    if "twitch-chat" in selected_targets:
        print(f"Optional Twitch chat executable: {TWITCH_CHAT_DIST_DIR}")
    if "obs" in selected_targets:
        print(f"OBS Companion executable: {OBS_COMPANION_DIST_DIR}")
    if "scheduler" in selected_targets:
        print(f"Reminder Scheduler executable: {SCHEDULER_DIST_DIR}")
    if host != "windows" and "main" in selected_targets:
        print("Note: the main overlay is an experimental compile-only artifact on this platform.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
