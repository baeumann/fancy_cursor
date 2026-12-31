//! Worst-case frame cost: full toast burst + 480 puffs + ring + horizontal text + chat + visualizer.
//! `cargo run --release -p rr-render --example bench`

use rr_core::chat::ChatMessage;
use rr_core::toast::Toast;
use rr_core::visual::{HorizontalState, PixelMapState, RingUpdate, VisualizerState};
use rr_core::Command;
use rr_render::smoke::BurstBox;
use rr_render::{Engine, EngineConfig, Input, Rect};
use std::time::{Duration, Instant};

fn main() {
    println!("== worst case: toast + 480 puffs + ring + text + sprite + chat + visualizer");
    case(true, true);
    println!("== typical: one toast burst (170 puffs) + ring");
    case(false, false);
    idle();
}

fn case(extra_puffs: bool, layers: bool) {
    let screen = Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    };
    let cursor = (900.0f32, 560.0f32);
    let mut e = Engine::new(EngineConfig {
        ui_scale: 1.0,
        seed: 12345,
        bgra: true,
    });
    let mut input = Input {
        cursor,
        screen,
        dt: 1.0 / 60.0,
        ..Default::default()
    };
    e.step(&input);
    e.apply(Command::Update(RingUpdate {
        text: Some("RUBBER RING FOLLOWER * ".into()),
        ..Default::default()
    }));
    if layers {
        e.apply(Command::Horizontal(HorizontalState {
            text: "HORIZONTAL TEXT LINE".into(),
            visible: true,
            ..Default::default()
        }));
        e.apply(Command::PixelMap(PixelMapState {
            visible: true,
            ..Default::default()
        }));
        e.set_visualizer(&VisualizerState {
            levels: (0..24)
                .map(|i| 0.2 + 0.7 * ((i as f64 * 0.5).sin().abs()))
                .collect(),
            visible: true,
            ..Default::default()
        });
        let now = Instant::now();
        let msgs: Vec<ChatMessage> = (0..7)
        .map(|i| ChatMessage {
            id: format!("m{i}"),
            username: format!("viewer{i}"),
            message: "a fairly long chat message that wraps around onto more than one line of the bubble".into(),
            color: "#55B9FF".into(),
            badges: vec!["MOD".into()],
            duration: 120.0,
            received_at: now,
            expires_at: now + Duration::from_secs(120),
        })
        .collect();
        e.set_chat(&msgs);
    }
    for _ in 0..30 {
        e.step(&input);
    }
    let _ = e.render();
    e.apply(Command::Alert(Toast {
        title: "Benchmark reminder".into(),
        label: "REMINDER".into(),
        time: "12:00".into(),
        sound: "none".into(),
        duration: 60.0,
        color: "#00FFAA".into(),
    }));
    let boxes = [BurstBox {
        cx: 700.0,
        cy: 560.0,
        hw: 300.0,
        hh: 120.0,
    }];
    // 480 puffs in the cursor group, then the toast burst (group 1) is already running
    if extra_puffs {
        e.smoke_mut().burst(&boxes, 480.0, 0xFFFFFF, 1.0, 0.5, 0);
    }

    let (mut worst, mut total, mut frames) = (0.0f64, 0.0f64, 0);
    let mut worst_step = 0.0f64;
    for i in 0..170 {
        input.time += 1.0 / 60.0;
        input.cursor.0 = 900.0 + (i as f32 * 0.07).sin() * 120.0;
        let t = Instant::now();
        e.step(&input);
        let s = t.elapsed().as_secs_f64() * 1000.0;
        let frame = e.render();
        let n = frame.len();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        if i >= 15 {
            total += ms;
            frames += 1;
            worst = worst.max(ms);
            worst_step = worst_step.max(s);
        }
        if i % 30 == 0 {
            let st = e.stats();
            let lm = e.smoke_mut().last_ms;
            println!("frame {i:3}: {ms:6.2} ms (step {s:5.2}) surfaces {n} puffs {:3} px {:8} lod {} smoke {:.2} ms (blit {:.2} up {:.2})", st.particles, st.pixels, st.smoke_divisor, st.smoke_ms, lm.0, lm.1);
        }
    }
    println!(
        "mean {:.2} ms/frame, worst {:.2} ms (step part worst {:.2} ms) over {frames} frames",
        total / f64::from(frames),
        worst,
        worst_step
    );
}

fn idle() {
    let input = Input::default();
    let mut idle = Engine::new(EngineConfig::default());
    idle.apply(Command::Update(RingUpdate {
        visible: Some(false),
        ..Default::default()
    }));
    idle.step(&input);
    let t = Instant::now();
    for _ in 0..10_000 {
        idle.step(&input);
        let _ = idle.render();
    }
    println!(
        "idle step+render: {:.3} us/frame",
        t.elapsed().as_secs_f64() * 1e6 / 10_000.0
    );
}
