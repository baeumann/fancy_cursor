#!/usr/bin/env python3
"""Real-time audio spectrum visualizer for Rubber Ring Follower.

Captures the system output loopback where the audio backend supports it, or a
selected microphone/input device, then streams compact FFT level frames to the
local Rubber Ring API. Press Ctrl+C to stop the visualizer cleanly.
"""

from __future__ import annotations

import argparse
from datetime import datetime
import json
import math
import os
from pathlib import Path
import platform
import sys
import time
import traceback
import urllib.error
import urllib.request
from typing import Any

from rubber_ring.addon_sdk import connect_addon, default_config_path

APP_VERSION = "1.0.0"
DEFAULT_API = "http://127.0.0.1:8765"
SAMPLE_RATE = 48_000
BLOCK_SIZE = 2_048
MIN_FREQUENCY = 55.0
MAX_FREQUENCY = 14_000.0

ADDON_ID = "audio-visualizer"
ADDON_MANIFEST = {
    "name": "Audio Visualizer",
    "description": "Captures system or microphone audio and draws a spectrum beside the cursor.",
    "settings": [
        {"key": "source", "label": "Audio source", "type": "select", "default": "system", "options": [
            {"value": "system", "label": "System output"}, {"value": "microphone", "label": "Microphone / input device"}
        ]},
        {"key": "device", "label": "Device name (optional)", "type": "text", "default": "", "max_length": 200},
        {"key": "columns", "label": "Spectrum columns", "type": "number", "default": 24, "min": 12, "max": 32, "step": 1},
        {"key": "rows", "label": "Spectrum height", "type": "number", "default": 12, "min": 4, "max": 16, "step": 1},
        {"key": "sensitivity", "label": "Sensitivity", "type": "number", "default": 3.0, "min": 0.2, "max": 20, "step": 0.1},
        {"key": "fps", "label": "Update rate (FPS)", "type": "number", "default": 20, "min": 5, "max": 30, "step": 1},
        {"key": "color", "label": "Low-frequency color", "type": "text", "default": "#00FFAA", "max_length": 7},
        {"key": "accent_color", "label": "Mid-frequency color", "type": "text", "default": "#37BFFF", "max_length": 7},
        {"key": "peak_color", "label": "High-frequency color", "type": "text", "default": "#FF4BC8", "max_length": 7},
        {"key": "offset_x", "label": "Horizontal offset", "type": "number", "default": 150, "min": -1000, "max": 1000, "step": 1},
        {"key": "offset_y", "label": "Vertical offset", "type": "number", "default": 90, "min": -1000, "max": 1000, "step": 1},
    ],
    "actions": [{"id": "list-devices", "label": "List available audio devices", "description": "Prints the available capture devices to the add-on log.", "args": ["--list-devices"]}],
}


class VisualizerError(RuntimeError):
    """An expected capture, device, or API error."""


def load_audio_libraries() -> tuple[Any, Any]:
    try:
        import numpy as np
        import soundcard as sc
    except ImportError as exc:
        raise VisualizerError(
            "Audio dependencies are missing. Install them with: "
            'python -m pip install "soundcard==0.4.6" "numpy>=1.26,<2.5"'
        ) from exc
    return sc, np


def list_devices() -> int:
    sc, _ = load_audio_libraries()
    try:
        speakers = sc.all_speakers()
        microphones = sc.all_microphones(include_loopback=True)
    except Exception as exc:
        raise VisualizerError(f"Could not enumerate audio devices: {exc}") from exc

    print("Audio outputs:")
    for device in speakers:
        print(f"  [output]    {device.name}")
    print("\nAudio inputs:")
    for device in microphones:
        kind = "loopback" if bool(getattr(device, "isloopback", False)) else "input"
        print(f"  [{kind:8}] {device.name}")
    print("\nUse --device with a device name or distinctive part of its name.")
    return 0


def select_capture_device(sc: Any, source: str, requested_device: str | None) -> Any:
    """Pick a system loopback or input device appropriate for the host OS."""
    system = platform.system().lower()

    if source == "microphone":
        try:
            return sc.get_microphone(requested_device) if requested_device else sc.default_microphone()
        except Exception as exc:
            raise VisualizerError(f"Could not open microphone/input device: {exc}") from exc

    # SoundCard does not implement CoreAudio system-output loopback. On macOS,
    # a virtual input such as BlackHole can still be selected explicitly.
    if system == "darwin":
        if not requested_device:
            raise VisualizerError(
                "SoundCard cannot capture macOS system output directly. For system audio, "
                "install a virtual audio input such as BlackHole, route your output to it, "
                "then run with --source microphone --device \"BlackHole 2ch\". "
                "A physical microphone works with --source microphone."
            )
        try:
            return sc.get_microphone(requested_device)
        except Exception as exc:
            raise VisualizerError(f"Could not open the selected virtual audio input: {exc}") from exc

    try:
        loopbacks = [
            device for device in sc.all_microphones(include_loopback=True)
            if bool(getattr(device, "isloopback", False))
        ]
    except Exception as exc:
        raise VisualizerError(f"Could not enumerate system-audio loopback devices: {exc}") from exc

    if requested_device:
        try:
            device = sc.get_microphone(requested_device, include_loopback=True)
        except Exception as exc:
            raise VisualizerError(f"Could not open audio device '{requested_device}': {exc}") from exc
        if not bool(getattr(device, "isloopback", False)):
            raise VisualizerError(
                f"'{device.name}' is not reported as a loopback/monitor input. "
                "Use --source microphone for a normal input device."
            )
        return device

    if not loopbacks:
        if system == "linux":
            detail = "Enable a PulseAudio/PipeWire monitor source, then run --list-devices."
        else:
            detail = "Check that your default playback device exposes a WASAPI loopback input."
        raise VisualizerError(f"No system-audio loopback device was found. {detail}")

    try:
        speaker = sc.default_speaker()
        speaker_name = str(getattr(speaker, "name", "")).casefold()
        if speaker_name:
            for device in loopbacks:
                device_name = str(getattr(device, "name", "")).casefold()
                if speaker_name in device_name or device_name in speaker_name:
                    return device
    except Exception:
        pass

    # The first available monitor is preferable to silently switching to a mic.
    return loopbacks[0]


class SpectrumAnalyzer:
    """Precompute the FFT window and logarithmic band masks for low CPU use."""

    def __init__(self, np: Any, columns: int, sensitivity: float, sample_count: int) -> None:
        self.np = np
        self.columns = columns
        self.sensitivity = sensitivity
        self.sample_count = sample_count
        self.window = np.hanning(sample_count).astype(np.float32, copy=False)
        frequencies = np.fft.rfftfreq(sample_count, d=1.0 / SAMPLE_RATE)
        edges = np.geomspace(
            MIN_FREQUENCY,
            min(MAX_FREQUENCY, SAMPLE_RATE / 2.0),
            columns + 1,
        )
        self.band_masks = [
            (frequencies >= edges[index]) & (frequencies < edges[index + 1])
            for index in range(columns)
        ]
        self.normalization = 4.0 / max(1.0, float(self.window.sum()))

    def calculate(self, samples: Any, previous: list[float]) -> list[float]:
        """Return smoothed 0..1 levels for one captured audio block."""
        np = self.np
        data = np.asarray(samples, dtype=np.float32)
        if data.size == 0:
            return previous
        if data.ndim == 2:
            mono = data.mean(axis=1, dtype=np.float32)
        elif data.ndim == 1:
            mono = data
        else:
            raise VisualizerError(f"Unsupported audio block shape: {data.shape}")

        if mono.size < 16:
            return previous
        mono = np.nan_to_num(mono, copy=False, nan=0.0, posinf=0.0, neginf=0.0)

        # SoundCard returns exactly BLOCK_SIZE frames for record(numframes=...).
        # Rebuild the small analysis plan only if a backend unexpectedly changes it.
        if mono.size != self.sample_count:
            self.__init__(np, self.columns, self.sensitivity, int(mono.size))

        magnitudes = np.abs(np.fft.rfft(mono * self.window))
        levels: list[float] = []
        for index, mask in enumerate(self.band_masks):
            band = magnitudes[mask]
            if band.size:
                peak = float(np.max(band)) * self.normalization
                raw = max(0.0, peak - 0.003) * self.sensitivity
            else:
                raw = 0.0
            raw = min(1.0, max(0.0, raw))
            old = previous[index] if index < len(previous) else 0.0
            # Fast attack, slower decay keeps the bars lively without flicker.
            smooth = old * 0.42 + raw * 0.58 if raw > old else old * 0.78 + raw * 0.22
            levels.append(round(min(1.0, max(0.0, smooth)), 3))
        return levels


def calculate_levels(samples: Any, np: Any, columns: int, sensitivity: float,
                     previous: list[float]) -> list[float]:
    """Compatibility helper for one-off analysis and tests."""
    data = np.asarray(samples)
    sample_count = int(data.shape[0]) if data.ndim else 0
    analyzer = SpectrumAnalyzer(np, columns, sensitivity, max(16, sample_count))
    return analyzer.calculate(samples, previous)


def post_json(api_url: str, route: str, payload: dict[str, object], timeout: float = 1.0) -> None:
    body = json.dumps(payload, separators=(",", ":")).encode("utf-8")
    request = urllib.request.Request(
        api_url.rstrip("/") + route,
        data=body,
        headers={"Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            if response.status not in (200, 202):
                raise VisualizerError(f"Rubber Ring API returned HTTP {response.status}.")
    except urllib.error.HTTPError as exc:
        try:
            details = json.loads(exc.read().decode("utf-8")).get("error", exc.reason)
        except Exception:
            details = exc.reason
        raise VisualizerError(f"Rubber Ring API error ({exc.code}): {details}") from exc
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        raise VisualizerError(
            f"Cannot reach Rubber Ring at {api_url}. Start Rubber Ring Follower first. ({exc})"
        ) from exc


def check_api(api_url: str, *, wait_seconds: float = 10.0) -> None:
    """Wait briefly for Rubber Ring to start, then verify its local API."""
    url = api_url.rstrip("/") + "/health"
    deadline = time.monotonic() + max(0.0, wait_seconds)
    last_error: Exception | None = None

    while True:
        request = urllib.request.Request(url, method="GET")
        try:
            with urllib.request.urlopen(request, timeout=2.0) as response:
                result = json.loads(response.read().decode("utf-8"))
            if response.status == 200 and result.get("status") == "ok":
                return
            last_error = VisualizerError("The /health endpoint did not return status=ok.")
        except (urllib.error.URLError, TimeoutError, OSError, ValueError) as exc:
            last_error = exc

        if time.monotonic() >= deadline:
            raise VisualizerError(
                f"Rubber Ring API is not responding at {url}. Start Rubber Ring Follower "
                "first, then launch the audio visualizer. The visualizer waited "
                f"{max(0.0, wait_seconds):.0f} seconds."
            ) from last_error
        time.sleep(min(0.5, max(0.0, deadline - time.monotonic())))


def diagnostic_log_path() -> Path:
    """Return a per-user log path without writing beside the executable."""
    if os.name == "nt":
        base = Path(os.environ.get("LOCALAPPDATA", Path.home() / "AppData" / "Local"))
    else:
        base = Path(os.environ.get("XDG_STATE_HOME", Path.home() / ".local" / "state"))
    return base / "RubberRingFollower" / "logs" / "audio_visualizer.log"


def write_error_log(message: str, details: str = "") -> Path | None:
    """Persist startup/runtime failures so one-file builds are diagnosable."""
    path = diagnostic_log_path()
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a", encoding="utf-8") as handle:
            handle.write("\n" + "=" * 72 + "\n")
            handle.write(datetime.now().astimezone().isoformat(timespec="seconds") + "\n")
            handle.write(message.rstrip() + "\n")
            if details:
                handle.write(details.rstrip() + "\n")
        return path
    except OSError:
        return None


def pause_after_error(args: argparse.Namespace) -> None:
    """Keep a double-clicked console visible after a failure."""
    if getattr(args, "no_pause_on_error", False):
        return
    try:
        if sys.stdin is not None and sys.stdin.isatty():
            input("\nPress Enter to close this window...")
        elif os.name == "nt" and sys.stdout is not None and sys.stdout.isatty():
            import msvcrt
            print("\nPress any key to close this window...", flush=True)
            msvcrt.getch()
    except (EOFError, OSError):
        pass


def run_diagnostics(api_url: str) -> int:
    """Print actionable runtime details without starting continuous capture."""
    print("Rubber Ring Audio Visualizer - diagnostics")
    print(f"Platform: {platform.platform()}")
    print(f"Python:   {sys.version.split()[0]}")
    print(f"Executable: {sys.executable}")
    try:
        from importlib.metadata import version
        print(f"NumPy:    {version('numpy')}")
        print(f"SoundCard: {version('SoundCard')}")
        sc, _ = load_audio_libraries()
    except Exception as exc:
        print(f"Audio library import: FAILED ({exc})")
        return 1

    try:
        devices = sc.all_microphones(include_loopback=True)
        print(f"Audio devices: {len(devices)} found")
        for device in devices:
            kind = "loopback" if bool(getattr(device, "isloopback", False)) else "input"
            print(f"  [{kind:8}] {device.name}")
    except Exception as exc:
        print(f"Audio device enumeration: FAILED ({exc})")
        return 1

    try:
        check_api(api_url, wait_seconds=2.0)
        print(f"Rubber Ring API: OK ({api_url})")
    except VisualizerError as exc:
        print(f"Rubber Ring API: FAILED ({exc})")
        return 1
    print("Diagnostics completed successfully.")
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Visualize system audio or microphone input on the Rubber Ring overlay."
    )
    parser.add_argument("--source", choices=("system", "microphone"), default="system",
                        help="Capture all system playback or a microphone/input device (default: system).")
    parser.add_argument("--device", help="Audio device name or distinctive substring.")
    parser.add_argument("--list-devices", action="store_true", help="List available audio devices and exit.")
    parser.add_argument("--diagnose", action="store_true", help="Check audio imports, devices and the Rubber Ring API, then exit.")
    parser.add_argument("--no-pause-on-error", action="store_true", help="Do not wait for a key after an error.")
    parser.add_argument("--api-url", default=DEFAULT_API, help=f"Rubber Ring API URL (default: {DEFAULT_API}).")
    parser.add_argument("--config", default="", help="Settings file (default: the one the Rubber Ring panel uses).")
    parser.add_argument("--log-file", default="", help="Base-app add-on log path (stdout/stderr are captured by the manager).")
    parser.add_argument("--columns", type=int, default=24, help="Spectrum columns (12–32, default: 24).")
    parser.add_argument("--rows", type=int, default=12, help="Bar height in cells (4–16, default: 12).")
    parser.add_argument("--sensitivity", type=float, default=3.0, help="Audio sensitivity multiplier (0.2–20, default: 3).")
    parser.add_argument("--fps", type=int, default=20, help="Update rate (5–30 FPS, default: 20).")
    parser.add_argument("--color", default="#00FFAA", help="Low-frequency bar color (hex, default: #00FFAA).")
    parser.add_argument("--accent-color", default="#37BFFF", help="Mid-frequency color (hex).")
    parser.add_argument("--peak-color", default="#FF4BC8", help="High-frequency color (hex).")
    parser.add_argument("--offset-x", type=int, default=150, help="Horizontal offset from the cursor.")
    parser.add_argument("--offset-y", type=int, default=90, help="Vertical offset from the cursor.")
    parser.add_argument("--demo", action="store_true", help="Run a generated spectrum without capturing audio.")
    parser.add_argument("--version", action="version", version=f"Rubber Ring Audio Visualizer {APP_VERSION}")
    return parser


def run_demo(args: argparse.Namespace) -> int:
    import math as _math
    previous = [0.0] * args.columns
    tick = 0
    interval = 1.0 / args.fps
    print("Demo spectrum active. Press Ctrl+C to stop.")
    try:
        while True:
            started = time.monotonic()
            levels = [
                min(1.0, max(0.0, 0.08 + 0.72 * (0.5 + 0.5 * _math.sin(tick * 0.19 + i * 0.42))))
                for i in range(args.columns)
            ]
            previous = [old * 0.35 + new * 0.65 for old, new in zip(previous, levels)]
            post_json(args.api_url, "/visualizer/frame", frame_payload(args, previous))
            tick += 1
            time.sleep(max(0.0, interval - (time.monotonic() - started)))
    except KeyboardInterrupt:
        print("\nStopping visualizer…")
    finally:
        try:
            post_json(args.api_url, "/visualizer/stop", {"visible": False})
        except VisualizerError:
            pass
    return 0


def frame_payload(args: argparse.Namespace, levels: list[float]) -> dict[str, object]:
    return {
        "levels": levels,
        "rows": args.rows,
        "pixel_size": 5,
        "color": args.color,
        "accent_color": args.accent_color,
        "peak_color": args.peak_color,
        "visible": True,
        "offset_x": args.offset_x,
        "offset_y": args.offset_y,
        "wobble": True,
    }


def run_capture(args: argparse.Namespace) -> int:
    sc, np = load_audio_libraries()
    check_api(args.api_url)
    device = select_capture_device(sc, args.source, args.device)
    columns = args.columns
    previous = [0.0] * columns
    analyzer = SpectrumAnalyzer(np, columns, args.sensitivity, BLOCK_SIZE)
    interval = 1.0 / args.fps

    print(f"Rubber Ring Audio Visualizer {APP_VERSION}")
    print(f"Source: {device.name} ({'system loopback' if bool(getattr(device, 'isloopback', False)) else 'input'})")
    print(f"Spectrum: {columns} columns × {args.rows} rows, {args.fps} FPS")
    print("Capturing audio. Press Ctrl+C to stop.")

    post_json(args.api_url, "/visualizer/frame", frame_payload(args, previous))
    try:
        with device.recorder(samplerate=SAMPLE_RATE, blocksize=BLOCK_SIZE) as recorder:
            while True:
                started = time.monotonic()
                samples = recorder.record(numframes=BLOCK_SIZE)
                previous = analyzer.calculate(samples, previous)
                post_json(args.api_url, "/visualizer/frame", frame_payload(args, previous))
                elapsed = time.monotonic() - started
                if elapsed < interval:
                    time.sleep(interval - elapsed)
    except KeyboardInterrupt:
        print("\nStopping visualizer…")
    finally:
        try:
            post_json(args.api_url, "/visualizer/stop", {"visible": False})
        except VisualizerError:
            pass
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    config_file = args.config or str(default_config_path(ADDON_ID, None, args.api_url) or "")
    if config_file:
        try:
            stored = json.loads(Path(config_file).read_text(encoding="utf-8"))
            if isinstance(stored, dict):
                for key in ("source", "device", "columns", "rows", "sensitivity", "fps", "color", "accent_color", "peak_color", "offset_x", "offset_y"):
                    if key in stored:
                        setattr(args, key, stored[key])
        except (OSError, json.JSONDecodeError):
            pass
    if not 12 <= args.columns <= 32:
        parser.error("--columns must be between 12 and 32.")
    if not 4 <= args.rows <= 16:
        parser.error("--rows must be between 4 and 16.")
    if not 0.2 <= args.sensitivity <= 20:
        parser.error("--sensitivity must be between 0.2 and 20.")
    if not 5 <= args.fps <= 30:
        parser.error("--fps must be between 5 and 30.")
    for name in ("color", "accent_color", "peak_color"):
        value = getattr(args, name)
        if not isinstance(value, str) or not __import__("re").fullmatch(r"#[0-9A-Fa-f]{6}", value):
            parser.error(f"--{name.replace('_', '-')} must be a six-digit hex color, e.g. #00FFAA.")

    try:
        if args.list_devices:
            return list_devices()
        if args.diagnose:
            return run_diagnostics(args.api_url)
        connect_addon(ADDON_MANIFEST, api_url=args.api_url, addon_id=ADDON_ID, restart_on_config=True)
        if args.demo:
            check_api(args.api_url)
            return run_demo(args)
        return run_capture(args)
    except KeyboardInterrupt:
        print("\nAudio visualizer cancelled.", file=sys.stderr)
        return 130
    except VisualizerError as error:
        message = f"ERROR: {error}"
        print(message, file=sys.stderr, flush=True)
        log_path = write_error_log(message, traceback.format_exc())
        if log_path:
            print(f"Diagnostic log: {log_path}", file=sys.stderr, flush=True)
        pause_after_error(args)
        return 2
    except Exception as error:
        details = traceback.format_exc()
        message = f"Audio visualizer stopped: {type(error).__name__}: {error}"
        print(message, file=sys.stderr, flush=True)
        print(details, file=sys.stderr, flush=True)
        log_path = write_error_log(message, details)
        if log_path:
            print(f"Diagnostic log: {log_path}", file=sys.stderr, flush=True)
        pause_after_error(args)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
