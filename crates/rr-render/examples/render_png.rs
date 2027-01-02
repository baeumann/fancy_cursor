//! Writes PNG contact sheets of the smoke and the overlay layers over a dark checkerboard.
//! `cargo run --release -p rr-render --example render_png [out_dir]` (default target/shots).

use rr_core::chat::ChatMessage;
use rr_core::toast::Toast;
use rr_core::visual::{HorizontalState, PixelMapState, RingUpdate, VisualizerState};
use rr_core::Command;
use rr_render::{Engine, EngineConfig, Input, Rect};
use std::time::{Duration, Instant};

const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    w: 1920,
    h: 1080,
};

struct Sheet {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Sheet {
    fn new(w: usize, h: usize) -> Sheet {
        Sheet {
            w,
            h,
            px: vec![0; w * h * 3],
        }
    }

    /// Composites the engine frame (cropped to `crop` = x, y, w, h in desktop coordinates) over a checkerboard
    /// into the cell at (cx, cy); `shrink` halves the size when 2.
    fn paste(
        &mut self,
        e: &mut Engine,
        crop: (i32, i32, usize, usize),
        cx: usize,
        cy: usize,
        shrink: usize,
    ) {
        let frame = e.render();
        let (cw, ch) = (crop.2 / shrink, crop.3 / shrink);
        for y in 0..ch {
            for x in 0..cw {
                let (dx, dy) = (x * shrink, y * shrink);
                let mut acc = [0f32; 4];
                for sy in 0..shrink {
                    for sx in 0..shrink {
                        let (gx, gy) = (crop.0 + (dx + sx) as i32, crop.1 + (dy + sy) as i32);
                        let mut p = [0f32; 4];
                        for s in frame.iter() {
                            let (lx, ly) = (gx - s.x, gy - s.y);
                            if lx < 0 || ly < 0 || lx >= s.width as i32 || ly >= s.height as i32 {
                                continue;
                            }
                            let i = (ly as usize * s.width as usize + lx as usize) * 4;
                            let src = &s.pixels[i..i + 4];
                            let inv = 1.0 - f32::from(src[3]) / 255.0;
                            for (k, v) in p.iter_mut().enumerate() {
                                *v = f32::from(src[k]) + *v * inv;
                            }
                        }
                        for (a, v) in acc.iter_mut().zip(p) {
                            *a += v;
                        }
                    }
                }
                let n = (shrink * shrink) as f32;
                let check = if ((x / 16) + (y / 16)) % 2 == 0 {
                    38.0
                } else {
                    52.0
                };
                let a = acc[3] / n / 255.0;
                let o = ((cy + y) * self.w + cx + x) * 3;
                for (k, v) in acc.iter().take(3).enumerate() {
                    self.px[o + k] = (v / n + check * (1.0 - a)).clamp(0.0, 255.0) as u8;
                }
            }
        }
    }

    fn save(&self, path: &str) {
        let file = std::fs::File::create(path).expect("create png");
        let mut enc =
            png::Encoder::new(std::io::BufWriter::new(file), self.w as u32, self.h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()
            .expect("header")
            .write_image_data(&self.px)
            .expect("data");
        println!("wrote {path}");
    }
}

fn input(cursor: (f32, f32), t: f64) -> Input {
    Input {
        cursor,
        screen: SCREEN,
        dt: 1.0 / 60.0,
        time: t,
        ..Default::default()
    }
}

fn run(e: &mut Engine, cursor: (f32, f32), seconds: f64, t: &mut f64) {
    for _ in 0..(seconds * 60.0).round() as usize {
        *t += 1.0 / 60.0;
        e.step(&input(cursor, *t));
    }
}

fn engine(ui: f64) -> Engine {
    let mut e = Engine::new(EngineConfig {
        ui_scale: ui,
        seed: 12345,
        bgra: false,
    });
    e.apply(Command::Update(RingUpdate {
        visible: Some(false),
        ..Default::default()
    }));
    e
}

fn toast(title: &str, color: &str) -> Toast {
    Toast {
        title: title.into(),
        label: "REMINDER".into(),
        time: "14:32".into(),
        sound: "none".into(),
        duration: 30.0,
        color: color.into(),
    }
}

fn msg(user: &str, text: &str, color: &str) -> ChatMessage {
    let now = Instant::now();
    ChatMessage {
        id: format!("{user}{text}"),
        username: user.into(),
        message: text.into(),
        color: color.into(),
        badges: vec!["MOD".into(), "SUB".into()],
        duration: 60.0,
        received_at: now,
        expires_at: now + Duration::from_secs(60),
    }
}

fn main() {
    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "target/shots".into());
    std::fs::create_dir_all(&out).expect("mkdir");
    let cursor = (900.0f32, 560.0f32);

    // ---- toast burst, the six reference times at full size, then 0.1..2.8 s at half size
    let crop = (1190, 0, 730, 400);
    let mut sheet = Sheet::new(crop.2 * 3, crop.3 * 2);
    let mut small = Sheet::new(crop.2 / 2 * 7, crop.3 / 2 * 4);
    let mut e = engine(1.0);
    let mut t = 0.0;
    run(&mut e, cursor, 0.1, &mut t);
    e.apply(Command::Alert(toast(
        "Stand up and stretch for five minutes",
        "#00FFAA",
    )));
    let mut time = 0.0;
    let refs = [0.25, 0.5, 0.8, 1.2, 1.6, 2.0];
    for k in 1..=28 {
        let target = f64::from(k) * 0.1;
        run(&mut e, cursor, target - time, &mut t);
        time = target;
        let i = k as usize - 1;
        small.paste(&mut e, crop, (i % 7) * crop.2 / 2, (i / 7) * crop.3 / 2, 2);
        if let Some(r) = refs.iter().position(|r| (r - target).abs() < 0.051) {
            sheet.paste(&mut e, crop, (r % 3) * crop.2, (r / 3) * crop.3, 1);
        }
    }
    sheet.save(&format!("{out}/toast_ref_times.png"));
    small.save(&format!("{out}/toast_burst_0.1-2.8.png"));

    // ---- the reference scenes of docs/SMOKE.md section 7 (seed 12345, u = 1), smoke only
    for (name, boxes, n, accent, perimeter, crop) in [
        (
            "ref_card",
            vec![rr_render::smoke::BurstBox {
                cx: 560.0,
                cy: 260.0,
                hw: 195.0,
                hh: 56.0,
            }],
            170.0,
            0x00FFAA,
            0.75,
            (280, 80, 560, 360),
        ),
        (
            "ref_text",
            (0..14)
                .map(|k| rr_render::smoke::BurstBox {
                    cx: 150.0 + 13.0 * k as f32,
                    cy: 300.0,
                    hw: 5.0,
                    hh: 8.0,
                })
                .collect(),
            70.0,
            0xFFFFFF,
            0.0,
            (50, 130, 400, 340),
        ),
    ] {
        let mut sheet = Sheet::new(crop.2 * 3, crop.3 * 2);
        let mut e = engine(1.0);
        let mut t = 0.0;
        run(&mut e, cursor, 0.05, &mut t);
        e.smoke_mut().seed(12345);
        e.smoke_mut().burst(&boxes, n, accent, 1.0, perimeter, 0);
        let mut time = 0.0;
        for (i, target) in refs.iter().enumerate() {
            run(&mut e, cursor, target - time, &mut t);
            time = *target;
            sheet.paste(&mut e, crop, (i % 3) * crop.2, (i / 3) * crop.3, 1);
        }
        sheet.save(&format!("{out}/{name}.png"));
    }

    // ---- text burst: a 14 glyph horizontal line
    let crop = (180, 440, 640, 260);
    let mut sheet = Sheet::new(crop.2 * 3, crop.3 * 2);
    let mut e = engine(1.0);
    let mut t = 0.0;
    let c = (500.0, 500.0);
    run(&mut e, c, 0.2, &mut t);
    e.apply(Command::Horizontal(HorizontalState {
        text: "RUBBER RING OK".into(),
        color: "#FFFFFF".into(),
        visible: true,
        offset_x: 0,
        offset_y: 0,
    }));
    let mut time = 0.0;
    for (i, target) in refs.iter().enumerate() {
        run(&mut e, c, target - time, &mut t);
        time = *target;
        sheet.paste(&mut e, crop, (i % 3) * crop.2, (i / 3) * crop.3, 1);
    }
    sheet.save(&format!("{out}/text_burst.png"));

    // ---- the visualizer with a kick drum
    {
        let crop = (940, 500, 300, 260);
        let mut sheet = Sheet::new(crop.2 * 4, crop.3 * 2);
        let mut e = engine(1.0);
        let mut t = 0.0;
        let c = (900.0, 560.0);
        e.apply(Command::Update(RingUpdate {
            visible: Some(true),
            text: Some("RUBBER RING * ".into()),
            color: Some("#00FFAA".into()),
        }));
        run(&mut e, c, 0.2, &mut t);
        for frame in 0..75 {
            let time = frame as f64 / 30.0;
            let kick = (1.0 - (time * 2.0).fract() * 2.5).max(0.0);
            e.set_visualizer(&VisualizerState {
                levels: (0..24)
                    .map(|i| {
                        let x = f64::from(i);
                        let low = if i < 6 { kick * 0.9 } else { 0.0 };
                        (low + 0.45 * (x * 0.55 + time * 5.0).sin().abs() * (1.0 - x / 40.0))
                            .min(1.0)
                    })
                    .collect(),
                visible: true,
                ..Default::default()
            });
            run(&mut e, c, 1.0 / 30.0, &mut t);
            if frame >= 19 && (frame - 19) % 7 == 0 && (frame - 19) / 7 < 8 {
                let i = (frame - 19) / 7;
                sheet.paste(&mut e, crop, (i % 4) * crop.2, (i / 4) * crop.3, 1);
            }
        }
        sheet.save(&format!("{out}/visualizer.png"));
    }

    // ---- ring + chat + visualizer + pixel sprite, settled and then bursting
    let crop = (350, 280, 900, 560);
    let mut sheet = Sheet::new(crop.2 * 2, crop.3 * 2);
    let mut e = engine(1.0);
    let mut t = 0.0;
    let c = (900.0, 560.0);
    e.apply(Command::Update(RingUpdate {
        visible: Some(true),
        text: Some("RUBBER RING FOLLOWER * ".into()),
        color: Some("#00FFAA".into()),
    }));
    run(&mut e, c, 0.3, &mut t);
    e.apply(Command::PixelMap(PixelMapState {
        visible: true,
        ..Default::default()
    }));
    e.set_visualizer(&VisualizerState {
        levels: (0..16)
            .map(|i| 0.15 + 0.8 * ((i as f64 * 0.7).sin().abs()))
            .collect(),
        visible: true,
        ..Default::default()
    });
    e.set_chat(&[
        msg(
            "alice",
            "hello there, this is a rather long chat message that has to wrap onto a second line",
            "#55B9FF",
        ),
        msg("bob", "short one", "#FFB86B"),
        msg("carol", "pog", "#E5A4FF"),
    ]);
    for (i, secs) in [0.25, 0.6, 1.2, 3.0].iter().enumerate() {
        let dt = secs
            - if i == 0 {
                0.0
            } else {
                [0.25, 0.6, 1.2, 3.0][i - 1]
            };
        run(&mut e, c, dt, &mut t);
        sheet.paste(&mut e, crop, (i % 2) * crop.2, (i / 2) * crop.3, 1);
    }
    sheet.save(&format!("{out}/ring_chat_visualizer.png"));

    // ---- pixel sprite burst
    let crop = (800, 440, 500, 260);
    let mut sheet = Sheet::new(crop.2 * 3, crop.3 * 2);
    let mut e = engine(1.0);
    let mut t = 0.0;
    run(&mut e, c, 0.2, &mut t);
    e.apply(Command::PixelMap(PixelMapState {
        visible: true,
        ..Default::default()
    }));
    let mut time = 0.0;
    for (i, target) in refs.iter().enumerate() {
        run(&mut e, c, target - time, &mut t);
        time = *target;
        sheet.paste(&mut e, crop, (i % 3) * crop.2, (i / 3) * crop.3, 1);
    }
    sheet.save(&format!("{out}/pixel_sprite_burst.png"));

    // ---- ui scale 2 toast (settled card) for text legibility
    let crop = (1000, 0, 920, 300);
    let mut sheet = Sheet::new(crop.2, crop.3 * 2);
    let mut e = engine(2.0);
    let mut t = 0.0;
    run(&mut e, c, 0.1, &mut t);
    e.apply(Command::Alert(toast("Standup in 5 minutes", "#FF4BC8")));
    run(&mut e, c, 3.5, &mut t);
    sheet.paste(&mut e, crop, 0, 0, 1);
    e.apply(Command::Alert(toast(
        "A very long reminder title that needs to wrap over several lines to be readable",
        "#37BFFF",
    )));
    run(&mut e, c, 3.5, &mut t);
    sheet.paste(&mut e, crop, 0, crop.3, 1);
    sheet.save(&format!("{out}/toast_scale2.png"));
}
