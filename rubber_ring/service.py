"""Shared runtime state for the main Rubber Ring HTTP server.

This module deliberately does not create an HTTP listener. The base Rubber
Ring process serves its control panel, add-on APIs and OBS Browser Source from
one loopback server and owns this state object.
"""
from __future__ import annotations

import socket
import threading
import time
from typing import Any

from .events import EventManager
from .profiles import ProfileStore


class RuntimeState:
    def __init__(self, profiles: ProfileStore):
        self.started = time.time()
        self.events = EventManager()
        self.profiles = profiles
        self.lock = threading.RLock()
        self.position = {"x": 0.0, "y": 0.0, "display": "primary", "buttons": [], "updated_at": 0.0}
        self.metrics = {
            "requests": 0, "browser_fps": None, "browser_source": "waiting",
            "browser_source_last_seen": 0.0, "renderer_mode": "waiting",
            "gpu_device": "not reported", "last_error": None, "last_error_at": None,
        }
        self.integrations: dict[str, dict[str, Any]] = {}
        # Optional native OBS source bridge. The Browser Source uses HTTP and
        # does not depend on this socket.
        self._udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)

    def set_position(self, payload: dict[str, Any]) -> None:
        x, y = float(payload["x"]), float(payload["y"])
        profiles = self.profiles.all()
        active_id = profiles["active"]
        requested_id = str(payload.get("profile_id", "")).strip()
        resolved_id = requested_id
        if not resolved_id:
            candidates: list[tuple[float, str]] = []
            for candidate_id, profile in profiles["profiles"].items():
                monitor = profile.get("monitor", {})
                left, top = float(monitor.get("x", 0)), float(monitor.get("y", 0))
                width, height = float(monitor.get("width", 0)), float(monitor.get("height", 0))
                if width > 0 and height > 0 and left <= x < left + width and top <= y < top + height:
                    candidates.append((width * height, candidate_id))
            if candidates:
                smallest_area = min(area for area, _ in candidates)
                most_specific = [candidate_id for area, candidate_id in candidates if area == smallest_area]
                resolved_id = active_id if active_id in most_specific else most_specific[0]
        if resolved_id and resolved_id != active_id:
            self.profiles.activate(resolved_id)
        buttons = payload.get("buttons", [])
        if not isinstance(buttons, list):
            buttons = []
        display = str(payload.get("display") or resolved_id or "primary")
        with self.lock:
            self.position = {
                "x": x, "y": y, "display": display,
                "buttons": [str(button) for button in buttons[:8]], "updated_at": time.time(),
            }
        try:
            self._udp.sendto(f"{x:.3f},{y:.3f}".encode("ascii"), ("127.0.0.1", 8767))
        except OSError:
            pass

    def browser_source_active(self, max_age: float = 2.5) -> bool:
        with self.lock:
            last_seen = float(self.metrics.get("browser_source_last_seen", 0.0) or 0.0)
        return last_seen > 0 and (time.time() - last_seen) <= max_age

    def snapshot(self) -> dict[str, Any]:
        with self.lock:
            position = dict(self.position)
            metrics = dict(self.metrics)
            integrations = dict(self.integrations)
        return {
            "position": position, "profile": self.profiles.current(),
            "events": self.events.snapshot(), "metrics": metrics,
            "integrations": integrations, "server_time": time.time(),
        }

    def diagnostics(self) -> dict[str, Any]:
        snap = self.snapshot()
        return {
            "status": "ok", "uptime_seconds": round(time.time() - self.started, 1),
            "renderer": "OBS Browser Source / WebGL2 with Canvas fallback (alpha)",
            "renderer_mode": snap["metrics"]["renderer_mode"],
            "gpu_device": snap["metrics"]["gpu_device"], "fps": snap["metrics"]["browser_fps"],
            "api": "healthy", "requests": snap["metrics"]["requests"],
            "active_layers": list(snap["events"]["owned_layers"]),
            "active_notifications": len(snap["events"]["active"]),
            "queued_notifications": snap["events"]["queue_length"],
            "connected_integrations": [
                addon_id for addon_id, item in snap["integrations"].items()
                if isinstance(item, dict) and item.get("status") in {"connected", "reconnecting", "connecting"}
            ],
            "browser_source": snap["metrics"]["browser_source"],
            "last_error": snap["metrics"]["last_error"],
            "last_error_at": snap["metrics"]["last_error_at"],
        }

    def close(self) -> None:
        try:
            self._udp.close()
        except OSError:
            pass
