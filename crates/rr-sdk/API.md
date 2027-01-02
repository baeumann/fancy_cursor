# rr-sdk API (blocking, std threads + ureq, no async)

Add `rr-sdk = { workspace = true }` and `serde_json`. Everything is re-exported at the crate root (`use rr_sdk::*`).

**Connect** (`connection.rs`)
- `connect_addon(manifest: serde_json::Value, ConnectOptions) -> Connection` – returns at once, a thread keeps the link. Works for folder add-ons (env `RUBBER_RING_*`: register + heartbeat) and hand-started ones (HTTP connect + long-poll).
- `ConnectOptions::new()` chain: `.addon_id(s)` `.api_url(s)` `.on_action(|action:&str, args:&[String]| -> Result<String,String>)` `.on_config(|&Value|)` `.on_shutdown(||)` `.exit_with_base(bool=true)` `.exit_process(bool=true)` `.restart_on_config(bool)` `.wait(Duration)` `.logger(Logger)` `.environment(Environment)` `.timings(Timings)`. No `on_action` = the program is re-run with `--api-url --config <args>` (one-shot actions). `on_config` is also called once when the user presses Allow.
- `Connection` (Clone; last drop = `close()`): `config() -> Value` (secrets incl.; `{}` while pending) · `config_path()` · `reload_config()` · `addon_id()` · `base_url()` · `mode() -> Mode::{Process,Http}` · `client() -> Client` · `api_version() -> u32` · `check_api_version(min) -> Result<(),String>` · `is_connected()` · `is_approved()` / `approval() -> Approval::{Pending,Approved}` · `wait_connected(Duration) -> bool` · `wait_approved(Duration) -> bool` · `should_stop()` · `stop_reason() -> Option<StopReason>` · `wait_for_shutdown() -> StopReason` · `wait_for_shutdown_timeout(Duration) -> Option<StopReason>` · `close()`.
- `StopReason::{Shutdown, BaseGone, Disconnected, Denied, Closed}`. Shutdown/BaseGone call `on_shutdown`, then the process exits 4 s later unless `exit_process(false)` (so `main` should return on `wait_for_shutdown()`). Disconnected/Denied only stop the SDK.

**Client** (`client.rs`) `Client::new(url)` / `from_environment()` / `with_timeout(url, d)`; all `-> Result<Value, ClientError::{Unreachable(String), Status{status,message}}>`: `health()`, `wait_for_health(d)`, `send_event(&Event)`, `clear_events(source_id)`, `toast(&Toast)`, `chat(&Value)`, `clear_chat()`, `visualizer_frame(&Value)`, `visualizer_stop()`, generic `get_json(path)` / `post_json(path,&Value)`; `update_position(&Position)` is fire-and-forget (newest wins, worker thread). Builders: `Event::new(event, source_id).priority().layers().duration().text().sound().with(k,v)`, `Toast::new(title).label().time().sound().duration().color()`, `Position::new(x,y)`.

**Helpers** `CliArgs::parse() -> {api_url, config, log_file, rest}` (+ `base_url()`, `logger()`, `config_path(id, fallback)`, `load_config(id)`) · `Logger::{stderr(), to_file(path), silent()}` with `info/warn/error/debug` · `default_config_path`, `read_config_file`, `base_url_from_environment` · `validate_manifest(&Value) -> Result<(),String>` (light, same limits as `addons/manifest.schema.json`).

**Tests** `rr_sdk::testing::MockBase::start()` / `start_with(MockOptions{require_approval, connection_timeout, ..})`: `url()`, `addon(id)`, `save_config(id, json)`, `run_action(id, action) -> Result<String,String>`, `approve/deny/disconnect(id)`, `shutdown(grace)`, `stop()` (crash), `forget_sessions()`, `launch(id) -> token` (folder add-on), `toasts()`, `requests_to(path)`; plus `wait_until(timeout, || bool)`, `free_port()`. In tests use `ConnectOptions::environment(Environment::empty()).exit_process(false).logger(Logger::silent())` and short `Timings`.

```rust
use rr_sdk::{connect_addon, CliArgs, ConnectOptions, Toast};
use serde_json::json;

let cli = CliArgs::parse();                       // --api-url / --config / --log-file from the base
let client = rr_sdk::Client::new(cli.base_url());
let manifest = json!({"name": "Demo", "settings": [{"key": "greeting", "type": "text", "default": "hi"}],
                      "actions": [{"id": "hello", "label": "Say hello"}]});
let connection = connect_addon(manifest, ConnectOptions::new().addon_id("demo").logger(cli.logger())
    .on_action(move |action, _args| match action {
        "hello" => client.toast(&Toast::new("Hello!")).map(|_| "sent".into()).map_err(|e| e.to_string()),
        other => Err(format!("unknown action {other}")),
    })
    .on_config(|config| println!("settings now {config}")));
connection.wait_approved(std::time::Duration::from_secs(1)); // optional: pending until the user presses Allow
let why = connection.wait_for_shutdown();         // returns when Rubber Ring quits / is gone / user disconnects
connection.close();
```
