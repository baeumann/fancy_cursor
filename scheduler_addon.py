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
import re
from datetime import datetime, time as clock_time, timedelta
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
        {"key": "catch_up_minutes", "label": "Still show a reminder that was missed by up to (minutes)", "type": "number", "default": 10, "min": 0, "max": 120, "step": 1,
         "description": "Covers a PC that was asleep or busy at the exact time. 0 = only in the exact minute. A reminder you create after its time is never shown late."},
        {"key": "snooze_minutes", "label": "Snooze for (minutes)", "type": "number", "default": 10, "min": 1, "max": 240, "step": 1},
        {"key": "poll_interval", "label": "Check interval (seconds)", "type": "number", "default": 1.0, "min": 0.25, "max": 10, "step": 0.25},
    ],
    "actions": [
        {"id": "test", "label": "Show a test reminder", "description": "Shows a notification card with the sound of the first reminder.", "args": ["--test"]},
        {"id": "snooze", "label": "Snooze the last reminder", "description": "Shows the reminder that fired last once more after the snooze time.", "args": ["--snooze"]},
    ],
}
STOP = threading.Event()
DEFAULT_CONFIG = {"reminders": [], "poll_interval": 1.0, "catch_up_minutes": 10, "snooze_minutes": 10}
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
    for name, low, high, default in (("catch_up_minutes", 0, 120, 10), ("snooze_minutes", 1, 240, 10)):
        try:
            config[name] = int(max(low, min(float(config.get(name, default)), high)))
        except (TypeError, ValueError):
            config[name] = default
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


def state_path(config_path: Path) -> Path:
    return config_path.with_name(config_path.stem + ".state.json")      # what has fired (owned by the running scheduler)


def snooze_path(config_path: Path) -> Path:
    return config_path.with_name(config_path.stem + ".snooze.json")     # requests from the Snooze button (a short-lived process)


def read_json(path: Path, default):
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
        return value if isinstance(value, type(default)) else default
    except (OSError, json.JSONDecodeError):
        return default


def write_json(path: Path, value) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(path.name + ".tmp")
    temporary.write_text(json.dumps(value, indent=2, ensure_ascii=False), encoding="utf-8")
    temporary.replace(path)


def new_state() -> dict:
    return {"fired": {}, "seen": {}, "last": None}


def due_reminders(rows: list, now: datetime, state: dict, catch_up_minutes: int = 0) -> list[dict]:
    """Reminders to show now; ``state`` (fired / seen) is updated.

    A reminder is shown in its own minute, and - if the PC was asleep or busy then - up to
    ``catch_up_minutes`` later. It is shown once per day, and never late for a reminder that was created
    after its time (``seen`` remembers when each reminder was first noticed).
    """
    due, alive = [], set()
    for row in rows:
        if not isinstance(row, dict) or not row.get("enabled", True) or not str(row.get("title", "")).strip():
            continue
        key = reminder_key(row)
        alive.add(key)
        first_seen = datetime.fromisoformat(state["seen"].setdefault(key, now.isoformat(timespec="seconds")))
        try:
            hour, minute = (int(part) for part in str(row.get("time", "")).split(":"))
            scheduled = datetime.combine(now.date(), clock_time(hour, minute))
        except (TypeError, ValueError):
            continue
        repeat = row.get("repeat", "daily")
        applies = (repeat == "daily" or (repeat == "weekdays" and now.weekday() < 5)
                   or (repeat == "once" and row.get("date") == now.date().isoformat()))
        stamp = scheduled.strftime("%Y-%m-%d %H:%M")
        if not applies or state["fired"].get(key) == stamp:
            continue
        if not scheduled <= now < scheduled + timedelta(minutes=1 + max(0, catch_up_minutes)):
            continue
        if first_seen > scheduled + timedelta(minutes=1):
            continue                                            # created after its time: that was for another day
        state["fired"][key] = stamp
        due.append(row)
    for name in ("fired", "seen"):                              # forget reminders that no longer exist
        state[name] = {key: value for key, value in state[name].items() if key in alive}
    return due


def take_due_snoozes(path: Path, now: datetime) -> list[dict]:
    """Snoozed reminders whose time has come (they are removed from the file)."""
    items = read_json(path, [])
    if not items:
        return []
    due, waiting = [], []
    for item in items:
        try:
            (due if datetime.fromisoformat(str(item["due"])) <= now else waiting).append(item)
        except (KeyError, TypeError, ValueError):
            continue
    if due or len(waiting) != len(items):
        write_json(path, waiting)
    return due


def snooze_last(config_path: Path, now: datetime | None = None) -> str:
    """The Snooze button: show the reminder that fired last once more after the snooze time."""
    now = now or datetime.now()
    last = read_json(state_path(config_path), new_state()).get("last")
    if not isinstance(last, dict) or not last.get("title"):
        raise RuntimeError("No reminder has been shown yet, so there is nothing to snooze.")
    minutes = load_config(config_path)["snooze_minutes"]
    due = now + timedelta(minutes=minutes)
    items = read_json(snooze_path(config_path), [])
    items.append({"title": str(last["title"]), "sound": str(last.get("sound", "soothing")), "due": due.isoformat(timespec="seconds")})
    write_json(snooze_path(config_path), items[-20:])
    return f"Snoozed '{last['title']}' for {minutes} minutes (until {due.strftime('%H:%M')})."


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


def fire(api_url: str, row: dict, now: datetime, label: str = "REMINDER") -> bool:
    shown_time = str(row.get("time", "")) if re.fullmatch(r"\d\d:\d\d", str(row.get("time", ""))) else now.strftime("%H:%M")
    try:
        request_json(api_url, "/v1/toast", {"title": row["title"], "label": label, "time": shown_time,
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
    saved_state = read_json(state_path(config_path), new_state())
    state = {**new_state(), **{key: saved_state.get(key) for key in new_state() if saved_state.get(key) is not None}}
    written = json.dumps(state, sort_keys=True)
    try:
        while not STOP.is_set():
            config = load_config(config_path)
            now = clock()
            shown = []
            for row in due_reminders(config["reminders"], now, state, config["catch_up_minutes"]):
                if fire(api_url, row, now):
                    shown.append(row)
                    state["last"] = {"title": row["title"], "sound": row.get("sound", "soothing"), "time": row.get("time", "")}
                else:                                           # Rubber Ring is not answering: try again next round
                    state["fired"].pop(reminder_key(row), None)
            for item in take_due_snoozes(snooze_path(config_path), now):
                if fire(api_url, {"title": item["title"], "sound": item.get("sound", "soothing")}, now, label="SNOOZED REMINDER"):
                    state["last"] = {"title": item["title"], "sound": item.get("sound", "soothing"), "time": ""}
                    shown.append(item)
                else:
                    items = read_json(snooze_path(config_path), [])
                    write_json(snooze_path(config_path), items + [item])
            if shown:
                LOG.info("Showed %s reminder(s).", len(shown))
                switch_off_finished(config_path, [row for row in shown if "repeat" in row])
            current = json.dumps(state, sort_keys=True)
            if current != written:
                write_json(state_path(config_path), state)
                written = current
            STOP.wait(float(config["poll_interval"]))
    finally:
        connection.close()
    LOG.info("Reminder Scheduler stopped.")
    return 0


def show_test(api_url: str, config_path: Path) -> str:
    """The Test button: a card with the sound of the first reminder (so the sound can be checked, too)."""
    rows = [row for row in load_config(config_path)["reminders"] if isinstance(row, dict)]
    sound = str(rows[0].get("sound", "soothing")) if rows else "soothing"
    now = datetime.now()
    if not fire(api_url, {"title": "This is a test reminder", "sound": sound}, now):
        raise RuntimeError("Rubber Ring did not answer. Is it running?")
    return "A test reminder was shown."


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
    parser.add_argument("--test", action="store_true", help="show a test reminder and exit")
    parser.add_argument("--snooze", action="store_true", help="show the last reminder again after the snooze time and exit")
    args = parser.parse_args(argv)
    args.log_file.parent.mkdir(parents=True, exist_ok=True)
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s: %(message)s",
                        handlers=create_log_handlers(args.log_file, sys.stderr), force=True)
    api_url = args.api_url.rstrip("/")
    config_path = args.config or default_config_path(ADDON_ID, Path.home() / ".rubber_ring" / "scheduler.json", api_url)
    if args.test or args.snooze:                      # one-shot buttons from the panel: no panel entry, no loop
        try:
            print(show_test(api_url, Path(config_path)) if args.test else snooze_last(Path(config_path)))
            return 0
        except RuntimeError as error:
            print(error)
            return 1
    signal.signal(signal.SIGTERM, lambda *_: STOP.set())
    if hasattr(signal, "SIGINT"):
        signal.signal(signal.SIGINT, lambda *_: STOP.set())
    return run(api_url, Path(config_path))


if __name__ == "__main__":
    raise SystemExit(main())
