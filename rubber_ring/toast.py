"""Validation of platform toast requests (``POST /v1/toast``).

A toast is the notification card the overlay shows in the top-right corner. Any
add-on can ask for one; the platform only checks the request and draws it.
Optional ``duration`` (1-60 seconds, default 12) and ``color`` (``#RRGGBB`` accent).
"""
from __future__ import annotations

import re
from datetime import datetime
from typing import Any, Iterable

MAX_TITLE = 80
MAX_LABEL = 24
DEFAULT_DURATION = 12.0
MIN_DURATION, MAX_DURATION = 1.0, 60.0
DEFAULT_COLOR = "#00FFAA"
_COLOR = re.compile(r"^#[0-9a-fA-F]{6}$")
_TIME = re.compile(r"^(?:[01]\d|2[0-3]):[0-5]\d$")


def normalize_toast(payload: Any, sounds: Iterable[str], now: datetime | None = None) -> dict[str, Any]:
    if not isinstance(payload, dict):
        raise ValueError("The request body must be a JSON object.")
    title = str(payload.get("title", "")).strip()
    if not title:
        raise ValueError("title is required.")
    if len(title) > MAX_TITLE:
        raise ValueError(f"title must be {MAX_TITLE} characters or fewer.")
    label = str(payload.get("label", "NOTIFICATION")).strip().upper()[:MAX_LABEL] or "NOTIFICATION"
    clock = str(payload.get("time", "")).strip()
    if not clock:
        clock = (now or datetime.now()).strftime("%H:%M")
    elif not _TIME.fullmatch(clock):
        raise ValueError("time must look like 14:30.")
    sound = str(payload.get("sound", "soothing")).strip().lower()
    allowed = set(sounds) | {"none"}
    if sound not in allowed:
        raise ValueError("sound must be one of: " + ", ".join(sorted(allowed)) + ".")
    duration = payload.get("duration", DEFAULT_DURATION)
    try:
        duration = float(DEFAULT_DURATION if duration in (None, "") else duration)
    except (TypeError, ValueError):
        raise ValueError("duration must be a number of seconds.") from None
    if isinstance(payload.get("duration"), bool) or not MIN_DURATION <= duration <= MAX_DURATION:
        raise ValueError(f"duration must be between {MIN_DURATION:g} and {MAX_DURATION:g} seconds.")
    color = str(payload.get("color", "") or DEFAULT_COLOR).strip()
    if not _COLOR.fullmatch(color):
        raise ValueError("color must look like #00FFAA.")
    return {"title": title, "label": label, "time": clock, "sound": sound,
            "duration": round(duration, 2), "color": color.upper()}
