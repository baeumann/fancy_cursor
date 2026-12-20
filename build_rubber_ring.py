#!/usr/bin/env python3
"""Build Rubber Ring Follower with Nuitka for the current host platform.

Usage (from the folder containing this file):
    python build_rubber_ring.py                    # build all four executables
    python build_rubber_ring.py --main-only        # build only the desktop overlay
    python build_rubber_ring.py --twitch-addon     # build the Twitch alerts connector
    python build_rubber_ring.py --twitch-chat      # build the optional chat overlay connector
    python build_rubber_ring.py --audio-visualizer # build only the audio visualizer

The main app uses a batched Pyglet/OpenGL renderer when available and keeps
its original Tk canvas as an automatic fallback.

Optional: --standalone (folder bundle), --debug-console, --version 1.2.0.0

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
    print("\nAUDIO VISUALIZER BUILD SUCCESSFUL")
    print(f"Artifact: {artifact}")
    print("Run with --list-devices to inspect capture devices; --demo tests the overlay without audio.")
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
        "--include-module=gpu_renderer",
        "--include-package=pyglet",
        "--include-package-data=pyglet",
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
    if standalone:
        # Pin the standalone folder name so the packaging step can locate
        # the executable and all bundled DLL/PYD dependencies deterministically.
        command.append("--output-folder-name=RubberRingFollower.dist")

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
        if standalone:
            candidates = [
                DIST_DIR / f"{APP_NAME}.dist" / f"{APP_NAME}.exe",
                *sorted(
                    DIST_DIR.rglob(f"{APP_NAME}.exe"),
                    key=lambda item: (0 if item.parent.name.lower().endswith(".dist") else 1, len(item.parts)),
                ),
            ]
        else:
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
    """Create and verify a Windows ZIP containing the EXE and every Nuitka runtime file.

    Nuitka standalone output is a <name>.dist directory. The executable must be
    present in that directory alongside its .dll/.pyd dependencies. We explicitly
    include the executable and verify the ZIP central directory before reporting
    success, so dependency-only archives cannot be published.
    """
    if detect_host() != "windows":
        raise RuntimeError("Windows standalone packaging can only run on Windows.")
    if not artifact.is_file() or artifact.suffix.lower() != ".exe":
        raise RuntimeError(f"Expected a Windows executable, got: {artifact}")

    bundle_dir = artifact.parent
    if bundle_dir == DIST_DIR or not bundle_dir.is_dir():
        raise RuntimeError(
            "Nuitka standalone folder was not found. Expected RubberRingFollower.exe "
            "inside the RubberRingFollower.dist directory."
        )

    # For this build, make sure the output file is actually inside the .dist bundle.
    if not bundle_dir.name.lower().endswith(".dist"):
        raise RuntimeError(
            f"Executable was found outside a Nuitka .dist folder: {artifact}. "
            "Refusing to publish an incomplete runtime package."
        )

    exe_name = "RubberRingFollower.exe"
    exe_path = bundle_dir / exe_name
    if artifact.resolve() != exe_path.resolve():
        raise RuntimeError(
            f"Nuitka output name mismatch. Expected {exe_path}, found {artifact}."
        )
    if artifact.stat().st_size <= 0:
        raise RuntimeError("RubberRingFollower.exe is empty; refusing to package it.")

    release_dir = DIST_DIR / "release"
    release_dir.mkdir(parents=True, exist_ok=True)
    archive_stem = f"RubberRingFollower-windows-{platform.machine().lower()}-v{version}"
    archive_path = release_dir / f"{archive_stem}.zip"
    checksum_path = archive_path.with_suffix(archive_path.suffix + ".sha256")
    archive_path.unlink(missing_ok=True)
    checksum_path.unlink(missing_ok=True)

    files = sorted(path for path in bundle_dir.rglob("*") if path.is_file())
    relative_files = {path.relative_to(bundle_dir).as_posix() for path in files}
    if exe_name not in relative_files:
        raise RuntimeError(
            "The Nuitka bundle contains runtime DLL/PYD files but no "
            "RubberRingFollower.exe. Refusing to create a broken ZIP."
        )

    with ZipFile(archive_path, "w", compression=ZIP_DEFLATED, compresslevel=6) as zf:
        for path in files:
            zf.write(path, path.relative_to(bundle_dir).as_posix())

    # Re-open the archive; verify CRCs and the exact executable entry.
    with ZipFile(archive_path, "r") as zf:
        names = set(zf.namelist())
        bad_member = zf.testzip()
        if bad_member:
            archive_path.unlink(missing_ok=True)
            raise RuntimeError(f"ZIP CRC validation failed for {bad_member}.")
        if exe_name not in names:
            archive_path.unlink(missing_ok=True)
            raise RuntimeError(
                "Packaging validation failed: RubberRingFollower.exe is not at the ZIP root."
            )
        exe_info = zf.getinfo(exe_name)
        if exe_info.file_size <= 0:
            archive_path.unlink(missing_ok=True)
            raise RuntimeError("The EXE entry in the ZIP is empty.")

    digest = hashlib.sha256(archive_path.read_bytes()).hexdigest()
    checksum_path.write_text(f"{digest}  {archive_path.name}\n", encoding="utf-8")
    print(f"[package] Windows standalone ZIP: {archive_path}")
    print(f"[package] ZIP root contains {exe_name} ({exe_info.file_size:,} bytes)")
    print(f"[package] Runtime support files: {len(files) - 1}")
    print(f"[package] SHA-256: {digest}")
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

    checksum_path = None
    if host == "windows" and not standalone:
        # The default Windows release is one directly downloadable executable.
        # Generate a checksum alongside it; no dependency ZIP is created.
        digest = hashlib.sha256(artifact.read_bytes()).hexdigest()
        checksum_path = artifact.with_suffix(artifact.suffix + ".sha256")
        checksum_path.write_text(
            f"{digest}  {artifact.name}\n", encoding="utf-8"
        )

    print("\nMAIN APPLICATION BUILD SUCCESSFUL")
    print(f"Artifact: {artifact}")
    if checksum_path is not None:
        print(f"SHA-256:  {checksum_path}")
        print("Distribution: one self-contained EXE; no DLL/PYD folder or ZIP required.")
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
            "With no target option, the main app, Twitch alerts, optional Twitch chat and audio visualizer are built."
        ),
        formatter_class=argparse.ArgumentDefaultsHelpFormatter,
    )
    targets = parser.add_mutually_exclusive_group()
    targets.add_argument(
        "--all",
        action="store_true",
        help="Build all four executables (this is also the default).",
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
    packaging_mode = parser.add_mutually_exclusive_group()
    packaging_mode.add_argument(
        "--standalone",
        action="store_true",
        help="Use a folder-based distribution for the main app (optional; Windows default is a single EXE).",
    )
    packaging_mode.add_argument(
        "--onefile",
        action="store_true",
        help="Build one self-contained Windows EXE (the default on Windows).",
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

    # No target selector means build all four. --all is an explicit alias.
    build_all = not (args.main_only or args.twitch_addon or args.audio_visualizer or args.twitch_chat)
    selected_targets = (
        ["main", "twitch", "twitch-chat", "audio"] if build_all
        else (["main"] if args.main_only
              else (["twitch"] if args.twitch_addon
                    else (["twitch-chat"] if args.twitch_chat else ["audio"])))
    )

    if selected_targets != ["main"] and (args.standalone or args.onefile or args.debug_console):
        if not build_all:
            parser.error("--standalone, --onefile and --debug-console apply only to the main application.")
        print(
            "[build] Note: --standalone/--onefile/--debug-console apply only to the main app; "
            "the companion executables keep their normal console settings.",
            flush=True,
        )

    if args.onefile and host != "windows":
        parser.error("--onefile is an opt-in Windows packaging mode only.")

    if "main" in selected_targets:
        # Windows defaults to a single self-contained EXE. Folder-based standalone
        # output is available only when explicitly requested with --standalone.
        use_standalone = args.standalone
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

    print("\n" + "=" * 68)
    print(" ALL REQUESTED BUILDS COMPLETED SUCCESSFULLY")
    print("=" * 68)
    print(f"Host platform: {platform.system()}")
    print(f"Targets: {', '.join(selected_targets)}")
    print(f"Output directory: {DIST_DIR}")
    if "twitch-chat" in selected_targets:
        print(f"Optional Twitch chat executable: {TWITCH_CHAT_DIST_DIR}")
    if host != "windows" and "main" in selected_targets:
        print("Note: the main overlay is an experimental compile-only artifact on this platform.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
