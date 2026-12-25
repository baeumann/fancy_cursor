#!/usr/bin/env python3
"""Reminder Scheduler add-on for Rubber Ring Follower.

The main app owns reminder storage and the UI. This independent process only
polls the main app's due-reminder endpoint, so it has no server or overlay of
its own.
"""
from __future__ import annotations

import argparse
import json
import logging
import os
from pathlib import Path
import signal
import sys
import threading
import time
from urllib.error import URLError
from urllib.request import Request, urlopen

LOG = logging.getLogger("rubber-ring-scheduler")
from rubber_ring.addon_sdk import register_addon

ADDON_MANIFEST = {
    "name": "Reminder Scheduler",
    "description": "Runs due reminders through the base Rubber Ring API. Reminder creation and editing remain in the main control panel.",
    "settings": [
        {"key": "poll_interval", "label": "Check interval (seconds)", "type": "number", "default": 1.0, "min": 0.25, "max": 10, "step": 0.25},
    ],
    "actions": [],
}
STOP = threading.Event()
DEFAULT_CONFIG = {"poll_interval": 1.0}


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
    return config


def request_json(api_url: str, path: str, payload: dict | None = None, timeout: float = 2.0) -> dict:
    data = json.dumps(payload or {}).encode("utf-8") if payload is not None else None
    request = Request(api_url.rstrip("/") + path, data=data, method="POST" if payload is not None else "GET",
                      headers={"Content-Type": "application/json"})
    with urlopen(request, timeout=timeout) as response:
        body = response.read()
        return json.loads(body.decode("utf-8")) if body else {}


def run(api_url: str, config: dict) -> int:
    interval = float(config["poll_interval"])
    LOG.info("Reminder Scheduler started; polling every %.2f seconds.", interval)
    try:
        health = request_json(api_url, "/health", None)
    except (URLError, TimeoutError, OSError, ValueError) as exc:
        LOG.error("Rubber Ring API is unavailable at %s: %s", api_url, exc)
        return 2
    if health.get("status") != "ok":
        LOG.error("Rubber Ring API did not report a healthy status.")
        return 2

    LOG.info("Connected to Rubber Ring API at %s.", api_url)
    register_addon(ADDON_MANIFEST, api_url=api_url, addon_id="scheduler")

    while not STOP.is_set():
        try:
            result = request_json(api_url, "/alerts/claim-due", {})
            count = int(result.get("fired", 0))
            if count:
                LOG.info("Triggered %s reminder(s).", count)
        except (URLError, TimeoutError, OSError, ValueError) as exc:
            LOG.warning("Reminder check failed: %s", exc)
        STOP.wait(interval)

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
    parser.add_argument("--config", type=Path, default=Path.home() / ".rubber_ring" / "scheduler.json")
    parser.add_argument("--log-file", type=Path, default=Path.home() / ".rubber_ring" / "scheduler.log")
    args = parser.parse_args(argv)
    args.log_file.parent.mkdir(parents=True, exist_ok=True)
    # The Scheduler is packaged with a console for manual diagnostics. Mirror
    # logs to stderr so launching the EXE from cmd.exe never looks like a blank
    # or unresponsive process. AddonManager uses CREATE_NO_WINDOW when it owns
    # the process, so this does not create an extra window in normal use.
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s: %(message)s",
                        handlers=create_log_handlers(args.log_file, sys.stderr), force=True)
    LOG.info("Starting Reminder Scheduler.")
    signal.signal(signal.SIGTERM, lambda *_: STOP.set())
    if hasattr(signal, "SIGINT"):
        signal.signal(signal.SIGINT, lambda *_: STOP.set())
    return run(args.api_url.rstrip("/"), load_config(args.config))


if __name__ == "__main__":
    raise SystemExit(main())
