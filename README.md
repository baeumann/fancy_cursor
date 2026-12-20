# Rubber Ring Follower

A small Windows cursor overlay with a browser control panel, reminders, sound effects and a local API. Optional companion programs connect Twitch alerts, Twitch chat and live audio to the overlay.

## Downloads

Get the latest builds from the [Releases page](https://github.com/baeumann/fancy_cursor/releases):

- **RubberRingFollower (Windows)** — download `RubberRingFollower-windows-X64.exe` and run it directly. A matching `.sha256` checksum file is provided.
- **RubberRingFollower** — the desktop overlay and browser control panel.
- **RubberRingTwitchAddon** — Twitch EventSub notifications (follows, subs, cheers, raids and redemptions).
- **RubberRingTwitchChat** — optional live chat bubbles beside the cursor.
- **RubberRingAudioVisualizer** — live audio spectrum display.

Start Rubber Ring Follower first. Its control panel opens automatically at `http://127.0.0.1:8765`.

The overlay can be closed from the browser panel, from its Windows taskbar entry, or with **Ctrl + Alt + F12**.

## What the overlay includes

- Animated text around the mouse cursor, with a readable dark outline.
- A separate horizontal text layer.
- A wobbling pixel-art layer.
- Daily, weekday and one-time reminders.
- Built-in notification sounds and custom sound matrices.
- A local HTTP API for scripts and companion tools.

## GPU-accelerated cursor renderer

 The GPU backend uses Pyglet 2.1.19. Pyglet 2.1 expects the `weight` argument (`"bold"` or `"normal"`) when constructing text labels; the renderer uses that API so bold text works with the pinned Pyglet version.


 The GPU renderer uses Pyglet 2.1.19. Pyglet 2.1 uses the `weight` font option (for example, `weight="bold"`) rather than the older `bold` constructor argument. The bundled renderer uses the Pyglet 2.1 API.


On Windows the overlay now tries a batched Pyglet/OpenGL renderer first. Ring text, outlines, pixel-map cells, chat bubbles, reminder cards and audio-visualizer cells are retained and drawn in batches, instead of asking Tkinter to repaint each canvas object individually. The OpenGL driver handles the drawing where hardware acceleration is available; the actual cursor tracking and spring physics still run on the CPU.

If a suitable OpenGL/transparent-window configuration is unavailable, the application automatically falls back to the original Tk canvas. The selected renderer and the OpenGL vendor/renderer string are written to:

`%APPDATA%\RubberRingFollower\logs\renderer.log`

Fatal startup errors, including full Python tracebacks, are written to:

`%APPDATA%\RubberRingFollower\logs\startup.log`

You can select a renderer explicitly before starting the application:

```powershell
# Default: try OpenGL, fall back to Tk if startup fails
py rubber_ring_web.pyw

# Force the OpenGL renderer (show an error rather than falling back)
$env:RUBBER_RING_RENDERER = "opengl"
py rubber_ring_web.pyw

# Force the original Tk renderer (use this to check whether the GPU path is involved)
$env:RUBBER_RING_RENDERER = "tk"
py rubber_ring_web.pyw

# Or pass the safe renderer directly to the executable
RubberRingFollower.exe --renderer=tk

# Check active renderer, GPU driver and frame timings
Invoke-RestMethod http://127.0.0.1:8765/renderer | Format-List
```

The active backend and live performance counters are available at `http://127.0.0.1:8765/renderer`. The response includes the OpenGL vendor/renderer string, current FPS, frame interval, render time and number of retained drawing objects. The `info` field identifies the graphics driver (for example NVIDIA, AMD or Intel); it can also reveal a software renderer such as llvmpipe. The endpoint reports frame/render timing, not a GPU-utilization percentage.

### Multi-monitor and mixed-DPI displays

The Windows overlay enables Per-Monitor DPI Awareness V2 before creating its
windows, asks Pyglet to use 1:1 physical-pixel sizing, and explicitly sizes the
borderless overlay window to the complete Windows virtual desktop rectangle.
This is important when a second monitor is positioned to the left of the main
display or when the monitors use different Windows scaling percentages.

To inspect the active geometry, run this in PowerShell while Rubber Ring is
running:

```powershell
Invoke-RestMethod http://127.0.0.1:8765/renderer | ConvertTo-Json -Depth 5
```

The response now includes `dpi_awareness` and `virtual_screen` (left, top,
width, height and attached monitor count). The renderer `info` field also
reports the actual OpenGL window bounds, logical size and framebuffer size.
If the overlay still has a gap, include that output when reporting the issue.
Restart Rubber Ring after changing monitor arrangement or Windows display
scaling so it can recreate the virtual-screen surface with the new geometry.

### High-resolution graphics scaling

Overlay graphics now scale automatically using the primary display's effective
DPI and resolution. A single scale is applied across the complete virtual
desktop, so ring text and outlines, horizontal text, pixel maps, Twitch chat
bubbles, reminder cards, audio spectrum cells and GPU dust retain a consistent
appearance as the cursor moves between monitors. The default is slightly larger
than the previous renderer on 1080p displays and grows for higher-resolution or
higher-DPI displays. You can also adjust it at any time from the **Overlay size**
slider near the top of the browser control panel. The slider ranges from 75% to
200%, applies immediately to the ring and all active overlay layers, and saves
your choice for the next launch. Use **Use automatic scale** to remove the saved
manual setting and return to display-based detection.

The same setting is available through the local API:

```http
GET  /scale
POST /scale
Content-Type: application/json
```

Set a custom size (for example 135%):

```json
{ "scale": 1.35 }
```

Restore automatic detection:

```json
{ "automatic": true }
```

To override the automatic scale at process startup, set `RUBBER_RING_UI_SCALE`:

```powershell
# Slightly smaller than the automatic value
$env:RUBBER_RING_UI_SCALE = "1.05"

# Larger overlay graphics
$env:RUBBER_RING_UI_SCALE = "1.30"

# Return to automatic scaling
Remove-Item Env:RUBBER_RING_UI_SCALE -ErrorAction SilentlyContinue
```

The slider and environment override accept values from `0.75` to `2.0`. The
selected scale and its source are available from `http://127.0.0.1:8765/renderer`
and `GET /scale` as `ui_scale` and `ui_scale_source`. Manual slider settings are
stored in `%APPDATA%\RubberRingFollower\ui_settings.json`. The same scale is
deliberately used on all connected monitors instead of changing size while
crossing display boundaries.

Example response:

```json
{
  "backend": "opengl",
  "info": "OpenGL renderer: ...",
  "fps": 60.0,
  "frame_ms": 16.7,
  "render_ms": 2.4,
  "objects": 84
}
```

OpenGL support depends on the system graphics driver and transparent-window support. If OpenGL fails during startup or while rendering, the application logs the error and restores the Tk renderer with the active ring, horizontal text, pixel map, chat bubbles and visualizer state. Check `%APPDATA%\RubberRingFollower\logs\renderer.log` for renderer selection and fallback details.

If the application closes or shows no overlay, try forcing the safe Tk renderer:

```powershell
# For a source launch
$env:RUBBER_RING_RENDERER = "tk"
py rubber_ring_web.pyw

# Or pass it directly to the executable
RubberRingFollower.exe --renderer=tk
```

A fatal startup exception is now written, including its Python traceback, to `%APPDATA%\RubberRingFollower\logs\startup.log` and shown in a Windows error dialog. Animation callback errors are also caught; if the OpenGL renderer fails after startup, the app attempts one controlled switch to Tk and rebuilds the visible layers. If the Tk renderer itself fails, the app displays an error instead of silently stopping its animation loop.

The existing browser control panel, local API, taskbar entry, click-through behavior and `Ctrl + Alt + F12` exit shortcut are retained.

## Windows executable packaging

The Windows main application is built with Nuitka **one-file mode** by default. The release contains one directly downloadable `RubberRingFollower-windows-X64.exe` plus a SHA-256 checksum. There is no ZIP or DLL/PYD support folder for the main Windows application.

Run the local builder with no options to build the main app and all companion programs for the current computer:

```powershell
py build_rubber_ring.py
```

The main application is written to `dist\RubberRingFollower.exe`. To build only the main application:

```powershell
py build_rubber_ring.py --main-only
```

The folder-based Nuitka standalone build remains available only when explicitly requested with `--standalone`. That optional mode produces a folder and a ZIP for users who specifically need the non-onefile distribution. It is not used by the normal local build or the public Windows release.

One-file executables can still be flagged by antivirus heuristics, especially when unsigned. Do not disable antivirus or add broad exclusions. Check the exact detection and submit suspected false positives to the security vendor.

## Twitch add-on

The Twitch companion listens for follows, subscriptions, cheers, raids and channel point redemptions. It sends each event to the overlay as one combined `/overlay` request, including the text, sprite, sound and display duration.

On first start, it asks for a Twitch Client ID, Client Secret and channel login, then opens the browser for authorization. Set the OAuth redirect URL in the [Twitch Developer Console](https://dev.twitch.tv/console/apps) to:

`http://localhost:17563`

Run `RubberRingTwitchAddon.exe` from a terminal or use these options:

```powershell
RubberRingTwitchAddon.exe --check-api
RubberRingTwitchAddon.exe --test-alert
```

The first command checks the local API. The second sends a sample notification without connecting to Twitch. Close the console or press **Ctrl + C** to stop the listener.

Twitch settings and OAuth tokens are stored in the user's application-data folder, not in this repository. On Windows, the Client Secret and token data are encrypted with DPAPI for the current Windows user. Never commit credentials or token files to GitHub. If a Client Secret has been exposed, revoke it and create a new one in the Twitch Developer Console.

## Optional Twitch chat overlay

The chat overlay is a separate add-on. It does not run when you start `RubberRingTwitchAddon`, so chat stays hidden unless you launch `RubberRingTwitchChat` yourself.

Start Rubber Ring Follower, then run:

```powershell
RubberRingTwitchChat.exe
```

On first use, the chat add-on reuses the Client ID, Client Secret and channel saved by the regular Twitch add-on, then requests the additional `user:read:chat` permission in your browser. The chat permission has its own token file, so it does not overwrite the token used for alerts. Set the Twitch application's OAuth redirect URL to `http://localhost:17563` if you have not already done so.

The chat feed appears in dark bubbles beside the cursor, normally to its left. It shows up to seven recent messages, including username colors and available moderator/VIP/subscriber badges. Near the left edge of the display it flips to the right so the bubbles remain visible. Messages disappear after 15 seconds by default.

Useful commands:

```powershell
# Check that Rubber Ring is running
RubberRingTwitchChat.exe --check-api

# Send a sample bubble without connecting to Twitch
RubberRingTwitchChat.exe --test-message

# Clear the current chat bubbles
RubberRingTwitchChat.exe --clear-chat

# Keep each message visible for 25 seconds
RubberRingTwitchChat.exe --duration 25
```

Close the chat add-on console or press **Ctrl + C** to stop it. Stopping the add-on also clears the visible messages. The regular Twitch alerts add-on continues working independently.

Twitch chat uses EventSub's `channel.chat.message` subscription and the `user:read:chat` scope. See the [Twitch chat EventSub documentation](https://dev.twitch.tv/docs/eventsub/eventsub-subscription-types/#channel-chat-message) for details.

## Audio visualizer

The audio companion captures the system output mix where the OS audio backend provides a loopback/monitor input, calculates a 24-band FFT spectrum and sends only the level values to Rubber Ring. It does not record or save audio.

Start Rubber Ring Follower first, then run:

```powershell
RubberRingAudioVisualizer.exe
```

By default, it uses system audio. Useful options:

```powershell
# List detected audio devices
RubberRingAudioVisualizer.exe --list-devices

# Capture a microphone or other input
RubberRingAudioVisualizer.exe --source microphone

# Choose a particular input/loopback device
RubberRingAudioVisualizer.exe --source system --device "Speakers (Realtek)"

# Check packaged audio libraries, detected devices and the Rubber Ring API
RubberRingAudioVisualizer.exe --diagnose

# Test the overlay without capturing audio
RubberRingAudioVisualizer.exe --demo

# Adjust sensitivity and update rate
RubberRingAudioVisualizer.exe --sensitivity 4.5 --fps 24
```

Press **Ctrl + C** to stop. The visualizer sends a stop request when it exits and the overlay also hides stale visualizer frames automatically if the companion closes unexpectedly. If startup fails when launched by double-click, the console now stays open so you can read the message. Errors are also appended to `%LOCALAPPDATA%\RubberRingFollower\logs\audio_visualizer.log` on Windows. Run `RubberRingAudioVisualizer.exe --diagnose` to check the packaged libraries, audio devices and API connection. Use `--no-pause-on-error` when launching it from scripts.

### Audio capture by platform

- **Windows:** system playback is captured through WASAPI loopback. Microphone/input mode is also available.
- **Linux:** system playback requires an available PulseAudio or PipeWire monitor source. Microphone/input mode is available as well. Some distributions may need the PulseAudio client library installed.
- **macOS:** the included SoundCard backend does not capture system output directly. Microphone mode works; for system audio, route output to a virtual input such as BlackHole and select it with `--source microphone --device "BlackHole 2ch"`.

System loopback is the mixed output from the selected device; it is not per-application capture. The main Rubber Ring cursor overlay is currently supported on Windows. The macOS/Linux desktop overlay builds remain experimental, so the complete companion-to-overlay setup is intended for Windows at this stage.

## Run from source

Use Python 3.12 on Windows. Start the main application:

```powershell
py rubber_ring_web.pyw
```

Install and run the Twitch add-on:

```powershell
py -m pip install "twitchAPI==4.6.1"
py twitch_auth.py
```

Run the optional chat overlay separately (it reuses the saved Twitch app credentials but requests its own chat permission/token):

```powershell
py twitch_chat_overlay.py
```

Install and run the audio visualizer:

```powershell
py -m pip install "soundcard==0.4.6" "numpy>=1.26,<2.5" "cffi>=1.16"
py audio_visualizer.py
```

For capture troubleshooting, list devices with `py audio_visualizer.py --list-devices`.

## Build locally with Nuitka

Run one command from the repository folder to build the main app and all three optional companions for the computer you're using:

```powershell
py build_rubber_ring.py
```

Keep `gpu_renderer.py` next to `rubber_ring_web.pyw`; the builder checks for it and bundles it into the main executable. When running from source rather than building the executable, install the GPU renderer with `py -m pip install pyglet==2.1.19`. The builder installs Pyglet for the GPU renderer, SoundCard, CFFI (including its native `_cffi_backend` extension) and a NumPy version compatible with your Python interpreter when needed, then runs the targets in order: main application, Twitch alerts add-on, optional Twitch chat add-on, then audio visualizer. For the visualizer it uses `numpy>=1.26,<2.5` rather than forcing one NumPy release: pip selects the newest release in that range that supports the Python version being used. The upper bound avoids NumPy 2.5.x, which requires Python 3.12 or newer. The outputs are kept in separate folders under `dist/` so one build does not overwrite another:

On Windows, the output is arranged like this (the executable names use `.bin` on Linux and macOS; the main macOS app is packaged as `.app`):

```text
 dist/
 ├── RubberRingFollower.exe
 ├── twitch-addon/
 │   └── RubberRingTwitchAddon.exe
 ├── twitch-chat-addon/
 │   └── RubberRingTwitchChat.exe
 └── audio-visualizer/
     └── RubberRingAudioVisualizer.exe
```

To build just one program, use a target option:

```powershell
py build_rubber_ring.py --main-only
py build_rubber_ring.py --twitch-addon
py build_rubber_ring.py --twitch-chat
py build_rubber_ring.py --audio-visualizer
```

On Windows, the main application build produces the usable cursor overlay. The main overlay still uses Windows-specific APIs. On macOS or Linux, the default all-target command stops at the main overlay unless you explicitly allow its experimental compile-only build:

```bash
python3 build_rubber_ring.py --experimental-nonwindows-build
```

That override does not make the main overlay run on macOS/Linux; it only allows Nuitka to compile it for testing. If you only need the companion tools on those systems, build them individually with `--twitch-addon`, `--twitch-chat` and `--audio-visualizer`.

Nuitka builds for the OS it runs on; it does not cross-compile Windows binaries from Linux/macOS or vice versa. The Twitch and audio companions are console applications so their setup messages, device information and errors remain visible.

## GitHub builds and releases

GitHub Actions builds the main application, Twitch alerts add-on, optional Twitch chat add-on and audio visualizer on native Windows, macOS and Linux runners. Caches are separated by platform and target to reuse Nuitka, C compiler and pip data between runs.

- A push to `main` or `master` creates downloadable Actions artifacts.
- Pushing a new version tag such as `v1.1.0` builds all targets and publishes a GitHub Release with the compiled packages attached.

The Windows desktop app is the supported Rubber Ring overlay build. macOS/Linux desktop overlay outputs are experimental compile artifacts. The audio and Twitch companions compile for all three platforms, but the complete integration still requires a working local Rubber Ring API server. The main cursor overlay is currently supported on Windows.

## Local API

The desktop app exposes `http://127.0.0.1:8765`. It is intentionally bound to loopback and has no authentication; do not expose this port to the internet or an untrusted network.

| Method | Endpoint | Purpose |
|---|---|---|
| `GET` | `/health` | Check whether the desktop app is running. |
| `GET` | `/renderer` | Report the active renderer, GPU driver string, FPS, frame/render time and object count. |
| `POST` | `/update` | Change ring text, color or visibility. |
| `POST` | `/overlay` | Send a combined ring, text, sprite, sound and duration alert. |
| `GET` / `POST` | `/horizontal` | Read or change horizontal text. |
| `GET` / `POST` | `/pixel-map` | Read or change the pixel-art layer. |
| `GET` | `/sounds` | List built-in sound presets. |
| `POST` | `/sound` | Play a preset or custom sound matrix. |
| `GET` / `POST` | `/alerts` | List or add reminders. |
| `POST` | `/alerts/{id}/toggle` | Pause or resume a reminder. |
| `POST` | `/alerts/{id}/delete` | Delete a reminder. |
| `GET` | `/visualizer` | Read the current visualizer state. |
| `POST` | `/visualizer/frame` | Send the latest spectrum frame. |
| `POST` | `/visualizer/stop` | Hide the spectrum display. |
| `GET` | `/chat` | Read the currently visible chat bubbles. |
| `POST` | `/chat` | Add a Twitch chat message to the cursor-side feed. |
| `POST` | `/chat/clear` | Clear all visible chat bubbles. |

A visualizer frame is a short list of normalized levels, not audio samples:

```json
{
  "levels": [0.12, 0.25, 0.61, 0.9, 0.42, 0.18],
  "rows": 12,
  "color": "#00FFAA",
  "accent_color": "#37BFFF",
  "peak_color": "#FF4BC8",
  "visible": true
}
```

Levels must be between `0` and `1`; up to 32 columns and 16 rows are supported. Frames are coalesced so a slow overlay never accumulates an unbounded queue of old audio updates.

For example, the following sends one alert with a built-in sound:

```json
{
  "ring": {"text": "NEW FOLLOWER", "color": "#00CCFF", "visible": true},
  "horizontal": {"text": "WELCOME!", "color": "#FFFFFF", "visible": true},
  "pixel_map": {"clear": true},
  "sound": {"preset": "success"},
  "duration": 6
}
```

## Notes

The overlay API is for local integrations. Companion programs should use `127.0.0.1`, check `/health` before sending events, and stop their own loops when closed. The visualizer sends amplitude levels only; captured audio stays in memory and is not written to disk.

A local chat integration can send a message like this:

```json
{
  "username": "viewer_name",
  "message": "Nice play!",
  "color": "#55B9FF",
  "badges": ["MOD", "SUB"],
  "duration": 15
}
```

The API keeps at most seven active messages. The feed is empty by default and only appears when a companion sends chat messages.

### Windows build warning

Nuitka may print `Cannot find Windows Runtime DLLs to include, requiring them to be installed on target systems.` This is a warning, not a build failure. It means the build machine did not have redistributable runtime DLLs available for Nuitka to bundle; the target Windows PC may need the appropriate Microsoft runtime installed. A build only failed if Nuitka or the build script exits with a non-zero status. If the visualizer dependency check fails, use `py -m pip install --upgrade "soundcard==0.4.6" "numpy>=1.26,<2.5" "cffi>=1.16"` and rerun the build. The builder checks that `_cffi_backend` imports successfully before invoking Nuitka; it does not force Nuitka to include a module that the active Python environment cannot locate.

## GPU particle dust

When the OpenGL/Pyglet renderer is active, newly displayed ring or horizontal text,
pixel maps, Twitch chat messages, reminder cards and audio visualizers emit a
short burst of fine particles in the layer's accent color. Particles are drawn
in the GPU batch, fade out quickly, and are capped to keep their cost bounded.
The Tk fallback does not render this effect. You can check the active renderer
and current particle count at `http://127.0.0.1:8765/renderer`.
