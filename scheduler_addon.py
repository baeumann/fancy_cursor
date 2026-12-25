#!/usr/bin/env python3
"""Reminder Scheduler add-on for Rubber Ring Follower.

Rubber Ring itself is only the platform; reminders are this add-on. It keeps the
reminder list in its own settings (an editable table in the Rubber Ring panel)
and, when a reminder is due, asks the platform to show a notification card with
``POST /v1/toast``. It runs as an executable in the ``addons/`` folder or can be
started by hand: it connects to Rubber Ring over HTTP either way.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import logging
import os
from datetime import date, datetime
from pathlib import Path
import signal
import sys
import threading
from urllib.error import URLError
from urllib.request import Request, urlopen

LOG = logging.getLogger("rubber-ring-scheduler")
from rubber_ring.addon_sdk import connect_addon, default_config_path

ADDON_ID = "scheduler"
SOUNDS = [
    {"value": "soothing", "label": "Soothing (default)"}, {"value": "chime", "label": "Soft chime"},
    {"value": "soft", "label": "Soft pulse"}, {"value": "success", "label": "Success"},
    {"value": "alert", "label": "Alert"}, {"value": "none", "label": "No sound"},
]
ADDON_MANIFEST = {
    "id": ADDON_ID,
    "name": "Reminder Scheduler",
    "description": "Shows a notification card (and a sound) at the time of each reminder. Add rows below, then save.",
    "settings": [
        {"key": "reminders", "label": "Reminders", "type": "list", "default": [], "max_rows": 100, "wide": True,
         "description": "One-time reminders switch themselves off after they have fired.",
         "columns": [
             {"key": "title", "label": "What should I remind you?", "type": "text", "max_length": 80, "placeholder": "e.g. Eat lunch"},
             {"key": "time", "label": "Time", "type": "time", "default": "12:00"},
             {"key": "repeat", "label": "Repeat", "type": "select", "default": "daily", "options": [
                 {"value": "daily", "label": "Every day"}, {"value": "weekdays", "label": "Weekdays (Mon–Fri)"},
                 {"value": "once", "label": "One time only"}]},
             {"key": "date", "label": "Date (one time only)", "type": "date"},
             {"key": "sound", "label": "Sound", "type": "select", "default": "soothing", "options": SOUNDS},
             {"key": "enabled", "label": "On", "type": "checkbox", "default": True},
         ]},
        {"key": "poll_interval", "label": "Check interval (seconds)", "type": "number", "default": 1.0, "min": 0.25, "max": 10, "step": 0.25},
    ],
    "actions": [],
}
STOP = threading.Event()
DEFAULT_CONFIG = {"reminders": [], "poll_interval": 1.0}
LEGACY_ALERTS = Path(os.environ.get("APPDATA", str(Path.home()))) / "RubberRingFollower" / "alerts.json"


def load_config(path: Path) -> dict:
    config = dict(DEFAULT_CONFIG)
    try:
        stored = json.loads(path.read_text(encoding="utf-8"))
        if isinstance(stored, dict):
            config.update(stored)
    except (OSError, json.JSONDecodeError):
        pass
    try:
        config["poll_interval"] = max(0.25, min(float(config.get("poll_interval", 1.0)), 10.0))
    except (TypeError, ValueError):
        config["poll_interval"] = 1.0
    if not isinstance(config.get("reminders"), list):
        config["reminders"] = []
    return config


def write_config(path: Path, config: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(".json.tmp")
    temporary.write_text(json.dumps(config, indent=2, ensure_ascii=False), encoding="utf-8")
    temporary.replace(path)


def reminder_key(row: dict) -> str:
    """A stable identity for a row, so the table needs no hidden id column."""
    text = "|".join(str(row.get(name, "")) for name in ("title", "time", "repeat", "date"))
    return hashlib.sha1(text.encode("utf-8")).hexdigest()[:16]


def due_reminders(rows: list, now: datetime, fired: dict) -> list[dict]:
    """The reminders due in this minute that have not fired for it yet (``fired`` is updated)."""
    current_minute = now.strftime("%H:%M")
    stamp = f"{now.date().isoformat()} {current_minute}"
    due = []
    for row in rows:
        if not isinstance(row, dict) or not row.get("enabled", True) or not str(row.get("title", "")).strip():
            continue
        if row.get("time") != current_minute:
            continue
        repeat = row.get("repeat", "daily")
        scheduled = (repeat == "daily" or (repeat == "weekdays" and now.weekday() < 5)
                     or (repeat == "once" and row.get("date") == now.date().isoformat()))
        key = reminder_key(row)
        if not scheduled or fired.get(key) == stamp:
            continue
        fired[key] = stamp
        due.append(row)
    return due


def switch_off_finished(config_path: Path, rows: list[dict]) -> None:
    """A one-time reminder that has fired is switched off in the saved settings."""
    config = load_config(config_path)
    keys = {reminder_key(row) for row in rows if row.get("repeat") == "once"}
    changed = False
    for stored in config["reminders"]:
        if isinstance(stored, dict) and reminder_key(stored) in keys and stored.get("enabled", True):
            stored["enabled"] = False
            changed = True
    if changed:
        write_config(config_path, config)


def import_legacy_reminders(config_path: Path, legacy_file: Path = LEGACY_ALERTS) -> int:
    """Older versions kept reminders inside the base app (alerts.json). Take them over once."""
    try:
        legacy = json.loads(legacy_file.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return 0
    if not isinstance(legacy, list):
        return 0
    config = load_config(config_path)
    if config["reminders"]:
        return 0
    rows = []
    for item in legacy:
        if not isinstance(item, dict) or not str(item.get("title", "")).strip():
            continue
        rows.append({"title": str(item["title"])[:80], "time": str(item.get("time", "12:00")),
                     "repeat": item.get("repeat") if item.get("repeat") in {"daily", "weekdays", "once"} else "daily",
                     "date": str(item.get("date") or ""), "sound": str(item.get("sound", "soothing")),
                     "enabled": bool(item.get("enabled", True)) and not item.get("completed", False)})
    if rows:
        config["reminders"] = rows
        write_config(config_path, config)
    try:
        legacy_file.rename(legacy_file.with_suffix(".json.imported"))
    except OSError:
        pass
    return len(rows)


def request_json(api_url: str, path: str, payload: dict | None = None, timeout: float = 2.0) -> dict:
    data = json.dumps(payload or {}).encode("utf-8") if payload is not None else None
    request = Request(api_url.rstrip("/") + path, data=data, method="POST" if payload is not None else "GET",
                      headers={"Content-Type": "application/json"})
    with urlopen(request, timeout=timeout) as response:
        body = response.read()
        return json.loads(body.decode("utf-8")) if body else {}


def fire(api_url: str, row: dict, now: datetime) -> bool:
    try:
        request_json(api_url, "/v1/toast", {"title": row["title"], "label": "REMINDER", "time": now.strftime("%H:%M"),
                                            "sound": row.get("sound", "soothing")})
        return True
    except (URLError, TimeoutError, OSError, ValueError) as exc:
        LOG.warning("Could not show reminder '%s': %s", row.get("title"), exc)
        return False


def run(api_url: str, config_path: Path, clock=datetime.now) -> int:
    imported = import_legacy_reminders(config_path)
    if imported:
        LOG.info("Took over %s reminder(s) from the old built-in list.", imported)
    # Show the reminder table in the Rubber Ring panel; it appears while this add-on runs and
    # keeps trying if Rubber Ring is not up yet.
    connection = connect_addon(ADDON_MANIFEST, api_url=api_url, addon_id=ADDON_ID, on_shutdown=STOP.set)
    LOG.info("Reminder Scheduler started (settings: %s).", config_path)
    fired: dict = {}
    try:
        while not STOP.is_set():
            config = load_config(config_path)
            now = clock()
            due = due_reminders(config["reminders"], now, fired)
            shown = [row for row in due if fire(api_url, row, now)]
            if shown:
                LOG.info("Showed %s reminder(s).", len(shown))
                switch_off_finished(config_path, shown)
            STOP.wait(float(config["poll_interval"]))
    finally:
        connection.close()
    LOG.info("Reminder Scheduler stopped.")
    return 0


def create_log_handlers(log_file: Path, stream=None) -> list[logging.Handler]:
    """Create persistent file logging plus visible output for manual launches."""
    handlers: list[logging.Handler] = [logging.FileHandler(log_file, encoding="utf-8")]
    if stream is not None:
        handlers.append(logging.StreamHandler(stream))
    return handlers


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Rubber Ring Reminder Scheduler add-on")
    parser.add_argument("--api-url", default=os.getenv("RUBBER_RING_BASE_URL", "http://127.0.0.1:8765"))
    parser.add_argument("--config", type=Path, default=None, help="settings file (default: the one the Rubber Ring panel uses)")
    parser.add_argument("--log-file", type=Path, default=Path.home() / ".rubber_ring" / "scheduler.log")
    args = parser.parse_args(argv)
    args.log_file.parent.mkdir(parents=True, exist_ok=True)
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s: %(message)s",
                        handlers=create_log_handlers(args.log_file, sys.stderr), force=True)
    api_url = args.api_url.rstrip("/")
    config_path = args.config or default_config_path(ADDON_ID, Path.home() / ".rubber_ring" / "scheduler.json", api_url)
    signal.signal(signal.SIGTERM, lambda *_: STOP.set())
    if hasattr(signal, "SIGINT"):
        signal.signal(signal.SIGINT, lambda *_: STOP.set())
    return run(api_url, Path(config_path))


if __name__ == "__main__":
    raise SystemExit(main())
