//! Audio input: the system's playback (WASAPI loopback on Windows, the monitor of the default sink on Linux) or
//! a microphone.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};

use crate::spectrum::BLOCK;

#[derive(Default)]
struct Shared {
    samples: Mutex<VecDeque<f32>>,
    /// Counts callbacks, so a stream that delivers nothing is noticed.
    blocks: AtomicU64,
    failed: AtomicBool,
}

pub struct Capture {
    _stream: cpal::Stream,
    shared: Arc<Shared>,
    pub device: String,
    pub rate: u32,
    seen: u64,
}

pub struct Wanted<'a> {
    /// `true`: what the computer plays; `false`: a microphone or other input.
    pub system: bool,
    /// Part of a device name; empty for the default device.
    pub device: &'a str,
}

fn name_of(device: &cpal::Device) -> String {
    device.name().unwrap_or_else(|_| "unnamed device".into())
}

fn matching(devices: impl Iterator<Item = cpal::Device>, wanted: &str) -> Option<cpal::Device> {
    let wanted = wanted.to_lowercase();
    devices
        .into_iter()
        .find(|d| name_of(d).to_lowercase().contains(&wanted))
}

/// The name of the device that would be used when none is named (to follow a change of the default device).
pub fn default_device_name(system: bool) -> Option<String> {
    let host = cpal::default_host();
    let device = if system && cfg!(windows) {
        host.default_output_device()
    } else {
        host.default_input_device()
    };
    device.map(|d| name_of(&d))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn select_monitor(wanted: &str) {
    // PipeWire and PulseAudio expose playback as "<sink>.monitor"; their ALSA plugin records from PULSE_SOURCE.
    let source = if wanted.ends_with(".monitor") {
        Some(wanted.to_string())
    } else {
        std::process::Command::new("pactl")
            .arg("get-default-sink")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|sink| format!("{sink}.monitor"))
    };
    if let Some(source) = source {
        std::env::set_var("PULSE_SOURCE", source);
    }
}

/// The device and its configuration.
fn pick(wanted: &Wanted) -> Result<(cpal::Device, cpal::SupportedStreamConfig), String> {
    let host = cpal::default_host();
    let list_error = |e: cpal::DevicesError| format!("Could not list audio devices: {e}");
    let config_error =
        |e: cpal::DefaultStreamConfigError| format!("Could not open the audio device: {e}");
    let missing = || format!("No audio device matches '{}'.", wanted.device);

    // On Windows, recording from a playback device captures what it plays.
    if wanted.system && cfg!(windows) {
        let device = if wanted.device.is_empty() {
            host.default_output_device()
                .ok_or("Windows reports no playback device.")?
        } else {
            matching(host.output_devices().map_err(list_error)?, wanted.device)
                .ok_or_else(missing)?
        };
        let config = device.default_output_config().map_err(config_error)?;
        return Ok((device, config));
    }
    if wanted.system && cfg!(target_os = "macos") && wanted.device.is_empty() {
        return Err("macOS cannot record system audio by itself: install a virtual device such as BlackHole and \
                    enter its name under Device."
            .into());
    }
    #[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(unused_mut))]
    let mut name = wanted.device.to_string();
    #[cfg(all(unix, not(target_os = "macos")))]
    if wanted.system {
        select_monitor(wanted.device);
        if name.is_empty() || name.ends_with(".monitor") {
            let devices = host.input_devices().map_err(list_error)?;
            name = devices
                .map(|d| name_of(&d))
                .find(|n| n == "pulse" || n == "pipewire")
                .ok_or("No PulseAudio or PipeWire device was found for recording the system's playback.")?;
        }
    }
    let device = if name.is_empty() {
        host.default_input_device()
            .ok_or("No microphone or input device was found.")?
    } else {
        matching(host.input_devices().map_err(list_error)?, &name).ok_or_else(missing)?
    };
    let config = device.default_input_config().map_err(config_error)?;
    Ok((device, config))
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    shared: Arc<Shared>,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels.max(1));
    let errors = shared.clone();
    device.build_input_stream(
        config,
        move |data: &[T], _| {
            let Ok(mut samples) = shared.samples.lock() else {
                return;
            };
            for frame in data.chunks(channels) {
                let sum: f32 = frame.iter().map(|s| f32::from_sample(*s)).sum();
                samples.push_back(sum / frame.len() as f32);
            }
            while samples.len() > BLOCK {
                samples.pop_front();
            }
            shared.blocks.fetch_add(1, Ordering::Relaxed);
        },
        move |_| errors.failed.store(true, Ordering::Relaxed),
        None,
    )
}

impl Capture {
    pub fn open(wanted: &Wanted) -> Result<Capture, String> {
        let (device, supported) = pick(wanted)?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let shared = Arc::new(Shared::default());
        let stream = match format {
            SampleFormat::F32 => build::<f32>(&device, &config, shared.clone()),
            SampleFormat::I16 => build::<i16>(&device, &config, shared.clone()),
            SampleFormat::U16 => build::<u16>(&device, &config, shared.clone()),
            SampleFormat::I32 => build::<i32>(&device, &config, shared.clone()),
            other => {
                return Err(format!(
                    "The audio device uses an unsupported sample format ({other})."
                ))
            }
        }
        .map_err(|e| format!("Could not open the audio device: {e}"))?;
        stream
            .play()
            .map_err(|e| format!("Could not start recording: {e}"))?;
        Ok(Capture {
            _stream: stream,
            shared,
            device: name_of(&device),
            rate: config.sample_rate.0,
            seen: 0,
        })
    }

    pub fn failed(&self) -> bool {
        self.shared.failed.load(Ordering::Relaxed)
    }

    /// The newest samples, and whether anything new arrived since the last call.
    pub fn newest(&mut self, into: &mut Vec<f32>) -> bool {
        into.clear();
        if let Ok(samples) = self.shared.samples.lock() {
            into.extend(samples.iter());
        }
        let blocks = self.shared.blocks.load(Ordering::Relaxed);
        let fresh = blocks != self.seen;
        self.seen = blocks;
        fresh
    }
}

/// Lines describing the available devices.
pub fn list_devices() -> Vec<String> {
    let host = cpal::default_host();
    let mut lines = vec!["Playback devices (source \"System output\"):".to_string()];
    match host.output_devices() {
        Ok(devices) => lines.extend(devices.map(|d| format!("  {}", name_of(&d)))),
        Err(e) => lines.push(format!("  could not list them: {e}")),
    }
    lines.push("Recording devices (source \"Microphone / input device\"):".into());
    match host.input_devices() {
        Ok(devices) => lines.extend(devices.map(|d| format!("  {}", name_of(&d)))),
        Err(e) => lines.push(format!("  could not list them: {e}")),
    }
    lines.push("Enter part of a name under Device; leave it empty for the default device.".into());
    lines
}
