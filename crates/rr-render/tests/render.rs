//! Headless integration tests of the engine: lifecycle, determinism, invariants, robustness.

use rr_core::chat::ChatMessage;
use rr_core::toast::Toast;
use rr_core::visual::{HorizontalState, PixelMapState, RingUpdate, VisualizerState};
use rr_core::Command;
use rr_render::{Buttons, Engine, EngineConfig, Input, Rect};
use std::time::{Duration, Instant};

const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    w: 1920,
    h: 1080,
};

fn input(cursor: (f32, f32)) -> Input {
    Input {
        cursor,
        screen: SCREEN,
        dt: 1.0 / 60.0,
        ..Default::default()
    }
}

fn engine(cfg: EngineConfig) -> Engine {
    let mut e = Engine::new(cfg);
    e.apply(Command::Update(RingUpdate {
        visible: Some(false),
        ..Default::default()
    }));
    e.step(&input((900.0, 560.0))); // primes the trigger state
    e
}

fn cfg(seed: u64) -> EngineConfig {
    EngineConfig {
        ui_scale: 1.0,
        seed,
        bgra: false,
    }
}

fn run(e: &mut Engine, seconds: f64) {
    for _ in 0..(seconds * 60.0).round() as usize {
        e.step(&input((900.0, 560.0)));
    }
}

fn toast(duration: f64) -> Toast {
    Toast {
        title: "Stand up".into(),
        label: "REMINDER".into(),
        time: "12:00".into(),
        sound: "none".into(),
        duration,
        color: "#00FFAA".into(),
    }
}

fn msg(id: &str, text: &str, seconds: f64) -> ChatMessage {
    let now = Instant::now();
    ChatMessage {
        id: id.into(),
        username: "alice".into(),
        message: text.into(),
        color: "#55B9FF".into(),
        badges: vec!["MOD".into()],
        duration: seconds,
        received_at: now,
        expires_at: now + Duration::from_secs_f64(seconds),
    }
}

fn all_pixels(e: &mut Engine) -> Vec<(u8, i32, i32, u32, u32, Vec<u8>)> {
    e.render()
        .iter()
        .map(|s| (s.id, s.x, s.y, s.width, s.height, s.pixels.to_vec()))
        .collect()
}

fn busy_scene(e: &mut Engine) {
    e.apply(Command::Update(RingUpdate {
        visible: Some(true),
        text: Some("HELLO RING ".into()),
        color: Some("#FFAA00".into()),
    }));
    e.apply(Command::Horizontal(HorizontalState {
        text: "horizontal".into(),
        visible: true,
        ..Default::default()
    }));
    e.apply(Command::PixelMap(PixelMapState {
        visible: true,
        ..Default::default()
    }));
    e.set_visualizer(&VisualizerState {
        levels: vec![0.2, 0.9, 0.5, 0.7],
        visible: true,
        ..Default::default()
    });
    e.set_chat(&[
        msg("a", "hello chat", 30.0),
        msg("b", "second message that wraps a little bit around", 30.0),
    ]);
    e.apply(Command::Alert(toast(5.0)));
}

#[test]
fn idle_engine_renders_nothing_and_skips_work() {
    let mut e = engine(cfg(1));
    run(&mut e, 0.5);
    assert!(e.render().is_empty());
    assert!(!e.stats().frame_changed || e.render().is_empty());
    let _ = e.render();
    assert!(!e.frame_changed(), "an idle frame must not be redrawn");
    assert_eq!(e.stats().particles, 0);
}

#[test]
fn same_seed_same_pixels_different_seed_differs() {
    let frames = |seed: u64| {
        let mut e = engine(cfg(seed));
        busy_scene(&mut e);
        let mut out = Vec::new();
        for _ in 0..12 {
            run(&mut e, 0.1);
            out.push(all_pixels(&mut e));
        }
        out
    };
    // chat messages carry wall-clock deadlines, which only matter for expiry: all scenes stay far from it
    assert_eq!(frames(42), frames(42));
    assert_ne!(frames(42), frames(43));
}

#[test]
fn premultiplied_invariant_and_bgra_equals_rgba() {
    let mut rgba = engine(cfg(5));
    let mut bgra = engine(EngineConfig {
        bgra: true,
        ..cfg(5)
    });
    busy_scene(&mut rgba);
    busy_scene(&mut bgra);
    for _ in 0..10 {
        run(&mut rgba, 0.12);
        run(&mut bgra, 0.12);
        let (a, b) = (all_pixels(&mut rgba), all_pixels(&mut bgra));
        assert_eq!(a.len(), b.len());
        assert!(!a.is_empty());
        for (sa, sb) in a.iter().zip(&b) {
            assert_eq!(
                (sa.0, sa.1, sa.2, sa.3, sa.4),
                (sb.0, sb.1, sb.2, sb.3, sb.4)
            );
            assert_eq!(sa.5.len(), sa.3 as usize * sa.4 as usize * 4);
            let mut lit = 0;
            for (p, q) in sa.5.chunks_exact(4).zip(sb.5.chunks_exact(4)) {
                assert!(
                    p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3],
                    "not premultiplied: {p:?}"
                );
                assert_eq!([p[0], p[1], p[2], p[3]], [q[2], q[1], q[0], q[3]]);
                lit += usize::from(p[3] > 0);
            }
            assert!(lit > 0, "surface {} is completely transparent", sa.0);
        }
    }
}

#[test]
fn surfaces_are_tight_inside_the_screen_and_contain_the_content() {
    let mut e = engine(cfg(9));
    busy_scene(&mut e);
    run(&mut e, 0.8);
    let layers = e.obs_layers();
    let frame = e.render();
    assert_eq!(frame.len(), 2);
    for s in frame.iter() {
        assert!(s.x >= 0 && s.y >= 0);
        assert!(s.x as u32 + s.width <= SCREEN.w && s.y as u32 + s.height <= SCREEN.h);
        // content reaches (almost) every edge: the box is tight, margin included
        let w = s.width as usize;
        let rows: Vec<usize> = (0..s.height as usize)
            .filter(|&y| {
                s.pixels[y * w * 4..(y + 1) * w * 4]
                    .chunks_exact(4)
                    .any(|p| p[3] > 0)
            })
            .collect();
        let (first, last) = (*rows.first().unwrap(), *rows.last().unwrap());
        assert!(
            first < 60 && s.height as usize - 1 - last < 60,
            "surface {} rows {first}..{last} of {}",
            s.id,
            s.height
        );
    }
    // the ring glyph positions published for OBS lie inside surface 0
    let s0 = frame.iter().find(|s| s.id == 0).unwrap();
    for n in layers["ring"]["nodes"].as_array().unwrap() {
        let (x, y) = (
            900.0 + n["x"].as_f64().unwrap(),
            560.0 + n["y"].as_f64().unwrap(),
        );
        assert!(
            x >= f64::from(s0.x) && x < f64::from(s0.x) + f64::from(s0.width),
            "ring node outside surface"
        );
        assert!(y >= f64::from(s0.y) && y < f64::from(s0.y) + f64::from(s0.height));
    }
}

#[test]
fn toast_lifecycle_card_then_smoke_then_nothing() {
    let mut e = engine(cfg(3));
    e.apply(Command::Alert(toast(1.0)));
    run(&mut e, 0.5);
    assert!(e.obs_layers()["toast"].is_object());
    let frame = e.render();
    let card = frame.iter().find(|s| s.id == 1).expect("toast surface");
    assert!(card.width >= 390 && card.height >= 112);
    run(&mut e, 1.2); // card expired (1.0 s), puffs still dissolving
    assert!(e.obs_layers()["toast"].is_null());
    assert!(e.stats().particles > 0 || e.render().is_empty());
    run(&mut e, 2.0);
    assert_eq!(e.stats().particles, 0);
    assert!(e.render().is_empty());
}

#[test]
fn toast_burst_is_170_puffs_and_follows_density() {
    let mut e = engine(cfg(3));
    e.apply(Command::Alert(toast(5.0)));
    assert_eq!(e.stats().particles, 170);
    e.set_particle_density(0.0);
    let before = e.stats().particles;
    e.apply(Command::Alert(toast(5.0)));
    assert_eq!(e.stats().particles, before);
    let mut half = engine(cfg(3));
    half.set_particle_density(0.5);
    half.apply(Command::Alert(toast(5.0)));
    assert_eq!(half.stats().particles, 85);
}

#[test]
fn pool_never_exceeds_480_puffs() {
    let mut e = engine(cfg(3));
    for _ in 0..6 {
        e.apply(Command::Alert(toast(5.0)));
    }
    assert_eq!(e.stats().particles, 480);
    run(&mut e, 0.5);
    assert!(e.stats().particles <= 480);
}

#[test]
fn smoke_triggers_fire_on_the_documented_events() {
    // ring text change (not on the first state, not on colour-only changes)
    let mut e = Engine::new(cfg(1));
    e.step(&input((900.0, 560.0)));
    assert_eq!(e.stats().particles, 0, "start-up content must not trigger");
    e.apply(Command::Update(RingUpdate {
        color: Some("#FF0000".into()),
        ..Default::default()
    }));
    e.step(&input((900.0, 560.0)));
    assert_eq!(e.stats().particles, 0, "a colour change is not a trigger");
    e.apply(Command::Update(RingUpdate {
        text: Some("NEW TEXT".into()),
        ..Default::default()
    }));
    e.step(&input((900.0, 560.0)));
    assert_eq!(e.stats().particles, 60);

    // horizontal text: clamp(glyphs * 5, 60, 150)
    let mut e = engine(cfg(1));
    e.apply(Command::Horizontal(HorizontalState {
        text: "0123456789ABCDEFGHIJ".into(),
        visible: true,
        ..Default::default()
    }));
    e.step(&input((900.0, 560.0)));
    assert_eq!(e.stats().particles, 100);

    // pixel sprite: clamp(pixels * 3, 60, 160)
    let mut e = engine(cfg(1));
    e.apply(Command::PixelMap(PixelMapState {
        visible: true,
        ..Default::default()
    }));
    e.step(&input((900.0, 560.0)));
    assert_eq!(e.stats().particles, (e.stats().objects * 3).clamp(60, 160));

    // chat bubble: 90 per new bubble, once
    let mut e = engine(cfg(1));
    e.set_chat(&[msg("a", "hi", 30.0)]);
    e.step(&input((900.0, 560.0)));
    assert_eq!(e.stats().particles, 90);
    e.set_chat(&[msg("a", "hi", 30.0)]);
    e.step(&input((900.0, 560.0)));
    assert_eq!(
        e.stats().particles,
        90,
        "an existing bubble must not burst again"
    );
    e.set_chat(&[msg("a", "hi", 30.0), msg("b", "there", 30.0)]);
    e.step(&input((900.0, 560.0)));
    assert!(e.stats().particles >= 175);

    // visualizer: once when it appears
    let mut e = engine(cfg(1));
    let state = VisualizerState {
        levels: vec![0.5; 8],
        visible: true,
        ..Default::default()
    };
    e.set_visualizer(&state);
    e.step(&input((900.0, 560.0)));
    assert_eq!(e.stats().particles, 60);
    e.set_visualizer(&state);
    e.step(&input((900.0, 560.0)));
    assert_eq!(e.stats().particles, 60);
}

#[test]
fn chat_bubbles_fade_out_and_expire() {
    let mut e = engine(cfg(2));
    e.set_chat(&[msg("a", "bye soon", 2.0)]);
    run(&mut e, 1.0);
    let alpha_sum = |e: &mut Engine| -> u64 {
        let frame = e.render();
        frame
            .iter()
            .filter(|s| s.id == 0)
            .map(|s| {
                s.pixels
                    .chunks_exact(4)
                    .map(|p| u64::from(p[3]))
                    .sum::<u64>()
            })
            .sum()
    };
    run(&mut e, 0.6); // smoke of the arrival is gone from the bubble area by now but still adds alpha
    let early = alpha_sum(&mut e);
    run(&mut e, 0.25);
    let late = alpha_sum(&mut e);
    assert!(
        late < early,
        "bubble must fade before it disappears: {early} -> {late}"
    );
    assert_eq!(
        e.obs_layers()["chat"]["bubbles"].as_array().unwrap().len(),
        1
    );
    run(&mut e, 0.5);
    assert!(e.obs_layers()["chat"]["bubbles"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[test]
fn ui_scale_command_scales_geometry_and_clamps() {
    let radius = |e: &Engine| {
        let l = e.obs_layers();
        let n = &l["ring"]["nodes"][0];
        n["x"].as_f64().unwrap().hypot(n["y"].as_f64().unwrap())
    };
    let mut e = Engine::new(cfg(1));
    e.step(&input((900.0, 560.0)));
    run(&mut e, 2.0);
    let r1 = radius(&e);
    assert!((r1 - 44.0).abs() < 4.0, "{r1}");
    e.apply(Command::Scale {
        scale: 2.0,
        source: "test".into(),
    });
    run(&mut e, 2.0);
    assert!((radius(&e) - 88.0).abs() < 8.0);
    assert_eq!(e.obs_layers()["ui_scale"], 2.0);
    e.apply(Command::Scale {
        scale: 99.0,
        source: "test".into(),
    });
    assert_eq!(e.ui_scale(), 2.0);
    e.apply(Command::Scale {
        scale: 0.1,
        source: "test".into(),
    });
    assert_eq!(e.ui_scale(), 0.75);
}

#[test]
fn obs_layers_has_the_python_shape() {
    let mut e = engine(cfg(1));
    busy_scene(&mut e);
    run(&mut e, 0.3);
    let l = e.obs_layers();
    for key in [
        "ui_scale",
        "ring",
        "horizontal",
        "pixel_map",
        "visualizer",
        "chat",
        "toast",
        "particles",
    ] {
        assert!(l.get(key).is_some(), "missing {key}");
    }
    let ring = &l["ring"];
    assert_eq!(ring["visible"], true);
    assert_eq!(ring["text"], "HELLO RING ");
    assert_eq!(ring["color"], "#FFAA00");
    assert_eq!(ring["outline"], "#000000");
    assert_eq!(ring["outline_offsets"].as_array().unwrap().len(), 8);
    assert_eq!(ring["font_size"], 12.0);
    assert_eq!(ring["nodes"].as_array().unwrap().len(), 11);
    assert_eq!(l["horizontal"]["nodes"][0]["character"], "h");
    assert_eq!(
        l["horizontal"]["outline_offsets"].as_array().unwrap().len(),
        8
    );
    assert_eq!(l["pixel_map"]["palette"]["#"], "#00FFAA");
    assert!(l["pixel_map"]["nodes"][0]["color"].is_string());
    let viz = &l["visualizer"];
    assert_eq!(viz["levels"].as_array().unwrap().len(), 4);
    assert!(!viz["cells"].as_array().unwrap().is_empty());
    assert!(viz["cells"][0]["color"].as_str().unwrap().starts_with('#'));
    let bubble = &l["chat"]["bubbles"][0];
    for key in [
        "x", "y", "width", "height", "username", "message", "color", "badges",
    ] {
        assert!(bubble.get(key).is_some(), "bubble lacks {key}");
    }
    assert_eq!(bubble["width"], 340.0);
    assert!(
        bubble["x"].as_f64().unwrap() < 0.0,
        "bubbles sit left of the cursor"
    );
    assert_eq!(l["toast"]["title"], "Stand up");
    assert_eq!(l["particles"].as_array().unwrap().len(), 0);
    // positions are cursor relative: the ring is centred near 0,0
    let mean_x: f64 = ring["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["x"].as_f64().unwrap())
        .sum::<f64>()
        / 11.0;
    assert!(mean_x.abs() < 20.0);
}

#[test]
fn overlay_alert_and_clear_follow_the_generation() {
    let mut e = engine(cfg(1));
    let hs = HorizontalState {
        text: "alert".into(),
        visible: true,
        ..Default::default()
    };
    e.apply(Command::OverlayAlert {
        generation: 3,
        ring: RingUpdate {
            text: Some("ALERT".into()),
            visible: Some(true),
            color: None,
        },
        horizontal: hs,
        pixel_map: PixelMapState {
            visible: true,
            ..Default::default()
        },
    });
    run(&mut e, 0.2);
    assert_eq!(e.obs_layers()["ring"]["visible"], true);
    e.apply(Command::OverlayClear { generation: 2 });
    assert_eq!(
        e.obs_layers()["ring"]["visible"],
        true,
        "stale expiry must be ignored"
    );
    e.apply(Command::OverlayClear { generation: 3 });
    let l = e.obs_layers();
    assert_eq!(l["ring"]["visible"], false);
    assert_eq!(l["horizontal"]["visible"], false);
    assert_eq!(l["pixel_map"]["visible"], false);
}

#[test]
fn click_ripple_appears_and_ends() {
    let mut e = engine(cfg(1));
    let mut inp = input((900.0, 560.0));
    inp.buttons = Buttons {
        left: true,
        ..Default::default()
    };
    e.step(&inp);
    assert_eq!(e.stats().ripples, 1);
    inp.buttons = Buttons::default();
    e.step(&inp);
    assert!(!e.render().is_empty());
    run(&mut e, 0.8);
    assert_eq!(e.stats().ripples, 0);
    assert!(e.render().is_empty());
}

#[test]
fn extreme_inputs_do_not_panic_and_stay_finite() {
    let mut e = Engine::new(EngineConfig {
        ui_scale: f64::NAN,
        seed: u64::MAX,
        bgra: true,
    });
    e.set_particle_density(f64::NAN);
    let long = "W".repeat(200);
    e.apply(Command::Update(RingUpdate {
        text: Some(long.clone()),
        color: Some("not a colour".into()),
        visible: Some(true),
    }));
    e.apply(Command::Horizontal(HorizontalState {
        text: long.clone(),
        visible: true,
        offset_x: 1000,
        offset_y: -1000,
        ..Default::default()
    }));
    e.apply(Command::PixelMap(PixelMapState {
        visible: true,
        rows: vec!["#".repeat(32); 16],
        pixel_size: 32,
        ..Default::default()
    }));
    e.apply(Command::Alert(Toast {
        title: "T".repeat(80),
        label: "L".repeat(24),
        time: "99:99".into(),
        sound: "none".into(),
        duration: f64::NAN,
        color: "zzz".into(),
    }));
    let mut messages: Vec<ChatMessage> = (0..9)
        .map(|i| msg(&format!("m{i}"), &"word ".repeat(100), 30.0))
        .collect();
    messages[0].message = "x".repeat(500);
    e.set_chat(&messages);
    e.set_visualizer(&VisualizerState {
        levels: vec![f64::NAN, -3.0, 9.0, 0.5],
        rows: 16,
        visible: true,
        ..Default::default()
    });
    e.apply(Command::Scale {
        scale: f64::INFINITY,
        source: String::new(),
    });
    for (i, dt) in [0.0f32, 0.016, f32::NAN, 1e9, -1.0, 0.5]
        .into_iter()
        .enumerate()
    {
        let inp = Input {
            cursor: if i == 2 {
                (f32::NAN, f32::INFINITY)
            } else {
                (-5000.0 + i as f32 * 3000.0, 99999.0 * i as f32)
            },
            screen: if i == 3 {
                Rect {
                    x: -1920,
                    y: -50,
                    w: 1,
                    h: 1,
                }
            } else if i == 4 {
                Rect::default()
            } else {
                SCREEN
            },
            dt,
            ..Default::default()
        };
        e.step(&inp);
        for s in e.render().iter() {
            assert_eq!(s.pixels.len(), s.width as usize * s.height as usize * 4);
        }
        let l = e.obs_layers();
        assert!(serde_json::to_string(&l).is_ok());
    }
    // empty states
    let mut e = Engine::new(cfg(1));
    e.apply(Command::Update(RingUpdate {
        text: Some(String::new()),
        ..Default::default()
    }));
    e.apply(Command::Horizontal(HorizontalState::default()));
    e.set_chat(&[]);
    e.set_visualizer(&VisualizerState::default());
    e.step(&input((10.0, 10.0)));
    assert!(e.render().is_empty());
    assert!(e.set_font(vec![1, 2, 3]).is_err());
    assert!(e.set_font(rr_render::EMBEDDED_FONT.to_vec()).is_ok());
}

#[test]
fn surfaces_keep_their_positions_in_desktop_coordinates() {
    let mut e = Engine::new(cfg(1));
    let screen = Rect {
        x: -1920,
        y: 0,
        w: 3840,
        h: 1080,
    };
    let inp = Input {
        cursor: (-960.0, 540.0),
        screen,
        dt: 1.0 / 60.0,
        ..Default::default()
    };
    e.step(&inp);
    for _ in 0..30 {
        e.step(&inp);
    }
    let frame = e.render();
    let s = frame.iter().find(|s| s.id == 0).unwrap();
    assert!(
        s.x < -960 && s.x + s.width as i32 > -960,
        "ring must surround the cursor: {} {}",
        s.x,
        s.width
    );
}

/// Worst case of the brief (toast + 480 puffs + chat + visualizer + texts).  Only meaningful with optimisations:
/// run `cargo test -p rr-render --release`; the limit is generous so that a loaded CI machine does not flake,
/// `examples/bench.rs` prints the real numbers.
#[cfg(not(debug_assertions))]
#[test]
fn worst_case_frame_time_stays_small() {
    use rr_render::smoke::BurstBox;
    let mut e = engine(cfg(12345));
    busy_scene(&mut e);
    let boxes = [BurstBox {
        cx: 700.0,
        cy: 560.0,
        hw: 300.0,
        hh: 120.0,
    }];
    e.smoke_mut().burst(&boxes, 480.0, 0xFFFFFF, 1.0, 0.5, 0);
    let (mut total, mut frames) = (0.0, 0);
    for i in 0..120 {
        let t = Instant::now();
        e.step(&input((900.0 + (i as f32 * 0.07).sin() * 100.0, 560.0)));
        let n = e.render().len();
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        assert!(n > 0);
        if i >= 10 {
            total += ms;
            frames += 1;
        }
    }
    let mean = total / f64::from(frames);
    println!("worst-case mean frame: {mean:.2} ms");
    assert!(mean < 10.0, "mean frame {mean:.2} ms");
}
