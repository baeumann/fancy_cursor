# Rubber Ring Follower

Rubber Ring Follower is a Windows desktop cursor overlay with a local browser control panel, optional Twitch integrations, an audio visualizer, and an optional OBS Companion. The main overlay remains independent from the add-ons: OBS can be disabled or stopped without affecting the desktop cursor effect.

## OBS Studio integration

The main application starts a loopback-only event hub on `127.0.0.1:8766`. The control panel includes an **OBS Studio integration** card where you can configure the OBS WebSocket connection, start/stop the companion, set automatic startup, and add or update the cursor source in the active OBS scene.

1. In OBS, open **Tools → WebSocket Server Settings**, enable the WebSocket server, keep port `4455` (or enter your configured port), and set a password.
2. Start Rubber Ring Follower and open its browser control panel.
3. Enter the OBS WebSocket password and select **Start OBS Companion**.
4. Select **Add / update cursor source in current OBS scene**. The app creates or updates an OBS Browser Source named `Rubber Ring Cursor`, sized to the OBS base canvas and moved to the top of the active scene.
5. Keep the Browser Source background transparent. **Do not add a Chroma Key filter.**

The source URL is `http://127.0.0.1:8766/obs/`. It uses WebGL2 with a transparent Canvas fallback; the page clears its canvas to alpha zero. The cursor position comes from the main app's physical-pixel desktop tracking, so the built-in OBS source can work even when the desktop overlay's visible ring is hidden. It polls the local hub only while the Browser Source is loaded, allowing the desktop app to use a slower idle frame rate when OBS is not consuming cursor updates.

The OBS Companion listens for WebSocket v5 events and sends them into Rubber Ring's event manager. Mappings cover streaming start/stop/errors, recording start/stop, program-scene changes, microphone mute/unmute, and replay-buffer saves. If OBS is closed, the companion reconnects automatically. The microphone filter field can be left blank to observe all inputs or set to an exact OBS input name.

The password is stored in the current Windows user's application-data folder as `obs_companion.json`; the password is not returned to the browser control panel by the API. On non-Windows development environments, file permissions are restricted to the owner where the platform supports it. Keep the OBS WebSocket server password protected and bound to the local machine unless remote control is intended.

### Companion build

The normal build script now includes the OBS Companion as a separate optional executable. Build all targets:

```powershell
python build_rubber_ring.py
```

Or build just the OBS Companion:

```powershell
python build_rubber_ring.py --obs-companion
```

The Windows companion output is `dist/obs-companion/RubberRingOBSCompanion.exe`. Place it in the same folder as `RubberRingFollower.exe` or in an `obs-companion` subfolder. The main control panel detects it automatically. GitHub Actions also publishes a platform-specific `RubberRingOBSCompanion-*` release artifact; extract it beside the main application.

In a source checkout, the manager can run `obs/companion.py` with the current Python interpreter as a development fallback. Install that optional dependency with `python -m pip install -e ".[obs]"`; the packaged companion build pins `obsws-python` to 1.8.0 for a reproducible bundle.

### Browser Source diagnostics

The local diagnostics page is `http://127.0.0.1:8766/dashboard/`. It reports renderer/FPS, active and queued notifications, connected add-ons, last error, and per-monitor profiles. The OBS Browser Source itself renders using alpha transparency. A separate experimental native `libobs` source remains under `obs/native_plugin/`; it is not the source automatically created by the control-panel button and requires an OBS development SDK build before use.

## Event manager and API

The local hub arbitrates notifications by priority (`critical`, `high`, `normal`, `low`), queues conflicting events, and tracks source ownership so one add-on can clear only its own notifications. The loopback HTTP API is served at `http://127.0.0.1:8766/v1/`. Useful endpoints include:

- `GET /health` — service health.
- `GET /state` — cursor position, active profile, queue and integration state.
- `POST /events` — submit a source-owned notification event.
- `DELETE /events?source_id=...` — clear events from one source (global clear is rejected).
- `POST /position` — update desktop cursor coordinates and button state.
- `GET /profiles` / `POST /profiles` — read and update monitor profiles.
- `GET /diagnostics` — FPS, renderer, API health, notification count and integration status.

The service binds to loopback by default. Do not expose this unauthenticated local API to a LAN or the public internet.

## Multi-monitor profiles

The main app supplies a virtual-desktop profile on first launch, including negative display origins. In the diagnostics dashboard you can add more specific monitor profiles with each monitor's desktop `x/y/width/height`, OBS output `width/height`, scale, particle density, visualizer scale, animation quality, FPS target, cursor offsets, ring color and ring geometry. When profile rectangles overlap, the event service selects the smallest matching display rectangle, which lets a monitor-specific profile take precedence over the full virtual-desktop profile.

FPS values (30, 60, 120 or up to 240) are targets, not performance guarantees. Cursor alignment still depends on the monitor rectangle and any crop/transform applied to the captured scene; use the profile's offsets to fine-tune a scene that is cropped or scaled in OBS.

## Build and release validation

`build_rubber_ring.py` builds the main application, Twitch add-on, Twitch chat add-on, audio visualizer and OBS Companion. The release workflow checks that the expected platform artifacts exist, creates `BUILD_INFO.json`, validates every required artifact before publishing, and writes a combined SHA-256 manifest. The native `libobs` prototype is not included in the release manifest until it is built and tested against the target OBS SDKs.

## Development tests

```powershell
python -m pytest -q
python -m py_compile rubber_ring_web.pyw rubber_ring/service.py rubber_ring/obs_companion.py obs/companion.py build_rubber_ring.py
```

The OBS Companion can be tested without an OBS installation by running the unit tests; connection and actual source creation should still be smoke-tested against the installed OBS WebSocket server before publishing a release.
