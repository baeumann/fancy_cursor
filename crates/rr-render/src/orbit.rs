//! The Addon Orbit: one small badge per running add-on, circling the cursor, with the number of add-ons underneath.

use rr_core::visual::{AddonIcon, IconsState};

use crate::gfx::{Canvas, TextEngine};

/// Without a new `POST /addon-icons` the badges disappear after this long (the add-on posts every 1.5 s).
pub(crate) const TIMEOUT: f64 = 6.0;
/// Radians per physics step, against the turning direction of the ring text.
const SPIN: f64 = -0.006;
/// How long a new badge shows its name.
const NAME_TIME: f64 = 3.0;
const POP_TIME: f64 = 0.4;

struct Badge {
    info: AddonIcon,
    rgb: [u8; 3],
    /// Place on the orbit relative to the turning angle, easing towards an even spacing.
    slot: f64,
    age: f64,
    /// Drawn centre.
    x: f64,
    y: f64,
    /// Still owes its puff of smoke.
    fresh: bool,
}

#[derive(Default)]
pub(crate) struct Orbit {
    state: IconsState,
    badges: Vec<Badge>,
    last_update: f64,
    angle: f64,
    centre: (f64, f64),
    speed: (f64, f64),
    drawn_centre: (f64, f64),
    drawn_angle: f64,
    placed: bool,
    /// Extra distance that keeps the badges outside the visualizer circles (unscaled, eased).
    push: f64,
}

/// Overshoots a little before settling: 0 -> 1.
fn pop(t: f64) -> f64 {
    let t = (t / POP_TIME).clamp(0.0, 1.0) - 1.0;
    1.0 + 2.7 * t * t * t + 1.7 * t * t
}

fn slot_of(index: usize, count: usize) -> f64 {
    index as f64 * std::f64::consts::TAU / count.max(1) as f64 - std::f64::consts::FRAC_PI_2
}

impl Orbit {
    pub fn visible(&self) -> bool {
        !self.badges.is_empty()
    }

    #[cfg(test)]
    pub fn first_badge(&self) -> Option<(f64, f64)> {
        self.badges.first().map(|b| (b.x, b.y))
    }

    pub fn set(&mut self, state: IconsState, clock: f64) {
        self.last_update = clock;
        if !state.visible || state.items.is_empty() {
            self.clear();
            return;
        }
        let mut old = std::mem::take(&mut self.badges);
        let count = state.items.len();
        for (i, item) in state.items.iter().enumerate() {
            let rgb = crate::engine::rgb_of(&item.color, [0xA7, 0x8B, 0xFA]);
            let badge = match old.iter().position(|b| b.info.id == item.id) {
                Some(at) => {
                    let mut badge = old.swap_remove(at);
                    badge.info = item.clone();
                    badge.rgb = rgb;
                    badge
                }
                None => Badge {
                    info: item.clone(),
                    rgb,
                    slot: slot_of(i, count),
                    age: 0.0,
                    x: self.centre.0,
                    y: self.centre.1,
                    fresh: true,
                },
            };
            self.badges.push(badge);
        }
        self.state = state;
    }

    pub fn clear(&mut self) {
        self.badges.clear();
        self.placed = false;
    }

    pub fn snap(&mut self) {
        self.placed = false;
    }

    pub fn advance(&mut self, dt: f64, clock: f64) {
        if self.visible() && clock - self.last_update > TIMEOUT {
            self.clear();
        }
        for badge in &mut self.badges {
            badge.age += dt;
        }
    }

    fn next_speed(&self, cursor: (f64, f64)) -> (f64, f64) {
        (
            (self.speed.0 + (cursor.0 - self.centre.0) * 0.3) * 0.62,
            (self.speed.1 + (cursor.1 - self.centre.1) * 0.3) * 0.62,
        )
    }

    fn radius(&self, ui: f64) -> f64 {
        (self.state.orbit_radius as f64 + self.push) * ui
    }

    /// One fixed 60 Hz step.  `taken` is how far out (unscaled) something else is drawn around the cursor.
    pub fn physics(&mut self, cursor: (f64, f64), taken: f64) {
        if !self.visible() {
            return;
        }
        if !self.placed {
            self.placed = true;
            self.centre = cursor;
            self.speed = (0.0, 0.0);
        }
        let wanted = if taken > 0.0 {
            (taken + self.state.icon_size as f64 - self.state.orbit_radius as f64).max(0.0)
        } else {
            0.0
        };
        self.push += (wanted - self.push) * 0.09;
        self.speed = self.next_speed(cursor);
        self.centre.0 += self.speed.0;
        self.centre.1 += self.speed.1;
        self.angle = (self.angle + SPIN).rem_euclid(std::f64::consts::TAU);
        let count = self.badges.len();
        for (i, badge) in self.badges.iter_mut().enumerate() {
            let turn = std::f64::consts::TAU;
            // the short way round to the new place
            let gap = (slot_of(i, count) - badge.slot + turn / 2.0).rem_euclid(turn) - turn / 2.0;
            badge.slot += gap * 0.12;
        }
    }

    /// Positions for a frame that is `ahead` (0..1) past the last step.
    pub fn layout(&mut self, cursor: (f64, f64), ahead: f64, ui: f64) {
        if !self.visible() {
            return;
        }
        if !self.placed {
            self.centre = cursor;
            self.speed = (0.0, 0.0);
            self.placed = true;
        }
        let speed = self.next_speed(cursor);
        self.drawn_centre = (
            self.centre.0 + speed.0 * ahead,
            self.centre.1 + speed.1 * ahead,
        );
        self.drawn_angle = self.angle + SPIN * ahead;
        let radius = self.radius(ui);
        for badge in &mut self.badges {
            let (sin, cos) = (self.drawn_angle + badge.slot).sin_cos();
            badge.x = self.drawn_centre.0 + cos * radius;
            badge.y = self.drawn_centre.1 + sin * radius;
        }
    }

    /// Centres and colours of the badges that appeared since the last call.
    pub fn take_new(&mut self, ui: f64) -> Vec<(f64, f64, f64, [u8; 3])> {
        let half = self.state.icon_size as f64 * ui;
        self.badges
            .iter_mut()
            .filter_map(|b| std::mem::take(&mut b.fresh).then_some(b))
            .map(|b| (b.x, b.y, half, b.rgb))
            .collect()
    }

    fn name_opacity(&self, badge: &Badge) -> f32 {
        if self.state.show_names {
            return 1.0;
        }
        ((NAME_TIME - badge.age) / 0.6).clamp(0.0, 1.0) as f32
    }

    /// Bounding box `[x0, y0, x1, y1]` of everything drawn.
    pub fn bounds(&self, text: &TextEngine, ui: f64) -> Option<[f32; 4]> {
        if !self.visible() || !self.placed {
            return None;
        }
        let size = self.state.icon_size as f64 * ui;
        let radius = self.radius(ui);
        let reach = radius + size * 2.0 + 4.0;
        let (cx, cy) = self.drawn_centre;
        let mut b = [cx - reach, cy - reach, cx + reach, cy + reach + 16.0 * ui];
        for badge in &self.badges {
            if self.name_opacity(badge) > 0.0 {
                let (x, y, w, h) = self.label_box(text, badge, ui);
                b = [b[0].min(x), b[1].min(y), b[2].max(x + w), b[3].max(y + h)];
            }
        }
        Some(b.map(|v| v as f32))
    }

    /// The name sits outside the orbit, on the side the badge is on.
    fn label_box(&self, text: &TextEngine, badge: &Badge, ui: f64) -> (f64, f64, f64, f64) {
        let size = self.state.icon_size as f64 * ui;
        let px = (11.0 * ui) as f32;
        let w = f64::from(text.measure(&badge.info.name, px)) + 10.0 * ui;
        let h = 16.0 * ui;
        let (sin, cos) = (self.drawn_angle + badge.slot).sin_cos();
        let gap = size + 5.0 * ui;
        // near the bottom the name goes to the side: the space below the orbit belongs to the count
        if sin > 0.6 {
            let x = if cos >= 0.0 {
                badge.x + gap
            } else {
                badge.x - gap - w
            };
            return (x, badge.y - h / 2.0, w, h);
        }
        let x = badge.x + cos * gap - w * (1.0 - cos) / 2.0;
        let y = badge.y + sin * gap - h * (1.0 - sin) / 2.0;
        (x, y, w, h)
    }

    pub fn draw(&self, cv: &mut Canvas, text: &mut TextEngine, ox: f64, oy: f64, ui: f64) {
        if !self.visible() || !self.placed {
            return;
        }
        let u = ui as f32;
        let size = self.state.icon_size as f32 * u;
        let radius = self.radius(ui) as f32;
        let (cx, cy) = (
            (self.drawn_centre.0 - ox) as f32,
            (self.drawn_centre.1 - oy) as f32,
        );

        // the track: dark and light hairlines, so it shows on any background
        cv.ring(cx, cy, radius + u, 1.2 * u, [0, 0, 0], 0.16);
        cv.ring(cx, cy, radius, 1.2 * u, [255, 255, 255], 0.22);

        for badge in &self.badges {
            let scale = pop(badge.age) as f32;
            let r = (size * scale).max(0.5);
            let (x, y) = ((badge.x - ox) as f32, (badge.y - oy) as f32);
            // comet tail along the orbit, behind the direction of travel
            let at = (self.drawn_angle + badge.slot) as f32;
            for step in (1..=9).rev() {
                let k = step as f32 / 9.0;
                let a = at + k * 0.5;
                cv.disc(
                    cx + radius * a.cos(),
                    cy + radius * a.sin(),
                    r * 0.38 * (1.0 - k * 0.8),
                    badge.rgb,
                    0.55 * (1.0 - k) * scale.min(1.0),
                );
            }
            cv.disc(x, y, r * 1.55, badge.rgb, 0.16);
            cv.disc(x, y, r + 1.2 * u, [0, 0, 0], 0.45);
            cv.disc(x, y, r, [0x16, 0x18, 0x24], 0.96);
            cv.ring(x, y, r - 0.9 * u, 1.7 * u, badge.rgb, 1.0);
            let ink = badge.rgb.map(|c| c / 2 + 128);
            glyph(cv, text, &badge.info, x, y, r * 0.52, ink);
        }

        for badge in &self.badges {
            let opacity = self.name_opacity(badge);
            if opacity <= 0.0 {
                continue;
            }
            let (x, y, w, h) = self.label_box(text, badge, ui);
            let (x, y) = ((x - ox) as f32, (y - oy) as f32);
            pill(cv, x, y, w as f32, h as f32, badge.rgb, opacity);
            let px = 11.0 * u;
            text.draw_str(
                cv,
                &badge.info.name,
                px,
                x + 5.0 * u,
                y + h as f32 * 0.5 + px * 0.34,
                [255, 255, 255],
                opacity,
            );
        }

        if self.state.show_count {
            let label = self.state.total_count.to_string();
            let px = 13.0 * u;
            let width = text.measure(&label, px);
            let (w, h) = ((width + 14.0 * u).max(20.0 * u), 17.0 * u);
            let (x, y) = (cx - w / 2.0, cy + radius + size + 5.0 * u);
            pill(cv, x, y, w, h, [0xA7, 0x8B, 0xFA], 1.0);
            text.draw_str(
                cv,
                &label,
                px,
                cx - width / 2.0,
                y + h * 0.5 + px * 0.34,
                [255, 255, 255],
                1.0,
            );
        }
    }
}

/// A dark rounded label with a coloured edge.
fn pill(cv: &mut Canvas, x: f32, y: f32, w: f32, h: f32, edge: [u8; 3], opacity: f32) {
    let r = h / 2.0;
    let mid = y + r;
    cv.capsule(x + r, mid, x + w - r, mid, h + 2.0, edge, 0.75 * opacity);
    cv.capsule(
        x + r,
        mid,
        x + w - r,
        mid,
        h - 0.5,
        [0x16, 0x18, 0x24],
        0.95 * opacity,
    );
}

/// The picture inside a badge, `s` = half its size.
fn glyph(
    cv: &mut Canvas,
    text: &mut TextEngine,
    info: &AddonIcon,
    x: f32,
    y: f32,
    s: f32,
    ink: [u8; 3],
) {
    let line = (s * 0.3).max(1.0);
    let mut stroke = |x0: f32, y0: f32, x1: f32, y1: f32| {
        cv.capsule(
            x + x0 * s,
            y + y0 * s,
            x + x1 * s,
            y + y1 * s,
            line,
            ink,
            1.0,
        );
    };
    match info.kind.as_str() {
        "equalizer" => {
            stroke(-0.72, 0.75, -0.72, 0.05);
            stroke(0.0, 0.75, 0.0, -0.8);
            stroke(0.72, 0.75, 0.72, -0.3);
        }
        "monitor" => {
            stroke(-0.85, -0.65, 0.85, -0.65);
            stroke(-0.85, 0.35, 0.85, 0.35);
            stroke(-0.85, -0.65, -0.85, 0.35);
            stroke(0.85, -0.65, 0.85, 0.35);
            stroke(0.0, 0.35, 0.0, 0.8);
            stroke(-0.45, 0.82, 0.45, 0.82);
        }
        "clock" => {
            stroke(0.0, 0.0, 0.0, -0.55);
            stroke(0.0, 0.0, 0.42, 0.18);
            cv.ring(x, y, s * 0.92, line, ink, 1.0);
        }
        "bell" => {
            stroke(-0.5, -0.15, -0.6, 0.4);
            stroke(0.5, -0.15, 0.6, 0.4);
            stroke(-0.85, 0.45, 0.85, 0.45);
            stroke(-0.5, -0.15, -0.3, -0.62);
            stroke(0.5, -0.15, 0.3, -0.62);
            stroke(-0.3, -0.65, 0.3, -0.65);
            stroke(0.0, -0.85, 0.0, -0.7);
            cv.disc(x, y + s * 0.82, line * 0.7, ink, 1.0);
        }
        "chat" => {
            // a filled speech bubble with three dots in it
            cv.capsule(
                x - s * 0.3,
                y - s * 0.15,
                x + s * 0.3,
                y - s * 0.15,
                s * 1.35,
                ink,
                1.0,
            );
            cv.capsule(
                x - s * 0.45,
                y + s * 0.3,
                x - s * 0.72,
                y + s * 0.82,
                line,
                ink,
                1.0,
            );
            for dx in [-0.48, 0.0, 0.48] {
                cv.disc(
                    x + dx * s,
                    y - s * 0.15,
                    line * 0.55,
                    [0x16, 0x18, 0x24],
                    1.0,
                );
            }
        }
        _ => {
            let letter = info
                .name
                .chars()
                .find(|c| c.is_alphanumeric())
                .and_then(|c| c.to_uppercase().next())
                .unwrap_or('?');
            let px = s * 2.5;
            let width = text.advance(letter, px);
            let mut buf = [0u8; 4];
            text.draw_str(
                cv,
                letter.encode_utf8(&mut buf),
                px,
                x - width / 2.0,
                y + px * 0.33,
                ink,
                1.0,
            );
        }
    }
}
