//! End-to-end tests of the SDK against `testing::MockBase` (port of tests/test_addon_sdk.py).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rr_sdk::testing::{free_port, wait_until, MockBase, MockOptions};
use rr_sdk::*;
use serde_json::{json, Value};

const T: Duration = Duration::from_secs(8);

fn manifest() -> Value {
    json!({
        "name": "Demo Add-on", "description": "Contributed by the add-on itself.",
        "settings": [
            {"key": "host", "label": "Host", "type": "text", "default": "localhost"},
            {"key": "password", "label": "Password", "type": "password", "default": "", "secret": true},
        ],
        "actions": [{"id": "ping", "label": "Ping", "args": ["--ping"]}],
    })
}

fn fast() -> Timings {
    Timings {
        heartbeat_interval: Duration::from_millis(100),
        reconnect_delay: Duration::from_millis(100),
        poll_wait: Duration::from_millis(500),
        base_gone: Duration::from_millis(700),
        shutdown_grace: Duration::from_millis(100),
        register_retries: 3,
        register_retry_delay: Duration::from_millis(50),
        ..Timings::default()
    }
}

fn options(base: &MockBase) -> ConnectOptions {
    ConnectOptions::new()
        .api_url(base.url())
        .addon_id("demo")
        .environment(Environment::empty())
        .exit_process(false)
        .logger(Logger::silent())
        .timings(fast())
}

fn connect(base: &MockBase) -> Connection {
    let connection = connect_addon(manifest(), options(base));
    assert!(connection.wait_connected(T), "did not connect");
    connection
}

#[test]
fn a_running_program_appears_in_the_panel_and_leaves_with_it() {
    let base = MockBase::start();
    assert!(base.addon("demo").is_none());
    let connection = connect(&base);
    let item = base.addon("demo").unwrap();
    assert_eq!(
        (item["name"].as_str(), item["connection"].as_str()),
        (Some("Demo Add-on"), Some("http"))
    );
    assert_eq!(item["settings"].as_array().unwrap().len(), 2);
    assert_eq!(connection.mode(), Mode::Http);
    assert_eq!(connection.api_version(), 1);
    assert!(connection.check_api_version(1).is_ok());
    assert!(connection.check_api_version(2).is_err());
    assert_eq!(connection.config()["host"], "localhost");
    connection.close();
    assert!(base.addon("demo").is_none());
    assert_eq!(connection.stop_reason(), Some(StopReason::Closed));
}

#[test]
fn dropping_the_last_handle_leaves_the_panel() {
    let base = MockBase::start();
    let connection = connect(&base);
    let second = connection.clone();
    drop(connection);
    assert!(base.addon("demo").is_some());
    drop(second);
    assert!(base.addon("demo").is_none());
}

#[test]
fn saved_settings_reach_the_program_with_secrets() {
    let base = MockBase::start();
    let received = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = received.clone();
    let connection = connect_addon(
        manifest(),
        options(&base).on_config(move |c| sink.lock().unwrap().push(c.clone())),
    );
    assert!(connection.wait_connected(T));
    base.save_config("demo", json!({"host": "obs.local", "password": "hunter2"}))
        .unwrap();
    assert!(wait_until(T, || !received.lock().unwrap().is_empty()));
    let last = received.lock().unwrap().last().cloned().unwrap();
    assert_eq!(
        (last["host"].as_str(), last["password"].as_str()),
        (Some("obs.local"), Some("hunter2"))
    );
    assert_eq!(connection.config()["host"], "obs.local");
}

#[test]
fn a_button_runs_the_handler_and_shows_its_answer() {
    let base = MockBase::start();
    let calls = Arc::new(Mutex::new(Vec::<(String, Vec<String>)>::new()));
    let log = calls.clone();
    let connection = connect_addon(
        manifest(),
        options(&base).on_action(move |action, args| {
            log.lock().unwrap().push((action.to_owned(), args.to_vec()));
            match args.first().map(String::as_str) {
                Some("--fail") => Err("not today".into()),
                Some("--panic") => panic!("kaboom"),
                _ => Ok("pong".into()),
            }
        }),
    );
    assert!(connection.wait_connected(T));
    assert_eq!(base.run_action("demo", "ping"), Ok("pong".to_owned()));
    assert_eq!(
        calls.lock().unwrap().as_slice(),
        [("ping".to_owned(), vec!["--ping".to_owned()])]
    );
    // The mock sends the manifest's args; reconnect with other args to exercise the failure paths.
    let mut changed = manifest();
    changed["actions"][0]["args"] = json!(["--fail"]);
    drop(connection);
    let connection = connect_addon(
        changed.clone(),
        options(&base).on_action(|_, args| {
            if args[0] == "--fail" {
                Err("not today".into())
            } else {
                Ok(String::new())
            }
        }),
    );
    assert!(connection.wait_connected(T));
    assert_eq!(base.run_action("demo", "ping"), Err("not today".to_owned()));
    drop(connection);
    changed["actions"][0]["args"] = json!(["--panic"]);
    let connection = connect_addon(changed, options(&base).on_action(|_, _| panic!("kaboom")));
    assert!(connection.wait_connected(T));
    let answer = base.run_action("demo", "ping");
    assert!(answer.unwrap_err().contains("kaboom"));
    assert!(
        !connection.should_stop(),
        "a panicking handler must not end the connection"
    );
}

#[test]
fn long_output_is_cut_to_4000_characters() {
    let base = MockBase::start();
    let connection = connect_addon(
        manifest(),
        options(&base).on_action(|_, _| Ok("é".repeat(5000))),
    );
    assert!(connection.wait_connected(T));
    assert_eq!(
        base.run_action("demo", "ping").unwrap().chars().count(),
        4000
    );
}

#[test]
fn disconnect_in_the_panel_removes_it_and_the_program_stays_away() {
    let base = MockBase::start();
    let connection = connect(&base);
    base.disconnect("demo");
    assert!(base.addon("demo").is_none());
    assert_eq!(
        connection.wait_for_shutdown_timeout(T),
        Some(StopReason::Disconnected)
    );
    assert!(!connection.is_connected());
    std::thread::sleep(Duration::from_millis(400));
    assert!(base.addon("demo").is_none(), "it must not sneak back in");
}

#[test]
fn a_program_that_stops_answering_disappears() {
    let base = MockBase::start_with(MockOptions {
        connection_timeout: Duration::from_millis(400),
        ..MockOptions::default()
    });
    let connection = connect(&base);
    connection.abandon();
    assert!(wait_until(T, || base.addon("demo").is_none()));
}

#[test]
fn a_second_program_cannot_take_over_a_live_id() {
    let base = MockBase::start();
    let _connection = connect(&base);
    let client = Client::new(base.url());
    let answer = client.post_json(
        "/v1/addons/connect",
        &json!({"addon_id": "demo", "manifest": {"name": "Impostor"}}),
    );
    assert!(
        matches!(answer, Err(ClientError::Status { status: 409, .. })),
        "{answer:?}"
    );
    assert_eq!(base.addon("demo").unwrap()["name"], "Demo Add-on");
}

#[test]
fn it_reconnects_after_rubber_ring_forgets_it() {
    let base = MockBase::start();
    let connection = connect(&base);
    base.forget_sessions();
    assert!(base.addon("demo").is_none());
    assert!(wait_until(T, || base.addon("demo").is_some()
        && connection.is_connected()));
    assert!(!connection.should_stop());
}

#[test]
fn it_connects_as_soon_as_rubber_ring_starts() {
    let port = free_port();
    let connection = connect_addon(
        manifest(),
        ConnectOptions::new()
            .api_url(format!("http://127.0.0.1:{port}"))
            .addon_id("demo")
            .environment(Environment::empty())
            .exit_process(false)
            .logger(Logger::silent())
            .timings(fast()),
    );
    std::thread::sleep(Duration::from_millis(400));
    assert!(!connection.is_connected());
    let late = MockBase::start_with(MockOptions {
        port: Some(port),
        ..MockOptions::default()
    });
    assert!(connection.wait_connected(T));
    assert_eq!(late.addon("demo").unwrap()["connection"], "http");
}

#[test]
fn approval_flow_pending_then_allowed() {
    let base = MockBase::start_with(MockOptions {
        require_approval: true,
        ..MockOptions::default()
    });
    let configs = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = configs.clone();
    let connection = connect_addon(
        manifest(),
        options(&base).on_config(move |c| sink.lock().unwrap().push(c.clone())),
    );
    assert!(connection.wait_connected(T));
    assert_eq!(connection.approval(), Approval::Pending);
    assert!(!connection.is_approved());
    assert_eq!(connection.config(), json!({}));
    assert_eq!(base.addon("demo").unwrap()["approval"], "pending");
    assert!(base.run_action("demo", "ping").is_err());
    assert!(base.save_config("demo", json!({"host": "x"})).is_err());
    base.approve("demo");
    assert!(connection.wait_approved(T));
    assert_eq!(connection.config()["host"], "localhost");
    assert!(
        wait_until(T, || !configs.lock().unwrap().is_empty()),
        "on_config gets the settings on approval"
    );
    assert!(base.save_config("demo", json!({"host": "y"})).is_ok());
    assert!(wait_until(T, || connection.config()["host"] == "y"));
}

#[test]
fn an_add_on_allowed_before_is_approved_at_once() {
    let base = MockBase::start_with(MockOptions {
        require_approval: true,
        ..MockOptions::default()
    });
    base.approve("demo");
    let connection = connect(&base);
    assert!(connection.is_approved());
    assert_eq!(connection.config()["host"], "localhost");
}

#[test]
fn denied_in_the_panel_stops_for_good() {
    let base = MockBase::start_with(MockOptions {
        require_approval: true,
        ..MockOptions::default()
    });
    let connection = connect(&base);
    base.deny("demo");
    assert_eq!(
        connection.wait_for_shutdown_timeout(T),
        Some(StopReason::Denied)
    );
    // Connecting again is answered with 403 + denied: the SDK must stop at once, not retry.
    let again = connect_addon(manifest(), options(&base));
    assert_eq!(again.wait_for_shutdown_timeout(T), Some(StopReason::Denied));
    assert!(base.addon("demo").is_none());
}

#[test]
fn a_hand_started_add_on_is_told_to_close_when_rubber_ring_quits() {
    let base = MockBase::start();
    let calls = Arc::new(Mutex::new(0));
    let counter = calls.clone();
    let connection = connect_addon(
        manifest(),
        options(&base).on_shutdown(move || *counter.lock().unwrap() += 1),
    );
    assert!(connection.wait_connected(T));
    let started = Instant::now();
    base.shutdown(Duration::from_secs(3));
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "it heard the message, no need to wait the grace time"
    );
    assert!(wait_until(T, || *calls.lock().unwrap() == 1));
    assert_eq!(connection.wait_for_shutdown(), StopReason::Shutdown);
    assert!(base.addon("demo").is_none());
}

#[test]
fn an_add_on_between_two_polls_still_hears_shutdown() {
    let base = MockBase::start();
    let mut timings = fast();
    timings.poll_wait = Duration::from_millis(50);
    let connection = connect_addon(manifest(), options(&base).timings(timings));
    assert!(connection.wait_connected(T));
    base.shutdown(Duration::from_secs(3));
    assert_eq!(
        connection.wait_for_shutdown_timeout(T),
        Some(StopReason::Shutdown)
    );
}

#[test]
fn losing_rubber_ring_without_a_goodbye_ends_the_add_on_too() {
    let base = MockBase::start();
    let called = Arc::new(Mutex::new(false));
    let flag = called.clone();
    let connection = connect_addon(
        manifest(),
        options(&base).on_shutdown(move || *flag.lock().unwrap() = true),
    );
    assert!(connection.wait_connected(T));
    base.stop();
    assert_eq!(
        connection.wait_for_shutdown_timeout(T),
        Some(StopReason::BaseGone)
    );
    assert!(wait_until(T, || *called.lock().unwrap()));
}

#[test]
fn a_service_can_choose_to_outlive_rubber_ring() {
    let base = MockBase::start();
    let connection = connect_addon(manifest(), options(&base).exit_with_base(false));
    assert!(connection.wait_connected(T));
    base.stop();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!connection.should_stop());
}

#[test]
fn an_add_on_waiting_for_a_late_rubber_ring_does_not_give_up() {
    let port = free_port();
    let connection = connect_addon(
        manifest(),
        ConnectOptions::new()
            .api_url(format!("http://127.0.0.1:{port}"))
            .addon_id("demo")
            .environment(Environment::empty())
            .exit_process(false)
            .logger(Logger::silent())
            .timings(fast()),
    );
    std::thread::sleep(Duration::from_millis(1200)); // longer than base_gone
    assert!(!connection.should_stop());
}

#[test]
fn a_launched_add_on_registers_with_its_token_and_keeps_its_controls_alive() {
    let base = MockBase::start();
    let token = base.launch("demo");
    let connection = connect_addon(
        manifest(),
        ConnectOptions::new()
            .environment(Environment::launched(&base.url(), "demo", &token))
            .exit_process(false)
            .logger(Logger::silent())
            .timings(fast()),
    );
    assert_eq!(connection.mode(), Mode::Process);
    assert_eq!(connection.addon_id(), "demo");
    assert!(connection.wait_connected(T));
    assert!(connection.is_approved());
    assert_eq!(base.addon("demo").unwrap()["connection"], "process");
    assert!(wait_until(T, || base.heartbeats("demo") >= 2));
    base.stop();
    assert_eq!(
        connection.wait_for_shutdown_timeout(T),
        Some(StopReason::BaseGone)
    );
}

#[test]
fn a_launched_add_on_with_a_wrong_token_is_refused_and_a_silent_one_expires() {
    let base = MockBase::start_with(MockOptions {
        heartbeat_timeout: Duration::from_millis(400),
        ..MockOptions::default()
    });
    base.launch("demo");
    let refused = connect_addon(
        manifest(),
        ConnectOptions::new()
            .environment(Environment::launched(&base.url(), "demo", "wrong"))
            .exit_process(false)
            .logger(Logger::silent())
            .timings(fast()),
    );
    assert!(!refused.wait_connected(Duration::from_millis(600)));
    assert!(base.addon("demo").is_none());

    let token = base.launch("demo");
    let ok = connect_addon(
        manifest(),
        ConnectOptions::new()
            .environment(Environment::launched(&base.url(), "demo", &token))
            .exit_process(false)
            .logger(Logger::silent())
            .timings(fast()),
    );
    assert!(ok.wait_connected(T));
    ok.abandon();
    assert!(wait_until(T, || base.addon("demo").is_none()));
}

#[test]
fn a_launched_add_on_reads_its_settings_file() {
    let base = MockBase::start();
    let token = base.launch("demo");
    let path = std::env::temp_dir().join(format!("rr-sdk-env-{}.json", std::process::id()));
    std::fs::write(&path, r#"{"host":"from-file"}"#).unwrap();
    let mut env = Environment::launched(&base.url(), "demo", &token);
    env.config_path = Some(path.clone());
    let connection = connect_addon(
        manifest(),
        ConnectOptions::new()
            .environment(env)
            .exit_process(false)
            .logger(Logger::silent())
            .timings(fast()),
    );
    assert!(connection.wait_connected(T));
    assert_eq!(connection.config()["host"], "from-file");
    assert_eq!(connection.config_path(), Some(path.clone()));
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_bad_id_or_manifest_is_refused_and_a_garbage_server_does_not_panic() {
    let base = MockBase::start();
    let client = Client::new(base.url());
    for body in [
        json!({"addon_id": "Bad ID", "manifest": manifest()}),
        json!({"addon_id": "ok", "manifest": "nope"}),
    ] {
        assert!(matches!(
            client.post_json("/v1/addons/connect", &body),
            Err(ClientError::Status { status: 400, .. })
        ));
    }
    // A server that answers 200 with garbage to everything.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buffer = [0u8; 2048];
            let _ = stream.read(&mut buffer);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nnot json",
            );
        }
    });
    let connection = connect_addon(manifest(), options(&base).api_url(url));
    std::thread::sleep(Duration::from_millis(500));
    assert!(!connection.is_connected());
    assert!(!connection.should_stop());
}

#[test]
fn the_client_reaches_the_service_routes() {
    let base = MockBase::start();
    let client = Client::new(base.url());
    assert_eq!(client.health().unwrap()["api_version"], 1);
    assert!(client.wait_for_health(Duration::from_secs(2)).is_ok());
    client
        .toast(&Toast::new("Hi there").label("hello").duration(3.0))
        .unwrap();
    assert_eq!(base.toasts()[0]["title"], "Hi there");
    client.send_event(&Event::new("ping", "me")).unwrap();
    client.clear_events("my source/1").unwrap();
    assert!(base
        .requests()
        .iter()
        .any(|r| r.method == "DELETE" && r.path == "/v1/events"));
    client
        .chat(&json!({"username": "a", "message": "b"}))
        .unwrap();
    client.clear_chat().unwrap();
    client
        .visualizer_frame(&json!({"levels": [0.5], "visible": true}))
        .unwrap();
    client.visualizer_stop().unwrap();
    assert_eq!(base.requests_to("/visualizer/stop").len(), 1);
    // Positions are queued; only the newest of a burst has to arrive.
    for i in 0..50 {
        client.update_position(&Position::new(f64::from(i), 2.0));
    }
    assert!(wait_until(T, || base
        .requests_to("/v1/position")
        .last()
        .is_some_and(|r| r.body["x"] == 49.0)));
    assert!(base.requests_to("/v1/position").len() <= 50);
    let gone = Client::with_timeout("http://127.0.0.1:9", Duration::from_millis(300));
    assert!(gone.toast(&Toast::new("x")).is_err());
    gone.update_position(&Position::new(1.0, 1.0)); // must not panic or block
}

#[test]
fn the_connection_hands_out_a_working_client() {
    let base = MockBase::start();
    let connection = connect(&base);
    connection
        .client()
        .toast(&Toast::new("From the add-on"))
        .unwrap();
    assert_eq!(base.toasts().len(), 1);
}
