"""Priority-aware notification arbitration for Rubber Ring integrations."""
from __future__ import annotations

from dataclasses import dataclass, asdict
from threading import RLock
from time import monotonic, time
from typing import Any
import uuid
import re

PRIORITY = {"low": 0, "normal": 1, "high": 2, "critical": 3}
DEFAULT_LAYERS = {"ring": True, "horizontal": False, "pixel": False, "particles": True, "toast": True}


@dataclass
class RingEvent:
    event_id: str
    source_id: str
    name: str
    priority: str
    layers: dict[str, bool]
    duration: float
    text: str
    sound: str | None
    color: str | None
    created_at: float
    expires_at: float
    _deadline: float

    def public(self) -> dict[str, Any]:
        data = asdict(self)
        data.pop("_deadline", None)
        return data


class EventManager:
    """Atomically reserves visual layers and queues conflicting notifications.

    A notification either owns all requested layers or none of them. A higher
    priority event may pre-empt lower-priority owners. A source can only clear
    its own active/queued events.
    """
    def __init__(self, max_queue: int = 128):
        self._lock = RLock()
        self._max_queue = max(1, int(max_queue))
        self._active: dict[str, RingEvent] = {}  # event_id -> event
        self._queue: list[RingEvent] = []
        self._layer_owner: dict[str, str] = {}
        self._dropped = 0
        self._last_event_at: float | None = None

    def submit(self, payload: dict[str, Any]) -> dict[str, Any]:
        if not isinstance(payload, dict):
            raise ValueError("Event payload must be a JSON object")
        source_id = str(payload.get("source_id", "")).strip()
        if not source_id:
            raise ValueError("source_id is required")
        name = str(payload.get("event", "notification")).strip() or "notification"
        priority = str(payload.get("priority", "normal")).lower()
        if priority not in PRIORITY:
            raise ValueError(f"priority must be one of: {', '.join(PRIORITY)}")
        raw_layers = payload.get("layers", DEFAULT_LAYERS)
        if not isinstance(raw_layers, dict):
            raise ValueError("layers must be an object")
        layers = {str(k): bool(v) for k, v in raw_layers.items() if isinstance(k, str)}
        layers = {k: v for k, v in layers.items() if v}
        if not layers:
            layers = {"toast": True}
        duration = float(payload.get("duration", 5.0))
        if not 0.1 <= duration <= 300:
            raise ValueError("duration must be between 0.1 and 300 seconds")
        text = str(payload.get("text", name))[:500]
        sound = payload.get("sound")
        if sound is not None:
            sound = str(sound)[:80]
        color = payload.get("color")
        if color is not None:
            color = str(color)
            if not re.fullmatch(r"#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{6})", color):
                raise ValueError("color must be a hex color such as #8b5cf6")
        now_mono, now_wall = monotonic(), time()
        event = RingEvent(
            event_id=str(uuid.uuid4()),
            source_id=source_id,
            name=name[:100],
            priority=priority,
            layers=layers,
            duration=duration,
            text=text,
            sound=sound,
            color=color,
            created_at=now_wall,
            expires_at=now_wall + duration,
            _deadline=now_mono + duration,
        )
        with self._lock:
            self._expire_locked(now_mono)
            if self._can_activate_locked(event):
                self._activate_locked(event)
                status = "active"
            elif len(self._queue) < self._max_queue:
                self._queue.append(event)
                self._sort_queue_locked()
                status = "queued"
            else:
                self._dropped += 1
                status = "dropped"
            self._last_event_at = now_wall
            return {"status": status, "event_id": event.event_id, "queue_length": len(self._queue)}

    def _conflicts_locked(self, event: RingEvent) -> list[RingEvent]:
        ids = {self._layer_owner[layer] for layer in event.layers if layer in self._layer_owner}
        return [self._active[eid] for eid in ids if eid in self._active]

    def _can_activate_locked(self, event: RingEvent) -> bool:
        conflicts = self._conflicts_locked(event)
        return not conflicts or all(PRIORITY[event.priority] > PRIORITY[e.priority] for e in conflicts)

    def _activate_locked(self, event: RingEvent) -> None:
        conflicts = self._conflicts_locked(event)
        for conflict in conflicts:
            self._remove_active_locked(conflict.event_id)
        self._active[event.event_id] = event
        for layer in event.layers:
            self._layer_owner[layer] = event.event_id

    def _remove_active_locked(self, event_id: str) -> None:
        event = self._active.pop(event_id, None)
        if event:
            for layer in event.layers:
                if self._layer_owner.get(layer) == event_id:
                    self._layer_owner.pop(layer, None)

    def _sort_queue_locked(self) -> None:
        self._queue.sort(key=lambda e: (-PRIORITY[e.priority], e.created_at))

    def _expire_locked(self, now: float | None = None) -> None:
        now = monotonic() if now is None else now
        for event_id, event in list(self._active.items()):
            if event._deadline <= now:
                self._remove_active_locked(event_id)
        self._queue = [e for e in self._queue if e._deadline > now]
        self._promote_locked()

    def _promote_locked(self) -> None:
        changed = True
        while changed:
            changed = False
            for event in list(self._queue):
                if self._can_activate_locked(event):
                    self._queue.remove(event)
                    self._activate_locked(event)
                    changed = True
                    break

    def clear_source(self, source_id: str) -> dict[str, int]:
        source_id = str(source_id)
        with self._lock:
            active = [eid for eid, event in self._active.items() if event.source_id == source_id]
            for event_id in active:
                self._remove_active_locked(event_id)
            before = len(self._queue)
            self._queue = [e for e in self._queue if e.source_id != source_id]
            queued = before - len(self._queue)
            self._promote_locked()
            return {"active_cleared": len(active), "queued_cleared": queued}

    def snapshot(self) -> dict[str, Any]:
        with self._lock:
            self._expire_locked()
            active = sorted(self._active.values(), key=lambda e: -PRIORITY[e.priority])
            return {
                "active": [e.public() for e in active],
                "queue_length": len(self._queue),
                "queued": [e.public() for e in self._queue],
                "owned_layers": dict(self._layer_owner),
                "dropped_events": self._dropped,
            }
