"""Add-on host for Rubber Ring Follower: the platform side of every add-on.

The base application is only a platform. It has no built-in list of integrations
and does not know their settings. An add-on reaches it in one of two ways:

* **Add-on folder.** An executable placed in ``addons/<id>/`` is discovered, can
  be started and stopped from the web panel, and registers its controls with the
  one-process token the base app passes to it.
* **HTTP connection.** Any program that is already running (started by hand, by
  another tool, from another language) calls ``POST /v1/addons/connect`` with its
  id and UI schema. It then long-polls ``GET /v1/addons/<id>/poll`` for settings
  changes and action requests. It needs no file in ``addons/``.

Either way the add-on contributes its own display name, controls and actions,
they appear in the web panel while it is connected, and they disappear when the
process exits or stops answering.
"""
from __future__ import annotations

import atexit
import copy
import hmac
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
import threading
import time
from typing import Any

ADDON_ID = re.compile(r"^[a-z0-9][a-z0-9-]{0,63}$")
SETTING_KEY = re.compile(r"^[a-z][a-z0-9_]{0,47}$")
ACTION_ID = re.compile(r"^[a-z0-9][a-z0-9-]{0,47}$")
HEARTBEAT_TIMEOUT_SECONDS = 12.0
CONNECTION_TIMEOUT_SECONDS = 20.0       # an HTTP-connected add-on must poll (or heartbeat) at least this often
API_VERSION = 1   # bumped only for changes that break existing add-ons; reported by /v1/health and on connect
POLL_WAIT_SECONDS = 10.0
MAX_LOG_BYTES = 64 * 1024
ACTION_TIMEOUT_SECONDS = 30.0
MAX_QUEUED_MESSAGES = 64
SETTING_TYPES = {"text", "password", "number", "checkbox", "select", "json", "list"}
COLUMN_TYPES = {"text", "number", "checkbox", "select", "time", "date"}
MAX_LIST_ROWS = 200
MAX_LIST_BYTES = 64 * 1024
_TIME = re.compile(r"^(?:[01]\d|2[0-3]):[0-5]\d$")
_DATE = re.compile(r"^\d{4}-\d{2}-\d{2}$")
DISCOVERABLE_EXTENSIONS = {".exe", ".bin", ".dll", ".so", ".dylib"}


class AddonConflict(Exception):
    """The add-on id is already in use by another live connection or process."""


class AddonDenied(PermissionError):
    """The user said no to this add-on id; it may not connect again until the decisions are reset."""


class AddonGone(Exception):
    """The add-on's HTTP connection was closed (disconnected, replaced or expired)."""


def _slug(value: str) -> str:
    value = re.sub(r"([a-z0-9])([A-Z])", r"\1-\2", value)
    value = re.sub(r"[^a-zA-Z0-9]+", "-", value).strip("-").lower()
    return value[:64] or "addon"


def _pretty_name(value: str) -> str:
    cleaned = re.sub(r"[-_]+", " ", value).strip()
    if cleaned.lower().endswith(" addon"):
        cleaned = cleaned[:-5].rstrip() + " Add-on"
    return cleaned.title().replace("Add-On", "Add-on") or "Add-on"


class _KillOnCloseJob:
    """Windows job object that kills every adopted process when Rubber Ring ends, however it ends.

    Elsewhere (or if Windows refuses) this does nothing; the add-ons then still stop through
    ``AddonHost.close()``, ``atexit`` and their own watchdog (the SDK exits when the base is gone).
    """

    def __init__(self) -> None:
        self.handle = None
        if os.name != "nt":
            return
        try:
            import ctypes
            from ctypes import wintypes

            class _Basic(ctypes.Structure):
                _fields_ = [("PerProcessUserTimeLimit", ctypes.c_int64), ("PerJobUserTimeLimit", ctypes.c_int64),
                            ("LimitFlags", wintypes.DWORD), ("MinimumWorkingSetSize", ctypes.c_size_t),
                            ("MaximumWorkingSetSize", ctypes.c_size_t), ("ActiveProcessLimit", wintypes.DWORD),
                            ("Affinity", ctypes.c_size_t), ("PriorityClass", wintypes.DWORD), ("SchedulingClass", wintypes.DWORD)]

            class _Io(ctypes.Structure):
                _fields_ = [(name, ctypes.c_uint64) for name in (
                    "ReadOperationCount", "WriteOperationCount", "OtherOperationCount",
                    "ReadTransferCount", "WriteTransferCount", "OtherTransferCount")]

            class _Extended(ctypes.Structure):
                _fields_ = [("BasicLimitInformation", _Basic), ("IoInfo", _Io), ("ProcessMemoryLimit", ctypes.c_size_t),
                            ("JobMemoryLimit", ctypes.c_size_t), ("PeakProcessMemoryUsed", ctypes.c_size_t),
                            ("PeakJobMemoryUsed", ctypes.c_size_t)]

            kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
            kernel32.CreateJobObjectW.restype = wintypes.HANDLE
            kernel32.CreateJobObjectW.argtypes = [wintypes.LPVOID, wintypes.LPCWSTR]
            kernel32.SetInformationJobObject.argtypes = [wintypes.HANDLE, ctypes.c_int, wintypes.LPVOID, wintypes.DWORD]
            kernel32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
            handle = kernel32.CreateJobObjectW(None, None)
            info = _Extended()
            info.BasicLimitInformation.LimitFlags = 0x2000          # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            if not handle or not kernel32.SetInformationJobObject(handle, 9, ctypes.byref(info), ctypes.sizeof(info)):
                return
            self._kernel32, self.handle = kernel32, handle
        except Exception:
            self.handle = None

    def adopt(self, process: "subprocess.Popen") -> None:
        if self.handle is None:
            return
        try:
            self._kernel32.AssignProcessToJobObject(self.handle, int(process._handle))  # type: ignore[attr-defined]
        except Exception:
            pass


class AddonHost:
    """Discover binaries from disk and host controls contributed at runtime."""

    def __init__(self, install_dir: str | Path, config_dir: str | Path, api_url: str,
                 manifest_path: str | Path | None = None, require_approval: bool = True):
        # manifest_path is accepted for backwards compatibility, but deliberately
        # ignored: discovery is based on files in addons/, never a built-in list.
        del manifest_path
        self.install_dir = Path(install_dir).resolve()
        self.source_dir = Path(__file__).resolve().parents[1]
        self.config_dir = Path(config_dir).resolve()
        self.api_url = api_url.rstrip("/")
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self.addons_dir = self.install_dir / "addons"
        try:
            self.addons_dir.mkdir(parents=True, exist_ok=True)
        except OSError:
            pass
        self._lock = threading.RLock()
        self._wake = threading.Condition(self._lock)
        # A program that connects over HTTP is shown in the panel only after the user allowed it once;
        # the decision is remembered per add-on id. Add-ons Rubber Ring itself launched are trusted.
        self.require_approval = bool(require_approval)
        self._approvals: dict[str, set[str]] = {"allowed": set(), "denied": set()}
        self._load_approvals()
        self._sessions: dict[str, dict[str, Any]] = {}      # live HTTP connections
        self._dismissed: dict[str, tuple[float, str, dict]] = {}  # token -> (when, 'disconnect' | 'shutdown') for connections that were ended on purpose
        self._job = _KillOnCloseJob()                       # Windows: launched add-ons die with this process, even after a crash
        atexit.register(self._terminate_children)
        self._processes: dict[str, subprocess.Popen] = {}
        self._last_errors: dict[str, str] = {}
        self._registration_tokens: dict[str, str] = {}
        self._last_heartbeat: dict[str, float] = {}
        self._addons: dict[str, dict[str, Any]] = {}
        self.refresh_discovery()

    def _search_roots(self) -> list[Path]:
        candidates = [
            self.install_dir / "addons",
            self.install_dir / "dist" / "addons",
            self.source_dir / "addons",
            self.source_dir / "dist" / "addons",
        ]
        roots: list[Path] = []
        seen: set[str] = set()
        for path in candidates:
            key = str(path.resolve())
            if key not in seen and path.is_dir():
                seen.add(key)
                roots.append(path.resolve())
        return roots

    @staticmethod
    def _id_for_file(root: Path, path: Path) -> str:
        try:
            relative_parent = path.parent.relative_to(root)
        except ValueError:
            relative_parent = Path()
        # Preferred package layout is addons/<plugin-id>/<program.exe>. Any
        # nested native dependencies stay grouped under that first folder. A
        # binary placed directly in addons/ uses its own filename as ID.
        identity = relative_parent.parts[0] if relative_parent.parts else path.stem
        return _slug(identity)

    def refresh_discovery(self) -> None:
        """Rescan the drop-in folders; removed files lose their UI and process."""
        discovered: dict[str, dict[str, Any]] = {}
        for root in self._search_roots():
            try:
                paths = sorted(path for path in root.rglob("*") if path.is_file()
                               and path.suffix.lower() in DISCOVERABLE_EXTENSIONS
                               and not any(part.startswith(".") for part in path.relative_to(root).parts))
            except OSError:
                continue
            for path in paths:
                addon_id = self._id_for_file(root, path)
                entry = discovered.setdefault(addon_id, {
                    "id": addon_id,
                    "name": _pretty_name(addon_id),
                    "description": "",
                    "settings": [],
                    "actions": [],
                    "schema_revision": 0,
                    "registered": False,
                    "connection": None,
                    "files": [],
                    "executable": None,
                    "native_modules": [],
                    "root": str(root),
                })
                relative = str(path.relative_to(root)).replace("\\", "/")
                entry["files"].append(relative)
                suffix = path.suffix.lower()
                if suffix in {".dll", ".so", ".dylib"}:
                    entry["native_modules"].append(str(path.resolve()))
                elif self._is_runnable_binary(path):
                    # If a package has multiple executables, prefer the one whose
                    # filename matches its package directory; otherwise stable sort.
                    current = entry.get("executable")
                    if current is None or path.stem.lower() == addon_id:
                        entry["executable"] = str(path.resolve())

        with self._lock:
            removed = {addon_id for addon_id in self._addons if addon_id not in discovered and addon_id not in self._sessions}
            for addon_id in removed:
                process = self._processes.pop(addon_id, None)
                if process is not None and process.poll() is None:
                    try:
                        process.terminate()
                        process.wait(timeout=2)
                    except Exception:
                        try:
                            process.kill()
                        except Exception:
                            pass
                self._deactivate_runtime(addon_id)
                self._addons.pop(addon_id, None)
                self._registration_tokens.pop(addon_id, None)
                self._last_errors.pop(addon_id, None)
            for addon_id, fresh in discovered.items():
                current = self._addons.get(addon_id)
                if current is None:
                    self._addons[addon_id] = fresh
                    continue
                # Preserve only the live schema/liveness fields from the current
                # entry. File identity is always refreshed from disk.
                for key in ("name", "description", "settings", "actions", "schema_revision", "registered", "connection"):
                    if key in current:
                        fresh[key] = copy.deepcopy(current[key])
                self._addons[addon_id] = fresh
            self._expire_stale_registrations()

    @staticmethod
    def _is_runnable_binary(path: Path) -> bool:
        suffix = path.suffix.lower()
        if os.name == "nt":
            return suffix == ".exe"
        return suffix == ".bin" and os.access(path, os.X_OK)

    @staticmethod
    def _sanitize_columns(raw_columns: Any) -> list[dict[str, Any]]:
        """Columns of a ``list`` setting: an editable table whose rows are plain objects."""
        if not isinstance(raw_columns, list) or not raw_columns or len(raw_columns) > 12:
            return []
        columns: list[dict[str, Any]] = []
        seen: set[str] = set()
        for raw in raw_columns:
            if not isinstance(raw, dict):
                return []
            key, kind = str(raw.get("key", "")), str(raw.get("type", "text"))
            if not SETTING_KEY.fullmatch(key) or key in seen or kind not in COLUMN_TYPES:
                return []
            column: dict[str, Any] = {"key": key, "label": str(raw.get("label", key))[:60], "type": kind}
            if kind == "select":
                options = [{"value": str(o["value"])[:100], "label": str(o.get("label", o["value"]))[:100]}
                           for o in raw.get("options", []) if isinstance(o, dict) and "value" in o][:50]
                if not options:
                    return []
                column["options"] = options
            for prop in ("min", "max", "step", "max_length", "default", "placeholder"):
                if prop in raw and isinstance(raw[prop], (str, int, float, bool)):
                    column[prop] = raw[prop]
            seen.add(key)
            columns.append(column)
        return columns

    @staticmethod
    def _coerce_row(row: Any, columns: list[dict[str, Any]], number: int) -> dict[str, Any]:
        if not isinstance(row, dict):
            raise ValueError(f"Row {number} must be an object.")
        clean: dict[str, Any] = {}
        for column in columns:
            key, kind = column["key"], column["type"]
            value = row.get(key, column.get("default", False if kind == "checkbox" else ""))
            label = f"{column.get('label', key)} (row {number})"
            if kind == "time":
                value = str(value).strip()
                if value and not _TIME.fullmatch(value):
                    raise ValueError(f"{label} must look like 14:30.")
            elif kind == "date":
                value = str(value).strip()
                if value and not _DATE.fullmatch(value):
                    raise ValueError(f"{label} must be a date like 2026-12-31.")
            elif value == "" and kind == "number":
                value = column.get("default", 0)
            else:
                value = AddonHost._coerce_setting(value, {**column, "label": label})
            clean[key] = value
        return clean

    @staticmethod
    def _sanitize_ui_schema(manifest: dict[str, Any]) -> dict[str, Any]:
        if not isinstance(manifest, dict):
            raise ValueError("Add-on registration must contain a manifest object.")
        name = str(manifest.get("name", "")).strip()[:100]
        description = str(manifest.get("description", "")).strip()[:500]
        raw_settings = manifest.get("settings", [])
        raw_actions = manifest.get("actions", [])
        if not isinstance(raw_settings, list) or len(raw_settings) > 64:
            raise ValueError("Add-on settings must be a list of at most 64 controls.")
        if not isinstance(raw_actions, list) or len(raw_actions) > 32:
            raise ValueError("Add-on actions must be a list of at most 32 actions.")

        settings: list[dict[str, Any]] = []
        seen_keys: set[str] = set()
        allowed_field_props = {"key", "label", "type", "default", "min", "max", "step", "max_length", "secret", "wide", "options", "placeholder", "description", "columns", "max_rows"}
        for raw in raw_settings:
            if not isinstance(raw, dict):
                continue
            key = str(raw.get("key", ""))
            kind = str(raw.get("type", "text"))
            if not SETTING_KEY.fullmatch(key) or key in seen_keys or kind not in SETTING_TYPES:
                continue
            item = {k: copy.deepcopy(v) for k, v in raw.items() if k in allowed_field_props}
            item["key"] = key
            item["label"] = str(raw.get("label", key))[:100]
            item["type"] = kind
            if kind == "select":
                options = raw.get("options", [])
                if not isinstance(options, list) or not options or len(options) > 50:
                    continue
                clean_options = []
                for option in options:
                    if isinstance(option, dict) and "value" in option:
                        clean_options.append({"value": str(option["value"])[:100], "label": str(option.get("label", option["value"]))[:100]})
                if not clean_options:
                    continue
                item["options"] = clean_options
            if kind == "list":
                columns = AddonHost._sanitize_columns(raw.get("columns"))
                if not columns:
                    continue
                item["columns"] = columns
                try:
                    item["max_rows"] = max(1, min(int(raw.get("max_rows", 100)), MAX_LIST_ROWS))
                except (TypeError, ValueError):
                    item["max_rows"] = 100
                if not isinstance(item.get("default"), list):
                    item["default"] = []
            if kind == "number":
                try:
                    minimum = float(raw.get("min", -1e12))
                    maximum = float(raw.get("max", 1e12))
                    if minimum > maximum:
                        continue
                except (TypeError, ValueError):
                    continue
            if kind == "password":
                item["secret"] = bool(raw.get("secret", True))
            else:
                item.pop("secret", None)
            seen_keys.add(key)
            settings.append(item)

        actions: list[dict[str, Any]] = []
        seen_actions: set[str] = set()
        for raw in raw_actions:
            if not isinstance(raw, dict):
                continue
            action_id = str(raw.get("id", ""))
            args = raw.get("args", [])
            if not ACTION_ID.fullmatch(action_id) or action_id in seen_actions:
                continue
            if not isinstance(args, list) or len(args) > 16 or not all(isinstance(arg, str) and len(arg) <= 256 for arg in args):
                continue
            seen_actions.add(action_id)
            actions.append({"id": action_id, "label": str(raw.get("label", action_id))[:100],
                            "description": str(raw.get("description", ""))[:300], "args": list(args)})
        return {"name": name or "Add-on", "description": description, "settings": settings, "actions": actions}

    def register_runtime(self, addon_id: str, token: str, manifest: dict[str, Any]) -> dict[str, Any]:
        """Expose UI only after a discovered add-on registers itself."""
        with self._lock:
            descriptor = self._descriptor(addon_id)
            expected = self._registration_tokens.get(addon_id, "")
            if not expected or not token or not hmac.compare_digest(expected, token):
                raise PermissionError("Add-on registration token is invalid or expired. Launch the add-on from the Add-ons page.")
            schema = self._sanitize_ui_schema(manifest)
            descriptor.update(schema)
            descriptor["schema_revision"] = int(descriptor.get("schema_revision", 0) or 0) + 1
            descriptor["registered"] = True
            descriptor["connection"] = "process"
            self._last_heartbeat[addon_id] = time.monotonic()
            config = self._read_config(addon_id)
            changed = False
            for field in descriptor["settings"]:
                key = field["key"]
                if key not in config:
                    config[key] = copy.deepcopy(field.get("default"))
                    changed = True
            if changed:
                self._write_config(addon_id, config)
            return {"registered": True, "addon_id": addon_id, "schema_revision": descriptor["schema_revision"]}

    def heartbeat(self, addon_id: str, token: str) -> dict[str, Any]:
        with self._lock:
            self._descriptor(addon_id)
            expected = self._registration_tokens.get(addon_id, "")
            if not expected or not token or not hmac.compare_digest(expected, token):
                raise PermissionError("Add-on heartbeat token is invalid or expired.")
            if not self._addons[addon_id].get("registered"):
                raise PermissionError("Add-on has not registered its controls.")
            self._last_heartbeat[addon_id] = time.monotonic()
            return {"ok": True, "addon_id": addon_id}

    # -- HTTP connections ---------------------------------------------------

    def connect_external(self, addon_id: str, manifest: dict[str, Any], current_token: str = "") -> dict[str, Any]:
        """Let a program that is already running connect itself over HTTP.

        The reply carries the session token; every later call (poll, heartbeat,
        result, disconnect) presents it. While a connection is alive nobody else
        can take its id unless they hold that token, so a second program cannot
        silently replace a running add-on; a restarted add-on is allowed again as
        soon as the old connection has timed out.
        """
        addon_id = str(addon_id or "").strip()
        if not ADDON_ID.fullmatch(addon_id):
            raise ValueError("The add-on id must be 1-64 characters: lowercase letters, digits and '-', starting with a letter or digit.")
        schema = self._sanitize_ui_schema(manifest)
        with self._lock:
            self._expire_stale_registrations()
            process = self._processes.get(addon_id)
            if process is not None and process.poll() is None:
                raise AddonConflict(f"'{addon_id}' is running as a process started by Rubber Ring; stop it first.")
            live = self._addons.get(addon_id)
            if live is not None and live.get("registered"):
                expected = self._registration_tokens.get(addon_id, "")
                if not (expected and current_token and hmac.compare_digest(expected, current_token)):
                    raise AddonConflict(f"'{addon_id}' is already connected. Disconnect it first, or pass its current token.")
            if self.require_approval and addon_id in self._approvals["denied"]:
                raise AddonDenied(f"'{addon_id}' was denied in the Rubber Ring panel. Use \"Forget add-on decisions\" there to ask again.")
            approved = (not self.require_approval) or addon_id in self._approvals["allowed"]
            self._close_session(addon_id)
            descriptor = self._addons.get(addon_id)
            if descriptor is None:
                descriptor = self._addons[addon_id] = {
                    "id": addon_id, "name": schema["name"], "description": "", "settings": [], "actions": [],
                    "schema_revision": 0, "registered": False, "connection": None, "files": [],
                    "executable": None, "native_modules": [], "root": "",
                }
            descriptor.update(schema)
            descriptor["schema_revision"] = int(descriptor.get("schema_revision", 0) or 0) + 1
            descriptor["registered"] = True
            descriptor["connection"] = "http"
            token = secrets.token_urlsafe(32)
            self._registration_tokens[addon_id] = token
            self._last_heartbeat[addon_id] = time.monotonic()
            self._last_errors.pop(addon_id, None)
            self._sessions[addon_id] = {"token": token, "queue": [], "pending": {}, "closed": False, "approved": approved}
            config: dict[str, Any] = {}
            if approved:
                config = self._apply_defaults(addon_id, descriptor)
            return {"connected": True, "addon_id": addon_id, "token": token, "api_version": API_VERSION,
                    "approval": "approved" if approved else "pending",
                    "schema_revision": descriptor["schema_revision"],
                    "config": config, "config_path": str(self._config_path(addon_id)),
                    "poll_url": f"{self.api_url}/v1/addons/{addon_id}/poll",
                    "poll_wait_seconds": POLL_WAIT_SECONDS, "timeout_seconds": CONNECTION_TIMEOUT_SECONDS}

    def _apply_defaults(self, addon_id: str, descriptor: dict[str, Any]) -> dict[str, Any]:
        config = self._read_config(addon_id)
        changed = False
        for field in descriptor["settings"]:
            if field["key"] not in config:
                config[field["key"]] = copy.deepcopy(field.get("default"))
                changed = True
        if changed:
            self._write_config(addon_id, config)
        return config

    def _is_approved(self, addon_id: str) -> bool:
        session = self._sessions.get(addon_id)
        return session is None or bool(session.get("approved", True))

    # -- approvals ------------------------------------------------------------

    def _approvals_path(self) -> Path:
        return self.config_dir / "_approvals.json"   # ids cannot start with "_", so no add-on can collide with it

    def _load_approvals(self) -> None:
        try:
            stored = json.loads(self._approvals_path().read_text(encoding="utf-8"))
            for key in ("allowed", "denied"):
                self._approvals[key] = {str(item) for item in stored.get(key, []) if isinstance(item, str) and ADDON_ID.fullmatch(item)}
        except (OSError, ValueError, AttributeError):
            pass

    def _save_approvals(self) -> None:
        temporary = self._approvals_path().with_suffix(".json.tmp")
        temporary.write_text(json.dumps({key: sorted(value) for key, value in self._approvals.items()}, indent=2), encoding="utf-8")
        temporary.replace(self._approvals_path())

    def decide(self, addon_id: str, allow: bool) -> dict[str, Any]:
        """The user allows or denies a program that connected over HTTP (the decision is remembered)."""
        addon_id = str(addon_id or "").strip()
        if not ADDON_ID.fullmatch(addon_id):
            raise ValueError("Unknown add-on id.")
        with self._lock:
            self._approvals["allowed" if allow else "denied"].add(addon_id)
            self._approvals["denied" if allow else "allowed"].discard(addon_id)
            self._save_approvals()
            session = self._sessions.get(addon_id)
            if allow and session is not None and not session.get("approved", True):
                session["approved"] = True
                config = self._apply_defaults(addon_id, self._addons[addon_id])
                session["queue"].append({"type": "approved", "config": config})
                self._wake.notify_all()
            elif not allow and session is not None:
                self._close_session(addon_id, notify=True, kind="denied")
                self._deactivate_runtime(addon_id)
            return {"addon_id": addon_id, "allowed": bool(allow)}

    def reset_approvals(self) -> dict[str, Any]:
        """Forget every decision: programs ask again the next time they connect."""
        with self._lock:
            self._approvals = {"allowed": set(), "denied": set()}
            self._save_approvals()
            return {"allowed": [], "denied": []}

    def _session(self, addon_id: str, token: str) -> dict[str, Any]:
        session = self._sessions.get(addon_id)
        if session is None or session.get("closed"):
            raise AddonGone(f"'{addon_id}' is not connected.")
        if not token or not hmac.compare_digest(session["token"], token):
            raise PermissionError("The add-on connection token is invalid.")
        return session

    def poll(self, addon_id: str, token: str, wait: float = POLL_WAIT_SECONDS) -> dict[str, Any]:
        """Long-poll: hand over queued settings/action messages, or an empty list after ``wait`` seconds."""
        wait = max(0.0, min(float(wait), POLL_WAIT_SECONDS))
        deadline = time.monotonic() + wait
        with self._wake:
            if addon_id not in self._sessions and token and token in self._dismissed:
                _, kind, ended = self._dismissed[token]
                ended["queue"] = []                       # delivered
                self._wake.notify_all()
                return {"messages": [{"type": kind}], "schema_revision": 0}
            session = self._session(addon_id, token)
            self._last_heartbeat[addon_id] = time.monotonic()
            while not session["queue"] and not session["closed"]:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    break
                self._wake.wait(remaining)
            self._last_heartbeat[addon_id] = time.monotonic()
            messages, session["queue"] = session["queue"], []
            self._wake.notify_all()
            if session["closed"] and not messages:
                raise AddonGone(f"'{addon_id}' was disconnected.")
            return {"messages": messages, "schema_revision": self._addons.get(addon_id, {}).get("schema_revision", 0)}

    def post_result(self, addon_id: str, token: str, request_id: str, ok: bool, output: str) -> dict[str, Any]:
        with self._lock:
            session = self._session(addon_id, token)
            pending = session["pending"].pop(str(request_id), None)
            if pending is None:
                raise ValueError("Unknown or expired request id.")
            pending["result"] = {"ok": bool(ok), "output": str(output or "")[:4000]}
            pending["event"].set()
            return {"accepted": True}

    def disconnect_external(self, addon_id: str, token: str) -> dict[str, Any]:
        with self._lock:
            self._session(addon_id, token)
            self._close_session(addon_id)
            self._deactivate_runtime(addon_id)
            return {"disconnected": True}

    def get_config(self, addon_id: str, token: str) -> dict[str, Any]:
        """The add-on's own, unredacted settings (secrets included) for the add-on itself."""
        with self._lock:
            self._session(addon_id, token)
            if not self._is_approved(addon_id):
                return {}                                   # nothing is shared before the user allowed the add-on
            return self._defaults(addon_id, self._descriptor(addon_id))

    def _push_config(self, addon_id: str) -> bool:
        session = self._sessions.get(addon_id)
        if session is None or session.get("closed") or not session.get("approved", True):
            return False
        session["queue"] = [m for m in session["queue"] if m.get("type") != "config"][-MAX_QUEUED_MESSAGES:]
        session["queue"].append({"type": "config", "config": self._defaults(addon_id, self._addons[addon_id])})
        self._wake.notify_all()
        return True

    def _run_http_action(self, addon_id: str, action: dict[str, Any]) -> dict[str, Any]:
        with self._lock:
            session = self._sessions.get(addon_id)
            if session is None or session.get("closed"):
                raise RuntimeError("The add-on is not connected.")
            if len(session["queue"]) >= MAX_QUEUED_MESSAGES:
                raise RuntimeError("The add-on is not picking up requests.")
            request_id = secrets.token_hex(8)
            pending = {"event": threading.Event(), "result": None}
            session["pending"][request_id] = pending
            session["queue"].append({"type": "action", "request_id": request_id, "action": action["id"], "args": list(action.get("args", []))})
            self._wake.notify_all()
        if not pending["event"].wait(ACTION_TIMEOUT_SECONDS):
            with self._lock:
                session["pending"].pop(request_id, None)
            raise TimeoutError(f"The add-on did not answer '{action['id']}' within {ACTION_TIMEOUT_SECONDS:.0f} seconds.")
        result = pending["result"] or {"ok": False, "output": "No answer."}
        if not result["ok"]:
            self._last_errors[addon_id] = result["output"] or "Action failed."
            raise RuntimeError(result["output"] or "Action failed.")
        return {"ok": True, "output": result["output"],
                "message": action.get("description") or action.get("label") or "Action completed."}

    def _close_session(self, addon_id: str, notify: bool = False, kind: str = "disconnect") -> None:
        session = self._sessions.pop(addon_id, None)
        if session is None:
            return
        session["closed"] = True
        if notify:
            # The add-on may be between two polls: remember the token so its next poll still hears "disconnect"
            # (instead of treating the missing session as a restart and reconnecting).
            now = time.monotonic()
            self._dismissed = {t: v for t, v in self._dismissed.items() if now - v[0] < 120}
            self._dismissed[session["token"]] = (now, kind, session)
            session["queue"].append({"type": kind})
        for pending in session["pending"].values():
            pending["result"] = {"ok": False, "output": "The add-on disconnected before it answered."}
            pending["event"].set()
        session["pending"].clear()
        self._wake.notify_all()

    def _deactivate_runtime(self, addon_id: str) -> None:
        descriptor = self._addons.get(addon_id)
        if descriptor is None:
            return
        self._close_session(addon_id)
        if not descriptor.get("files"):                   # connected over HTTP only: nothing on disk to show
            self._addons.pop(addon_id, None)
            self._last_heartbeat.pop(addon_id, None)
            self._registration_tokens.pop(addon_id, None)
            return
        descriptor.update({"name": _pretty_name(addon_id), "description": "", "settings": [], "actions": [], "registered": False, "connection": None})
        descriptor["schema_revision"] = int(descriptor.get("schema_revision", 0) or 0) + 1
        self._last_heartbeat.pop(addon_id, None)
        self._registration_tokens.pop(addon_id, None)

    def _expire_stale_registrations(self) -> None:
        now = time.monotonic()
        for addon_id, heartbeat in list(self._last_heartbeat.items()):
            limit = CONNECTION_TIMEOUT_SECONDS if addon_id in self._sessions else HEARTBEAT_TIMEOUT_SECONDS
            if now - heartbeat > limit:
                self._deactivate_runtime(addon_id)

    def _descriptor(self, addon_id: str) -> dict[str, Any]:
        try:
            return self._addons[addon_id]
        except KeyError as exc:
            raise ValueError(f"Unknown add-on binary: {addon_id}") from exc

    def _config_path(self, addon_id: str) -> Path:
        return self.config_dir / f"{addon_id}.json"

    def _log_path(self, addon_id: str) -> Path:
        return self.config_dir / "logs" / f"{addon_id}.log"

    def _read_config(self, addon_id: str) -> dict[str, Any]:
        """Read the add-on's persisted settings without assuming a live schema."""
        try:
            stored = json.loads(self._config_path(addon_id).read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            return {}
        return stored if isinstance(stored, dict) else {}

    def _defaults(self, addon_id: str, descriptor: dict[str, Any]) -> dict[str, Any]:
        # Defaults come from the currently connected add-on; persisted values
        # survive restarts and are applied when the add-on registers again.
        config: dict[str, Any] = {}
        for field in descriptor.get("settings", []):
            config[str(field["key"])] = copy.deepcopy(field.get("default"))
        config.update(self._read_config(addon_id))
        return config

    def _write_config(self, addon_id: str, config: dict[str, Any]) -> None:
        path = self._config_path(addon_id)
        path.parent.mkdir(parents=True, exist_ok=True)
        temporary = path.with_suffix(".json.tmp")
        temporary.write_text(json.dumps(config, indent=2, ensure_ascii=False), encoding="utf-8")
        try:
            os.chmod(temporary, 0o600)
        except OSError:
            pass
        temporary.replace(path)

    @staticmethod
    def _coerce_setting(value: Any, field: dict[str, Any]) -> Any:
        kind = str(field.get("type", "text"))
        label = field.get("label", field.get("key"))
        if kind == "checkbox":
            if isinstance(value, bool): return value
            if isinstance(value, str) and value.strip().lower() in {"true", "1", "yes", "on"}: return True
            if isinstance(value, str) and value.strip().lower() in {"false", "0", "no", "off", ""}: return False
            raise ValueError(f"{label} must be true or false.")
        if kind == "number":
            try: number = float(value)
            except (TypeError, ValueError) as exc: raise ValueError(f"{label} must be a number.") from exc
            minimum = float(field.get("min", -1e12)); maximum = float(field.get("max", 1e12))
            if not minimum <= number <= maximum: raise ValueError(f"{label} must be between {minimum:g} and {maximum:g}.")
            return int(number) if number.is_integer() and float(field.get("step", 1)) == 1 else number
        if kind == "select":
            allowed = [str(option.get("value")) for option in field.get("options", []) if isinstance(option, dict)]
            value = str(value)
            if value not in allowed: raise ValueError(f"Invalid option for {label}.")
            return value
        if kind == "json":
            if isinstance(value, str):
                if len(value.encode("utf-8")) > 16 * 1024: raise ValueError(f"{label} is too large.")
                try: parsed = json.loads(value or "{}")
                except json.JSONDecodeError as exc: raise ValueError(f"{label} must contain valid JSON.") from exc
            else: parsed = value
            if not isinstance(parsed, dict): raise ValueError(f"{label} must be a JSON object.")
            if len(json.dumps(parsed, ensure_ascii=False).encode("utf-8")) > 16 * 1024: raise ValueError(f"{label} is too large.")
            return parsed
        if kind == "list":
            rows = value
            if isinstance(value, str):
                try: rows = json.loads(value or "[]")
                except json.JSONDecodeError as exc: raise ValueError(f"{label} must contain a valid list.") from exc
            if not isinstance(rows, list): raise ValueError(f"{label} must be a list.")
            if len(rows) > int(field.get("max_rows", 100)): raise ValueError(f"{label} may have at most {field.get('max_rows', 100)} rows.")
            clean = [AddonHost._coerce_row(row, field.get("columns", []), index + 1) for index, row in enumerate(rows)]
            if len(json.dumps(clean, ensure_ascii=False).encode("utf-8")) > MAX_LIST_BYTES: raise ValueError(f"{label} is too large.")
            return clean
        text = str(value)
        limit = max(1, min(int(field.get("max_length", 512)), 2048))
        if len(text) > limit: raise ValueError(f"{label} is too long.")
        return text

    def save_config(self, addon_id: str, payload: dict[str, Any]) -> dict[str, Any]:
        if not isinstance(payload, dict):
            raise ValueError("Add-on settings must be an object.")
        descriptor = self._descriptor(addon_id)
        with self._lock:
            if not self._is_approved(addon_id):
                raise PermissionError("Allow this add-on first.")
            config = self._defaults(addon_id, descriptor)
            fields = {str(f["key"]): f for f in descriptor.get("settings", []) if isinstance(f, dict) and f.get("key")}
            values = payload.get("settings", payload)
            if not isinstance(values, dict):
                raise ValueError("settings must be an object")
            settings_changed = False
            for key, value in values.items():
                field = fields.get(str(key))
                if field is None:
                    continue
                if field.get("secret") and not str(value):
                    continue
                normalized = self._coerce_setting(value, field)
                if config.get(str(key)) != normalized:
                    settings_changed = True
                config[str(key)] = normalized
            self._write_config(addon_id, config)
            process = self._processes.get(addon_id)
            running = process is not None and process.poll() is None
            restarted = bool(running and settings_changed)
            if restarted:
                self.stop(addon_id)
                self.start(addon_id)
            pushed = bool(settings_changed and self._push_config(addon_id))
            public = self.public_config(addon_id, config)
            if restarted:
                public["_restarted_to_apply"] = True
            if pushed:
                public["_sent_to_addon"] = True
            return public

    def public_config(self, addon_id: str, config: dict[str, Any] | None = None) -> dict[str, Any]:
        descriptor = self._descriptor(addon_id)
        if config is None:
            config = self._defaults(addon_id, descriptor)
        result = copy.deepcopy(config)
        secret_keys = {str(field.get("key")) for field in descriptor.get("settings", []) if field.get("secret")}
        secret_keys.update(key for key in config if any(marker in str(key).lower() for marker in ("password", "token", "secret", "api_key", "client_secret")))
        for key in secret_keys:
            if key in config:
                result[key] = ""
                result[f"{key}_set"] = bool(config.get(key))
        return result

    def _process_status(self, addon_id: str) -> dict[str, Any]:
        process = self._processes.get(addon_id)
        running = process is not None and process.poll() is None
        if process is not None and not running:
            code = process.poll()
            self._processes.pop(addon_id, None)
            if code not in (0, None) and addon_id not in self._last_errors:
                self._last_errors[addon_id] = self._tail(self._log_path(addon_id)) or f"Process exited with code {code}."
            self._deactivate_runtime(addon_id)
        return {"running": running, "pid": process.pid if running and process is not None else None,
                "last_error": self._last_errors.get(addon_id)}

    def read_log(self, addon_id: str, lines: int = 200) -> dict[str, Any]:
        """The last ``lines`` lines (at most 64 KiB) of an add-on's log file, for the panel's log viewer."""
        if not ADDON_ID.fullmatch(addon_id or ""):
            raise KeyError(addon_id)
        lines = max(1, min(1000, int(lines)))
        path = self._log_path(addon_id)
        with self._lock:
            known = addon_id in self._addons or addon_id in self._sessions
        if not known and not path.exists():
            raise KeyError(addon_id)
        try:
            size = path.stat().st_size
            with path.open("rb") as handle:
                handle.seek(max(0, size - MAX_LOG_BYTES))
                raw = handle.read()
        except OSError:
            return {"addon_id": addon_id, "available": False, "text": "",
                    "note": "This add-on has no log file here. Add-ons that connect over HTTP keep their own logs."}
        text = raw.decode("utf-8", errors="replace")
        if size > MAX_LOG_BYTES:
            text = text.split("\n", 1)[-1]                  # the first line is probably cut in half
        text = "\n".join(text.splitlines()[-lines:])
        return {"addon_id": addon_id, "available": True, "text": text, "size": size,
                "truncated": size > MAX_LOG_BYTES or len(raw.splitlines()) > lines}

    @staticmethod
    def _tail(path: Path, limit: int = 1800) -> str:
        try:
            with path.open("rb") as handle:
                handle.seek(max(0, path.stat().st_size - limit))
                return handle.read().decode("utf-8", errors="replace").strip()
        except OSError:
            return ""

    def _command(self, addon_id: str, extra_args: list[str] | None = None) -> tuple[list[str], dict[str, str], Path]:
        descriptor = self._descriptor(addon_id)
        executable = descriptor.get("executable")
        if not executable:
            if descriptor.get("native_modules"):
                raise RuntimeError("This add-on package contains only native DLL/SO modules; it needs a compatible executable host to run.")
            raise FileNotFoundError(f"No runnable executable was found for {addon_id}.")
        executable_path = Path(str(executable)).resolve()
        config_path = self._config_path(addon_id)
        log_path = self._log_path(addon_id)
        command = [str(executable_path), "--api-url", self.api_url, "--config", str(config_path), "--log-file", str(log_path)]
        if extra_args:
            command.extend(extra_args)
        token = self._registration_tokens.setdefault(addon_id, secrets.token_urlsafe(32))
        env = os.environ.copy()
        env.update({
            "RUBBER_RING_BASE_URL": self.api_url,
            "RUBBER_RING_ADDON_ID": addon_id,
            "RUBBER_RING_ADDON_CONFIG": str(config_path),
            "RUBBER_RING_ADDON_REGISTRATION_TOKEN": token,
            "RUBBER_RING_ADDON_REGISTER_URL": self.api_url + "/v1/addons/register",
            "RUBBER_RING_PARENT_PID": str(os.getpid()),
        })
        return command, env, executable_path.parent

    def list_addons(self, integrations: dict[str, Any] | None = None) -> dict[str, Any]:
        # The filesystem is the only catalogue. No manifest or built-in list is read.
        self.refresh_discovery()
        integrations = integrations or {}
        items = []
        with self._lock:
            self._expire_stale_registrations()
            for addon_id, descriptor in self._addons.items():
                process = self._process_status(addon_id)
                registered = bool(descriptor.get("registered")) and addon_id in self._last_heartbeat
                over_http = addon_id in self._sessions
                waiting = over_http and not self._is_approved(addon_id)
                if waiting:
                    registered = False                      # its controls stay hidden until the user allows it
                integration = integrations.get(addon_id, {}) if isinstance(integrations, dict) else {}
                executable = descriptor.get("executable")
                files = list(descriptor.get("files", []))
                items.append({
                    "id": addon_id,
                    "name": descriptor.get("name") if (registered or waiting) else _pretty_name(addon_id),
                    "approval": "pending" if waiting else None,
                    "description": descriptor.get("description", "") if registered else "",
                    "file_label": ", ".join(files),
                    "files": files,
                    "settings": copy.deepcopy(descriptor.get("settings", [])) if registered else [],
                    "actions": copy.deepcopy(descriptor.get("actions", [])) if registered else [],
                    "schema_revision": int(descriptor.get("schema_revision", 0) or 0),
                    "registered": registered,
                    "config": self.public_config(addon_id),
                    "running": process["running"] or over_http,
                    "connection": descriptor.get("connection") if (registered or waiting) else None,
                    "pid": process["pid"],
                    "last_error": process["last_error"],
                    "integration_status": integration.get("status") if registered and isinstance(integration, dict) else None,
                    "launchable": bool(executable) and not over_http,
                    "origin": "folder" if files else "connection",
                    "native_modules": [Path(item).name for item in descriptor.get("native_modules", [])],
                })
        return {"addons": items, "folder": str(self.addons_dir)}

    def start(self, addon_id: str) -> dict[str, Any]:
        descriptor = self._descriptor(addon_id)
        with self._lock:
            if addon_id in self._sessions:
                raise RuntimeError("This add-on is already connected over HTTP; it manages its own process.")
            current = self._process_status(addon_id)
            if current["running"]:
                return current
            if not descriptor.get("executable"):
                raise RuntimeError("No executable is present in this add-on folder. Add a runnable .exe/.bin alongside any native DLL files.")
            self._last_errors.pop(addon_id, None)
            self._registration_tokens[addon_id] = secrets.token_urlsafe(32)
            command, env, working_dir = self._command(addon_id)
            log_path = self._log_path(addon_id)
            log_path.parent.mkdir(parents=True, exist_ok=True)
            flags = getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" else 0
            with log_path.open("ab") as stream:
                process = subprocess.Popen(command, cwd=str(working_dir), env=env, stdin=subprocess.DEVNULL,
                    stdout=stream, stderr=subprocess.STDOUT, creationflags=flags,
                    close_fds=(os.name != "nt"))
            self._job.adopt(process)
            self._processes[addon_id] = process
            time.sleep(0.1)
            status = self._process_status(addon_id)
            if not status["running"]:
                raise RuntimeError(status["last_error"] or f"{addon_id} exited immediately. Check its add-on log.")
            return status

    def stop(self, addon_id: str) -> dict[str, Any]:
        self._descriptor(addon_id)
        with self._lock:
            if addon_id in self._sessions:                 # an HTTP connection is disconnected, not killed
                self._close_session(addon_id, notify=True)
                self._deactivate_runtime(addon_id)
                return {"running": False, "pid": None, "last_error": None}
            process = self._processes.get(addon_id)
            if process is not None and process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=4)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=2)
            self._processes.pop(addon_id, None)
            self._deactivate_runtime(addon_id)
            self._registration_tokens.pop(addon_id, None)
            return self._process_status(addon_id)

    def run_action(self, addon_id: str, action_id: str) -> dict[str, Any]:
        descriptor = self._descriptor(addon_id)
        action = next((item for item in descriptor.get("actions", []) if item.get("id") == action_id), None)
        if action is None:
            raise ValueError(f"Unknown action '{action_id}' for add-on '{addon_id}'.")
        if addon_id in self._sessions:
            if not self._is_approved(addon_id):
                raise PermissionError("Allow this add-on first.")
            return self._run_http_action(addon_id, action)
        command, env, working_dir = self._command(addon_id, list(action.get("args", [])))
        flags = getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" else 0
        result = subprocess.run(command, cwd=str(working_dir), env=env, stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace",
            timeout=30, creationflags=flags, check=False)
        if result.returncode:
            detail = (result.stdout or "").strip() or f"Action failed with exit code {result.returncode}."
            self._last_errors[addon_id] = detail
            raise RuntimeError(detail)
        return {"ok": True, "output": (result.stdout or "").strip(),
                "message": action.get("description") or action.get("label") or "Action completed."}

    def close(self, grace: float = 2.0) -> None:
        """Rubber Ring is quitting: every add-on goes with it.

        Programs connected over HTTP are told to shut down (they may have been
        started by hand) and get ``grace`` seconds to hear it; add-ons Rubber
        Ring launched are stopped.
        """
        self._announce_shutdown(grace)
        for addon_id in list(self._addons):
            try:
                self.stop(addon_id)
            except Exception:
                pass
        self._terminate_children()

    def _announce_shutdown(self, grace: float) -> None:
        with self._wake:
            waiting = []
            for addon_id, session in list(self._sessions.items()):
                self._close_session(addon_id, notify=True, kind="shutdown")
                waiting.append(session)
            deadline = time.monotonic() + max(0.0, grace)
            # closed sessions keep their queue until the add-on's poll collects it
            while waiting and time.monotonic() < deadline:
                waiting = [session for session in waiting if session["queue"]]
                if waiting:
                    self._wake.wait(0.05)

    def _terminate_children(self) -> None:
        """Last resort (also run at interpreter exit): no launched add-on may outlive Rubber Ring."""
        for process in list(self._processes.values()):
            try:
                if process.poll() is None:
                    process.terminate()
            except Exception:
                pass
        deadline = time.monotonic() + 2.0
        for process in list(self._processes.values()):
            try:
                process.wait(timeout=max(0.05, deadline - time.monotonic()))
            except Exception:
                try:
                    process.kill()
                except Exception:
                    pass

