# Add-on UI contribution interface

Rubber Ring add-ons are independent processes. The base app owns the only HTTP server and the only browser control panel. An add-on contributes its controls **when it connects**; it does not host a settings page and does not need a hand-maintained settings section in `addons/manifest.json`.

## 1. Launcher catalogue vs. runtime UI

`addons/manifest.json` is only the launcher catalogue. It tells the base app how to find an add-on executable or source file, whether it should auto-start, and whether it needs the standard `--api-url`, `--config` and `--log-file` arguments. It does not describe the add-on's settings UI.

Each add-on declares its own controls in its source code and registers them with the base app after startup. For example:

```python
from rubber_ring.addon_sdk import register_addon

ADDON_MANIFEST = {
    "name": "Example Add-on",
    "description": "Connects an external service to Rubber Ring.",
    "settings": [
        {"key": "host", "label": "Service host", "type": "text", "default": "127.0.0.1"},
        {"key": "port", "label": "Port", "type": "number", "default": 9000, "min": 1, "max": 65535, "step": 1},
        {"key": "token", "label": "Access token", "type": "password", "default": "", "secret": True},
        {"key": "enabled", "label": "Enable notifications", "type": "checkbox", "default": True},
        {"key": "quality", "label": "Quality", "type": "select", "default": "balanced", "options": [
            {"value": "balanced", "label": "Balanced"},
            {"value": "smooth", "label": "Smooth"}
        ]}
    ],
    "actions": [
        {"id": "test-connection", "label": "Test connection", "args": ["--test-connection"]}
    ]
}

# Call this once the add-on starts. The manager injects the registration token.
register_addon(ADDON_MANIFEST)
```

The base UI automatically renders its contributed settings and actions. After its first successful registration, the schema is cached locally so the controls remain visible if the add-on is stopped or Rubber Ring is restarted.

## 2. Supported controls

| Type | Control | Optional properties |
|---|---|---|
| `text` | Text input | `max_length`, `wide`, `placeholder` |
| `password` | Password input | `secret: true` hides the saved value and preserves it when left blank |
| `number` | Number input | `min`, `max`, `step` |
| `checkbox` | Checkbox | `default` |
| `select` | Dropdown | `options: [{"value":"...", "label":"..."}]` |
| `json` | Large JSON editor | Validated JSON object, up to 16 KiB |

Every add-on also gets the standard Start, Stop, automatic-start and Save settings controls. Settings are persisted under the current user's Rubber Ring application-data directory in `addons/<addon-id>.json`. Secret values are never sent back to the browser panel.

When a running add-on with `pass_config: true` has its settings changed, the manager restarts it so the process can reload the updated config file.

## 3. Registration contract

When the base app starts an add-on, it supplies:

```text
RUBBER_RING_BASE_URL
RUBBER_RING_ADDON_ID
RUBBER_RING_ADDON_CONFIG
RUBBER_RING_ADDON_REGISTRATION_TOKEN
RUBBER_RING_ADDON_REGISTER_URL
```

The SDK sends `POST /v1/addons/register` with the add-on ID and UI schema, authenticated by the `X-Rubber-Ring-Addon-Token` header. The token is random per process lifetime and is invalidated when the add-on stops. Add-ons should not invent their own registration tokens or expose this endpoint outside loopback.

If an add-on is manually launched without the base app's token, it can still run as a standalone process but it cannot register controls in the base UI. Start it through Rubber Ring's Add-ons panel to enable UI registration.

## 4. Actions

Actions declared by the add-on are rendered as buttons in its card. The manager runs the add-on executable as a short-lived process with the action's string-list `args`, the same base API URL, config path and a short timeout. Do not put shell fragments in action arguments; they are passed as an argument list, not interpreted by a shell.

## 5. Shared API

Use `POST /v1/events` to send a notification. Include a stable `source_id` so one add-on can clear only its own events:

```json
{
  "event": "example.connected",
  "source_id": "example-addon",
  "priority": "normal",
  "layers": {"ring": true, "particles": true, "toast": true},
  "duration": 5,
  "text": "Example service connected",
  "sound": "success"
}
```

Other integrations can use `POST /v1/position`, `GET /v1/state`, and `GET /v1/diagnostics`. The Scheduler and OBS Companion use the same base API and do not create another listener, overlay or configuration website.

## 6. Build and install

Add the add-on's launcher metadata to `addons/manifest.json`, add a target to `build_rubber_ring.py`, and add its platform artifacts to `.github/workflows/build.yml` and `release-manifest.json`. Include `rubber_ring` in standalone/frozen builds if the add-on imports `rubber_ring.addon_sdk`.

Place the executable in its declared `binary` / `binary_unix` subfolder beside `RubberRingFollower.exe` (or its platform equivalent).


### Runtime liveness and controls

Each add-on registers its own UI schema when the base app launches it. The SDK
then sends an authenticated heartbeat every four seconds. The base app removes
the contributed controls and actions when the process exits or no heartbeat is
received for 15 seconds. User configuration remains saved; secret values stay
redacted from API responses. Rebuild each add-on after changing the SDK so it
contains the heartbeat client.
