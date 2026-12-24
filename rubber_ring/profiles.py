"""Per-display rendering profiles with safe JSON persistence."""
from __future__ import annotations
import json
import math
import re
from pathlib import Path
from threading import RLock
from typing import Any

DEFAULT_PROFILE = {
    "name": "Primary display",
    "monitor": {"x": 0, "y": 0, "width": 1920, "height": 1080},
    "output": {"width": 1920, "height": 1080},
    "scale": 1.0,
    "cursor_offset_x": 0.0,
    "cursor_offset_y": 0.0,
    "visualizer_scale": 1.0,
    "particle_density": 1.0,
    "quality": "balanced",
    "target_fps": 60,
    "show_ring": True,
    "show_particles": True,
    "ring_color": "#8b5cf6",
    "ring_radius": 24,
    "ring_thickness": 3,
}


def _merge(base: dict[str, Any], update: dict[str, Any]) -> dict[str, Any]:
    result = dict(base)
    for key, value in update.items():
        if key in ("monitor", "output") and isinstance(value, dict):
            result[key] = {**result.get(key, {}), **value}
        else:
            result[key] = value
    return result


class ProfileStore:
    def __init__(self, path: str | Path):
        self.path = Path(path)
        self._lock = RLock()
        self._profiles: dict[str, dict[str, Any]] = {"primary": dict(DEFAULT_PROFILE)}
        self._active = "primary"
        self.load()

    def load(self) -> None:
        with self._lock:
            if not self.path.exists():
                self.save()
                return
            try:
                raw = json.loads(self.path.read_text(encoding="utf-8"))
                profiles = raw.get("profiles", {})
                if isinstance(profiles, dict) and profiles:
                    self._profiles = {
                        str(k): _merge(DEFAULT_PROFILE, v)
                        for k, v in profiles.items() if isinstance(v, dict)
                    }
                active = str(raw.get("active", "primary"))
                self._active = active if active in self._profiles else next(iter(self._profiles))
            except (OSError, ValueError, TypeError):
                # Preserve the invalid file for manual recovery; use safe defaults.
                self._profiles = {"primary": dict(DEFAULT_PROFILE)}
                self._active = "primary"

    def save(self) -> None:
        with self._lock:
            self.path.parent.mkdir(parents=True, exist_ok=True)
            temp = self.path.with_suffix(self.path.suffix + ".tmp")
            temp.write_text(json.dumps({"active": self._active, "profiles": self._profiles}, indent=2), encoding="utf-8")
            temp.replace(self.path)

    def all(self) -> dict[str, Any]:
        with self._lock:
            return {"active": self._active, "profiles": self._profiles}

    def current(self) -> dict[str, Any]:
        with self._lock:
            return dict(self._profiles[self._active])

    def activate(self, profile_id: str) -> bool:
        with self._lock:
            if profile_id not in self._profiles:
                return False
            self._active = profile_id
            self.save()
            return True

    def update(self, payload: dict[str, Any]) -> dict[str, Any]:
        if not isinstance(payload, dict):
            raise ValueError("Profile update must be a JSON object")
        name = str(payload.get("profile_id", "primary")).strip()[:80] or "primary"
        with self._lock:
            current = self._profiles.get(name, dict(DEFAULT_PROFILE))
            values = payload.get("settings", {})
            if not isinstance(values, dict):
                raise ValueError("settings must be an object")
            merged = _merge(current, values)
            monitor, output = merged["monitor"], merged["output"]
            for section, keys in ((monitor, ("x", "y", "width", "height")), (output, ("width", "height"))):
                for key in keys:
                    if key not in section or not isinstance(section[key], (int, float)) or not math.isfinite(float(section[key])):
                        raise ValueError(f"Invalid profile dimension: {key}")
            if monitor["width"] <= 0 or monitor["height"] <= 0 or output["width"] <= 0 or output["height"] <= 0:
                raise ValueError("Monitor/output dimensions must be positive")
            scale = float(merged.get("scale", 1))
            density = float(merged.get("particle_density", 1))
            if not math.isfinite(scale) or not math.isfinite(density):
                raise ValueError("Scale and particle density must be finite numbers")
            merged["scale"] = max(0.25, min(scale, 4.0))
            merged["particle_density"] = max(0.0, min(density, 3.0))
            visualizer_scale = float(merged.get("visualizer_scale", 1.0))
            offset_x = float(merged.get("cursor_offset_x", 0.0))
            offset_y = float(merged.get("cursor_offset_y", 0.0))
            if not all(math.isfinite(v) for v in (visualizer_scale, offset_x, offset_y)):
                raise ValueError("Visualizer scale and cursor offsets must be finite numbers")
            merged["visualizer_scale"] = max(0.25, min(visualizer_scale, 4.0))
            merged["cursor_offset_x"] = max(-500.0, min(offset_x, 500.0))
            merged["cursor_offset_y"] = max(-500.0, min(offset_y, 500.0))
            target_fps = float(merged.get("target_fps", 60))
            if not math.isfinite(target_fps):
                raise ValueError("target_fps must be a finite number")
            merged["target_fps"] = int(max(15, min(target_fps, 240)))
            for field, low, high in (("ring_radius", 3, 120), ("ring_thickness", 1, 24)):
                value = float(merged.get(field, DEFAULT_PROFILE[field]))
                if not math.isfinite(value):
                    raise ValueError(f"{field} must be a finite number")
                merged[field] = max(low, min(value, high))
            color = str(merged.get("ring_color", "#8b5cf6"))
            if not re.fullmatch(r"#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{6})", color):
                raise ValueError("ring_color must be a hex color")
            merged["ring_color"] = color
            if merged.get("quality") not in ("battery", "balanced", "smooth", "unlimited"):
                raise ValueError("quality must be battery, balanced, smooth, or unlimited")
            self._profiles[name] = merged
            if payload.get("activate", True):
                self._active = name
            self.save()
            return {"profile_id": name, "settings": merged, "active": self._active}
