"""Validation of platform toast requests (``POST /v1/toast``).

A toast is the notification card the overlay shows in the top-right corner. Any
add-on can ask for one; the platform only checks the request and draws it.
"""
from __future__ import annotations

import re
from datetime import datetime
from typing import Any, Iterable

MAX_TITLE = 80
MAX_LABEL = 24
_TIME = re.compile(r"^(?:[01]\d|2[0-3]):[0-5]\d$")


def normalize_toast(payload: Any, sounds: Iterable[str], now: datetime | None = None) -> dict[str, str]:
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
    return {"title": title, "label": label, "time": clock, "sound": sound}
