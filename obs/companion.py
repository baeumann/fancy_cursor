"""OBS WebSocket v5 event bridge for Rubber Ring notifications.

The companion runs as a separate optional add-on process. It reconnects when
OBS is closed/restarted and sends events to the main Rubber Ring local API.
The transparent Browser Source is served by that same base application.
"""
from __future__ import annotations

import argparse
import json
import logging
import os
from pathlib import Path
import sys
import threading
import time
from urllib.error import URLError
from urllib.request import Request, urlopen

try:
    import obsws_python as obs
    OBS_IMPORT_ERROR: Exception | None = None
except Exception as obs_import_error:  # Keep a loggable error path in frozen builds.
    obs = None  # type: ignore[assignment]
    OBS_IMPORT_ERROR = obs_import_error

from rubber_ring.addon_sdk import connect_addon, default_config_path

LOG = logging.getLogger("rubber-ring-obs")


def configure_obs_client_logging() -> None:
    """Prevent third-party INFO logs from exposing WebSocket credentials."""
    logging.getLogger("obsws_python").setLevel(logging.WARNING)


def require_obsws_python():
    """Return the OBS client module or raise a clear, loggable startup error."""
    if obs is None:
        raise RuntimeError(
            "The OBS WebSocket client could not be loaded. Rebuild with "
            "python build_rubber_ring.py --obs-companion and check that "
            "obsws-python is included. Original import error: "
            f"{OBS_IMPORT_ERROR!r}"
        ) from OBS_IMPORT_ERROR
    return obs


ADDON_ID = "obs-companion"
ADDON_MANIFEST = {
    "name": "OBS Studio Companion",
    "description": "Connects to OBS WebSocket and forwards stream, recording, scene, microphone and replay events to the main Rubber Ring overlay.",
    "settings": [
        {"key": "host", "label": "OBS WebSocket host", "type": "text", "default": "127.0.0.1", "max_length": 255},
        {"key": "port", "label": "WebSocket port", "type": "number", "default": 4455, "min": 1, "max": 65535, "step": 1},
        {"key": "password", "label": "WebSocket password", "type": "password", "default": "", "secret": True,
         "description": "Use the password from OBS → Tools → WebSocket Server Settings. Saving changes restarts the companion."},
        {"key": "mic_input", "label": "Microphone input filter (optional)", "type": "text", "default": "", "max_length": 128},
        {"key": "duration", "label": "Notification duration (seconds)", "type": "number", "default": 5, "min": 0.5, "max": 60, "step": 0.5},
        {"key": "sounds", "label": "Play notification sounds", "type": "checkbox", "default": True},
        {"key": "notify_streaming", "label": "Streaming start, stop and error notifications", "type": "checkbox", "default": True},
        {"key": "notify_recording", "label": "Recording start and stop notifications", "type": "checkbox", "default": True},
        {"key": "notify_scene_changes", "label": "Scene change notifications", "type": "checkbox", "default": True},
        {"key": "notify_microphone", "label": "Microphone mute and unmute notifications", "type": "checkbox", "default": True},
        {"key": "notify_replay_saves", "label": "Replay buffer saved notifications", "type": "checkbox", "default": True},
        {"key": "event_styles", "label": "Advanced event styling (JSON)", "type": "json", "default": {}, "wide": True},
    ],
    "actions": [{
        "id": "add-source",
        "label": "Add / update full Rubber Ring overlay",
        "description": "Adds or refreshes the complete per-pixel-alpha Rubber Ring effect in the active OBS scene: animated ring, horizontal text, pixel map, visualizer, chat, particles and notifications.",
        "args": ["--add-source"],
    }],
}
DEFAULTS = {
    "host": "127.0.0.1", "port": 4455, "password": "", "api_url": "http://127.0.0.1:8765",
    "source_id": "obs-companion", "enabled": {
        "stream_started": True, "stream_stopped": True, "recording_started": True,
        "recording_stopped": True, "scene_changed": True, "mic_muted": True,
        "mic_unmuted": True, "replay_saved": True, "stream_error": True,
    },
    "duration": 5, "sounds": True, "mic_input": "",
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


def load_config(path: Path) -> dict:
    if path.exists():
        try:
            user = json.loads(path.read_text(encoding="utf-8"))
            if not isinstance(user, dict):
                raise ValueError("Config must be an object")
            cfg = {**DEFAULTS, **user}
            cfg["enabled"] = {**DEFAULTS["enabled"], **user.get("enabled", {})}
            cfg["event_styles"] = {**DEFAULTS["event_styles"], **user.get("event_styles", {})}
            # The base Rubber Ring app owns the only HTTP listener.
            cfg["api_url"] = "http://127.0.0.1:8765"
            return cfg
        except (ValueError, OSError) as exc:
            LOG.warning("Config is invalid; using defaults: %s", exc)
    return json.loads(json.dumps(DEFAULTS))


def _post_json(url: str, payload: dict, timeout: float = 1.5) -> None:
    req = Request(url, data=json.dumps(payload).encode("utf-8"),
                  headers={"Content-Type": "application/json"}, method="POST")
    with urlopen(req, timeout=timeout) as response:
        response.read()


def apply_manifest_settings(cfg: dict) -> dict:
    """Map flat settings from the base Add-ons panel to OBS event config."""
    enabled = cfg.setdefault("enabled", {})
    groups = {
        "notify_streaming": ("stream_started", "stream_stopped", "stream_error"),
        "notify_recording": ("recording_started", "recording_stopped"),
        "notify_scene_changes": ("scene_changed",),
        "notify_microphone": ("mic_muted", "mic_unmuted"),
        "notify_replay_saves": ("replay_saved",),
    }
    for setting_key, event_names in groups.items():
        if setting_key in cfg:
            for event_name in event_names:
                enabled[event_name] = bool(cfg[setting_key])
    return cfg


def set_integration(cfg: dict, status: str) -> None:
    try:
        _post_json(cfg["api_url"].rstrip("/") + "/v1/integrations",
                   {"integration_id": "obs-companion", "status": status})
    except (URLError, TimeoutError, OSError) as exc:
        LOG.debug("Could not update companion status (%s): %s", status, exc)


def emit(cfg: dict, event: str, priority: str, text: str, sound: str | None = None) -> None:
    event_key = event.split(".")[-1]
    if cfg.get("enabled", {}).get(event_key, True) is False:
        return
    style = cfg.get("event_styles", {}).get(event_key, {})
    final_sound = style.get("sound", sound)
    payload = {
        "event": event,
        "source_id": cfg.get("source_id", "obs-companion"),
        "priority": style.get("priority", priority),
        "layers": style.get("layers", {"ring": True, "particles": True, "toast": True}),
        "duration": max(0.5, min(float(style.get("duration", cfg.get("duration", 5))), 60)),
        "text": text,
        "sound": final_sound if cfg.get("sounds", True) else None,
    }
    if style.get("color"):
        payload["color"] = style["color"]
    try:
        _post_json(cfg["api_url"].rstrip("/") + "/v1/events", payload)
    except (URLError, TimeoutError, OSError) as exc:
        LOG.warning("Could not send OBS event to Rubber Ring: %s", exc)


def attrs(data) -> dict:
    try:
        return data.attrs()
    except Exception:
        return getattr(data, "__dict__", {}) or {}


def value(data: dict, *keys, default=None):
    lowered = {str(k).lower(): v for k, v in data.items()}
    for key in keys:
        if key.lower() in lowered:
            return lowered[key.lower()]
    return default


def make_callbacks(cfg: dict, obs_exit: threading.Event) -> list:
    def on_stream_state_changed(data):
        d = attrs(data)
        state = str(value(d, "output_state", "outputState", "state", default="")).lower()
        active = bool(value(d, "output_active", "outputActive", default=False))
        if "error" in state:
            emit(cfg, "obs.stream_error", "critical", "OBS streaming error", "warning")
        elif active or "started" in state:
            emit(cfg, "obs.stream_started", "high", "LIVE — OBS streaming started", "success")
        elif "stopping" in state or "stopped" in state:
            emit(cfg, "obs.stream_stopped", "normal", "OBS streaming stopped", "notification")

    def on_record_state_changed(data):
        d = attrs(data)
        state = str(value(d, "output_state", "outputState", "state", default="")).lower()
        active = bool(value(d, "output_active", "outputActive", default=False))
        if active or "started" in state:
            emit(cfg, "obs.recording_started", "normal", "Recording started", "success")
        elif "stopping" in state or "stopped" in state:
            emit(cfg, "obs.recording_stopped", "normal", "Recording saved", "success")

    def on_current_program_scene_changed(data):
        d = attrs(data)
        scene = value(d, "scene_name", "sceneName", default="New scene")
        emit(cfg, "obs.scene_changed", "low", f"OBS scene: {scene}")

    def on_input_mute_state_changed(data):
        d = attrs(data)
        input_name = str(value(d, "input_name", "inputName", default=""))
        if cfg.get("mic_input") and input_name != cfg["mic_input"]:
            return
        muted = bool(value(d, "input_muted", "inputMuted", default=False))
        emit(cfg, "obs.mic_muted" if muted else "obs.mic_unmuted", "normal",
             f"{input_name or 'Microphone'} muted" if muted else f"{input_name or 'Microphone'} unmuted",
             "warning" if muted else "success")

    def on_replay_buffer_saved(_data):
        emit(cfg, "obs.replay_saved", "normal", "Replay buffer saved", "success")

    def on_exit_started(_data):
        LOG.info("OBS announced that it is shutting down; reconnecting when it returns.")
        obs_exit.set()

    return [on_stream_state_changed, on_record_state_changed, on_current_program_scene_changed,
            on_input_mute_state_changed, on_replay_buffer_saved, on_exit_started]


def add_browser_source(cfg: dict) -> str:
    """Create/update the transparent Rubber Ring Browser Source in OBS's active scene."""
    obs_module = require_obsws_python()
    client = obs_module.ReqClient(
        host=cfg["host"], port=int(cfg["port"]), password=cfg.get("password", ""), timeout=5
    )
    try:
        scene_response = client.get_current_program_scene()
        scene_name = str(getattr(scene_response, "current_program_scene_name", "")).strip()
        if not scene_name:
            raise RuntimeError("OBS did not report an active program scene.")

        width, height = 1920, 1080
        try:
            video = client.get_video_settings()
            width = max(1, int(getattr(video, "base_width", width)))
            height = max(1, int(getattr(video, "base_height", height)))
        except Exception as exc:
            LOG.warning("Could not read OBS canvas dimensions; using 1920x1080: %s", exc)

        source_name = "Rubber Ring Cursor"
        source_settings = {
            # Bump this value whenever the Browser Source frontend changes so
            # an existing OBS input reloads the full-alpha renderer instead of
            # continuing to use a cached cursor-only page.
            "url": str(cfg.get("api_url", "http://127.0.0.1:8765")).rstrip("/") + "/obs/?rr=full-alpha-v3",
            "width": width,
            "height": height,
            "fps": 60,
            "shutdown": True,
            "restart_when_active": True,
            "is_local_file": False,
        }
        input_response = client.get_input_list()
        inputs = getattr(input_response, "inputs", []) or []
        existing_kind = None
        for item in inputs:
            if isinstance(item, dict):
                name = item.get("inputName", item.get("input_name", ""))
                kind = item.get("inputKind", item.get("input_kind", ""))
            else:
                name = getattr(item, "input_name", "")
                kind = getattr(item, "input_kind", "")
            if str(name) == source_name:
                existing_kind = str(kind)
                break

        if existing_kind and existing_kind not in ("browser_source", "browser_source_v2"):
            raise RuntimeError(
                f"OBS already has an input named '{source_name}', but it is not a Browser Source. "
                "Rename that input in OBS and try again."
            )

        if existing_kind:
            client.send("SetInputSettings", {
                "inputName": source_name,
                "inputSettings": source_settings,
                "overlay": True,
            })
        else:
            client.send("CreateInput", {
                "sceneName": scene_name,
                "inputName": source_name,
                "inputKind": "browser_source",
                "inputSettings": source_settings,
                "sceneItemEnabled": True,
            })

        # Make sure the input is actually present and enabled in the current
        # program scene, even if it already existed in a different scene.
        scene_response = client.get_scene_item_list(scene_name)
        scene_items = getattr(scene_response, "scene_items", []) or []
        matching_item = None
        for item in scene_items:
            if isinstance(item, dict):
                name = item.get("sourceName", item.get("source_name", ""))
                scene_item_id = item.get("sceneItemId", item.get("scene_item_id"))
            else:
                name = getattr(item, "source_name", "")
                scene_item_id = getattr(item, "scene_item_id", None)
            if str(name) == source_name:
                matching_item = scene_item_id
                break
        if matching_item is None:
            created = client.send("CreateSceneItem", {
                "sceneName": scene_name,
                "sourceName": source_name,
                "sceneItemEnabled": True,
            })
            matching_item = getattr(created, "scene_item_id", None)
            if matching_item is None and isinstance(created, dict):
                matching_item = created.get("sceneItemId", created.get("scene_item_id"))
            scene_response = client.get_scene_item_list(scene_name)
            scene_items = getattr(scene_response, "scene_items", []) or []
        if matching_item is None:
            raise RuntimeError("OBS created the Browser Source but did not return its scene item ID.")

        client.send("SetSceneItemEnabled", {
            "sceneName": scene_name,
            "sceneItemId": int(matching_item),
            "sceneItemEnabled": True,
        })
        # OBS index zero is the bottom of the source list; the final index is
        # topmost. Keep the cursor effect visible above the desktop/game source.
        client.send("SetSceneItemIndex", {
            "sceneName": scene_name,
            "sceneItemId": int(matching_item),
            "sceneItemIndex": max(0, len(scene_items) - 1),
        })
        LOG.info("Added/updated '%s' in active OBS scene '%s'.", source_name, scene_name)
        return (
            f"Added or updated '{source_name}' in OBS scene '{scene_name}' "
            f"({width}×{height}). Full Rubber Ring layers are rendered with per-pixel alpha; no color key or window capture is needed."
        )
    finally:
        try:
            client.disconnect()
        except Exception:
            pass


def run_forever(cfg: dict, stop_event: threading.Event | None = None) -> None:
    """Keep the companion alive and reconnect to OBS with bounded backoff."""
    stop_event = stop_event or threading.Event()
    obs_exit = threading.Event()
    retry_delay = 2.0

    obs_module = require_obsws_python()
    while not stop_event.is_set():
        event_client = None
        request_client = None
        try:
            set_integration(cfg, "connecting")
            LOG.info("Connecting to OBS WebSocket at %s:%s", cfg["host"], cfg["port"])
            event_client = obs_module.EventClient(
                host=cfg["host"], port=int(cfg["port"]), password=cfg.get("password", ""),
                subs=obs_module.Subs.LOW_VOLUME, timeout=3
            )
            event_client.callback.register(make_callbacks(cfg, obs_exit))
            # The request connection is a small health probe. EventClient's
            # receive loop is asynchronous, so this detects an ungraceful OBS
            # shutdown and allows the event connection to be recreated.
            request_client = obs_module.ReqClient(
                host=cfg["host"], port=int(cfg["port"]), password=cfg.get("password", ""), timeout=3
            )
            version = request_client.get_version()
            obs_version = getattr(version, "obs_version", "OBS")
            LOG.info("Connected to %s", obs_version)
            set_integration(cfg, "connected")
            retry_delay = 2.0

            while not stop_event.wait(3.0):
                if obs_exit.is_set():
                    break
                # If OBS has disappeared the request fails and the next loop
                # builds fresh EventClient/ReqClient instances after backoff.
                request_client.get_version()
                set_integration(cfg, "connected")

        except Exception as exc:
            if not stop_event.is_set():
                error_text = str(exc).strip()
                auth_password_missing = (
                    "authentication enabled but no password provided" in error_text.lower()
                    or "authentication failed" in error_text.lower() and not str(cfg.get("password", ""))
                )
                if auth_password_missing:
                    LOG.error(
                        "OBS WebSocket authentication is enabled, but Rubber Ring has no password saved. "
                        "Open the Rubber Ring Add-ons panel → OBS Studio Companion → WebSocket password, "
                        "enter the password from OBS Tools → WebSocket Server Settings, then Save settings. "
                        "The companion will restart with the new password. Details: %s",
                        error_text,
                    )
                    set_integration(cfg, "needs-credentials")
                    retry_delay = 15.0
                else:
                    LOG.warning("OBS connection unavailable: %s", exc)
                    set_integration(cfg, "reconnecting")
        finally:
            for client in (request_client, event_client):
                if client is not None:
                    try:
                        client.disconnect()
                    except Exception:
                        pass

        if obs_exit.is_set():
            obs_exit.clear()
        if not stop_event.is_set():
            LOG.info("Retrying OBS connection in %.1f seconds", retry_delay)
            stop_event.wait(retry_delay)
            retry_delay = min(15.0, retry_delay * 1.5)

    set_integration(cfg, "stopped")
    LOG.info("OBS Companion stopped.")


def main() -> None:
    parser = argparse.ArgumentParser(description="Rubber Ring OBS Companion")
    parser.add_argument("--api-url", default=os.getenv("RUBBER_RING_BASE_URL", "http://127.0.0.1:8765"))
    parser.add_argument("--config", default="", help="Settings file (default: the one the Rubber Ring panel uses).")
    parser.add_argument("--log-file", default=str(Path.home() / ".rubber_ring" / "obs_companion.log"))
    parser.add_argument("--verbose", action="store_true")
    parser.add_argument("--add-source", action="store_true",
                        help="Add/update the transparent cursor Browser Source in the active OBS scene and exit.")
    args = parser.parse_args()

    log_path = Path(args.log_file)
    log_path.parent.mkdir(parents=True, exist_ok=True)
    handlers = [logging.FileHandler(log_path, encoding="utf-8")]
    if sys.stderr is not None:
        handlers.append(logging.StreamHandler(sys.stderr))
    logging.basicConfig(level=logging.DEBUG if args.verbose else logging.INFO,
                        format="%(asctime)s %(levelname)s %(name)s: %(message)s",
                        handlers=handlers, force=True)
    # obsws-python logs connection arguments at INFO, including the password.
    # Keep that logger at WARNING so saved WebSocket credentials never appear
    # in the companion log or in the Add-ons panel's last-error message.
    configure_obs_client_logging()

    config_path = Path(args.config) if args.config else default_config_path(
        ADDON_ID, Path.home() / ".rubber_ring" / "obs_companion.json", args.api_url)
    config_path.parent.mkdir(parents=True, exist_ok=True)
    cfg = load_config(config_path)
    cfg["api_url"] = args.api_url.rstrip("/")
    # The base Add-ons panel stores individual checkbox settings; convert
    # them into the nested event map used by this companion.
    apply_manifest_settings(cfg)
    LOG.info("Starting OBS Companion for %s:%s (base API %s).", cfg["host"], cfg["port"], cfg["api_url"])
    try:
        require_obsws_python()
    except RuntimeError as exc:
        LOG.error("%s", exc)
        raise SystemExit(2) from exc
    if args.add_source:
        try:
            message = add_browser_source(cfg)
            LOG.info(message)
            return
        except Exception as exc:
            LOG.error("Could not add the OBS Browser Source: %s", exc)
            raise SystemExit(2) from exc
    # The controls appear in the Rubber Ring panel while this program runs, and it closes with Rubber Ring.
    connect_addon(ADDON_MANIFEST, api_url=cfg["api_url"], addon_id=ADDON_ID, restart_on_config=True)
    LOG.info("Rubber Ring OBS Companion is running. It will reconnect when OBS becomes available.")
    try:
        run_forever(cfg)
    except KeyboardInterrupt:
        LOG.info("Shutdown requested by keyboard interrupt.")


if __name__ == "__main__":
    main()
