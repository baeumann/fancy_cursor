//! The simulation (ring, texts, sprite, chat, visualizer, toast, ripples) and the frame composition.

use crate::gfx::{Canvas, Parts, TextEngine};
use crate::orbit::Orbit;
use crate::smoke::{BurstBox, Smoke};
use crate::viz::{Metrics, Viz};
use crate::{Buttons, EngineConfig, Frame, Input, Stats, Surface};
use rr_core::chat::ChatMessage;
use rr_core::consts::{
    CHAT_BUBBLE_GAP, CHAT_BUBBLE_WIDTH, DAMPING, DEFAULT_COLOR, DEFAULT_TEXT, MAX_UI_SCALE,
    MIN_UI_SCALE, OUTLINE_OFFSETS, RING_RADIUS, SPIN_SPEED, STIFFNESS,
};
use rr_core::toast::Toast;
use rr_core::visual::{HorizontalState, PixelMapState, RingUpdate, VisualizerState};
use rr_core::Command;
use std::f64::consts::PI;
use std::hash::{Hash, Hasher};
use std::time::Instant;

/// Fixed physics step: the Python constants are per frame at 60 fps.
const STEP: f64 = 1.0 / 60.0;
const MAX_SUBSTEPS: usize = 6;
const PHASE_SPEED: f64 = 0.075;
const RIPPLE_LIFE: f64 = 0.65;
const MAX_RIPPLES: usize = 5;
const TOAST_FADE_IN: f64 = 0.18;
const TOAST_FADE_OUT: f64 = 0.28;
const CHAT_FADE_OUT: f64 = 0.6;
const CHAT_FADE_IN: f64 = 0.15;
const MAX_CHAT_LINES: usize = 6;
const MONO_SCALE: f32 = 0.92; // proportional UI fonts (Segoe UI) rendered in the wider monospace face
const PT: f32 = 4.0 / 3.0;
const OUTLINE_RGB: [u8; 3] = [0, 0, 0];

pub(crate) struct RingNode {
    /// Where it is drawn: between the last physics step and the next one.
    pub rx: f64,
    pub ry: f64,
    pub ch: char,
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
    pub cos_a: f64,
    pub sin_a: f64,
    pub stiffness: f64,
}

pub(crate) struct HNode {
    /// Where it is drawn: between the last physics step and the next one.
    pub rx: f64,
    pub ry: f64,
    pub ch: char,
    pub index: usize,
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
}

pub(crate) struct PNode {
    /// Where it is drawn: between the last physics step and the next one.
    pub rx: f64,
    pub ry: f64,
    pub row: usize,
    pub col: usize,
    pub rgb: [u8; 3],
    pub color: String,
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
}

pub(crate) struct Bubble {
    /// Where it is drawn: between the last physics step and the next one.
    pub rx: f64,
    pub ry: f64,
    pub id: String,
    pub username: String,
    pub message: String,
    pub color: String,
    pub badges: Vec<String>,
    pub w: f64,
    pub h: f64,
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
    pub img: Vec<u8>,
    pub iw: usize,
    pub ih: usize,
    pub remaining: f64,
    pub age: f64,
    pub fresh: bool,
}

impl Bubble {
    fn opacity(&self) -> f32 {
        let fin = (self.age / CHAT_FADE_IN).clamp(0.0, 1.0);
        let fout = (self.remaining / CHAT_FADE_OUT).clamp(0.0, 1.0);
        (fin.min(fout)) as f32
    }
}

pub(crate) struct ToastState {
    pub toast: Toast,
    pub age: f64,
    pub duration: f64,
    pub img: Vec<u8>,
    pub iw: usize,
    pub ih: usize,
    pub built_for: (u32, u64),
}

#[derive(Clone, Copy)]
struct Ripple {
    x: f64,
    y: f64,
    age: f64,
}

#[derive(Default)]
struct SurfMeta {
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    present: bool,
}

/// The renderer: feed commands and input, `step`, `render`.
pub struct Engine {
    pub(crate) cfg: EngineConfig,
    pub(crate) ui: f64,
    density: f64,
    pub(crate) text: TextEngine,
    pub(crate) smoke: Smoke,

    // geometry
    screen: (i32, i32, u32, u32),
    pub(crate) cursor: (f64, f64),
    has_cursor: bool,
    prev_buttons: Buttons,
    clock: f64,
    acc: f64,
    pub(crate) phase: f64,
    angle_offset: f64,

    // ring
    pub(crate) current_text: String,
    pub(crate) current_color: String,
    pub(crate) visible: bool,
    pub(crate) nodes: Vec<RingNode>,
    pub(crate) active_generation: u64,
    // horizontal / pixel map
    pub(crate) horizontal: HorizontalState,
    pub(crate) hnodes: Vec<HNode>,
    pub(crate) pixel: PixelMapState,
    pub(crate) pnodes: Vec<PNode>,
    // chat
    pub(crate) bubbles: Vec<Bubble>,
    // visualizer
    pub(crate) viz: Viz,
    pub(crate) orbit: Orbit,
    // toast
    pub(crate) toast: Option<ToastState>,
    ripples: Vec<Ripple>,

    // triggers
    primed: bool,
    trig_ring: String,
    trig_horizontal: String,
    trig_pixel: u64,
    trig_viz: bool,
    beat: bool,
    boxes: Vec<BurstBox>,

    // output
    bufs: [Vec<u8>; 2],
    meta: [SurfMeta; 2],
    dirty: bool,
    last_active: bool,
    stats: Stats,
}

pub(crate) fn rgb_of(color: &str, default: [u8; 3]) -> [u8; 3] {
    match rr_core::color::parse_rgb(color) {
        Some((r, g, b)) => [r, g, b],
        None => default,
    }
}

fn accent_of(value: &str, fallback: u32) -> u32 {
    match rr_core::color::parse_rgb(value) {
        Some((r, g, b)) => (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
        None => fallback,
    }
}

fn round_i(v: f64) -> i64 {
    v.round() as i64
}

impl Engine {
    /// Creates an engine with the embedded font.  Shows the default ring text, like the Python app.
    pub fn new(cfg: EngineConfig) -> Engine {
        let ui = if cfg.ui_scale.is_finite() {
            cfg.ui_scale.clamp(MIN_UI_SCALE, MAX_UI_SCALE)
        } else {
            1.0
        };
        let seed = (cfg.seed ^ (cfg.seed >> 32)) as u32;
        let text = TextEngine::new(crate::EMBEDDED_FONT).expect("the embedded font is valid");
        let mut e = Engine {
            cfg,
            ui,
            density: 1.0,
            text,
            smoke: Smoke::new(seed),
            screen: (0, 0, 1920, 1080),
            cursor: (0.0, 0.0),
            has_cursor: false,
            prev_buttons: Buttons::default(),
            clock: 0.0,
            acc: 0.0,
            phase: 0.0,
            angle_offset: 0.0,
            current_text: DEFAULT_TEXT.to_string(),
            current_color: DEFAULT_COLOR.to_string(),
            visible: true,
            nodes: Vec::new(),
            active_generation: 0,
            horizontal: HorizontalState::default(),
            hnodes: Vec::new(),
            pixel: PixelMapState::default(),
            pnodes: Vec::new(),
            bubbles: Vec::new(),
            viz: Viz::default(),
            orbit: Orbit::default(),
            toast: None,
            ripples: Vec::with_capacity(MAX_RIPPLES + 1),
            primed: false,
            trig_ring: String::new(),
            trig_horizontal: String::new(),
            trig_pixel: 0,
            trig_viz: false,
            beat: false,
            boxes: Vec::with_capacity(crate::smoke::MAX_ANCHORS),
            bufs: [Vec::new(), Vec::new()],
            meta: [SurfMeta::default(), SurfMeta::default()],
            dirty: true,
            last_active: false,
            stats: Stats::default(),
        };
        e.text.outline_offsets = OUTLINE_OFFSETS.to_vec();
        e.rebuild_ring();
        e
    }

    /// Replaces the font (e.g. `consolab.ttf`).  The proportional UI texts use it as well.
    pub fn set_font(&mut self, ttf: Vec<u8>) -> Result<(), String> {
        self.text.set_font(&ttf)?;
        self.rebuild_chat_images();
        self.rebuild_toast_image();
        self.dirty = true;
        Ok(())
    }

    /// `profile.particle_density` (0..=2 is honoured; 0 disables smoke bursts).
    pub fn set_particle_density(&mut self, density: f64) {
        self.density = if density.is_finite() {
            density.clamp(0.0, 2.0)
        } else {
            1.0
        };
    }

    /// Current UI scale.
    pub fn ui_scale(&self) -> f64 {
        self.ui
    }

    /// `true` when the last `render` produced new pixels.
    pub fn frame_changed(&self) -> bool {
        self.stats.frame_changed
    }

    /// Counters.
    pub fn stats(&self) -> Stats {
        let mut s = self.stats;
        s.objects = if self.visible { self.nodes.len() } else { 0 }
            + if self.horizontal.visible {
                self.hnodes.len()
            } else {
                0
            }
            + if self.pixel.visible {
                self.pnodes.len()
            } else {
                0
            }
            + self.viz.cells.iter().filter(|c| c.solid).count()
            + self.bubbles.len()
            + usize::from(self.toast.is_some());
        s.particles = self.smoke.count();
        s.ripples = self.ripples.len();
        s
    }

    /// Direct access to the smoke system (tests, benchmarks).
    pub fn smoke_mut(&mut self) -> &mut Smoke {
        &mut self.smoke
    }

    pub(crate) fn u(&self, v: f64) -> f64 {
        v * self.ui
    }

    // -----------------------------------------------------------------------------------------------------------------
    // commands
    // -----------------------------------------------------------------------------------------------------------------

    /// Applies one command (see the module docs of `rr_core::Command`).
    pub fn apply(&mut self, cmd: Command) {
        self.dirty = true;
        match cmd {
            Command::Update(u) => self.apply_update(&u),
            Command::Scale { scale, .. } => self.set_ui_scale(scale),
            Command::Alert(toast) => self.show_toast(toast),
            Command::Horizontal(state) => self.set_horizontal(state),
            Command::PixelMap(state) => self.set_pixel(state),
            Command::Icons(state) => self.orbit.set(state, self.clock),
            Command::OverlayAlert {
                generation,
                ring,
                horizontal,
                pixel_map,
            } => {
                self.apply_update(&ring);
                self.active_generation = generation;
                self.set_horizontal(horizontal);
                self.set_pixel(pixel_map);
            }
            Command::OverlayClear { generation } => {
                if generation != self.active_generation {
                    return;
                }
                self.visible = false;
                self.horizontal.visible = false;
                self.pixel.rows.clear();
                self.pixel.visible = false;
                self.rebuild_horizontal();
                self.rebuild_pixel();
            }
            // handled by the caller (set_chat / shutdown)
            Command::ChatRefresh | Command::ChatClear | Command::Shutdown => {}
        }
    }

    fn apply_update(&mut self, u: &RingUpdate) {
        let mut rebuild = false;
        if let Some(t) = &u.text {
            if *t != self.current_text {
                self.current_text = t.clone();
                rebuild = true;
            }
        }
        // a new colour needs no rebuild: the letters stay where they are
        if let Some(c) = &u.color {
            self.current_color.clone_from(c);
        }
        if let Some(v) = u.visible {
            self.visible = v;
        }
        if rebuild {
            self.rebuild_ring();
        }
    }

    /// Places the letters anew only when the text (or whether it is shown) changed.
    fn set_horizontal(&mut self, state: HorizontalState) {
        let same = state.visible == self.horizontal.visible
            && state.text == self.horizontal.text
            && !self.hnodes.is_empty();
        self.horizontal = state;
        if !same {
            self.rebuild_horizontal();
        }
    }

    /// Places the pixels anew only when the picture changed.
    fn set_pixel(&mut self, state: PixelMapState) {
        let same = state.visible == self.pixel.visible
            && state.rows == self.pixel.rows
            && state.palette == self.pixel.palette
            && state.pixel_size == self.pixel.pixel_size
            && !self.pnodes.is_empty();
        self.pixel = state;
        if !same {
            self.rebuild_pixel();
        }
    }

    fn set_ui_scale(&mut self, scale: f64) {
        if !scale.is_finite() {
            return;
        }
        let new = scale.clamp(MIN_UI_SCALE, MAX_UI_SCALE);
        if (new - self.ui).abs() < 1e-3 {
            return;
        }
        let ratio = new / self.ui;
        self.ui = new;
        self.smoke.rescale(ratio as f32);
        self.rebuild_ring();
        self.rebuild_horizontal();
        self.rebuild_pixel();
        self.viz.snap();
        self.orbit.snap();
        self.rebuild_chat_images();
        self.rebuild_toast_image();
    }

    /// The caller passes `shared.chat.active()` whenever the chat store changed or a message expired.
    pub fn set_chat(&mut self, messages: &[ChatMessage]) {
        self.dirty = true;
        let now = Instant::now();
        let mut old = std::mem::take(&mut self.bubbles);
        let mut out: Vec<Bubble> = Vec::with_capacity(messages.len().min(7));
        let skip = messages.len().saturating_sub(7);
        for m in &messages[skip..] {
            let remaining = m.expires_at.saturating_duration_since(now).as_secs_f64();
            if let Some(pos) = old.iter().position(|b| b.id == m.id) {
                let mut b = old.swap_remove(pos);
                b.remaining = remaining;
                out.push(b);
            } else {
                let mut b = Bubble {
                    id: m.id.clone(),
                    username: m.username.clone(),
                    message: m.message.clone(),
                    color: m.color.clone(),
                    badges: m.badges.clone(),
                    w: 0.0,
                    h: 0.0,
                    x: 0.0,
                    y: 0.0,
                    rx: 0.0,
                    ry: 0.0,
                    vx: 0.0,
                    vy: 0.0,
                    img: Vec::new(),
                    iw: 0,
                    ih: 0,
                    remaining,
                    age: 0.0,
                    fresh: true,
                };
                self.render_bubble(&mut b);
                out.push(b);
            }
        }
        self.bubbles = out;
    }

    /// Visualizer frame / configuration (Python `_apply_visualizer_frame`).
    pub fn set_visualizer(&mut self, state: &VisualizerState) {
        self.dirty = true;
        self.viz.set(state, self.clock);
    }

    // -----------------------------------------------------------------------------------------------------------------
    // layer construction
    // -----------------------------------------------------------------------------------------------------------------

    pub(crate) fn ring_px(&self) -> f32 {
        ((12.0 * self.ui).round() as f32 * PT).max(4.0)
    }

    pub(crate) fn horizontal_px(&self) -> f32 {
        ((14.0 * self.ui).round() as f32 * PT).max(4.0)
    }

    pub(crate) fn pixel_size(&self) -> f64 {
        round_i(self.u(self.pixel.pixel_size as f64)).max(1) as f64
    }

    pub(crate) fn viz_metrics(&self) -> Metrics {
        let cell = round_i(self.u(self.viz.state.pixel_size as f64)).max(1) as f64;
        Metrics {
            cell,
            pitch: cell + (self.ui.round() as i64).max(1) as f64,
            ui: self.ui,
        }
    }

    fn rebuild_ring(&mut self) {
        self.nodes.clear();
        if self.current_text.is_empty() {
            return;
        }
        let n = self.current_text.chars().count();
        let radius = self.u(RING_RADIUS as f64);
        let (cx, cy) = self.cursor;
        for (i, ch) in self.current_text.chars().enumerate() {
            let angle = i as f64 * (2.0 * PI / n as f64);
            self.nodes.push(RingNode {
                ch,
                x: cx + radius * angle.cos(),
                y: cy + radius * angle.sin(),
                rx: cx + radius * angle.cos(),
                ry: cy + radius * angle.sin(),
                vx: 0.0,
                vy: 0.0,
                cos_a: angle.cos(),
                sin_a: angle.sin(),
                stiffness: STIFFNESS * (0.85 + 0.15 * angle.sin()),
            });
        }
    }

    fn horizontal_targets(&self, index: usize, count: usize) -> (f64, f64) {
        let spacing = self.u(12.5);
        let ox = self.u(self.horizontal.offset_x as f64);
        let oy = self.u(self.horizontal.offset_y as f64);
        let start = self.cursor.0 + ox - (count.saturating_sub(1) as f64 * spacing) / 2.0;
        (
            start + index as f64 * spacing,
            self.cursor.1 + oy + (self.phase * 1.15 + index as f64 * 0.42).sin() * self.u(1.8),
        )
    }

    fn rebuild_horizontal(&mut self) {
        self.hnodes.clear();
        if self.horizontal.text.is_empty() || !self.horizontal.visible {
            return;
        }
        let count = self.horizontal.text.chars().count();
        let chars: Vec<char> = self.horizontal.text.chars().collect();
        for (i, ch) in chars.into_iter().enumerate() {
            let (x, y) = self.horizontal_targets(i, count);
            self.hnodes.push(HNode {
                ch,
                index: i,
                x,
                y,
                rx: x,
                ry: y,
                vx: 0.0,
                vy: 0.0,
            });
        }
    }

    fn pixel_target(&self, row: usize, col: usize) -> (f64, f64) {
        let ps = self.pixel_size();
        let ox = self.u(self.pixel.offset_x as f64);
        let oy = self.u(self.pixel.offset_y as f64);
        (
            self.cursor.0 + ox + col as f64 * ps + ps / 2.0,
            self.cursor.1 + oy + row as f64 * ps + ps / 2.0,
        )
    }

    fn rebuild_pixel(&mut self) {
        self.pnodes.clear();
        if !self.pixel.visible {
            return;
        }
        let rows = self.pixel.rows.clone();
        for (r, row) in rows.iter().enumerate() {
            for (c, sym) in row.chars().enumerate() {
                if sym == '.' || sym == ' ' {
                    continue;
                }
                let Some(color) = self.pixel.palette.get(sym) else {
                    continue;
                };
                if color.is_empty() {
                    continue;
                }
                let color = color.to_string();
                let (x, y) = self.pixel_target(r, c);
                self.pnodes.push(PNode {
                    row: r,
                    col: c,
                    rgb: rgb_of(&color, [255, 255, 255]),
                    color,
                    x,
                    y,
                    rx: x,
                    ry: y,
                    vx: 0.0,
                    vy: 0.0,
                });
            }
        }
    }

    // ---- chat ---------------------------------------------------------------------------------------------------------

    fn wrap(&self, text: &str, px: f32, max_w: f32, max_lines: usize) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let mut line = String::new();
        let mut line_w = 0.0f32;
        let space = self.text.advance(' ', px);
        let mut truncated = false;
        'outer: for word in text.split_whitespace() {
            let ww = self.text.measure(word, px);
            let need = if line.is_empty() {
                ww
            } else {
                line_w + space + ww
            };
            if need <= max_w || (line.is_empty() && ww <= max_w) {
                if !line.is_empty() {
                    line.push(' ');
                }
                line.push_str(word);
                line_w = need;
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
                line_w = 0.0;
                if lines.len() >= max_lines {
                    truncated = true;
                    break 'outer;
                }
            }
            if ww <= max_w {
                line.push_str(word);
                line_w = ww;
            } else {
                // a word longer than the line is broken between characters
                for ch in word.chars() {
                    let cw = self.text.advance(ch, px);
                    if line_w + cw > max_w && !line.is_empty() {
                        lines.push(std::mem::take(&mut line));
                        line_w = 0.0;
                        if lines.len() >= max_lines {
                            truncated = true;
                            break 'outer;
                        }
                    }
                    line.push(ch);
                    line_w += cw;
                }
            }
        }
        if !truncated && !line.is_empty() {
            if lines.len() >= max_lines {
                truncated = true;
            } else {
                lines.push(line);
            }
        }
        if truncated {
            if let Some(last) = lines.last_mut() {
                while !last.is_empty()
                    && self.text.measure(last, px) + self.text.advance('…', px) > max_w
                {
                    last.pop();
                }
                last.push('…');
            }
        }
        lines
    }

    fn fit(&self, text: &str, px: f32, max_w: f32) -> String {
        if self.text.measure(text, px) <= max_w {
            return text.to_string();
        }
        let mut s = String::new();
        let mut w = self.text.advance('…', px);
        for ch in text.chars() {
            w += self.text.advance(ch, px);
            if w > max_w {
                break;
            }
            s.push(ch);
        }
        s.push('…');
        s
    }

    fn render_bubble(&mut self, b: &mut Bubble) {
        let ui = self.ui as f32;
        let width = self.u(CHAT_BUBBLE_WIDTH as f64);
        let name_px = 9.0 * PT * MONO_SCALE * ui;
        let badge_px = 7.0 * PT * MONO_SCALE * ui;
        let msg_px = 9.0 * PT * MONO_SCALE * ui;
        let line_h = (msg_px * 1.3).round();
        let max_w = width as f32 - 30.0 * ui;
        let lines = self.wrap(&b.message, msg_px, max_w, MAX_CHAT_LINES);
        let text_h = (lines.len().max(1) as f32 * line_h).max(16.0);
        let height = (self.u(48.0)).max((text_h + 34.0 * ui).floor() as f64);
        b.w = width;
        b.h = height;
        let (iw, ih) = (width.ceil() as usize + 1, height.ceil() as usize + 1);
        let accent = rgb_of(&b.color, [0x55, 0xB9, 0xFF]);
        let mut pm = match tiny_skia::Pixmap::new(iw as u32, ih as u32) {
            Some(p) => p,
            None => return,
        };
        let r = 7.0 * ui;
        if let Some(path) = rounded_rect(0.5, 0.5, width as f32 - 1.0, height as f32 - 1.0, r) {
            let mut paint = tiny_skia::Paint {
                anti_alias: true,
                ..Default::default()
            };
            paint.set_color_rgba8(23, 20, 33, 240);
            pm.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                tiny_skia::Transform::identity(),
                None,
            );
            paint.set_color_rgba8(0x55, 0x41, 0x6F, 255);
            let stroke = tiny_skia::Stroke {
                width: ui.max(1.0),
                ..Default::default()
            };
            pm.stroke_path(
                &path,
                &paint,
                &stroke,
                tiny_skia::Transform::identity(),
                None,
            );
        }
        {
            let mut cv = Canvas {
                buf: pm.data_mut(),
                w: iw,
                h: ih,
            };
            let (x5, x9) = ((5.0 * ui).round() as i32, (9.0 * ui).round() as i32);
            cv.fill_rect(
                x5,
                x5,
                x9,
                (height as f32 - 5.0 * ui).round() as i32,
                accent,
                1.0,
            );
            let asc = |px: f32, t: &TextEngine| t.vmetrics(px).0;
            let name = self.fit(&b.username, name_px, width as f32 * 0.55);
            let by = 8.0 * ui + asc(name_px, &self.text);
            self.text
                .draw_str(&mut cv, &name, name_px, 16.0 * ui, by, accent, 1.0);
            let badges = b
                .badges
                .iter()
                .map(|s| s.chars().take(12).collect::<String>())
                .collect::<Vec<_>>()
                .join("  ");
            if !badges.is_empty() {
                let badges = self.fit(&badges, badge_px, width as f32 * 0.34);
                let bw = self.text.measure(&badges, badge_px);
                let by = 8.0 * ui + asc(badge_px, &self.text);
                self.text.draw_str(
                    &mut cv,
                    &badges,
                    badge_px,
                    width as f32 - 12.0 * ui - bw,
                    by,
                    [0xB8, 0xAF, 0xCB],
                    1.0,
                );
            }
            let base = 25.0 * ui + asc(msg_px, &self.text);
            for (i, line) in lines.iter().enumerate() {
                self.text.draw_str(
                    &mut cv,
                    line,
                    msg_px,
                    16.0 * ui,
                    base + i as f32 * line_h,
                    [0xF2, 0xEF, 0xF8],
                    1.0,
                );
            }
        }
        b.img = pm.take();
        b.iw = iw;
        b.ih = ih;
    }

    fn rebuild_chat_images(&mut self) {
        let mut bubbles = std::mem::take(&mut self.bubbles);
        for b in &mut bubbles {
            self.render_bubble(b);
        }
        self.bubbles = bubbles;
    }

    /// `(target_x, first_y)` of the bubble stack.
    fn chat_targets(&self) -> (f64, f64) {
        let total: f64 = self.bubbles.iter().map(|b| b.h).sum::<f64>()
            + self.u(CHAT_BUBBLE_GAP as f64) * self.bubbles.len().saturating_sub(1) as f64;
        let gap = self.u(24.0);
        let edge = self.u(10.0);
        let bw = self.u(CHAT_BUBBLE_WIDTH as f64);
        let (sw, sh) = (f64::from(self.screen.2), f64::from(self.screen.3));
        let (left, right) = (edge, sw - edge);
        let mut tx = self.cursor.0 - bw - gap;
        if tx < left {
            tx = (self.cursor.0 + gap).min(right - bw);
        }
        tx = tx.min(right - bw).max(left);
        let ty = (self.cursor.1 - total / 2.0)
            .min(sh - edge - total)
            .max(edge);
        (tx, ty)
    }

    // ---- toast --------------------------------------------------------------------------------------------------------

    pub(crate) fn toast_geometry(&self) -> (f64, f64, f64, f64) {
        let sw = f64::from(self.screen.2);
        let width = self.u(390.0).min(self.u(280.0).max(sw - self.u(40.0)));
        let height = self.u(112.0);
        let left = self.u(20.0).max(sw - width - self.u(28.0));
        (left, self.u(28.0), width, height)
    }

    fn rebuild_toast_image(&mut self) {
        let Some(mut t) = self.toast.take() else {
            return;
        };
        let (_, _, w, h) = self.toast_geometry();
        let (iw, ih) = (w.round() as usize, h.round() as usize);
        let ui = self.ui as f32;
        let accent = rgb_of(&t.toast.color, [0x00, 0xFF, 0xAA]);
        let mut img = std::mem::take(&mut t.img);
        img.clear();
        img.resize(iw * ih * 4, 0);
        {
            let mut cv = Canvas {
                buf: &mut img,
                w: iw,
                h: ih,
            };
            let bw = (2.0 * ui).round().max(1.0) as i32;
            cv.fill_rect(0, 0, iw as i32, ih as i32, accent, 1.0);
            cv.fill_rect(
                bw,
                bw,
                iw as i32 - bw,
                ih as i32 - bw,
                [0x10, 0x18, 0x20],
                1.0,
            );
            cv.fill_rect(
                (2.0 * ui).round() as i32,
                (2.0 * ui).round() as i32,
                (7.0 * ui).round() as i32,
                ih as i32 - (2.0 * ui).round() as i32,
                accent,
                1.0,
            );
            let label_px = 9.0 * PT * MONO_SCALE * ui;
            let title_px0 = 17.0 * PT * MONO_SCALE * ui;
            let avail = iw as f32 - 44.0 * ui;
            let label = self.fit(
                &format!("{}  ·  {}", t.toast.label, t.toast.time),
                label_px,
                avail,
            );
            let (asc, desc) = self.text.vmetrics(label_px);
            self.text.draw_str(
                &mut cv,
                &label,
                label_px,
                22.0 * ui,
                22.0 * ui + (asc + desc) / 2.0,
                accent,
                1.0,
            );
            // title: shrink until it fits on two lines, three lines at the smallest size
            let mut px = title_px0;
            let mut lines = self.wrap(&t.toast.title, px, avail, 2);
            let fits = |lines: &[String], this: &Engine, px: f32| {
                this.text.measure(&lines.join(""), px) > 0.0
                    && !lines.last().is_some_and(|l| l.ends_with('…'))
            };
            for factor in [0.84, 0.72, 0.62] {
                if fits(&lines, self, px) {
                    break;
                }
                px = title_px0 * factor;
                lines = self.wrap(&t.toast.title, px, avail, if factor < 0.65 { 3 } else { 2 });
            }
            let lh = (px * 1.25).round();
            let (asc, desc) = self.text.vmetrics(px);
            let block = lh * lines.len() as f32;
            let first = 66.0 * ui - block / 2.0 + lh / 2.0 + (asc + desc) / 2.0;
            for (i, line) in lines.iter().enumerate() {
                self.text.draw_str(
                    &mut cv,
                    line,
                    px,
                    22.0 * ui,
                    first + i as f32 * lh,
                    [255, 255, 255],
                    1.0,
                );
            }
        }
        t.img = img;
        t.iw = iw;
        t.ih = ih;
        t.built_for = (self.screen.2, self.ui.to_bits());
        self.toast = Some(t);
    }

    fn show_toast(&mut self, toast: Toast) {
        let duration = if toast.duration.is_finite() {
            toast.duration.clamp(1.0, 60.0)
        } else {
            12.0
        };
        let accent = accent_of(&toast.color, 0x00FFAA);
        self.toast = Some(ToastState {
            toast,
            age: 0.0,
            duration,
            img: Vec::new(),
            iw: 0,
            ih: 0,
            built_for: (0, 0),
        });
        self.rebuild_toast_image();
        let (l, t, w, h) = self.toast_geometry();
        self.boxes.clear();
        self.boxes.push(BurstBox {
            cx: (l + w / 2.0) as f32,
            cy: (t + h / 2.0) as f32,
            hw: (w / 2.0) as f32,
            hh: (h / 2.0) as f32,
        });
        self.burst(170.0, accent, 0.75, 1);
    }

    /// Opacity and vertical offset of the toast card.
    pub(crate) fn toast_anim(&self) -> Option<(f32, f64)> {
        let t = self.toast.as_ref()?;
        let fin = (t.age / TOAST_FADE_IN).clamp(0.0, 1.0);
        let ein = 1.0 - (1.0 - fin).powi(3);
        let fout = ((t.duration - t.age) / TOAST_FADE_OUT).clamp(0.0, 1.0);
        let op = ein.min(fout);
        let dy = -(1.0 - ein) * self.u(14.0) - (1.0 - fout) * self.u(6.0);
        Some((op as f32, dy))
    }

    // -----------------------------------------------------------------------------------------------------------------
    // smoke triggers
    // -----------------------------------------------------------------------------------------------------------------

    /// Emits a burst from `self.boxes`.
    fn burst(&mut self, base: f64, accent: u32, perimeter: f64, group: u8) {
        if self.density <= 0.0 || self.boxes.is_empty() {
            return;
        }
        let ui = self.ui;
        self.smoke.burst(
            &self.boxes,
            base * self.density,
            accent,
            ui,
            perimeter,
            group,
        );
        self.dirty = true;
    }

    fn detect_triggers(&mut self) {
        let prime = !self.primed;
        self.primed = true;
        let emit = !prime && self.density > 0.0;

        // ring text
        let ring_key_on = self.visible && !self.current_text.is_empty() && !self.nodes.is_empty();
        if ring_key_on {
            if emit && self.trig_ring != self.current_text {
                let font = f64::from(self.ring_px());
                self.boxes.clear();
                for n in &self.nodes {
                    self.boxes.push(BurstBox {
                        cx: n.x as f32,
                        cy: n.y as f32,
                        hw: (font * 0.35) as f32,
                        hh: (font * 0.5) as f32,
                    });
                }
                let n = self.nodes.len() as f64;
                let accent = accent_of(&self.current_color, 0x00FFAA);
                self.burst((n * 4.0).clamp(60.0, 160.0), accent, 0.0, 0);
            }
            if self.trig_ring != self.current_text {
                self.trig_ring.clone_from(&self.current_text);
            }
        } else {
            self.trig_ring.clear();
        }

        // horizontal text
        let h_on = self.horizontal.visible && !self.hnodes.is_empty();
        if h_on {
            if emit && self.trig_horizontal != self.horizontal.text {
                let font = f64::from(self.horizontal_px());
                self.boxes.clear();
                for n in &self.hnodes {
                    self.boxes.push(BurstBox {
                        cx: n.x as f32,
                        cy: n.y as f32,
                        hw: (font * 0.35) as f32,
                        hh: (font * 0.5) as f32,
                    });
                }
                let n = self.hnodes.len() as f64;
                let accent = accent_of(&self.horizontal.color, 0xFFFFFF);
                self.burst((n * 5.0).clamp(60.0, 150.0), accent, 0.0, 0);
            }
            if self.trig_horizontal != self.horizontal.text {
                self.trig_horizontal.clone_from(&self.horizontal.text);
            }
        } else {
            self.trig_horizontal.clear();
        }

        // pixel sprite
        let p_on = self.pixel.visible && !self.pnodes.is_empty();
        let key = if p_on { self.pixel_key() } else { 0 };
        if p_on && emit && key != self.trig_pixel {
            let half = (self.pixel_size() / 2.0).max(1.0) as f32;
            self.boxes.clear();
            for n in &self.pnodes {
                self.boxes.push(BurstBox {
                    cx: n.x as f32,
                    cy: n.y as f32,
                    hw: half,
                    hh: half,
                });
            }
            let n = self.pnodes.len() as f64;
            let accent = accent_of(&self.pnodes[0].color, 0xDCEBFF);
            self.burst((n * 3.0).clamp(60.0, 160.0), accent, 0.0, 0);
        }
        self.trig_pixel = key;

        // visualizer: off -> on
        let v_on = self.viz.visible && self.viz.cells.iter().any(|c| c.solid);
        if v_on && !self.trig_viz && emit {
            self.viz_burst(60.0, false);
        }
        // stays "on" through short silences, so only a new appearance smokes
        self.trig_viz = v_on || (self.trig_viz && self.viz.visible);
    }

    /// Smoke around the bars (all of them, or just their tops on a beat).
    fn viz_burst(&mut self, amount: f64, tops_only: bool) {
        let size = self.viz_metrics().cell;
        self.boxes.clear();
        let mut accent = 0x37BFFF;
        let solid = self.viz.cells.iter().filter(|c| c.solid);
        if tops_only {
            let limit = crate::smoke::MAX_ANCHORS;
            let base = solid.clone().map(|c| c.y).fold(f64::MIN, f64::max);
            for c in solid
                .filter(|c| base - c.y > size * 4.0)
                .step_by(3)
                .take(limit)
            {
                accent =
                    (u32::from(c.rgb[0]) << 16) | (u32::from(c.rgb[1]) << 8) | u32::from(c.rgb[2]);
                self.boxes.push(BurstBox {
                    cx: (c.x + size / 2.0) as f32,
                    cy: c.y as f32,
                    hw: size as f32,
                    hh: (size / 2.0) as f32,
                });
            }
        } else {
            let mut bounds = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
            for c in solid {
                accent =
                    (u32::from(c.rgb[0]) << 16) | (u32::from(c.rgb[1]) << 8) | u32::from(c.rgb[2]);
                bounds = [
                    bounds[0].min(c.x),
                    bounds[1].min(c.y),
                    bounds[2].max(c.x + c.w),
                    bounds[3].max(c.y + c.h),
                ];
            }
            if bounds[0] <= bounds[2] {
                self.boxes.push(BurstBox {
                    cx: ((bounds[0] + bounds[2]) / 2.0) as f32,
                    cy: ((bounds[1] + bounds[3]) / 2.0) as f32,
                    hw: ((bounds[2] - bounds[0]) / 2.0 + size) as f32,
                    hh: ((bounds[3] - bounds[1]) / 2.0 + size) as f32,
                });
            }
        }
        self.burst(amount, accent, 0.3, 0);
    }

    /// A small puff of smoke where an add-on badge appears.
    fn puff_new_badges(&mut self) {
        let new = self.orbit.take_new(self.ui);
        if new.is_empty() || !self.primed || self.density <= 0.0 {
            return;
        }
        self.boxes.clear();
        let mut accent = 0xA78BFA;
        for &(x, y, half, rgb) in new.iter().take(crate::smoke::MAX_ANCHORS) {
            accent = (u32::from(rgb[0]) << 16) | (u32::from(rgb[1]) << 8) | u32::from(rgb[2]);
            self.boxes.push(BurstBox {
                cx: x as f32,
                cy: y as f32,
                hw: half as f32,
                hh: half as f32,
            });
        }
        self.burst((24.0_f64 * new.len() as f64).min(90.0), accent, 0.0, 0);
    }

    fn pixel_key(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.pixel.rows.hash(&mut h);
        for (c, v) in self.pixel.palette.iter() {
            c.hash(&mut h);
            v.hash(&mut h);
        }
        self.pixel_size().to_bits().hash(&mut h);
        self.pnodes.len().hash(&mut h);
        h.finish() | 1
    }

    // -----------------------------------------------------------------------------------------------------------------
    // step
    // -----------------------------------------------------------------------------------------------------------------

    fn content_active(&self) -> bool {
        (self.visible && !self.nodes.is_empty())
            || (self.horizontal.visible && !self.hnodes.is_empty())
            || (self.pixel.visible && !self.pnodes.is_empty())
            || self.viz.visible
            || self.orbit.visible()
            || !self.bubbles.is_empty()
            || self.toast.is_some()
            || self.smoke.count() > 0
            || !self.ripples.is_empty()
    }

    /// Advances physics and animation by `input.dt`.
    pub fn step(&mut self, input: &Input) {
        let t0 = Instant::now();
        let dt = if input.dt.is_finite() {
            f64::from(input.dt).clamp(0.0, 5.0)
        } else {
            0.0
        };
        if input.screen.w > 0 && input.screen.h > 0 {
            let s = (
                input.screen.x,
                input.screen.y,
                input.screen.w.min(16384),
                input.screen.h.min(16384),
            );
            if s != self.screen {
                self.screen = s;
                self.rebuild_toast_image();
                self.dirty = true;
            }
        }
        let cur = if input.cursor.0.is_finite() && input.cursor.1.is_finite() {
            (
                f64::from(input.cursor.0) - f64::from(self.screen.0),
                f64::from(input.cursor.1) - f64::from(self.screen.1),
            )
        } else {
            self.cursor
        };
        self.cursor = cur;

        // click ripples (rising edge of any button)
        let b = input.buttons;
        let pressed = (b.left && !self.prev_buttons.left)
            || (b.right && !self.prev_buttons.right)
            || (b.middle && !self.prev_buttons.middle);
        self.prev_buttons = b;
        if pressed {
            self.ripples.insert(
                0,
                Ripple {
                    x: cur.0,
                    y: cur.1,
                    age: 0.0,
                },
            );
            self.ripples.truncate(MAX_RIPPLES);
        }

        if !self.has_cursor {
            // the first known cursor position: put every layer where it belongs instead of at (0, 0)
            self.has_cursor = true;
            self.rebuild_ring();
            self.rebuild_horizontal();
            self.rebuild_pixel();
            self.viz.snap();
        }

        self.clock += dt;
        for r in &mut self.ripples {
            r.age += dt;
        }
        self.ripples.retain(|r| r.age < RIPPLE_LIFE);
        if let Some(t) = &mut self.toast {
            t.age += dt;
            if t.age >= t.duration {
                self.toast = None;
            }
        }
        let before = self.bubbles.len();
        for b in &mut self.bubbles {
            b.age += dt;
            b.remaining -= dt;
        }
        self.bubbles.retain(|b| b.remaining > 0.0);
        if before != self.bubbles.len() {
            self.dirty = true;
        }
        self.viz.expire(self.clock);
        self.orbit.advance(dt, self.clock);

        self.place_fresh_bubbles();

        self.acc += dt.min(0.1);
        let mut n = 0;
        while self.acc >= STEP && n < MAX_SUBSTEPS {
            self.physics();
            self.acc -= STEP;
            n += 1;
        }
        if n == MAX_SUBSTEPS {
            self.acc = 0.0;
        }

        let ahead = (self.acc / STEP).clamp(0.0, 1.0);
        self.look_ahead(ahead);
        let metrics = self.viz_metrics();
        self.viz.layout(
            self.phase + ahead * PHASE_SPEED,
            ahead,
            self.cursor,
            metrics,
        );
        self.orbit.layout(self.cursor, ahead, self.ui);
        self.puff_new_badges();
        self.detect_triggers();
        if std::mem::take(&mut self.beat) && self.primed {
            self.viz_burst(4.0, true);
        }
        self.smoke.update(dt.min(0.05), self.ui);

        let active = self.content_active();
        if active || self.last_active {
            self.dirty = true;
        }
        self.last_active = active;
        self.stats.step_ms = t0.elapsed().as_secs_f64() * 1000.0;
    }

    fn place_fresh_bubbles(&mut self) {
        if !self.bubbles.iter().any(|b| b.fresh) {
            return;
        }
        let (tx, ty) = self.chat_targets();
        let gap = self.u(CHAT_BUBBLE_GAP as f64);
        let mut y = ty;
        let emit = self.primed && self.density > 0.0;
        self.boxes.clear();
        let mut count = 0usize;
        let mut accent = 0x55B9FF;
        for b in &mut self.bubbles {
            if b.fresh {
                b.x = tx;
                b.y = y;
                (b.rx, b.ry) = (tx, y);
                b.fresh = false;
                if emit && self.boxes.len() < crate::smoke::MAX_ANCHORS {
                    self.boxes.push(BurstBox {
                        cx: (b.x + b.w / 2.0) as f32,
                        cy: (b.y + b.h / 2.0) as f32,
                        hw: (b.w / 2.0) as f32,
                        hh: (b.h / 2.0) as f32,
                    });
                    count += 1;
                    accent = accent_of(&b.color, 0x55B9FF);
                }
            }
            y += b.h + gap;
        }
        if count > 0 {
            self.burst((90.0 * count as f64).min(200.0), accent, 0.6, 0);
        }
    }

    /// Frames rarely last exactly one physics step: some would run none (everything stands still) and the next one
    /// two (everything jumps).  So each frame draws the point `ahead` (0..1) of the way to the next step, computed
    /// with the newest cursor position.  Nothing lags behind, and the simulation itself is not changed.
    fn look_ahead(&mut self, ahead: f64) {
        let (mx, my) = self.cursor;
        if !self.nodes.is_empty() {
            let (so, co) = (self.angle_offset + SPIN_SPEED).sin_cos();
            let radius = self.u(RING_RADIUS as f64);
            for n in &mut self.nodes {
                let tx = mx + radius * (n.cos_a * co - n.sin_a * so);
                let ty = my + radius * (n.sin_a * co + n.cos_a * so);
                n.rx = n.x + (n.vx + (tx - n.x) * n.stiffness) * DAMPING * ahead;
                n.ry = n.y + (n.vy + (ty - n.y) * n.stiffness) * DAMPING * ahead;
            }
        }

        let count = self.hnodes.len();
        for i in 0..count {
            let (tx, ty) = self.horizontal_targets(self.hnodes[i].index, count);
            let n = &mut self.hnodes[i];
            n.rx = n.x + (n.vx + (tx - n.x) * 0.36) * 0.60 * ahead;
            n.ry = n.y + (n.vy + (ty - n.y) * 0.36) * 0.60 * ahead;
        }

        if !self.pnodes.is_empty() {
            let amp = self.pixel_wobble();
            for i in 0..self.pnodes.len() {
                let (tx, ty) = self.pixel_goal(i, self.phase + PHASE_SPEED, amp);
                let n = &mut self.pnodes[i];
                n.rx = n.x + (n.vx + (tx - n.x) * 0.34) * 0.61 * ahead;
                n.ry = n.y + (n.vy + (ty - n.y) * 0.34) * 0.61 * ahead;
            }
        }

        if !self.bubbles.is_empty() {
            let (tx, ty) = self.chat_targets();
            let gap = self.u(CHAT_BUBBLE_GAP as f64);
            let mut y = ty;
            for b in &mut self.bubbles {
                b.rx = b.x + (b.vx + (tx - b.x) * 0.42) * 0.62 * ahead;
                b.ry = b.y + (b.vy + (y - b.y) * 0.42) * 0.62 * ahead;
                y += b.h + gap;
            }
        }
    }

    fn pixel_wobble(&self) -> f64 {
        if self.pixel.wobble {
            (self.pixel_size() * 0.24).max(0.0)
        } else {
            0.0
        }
    }

    /// Where pixel `i` is heading at animation `phase`.
    fn pixel_goal(&self, i: usize, phase: f64, amp: f64) -> (f64, f64) {
        let (row, col) = (self.pnodes[i].row, self.pnodes[i].col);
        let phase = phase + row as f64 * 0.63 + col as f64 * 0.47;
        let (tx, ty) = self.pixel_target(row, col);
        (
            tx + (phase * 0.92).sin() * amp,
            ty + (phase * 1.08).cos() * amp,
        )
    }

    fn physics(&mut self) {
        self.phase += PHASE_SPEED;
        let (mx, my) = self.cursor;

        if self.visible && !self.nodes.is_empty() {
            self.angle_offset += SPIN_SPEED;
            let (so, co) = self.angle_offset.sin_cos();
            let radius = self.u(RING_RADIUS as f64);
            for n in &mut self.nodes {
                let tx = mx + radius * (n.cos_a * co - n.sin_a * so);
                let ty = my + radius * (n.sin_a * co + n.cos_a * so);
                n.vx = (n.vx + (tx - n.x) * n.stiffness) * DAMPING;
                n.vy = (n.vy + (ty - n.y) * n.stiffness) * DAMPING;
                n.x += n.vx;
                n.y += n.vy;
            }
        }

        if self.horizontal.visible && !self.hnodes.is_empty() {
            let count = self.hnodes.len();
            for i in 0..count {
                let (tx, ty) = self.horizontal_targets(self.hnodes[i].index, count);
                let n = &mut self.hnodes[i];
                n.vx = (n.vx + (tx - n.x) * 0.36) * 0.60;
                n.vy = (n.vy + (ty - n.y) * 0.36) * 0.60;
                n.x += n.vx;
                n.y += n.vy;
            }
        }

        if self.pixel.visible && !self.pnodes.is_empty() {
            let amp = self.pixel_wobble();
            for i in 0..self.pnodes.len() {
                let (tx, ty) = self.pixel_goal(i, self.phase, amp);
                let n = &mut self.pnodes[i];
                n.vx = (n.vx + (tx - n.x) * 0.34) * 0.61;
                n.vy = (n.vy + (ty - n.y) * 0.34) * 0.61;
                n.x += n.vx;
                n.y += n.vy;
            }
        }

        let metrics = self.viz_metrics();
        self.beat |= self.viz.physics(self.cursor, metrics);
        self.orbit.physics(self.cursor, self.viz.circles_reach());

        if !self.bubbles.is_empty() {
            let (tx, ty) = self.chat_targets();
            let gap = self.u(CHAT_BUBBLE_GAP as f64);
            let mut y = ty;
            for b in &mut self.bubbles {
                b.vx = (b.vx + (tx - b.x) * 0.42) * 0.62;
                b.vy = (b.vy + (y - b.y) * 0.42) * 0.62;
                b.x += b.vx;
                b.y += b.vy;
                y += b.h + gap;
            }
        }
    }

    // -----------------------------------------------------------------------------------------------------------------
    // render
    // -----------------------------------------------------------------------------------------------------------------

    fn union(b: &mut Option<[f32; 4]>, x0: f32, y0: f32, x1: f32, y1: f32) {
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            return;
        }
        *b = Some(match *b {
            None => [x0, y0, x1, y1],
            Some([a, bb, c, d]) => [a.min(x0), bb.min(y0), c.max(x1), d.max(y1)],
        });
    }

    fn bbox_cursor(&self) -> Option<[f32; 4]> {
        let mut b = None;
        let ui = self.ui as f32;
        if self.visible && !self.nodes.is_empty() {
            let e = self.ring_px() * 0.8 + 3.0 * ui + 2.0;
            for n in &self.nodes {
                Self::union(
                    &mut b,
                    n.rx as f32 - e,
                    n.ry as f32 - e,
                    n.rx as f32 + e,
                    n.ry as f32 + e,
                );
            }
        }
        if self.horizontal.visible {
            let e = self.horizontal_px() * 0.8 + 3.0 * ui + 2.0;
            for n in &self.hnodes {
                Self::union(
                    &mut b,
                    n.rx as f32 - e,
                    n.ry as f32 - e,
                    n.rx as f32 + e,
                    n.ry as f32 + e,
                );
            }
        }
        if self.pixel.visible {
            let e = self.pixel_size() as f32 / 2.0 + 3.0 * ui;
            for n in &self.pnodes {
                Self::union(
                    &mut b,
                    n.rx as f32 - e,
                    n.ry as f32 - e,
                    n.rx as f32 + e,
                    n.ry as f32 + e,
                );
            }
        }
        for c in &self.viz.cells {
            Self::union(
                &mut b,
                c.x as f32 - 2.0,
                c.y as f32 - 2.0,
                (c.x + c.w) as f32 + 2.0,
                (c.y + c.h) as f32 + 2.0,
            );
        }
        for c in &self.viz.circles {
            let r = (c.radius + c.width / 2.0 + 2.0) as f32;
            let (x, y) = (c.x as f32, c.y as f32);
            Self::union(&mut b, x - r, y - r, x + r, y + r);
        }
        if let Some([x0, y0, x1, y1]) = self.orbit.bounds(&self.text, self.ui) {
            Self::union(&mut b, x0, y0, x1, y1);
        }
        for bu in &self.bubbles {
            Self::union(
                &mut b,
                bu.rx as f32 - 2.0,
                bu.ry as f32 - 2.0,
                (bu.rx + bu.iw as f64) as f32 + 2.0,
                (bu.ry + bu.ih as f64) as f32 + 2.0,
            );
        }
        for r in &self.ripples {
            let rad = self.ripple_radius(r) as f32 + 6.0;
            Self::union(
                &mut b,
                r.x as f32 - rad,
                r.y as f32 - rad,
                r.x as f32 + rad,
                r.y as f32 + rad,
            );
        }
        if let Some((x0, y0, x1, y1)) = self.smoke.bounds(0) {
            Self::union(&mut b, x0, y0, x1, y1);
        }
        b
    }

    fn bbox_toast(&self) -> Option<[f32; 4]> {
        let mut b = None;
        if let Some((op, dy)) = self.toast_anim() {
            if op > 0.0 {
                let (l, t, w, h) = self.toast_geometry();
                Self::union(
                    &mut b,
                    l as f32 - 2.0,
                    (t + dy) as f32 - 2.0,
                    (l + w) as f32 + 2.0,
                    (t + dy + h) as f32 + 2.0,
                );
            }
        }
        if let Some((x0, y0, x1, y1)) = self.smoke.bounds(1) {
            Self::union(&mut b, x0, y0, x1, y1);
        }
        b
    }

    fn ripple_radius(&self, r: &Ripple) -> f64 {
        let age = (r.age / RIPPLE_LIFE).clamp(0.0, 1.0);
        self.u(40.0) + age * self.u(45.0)
    }

    /// Clips a float box to the screen and returns an integer rectangle `(x, y, w, h)` in canvas coordinates.
    fn clip(&self, b: [f32; 4]) -> Option<(i32, i32, usize, usize)> {
        let (sw, sh) = (self.screen.2 as f32, self.screen.3 as f32);
        let x0 = (b[0] - 1.0).floor().max(0.0);
        let y0 = (b[1] - 1.0).floor().max(0.0);
        let x1 = (b[2] + 1.0).ceil().min(sw);
        let y1 = (b[3] + 1.0).ceil().min(sh);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some((x0 as i32, y0 as i32, (x1 - x0) as usize, (y1 - y0) as usize))
    }

    /// Renders the dirty surfaces and returns them (empty when nothing is visible).  Unchanged frames return the
    /// previous pixels without drawing (see [`Engine::frame_changed`]).
    pub fn render(&mut self) -> Frame<'_> {
        if !self.dirty {
            self.stats.frame_changed = false;
            return self.frame();
        }
        self.dirty = false;
        let t0 = Instant::now();
        let mut pixels = 0usize;
        let mut divisor = 1;
        let mut smoke_ms = 0.0;
        for sid in 0..2u8 {
            let bbox = if sid == 0 {
                self.bbox_cursor()
            } else {
                self.bbox_toast()
            };
            let rect = bbox.and_then(|b| self.clip(b));
            let Some((x, y, w, h)) = rect else {
                self.meta[usize::from(sid)].present = false;
                continue;
            };
            let n = w * h * 4;
            let mut buf = std::mem::take(&mut self.bufs[usize::from(sid)]);
            if buf.len() < n {
                buf.resize(n, 0);
            }
            buf[..n].fill(0);
            let ts = Instant::now();
            divisor = divisor.max(self.smoke.render(sid, x, y, w, h, &mut buf[..n]));
            smoke_ms += ts.elapsed().as_secs_f64() * 1000.0;
            {
                let mut cv = Canvas {
                    buf: &mut buf[..n],
                    w,
                    h,
                };
                if sid == 0 {
                    self.draw_cursor_layers(&mut cv, x, y);
                } else {
                    self.draw_toast(&mut cv, x, y);
                }
            }
            if self.cfg.bgra {
                for px in buf[..n].chunks_exact_mut(4) {
                    let v = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                    let v = (v & 0xff00_ff00) | ((v & 0xff) << 16) | ((v >> 16) & 0xff);
                    px.copy_from_slice(&v.to_le_bytes());
                }
            }
            self.bufs[usize::from(sid)] = buf;
            let m = &mut self.meta[usize::from(sid)];
            m.x = self.screen.0 + x;
            m.y = self.screen.1 + y;
            m.w = w as u32;
            m.h = h as u32;
            m.present = true;
            pixels += w * h;
        }
        self.stats.frame_changed = true;
        self.stats.pixels = pixels;
        self.stats.smoke_divisor = divisor;
        self.stats.smoke_ms = smoke_ms;
        self.stats.render_ms = t0.elapsed().as_secs_f64() * 1000.0;
        self.stats.surfaces = self.meta.iter().filter(|m| m.present).count();
        self.frame()
    }

    fn frame(&self) -> Frame<'_> {
        let empty = Surface {
            id: 0,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            pixels: &[],
        };
        let mut items = [empty, empty];
        let mut len = 0;
        for sid in 0..2usize {
            let m = &self.meta[sid];
            if m.present {
                let n = m.w as usize * m.h as usize * 4;
                items[len] = Surface {
                    id: sid as u8,
                    x: m.x,
                    y: m.y,
                    width: m.w,
                    height: m.h,
                    pixels: &self.bufs[sid][..n],
                };
                len += 1;
            }
        }
        Frame::new(items, len)
    }

    fn draw_cursor_layers(&mut self, cv: &mut Canvas, ox: i32, oy: i32) {
        let (fx, fy) = (ox as f64, oy as f64);
        let ui = self.ui as f32;

        // click ripples come right after the smoke
        let ring_rgb = rgb_of(&self.current_color, [0, 0xFF, 0xAA]);
        for i in 0..self.ripples.len() {
            let r = self.ripples[i];
            let age = (r.age / RIPPLE_LIFE).clamp(0.0, 1.0);
            let lw = (2.5 * (1.0 - age)).max(1.0) as f32;
            cv.ring(
                (r.x - fx) as f32,
                (r.y - fy) as f32,
                self.ripple_radius(&r) as f32,
                lw,
                ring_rgb,
                (1.0 - age) as f32,
            );
        }

        // ring: all outlines first, then all fills
        if self.visible && !self.nodes.is_empty() {
            let px = self.ring_px();
            let outline = Some((ui, OUTLINE_RGB));
            for pass in [Parts::Outline, Parts::Fill] {
                for n in &self.nodes {
                    self.text.draw_centered(
                        cv,
                        n.ch,
                        px,
                        (n.rx - fx) as f32,
                        (n.ry - fy) as f32,
                        ring_rgb,
                        outline,
                        pass,
                    );
                }
            }
        }

        if self.horizontal.visible && !self.hnodes.is_empty() {
            let px = self.horizontal_px();
            let rgb = rgb_of(&self.horizontal.color, [255, 255, 255]);
            let outline = Some((ui, OUTLINE_RGB));
            for pass in [Parts::Outline, Parts::Fill] {
                for n in &self.hnodes {
                    self.text.draw_centered(
                        cv,
                        n.ch,
                        px,
                        (n.rx - fx) as f32,
                        (n.ry - fy) as f32,
                        rgb,
                        outline,
                        pass,
                    );
                }
            }
        }

        if self.pixel.visible {
            let size = self.pixel_size() as i32;
            let border = (ui.round() as i32).max(1).min(size / 3);
            for n in &self.pnodes {
                let x = (n.rx - fx).round() as i32 - size / 2;
                let y = (n.ry - fy).round() as i32 - size / 2;
                cv.fill_rect(x, y, x + size, y + size, [0x10, 0x10, 0x10], 1.0);
                cv.fill_rect(
                    x + border,
                    y + border,
                    x + size - border,
                    y + size - border,
                    n.rgb,
                    1.0,
                );
            }
        }

        // strokes of one circle follow each other and are drawn in one pass
        for same in self
            .viz
            .circles
            .chunk_by(|a, b| (a.x, a.y, a.radius) == (b.x, b.y, b.radius))
        {
            let mut strokes = [(0.0f32, [0u8; 3], 0.0f32); 3];
            let count = same.len().min(strokes.len());
            for (stroke, c) in strokes.iter_mut().zip(same) {
                *stroke = (c.width as f32, c.rgb, c.alpha);
            }
            let c = &same[0];
            cv.halo(
                (c.x - fx) as f32,
                (c.y - fy) as f32,
                c.radius as f32,
                &strokes[..count],
            );
        }

        let edge = (ui.round() as i32).max(1);
        for c in &self.viz.cells {
            let x = (c.x - fx).round() as i32;
            let y = (c.y - fy).round() as i32;
            let (w, h) = (c.w.round().max(1.0) as i32, c.h.round().max(1.0) as i32);
            if c.solid {
                // A darker rim keeps the blocks readable on light windows; a bright top edge makes them shine.
                let border = edge.min(w / 5);
                cv.fill_rect(x, y, x + w, y + h, c.rgb.map(|v| v / 3), c.alpha);
                cv.fill_rect(
                    x + border,
                    y + border,
                    x + w - border,
                    y + h - border,
                    c.rgb,
                    c.alpha,
                );
                cv.fill_rect(
                    x + border,
                    y + border,
                    x + w - border,
                    y + border + edge,
                    [255, 255, 255],
                    0.35,
                );
            } else {
                cv.fill_rect(x, y, x + w, y + h, c.rgb, c.alpha);
            }
        }

        self.orbit.draw(cv, &mut self.text, fx, fy, self.ui);

        for b in &self.bubbles {
            cv.blit(
                &b.img,
                b.iw,
                b.ih,
                (b.rx - fx).round() as i32,
                (b.ry - fy).round() as i32,
                b.opacity(),
            );
        }
    }

    fn draw_toast(&mut self, cv: &mut Canvas, ox: i32, oy: i32) {
        let Some((op, dy)) = self.toast_anim() else {
            return;
        };
        let (l, t, _, _) = self.toast_geometry();
        if let Some(ts) = &self.toast {
            cv.blit(
                &ts.img,
                ts.iw,
                ts.ih,
                l.round() as i32 - ox,
                (t + dy).round() as i32 - oy,
                op,
            );
        }
    }
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    let k = 0.552_284_8 * r;
    let mut pb = tiny_skia::PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

#[cfg(test)]
mod motion_tests {
    use super::*;
    use crate::Rect;
    use rr_core::visual::{
        normalize_horizontal_payload, normalize_icons_payload, normalize_visualizer_payload,
    };
    use serde_json::json;

    const SCREEN: Rect = Rect {
        x: 0,
        y: 0,
        w: 3000,
        h: 1200,
    };

    fn input(x: f64, dt: f64) -> Input {
        Input {
            cursor: (x as f32, 600.0),
            screen: SCREEN,
            dt: dt as f32,
            ..Default::default()
        }
    }

    /// Average drawn position of the ring: its centre, whatever the spin.
    fn ring_centre(e: &Engine) -> f64 {
        e.nodes.iter().map(|n| n.rx).sum::<f64>() / e.nodes.len() as f64
    }

    /// The stutter: frames never arrive exactly 1/60 s apart, so a frame used to get no physics step (the ring
    /// stood still) or two (it jumped).
    #[test]
    fn even_cursor_motion_stays_even_when_frame_times_jitter() {
        for rate in [60.0, 144.0] {
            let mut e = Engine::new(EngineConfig::default());
            let speed = 600.0; // pixels a second
            let (mut time, mut before) = (0.0, None);
            for i in 0..400 {
                let dt = 1.0 / rate + [0.0008, -0.0008, 0.0003, -0.0003][i % 4];
                time += dt;
                e.step(&input(100.0 + speed * time, dt));
                if i < 150 {
                    continue; // let the springs settle
                }
                let centre = ring_centre(&e);
                if let Some(before) = before {
                    let moved: f64 = centre - before;
                    assert!(
                        (moved - speed * dt).abs() < 0.25 * speed / rate,
                        "at {rate} Hz a frame moved {moved:.2} px instead of {:.2}",
                        speed * dt
                    );
                }
                before = Some(centre);
            }
        }
    }

    /// Add-ons post their state again and again; that must not move anything by itself.
    #[test]
    fn posting_the_same_text_again_does_not_make_it_jump() {
        let mut e = Engine::new(EngineConfig::default());
        let state = normalize_horizontal_payload(
            &json!({"text": "HELLO", "visible": true}),
            &HorizontalState::default(),
        )
        .unwrap();
        e.step(&input(500.0, 1.0 / 60.0));
        e.apply(Command::Horizontal(state.clone()));
        for i in 0..30 {
            e.step(&input(500.0 + 25.0 * f64::from(i), 1.0 / 60.0)); // trailing behind the cursor
        }
        let before: Vec<f64> = e.hnodes.iter().map(|n| n.x).collect();
        assert!(!before.is_empty());
        e.apply(Command::Horizontal(state));
        let after: Vec<f64> = e.hnodes.iter().map(|n| n.x).collect();
        assert_eq!(before, after);
    }

    #[test]
    fn addon_badges_show_up_and_vanish_when_the_addon_stops_posting() {
        let mut e = Engine::new(EngineConfig::default());
        e.step(&input(500.0, 1.0 / 60.0));
        let state = normalize_icons_payload(&json!({"items": [
            {"id": "a", "name": "Alpha", "kind": "clock", "color": "#F5B544"},
            {"id": "b", "kind": "chat"},
        ]}))
        .unwrap();
        e.apply(Command::Icons(state));
        e.step(&input(500.0, 1.0 / 60.0));
        assert!(e.orbit.visible());
        for _ in 0..(8.0 * 60.0) as usize {
            e.step(&input(500.0, 1.0 / 60.0));
        }
        assert!(!e.orbit.visible());
    }

    #[test]
    fn the_rings_style_draws_circles_instead_of_bars() {
        let frame = |style: &str| {
            let mut e = Engine::new(EngineConfig::default());
            e.step(&input(500.0, 1.0 / 60.0));
            let state = normalize_visualizer_payload(
                &json!({"levels": [0.9, 0.7, 0.5, 0.4, 0.3, 0.2, 0.2, 0.1], "visible": true, "style": style}),
                None,
            )
            .unwrap();
            e.set_visualizer(&state);
            for _ in 0..10 {
                e.step(&input(500.0, 1.0 / 60.0));
            }
            (e.viz.circles.len(), e.viz.cells.iter().any(|c| c.solid))
        };
        assert_eq!(frame("bars"), (0, true));
        let (circles, bars) = frame("rings");
        assert!(circles > 0 && !bars);
        let (circles, bars) = frame("both");
        assert!(circles > 0 && bars);
    }

    #[test]
    fn badges_move_outside_the_circles() {
        let mut e = Engine::new(EngineConfig::default());
        let badges = normalize_icons_payload(&json!({"items": [{"id": "a"}]})).unwrap();
        let circles = normalize_visualizer_payload(
            &json!({"levels": [0.5, 0.5], "style": "rings", "visible": true}),
            None,
        )
        .unwrap();
        e.step(&input(500.0, 1.0 / 60.0));
        e.apply(Command::Icons(badges.clone()));
        let distance = |e: &mut Engine| {
            for _ in 0..90 {
                e.set_visualizer(&circles);
                e.step(&input(500.0, 1.0 / 60.0));
            }
            let (x, y) = e.orbit.first_badge().unwrap();
            ((x - 500.0).powi(2) + (y - 600.0).powi(2)).sqrt()
        };
        assert!(distance(&mut e) > 125.0 + badges.icon_size as f64);
    }
}
