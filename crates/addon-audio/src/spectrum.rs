//! Turns the newest block of samples into bar heights: logarithmic bands, a lift for the high notes and an
//! automatic gain, so quiet and loud music both move the whole display.

use std::f32::consts::PI;
use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

pub const BLOCK: usize = 2048;
const MIN_FREQUENCY: f32 = 55.0;
const MAX_FREQUENCY: f32 = 14_000.0;
/// Below this amplitude (about -66 dBFS) the input counts as silence.
const SILENCE: f32 = 0.0005;
/// The automatic gain never amplifies more than for a signal of this amplitude.
const QUIETEST_REFERENCE: f32 = 0.012;
/// Bars span this many decibels below the loudest recent band.
const RANGE_DB: f32 = 34.0;

pub struct Analyzer {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    scale: f32,
    /// For each column the first and the one-past-last FFT bin (fractional).
    bands: Vec<(f32, f32)>,
    buffer: Vec<Complex32>,
    boost_db: f32,
    reference: f32,
    /// Factor per frame by which the gain reference relaxes.
    relax: f32,
}

impl Analyzer {
    pub fn new(rate: u32, columns: usize, sensitivity: f64, fps: f64) -> Analyzer {
        let window: Vec<f32> = (0..BLOCK)
            .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / (BLOCK - 1) as f32).cos())
            .collect();
        let scale = 4.0 / window.iter().sum::<f32>();
        let rate = rate.max(8_000) as f32;
        let top = MAX_FREQUENCY.min(rate / 2.0);
        let ratio = (top / MIN_FREQUENCY).powf(1.0 / columns.max(1) as f32);
        let bin = |frequency: f32| frequency * BLOCK as f32 / rate;
        let bands = (0..columns)
            .map(|i| {
                let low = MIN_FREQUENCY * ratio.powi(i as i32);
                (bin(low), bin(low * ratio))
            })
            .collect();
        Analyzer {
            fft: FftPlanner::new().plan_fft_forward(BLOCK),
            window,
            scale,
            bands,
            buffer: vec![Complex32::default(); BLOCK],
            // 3.0 is the normal sensitivity.
            boost_db: 20.0 * (sensitivity.max(0.01) as f32 / 3.0).log10(),
            reference: QUIETEST_REFERENCE,
            relax: 0.5f32.powf(1.0 / (fps.max(1.0) as f32 * 2.5)),
        }
    }

    /// Levels in 0..=1 for the newest `BLOCK` samples (shorter input is padded with silence).
    pub fn levels(&mut self, samples: &[f32]) -> Vec<f32> {
        let samples = &samples[samples.len().saturating_sub(BLOCK)..];
        let pad = BLOCK - samples.len();
        for (i, (slot, window)) in self.buffer.iter_mut().zip(&self.window).enumerate() {
            let sample = if i < pad { 0.0 } else { samples[i - pad] };
            let sample = if sample.is_finite() { sample } else { 0.0 };
            *slot = Complex32::new(sample * window, 0.0);
        }
        self.fft.process(&mut self.buffer);
        let half = BLOCK / 2;
        let magnitude = |bin: usize| self.buffer[bin.min(half)].norm() * self.scale;
        let amplitudes: Vec<f32> = self
            .bands
            .iter()
            .map(|&(low, high)| {
                let (first, last) = (low.ceil() as usize, high.floor() as usize);
                if first <= last {
                    (first..=last.min(half)).map(magnitude).fold(0.0, f32::max)
                } else {
                    // A band narrower than one bin (the lowest columns): read between the neighbours.
                    let middle = (low + high) / 2.0;
                    let t = middle.fract();
                    magnitude(middle as usize) * (1.0 - t) + magnitude(middle as usize + 1) * t
                }
            })
            .collect();
        let loudest = amplitudes.iter().copied().fold(0.0, f32::max);
        // Music gets quieter towards the high notes; lift them (by the square root of the frequency's third).
        let lifted: Vec<f32> = amplitudes
            .iter()
            .zip(&self.bands)
            .map(|(a, &(low, _))| a * (low / self.bands[0].0).max(1.0).powf(0.3))
            .collect();
        let peak = lifted.iter().copied().fold(0.0, f32::max);
        self.reference = (self.reference * self.relax)
            .max(peak)
            .max(QUIETEST_REFERENCE);
        if loudest < SILENCE {
            return vec![0.0; self.bands.len()];
        }
        lifted
            .iter()
            .map(|&a| {
                let db = 20.0 * (a.max(1e-9) / self.reference).log10() + self.boost_db;
                ((db + RANGE_DB) / RANGE_DB).clamp(0.0, 1.0).powf(1.35)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(frequency: f32, amplitude: f32) -> Vec<f32> {
        (0..BLOCK)
            .map(|i| amplitude * (2.0 * PI * frequency * i as f32 / 48_000.0).sin())
            .collect()
    }

    fn loudest(levels: &[f32]) -> usize {
        (0..levels.len())
            .max_by(|&a, &b| levels[a].total_cmp(&levels[b]))
            .unwrap()
    }

    #[test]
    fn tones_land_in_the_right_columns() {
        let mut analyzer = Analyzer::new(48_000, 24, 3.0, 30.0);
        let low = loudest(&analyzer.levels(&tone(80.0, 0.5)));
        let mid = loudest(&analyzer.levels(&tone(1000.0, 0.5)));
        let high = loudest(&analyzer.levels(&tone(9000.0, 0.5)));
        assert!(
            low < 4 && (10..16).contains(&mid) && high > 19,
            "{low} {mid} {high}"
        );
    }

    #[test]
    fn quiet_music_still_moves_and_silence_does_not() {
        let mut analyzer = Analyzer::new(48_000, 24, 3.0, 30.0);
        assert!(analyzer.levels(&vec![0.0; BLOCK]).iter().all(|&l| l == 0.0));
        let quiet = analyzer.levels(&tone(440.0, 0.02));
        assert!(quiet[loudest(&quiet)] > 0.9, "{quiet:?}");
        // Right after something loud the same quiet tone is small, then the gain recovers.
        analyzer.levels(&tone(440.0, 0.9));
        let after = analyzer.levels(&tone(440.0, 0.02));
        assert!(after[loudest(&after)] < 0.2);
        for _ in 0..600 {
            analyzer.levels(&tone(440.0, 0.02));
        }
        let later = analyzer.levels(&tone(440.0, 0.02));
        assert!(later[loudest(&later)] > 0.9);
    }
}
