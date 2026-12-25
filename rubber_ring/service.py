"""Local-only HTTP event hub and transparent OBS Browser Source server."""
from __future__ import annotations
import argparse
import json
import logging
import os
import threading
import time
import socket
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlparse, parse_qs
from typing import Any

from .events import EventManager
from .profiles import ProfileStore

LOG = logging.getLogger("rubber-ring-service")


class RuntimeState:
    def __init__(self, profiles: ProfileStore):
        self.started = time.time()
        self.events = EventManager()
        self.profiles = profiles
        self.lock = threading.RLock()
        self.position = {"x": 0.0, "y": 0.0, "display": "primary", "buttons": [], "updated_at": 0.0}
        self.metrics = {"requests": 0, "browser_fps": None, "browser_source": "waiting", "browser_source_last_seen": 0.0,
                        "renderer_mode": "waiting", "gpu_device": "not reported", "last_error": None,
                        "last_error_at": None}
        self.integrations: dict[str, dict[str, Any]] = {}
        self._udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)

    def set_position(self, payload: dict[str, Any]) -> None:
        x, y = float(payload["x"]), float(payload["y"])
        profiles = self.profiles.all()
        active_id = profiles["active"]
        requested_id = str(payload.get("profile_id", "")).strip()
        resolved_id = requested_id
        if not resolved_id:
            # Select a configured profile from the virtual-desktop bounds. Prefer
            # the current profile when displays overlap (for example mirrored screens).
            candidates: list[tuple[float, str]] = []
            for candidate_id, profile in profiles["profiles"].items():
                monitor = profile.get("monitor", {})
                left, top = float(monitor.get("x", 0)), float(monitor.get("y", 0))
                width, height = float(monitor.get("width", 0)), float(monitor.get("height", 0))
                if width > 0 and height > 0 and left <= x < left + width and top <= y < top + height:
                    # Prefer the most specific display rectangle over a broad
                    # virtual-desktop profile. Within equally specific overlap
                    # (for example mirrored displays), keep the active profile.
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
            self.position = {"x": x, "y": y, "display": display,
                             "buttons": [str(b) for b in buttons[:8]], "updated_at": time.time()}
        # The native OBS source listens on loopback UDP for the same desktop coordinates.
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
            position, metrics, integrations = dict(self.position), dict(self.metrics), dict(self.integrations)
        return {"position": position, "profile": self.profiles.current(), "events": self.events.snapshot(),
                "metrics": metrics, "integrations": integrations, "server_time": time.time()}

    def diagnostics(self) -> dict[str, Any]:
        snap = self.snapshot()
        return {"status": "ok", "uptime_seconds": round(time.time() - self.started, 1),
                "renderer": "OBS Browser Source / WebGL2 with Canvas fallback (alpha)",
                "renderer_mode": snap["metrics"]["renderer_mode"], "gpu_device": snap["metrics"]["gpu_device"],
                "fps": snap["metrics"]["browser_fps"], "api": "healthy", "requests": snap["metrics"]["requests"],
                "active_layers": list(snap["events"]["owned_layers"]),
                "active_notifications": len(snap["events"]["active"]),
                "queued_notifications": snap["events"]["queue_length"],
                "connected_integrations": list(snap["integrations"].keys()),
                "browser_source": snap["metrics"]["browser_source"],
                "last_error": snap["metrics"]["last_error"], "last_error_at": snap["metrics"]["last_error_at"]}


class Handler(BaseHTTPRequestHandler):
    server_version = "RubberRingLocal/1.0"

    @property
    def state(self) -> RuntimeState:
        return self.server.runtime  # type: ignore[attr-defined]

    def log_message(self, fmt: str, *args: Any) -> None:
        LOG.debug("%s - %s", self.client_address[0], fmt % args)

    def _json(self, code: int, obj: Any) -> None:
        body = json.dumps(obj, ensure_ascii=False).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def _body(self) -> dict[str, Any]:
        length = int(self.headers.get("Content-Length", "0"))
        if length > 1024 * 1024:
            raise ValueError("Request body too large")
        raw = self.rfile.read(length) if length else b"{}"
        obj = json.loads(raw.decode("utf-8"))
        if not isinstance(obj, dict):
            raise ValueError("Request body must be an object")
        return obj

    def do_OPTIONS(self) -> None:
        # Same-origin dashboard/Browser Source does not need permissive CORS.
        self.send_response(204)
        self.end_headers()

    def do_GET(self) -> None:
        path = urlparse(self.path).path
        if path in ("/obs", "/obs/"):
            self._static("index.html", "text/html; charset=utf-8")
        elif path == "/obs/overlay-script.js":
            self._static("overlay-script.js", "application/javascript; charset=utf-8")
        elif path in ("/dashboard", "/dashboard/"):
            self._static("dashboard.html", "text/html; charset=utf-8")
        elif path == "/v1/source/state":
            # This endpoint is polled only by the OBS Browser Source. Its
            # heartbeat lets the desktop app lower its idle rate when OBS is
            # not actually consuming cursor frames.
            with self.state.lock:
                self.state.metrics["browser_source_last_seen"] = time.time()
                if self.state.metrics.get("browser_source") == "waiting":
                    self.state.metrics["browser_source"] = "connected"
            self._json(200, self.state.snapshot())
        elif path == "/v1/state":
            self._json(200, self.state.snapshot())
        elif path == "/v1/health":
            self._json(200, {"status": "ok", "version": "1.0.0", "uptime_seconds": round(time.time()-self.state.started, 1)})
        elif path == "/v1/diagnostics":
            self._json(200, self.state.diagnostics())
        elif path == "/v1/profiles":
            self._json(200, self.state.profiles.all())
        else:
            self._json(404, {"error": "not_found"})

    def _static(self, filename: str, content_type: str) -> None:
        asset = Path(__file__).resolve().parent.parent / "obs" / "browser_source" / filename
        try:
            body = asset.read_bytes()
        except OSError:
            self._json(500, {"error": "browser_source_asset_missing", "asset": filename})
            return
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self) -> None:
        path = urlparse(self.path).path
        try:
            payload = self._body()
            with self.state.lock:
                self.state.metrics["requests"] += 1
            if path == "/v1/events":
                self._json(202, self.state.events.submit(payload))
            elif path == "/v1/position":
                self.state.set_position(payload)
                self._json(202, {"status": "accepted"})
            elif path == "/v1/profiles":
                self._json(200, self.state.profiles.update(payload))
            elif path == "/v1/diagnostics":
                with self.state.lock:
                    if "fps" in payload:
                        self.state.metrics["browser_fps"] = max(0, min(float(payload["fps"]), 1000))
                    if "browser_source" in payload:
                        self.state.metrics["browser_source"] = str(payload["browser_source"])[:40]
                        self.state.metrics["browser_source_last_seen"] = time.time()
                    if "renderer_mode" in payload:
                        self.state.metrics["renderer_mode"] = str(payload["renderer_mode"])[:40]
                    if "gpu_device" in payload:
                        self.state.metrics["gpu_device"] = str(payload["gpu_device"])[:160]
                    if "last_error" in payload:
                        self.state.metrics["last_error"] = str(payload["last_error"])[:500]
                        self.state.metrics["last_error_at"] = time.time()
                self._json(202, {"status": "accepted"})
            elif path == "/v1/integrations":
                integration_id = str(payload.get("integration_id", "")).strip()
                if not integration_id:
                    raise ValueError("integration_id is required")
                with self.state.lock:
                    self.state.integrations[integration_id] = {"status": str(payload.get("status", "connected")), "updated_at": time.time()}
                self._json(202, {"status": "accepted"})
            else:
                self._json(404, {"error": "not_found"})
        except (ValueError, KeyError, TypeError, json.JSONDecodeError) as exc:
            self._json(400, {"error": str(exc)})
        except Exception as exc:  # defensive API boundary
            LOG.exception("API request failed")
            with self.state.lock:
                self.state.metrics["last_error"] = str(exc)[:500]
                self.state.metrics["last_error_at"] = time.time()
            self._json(500, {"error": "internal_error"})

    def do_DELETE(self) -> None:
        parsed = urlparse(self.path)
        if parsed.path != "/v1/events":
            self._json(404, {"error": "not_found"})
            return
        source_id = parse_qs(parsed.query).get("source_id", [""])[0]
        if not source_id:
            self._json(400, {"error": "source_id query parameter is required; global clear is disabled"})
            return
        self._json(200, self.state.events.clear_source(source_id))


def start_cursor_listener(state: RuntimeState) -> threading.Thread | None:
    """Optional pynput tracker. App integrations can instead POST /v1/position."""
    try:
        from pynput import mouse
    except Exception as exc:
        LOG.info("pynput unavailable; waiting for app position events: %s", exc)
        return None

    def on_move(x: float, y: float) -> None:
        state.set_position({"x": x, "y": y, "display": "primary", "buttons": []})

    def on_click(x: float, y: float, button: Any, pressed: bool) -> None:
        with state.lock:
            current = list(state.position.get("buttons", []))
            key = str(button).split(".")[-1]
            if pressed and key not in current:
                current.append(key)
            elif not pressed and key in current:
                current.remove(key)
            state.position.update({"x": x, "y": y, "buttons": current, "updated_at": time.time()})

    def run() -> None:
        try:
            with mouse.Listener(on_move=on_move, on_click=on_click) as listener:
                listener.join()
        except Exception:
            LOG.exception("Cursor listener stopped")

    thread = threading.Thread(target=run, daemon=True, name="rubber-ring-cursor")
    thread.start()
    return thread


def main() -> None:
    parser = argparse.ArgumentParser(description="Rubber Ring local event hub and OBS alpha overlay")
    parser.add_argument("--host", default="127.0.0.1", help="Bind address (keep loopback for safety)")
    parser.add_argument("--port", type=int, default=8766)
    parser.add_argument("--no-cursor-hook", action="store_true", help="Only accept position events from the app")
    parser.add_argument("--profile-file", default=str(Path.home()/".rubber_ring"/"profiles.json"))
    parser.add_argument("--verbose", action="store_true")
    args = parser.parse_args()
    if args.host not in ("127.0.0.1", "localhost", "::1"):
        parser.error("The local event hub only binds to loopback addresses")
    logging.basicConfig(level=logging.DEBUG if args.verbose else logging.INFO,
                        format="%(asctime)s %(levelname)s %(name)s: %(message)s")
    profiles = ProfileStore(args.profile_file)
    runtime = RuntimeState(profiles)
    httpd = ThreadingHTTPServer((args.host, args.port), Handler)
    httpd.runtime = runtime  # type: ignore[attr-defined]
    httpd.daemon_threads = True
    if not args.no_cursor_hook:
        start_cursor_listener(runtime)
    LOG.info("Rubber Ring event hub listening on http://%s:%s", args.host, args.port)
    LOG.info("Add OBS Browser Source URL: http://%s:%s/obs/", args.host, args.port)
    try:
        httpd.serve_forever(poll_interval=0.25)
    except KeyboardInterrupt:
        pass
    finally:
        httpd.server_close()
        try:
            runtime._udp.close()
        except OSError:
            pass


if __name__ == "__main__":
    main()
