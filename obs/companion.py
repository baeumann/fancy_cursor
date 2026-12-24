"""OBS WebSocket v5 event bridge for Rubber Ring notifications."""
from __future__ import annotations
import argparse
import json
import logging
import time
from pathlib import Path
from urllib.request import Request, urlopen
from urllib.error import URLError

import obsws_python as obs

LOG = logging.getLogger("rubber-ring-obs")
DEFAULTS = {
    "host": "127.0.0.1", "port": 4455, "password": "", "event_hub": "http://127.0.0.1:8766",
    "source_id": "obs-companion", "enabled": {
        "stream_started": True, "stream_stopped": True, "recording_started": True,
        "recording_stopped": True, "scene_changed": True, "mic_muted": True,
        "mic_unmuted": True, "replay_saved": True, "stream_error": True,
    },
    "duration": 5, "sounds": True, "mic_input": "",
    "event_styles": {
        "stream_started": {"priority":"high", "duration":8, "color":"#9b59ff", "sound":"success"},
        "stream_stopped": {"priority":"critical", "duration":5, "color":"#777b8f", "sound":"notification"},
        "recording_started": {"priority":"normal", "duration":5, "color":"#ef4444", "sound":"success"},
        "recording_stopped": {"priority":"high", "duration":5, "color":"#22c55e", "sound":"success"},
        "scene_changed": {"priority":"low", "duration":3, "color":"#38bdf8", "sound":None},
        "mic_muted": {"priority":"normal", "duration":5, "color":"#ef4444", "sound":"warning"},
        "mic_unmuted": {"priority":"high", "duration":4, "color":"#22c55e", "sound":"success"},
        "replay_saved": {"priority":"normal", "duration":4, "color":"#f59e0b", "sound":"success"},
        "stream_error": {"priority":"critical", "duration":10, "color":"#ef4444", "sound":"warning"}
    }
}


def load_config(path: Path) -> dict:
    if path.exists():
        try:
            user = json.loads(path.read_text(encoding="utf-8"))
            cfg = {**DEFAULTS, **user}
            cfg["enabled"] = {**DEFAULTS["enabled"], **user.get("enabled", {})}
            cfg["event_styles"] = {**DEFAULTS["event_styles"], **user.get("event_styles", {})}
            return cfg
        except (ValueError, OSError):
            LOG.warning("Config is invalid; using defaults")
    return json.loads(json.dumps(DEFAULTS))


def set_integration(cfg: dict, status: str):
    payload = {"integration_id": "obs-companion", "status": status}
    req = Request(cfg["event_hub"].rstrip("/") + "/v1/integrations", data=json.dumps(payload).encode(),
                  headers={"Content-Type": "application/json"}, method="POST")
    try:
        with urlopen(req, timeout=1.5) as response:
            response.read()
    except (URLError, TimeoutError) as exc:
        LOG.warning("Could not update companion status: %s", exc)


def emit(cfg: dict, event: str, priority: str, text: str, sound: str | None = None):
    event_key = event.split(".")[-1]
    if cfg.get("enabled", {}).get(event_key, True) is False:
        return
    style = cfg.get("event_styles", {}).get(event_key, {})
    final_sound = style.get("sound", sound)
    payload = {
        "event": event, "source_id": cfg.get("source_id", "obs-companion"),
        "priority": style.get("priority", priority),
        "layers": style.get("layers", {"ring": True, "particles": True, "toast": True}),
        "duration": max(0.5, min(float(style.get("duration", cfg.get("duration", 5))), 60)), "text": text,
        "sound": final_sound if cfg.get("sounds", True) else None,
    }
    if style.get("color"):
        payload["color"] = style["color"]
    req = Request(cfg["event_hub"].rstrip("/") + "/v1/events", data=json.dumps(payload).encode(),
                  headers={"Content-Type": "application/json"}, method="POST")
    try:
        with urlopen(req, timeout=1.5) as response:
            response.read()
    except (URLError, TimeoutError) as exc:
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


def main():
    parser = argparse.ArgumentParser(description="Rubber Ring OBS Companion")
    parser.add_argument("--config", default=str(Path.home()/".rubber_ring"/"obs_companion.json"))
    parser.add_argument("--verbose", action="store_true")
    args = parser.parse_args()
    logging.basicConfig(level=logging.DEBUG if args.verbose else logging.INFO,
                        format="%(asctime)s %(levelname)s %(name)s: %(message)s")
    config_path = Path(args.config)
    config_path.parent.mkdir(parents=True, exist_ok=True)
    cfg = load_config(config_path)
    try:
        client = obs.EventClient(host=cfg["host"], port=int(cfg["port"]), password=cfg.get("password", ""), timeout=3)
    except Exception as exc:
        LOG.error("Unable to connect to OBS WebSocket: %s", exc)
        raise SystemExit(2)

    def on_stream_state_changed(data):
        d = attrs(data); state = str(value(d, "output_state", "outputState", "state", default="")).lower()
        active = bool(value(d, "output_active", "outputActive", default=False))
        if "error" in state:
            emit(cfg, "obs.stream_error", "critical", "OBS streaming error", "warning")
        elif active or "started" in state:
            emit(cfg, "obs.stream_started", "high", "LIVE — OBS streaming started", "success")
        elif "stopping" in state or "stopped" in state:
            emit(cfg, "obs.stream_stopped", "normal", "OBS streaming stopped", "notification")

    def on_record_state_changed(data):
        d = attrs(data); state = str(value(d, "output_state", "outputState", "state", default="")).lower()
        active = bool(value(d, "output_active", "outputActive", default=False))
        if active or "started" in state:
            emit(cfg, "obs.recording_started", "normal", "Recording started", "success")
        elif "stopping" in state or "stopped" in state:
            emit(cfg, "obs.recording_stopped", "normal", "Recording saved", "success")

    def on_current_program_scene_changed(data):
        d = attrs(data); scene = value(d, "scene_name", "sceneName", default="New scene")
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

    def on_replay_buffer_saved(data):
        emit(cfg, "obs.replay_saved", "normal", "Replay buffer saved", "success")

    callbacks = [on_stream_state_changed, on_record_state_changed, on_current_program_scene_changed,
                 on_input_mute_state_changed, on_replay_buffer_saved]
    client.callback.register(callbacks)
    try:
        with urlopen(cfg["event_hub"].rstrip("/") + "/v1/health", timeout=2) as r:
            r.read()
        LOG.info("Connected to Rubber Ring event hub at %s", cfg["event_hub"])
    except URLError as exc:
        LOG.warning("Event hub is not reachable yet: %s", exc)
    set_integration(cfg, "connected")
    LOG.info("Listening to OBS WebSocket at %s:%s", cfg["host"], cfg["port"])
    try:
        while True:
            time.sleep(1)
    except KeyboardInterrupt:
        LOG.info("Stopping OBS Companion")
    finally:
        try:
            client.disconnect()
        except Exception:
            pass
        try:
            emit(cfg, "obs.companion_disconnected", "low", "OBS Companion disconnected")
            set_integration(cfg, "disconnected")
        except Exception:
            pass


if __name__ == "__main__":
    main()
