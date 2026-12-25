"""Small stdlib-only bridge for existing Rubber Ring application/add-ons.

Cursor updates are coalesced on a daemon worker so high-frequency pointer
callbacks never block the UI/rendering thread on an HTTP request.
"""
from __future__ import annotations
import json
from queue import Queue, Empty, Full
from threading import Event, Thread
from urllib.parse import quote
from urllib.request import Request, urlopen


class RubberRingClient:
    def __init__(self, base_url: str = "http://127.0.0.1:8765", timeout: float = 1.0):
        self.base_url = base_url.rstrip("/")
        self.timeout = timeout
        self._positions: Queue = Queue(maxsize=1)
        self._stop = Event()
        self._worker: Thread | None = None

    def _request(self, method: str, path: str, payload: dict | None = None):
        data = json.dumps(payload).encode("utf-8") if payload is not None else None
        req = Request(self.base_url + path, data=data, method=method,
                      headers={"Content-Type": "application/json"})
        with urlopen(req, timeout=self.timeout) as response:
            raw = response.read()
            return json.loads(raw.decode("utf-8")) if raw else {}

    def send_event(self, event: str, *, source_id: str, priority: str = "normal",
                   layers: dict | None = None, duration: float = 5, text: str | None = None,
                   sound: str | None = None, **extra):
        payload = {"event": event, "source_id": source_id, "priority": priority,
                   "layers": layers or {"ring": True, "particles": True, "toast": True},
                   "duration": duration, "text": text or event, "sound": sound, **extra}
        return self._request("POST", "/v1/events", payload)

    def _start_worker(self) -> None:
        if self._worker is None or not self._worker.is_alive():
            self._stop.clear()
            self._worker = Thread(target=self._position_loop, daemon=True, name="rubber-ring-position-publisher")
            self._worker.start()

    def _position_loop(self) -> None:
        while not self._stop.is_set():
            try:
                payload = self._positions.get(timeout=0.2)
            except Empty:
                continue
            try:
                self._request("POST", "/v1/position", payload)
            except Exception:
                # Cursor tracking is best-effort; do not crash the calling app.
                pass

    def update_position(self, x: float, y: float, *, display: str = "primary",
                        profile_id: str | None = None, buttons: list[str] | None = None):
        payload = {"x": x, "y": y, "display": display, "buttons": buttons or []}
        if profile_id:
            payload["profile_id"] = profile_id
        self._start_worker()
        try:
            self._positions.put_nowait(payload)
        except Full:
            try:
                self._positions.get_nowait()
            except Empty:
                pass
            self._positions.put_nowait(payload)
        return {"status": "queued"}

    def clear_events(self, source_id: str):
        return self._request("DELETE", "/v1/events?source_id=" + quote(source_id, safe=""))

    def close(self) -> None:
        self._stop.set()
        if self._worker and self._worker.is_alive():
            self._worker.join(timeout=self.timeout + 0.3)
