//! The desktop overlay: one loop that drains the command queue, animates, draws and publishes.
//!
//! Everything operating-system specific lives behind [`Backend`] (`platform/windows.rs` on Windows,
//! `platform/headless.rs` elsewhere).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rr_base::config;
use rr_core::overlay::load_saved_overlay_scale;
use rr_core::sound::Sound;
use rr_core::{Command, Receivers, Shared};
use rr_render::{Buttons, Engine, EngineConfig, Input};
use serde_json::json;

use crate::platform::{self, Backend};

/// Frame period while something moves.
const ACTIVE_FRAME: Duration = Duration::from_micros(16_667);
/// Poll period while nothing is visible (a new command wakes the loop immediately).
const IDLE_FRAME: Duration = Duration::from_millis(100);
/// How often slow-changing values (screen size, profile) are re-read and metrics published.
const HOUSEKEEPING: Duration = Duration::from_secs(1);

/// Runs the overlay on the calling thread until a shutdown is requested.
pub fn run_overlay(
    shared: Arc<Shared>,
    rx: Receivers,
    settings_dir: PathBuf,
) -> Result<(), String> {
    let Receivers { commands, sounds } = rx;
    let mut backend = platform::create_backend(&settings_dir)?;
    spawn_sound_thread(sounds);
    std::thread::spawn(rr_render::warm_smoke);

    let (auto_scale, auto_source) = backend.auto_ui_scale();
    let (scale, source) = initial_scale(&settings_dir, (auto_scale, auto_source.clone()))?;
    let mut engine = Engine::new(EngineConfig {
        ui_scale: scale,
        seed: seed(),
        bgra: backend.wants_bgra(),
    });
    if let Some(font) = backend.font() {
        if let Err(error) = engine.set_font(font) {
            config::log_line(&settings_dir, &format!("System font not usable: {error}"));
        }
    }

    shared.renderer.update([
        ("backend", json!(backend.name())),
        ("info", json!(backend.info())),
        ("ui_scale", json!(engine.ui_scale())),
        ("ui_scale_source", json!(source)),
        ("auto_ui_scale", json!(auto_scale)),
        ("auto_ui_scale_source", json!(auto_source)),
        ("dpi_awareness", json!(backend.dpi_awareness())),
    ]);
    publish_screen(&shared, &mut backend);
    config::log_line(
        &settings_dir,
        &format!(
            "Overlay started: {} (UI scale {scale:.3}, {source})",
            backend.info()
        ),
    );

    let ripples = std::env::var("RUBBER_RING_CLICK_RIPPLES").is_ok_and(|v| v == "1");
    let started = Instant::now();
    let mut last_step = started;
    let mut last_housekeeping = started;
    let mut screen = backend.screen();
    let mut active = true;
    let mut meter = Meter::new(started);
    let mut next_frame = started;
    let mut last_obs = started;

    loop {
        // Wait for the next frame.  While idle, a command ends the wait early.
        let mut woke_with = None;
        if active {
            backend.wait_for_frame(next_frame);
        } else {
            match commands.recv_timeout(IDLE_FRAME) {
                Ok(command) => woke_with = Some(command),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }

        if backend.pump() {
            return Ok(());
        }
        if !drain(&shared, &mut engine, woke_with, &commands) {
            return Ok(());
        }
        if let Some(frame) = shared.take_visualizer_frame() {
            engine.set_visualizer(&frame);
        }

        let now = Instant::now();
        let dt = now.duration_since(last_step);
        last_step = now;
        // Deadlines accumulate, so a slightly late wake-up does not lower the frame rate.
        // (Never further away than one frame: the screen may refresh faster than 60 Hz.)
        next_frame = (next_frame + ACTIVE_FRAME).clamp(now, now + ACTIVE_FRAME);

        if now.duration_since(last_housekeeping) >= HOUSEKEEPING {
            last_housekeeping = now;
            screen = backend.screen();
            publish_screen(&shared, &mut backend);
            engine.set_particle_density(particle_density(&shared));
            backend.keep_on_top();
        }

        let cursor = backend.cursor(&shared);
        let buttons = backend.buttons();
        engine.step(&Input {
            cursor,
            buttons: if ripples { buttons } else { Buttons::default() },
            screen,
            dt: dt.as_secs_f32(),
            time: now.duration_since(started).as_secs_f64(),
        });

        let obs_active = shared.runtime.browser_source_active(2.5);
        let mut visible = false;
        if backend.draws() {
            let surfaces = engine.render().len();
            visible = surfaces > 0;
            if engine.frame_changed() {
                // A second call returns the same buffers without drawing again.
                backend.present(&engine.render());
                meter.frame(engine.stats().render_ms);
            }
        }
        // The OBS page needs no more than 60 updates a second, however fast the screen is.
        if obs_active && now.duration_since(last_obs) >= ACTIVE_FRAME - Duration::from_millis(2) {
            last_obs = now;
            publish_to_obs(&shared, &engine, &backend, cursor, buttons);
        }
        active = visible || obs_active;
        meter.publish(&shared, &engine, now);
    }
}

/// Applies every queued command.  Returns `false` on shutdown.
fn drain(
    shared: &Shared,
    engine: &mut Engine,
    first: Option<Command>,
    commands: &Receiver<Command>,
) -> bool {
    let mut next = first;
    let mut chat_changed = false;
    loop {
        let command = match next.take() {
            Some(command) => command,
            None => match commands.try_recv() {
                Ok(command) => command,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return false,
            },
        };
        match command {
            Command::Shutdown => return false,
            Command::ChatRefresh | Command::ChatClear => chat_changed = true,
            Command::Scale { scale, source } => {
                shared.renderer.set("ui_scale_source", source.clone());
                engine.apply(Command::Scale { scale, source });
                shared.renderer.set("ui_scale", engine.ui_scale());
            }
            Command::OverlayClear { generation } => {
                // An older alert that expires after a newer one arrived changes nothing.
                if generation == shared.alert_generation() {
                    shared.clear_overlay_layers();
                }
                engine.apply(Command::OverlayClear { generation });
            }
            other => engine.apply(other),
        }
    }
    if chat_changed {
        engine.set_chat(&shared.chat.active());
    }
    true
}

/// Start-up scale: environment override, then the value saved from the web panel, then automatic.
fn initial_scale(settings_dir: &Path, auto: (f64, String)) -> Result<(f64, String), String> {
    let raw = std::env::var("RUBBER_RING_UI_SCALE").unwrap_or_default();
    let raw = raw.trim();
    if !raw.is_empty() {
        return match raw.parse::<f64>() {
            Ok(scale) if (0.75..=2.0).contains(&scale) => {
                Ok((scale, "environment override".into()))
            }
            _ => Err("RUBBER_RING_UI_SCALE must be a number between 0.75 and 2.00.".into()),
        };
    }
    if let Some(saved) = load_saved_overlay_scale(settings_dir) {
        return Ok((saved, "saved browser setting".into()));
    }
    Ok(auto)
}

fn seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0xC0FFEE, |d| d.as_nanos() as u64)
}

fn publish_screen(shared: &Shared, backend: &mut platform::Active) {
    let screen = backend.screen();
    shared.renderer.set(
        "virtual_screen",
        json!({
            "left": screen.x,
            "top": screen.y,
            "width": screen.w,
            "height": screen.h,
            "monitor_count": backend.monitor_count(),
        }),
    );
}

/// `particle_density` of the active OBS profile (1.0 when unset).
fn particle_density(shared: &Shared) -> f64 {
    let profiles = shared.profiles().all();
    let active = profiles["active"].as_str().unwrap_or("primary");
    profiles["profiles"][active]["particle_density"]
        .as_f64()
        .unwrap_or(1.0)
}

/// Mirrors cursor position and visual layers to the OBS Browser Source.
fn publish_to_obs(
    shared: &Shared,
    engine: &Engine,
    backend: &platform::Active,
    cursor: (f32, f32),
    buttons: Buttons,
) {
    if backend.owns_cursor() {
        let pressed: Vec<&str> = [
            ("left", buttons.left),
            ("right", buttons.right),
            ("middle", buttons.middle),
        ]
        .into_iter()
        .filter_map(|(name, down)| down.then_some(name))
        .collect();
        let _ = shared.runtime.set_position(&json!({
            "x": cursor.0,
            "y": cursor.1,
            "display": "virtual-desktop",
            "buttons": pressed,
        }));
    }
    let _ = shared.runtime.set_overlay_layers(&engine.obs_layers());
}

/// Frame-rate bookkeeping for `GET /renderer`.
struct Meter {
    window_started: Instant,
    frames: u32,
    render_ms: f64,
}

impl Meter {
    fn new(now: Instant) -> Meter {
        Meter {
            window_started: now,
            frames: 0,
            render_ms: 0.0,
        }
    }

    fn frame(&mut self, render_ms: f64) {
        self.frames += 1;
        self.render_ms = render_ms;
    }

    fn publish(&mut self, shared: &Shared, engine: &Engine, now: Instant) {
        let elapsed = now.duration_since(self.window_started).as_secs_f64();
        if elapsed < 1.0 {
            return;
        }
        let fps = f64::from(self.frames) / elapsed;
        let stats = engine.stats();
        let round = |v: f64| (v * 100.0).round() / 100.0;
        shared.renderer.update([
            ("fps", json!((fps * 10.0).round() / 10.0)),
            (
                "frame_ms",
                json!(if fps > 0.0 { round(1000.0 / fps) } else { 0.0 }),
            ),
            ("render_ms", json!(round(self.render_ms))),
            ("objects", json!(stats.objects)),
            ("particles", json!(stats.particles)),
        ]);
        self.window_started = now;
        self.frames = 0;
    }
}

/// Plays queued sounds one after another on their own thread.
fn spawn_sound_thread(sounds: Receiver<Sound>) {
    std::thread::Builder::new()
        .name("RubberRingSoundPlayer".into())
        .spawn(move || {
            for sound in sounds {
                platform::play_wav(&sound.to_wav());
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rr_core::profiles::ProfileStore;

    fn shared(dir: &Path) -> (Arc<Shared>, Receivers) {
        Shared::new(ProfileStore::new(dir.join("obs_profiles.json")))
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rr-app-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn drain_stops_on_shutdown() {
        let dir = temp_dir("shutdown");
        let (shared, rx) = shared(&dir);
        let mut engine = Engine::new(EngineConfig {
            ui_scale: 1.0,
            seed: 1,
            bgra: false,
        });
        assert!(drain(&shared, &mut engine, None, &rx.commands));
        shared.shutdown();
        assert!(!drain(&shared, &mut engine, None, &rx.commands));
    }

    #[test]
    fn drain_publishes_a_new_scale() {
        let dir = temp_dir("scale");
        let (shared, rx) = shared(&dir);
        let mut engine = Engine::new(EngineConfig {
            ui_scale: 1.0,
            seed: 1,
            bgra: false,
        });
        shared.queue_scale(1.5, "saved browser setting").unwrap();
        assert!(drain(&shared, &mut engine, None, &rx.commands));
        assert!((shared.renderer.ui_scale() - 1.5).abs() < 1e-9);
        assert_eq!(
            shared.renderer.scale_json()["ui_scale_source"],
            "saved browser setting"
        );
    }
}
