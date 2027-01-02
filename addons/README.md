# Drop-in add-ons

Rubber Ring is the platform; it does not contain any add-on. An add-on reaches it in one of two ways:

1. **Folder:** put it in `addons/<id>/` next to the main executable. Rubber Ring lists it and can start and stop it.
2. **HTTP:** start the program yourself (any language) and let it call `POST /v1/addons/connect`. No folder is needed.

Either way its controls appear in the web panel while it is connected and vanish when it leaves, and it closes when Rubber Ring is closed.

## Folder layout

Use one subfolder per add-on. The folder name becomes its ID. Put the executable and any private DLLs beside it:

```text
RubberRingFollower.exe
addons/
  addon-orbit/
    RubberRingAddonOrbit.exe
  obs-companion/
    RubberRingOBSCompanion.exe
  scheduler/
    RubberRingScheduler.exe
  my-addon/
    MyAddon.exe
    helper.dll
```

A `.exe` (Windows) or an executable file without extension or with `.bin` (macOS/Linux) is shown as a discovered add-on file with a generic Start button. `.dll`, `.so`, and `.dylib` files in the same folder are shown as part of that add-on package and are available as normal native dependencies when the executable starts. A native-only library needs a small executable host or a defined native plug-in ABI; Rubber Ring will not blindly load arbitrary DLLs into the base process. There is no built-in list of OBS, Twitch, Scheduler or other plug-ins.

## Folder add-ons: runtime registration

The base app discovers and starts a selected executable and injects these environment variables:

- `RUBBER_RING_BASE_URL`
- `RUBBER_RING_ADDON_ID`
- `RUBBER_RING_ADDON_CONFIG`
- `RUBBER_RING_ADDON_REGISTRATION_TOKEN`
- `RUBBER_RING_ADDON_REGISTER_URL`
- `RUBBER_RING_PARENT_PID`

The add-on declares its own controls in its source code and registers them after connecting:

```rust
use rr_sdk::{connect_addon, ConnectOptions};
use serde_json::json;

let manifest = json!({
    "name": "Example Add-on",
    "description": "My integration settings live in the Rubber Ring panel.",
    "settings": [
        {"key": "host", "label": "Host", "type": "text", "default": "127.0.0.1"},
        {"key": "port", "label": "Port", "type": "number", "default": 4455, "min": 1, "max": 65535},
        {"key": "password", "label": "Password", "type": "password", "default": "", "secret": true},
        {"key": "enabled", "label": "Enable", "type": "checkbox", "default": true},
    ],
    "actions": [
        {"id": "test-connection", "label": "Test connection", "args": ["--test-connection"]}
    ],
});

// Works in both modes: started by Rubber Ring (it injects the id and a one-process token)
// or started by hand (then the add-on connects over HTTP under the id you give).
let connection = connect_addon(
    manifest,
    ConnectOptions::new()
        .addon_id("example-addon")
        .on_action(|action, args| Ok(format!("ran {action} {args:?}"))),   // Ok(text) or Err(text) is shown in the panel
);
println!("{}", connection.config());   // the saved settings, secrets included (only the add-on sees those)
```

The Rust SDK is the `rr-sdk` crate (`crates/rr-sdk`, `use rr_sdk::...`; see its `API.md`).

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
| `list` | Editable table (add / remove rows) | `columns` (up to 12: `key`, `label`, `type` = `text` / `number` / `checkbox` / `select` / `time` / `date`, `options`, `default`, `max_length`), `max_rows` (up to 200). The value is a list of row objects, up to 64 KiB. |

Action buttons are likewise supplied by the add-on in its registration schema. They are executed as argument lists, not shell fragments.

## Connecting over HTTP (any language)

All calls go to the Rubber Ring API (default `http://127.0.0.1:8765`) with JSON bodies. After connecting, send the returned token in the header `X-Rubber-Ring-Addon-Token`.

1. `POST /v1/addons/connect` with `{"addon_id": "my-addon", "manifest": {...same schema as above...}}`. The reply contains `token`, `approval` (`approved` or `pending`), `api_version`, `config` (the saved settings, secrets included; empty while pending), `config_path`, `poll_wait_seconds` and `timeout_seconds`. The id must be 1-64 characters (`a-z`, `0-9`, `-`). While an id is connected nobody else can take it (`409`); a restarted program may reconnect as soon as the old connection timed out.
2. Repeat `GET /v1/addons/<id>/poll?wait=10` (long poll). It returns `{"messages": [...]}` and doubles as the keep-alive: **if you stop polling for 20 seconds the add-on disappears from the panel.** Message types:
   - `{"type": "config", "config": {...}}` the user saved new settings.
   - `{"type": "action", "request_id": "...", "action": "id", "args": [...]}` a button was pressed. Answer with `POST /v1/addons/<id>/results` and `{"request_id": "...", "ok": true, "output": "text shown in the panel"}` within 30 seconds. The `args` are handed to you; Rubber Ring never runs them.
   - `{"type": "approved", "config": {...}}` the user pressed **Allow** (see below); your settings are now shared.
   - `{"type": "denied"}` the user pressed **Deny**. Stop; connecting again is answered with `403` and `denied: true`.
   - `{"type": "disconnect"}` the user pressed Disconnect. Do not reconnect.
   - `{"type": "shutdown"}` Rubber Ring is quitting. Exit.
3. `GET /v1/addons/<id>/config` re-reads the settings; `POST /v1/addons/<id>/disconnect` leaves the panel.

**Approval.** The first time a program connects under an id, the panel shows *waiting for your decision* with **Allow** / **Deny**. Until then the program is connected (keep polling) but its settings, controls and config stay hidden and saving or actions are refused with `403`. The answer is remembered per id; **Forget add-on decisions** in the panel resets it. Add-ons that Rubber Ring launched from the `addons` folder are trusted and skip this.

**Browser requests are refused.** The server rejects requests whose `Host` is not its own loopback address, whose `Origin` is another site, or with `Sec-Fetch-Site: cross-site`. Native programs and scripts are not affected; do not send an `Origin` header yourself.

**Version.** `GET /v1/health` and the connect reply carry `api_version` (currently `1`). It only changes for breaking changes, so a program can check `api_version >= 1` and tell the user to update Rubber Ring if it is missing or lower.

Status codes: `400` invalid id or schema, `403` wrong token, denied, or request from a web page, `409` id already connected, `410` your session is gone (Rubber Ring restarted or you timed out: connect again), `504` the action was not answered in time.

```bash
curl -s -X POST http://127.0.0.1:8765/v1/addons/connect -H "Content-Type: application/json" \
     -d '{"addon_id":"hello","manifest":{"name":"Hello","settings":[{"key":"greeting","label":"Greeting","type":"text","default":"hi"}],"actions":[]}}'
curl -s -H "X-Rubber-Ring-Addon-Token: <token>" "http://127.0.0.1:8765/v1/addons/hello/poll?wait=10"
```

**Closing together with Rubber Ring.** When Rubber Ring quits it sends `shutdown` to every connected program and stops the folder add-ons it launched. A program that was connected and then cannot reach Rubber Ring for 20 seconds (it crashed) should exit as well; `rr_sdk::connect_addon` does both by default (`ConnectOptions::on_shutdown` lets the program stop cleanly, `exit_with_base(false)` is for a service that must outlive Rubber Ring). If Rubber Ring is not running yet when the program starts, the program just waits and connects later.

The API listens on `127.0.0.1` only and trusts programs on the same PC once they were allowed. Approval protects against impostors, mistakes and web pages, not against malware that already runs as you. Do not expose it to a network.

### Samples and schema

- `examples/addons/rust/` (Rust with `rr-sdk`; `cargo run`; `cargo test` runs it against the SDK's mock base), `examples/addons/node/hello-addon.mjs` (Node 18+) and `examples/addons/csharp/` (.NET 8; `dotnet run`) are complete add-ons: connect, wait for approval, settings, an action button, `disconnect`/`shutdown`/base-gone handling. The Rust sample is a standalone crate (not a member of the Rubber Ring workspace); the C# sample is compiled and run only by the `tests.yml` workflow; it was not run where this version was written.
- `addons/manifest.schema.json` is a JSON Schema (2020-12) of the manifest, for editors and for validating a manifest in tests (`"$schema": "./manifest.schema.json"`).

The panel's **Log** button shows the last lines of the add-on's log file (`GET /addons/<id>/log`); a program that connected over HTTP has no file there and keeps its own logs. Edits you have typed into an add-on's settings are kept when the panel redraws (for example because another add-on connected) until you press Save.

## Shared API

Add-ons use the main application's single loopback API. They must not start another HTTP server or settings UI. Useful routes include:

- `GET /health`
- `GET /v1/state`
- `GET /v1/diagnostics`
- `POST /v1/events`
- `POST /chat`
- `POST /v1/toast` (a notification card with an optional sound, `duration` 1-60 s and `color` `#RRGGBB`; use it for reminders, alarms and similar)

Use a stable `source_id` when publishing notifications so an add-on can clear only its own events.

## Add-on developer requirements

- Call `connect_addon()` once when the add-on starts (it waits for Rubber Ring by itself) and close when Rubber Ring closes.
- Keep the main add-on process alive while it provides integration functionality.
- Do not create another overlay server or browser settings page.
- Read configuration from the `--config` path / `RUBBER_RING_ADDON_CONFIG` environment variable.
- Write diagnostic output to the supplied log file; stdout/stderr are captured by the base process when launched there.
- Rebuild the executable after changing the SDK or registration schema.

## Build and install

The release packaging (`rr-tools package`) copies each built add-on executable into `dist/addons/<addon-id>/`. For a manual install, copy the folder under `dist/addons/` beside `RubberRingFollower.exe`. There is no `addons/manifest.json` and no add-on list to edit when adding a new executable.

## OBS output and transparency

The OBS Companion contributes an **Add / update full Rubber Ring overlay** action. It creates a Browser Source served by the base Rubber Ring HTTP server. The source renders the base application's live ring glyphs, horizontal text, pixel map, visualizer, Twitch chat bubbles, notifications, particles and click feedback on a Canvas 2D surface with per-pixel alpha. Do not apply Chroma Key. Place it above your game/display capture. Re-run the action after an update to refresh the Browser Source URL.

### Optional Windows desktop-window capture

If Rubber Ring is running with the Pyglet/OpenGL backend, the desktop overlay requests an 8-bit alpha framebuffer. In OBS, try **Window Capture** → `Rubber Ring Follower GPU Overlay`, **Modern (WGC)** or **Automatic**, **Allow Transparency** enabled, and **Premultiplied Alpha** enabled. Toggle premultiplied alpha if you see dark fringes. This is dependent on Windows capture, GPU and driver behaviour. The Tk fallback uses a colour key and is not equivalent to true per-pixel alpha. Use the Browser Source when consistent results are needed.
