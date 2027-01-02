//! The audio visualizer: bouncing colour bars with falling peak caps, a soft glow, a reflection and a beat pulse.
//! Frames arrive 20-40 times a second; the bars are animated here at 60 Hz, so they move smoothly in between.

use rr_core::visual::VisualizerState;

const STEP: f64 = 1.0 / 60.0;
const ATTACK: f64 = 0.55;
const RELEASE: f64 = 0.17;
const PEAK_HOLD: f64 = 0.32;
const PEAK_GRAVITY: f64 = 2.6;
const BEAT_COOLDOWN: f64 = 0.28;
/// Without frames for this long the visualizer hides itself.
pub(crate) const TIMEOUT: f64 = 2.0;

/// One rectangle to draw, in screen pixels.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cell {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub rgb: [u8; 3],
    pub alpha: f32,
    /// A lit bar block (drawn with a dark edge); glow, reflection and caps are not.
    pub solid: bool,
}

/// One stroke of the ring style.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Circle {
    pub x: f64,
    pub y: f64,
    pub radius: f64,
    pub width: f64,
    pub rgb: [u8; 3],
    pub alpha: f32,
}

/// Concentric circles, inner = bass, outer = treble.
const BANDS: usize = 6;
const INNER_RADIUS: f64 = 60.0;
const SPACING: f64 = 13.0;
const WAVE_LIFE: f64 = 0.5;

#[derive(Clone, Copy, Default)]
struct Band {
    shown: f64,
    centre: (f64, f64),
    speed: (f64, f64),
}

#[derive(Clone, Copy, Default)]
struct Bar {
    shown: f64,
    peak: f64,
    hold: f64,
    fall: f64,
}

#[derive(Default)]
pub(crate) struct Viz {
    pub state: VisualizerState,
    pub levels: Vec<f64>,
    pub visible: bool,
    bars: Vec<Bar>,
    pub cells: Vec<Cell>,
    bands: [Band; BANDS],
    pub circles: Vec<Circle>,
    /// Ages of the shock waves that start on a beat.
    waves: Vec<f64>,
    last_frame: f64,
    /// The left end of the baseline follows the pointer on a spring.
    origin: (f64, f64),
    speed: (f64, f64),
    placed: bool,
    hue: f64,
    pulse: f64,
    bass_average: f64,
    cooldown: f64,
    /// Counts bass beats (the OBS page puffs on each).
    pub beats: u64,
}

/// Hue in degrees, saturation and value in 0..=1.
pub(crate) fn hsv(h: f64, s: f64, v: f64) -> [u8; 3] {
    let h = h.rem_euclid(360.0) / 60.0;
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to = |f: f64| ((f + v - c) * 255.0).round().clamp(0.0, 255.0) as u8;
    [to(r), to(g), to(b)]
}

/// Sizes in screen pixels for the current UI scale.
#[derive(Clone, Copy)]
pub(crate) struct Metrics {
    pub cell: f64,
    pub pitch: f64,
    pub ui: f64,
}

impl Viz {
    pub fn set(&mut self, state: &VisualizerState, clock: f64) {
        self.state = state.clone();
        self.levels = state
            .levels
            .iter()
            .map(|v| {
                if v.is_finite() {
                    v.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            })
            .collect();
        self.last_frame = clock;
        if self.levels.is_empty() || !state.visible {
            self.hide();
            return;
        }
        self.visible = true;
        self.bars.resize(self.levels.len(), Bar::default());
    }

    pub fn hide(&mut self) {
        self.visible = false;
        self.placed = false;
        self.bars.clear();
        self.cells.clear();
        self.bands = [Band::default(); BANDS];
        self.circles.clear();
        self.waves.clear();
        self.pulse = 0.0;
        self.bass_average = 0.0;
    }

    /// How far out (unscaled) the circles reach, 0 without circles.
    pub fn circles_reach(&self) -> f64 {
        if self.circles.is_empty() {
            0.0
        } else {
            INNER_RADIUS + SPACING * (BANDS - 1) as f64 + 14.0
        }
    }

    pub fn expire(&mut self, clock: f64) {
        if self.visible && clock - self.last_frame > TIMEOUT {
            self.hide();
        }
    }

    /// Put the bars at the pointer at once (first position, new UI scale).
    pub fn snap(&mut self) {
        self.placed = false;
    }

    fn target(&self, cursor: (f64, f64), m: Metrics) -> (f64, f64) {
        let width = self.bars.len().max(1) as f64 * m.pitch;
        (
            cursor.0 + self.state.offset_x as f64 * m.ui - width / 2.0,
            cursor.1 + self.state.offset_y as f64 * m.ui,
        )
    }

    /// One 60 Hz step.  Returns `true` on a bass beat.
    pub fn physics(&mut self, cursor: (f64, f64), m: Metrics) -> bool {
        if !self.visible {
            return false;
        }
        let (tx, ty) = self.target(cursor, m);
        self.ring_physics(cursor);
        if !self.placed || !self.state.wobble {
            self.placed = true;
            self.origin = (tx, ty);
            self.speed = (0.0, 0.0);
        } else {
            self.speed.0 = (self.speed.0 + (tx - self.origin.0) * 0.3) * 0.62;
            self.speed.1 = (self.speed.1 + (ty - self.origin.1) * 0.3) * 0.62;
            self.origin.0 += self.speed.0;
            self.origin.1 += self.speed.1;
        }
        for (bar, &level) in self.bars.iter_mut().zip(&self.levels) {
            let rate = if level > bar.shown { ATTACK } else { RELEASE };
            bar.shown += (level - bar.shown) * rate;
            if bar.shown >= bar.peak {
                bar.peak = bar.shown;
                bar.hold = PEAK_HOLD;
                bar.fall = 0.0;
            } else if bar.hold > 0.0 {
                bar.hold -= STEP;
            } else {
                bar.fall += PEAK_GRAVITY * STEP;
                bar.peak = (bar.peak - bar.fall * STEP).max(bar.shown);
            }
        }
        let low = (self.levels.len() / 5).max(1).min(self.levels.len());
        let bass = self.levels[..low].iter().sum::<f64>() / low.max(1) as f64;
        self.cooldown -= STEP;
        let beat = self.cooldown <= 0.0 && bass > 0.3 && bass > self.bass_average * 1.25 + 0.06;
        if beat {
            self.beats += 1;
            self.cooldown = BEAT_COOLDOWN;
            self.pulse = 1.0;
            if self.state.style != "bars" {
                self.waves.push(0.0);
            }
        }
        self.bass_average += (bass - self.bass_average) * 0.05;
        self.pulse *= 0.88;
        self.hue = (self.hue + 0.55 + self.pulse * 2.5).rem_euclid(360.0);
        beat
    }

    /// Colour of the block `k` (from the bottom) of `column`.
    fn rings_on(&self) -> bool {
        self.state.style != "bars"
    }

    /// The outer circles follow more loosely than the inner ones, like jelly.
    fn band_spring(&self, i: usize, cursor: (f64, f64)) -> (f64, f64) {
        let band = &self.bands[i];
        let stiffness = 0.42 - 0.04 * i as f64;
        (
            (band.speed.0 + (cursor.0 - band.centre.0) * stiffness) * 0.6,
            (band.speed.1 + (cursor.1 - band.centre.1) * stiffness) * 0.6,
        )
    }

    fn ring_physics(&mut self, cursor: (f64, f64)) {
        for wave in &mut self.waves {
            *wave += STEP;
        }
        self.waves.retain(|&age| age < WAVE_LIFE);
        if !self.rings_on() || self.levels.is_empty() {
            return;
        }
        let count = self.levels.len();
        for i in 0..BANDS {
            let from = (i * count / BANDS).min(count - 1);
            let to = ((i + 1) * count / BANDS).clamp(from + 1, count);
            let level = self.levels[from..to].iter().copied().fold(0.0, f64::max);
            if !self.placed || !self.state.wobble {
                self.bands[i].centre = cursor;
                self.bands[i].speed = (0.0, 0.0);
            } else {
                let speed = self.band_spring(i, cursor);
                let band = &mut self.bands[i];
                band.speed = speed;
                band.centre.0 += speed.0;
                band.centre.1 += speed.1;
            }
            let band = &mut self.bands[i];
            let rate = if level > band.shown { ATTACK } else { RELEASE };
            band.shown += (level - band.shown) * rate;
        }
    }

    fn ring_colour(&self, i: usize) -> [u8; 3] {
        if self.state.color_mode == "custom" {
            let chosen = match i {
                0 | 1 => &self.state.color,
                2 | 3 => &self.state.accent_color,
                _ => &self.state.peak_color,
            };
            return crate::engine::rgb_of(chosen, [0, 0xFF, 0xAA]);
        }
        hsv(self.hue + i as f64 * 42.0, 0.74, 1.0)
    }

    fn ring_layout(&mut self, phase: f64, ahead: f64, cursor: (f64, f64), m: Metrics) {
        let mut circles = std::mem::take(&mut self.circles);
        circles.clear();
        if self.visible && self.placed && self.rings_on() {
            let mut stroke = |x, y, radius, width, rgb, alpha: f64| {
                circles.push(Circle {
                    x,
                    y,
                    radius,
                    width,
                    rgb,
                    alpha: alpha.clamp(0.0, 1.0) as f32,
                });
            };
            for (i, band) in self.bands.iter().enumerate() {
                let (x, y) = if self.state.wobble {
                    let speed = self.band_spring(i, cursor);
                    (
                        band.centre.0 + speed.0 * ahead,
                        band.centre.1 + speed.1 * ahead,
                    )
                } else {
                    cursor
                };
                let level = band.shown;
                let breath = (phase * 0.9 + i as f64 * 0.8).sin() * 0.8;
                let radius =
                    (INNER_RADIUS + SPACING * i as f64 + level * 10.0 + breath + self.pulse * 2.0)
                        * m.ui;
                let width = (1.2 + 5.0 * level) * m.ui;
                let alpha = 0.16 + 0.78 * level;
                let rgb = self.ring_colour(i);
                // dark edge for light windows, soft glow, then the circle itself
                stroke(x, y, radius, width + 2.0 * m.ui, [0, 0, 0], alpha * 0.3);
                stroke(x, y, radius, width * 2.6 + 3.0 * m.ui, rgb, alpha * 0.16);
                stroke(x, y, radius, width, rgb, alpha);
            }
            for &age in &self.waves {
                let t = ((age + ahead * STEP) / WAVE_LIFE).clamp(0.0, 1.0);
                let reach = INNER_RADIUS + SPACING * BANDS as f64 + 26.0;
                let radius = (INNER_RADIUS - 12.0 + (reach - INNER_RADIUS + 12.0) * t) * m.ui;
                let fade = (1.0 - t) * (1.0 - t);
                stroke(
                    cursor.0,
                    cursor.1,
                    radius,
                    (1.0 + 3.0 * (1.0 - t)) * m.ui,
                    self.ring_colour(0),
                    0.8 * fade,
                );
            }
        }
        self.circles = circles;
    }

    fn colour(&self, column: usize, k: usize, rows: usize) -> [u8; 3] {
        let height = k as f64 / (rows.saturating_sub(1)).max(1) as f64;
        if self.state.color_mode == "custom" {
            let chosen = if height > 0.75 {
                &self.state.peak_color
            } else if height > 0.42 {
                &self.state.accent_color
            } else {
                &self.state.color
            };
            return crate::engine::rgb_of(chosen, [0, 0xFF, 0xAA]);
        }
        let across = column as f64 / self.bars.len().max(1) as f64;
        let hue = self.hue + across * 260.0 + height * 70.0;
        hsv(hue, 0.78 - 0.3 * height * self.pulse, 1.0)
    }

    /// Rebuilds the rectangles for this frame.
    /// `ahead` (0..1) is how far this frame is past the last physics step.
    pub fn layout(&mut self, phase: f64, ahead: f64, cursor: (f64, f64), m: Metrics) {
        self.ring_layout(phase, ahead, cursor, m);
        let mut cells = std::mem::take(&mut self.cells);
        cells.clear();
        if self.visible && self.placed && self.state.style != "rings" {
            let rows = self.state.rows.clamp(1, 64) as usize;
            // speed is zero whenever the spectrum is not wobbling, so this is the origin itself then
            let left = self.origin.0 + self.speed.0 * ahead;
            let base = self.origin.1 + self.speed.1 * ahead;
            let amp = if self.state.wobble {
                (m.cell * 0.2).min(1.4 * m.ui)
            } else {
                0.0
            };
            let gap = m.pitch - m.cell;
            for (column, bar) in self.bars.iter().enumerate() {
                let x = left + column as f64 * m.pitch;
                let wave = (phase * 1.1 + column as f64 * 0.45).sin() * amp;
                let base = base + wave;
                let lit = (bar.shown * rows as f64).round() as usize;
                let top = |k: usize| base - (k + 1) as f64 * m.pitch + gap;
                if lit > 0 {
                    let rgb = self.colour(column, lit - 1, rows);
                    let spread = (2.0 + 2.5 * self.pulse) * m.ui;
                    cells.push(Cell {
                        x: x - spread,
                        y: top(lit - 1) - spread,
                        w: m.cell + 2.0 * spread,
                        h: lit as f64 * m.pitch - gap + 2.0 * spread,
                        rgb,
                        alpha: (0.13 + 0.17 * self.pulse) as f32,
                        solid: false,
                    });
                }
                for k in 0..lit.min(rows) {
                    cells.push(Cell {
                        x,
                        y: top(k),
                        w: m.cell,
                        h: m.cell,
                        rgb: self.colour(column, k, rows),
                        alpha: 1.0,
                        solid: true,
                    });
                }
                if lit == 0 {
                    // Silence still breathes, so it is visible that the visualizer is listening.
                    let glow = 0.3 + 0.2 * (phase * 0.8 - column as f64 * 0.35).sin();
                    cells.push(Cell {
                        x,
                        y: base - m.cell * 0.5,
                        w: m.cell,
                        h: (m.cell * 0.5).max(1.0),
                        rgb: self.colour(column, 0, rows),
                        alpha: glow as f32,
                        solid: false,
                    });
                }
                let mirrored = lit.min(rows).min(rows / 3 + 1);
                for k in 0..mirrored {
                    cells.push(Cell {
                        x,
                        y: base + gap + k as f64 * m.pitch,
                        w: m.cell,
                        h: m.cell,
                        rgb: self.colour(column, k, rows),
                        alpha: (0.36 * (1.0 - k as f64 / mirrored as f64)) as f32,
                        solid: false,
                    });
                }
                let cap = (bar.peak * rows as f64).round() as usize;
                if cap > lit && cap > 0 {
                    let rgb = self.colour(column, cap - 1, rows);
                    let pale = rgb.map(|c| c / 3 + 170);
                    cells.push(Cell {
                        x,
                        y: top(cap - 1),
                        w: m.cell,
                        h: (m.cell * 0.45).max(1.0),
                        rgb: pale,
                        alpha: 0.95,
                        solid: false,
                    });
                }
            }
        }
        self.cells = cells;
    }

    /// Current height (0..=1) of each bar.
    #[cfg(test)]
    pub fn heights(&self) -> Vec<f64> {
        self.bars.iter().map(|b| b.shown).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: Metrics = Metrics {
        cell: 5.0,
        pitch: 6.0,
        ui: 1.0,
    };

    fn run(viz: &mut Viz, frames: usize) -> usize {
        let mut beats = 0;
        for i in 0..frames {
            beats += usize::from(viz.physics((500.0, 500.0), M));
            viz.layout(i as f64 * 0.075, 0.0, (500.0, 500.0), M);
        }
        beats
    }

    fn frame(level: f64) -> VisualizerState {
        VisualizerState {
            levels: vec![level; 16],
            visible: true,
            ..VisualizerState::default()
        }
    }

    #[test]
    fn bars_rise_fast_fall_slowly_and_beat_on_bass() {
        let mut viz = Viz::default();
        viz.set(&frame(0.0), 0.0);
        assert_eq!(run(&mut viz, 30), 0);
        assert!(!viz.cells.is_empty() && viz.cells.iter().all(|c| !c.solid));
        viz.set(&frame(1.0), 0.5);
        assert_eq!(run(&mut viz, 5), 1);
        assert!(viz.heights()[3] > 0.9);
        viz.set(&frame(0.0), 0.6);
        run(&mut viz, 3);
        assert!(viz.heights()[3] > 0.4, "falls gradually");
        // Nothing covers the pointer.
        assert!(viz.cells.iter().all(|c| c.x > 500.0 || c.y > 500.0));
        viz.expire(10.0);
        assert!(!viz.visible && viz.cells.is_empty());
    }
}
