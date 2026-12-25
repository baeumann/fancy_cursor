# Rubber Ring Follower

Rubber Ring Follower is a Windows desktop cursor overlay with a local browser control panel and optional add-ons for Twitch, chat, audio visualization, OBS Studio and reminders.

The project uses **one base application and one loopback API**. Add-ons run as separate processes, but they do not start their own overlay server or web control panel. Each add-on can contribute its own settings fields and actions to the base application's **Add-ons** section through `addons/manifest.json`.

## Add-ons in the base control panel

Open the Rubber Ring control panel (the app opens it automatically) and scroll to **Add-ons**. Each installed add-on gets the same controls:

- Start / Stop its separate process.
- Save its own settings in the base control panel.
- Choose whether it starts automatically with Rubber Ring.
- Run add-on-specific actions supplied by its manifest.
- See whether the process is running, connected, stopped or reporting an error.

The UI is generated from each add-on's `settings` and `actions` declarations in `addons/manifest.json`. Supported setting types are `text`, `password`, `number`, `checkbox`, `select` and `json` (for structured advanced settings). Password values are stored locally, are never returned to the browser UI, and a blank password field retains the saved value.

### OBS Studio Companion

`RubberRingOBSCompanion` is a normal add-on, just like Twitch and the Audio Visualizer. It is a separate executable managed by the generic Add-ons section. Its OBS host, WebSocket port, password, optional microphone filter, notification duration and sound preference are configured there. The **Add / update transparent cursor source** action is also contributed by the OBS add-on manifest.

To use it:

1. In OBS, open **Tools → WebSocket Server Settings**, enable the WebSocket server and set a password.
2. In Rubber Ring's **Add-ons** section, enter the OBS host, port and password, save the settings, then start **OBS Studio Companion**.
3. Run **Add / update transparent cursor source**. This inserts a Browser Source called `Rubber Ring Cursor` into the active scene.
4. Keep that Browser Source background transparent. Do not apply a Chroma Key filter.

The Browser Source URL is `http://127.0.0.1:8765/obs/`. It is served by the **main Rubber Ring application** on the same local server as the control panel and add-on API. The OBS Companion does not start a web server. The Browser Source uses an alpha-transparent WebGL2 renderer with a Canvas fallback; cursor coordinates and button state are supplied by the base application.

The companion listens for OBS WebSocket v5 events and posts notifications to the base API. Mappings include stream start/stop/errors, recording start/stop, scene changes, microphone mute/unmute and replay-buffer saves. If OBS is closed or restarted, the companion retries the connection.

### Reminder Scheduler

`RubberRingScheduler` is also a separate add-on executable. The reminder editor and reminder storage stay in the main Rubber Ring control panel; the scheduler process only checks for due reminders through the base API. It does not own a web server, overlay or reminder database. It is enabled for automatic startup by default and can be stopped or reconfigured like every other add-on.

### Other add-ons

- **Twitch Alerts** — separate Twitch EventSub integration.
- **Twitch Chat Overlay** — optional chat bubbles, independent of Twitch Alerts.
- **Audio Visualizer** — optional audio spectrum overlay.

## One local API

The main application serves its control panel, add-on management endpoints, reminder endpoint, diagnostics, monitor profiles and OBS Browser Source from `http://127.0.0.1:8765/`. No add-on opens a second listener.

Useful routes for add-on developers:

- `GET /health` — base application health.
- `GET /addons` — add-on list, contributed settings schema and process state.
- `POST /addons/{id}/config` — save settings and the automatic-start preference.
- `POST /addons/{id}/start` and `POST /addons/{id}/stop` — manage an add-on process.
- `POST /addons/{id}/actions/{action}` — execute an action declared in that add-on's manifest.
- `POST /v1/events` — submit a priority-aware, source-owned notification.
- `DELETE /v1/events?source_id={id}` — clear only that source's notifications.
- `POST /v1/position` — update cursor coordinates and button state.
- `GET /v1/state`, `GET /v1/profiles`, `GET /v1/diagnostics` — read shared state and diagnostics.
- `POST /alerts/claim-due` — claim due reminders (used by the Reminder Scheduler).

The API binds to loopback. Do not expose it to a LAN or the public internet without adding authentication and access controls.

## Add-on developer contract

See [`addons/README.md`](addons/README.md) for the manifest format, contributed settings UI, action buttons, process arguments, configuration file handling and shared API contract. The intended pattern is:

1. Keep the add-on as its own executable/process.
2. Add its descriptor and UI schema to `addons/manifest.json`.
3. Read its settings file or arguments in the add-on process.
4. Use the base API for events, cursor state or other shared functionality.
5. Do not create a second overlay server or separate configuration web app.

The base app passes `--api-url`, `--config` and `--log-file` to add-ons marked `pass_config: true`. It also sets `RUBBER_RING_BASE_URL`, `RUBBER_RING_ADDON_ID` and `RUBBER_RING_ADDON_CONFIG` environment variables. One-shot actions receive the same arguments plus the action-specific arguments declared in the manifest.

## Build

Build the main app and all add-ons:

```powershell
python build_rubber_ring.py
```

Build only the main desktop application:

```powershell
python build_rubber_ring.py --main-only
```

Build an individual add-on:

```powershell
python build_rubber_ring.py --obs-companion
python build_rubber_ring.py --scheduler
python build_rubber_ring.py --audio-visualizer
python build_rubber_ring.py --twitch-addon
python build_rubber_ring.py --twitch-chat
```

Build output folders are `dist/obs-companion`, `dist/scheduler-addon`, `dist/audio-visualizer`, `dist/twitch-addon` and `dist/twitch-chat-addon`. For a local folder-based Windows deployment, put those add-on folders beside `RubberRingFollower.exe`. The manager also recognizes platform-qualified add-on executable filenames when an individual GitHub release asset has been extracted beside the main executable.

GitHub Actions builds Windows, Linux and macOS add-on binaries and validates the expected release files before publishing. The main overlay remains Windows-focused; non-Windows main builds are experimental compile checks. The native `obs/native_plugin` folder is an experimental libobs prototype and is not required for the Browser Source integration described above.

## Tests

```powershell
python -m pytest -q
python -m py_compile rubber_ring_web.pyw scheduler_addon.py obs/companion.py build_rubber_ring.py
```

Unit tests cover the add-on manager, settings redaction and validation, shared runtime, scheduler polling, OBS Browser Source setup and release validation. A real OBS WebSocket connection and a Windows Nuitka executable build should still be smoke-tested on their target machines before publishing a release.
