# rr-render API (pure, headless, deterministic; no OS code)

```rust
let mut e = Engine::new(EngineConfig { ui_scale: 1.0, seed: 0xC0FFEE, bgra: true });   // bgra: Windows
e.set_font(ttf_bytes)?;                  // optional (consolab.ttf); embedded Liberation Mono Bold otherwise
e.set_particle_density(profile.particle_density);   // EXTRA: 0..2, 0 = no smoke bursts (default 1)
// per frame (render thread):
e.apply(cmd);                            // rr_core::Command: Update, Scale, Alert, Horizontal, PixelMap, OverlayAlert, OverlayClear
                                         //   (ChatRefresh/ChatClear/Shutdown are ignored: the caller does set_chat / shutdown)
e.set_chat(&shared.chat.active());       // on ChatRefresh/ChatClear and after expiry (the engine also expires/fades on its own)
e.set_visualizer(&frame);                // every frame from shared.take_visualizer_frame(); hides itself after 2 s without frames
e.step(&Input { cursor, buttons, screen, dt, time });
for s in e.render() { /* Surface { id, x, y, width, height, pixels } */ }
runtime.set_overlay_layers(&e.obs_layers());
```

* **Coordinates**: `Input.cursor`, `Input.screen` and `Surface.x/y` are all absolute desktop pixels (`GetCursorPos`
  space; `screen` is the virtual screen incl. negative origins).  Content is clipped to `screen`.
* **`render()` returns `Frame<'_>`**, not `&[Surface]`: it derefs to `[Surface]` (`.is_empty()`, `.len()`, `.iter()`,
  `for s in e.render()` all work).  A real `&[Surface]` would have to be stored next to the buffers it borrows, which
  needs `unsafe` or a per-frame allocation.
* **Surfaces**: id 0 = tight bounding box of ring, texts, sprite, visualizer, chat, ripples and their smoke; id 1 = toast
  card (+ its smoke).  Premultiplied 8-bit, RGBA or BGRA, `width*height*4` bytes, tightly packed.  Absent surface = hide
  that window.  Empty frame = nothing visible.  `render()` without changes since the last call returns the previous
  pixels without drawing: check `e.frame_changed()` to skip the present.  Buffers are reused (grow-only).
* **Time**: physics runs in fixed 1/60 s steps (the Python constants are per frame), up to 6 per `step`; `dt` is
  clamped to 5 s (physics 0.1 s, smoke 0.05 s).  Toast lifetime (`Toast.duration`), chat expiry (`expires_at` is read
  once in `set_chat`), the 2 s visualizer timeout and ripples all run on the sum of `dt` (deterministic).
  `Input.time` is informational.
* **Determinism**: same `seed` + same call sequence = identical pixels (smoke is the only random part).
* **Smoke** (`docs/SMOKE.md`, module `smoke`): triggers on a new toast (always), ring text change, horizontal text change,
  pixel sprite change, visualizer off->on, new chat bubbles.  State present at the first `step` never triggers.
  `rr_render::warm_smoke()` builds the shared noise fields (~70 ms) off-thread at start-up.
* **`obs_layers()`**: the Python `overlay_layers` object (`ui_scale, ring, horizontal, pixel_map, visualizer, chat,
  toast, particles`), cursor-relative physical pixels, keys in Python order.  `particles` is always `[]` (smoke is drawn
  by the clients; plain dust no longer exists).  Chat bubbles keep their Python fields.
* `stats()`: objects, particles, ripples, surfaces, pixels, render_ms, step_ms, smoke_ms, smoke_divisor, frame_changed.
* Debug/bench: `Engine::smoke_mut()`, `examples/bench.rs`, `examples/render_png.rs` (PNG sheets to `target/shots`).

## Differences to the Python overlay (on purpose)
Smoke replaces the dust; smoke is drawn behind all layers.  Layers appear at their target position instead of
flying in from the screen corner.  Chat bubbles fade in (0.15 s) / out (0.6 s), keep their position when the list
changes and are limited to 6 text lines.  Toast card slides/fades in (0.18 s) and out (0.28 s).  Click ripples (from
the JS source) are drawn.  UI texts (chat, toast) use the monospace face for lack of Segoe UI.
