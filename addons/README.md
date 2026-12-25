# Add-on contribution interface

Rubber Ring add-ons are independent processes. They can add their own configuration controls to the main Rubber Ring control panel without hosting a web page or embedding UI code into the main desktop executable.

## 1. Register an add-on

Add a descriptor to `addons/manifest.json`:

```json
{
  "id": "example-addon",
  "name": "Example Add-on",
  "description": "Connects an external service to Rubber Ring.",
  "binary": "example-addon/ExampleAddon.exe",
  "binary_unix": "example-addon/ExampleAddon.bin",
  "source": "example_addon.py",
  "legacy_folder": "example-addon",
  "auto_start": false,
  "hide_console": true,
  "pass_config": true,
  "settings": [
    {"key": "host", "label": "Service host", "type": "text", "default": "127.0.0.1"},
    {"key": "port", "label": "Port", "type": "number", "default": 9000, "min": 1, "max": 65535, "step": 1},
    {"key": "token", "label": "Access token", "type": "password", "default": "", "secret": true},
    {"key": "enabled", "label": "Enable notifications", "type": "checkbox", "default": true},
    {"key": "quality", "label": "Quality", "type": "select", "default": "balanced", "options": [
      {"value": "balanced", "label": "Balanced"},
      {"value": "smooth", "label": "Smooth"}
    ]}
  ],
  "actions": [
    {"id": "test-connection", "label": "Test connection", "args": ["--test-connection"]}
  ]
}
```

The control panel automatically renders the `settings` fields and `actions` buttons. Supported types are:

| Type | Control | Optional properties |
|---|---|---|
| `text` | Text input | `max_length`, `wide` |
| `password` | Password input | `secret: true` hides the saved value and preserves it when left blank |
| `number` | Number input | `min`, `max`, `step` |
| `checkbox` | Checkbox | `default` |
| `select` | Dropdown | `options: [{"value":"...", "label":"..."}]` |
| `json` | Large JSON editor | Validated JSON object, up to 16 KiB |

Every add-on also gets an automatic-start checkbox and the same Start, Stop and Save settings controls. Settings are persisted under the current user's Rubber Ring application-data directory in `addons/<addon-id>.json`. Secret values are never sent back to the browser panel.

## 2. Process contract

For `pass_config: true`, the manager launches the executable with:

```text
--api-url http://127.0.0.1:8765
--config <user-config-file>
--log-file <user-log-file>
```

It also provides these environment variables:

```text
RUBBER_RING_BASE_URL
RUBBER_RING_ADDON_ID
RUBBER_RING_ADDON_CONFIG
```

The add-on should read its JSON configuration file at startup, log to the supplied log file, handle normal process termination and avoid opening another HTTP listener. Actions in the manifest are executed as short-lived processes with the same base arguments plus their declared `args`.

## 3. Shared API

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

Other integrations can use `POST /v1/position`, `GET /v1/state`, and `GET /v1/diagnostics`. The reminder scheduler uses the base app's `POST /alerts/claim-due` endpoint. The OBS Companion uses the same base event API and the base app's `http://127.0.0.1:8765/obs/` Browser Source; add-ons must not create another cursor overlay or event server.

## 4. Build and install

Add the add-on's build target to `build_rubber_ring.py` and its platform artifacts to `.github/workflows/build.yml` and `release-manifest.json`. The executable should be placed in its declared `binary` / `binary_unix` subfolder beside `RubberRingFollower.exe` (or its platform equivalent).
