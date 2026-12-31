# rr-core API (pure logic, no I/O except profile/settings files, no async, no OS code)

Errors: `rr_core::{Error, Result}`; `Error(String)` is the user-facing text the HTTP layer returns as
`{"error": msg}` / 400.  Payloads are `&serde_json::Value`; validation mirrors Python (`str()/int()/float()`
coercions via `pyval`), JSON key order of all outputs equals the Python app.

| module | contents |
|---|---|
| `consts` | limits/defaults (`MAX_TEXT_LENGTH`, `CHAT_MAX_MESSAGES`, `MIN/MAX_UI_SCALE`, `API_PORT`, ...) |
| `pyval` | Python-like `to_str/to_int/to_float/truthy/py_eq/truncate_chars/fmt_g/round_to` on JSON values |
| `color` | `normalize_color(&Value) -> Result<String>` (`#RRGGBB` upper), `parse_rgb`, `fallback_chat_color` |
| `sound` | `SOUND_PRESETS`, `normalize_sound_payload(&Value) -> Result<Sound>`, `Sound::to_wav() -> Vec<u8>` (22050 Hz mono 16 bit), `note_frequency`, `sounds_info()` |
| `visual` | `RingUpdate`, `HorizontalState`, `PixelMapState` (+`Palette`), `VisualizerState` (all `Default` = Python DEFAULT_*, `Serialize/Deserialize`); `normalize_update_payload(&Value)`, `normalize_horizontal_payload(&Value, &cur)`, `normalize_pixel_map_payload(&Value, &cur)`, `normalize_visualizer_payload(&Value, Option<&cur>)`; `FrameMailbox` (newest frame wins) |
| `chat` | `ChatMessage`, `normalize_chat_message`, `ChatStore::{enqueue, active, public_snapshot, clear}` |
| `overlay` | `normalize_overlay_alert(&Value, &h, &p, sound_available) -> Result<OverlayAlertSpec>` (no timers), `normalize_overlay_scale_payload -> OverlayScale`, `scale_info`, `load_saved_overlay_scale(dir)`, `save_overlay_scale(dir, Option<f64>)` (`ui_settings.json`) |
| `toast` | `normalize_toast(&Value, &[preset names], now_hhmm: Option<&str>) -> Result<Toast>`, `Toast::queued_json` |
| `events` | `EventManager::{new(max_queue), submit(&Value), clear_source(&str), snapshot()}` priorities, layer ownership, queue |
| `profiles` | `ProfileStore::{new(path), all, current, active_id, activate, update(&Value), save, load}`, `default_profile()` |
| `guard` | `check_request(header: Fn(&str)->Option<String>, port) -> Option<String>`, `check_values(host, origin, sec_fetch_site, port)` |
| `service` | `RuntimeState` (Send+Sync): `snapshot()`, `diagnostics()`, `set_position`, `set_overlay_layers`, `apply_diagnostics`, `set_integration`, `mark_integration`, `touch_browser_source`, `browser_source_active(max_age)`, `count_request`, `update_metrics(f)`, `lock()`, `events`, `profiles: Arc<ProfileStore>`; UDP bridge to 127.0.0.1:8767 (`set_native_bridge(None)` disables) |
| `manifest` | `Manifest::parse(&Value) -> Result<Manifest>` / `.to_json()`, `Setting`, `SettingKind`, `Column`, `Action`; `validate_config(&Manifest, &Value) -> Result<Value>`, `apply_settings(&Manifest, stored: &Map, payload) -> Result<Applied{config, changed}>`, `coerce_setting`, `merge_with_defaults`, `fill_missing_defaults`, `defaults`, `redact(&Manifest, &Value) -> Value`, `looks_secret`, `is_valid_addon_id/setting_key/action_id`, `slug`, `pretty_name`, protocol constants (`API_VERSION`, timeouts, `TOKEN_HEADER`) |
| `command` | `enum Command { Update, Scale, Shutdown, ChatRefresh, ChatClear, OverlayAlert, OverlayClear, Alert(Toast), Horizontal, PixelMap }` |
| `shared` | `Shared`, `Receivers { commands, sounds }`, `RendererRuntime`, `QueuedAlert` |

## Shared (what the HTTP handlers call)

```rust
let (shared, rx) = Shared::new(ProfileStore::new(path));   // Arc<Shared>, Receivers{commands: Receiver<Command>, sounds: Receiver<Sound>}
shared.runtime            // RuntimeState (events, profiles, metrics, position, integrations)
shared.chat               // ChatStore
shared.renderer           // RendererRuntime: set/update/get/snapshot()  (GET /renderer), scale_json() (GET /scale)
shared.queue_update(&Value) -> Result<RingUpdate>          // POST /update
shared.queue_scale(f64, &str) -> Result<()>                // after POST /scale validation + save
shared.queue_toast(&Value, now_hhmm: Option<&str>) -> Result<Toast>   // POST /v1/toast
shared.queue_sound(&Value) -> Result<Sound>                // POST /sound (set_sound_available(false) => Python 503 text)
shared.set_horizontal(&Value) / set_pixel_map(&Value) -> Result<State>   // POST /horizontal, /pixel-map
shared.horizontal() / pixel_map() / visualizer()           // GET states
shared.queue_visualizer_frame(&Value) -> Result<Value>; stop_visualizer(); take_visualizer_frame() -> Option<VisualizerState>
shared.queue_overlay_alert(&Value) -> Result<QueuedAlert{generation, duration}>  // POST /overlay; caller arms timer if duration > 0
shared.expire_overlay_alert(generation) -> bool            // timer callback; sends OverlayClear only for the newest generation
shared.clear_overlay_layers() -> (HorizontalState, PixelMapState)         // renderer applies on OverlayClear
shared.enqueue_chat(&Value) -> Result<Value>; clear_chat()
shared.send(Command) -> bool; shutdown(); alert_generation()
```

## Decisions that differ from Python
* Visualizer frames and sounds use a mailbox / second channel instead of `Command` variants (as in Python they are separate queues).
* Toast `time` default needs the caller's local clock (`now_hhmm`); `std` has no time zone (fallback: UTC).
* Manifest settings serialise in a canonical key order and drop properties irrelevant to their type.
* `set_position` missing `x`/`y` says `x is required.` (Python leaked `KeyError` text); profile dimensions reject booleans.
* `str.isprintable()` is approximated (no Unicode category table in `std`).
* No timers anywhere; stale alert timers are harmless because `expire_overlay_alert` checks the generation.
