# Rubber Ring — Upgrade Integration Pack

This is a self-contained integration pack for the next Rubber Ring development cycle. It adds a shared notification/event service, per-monitor profiles, diagnostics, a transparent OBS overlay, an OBS WebSocket companion, a native `libobs` cursor source prototype, and release validation tools.

**Important repository note:** this pack was prepared without direct access to the existing `baeumann/fancy_cursor` working tree. It is designed to be merged into that repository, not to replace the current application. Existing app files, build scripts and release workflows have not been overwritten. The public repository could not be fetched in this execution environment and no GitHub write connection is active, so this pack has not been committed or merged upstream.

## What's included

- `rubber_ring/events.py` — priority-aware event manager. Events reserve all requested layers atomically; critical/high events can pre-empt lower-priority owners; other conflicts queue; each event retains its `source_id` so one add-on cannot clear another add-on's notifications.
- `rubber_ring/profiles.py` — individual monitor profiles including desktop origin, monitor/output dimensions, scale, particle density, quality preset, FPS target, ring color and geometry.
- `rubber_ring/service.py` — loopback-only HTTP service with `/v1/events`, `/v1/position`, `/v1/state`, `/v1/diagnostics`, `/v1/profiles`, and `/v1/health`. It also serves the OBS Browser Source and diagnostics dashboard.
- `obs/browser_source/index.html` + `overlay-script.js` — transparent WebGL2 shader overlay with a single full-screen draw pass, reused program/VAO, cursor smoothing, ring glow, GPU trail beads, click pulses and notification toast. A Canvas fallback is provided if WebGL2 is unavailable. It renders with real alpha; **do not use a Chroma Key filter**.
- `obs/browser_source/dashboard.html` — local control panel with diagnostics, per-monitor profile editing, scale/density sliders, quality presets and OBS source URL.
- `obs/companion.py` — OBS WebSocket v5 listener for stream/record state, scene changes, mute state and replay buffer events.
- `obs/companion_settings.py` — small Tk settings editor for host, port, password, event mappings, sound toggle and microphone input filter.
- `obs/native_plugin/` — C++ libobs source module that renders a transparent ring directly in OBS. The Browser Source is the feature-complete option; this native source is an initial ring renderer and still needs an OBS SDK build/load test. The existing desktop application's pyglet/OpenGL rendering loop has not been edited because its working tree was not accessible; the WebGL optimizations here apply to the OBS overlay.
- `tools/validate_release.py` — fail-closed release asset validation and SHA-256 manifest generation.
- `.github/workflows/verify-release-assets.yml` — post-publish release validator template.

## Quick start

Python 3.10+ is required.

```bash
python -m venv .venv
# Windows: .venv\Scripts\activate
# Linux/macOS: source .venv/bin/activate
python -m pip install --upgrade pip
python -m pip install -e ".[all]"
python -m rubber_ring.service
```

The event hub binds only to `127.0.0.1` by default. It should remain loopback-only; do not expose this unauthenticated local API to your LAN or the public internet.

Open the dashboard:

```text
http://127.0.0.1:8766/dashboard/
```

Add a **Browser Source** in OBS:

```text
http://127.0.0.1:8766/obs/
```

Set its dimensions to the active profile's OBS output width/height (for example 1920 × 1080). Keep the Browser Source background transparent. Do not add a color-key filter. Enable **Control audio via OBS** on the Browser Source if you want its generated notification chimes routed into the stream. Browser Source autoplay/audio policy can still vary by OBS/CEF version. The service must stay running while the Browser Source is in use.

The service starts a `pynput` cursor hook automatically when available. If cursor permissions are unavailable, start it with `--no-cursor-hook` and send position events from the main app using the client shown below.

## Connecting the existing Rubber Ring application

Add this package to the project and call the client from the existing cursor update / event-dispatch code. These calls are additive; keep the current overlay renderer and UI until the new pipeline has been verified.

```python
from rubber_ring.client import RubberRingClient

rr = RubberRingClient()

# From the cursor tracker (desktop coordinates, not browser-relative coordinates):
rr.update_position(cursor_x, cursor_y, display="left-4k", profile_id="left-4k")

# From an add-on or reminder/event handler:
rr.send_event(
    "twitch.raid",
    source_id="twitch-addon",
    priority="critical",
    layers={"ring": True, "horizontal": True, "pixel": True,
            "particles": True, "toast": True},
    duration=8,
    text="A Twitch raid just arrived!",
    sound="success",
)

# Clear only this add-on's events; other sources are untouched:
rr.clear_events("twitch-addon")
```

The event format accepts `priority`: `critical`, `high`, `normal`, or `low`; `duration`: 0.1–300 seconds; `layers`: a map of layer names to booleans; `text`; optional `sound`; and a required `source_id`. Events reserve all enabled layers together, which prevents half-rendered multi-layer notifications. The central manager arbitrates conflicts and expires events automatically.

For the best integration, replace direct add-on calls that clear global overlay state with `send_event(...)` and source-scoped `clear_events(source_id)`. Do not let add-ons manipulate overlay layer visibility directly once the shared manager is adopted.

## Multi-monitor profiles

Create a profile in the dashboard and set:

- `monitor.x/y` to the display's virtual-desktop origin (negative values are valid for displays left or above the primary monitor).
- `monitor.width/height` to that display's desktop resolution.
- `output.width/height` to the OBS source/canvas dimensions.
- independent `scale`, `cursor_offset_x/y`, `particle_density`, `visualizer_scale`, `quality`, `target_fps`, `ring_color`, and ring geometry. `visualizer_scale` is exposed for the existing audio-visualizer add-on to consume when it is wired into the main project.

When the main app posts cursor positions, pass the matching `profile_id` when known. Otherwise, the service selects a configured profile from the cursor position and virtual-desktop bounds; if configured monitor rectangles overlap, it prefers the currently active profile. Available quality presets target 30, 60, 120 or up to 240 FPS; these are targets, not performance guarantees.

Profiles are stored in `~/.rubber_ring/profiles.json` (or the path passed with `--profile-file`).

## OBS Companion

Enable **Tools → WebSocket Server Settings** in OBS, set a password, and keep the default local port `4455` unless you have a reason to change it. Then run:

```bash
python obs/companion_settings.py
python obs/companion.py
```

The companion listens for OBS WebSocket v5 events and posts them into the shared event manager. It does not need to control scenes or start/stop streams. Supported mappings include streaming started/stopped/error, recording started/stopped, program scene changed, microphone mute/unmute and replay buffer saved. The microphone input field can be left blank to observe all inputs, or set to the exact OBS input name.

The companion config is saved to `~/.rubber_ring/obs_companion.json`. OBS WebSocket callbacks depend on the OBS version and enabled event subscriptions; verify the event list against the installed OBS version before shipping a production mapping.

## Native OBS source

The Browser Source is the ready-to-use stream overlay. The native source in `obs/native_plugin/` is a separate `libobs` module named **Rubber Ring Cursor**. It subscribes to UDP on loopback port `8767`, where the local service forwards cursor coordinates, and draws a premultiplied-alpha-free RGBA ring texture. See `obs/native_plugin/README.md` for CMake build instructions.

The native source currently renders the cursor ring only. For particles, click ripples and notification toasts, use the Browser Source; those features are not duplicated in the first native module. Do not add both to the same OBS scene unless you want two cursor rings.

## Diagnostics

The dashboard and `/v1/diagnostics` report API health, request count, renderer mode, Browser Source FPS (when the browser renderer reports it), active layers, active/queued notifications, connected integrations and the last error. This gives add-ons a shared place to publish their status; post `POST /v1/integrations` with an `integration_id` and status.

## Tests

```bash
python -m unittest discover -s tests -v
```

The tests cover event arbitration, pre-emption, layer independence, source-scoped clearing, expiry, monitor profile persistence and local API behavior.

## Release validation

The manifest is intentionally strict. The release builder must create all assets listed in `release-manifest.json` for each target, including the main application, OBS Companion executable, native OBS plugin package and platform-independent integration package. Build the companion executable after installing the optional OBS dependency (for example with PyInstaller):

```bash
python -m pip install .[obs] pyinstaller
pyinstaller --onefile --name RubberRingOBSCompanion obs/companion.py
```

Generate version metadata using:

```bash
python tools/generate_build_info.py --version 1.2.0 --output dist/BUILD_INFO.json
python tools/validate_release.py --dir dist --platform windows-x64
```

Use `linux-x64`, `macos-arm64`, or `all` for the other validation targets. Validation fails if any declared artifact is absent or empty and writes `SHA256SUMS.txt` for the validated assets. The included GitHub workflow is a post-publish integrity check: it detects incomplete releases and uploads checksums, but it cannot unpublish an already-published release. To prevent incomplete publication, add the same `python tools/validate_release.py ...` command to the existing release job **before** its `gh release create/upload` step. Merge the validation step with the repository's actual build workflow rather than replacing the platform build jobs.

## Integration order recommended

1. Merge and test `EventManager` + `RubberRingClient`; adapt the current main app event handlers to publish through the shared hub.
2. Connect cursor position updates and test profiles with mixed-resolution monitors, including negative desktop origins.
3. Add the OBS Browser Source and verify alpha over bright, dark and moving footage; remove chroma-key filters.
4. Connect the OBS Companion and verify each event mapping with the matching OBS WebSocket version.
5. Build/load-test the native libobs module against each supported OBS platform/version.
6. Add the new artifacts to the existing Windows/Linux/macOS build workflow and enable fail-closed release validation.

Do not remove the old overlay path until the new pipeline has passed the multi-monitor, reconnect, shutdown and release smoke tests.
