# Rubber Ring Follower

Rubber Ring Follower is a Windows desktop cursor overlay and a small **platform** for add-ons. The base app does only what a platform should: it draws the overlay, shows notification cards, plays sounds, serves the local control panel and one loopback API. Everything else (Twitch, chat, audio visualization, OBS Studio, reminders) is an add-on.

There are two ways to bring an add-on to the platform:

1. **Drop it into the `addons/` folder.** Rubber Ring finds it, lists it, and can start and stop it.
2. **Connect over HTTP.** Any program that is already running (any language, started by anyone) calls `POST /v1/addons/connect` on the Rubber Ring API. No folder is needed.

In both cases the add-on's own controls (settings and buttons) appear in the **Add-ons** section of the web panel while it is connected and disappear when it leaves. **Add-ons close together with Rubber Ring**: when you quit it they are told to shut down, add-ons it launched are stopped (on Windows they also die with it if it crashes), and an add-on that loses Rubber Ring for 20 seconds ends itself.

The base has no built-in add-on catalogue, no reminder list and no per-add-on code.

Add-ons run as separate processes and never start their own overlay server or control panel: the base app is the only HTTP server.

## Add-ons in the base control panel

Open the Rubber Ring control panel (the app opens it automatically) and scroll to **Add-ons**. Each installed add-on gets the same controls:

- Start / Stop its separate process (an add-on that connected over HTTP shows **Disconnect** instead).
- Save its own settings in the base control panel.
- Run add-on-specific actions supplied by the add-on itself at runtime.
- See whether the process is running, connected, stopped or reporting an error.

The UI is generated only from a running add-on's registration schema. The base app has no list of integration names, no per-add-on configuration code and no static manifest to maintain. It discovers files in `addons/`, shows a generic file/package row, and renders the settings/actions that the executable itself registers after it connects. Supported setting types are `text`, `password`, `number`, `checkbox`, `select`, `json` and `list` (an editable table, used for example by the reminder list). Saved settings are pushed to a connected add-on immediately. Passwords are stored locally, never returned to the browser UI, and a blank password field retains the saved value.

For a manual install, create `addons/<your-addon-id>/` beside `RubberRingFollower.exe` and copy the add-on executable plus any DLL dependencies into that folder. `.exe` (Windows) and executable `.bin` (Linux/macOS) files can be started. `.dll`, `.so` and `.dylib` files are shown as package files/dependencies; they are not executed directly. A native library needs an executable host or a defined native plug-in ABI. Nested dependencies remain grouped under their add-on's first folder.

### OBS Studio Companion

`RubberRingOBSCompanion` is a normal add-on, just like Twitch and the Audio Visualizer. It is a separate executable managed by the generic Add-ons section. Its OBS host, WebSocket port, password, optional microphone filter, notification duration and sound preference are configured there. The **Add / update full Rubber Ring overlay** action is also contributed by the OBS process when it registers with the base app.

To use it:

1. In OBS, open **Tools → WebSocket Server Settings**, enable the WebSocket server and set a password.
2. In Rubber Ring's **Add-ons** section, enter the OBS host, port and password, save the settings, then start **OBS Studio Companion**.
3. Run **Add / update full Rubber Ring overlay**. This inserts a Browser Source called `Rubber Ring Cursor` into the active scene.
4. Keep that Browser Source background transparent. Do not apply a Chroma Key filter.

The Browser Source URL is `http://127.0.0.1:8765/obs/?rr=full-alpha-v4`. The version query refreshes older OBS Browser Sources when you run the action again. It is served by the **main Rubber Ring application** on the same local server as the control panel and add-on API. The OBS Companion does not start a web server. The Browser Source uses a transparent Canvas 2D surface with per-pixel alpha. It receives the base application's live visual-layer snapshot and renders the complete cursor effect: the animated ring glyphs, horizontal text, pixel sprite/map, visualizer cells, Twitch chat bubbles, toast notifications, GPU dust particles and click ripples. It is not a desktop-window capture and does not use a colour key. Add it above your game/display capture in the OBS scene. After updating Rubber Ring, run the add-on action again (or right-click the Browser Source and choose Refresh cache) to load the latest renderer. The companion defines its settings and source-creation action in `obs/companion.py` and registers them after launch.

The companion listens for OBS WebSocket v5 events and posts notifications to the base API. Mappings include stream start/stop/errors, recording start/stop, scene changes, microphone mute/unmute and replay-buffer saves. If OBS is closed or restarted, the companion stays running and retries the connection with a backoff delay.

#### Optional: OBS Window Capture of the desktop overlay

The desktop OpenGL/Pyglet smoke effect uses 256×256 domain-warped noise textures, twelve irregular puff variants, dense overlapping billows and a few fast edge wisps. It appears as a compact, high-opacity burst and dissolves in roughly one second. Puffs are sized per source point so text and pixel-map effects get visible smoke around each new element. Linear/mipmap filtering keeps the larger puffs smooth on high-DPI displays. Textures are generated in pure Python, cached by seed and uploaded once per renderer. The original fine-dust fallback remains available if the optional GPU renderer or smoke texture setup is unavailable.

The desktop OpenGL/Pyglet backend requests an 8-bit alpha framebuffer and clears it to transparent. You can try capturing its window directly in OBS on Windows: add **Window Capture**, select `Rubber Ring Follower GPU Overlay`, choose **Modern (WGC)** or **Automatic**, enable **Allow Transparency**, and enable **Premultiplied Alpha**. If the edges look dark or fringed, toggle Premultiplied Alpha and compare. Disable **Capture Cursor** if OBS adds an unwanted system pointer.

This route is hardware/capture-method dependent and is not guaranteed for every GPU/driver. It only applies when Rubber Ring is using the Pyglet/OpenGL renderer. The Tk fallback uses the Windows transparent-colour key and cannot provide equivalent per-pixel alpha. For predictable results, use the Browser Source above: OBS documents Browser Source as available on Windows, macOS and Linux, with transparent background CSS by default. See the [OBS Browser Source guide](https://obsproject.com/kb/browser-source) and [Window Capture guide](https://obsproject.com/kb/window-capture-sources).

For a manual Windows diagnostic launch, rebuild the add-on and run it from Command Prompt:

```bat
cd dist\obs-companion
RubberRingOBSCompanion.exe --verbose
```

The diagnostic build uses a visible console when launched manually. If OBS is not available, you should see connection/retry messages and the process should remain running. When launched from the Rubber Ring Add-ons panel, its console is hidden and output is written to the add-on log under the Rubber Ring user-data folder. A manual launch connects over HTTP: its settings and actions appear in the panel while it runs (and it uses the same saved settings), and it closes when you quit Rubber Ring.

To rebuild only the companion after changing it:

```powershell
python build_rubber_ring.py --obs-companion
```

### Reminder Scheduler

Reminders are **not part of the base app any more**. `RubberRingScheduler` (`scheduler_addon.py`) owns them: its reminder table (title, time, repeat daily / weekdays / one time, date, sound, on/off) appears in the Add-ons section while it runs, and when a reminder is due it asks the platform to show a notification card with `POST /v1/toast`. One-time reminders switch themselves off after they fired. Start it from the panel, or run `python scheduler_addon.py` by hand. Reminders saved by older versions (`alerts.json`) are taken over the first time it starts.

Because a PC is not always on at 08:00, the scheduler **catches up**: a reminder that was missed fires up to *Catch up for (minutes)* later (default 10) and never more than once a day; a reminder you create after its time today is not fired late. The panel buttons **Test** (show a card now) and **Snooze last** (repeat the last reminder after *Snooze minutes*, default 10) are there for checking and for "not now". A toast that could not be shown is retried.

### Other add-ons

- **Twitch Alerts** — separate Twitch EventSub integration.
- **Twitch Chat Overlay** — optional chat bubbles, independent of Twitch Alerts.
- **Audio Visualizer** — optional audio spectrum overlay.

## One local API

The main application serves its control panel, add-on endpoints, notification and sound services, diagnostics, monitor profiles and OBS Browser Source from `http://127.0.0.1:8765/`. No add-on opens a second listener.

Useful routes for add-on developers:

- `GET /health` — base application health.
- `GET /addons` — add-on list, contributed settings schema and process state.
- `GET /addons/{id}/log?lines=200` — the tail of an add-on's log file (the panel's **Log** button; connected programs without a log file get a short explanation).
- `POST /addons/{id}/config` — save settings contributed by the running add-on.
- `POST /addons/{id}/start` and `POST /addons/{id}/stop` — start or stop a discovered executable.
- `POST /addons/{id}/actions/{action}` — execute an action contributed during runtime registration.
- `POST /v1/events` — submit a priority-aware, source-owned notification.
- `DELETE /v1/events?source_id={id}` — clear only that source's notifications.
- `POST /v1/position` — update cursor coordinates and button state.
- `GET /v1/state`, `GET /v1/profiles`, `GET /v1/diagnostics` — read shared state and diagnostics.
- `POST /v1/toast` — show a notification card: `{"title": "...", "label": "REMINDER", "time": "12:30", "sound": "chime", "duration": 8, "color": "#FF8800"}` (only `title` is required; `sound` may be a preset or `none`; `duration` is 1-60 seconds, default 12; `color` is the `#RRGGBB` accent, default `#00FFAA`). The card appears in a puff of soft, GPU-style smoke tinted with the accent colour; the OBS Browser Source draws the same puffs as soft gradients.
- `GET /v1/health` — status, `version`, `api_version` (the add-on API level; add-ons may check it), uptime and `addon_config_dir`.
- `POST /v1/addons/connect` — connect a running program as an add-on (see below).

The API binds to loopback. Do not expose it to a LAN or the public internet without adding authentication and access controls.

## Add-on developer contract

See [`addons/README.md`](addons/README.md) for the drop-in folder layout, runtime registration protocol, contributed settings UI, action buttons, configuration file handling and shared API contract. The intended pattern is:

1. Keep the add-on as its own executable/process.
2. Place its executable (and any DLL dependencies) in `addons/<addon-id>/`.
3. Define its own `ADDON_MANIFEST` settings/actions beside its implementation.
4. Call `connect_addon(ADDON_MANIFEST, addon_id="my-addon")` when the add-on starts (Python; other languages use the HTTP calls in `addons/README.md`).
5. Read its settings file and use the base API for events or shared state.
6. Do not create a second overlay server or separate configuration web app.

The base app passes `--api-url`, `--config` and `--log-file` to the discovered executable. It also sets `RUBBER_RING_BASE_URL`, `RUBBER_RING_ADDON_ID`, `RUBBER_RING_ADDON_CONFIG`, `RUBBER_RING_ADDON_REGISTRATION_TOKEN` and `RUBBER_RING_ADDON_REGISTER_URL`. The registration token is unique to the running process; the add-on SDK uses it to send its UI schema to the base app. One-shot actions receive the same launch context plus their action-specific arguments. A program that was not started by Rubber Ring needs none of this: it connects over HTTP, and `GET /v1/health` tells it where the panel keeps its settings file.

### Who can use the API

The API is for programs on the same PC. It listens on `127.0.0.1` only and local programs do not log in, with these protections:

- **Web pages are refused.** Every request is checked: the `Host` header must be this server's loopback address (this stops DNS-rebinding), a browser `Origin` from another site is refused, and so is `Sec-Fetch-Site: cross-site`. A page open in your browser therefore cannot send events, toasts or add-on commands to Rubber Ring. Programs that do not send browser headers (scripts, `curl`, the add-on SDK) work as before.
- **A new HTTP add-on has to be allowed once.** A program that connects over HTTP shows up in the Add-ons panel as *waiting for your decision*; until you press **Allow** its settings and controls stay hidden and nothing is shared with it. The decision is remembered per add-on id (**Forget add-on decisions** resets it). Add-ons that Rubber Ring started itself from the `addons` folder are trusted.
- A live add-on id cannot be taken over by another program without its session token.

Be clear about the limit: this protects against impostors, accidents and web pages. It does **not** protect against malware that already runs as you; such a program can call the same local endpoints (including *Allow*) that the panel uses.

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

The GitHub workflow `tests.yml` runs the suite on Windows, Linux (with a virtual display for the OpenGL tests) and macOS, and builds and runs the C# sample. `tests/test_windows_job.py` only runs on Windows and checks that closing the job object kills an adopted add-on process.

Unit tests cover filesystem add-on discovery, runtime registration, HTTP connections (connect, settings push, actions, disconnect, expiry, closing together with Rubber Ring), the `list` setting type, settings redaction and validation, the Origin/Host guard, the approval flow, toast options, the log endpoint, the smoke effect (texture, flow field, particle life cycle, real OpenGL canvas when a display exists), the sample add-ons (Node.js and plain Python run as real programs, manifests validated against `addons/manifest.schema.json`), shared runtime, the Reminder Scheduler, OBS Browser Source setup and release validation. A real OBS WebSocket connection and a Windows Nuitka executable build should still be smoke-tested on their target machines before publishing a release.
