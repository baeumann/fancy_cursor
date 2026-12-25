"""Generic process manager for Rubber Ring add-ons.

The manifest only describes how a component is discovered and launched.
Each running add-on contributes its own settings/actions to the main web UI by
calling the registration endpoint through ``rubber_ring.addon_sdk``.
"""
from __future__ import annotations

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
HEARTBEAT_TIMEOUT_SECONDS = 15.0
SETTING_TYPES = {"text", "password", "number", "checkbox", "select", "json"}

# This list is a launcher catalogue, not a settings manifest. UI controls are
# supplied dynamically by each add-on process after it connects to the base app.
BUILTIN_ADDONS: list[dict[str, Any]] = [
    {
        "id": "obs-companion", "name": "OBS Studio Companion",
        "description": "OBS events and transparent cursor source. Uses the main Rubber Ring server.",
        "binary": "obs-companion/RubberRingOBSCompanion.exe",
        "binary_unix": "obs-companion/RubberRingOBSCompanion.bin",
        "source": "obs/companion.py", "legacy_folder": "obs-companion",
        "auto_start": False, "hide_console": True, "pass_config": True,
        "settings": [], "actions": [],
    },
    {
        "id": "scheduler", "name": "Reminder Scheduler",
        "description": "Runs reminder checks separately; edit reminders in the main control panel.",
        "binary": "scheduler-addon/RubberRingScheduler.exe",
        "binary_unix": "scheduler-addon/RubberRingScheduler.bin",
        "source": "scheduler_addon.py", "legacy_folder": "scheduler-addon",
        "auto_start": True, "hide_console": True, "pass_config": True,
        "settings": [], "actions": [],
    },
    {"id": "audio-visualizer", "name": "Audio Visualizer", "description": "Optional audio spectrum visualizer.", "binary": "audio-visualizer/RubberRingAudioVisualizer.exe", "binary_unix": "audio-visualizer/RubberRingAudioVisualizer.bin", "source": "audio_visualizer.py", "legacy_folder": "audio-visualizer", "auto_start": False, "hide_console": False, "pass_config": True, "settings": [], "actions": []},
    {"id": "twitch-alerts", "name": "Twitch Alerts", "description": "Twitch EventSub alert integration.", "binary": "twitch-addon/RubberRingTwitchAddon.exe", "binary_unix": "twitch-addon/RubberRingTwitchAddon.bin", "source": "twitch_auth.py", "legacy_folder": "twitch-addon", "auto_start": False, "hide_console": False, "pass_config": True, "settings": [], "actions": []},
    {"id": "twitch-chat", "name": "Twitch Chat Overlay", "description": "Optional chat bubbles beside the cursor.", "binary": "twitch-chat-addon/RubberRingTwitchChat.exe", "binary_unix": "twitch-chat-addon/RubberRingTwitchChat.bin", "source": "twitch_chat_overlay.py", "legacy_folder": "twitch-chat-addon", "auto_start": False, "hide_console": False, "pass_config": True, "settings": [], "actions": []},
]


class AddonManager:
    """Discover, configure and launch add-ons with runtime-contributed UI."""

    def __init__(self, install_dir: str | Path, config_dir: str | Path, api_url: str,
                 manifest_path: str | Path | None = None):
        self.install_dir = Path(install_dir).resolve()
        self.source_dir = Path(__file__).resolve().parents[1]
        self.config_dir = Path(config_dir).resolve()
        self.api_url = api_url.rstrip("/")
        self.config_dir.mkdir(parents=True, exist_ok=True)
        self._lock = threading.RLock()
        self._processes: dict[str, subprocess.Popen] = {}
        self._last_errors: dict[str, str] = {}
        self._registration_tokens: dict[str, str] = {}
        self._last_heartbeat: dict[str, float] = {}
        self._addons = self._load_manifest(manifest_path)
        # Runtime-contributed controls are deliberately not restored from the
        # previous process. They are live capabilities and must disappear when
        # the contributing add-on exits or stops heartbeating. User values live
        # separately in each add-on's config file and are retained.
        self._catalogue_schemas = {
            addon_id: {
                "name": descriptor.get("name", addon_id),
                "description": descriptor.get("description", ""),
                "settings": copy.deepcopy(descriptor.get("settings", [])),
                "actions": copy.deepcopy(descriptor.get("actions", [])),
            }
            for addon_id, descriptor in self._addons.items()
        }

    def _load_manifest(self, manifest_path: str | Path | None) -> dict[str, dict[str, Any]]:
        candidates = []
        if manifest_path:
            candidates.append(Path(manifest_path))
        candidates.extend([self.install_dir / "addons" / "manifest.json", self.source_dir / "addons" / "manifest.json"])
        raw: Any = None
        for candidate in candidates:
            try:
                raw = json.loads(candidate.read_text(encoding="utf-8"))
                break
            except (OSError, json.JSONDecodeError):
                continue
        descriptors = raw.get("addons") if isinstance(raw, dict) else BUILTIN_ADDONS
        if not isinstance(descriptors, list):
            descriptors = BUILTIN_ADDONS
        result: dict[str, dict[str, Any]] = {}
        for item in descriptors:
            if not isinstance(item, dict):
                continue
            addon_id = str(item.get("id", ""))
            if not ADDON_ID.fullmatch(addon_id):
                continue
            descriptor = copy.deepcopy(item)
            # The catalogue describes how to launch an add-on. Its controls are
            # always supplied by the live process through register_runtime().
            schema = self._sanitize_ui_schema({
                "name": descriptor.get("name", addon_id),
                "description": descriptor.get("description", ""),
                "settings": [],
                "actions": [],
            })
            descriptor.update(schema)
            descriptor["schema_revision"] = 0
            descriptor["registered"] = False
            result[addon_id] = descriptor
        return result or {item["id"]: copy.deepcopy(item) for item in BUILTIN_ADDONS}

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
        allowed_field_props = {"key", "label", "type", "default", "min", "max", "step", "max_length", "secret", "wide", "options", "placeholder", "description"}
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
                    if not isinstance(option, dict) or "value" not in option:
                        continue
                    clean_options.append({"value": str(option["value"])[:100], "label": str(option.get("label", option["value"]))[:100]})
                if not clean_options:
                    continue
                item["options"] = clean_options
            if kind == "number":
                try:
                    minimum = float(raw.get("min", -1e12)); maximum = float(raw.get("max", 1e12))
                    if minimum > maximum:
                        continue
                except (TypeError, ValueError):
                    continue
            if kind != "password":
                item.pop("secret", None)
            else:
                item["secret"] = bool(raw.get("secret", True))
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
            actions.append({
                "id": action_id,
                "label": str(raw.get("label", action_id))[:100],
                "description": str(raw.get("description", ""))[:300],
                "args": list(args),
            })
        return {"name": name or "Add-on", "description": description, "settings": settings, "actions": actions}

    def _schema_path(self, addon_id: str) -> Path:
        return self.config_dir / "registrations" / f"{addon_id}.json"

    def register_runtime(self, addon_id: str, token: str, manifest: dict[str, Any]) -> dict[str, Any]:
        """Accept a UI schema only from the currently launched add-on process."""
        with self._lock:
            descriptor = self._descriptor(addon_id)
            expected = self._registration_tokens.get(addon_id, "")
            if not expected or not token or not hmac.compare_digest(expected, token):
                raise PermissionError("Add-on registration token is invalid or expired. Start the add-on from Rubber Ring's Add-ons panel.")
            schema = self._sanitize_ui_schema(manifest)
            previous_revision = int(descriptor.get("schema_revision", 0) or 0)
            descriptor.update(schema)
            descriptor["schema_revision"] = previous_revision + 1
            descriptor["registered"] = True
            self._last_heartbeat[addon_id] = time.monotonic()
            path = self._schema_path(addon_id)
            path.parent.mkdir(parents=True, exist_ok=True)
            persisted = {**schema, "schema_revision": descriptor["schema_revision"]}
            temporary = path.with_suffix(".json.tmp")
            temporary.write_text(json.dumps(persisted, indent=2, ensure_ascii=False), encoding="utf-8")
            try:
                os.chmod(temporary, 0o600)
            except OSError:
                pass
            temporary.replace(path)
            # Insert newly contributed defaults without overwriting user values.
            config = self._read_config(addon_id)
            changed = False
            for field in descriptor.get("settings", []):
                key = field["key"]
                if key not in config:
                    config[key] = copy.deepcopy(field.get("default"))
                    changed = True
            if changed:
                self._write_config(addon_id, config)
            return {"registered": True, "addon_id": addon_id, "schema_revision": descriptor["schema_revision"]}

    def heartbeat(self, addon_id: str, token: str) -> dict[str, Any]:
        """Refresh the liveness lease for a currently registered add-on."""
        with self._lock:
            self._descriptor(addon_id)
            expected = self._registration_tokens.get(addon_id, "")
            if not expected or not token or not hmac.compare_digest(expected, token):
                raise PermissionError("Add-on heartbeat token is invalid or expired.")
            descriptor = self._addons[addon_id]
            if not descriptor.get("registered"):
                raise PermissionError("Add-on has not registered its control schema.")
            self._last_heartbeat[addon_id] = time.monotonic()
            return {"ok": True, "addon_id": addon_id}

    def _deactivate_runtime(self, addon_id: str) -> None:
        """Remove controls/actions contributed by an add-on that is no longer live."""
        descriptor = self._addons.get(addon_id)
        if descriptor is None:
            return
        was_registered = bool(descriptor.get("registered"))
        base = self._catalogue_schemas.get(addon_id, {})
        descriptor.update(copy.deepcopy(base))
        descriptor["registered"] = False
        if was_registered:
            descriptor["schema_revision"] = int(descriptor.get("schema_revision", 0) or 0) + 1
        self._last_heartbeat.pop(addon_id, None)
        self._registration_tokens.pop(addon_id, None)
        # Delete only the cached UI schema; retain the user config (passwords,
        # toggles, values) so the add-on can restore it when started again.
        try:
            self._schema_path(addon_id).unlink(missing_ok=True)
        except OSError:
            pass

    def _expire_stale_registrations(self) -> None:
        now = time.monotonic()
        for addon_id in list(self._last_heartbeat):
            if now - self._last_heartbeat.get(addon_id, 0.0) > HEARTBEAT_TIMEOUT_SECONDS:
                self._deactivate_runtime(addon_id)

    def _descriptor(self, addon_id: str) -> dict[str, Any]:
        try:
            return self._addons[addon_id]
        except KeyError as exc:
            raise ValueError(f"Unknown add-on: {addon_id}") from exc

    def _config_path(self, addon_id: str) -> Path:
        return self.config_dir / f"{addon_id}.json"

    def _log_path(self, addon_id: str) -> Path:
        return self.config_dir / "logs" / f"{addon_id}.log"

    def _defaults(self, descriptor: dict[str, Any]) -> dict[str, Any]:
        values = {"auto_start": bool(descriptor.get("auto_start", False))}
        for field in descriptor.get("settings", []):
            if isinstance(field, dict) and field.get("key"):
                values[str(field["key"])] = copy.deepcopy(field.get("default"))
        return values

    def _read_config(self, addon_id: str) -> dict[str, Any]:
        descriptor = self._descriptor(addon_id)
        config = self._defaults(descriptor)
        try:
            stored = json.loads(self._config_path(addon_id).read_text(encoding="utf-8"))
            if isinstance(stored, dict):
                config.update(stored)
        except (OSError, json.JSONDecodeError):
            pass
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
            if field.get("step", 1) == 1: return int(number) if number.is_integer() else number
            return number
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
        text = str(value)
        limit = max(1, min(int(field.get("max_length", 512)), 2048))
        if len(text) > limit: raise ValueError(f"{label} is too long.")
        return text

    def save_config(self, addon_id: str, payload: dict[str, Any]) -> dict[str, Any]:
        if not isinstance(payload, dict):
            raise ValueError("Add-on settings must be an object.")
        descriptor = self._descriptor(addon_id)
        with self._lock:
            config = self._read_config(addon_id)
            fields = {str(f["key"]): f for f in descriptor.get("settings", []) if isinstance(f, dict) and f.get("key")}
            if "auto_start" in payload:
                config["auto_start"] = bool(payload["auto_start"])
            values = payload.get("settings", payload)
            if not isinstance(values, dict):
                raise ValueError("settings must be an object.")
            settings_changed = False
            for key, value in values.items():
                field = fields.get(str(key))
                if field is None: continue
                if field.get("secret") and not str(value): continue
                normalized = self._coerce_setting(value, field)
                if config.get(str(key)) != normalized:
                    settings_changed = True
                config[str(key)] = normalized
            self._write_config(addon_id, config)
            process = self._processes.get(addon_id)
            was_running = process is not None and process.poll() is None
            restarted = bool(was_running and settings_changed and descriptor.get("pass_config"))
            if restarted:
                self.stop(addon_id)
                self.start(addon_id)
            public = self.public_config(addon_id, config)
            if restarted:
                public["_restarted_to_apply_settings"] = True
            return public

    def public_config(self, addon_id: str, config: dict[str, Any] | None = None) -> dict[str, Any]:
        descriptor = self._descriptor(addon_id)
        config = config or self._read_config(addon_id)
        result = copy.deepcopy(config)
        secret_keys = {
            str(field.get("key")) for field in descriptor.get("settings", [])
            if isinstance(field, dict) and field.get("secret")
        }
        # Secrets remain redacted even while their add-on is disconnected and
        # its dynamic schema has been removed from the visible UI.
        secret_keys.update(
            key for key in config
            if any(marker in str(key).lower() for marker in ("password", "token", "secret", "api_key", "client_secret"))
        )
        for key in secret_keys:
            if key in config:
                result[key] = ""
                result[f"{key}_set"] = bool(config.get(key))
        return result

    def _executable(self, descriptor: dict[str, Any]) -> Path | None:
        executable = descriptor.get("binary") if os.name == "nt" else descriptor.get("binary_unix", descriptor.get("binary"))
        if not executable: return None
        binary_name = Path(str(executable)).name
        candidates = [self.install_dir / executable, self.install_dir / descriptor.get("legacy_folder", "") / binary_name,
                      self.install_dir / binary_name, self.install_dir / "dist" / executable, self.source_dir / "dist" / executable]
        for candidate in candidates:
            if candidate.is_file(): return candidate.resolve()
        stem = Path(binary_name).stem
        if os.name == "nt": patterns = (f"{stem}-windows-*.exe",)
        elif sys.platform == "darwin": patterns = (f"{stem}-macos-*",)
        else: patterns = (f"{stem}-linux-*",)
        for pattern in patterns:
            for candidate in sorted(self.install_dir.glob(pattern)):
                if not candidate.is_file() or candidate.name.endswith((".zip", ".tar.gz", ".sha256")): continue
                if os.name != "nt" and not os.access(candidate, os.X_OK): continue
                return candidate.resolve()
        return None

    def _is_available(self, descriptor: dict[str, Any]) -> bool:
        if self._executable(descriptor) is not None: return True
        source_relative = descriptor.get("source")
        source = self.source_dir / str(source_relative) if source_relative else None
        runtime_name = Path(sys.executable).stem.lower()
        return bool(source and source.is_file() and runtime_name.startswith(("python", "pypy")))

    def _command(self, addon_id: str, extra_args: list[str] | None = None) -> tuple[list[str], dict[str, str], Path]:
        descriptor = self._descriptor(addon_id)
        config_path = self._config_path(addon_id); log_path = self._log_path(addon_id)
        executable = self._executable(descriptor)
        if executable is not None:
            command = [str(executable)]; working_dir = executable.parent
        else:
            source_relative = descriptor.get("source")
            source = self.source_dir / str(source_relative) if source_relative else None
            runtime_name = Path(sys.executable).stem.lower()
            if source is None or not source.is_file() or not runtime_name.startswith(("python", "pypy")):
                expected = descriptor.get("binary") if os.name == "nt" else descriptor.get("binary_unix")
                raise FileNotFoundError(f"{descriptor.get('name', addon_id)} executable not found: {expected}. Build or install this add-on beside Rubber Ring Follower.")
            command = [sys.executable, str(source)]; working_dir = self.source_dir
        if descriptor.get("pass_config"):
            command += ["--api-url", self.api_url, "--config", str(config_path), "--log-file", str(log_path)]
        if extra_args: command += list(extra_args)
        token = self._registration_tokens.setdefault(addon_id, secrets.token_urlsafe(32))
        env = os.environ.copy()
        env.update({"RUBBER_RING_BASE_URL": self.api_url, "RUBBER_RING_ADDON_ID": addon_id,
                    "RUBBER_RING_ADDON_CONFIG": str(config_path), "RUBBER_RING_ADDON_REGISTRATION_TOKEN": token,
                    "RUBBER_RING_ADDON_REGISTER_URL": self.api_url + "/v1/addons/register"})
        # Source-mode development launches scripts from nested folders (for
        # example obs/companion.py). Make the project package importable there.
        current_pythonpath = env.get("PYTHONPATH", "")
        env["PYTHONPATH"] = str(self.source_dir) + (os.pathsep + current_pythonpath if current_pythonpath else "")
        return command, env, working_dir

    def _process_status(self, addon_id: str) -> dict[str, Any]:
        process = self._processes.get(addon_id); running = process is not None and process.poll() is None
        if process is not None and not running:
            code = process.poll(); self._processes.pop(addon_id, None)
            if code not in (0, None) and addon_id not in self._last_errors:
                self._last_errors[addon_id] = self._tail(self._log_path(addon_id)) or f"Process exited with code {code}."
            self._deactivate_runtime(addon_id)
        return {"running": running, "pid": process.pid if running and process is not None else None,
                "last_error": self._last_errors.get(addon_id)}

    @staticmethod
    def _tail(path: Path, limit: int = 1800) -> str:
        try:
            with path.open("rb") as handle:
                handle.seek(max(0, path.stat().st_size - limit))
                return handle.read().decode("utf-8", errors="replace").strip()
        except OSError: return ""

    def list_addons(self, integrations: dict[str, Any] | None = None) -> dict[str, Any]:
        integrations = integrations or {}; items = []
        with self._lock:
            self._expire_stale_registrations()
            for addon_id, descriptor in self._addons.items():
                process = self._process_status(addon_id)
                registered = bool(descriptor.get("registered")) and addon_id in self._last_heartbeat
                integration = integrations.get(addon_id, {}) if isinstance(integrations, dict) else {}
                items.append({
                    "id": addon_id, "name": descriptor.get("name", addon_id),
                    "description": descriptor.get("description", ""),
                    "settings": copy.deepcopy(descriptor.get("settings", [])) if registered else [],
                    "actions": copy.deepcopy(descriptor.get("actions", [])) if registered else [],
                    "schema_revision": int(descriptor.get("schema_revision", 0) or 0),
                    "registered": registered,
                    "config": self.public_config(addon_id),
                    "running": process["running"], "pid": process["pid"],
                    "last_error": process["last_error"],
                    "integration_status": integration.get("status") if registered and isinstance(integration, dict) else None,
                    "installed": self._is_available(descriptor),
                })
        return {"addons": items}

    def start(self, addon_id: str) -> dict[str, Any]:
        descriptor = self._descriptor(addon_id)
        with self._lock:
            current = self._process_status(addon_id)
            if current["running"]: return current
            self._last_errors.pop(addon_id, None)
            # A fresh token is issued for each process lifetime.
            self._registration_tokens[addon_id] = secrets.token_urlsafe(32)
            command, env, working_dir = self._command(addon_id)
            log_path = self._log_path(addon_id); log_path.parent.mkdir(parents=True, exist_ok=True)
            flags = getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" and descriptor.get("hide_console", False) else 0
            with log_path.open("ab") as stream:
                process = subprocess.Popen(command, cwd=str(working_dir), env=env, stdin=subprocess.DEVNULL,
                    stdout=stream, stderr=subprocess.STDOUT, creationflags=flags, close_fds=(os.name != "nt"))
            self._processes[addon_id] = process
            time.sleep(0.15)
            status = self._process_status(addon_id)
            if not status["running"]:
                raise RuntimeError(status["last_error"] or f"{descriptor.get('name')} exited immediately.")
            return status

    def stop(self, addon_id: str) -> dict[str, Any]:
        self._descriptor(addon_id)
        with self._lock:
            process = self._processes.get(addon_id)
            if process is not None and process.poll() is None:
                process.terminate()
                try: process.wait(timeout=4)
                except subprocess.TimeoutExpired:
                    process.kill(); process.wait(timeout=2)
            self._processes.pop(addon_id, None)
            self._deactivate_runtime(addon_id)
            return self._process_status(addon_id)

    def run_action(self, addon_id: str, action_id: str) -> dict[str, Any]:
        descriptor = self._descriptor(addon_id)
        action = next((a for a in descriptor.get("actions", []) if isinstance(a, dict) and a.get("id") == action_id), None)
        if action is None: raise ValueError(f"Unknown action '{action_id}' for add-on '{addon_id}'.")
        command, env, working_dir = self._command(addon_id, [str(v) for v in action.get("args", [])])
        flags = getattr(subprocess, "CREATE_NO_WINDOW", 0) if os.name == "nt" else 0
        result = subprocess.run(command, cwd=str(working_dir), env=env, stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace",
            timeout=30, creationflags=flags, check=False)
        if result.returncode:
            detail = (result.stdout or "").strip() or f"Action failed with exit code {result.returncode}."
            self._last_errors[addon_id] = detail; raise RuntimeError(detail)
        return {"ok": True, "output": (result.stdout or "").strip(), "message": action.get("description") or action.get("label") or "Action completed."}

    def start_auto_enabled(self) -> list[dict[str, Any]]:
        results = []
        for addon_id, descriptor in self._addons.items():
            if self._read_config(addon_id).get("auto_start"):
                if not self._is_available(descriptor):
                    results.append({"id": addon_id, "running": False, "installed": False, "skipped": True}); continue
                try: results.append({"id": addon_id, **self.start(addon_id)})
                except Exception as exc:
                    self._last_errors[addon_id] = str(exc); results.append({"id": addon_id, "running": False, "last_error": str(exc)})
        return results

    def close(self) -> None:
        for addon_id in list(self._addons):
            try: self.stop(addon_id)
            except Exception: pass
