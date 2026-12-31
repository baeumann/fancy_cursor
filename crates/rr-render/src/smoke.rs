//! Thick "car burnout" smoke, ported from `docs/SMOKE.md` / `obs/browser_source/overlay-script.js`.
//!
//! * deterministic primitives (mulberry32, lattice value noise) and the 6 sprite fields (alpha/shade/fringe),
//! * 18 colourised sprites per accent colour (LRU of 8 accent sets), each with 64 and 32 px mips,
//! * a fixed pool of 480 puffs (no allocation per frame),
//! * a software blitter that draws rotated, scaled, bilinear sprites into a (possibly reduced resolution)
//!   accumulation buffer and upsamples only the touched spans into the surface.

use std::f64::consts::PI;
use std::sync::OnceLock;

/// Sprite edge in texels.
pub const TEX: usize = 128;
/// Sprite variants (0..3 billows, 4..5 wisps).
pub const VARIANTS: usize = 6;
const BILLOW_VARIANTS: usize = 4;
const TONES: usize = 3;
/// Maximum live + waiting puffs.
pub const CAP: usize = 480;
/// Maximum anchor boxes of one burst.
pub const MAX_ANCHORS: usize = 192;
/// Cached accent colour sprite sets.
pub const MAX_SETS: usize = 8;
const DRAG: f64 = 1.7;
const RELEASE_WINDOW: f64 = 0.25;
const FLOW_K: f64 = 40.0;
const MIN_ALPHA: f32 = 0.012;

// ---------------------------------------------------------------------------------------------------------------------
// primitives
// ---------------------------------------------------------------------------------------------------------------------

/// mulberry32 as in the JavaScript reference.
#[derive(Debug, Clone)]
pub struct Rng {
    a: u32,
}

impl Rng {
    /// Generator with the given state (`0xC0FFEE` is the reference default).
    pub fn new(seed: u32) -> Rng {
        Rng { a: seed }
    }

    /// Uniform in `[0, 1)`.
    pub fn rnd(&mut self) -> f64 {
        self.a = self.a.wrapping_add(0x6D2B_79F5);
        let a = self.a;
        let mut t = (a ^ (a >> 15)).wrapping_mul(1 | a);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }

    /// Uniform in `[a, b)`.
    pub fn range(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.rnd()
    }
}

fn hash3(x: i32, y: i32, z: i32, s: i32) -> f64 {
    let mut h = (x as u32).wrapping_mul(0x27d4_eb2d)
        ^ (y as u32).wrapping_mul(0x1656_67b1)
        ^ (z as u32).wrapping_mul(0x9e37_79b1)
        ^ (s as u32).wrapping_mul(0x85eb_ca6b);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297a_2d39);
    h ^= h >> 15;
    f64::from(h) / 4_294_967_296.0
}

fn fade(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn smooth(a: f64, b: f64, x: f64) -> f64 {
    if b <= a {
        return if x >= b { 1.0 } else { 0.0 };
    }
    let t = if x <= a {
        0.0
    } else if x >= b {
        1.0
    } else {
        (x - a) / (b - a)
    };
    t * t * (3.0 - 2.0 * t)
}

fn unit(x: f64) -> f64 {
    x.clamp(0.0, 1.0)
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// 2-D value noise.
pub fn noise2(x: f64, y: f64, s: i32) -> f64 {
    let (fx, fy) = (x.floor(), y.floor());
    let (tx, ty) = (fade(x - fx), fade(y - fy));
    let (ix, iy) = (fx as i32, fy as i32);
    let a = hash3(ix, iy, 0, s);
    let b = hash3(ix.wrapping_add(1), iy, 0, s);
    let c = hash3(ix, iy.wrapping_add(1), 0, s);
    let d = hash3(ix.wrapping_add(1), iy.wrapping_add(1), 0, s);
    lerp(lerp(a, b, tx), lerp(c, d, tx), ty)
}

/// 3-D value noise.
pub fn noise3(x: f64, y: f64, z: f64, s: i32) -> f64 {
    let (fx, fy, fz) = (x.floor(), y.floor(), z.floor());
    let (tx, ty, tz) = (fade(x - fx), fade(y - fy), fade(z - fz));
    let (ix, iy, iz) = (fx as i32, fy as i32, fz as i32);
    let (jx, jy, jz) = (ix.wrapping_add(1), iy.wrapping_add(1), iz.wrapping_add(1));
    let plane = |z: i32| {
        let a = hash3(ix, iy, z, s);
        let b = hash3(jx, iy, z, s);
        let c = hash3(ix, jy, z, s);
        let d = hash3(jx, jy, z, s);
        lerp(lerp(a, b, tx), lerp(c, d, tx), ty)
    };
    lerp(plane(iz), plane(jz), tz)
}

// ---------------------------------------------------------------------------------------------------------------------
// textures
// ---------------------------------------------------------------------------------------------------------------------

struct Fields {
    alpha: Vec<Vec<u8>>,
    shade: Vec<Vec<u8>>,
    fringe: Vec<Vec<u8>>,
    /// Largest distance (fraction of the half size) of a texel with alpha > 0 from the centre.
    rmax: [f32; VARIANTS],
}

fn build_fields() -> Fields {
    let mut f = Fields {
        alpha: Vec::new(),
        shade: Vec::new(),
        fringe: Vec::new(),
        rmax: [1.0; VARIANTS],
    };
    let t = TEX as f64;
    for v in 0..VARIANTS {
        let (mut al, mut sh, mut fr) = (
            vec![0u8; TEX * TEX],
            vec![0u8; TEX * TEX],
            vec![0u8; TEX * TEX],
        );
        let s = 1000 + v as i32;
        let wisp = v >= BILLOW_VARIANTS;
        let f0 = if wisp { 4.0 } else { 3.0 };
        let mut rmax = 0.0f64;
        for j in 0..TEX {
            let w = (j as f64 + 0.5) / t;
            let y = w * 2.0 - 1.0;
            for i in 0..TEX {
                let u = (i as f64 + 0.5) / t;
                let x = u * 2.0 - 1.0;
                let r = (x * 0.96).hypot(y * 1.04);
                if r >= 1.0 {
                    continue;
                }
                let wu = u
                    + 0.12 * (noise2(u * 3.0 + 5.3, w * 3.0 + 1.7, s) - 0.5)
                    + 0.04 * (noise2(u * 8.0 + 2.1, w * 8.0 + 9.4, s + 7) - 0.5);
                let ww = w
                    + 0.12 * (noise2(u * 3.0 + 9.1, w * 3.0 + 4.2, s + 3) - 0.5)
                    + 0.04 * (noise2(u * 8.0 + 7.7, w * 8.0 + 1.3, s + 11) - 0.5);
                let broad = noise2(wu * f0, ww * f0, s + 20);
                let mid = noise2(wu * f0 * 2.0, ww * f0 * 2.0, s + 21);
                let fine = noise2(wu * f0 * 4.0, ww * f0 * 4.0, s + 22);
                let detail = noise2(wu * f0 * 8.0, ww * f0 * 8.0, s + 23);
                let dens = if wisp {
                    smooth(
                        0.30,
                        0.80,
                        0.44 * broad + 0.30 * mid + 0.18 * fine + 0.08 * detail,
                    )
                } else {
                    smooth(
                        0.20,
                        0.74,
                        0.50 * broad + 0.30 * mid + 0.15 * fine + 0.05 * detail,
                    )
                };
                let lobes = noise2(wu * 2.2 + 31.0, ww * 2.2 + 17.0, s + 30);
                let edge = 0.45 * lobes + 0.30 * broad + 0.15 * mid + 0.10 * fine;
                let boundary = if wisp {
                    0.52 + 0.40 * edge
                } else {
                    0.50 + 0.38 * edge
                };
                let nr = r / boundary;
                let falloff = 1.0 - smooth(0.30, 1.05, nr);
                let core = 1.0 - smooth(0.0, 0.8, nr);
                let mut alpha = unit(falloff * (0.28 + 0.62 * dens));
                if wisp {
                    alpha *= 0.8;
                }
                let light = unit(0.5 - 0.10 * x - 0.12 * y);
                let shade = unit(0.08 + 0.45 * core * (0.4 + 0.6 * dens) + 0.14 * (0.5 - light));
                let mut fringe =
                    unit(smooth(0.6, 1.05, nr) * 0.8 + (1.0 - dens) * 0.25 * smooth(0.4, 1.0, nr));
                if wisp {
                    fringe = unit(fringe + 0.25 * (1.0 - dens));
                }
                let k = j * TEX + i;
                al[k] = (alpha * 255.0).round() as u8;
                sh[k] = (shade * 255.0).round() as u8;
                fr[k] = (fringe * 255.0).round() as u8;
                if al[k] > 0 {
                    rmax = rmax.max(((x * x + y * y).sqrt()).min(1.0));
                }
            }
        }
        f.alpha.push(al);
        f.shade.push(sh);
        f.fringe.push(fr);
        f.rmax[v] = rmax as f32;
    }
    f
}

fn fields() -> &'static Fields {
    static FIELDS: OnceLock<Fields> = OnceLock::new();
    FIELDS.get_or_init(build_fields)
}

/// Builds the three base noise fields now (they are shared by every engine in the process).
pub fn warm() {
    let _ = fields();
}

const PALE: [f64; 3] = [240.0, 242.0, 246.0];
const DARK: [[f64; 3]; 3] = [
    [100.0, 104.0, 114.0],
    [124.0, 128.0, 138.0],
    [154.0, 158.0, 168.0],
];
const ACCENT_MIX: f64 = 0.6;

/// Pixel packing used everywhere in the blitter: little-endian bytes `r, g, b, a` (premultiplied).
#[inline]
fn pack(r: u32, g: u32, b: u32, a: u32) -> u32 {
    r | (g << 8) | (b << 16) | (a << 24)
}

struct Sprite {
    /// Mip levels: 128, 64, 32 and 16 px.
    mips: [Vec<u32>; 4],
    rmax: f32,
}

struct Set {
    rgb: u32,
    sprites: Vec<Sprite>, // tone * VARIANTS + variant
    stamp: u64,
}

fn downsample(src: &[u32], size: usize) -> Vec<u32> {
    let half = size / 2;
    let mut out = vec![0u32; half * half];
    for y in 0..half {
        for x in 0..half {
            let p = [
                src[(2 * y) * size + 2 * x],
                src[(2 * y) * size + 2 * x + 1],
                src[(2 * y + 1) * size + 2 * x],
                src[(2 * y + 1) * size + 2 * x + 1],
            ];
            let mut c = [0u32; 4];
            for q in p {
                for (k, ch) in c.iter_mut().enumerate() {
                    *ch += (q >> (8 * k)) & 255;
                }
            }
            out[y * half + x] = pack(
                (c[0] + 2) / 4,
                (c[1] + 2) / 4,
                (c[2] + 2) / 4,
                (c[3] + 2) / 4,
            );
        }
    }
    out
}

fn make_set(rgb: u32, stamp: u64) -> Set {
    let f = fields();
    let accent = [
        f64::from(rgb >> 16 & 255),
        f64::from(rgb >> 8 & 255),
        f64::from(rgb & 255),
    ];
    let edge = [0, 1, 2].map(|c| PALE[c] + (accent[c] - PALE[c]) * ACCENT_MIX);
    let mut sprites = Vec::with_capacity(TONES * VARIANTS);
    for dark in DARK.iter() {
        for v in 0..VARIANTS {
            let mut px = vec![0u32; TEX * TEX];
            for (k, out) in px.iter_mut().enumerate() {
                let a = u32::from(f.alpha[v][k]);
                if a == 0 {
                    continue;
                }
                let t = f64::from(f.shade[v][k]) / 255.0;
                let fr = f64::from(f.fringe[v][k]) / 255.0;
                let mut c = [0u32; 3];
                for ch in 0..3 {
                    let smoke = PALE[ch] + (dark[ch] - PALE[ch]) * t;
                    let straight = smoke * (1.0 - fr) + edge[ch] * fr;
                    c[ch] = ((straight.clamp(0.0, 255.0) * f64::from(a) + 127.5) / 255.0) as u32;
                }
                *out = pack(c[0], c[1], c[2], a);
            }
            let m1 = downsample(&px, TEX);
            let m2 = downsample(&m1, TEX / 2);
            let m3 = downsample(&m2, TEX / 4);
            sprites.push(Sprite {
                mips: [px, m1, m2, m3],
                rmax: f.rmax[v],
            });
        }
    }
    Set {
        rgb,
        sprites,
        stamp,
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// particle pool
// ---------------------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Puff {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    age: f32,
    life: f32,
    r0: f32,
    r1: f32,
    peak: f32,
    turb: f32,
    buoy: f32,
    spin: f32,
    rot: f32,
    rad: f32,
    alp: f32,
    rgb: u32,
    variant: u8,
    tone: u8,
    group: u8,
}

impl Puff {
    fn visible(&self) -> bool {
        self.alp >= MIN_ALPHA && self.age >= 0.0
    }
}

/// One anchor box of a burst: centre and half extents.
#[derive(Debug, Clone, Copy)]
pub struct BurstBox {
    /// Centre x.
    pub cx: f32,
    /// Centre y.
    pub cy: f32,
    /// Half width.
    pub hw: f32,
    /// Half height.
    pub hh: f32,
}

/// Bounds of visible puffs (`x0, y0, x1, y1`).
pub type Bounds = (f32, f32, f32, f32);

fn psi(x: f64, y: f64, t: f64) -> f64 {
    0.65 * noise3(x / 150.0, y / 150.0, t * 0.55, 31)
        + 0.35 * noise3(x / 60.0 + 17.3, y / 60.0 + 5.9, t * 0.9 + 3.1, 47)
}

fn curl(x: f64, y: f64, t: f64) -> (f64, f64) {
    let e = 0.75;
    (
        (psi(x, y + e, t) - psi(x, y - e, t)) / (2.0 * e) * FLOW_K,
        -(psi(x + e, y, t) - psi(x - e, y, t)) / (2.0 * e) * FLOW_K,
    )
}

/// The smoke simulation and its renderer.
pub struct Smoke {
    puffs: Vec<Puff>,
    clock: f64,
    sets: Vec<Set>,
    stamp: u64,
    rng: Rng,
    // render scratch (grown, never shrunk)
    lo: Vec<u32>,
    spans: Vec<(u16, u16)>,
    hrow: [HRow; 2],
    lod: [u32; 2],
    /// Pixel budget of the accumulation buffer used to pick the resolution divisor.
    pub budget: f64,
    /// Accumulation buffers with at most this many covered pixels are sampled bilinearly (nearest above).
    pub bilinear_px: f64,
    /// `(blit, upsample)` milliseconds of the last `render`.
    pub last_ms: (f64, f64),
}

struct HRow {
    j: i32,
    xa: usize,
    xb: usize,
    buf: Vec<u32>,
}

impl Smoke {
    /// New empty system with the given random seed.
    pub fn new(seed: u32) -> Smoke {
        Smoke {
            puffs: Vec::with_capacity(CAP),
            clock: 0.0,
            sets: Vec::with_capacity(MAX_SETS + 1),
            stamp: 0,
            rng: Rng::new(seed),
            lo: Vec::new(),
            spans: Vec::new(),
            hrow: [
                HRow {
                    j: -2,
                    xa: 0,
                    xb: 0,
                    buf: Vec::new(),
                },
                HRow {
                    j: -2,
                    xa: 0,
                    xb: 0,
                    buf: Vec::new(),
                },
            ],
            lod: [1, 1],
            budget: 250_000.0,
            bilinear_px: 60_000.0,
            last_ms: (0.0, 0.0),
        }
    }

    /// Re-seeds the generator.
    pub fn seed(&mut self, seed: u32) {
        self.rng = Rng::new(seed);
    }

    /// Live (visible or waiting) puffs.
    pub fn count(&self) -> usize {
        self.puffs.len()
    }

    /// Live puffs of one group.
    pub fn count_group(&self, group: u8) -> usize {
        self.puffs.iter().filter(|p| p.group == group).count()
    }

    /// Removes every puff.
    pub fn reset(&mut self) {
        self.puffs.clear();
        self.clock = 0.0;
    }

    /// Scales sizes and speeds of live puffs (UI scale change).
    pub fn rescale(&mut self, ratio: f32) {
        for p in &mut self.puffs {
            p.r0 *= ratio;
            p.r1 *= ratio;
            p.rad *= ratio;
            p.vx *= ratio;
            p.vy *= ratio;
            p.turb *= ratio;
            p.buoy *= ratio;
        }
    }

    fn set_index(&mut self, rgb: u32) -> usize {
        self.stamp += 1;
        if let Some(i) = self.sets.iter().position(|s| s.rgb == rgb) {
            self.sets[i].stamp = self.stamp;
            return i;
        }
        if self.sets.len() >= MAX_SETS {
            // evict the least recently used set that no live puff references
            let victim = (0..self.sets.len())
                .filter(|&i| !self.puffs.iter().any(|p| p.rgb == self.sets[i].rgb))
                .min_by_key(|&i| self.sets[i].stamp);
            if let Some(i) = victim {
                self.sets.remove(i);
            }
        }
        self.sets.push(make_set(rgb, self.stamp));
        self.sets.len() - 1
    }

    /// Release `requested` puffs over the release window from `boxes` (spec section 4.1).
    /// Returns the number of puffs emitted.
    pub fn burst(
        &mut self,
        boxes: &[BurstBox],
        requested: f64,
        rgb: u32,
        u: f64,
        perimeter: f64,
        group: u8,
    ) -> usize {
        let boxes = &boxes[..boxes.len().min(MAX_ANCHORS)];
        if boxes.is_empty() || !(requested > 0.0) || !(u > 0.0) {
            return 0;
        }
        let n = (requested.round() as usize).min(CAP - self.puffs.len());
        if n == 0 {
            return 0;
        }
        self.set_index(rgb); // build the sprite set now, not in the middle of a frame
        let b = |bx: &BurstBox| (bx.hw.max(1.0), bx.hh.max(1.0));
        let (mut gx, mut gy, mut total) = (0.0f64, 0.0f64, 0.0f64);
        for bx in boxes {
            let (hw, hh) = b(bx);
            let w = f64::from(hw) * f64::from(hh);
            gx += f64::from(bx.cx) * w;
            gy += f64::from(bx.cy) * w;
            total += w;
        }
        gx /= total;
        gy /= total;
        let rng = &mut self.rng;
        for i in 0..n {
            let wisp = i % 5 == 3;
            let mut pick = rng.rnd() * total;
            let mut bi = 0;
            while bi < boxes.len() - 1 {
                let (hw, hh) = b(&boxes[bi]);
                pick -= f64::from(hw) * f64::from(hh);
                if pick <= 0.0 {
                    break;
                }
                bi += 1;
            }
            let bx = &boxes[bi];
            let (hw, hh) = b(bx);
            let (cx, cy, hw, hh) = (
                f64::from(bx.cx),
                f64::from(bx.cy),
                f64::from(hw),
                f64::from(hh),
            );
            let (px, py);
            if rng.rnd() < perimeter {
                if rng.rnd() * (hw + hh) < hw {
                    px = cx + (rng.rnd() * 2.0 - 1.0) * hw;
                    py = cy + if rng.rnd() < 0.5 { -hh } else { hh };
                } else {
                    px = cx + if rng.rnd() < 0.5 { -hw } else { hw };
                    py = cy + (rng.rnd() * 2.0 - 1.0) * hh;
                }
            } else {
                px = cx + (rng.rnd() * 2.0 - 1.0) * hw;
                py = cy + (rng.rnd() * 2.0 - 1.0) * hh;
            }
            let (dx, dy) = (px - gx, py - gy);
            let mut angle = if dx.hypot(dy) > 1e-3 {
                dy.atan2(dx)
            } else {
                rng.rnd() * PI * 2.0
            };
            angle += if perimeter >= 0.5 {
                rng.range(-0.7, 0.7)
            } else {
                rng.range(-1.6, 1.6)
            };
            let speed = if wisp {
                rng.range(130.0, 230.0)
            } else {
                rng.range(70.0, 150.0)
            } * u;
            let vx = angle.cos() * speed;
            let vy = angle.sin() * speed - rng.range(20.0, 60.0) * u;
            let age = -rng.rnd() * RELEASE_WINDOW;
            let life = if wisp {
                rng.range(1.5, 2.1)
            } else {
                rng.range(1.7, 2.5)
            };
            let r0 = if wisp {
                rng.range(14.0, 22.0)
            } else {
                rng.range(24.0, 40.0)
            } * u;
            let r1 = r0
                * if wisp {
                    rng.range(2.4, 4.0)
                } else {
                    rng.range(2.0, 3.4)
                };
            let peak = if wisp {
                rng.range(0.30, 0.55)
            } else {
                rng.range(0.55, 0.80)
            };
            let turb = if wisp {
                rng.range(110.0, 170.0)
            } else {
                rng.range(70.0, 120.0)
            } * u;
            let buoy = rng.range(80.0, 150.0) * u;
            let spin = (if rng.rnd() < 0.5 { -1.0 } else { 1.0 })
                * if wisp {
                    rng.range(0.8, 2.2)
                } else {
                    rng.range(0.3, 1.2)
                };
            let rot = rng.rnd() * PI * 2.0;
            let variant = if wisp {
                BILLOW_VARIANTS + (rng.rnd() * (VARIANTS - BILLOW_VARIANTS) as f64) as usize
            } else {
                (rng.rnd() * BILLOW_VARIANTS as f64) as usize
            };
            self.puffs.push(Puff {
                x: px as f32,
                y: py as f32,
                vx: vx as f32,
                vy: vy as f32,
                age: age as f32,
                life: life as f32,
                r0: r0 as f32,
                r1: r1 as f32,
                peak: peak as f32,
                turb: turb as f32,
                buoy: buoy as f32,
                spin: spin as f32,
                rot: rot as f32,
                rad: r0 as f32,
                alp: 0.0,
                rgb,
                variant: variant.min(VARIANTS - 1) as u8,
                tone: 0,
                group,
            });
        }
        n
    }

    /// Advances the simulation (`dt` in seconds, `u` = pixel unit).
    pub fn update(&mut self, dt: f64, u: f64) {
        if self.puffs.is_empty() || !(dt > 0.0) {
            return;
        }
        self.clock += dt;
        let clock = self.clock;
        let drag = (-DRAG * dt).exp();
        let u = u.max(1e-3);
        self.puffs.retain_mut(|p| {
            let age = f64::from(p.age) + dt;
            if age < 0.0 {
                p.age = age as f32;
                p.alp = 0.0;
                return true;
            }
            let pr = age / f64::from(p.life);
            if pr >= 1.0 {
                return false;
            }
            p.age = age as f32;
            p.vx = (f64::from(p.vx) * drag) as f32;
            p.vy = (f64::from(p.vy) * drag - f64::from(p.buoy) * dt) as f32;
            let (fx, fy) = curl(f64::from(p.x) / u, f64::from(p.y) / u, clock);
            let swirl = f64::from(p.turb) * (0.4 + 0.6 * smooth(0.0, 0.5, pr));
            p.x += ((f64::from(p.vx) + fx * swirl) * dt) as f32;
            p.y += ((f64::from(p.vy) + fy * swirl) * dt) as f32;
            p.rot += (f64::from(p.spin) * dt) as f32;
            let g = 1.0 - (1.0 - pr).powf(2.2);
            p.rad = (f64::from(p.r0) + (f64::from(p.r1) - f64::from(p.r0)) * g) as f32;
            p.alp = (f64::from(p.peak)
                * smooth(0.0, 0.08, pr)
                * (1.0 - smooth(0.30, 1.0, pr)).powf(1.3)) as f32;
            p.tone = if pr < 0.28 {
                0
            } else if pr < 0.62 {
                1
            } else {
                2
            };
            true
        });
    }

    /// Bounding box of the visible puffs of `group`.
    pub fn bounds(&self, group: u8) -> Option<Bounds> {
        let mut b: Option<Bounds> = None;
        for p in self
            .puffs
            .iter()
            .filter(|p| p.group == group && p.visible())
        {
            let r = p.rad * 1.04 + 2.0;
            let (x0, y0, x1, y1) = (p.x - r, p.y - r, p.x + r, p.y + r);
            b = Some(match b {
                None => (x0, y0, x1, y1),
                Some((a, bb, c, d)) => (a.min(x0), bb.min(y0), c.max(x1), d.max(y1)),
            });
        }
        b
    }

    /// Estimated covered area (full resolution pixels) of the visible puffs of `group`.
    fn area(&self, group: u8) -> f64 {
        self.puffs
            .iter()
            .filter(|p| p.group == group && p.visible())
            .map(|p| {
                let r = f64::from(p.rad) * 0.85;
                PI * r * r
            })
            .sum()
    }

    /// Draws the puffs of `group` into `out` (`w*h*4` premultiplied RGBA bytes, assumed cleared), whose pixel
    /// `(0, 0)` is canvas position `(ox, oy)`.  Returns the resolution divisor used.
    pub fn render(
        &mut self,
        group: u8,
        ox: i32,
        oy: i32,
        w: usize,
        h: usize,
        out: &mut [u8],
    ) -> u32 {
        if w == 0
            || h == 0
            || out.len() < w * h * 4
            || !self.puffs.iter().any(|p| p.group == group && p.visible())
        {
            return 1;
        }
        // resolution divisor with hysteresis so that it does not flicker between frames
        let area = self.area(group);
        let gi = usize::from(group.min(1));
        let mut d = self.lod[gi].clamp(1, 4);
        while d < 4 && area / f64::from(d * d) > self.budget * 1.25 {
            d *= 2;
        }
        while d > 1 && area / f64::from(d * d / 4) < self.budget * 0.6 {
            d /= 2;
        }
        self.lod[gi] = d;
        let du = d as usize;
        let bw = w / du + 3;
        let bh = h / du + 3;
        if self.lo.len() < bw * bh {
            self.lo.resize(bw * bh, 0);
        }
        if self.spans.len() < bh {
            self.spans.resize(bh, (u16::MAX, 0));
        }
        self.spans[..bh].fill((u16::MAX, 0));

        let bilinear = area / f64::from(d * d) <= self.bilinear_px;
        // gather set indices first (may build sets), then blit
        let tb = std::time::Instant::now();
        let mut last_rgb = u32::MAX;
        let mut last_idx = 0;
        let (lo, spans) = (&mut self.lo, &mut self.spans);
        for pi in 0..self.puffs.len() {
            let p = self.puffs[pi];
            if p.group != group || !p.visible() {
                continue;
            }
            if p.rgb != last_rgb || last_idx >= self.sets.len() || self.sets[last_idx].rgb != p.rgb
            {
                last_rgb = p.rgb;
                self.stamp += 1;
                last_idx = match self.sets.iter().position(|s| s.rgb == p.rgb) {
                    Some(i) => i,
                    None => {
                        self.sets.push(make_set(p.rgb, self.stamp));
                        self.sets.len() - 1
                    }
                };
            }
            let sprite = &self.sets[last_idx].sprites
                [usize::from(p.tone) * VARIANTS + usize::from(p.variant)];
            let inv = 1.0 / d as f32;
            let f = if bilinear {
                blit_puff::<true>
            } else {
                blit_puff::<false>
            };
            f(
                &mut lo[..bw * bh],
                bw,
                bh,
                &mut spans[..bh],
                sprite,
                (p.x - ox as f32) * inv,
                (p.y - oy as f32) * inv,
                p.rad * inv,
                p.rot,
                p.alp,
            );
        }
        let tu = std::time::Instant::now();
        self.upsample(du, bw, bh, w, h, out);
        self.last_ms = (
            tu.duration_since(tb).as_secs_f64() * 1000.0,
            tu.elapsed().as_secs_f64() * 1000.0,
        );
        d
    }

    fn upsample(&mut self, d: usize, bw: usize, bh: usize, w: usize, h: usize, out: &mut [u8]) {
        if d == 1 {
            for j in 0..bh.min(h) {
                let (s0, s1) = self.spans[j];
                if s0 > s1 {
                    continue;
                }
                let (s0, s1) = (usize::from(s0), usize::from(s1).min(w - 1));
                for i in s0..=s1.max(s0).min(w - 1) {
                    let px = self.lo[j * bw + i];
                    out[(j * w + i) * 4..(j * w + i) * 4 + 4].copy_from_slice(&px.to_le_bytes());
                    self.lo[j * bw + i] = 0;
                }
            }
            return;
        }
        for r in &mut self.hrow {
            r.j = -2;
            r.xa = 0;
            r.xb = 0;
            if r.buf.len() < w {
                r.buf.resize(w, 0);
            }
        }
        // phase tables: for dest pixel phase p, neighbour offset and weight of the second neighbour
        let mut off = [0i32; 4];
        let mut wgt = [0u32; 4];
        for p in 0..d {
            let pos = (p as f64 + 0.5) / d as f64 - 0.5;
            if pos < 0.0 {
                off[p] = -1;
                wgt[p] = ((pos + 1.0) * 256.0) as u32;
            } else {
                off[p] = 0;
                wgt[p] = (pos * 256.0) as u32;
            }
        }
        for y in 0..h {
            let fy = (y as f64 + 0.5) / d as f64 - 0.5;
            let j0 = fy.floor() as i32;
            let wy = ((fy - f64::from(j0)) * 256.0) as u32;
            let j1 = j0 + 1;
            // row A = j0, row B = j1; reuse the cached one when it slides down by one lo row
            if self.hrow[1].j == j0 {
                self.hrow.swap(0, 1);
            }
            if self.hrow[0].j != j0 {
                fill_hrow(
                    &mut self.hrow[0],
                    &mut self.lo,
                    &self.spans,
                    bw,
                    bh,
                    j0,
                    d,
                    w,
                    &off,
                    &wgt,
                );
            }
            if self.hrow[1].j != j1 {
                fill_hrow(
                    &mut self.hrow[1],
                    &mut self.lo,
                    &self.spans,
                    bw,
                    bh,
                    j1,
                    d,
                    w,
                    &off,
                    &wgt,
                );
            }
            let xa = self.hrow[0].xa.min(self.hrow[1].xa);
            let xb = self.hrow[0].xb.max(self.hrow[1].xb);
            if xa >= xb {
                continue;
            }
            let row = &mut out[y * w * 4..(y + 1) * w * 4];
            let (ra, rb) = (&self.hrow[0].buf, &self.hrow[1].buf);
            for x in xa..xb {
                let px = lerp_packed(ra[x], rb[x], wy);
                if px != 0 {
                    row[x * 4..x * 4 + 4].copy_from_slice(&px.to_le_bytes());
                }
            }
        }
        // clear the touched lo spans for the next frame
        for j in 0..bh {
            let (s0, s1) = self.spans[j];
            if s0 <= s1 {
                self.lo[j * bw + usize::from(s0)..=j * bw + usize::from(s1)].fill(0);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_hrow(
    r: &mut HRow,
    lo: &mut [u32],
    spans: &[(u16, u16)],
    bw: usize,
    bh: usize,
    j: i32,
    d: usize,
    w: usize,
    off: &[i32; 4],
    wgt: &[u32; 4],
) {
    r.buf[r.xa..r.xb].fill(0);
    r.j = j;
    r.xa = 0;
    r.xb = 0;
    if j < 0 || j as usize >= bh {
        return;
    }
    let (s0, s1) = spans[j as usize];
    if s0 > s1 {
        return;
    }
    let (s0, s1) = (usize::from(s0), usize::from(s1));
    let xa = s0.saturating_sub(1) * d;
    let xb = ((s1 + 2) * d).min(w);
    if xa >= xb {
        return;
    }
    let row = &lo[j as usize * bw..(j as usize + 1) * bw];
    for x in xa..xb {
        let p = x % d;
        let base = (x / d) as i32;
        let i0 = (base + off[p]).clamp(0, bw as i32 - 1) as usize;
        let i1 = (base + off[p] + 1).clamp(0, bw as i32 - 1) as usize;
        r.buf[x] = lerp_packed(row[i0], row[i1], wgt[p]);
    }
    r.xa = xa;
    r.xb = xb;
}

/// `a * (256 - t) + b * t` per 8-bit lane (t in 0..=256).
#[inline]
fn lerp_packed(a: u32, b: u32, t: u32) -> u32 {
    let it = 256 - t;
    let rb = ((a & 0x00ff_00ff) * it + (b & 0x00ff_00ff) * t) >> 8 & 0x00ff_00ff;
    let ag = (((a >> 8) & 0x00ff_00ff) * it + ((b >> 8) & 0x00ff_00ff) * t) & 0xff00_ff00;
    rb | ag
}

/// `c * m / 256` per lane (m in 0..=256).
#[inline]
pub(crate) fn scale_packed(c: u32, m: u32) -> u32 {
    let rb = (((c & 0x00ff_00ff) * m) >> 8) & 0x00ff_00ff;
    let ag = (((c >> 8) & 0x00ff_00ff) * m) & 0xff00_ff00;
    rb | ag
}

#[allow(clippy::too_many_arguments)]
fn blit_puff<const BILINEAR: bool>(
    lo: &mut [u32],
    bw: usize,
    bh: usize,
    spans: &mut [(u16, u16)],
    sprite: &Sprite,
    bx: f32,
    by: f32,
    rad: f32,
    rot: f32,
    alpha: f32,
) {
    if !(rad > 0.25) || !bx.is_finite() || !by.is_finite() || !rot.is_finite() {
        return;
    }
    let ga = (alpha * 256.0).round().clamp(0.0, 256.0) as u32;
    if ga == 0 {
        return;
    }
    let diameter = rad * 2.0;
    let (level, size) = if BILINEAR {
        // smallest mip that is not smaller than the puff: magnification never exceeds 1
        match diameter {
            d if d <= 16.0 => (3, 16usize),
            d if d <= 32.0 => (2, 32),
            d if d <= 64.0 => (1, 64),
            _ => (0, 128),
        }
    } else {
        // nearest sampling wants texel ~ pixel: pick the mip closest in log scale
        match diameter {
            d if d <= 22.6 => (3, 16usize),
            d if d <= 45.2 => (2, 32),
            d if d <= 90.5 => (1, 64),
            _ => (0, 128),
        }
    };
    let mip = &sprite.mips[level];
    let mask = (size - 1) as i32;
    let k = size as f32 / diameter; // texels per buffer pixel
    let (sn, cs) = rot.sin_cos();
    let (dux, dvx) = (k * cs, -k * sn);
    let reach = rad * sprite.rmax + 1.5;
    let j0 = ((by - reach).floor().max(0.0)) as usize;
    let j1 = ((by + reach).ceil().min(bh as f32 - 1.0)).max(-1.0) as i64;
    if j1 < 0 {
        return;
    }
    let half = size as f32 / 2.0;
    for j in j0..=(j1 as usize) {
        let dy = j as f32 + 0.5 - by;
        let c2 = reach * reach - dy * dy;
        if c2 <= 0.0 {
            continue;
        }
        let hw = c2.sqrt();
        let i0 = ((bx - hw - 0.5).ceil().max(0.0)) as i64;
        let i1 = ((bx + hw - 0.5).floor().min(bw as f32 - 1.0)) as i64;
        if i1 < i0 {
            continue;
        }
        let dx0 = i0 as f32 + 0.5 - bx;
        // texel coordinates of the first pixel (bilinear sample position = coordinate - 0.5)
        let u0 = half + k * (cs * dx0 + sn * dy) - 0.5;
        let v0 = half + k * (-sn * dx0 + cs * dy) - 0.5;
        let mut u = (u0 * 65536.0) as i32;
        let mut v = (v0 * 65536.0) as i32;
        let (stepu, stepv) = ((dux * 65536.0) as i32, (dvx * 65536.0) as i32);
        let row = &mut lo[j * bw..(j + 1) * bw];
        for px in &mut row[i0 as usize..=i1 as usize] {
            if !BILINEAR {
                let (x, y) = ((u + 32768) >> 16, (v + 32768) >> 16);
                u += stepu;
                v += stepv;
                let s = mip[(y.clamp(0, mask) as usize) * size + x.clamp(0, mask) as usize];
                if s == 0 {
                    continue;
                }
                let s = scale_packed(s, ga);
                let inv = 255 - (s >> 24);
                *px = s.wrapping_add(scale_packed(*px, inv));
                continue;
            }
            let (x0, y0) = ((u >> 16).clamp(0, mask), (v >> 16).clamp(0, mask));
            let (x1, y1) = ((x0 + 1).min(mask), (y0 + 1).min(mask));
            let (fx, fy) = (((u >> 8) & 255) as u32, ((v >> 8) & 255) as u32);
            u += stepu;
            v += stepv;
            let (r0, r1) = (y0 as usize * size, y1 as usize * size);
            let a = mip[r0 + x0 as usize];
            let b = mip[r0 + x1 as usize];
            let c = mip[r1 + x0 as usize];
            let d = mip[r1 + x1 as usize];
            if (a | b | c | d) == 0 {
                continue;
            }
            let s = lerp_packed(lerp_packed(a, b, fx), lerp_packed(c, d, fx), fy);
            let s = scale_packed(s, ga);
            let inv = 255 - (s >> 24);
            *px = s.wrapping_add(scale_packed(*px, inv));
        }
        let sp = &mut spans[j];
        sp.0 = sp.0.min(i0 as u16);
        sp.1 = sp.1.max(i1 as u16);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mulberry32_matches_reference_sequence() {
        // values produced by the JavaScript reference with seed(12345)
        let mut r = Rng::new(12345);
        let v: Vec<f64> = (0..3).map(|_| r.rnd()).collect();
        assert!(v.iter().all(|x| (0.0..1.0).contains(x)));
        let mut r2 = Rng::new(12345);
        assert_eq!(v[0], r2.rnd());
        assert!((v[0] - 0.9797282677609473).abs() < 1e-12, "{}", v[0]);
        assert!((v[1] - 0.3067522644996643).abs() < 1e-12);
        assert!((v[2] - 0.484205421525985).abs() < 1e-12);
    }

    #[test]
    fn noise_is_in_unit_range_and_deterministic() {
        for k in 0..200 {
            let (x, y) = (k as f64 * 0.37 - 20.0, k as f64 * 0.91 + 3.0);
            let n = noise2(x, y, 1001);
            assert!((0.0..=1.0).contains(&n));
            assert_eq!(n, noise2(x, y, 1001));
            let m = noise3(x, y, k as f64 * 0.1, 31);
            assert!((0.0..=1.0).contains(&m));
        }
    }

    #[test]
    fn fields_have_transparent_corners_and_dense_core() {
        let f = fields();
        for v in 0..VARIANTS {
            assert_eq!(f.alpha[v][0], 0);
            assert_eq!(f.alpha[v][TEX * TEX - 1], 0);
            let centre = f.alpha[v][(TEX / 2) * TEX + TEX / 2];
            assert!(centre > 40, "variant {v} centre alpha {centre}");
            assert!(f.rmax[v] > 0.3 && f.rmax[v] < 1.0);
        }
    }

    #[test]
    fn burst_respects_cap_and_density_zero() {
        let mut s = Smoke::new(1);
        let b = [BurstBox {
            cx: 100.0,
            cy: 100.0,
            hw: 50.0,
            hh: 20.0,
        }];
        assert_eq!(s.burst(&b, 0.0, 0xFFFFFF, 1.0, 0.0, 0), 0);
        assert_eq!(s.burst(&b, 300.0, 0xFFFFFF, 1.0, 0.0, 0), 300);
        assert_eq!(s.burst(&b, 300.0, 0xFFFFFF, 1.0, 0.0, 0), CAP - 300);
        assert_eq!(s.burst(&b, 50.0, 0xFFFFFF, 1.0, 0.0, 0), 0);
        assert_eq!(s.count(), CAP);
    }

    #[test]
    fn puffs_die_within_the_documented_lifetime() {
        let mut s = Smoke::new(1);
        let b = [BurstBox {
            cx: 100.0,
            cy: 100.0,
            hw: 50.0,
            hh: 20.0,
        }];
        s.burst(&b, 100.0, 0x00FFAA, 1.0, 0.75, 0);
        for _ in 0..(2.8 * 60.0) as usize {
            s.update(1.0 / 60.0, 1.0);
        }
        assert_eq!(s.count(), 0);
    }

    #[test]
    fn flow_is_bounded_and_nearly_divergence_free() {
        let (mut max, mut div_max) = (0.0f64, 0.0f64);
        for k in 0..400 {
            let (x, y, t) = (
                k as f64 * 13.7 % 900.0,
                k as f64 * 7.3 % 500.0,
                k as f64 * 0.05,
            );
            let (fx, fy) = curl(x, y, t);
            max = max.max(fx.hypot(fy));
            let h = 1.0;
            let div = (curl(x + h, y, t).0 - curl(x - h, y, t).0 + curl(x, y + h, t).1
                - curl(x, y - h, t).1)
                / (2.0 * h);
            div_max = div_max.max(div.abs());
        }
        assert!(max < 4.0, "flow too strong: {max}");
        assert!(div_max < 0.2, "flow is not divergence free: {div_max}");
    }

    #[test]
    fn puff_waits_fades_in_grows_and_dissolves() {
        let mut s = Smoke::new(7);
        let b = [BurstBox {
            cx: 300.0,
            cy: 300.0,
            hw: 40.0,
            hh: 40.0,
        }];
        s.burst(&b, 1.0, 0xFFFFFF, 1.0, 0.0, 0);
        let p0 = s.puffs[0];
        assert!(p0.age <= 0.0 && p0.alp == 0.0);
        let (mut peak_alpha, mut first_rad, mut last_rad) = (0.0f32, 0.0f32, 0.0f32);
        for _ in 0..200 {
            s.update(1.0 / 60.0, 1.0);
            if let Some(p) = s.puffs.first() {
                if p.age >= 0.0 {
                    if first_rad == 0.0 {
                        first_rad = p.rad;
                    }
                    last_rad = p.rad;
                    peak_alpha = peak_alpha.max(p.alp);
                }
            }
        }
        assert!(peak_alpha > 0.5, "{peak_alpha}");
        assert!(
            last_rad > first_rad * 1.5,
            "puffs must grow: {first_rad} -> {last_rad}"
        );
        assert_eq!(s.count(), 0);
    }

    #[test]
    fn sizes_follow_the_ui_scale_and_seeds_are_repeatable() {
        let b = [BurstBox {
            cx: 0.0,
            cy: 0.0,
            hw: 10.0,
            hh: 10.0,
        }];
        let radius = |u: f64, seed: u32| {
            let mut s = Smoke::new(seed);
            s.burst(&b, 20.0, 0xFFFFFF, u, 0.0, 0);
            s.puffs.iter().map(|p| p.r0).sum::<f32>()
        };
        assert!((radius(2.0, 5) / radius(1.0, 5) - 2.0).abs() < 1e-3);
        assert_eq!(radius(1.0, 5), radius(1.0, 5));
        assert_ne!(radius(1.0, 5), radius(1.0, 6));
    }

    #[test]
    fn render_draws_premultiplied_pixels_and_clears_scratch() {
        let mut s = Smoke::new(3);
        let b = [BurstBox {
            cx: 100.0,
            cy: 100.0,
            hw: 30.0,
            hh: 30.0,
        }];
        s.burst(&b, 40.0, 0x00FFAA, 1.0, 0.0, 0);
        for _ in 0..40 {
            s.update(1.0 / 60.0, 1.0);
        }
        let (x0, y0, x1, y1) = s.bounds(0).unwrap();
        let (ox, oy) = (x0.floor() as i32, y0.floor() as i32);
        let (w, h) = ((x1 - x0).ceil() as usize + 2, (y1 - y0).ceil() as usize + 2);
        let mut first = vec![0u8; w * h * 4];
        s.render(0, ox, oy, w, h, &mut first);
        let mut second = vec![0u8; w * h * 4];
        s.render(0, ox, oy, w, h, &mut second);
        assert_eq!(
            first, second,
            "scratch buffers must be cleared between renders"
        );
        assert!(first.chunks_exact(4).any(|p| p[3] > 50));
        assert!(first
            .chunks_exact(4)
            .all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]));
        assert!(
            s.render(1, ox, oy, w, h, &mut second) == 1,
            "other groups draw nothing"
        );
    }
}
