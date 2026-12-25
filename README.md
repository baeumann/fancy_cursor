# Rubber Ring Follower

Rubber Ring Follower is a Windows desktop cursor overlay with a local browser control panel and optional add-ons for Twitch, chat, audio visualization, OBS Studio and reminders.

The project uses **one base application and one loopback API**. Add-ons run as separate processes, but they do not start their own overlay server or web control panel. Each add-on contributes its own settings fields and actions to the base application's **Add-ons** section when its process connects. The base app discovers executable files in its `addons/` folder; there is no built-in add-on catalogue.

## Add-ons in the base control panel

Open the Rubber Ring control panel (the app opens it automatically) and scroll to **Add-ons**. Each installed add-on gets the same controls:

- Start / Stop its separate process.
- Save its own settings in the base control panel.
- Run add-on-specific actions supplied by the add-on itself at runtime.
- See whether the process is running, connected, stopped or reporting an error.

The UI is generated only from a running add-on's registration schema. The base app has no list of integration names, no per-add-on configuration code and no static manifest to maintain. It discovers files in `addons/`, shows a generic file/package row, and renders the settings/actions that the executable itself registers after it connects. Supported setting types are `text`, `password`, `number`, `checkbox`, `select` and `json`. Passwords are stored locally, never returned to the browser UI, and a blank password field retains the saved value.

For a manual install, create `addons/<your-addon-id>/` beside `RubberRingFollower.exe` and copy the add-on executable plus any DLL dependencies into that folder. `.exe` (Windows) and executable `.bin` (Linux/macOS) files can be started. `.dll`, `.so` and `.dylib` files are shown as package files/dependencies; they are not executed directly. A native library needs an executable host or a defined native plug-in ABI. Nested dependencies remain grouped under their add-on's first folder.

### OBS Studio Companion

`RubberRingOBSCompanion` is a normal add-on, just like Twitch and the Audio Visualizer. It is a separate executable managed by the generic Add-ons section. Its OBS host, WebSocket port, password, optional microphone filter, notification duration and sound preference are configured there. The **Add / update full Rubber Ring overlay** action is also contributed by the OBS process when it registers with the base app.

To use it:

1. In OBS, open **Tools → WebSocket Server Settings**, enable the WebSocket server and set a password.
2. In Rubber Ring's **Add-ons** section, enter the OBS host, port and password, save the settings, then start **OBS Studio Companion**.
3. Run **Add / update full Rubber Ring overlay**. This inserts a Browser Source called `Rubber Ring Cursor` into the active scene.
4. Keep that Browser Source background transparent. Do not apply a Chroma Key filter.

The Browser Source URL is `http://127.0.0.1:8765/obs/?rr=full-alpha-v3`. The version query refreshes older OBS Browser Sources when you run the action again. It is served by the **main Rubber Ring application** on the same local server as the control panel and add-on API. The OBS Companion does not start a web server. The Browser Source uses a transparent Canvas 2D surface with per-pixel alpha. It receives the base application's live visual-layer snapshot and renders the complete cursor effect: the animated ring glyphs, horizontal text, pixel sprite/map, visualizer cells, Twitch chat bubbles, toast notifications, GPU dust particles and click ripples. It is not a desktop-window capture and does not use a colour key. Add it above your game/display capture in the OBS scene. After updating Rubber Ring, run the add-on action again (or right-click the Browser Source and choose Refresh cache) to load the latest renderer. The companion defines its settings and source-creation action in `obs/companion.py` and registers them after launch.

The companion listens for OBS WebSocket v5 events and posts notifications to the base API. Mappings include stream start/stop/errors, recording start/stop, scene changes, microphone mute/unmute and replay-buffer saves. If OBS is closed or restarted, the companion stays running and retries the connection with a backoff delay.

#### Optional: OBS Window Capture of the desktop overlay

The desktop OpenGL/Pyglet backend requests an 8-bit alpha framebuffer and clears it to transparent. You can try capturing its window directly in OBS on Windows: add **Window Capture**, select `Rubber Ring Follower GPU Overlay`, choose **Modern (WGC)** or **Automatic**, enable **Allow Transparency**, and enable **Premultiplied Alpha**. If the edges look dark or fringed, toggle Premultiplied Alpha and compare. Disable **Capture Cursor** if OBS adds an unwanted system pointer.

This route is hardware/capture-method dependent and is not guaranteed for every GPU/driver. It only applies when Rubber Ring is using the Pyglet/OpenGL renderer. The Tk fallback uses the Windows transparent-colour key and cannot provide equivalent per-pixel alpha. For predictable results, use the Browser Source above: OBS documents Browser Source as available on Windows, macOS and Linux, with transparent background CSS by default. See the [OBS Browser Source guide](https://obsproject.com/kb/browser-source) and [Window Capture guide](https://obsproject.com/kb/window-capture-sources).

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

`RubberRingScheduler` is also a separate add-on executable. The reminder editor and reminder storage stay in the main Rubber Ring control panel; the scheduler process only checks for due reminders through the base API. It does not own a web server, overlay or reminder database. It defines its own polling interval control in `scheduler_addon.py` and registers it after connecting. It can be started or stopped like every other discovered executable; its polling interval is contributed by the Scheduler after it connects.

### Other add-ons

- **Twitch Alerts** — separate Twitch EventSub integration.
- **Twitch Chat Overlay** — optional chat bubbles, independent of Twitch Alerts.
- **Audio Visualizer** — optional audio spectrum overlay.

## One local API

The main application serves its control panel, add-on management endpoints, reminder endpoint, diagnostics, monitor profiles and OBS Browser Source from `http://127.0.0.1:8765/`. No add-on opens a second listener.

Useful routes for add-on developers:

- `GET /health` — base application health.
- `GET /addons` — add-on list, contributed settings schema and process state.
- `POST /addons/{id}/config` — save settings contributed by the running add-on.
- `POST /addons/{id}/start` and `POST /addons/{id}/stop` — start or stop a discovered executable.
- `POST /addons/{id}/actions/{action}` — execute an action contributed during runtime registration.
- `POST /v1/events` — submit a priority-aware, source-owned notification.
- `DELETE /v1/events?source_id={id}` — clear only that source's notifications.
- `POST /v1/position` — update cursor coordinates and button state.
- `GET /v1/state`, `GET /v1/profiles`, `GET /v1/diagnostics` — read shared state and diagnostics.
- `POST /alerts/claim-due` — claim due reminders (used by the Reminder Scheduler).

The API binds to loopback. Do not expose it to a LAN or the public internet without adding authentication and access controls.

## Add-on developer contract

See [`addons/README.md`](addons/README.md) for the drop-in folder layout, runtime registration protocol, contributed settings UI, action buttons, configuration file handling and shared API contract. The intended pattern is:

1. Keep the add-on as its own executable/process.
2. Place its executable (and any DLL dependencies) in `addons/<addon-id>/`.
3. Define its own `ADDON_MANIFEST` settings/actions beside its implementation.
4. Call `register_addon(ADDON_MANIFEST)` when the add-on starts.
5. Read its settings file and use the base API for events or shared state.
6. Do not create a second overlay server or separate configuration web app.

The base app passes `--api-url`, `--config` and `--log-file` to the discovered executable. It also sets `RUBBER_RING_BASE_URL`, `RUBBER_RING_ADDON_ID`, `RUBBER_RING_ADDON_CONFIG`, `RUBBER_RING_ADDON_REGISTRATION_TOKEN` and `RUBBER_RING_ADDON_REGISTER_URL`. The registration token is unique to the running process; the add-on SDK uses it to send its UI schema to the base app. One-shot actions receive the same launch context plus their action-specific arguments.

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

The build script places add-on binaries in `dist/addons/<addon-id>/`. Put that `addons/` folder beside `RubberRingFollower.exe`. The Windows standalone ZIP also includes this folder when add-ons have been built. The base app discovers each executable from the filesystem; no hard-coded registry or manifest is required.

GitHub Actions builds Windows, Linux and macOS add-on binaries and validates the expected release files before publishing. The main overlay remains Windows-focused; non-Windows main builds are experimental compile checks. The native `obs/native_plugin` folder is an experimental libobs prototype and is not required for the Browser Source integration described above. OBS should use the `Rubber Ring Cursor` Browser Source for the full transparent effect stack. Window Capture is an optional alternative only when the main app is using its Pyglet OpenGL renderer; the Tk fallback uses Windows colour-key transparency and will not produce the same clean per-pixel alpha.

The workflow `retry-unstarted-macos.yml` handles a known GitHub-hosted macOS runner allocation issue. It retries the workflow (up to four additional attempts) only when a macOS job is marked cancelled before running any steps, and only when no job has a real build-failure conclusion. It does not change ARM64 targeting or hide compiler errors. GitHub has reported that this allocation issue can affect multiple macOS labels, so changing `macos-latest` to another label is not a dependable fix.

## Tests

```powershell
python -m pytest -q
python -m py_compile rubber_ring_web.pyw scheduler_addon.py obs/companion.py build_rubber_ring.py
```

Unit tests cover filesystem add-on discovery, runtime registration, settings redaction and validation, shared runtime, scheduler polling, OBS Browser Source setup and release validation. A real OBS WebSocket connection and a Windows Nuitka executable build should still be smoke-tested on their target machines before publishing a release.
