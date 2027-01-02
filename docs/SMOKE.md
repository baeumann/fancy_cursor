# Smoke system specification

Thick, billowing "car burnout" smoke that rolls out when a toast card, text, pixel sprite, audio visualizer or chat
bubble **appears or its content changes**.  The reference implementation is the `Smoke` module and the trigger code in
`obs/browser_source/overlay-script.js` (HTML canvas).  The native renderer (`rr-render`, tiny-skia, CPU) must follow this
document and look the same *in character*.  Where this file and the JavaScript differ, the JavaScript is the truth;
please report the difference.

`docs/smoke-reference.png` shows frames of the reference (top two rows: toast card, 0.25 / 0.5 / 0.8 / 1.2 / 1.6 / 2.0 s
after the trigger; bottom two rows: a 14-glyph text line, same times).  Match that look: dense, pale grey-white, big
overlapping cauliflower lobes, a slightly darker core, a faint accent-tinted fringe, and a slow dissolve.

Conventions: pixel coordinates have the origin top-left, y grows downwards, "up" is negative y.  All numbers are in
**design pixels** and are multiplied by `u` (the pixel unit, section 3) wherever marked `·u`.  `range(a,b)` is a uniform
random number in `[a, b)`; `rnd()` is uniform in `[0, 1)` from the generator in section 1.  Time is in seconds.

---------------------------------------------------------------------------------------------------------------------

## 1. Deterministic primitives

All arithmetic on texture fields and noise is `f64`; integer arithmetic is `u32` with wrapping.

### 1.1 `rnd()` (mulberry32)

State `a: u32`, initial value `0xC0FFEE` (re-seedable; tests use it).

```
a = a.wrapping_add(0x6D2B79F5)
t = imul(a ^ (a >> 15), 1 | a)                    // imul = wrapping u32 multiply
t = (t.wrapping_add(imul(t ^ (t >> 7), 61 | t))) ^ t
return ((t ^ (t >> 14)) as f64) / 4294967296.0
```

### 1.2 Lattice hash and value noise

```
hash3(x, y, z, s) -> [0,1):          // x,y,z are i32 lattice coords (cast to u32 bit patterns), s is i32
  h = imul(x, 0x27d4eb2d) ^ imul(y, 0x165667b1) ^ imul(z, 0x9e3779b1) ^ imul(s, 0x85ebca6b)
  h ^= h >> 15;  h = imul(h, 0x2c1b3c6d)
  h ^= h >> 12;  h = imul(h, 0x297a2d39)
  h ^= h >> 15
  return h as f64 / 4294967296.0
fade(t) = t^3 (t (6t - 15) + 10)                       // quintic
smooth(a, b, x) = 0 / 1 outside [a,b], else t = (x-a)/(b-a); t*t*(3-2t)   (b <= a: x >= b ? 1 : 0)
noise2(x, y, s): ix=floor(x), iy=floor(y), tx=fade(x-ix), ty=fade(y-iy);
                 corners hash3(ix,iy,0,s) hash3(ix+1,iy,0,s) hash3(ix,iy+1,0,s) hash3(ix+1,iy+1,0,s);
                 bilinear: top = lerp(a,b,tx), bottom = lerp(c,d,tx), result lerp(top,bottom,ty)
noise3(x, y, z, s): same with a third axis (z corner offsets 0/1), trilinear, tz = fade(z - floor(z))
```

---------------------------------------------------------------------------------------------------------------------

## 2. Textures (sprites)

* 6 variants, each `TEX = 128` px square.  Variants 0-3 are **billows**, 4-5 are **wisps** (more ragged, lower density,
  stronger fringe).  Variant `v` uses noise seed `s = 1000 + v`.
* Three **tones** (young, middle, old) and one sprite set per **accent colour** (`#RRGGBB`): 6 × 3 = 18 sprites per
  accent.  Keep an LRU cache of **8** accent sets (the reference builds a set lazily on first use and warms the three
  base fields 150 ms after start-up; generating the fields costs ~60-90 ms in JS, colourising a set ~15 ms).
* Generation is in two steps so a new accent colour is cheap: first three `u8` **fields** per variant are built once
  (`alpha`, `shade`, `fringe`), then every (accent, tone) pair is colourised from them.

### 2.1 Fields (per variant, per texel `i,j` in `0..128`)

```
u = (i+0.5)/128 ; w = (j+0.5)/128 ; x = 2u-1 ; y = 2w-1
r = hypot(x*0.96, y*1.04)
if r >= 1: alpha = shade = fringe = 0                                     (texel stays transparent)
wisp = (v >= 4) ; f0 = wisp ? 4 : 3
// gentle domain warp
wu = u + 0.12*(noise2(3u+5.3, 3w+1.7, s)   - 0.5) + 0.04*(noise2(8u+2.1, 8w+9.4, s+7)  - 0.5)
ww = w + 0.12*(noise2(3u+9.1, 3w+4.2, s+3) - 0.5) + 0.04*(noise2(8u+7.7, 8w+1.3, s+11) - 0.5)
broad  = noise2(wu*f0,    ww*f0,    s+20)
mid    = noise2(wu*f0*2,  ww*f0*2,  s+21)
fine   = noise2(wu*f0*4,  ww*f0*4,  s+22)
detail = noise2(wu*f0*8,  ww*f0*8,  s+23)
dens   = wisp ? smooth(0.30, 0.80, 0.44*broad + 0.30*mid + 0.18*fine + 0.08*detail)
              : smooth(0.20, 0.74, 0.50*broad + 0.30*mid + 0.15*fine + 0.05*detail)
lobes    = noise2(wu*2.2 + 31.0, ww*2.2 + 17.0, s+30)                  // big cauliflower lobes of the outline
edge     = 0.45*lobes + 0.30*broad + 0.15*mid + 0.10*fine
boundary = wisp ? 0.52 + 0.40*edge : 0.50 + 0.38*edge
nr       = r / boundary
falloff  = 1 - smooth(0.30, 1.05, nr)
core     = 1 - smooth(0.0, 0.8, nr)
alpha    = clamp01(falloff * (0.28 + 0.62*dens));  if wisp: alpha *= 0.8
light    = clamp01(0.5 - 0.10*x - 0.12*y)
shade    = clamp01(0.08 + 0.45*core*(0.4 + 0.6*dens) + 0.14*(0.5 - light))     // 0 = pale, 1 = dark core
fringe   = clamp01(smooth(0.6, 1.05, nr)*0.8 + (1-dens)*0.25*smooth(0.4, 1.0, nr));  if wisp: fringe = clamp01(fringe + 0.25*(1-dens))
store round(alpha*255), round(shade*255), round(fringe*255)
```

### 2.2 Colour ramp (colourising a sprite)

```
PALE  = (240, 242, 246)
DARK  = tone0 (100,104,114)   tone1 (124,128,138)   tone2 (154,158,168)         // young -> old gets paler
edge  = PALE + (accent - PALE) * 0.6                                             // pastel accent, never saturated
for each texel: t = shade/255 ; f = fringe/255
   smoke = PALE + (DARK[tone] - PALE) * t
   rgb   = smoke*(1-f) + edge*f                       // fringe/thin wisps lean to the accent colour
   a     = alpha/255
```

The result is **straight** (non-premultiplied) RGBA; premultiply when uploading to a tiny-skia `Pixmap`.  A puff chooses
its tone by progress (section 4): `p < 0.28 -> 0`, `p < 0.62 -> 1`, else `2`.  Core texels are therefore a little
darker/denser while a puff is young; the cloud lightens as it dissolves.  The accent only shows at fringes and in thin
wisps: with a pure-white accent the smoke is neutral grey-white.

---------------------------------------------------------------------------------------------------------------------

## 3. Triggers, anchors, counts

A burst is described by: a list of **boxes** `(cx, cy, hw, hh)` in canvas pixels (centre and half extents; `hw`/`hh`
clamped to >= 1), a requested puff count, an accent colour, the pixel unit `u` and a `perimeter` share.

`u = clamp(ui_scale, 0.75, 2) * profile_scale * canvas_scale_x` in the browser source (`canvas_scale_x` = canvas width /
output width).  In the desktop renderer use `ui_scale` of the overlay (`profile_scale` is 1 there).

`density = clamp(profile.particle_density, 0, 2)` (default 1).  `requested = base_count * density * load` where
`load = 1` (browser source only: a safety valve that lowers `load` down to 0.4 while frames are late; the native
renderer may use its own equivalent or fix `load = 1`).  `n = min(round(requested), CAP - live_count)`; if `density == 0`
nothing is emitted.  **Bursts never replace live puffs**: when the pool is full the remainder is dropped.

Content that is already on screen when the renderer first receives state (page load / start-up) does **not** trigger.
Triggers fire when the "key" below changes to a non-empty value; hiding then re-showing re-triggers.

| Source | Trigger key (change => burst) | Boxes | Base count | `perimeter` | Accent |
|---|---|---|---|---|---|
| Toast card | `label ‖ title or text ‖ time ‖ color` (toast present) | one box = the card rectangle | 170 | 0.75 | toast colour (`#00FFAA`) |
| Ring text | text string, only while visible with nodes | one per glyph, centred on the glyph: `hw = 0.35*font`, `hh = 0.5*font` | `clamp(glyphs*4, 60, 160)` | 0 | ring colour (`#00FFAA`) |
| Horizontal text | concatenated characters, while visible | one per glyph, font = `14*ui_scale*canvas_scale*profile_scale`, same half extents | `clamp(glyphs*5, 60, 150)` | 0 | text colour (`#FFFFFF`) |
| Pixel sprite | `rows ‖ palette ‖ pixel_size ‖ pixel count`, while visible (wobble positions are not part of the key) | one per sprite pixel, half extent = half the pixel size | `clamp(pixels*3, 60, 160)` | 0 | colour of the first pixel (`#DCEBFF`) |
| Audio visualizer | visible transitions off -> on | one box around all cells (+ one cell size of padding) | 60 | 0.3 | last bar block colour (`#37BFFF`) |
| Visualizer bass beat | low bands jump above their running average (at most every 0.28 s) | tops of the tall bars | 4-5 | 0.3 | block colour |
| Chat bubble | `username ‖ message ‖ color` + duplicate index; every bubble not present in the previous state | one per new bubble (bubble rectangle) | `min(200, 90 * new_bubbles)` (one burst for all new bubbles of that update) | 0.6 | colour of the newest new bubble (`#55B9FF`) |

Notes:
* Ring/horizontal/pixel/chat boxes are computed at trigger time from the *current* (smoothed) cursor position plus the
  layer node offsets; smoke then stays in canvas space (it does not follow the cursor).
* Plain server dust (`particles` entries without `soft`) is unrelated and still drawn as dots; `soft` puffs sent by the
  server are ignored by the browser source.
* z-order: smoke is drawn **behind** every other layer (ring, text, sprite, visualizer, chat, toast) so the content stays
  readable; click ripples and the plain dust come after the smoke.
* Accent colours must be `#RRGGBB`; anything else falls back to the source's default above.

---------------------------------------------------------------------------------------------------------------------

## 4. Particles

Pool: `CAP = 480` puffs (live + still waiting for release), structure-of-arrays, **no allocation per frame**.
`MAX_ANCHORS = 192` boxes per burst (extra boxes are ignored).  Order in the pool is spawn order; dead puffs are removed
with a stable compaction so that older puffs are drawn first.

### 4.1 Spawn (puff index `i = 0..n-1`)

`wisp = (i % 5 == 3)` (20 % wisps).  Let `G` = centroid of the boxes weighted by box area (`hw*hh`).  Random draws occur
**in this order** (identical order makes seeded runs comparable):

1. `pick = rnd()*total_area`; walk the boxes subtracting each area, first with `pick <= 0` (else the last) wins.
2. `rnd() < perimeter`?
   * yes (outline): `rnd()*(hw+hh) < hw` ? top/bottom: `px = cx + (2*rnd()-1)*hw`, `py = cy + (rnd()<0.5 ? -hh : hh)`;
     else left/right: `px = cx + (rnd()<0.5 ? -hw : hw)`, `py = cy + (2*rnd()-1)*hh`  (evaluate `px` first)
   * no (interior): `px = cx + (2*rnd()-1)*hw`, `py = cy + (2*rnd()-1)*hh`.
3. `angle = atan2(py-G.y, px-G.x)` (outward from the burst centre; if the distance is < 0.001 use `rnd()*2π`), then
   `angle += perimeter >= 0.5 ? range(-0.7, 0.7) : range(-1.6, 1.6)` (glyph bursts scatter wider than card bursts).
4. `speed = (wisp ? range(130,230) : range(70,150)) · u`.
5. `vx = cos(angle)*speed` ; `vy = sin(angle)*speed - range(20,60)·u` (extra upward kick).
6. `age = -rnd()*0.25` (**release window 0.25 s**: the puff is invisible and frozen until its age reaches 0; this makes the
   burst look like a continuous exhaust instead of a pop).
7. `life = wisp ? range(1.5, 2.1) : range(1.7, 2.5)`.
8. `r0 = (wisp ? range(14,22) : range(24,40))·u` ; `r1 = r0 * (wisp ? range(2.4,4.0) : range(2.0,3.4))` — i.e. puffs
   grow **2-4x** in radius.  "Radius" is the half size of the whole 128 px sprite (the visible cloud is ~0.6-0.9 of it).
9. `peak = wisp ? range(0.30,0.55) : range(0.55,0.80)` (alpha).
10. `turb = (wisp ? range(110,170) : range(70,120))·u` (px/s swirl amplitude).
11. `buoy = range(80,150)·u` (px/s², upward acceleration).
12. `spin = (rnd()<0.5 ? -1 : 1) * (wisp ? range(0.8,2.2) : range(0.3,1.2))` rad/s.
13. `rotation = rnd()*2π`.
14. `variant = wisp ? 4 + floor(rnd()*2) : floor(rnd()*4)`.

Total lifetime of a burst: `0.25 + 2.5 = 2.75 s` at most (every puff dies at `age >= life`).  The browser source
calls `update` only when a frame is drawn, with `dt = clamp(frame delta, 0, 0.05)`.

### 4.2 Update per frame (`dt`, global smoke `clock += dt`)

```
drag = exp(-1.7 * dt)
for each puff:
  age += dt
  if age < 0: alpha = 0; continue                       // still waiting
  p = age / life ; if p >= 1: remove
  vx *= drag ; vy = vy*drag - buoy*dt                   // buoyancy accelerates upwards, drag caps the speed
  (fx, fy) = curl(x/u, y/u, clock)                      // section 4.3
  swirl = turb * (0.4 + 0.6*smooth(0, 0.5, p))          // swirl grows as the puff leaves the emitter
  x += (vx + fx*swirl)*dt ; y += (vy + fy*swirl)*dt
  rotation += spin*dt
  radius = r0 + (r1-r0) * (1 - (1-p)^2.2)               // size curve: fast "roll out", then slow expansion
  alpha  = peak * smooth(0, 0.08, p) * (1 - smooth(0.30, 1.0, p))^1.3   // opacity curve
  tone   = p < 0.28 ? 0 : p < 0.62 ? 1 : 2
```

Opacity curve: reaches `peak` at p = 0.08 (~0.15 s), falls through ~50 % at p ~ 0.62 and reaches 0 at p = 1.
Size curve: at `p = 0.25` the puff has done 50 % of its growth; at `p = 0.5` 78 %.

### 4.3 Curl noise (swirl)

A divergence-free flow: the curl of a time-varying two-octave value-noise stream function.

```
psi(x, y, t) = 0.65 * noise3(x/150,        y/150,        t*0.55,       31)
             + 0.35 * noise3(x/60 + 17.3,  y/60 + 5.9,   t*0.9 + 3.1,  47)
e = 0.75
fx =  (psi(x, y+e, t) - psi(x, y-e, t)) / (2e) * 40
fy = -(psi(x+e, y, t) - psi(x-e, y, t)) / (2e) * 40
```
Inputs are in design pixels (`x/u`, `y/u`) so the swirl scale follows the overlay scale.  Typical `|f|` is 0.3-1;
the velocity added to a puff is `f * swirl` (so 20-120 px/s at `u = 1`).  The field is shared by all puffs, so
neighbouring puffs move coherently like one rolling mass.

---------------------------------------------------------------------------------------------------------------------

## 5. Drawing

For every puff with `age >= 0` and `alpha >= 0.012`, in pool order:

```
s  = 2*radius / 128
transform = [ cos(rot)*s  sin(rot)*s  -sin(rot)*s  cos(rot)*s  x  y ]       // canvas (a b c d e f)
paint opacity (globalAlpha) = alpha
draw sprite[accent][tone][variant] with its centre (64, 64) at (x, y)
```

* Blend mode: ordinary **source-over** with premultiplied alpha.  No additive blending, no gradients.
* Sampling: bilinear.  A puff starts at ~28-80 px diameter (u = 1) from a 128 px sprite; if you see aliasing when
  minifying, pre-build a 64 px copy and use it while `2*radius < 64`.  The noise is smooth, so nothing else is needed.
* The reference draws the smoke before everything else in the frame (section 3, z-order).

---------------------------------------------------------------------------------------------------------------------

## 6. Caps and idle cost

* `CAP = 480` puffs, `MAX_ANCHORS = 192` boxes per burst, `MAX_SETS = 8` accent sprite sets, 18 sprites of 128x128x4 B
  = 1.1 MB per set (about 9 MB worst case) plus 295 kB of base fields.
* Three simultaneous toast-sized bursts (3 x 170) already fill the pool; this is intended.
* Idle: with zero live puffs, no visible layers, no ripples and no active events, the frame does no canvas work at all
  (the canvas is cleared once when it becomes empty).  The simulation step with 480 puffs costs about 0.3 ms.
* Native renderer: a burst's damage rectangle is the union of puff bounding boxes (`x ± radius`), so it can use the same
  dirty-rect rendering as other layers; nothing should be allocated per frame.

---------------------------------------------------------------------------------------------------------------------

## 7. Verification of the reference

`obs/tests/` contains the harness (needs Node + `playwright` + Chrome: `NODE_PATH=<global node_modules> node smoke_shots.js toast`):

* `smoke_shots.js` - runs the engine deterministically (seed 12345, fixed `dt = 1/60`) and writes frames at 0.1 ... 2.8 s.
* `tex_sheet.js` - draws the 3 x 6 sprite sheet of an accent set.
* `perf.js` - 480 puffs: update 0.3 ms; draw cost is dominated by the (software) rasteriser of headless Chrome.
* `e2e.js` - runs the real `index.html`/`overlay-script.js` against a mock `/v1/source/state` and checks that toast, chat
  and ring triggers produce smoke, that the idle canvas is empty and that server `soft` puffs are ignored.

To compare the Rust output with the reference: render a burst with the same inputs
(`seed(12345)`, one box `(560, 260, 195, 56)`, 170 puffs, accent `#00FFAA`, `u = 1`, `perimeter 0.75`; and a text line of
14 boxes `(150 + 13k, 300, 5, 8)`, 70 puffs, accent `#FFFFFF`, `perimeter 0`) and compare silhouette size, density and
colour at 0.25 / 0.5 / 0.8 / 1.2 / 1.6 / 2.0 s against `docs/smoke-reference.png`.  Bit-exactness is not required (the
random call order above makes seeded comparisons possible, but float rounding of `Float32` pools will differ slightly).
