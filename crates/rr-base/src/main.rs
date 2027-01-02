//! Rubber Ring Follower: the desktop overlay plus the local add-on platform.

// The release build on Windows is a windowed program (no console); errors are shown in a message box.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod platform;

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use rr_base::addons::{AddonHost, HostOptions};
use rr_base::config;
use rr_base::server::{self, AppState};
use rr_core::consts::API_HOST;
use rr_core::profiles::ProfileStore;
use rr_core::Shared;

fn main() -> ExitCode {
    let settings_dir = config::settings_dir();
    match run(&settings_dir) {
        Ok(code) => code,
        Err(message) => {
            let log = config::write_fatal_log(&settings_dir, &message);
            eprintln!("Rubber Ring Follower could not start.\n\n{message}");
            let details = log.map_or_else(String::new, |path| {
                format!("\n\nFull details: {}", path.display())
            });
            eprintln!("{details}");
            platform::show_error(
                "Rubber Ring Follower",
                &format!("Rubber Ring Follower could not start.\n\n{message}{details}"),
            );
            ExitCode::FAILURE
        }
    }
}

fn run(settings_dir: &std::path::Path) -> Result<ExitCode, String> {
    std::fs::create_dir_all(settings_dir).map_err(|e| {
        format!(
            "Cannot create the settings folder {}: {e}",
            settings_dir.display()
        )
    })?;
    let port = config::api_port()?;
    let listener = match std::net::TcpListener::bind((API_HOST, port)) {
        Ok(listener) => listener,
        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
            if config::another_instance_answers(port) {
                config::log_line(
                    settings_dir,
                    "Another Rubber Ring is already running; opening its panel.",
                );
                if !config::no_browser() {
                    config::open_browser(&format!("http://{API_HOST}:{port}/"));
                }
                return Ok(ExitCode::SUCCESS);
            }
            return Err(format!(
                "Port {port} on {API_HOST} is already used by another program, so the Rubber Ring API cannot start.\n\
                 Close that program, or set RUBBER_RING_PORT to a free port (add-ons and the OBS Browser Source must use the same port)."
            ));
        }
        Err(error) => return Err(format!("Cannot listen on {API_HOST}:{port}: {error}")),
    };

    let profiles = ProfileStore::new(settings_dir.join("obs_profiles.json"));
    let (shared, rx) = Shared::new(profiles);
    shared.set_sound_available(platform::sound_available());

    let api_url = format!("http://{API_HOST}:{port}");
    let (host, host_error) = match AddonHost::new(
        config::addons_dir(),
        settings_dir.join("addons"),
        &api_url,
        HostOptions {
            adopt: platform::job::adopt_child,
            // a folder chosen by hand is taken as it is
            build_dir: config::built_programs_dir(),
            ..HostOptions::default()
        },
    ) {
        Ok(host) => (Some(Arc::new(host)), String::new()),
        Err(error) => {
            config::log_line(
                settings_dir,
                &format!("Add-on runtime unavailable: {error}"),
            );
            (None, error)
        }
    };

    let state = AppState::new(
        shared.clone(),
        host.clone(),
        settings_dir.to_path_buf(),
        port,
    )
    .with_host_error(host_error)
    .with_local_clock(platform::local_hhmm);
    let running =
        server::spawn(listener, state).map_err(|e| format!("Cannot start the HTTP server: {e}"))?;

    if !config::no_browser() {
        let url = format!("{api_url}/");
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(800));
            config::open_browser(&url);
        });
    }

    let result = app::run_overlay(shared.clone(), rx, settings_dir.to_path_buf());

    shared.runtime.close();
    if let Some(host) = &host {
        host.close(2.0);
    }
    running.stop();
    result.map(|()| ExitCode::SUCCESS)
}
