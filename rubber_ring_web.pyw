"""Rubber Ring Follower with a local browser control panel and reminders.

Run on Windows. The local control panel opens automatically in the default browser.
Reminders are saved locally in the current user's application-data folder.
"""

from __future__ import annotations

import copy
import ctypes
from ctypes import wintypes
from dataclasses import dataclass
from datetime import date, datetime
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
import os
from pathlib import Path
import queue
import re
import struct
import subprocess
import sys
import threading
import time
import tkinter as tk
from typing import Any
import wave
from io import BytesIO
from tkinter import messagebox
from urllib.parse import parse_qs, unquote, urlparse
import uuid
import webbrowser

# The GPU module is optional at startup. If Nuitka packaging, a graphics
# driver, or an OpenGL import fails, keep the Tk fallback available.
try:
    from gpu_renderer import PygletCanvas
    GPU_RENDERER_IMPORT_ERROR: Exception | None = None
except Exception as gpu_import_error:  # pragma: no cover - target-dependent
    PygletCanvas = None  # type: ignore[assignment,misc]
    GPU_RENDERER_IMPORT_ERROR = gpu_import_error

try:
    import winsound
except ImportError:  # pragma: no cover - only available on Windows
    winsound = None

# Add-ons are independent processes. The base app owns the only HTTP server,
# the shared event state and the extension points used by add-on settings UI.
# Keep imports isolated: a profile/renderer import problem must not disable the
# add-on host and make the entire Add-ons panel report "Unavailable".
try:
    from rubber_ring.addons import AddonHost
    ADDON_HOST_IMPORT_ERROR: Exception | None = None
except Exception as addon_host_import_error:  # pragma: no cover - damaged optional package
    AddonHost = None  # type: ignore[assignment,misc]
    ADDON_HOST_IMPORT_ERROR = addon_host_import_error

try:
    from rubber_ring.profiles import ProfileStore
    from rubber_ring.service import RuntimeState
    RUNTIME_IMPORT_ERROR: Exception | None = None
except Exception as runtime_import_error:  # pragma: no cover - damaged optional package
    ProfileStore = None  # type: ignore[assignment,misc]
    RuntimeState = None  # type: ignore[assignment,misc]
    RUNTIME_IMPORT_ERROR = runtime_import_error


# ---------------------------------------------------------------------------
# Configuration
# ---------------------------------------------------------------------------

DEFAULT_TEXT = "SYSTEM ONLINE • "
DEFAULT_COLOR = "#00FFAA"
BACKGROUND_KEY = "#010101"
FONT = ("Consolas", 12, "bold")
OUTLINE_FONT = ("Consolas", 12, "bold")
RING_RADIUS = 44
MAX_TEXT_LENGTH = 200
MAX_ALERT_TITLE_LENGTH = 80
MAX_HORIZONTAL_TEXT_LENGTH = 200
MAX_PIXEL_ROWS = 32
MAX_PIXEL_COLUMNS = 32
MAX_PIXEL_COUNT = 512
MAX_SOUND_STEPS = 24
SOUND_SAMPLE_RATE = 22050

# Compact sound matrices: 1=C5, 2=D5, 3=E5, 4=G5, 5=A5,
# 6=C6, 7=D6, 8=G6, and 0=silence.
SOUND_NOTE_CODES = {
    "1": "C5", "2": "D5", "3": "E5", "4": "G5",
    "5": "A5", "6": "C6", "7": "D6", "8": "G6",
}
SOUND_PRESETS: dict[str, dict[str, object]] = {
    "soothing": {"matrix": "1343", "step_ms": 230, "volume": 0.18},
    "chime": {"matrix": "64", "step_ms": 210, "volume": 0.22},
    "soft": {"matrix": "343", "step_ms": 190, "volume": 0.16},
    "success": {"matrix": "1346", "step_ms": 150, "volume": 0.20},
    "alert": {"matrix": "565", "step_ms": 170, "volume": 0.22},
}

# Ring movement
STIFFNESS = 0.42
DAMPING = 0.55
SPIN_SPEED = 0.015

# High-contrast outline: eight dark copies are drawn behind each character.
OUTLINE_COLOR = "#000000"
OUTLINE_OFFSETS = (
    (-1.35, 0.0), (1.35, 0.0), (0.0, -1.35), (0.0, 1.35),
    (-0.95, -0.95), (0.95, -0.95), (-0.95, 0.95), (0.95, 0.95),
)

# Local web server. It is intentionally bound to loopback only.
API_HOST = "127.0.0.1"
API_PORT = 8765
VK_LBUTTON = 0x01
VK_RBUTTON = 0x02
VK_MBUTTON = 0x04

# Persist reminders in the user's writable application-data directory.
APP_DATA_DIR = Path(os.environ.get("APPDATA", str(Path.home()))) / "RubberRingFollower"
ALERTS_FILE = APP_DATA_DIR / "alerts.json"
UI_SETTINGS_FILE = APP_DATA_DIR / "ui_settings.json"
MIN_UI_SCALE = 0.75
MAX_UI_SCALE = 2.0

# Windows virtual-screen metrics
SM_XVIRTUALSCREEN = 76
SM_YVIRTUALSCREEN = 77
SM_CXVIRTUALSCREEN = 78
SM_CYVIRTUALSCREEN = 79
SM_CMONITORS = 80

# Per-monitor DPI awareness keeps GetSystemMetrics, GetCursorPos and the
# OpenGL overlay window in the same physical-pixel coordinate space. This is
# especially important when monitors use different Windows scaling settings.
DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = ctypes.c_void_p(-4)

# Window styles
GWL_EXSTYLE = -20
WS_EX_TRANSPARENT = 0x00000020
WS_EX_TOOLWINDOW = 0x00000080
WS_EX_APPWINDOW = 0x00040000
WS_EX_LAYERED = 0x00080000
WS_EX_NOACTIVATE = 0x08000000

# Global emergency-exit shortcut. The overlay is click-through and borderless,
# so it must remain closable even when its browser panel is not open.
MOD_ALT = 0x0001
MOD_CONTROL = 0x0002
MOD_NOREPEAT = 0x4000
VK_F12 = 0x7B
WM_HOTKEY = 0x0312
WM_QUIT = 0x0012
EXIT_HOTKEY_ID = 0x5252

update_queue: queue.Queue[dict[str, object]] = queue.Queue()
sound_queue: queue.Queue[dict[str, object] | None] = queue.Queue()
renderer_runtime: dict[str, object] = {
    "backend": "starting",
    "info": "Renderer has not initialized yet.",
    "ui_scale": 1.0,
    "ui_scale_source": "not initialized",
    "fps": 0.0,
    "frame_ms": 0.0,
    "render_ms": 0.0,
    "objects": 0,
}

# Combined alerts use a generation token so an expired timer from an older
# alert can never hide a newer one. The lock also serializes simultaneous API
# requests and timer callbacks.
_overlay_alert_lock = threading.RLock()
_overlay_alert_generation = 0
_overlay_alert_timer: threading.Timer | None = None

# Additional independently controlled overlay layers. The pixel map is an
# 8-bit sprite grid: "." is transparent and all other characters use palette colors.
DEFAULT_HORIZONTAL_STATE: dict[str, object] = {
    "text": "",
    "color": "#FFFFFF",
    "visible": False,
    "offset_x": 0,
    "offset_y": 70,
}
DEFAULT_PIXEL_MAP_STATE: dict[str, object] = {
    "rows": [
        ".####...",
        "######..",
        "##..##..",
        "########",
        ".######.",
        "..####..",
        "..#..#..",
        ".##..##.",
    ],
    "palette": {"#": "#00FFAA"},
    "pixel_size": 7,
    "visible": False,
    "offset_x": 76,
    "offset_y": -18,
    "wobble": True,
}
_visual_state_lock = threading.RLock()
horizontal_state = copy.deepcopy(DEFAULT_HORIZONTAL_STATE)
pixel_map_state = copy.deepcopy(DEFAULT_PIXEL_MAP_STATE)

# Audio visualizer frames are deliberately coalesced into a one-item queue.
# If capture runs faster than Tk can paint, only the newest frame is retained.
DEFAULT_VISUALIZER_STATE: dict[str, object] = {
    "levels": [],
    "rows": 12,
    "pixel_size": 5,
    "color": "#00FFAA",
    "accent_color": "#37BFFF",
    "peak_color": "#FF4BC8",
    "visible": False,
    "offset_x": 150,
    "offset_y": 90,
    "wobble": True,
}
_visualizer_state_lock = threading.RLock()
visualizer_state = copy.deepcopy(DEFAULT_VISUALIZER_STATE)
visualizer_frame_queue: queue.Queue[dict[str, object]] = queue.Queue(maxsize=1)

# Twitch chat is an optional, independent overlay layer. It stays empty unless
# the separate RubberRingTwitchChat add-on sends messages to POST /chat.
CHAT_MAX_MESSAGES = 7
CHAT_MAX_USERNAME_LENGTH = 32
CHAT_MAX_MESSAGE_LENGTH = 500
CHAT_BUBBLE_WIDTH = 340
CHAT_DEFAULT_DURATION = 15.0
CHAT_BUBBLE_GAP = 8
_chat_lock = threading.RLock()
_chat_messages: list[dict[str, object]] = []


# ---------------------------------------------------------------------------
# Reminder storage and scheduling
# ---------------------------------------------------------------------------

class AlertStore:
    """Thread-safe JSON persistence for reminder definitions."""

    def __init__(self, path: Path) -> None:
        self.path = path
        self.lock = threading.RLock()
        self.alerts: list[dict[str, object]] = []
        self._load()

    def _load(self) -> None:
        with self.lock:
            try:
                raw = json.loads(self.path.read_text(encoding="utf-8"))
                if isinstance(raw, list):
                    self.alerts = [item for item in raw if isinstance(item, dict)]
                else:
                    self.alerts = []
            except FileNotFoundError:
                self.alerts = []
            except (OSError, json.JSONDecodeError):
                # Preserve a usable app even if the reminder file is damaged.
                self.alerts = []

    def _save(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        temporary = self.path.with_suffix(".tmp")
        temporary.write_text(
            json.dumps(self.alerts, ensure_ascii=False, indent=2),
            encoding="utf-8",
        )
        temporary.replace(self.path)

    def list_alerts(self) -> list[dict[str, object]]:
        with self.lock:
            return [dict(alert) for alert in self.alerts]

    def add(self, title: str, time_text: str, repeat: str, date_text: str | None, sound: str = "soothing") -> dict[str, object]:
        title = title.strip()
        if not title:
            raise ValueError("Please enter a reminder name.")
        if len(title) > MAX_ALERT_TITLE_LENGTH:
            raise ValueError(f"Reminder names must be {MAX_ALERT_TITLE_LENGTH} characters or fewer.")
        if not re.fullmatch(r"(?:[01]\d|2[0-3]):[0-5]\d", time_text):
            raise ValueError("Choose a valid reminder time.")
        if repeat not in {"daily", "weekdays", "once"}:
            raise ValueError("Choose daily, weekdays, or one-time repetition.")
        sound = sound.strip().lower()
        if sound not in SOUND_PRESETS:
            raise ValueError("Choose a supported notification sound: " + ", ".join(SOUND_PRESETS) + ".")

        if repeat == "once":
            if not date_text:
                raise ValueError("Choose a date for a one-time reminder.")
            try:
                reminder_date = date.fromisoformat(date_text)
            except ValueError as error:
                raise ValueError("Choose a valid date for the reminder.") from error
            if reminder_date < date.today():
                raise ValueError("The reminder date cannot be in the past.")
        else:
            date_text = None

        alert: dict[str, object] = {
            "id": uuid.uuid4().hex,
            "title": title,
            "time": time_text,
            "repeat": repeat,
            "date": date_text,
            "sound": sound,
            "enabled": True,
            "completed": False,
            "last_fired": "",
        }
        with self.lock:
            self.alerts.append(alert)
            self._save()
        return dict(alert)

    def toggle(self, alert_id: str) -> dict[str, object] | None:
        with self.lock:
            for alert in self.alerts:
                if alert.get("id") == alert_id:
                    alert["enabled"] = not bool(alert.get("enabled", True))
                    if alert["enabled"]:
                        alert["completed"] = False
                    self._save()
                    return dict(alert)
        return None

    def delete(self, alert_id: str) -> bool:
        with self.lock:
            original_count = len(self.alerts)
            self.alerts = [item for item in self.alerts if item.get("id") != alert_id]
            changed = len(self.alerts) != original_count
            if changed:
                self._save()
            return changed

    def claim_due(self, now: datetime) -> list[dict[str, object]]:
        """Mark reminders due in this minute and return them exactly once."""
        due: list[dict[str, object]] = []
        current_date = now.date().isoformat()
        current_minute = now.strftime("%H:%M")
        fire_key = f"{current_date} {current_minute}"

        with self.lock:
            changed = False
            for alert in self.alerts:
                if not alert.get("enabled", True) or alert.get("completed", False):
                    continue
                if alert.get("time") != current_minute:
                    continue

                repeat = alert.get("repeat")
                is_scheduled_day = (
                    repeat == "daily"
                    or (repeat == "weekdays" and now.weekday() < 5)
                    or (repeat == "once" and alert.get("date") == current_date)
                )
                if not is_scheduled_day or alert.get("last_fired") == fire_key:
                    continue

                alert["last_fired"] = fire_key
                if repeat == "once":
                    alert["enabled"] = False
                    alert["completed"] = True
                due.append(dict(alert))
                changed = True

            if changed:
                self._save()
        return due


alert_store = AlertStore(ALERTS_FILE)


# ---------------------------------------------------------------------------
# Notification sound engine
# ---------------------------------------------------------------------------

def _note_frequency(note: str) -> float:
    """Convert a note such as C5 or F#5 to its equal-tempered frequency."""
    match = re.fullmatch(r"([A-G])(#?)([3-7])", note.upper())
    if not match:
        raise ValueError(f"Invalid note '{note}'. Use notes such as C5, E5, or F#5.")
    letter, sharp, octave_text = match.groups()
    semitones = {"C": 0, "D": 2, "E": 4, "F": 5, "G": 7, "A": 9, "B": 11}
    midi_note = (int(octave_text) + 1) * 12 + semitones[letter] + (1 if sharp else 0)
    return 440.0 * (2.0 ** ((midi_note - 69) / 12.0))


def normalize_sound_payload(payload: object) -> dict[str, object]:
    """Validate a small preset or note-matrix sound request."""
    if not isinstance(payload, dict):
        raise ValueError("The request body must be a JSON object.")

    preset_name: str | None = None
    if "preset" in payload:
        if "matrix" in payload:
            raise ValueError("Send either preset or matrix, not both.")
        preset_name = str(payload["preset"]).strip().lower()
        preset = SOUND_PRESETS.get(preset_name)
        if preset is None:
            raise ValueError("Unknown sound preset. Available: " + ", ".join(SOUND_PRESETS) + ".")
        matrix = str(preset["matrix"])
        default_step_ms = int(preset["step_ms"])
        default_volume = float(preset["volume"])
    elif "matrix" in payload:
        matrix = str(payload["matrix"]).strip()
        default_step_ms = 180
        default_volume = 0.18
    else:
        raise ValueError("Provide a sound preset or a compact sound matrix.")

    if not matrix or len(matrix) > MAX_SOUND_STEPS * 5:
        raise ValueError(f"Sound matrix must contain 1 to {MAX_SOUND_STEPS} steps.")

    # Digit strings are the compact form. Text form accepts note names separated
    # by spaces/commas/pipes, with '-' as a rest.
    notes: list[float | None] = []
    if re.fullmatch(r"[0-8]{1,24}", matrix):
        for code in matrix:
            notes.append(None if code == "0" else _note_frequency(SOUND_NOTE_CODES[code]))
    else:
        tokens = [token for token in re.split(r"[\s,|]+", matrix) if token]
        if not 1 <= len(tokens) <= MAX_SOUND_STEPS:
            raise ValueError(f"Sound matrix must contain 1 to {MAX_SOUND_STEPS} steps.")
        for token in tokens:
            notes.append(None if token in {"-", "_", "REST"} else _note_frequency(token))
        matrix = " ".join(tokens)

    if not any(note is not None for note in notes):
        raise ValueError("The sound matrix must contain at least one note.")

    raw_step_ms = payload.get("step_ms", default_step_ms)
    if isinstance(raw_step_ms, bool):
        raise ValueError("step_ms must be an integer from 80 to 600.")
    try:
        step_ms = int(raw_step_ms)
    except (TypeError, ValueError) as error:
        raise ValueError("step_ms must be an integer from 80 to 600.") from error
    if not 80 <= step_ms <= 600:
        raise ValueError("step_ms must be between 80 and 600.")

    raw_volume = payload.get("volume", default_volume)
    if isinstance(raw_volume, bool):
        raise ValueError("volume must be a number from 0.05 to 0.50.")
    try:
        volume = float(raw_volume)
    except (TypeError, ValueError) as error:
        raise ValueError("volume must be a number from 0.05 to 0.50.") from error
    if not 0.05 <= volume <= 0.50:
        raise ValueError("volume must be between 0.05 and 0.50.")

    return {
        "preset": preset_name,
        "matrix": matrix,
        "notes": notes,
        "step_ms": step_ms,
        "volume": volume,
    }


def _create_sound_wave(notes: list[float | None], step_ms: int, volume: float) -> bytes:
    """Synthesize a gentle, softly enveloped notification melody as WAV bytes."""
    pcm = bytearray()
    frames_per_step = int(SOUND_SAMPLE_RATE * step_ms / 1000)
    gap_frames = int(SOUND_SAMPLE_RATE * 0.035)
    fade_frames = max(1, min(int(SOUND_SAMPLE_RATE * 0.025), frames_per_step // 3))

    for frequency in notes:
        if frequency is None:
            pcm.extend(b"\x00\x00" * frames_per_step)
        else:
            for frame in range(frames_per_step):
                attack = min(1.0, frame / fade_frames)
                release = min(1.0, (frames_per_step - 1 - frame) / fade_frames)
                envelope = max(0.0, min(attack, release))
                phase = (2.0 * math.pi * frequency * frame) / SOUND_SAMPLE_RATE
                # A very quiet second harmonic gives the sine tone a little warmth.
                sample = volume * envelope * (math.sin(phase) + 0.08 * math.sin(phase * 2.0))
                pcm.extend(struct.pack("<h", int(max(-1.0, min(1.0, sample)) * 32767)))
        pcm.extend(b"\x00\x00" * gap_frames)

    buffer = BytesIO()
    with wave.open(buffer, "wb") as wav_file:
        wav_file.setnchannels(1)
        wav_file.setsampwidth(2)
        wav_file.setframerate(SOUND_SAMPLE_RATE)
        wav_file.writeframes(bytes(pcm))
    return buffer.getvalue()


class SoundPlayer:
    """Serial background audio worker; synthesis/playback never blocks Tkinter."""

    def __init__(self) -> None:
        self.thread = threading.Thread(target=self._run, name="RubberRingSoundPlayer", daemon=True)

    def start(self) -> None:
        self.thread.start()

    def play(self, sound: dict[str, object]) -> None:
        sound_queue.put(sound)

    def stop(self) -> None:
        sound_queue.put(None)

    def _run(self) -> None:
        while True:
            sound = sound_queue.get()
            if sound is None:
                return
            if winsound is None:
                continue
            try:
                wav_data = _create_sound_wave(
                    list(sound["notes"]), int(sound["step_ms"]), float(sound["volume"])
                )
                # winsound accepts a WAV byte buffer directly. This avoids a
                # temporary file write/read/delete for every notification.
                winsound.PlaySound(wav_data, winsound.SND_MEMORY)
            except (OSError, RuntimeError, TypeError, ValueError):
                # Audio is optional; a sound failure must never interrupt the overlay.
                pass


# ---------------------------------------------------------------------------
# Browser control panel
# ---------------------------------------------------------------------------

HTML_UI = r"""<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta name="theme-color" content="#121212">
  <title>Cursor Ring Controller</title>
  <style>
    :root {
      color-scheme: dark;
      font-family: system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
      background: #101214;
      color: #eeeeee;
    }
    * { box-sizing: border-box; }
    body { min-height: 100vh; margin: 0; padding: 38px 16px 56px; }
    .layout { width: min(100%, 560px); margin: 0 auto; display: grid; gap: 16px; }
    .card {
      padding: 24px;
      background: #1b1f23;
      border: 1px solid #30383f;
      border-radius: 16px;
      box-shadow: 0 12px 36px rgb(0 0 0 / 30%);
    }
    h1 { margin: 0 0 5px; color: #00ffaa; font-size: 1.35rem; }
    h2 { margin: 0; font-size: 1.08rem; }
    .subtle { margin: 0 0 18px; color: #aab3bb; font-size: .88rem; line-height: 1.5; }
    label { display: block; margin: 15px 0 7px; color: #c2c9cf; font-size: .88rem; }
    input, select {
      width: 100%; min-height: 42px; padding: 10px 11px;
      border: 1px solid #414a52; border-radius: 8px;
      outline: none; background: #262c31; color: #fff; font: inherit;
    }
    input:focus, select:focus { border-color: #00ffaa; box-shadow: 0 0 0 2px rgb(0 255 170 / 12%); }
    input[type="color"] { width: 52px; height: 42px; padding: 3px; cursor: pointer; }
    input[type="range"].scale-slider { width: 100%; min-height: 28px; padding: 0; border: 0; background: transparent; accent-color: #00ffaa; cursor: pointer; }
    input[type="time"], input[type="date"] { color-scheme: dark; }
    .scale-readout { display: flex; align-items: baseline; justify-content: space-between; gap: 12px; }
    .scale-readout label { margin-bottom: 5px; }
    #overlay-scale-value { color: #00ffaa; font-size: 1.35rem; font-weight: 750; font-variant-numeric: tabular-nums; }
    .scale-range { display: flex; justify-content: space-between; margin-top: 2px; color: #9da8af; font-size: .76rem; }
    #scale-status { min-height: 1.4em; margin-top: 12px; color: #00ffaa; font-size: .86rem; }
    #scale-status.error { color: #ff8585; }
    .controls { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; margin-top: 16px; }
    button {
      min-height: 40px; padding: 9px 13px; border: 1px solid transparent;
      border-radius: 8px; background: #343c43; color: #f5f7f8;
      font: inherit; font-size: .9rem; font-weight: 650; cursor: pointer;
      transition: background .15s ease, transform .15s ease, border-color .15s ease;
    }
    button:hover { background: #46515a; }
    button:active { transform: translateY(1px); }
    button:focus-visible { outline: 2px solid #fff; outline-offset: 2px; }
    .primary { flex: 1; background: #00ffaa; color: #101714; }
    .primary:hover { background: #00df96; }
    .secondary { background: #28332f; border-color: #365447; color: #b9ffe5; }
    .presets { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 18px; padding-top: 18px; border-top: 1px solid #343b41; }
    .preset { min-height: 34px; padding: 7px 10px; border-color: #414a52; background: #252b30; color: #d7dde1; font-size: .82rem; font-weight: 550; }
    .preset:hover { border-color: #00ffaa; }
    #ring-status, #alert-status, #horizontal-status, #pixel-status, #sound-status { min-height: 1.4em; margin-top: 15px; color: #00ffaa; font-size: .86rem; }
    #ring-status.error, #alert-status.error, #horizontal-status.error, #pixel-status.error, #sound-status.error { color: #ff8585; }
    .section-heading { display: flex; align-items: center; justify-content: space-between; gap: 12px; margin-bottom: 5px; }
    .count { color: #9da8af; font-size: .78rem; }
    .form-grid { display: grid; grid-template-columns: minmax(0, 1fr) 145px; gap: 0 12px; }
    .form-grid .wide { grid-column: 1 / -1; }
    .date-wrap[hidden] { display: none; }
    .quick-reminders { display: flex; flex-wrap: wrap; gap: 7px; margin-top: 13px; }
    .quick-reminders button { min-height: 34px; padding: 6px 10px; font-size: .8rem; font-weight: 550; }
    #alert-list { display: grid; gap: 9px; margin: 18px 0 0; padding: 0; list-style: none; }
    .alert-item { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 12px; border: 1px solid #394249; border-radius: 10px; background: #22282d; }
    .alert-main { min-width: 0; display: grid; gap: 3px; }
    .alert-title { overflow-wrap: anywhere; color: #f2f5f6; font-weight: 650; }
    .alert-meta { color: #aab3bb; font-size: .78rem; }
    .alert-actions { display: flex; flex: 0 0 auto; gap: 6px; }
    .alert-actions button { min-height: 32px; padding: 6px 9px; font-size: .78rem; }
    .delete { background: #442b2b; color: #ffdede; }
    .delete:hover { background: #603737; }
    .empty { margin-top: 18px; padding: 17px; border: 1px dashed #46515a; border-radius: 10px; color: #aab3bb; text-align: center; font-size: .86rem; }
    .footer { margin-top: 12px; color: #89949c; font-size: .78rem; line-height: 1.5; }
    .topbar { display: flex; align-items: center; justify-content: space-between; gap: 16px; }
    .topbar-copy { min-width: 0; }
    .topbar-hint { margin: 5px 0 0; color: #aab3bb; font-size: .82rem; line-height: 1.4; }
    .quit { flex: 0 0 auto; min-height: 44px; padding: 10px 17px; background: #442626; color: #ffdede; }
    .quit:hover { background: #603030; }
    textarea { width: 100%; min-height: 132px; padding: 11px; resize: vertical; border: 1px solid #414a52; border-radius: 8px; outline: none; background: #262c31; color: #fff; font: 13px/1.5 Consolas, monospace; }
    textarea:focus { border-color: #00ffaa; box-shadow: 0 0 0 2px rgb(0 255 170 / 12%); }
    .small-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 0 12px; }
    .small-grid label { margin-top: 10px; }
    #addons-list { display: grid; gap: 12px; margin-top: 16px; }
    .addon-item { padding: 15px; border: 1px solid #394249; border-radius: 11px; background: #22282d; }
    .addon-heading { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
    .addon-name { margin: 0; font-size: .96rem; font-weight: 700; }
    .addon-state { color: #9da8af; font-size: .76rem; white-space: nowrap; }
    .addon-state.running { color: #9fffd8; }
    .addon-state.error { color: #ff8585; }
    .addon-description { margin: 7px 0 10px; color: #aab3bb; font-size: .82rem; line-height: 1.45; }
    .addon-field-help { display: block; margin-top: 5px; color: #8d99a3; font-size: .78rem; line-height: 1.4; }
    .addon-settings { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 0 12px; }
    .addon-settings .wide { grid-column: 1 / -1; }
    .addon-settings label { margin-top: 10px; }
    .addon-check { display: flex; align-items: center; gap: 9px; margin: 12px 0 0; color: #c2c9cf; font-size: .83rem; }
    .addon-check input { flex: 0 0 auto; width: 17px; min-height: 17px; height: 17px; margin: 0; accent-color: #00ffaa; }
    .addon-message { min-height: 1.2em; margin-top: 9px; color: #9da8af; font-size: .78rem; white-space: pre-wrap; overflow-wrap: anywhere; }
    .addon-message.error { color: #ff8585; }
    .addon-actions { margin-top: 10px; }
    .addon-actions button { min-height: 34px; padding: 7px 10px; font-size: .8rem; }
    @media (max-width: 460px) { .addon-settings { grid-template-columns: 1fr; } .addon-settings .wide { grid-column: auto; } }
    .help { margin: 8px 0 0; color: #9da8af; font-size: .79rem; line-height: 1.45; }
    @media (max-width: 460px) {
      body { padding: 18px 10px 36px; }
      .card { padding: 18px; }
      .form-grid { grid-template-columns: 1fr 120px; gap: 0 8px; }
      .alert-item { align-items: flex-start; }
      .alert-actions { flex-direction: column; }
      .topbar { align-items: stretch; flex-wrap: wrap; }
      .topbar .quit { width: 100%; }
    }
  </style>
</head>
<body>
  <main class="layout">
    <section class="card topbar" aria-label="Application controls">
      <div class="topbar-copy">
        <h1>Cursor Ring Controller</h1>
        <p class="topbar-hint">Manage reminders or close the overlay.</p>
      </div>
            <button class="quit" id="quit-button" type="button">Quit overlay</button>
    </section>

    <section class="card scale-card" aria-label="Overlay size controls">
      <div class="section-heading">
        <h2>Overlay size</h2>
        <span class="count" id="scale-mode">Loading scale…</span>
      </div>
      <p class="subtle">Make the cursor ring and every overlay element larger or smaller. The setting is saved on this PC and applies across all connected monitors.</p>
      <div class="scale-readout">
        <label for="overlay-scale">Overlay scale</label>
        <output id="overlay-scale-value" for="overlay-scale">112%</output>
      </div>
      <input id="overlay-scale" class="scale-slider" type="range" min="75" max="200" step="1" value="112" aria-label="Overlay size percentage">
      <div class="scale-range"><span>75% · Smaller</span><span>200% · Larger</span></div>
      <div class="controls">
        <button class="secondary" id="scale-auto" type="button">Use automatic scale</button>
      </div>
      <div id="scale-status" role="status" aria-live="polite"></div>
    </section>

    <section class="card" aria-label="Add-ons">
      <div class="section-heading">
        <h2>Add-ons</h2>
        <span class="count" id="addons-count">Loading…</span>
      </div>
      <p class="subtle">Drop an add-on executable into the addons folder. It appears here automatically. Its own controls are added only after it connects and registers; they disappear when it disconnects.</p>
      <div id="addons-list" aria-live="polite"></div>
      <div class="addon-message" id="addons-message" role="status" aria-live="polite"></div>
    </section>

    <section class="card">
      <div class="section-heading">
        <h2>Reminders</h2>
        <span class="count" id="alert-count">0 reminders</span>
      </div>
      <p class="subtle">Set reminders for meals, breaks, laundry, or anything else. The overlay displays a notification at the scheduled time.</p>

      <form id="alert-form">
        <div class="form-grid">
          <div>
            <label for="alert-title">What should I remind you?</label>
            <input id="alert-title" type="text" maxlength="80" placeholder="e.g. Eat lunch" required>
          </div>
          <div>
            <label for="alert-time">Time</label>
            <input id="alert-time" type="time" value="12:00" required>
          </div>
          <div class="wide">
            <label for="alert-repeat">Repeat</label>
            <select id="alert-repeat">
              <option value="daily">Every day</option>
              <option value="weekdays">Weekdays (Mon–Fri)</option>
              <option value="once">One time only</option>
            </select>
          </div>
          <div class="wide">
            <label for="alert-sound">Notification sound</label>
            <select id="alert-sound">
              <option value="soothing">Soothing (default)</option>
              <option value="chime">Soft chime</option>
              <option value="soft">Soft pulse</option>
              <option value="success">Success</option>
              <option value="alert">Alert</option>
            </select>
          </div>
          <div class="wide date-wrap" id="date-wrap" hidden>
            <label for="alert-date">Date</label>
            <input id="alert-date" type="date">
          </div>
        </div>
        <div class="controls">
          <button class="primary" type="submit">Add reminder</button>
        </div>
      </form>

      <div class="quick-reminders" aria-label="Reminder examples">
        <button type="button" data-title="Eat something" data-time="12:00">+ Food · 12:00</button>
        <button type="button" data-title="Take a break" data-time="15:00">+ Break · 15:00</button>
        <button type="button" data-title="Do the laundry" data-time="19:00">+ Laundry · 19:00</button>
      </div>

      <ul id="alert-list" aria-live="polite"></ul>
      <div id="alert-empty" class="empty">No reminders yet. Add one above to get started.</div>
      <div id="alert-status" role="status" aria-live="polite"></div>
      <div class="footer">Reminders are stored on this PC and checked while the overlay is running. One-time reminders automatically mark themselves as done.</div>
    </section>

    <section class="card">
      <div class="section-heading"><h2>Cursor ring</h2></div>
      <p class="subtle">Customize the text that follows your cursor. A dark outline is added automatically to keep it readable over bright backgrounds.</p>

      <label for="ring-text">Ring text</label>
      <input id="ring-text" type="text" maxlength="200" value="SYSTEM ONLINE • " placeholder="Text to display around the cursor" autocomplete="off">

      <div class="controls">
        <input id="ring-color" type="color" value="#00FFAA" aria-label="Ring text color">
        <button class="primary" id="update-button" type="button">Update ring</button>
        <button id="visibility-button" type="button">Hide ring</button>
      </div>

      <div class="presets" aria-label="Text presets">
        <button class="preset" type="button" data-text="FOCUS MODE • " data-color="#00CCFF">Focus mode</button>
        <button class="preset" type="button" data-text="DO NOT DISTURB • " data-color="#FF4444">Do not disturb</button>
        <button class="preset" type="button" data-text="✦  •  ·  ✧  •  ·" data-color="#FFD700">Stardust</button>
        <button class="preset" type="button" data-text="RECORDING • " data-color="#FF3366">Recording</button>
      </div>
      <div id="ring-status" role="status" aria-live="polite"></div>
      <div class="footer">The ring outline improves contrast on light screens. The panel and overlay communicate locally on this PC.</div>
    </section>

    <section class="card">
      <div class="section-heading"><h2>Horizontal text</h2></div>
      <p class="subtle">Show a straight text line near the cursor. Each character follows with a subtle spring wobble and dark outline.</p>
      <label for="horizontal-text">Text</label>
      <input id="horizontal-text" type="text" maxlength="200" placeholder="e.g. FOCUS MODE" autocomplete="off">
      <div class="small-grid">
        <div><label for="horizontal-color">Text color</label><input id="horizontal-color" type="color" value="#FFFFFF"></div>
        <div><label for="horizontal-offset-y">Vertical offset (px)</label><input id="horizontal-offset-y" type="number" min="-1000" max="1000" value="70"></div>
        <div><label for="horizontal-offset-x">Horizontal offset (px)</label><input id="horizontal-offset-x" type="number" min="-1000" max="1000" value="0"></div>
      </div>
      <div class="controls">
        <button class="primary" id="horizontal-show" type="button">Show / update text</button>
        <button id="horizontal-hide" type="button">Hide text</button>
      </div>
      <div id="horizontal-status" role="status" aria-live="polite"></div>
    </section>

    <section class="card">
      <div class="section-heading"><h2>Wobbling pixel map</h2></div>
      <p class="subtle">Create a small pixel-art sprite that follows the cursor. Every filled cell has spring motion, producing a soft, rippling wobble.</p>
      <label for="pixel-rows">Pixel grid (# = pixel, . = transparent)</label>
      <textarea id="pixel-rows" spellcheck="false">.####...
######..
##..##..
########
.######.
..####..
..#..#..
.##..##.</textarea>
      <div class="small-grid">
        <div><label for="pixel-color">Pixel color</label><input id="pixel-color" type="color" value="#00FFAA"></div>
        <div><label for="pixel-size">Pixel size (px)</label><input id="pixel-size" type="number" min="2" max="32" value="7"></div>
        <div><label for="pixel-offset-x">Horizontal offset (px)</label><input id="pixel-offset-x" type="number" min="-1000" max="1000" value="76"></div>
        <div><label for="pixel-offset-y">Vertical offset (px)</label><input id="pixel-offset-y" type="number" min="-1000" max="1000" value="-18"></div>
      </div>
      <p class="help">Grid size: up to 32 × 32. Keep every row the same length. The API also supports multi-color palettes.</p>
      <div class="controls">
        <button class="primary" id="pixel-show" type="button">Show / update map</button>
        <button id="pixel-hide" type="button">Hide map</button>
        <button id="pixel-clear" type="button">Clear map</button>
      </div>
      <div id="pixel-status" role="status" aria-live="polite"></div>
    </section>

    <section class="card">
      <div class="section-heading"><h2>Notification sounds</h2></div>
      <p class="subtle">Preview a gentle built-in tone or send a tiny custom sound matrix. The soothing preset is also the default for new reminders.</p>
      <div class="presets sound-presets" aria-label="Sound presets">
        <button class="preset sound-preset" type="button" data-sound="soothing">Soothing</button>
        <button class="preset sound-preset" type="button" data-sound="chime">Soft chime</button>
        <button class="preset sound-preset" type="button" data-sound="soft">Soft pulse</button>
        <button class="preset sound-preset" type="button" data-sound="success">Success</button>
        <button class="preset sound-preset" type="button" data-sound="alert">Alert</button>
      </div>
      <label for="sound-matrix">Custom sound matrix</label>
      <input id="sound-matrix" type="text" maxlength="24" value="1343" spellcheck="false" autocomplete="off">
      <p class="help">Digits: 1=C5, 2=D5, 3=E5, 4=G5, 5=A5, 6=C6, 7=D6, 8=G6, 0=rest. Example: 1343. You can also enter notes such as C5 E5 G5 E5.</p>
      <div class="controls">
        <button class="primary" id="play-matrix" type="button">Play custom matrix</button>
      </div>
      <div id="sound-status" role="status" aria-live="polite"></div>
    </section>

  </main>

  <script>
    const textInput = document.getElementById('ring-text');
    const colorInput = document.getElementById('ring-color');
    const visibilityButton = document.getElementById('visibility-button');
    const ringStatus = document.getElementById('ring-status');
    const alertStatus = document.getElementById('alert-status');
    const alertForm = document.getElementById('alert-form');
    const alertTitle = document.getElementById('alert-title');
    const alertTime = document.getElementById('alert-time');
    const alertRepeat = document.getElementById('alert-repeat');
    const alertDate = document.getElementById('alert-date');
    const alertSound = document.getElementById('alert-sound');
    const soundStatus = document.getElementById('sound-status');
    const soundMatrix = document.getElementById('sound-matrix');
    const dateWrap = document.getElementById('date-wrap');
    const alertList = document.getElementById('alert-list');
    const alertEmpty = document.getElementById('alert-empty');
    const horizontalText = document.getElementById('horizontal-text');
    const horizontalColor = document.getElementById('horizontal-color');
    const horizontalOffsetX = document.getElementById('horizontal-offset-x');
    const horizontalOffsetY = document.getElementById('horizontal-offset-y');
    const horizontalStatus = document.getElementById('horizontal-status');
    const pixelRows = document.getElementById('pixel-rows');
    const pixelColor = document.getElementById('pixel-color');
    const pixelSize = document.getElementById('pixel-size');
    const pixelOffsetX = document.getElementById('pixel-offset-x');
    const pixelOffsetY = document.getElementById('pixel-offset-y');
    const pixelStatus = document.getElementById('pixel-status');
    const overlayScale = document.getElementById('overlay-scale');
    const overlayScaleValue = document.getElementById('overlay-scale-value');
    const scaleMode = document.getElementById('scale-mode');
    const scaleStatus = document.getElementById('scale-status');
    let isVisible = true;
    const statusTimers = new WeakMap();

    // Each panel gets one transient status line. Repeated tests replace the
    // previous message instead of leaving a growing stack of old feedback.
    function setStatus(element, message, isError = false) {
      const previousTimer = statusTimers.get(element);
      if (previousTimer) clearTimeout(previousTimer);

      element.textContent = message || '';
      element.classList.toggle('error', isError);
      if (!message) {
        statusTimers.delete(element);
        return;
      }

      const delay = isError ? 5000 : 2600;
      const timer = setTimeout(() => {
        // Do not clear a newer message if another request completed meanwhile.
        if (statusTimers.get(element) === timer) {
          element.textContent = '';
          element.classList.remove('error');
          statusTimers.delete(element);
        }
      }, delay);
      statusTimers.set(element, timer);
    }

    async function request(url, options = {}) {
      const response = await fetch(url, {
        ...options,
        headers: { 'Content-Type': 'application/json', ...(options.headers || {}) }
      });
      const result = await response.json().catch(() => ({}));
      if (!response.ok) {
        const detail = result.detail ? ` — ${result.detail}` : '';
        throw new Error((result.error || `Request failed (${response.status})`) + detail);
      }
      return result;
    }

    async function postUpdate(payload) {
      try {
        await request('/update', { method: 'POST', body: JSON.stringify(payload) });
        setStatus(ringStatus, 'Ring updated.');
      } catch (error) {
        setStatus(ringStatus, `Could not update ring: ${error.message}`, true);
      }
    }

    function updateRing() {
      postUpdate({ text: textInput.value, color: colorInput.value, visible: isVisible });
    }

    function applyPreset(text, color) {
      textInput.value = text;
      colorInput.value = color;
      isVisible = true;
      visibilityButton.textContent = 'Hide ring';
      updateRing();
    }

    document.getElementById('update-button').addEventListener('click', updateRing);
    visibilityButton.addEventListener('click', () => {
      isVisible = !isVisible;
      visibilityButton.textContent = isVisible ? 'Hide ring' : 'Show ring';
      postUpdate({ visible: isVisible });
    });
    textInput.addEventListener('keydown', event => {
      if (event.key === 'Enter') updateRing();
    });
    document.querySelectorAll('.preset').forEach(button => {
      button.addEventListener('click', () => applyPreset(button.dataset.text, button.dataset.color));
    });

    alertRepeat.addEventListener('change', () => {
      const isOneTime = alertRepeat.value === 'once';
      dateWrap.hidden = !isOneTime;
      alertDate.required = isOneTime;
      if (isOneTime && !alertDate.value) {
        const localToday = new Date();
        const yyyy = localToday.getFullYear();
        const mm = String(localToday.getMonth() + 1).padStart(2, '0');
        const dd = String(localToday.getDate()).padStart(2, '0');
        alertDate.value = `${yyyy}-${mm}-${dd}`;
      }
    });

    function numberValue(input, fallback) {
      const value = Number.parseInt(input.value, 10);
      return Number.isFinite(value) ? value : fallback;
    }

    function updateScaleReadout() {
      const percent = Number(overlayScale.value);
      overlayScaleValue.textContent = `${percent}%`;
    }

    function scaleModeLabel(source) {
      const value = String(source || '').toLowerCase();
      if (value.includes('automatic')) return 'Automatic';
      if (value.includes('environment')) return 'Environment override';
      return 'Custom';
    }

    async function loadOverlayScale() {
      try {
        const settings = await request('/scale');
        const percent = Math.round(Number(settings.ui_scale || 1.12) * 100);
        overlayScale.value = String(Math.max(75, Math.min(200, percent)));
        updateScaleReadout();
        scaleMode.textContent = scaleModeLabel(settings.ui_scale_source);
      } catch (error) {
        setStatus(scaleStatus, `Could not load overlay size: ${error.message}`, true);
      }
    }

    async function applyOverlayScale(automatic = false) {
      try {
        const payload = automatic
          ? { automatic: true }
          : { scale: Number(overlayScale.value) / 100 };
        const result = await request('/scale', { method: 'POST', body: JSON.stringify(payload) });
        if (result.ui_scale !== undefined) {
          overlayScale.value = String(Math.round(Number(result.ui_scale) * 100));
          updateScaleReadout();
          scaleMode.textContent = scaleModeLabel(result.ui_scale_source || (automatic ? 'Automatic' : 'Custom'));
        } else {
          scaleMode.textContent = automatic ? 'Automatic' : 'Custom';
        }
        setStatus(scaleStatus, automatic ? 'Automatic overlay size restored.' : `Overlay size set to ${overlayScale.value}%.`);
      } catch (error) {
        setStatus(scaleStatus, `Could not change overlay size: ${error.message}`, true);
      }
    }

    overlayScale.addEventListener('input', updateScaleReadout);
    overlayScale.addEventListener('change', () => applyOverlayScale(false));
    document.getElementById('scale-auto').addEventListener('click', () => applyOverlayScale(true));

    const addonsList = document.getElementById('addons-list');
    const addonsCount = document.getElementById('addons-count');
    const addonsMessage = document.getElementById('addons-message');
    let lastAddonSignature = '';

    function escapeHtml(value) {
      return String(value ?? '').replace(/[&<>"']/g, char => ({
        '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'
      }[char]));
    }

    function addonFieldHtml(field, config) {
      const key = String(field.key || '');
      const label = escapeHtml(field.label || key);
      const value = config[key] ?? field.default ?? '';
      const wide = field.wide || field.type === 'password' ? 'wide' : '';
      const help = field.description ? `<small class="addon-field-help">${escapeHtml(field.description)}</small>` : '';
      if (field.type === 'checkbox') {
        return `<div class="${wide}"><label class="addon-check"><input type="checkbox" data-addon-setting="${escapeHtml(key)}" ${value ? 'checked' : ''}> ${label}</label>${help}</div>`;
      }
      if (field.type === 'select') {
        const options = (field.options || []).map(option => {
          const optionValue = String(option.value ?? '');
          return `<option value="${escapeHtml(optionValue)}" ${optionValue === String(value) ? 'selected' : ''}>${escapeHtml(option.label ?? optionValue)}</option>`;
        }).join('');
        return `<div class="${wide}"><label>${label}<select data-addon-setting="${escapeHtml(key)}">${options}</select></label>${help}</div>`;
      }
      if (field.type === 'json') {
        const jsonValue = typeof value === 'string' ? value : JSON.stringify(value ?? {}, null, 2);
        return `<div class="wide"><label>${label}<textarea rows="7" spellcheck="false" data-addon-setting="${escapeHtml(key)}" data-addon-setting-type="json">${escapeHtml(jsonValue)}</textarea></label>${help}</div>`;
      }
      const inputType = field.type === 'password' ? 'password' : (field.type === 'number' ? 'number' : 'text');
      const inputValue = field.type === 'password' ? '' : value;
      const placeholder = field.type === 'password' && config[`${key}_set`] ? 'Saved — leave blank to keep' : '';
      const attrs = [
        field.min !== undefined ? `min="${escapeHtml(field.min)}"` : '',
        field.max !== undefined ? `max="${escapeHtml(field.max)}"` : '',
        field.step !== undefined ? `step="${escapeHtml(field.step)}"` : '',
        field.max_length !== undefined ? `maxlength="${escapeHtml(field.max_length)}"` : '',
        placeholder ? `placeholder="${escapeHtml(placeholder)}"` : '',
        field.secret ? 'autocomplete="new-password"' : 'autocomplete="off"'
      ].filter(Boolean).join(' ');
      return `<div class="${wide}"><label>${label}<input type="${inputType}" data-addon-setting="${escapeHtml(key)}" value="${escapeHtml(inputValue)}" ${attrs}></label>${help}</div>`;
    }

    function addonStateLabel(addon) {
      if (addon.last_error) return ['Error', 'error'];
      if (addon.running && addon.integration_status === 'needs-credentials') return ['Password required', 'error'];
      if (addon.running && addon.integration_status === 'connected') return ['Connected', 'running'];
      if (addon.running && addon.integration_status === 'reconnecting') return ['Reconnecting', 'running'];
      if (addon.running) return ['Running', 'running'];
      if (!addon.launchable) return ['Native module', ''];
      return [addon.running ? 'Connecting…' : 'Available', ''];
    }

    function renderAddons(items) {
      addonsCount.textContent = `${items.length} found`;
      lastAddonSignature = items.map(addon => `${addon.id}:${addon.schema_revision || 0}:${addon.registered ? 1 : 0}:${addon.running ? 1 : 0}:${addon.launchable ? 1 : 0}:${addon.file_label || ''}`).join('|');
      if (!items.length) {
        addonsList.innerHTML = '<div class="addon-description">No extension files found. Drop an executable into the <code>addons</code> folder beside Rubber Ring Follower. Controls are supplied by the extension itself after it connects.</div>';
        return;
      }
      addonsList.innerHTML = items.map(addon => {
        const state = addonStateLabel(addon);
        const fields = addon.registered ? (addon.settings || []).map(field => addonFieldHtml(field, addon.config || {})).join('') : '';
        const actions = addon.registered ? (addon.actions || []).map(action =>
          `<button class="secondary" type="button" data-addon-action="${escapeHtml(action.id)}" data-addon-id="${escapeHtml(addon.id)}">${escapeHtml(action.label || action.id)}</button>`
        ).join('') : '';
        const message = addon.last_error || (!addon.launchable ? 'Native module detected. Put it beside its add-on executable in the same folder.' : '');
        return `<article class="addon-item" data-addon-card="${escapeHtml(addon.id)}">
          <div class="addon-heading"><h3 class="addon-name">${escapeHtml(addon.name)}</h3><span class="addon-state ${state[1]}" data-addon-state>${escapeHtml(state[0])}</span></div>
          <div class="addon-description">${escapeHtml(addon.file_label || '')}</div>
          ${addon.registered ? `<p class="addon-description">${escapeHtml(addon.description || '')}</p>${fields ? `<div class="addon-settings">${fields}</div>` : '<div class="addon-description">This add-on did not contribute any settings.</div>'}` : ''}
          <div class="controls addon-actions">
            <button class="primary" type="button" data-addon-command="start" data-addon-id="${escapeHtml(addon.id)}" ${addon.running || !addon.launchable ? 'disabled' : ''}>Start</button>
            <button type="button" data-addon-command="stop" data-addon-id="${escapeHtml(addon.id)}" ${!addon.running ? 'disabled' : ''}>Stop</button>
            ${addon.registered ? '<button class="secondary" type="button" data-addon-command="save" data-addon-id="' + escapeHtml(addon.id) + '">Save</button>' : ''}
          </div>
          ${actions ? `<div class="controls addon-actions">${actions}</div>` : ''}
          <div class="addon-message ${addon.last_error || !addon.launchable ? 'error' : ''}" data-addon-message>${escapeHtml(message)}</div>
        </article>`;
      }).join('');
    }

    function updateAddonStatuses(items) {
      for (const addon of items) {
        const card = addonsList.querySelector(`[data-addon-card="${CSS.escape(addon.id)}"]`);
        if (!card) continue;
        const state = addonStateLabel(addon);
        const stateNode = card.querySelector('[data-addon-state]');
        stateNode.textContent = state[0];
        stateNode.className = `addon-state ${state[1]}`;
        const start = card.querySelector('[data-addon-command="start"]');
        const stop = card.querySelector('[data-addon-command="stop"]');
        if (start) start.disabled = addon.running || !addon.launchable;
        if (stop) stop.disabled = !addon.running;
        const message = card.querySelector('[data-addon-message]');
        if (addon.last_error) {
          message.textContent = addon.last_error;
          message.classList.add('error');
        }
      }
    }

    async function refreshAddons(render = false) {
      try {
        const result = await request('/addons');
        const items = result.addons || [];
        const signature = items.map(addon => `${addon.id}:${addon.schema_revision || 0}:${addon.registered ? 1 : 0}:${addon.running ? 1 : 0}:${addon.launchable ? 1 : 0}:${addon.file_label || ''}`).join('|');
        if (render || signature !== lastAddonSignature) renderAddons(items);
        else updateAddonStatuses(items);
      } catch (error) {
        addonsCount.textContent = 'Unavailable';
        addonsMessage.textContent = `Could not load add-ons: ${error.message}. The panel will retry automatically.`;
        addonsMessage.classList.add('error');
      }
    }

    function readAddonSettings(card) {
      const settings = {};
      card.querySelectorAll('[data-addon-setting]').forEach(input => {
        const key = input.dataset.addonSetting;
        if (input.dataset.addonSettingType === 'json') {
          try { settings[key] = JSON.parse(input.value || '{}'); }
          catch (_) { throw new Error(`${key} must contain valid JSON.`); }
        } else {
          settings[key] = input.type === 'checkbox' ? input.checked : (input.type === 'number' ? Number(input.value) : input.value);
        }
      });
      return { settings };
    }

    async function saveAddon(card) {
      const addonId = card.dataset.addonCard;
      const result = await request(`/addons/${encodeURIComponent(addonId)}/config`, {
        method: 'POST', body: JSON.stringify(readAddonSettings(card))
      });
      const password = card.querySelector('[data-addon-setting="password"]');
      if (password) password.value = '';
      return result;
    }

    addonsList.addEventListener('click', async event => {
      const button = event.target.closest('button[data-addon-id]');
      if (!button) return;
      const addonId = button.dataset.addonId;
      const card = addonsList.querySelector(`[data-addon-card="${CSS.escape(addonId)}"]`);
      const message = card?.querySelector('[data-addon-message]');
      button.disabled = true;
      if (message) { message.textContent = 'Working…'; message.classList.remove('error'); }
      try {
        const command = button.dataset.addonCommand;
        let saveResult = null;
        if (command === 'save' || command === 'start' || button.dataset.addonAction) saveResult = await saveAddon(card);
        if (command === 'start') await request(`/addons/${encodeURIComponent(addonId)}/start`, { method: 'POST', body: '{}' });
        else if (command === 'stop') await request(`/addons/${encodeURIComponent(addonId)}/stop`, { method: 'POST', body: '{}' });
        else if (button.dataset.addonAction) {
          const action = button.dataset.addonAction;
          const result = await request(`/addons/${encodeURIComponent(addonId)}/actions/${encodeURIComponent(action)}`, { method: 'POST', body: '{}' });
          if (message) message.textContent = result.output || result.message || 'Action completed.';
        } else if (command === 'save' && message) message.textContent = saveResult?.config?._restarted_to_apply_settings ? 'Settings saved; add-on restarted to apply them.' : 'Settings saved.';
        await refreshAddons(true);
      } catch (error) {
        if (message) { message.textContent = error.message; message.classList.add('error'); }
      } finally {
        button.disabled = false;
        await refreshAddons(false);
      }
    });

    async function loadVisualLayers() {
      try {
        const [horizontal, pixelMap] = await Promise.all([
          request('/horizontal'), request('/pixel-map')
        ]);
        horizontalText.value = horizontal.text || '';
        horizontalColor.value = horizontal.color || '#FFFFFF';
        horizontalOffsetX.value = horizontal.offset_x ?? 0;
        horizontalOffsetY.value = horizontal.offset_y ?? 70;
        pixelRows.value = (pixelMap.rows || []).join('\n');
        pixelColor.value = pixelMap.palette?.['#'] || Object.values(pixelMap.palette || {})[0] || '#00FFAA';
        pixelSize.value = pixelMap.pixel_size ?? 7;
        pixelOffsetX.value = pixelMap.offset_x ?? 76;
        pixelOffsetY.value = pixelMap.offset_y ?? -18;
      } catch (error) {
        setStatus(horizontalStatus, `Could not load overlay layers: ${error.message}`, true);
      }
    }

    async function updateHorizontal(visible) {
      try {
        const result = await request('/horizontal', {
          method: 'POST',
          body: JSON.stringify({
            text: horizontalText.value, color: horizontalColor.value, visible,
            offset_x: numberValue(horizontalOffsetX, 0),
            offset_y: numberValue(horizontalOffsetY, 70)
          })
        });
        setStatus(horizontalStatus, visible ? 'Horizontal text updated.' : 'Horizontal text hidden.');
        return result;
      } catch (error) {
        setStatus(horizontalStatus, error.message, true);
      }
    }

    async function updatePixelMap(visible) {
      const rows = pixelRows.value.replace(/\r/g, '').split('\n');
      while (rows.length && rows[rows.length - 1] === '') rows.pop();
      try {
        const result = await request('/pixel-map', {
          method: 'POST',
          body: JSON.stringify({
            rows, palette: { '#': pixelColor.value }, visible,
            pixel_size: numberValue(pixelSize, 7),
            offset_x: numberValue(pixelOffsetX, 76),
            offset_y: numberValue(pixelOffsetY, -18), wobble: true
          })
        });
        setStatus(pixelStatus, visible ? 'Pixel map updated.' : 'Pixel map hidden.');
        return result;
      } catch (error) {
        setStatus(pixelStatus, error.message, true);
      }
    }

    document.getElementById('horizontal-show').addEventListener('click', () => updateHorizontal(true));
    document.getElementById('horizontal-hide').addEventListener('click', () => updateHorizontal(false));
    horizontalText.addEventListener('keydown', event => {
      if (event.key === 'Enter') updateHorizontal(true);
    });
    document.getElementById('pixel-show').addEventListener('click', () => updatePixelMap(true));
    document.getElementById('pixel-hide').addEventListener('click', async () => {
      try {
        await request('/pixel-map', { method: 'POST', body: JSON.stringify({ visible: false }) });
        setStatus(pixelStatus, 'Pixel map hidden.');
      } catch (error) { setStatus(pixelStatus, error.message, true); }
    });
    document.getElementById('pixel-clear').addEventListener('click', async () => {
      try {
        await request('/pixel-map', { method: 'POST', body: JSON.stringify({ clear: true }) });
        pixelRows.value = '';
        setStatus(pixelStatus, 'Pixel map cleared.');
      } catch (error) { setStatus(pixelStatus, error.message, true); }
    });

    async function playSound(payload, successMessage) {
      try {
        await request('/sound', { method: 'POST', body: JSON.stringify(payload) });
        setStatus(soundStatus, successMessage);
      } catch (error) {
        setStatus(soundStatus, error.message, true);
      }
    }

    document.querySelectorAll('.sound-preset').forEach(button => {
      button.addEventListener('click', () => {
        playSound({ preset: button.dataset.sound }, `Playing ${button.textContent.toLowerCase()} sound.`);
      });
    });
    document.getElementById('play-matrix').addEventListener('click', () => {
      playSound({ matrix: soundMatrix.value, step_ms: 180, volume: 0.18 }, 'Playing custom sound matrix.');
    });

    function repeatLabel(alert) {
      if (alert.repeat === 'daily') return 'Every day';
      if (alert.repeat === 'weekdays') return 'Weekdays';
      if (alert.repeat === 'once') return alert.completed ? `Done · ${alert.date}` : `Once · ${alert.date}`;
      return 'Custom';
    }

    function renderAlerts(alerts) {
      alertList.replaceChildren();
      document.getElementById('alert-count').textContent = `${alerts.length} reminder${alerts.length === 1 ? '' : 's'}`;
      alertEmpty.hidden = alerts.length > 0;

      for (const alert of alerts) {
        const item = document.createElement('li');
        item.className = 'alert-item';

        const main = document.createElement('div');
        main.className = 'alert-main';
        const title = document.createElement('div');
        title.className = 'alert-title';
        title.textContent = `${alert.time}  ·  ${alert.title}`;
        const meta = document.createElement('div');
        meta.className = 'alert-meta';
        meta.textContent = `${repeatLabel(alert)} · Sound: ${alert.sound || 'soothing'}${alert.completed ? ' · Completed' : (alert.enabled ? ' · Enabled' : ' · Paused')}`;
        main.append(title, meta);

        const actions = document.createElement('div');
        actions.className = 'alert-actions';
        const toggle = document.createElement('button');
        toggle.type = 'button';
        toggle.textContent = alert.completed ? 'Done' : (alert.enabled ? 'Pause' : 'Enable');
        toggle.disabled = Boolean(alert.completed);
        toggle.addEventListener('click', () => changeAlert(alert.id, 'toggle'));
        const remove = document.createElement('button');
        remove.type = 'button';
        remove.className = 'delete';
        remove.textContent = 'Delete';
        remove.addEventListener('click', () => changeAlert(alert.id, 'delete'));
        actions.append(toggle, remove);
        item.append(main, actions);
        alertList.append(item);
      }
    }

    async function loadAlerts() {
      try {
        const result = await request('/alerts');
        renderAlerts(result.alerts || []);
      } catch (error) {
        setStatus(alertStatus, `Could not load reminders: ${error.message}`, true);
      }
    }

    async function changeAlert(id, action) {
      try {
        await request(`/alerts/${encodeURIComponent(id)}/${action}`, { method: 'POST', body: '{}' });
        await loadAlerts();
        setStatus(alertStatus, action === 'delete' ? 'Reminder deleted.' : 'Reminder updated.');
      } catch (error) {
        setStatus(alertStatus, error.message, true);
      }
    }

    alertForm.addEventListener('submit', async event => {
      event.preventDefault();
      const payload = {
        title: alertTitle.value,
        time: alertTime.value,
        repeat: alertRepeat.value,
        date: alertRepeat.value === 'once' ? alertDate.value : null,
        sound: alertSound.value
      };
      try {
        await request('/alerts', { method: 'POST', body: JSON.stringify(payload) });
        await loadAlerts();
        setStatus(alertStatus, 'Reminder saved.');
        alertTitle.value = '';
      } catch (error) {
        setStatus(alertStatus, error.message, true);
      }
    });

    document.querySelectorAll('.quick-reminders button').forEach(button => {
      button.addEventListener('click', () => {
        alertTitle.value = button.dataset.title;
        alertTime.value = button.dataset.time;
        alertRepeat.value = 'daily';
        alertRepeat.dispatchEvent(new Event('change'));
        alertTitle.focus();
      });
    });

    document.getElementById('quit-button').addEventListener('click', async () => {
      if (!window.confirm('Close Rubber Ring and stop its add-ons?')) return;
      try {
        await request('/shutdown', { method: 'POST', body: '{}' });
        setStatus(ringStatus, 'Overlay closed. You can close this tab.');
      } catch (error) {
        setStatus(ringStatus, 'Could not contact the overlay application.', true);
      }
    });

    loadAlerts();
    loadVisualLayers();
    loadOverlayScale();
    refreshAddons(true);
    setInterval(() => refreshAddons(false), 2500);
  </script>
</body>
</html>
"""


# ---------------------------------------------------------------------------
# Input validation and API helpers
# ---------------------------------------------------------------------------

_HEX_COLOR_PATTERN = re.compile(r"^#?[0-9a-fA-F]{6}$")
_CHAT_FALLBACK_COLORS = (
    "#55B9FF", "#E5A4FF", "#62D6A4", "#FFB86B", "#F08BAA", "#A7A2FF",
)


def normalize_color(value: object) -> str:
    """Return a CSS-style #RRGGBB color or raise ValueError."""
    color = str(value).strip()
    if not _HEX_COLOR_PATTERN.fullmatch(color):
        raise ValueError("Color must be a six-digit hex value, such as #00FFAA.")
    if not color.startswith("#"):
        color = f"#{color}"
    return color.upper()


def _fallback_chat_color(username: str) -> str:
    index = sum((position + 1) * ord(character) for position, character in enumerate(username))
    return _CHAT_FALLBACK_COLORS[index % len(_CHAT_FALLBACK_COLORS)]


def normalize_chat_message(payload: object) -> dict[str, object]:
    """Validate one Twitch chat message before it reaches the desktop canvas."""
    if not isinstance(payload, dict):
        raise ValueError("The request body must be a JSON object.")

    username = str(payload.get("username", "")).strip()[:CHAT_MAX_USERNAME_LENGTH]
    message = str(payload.get("message", "")).strip()
    if not username:
        raise ValueError("username is required.")
    if not message:
        raise ValueError("message is required.")
    if len(message) > CHAT_MAX_MESSAGE_LENGTH:
        raise ValueError(f"message cannot exceed {CHAT_MAX_MESSAGE_LENGTH} characters.")

    raw_color = payload.get("color")
    color = _fallback_chat_color(username) if raw_color in (None, "") else normalize_color(raw_color)

    raw_badges = payload.get("badges", [])
    if not isinstance(raw_badges, list):
        raise ValueError("badges must be a list of strings.")
    badges = [str(item).strip().upper()[:12] for item in raw_badges[:4] if str(item).strip()]

    raw_duration = payload.get("duration", CHAT_DEFAULT_DURATION)
    if isinstance(raw_duration, bool) or not isinstance(raw_duration, (int, float)):
        raise ValueError("duration must be a number between 2 and 120 seconds.")
    duration = float(raw_duration)
    if not math.isfinite(duration) or not 2 <= duration <= 120:
        raise ValueError("duration must be between 2 and 120 seconds.")

    now = time.monotonic()
    return {
        "id": uuid.uuid4().hex,
        "username": username,
        "message": message,
        "color": color,
        "badges": badges,
        "received_at": now,
        "expires_at": now + duration,
        "duration": duration,
    }


def _get_active_chat_messages() -> list[dict[str, object]]:
    now = time.monotonic()
    with _chat_lock:
        _chat_messages[:] = [
            item for item in _chat_messages
            if float(item.get("expires_at", 0.0)) > now
        ]
        return copy.deepcopy(_chat_messages)


def enqueue_chat_message(payload: object) -> dict[str, object]:
    message = normalize_chat_message(payload)
    with _chat_lock:
        now = time.monotonic()
        _chat_messages[:] = [
            item for item in _chat_messages
            if float(item.get("expires_at", 0.0)) > now
        ]
        _chat_messages.append(message)
        if len(_chat_messages) > CHAT_MAX_MESSAGES:
            del _chat_messages[:-CHAT_MAX_MESSAGES]
        count = len(_chat_messages)
    update_queue.put({"action": "chat_refresh"})
    return {"queued": True, "message_id": message["id"], "visible_messages": count}


def clear_chat_messages() -> None:
    with _chat_lock:
        _chat_messages.clear()
    update_queue.put({"action": "chat_clear"})


def normalize_update_payload(payload: object) -> dict[str, object]:
    """Validate data received from the browser before queuing it for Tkinter."""
    if not isinstance(payload, dict):
        raise ValueError("The request body must be a JSON object.")

    update: dict[str, object] = {}
    if "text" in payload:
        text = str(payload["text"])
        if len(text) > MAX_TEXT_LENGTH:
            raise ValueError(f"Ring text cannot exceed {MAX_TEXT_LENGTH} characters.")
        update["text"] = text
    if "color" in payload:
        update["color"] = normalize_color(payload["color"])
    if "visible" in payload:
        visible = payload["visible"]
        if isinstance(visible, bool):
            update["visible"] = visible
        elif isinstance(visible, str):
            normalized = visible.strip().lower()
            if normalized in {"1", "true", "yes", "on"}:
                update["visible"] = True
            elif normalized in {"0", "false", "no", "off"}:
                update["visible"] = False
            else:
                raise ValueError("Visibility must be true or false.")
        else:
            raise ValueError("Visibility must be true or false.")

    if not update:
        raise ValueError("No valid update values were supplied.")
    return update


def _parse_bool(value: object, field_name: str) -> bool:
    if isinstance(value, bool):
        return value
    if isinstance(value, str):
        normalized = value.strip().lower()
        if normalized in {"1", "true", "yes", "on"}:
            return True
        if normalized in {"0", "false", "no", "off"}:
            return False
    raise ValueError(f"{field_name} must be true or false.")


def _parse_offset(value: object, field_name: str, default: int) -> int:
    if isinstance(value, bool):
        raise ValueError(f"{field_name} must be a whole number between -1000 and 1000.")
    try:
        number = int(value)
    except (TypeError, ValueError) as error:
        raise ValueError(f"{field_name} must be a whole number between -1000 and 1000.") from error
    if not -1000 <= number <= 1000:
        raise ValueError(f"{field_name} must be between -1000 and 1000.")
    return number


def normalize_horizontal_payload(payload: object, current: dict[str, object]) -> dict[str, object]:
    if not isinstance(payload, dict):
        raise ValueError("The request body must be a JSON object.")
    result = copy.deepcopy(current)
    if "text" in payload:
        text = str(payload["text"])
        if len(text) > MAX_HORIZONTAL_TEXT_LENGTH:
            raise ValueError(f"Horizontal text cannot exceed {MAX_HORIZONTAL_TEXT_LENGTH} characters.")
        result["text"] = text
    if "color" in payload:
        result["color"] = normalize_color(payload["color"])
    if "visible" in payload:
        result["visible"] = _parse_bool(payload["visible"], "visible")
    if "offset_x" in payload:
        result["offset_x"] = _parse_offset(payload["offset_x"], "offset_x", 0)
    if "offset_y" in payload:
        result["offset_y"] = _parse_offset(payload["offset_y"], "offset_y", 70)
    if not any(key in payload for key in {"text", "color", "visible", "offset_x", "offset_y"}):
        raise ValueError("Provide at least one horizontal text setting.")
    return result


def normalize_pixel_map_payload(payload: object, current: dict[str, object]) -> dict[str, object]:
    if not isinstance(payload, dict):
        raise ValueError("The request body must be a JSON object.")
    if payload.get("clear") is True:
        cleared = copy.deepcopy(current)
        cleared.update({"rows": [], "visible": False})
        return cleared

    result = copy.deepcopy(current)
    if "rows" in payload:
        rows = payload["rows"]
        if not isinstance(rows, list) or not all(isinstance(row, str) for row in rows):
            raise ValueError("rows must be an array of strings.")
        if len(rows) > MAX_PIXEL_ROWS:
            raise ValueError(f"Pixel maps can have at most {MAX_PIXEL_ROWS} rows.")
        if rows:
            width = len(rows[0])
            if width < 1 or width > MAX_PIXEL_COLUMNS:
                raise ValueError(f"Pixel map rows must be between 1 and {MAX_PIXEL_COLUMNS} characters wide.")
            if any(len(row) != width for row in rows):
                raise ValueError("Every pixel map row must have exactly the same width.")
            if any(not character.isprintable() for row in rows for character in row):
                raise ValueError("Pixel map rows may only contain printable characters.")
        result["rows"] = rows

    if "palette" in payload:
        palette = payload["palette"]
        if not isinstance(palette, dict):
            raise ValueError("palette must be an object mapping one-character symbols to colors.")
        normalized_palette: dict[str, str] = {}
        for symbol, color in palette.items():
            if not isinstance(symbol, str) or len(symbol) != 1 or symbol in {".", " "} or not symbol.isprintable():
                raise ValueError("Palette keys must be single printable characters other than dot or space.")
            normalized_palette[symbol] = normalize_color(color)
        result["palette"] = normalized_palette

    if "pixel_size" in payload:
        size = _parse_offset(payload["pixel_size"], "pixel_size", 7)
        if not 2 <= size <= 32:
            raise ValueError("pixel_size must be between 2 and 32.")
        result["pixel_size"] = size
    if "visible" in payload:
        result["visible"] = _parse_bool(payload["visible"], "visible")
    if "offset_x" in payload:
        result["offset_x"] = _parse_offset(payload["offset_x"], "offset_x", 76)
    if "offset_y" in payload:
        result["offset_y"] = _parse_offset(payload["offset_y"], "offset_y", -18)
    if "wobble" in payload:
        result["wobble"] = _parse_bool(payload["wobble"], "wobble")

    rows = result.get("rows", [])
    palette = result.get("palette", {})
    if rows:
        used_symbols = {character for row in rows for character in row if character not in {".", " "}}
        missing_symbols = sorted(used_symbols.difference(palette))
        if missing_symbols:
            raise ValueError("Missing palette color for symbol(s): " + ", ".join(missing_symbols))
        filled_count = sum(character not in {".", " "} for row in rows for character in row)
        if filled_count > MAX_PIXEL_COUNT:
            raise ValueError(f"Pixel maps may contain at most {MAX_PIXEL_COUNT} visible cells.")

    if not any(key in payload for key in {"rows", "palette", "pixel_size", "visible", "offset_x", "offset_y", "wobble"}):
        raise ValueError("Provide at least one pixel map setting, or set clear to true.")
    return result


def normalize_visualizer_payload(
    payload: object,
    current: dict[str, object] | None = None,
) -> dict[str, object]:
    """Validate one compact audio-visualizer frame/configuration."""
    if not isinstance(payload, dict):
        raise ValueError("The visualizer request body must be a JSON object.")

    result = copy.deepcopy(current or DEFAULT_VISUALIZER_STATE)
    if payload.get("clear") is True:
        result["levels"] = []
        result["visible"] = False
        return result

    if "levels" in payload:
        raw_levels = payload["levels"]
        if not isinstance(raw_levels, list) or not 1 <= len(raw_levels) <= 32:
            if raw_levels == [] and payload.get("visible") is False:
                result["levels"] = []
            else:
                raise ValueError("levels must contain between 1 and 32 numeric values.")
        else:
            levels: list[float] = []
            for index, value in enumerate(raw_levels):
                if isinstance(value, bool) or not isinstance(value, (int, float)):
                    raise ValueError(f"levels[{index}] must be a number between 0 and 1.")
                level = float(value)
                if not math.isfinite(level) or not 0.0 <= level <= 1.0:
                    raise ValueError(f"levels[{index}] must be between 0 and 1.")
                levels.append(level)
            result["levels"] = levels

    if "rows" in payload:
        rows = _parse_offset(payload["rows"], "rows", 12)
        if not 4 <= rows <= 16:
            raise ValueError("rows must be between 4 and 16.")
        result["rows"] = rows

    if "pixel_size" in payload:
        pixel_size = _parse_offset(payload["pixel_size"], "pixel_size", 5)
        if not 2 <= pixel_size <= 12:
            raise ValueError("pixel_size must be between 2 and 12.")
        result["pixel_size"] = pixel_size

    for key in ("color", "accent_color", "peak_color"):
        if key in payload:
            result[key] = normalize_color(payload[key])

    for key, default in (("offset_x", 150), ("offset_y", 90)):
        if key in payload:
            result[key] = _parse_offset(payload[key], key, default)

    if "wobble" in payload:
        result["wobble"] = _parse_bool(payload["wobble"], "wobble")
    if "visible" in payload:
        result["visible"] = _parse_bool(payload["visible"], "visible")
    elif "levels" in payload:
        result["visible"] = True

    if not any(key in payload for key in {
        "levels", "rows", "pixel_size", "color", "accent_color", "peak_color",
        "offset_x", "offset_y", "wobble", "visible", "clear",
    }):
        raise ValueError("Provide levels or visualizer display settings.")
    return result


def queue_visualizer_frame(payload: object) -> dict[str, object]:
    """Store the latest frame and discard older unpainted frames."""
    with _visualizer_state_lock:
        updated = normalize_visualizer_payload(payload, visualizer_state)
        visualizer_state.clear()
        visualizer_state.update(copy.deepcopy(updated))

        frame = copy.deepcopy(updated)
        try:
            visualizer_frame_queue.put_nowait(frame)
        except queue.Full:
            try:
                visualizer_frame_queue.get_nowait()
            except queue.Empty:
                pass
            visualizer_frame_queue.put_nowait(frame)
    return {"queued": True, "columns": len(updated.get("levels", [])), "visible": bool(updated.get("visible"))}


def _get_visual_state(state: dict[str, object]) -> dict[str, object]:
    with _visual_state_lock:
        return copy.deepcopy(state)


def _get_visualizer_state() -> dict[str, object]:
    with _visualizer_state_lock:
        return copy.deepcopy(visualizer_state)


def _set_visual_state(state: dict[str, object], payload: object, normalizer) -> dict[str, object]:
    with _visual_state_lock:
        updated = normalizer(payload, state)
        state.clear()
        state.update(copy.deepcopy(updated))
    return copy.deepcopy(updated)


def _expire_overlay_alert(generation: int) -> None:
    """Queue a clear only if this timer still belongs to the newest alert."""
    global _overlay_alert_timer
    with _overlay_alert_lock:
        if generation != _overlay_alert_generation:
            return
        _overlay_alert_timer = None
        update_queue.put({"action": "overlay_clear", "generation": generation})


def queue_overlay_alert(payload: object) -> dict[str, object]:
    """Validate and queue all visual/audio layers as one timed alert."""
    global _overlay_alert_generation, _overlay_alert_timer

    if not isinstance(payload, dict):
        raise ValueError("The request body must be a JSON object.")

    ring_payload = payload.get("ring", {"visible": True})
    horizontal_payload = payload.get("horizontal", {"visible": True})
    pixel_payload = payload.get("pixel_map", {"clear": True})
    sound_payload = payload.get("sound")

    raw_duration = payload.get("duration", 6.0)
    if isinstance(raw_duration, bool) or not isinstance(raw_duration, (int, float)):
        raise ValueError("duration must be a number between 0 and 120 seconds.")
    duration = float(raw_duration)
    if not math.isfinite(duration) or not 0 <= duration <= 120:
        raise ValueError("duration must be between 0 and 120 seconds.")

    ring_update = normalize_update_payload(ring_payload)
    if sound_payload is not None:
        if winsound is None:
            raise ValueError("Sound playback is available only in the Windows application.")
        normalized_sound = normalize_sound_payload(sound_payload)
    else:
        normalized_sound = None

    # Keep concurrent API callers in order while taking snapshots of the
    # current visual configuration and replacing the existing expiry timer.
    with _overlay_alert_lock:
        with _visual_state_lock:
            next_horizontal = normalize_horizontal_payload(horizontal_payload, horizontal_state)
            next_pixel_map = normalize_pixel_map_payload(pixel_payload, pixel_map_state)
            horizontal_state.clear()
            horizontal_state.update(copy.deepcopy(next_horizontal))
            pixel_map_state.clear()
            pixel_map_state.update(copy.deepcopy(next_pixel_map))

        _overlay_alert_generation += 1
        generation = _overlay_alert_generation

        if _overlay_alert_timer is not None:
            _overlay_alert_timer.cancel()
            _overlay_alert_timer = None

        update_queue.put({
            "action": "overlay_alert",
            "generation": generation,
            "ring": ring_update,
            "horizontal": copy.deepcopy(next_horizontal),
            "pixel_map": copy.deepcopy(next_pixel_map),
        })

        if normalized_sound is not None:
            sound_queue.put(normalized_sound)

        if duration > 0:
            timer = threading.Timer(duration, _expire_overlay_alert, args=(generation,))
            timer.daemon = True
            _overlay_alert_timer = timer
            timer.start()

    return {"queued": True, "generation": generation, "duration": duration}


# ---------------------------------------------------------------------------
# HTTP server
# ---------------------------------------------------------------------------

class RingHTTPServer(ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True


class RingAPIHandler(BaseHTTPRequestHandler):
    """Serve the local control panel and accept overlay/reminder updates."""

    server_version = "RubberRing/2.2"

    def log_message(self, _format: str, *args: object) -> None:
        return

    def _send_json(self, status_code: int, payload: dict[str, object]) -> None:
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        self.send_response(status_code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def _send_html(self, html: str) -> None:
        body = html.encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def _read_json(self) -> object:
        content_length = int(self.headers.get("Content-Length", "0"))
        if content_length <= 0:
            raise ValueError("The request body is empty.")
        if content_length > 64 * 1024:
            raise ValueError("The request body is too large.")
        return json.loads(self.rfile.read(content_length).decode("utf-8"))

    def _queue_update(self, payload: object) -> None:
        update_queue.put(normalize_update_payload(payload))

    def _runtime_state(self):
        return getattr(self.server, "runtime_state", None)

    def _send_static(self, filename: str, content_type: str) -> None:
        # Only known, packaged assets are served; request paths never become
        # filesystem paths.
        allowed = {"index.html", "overlay-script.js", "dashboard.html"}
        if filename not in allowed:
            self._send_json(404, {"error": "Not found"})
            return
        asset = Path(__file__).resolve().parent / "obs" / "browser_source" / filename
        try:
            body = asset.read_bytes()
        except OSError:
            self._send_json(500, {"error": f"OBS Browser Source asset is missing: {filename}"})
            return
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def do_OPTIONS(self) -> None:  # noqa: N802
        self.send_response(204)
        self.send_header("Allow", "GET, POST, OPTIONS")
        self.send_header("Content-Length", "0")
        self.end_headers()

    def do_GET(self) -> None:  # noqa: N802
        parsed = urlparse(self.path)
        path = parsed.path

        if path in {"/", "/index.html"}:
            self._send_html(HTML_UI)
            return
        if path == "/health":
            self._send_json(200, {"status": "ok"})
            return
        if path in {"/obs", "/obs/"}:
            self._send_static("index.html", "text/html; charset=utf-8")
            return
        if path == "/obs/overlay-script.js":
            self._send_static("overlay-script.js", "application/javascript; charset=utf-8")
            return
        if path in {"/dashboard", "/dashboard/"}:
            self._send_static("dashboard.html", "text/html; charset=utf-8")
            return
        if path == "/addons":
            manager = getattr(self.server, "addon_host", None)
            if manager is None:
                detail = getattr(self.server, "addon_host_error", "")
                self._send_json(503, {
                    "error": "Add-on host is unavailable. Check renderer.log for the startup error.",
                    "detail": detail,
                })
                return
            runtime = self._runtime_state()
            integrations = {}
            if runtime is not None:
                with runtime.lock:
                    integrations = dict(runtime.integrations)
            try:
                self._send_json(200, manager.list_addons(integrations))
            except Exception as error:
                self._send_json(500, {
                    "error": f"Could not discover add-ons: {type(error).__name__}: {error}"
                })
            return
        if path == "/v1/source/state":
            runtime = self._runtime_state()
            if runtime is None:
                self._send_json(503, {"error": "Shared renderer state is unavailable."})
                return
            with runtime.lock:
                runtime.metrics["browser_source_last_seen"] = time.time()
                if runtime.metrics.get("browser_source") == "waiting":
                    runtime.metrics["browser_source"] = "connected"
            self._send_json(200, runtime.snapshot())
            return
        if path == "/v1/state":
            runtime = self._runtime_state()
            self._send_json(200, runtime.snapshot() if runtime is not None else {"status": "unavailable"})
            return
        if path == "/v1/health":
            runtime = self._runtime_state()
            self._send_json(200, {
                "status": "ok", "version": "1.3.0",
                "uptime_seconds": round(time.time() - runtime.started, 1) if runtime is not None else 0,
            })
            return
        if path == "/v1/diagnostics":
            runtime = self._runtime_state()
            self._send_json(200, runtime.diagnostics() if runtime is not None else {"status": "unavailable"})
            return
        if path == "/v1/profiles":
            runtime = self._runtime_state()
            self._send_json(200, runtime.profiles.all() if runtime is not None else {"profiles": {}})
            return
        if path == "/renderer":
            self._send_json(200, dict(renderer_runtime))
            return
        if path == "/scale":
            current_scale = float(renderer_runtime.get("ui_scale", 1.0))
            self._send_json(200, {
                "ui_scale": current_scale,
                "ui_scale_source": str(renderer_runtime.get("ui_scale_source", "unknown")),
                "minimum": MIN_UI_SCALE,
                "maximum": MAX_UI_SCALE,
                "step": 0.05,
            })
            return
        if path == "/alerts":
            self._send_json(200, {"alerts": alert_store.list_alerts()})
            return
        if path == "/sounds":
            self._send_json(200, {
                "presets": [
                    {"id": name, "matrix": str(config["matrix"]), "step_ms": int(config["step_ms"])}
                    for name, config in SOUND_PRESETS.items()
                ],
                "matrix_codes": {"0": "rest", **{code: note for code, note in SOUND_NOTE_CODES.items()}},
                "max_steps": MAX_SOUND_STEPS,
            })
            return
        if path == "/horizontal":
            self._send_json(200, _get_visual_state(horizontal_state))
            return
        if path == "/pixel-map":
            self._send_json(200, _get_visual_state(pixel_map_state))
            return
        if path == "/visualizer":
            with _visualizer_state_lock:
                self._send_json(200, copy.deepcopy(visualizer_state))
            return
        if path == "/chat":
            messages = _get_active_chat_messages()
            public_messages = [
                {key: item[key] for key in ("id", "username", "message", "color", "badges", "duration")}
                for item in messages
            ]
            self._send_json(200, {
                "messages": public_messages,
                "max_messages": CHAT_MAX_MESSAGES,
                "position": "left-of-cursor",
                "appearance": "bubbles",
            })
            return
        if path == "/update":
            params = parse_qs(parsed.query, keep_blank_values=True)
            payload = {key: values[0] for key, values in params.items() if values}
            try:
                self._queue_update(payload)
                self._send_json(200, {"queued": payload})
            except ValueError as error:
                self._send_json(400, {"error": str(error)})
            return

        # Text shortcut: /YOUR%20TEXT%20HERE
        clean_text = unquote(path.lstrip("/"))
        if clean_text and clean_text != "favicon.ico":
            try:
                payload = normalize_update_payload({"text": f"{clean_text} • ", "visible": True})
                update_queue.put(payload)
                self._send_json(200, {"updated_text": payload["text"]})
            except ValueError as error:
                self._send_json(400, {"error": str(error)})
            return
        self._send_json(404, {"error": "Not found"})

    def do_POST(self) -> None:  # noqa: N802
        path = urlparse(self.path).path

        addon_host = getattr(self.server, "addon_host", None)
        if path == "/v1/addons/register":
            if addon_host is None:
                self._send_json(503, {"error": "The add-on runtime is unavailable."})
                return
            try:
                payload = self._read_json()
                if not isinstance(payload, dict):
                    raise ValueError("Registration body must be an object.")
                addon_id = str(payload.get("addon_id", ""))
                manifest = payload.get("manifest")
                token = self.headers.get("X-Rubber-Ring-Addon-Token", "")
                result = addon_host.register_runtime(addon_id, token, manifest)
                runtime = self._runtime_state()
                if runtime is not None:
                    with runtime.lock:
                        runtime.integrations[addon_id] = {"status": "registered", "updated_at": time.time()}
                self._send_json(200, result)
            except (UnicodeDecodeError, json.JSONDecodeError, ValueError, PermissionError, OSError) as error:
                self._send_json(400, {"error": str(error)})
            return

        if path == "/v1/addons/heartbeat":
            if addon_host is None:
                self._send_json(503, {"error": "The add-on runtime is unavailable."})
                return
            try:
                payload = self._read_json()
                if not isinstance(payload, dict):
                    raise ValueError("Heartbeat body must be an object.")
                addon_id = str(payload.get("addon_id", ""))
                token = self.headers.get("X-Rubber-Ring-Addon-Token", "")
                self._send_json(200, addon_host.heartbeat(addon_id, token))
            except (UnicodeDecodeError, json.JSONDecodeError, ValueError, PermissionError, OSError) as error:
                self._send_json(403, {"error": str(error)})
            return

        addon_match = re.fullmatch(r"/addons/([a-z0-9-]+)/(start|stop|config)", path)
        action_match = re.fullmatch(r"/addons/([a-z0-9-]+)/actions/([a-z0-9-]+)", path)
        if addon_match or action_match:
            if addon_host is None:
                self._send_json(503, {"error": "The add-on runtime is unavailable."})
                return
            try:
                payload = self._read_json() if int(self.headers.get("Content-Length", "0") or 0) else {}
                if addon_match:
                    addon_id, operation = addon_match.groups()
                    if operation == "start":
                        result = addon_host.start(addon_id)
                        self._send_json(202, {"started": True, **result})
                    elif operation == "stop":
                        result = addon_host.stop(addon_id)
                        runtime = self._runtime_state()
                        if runtime is not None:
                            with runtime.lock:
                                if addon_id in runtime.integrations:
                                    runtime.integrations[addon_id] = {
                                        "status": "stopped", "updated_at": time.time(),
                                    }
                        self._send_json(200, {"stopped": True, **result})
                    else:
                        config = addon_host.save_config(addon_id, payload)
                        self._send_json(200, {"saved": True, "config": config})
                else:
                    addon_id, action_id = action_match.groups()
                    result = addon_host.run_action(addon_id, action_id)
                    self._send_json(200, result)
            except (UnicodeDecodeError, json.JSONDecodeError, ValueError, RuntimeError, OSError, TimeoutError, subprocess.TimeoutExpired) as error:
                self._send_json(400, {"error": str(error)})
            return

        if path in {"/v1/events", "/v1/position", "/v1/profiles", "/v1/diagnostics", "/v1/integrations"}:
            runtime = self._runtime_state()
            if runtime is None:
                self._send_json(503, {"error": "Shared renderer state is unavailable."})
                return
            try:
                payload = self._read_json()
                if not isinstance(payload, dict):
                    raise ValueError("The request body must be a JSON object.")
                with runtime.lock:
                    runtime.metrics["requests"] += 1
                if path == "/v1/events":
                    self._send_json(202, runtime.events.submit(payload))
                elif path == "/v1/position":
                    runtime.set_position(payload)
                    self._send_json(202, {"status": "accepted"})
                elif path == "/v1/profiles":
                    self._send_json(200, runtime.profiles.update(payload))
                elif path == "/v1/diagnostics":
                    with runtime.lock:
                        if "fps" in payload:
                            runtime.metrics["browser_fps"] = max(0, min(float(payload["fps"]), 1000))
                        if "browser_source" in payload:
                            runtime.metrics["browser_source"] = str(payload["browser_source"])[:40]
                            runtime.metrics["browser_source_last_seen"] = time.time()
                        if "renderer_mode" in payload:
                            runtime.metrics["renderer_mode"] = str(payload["renderer_mode"])[:40]
                        if "gpu_device" in payload:
                            runtime.metrics["gpu_device"] = str(payload["gpu_device"])[:160]
                        if "last_error" in payload:
                            runtime.metrics["last_error"] = str(payload["last_error"])[:500]
                            runtime.metrics["last_error_at"] = time.time()
                    self._send_json(202, {"status": "accepted"})
                else:
                    integration_id = str(payload.get("integration_id", "")).strip()
                    if not integration_id:
                        raise ValueError("integration_id is required")
                    with runtime.lock:
                        runtime.integrations[integration_id] = {
                            "status": str(payload.get("status", "connected"))[:40],
                            "updated_at": time.time(),
                        }
                    self._send_json(202, {"status": "accepted"})
            except (UnicodeDecodeError, json.JSONDecodeError, ValueError, KeyError, TypeError) as error:
                self._send_json(400, {"error": str(error)})
            except Exception as error:
                self._send_json(500, {"error": f"Internal API error: {error}"})
            return

        if path == "/alerts/claim-due":
            try:
                self._read_json() if int(self.headers.get("Content-Length", "0") or 0) else {}
                due = alert_store.claim_due(datetime.now())
                for alert in due:
                    update_queue.put({"action": "alert", "alert": alert})
                self._send_json(200, {"fired": len(due)})
            except (OSError, ValueError) as error:
                self._send_json(500, {"error": f"Could not check reminders: {error}"})
            return

        if path == "/scale":
            try:
                payload = normalize_overlay_scale_payload(self._read_json())
                if payload.get("automatic") is True:
                    _save_overlay_scale(None)
                    automatic_scale, automatic_source = _detect_overlay_ui_scale(ctypes.windll.user32)
                    update_queue.put({
                        "action": "scale", "scale": automatic_scale,
                        "source": automatic_source,
                    })
                    self._send_json(202, {
                        "queued": True, "automatic": True,
                        "ui_scale": automatic_scale, "ui_scale_source": automatic_source,
                    })
                else:
                    value = float(payload["scale"])
                    _save_overlay_scale(value)
                    update_queue.put({
                        "action": "scale", "scale": value,
                        "source": "saved browser setting",
                    })
                    self._send_json(202, {
                        "queued": True, "ui_scale": value,
                        "ui_scale_source": "saved browser setting",
                    })
            except (UnicodeDecodeError, json.JSONDecodeError, ValueError) as error:
                self._send_json(400, {"error": str(error)})
            except OSError as error:
                self._send_json(500, {"error": str(error)})
            return

        if path == "/shutdown":
            update_queue.put({"action": "shutdown"})
            self._send_json(200, {"status": "shutting down"})
            return

        if path == "/overlay":
            try:
                payload = self._read_json()
                result = queue_overlay_alert(payload)
                self._send_json(202, result)
            except (UnicodeDecodeError, json.JSONDecodeError, ValueError) as error:
                self._send_json(400, {"error": str(error)})
            return

        if path == "/chat":
            try:
                payload = self._read_json()
                result = enqueue_chat_message(payload)
                self._send_json(202, result)
            except (UnicodeDecodeError, json.JSONDecodeError, ValueError) as error:
                self._send_json(400, {"error": str(error)})
            return

        if path == "/chat/clear":
            clear_chat_messages()
            self._send_json(200, {"cleared": True})
            return

        if path == "/update":
            try:
                payload = self._read_json()
                normalized = normalize_update_payload(payload)
                update_queue.put(normalized)
                self._send_json(200, {"queued": normalized})
            except (UnicodeDecodeError, json.JSONDecodeError, ValueError) as error:
                self._send_json(400, {"error": str(error)})
            return

        if path == "/horizontal":
            try:
                payload = self._read_json()
                updated = _set_visual_state(horizontal_state, payload, normalize_horizontal_payload)
                update_queue.put({"action": "horizontal", "config": updated})
                self._send_json(200, {"horizontal": updated, "queued": True})
            except (UnicodeDecodeError, json.JSONDecodeError, ValueError) as error:
                self._send_json(400, {"error": str(error)})
            return

        if path == "/pixel-map":
            try:
                payload = self._read_json()
                updated = _set_visual_state(pixel_map_state, payload, normalize_pixel_map_payload)
                update_queue.put({"action": "pixel_map", "config": updated})
                self._send_json(200, {"pixel_map": updated, "queued": True})
            except (UnicodeDecodeError, json.JSONDecodeError, ValueError) as error:
                self._send_json(400, {"error": str(error)})
            return

        if path == "/visualizer/frame":
            try:
                payload = self._read_json()
                result = queue_visualizer_frame(payload)
                self._send_json(202, result)
            except (UnicodeDecodeError, json.JSONDecodeError, ValueError) as error:
                self._send_json(400, {"error": str(error)})
            return

        if path == "/visualizer/stop":
            result = queue_visualizer_frame({"visible": False, "levels": []})
            self._send_json(202, result)
            return

        if path == "/sound":
            if winsound is None:
                self._send_json(503, {"error": "Sound playback is available only in the Windows application."})
                return
            try:
                payload = self._read_json()
                sound = normalize_sound_payload(payload)
                sound_queue.put(sound)
                self._send_json(202, {
                    "queued": True,
                    "preset": sound["preset"],
                    "matrix": sound["matrix"],
                    "step_ms": sound["step_ms"],
                    "volume": sound["volume"],
                })
            except (UnicodeDecodeError, json.JSONDecodeError, ValueError) as error:
                self._send_json(400, {"error": str(error)})
            return

        if path == "/alerts":
            try:
                payload = self._read_json()
                if not isinstance(payload, dict):
                    raise ValueError("The request body must be a JSON object.")
                alert = alert_store.add(
                    title=str(payload.get("title", "")),
                    time_text=str(payload.get("time", "")),
                    repeat=str(payload.get("repeat", "daily")),
                    date_text=(str(payload["date"]) if payload.get("date") else None),
                    sound=str(payload.get("sound", "soothing")),
                )
                self._send_json(201, {"alert": alert})
            except (UnicodeDecodeError, json.JSONDecodeError, ValueError) as error:
                self._send_json(400, {"error": str(error)})
            except OSError as error:
                self._send_json(500, {"error": f"Could not save reminders: {error}"})
            return

        match = re.fullmatch(r"/alerts/([a-f0-9]{32})/(toggle|delete)", path)
        if match:
            alert_id, action = match.groups()
            try:
                if action == "toggle":
                    updated = alert_store.toggle(alert_id)
                    if updated is None:
                        self._send_json(404, {"error": "Reminder not found."})
                    else:
                        self._send_json(200, {"alert": updated})
                else:
                    deleted = alert_store.delete(alert_id)
                    self._send_json(200 if deleted else 404, {"deleted": deleted})
            except OSError as error:
                self._send_json(500, {"error": f"Could not update reminders: {error}"})
            return

        self._send_json(404, {"error": "Endpoint not found"})

    def do_DELETE(self) -> None:  # noqa: N802
        parsed = urlparse(self.path)
        if parsed.path != "/v1/events":
            self._send_json(404, {"error": "Endpoint not found"})
            return
        source_id = parse_qs(parsed.query).get("source_id", [""])[0]
        if not source_id:
            self._send_json(400, {"error": "source_id is required; global clear is disabled."})
            return
        runtime = self._runtime_state()
        if runtime is None:
            self._send_json(503, {"error": "Shared renderer state is unavailable."})
            return
        self._send_json(200, runtime.events.clear_source(source_id))


# ---------------------------------------------------------------------------
# Overlay data model
# ---------------------------------------------------------------------------

@dataclass
class RingNode:
    canvas_ids: tuple[int, ...]
    x: float
    y: float
    velocity_x: float
    velocity_y: float
    base_angle: float
    cos_base_angle: float
    sin_base_angle: float
    stiffness: float
    last_drawn_x: float
    last_drawn_y: float


@dataclass
class HorizontalTextNode:
    canvas_ids: tuple[int, ...]
    character: str
    index: int
    x: float
    y: float
    velocity_x: float
    velocity_y: float
    last_drawn_x: float
    last_drawn_y: float


@dataclass
class PixelNode:
    canvas_id: int
    row: int
    column: int
    color: str
    x: float
    y: float
    velocity_x: float
    velocity_y: float
    last_drawn_x: float
    last_drawn_y: float


@dataclass
class ChatBubble:
    canvas_ids: tuple[int, int, int, int, int]
    width: int
    height: int
    x: float = 0.0
    y: float = 0.0
    velocity_x: float = 0.0
    velocity_y: float = 0.0


@dataclass
class VisualizerCell:
    canvas_id: int
    column: int
    row: int
    x: float
    y: float
    velocity_y: float = 0.0
    last_drawn_y: float = 0.0
    active: bool = False


# ---------------------------------------------------------------------------
# Windows DPI and virtual desktop helpers
# ---------------------------------------------------------------------------

def _enable_per_monitor_dpi_awareness(user32: Any | None = None) -> str:
    """Enable physical-pixel coordinates before creating any desktop window.

    This must run before Tk or Pyglet creates an HWND. If process awareness was
    already fixed by a manifest or imported library, the UI thread is still
    switched to Per-Monitor V2 where Windows allows it.
    """
    if not hasattr(ctypes, "windll"):
        return "not applicable (non-Windows)"

    user32 = user32 or ctypes.windll.user32
    process_status = "process DPI context unchanged"
    set_context = getattr(user32, "SetProcessDpiAwarenessContext", None)
    if set_context is not None:
        try:
            set_context.argtypes = [ctypes.c_void_p]
            set_context.restype = wintypes.BOOL
            if set_context(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2):
                process_status = "process Per-Monitor DPI awareness V2"
            else:
                # FALSE usually means DPI awareness was already set. Windows
                # does not permit changing the process default after UI setup.
                process_status = "process DPI context already configured"
        except (AttributeError, OSError, TypeError):
            process_status = "process DPI API unavailable"
    else:
        # Windows 8.1 fallback: per-monitor aware (without V2 window behavior).
        try:
            shcore = ctypes.windll.shcore
            set_awareness = shcore.SetProcessDpiAwareness
            set_awareness.argtypes = [ctypes.c_int]
            set_awareness.restype = ctypes.c_long
            result = int(set_awareness(2))  # PROCESS_PER_MONITOR_DPI_AWARE
            process_status = (
                "process Per-Monitor DPI awareness"
                if result == 0 else "process DPI context already configured"
            )
        except (AttributeError, OSError, TypeError):
            try:
                if user32.SetProcessDPIAware():
                    process_status = "process System DPI awareness (legacy fallback)"
            except (AttributeError, OSError):
                process_status = "process DPI awareness unchanged"

    # Thread awareness overrides the process default for coordinate-sensitive
    # calls made by Tk/Pyglet on this UI thread. Keep this context for the app's
    # lifetime so GetSystemMetrics and GetCursorPos use the same pixel space.
    thread_status = "UI thread DPI context unchanged"
    set_thread_context = getattr(user32, "SetThreadDpiAwarenessContext", None)
    if set_thread_context is not None:
        try:
            set_thread_context.argtypes = [ctypes.c_void_p]
            set_thread_context.restype = ctypes.c_void_p
            previous_context = set_thread_context(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
            if previous_context:
                thread_status = "UI thread Per-Monitor DPI awareness V2"
        except (AttributeError, OSError, TypeError):
            thread_status = "UI thread DPI override unavailable"

    return f"{process_status}; {thread_status}"


def _get_virtual_screen_bounds(user32: Any) -> tuple[int, int, int, int, int]:
    """Return the complete virtual desktop rectangle and attached monitor count."""
    left = int(user32.GetSystemMetrics(SM_XVIRTUALSCREEN))
    top = int(user32.GetSystemMetrics(SM_YVIRTUALSCREEN))
    width = max(1, int(user32.GetSystemMetrics(SM_CXVIRTUALSCREEN)))
    height = max(1, int(user32.GetSystemMetrics(SM_CYVIRTUALSCREEN)))
    monitor_count = max(1, int(user32.GetSystemMetrics(SM_CMONITORS)))
    return left, top, width, height, monitor_count


def _load_saved_overlay_scale() -> float | None:
    """Return the saved browser-selected scale, if one is available."""
    try:
        data = json.loads(UI_SETTINGS_FILE.read_text(encoding="utf-8"))
        value = float(data.get("ui_scale")) if isinstance(data, dict) else None
        if value is not None and MIN_UI_SCALE <= value <= MAX_UI_SCALE:
            return round(value, 3)
    except (OSError, ValueError, TypeError, json.JSONDecodeError):
        pass
    return None


def _save_overlay_scale(value: float | None) -> None:
    """Persist a manual scale; None removes the override and restores auto mode."""
    if value is None:
        try:
            UI_SETTINGS_FILE.unlink(missing_ok=True)
        except OSError as error:
            raise OSError(f"Could not reset overlay size settings: {error}") from error
        return

    scale = float(value)
    if not MIN_UI_SCALE <= scale <= MAX_UI_SCALE:
        raise ValueError(f"Overlay scale must be between {MIN_UI_SCALE:.2f} and {MAX_UI_SCALE:.2f}.")
    APP_DATA_DIR.mkdir(parents=True, exist_ok=True)
    temporary = UI_SETTINGS_FILE.with_suffix(".tmp")
    temporary.write_text(
        json.dumps({"ui_scale": round(scale, 3)}, indent=2),
        encoding="utf-8",
    )
    temporary.replace(UI_SETTINGS_FILE)


def normalize_overlay_scale_payload(payload: object) -> dict[str, object]:
    """Validate the browser's overlay-scale request."""
    if not isinstance(payload, dict):
        raise ValueError("The overlay-scale request must be a JSON object.")
    if payload.get("automatic") is True:
        return {"automatic": True}
    try:
        scale = float(payload.get("scale"))
    except (TypeError, ValueError):
        raise ValueError("Provide a numeric scale between 0.75 and 2.00.") from None
    if not math.isfinite(scale) or not MIN_UI_SCALE <= scale <= MAX_UI_SCALE:
        raise ValueError(f"Overlay scale must be between {MIN_UI_SCALE:.2f} and {MAX_UI_SCALE:.2f}.")
    return {"scale": round(scale, 2), "automatic": False}


def _detect_overlay_ui_scale(user32: Any) -> tuple[float, str]:
    """Choose one scale for the whole virtual desktop so monitors stay consistent.

    The scale is based on the primary display's effective DPI and physical
    resolution, with a modest 1.12x minimum so 1080p displays also benefit from
    the slightly larger default graphics. RUBBER_RING_UI_SCALE can override it.
    """
    override = os.environ.get("RUBBER_RING_UI_SCALE", "").strip()
    if override:
        try:
            value = float(override)
            if not 0.75 <= value <= 2.0:
                raise ValueError("scale must be between 0.75 and 2.0")
            return value, "environment override"
        except ValueError as exc:
            raise ValueError(
                "RUBBER_RING_UI_SCALE must be a number between 0.75 and 2.0."
            ) from exc

    saved_scale = _load_saved_overlay_scale()
    if saved_scale is not None:
        return saved_scale, "saved browser setting"

    dpi_scale = 1.0
    dpi_source = "DPI unavailable"
    try:
        get_dpi = getattr(user32, "GetDpiForSystem", None)
        if get_dpi is not None:
            get_dpi.argtypes = []
            get_dpi.restype = wintypes.UINT
            dpi = int(get_dpi())
            if dpi >= 96:
                dpi_scale = dpi / 96.0
                dpi_source = f"system DPI {dpi}"
    except (AttributeError, OSError, TypeError, ValueError):
        pass

    try:
        primary_height = max(1, int(user32.GetSystemMetrics(1)))  # SM_CYSCREEN
    except (AttributeError, OSError, TypeError, ValueError):
        primary_height = 1080
    resolution_scale = math.sqrt(primary_height / 1080.0)
    scale = min(1.5, max(1.12, dpi_scale, resolution_scale))
    return round(scale, 3), f"automatic ({dpi_source}, primary height {primary_height}px)"


# ---------------------------------------------------------------------------
# Cursor-following overlay
# ---------------------------------------------------------------------------

class RubberRingFollower:
    def __init__(self) -> None:
        if not hasattr(ctypes, "windll"):
            raise OSError("Rubber Ring Follower requires Windows.")

        self.user32 = ctypes.windll.user32
        # Must happen before Tk/Pyglet creates a window or screen metrics are
        # queried; otherwise mixed-DPI displays can use inconsistent units.
        self.dpi_awareness = _enable_per_monitor_dpi_awareness(self.user32)
        self.ui_scale, self.ui_scale_source = _detect_overlay_ui_scale(self.user32)
        self.scaled_outline_offsets = tuple(
            (x * self.ui_scale, y * self.ui_scale) for x, y in OUTLINE_OFFSETS
        )
        (
            self.screen_left,
            self.screen_top,
            self.screen_width,
            self.screen_height,
            self.monitor_count,
        ) = _get_virtual_screen_bounds(self.user32)
        renderer_runtime.update(
            dpi_awareness=self.dpi_awareness,
            ui_scale=self.ui_scale,
            ui_scale_source=self.ui_scale_source,
            virtual_screen={
                "left": self.screen_left,
                "top": self.screen_top,
                "width": self.screen_width,
                "height": self.screen_height,
                "monitor_count": self.monitor_count,
            },
        )

        self.root = tk.Tk()
        self.root.title("Rubber Ring Follower Controller")

        self.renderer_name = "tk"
        self.renderer_info = "Tk Canvas fallback"
        self.overlay_hwnd: int | None = None
        self.canvas: Any = None
        self._metrics_last_frame = time.perf_counter()
        self._metrics_window_started = self._metrics_last_frame
        self._metrics_frame_count = 0
        self._metrics_last_render_ms = 0.0
        self.last_toast_alert: dict[str, object] | None = None
        requested_renderer = self._requested_renderer()
        if requested_renderer not in {"auto", "opengl", "gpu", "tk"}:
            raise ValueError(
                "RUBBER_RING_RENDERER must be one of: auto, opengl, gpu, tk."
            )

        if requested_renderer != "tk":
            try:
                if PygletCanvas is None:
                    raise RuntimeError(
                        "The GPU renderer module could not be imported: "
                        f"{GPU_RENDERER_IMPORT_ERROR!r}"
                    )
                # The hidden Tk root still owns the HTTP/reminder event loop.
                # The visible, click-through desktop surface is a separate
                # transparent OpenGL window rendered in GPU batches.
                self.root.withdraw()
                self.canvas = PygletCanvas(
                    self.screen_width,
                    self.screen_height,
                    screen_left=self.screen_left,
                    screen_top=self.screen_top,
                    ui_scale=self.ui_scale,
                    on_close=lambda: update_queue.put({"action": "shutdown"}),
                )
                self.renderer_name = "opengl"
                self.renderer_info = self.canvas.renderer_info
                self.overlay_hwnd = self.canvas.hwnd
                renderer_runtime.update(backend=self.renderer_name, info=self.renderer_info)
                self._write_renderer_log(
                    f"DPI: {self.dpi_awareness}; virtual desktop="
                    f"({self.screen_left},{self.screen_top}) "
                    f"{self.screen_width}x{self.screen_height}; "
                    f"monitors={self.monitor_count}; UI scale={self.ui_scale:.3f} ({self.ui_scale_source}); "
                    f"{self.renderer_info}"
                )
            except Exception as error:
                if self.canvas is not None:
                    try:
                        self.canvas.close()
                    except Exception:
                        pass
                self.canvas = None
                self.root.deiconify()
                self._write_renderer_log(
                    f"OpenGL renderer unavailable; using Tk fallback. Reason: {error}. "
                    f"DPI={self.dpi_awareness}; virtual desktop="
                    f"({self.screen_left},{self.screen_top}) "
                    f"{self.screen_width}x{self.screen_height}; monitors={self.monitor_count}; "
                    f"UI scale={self.ui_scale:.3f} ({self.ui_scale_source})"
                )
                if requested_renderer in {"opengl", "gpu"}:
                    raise OSError(
                        "The OpenGL renderer was requested but could not start. "
                        "Use RUBBER_RING_RENDERER=tk to force the fallback, or "
                        "RUBBER_RING_RENDERER=auto to allow fallback automatically. "
                        f"Details: {error}"
                    ) from error

        if self.canvas is None:
            self._create_tk_overlay()
        self.hotkey_thread: threading.Thread | None = None
        self.hotkey_thread_id: int | None = None
        self.hotkey_registered = False
        self.hotkey_ready = threading.Event()
        self._start_global_exit_hotkey()
        self.cursor_point = wintypes.POINT()
        self.get_cursor_pos = self.user32.GetCursorPos
        self.get_cursor_pos.argtypes = [ctypes.POINTER(wintypes.POINT)]
        self.get_cursor_pos.restype = wintypes.BOOL
        self.get_async_key_state = self.user32.GetAsyncKeyState
        self.get_async_key_state.argtypes = [ctypes.c_int]
        self.get_async_key_state.restype = ctypes.c_short

        self.runtime_state = None
        self.runtime_state_error = ""
        self.addon_host = None
        self.addon_host_error = ""

        # Profile/renderer diagnostics must not take down the independent add-on
        # manager. Keep both startup paths isolated so a corrupt profile file
        # cannot make the whole Add-ons panel show as unavailable.
        try:
            if RuntimeState is None or ProfileStore is None:
                raise RuntimeError(f"Shared runtime modules could not be imported: {RUNTIME_IMPORT_ERROR!r}")
            profile_path = APP_DATA_DIR / "obs_profiles.json"
            had_profile_file = profile_path.exists()
            profiles = ProfileStore(profile_path)
            if not had_profile_file:
                profiles.update({
                    "profile_id": "primary",
                    "settings": {
                        "name": "Virtual desktop",
                        "monitor": {
                            "x": self.screen_left, "y": self.screen_top,
                            "width": self.screen_width, "height": self.screen_height,
                        },
                        "output": {"width": self.screen_width, "height": self.screen_height},
                    },
                })
            self.runtime_state = RuntimeState(profiles)
        except Exception as error:
            self.runtime_state_error = f"{type(error).__name__}: {error}"
            self._write_renderer_log(f"Shared renderer runtime unavailable: {self.runtime_state_error}")

        try:
            if AddonHost is None:
                raise RuntimeError(f"Add-on runtime could not be imported: {ADDON_HOST_IMPORT_ERROR!r}")
            self.addon_host = AddonHost(
                Path(sys.argv[0]).resolve().parent,
                APP_DATA_DIR / "addons",
                f"http://{API_HOST}:{API_PORT}",
            )
        except Exception as error:
            self.addon_host_error = f"{type(error).__name__}: {error}"
            self._write_renderer_log(f"Add-on runtime unavailable: {self.addon_host_error}")

        self.current_text = DEFAULT_TEXT
        self.current_color = DEFAULT_COLOR
        self.visible = True
        self.angle_offset = 0.0
        self.nodes: list[RingNode] = []
        self.horizontal_config = _get_visual_state(horizontal_state)
        self.horizontal_nodes: list[HorizontalTextNode] = []
        self.pixel_map_config = _get_visual_state(pixel_map_state)
        self.pixel_nodes: list[PixelNode] = []
        self.visualizer_config = _get_visualizer_state()
        self.visualizer_nodes: list[VisualizerCell] = []
        self.visualizer_levels: list[float] = []
        self.visualizer_visible = False
        self.visualizer_last_frame_at = 0.0
        self.visualizer_grid_shape: tuple[int, int, int] | None = None
        self.chat_bubbles: list[ChatBubble] = []
        self.chat_message_ids: tuple[str, ...] = ()
        self.animation_phase = 0.0
        # Remember the last visible text/layer so particle dust is emitted only
        # when content appears or changes, not on color-only redraws.
        self._last_ring_dust_text: str | None = None
        self._last_ring_dust_visible = False
        self._last_horizontal_dust_text: str | None = None
        self._last_horizontal_dust_visible = False
        self._last_pixel_dust_signature: tuple[object, ...] | None = None
        self._last_pixel_dust_visible = False
        self.http_server: RingHTTPServer | None = None
        self.server_thread: threading.Thread | None = None
        self.browser_open_timer: threading.Timer | None = None
        self.sound_player = SoundPlayer()
        self.sound_player.start()
        self.is_closing = False
        self._animation_failure_count = 0
        self.active_overlay_generation = 0
        self.toast_items: list[int] = []
        self.toast_after_id: str | None = None

        self._rebuild_ring()
        self._rebuild_horizontal_text()
        self._rebuild_pixel_map()
        self._start_api_server()

        self.root.protocol("WM_DELETE_WINDOW", self.close)
        self.animate()
        self.root.mainloop()

    def _ui(self, value: float) -> float:
        """Scale a visual dimension while leaving cursor coordinates in pixels."""
        return float(value) * self.ui_scale

    def _ui_font(self, font: Any) -> Any:
        """Scale a Tk-style font tuple for both GPU and Tk rendering backends."""
        if isinstance(font, (tuple, list)) and len(font) >= 2:
            family = font[0]
            try:
                size = max(1, int(round(float(font[1]) * self.ui_scale)))
            except (TypeError, ValueError):
                return font
            return (family, size, *font[2:])
        return font

    def _ui_outline_offsets(self) -> tuple[tuple[float, float], ...]:
        return self.scaled_outline_offsets

    @staticmethod
    def _requested_renderer() -> str:
        """Select auto/OpenGL/Tk from an environment variable or CLI switch."""
        configured = os.environ.get("RUBBER_RING_RENDERER", "").strip().lower()
        if configured:
            return configured
        for argument in sys.argv[1:]:
            if argument.startswith("--renderer="):
                return argument.split("=", 1)[1].strip().lower()
        return "auto"

    @staticmethod
    def _write_renderer_log(message: str) -> None:
        """Append renderer selection and startup errors to the user's log folder."""
        try:
            log_dir = APP_DATA_DIR / "logs"
            log_dir.mkdir(parents=True, exist_ok=True)
            with (log_dir / "renderer.log").open("a", encoding="utf-8") as stream:
                stream.write(f"[{datetime.now().isoformat(timespec='seconds')}] {message}\n")
        except OSError:
            pass

    def _create_tk_overlay(self) -> None:
        """Create the original color-keyed Tk overlay as a safe fallback."""
        self.root.geometry(
            f"{self.screen_width}x{self.screen_height}"
            f"+{self.screen_left}+{self.screen_top}"
        )
        self.root.overrideredirect(True)
        self.root.attributes("-topmost", True)
        self.root.attributes("-transparentcolor", BACKGROUND_KEY)
        self.canvas = tk.Canvas(
            self.root,
            width=self.screen_width,
            height=self.screen_height,
            bg=BACKGROUND_KEY,
            highlightthickness=0,
            borderwidth=0,
        )
        self.canvas.pack(fill="both", expand=True)
        self._configure_overlay_window()
        self.renderer_name = "tk"
        self.renderer_info = "Tk Canvas fallback"
        renderer_runtime.update(backend=self.renderer_name, info=self.renderer_info)
        self._write_renderer_log(self.renderer_info)

    def _configure_overlay_window(self) -> None:
        """Make the overlay transparent and click-through, but keep a taskbar entry."""
        self.root.update_idletasks()

        # Declare pointer-sized Win32 handle signatures explicitly. This avoids
        # truncating HWND values in 64-bit Python/Nuitka builds.
        self.user32.GetParent.argtypes = [wintypes.HWND]
        self.user32.GetParent.restype = wintypes.HWND
        self.user32.GetWindowLongW.argtypes = [wintypes.HWND, ctypes.c_int]
        self.user32.GetWindowLongW.restype = ctypes.c_long
        self.user32.SetWindowLongW.argtypes = [wintypes.HWND, ctypes.c_int, ctypes.c_long]
        self.user32.SetWindowLongW.restype = ctypes.c_long

        hwnd = self.user32.GetParent(self.root.winfo_id()) or self.root.winfo_id()
        self.overlay_hwnd = hwnd
        style = self.user32.GetWindowLongW(hwnd, GWL_EXSTYLE)
        # WS_EX_TOOLWINDOW suppresses the taskbar button. Clear it explicitly,
        # then force WS_EX_APPWINDOW so users can find and close the overlay
        # from the Windows taskbar even though the visual layer is borderless.
        style &= ~WS_EX_TOOLWINDOW
        style |= WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_APPWINDOW | WS_EX_NOACTIVATE
        self.user32.SetWindowLongW(hwnd, GWL_EXSTYLE, style)

        self.user32.ShowWindow.argtypes = [wintypes.HWND, ctypes.c_int]
        self.user32.ShowWindow.restype = wintypes.BOOL
        self.user32.ShowWindow(hwnd, 0)  # SW_HIDE while changing taskbar styles
        self.user32.SetWindowPos.argtypes = [
            wintypes.HWND, wintypes.HWND, ctypes.c_int, ctypes.c_int,
            ctypes.c_int, ctypes.c_int, wintypes.UINT,
        ]
        self.user32.SetWindowPos.restype = wintypes.BOOL
        self.user32.SetWindowPos(
            hwnd,
            wintypes.HWND(-1),  # HWND_TOPMOST
            0, 0, 0, 0,
            0x0001 | 0x0002 | 0x0010 | 0x0020 | 0x0040,
            # NOSIZE | NOMOVE | NOACTIVATE | FRAMECHANGED | SHOWWINDOW
        )

        self.user32.RedrawWindow.argtypes = [
            wintypes.HWND,
            ctypes.POINTER(wintypes.RECT),
            wintypes.HANDLE,
            wintypes.UINT,
        ]
        self.user32.RedrawWindow.restype = wintypes.BOOL
        self.user32.UpdateWindow.argtypes = [wintypes.HWND]
        self.user32.UpdateWindow.restype = wintypes.BOOL

    def _start_global_exit_hotkey(self) -> None:
        """Register Ctrl+Alt+F12 on a dedicated message-loop thread."""
        self.hotkey_thread = threading.Thread(
            target=self._global_exit_hotkey_loop,
            name="RubberRingExitHotkey",
            daemon=True,
        )
        self.hotkey_thread.start()
        # Avoid a close/start race: let the listener create its message queue
        # before the application can be asked to shut down.
        self.hotkey_ready.wait(timeout=2.0)

    def _global_exit_hotkey_loop(self) -> None:
        """Listen for the global exit shortcut without stealing keyboard focus."""
        user32 = self.user32
        kernel32 = ctypes.windll.kernel32

        user32.RegisterHotKey.argtypes = [
            wintypes.HWND, ctypes.c_int, wintypes.UINT, wintypes.UINT,
        ]
        user32.RegisterHotKey.restype = wintypes.BOOL
        user32.UnregisterHotKey.argtypes = [wintypes.HWND, ctypes.c_int]
        user32.UnregisterHotKey.restype = wintypes.BOOL
        user32.GetMessageW.argtypes = [
            ctypes.POINTER(wintypes.MSG), wintypes.HWND, wintypes.UINT, wintypes.UINT,
        ]
        user32.GetMessageW.restype = ctypes.c_int
        user32.PeekMessageW.argtypes = [
            ctypes.POINTER(wintypes.MSG), wintypes.HWND, wintypes.UINT,
            wintypes.UINT, wintypes.UINT,
        ]
        user32.PeekMessageW.restype = wintypes.BOOL
        user32.PostThreadMessageW.argtypes = [
            wintypes.DWORD, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM,
        ]
        user32.PostThreadMessageW.restype = wintypes.BOOL
        kernel32.GetCurrentThreadId.restype = wintypes.DWORD

        self.hotkey_thread_id = int(kernel32.GetCurrentThreadId())
        message = wintypes.MSG()
        # Ensure this thread has a message queue before the main thread can
        # post WM_QUIT during a normal application shutdown.
        user32.PeekMessageW(ctypes.byref(message), None, 0, 0, 0)

        modifiers = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT
        self.hotkey_registered = bool(
            user32.RegisterHotKey(None, EXIT_HOTKEY_ID, modifiers, VK_F12)
        )
        self.hotkey_ready.set()
        if not self.hotkey_registered:
            return

        try:
            while True:
                result = user32.GetMessageW(ctypes.byref(message), None, 0, 0)
                if result <= 0:
                    break
                if message.message == WM_HOTKEY and int(message.wParam) == EXIT_HOTKEY_ID:
                    # Tkinter must be modified on its own thread; the animation
                    # loop consumes this queue item and performs normal cleanup.
                    update_queue.put({"action": "shutdown"})
                    break
        finally:
            user32.UnregisterHotKey(None, EXIT_HOTKEY_ID)
            self.hotkey_registered = False

    def _stop_global_exit_hotkey(self) -> None:
        """Release the hotkey listener and wake its message loop."""
        if self.hotkey_thread_id is None:
            return
        try:
            self.user32.PostThreadMessageW(
                self.hotkey_thread_id, WM_QUIT, 0, 0,
            )
        except (AttributeError, OSError):
            pass
        self.hotkey_thread_id = None

    def _apply_runtime_ui_scale(self, scale: float, source: str) -> None:
        """Apply a browser-selected scale and rebuild every active visual layer."""
        scale = max(MIN_UI_SCALE, min(MAX_UI_SCALE, float(scale)))
        if abs(scale - self.ui_scale) < 0.001 and source == self.ui_scale_source:
            return

        self.ui_scale = round(scale, 3)
        self.ui_scale_source = source
        self.scaled_outline_offsets = tuple(
            (x * self.ui_scale, y * self.ui_scale) for x, y in OUTLINE_OFFSETS
        )
        if self.renderer_name == "opengl" and self.canvas is not None:
            set_scale = getattr(self.canvas, "set_ui_scale", None)
            if callable(set_scale):
                set_scale(self.ui_scale)

        # Recreate all dimensions/fonts from their unscaled settings. Cursor
        # positions themselves remain physical pixels and are not multiplied.
        self._rebuild_ring()
        self._rebuild_horizontal_text()
        self._rebuild_pixel_map()

        if self.visualizer_nodes or self.visualizer_levels:
            visualizer_config = copy.deepcopy(self.visualizer_config)
            visualizer_config["levels"] = list(self.visualizer_levels)
            visualizer_config["visible"] = bool(self.visualizer_visible)
            self.visualizer_grid_shape = None
            self._apply_visualizer_frame(visualizer_config)

        self._rebuild_chat_bubbles()
        if self.last_toast_alert is not None:
            toast = copy.deepcopy(self.last_toast_alert)
            self._show_alert_toast(toast, play_sound=False, spawn_dust=False)

        self._flush_overlay_paint()
        renderer_runtime.update(
            ui_scale=self.ui_scale,
            ui_scale_source=self.ui_scale_source,
        )
        self._write_renderer_log(
            f"Overlay scale changed to {self.ui_scale:.2f}x via {source}."
        )

    def _update_renderer_metrics(self, render_ms: float) -> None:
        """Publish lightweight frame/render metrics through GET /renderer."""
        now = time.perf_counter()
        frame_ms = max(0.0, (now - self._metrics_last_frame) * 1000.0)
        self._metrics_last_frame = now
        self._metrics_frame_count += 1
        self._metrics_last_render_ms = max(0.0, render_ms)

        window_elapsed = now - self._metrics_window_started
        if window_elapsed >= 1.0:
            fps = self._metrics_frame_count / max(window_elapsed, 0.001)
            item_count = len(getattr(self.canvas, "items", {}))
            if not item_count and self.renderer_name == "tk":
                try:
                    item_count = len(self.canvas.find_all())
                except Exception:
                    item_count = 0
            renderer_runtime.update(
                backend=self.renderer_name,
                info=self.renderer_info,
                ui_scale=self.ui_scale,
                ui_scale_source=self.ui_scale_source,
                fps=round(fps, 1),
                frame_ms=round(frame_ms, 2),
                render_ms=round(self._metrics_last_render_ms, 2),
                objects=item_count,
                particles=len(getattr(self.canvas, "_particles", ())),
            )
            self._metrics_frame_count = 0
            self._metrics_window_started = now

    def _switch_to_tk_renderer(self, reason: Exception) -> None:
        """Fall back to Tk after an OpenGL failure and recreate current layers."""
        if self.renderer_name != "opengl":
            raise RuntimeError(f"Overlay rendering failed: {reason}") from reason

        self._write_renderer_log(
            f"OpenGL rendering failed at runtime; switching to Tk fallback. Reason: {reason}"
        )
        previous_canvas = self.canvas
        self.canvas = None
        if previous_canvas is not None:
            try:
                previous_canvas.close()
            except Exception:
                pass

        # A GPU overlay uses a separate Pyglet window while Tk is withdrawn.
        # Restore the Tk root and recreate all currently active drawable layers.
        self.root.deiconify()
        self.nodes.clear()
        self.horizontal_nodes.clear()
        self.pixel_nodes.clear()
        self.visualizer_nodes.clear()
        self.visualizer_grid_shape = None
        self.chat_bubbles.clear()
        self.chat_message_ids = ()
        self.toast_items.clear()

        self._create_tk_overlay()
        self._rebuild_ring()
        self._rebuild_horizontal_text()
        self._rebuild_pixel_map()

        if self.visualizer_levels:
            visualizer_state = copy.deepcopy(self.visualizer_config)
            visualizer_state["levels"] = list(self.visualizer_levels)
            self._apply_visualizer_frame(visualizer_state)

        self._rebuild_chat_bubbles()
        if self.last_toast_alert is not None:
            self._show_alert_toast(self.last_toast_alert, play_sound=False)

        self._write_renderer_log("Tk fallback restored all active overlay layers.")

    def _render_overlay_frame(self) -> None:
        """Render one frame; switch to Tk if the GPU backend fails at runtime."""
        render_started = time.perf_counter()
        try:
            self.canvas.update_idletasks()
        except Exception as error:
            if self.renderer_name != "opengl":
                self._write_renderer_log(f"Tk overlay render error: {error}")
                raise
            self._switch_to_tk_renderer(error)
            self.canvas.update_idletasks()

        self.root.update_idletasks()
        render_ms = (time.perf_counter() - render_started) * 1000.0
        self._update_renderer_metrics(render_ms)

    def _flush_overlay_paint(self) -> None:
        """Force Tk and Windows to repaint the transparent overlay immediately.

        On some Windows layered-window configurations, deleted canvas text can
        remain as stale pixels until the window is invalidated and repainted.
        Flushing after replacing a layer prevents previous test strings from
        visually accumulating behind the current text.
        """
        try:
            self.canvas.update_idletasks()
            self.root.update_idletasks()
            if self.renderer_name != "opengl" and self.overlay_hwnd:
                flags = 0x0001 | 0x0004 | 0x0100 | 0x0080  # INVALIDATE, ERASE, UPDATENOW, ALLCHILDREN
                self.user32.RedrawWindow(self.overlay_hwnd, None, None, flags)
                self.user32.UpdateWindow(self.overlay_hwnd)
        except (AttributeError, OSError, tk.TclError, RuntimeError):
            # A failed forced repaint must never interrupt the animation loop.
            pass

    def _obs_mouse_buttons(self) -> list[str]:
        buttons = []
        for name, virtual_key in (("left", VK_LBUTTON), ("right", VK_RBUTTON), ("middle", VK_MBUTTON)):
            try:
                if int(self.get_async_key_state(virtual_key)) & 0x8000:
                    buttons.append(name)
            except (AttributeError, OSError, TypeError, ValueError):
                break
        return buttons

    def _publish_obs_cursor(self, x: float, y: float) -> None:
        """Mirror the complete live overlay stack to the transparent OBS source.

        The desktop renderer remains authoritative. Positions below are copied
        from its animated nodes after their spring simulation has advanced, so
        OBS renders the same layers rather than inventing a separate cursor dot.
        """
        runtime = self.runtime_state
        if runtime is None or not runtime.browser_source_active():
            return

        # _get_cursor_position returns coordinates relative to the virtual
        # desktop origin. Profiles use Windows' absolute physical coordinates.
        runtime.set_position({
            "x": x + self.screen_left,
            "y": y + self.screen_top,
            "display": "virtual-desktop",
            "buttons": self._obs_mouse_buttons(),
        })

        def relative_nodes(nodes: list[Any], *, text_key: str | None = None) -> list[dict[str, Any]]:
            output: list[dict[str, Any]] = []
            for index, node in enumerate(nodes):
                item: dict[str, Any] = {
                    "x": round(float(node.x) - x, 3),
                    "y": round(float(node.y) - y, 3),
                }
                if text_key:
                    item[text_key] = str(getattr(node, text_key, ""))
                elif hasattr(node, "character"):
                    item["character"] = str(node.character)
                elif hasattr(node, "color"):
                    item["color"] = str(node.color)
                output.append(item)
            return output

        ring_nodes = relative_nodes(self.nodes)
        horizontal_nodes = relative_nodes(self.horizontal_nodes, text_key="character")
        pixel_nodes = relative_nodes(self.pixel_nodes)

        visualizer_cells: list[dict[str, Any]] = []
        config = self.visualizer_config
        rows = max(1, int(config.get("rows", 12) or 12))
        base_color = str(config.get("color", "#00FFAA"))
        accent_color = str(config.get("accent_color", "#37BFFF"))
        peak_color = str(config.get("peak_color", "#FF4BC8"))
        for cell in self.visualizer_nodes:
            if not cell.active:
                continue
            ratio = cell.row / max(1, rows - 1)
            cell_color = peak_color if ratio < 0.25 else accent_color if ratio < 0.58 else base_color
            visualizer_cells.append({
                "x": round(float(cell.x) - x, 3),
                "y": round(float(cell.y) - y, 3),
                "color": cell_color,
            })

        chat_messages = _get_active_chat_messages()
        chat_bubbles: list[dict[str, Any]] = []
        for bubble, message in zip(self.chat_bubbles, chat_messages):
            chat_bubbles.append({
                "x": round(float(bubble.x) - x, 3),
                "y": round(float(bubble.y) - y, 3),
                "width": float(bubble.width),
                "height": float(bubble.height),
                "username": str(message.get("username", "Viewer")),
                "message": str(message.get("message", "")),
                "color": str(message.get("color", "#55B9FF")),
                "badges": [str(value) for value in message.get("badges", [])[:4]],
            })

        particles: list[dict[str, Any]] = []
        for particle in getattr(self.canvas, "_particles", ()):
            try:
                rgb = tuple(int(value) for value in particle.shape.color[:3])
                color = "#%02X%02X%02X" % rgb
                opacity = float(getattr(particle.shape, "opacity", particle.initial_opacity)) / 255.0
                particles.append({
                    "x": round(float(particle.x) - x, 3),
                    "y": round(float(particle.y) - y, 3),
                    "radius": float(particle.radius),
                    "color": color,
                    "opacity": max(0.0, min(1.0, opacity)),
                })
            except (AttributeError, TypeError, ValueError):
                continue

        toast = copy.deepcopy(self.last_toast_alert) if self.last_toast_alert else None
        layers = {
            "ui_scale": float(self.ui_scale),
            "ring": {
                "visible": bool(self.visible and self.current_text),
                "text": str(self.current_text),
                "color": str(self.current_color),
                "outline": OUTLINE_COLOR,
                "outline_offsets": [list(offset) for offset in self._ui_outline_offsets()],
                "font_size": float(FONT[1]) * float(self.ui_scale),
                "nodes": ring_nodes,
            },
            "horizontal": {
                **copy.deepcopy(self.horizontal_config),
                "outline_offsets": [list(offset) for offset in self._ui_outline_offsets()],
                "nodes": horizontal_nodes,
            },
            "pixel_map": {
                **copy.deepcopy(self.pixel_map_config),
                "nodes": pixel_nodes,
            },
            "visualizer": {
                **copy.deepcopy(self.visualizer_config),
                "levels": list(self.visualizer_levels),
                "visible": bool(self.visualizer_visible),
                "cells": visualizer_cells,
            },
            "chat": {"bubbles": chat_bubbles},
            "toast": toast,
            "particles": particles[:180],
        }
        try:
            runtime.set_overlay_layers(layers)
        except (TypeError, ValueError, OSError) as error:
            self._write_renderer_log(f"OBS overlay state publish skipped: {error}")

    def _start_api_server(self) -> None:
        try:
            self.http_server = RingHTTPServer((API_HOST, API_PORT), RingAPIHandler)
        except OSError as error:
            if self.runtime_state is not None:
                self.runtime_state.close()
            self.root.destroy()
            raise OSError(
                f"Could not start the local control server on port {API_PORT}. "
                "Close the other application using this port and try again. "
                f"Details: {error}"
            ) from error

        self.http_server.runtime_state = self.runtime_state  # type: ignore[attr-defined]
        self.http_server.addon_host = self.addon_host  # type: ignore[attr-defined]
        self.http_server.addon_host_error = self.addon_host_error  # type: ignore[attr-defined]
        self.http_server.runtime_state_error = self.runtime_state_error  # type: ignore[attr-defined]

        self.server_thread = threading.Thread(
            target=self.http_server.serve_forever,
            name="RubberRingHTTPServer",
            daemon=True,
        )
        self.server_thread.start()

        self.browser_open_timer = threading.Timer(0.8, self._open_control_panel)
        self.browser_open_timer.daemon = True
        self.browser_open_timer.start()

    def _open_control_panel(self) -> None:
        """Open the local control panel in the user's default browser."""
        try:
            webbrowser.open(
                f"http://{API_HOST}:{API_PORT}/",
                new=1,
                autoraise=True,
            )
        except Exception:
            # Browser launching is a convenience; it must never stop the
            # overlay or local API. The URL remains available for manual use.
            pass

    def _get_cursor_position(self) -> tuple[float, float]:
        if not self.get_cursor_pos(ctypes.byref(self.cursor_point)):
            return 0.0, 0.0
        return (
            float(self.cursor_point.x - self.screen_left),
            float(self.cursor_point.y - self.screen_top),
        )

    def _spawn_gpu_dust(
        self,
        points: list[tuple[float, float]],
        color: str,
        *,
        count: int = 28,
        spread: float = 5.0,
    ) -> None:
        """Emit transient dust only when the OpenGL renderer is active.

        The Tk fallback intentionally stays visually unchanged and has no
        particle implementation. Cosmetic failures never interrupt API or
        overlay updates.
        """
        if self.renderer_name != "opengl" or not points:
            return
        spawn = getattr(self.canvas, "spawn_dust", None)
        if not callable(spawn):
            return
        try:
            spawn(points, color, count=count, spread=spread)
        except Exception as error:
            self._write_renderer_log(f"GPU dust effect skipped: {error}")

    def _rebuild_ring(self) -> None:
        # Remove every item belonging to the previous ring and flush that
        # deletion before creating new glyphs. This is especially important
        # for color-keyed, click-through Tk windows on Windows.
        for node in self.nodes:
            for canvas_id in node.canvas_ids:
                self.canvas.delete(canvas_id)
        self.nodes.clear()
        self._flush_overlay_paint()
        if not self.current_text:
            self._last_ring_dust_visible = False
            self._last_ring_dust_text = self.current_text
            return

        center_x, center_y = self._get_cursor_position()
        char_count = len(self.current_text)
        item_state = "normal" if self.visible else "hidden"
        positions: list[tuple[float, float, float, float]] = []

        for index, _character in enumerate(self.current_text):
            angle = index * (2.0 * math.pi / char_count)
            x = center_x + self._ui(RING_RADIUS) * math.cos(angle)
            y = center_y + self._ui(RING_RADIUS) * math.sin(angle)
            stiffness = STIFFNESS * (0.85 + 0.15 * math.sin(angle))
            positions.append((x, y, angle, stiffness))

        # Draw every dark outline first so all colored glyphs sit cleanly above it.
        shadow_ids_by_node: list[list[int]] = []
        for (x, y, _angle, _stiffness), character in zip(positions, self.current_text):
            shadow_ids = []
            for offset_x, offset_y in self._ui_outline_offsets():
                shadow_ids.append(
                    self.canvas.create_text(
                        x + offset_x,
                        y + offset_y,
                        text=character,
                        font=self._ui_font(OUTLINE_FONT),
                        fill=OUTLINE_COLOR,
                        state=item_state,
                    )
                )
            shadow_ids_by_node.append(shadow_ids)

        foreground_ids: list[int] = []
        for (x, y, _angle, _stiffness), character in zip(positions, self.current_text):
            foreground_id = self.canvas.create_text(
                x,
                y,
                text=character,
                font=self._ui_font(FONT),
                fill=self.current_color,
                state=item_state,
            )
            foreground_ids.append(foreground_id)

        # Explicitly raise the colored glyphs above every outline copy.  This
        # matters on Windows layered/transparent Tk windows: relying only on
        # creation order can leave the dark outline visible while the fill is
        # obscured after a redraw or color-only update.
        for foreground_id in foreground_ids:
            self.canvas.tag_raise(foreground_id)

        for index, (x, y, angle, stiffness) in enumerate(positions):
            canvas_ids = tuple(shadow_ids_by_node[index] + [foreground_ids[index]])
            self.nodes.append(
                RingNode(
                    canvas_ids=canvas_ids,
                    x=x,
                    y=y,
                    velocity_x=0.0,
                    velocity_y=0.0,
                    base_angle=angle,
                    cos_base_angle=math.cos(angle),
                    sin_base_angle=math.sin(angle),
                    stiffness=stiffness,
                    last_drawn_x=x,
                    last_drawn_y=y,
                )
            )
        self._flush_overlay_paint()

        current_visible = bool(self.visible and self.current_text)
        if current_visible and (
            self.current_text != self._last_ring_dust_text
            or not self._last_ring_dust_visible
        ):
            dust_points = [(x, y) for x, y, _angle, _stiffness in positions]
            self._spawn_gpu_dust(
                dust_points,
                self.current_color,
                count=min(54, max(14, len(dust_points) * 2)),
                spread=4.5,
            )
        self._last_ring_dust_text = self.current_text
        self._last_ring_dust_visible = current_visible

    def _rebuild_horizontal_text(self) -> None:
        for node in self.horizontal_nodes:
            for canvas_id in node.canvas_ids:
                self.canvas.delete(canvas_id)
        self.horizontal_nodes.clear()
        self._flush_overlay_paint()

        text = str(self.horizontal_config.get("text", ""))
        if not text or not self.horizontal_config.get("visible", False):
            self._last_horizontal_dust_visible = False
            return

        spacing = self._ui(12.5)
        start_x = -((len(text) - 1) * spacing) / 2.0
        state = "normal"
        for index, character in enumerate(text):
            x = start_x + index * spacing
            y = 0.0
            outline_ids = tuple(
                self.canvas.create_text(
                    x + offset_x, y + offset_y, text=character,
                    font=self._ui_font(("Consolas", 14, "bold")), fill=OUTLINE_COLOR, state=state,
                )
                for offset_x, offset_y in self._ui_outline_offsets()
            )
            foreground = self.canvas.create_text(
                x, y, text=character, font=self._ui_font(("Consolas", 14, "bold")),
                fill=str(self.horizontal_config.get("color", "#FFFFFF")), state=state,
            )
            self.horizontal_nodes.append(
                HorizontalTextNode(
                    canvas_ids=outline_ids + (foreground,), character=character, index=index,
                    x=x, y=y, velocity_x=0.0, velocity_y=0.0,
                    last_drawn_x=x, last_drawn_y=y,
                )
            )
        self._flush_overlay_paint()

        if text != self._last_horizontal_dust_text or not self._last_horizontal_dust_visible:
            mouse_x, mouse_y = self._get_cursor_position()
            offset_x = self._ui(float(self.horizontal_config.get("offset_x", 0)))
            offset_y = self._ui(float(self.horizontal_config.get("offset_y", 70)))
            dust_points = [
                (mouse_x + offset_x + start_x + index * spacing, mouse_y + offset_y)
                for index in range(len(text))
            ]
            self._spawn_gpu_dust(
                dust_points,
                str(self.horizontal_config.get("color", "#FFFFFF")),
                count=min(42, max(12, len(dust_points))),
                spread=3.5,
            )
        self._last_horizontal_dust_text = text
        self._last_horizontal_dust_visible = True

    def _rebuild_pixel_map(self) -> None:
        for node in self.pixel_nodes:
            self.canvas.delete(node.canvas_id)
        self.pixel_nodes.clear()
        self._flush_overlay_paint()

        if not self.pixel_map_config.get("visible", False):
            self._last_pixel_dust_visible = False
            return

        rows = self.pixel_map_config.get("rows", [])
        palette = self.pixel_map_config.get("palette", {})
        pixel_size = max(1, int(round(self._ui(int(self.pixel_map_config.get("pixel_size", 7))))))
        if not isinstance(rows, list) or not isinstance(palette, dict):
            return

        for row_index, row in enumerate(rows):
            for column_index, symbol in enumerate(row):
                if symbol in {".", " "}:
                    continue
                color = palette.get(symbol)
                if not color:
                    continue
                x = column_index * pixel_size + pixel_size / 2.0
                y = row_index * pixel_size + pixel_size / 2.0
                canvas_id = self.canvas.create_rectangle(
                    x - pixel_size / 2.0, y - pixel_size / 2.0,
                    x + pixel_size / 2.0, y + pixel_size / 2.0,
                    fill=color, outline="#101010", width=self._ui(1),
                )
                self.pixel_nodes.append(
                    PixelNode(
                        canvas_id=canvas_id, row=row_index, column=column_index, color=color,
                        x=x, y=y, velocity_x=0.0, velocity_y=0.0,
                        last_drawn_x=x, last_drawn_y=y,
                    )
                )
        self._flush_overlay_paint()

        signature = (
            tuple(str(row) for row in rows) if isinstance(rows, list) else (),
            tuple(sorted((str(key), str(value)) for key, value in palette.items())) if isinstance(palette, dict) else (),
            pixel_size,
        )
        if signature != self._last_pixel_dust_signature or not self._last_pixel_dust_visible:
            mouse_x, mouse_y = self._get_cursor_position()
            offset_x = self._ui(float(self.pixel_map_config.get("offset_x", 76)))
            offset_y = self._ui(float(self.pixel_map_config.get("offset_y", -18)))
            dust_points = [
                (
                    mouse_x + offset_x + node.column * pixel_size + pixel_size / 2.0,
                    mouse_y + offset_y + node.row * pixel_size + pixel_size / 2.0,
                )
                for node in self.pixel_nodes
            ]
            if dust_points:
                self._spawn_gpu_dust(
                    dust_points,
                    str(next(iter(palette.values()), "#DCEBFF")),
                    count=min(48, max(14, len(dust_points))),
                    spread=4.0,
                )
        self._last_pixel_dust_signature = signature
        self._last_pixel_dust_visible = True

    def _step_horizontal_text(self, mouse_x: float, mouse_y: float) -> float:
        if not self.horizontal_nodes or not self.horizontal_config.get("visible", False):
            return 0.0
        spacing = self._ui(12.5)
        offset_x = self._ui(float(self.horizontal_config.get("offset_x", 0)))
        offset_y = self._ui(float(self.horizontal_config.get("offset_y", 70)))
        start_x = mouse_x + offset_x - ((len(self.horizontal_nodes) - 1) * spacing) / 2.0
        energy = 0.0
        for node in self.horizontal_nodes:
            target_x = start_x + node.index * spacing
            target_y = mouse_y + offset_y + math.sin(self.animation_phase * 1.15 + node.index * 0.42) * self._ui(1.8)
            node.velocity_x = (node.velocity_x + (target_x - node.x) * 0.36) * 0.60
            node.velocity_y = (node.velocity_y + (target_y - node.y) * 0.36) * 0.60
            node.x += node.velocity_x
            node.y += node.velocity_y
            energy += abs(node.velocity_x) + abs(node.velocity_y)
            if abs(node.x - node.last_drawn_x) > 0.12 or abs(node.y - node.last_drawn_y) > 0.12:
                for outline_index, canvas_id in enumerate(node.canvas_ids[:-1]):
                    offset_x_shadow, offset_y_shadow = self._ui_outline_offsets()[outline_index]
                    self.canvas.coords(canvas_id, node.x + offset_x_shadow, node.y + offset_y_shadow)
                self.canvas.coords(node.canvas_ids[-1], node.x, node.y)
                node.last_drawn_x, node.last_drawn_y = node.x, node.y
        return energy

    def _step_pixel_map(self, mouse_x: float, mouse_y: float) -> float:
        if not self.pixel_nodes or not self.pixel_map_config.get("visible", False):
            return 0.0
        pixel_size = max(1, int(round(self._ui(int(self.pixel_map_config.get("pixel_size", 7))))))
        offset_x = self._ui(float(self.pixel_map_config.get("offset_x", 76)))
        offset_y = self._ui(float(self.pixel_map_config.get("offset_y", -18)))
        wobble = bool(self.pixel_map_config.get("wobble", True))
        amplitude = max(0.0, pixel_size * 0.24) if wobble else 0.0
        energy = 0.0
        for node in self.pixel_nodes:
            phase = self.animation_phase + node.row * 0.63 + node.column * 0.47
            target_x = mouse_x + offset_x + node.column * pixel_size + pixel_size / 2.0
            target_y = mouse_y + offset_y + node.row * pixel_size + pixel_size / 2.0
            target_x += math.sin(phase * 0.92) * amplitude
            target_y += math.cos(phase * 1.08) * amplitude
            node.velocity_x = (node.velocity_x + (target_x - node.x) * 0.34) * 0.61
            node.velocity_y = (node.velocity_y + (target_y - node.y) * 0.34) * 0.61
            node.x += node.velocity_x
            node.y += node.velocity_y
            energy += abs(node.velocity_x) + abs(node.velocity_y)
            if abs(node.x - node.last_drawn_x) > 0.12 or abs(node.y - node.last_drawn_y) > 0.12:
                half = pixel_size / 2.0
                self.canvas.coords(
                    node.canvas_id, node.x - half, node.y - half, node.x + half, node.y + half
                )
                node.last_drawn_x, node.last_drawn_y = node.x, node.y
        return energy

    def _rebuild_chat_bubbles(self) -> None:
        """Recreate up to seven dark chat bubbles beside the cursor."""
        for bubble in self.chat_bubbles:
            for canvas_id in bubble.canvas_ids:
                self.canvas.delete(canvas_id)
        self.chat_bubbles.clear()

        previous_message_ids = set(self.chat_message_ids)
        messages = _get_active_chat_messages()
        self.chat_message_ids = tuple(str(item.get("id", "")) for item in messages)
        width = self._ui(CHAT_BUBBLE_WIDTH)

        for item in messages:
            username = str(item.get("username", "Viewer"))[:CHAT_MAX_USERNAME_LENGTH]
            message = str(item.get("message", ""))[:CHAT_MAX_MESSAGE_LENGTH]
            color = str(item.get("color", "#55B9FF"))
            badges = "  ".join(str(value)[:12] for value in item.get("badges", []))

            background_id = self.canvas.create_rectangle(
                0, 0, width, self._ui(54),
                fill="#171421", outline="#55416F", width=self._ui(1),
            )
            accent_id = self.canvas.create_rectangle(
                self._ui(5), self._ui(5), self._ui(9), self._ui(49), fill=color, outline="",
            )
            username_id = self.canvas.create_text(
                self._ui(16), self._ui(8), text=username, anchor="nw",
                fill=color, font=self._ui_font(("Segoe UI", 9, "bold")),
            )
            badges_id = self.canvas.create_text(
                width - self._ui(12), self._ui(8), text=badges, anchor="ne",
                fill="#B8AFCB", font=self._ui_font(("Segoe UI", 7, "bold")),
            )
            message_id = self.canvas.create_text(
                self._ui(16), self._ui(25), text=message, anchor="nw", width=width - self._ui(30),
                fill="#F2EFF8", font=self._ui_font(("Segoe UI", 9)),
            )
            bounds = self.canvas.bbox(message_id)
            text_height = max(16, (bounds[3] - bounds[1]) if bounds else 16)
            height = max(self._ui(48), int(text_height + self._ui(34)))
            self.canvas.coords(background_id, 0, 0, width, height)
            self.canvas.coords(accent_id, self._ui(5), self._ui(5), self._ui(9), height - self._ui(5))
            self.chat_bubbles.append(
                ChatBubble(
                    canvas_ids=(background_id, accent_id, username_id, badges_id, message_id),
                    width=width,
                    height=height,
                )
            )

        new_indices = [
            index for index, item in enumerate(messages)
            if str(item.get("id", "")) not in previous_message_ids
        ]
        if new_indices and self.chat_bubbles:
            mouse_x, mouse_y = self._get_cursor_position()
            total_height = sum(bubble.height for bubble in self.chat_bubbles)
            total_height += self._ui(CHAT_BUBBLE_GAP) * max(0, len(self.chat_bubbles) - 1)
            gap = self._ui(24.0)
            edge = self._ui(10)
            bubble_width = self._ui(CHAT_BUBBLE_WIDTH)
            left_limit, right_limit = edge, self.screen_width - edge
            target_x = mouse_x - bubble_width - gap
            if target_x < left_limit:
                target_x = min(mouse_x + gap, right_limit - bubble_width)
            target_x = max(left_limit, min(target_x, right_limit - bubble_width))
            target_y = mouse_y - total_height / 2.0
            target_y = max(edge, min(target_y, self.screen_height - edge - total_height))
            y = target_y
            dust_points: list[tuple[float, float]] = []
            for index, bubble in enumerate(self.chat_bubbles):
                if index in new_indices:
                    dust_points.append((target_x + bubble.width / 2.0, y + bubble.height / 2.0))
                y += bubble.height + self._ui(CHAT_BUBBLE_GAP)
            newest_color = str(messages[new_indices[-1]].get("color", "#55B9FF"))
            self._spawn_gpu_dust(dust_points, newest_color, count=min(42, 16 + 8 * len(new_indices)), spread=7.0)

    def _step_chat_bubbles(self, mouse_x: float, mouse_y: float) -> float:
        """Keep the seven-message stack just left of the cursor, flipping at screen edges."""
        messages = _get_active_chat_messages()
        current_ids = tuple(str(item.get("id", "")) for item in messages)
        if current_ids != self.chat_message_ids:
            self._rebuild_chat_bubbles()
        if not self.chat_bubbles:
            return 0.0

        total_height = sum(bubble.height for bubble in self.chat_bubbles)
        total_height += self._ui(CHAT_BUBBLE_GAP) * max(0, len(self.chat_bubbles) - 1)
        gap = self._ui(24.0)
        edge = self._ui(10)
        bubble_width = self._ui(CHAT_BUBBLE_WIDTH)
        target_x = mouse_x - bubble_width - gap
        # Cursor coordinates are local to the virtual-screen canvas, so the
        # canvas bounds always start at (0, 0), even with negative monitor origins.
        left_limit = edge
        right_limit = self.screen_width - edge
        if target_x < left_limit:
            # Keep bubbles visible when the cursor approaches the left edge.
            target_x = min(mouse_x + gap, right_limit - bubble_width)
        target_x = max(left_limit, min(target_x, right_limit - bubble_width))

        target_y = mouse_y - total_height / 2.0
        top_limit = edge
        bottom_limit = self.screen_height - edge
        target_y = max(top_limit, min(target_y, bottom_limit - total_height))

        energy = 0.0
        y = target_y
        for bubble in self.chat_bubbles:
            bubble.velocity_x = (bubble.velocity_x + (target_x - bubble.x) * 0.42) * 0.62
            bubble.velocity_y = (bubble.velocity_y + (y - bubble.y) * 0.42) * 0.62
            bubble.x += bubble.velocity_x
            bubble.y += bubble.velocity_y
            energy += abs(bubble.velocity_x) + abs(bubble.velocity_y)

            background_id, accent_id, username_id, badges_id, message_id = bubble.canvas_ids
            x_pos, y_pos = bubble.x, bubble.y
            self.canvas.coords(background_id, x_pos, y_pos, x_pos + bubble.width, y_pos + bubble.height)
            self.canvas.coords(accent_id, x_pos + self._ui(5), y_pos + self._ui(5),
                               x_pos + self._ui(9), y_pos + bubble.height - self._ui(5))
            self.canvas.coords(username_id, x_pos + self._ui(16), y_pos + self._ui(8))
            self.canvas.coords(badges_id, x_pos + bubble.width - self._ui(12), y_pos + self._ui(8))
            self.canvas.coords(message_id, x_pos + self._ui(16), y_pos + self._ui(25))
            y += bubble.height + self._ui(CHAT_BUBBLE_GAP)
        return energy

    def _rebuild_visualizer_grid(self, columns: int, rows: int, pixel_size: int) -> None:
        """Create the spectrum cells once; subsequent audio frames only update them."""
        for cell in self.visualizer_nodes:
            self.canvas.delete(cell.canvas_id)
        self.visualizer_nodes.clear()
        pitch = pixel_size + max(1, int(round(self.ui_scale)))
        for column in range(columns):
            for row in range(rows):
                x = column * pitch
                y = row * pitch
                canvas_id = self.canvas.create_rectangle(
                    x, y, x + pixel_size, y + pixel_size,
                    fill="#00FFAA", outline="#101010", width=self._ui(1), state="hidden",
                )
                self.visualizer_nodes.append(
                    VisualizerCell(canvas_id, column, row, x, y, 0.0, y, False)
                )
        self.visualizer_grid_shape = (columns, rows, pixel_size)
        self._flush_overlay_paint()

    def _apply_visualizer_frame(self, config: dict[str, object]) -> None:
        was_visible = self.visualizer_visible
        self.visualizer_config = copy.deepcopy(config)
        levels = config.get("levels", [])
        self.visualizer_levels = [float(value) for value in levels] if isinstance(levels, list) else []
        if not self.visualizer_levels:
            self.visualizer_visible = False
            self.visualizer_last_frame_at = time.monotonic()
            for cell in self.visualizer_nodes:
                if cell.active:
                    self.canvas.itemconfigure(cell.canvas_id, state="hidden")
                    cell.active = False
            return
        columns = len(self.visualizer_levels)
        rows = int(config.get("rows", 12))
        pixel_size = max(1, int(round(self._ui(int(config.get("pixel_size", 5))))))
        shape = (columns, rows, pixel_size)
        if self.visualizer_grid_shape != shape:
            self._rebuild_visualizer_grid(columns, rows, pixel_size)

        self.visualizer_visible = bool(config.get("visible", False)) and bool(self.visualizer_levels)
        self.visualizer_last_frame_at = time.monotonic()
        base_color = str(config.get("color", "#00FFAA"))
        accent_color = str(config.get("accent_color", "#37BFFF"))
        peak_color = str(config.get("peak_color", "#FF4BC8"))
        for cell in self.visualizer_nodes:
            level = self.visualizer_levels[cell.column] if cell.column < len(self.visualizer_levels) else 0.0
            height = 0 if level < 0.015 else max(1, min(rows, int(math.ceil(level * rows))))
            active = self.visualizer_visible and cell.row >= rows - height
            if active != cell.active:
                self.canvas.itemconfigure(cell.canvas_id, state="normal" if active else "hidden")
                cell.active = active
            if active:
                row_ratio = cell.row / max(1, rows - 1)
                color = peak_color if row_ratio < 0.25 else accent_color if row_ratio < 0.58 else base_color
                self.canvas.itemconfigure(cell.canvas_id, fill=color)

        if self.visualizer_visible and not was_visible:
            mouse_x, mouse_y = self._get_cursor_position()
            pitch = pixel_size + max(1, int(round(self.ui_scale)))
            total_width = columns * pitch
            total_height = rows * pitch
            start_x = mouse_x + self._ui(float(config.get("offset_x", 150))) - total_width / 2.0
            start_y = mouse_y + self._ui(float(config.get("offset_y", 90))) - total_height
            dust_points = []
            for column, level in enumerate(self.visualizer_levels):
                active_height = max(1, min(rows, int(math.ceil(max(0.0, level) * rows))))
                row = rows - active_height
                dust_points.append((start_x + column * pitch + pixel_size / 2.0,
                                    start_y + row * pitch + pixel_size / 2.0))
            self._spawn_gpu_dust(dust_points, accent_color, count=min(42, max(16, columns)), spread=5.0)

    def _process_visualizer_queue(self) -> bool:
        """Apply only the newest pending audio frame on the Tk thread."""
        latest: dict[str, object] | None = None
        while True:
            try:
                latest = visualizer_frame_queue.get_nowait()
            except queue.Empty:
                break
        if latest is None:
            return False
        self._apply_visualizer_frame(latest)
        return True

    def _step_audio_visualizer(self, mouse_x: float, mouse_y: float) -> float:
        if not self.visualizer_visible:
            return 0.0
        if time.monotonic() - self.visualizer_last_frame_at > 2.0:
            self.visualizer_visible = False
            for cell in self.visualizer_nodes:
                if cell.active:
                    self.canvas.itemconfigure(cell.canvas_id, state="hidden")
                    cell.active = False
            return 0.0

        config = self.visualizer_config
        columns, rows, pixel_size = self.visualizer_grid_shape or (0, 0, 5)
        if not columns or not rows:
            return 0.0
        pitch = pixel_size + max(1, int(round(self.ui_scale)))
        offset_x = self._ui(float(config.get("offset_x", 150)))
        offset_y = self._ui(float(config.get("offset_y", 90)))
        wobble = bool(config.get("wobble", True))
        total_width = columns * pitch
        total_height = rows * pitch
        start_x = mouse_x + offset_x - total_width / 2.0
        start_y = mouse_y + offset_y - total_height
        energy = 0.0
        amplitude = min(1.4, pixel_size * 0.22) if wobble else 0.0
        for cell in self.visualizer_nodes:
            if not cell.active:
                continue
            target_x = start_x + cell.column * pitch
            target_y = start_y + cell.row * pitch
            if amplitude:
                target_y += math.sin(
                    self.animation_phase * 1.1 + cell.column * 0.37 + cell.row * 0.21
                ) * amplitude
            velocity = (cell.velocity_y + (target_y - cell.y) * 0.38) * 0.62
            cell.y += velocity
            cell.velocity_y = velocity
            energy += abs(velocity)
            if abs(cell.x - target_x) > 0.1 or abs(cell.y - cell.last_drawn_y) > 0.1:
                self.canvas.coords(
                    cell.canvas_id,
                    target_x, cell.y,
                    target_x + pixel_size, cell.y + pixel_size,
                )
                cell.x = target_x
                cell.last_drawn_y = cell.y
        return energy


    def _show_alert_toast(
        self, alert: dict[str, object], *, play_sound: bool = True, spawn_dust: bool = True
    ) -> None:
        """Show a high-contrast reminder card at the top-right of the screen."""
        self._clear_alert_toast()
        self.last_toast_alert = copy.deepcopy(alert)

        title = str(alert.get("title", "Reminder"))[:MAX_ALERT_TITLE_LENGTH]
        time_text = str(alert.get("time", datetime.now().strftime("%H:%M")))
        width = min(self._ui(390), max(self._ui(280), self.screen_width - self._ui(40)))
        height = self._ui(112)
        left = max(self._ui(20), self.screen_width - width - self._ui(28))
        top = self._ui(28)
        right = left + width
        bottom = top + height

        self.toast_items = [
            self.canvas.create_rectangle(
                left, top, right, bottom,
                fill="#101820", outline="#00FFAA", width=self._ui(2),
            ),
            self.canvas.create_rectangle(
                left + self._ui(2), top + self._ui(2), left + self._ui(7), bottom - self._ui(2),
                fill="#00FFAA", outline="",
            ),
            self.canvas.create_text(
                left + self._ui(22), top + self._ui(22),
                text=f"REMINDER  ·  {time_text}",
                anchor="w", fill="#00FFAA",
                font=self._ui_font(("Segoe UI", 9, "bold")),
            ),
            self.canvas.create_text(
                left + self._ui(22), top + self._ui(66),
                text=title,
                anchor="w", width=width - self._ui(44),
                fill="#FFFFFF", font=self._ui_font(("Segoe UI", 17, "bold")),
            ),
        ]
        if spawn_dust:
            self._spawn_gpu_dust(
                [(left + self._ui(10), top + self._ui(12)),
                 (right - self._ui(10), top + self._ui(12)),
                 (left + self._ui(10), bottom - self._ui(12)),
                 (right - self._ui(10), bottom - self._ui(12))],
                "#00FFAA", count=28, spread=8.0,
            )
        sound_name = str(alert.get("sound", "soothing")).strip().lower()
        if sound_name not in SOUND_PRESETS:
            sound_name = "soothing"
        if play_sound:
            try:
                self.sound_player.play(normalize_sound_payload({"preset": sound_name}))
            except ValueError:
                pass
        self.toast_after_id = self.root.after(12000, self._clear_alert_toast)

    def _clear_alert_toast(self) -> None:
        if self.toast_after_id is not None:
            try:
                self.root.after_cancel(self.toast_after_id)
            except tk.TclError:
                pass
            self.toast_after_id = None
        for item in self.toast_items:
            self.canvas.delete(item)
        self.toast_items.clear()
        self.last_toast_alert = None

    def _process_api_queue(self) -> bool:
        needs_rebuild = False
        color_changed = False
        visibility_changed = False
        had_update = False
        chat_needs_refresh = False
        requested_scale: tuple[float, str] | None = None

        while True:
            try:
                command = update_queue.get_nowait()
            except queue.Empty:
                break

            had_update = True
            if command.get("action") == "shutdown":
                self.close()
                return True
            if command.get("action") == "scale":
                requested_scale = (
                    float(command.get("scale", self.ui_scale)),
                    str(command.get("source", "saved browser setting")),
                )
                continue
            if command.get("action") == "chat_refresh":
                chat_needs_refresh = True
                continue
            if command.get("action") == "chat_clear":
                chat_needs_refresh = True
                continue
            if command.get("action") == "overlay_alert":
                ring = command.get("ring")
                horizontal = command.get("horizontal")
                pixel_map = command.get("pixel_map")
                if isinstance(ring, dict):
                    if "text" in ring:
                        self.current_text = str(ring["text"])
                    if "color" in ring:
                        self.current_color = str(ring["color"])
                    if "visible" in ring:
                        self.visible = bool(ring["visible"])
                self.active_overlay_generation = int(command.get("generation", 0))
                self._rebuild_ring()
                if isinstance(horizontal, dict):
                    self.horizontal_config = copy.deepcopy(horizontal)
                    self._rebuild_horizontal_text()
                if isinstance(pixel_map, dict):
                    self.pixel_map_config = copy.deepcopy(pixel_map)
                    self._rebuild_pixel_map()
                continue
            if command.get("action") == "overlay_clear":
                generation = int(command.get("generation", -1))
                if generation != self.active_overlay_generation:
                    continue  # An older alert expired after a newer one arrived.
                self.visible = False
                for node in self.nodes:
                    for canvas_id in node.canvas_ids:
                        self.canvas.itemconfigure(canvas_id, state="hidden")
                self.horizontal_config = normalize_horizontal_payload(
                    {"visible": False}, self.horizontal_config
                )
                self.pixel_map_config = normalize_pixel_map_payload(
                    {"clear": True}, self.pixel_map_config
                )
                self._rebuild_horizontal_text()
                self._rebuild_pixel_map()
                with _visual_state_lock:
                    horizontal_state.clear()
                    horizontal_state.update(copy.deepcopy(self.horizontal_config))
                    pixel_map_state.clear()
                    pixel_map_state.update(copy.deepcopy(self.pixel_map_config))
                continue
            if command.get("action") == "alert":
                alert = command.get("alert")
                if isinstance(alert, dict):
                    self._show_alert_toast(alert)
                continue
            if command.get("action") == "horizontal":
                config = command.get("config")
                if isinstance(config, dict):
                    self.horizontal_config = copy.deepcopy(config)
                    self._rebuild_horizontal_text()
                continue
            if command.get("action") == "pixel_map":
                config = command.get("config")
                if isinstance(config, dict):
                    self.pixel_map_config = copy.deepcopy(config)
                    self._rebuild_pixel_map()
                continue

            if "text" in command:
                new_text = str(command["text"])
                if new_text != self.current_text:
                    self.current_text = new_text
                    needs_rebuild = True
            if "color" in command:
                new_color = str(command["color"])
                if new_color != self.current_color:
                    self.current_color = new_color
                    color_changed = True
            if "visible" in command:
                new_visibility = bool(command["visible"])
                if new_visibility != self.visible:
                    self.visible = new_visibility
                    visibility_changed = True

        if requested_scale is not None:
            self._apply_runtime_ui_scale(*requested_scale)
            return True

        if chat_needs_refresh:
            self._rebuild_chat_bubbles()

        # Rebuild on text or color changes instead of only mutating the fill
        # in place.  The ring contains multiple outline canvas items per glyph;
        # rebuilding guarantees that each colored foreground is restored to
        # the top of the stacking order and that the Windows color-key layer
        # is repainted consistently.
        if needs_rebuild or color_changed:
            self._rebuild_ring()
            return True

        if visibility_changed:
            state = "normal" if self.visible else "hidden"
            for node in self.nodes:
                for canvas_id in node.canvas_ids:
                    self.canvas.itemconfigure(canvas_id, state=state)
            if self.visible:
                self._spawn_gpu_dust(
                    [(node.x, node.y) for node in self.nodes],
                    self.current_color,
                    count=min(48, max(14, len(self.nodes) * 2)),
                    spread=4.5,
                )
                self._last_ring_dust_visible = True
            else:
                self._last_ring_dust_visible = False
        return color_changed or visibility_changed or had_update

    def animate(self) -> None:
        """Run one animation frame without allowing callback errors to vanish.

        Tk normally reports exceptions raised by ``after`` callbacks only to
        stderr. In a GUI/one-file executable that output is invisible, and the
        next frame is never scheduled. This wrapper logs the traceback and
        attempts one renderer recovery before presenting a visible error.
        """
        if self.is_closing:
            return
        try:
            self._animate_frame()
            self._animation_failure_count = 0
        except Exception as error:
            self._animation_failure_count += 1
            self._write_renderer_log(
                f"Animation frame failed ({self._animation_failure_count}): "
                f"{type(error).__name__}: {error}"
            )
            if self.renderer_name == "opengl":
                try:
                    self._switch_to_tk_renderer(error)
                    self.root.after(16, self.animate)
                    return
                except Exception as fallback_error:
                    self._write_renderer_log(
                        "Tk fallback also failed: "
                        f"{type(fallback_error).__name__}: {fallback_error}"
                    )
                    self._show_runtime_error(
                        "The GPU renderer failed and the Tk fallback could not "
                        "start. See the renderer log for details.",
                        fallback_error,
                    )
                    self.close()
                    return

            self._show_runtime_error(
                "Rubber Ring encountered an error while drawing the overlay. "
                "The application will close safely. See renderer.log for details.",
                error,
            )
            self.close()

    def _show_runtime_error(self, message: str, error: Exception) -> None:
        """Show a visible error dialog even when the main Tk root is hidden."""
        details = f"{message}\n\n{type(error).__name__}: {error}"
        try:
            self.root.deiconify()
        except Exception:
            pass
        try:
            messagebox.showerror("Rubber Ring Follower", details, parent=self.root)
        except Exception:
            self._write_renderer_log(f"Could not display runtime error dialog: {details}")

    def _animate_frame(self) -> None:
        if self.is_closing:
            return

        updated = self._process_api_queue()
        updated = self._process_visualizer_queue() or updated
        if self.is_closing:
            return

        ring_active = self.visible and bool(self.nodes)
        horizontal_active = bool(self.horizontal_config.get("visible", False)) and bool(self.horizontal_nodes)
        pixel_map_active = bool(self.pixel_map_config.get("visible", False)) and bool(self.pixel_nodes)
        visualizer_active = self.visualizer_visible and bool(self.visualizer_nodes)
        chat_active = bool(self.chat_bubbles)
        particle_active = bool(
            self.renderer_name == "opengl"
            and getattr(self.canvas, "has_active_particles", False)
        )
        obs_source_active = bool(
            self.runtime_state is not None and self.runtime_state.browser_source_active()
        )
        if not (ring_active or horizontal_active or pixel_map_active or visualizer_active or chat_active or particle_active):
            if obs_source_active:
                mouse_x, mouse_y = self._get_cursor_position()
                self._publish_obs_cursor(mouse_x, mouse_y)
                self._render_overlay_frame()
                self.root.after(16, self.animate)
            else:
                self._render_overlay_frame()
                self.root.after(100, self.animate)
            return

        mouse_x, mouse_y = self._get_cursor_position()
        self.animation_phase += 0.075
        total_energy = 0.0

        if ring_active:
            self.angle_offset += SPIN_SPEED
            cos_offset = math.cos(self.angle_offset)
            sin_offset = math.sin(self.angle_offset)
            for node in self.nodes:
                # Rotate cached base-angle vectors; avoid two trig calls per glyph.
                target_x = mouse_x + self._ui(RING_RADIUS) * (
                    node.cos_base_angle * cos_offset - node.sin_base_angle * sin_offset
                )
                target_y = mouse_y + self._ui(RING_RADIUS) * (
                    node.sin_base_angle * cos_offset + node.cos_base_angle * sin_offset
                )
                velocity_x = (node.velocity_x + (target_x - node.x) * node.stiffness) * DAMPING
                velocity_y = (node.velocity_y + (target_y - node.y) * node.stiffness) * DAMPING
                node.x += velocity_x
                node.y += velocity_y
                node.velocity_x = velocity_x
                node.velocity_y = velocity_y
                total_energy += abs(velocity_x) + abs(velocity_y)

                if abs(node.x - node.last_drawn_x) > 0.15 or abs(node.y - node.last_drawn_y) > 0.15:
                    for outline_index, canvas_id in enumerate(node.canvas_ids[:-1]):
                        offset_x, offset_y = self._ui_outline_offsets()[outline_index]
                        self.canvas.coords(canvas_id, node.x + offset_x, node.y + offset_y)
                    self.canvas.coords(node.canvas_ids[-1], node.x, node.y)
                    node.last_drawn_x = node.x
                    node.last_drawn_y = node.y

        total_energy += self._step_horizontal_text(mouse_x, mouse_y)
        total_energy += self._step_pixel_map(mouse_x, mouse_y)
        total_energy += self._step_audio_visualizer(mouse_x, mouse_y)
        total_energy += self._step_chat_bubbles(mouse_x, mouse_y)
        if obs_source_active:
            self._publish_obs_cursor(mouse_x, mouse_y)

        # Draw once after all layers have updated. The OpenGL backend submits
        # retained batches to the GPU; the Tk fallback flushes its idle tasks.
        # A render-time exception from OpenGL switches to Tk and reconstructs
        # active layers rather than terminating the application's animation.
        self._render_overlay_frame()
        delay_ms = 24 if total_energy < 0.05 and not updated else 16
        if particle_active:
            delay_ms = min(delay_ms, 16)
        self.root.after(delay_ms, self.animate)

    def close(self) -> None:
        """Stop add-ons, the shared API server and the desktop overlay cleanly."""
        if self.is_closing:
            return
        self.is_closing = True
        self._stop_global_exit_hotkey()

        if self.browser_open_timer is not None:
            self.browser_open_timer.cancel()
            self.browser_open_timer = None
        if self.addon_host is not None:
            try:
                self.addon_host.close()
            except Exception as error:
                self._write_renderer_log(f"Add-on shutdown warning: {error}")
        if self.runtime_state is not None:
            self.runtime_state.close()
        self.sound_player.stop()
        with _chat_lock:
            _chat_messages.clear()
        for bubble in self.chat_bubbles:
            for canvas_id in bubble.canvas_ids:
                try:
                    self.canvas.delete(canvas_id)
                except tk.TclError:
                    pass
        self.chat_bubbles.clear()
        with _overlay_alert_lock:
            global _overlay_alert_timer
            if _overlay_alert_timer is not None:
                _overlay_alert_timer.cancel()
                _overlay_alert_timer = None
        self._clear_alert_toast()
        self.visualizer_visible = False
        for cell in self.visualizer_nodes:
            try:
                self.canvas.itemconfigure(cell.canvas_id, state="hidden")
            except tk.TclError:
                pass
        if self.http_server is not None:
            self.http_server.shutdown()
            self.http_server.server_close()
            self.http_server = None
        if self.renderer_name == "opengl" and self.canvas is not None:
            try:
                self.canvas.close()
            except Exception:
                pass
        try:
            self.root.destroy()
        except tk.TclError:
            pass


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------

def _write_fatal_startup_log(error: BaseException) -> Path | None:
    """Write startup failures to a stable per-user log location."""
    import traceback

    base = Path(os.environ.get("APPDATA") or Path.home()) / "RubberRingFollower" / "logs"
    try:
        base.mkdir(parents=True, exist_ok=True)
        target = base / "startup.log"
        with target.open("a", encoding="utf-8") as stream:
            stream.write("\n" + "=" * 72 + "\n")
            stream.write(f"{datetime.now().isoformat(timespec='seconds')} startup failure\n")
            stream.write("".join(traceback.format_exception(type(error), error, error.__traceback__)))
        return target
    except Exception:
        return None


def _show_fatal_startup_error(error: BaseException, log_path: Path | None) -> None:
    """Display fatal startup errors for both .pyw and GUI-subsystem executables."""
    detail = f"{type(error).__name__}: {error}"
    log_line = f"\n\nFull details: {log_path}" if log_path else ""
    text = (
        "Rubber Ring Follower could not start.\n\n"
        f"{detail}{log_line}\n\n"
        "To try the safe renderer, set RUBBER_RING_RENDERER=tk and start again."
    )
    try:
        if hasattr(ctypes, "windll"):
            ctypes.windll.user32.MessageBoxW(
                None, text, "Rubber Ring Follower – Startup Error", 0x10 | 0x1000
            )
            return
    except Exception:
        pass
    try:
        error_root = tk.Tk()
        error_root.withdraw()
        messagebox.showerror("Rubber Ring Follower – Startup Error", text, parent=error_root)
        error_root.destroy()
    except Exception:
        pass


if __name__ == "__main__":
    try:
        RubberRingFollower()
    except Exception as error:
        # Catch non-OSError failures too. A .pyw / GUI executable has no
        # visible console, so otherwise import and startup errors look like an
        # immediate, unexplained process exit.
        log_path = _write_fatal_startup_log(error)
        _show_fatal_startup_error(error, log_path)
