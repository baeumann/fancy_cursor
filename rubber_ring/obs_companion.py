"""Manage the optional OBS WebSocket companion process and its settings."""
from __future__ import annotations

import copy
import json
import os
from pathlib import Path
import subprocess
import sys
import threading
from typing import Any

OBS_COMPANION_PREFIX = "RubberRingOBSCompanion-"

DEFAULT_OBS_CONFIG: dict[str, Any] = {
    "host": "127.0.0.1",
    "port": 4455,
    "password": "",
    "event_hub": "http://127.0.0.1:8766",
    "source_id": "obs-companion",
    "duration": 5,
    "sounds": True,
    "mic_input": "",
    "auto_start": False,
    "enabled": {
        "stream_started": True,
        "stream_stopped": True,
        "recording_started": True,
        "recording_stopped": True,
        "scene_changed": True,
        "mic_muted": True,
        "mic_unmuted": True,
        "replay_saved": True,
        "stream_error": True,
    },
    "event_styles": {
        "stream_started": {"priority": "high", "duration": 8, "color": "#9b59ff", "sound": "success"},
        "stream_stopped": {"priority": "critical", "duration": 5, "color": "#777b8f", "sound": "notification"},
        "recording_started": {"priority": "normal", "duration": 5, "color": "#ef4444", "sound": "success"},
        "recording_stopped": {"priority": "high", "duration": 5, "color": "#22c55e", "sound": "success"},
        "scene_changed": {"priority": "low", "duration": 3, "color": "#38bdf8", "sound": None},
        "mic_muted": {"priority": "normal", "duration": 5, "color": "#ef4444", "sound": "warning"},
        "mic_unmuted": {"priority": "high", "duration": 4, "color": "#22c55e", "sound": "success"},
        "replay_saved": {"priority": "normal", "duration": 4, "color": "#f59e0b", "sound": "success"},
        "stream_error": {"priority": "critical", "duration": 10, "color": "#ef4444", "sound": "warning"},
    },
}


def normalize_obs_config(payload: dict[str, Any], current: dict[str, Any] | None = None) -> dict[str, Any]:
    """Validate settings accepted from the local control panel."""
    if not isinstance(payload, dict):
        raise ValueError("OBS settings must be a JSON object.")

    merged = copy.deepcopy(current or DEFAULT_OBS_CONFIG)
    merged.update({key: value for key, value in payload.items() if key in {
        "host", "port", "password", "duration", "sounds", "mic_input", "auto_start"
    }})

    host = str(merged.get("host", "127.0.0.1")).strip()
    if not host or len(host) > 255:
        raise ValueError("Enter a valid OBS WebSocket host.")
    try:
        port = int(merged.get("port", 4455))
    except (TypeError, ValueError) as exc:
        raise ValueError("OBS WebSocket port must be a number.") from exc
    if not 1 <= port <= 65535:
        raise ValueError("OBS WebSocket port must be between 1 and 65535.")

    try:
        duration = float(merged.get("duration", 5))
    except (TypeError, ValueError) as exc:
        raise ValueError("Notification duration must be a number.") from exc
    if not 0.5 <= duration <= 60:
        raise ValueError("Notification duration must be between 0.5 and 60 seconds.")

    password = str(merged.get("password", ""))
    if len(password) > 512:
        raise ValueError("OBS WebSocket password is too long.")

    result = copy.deepcopy(merged)
    result.update({
        "host": host,
        "port": port,
        "password": password,
        # The app only connects to its own loopback event hub. Do not let a
        # browser-panel request redirect event payloads to a remote endpoint.
        "event_hub": "http://127.0.0.1:8766",
        "source_id": "obs-companion",
        "duration": duration,
        "sounds": bool(merged.get("sounds", True)),
        "mic_input": str(merged.get("mic_input", "")).strip()[:128],
        "auto_start": bool(merged.get("auto_start", False)),
    })
    result["enabled"] = {
        **copy.deepcopy(DEFAULT_OBS_CONFIG["enabled"]),
        **(merged.get("enabled") if isinstance(merged.get("enabled"), dict) else {}),
    }
    result["event_styles"] = {
        **copy.deepcopy(DEFAULT_OBS_CONFIG["event_styles"]),
        **(merged.get("event_styles") if isinstance(merged.get("event_styles"), dict) else {}),
    }
    return result


class OBSCompanionManager:
    """Start/stop the packaged OBS companion and keep config in user data."""

    def __init__(self, config_path: str | Path, project_root: str | Path) -> None:
        self.config_path = Path(config_path)
        self.project_root = Path(project_root).resolve()
        self.log_path = self.config_path.with_name("obs_companion.log")
        self._process: subprocess.Popen | None = None
        self._lock = threading.RLock()
        self._last_error: str | None = None
        self.config_path.parent.mkdir(parents=True, exist_ok=True)
        if not self.config_path.exists():
            self.save_config({})

    def load_config(self) -> dict[str, Any]:
        try:
            raw = json.loads(self.config_path.read_text(encoding="utf-8"))
        except FileNotFoundError:
            raw = {}
        except (OSError, json.JSONDecodeError):
            raw = {}
        return normalize_obs_config(raw if isinstance(raw, dict) else {})

    def save_config(self, payload: dict[str, Any]) -> dict[str, Any]:
        with self._lock:
            current = self.load_config()
            # A blank password from the UI means keep the stored password.
            update = dict(payload)
            if "password" in update and not str(update.get("password", "")):
                update.pop("password")
            config = normalize_obs_config(update, current)
            self.config_path.parent.mkdir(parents=True, exist_ok=True)
            temporary = self.config_path.with_suffix(self.config_path.suffix + ".tmp")
            temporary.write_text(json.dumps(config, indent=2), encoding="utf-8")
            try:
                os.chmod(temporary, 0o600)
            except OSError:
                pass
            temporary.replace(self.config_path)
            return self.public_config(config)

    @staticmethod
    def public_config(config: dict[str, Any]) -> dict[str, Any]:
        visible = {key: config.get(key) for key in (
            "host", "port", "duration", "sounds", "mic_input", "auto_start"
        )}
        visible["password_set"] = bool(config.get("password"))
        return visible

    def _companion_executable(self) -> Path | None:
        executable_dir = Path(sys.executable).resolve().parent
        names = (["RubberRingOBSCompanion.exe"] if os.name == "nt" else
                 ["RubberRingOBSCompanion", "RubberRingOBSCompanion.bin"])
        search_dirs = (
            executable_dir,
            executable_dir / "obs-companion",
            self.project_root / "dist" / "obs-companion",
            self.project_root / "dist",
        )
        for directory in search_dirs:
            for name in names:
                candidate = directory / name
                if candidate.is_file():
                    return candidate
        # GitHub release artifacts include the platform suffix in the binary
        # filename; users can place the extracted file beside the main EXE or
        # in its obs-companion subfolder.
        for directory in search_dirs:
            if not directory.is_dir():
                continue
            matches = sorted(directory.glob(f"{OBS_COMPANION_PREFIX}*"))
            for candidate in matches:
                if not candidate.is_file():
                    continue
                if os.name == "nt" and candidate.suffix.lower() == ".exe":
                    return candidate
                if os.name != "nt" and candidate.suffix.lower() in ("", ".bin"):
                    return candidate
        return None

    def _command(self) -> list[str]:
        companion_exe = self._companion_executable()
        if companion_exe is not None:
            return [str(companion_exe), "--config", str(self.config_path), "--log-file", str(self.log_path)]

        executable_name = Path(sys.executable).stem.lower()
        is_python_runtime = executable_name.startswith(("python", "pypy"))
        source = self.project_root / "obs" / "companion.py"
        if is_python_runtime and source.is_file():
            return [sys.executable, str(source), "--config", str(self.config_path), "--log-file", str(self.log_path)]

        raise FileNotFoundError(
            "RubberRingOBSCompanion was not found. Build it with "
            "python build_rubber_ring.py --obs-companion and place it beside "
            "RubberRingFollower.exe or in the obs-companion folder."
        )

    def start(self) -> dict[str, Any]:
        with self._lock:
            if self._process is not None and self._process.poll() is None:
                return self.status()
            self._last_error = None
            self.config_path.parent.mkdir(parents=True, exist_ok=True)
            command = self._command()
            self.log_path.parent.mkdir(parents=True, exist_ok=True)
            creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" else 0
            with self.log_path.open("ab") as log_file:
                self._process = subprocess.Popen(
                    command,
                    cwd=str(self.project_root if self.project_root.is_dir() else Path(sys.executable).resolve().parent),
                    stdin=subprocess.DEVNULL,
                    stdout=log_file,
                    stderr=subprocess.STDOUT,
                    creationflags=creationflags,
                    close_fds=(os.name != "nt"),
                )
            # Give an immediately failing process a chance to report a useful error.
            try:
                exit_code = self._process.wait(timeout=0.15)
            except subprocess.TimeoutExpired:
                exit_code = None
            if exit_code is not None:
                self._process = None
                self._last_error = self._read_log_tail() or f"OBS Companion exited with code {exit_code}."
                raise RuntimeError(self._last_error)
            return self.status()

    def add_browser_source(self) -> str:
        """Use OBS WebSocket to add the transparent source to the current scene."""
        command = self._command() + ["--add-source"]
        creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" else 0
        try:
            result = subprocess.run(
                command,
                cwd=str(self.project_root if self.project_root.is_dir() else Path(sys.executable).resolve().parent),
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=20,
                creationflags=creationflags,
                check=False,
            )
        except subprocess.TimeoutExpired as exc:
            raise RuntimeError("OBS did not answer the Browser Source setup request within 20 seconds.") from exc
        if result.returncode != 0:
            details = (result.stdout or self._read_log_tail()).strip()
            raise RuntimeError(details or f"OBS Browser Source setup failed (exit code {result.returncode}).")
        return "Added or updated 'Rubber Ring Cursor' in the active OBS scene."

    def stop(self) -> dict[str, Any]:
        with self._lock:
            process = self._process
            if process is not None and process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=4)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=2)
            self._process = None
            return self.status()

    def _read_log_tail(self, limit: int = 1200) -> str:
        try:
            with self.log_path.open("rb") as handle:
                handle.seek(max(0, self.log_path.stat().st_size - limit))
                return handle.read().decode("utf-8", errors="replace").strip()
        except OSError:
            return ""

    def status(self, integration_status: str | None = None) -> dict[str, Any]:
        with self._lock:
            running = self._process is not None and self._process.poll() is None
            pid = self._process.pid if running and self._process is not None else None
            if not running and self._process is not None:
                code = self._process.poll()
                if code not in (None, 0) and not self._last_error:
                    self._last_error = self._read_log_tail() or f"OBS Companion exited with code {code}."
                self._process = None
            config = self.load_config()
            return {
                "running": bool(running),
                "pid": pid,
                "connection_status": integration_status or ("starting" if running else "stopped"),
                "last_error": self._last_error,
                "log_path": str(self.log_path),
                "config": self.public_config(config),
                "overlay_url": "http://127.0.0.1:8766/obs/",
                "dashboard_url": "http://127.0.0.1:8766/dashboard/",
            }

    def close(self) -> None:
        try:
            self.stop()
        except Exception:
            pass
