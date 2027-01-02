//! Runs the sample as a real program against the SDK's mock base: it connects, is allowed, answers a button
//! press and closes together with Rubber Ring.

use std::process::{Command, Stdio};
use std::time::Duration;

use rr_sdk::testing::{wait_until, MockBase, MockOptions};
use serde_json::json;

#[test]
fn the_sample_connects_waits_for_approval_answers_a_button_and_closes_with_rubber_ring() {
    let base = MockBase::start_with(MockOptions {
        require_approval: true,
        ..MockOptions::default()
    });
    let mut command = Command::new(env!("CARGO_BIN_EXE_hello-rust"));
    command
        .arg(base.url())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (name, _) in std::env::vars().filter(|(name, _)| name.starts_with("RUBBER_RING_")) {
        command.env_remove(name);
    }
    let mut child = command.spawn().expect("start the sample");
    let timeout = Duration::from_secs(15);

    assert!(
        wait_until(timeout, || base.addon("hello-rust").is_some()),
        "the sample did not connect"
    );
    assert_eq!(base.addon("hello-rust").unwrap()["approval"], "pending"); // nothing shown before the user allows it
    base.approve("hello-rust");
    assert!(wait_until(timeout, || base
        .addon("hello-rust")
        .is_some_and(|a| a["approval"] == "approved")));
    assert_eq!(
        base.addon("hello-rust").unwrap()["settings"][0]["key"],
        "greeting"
    );

    base.save_config("hello-rust", json!({"greeting": "Hi there"}))
        .unwrap();
    // The settings message is delivered by the next poll; the action must see the new greeting.
    assert!(wait_until(timeout, || base
        .run_action("hello-rust", "hello")
        .is_ok_and(|text| text.contains("Hi there"))));
    assert_eq!(base.toasts().last().unwrap()["title"], "Hi there");

    base.shutdown(Duration::from_secs(3)); // Rubber Ring quits
    let status = wait_exit(&mut child, timeout);
    assert_eq!(
        status,
        Some(0),
        "the sample must close itself with exit code 0"
    );
}

fn wait_exit(child: &mut std::process::Child, timeout: Duration) -> Option<i32> {
    let mut code = None;
    let done = wait_until(timeout, || match child.try_wait() {
        Ok(Some(status)) => {
            code = status.code();
            true
        }
        _ => false,
    });
    if !done {
        let _ = child.kill();
        let _ = child.wait();
    }
    code
}
