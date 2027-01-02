//! No desktop overlay (Linux, macOS): the API, web panel, add-ons and OBS Browser Source work as usual.
//! The cursor position is whatever a native client last sent to `POST /v1/position`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use rr_core::Shared;
use rr_render::{Buttons, Rect, Surface};

use super::Backend;

/// The headless backend.
pub struct Active {
    quit: Arc<AtomicBool>,
}

/// Starts the headless backend and listens for Ctrl+C / SIGTERM.
pub fn create_backend(_settings_dir: &Path) -> Result<Active, String> {
    let quit = Arc::new(AtomicBool::new(false));
    let flag = quit.clone();
    std::thread::Builder::new()
        .name("RubberRingSignals".into())
        .spawn(move || wait_for_signal(&flag))
        .map_err(|e| format!("Cannot start the signal thread: {e}"))?;
    println!("Rubber Ring Follower is running without a desktop overlay (Windows only). Press Ctrl+C to stop.");
    Ok(Active { quit })
}

fn wait_for_signal(quit: &AtomicBool) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    runtime.block_on(async {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let (Ok(mut term), Ok(mut int)) = (
                signal(SignalKind::terminate()),
                signal(SignalKind::interrupt()),
            ) else {
                return;
            };
            tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        quit.store(true, Ordering::SeqCst);
    });
}

impl Backend for Active {
    fn name(&self) -> &'static str {
        "headless"
    }
    fn info(&self) -> String {
        "No desktop overlay on this system; use the OBS Browser Source.".into()
    }
    fn dpi_awareness(&self) -> String {
        "not applicable".into()
    }
    fn draws(&self) -> bool {
        false
    }
    fn wants_bgra(&self) -> bool {
        false
    }
    fn owns_cursor(&self) -> bool {
        false
    }
    fn font(&self) -> Option<Vec<u8>> {
        None
    }
    fn auto_ui_scale(&self) -> (f64, String) {
        (1.12, "automatic (headless default)".into())
    }
    fn screen(&mut self) -> Rect {
        Rect {
            x: -16_384 / 2,
            y: -16_384 / 2,
            w: 16_384,
            h: 16_384,
        }
    }
    fn monitor_count(&self) -> u32 {
        0
    }
    fn cursor(&mut self, shared: &Shared) -> (f32, f32) {
        let state = shared.runtime.lock();
        (state.position.x as f32, state.position.y as f32)
    }
    fn buttons(&mut self) -> Buttons {
        Buttons::default()
    }
    fn present(&mut self, _surfaces: &[Surface<'_>]) {}
    fn keep_on_top(&mut self) {}
    fn pump(&mut self) -> bool {
        self.quit.load(Ordering::SeqCst)
    }
}

/// A command-line WAV player found on `PATH`, if any.
fn player() -> Option<&'static PathBuf> {
    static PLAYER: OnceLock<Option<PathBuf>> = OnceLock::new();
    PLAYER
        .get_or_init(|| {
            let path = std::env::var_os("PATH")?;
            ["afplay", "paplay", "pw-play", "aplay"]
                .iter()
                .find_map(|name| {
                    std::env::split_paths(&path)
                        .map(|dir| dir.join(name))
                        .find(|candidate| candidate.is_file())
                })
        })
        .as_ref()
}

/// Whether sounds can be played on this machine.
pub fn sound_available() -> bool {
    player().is_some()
}

/// Plays a WAV and returns when it has finished.
pub fn play_wav(wav: &[u8]) {
    let Some(player) = player() else {
        return;
    };
    let file = std::env::temp_dir().join(format!("rubber-ring-{}.wav", std::process::id()));
    if std::fs::write(&file, wav).is_err() {
        return;
    }
    let _ = Command::new(player)
        .arg(&file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = std::fs::remove_file(&file);
}

/// Local wall-clock time as `HH:MM`.
pub fn local_hhmm() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let seconds = now as libc::time_t;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: both pointers are valid for the duration of the call; `localtime_r` fills `tm` on success.
    let ok = unsafe { !libc::localtime_r(&seconds, tm.as_mut_ptr()).is_null() };
    if !ok {
        return format!("{:02}:{:02}", now / 3600 % 24, now / 60 % 60);
    }
    // SAFETY: the zero-initialised struct was filled above.
    let tm = unsafe { tm.assume_init() };
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

/// Shows a fatal start-up error (the console already printed it).
pub fn show_error(_title: &str, _message: &str) {}
