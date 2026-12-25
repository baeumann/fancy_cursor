"""Tiny client helper for add-ons that contribute their own control-panel UI.

An add-on process declares its controls next to its implementation and calls
:func:`register_addon` when it starts. The base Rubber Ring app remains the
only HTTP server; this helper only sends a registration request to it.
"""
from __future__ import annotations

import atexit
import json
import logging
import os
import threading
import time
from typing import Any
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

LOG = logging.getLogger("rubber-ring-addon-sdk")
HEARTBEAT_INTERVAL_SECONDS = 4.0
_HEARTBEAT_STOP = threading.Event()
_HEARTBEAT_THREAD: threading.Thread | None = None


def _send_heartbeat(base_url: str, addon_id: str, token: str, timeout: float = 2.0) -> bool:
    body = json.dumps({"addon_id": addon_id}).encode("utf-8")
    request = Request(
        base_url + "/v1/addons/heartbeat",
        data=body,
        headers={"Content-Type": "application/json", "X-Rubber-Ring-Addon-Token": token},
        method="POST",
    )
    with urlopen(request, timeout=timeout) as response:
        response.read()
    return True


def _heartbeat_loop(base_url: str, addon_id: str, token: str) -> None:
    """Keep the registered controls alive while this add-on process is alive."""
    while not _HEARTBEAT_STOP.wait(HEARTBEAT_INTERVAL_SECONDS):
        try:
            _send_heartbeat(base_url, addon_id, token)
        except HTTPError as exc:
            if exc.code in (400, 401, 403, 404):
                LOG.warning("Add-on heartbeat rejected by Rubber Ring (%s); controls will expire until restarted.", exc.code)
                return
            LOG.debug("Add-on heartbeat failed temporarily: %s", exc)
        except (URLError, TimeoutError, OSError, ValueError) as exc:
            LOG.debug("Add-on heartbeat failed temporarily: %s", exc)


def _start_heartbeat(base_url: str, addon_id: str, token: str) -> None:
    global _HEARTBEAT_THREAD
    if _HEARTBEAT_THREAD is not None and _HEARTBEAT_THREAD.is_alive():
        return
    _HEARTBEAT_STOP.clear()
    _HEARTBEAT_THREAD = threading.Thread(
        target=_heartbeat_loop, args=(base_url, addon_id, token),
        name=f"RubberRingAddonHeartbeat-{addon_id}", daemon=True,
    )
    _HEARTBEAT_THREAD.start()


def _stop_heartbeat() -> None:
    _HEARTBEAT_STOP.set()


atexit.register(_stop_heartbeat)


def register_addon(
    manifest: dict[str, Any],
    *,
    api_url: str | None = None,
    addon_id: str | None = None,
    retries: int = 8,
    retry_delay: float = 0.35,
    timeout: float = 2.0,
) -> bool:
    """Register a runtime UI schema with the base app.

    ``RUBBER_RING_ADDON_ID`` and ``RUBBER_RING_ADDON_REGISTRATION_TOKEN`` are
    injected by the base app when it launches a discovered binary from the
    addons/ directory. The base app has no plug-in catalogue: the running
    process contributes its own name, controls and actions through this call.
    """
    resolved_id = addon_id or os.getenv("RUBBER_RING_ADDON_ID", "").strip()
    token = os.getenv("RUBBER_RING_ADDON_REGISTRATION_TOKEN", "").strip()
    base_url = (api_url or os.getenv("RUBBER_RING_BASE_URL") or "http://127.0.0.1:8765").rstrip("/")
    if not resolved_id or not token:
        LOG.info("No base-app registration token was supplied; running as a standalone add-on.")
        return False

    body = json.dumps({"addon_id": resolved_id, "manifest": manifest}, ensure_ascii=False).encode("utf-8")
    request = Request(
        base_url + "/v1/addons/register",
        data=body,
        headers={
            "Content-Type": "application/json",
            "X-Rubber-Ring-Addon-Token": token,
        },
        method="POST",
    )
    attempts = max(1, min(int(retries), 20))
    last_error: Exception | None = None
    for attempt in range(attempts):
        try:
            with urlopen(request, timeout=timeout) as response:
                result = json.loads(response.read().decode("utf-8") or "{}")
            LOG.info("Registered controls with Rubber Ring (%s).", result.get("schema_revision", "ok"))
            _start_heartbeat(base_url, resolved_id, token)
            return True
        except (HTTPError, URLError, TimeoutError, OSError, ValueError) as exc:
            last_error = exc
            if isinstance(exc, HTTPError) and exc.code in (400, 401, 403, 404):
                break
            if attempt + 1 < attempts:
                time.sleep(max(0.05, min(float(retry_delay), 3.0)))
    LOG.warning("Could not register controls with Rubber Ring: %s", last_error)
    return False
