# Rubber Ring Follower – drop-in add-ons and full OBS overlay rendering

## Add-on discovery and runtime UI

- The base application has no integration catalogue and no `addons/manifest.json`.
- It scans `addons/<package-id>/` for executables and companion files.
- `.exe` and executable `.bin` files can be started as separate processes. `.dll`, `.so` and `.dylib` files are shown as package dependencies/native modules; they are not loaded unsafely into the Python application.
- Each running add-on contributes its name, description, configuration fields and actions by calling `register_addon()` with its own schema.
- The Add-ons panel is generic: it displays discovered files and renders controls only after the add-on registers.
- The controls disappear when the process exits, its binary is removed or its heartbeat expires. Saved settings remain local; secret values remain redacted.
- Fixed a config-reader regression in runtime registration and a stale discovery-card bug when package files are removed.
- The runtime UI refresh signature now includes file, launch, running and registration state.

## OBS full visual layer

- The OBS Browser Source is served by the main Rubber Ring server; the OBS Companion does not start another HTTP server.
- Replaced the earlier cursor-marker presentation with a full transparent Canvas 2D renderer using per-pixel alpha.
- The base desktop renderer publishes its current animated node positions and visual state to the shared runtime.
- The OBS source renders ring text glyphs, horizontal text, pixel map/sprite, audio visualizer cells, chat bubbles, notifications/toasts, Pyglet dust particles and click ripples.
- Frames clear to alpha zero. No colour-key background and no desktop window capture is required.
- OBS Companion adds/updates the Browser Source URL `http://127.0.0.1:8765/obs/?rr=full-alpha-v3` in the active scene. The contributed action is named “Add / update full Rubber Ring overlay”.
- Updated renderer diagnostics to report Canvas 2D with per-pixel alpha.

## Window-capture note

The Pyglet desktop overlay requests an 8-bit alpha framebuffer, so some Windows capture paths may capture it with transparency. The Tk fallback uses Windows `-transparentcolor`, which is colour-key transparency, not the same reliable per-pixel alpha surface. OBS Window Capture behaviour can vary with the capture method and Windows compositor. The recommended path is the transparent Browser Source, which draws the same live layers without capturing the desktop overlay window.

## Packaging

- The Windows standalone ZIP now includes `dist/addons/<addon-id>/` contents when built, preserving drop-in discovery next to `RubberRingFollower.exe`.
- No add-on list or static manifest needs to be edited when adding another package.

## Verification

Unit tests cover file discovery, runtime registration, liveness removal, configuration persistence, OBS source setup, shared layer snapshots and alpha-renderer layer functions. Python compilation, JavaScript syntax and ZIP integrity are checked in the build environment. A Windows executable build and live OBS smoke test still need to be run on the target machine.

## OBS window capture option

- Documented an optional Windows Window Capture path for the Pyglet/OpenGL overlay, using OBS transparency and premultiplied-alpha settings where supported.
- Kept the shared-server Browser Source as the recommended path because it renders the actual effect state with per-pixel alpha without relying on desktop capture.
