//! Notification sounds: request validation and WAV synthesis (22050 Hz, mono, 16 bit).

use crate::consts::{MAX_SOUND_STEPS, SOUND_SAMPLE_RATE};
use crate::pyval;
use crate::{Error, Result};
use serde::Serialize;
use serde_json::{json, Value};

/// Digit codes of the compact sound matrix (`0` is silence).
pub const SOUND_NOTE_CODES: [(char, &str); 8] = [
    ('1', "C5"),
    ('2', "D5"),
    ('3', "E5"),
    ('4', "G5"),
    ('5', "A5"),
    ('6', "C6"),
    ('7', "D6"),
    ('8', "G6"),
];

/// A named sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoundPreset {
    /// Preset id, e.g. `soothing`.
    pub name: &'static str,
    /// Compact digit matrix.
    pub matrix: &'static str,
    /// Length of one step in milliseconds.
    pub step_ms: u32,
    /// Linear volume 0.05..=0.5.
    pub volume: f64,
}

/// The built-in presets in their documented order (`GET /sounds` lists them like this).
pub const SOUND_PRESETS: [SoundPreset; 5] = [
    SoundPreset {
        name: "soothing",
        matrix: "1343",
        step_ms: 230,
        volume: 0.18,
    },
    SoundPreset {
        name: "chime",
        matrix: "64",
        step_ms: 210,
        volume: 0.22,
    },
    SoundPreset {
        name: "soft",
        matrix: "343",
        step_ms: 190,
        volume: 0.16,
    },
    SoundPreset {
        name: "success",
        matrix: "1346",
        step_ms: 150,
        volume: 0.20,
    },
    SoundPreset {
        name: "alert",
        matrix: "565",
        step_ms: 170,
        volume: 0.22,
    },
];

/// Looks up a preset by exact id.
pub fn preset(name: &str) -> Option<&'static SoundPreset> {
    SOUND_PRESETS.iter().find(|p| p.name == name)
}

/// The preset ids in order.
pub fn preset_names() -> Vec<&'static str> {
    SOUND_PRESETS.iter().map(|p| p.name).collect()
}

/// A validated sound request, ready for synthesis.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sound {
    /// Preset id when the request named one.
    pub preset: Option<String>,
    /// Normalised matrix text.
    pub matrix: String,
    /// Frequency per step in Hz; `None` is a rest.
    pub notes: Vec<Option<f64>>,
    /// Step length in milliseconds (80..=600).
    pub step_ms: u32,
    /// Linear volume (0.05..=0.5).
    pub volume: f64,
}

impl Sound {
    /// The `POST /sound` response body.
    pub fn queued_json(&self) -> Value {
        json!({
            "queued": true,
            "preset": self.preset,
            "matrix": self.matrix,
            "step_ms": self.step_ms,
            "volume": self.volume,
        })
    }

    /// Synthesises the sound as WAV bytes.
    pub fn to_wav(&self) -> Vec<u8> {
        create_sound_wave(&self.notes, self.step_ms, self.volume)
    }
}

/// Equal-tempered frequency of a note such as `C5` or `F#5` (octaves 3..=7).
pub fn note_frequency(note: &str) -> Result<f64> {
    let invalid = || {
        Error::new(format!(
            "Invalid note '{note}'. Use notes such as C5, E5, or F#5."
        ))
    };
    let upper = note.to_uppercase();
    let chars: Vec<char> = upper.chars().collect();
    let (letter, sharp, octave) = match chars.as_slice() {
        [l, o] => (*l, false, *o),
        [l, '#', o] => (*l, true, *o),
        _ => return Err(invalid()),
    };
    let semitone = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return Err(invalid()),
    };
    if !('3'..='7').contains(&octave) {
        return Err(invalid());
    }
    let octave = i32::from(octave as u8 - b'0');
    let midi = (octave + 1) * 12 + semitone + i32::from(sharp);
    Ok(440.0 * 2f64.powf(f64::from(midi - 69) / 12.0))
}

/// Validates a `{"preset": ...}` or `{"matrix": ..., "step_ms": ..., "volume": ...}` request.
pub fn normalize_sound_payload(payload: &Value) -> Result<Sound> {
    let Some(payload) = payload.as_object() else {
        return Err(Error::new("The request body must be a JSON object."));
    };
    let preset_name: Option<String>;
    let mut matrix: String;
    let default_step_ms: i64;
    let default_volume: f64;
    if let Some(raw) = payload.get("preset") {
        if payload.contains_key("matrix") {
            return Err(Error::new("Send either preset or matrix, not both."));
        }
        let name = pyval::to_str(raw).trim().to_lowercase();
        let Some(p) = preset(&name) else {
            return Err(Error::new(format!(
                "Unknown sound preset. Available: {}.",
                preset_names().join(", ")
            )));
        };
        matrix = p.matrix.to_string();
        default_step_ms = i64::from(p.step_ms);
        default_volume = p.volume;
        preset_name = Some(name);
    } else if let Some(raw) = payload.get("matrix") {
        matrix = pyval::to_str(raw).trim().to_string();
        default_step_ms = 180;
        default_volume = 0.18;
        preset_name = None;
    } else {
        return Err(Error::new(
            "Provide a sound preset or a compact sound matrix.",
        ));
    }
    let steps_error = || {
        Error::new(format!(
            "Sound matrix must contain 1 to {MAX_SOUND_STEPS} steps."
        ))
    };
    if matrix.is_empty() || matrix.chars().count() > MAX_SOUND_STEPS * 5 {
        return Err(steps_error());
    }

    let mut notes: Vec<Option<f64>> = Vec::new();
    let digits_only = (1..=24).contains(&matrix.chars().count())
        && matrix.chars().all(|c| ('0'..='8').contains(&c));
    if digits_only {
        for code in matrix.chars() {
            if code == '0' {
                notes.push(None);
            } else {
                let name = SOUND_NOTE_CODES
                    .iter()
                    .find(|(c, _)| *c == code)
                    .map(|(_, n)| *n)
                    .unwrap_or("C5");
                notes.push(Some(note_frequency(name)?));
            }
        }
    } else {
        let tokens: Vec<&str> = matrix
            .split(|c: char| c.is_whitespace() || c == ',' || c == '|')
            .filter(|t| !t.is_empty())
            .collect();
        if !(1..=MAX_SOUND_STEPS).contains(&tokens.len()) {
            return Err(steps_error());
        }
        for token in &tokens {
            if matches!(*token, "-" | "_" | "REST") {
                notes.push(None);
            } else {
                notes.push(Some(note_frequency(token)?));
            }
        }
        matrix = tokens.join(" ");
    }
    if notes.iter().all(Option::is_none) {
        return Err(Error::new(
            "The sound matrix must contain at least one note.",
        ));
    }

    let step_text = "step_ms must be an integer from 80 to 600.";
    let step_value = match payload.get("step_ms") {
        None => Value::from(default_step_ms),
        Some(v) => v.clone(),
    };
    if matches!(step_value, Value::Bool(_)) {
        return Err(Error::new(step_text));
    }
    let step_ms = pyval::to_int(&step_value).map_err(|_| Error::new(step_text))?;
    if !(80..=600).contains(&step_ms) {
        return Err(Error::new("step_ms must be between 80 and 600."));
    }

    let volume_text = "volume must be a number from 0.05 to 0.50.";
    let volume_value = match payload.get("volume") {
        None => Value::from(default_volume),
        Some(v) => v.clone(),
    };
    if matches!(volume_value, Value::Bool(_)) {
        return Err(Error::new(volume_text));
    }
    let volume = pyval::to_float(&volume_value).map_err(|_| Error::new(volume_text))?;
    if !(0.05..=0.50).contains(&volume) {
        return Err(Error::new("volume must be between 0.05 and 0.50."));
    }
    Ok(Sound {
        preset: preset_name,
        matrix,
        notes,
        step_ms: step_ms as u32,
        volume,
    })
}

/// Synthesises a soft, enveloped notification melody (sine plus a quiet second harmonic) as a WAV file.
pub fn create_sound_wave(notes: &[Option<f64>], step_ms: u32, volume: f64) -> Vec<u8> {
    let rate = f64::from(SOUND_SAMPLE_RATE);
    let frames_per_step = (rate * f64::from(step_ms) / 1000.0) as usize;
    let gap_frames = (rate * 0.035) as usize;
    let fade_frames = ((rate * 0.025) as usize).min(frames_per_step / 3).max(1);
    let mut pcm: Vec<u8> = Vec::with_capacity(notes.len() * (frames_per_step + gap_frames) * 2);
    for note in notes {
        match note {
            None => pcm.resize(pcm.len() + frames_per_step * 2, 0),
            Some(frequency) => {
                for frame in 0..frames_per_step {
                    let attack = (frame as f64 / fade_frames as f64).min(1.0);
                    let release =
                        ((frames_per_step - 1 - frame) as f64 / fade_frames as f64).min(1.0);
                    let envelope = attack.min(release).clamp(0.0, 1.0);
                    let phase = 2.0 * std::f64::consts::PI * frequency * frame as f64 / rate;
                    let sample = volume * envelope * (phase.sin() + 0.08 * (phase * 2.0).sin());
                    let value = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
                    pcm.extend_from_slice(&value.to_le_bytes());
                }
            }
        }
        pcm.resize(pcm.len() + gap_frames * 2, 0);
    }
    wav_container(&pcm)
}

fn wav_container(pcm: &[u8]) -> Vec<u8> {
    let data_len = pcm.len() as u32;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&SOUND_SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(SOUND_SAMPLE_RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

/// Body of `GET /sounds`.
pub fn sounds_info() -> Value {
    let presets: Vec<Value> = SOUND_PRESETS
        .iter()
        .map(|p| json!({"id": p.name, "matrix": p.matrix, "step_ms": p.step_ms}))
        .collect();
    let mut codes = serde_json::Map::new();
    codes.insert("0".into(), json!("rest"));
    for (code, note) in SOUND_NOTE_CODES {
        codes.insert(code.to_string(), json!(note));
    }
    json!({"presets": presets, "matrix_codes": codes, "max_steps": MAX_SOUND_STEPS})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(v: Value) -> Sound {
        normalize_sound_payload(&v).unwrap()
    }
    fn err(v: Value) -> String {
        normalize_sound_payload(&v).unwrap_err().to_string()
    }

    #[test]
    fn frequencies() {
        assert!((note_frequency("A4").unwrap() - 440.0).abs() < 1e-9);
        assert!((note_frequency("c5").unwrap() - 523.2511306011972).abs() < 1e-9);
        assert!((note_frequency("F#5").unwrap() - 739.9888454232688).abs() < 1e-9);
        for bad in ["H5", "C8", "C2", "C", "C##5", "", "C5x", "Cb5"] {
            assert!(note_frequency(bad).is_err(), "{bad}");
        }
        assert_eq!(
            note_frequency("Z9").unwrap_err().to_string(),
            "Invalid note 'Z9'. Use notes such as C5, E5, or F#5."
        );
    }

    #[test]
    fn presets_and_defaults() {
        let s = ok(json!({"preset": " Chime "}));
        assert_eq!(
            (s.preset.as_deref(), s.matrix.as_str(), s.step_ms, s.volume),
            (Some("chime"), "64", 210, 0.22)
        );
        assert_eq!(s.notes.len(), 2);
        let s = ok(json!({"matrix": "1030"}));
        assert_eq!((s.step_ms, s.volume, s.preset), (180, 0.18, None));
        assert_eq!(s.notes[1], None);
        assert!(err(json!({"preset": "nope"})).starts_with(
            "Unknown sound preset. Available: soothing, chime, soft, success, alert."
        ));
        assert_eq!(
            err(json!({"preset": "chime", "matrix": "1"})),
            "Send either preset or matrix, not both."
        );
        assert_eq!(
            err(json!({})),
            "Provide a sound preset or a compact sound matrix."
        );
        assert_eq!(err(json!([1])), "The request body must be a JSON object.");
    }

    #[test]
    fn text_matrix() {
        let s = ok(json!({"matrix": "C5, E5 | - REST  F#5"}));
        assert_eq!(s.matrix, "C5 E5 - REST F#5");
        assert_eq!(s.notes.len(), 5);
        assert!(s.notes[2].is_none() && s.notes[3].is_none() && s.notes[4].is_some());
        assert!(err(json!({"matrix": "rest C5"})).starts_with("Invalid note 'rest'"));
        assert_eq!(
            err(json!({"matrix": "000"})),
            "The sound matrix must contain at least one note."
        );
        assert_eq!(
            err(json!({"matrix": ""})),
            "Sound matrix must contain 1 to 24 steps."
        );
        assert_eq!(
            err(json!({"matrix": "   "})),
            "Sound matrix must contain 1 to 24 steps."
        );
        let many = vec!["C5"; 25].join(" ");
        assert_eq!(
            err(json!({"matrix": many})),
            "Sound matrix must contain 1 to 24 steps."
        );
        let ok24 = vec!["C5"; 24].join(" ");
        assert_eq!(ok(json!({"matrix": ok24})).notes.len(), 24);
        // digit strings of 25+ characters are not the compact form
        assert!(err(json!({"matrix": "1".repeat(25)})).starts_with("Invalid note"));
        assert_eq!(
            err(json!({"matrix": "1".repeat(121)})),
            "Sound matrix must contain 1 to 24 steps."
        );
        assert!(err(json!({"matrix": "9"})).starts_with("Invalid note '9'"));
    }

    #[test]
    fn step_and_volume_limits() {
        assert_eq!(ok(json!({"matrix": "1", "step_ms": 80})).step_ms, 80);
        assert_eq!(ok(json!({"matrix": "1", "step_ms": "600"})).step_ms, 600);
        assert_eq!(ok(json!({"matrix": "1", "step_ms": 99.9})).step_ms, 99);
        assert_eq!(
            err(json!({"matrix": "1", "step_ms": 79})),
            "step_ms must be between 80 and 600."
        );
        assert_eq!(
            err(json!({"matrix": "1", "step_ms": 601})),
            "step_ms must be between 80 and 600."
        );
        assert_eq!(
            err(json!({"matrix": "1", "step_ms": true})),
            "step_ms must be an integer from 80 to 600."
        );
        assert_eq!(
            err(json!({"matrix": "1", "step_ms": "x"})),
            "step_ms must be an integer from 80 to 600."
        );
        assert_eq!(
            err(json!({"matrix": "1", "step_ms": null})),
            "step_ms must be an integer from 80 to 600."
        );
        assert_eq!(ok(json!({"matrix": "1", "volume": 0.05})).volume, 0.05);
        assert_eq!(ok(json!({"matrix": "1", "volume": "0.5"})).volume, 0.5);
        assert_eq!(
            err(json!({"matrix": "1", "volume": 0.04})),
            "volume must be between 0.05 and 0.50."
        );
        assert_eq!(
            err(json!({"matrix": "1", "volume": 0.51})),
            "volume must be between 0.05 and 0.50."
        );
        assert_eq!(
            err(json!({"matrix": "1", "volume": "nan"})),
            "volume must be between 0.05 and 0.50."
        );
        assert_eq!(
            err(json!({"matrix": "1", "volume": false})),
            "volume must be a number from 0.05 to 0.50."
        );
    }

    #[test]
    fn unicode_input_is_an_error_not_a_panic() {
        assert!(err(json!({"matrix": "ÄÖÜ 日本語"})).starts_with("Invalid note"));
        assert!(err(json!({"preset": "日本"})).starts_with("Unknown sound preset"));
    }

    #[test]
    fn wav_has_a_valid_header_and_expected_length() {
        let s = ok(json!({"preset": "soothing"}));
        let wav = s.to_wav();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes([wav[20], wav[21]]), 1);
        assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 1);
        assert_eq!(
            u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]),
            22050
        );
        assert_eq!(u16::from_le_bytes([wav[34], wav[35]]), 16);
        assert_eq!(&wav[36..40], b"data");
        let frames_per_step = (22050.0 * 230.0 / 1000.0) as usize;
        let gap = (22050.0 * 0.035) as usize;
        let expected = 4 * (frames_per_step + gap) * 2;
        assert_eq!(wav.len(), 44 + expected);
        assert_eq!(
            u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]) as usize,
            expected
        );
        assert_eq!(
            u32::from_le_bytes([wav[4], wav[5], wav[6], wav[7]]) as usize,
            36 + expected
        );
        // not silent, never louder than the volume allows
        let samples: Vec<i16> = wav[44..]
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        let peak = samples.iter().map(|s| i32::from(*s).abs()).max().unwrap();
        assert!(peak > 1000);
        assert!(f64::from(peak) <= 0.18 * 1.08 * 32767.0 + 1.0);
        // starts and ends silent (fade in/out), rests are zeros
        assert_eq!(samples[0], 0);
        let rest = create_sound_wave(&[None], 100, 0.2);
        assert!(rest[44..].iter().all(|b| *b == 0));
    }

    #[test]
    fn info_body() {
        let info = sounds_info();
        assert_eq!(
            info["presets"][0],
            json!({"id": "soothing", "matrix": "1343", "step_ms": 230})
        );
        assert_eq!(info["matrix_codes"]["0"], "rest");
        assert_eq!(info["matrix_codes"]["8"], "G6");
        assert_eq!(info["max_steps"], 24);
        let keys: Vec<&String> = info["matrix_codes"].as_object().unwrap().keys().collect();
        assert_eq!(keys[0], "0");
    }
}
