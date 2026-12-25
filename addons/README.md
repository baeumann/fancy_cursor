# Drop-in add-ons

Rubber Ring does not contain a catalogue of known add-ons. It discovers files in the `addons/` directory next to the main executable.

## Folder layout

Use one subfolder per add-on. The folder name becomes its ID. Put the executable and any private DLLs beside it:

```text
RubberRingFollower.exe
addons/
  obs-companion/
    RubberRingOBSCompanion.exe
    obsws_python.dll        # example dependency; not launched by itself
  scheduler/
    RubberRingScheduler.exe
  my-addon/
    MyAddon.exe
    helper.dll
```

A `.exe` (Windows) or executable `.bin` (macOS/Linux) is shown as a discovered add-on file with a generic Start button. `.dll`, `.so`, and `.dylib` files in the same folder are shown as part of that add-on package and are available as normal native dependencies when the executable starts. A native-only library needs a small executable host or a defined native plug-in ABI; Rubber Ring will not blindly load arbitrary DLLs into the base process. There is no built-in list of OBS, Twitch, Scheduler or other plug-ins.

## Runtime registration

The base app discovers and starts a selected executable and injects these environment variables:

- `RUBBER_RING_BASE_URL`
- `RUBBER_RING_ADDON_ID`
- `RUBBER_RING_ADDON_CONFIG`
- `RUBBER_RING_ADDON_REGISTRATION_TOKEN`
- `RUBBER_RING_ADDON_REGISTER_URL`

The add-on declares its own controls in its source code and registers them after connecting:

```python
from rubber_ring.addon_sdk import register_addon

ADDON_MANIFEST = {
    "name": "Example Add-on",
    "description": "My integration settings live in the Rubber Ring panel.",
    "settings": [
        {"key": "host", "label": "Host", "type": "text", "default": "127.0.0.1"},
        {"key": "port", "label": "Port", "type": "number", "default": 4455, "min": 1, "max": 65535},
        {"key": "password", "label": "Password", "type": "password", "default": "", "secret": True},
        {"key": "enabled", "label": "Enable", "type": "checkbox", "default": True},
    ],
    "actions": [
        {"id": "test-connection", "label": "Test connection", "args": ["--test-connection"]}
    ],
}

# The base app injects the add-on ID and one-process registration token.
register_addon(ADDON_MANIFEST)
```

The base app knows only the generic schema types; it does not know which integration is registering or what its fields mean. The contributed controls appear immediately after this registration succeeds. The base app knows only the generic control schema; the add-on defines its own name, descriptions, fields and actions. The SDK sends an authenticated heartbeat every four seconds. If the process exits, its file is removed, or heartbeats stop for 12 seconds, its contributed controls disappear. The file row remains while the executable is present so the user can start it again. Settings stay on disk; password-like values are redacted from responses.

## Supported settings

| Type | Browser control | Properties |
|---|---|---|
| `text` | Text input | `default`, `max_length`, `wide`, `placeholder` |
| `password` | Password input | `default`, `secret: true` |
| `number` | Number input | `default`, `min`, `max`, `step` |
| `checkbox` | Checkbox | `default` |
| `select` | Dropdown | `options: [{"value":"...", "label":"..."}]` |
| `json` | JSON editor | Object values, up to 16 KiB |

Action buttons are likewise supplied by the add-on in its registration schema. They are executed as argument lists, not shell fragments.

## Shared API

Add-ons use the main application's single loopback API. They must not start another HTTP server or settings UI. Useful routes include:

- `GET /health`
- `GET /v1/state`
- `GET /v1/diagnostics`
- `POST /v1/events`
- `POST /chat`

Use a stable `source_id` when publishing notifications so an add-on can clear only its own events.

## Add-on developer requirements

- Use `register_addon()` after the base API is available.
- Keep the main add-on process alive while it provides integration functionality.
- Do not create another overlay server or browser settings page.
- Read configuration from the `--config` path / `RUBBER_RING_ADDON_CONFIG` environment variable.
- Write diagnostic output to the supplied log file; stdout/stderr are captured by the base process when launched there.
- Rebuild the executable after changing the SDK or registration schema.

## Build and install

`build_rubber_ring.py` copies each built executable into `dist/addons/<addon-id>/`. For a manual install, copy the folder under `dist/addons/` beside `RubberRingFollower.exe`. There is no `addons/manifest.json` and no add-on list to edit when adding a new executable.

## OBS output and transparency

The OBS Companion contributes an **Add / update full Rubber Ring overlay** action. It creates a Browser Source served by the base Rubber Ring HTTP server. The source renders the base application's live ring glyphs, horizontal text, pixel map, visualizer, Twitch chat bubbles, notifications, particles and click feedback on a Canvas 2D surface with per-pixel alpha. Do not apply Chroma Key. Place it above your game/display capture. Re-run the action after an update to refresh the Browser Source URL.

### Optional Windows desktop-window capture

If Rubber Ring is running with the Pyglet/OpenGL backend, the desktop overlay requests an 8-bit alpha framebuffer. In OBS, try **Window Capture** → `Rubber Ring Follower GPU Overlay`, **Modern (WGC)** or **Automatic**, **Allow Transparency** enabled, and **Premultiplied Alpha** enabled. Toggle premultiplied alpha if you see dark fringes. This is dependent on Windows capture, GPU and driver behaviour. The Tk fallback uses a colour key and is not equivalent to true per-pixel alpha. Use the Browser Source when consistent results are needed.
