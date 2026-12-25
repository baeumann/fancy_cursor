# Rubber Ring Follower

Rubber Ring Follower is a Windows desktop cursor overlay with a local browser control panel and optional add-ons for Twitch, chat, audio visualization, OBS Studio and reminders.

The project uses **one base application and one loopback API**. Add-ons run as separate processes, but they do not start their own overlay server or web control panel. Each add-on contributes its own settings fields and actions to the base application's **Add-ons** section when its process connects. The launcher catalogue in `addons/manifest.json` only describes how to find and start it.

## Add-ons in the base control panel

Open the Rubber Ring control panel (the app opens it automatically) and scroll to **Add-ons**. Each installed add-on gets the same controls:

- Start / Stop its separate process.
- Save its own settings in the base control panel.
- Choose whether it starts automatically with Rubber Ring.
- Run add-on-specific actions supplied by the add-on itself at runtime.
- See whether the process is running, connected, stopped or reporting an error.

The UI is generated from each add-on's runtime registration schema. It is not hard-coded into the main app or launcher catalogue. Supported setting types are `text`, `password`, `number`, `checkbox`, `select` and `json` (for structured advanced settings). Password values are stored locally, are never returned to the browser UI, and a blank password field retains the saved value.

### OBS Studio Companion

`RubberRingOBSCompanion` is a normal add-on, just like Twitch and the Audio Visualizer. It is a separate executable managed by the generic Add-ons section. Its OBS host, WebSocket port, password, optional microphone filter, notification duration and sound preference are configured there. The **Add / update transparent cursor source** action is also contributed by the OBS process when it registers with the base app.

To use it:

1. In OBS, open **Tools → WebSocket Server Settings**, enable the WebSocket server and set a password.
2. In Rubber Ring's **Add-ons** section, enter the OBS host, port and password, save the settings, then start **OBS Studio Companion**.
3. Run **Add / update transparent cursor source**. This inserts a Browser Source called `Rubber Ring Cursor` into the active scene.
4. Keep that Browser Source background transparent. Do not apply a Chroma Key filter.

The Browser Source URL is `http://127.0.0.1:8765/obs/`. It is served by the **main Rubber Ring application** on the same local server as the control panel and add-on API. The OBS Companion does not start a web server. The Browser Source uses an alpha-transparent WebGL2 renderer with a Canvas fallback; cursor coordinates and button state are supplied by the base application. The companion defines its settings and source-creation action in `obs/companion.py` and registers them after launch.

The companion listens for OBS WebSocket v5 events and posts notifications to the base API. Mappings include stream start/stop/errors, recording start/stop, scene changes, microphone mute/unmute and replay-buffer saves. If OBS is closed or restarted, the companion stays running and retries the connection with a backoff delay.

For a manual Windows diagnostic launch, rebuild the add-on and run it from Command Prompt:

```bat
cd dist\obs-companion
RubberRingOBSCompanion.exe --verbose
```

The diagnostic build uses a visible console when launched manually. If OBS is not available, you should see connection/retry messages and the process should remain running. When launched from the Rubber Ring Add-ons panel, its console is hidden and output is written to the add-on log under the Rubber Ring user-data folder. A direct manual launch does not register UI controls with the base app; start it from the Add-ons panel when you want its settings/actions shown there.

To rebuild only the companion after changing it:

```powershell
python build_rubber_ring.py --obs-companion
```

### Reminder Scheduler

`RubberRingScheduler` is also a separate add-on executable. The reminder editor and reminder storage stay in the main Rubber Ring control panel; the scheduler process only checks for due reminders through the base API. It does not own a web server, overlay or reminder database. It defines its own polling interval control in `scheduler_addon.py` and registers it after connecting. It is enabled for automatic startup by default and can be stopped or reconfigured like every other add-on.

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

See [`addons/README.md`](addons/README.md) for the launcher catalogue, runtime registration protocol, contributed settings UI, action buttons, process arguments, configuration file handling and shared API contract. The intended pattern is:

1. Keep the add-on as its own executable/process.
2. Add only its launch metadata to `addons/manifest.json`.
3. Define its own `ADDON_MANIFEST` settings/actions beside its implementation.
4. Call `register_addon(ADDON_MANIFEST)` when the add-on starts.
5. Read its settings file and use the base API for events or shared state.
6. Do not create a second overlay server or separate configuration web app.

The base app passes `--api-url`, `--config` and `--log-file` to add-ons marked `pass_config: true`. It also sets `RUBBER_RING_BASE_URL`, `RUBBER_RING_ADDON_ID`, `RUBBER_RING_ADDON_CONFIG`, `RUBBER_RING_ADDON_REGISTRATION_TOKEN` and `RUBBER_RING_ADDON_REGISTER_URL`. The registration token is unique to the running process; the add-on SDK uses it to send its UI schema to the base app. One-shot actions receive the same launch context plus their action-specific arguments.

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

The workflow `retry-unstarted-macos.yml` handles a known GitHub-hosted macOS runner allocation issue. It retries the workflow (up to four additional attempts) only when a macOS job is marked cancelled before running any steps, and only when no job has a real build-failure conclusion. It does not change ARM64 targeting or hide compiler errors. GitHub has reported that this allocation issue can affect multiple macOS labels, so changing `macos-latest` to another label is not a dependable fix.

## Tests

```powershell
python -m pytest -q
python -m py_compile rubber_ring_web.pyw scheduler_addon.py obs/companion.py build_rubber_ring.py
```

Unit tests cover the add-on manager, settings redaction and validation, shared runtime, scheduler polling, OBS Browser Source setup and release validation. A real OBS WebSocket connection and a Windows Nuitka executable build should still be smoke-tested on their target machines before publishing a release.
