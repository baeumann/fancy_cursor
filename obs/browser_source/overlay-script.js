(() => {
  'use strict';

  // OBS Browser Source is a genuine alpha surface. Every frame begins with a
  // clear to transparent pixels; there is no colour key and no desktop capture.
  const canvas = document.getElementById('overlay');
  const status = document.getElementById('status');
  const ctx = canvas.getContext('2d', { alpha: true, desynchronized: true });
  const API = `${location.origin}/v1`;
  const clickRipples = [];
  const playedEvents = new Set();
  let state = null;
  let pollBusy = false;
  let cursor = { x: 0, y: 0, tx: 0, ty: 0, ready: false };
  let previousButtons = new Set();
  let lastFrame = 0;
  let lastHeartbeat = 0;
  let fpsFrames = 0;
  let fpsStarted = performance.now();
  let fps = 0;
  let audioContext = null;

  const clamp = (value, min, max) => Math.max(min, Math.min(max, value));
  const colorOr = (value, fallback = '#00FFAA') => /^#[0-9a-f]{3}([0-9a-f]{3})?$/i.test(String(value || '')) ? value : fallback;

  // ---------------------------------------------------------------------------
  // Smoke: thick, billowing "car burnout" smoke that rolls out whenever a toast
  // card, text, pixel sprite or chat bubble appears or changes.
  //
  // * Pre-rendered noise puff textures (128x128) are cached in offscreen canvases
  //   and drawn with drawImage, rotated and scaled, with plain source-over alpha.
  // * Particles live in a fixed pool of typed arrays: nothing is allocated per
  //   frame and the pool is capped, so a flood of events cannot grow memory.
  // * docs/SMOKE.md is the exact specification; the native renderer follows it.
  // ---------------------------------------------------------------------------
  const Smoke = (() => {
    const TEX = 128;                 // sprite size in px
    const VARIANTS = 6;              // 0..3 billows, 4..5 wisps
    const BILLOW_VARIANTS = 4;
    const TONES = 3;                 // young / middle-aged / old colour tone
    const CAP = 480;                 // maximum live + waiting puffs
    const MAX_ANCHORS = 192;
    const MAX_SETS = 8;              // cached accent colour sprite sets
    const DRAG = 1.7;                // 1/s, velocity decay exp(-DRAG*dt)
    const RELEASE_WINDOW = 0.25;     // s, puffs of one burst are released over this time
    const FLOW_K = 40;               // curl flow gain (dimensionless flow ~0.7)

    // -- deterministic random numbers (mulberry32) and lattice noise ----------
    let rngState = 0xC0FFEE;
    function seed(value) { rngState = value >>> 0; }
    function rnd() {
      rngState = (rngState + 0x6D2B79F5) >>> 0;
      let t = Math.imul(rngState ^ (rngState >>> 15), 1 | rngState);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    }
    const range = (a, b) => a + (b - a) * rnd();

    function hash3(x, y, z, s) {
      let h = Math.imul(x | 0, 0x27d4eb2d) ^ Math.imul(y | 0, 0x165667b1) ^ Math.imul(z | 0, 0x9e3779b1) ^ Math.imul(s | 0, 0x85ebca6b);
      h ^= h >>> 15; h = Math.imul(h, 0x2c1b3c6d);
      h ^= h >>> 12; h = Math.imul(h, 0x297a2d39);
      h ^= h >>> 15;
      return (h >>> 0) / 4294967296;
    }
    const fade = t => t * t * t * (t * (t * 6 - 15) + 10);
    const smooth = (a, b, x) => {
      if (b <= a) return x >= b ? 1 : 0;
      const t = x <= a ? 0 : x >= b ? 1 : (x - a) / (b - a);
      return t * t * (3 - 2 * t);
    };
    const unit = x => (x < 0 ? 0 : x > 1 ? 1 : x);
    function noise2(x, y, s) {
      const fx = Math.floor(x), fy = Math.floor(y);
      const tx = fade(x - fx), ty = fade(y - fy);
      const a = hash3(fx, fy, 0, s), b = hash3(fx + 1, fy, 0, s);
      const c = hash3(fx, fy + 1, 0, s), d = hash3(fx + 1, fy + 1, 0, s);
      const top = a + (b - a) * tx, bottom = c + (d - c) * tx;
      return top + (bottom - top) * ty;
    }
    function noise3(x, y, z, s) {
      const fx = Math.floor(x), fy = Math.floor(y), fz = Math.floor(z);
      const tx = fade(x - fx), ty = fade(y - fy), tz = fade(z - fz);
      const a0 = hash3(fx, fy, fz, s), b0 = hash3(fx + 1, fy, fz, s), c0 = hash3(fx, fy + 1, fz, s), d0 = hash3(fx + 1, fy + 1, fz, s);
      const a1 = hash3(fx, fy, fz + 1, s), b1 = hash3(fx + 1, fy, fz + 1, s), c1 = hash3(fx, fy + 1, fz + 1, s), d1 = hash3(fx + 1, fy + 1, fz + 1, s);
      const l0 = (a0 + (b0 - a0) * tx), m0 = (c0 + (d0 - c0) * tx);
      const l1 = (a1 + (b1 - a1) * tx), m1 = (c1 + (d1 - c1) * tx);
      const p0 = l0 + (m0 - l0) * ty, p1 = l1 + (m1 - l1) * ty;
      return p0 + (p1 - p0) * tz;
    }

    // -- sprite textures -------------------------------------------------------
    // Base fields per variant (alpha, shade, fringe), generated once; colourised
    // per accent colour and tone into canvases on demand.
    const fieldAlpha = [], fieldShade = [], fieldFringe = [];
    let fieldsReady = false;
    function buildFields() {
      for (let v = 0; v < VARIANTS; v++) {
        const alphaF = new Uint8Array(TEX * TEX), shadeF = new Uint8Array(TEX * TEX), fringeF = new Uint8Array(TEX * TEX);
        const s = 1000 + v, wisp = v >= BILLOW_VARIANTS;
        const f0 = wisp ? 4 : 3;
        for (let j = 0; j < TEX; j++) {
          const w = (j + 0.5) / TEX, y = w * 2 - 1;
          for (let i = 0; i < TEX; i++) {
            const u = (i + 0.5) / TEX, x = u * 2 - 1;
            const r = Math.hypot(x * 0.96, y * 1.04);
            const k = j * TEX + i;
            if (r >= 1) continue;
            const wu = u + 0.12 * (noise2(u * 3 + 5.3, w * 3 + 1.7, s) - 0.5) + 0.04 * (noise2(u * 8 + 2.1, w * 8 + 9.4, s + 7) - 0.5);
            const ww = w + 0.12 * (noise2(u * 3 + 9.1, w * 3 + 4.2, s + 3) - 0.5) + 0.04 * (noise2(u * 8 + 7.7, w * 8 + 1.3, s + 11) - 0.5);
            const broad = noise2(wu * f0, ww * f0, s + 20);
            const mid = noise2(wu * f0 * 2, ww * f0 * 2, s + 21);
            const fine = noise2(wu * f0 * 4, ww * f0 * 4, s + 22);
            const detail = noise2(wu * f0 * 8, ww * f0 * 8, s + 23);
            const dens = wisp
              ? smooth(0.30, 0.80, 0.44 * broad + 0.30 * mid + 0.18 * fine + 0.08 * detail)
              : smooth(0.20, 0.74, 0.50 * broad + 0.30 * mid + 0.15 * fine + 0.05 * detail);
            const lobes = noise2(wu * 2.2 + 31.0, ww * 2.2 + 17.0, s + 30);   // big cauliflower lobes of the outline
            const edge = 0.45 * lobes + 0.30 * broad + 0.15 * mid + 0.10 * fine;
            const boundary = wisp ? 0.52 + 0.40 * edge : 0.50 + 0.38 * edge;
            const nr = r / boundary;
            const falloff = 1 - smooth(0.30, 1.05, nr);
            const core = 1 - smooth(0, 0.8, nr);
            let alpha = unit(falloff * (0.28 + 0.62 * dens));
            if (wisp) alpha *= 0.8;
            const light = unit(0.5 - 0.10 * x - 0.12 * y);
            const shade = unit(0.08 + 0.45 * core * (0.4 + 0.6 * dens) + 0.14 * (0.5 - light));
            let fringe = unit(smooth(0.6, 1.05, nr) * 0.8 + (1 - dens) * 0.25 * smooth(0.4, 1.0, nr));
            if (wisp) fringe = unit(fringe + 0.25 * (1 - dens));
            alphaF[k] = Math.round(alpha * 255);
            shadeF[k] = Math.round(shade * 255);
            fringeF[k] = Math.round(fringe * 255);
          }
        }
        fieldAlpha.push(alphaF); fieldShade.push(shadeF); fieldFringe.push(fringeF);
      }
      fieldsReady = true;
    }

    const PALE = [240, 242, 246];
    const DARK = [[100, 104, 114], [124, 128, 138], [154, 158, 168]];   // per tone (young .. old)
    const ACCENT_MIX = 0.6;                                           // accent strength of fringe colour
    const sets = new Map();                                            // '#RRGGBB' -> sprite set (LRU)
    let scratch = null;
    function makeSet(rgb) {
      if (!fieldsReady) buildFields();
      if (!scratch) scratch = new ImageData(TEX, TEX);
      const edge = [0, 1, 2].map(c => PALE[c] + (rgb[c] - PALE[c]) * ACCENT_MIX);
      const canvases = [];
      for (let tone = 0; tone < TONES; tone++) {
        const dark = DARK[tone];
        for (let v = 0; v < VARIANTS; v++) {
          const a = fieldAlpha[v], sh = fieldShade[v], fr = fieldFringe[v], data = scratch.data;
          for (let k = 0, o = 0; k < TEX * TEX; k++, o += 4) {
            const t = sh[k] / 255, f = fr[k] / 255;
            data[o]     = (PALE[0] + (dark[0] - PALE[0]) * t) * (1 - f) + edge[0] * f;
            data[o + 1] = (PALE[1] + (dark[1] - PALE[1]) * t) * (1 - f) + edge[1] * f;
            data[o + 2] = (PALE[2] + (dark[2] - PALE[2]) * t) * (1 - f) + edge[2] * f;
            data[o + 3] = a[k];
          }
          const canvas = document.createElement('canvas');
          canvas.width = canvas.height = TEX;
          canvas.getContext('2d').putImageData(scratch, 0, 0);
          canvases.push(canvas);
        }
      }
      return canvases;
    }
    function setFor(hex) {
      let set = sets.get(hex);
      if (set) { sets.delete(hex); sets.set(hex, set); return set; }
      const m = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(hex) || /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec('#00FFAA');
      set = makeSet([parseInt(m[1], 16), parseInt(m[2], 16), parseInt(m[3], 16)]);
      sets.set(hex, set);
      if (sets.size > MAX_SETS) sets.delete(sets.keys().next().value);
      return set;
    }

    // -- particle pool -----------------------------------------------------------
    const X = new Float32Array(CAP), Y = new Float32Array(CAP), VX = new Float32Array(CAP), VY = new Float32Array(CAP);
    const AGE = new Float32Array(CAP), LIFE = new Float32Array(CAP), R0 = new Float32Array(CAP), R1 = new Float32Array(CAP);
    const PEAK = new Float32Array(CAP), TURB = new Float32Array(CAP), BUOY = new Float32Array(CAP), SPIN = new Float32Array(CAP);
    const ROT = new Float32Array(CAP), RAD = new Float32Array(CAP), ALP = new Float32Array(CAP);
    const VAR = new Uint8Array(CAP), TONE = new Uint8Array(CAP);
    const SET = new Array(CAP).fill(null);
    let count = 0, clock = 0;

    function copySlot(from, to) {
      X[to] = X[from]; Y[to] = Y[from]; VX[to] = VX[from]; VY[to] = VY[from]; AGE[to] = AGE[from]; LIFE[to] = LIFE[from];
      R0[to] = R0[from]; R1[to] = R1[from]; PEAK[to] = PEAK[from]; TURB[to] = TURB[from]; BUOY[to] = BUOY[from];
      SPIN[to] = SPIN[from]; ROT[to] = ROT[from]; RAD[to] = RAD[from]; ALP[to] = ALP[from]; VAR[to] = VAR[from];
      TONE[to] = TONE[from]; SET[to] = SET[from];
    }

    // anchor boxes of the burst being assembled: cx, cy, half width, half height
    const boxes = new Float32Array(MAX_ANCHORS * 4);
    let boxCount = 0;
    function begin() { boxCount = 0; }
    function addBox(cx, cy, hw, hh) {
      if (boxCount >= MAX_ANCHORS) return;
      const o = boxCount * 4;
      boxes[o] = cx; boxes[o + 1] = cy; boxes[o + 2] = Math.max(1, hw); boxes[o + 3] = Math.max(1, hh);
      boxCount++;
    }

    // Release `requested` puffs over RELEASE_WINDOW from the collected boxes.
    // u = pixel unit (ui scale * profile scale * canvas scale), perimeter = share
    // of puffs that start on the box outline (cards) instead of inside it (glyphs).
    function burst(requested, hex, u, perimeter) {
      if (!boxCount || requested <= 0 || !(u > 0)) return 0;
      const n = Math.min(Math.round(requested), CAP - count);
      if (n <= 0) return 0;
      const set = setFor(hex);
      let gx = 0, gy = 0, totalWeight = 0;
      for (let b = 0; b < boxCount; b++) {
        const o = b * 4, w = boxes[o + 2] * boxes[o + 3];
        gx += boxes[o] * w; gy += boxes[o + 1] * w; totalWeight += w;
      }
      gx /= totalWeight; gy /= totalWeight;
      for (let i = 0; i < n; i++) {
        const k = count++;
        const wisp = i % 5 === 3;
        // pick a box proportionally to its area (uniform when all boxes are equal)
        let pick = rnd() * totalWeight, b = 0;
        for (; b < boxCount - 1; b++) {
          pick -= boxes[b * 4 + 2] * boxes[b * 4 + 3];
          if (pick <= 0) break;
        }
        const o = b * 4, cx = boxes[o], cy = boxes[o + 1], hw = boxes[o + 2], hh = boxes[o + 3];
        let px, py;
        if (rnd() < perimeter) {
          // point on the rectangle outline, proportional to side length
          if (rnd() * (hw + hh) < hw) { px = cx + (rnd() * 2 - 1) * hw; py = cy + (rnd() < 0.5 ? -hh : hh); }
          else { px = cx + (rnd() < 0.5 ? -hw : hw); py = cy + (rnd() * 2 - 1) * hh; }
        } else {
          px = cx + (rnd() * 2 - 1) * hw; py = cy + (rnd() * 2 - 1) * hh;
        }
        let dx = px - gx, dy = py - gy;
        const len = Math.hypot(dx, dy);
        let angle = len > 1e-3 ? Math.atan2(dy, dx) : rnd() * Math.PI * 2;
        angle += perimeter >= 0.5 ? range(-0.7, 0.7) : range(-1.6, 1.6);   // glyph bursts scatter wider than card bursts
        const speed = (wisp ? range(130, 230) : range(70, 150)) * u;
        X[k] = px; Y[k] = py;
        VX[k] = Math.cos(angle) * speed;
        VY[k] = Math.sin(angle) * speed - range(20, 60) * u;
        AGE[k] = -rnd() * RELEASE_WINDOW;
        LIFE[k] = wisp ? range(1.5, 2.1) : range(1.7, 2.5);
        R0[k] = (wisp ? range(14, 22) : range(24, 40)) * u;
        R1[k] = R0[k] * (wisp ? range(2.4, 4.0) : range(2.0, 3.4));
        PEAK[k] = wisp ? range(0.30, 0.55) : range(0.55, 0.80);
        TURB[k] = (wisp ? range(110, 170) : range(70, 120)) * u;
        BUOY[k] = range(80, 150) * u;
        SPIN[k] = (rnd() < 0.5 ? -1 : 1) * (wisp ? range(0.8, 2.2) : range(0.3, 1.2));
        ROT[k] = rnd() * Math.PI * 2;
        VAR[k] = wisp ? BILLOW_VARIANTS + Math.floor(rnd() * (VARIANTS - BILLOW_VARIANTS)) : Math.floor(rnd() * BILLOW_VARIANTS);
        RAD[k] = R0[k]; ALP[k] = 0; TONE[k] = 0; SET[k] = set;
      }
      return n;
    }

    // Divergence-free swirl: curl of a two-octave, time-varying value noise.
    const flow = new Float64Array(2);
    function psi(x, y, t) {
      return 0.65 * noise3(x * (1 / 150), y * (1 / 150), t * 0.55, 31)
           + 0.35 * noise3(x * (1 / 60) + 17.3, y * (1 / 60) + 5.9, t * 0.9 + 3.1, 47);
    }
    function curl(x, y, t) {
      const e = 0.75;
      flow[0] = (psi(x, y + e, t) - psi(x, y - e, t)) / (2 * e) * FLOW_K;
      flow[1] = -(psi(x + e, y, t) - psi(x - e, y, t)) / (2 * e) * FLOW_K;
    }

    function update(dt, u) {
      if (!count) return;
      clock += dt;
      const drag = Math.exp(-DRAG * dt);
      let j = 0;
      for (let i = 0; i < count; i++) {
        const age = AGE[i] + dt;
        let alive = true;
        if (age < 0) {
          AGE[i] = age; ALP[i] = 0;
        } else {
          const p = age / LIFE[i];
          if (p >= 1) alive = false;
          else {
            AGE[i] = age;
            VX[i] *= drag;
            VY[i] = VY[i] * drag - BUOY[i] * dt;
            curl(X[i] / u, Y[i] / u, clock);
            const swirl = TURB[i] * (0.4 + 0.6 * smooth(0, 0.5, p));
            X[i] += (VX[i] + flow[0] * swirl) * dt;
            Y[i] += (VY[i] + flow[1] * swirl) * dt;
            ROT[i] += SPIN[i] * dt;
            const g = 1 - Math.pow(1 - p, 2.2);
            RAD[i] = R0[i] + (R1[i] - R0[i]) * g;
            ALP[i] = PEAK[i] * smooth(0, 0.08, p) * Math.pow(1 - smooth(0.30, 1.0, p), 1.3);
            TONE[i] = p < 0.28 ? 0 : p < 0.62 ? 1 : 2;
          }
        }
        if (alive) { if (j !== i) copySlot(i, j); j++; }
      }
      for (let i = j; i < count; i++) SET[i] = null;
      count = j;
    }

    function draw(ctx) {
      for (let i = 0; i < count; i++) {
        const a = ALP[i];
        if (a < 0.012 || AGE[i] < 0) continue;
        const s = RAD[i] * 2 / TEX, c = Math.cos(ROT[i]) * s, n = Math.sin(ROT[i]) * s;
        ctx.setTransform(c, n, -n, c, X[i], Y[i]);
        ctx.globalAlpha = a;
        ctx.drawImage(SET[i][TONE[i] * VARIANTS + VAR[i]], -TEX / 2, -TEX / 2);
      }
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.globalAlpha = 1;
    }

    return {
      begin, addBox, burst, update, draw, seed,
      get count() { return count; },
      reset() { for (let i = 0; i < count; i++) SET[i] = null; count = 0; clock = 0; },
      warm() { if (!fieldsReady) buildFields(); },
      _internal: { TEX, VARIANTS, TONES, CAP, setFor, noise2, noise3, hash3, rnd },
    };
  })();
  // Build the sprite fields shortly after load so the first burst does not stall a frame.
  setTimeout(() => Smoke.warm(), 150);
  // Test hook for the standalone smoke harness (docs/SMOKE.md): expose the engine and stop here.
  if (window.__RR_SMOKE_TEST__) { window.__rrSmoke = Smoke; return; }

  // ---------------------------------------------------------------------------
  // Smoke triggers: a burst plays when a toast card, ring/horizontal text, pixel
  // sprite, visualizer or chat bubble appears or its content changes. Content that
  // is already on screen when the page first receives state does not trigger.
  // ---------------------------------------------------------------------------
  const trigger = { beats: 0, primed: false, state: null, toast: '', ring: '', horizontal: '', pixel: '', visualizer: false, chat: new Set(), chatNext: new Set() };
  const toastBox = { x: 0, y: 0, width: 0, height: 0, unitX: 1, unitY: 1 };
  let smokeClock = 0;
  let canvasClean = false;

  function toastGeometry(layers, profileScale, scaleX, scaleY) {
    const uiScale = clamp(Number(layers.ui_scale || 1), .75, 2);
    const unitX = uiScale * profileScale * scaleX;
    const unitY = uiScale * profileScale * scaleY;
    const width = Math.min(390 * unitX, Math.max(280 * unitX, canvas.width - 40 * unitX));
    toastBox.unitX = unitX;
    toastBox.unitY = unitY;
    toastBox.width = width;
    toastBox.height = 112 * unitY;
    toastBox.x = Math.max(20 * unitX, canvas.width - width - 28 * unitX);
    toastBox.y = 28 * unitY;
    return toastBox;
  }

  function accentOf(value, fallback) {
    return /^#[0-9a-f]{6}$/i.test(String(value || '')) ? String(value).toUpperCase() : fallback;
  }

  // Browser-source only safety valve: on a CPU-rasterised canvas a dense burst can
  // slow the frame rate, so new bursts shrink (down to 40 %) while frames run late.
  let smokeLoad = 1;
  let lateFrames = 0;
  function trackSmokeLoad(frameMs, targetMs) {
    if (Smoke.count === 0) { lateFrames = 0; smokeLoad = Math.min(1, smokeLoad + .01); return; }
    if (frameMs > targetMs * 1.8) lateFrames = Math.min(30, lateFrames + 1); else lateFrames = Math.max(0, lateFrames - 1);
    if (lateFrames >= 10) smokeLoad = Math.max(.4, smokeLoad - .05);
  }

  function smokeBurst(count, hex, unit, perimeter, density) {
    Smoke.burst(count * density * smokeLoad, hex, unit, perimeter);
  }

  function detectSmokeTriggers(layers, profile, profileScale, scaleX, scaleY) {
    if (trigger.state === state) return;
    trigger.state = state;
    const prime = !trigger.primed;
    trigger.primed = true;
    const density = clamp(Number(profile.particle_density ?? 1), 0, 2);
    const unit = clamp(Number(layers.ui_scale || 1), .75, 2) * profileScale * scaleX;
    const emit = !prime && density > 0;

    // toast card: one wide box, most puffs start on its outline so the card stays readable
    const toast = layers.toast;
    const toastKey = toast ? [toast.label, toast.title || toast.text, toast.time, toast.color].join('\u0001') : '';
    if (emit && toastKey && toastKey !== trigger.toast) {
      const box = toastGeometry(layers, profileScale, scaleX, scaleY);
      Smoke.begin();
      Smoke.addBox(box.x + box.width / 2, box.y + box.height / 2, box.width / 2, box.height / 2);
      smokeBurst(170, accentOf(toast.color, '#00FFAA'), unit, 0.75, density);
    }
    trigger.toast = toastKey;

    // ring text (one box per glyph)
    const ring = layers.ring || {};
    const ringNodes = Array.isArray(ring.nodes) ? ring.nodes : [];
    const ringKey = ring.visible && ring.text && ringNodes.length ? String(ring.text) : '';
    if (emit && ringKey && ringKey !== trigger.ring) {
      const fontSize = Math.max(6, Number(ring.font_size || 12) * scaleX * profileScale);
      Smoke.begin();
      for (const node of ringNodes) {
        Smoke.addBox(cursor.x + Number(node.x || 0) * scaleX * profileScale, cursor.y + Number(node.y || 0) * scaleY * profileScale, fontSize * .35, fontSize * .5);
      }
      smokeBurst(clamp(ringNodes.length * 4, 60, 160), accentOf(ring.color, '#00FFAA'), unit, 0, density);
    }
    trigger.ring = ringKey;

    // horizontal text
    const horizontal = layers.horizontal || {};
    const hNodes = Array.isArray(horizontal.nodes) ? horizontal.nodes : [];
    const hKey = horizontal.visible && hNodes.length ? hNodes.map(node => String(node.character || '')).join('') : '';
    if (emit && hKey && hKey !== trigger.horizontal) {
      const fontSize = Math.max(7, 14 * Number(layers.ui_scale || 1) * scaleX * profileScale);
      Smoke.begin();
      for (const node of hNodes) {
        Smoke.addBox(cursor.x + Number(node.x || 0) * scaleX * profileScale, cursor.y + Number(node.y || 0) * scaleY * profileScale, fontSize * .35, fontSize * .5);
      }
      smokeBurst(clamp(hNodes.length * 5, 60, 150), accentOf(horizontal.color, '#FFFFFF'), unit, 0, density);
    }
    trigger.horizontal = hKey;

    // pixel sprite (one box per pixel). The rows/palette identify the sprite; node positions wobble.
    const pixel = layers.pixel_map || {};
    const pNodes = Array.isArray(pixel.nodes) ? pixel.nodes : [];
    const pKey = pixel.visible && pNodes.length ? JSON.stringify([pixel.rows, pixel.palette, pixel.pixel_size, pNodes.length]) : '';
    if (emit && pKey && pKey !== trigger.pixel) {
      const half = Math.max(2, Number(pixel.pixel_size || 7) * Number(layers.ui_scale || 1) * scaleX * profileScale) / 2;
      Smoke.begin();
      for (const node of pNodes) {
        Smoke.addBox(cursor.x + Number(node.x || 0) * scaleX * profileScale, cursor.y + Number(node.y || 0) * scaleY * profileScale, half, half);
      }
      smokeBurst(clamp(pNodes.length * 3, 60, 160), accentOf(pNodes[0] && pNodes[0].color, '#DCEBFF'), unit, 0, density);
    }
    trigger.pixel = pKey;

    // audio visualizer: one box around its cells, once, when it appears
    const visualizer = layers.visualizer || {};
    const cells = Array.isArray(visualizer.cells) ? visualizer.cells : [];
    const visualizerOn = !!(visualizer.visible && cells.some(cell => cell.solid));
    if (emit && visualizerOn && !trigger.visualizer) {
      let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
      for (const cell of cells.filter(cell => cell.solid)) {
        const x = Number(cell.x || 0), y = Number(cell.y || 0);
        if (x < x0) x0 = x; if (x > x1) x1 = x; if (y < y0) y0 = y; if (y > y1) y1 = y;
      }
      const size = Math.max(2, Number(visualizer.pixel_size || 5) * Number(layers.ui_scale || 1)) * scaleX * profileScale;
      const k = scaleX * profileScale;
      Smoke.begin();
      Smoke.addBox(cursor.x + (x0 + x1) / 2 * k + size / 2, cursor.y + (y0 + y1) / 2 * (scaleY * profileScale) + size / 2, (x1 - x0) / 2 * k + size, (y1 - y0) / 2 * (scaleY * profileScale) + size);
      smokeBurst(60, accentOf(cells[0] && cells[0].color, '#37BFFF'), unit, 0.3, density);
    }
    // a bass beat: a small puff off the tallest bars
    const beats = Number(visualizer.beats || 0);
    if (emit && visualizerOn && beats !== trigger.beats) {
      const tall = cells.filter(cell => cell.solid).sort((a, b) => a.y - b.y).slice(0, 6);
      Smoke.begin();
      for (const cell of tall) {
        Smoke.addBox(cursor.x + Number(cell.x || 0) * scaleX * profileScale, cursor.y + Number(cell.y || 0) * scaleY * profileScale, 4, 3);
      }
      if (tall.length) smokeBurst(4, accentOf(tall[0].color, '#37BFFF'), unit, 0.3, density);
    }
    trigger.beats = beats;
    // stays "on" through short silences, so only a new appearance smokes
    trigger.visualizer = visualizerOn || (trigger.visualizer && !!visualizer.visible);

    // chat bubbles: each new bubble gets its own burst from its box
    const bubbles = Array.isArray((layers.chat || {}).bubbles) ? layers.chat.bubbles.slice(0, 7) : [];
    trigger.chatNext.clear();
    let freshBubbles = 0, freshColor = '#55B9FF';
    if (emit) Smoke.begin();
    for (const bubble of bubbles) {
      let key = `${bubble.username}\u0001${bubble.message}\u0001${bubble.color}`;
      let copy = 0;
      while (trigger.chatNext.has(`${key}#${copy}`)) copy++;
      key = `${key}#${copy}`;
      trigger.chatNext.add(key);
      if (emit && !trigger.chat.has(key)) {
        const width = Number(bubble.width || 340) * scaleX * profileScale;
        const height = Number(bubble.height || 54) * scaleY * profileScale;
        Smoke.addBox(cursor.x + Number(bubble.x || 0) * scaleX * profileScale + width / 2, cursor.y + Number(bubble.y || 0) * scaleY * profileScale + height / 2, width / 2, height / 2);
        freshBubbles++;
        freshColor = accentOf(bubble.color, '#55B9FF');
      }
    }
    if (freshBubbles) smokeBurst(Math.min(200, 90 * freshBubbles), freshColor, unit, 0.6, density);
    const swap = trigger.chat; trigger.chat = trigger.chatNext; trigger.chatNext = swap;
  }

  function contentActive(layers, events) {
    const ring = layers.ring || {};
    return (ring.visible && ring.text) || (layers.horizontal || {}).visible || (layers.pixel_map || {}).visible
      || (layers.visualizer || {}).visible || ((layers.chat || {}).bubbles || []).length > 0 || !!layers.toast
      || (Array.isArray(layers.particles) && layers.particles.length > 0) || events.length > 0;
  }


  function resize() {
    const dpr = clamp(window.devicePixelRatio || 1, 1, 2);
    const width = Math.max(1, Math.round(window.innerWidth * dpr));
    const height = Math.max(1, Math.round(window.innerHeight * dpr));
    if (canvas.width !== width || canvas.height !== height) {
      canvas.width = width;
      canvas.height = height;
    }
  }
  addEventListener('resize', () => { resize(); canvasClean = false; });
  resize();

  function post(path, payload) {
    fetch(`${API}${path}`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
      keepalive: true,
    }).catch(() => {});
  }

  async function poll() {
    if (pollBusy) return;
    pollBusy = true;
    try {
      const response = await fetch(`${API}/source/state`, { cache: 'no-store' });
      if (!response.ok) throw new Error(`HTTP ${response.status}`);
      state = await response.json();
      status.textContent = 'Rubber Ring · transparent alpha renderer';
    } catch (error) {
      status.textContent = 'Rubber Ring disconnected';
    } finally {
      pollBusy = false;
    }
  }

  async function pollLoop() {
    await poll();
    setTimeout(pollLoop, 40);
  }
  pollLoop();

  function mapCursor() {
    if (!state) return;
    const position = state.position || {};
    const profile = state.profile || {};
    const monitor = profile.monitor || { x: 0, y: 0, width: 1920, height: 1080 };
    const output = profile.output || { width: canvas.width, height: canvas.height };
    const outWidth = Math.max(1, Number(output.width) || canvas.width);
    const outHeight = Math.max(1, Number(output.height) || canvas.height);
    const monitorWidth = Math.max(1, Number(monitor.width) || 1);
    const monitorHeight = Math.max(1, Number(monitor.height) || 1);
    const sx = canvas.width / outWidth;
    const sy = canvas.height / outHeight;
    cursor.tx = ((Number(position.x || 0) - Number(monitor.x || 0)) / monitorWidth) * outWidth * sx
      + Number(profile.cursor_offset_x || 0) * sx;
    cursor.ty = ((Number(position.y || 0) - Number(monitor.y || 0)) / monitorHeight) * outHeight * sy
      + Number(profile.cursor_offset_y || 0) * sy;
    if (!cursor.ready) {
      cursor.x = cursor.tx;
      cursor.y = cursor.ty;
      cursor.ready = true;
    }
    const buttons = new Set(Array.isArray(position.buttons) ? position.buttons : []);
    for (const button of buttons) {
      if (!previousButtons.has(button)) {
        clickRipples.unshift({ start: performance.now(), x: cursor.tx, y: cursor.ty });
        if (clickRipples.length > 5) clickRipples.pop();
      }
    }
    previousButtons = buttons;
  }

  function drawOutlinedText(text, x, y, font, fill, outline = '#000000', offsets = [], scaleX = 1, scaleY = 1) {
    if (!text) return;
    ctx.font = font;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    // Match the desktop overlay's eight dark glyph copies instead of using a
    // rough text stroke, so the OBS version keeps the same outline geometry.
    ctx.fillStyle = outline;
    if (Array.isArray(offsets) && offsets.length) {
      for (const offset of offsets) {
        if (!Array.isArray(offset) || offset.length < 2) continue;
        ctx.fillText(text, x + Number(offset[0] || 0) * scaleX, y + Number(offset[1] || 0) * scaleY);
      }
    } else {
      ctx.lineJoin = 'round';
      const fontPixels = Number((font.match(/([0-9.]+)px/) || [])[1]) || 12;
      ctx.lineWidth = Math.max(1.2, fontPixels * .18);
      ctx.strokeStyle = outline;
      ctx.strokeText(text, x, y);
    }
    ctx.fillStyle = fill;
    ctx.fillText(text, x, y);
  }

  function drawRing(layers, scaleX, scaleY, profileScale) {
    const ring = layers.ring || {};
    if (!ring.visible) return;
    const text = Array.from(String(ring.text || ''));
    const nodes = Array.isArray(ring.nodes) ? ring.nodes : [];
    if (!text.length || !nodes.length) return;
    const color = colorOr(ring.color);
    const outline = colorOr(ring.outline, '#000000');
    const fontSize = Math.max(6, Number(ring.font_size || 12) * scaleX * profileScale);
    const font = `700 ${fontSize}px Consolas, monospace`;
    const glow = fontSize * 0.8;
    ctx.save();
    ctx.shadowColor = color;
    ctx.shadowBlur = glow;
    for (let i = 0; i < Math.min(text.length, nodes.length); i++) {
      const node = nodes[i];
      const nx = cursor.x + Number(node.x || 0) * scaleX * profileScale;
      const ny = cursor.y + Number(node.y || 0) * scaleY * profileScale;
      drawOutlinedText(text[i], nx, ny, font, color, outline, ring.outline_offsets, scaleX * profileScale, scaleY * profileScale);
    }
    ctx.restore();
  }

  function drawHorizontal(layers, scaleX, scaleY, profileScale) {
    const layer = layers.horizontal || {};
    if (!layer.visible) return;
    const nodes = Array.isArray(layer.nodes) ? layer.nodes : [];
    const color = colorOr(layer.color, '#FFFFFF');
    const fontSize = 14 * Number(layers.ui_scale || 1) * scaleX * profileScale;
    const font = `700 ${Math.max(7, fontSize)}px Consolas, monospace`;
    ctx.save();
    for (const node of nodes) {
      drawOutlinedText(
        String(node.character || ''),
        cursor.x + Number(node.x || 0) * scaleX * profileScale,
        cursor.y + Number(node.y || 0) * scaleY * profileScale,
        font, color, '#000000', layer.outline_offsets, scaleX * profileScale, scaleY * profileScale,
      );
    }
    ctx.restore();
  }

  function drawPixelMap(layers, scaleX, scaleY, profileScale) {
    const layer = layers.pixel_map || {};
    if (!layer.visible) return;
    const nodes = Array.isArray(layer.nodes) ? layer.nodes : [];
    const size = Math.max(2, Number(layer.pixel_size || 7) * Number(layers.ui_scale || 1) * scaleX * profileScale);
    ctx.save();
    for (const node of nodes) {
      const px = cursor.x + Number(node.x || 0) * scaleX * profileScale;
      const py = cursor.y + Number(node.y || 0) * scaleY * profileScale;
      ctx.fillStyle = colorOr(node.color);
      ctx.fillRect(Math.round(px - size / 2), Math.round(py - size / 2), Math.ceil(size), Math.ceil(size));
      ctx.strokeStyle = 'rgba(0,0,0,.62)';
      ctx.lineWidth = Math.max(0.5, size * 0.08);
      ctx.strokeRect(Math.round(px - size / 2), Math.round(py - size / 2), Math.ceil(size), Math.ceil(size));
    }
    ctx.restore();
  }

  // Cells arrive ready-made from the desktop renderer: bar blocks ("solid"), glow, reflection and peak caps.
  function drawVisualizer(layers, scaleX, scaleY, profileScale) {
    const layer = layers.visualizer || {};
    if (!layer.visible) return;
    const cells = Array.isArray(layer.cells) ? layer.cells : [];
    const kx = scaleX * profileScale, ky = scaleY * profileScale;
    ctx.save();
    for (const cell of cells) {
      const x = Math.round(cursor.x + Number(cell.x || 0) * kx);
      const y = Math.round(cursor.y + Number(cell.y || 0) * ky);
      const w = Math.max(1, Math.round(Number(cell.w || 5) * kx));
      const h = Math.max(1, Math.round(Number(cell.h || 5) * ky));
      const color = colorOr(cell.color);
      ctx.globalAlpha = clamp(Number(cell.alpha ?? 1), 0, 1);
      ctx.fillStyle = color;
      ctx.fillRect(x, y, w, h);
      if (cell.solid) {
        ctx.fillStyle = 'rgba(255,255,255,.35)';
        ctx.fillRect(x + 1, y + 1, Math.max(0, w - 2), 1);
        ctx.strokeStyle = 'rgba(0,0,0,.55)';
        ctx.lineWidth = 1;
        ctx.strokeRect(x + .5, y + .5, w - 1, h - 1);
      }
    }
    ctx.restore();
  }

  function roundedRect(x, y, width, height, radius) {
    const r = Math.min(radius, width / 2, height / 2);
    ctx.beginPath();
    ctx.moveTo(x + r, y);
    ctx.arcTo(x + width, y, x + width, y + height, r);
    ctx.arcTo(x + width, y + height, x, y + height, r);
    ctx.arcTo(x, y + height, x, y, r);
    ctx.arcTo(x, y, x + width, y, r);
    ctx.closePath();
  }

  function drawChat(layers, scaleX, scaleY, profileScale) {
    const chat = layers.chat || {};
    const bubbles = Array.isArray(chat.bubbles) ? chat.bubbles : [];
    if (!bubbles.length) return;
    ctx.save();
    for (const bubble of bubbles.slice(0, 7)) {
      const x = cursor.x + Number(bubble.x || 0) * scaleX * profileScale;
      const y = cursor.y + Number(bubble.y || 0) * scaleY * profileScale;
      const width = Number(bubble.width || 340) * scaleX * profileScale;
      const height = Number(bubble.height || 54) * scaleY * profileScale;
      const accent = colorOr(bubble.color, '#55B9FF');
      roundedRect(x, y, width, height, 7 * scaleX);
      ctx.fillStyle = 'rgba(23,20,33,.94)';
      ctx.fill();
      ctx.strokeStyle = 'rgba(130,100,160,.8)';
      ctx.lineWidth = Math.max(1, scaleX);
      ctx.stroke();
      ctx.fillStyle = accent;
      ctx.fillRect(x + 5 * scaleX, y + 5 * scaleY, 4 * scaleX, Math.max(10, height - 10 * scaleY));
      const fontSize = Math.max(8, 9 * scaleX * profileScale);
      ctx.textAlign = 'left';
      ctx.textBaseline = 'top';
      ctx.font = `700 ${fontSize}px Segoe UI, sans-serif`;
      ctx.fillStyle = accent;
      ctx.fillText(String(bubble.username || 'Viewer').slice(0, 32), x + 16 * scaleX, y + 8 * scaleY, width * .58);
      ctx.textAlign = 'right';
      ctx.font = `700 ${Math.max(7, 7 * scaleX * profileScale)}px Segoe UI, sans-serif`;
      ctx.fillStyle = '#B8AFCB';
      ctx.fillText((bubble.badges || []).join('  '), x + width - 12 * scaleX, y + 8 * scaleY, width * .36);
      ctx.textAlign = 'left';
      ctx.font = `${fontSize}px Segoe UI, sans-serif`;
      ctx.fillStyle = '#F2EFF8';
      const message = String(bubble.message || '');
      const maxWidth = width - 30 * scaleX;
      const words = message.split(/\s+/);
      let line = '';
      let lineIndex = 0;
      for (const word of words) {
        const candidate = line ? `${line} ${word}` : word;
        if (ctx.measureText(candidate).width > maxWidth && line) {
          ctx.fillText(line, x + 16 * scaleX, y + (25 + lineIndex * 12) * scaleY, maxWidth);
          line = word;
          lineIndex++;
          if (lineIndex >= 3) break;
        } else line = candidate;
      }
      if (line && lineIndex < 3) ctx.fillText(line, x + 16 * scaleX, y + (25 + lineIndex * 12) * scaleY, maxWidth);
    }
    ctx.restore();
  }

  function drawToast(layers, profileScale, scaleX, scaleY) {
    const toast = layers.toast;
    if (!toast) return;
    const title = String(toast.title || toast.text || 'Reminder');
    const timeText = String(toast.time || '');
    const box = toastGeometry(layers, profileScale, scaleX, scaleY);
    const { unitX, unitY, width, height, x, y } = box;
    ctx.save();
    ctx.fillStyle = '#101820';
    ctx.fillRect(x, y, width, height);
    const accent = /^#[0-9a-f]{6}$/i.test(String(toast.color || '')) ? toast.color : '#00FFAA';
    ctx.strokeStyle = accent;
    ctx.lineWidth = Math.max(1, 2 * unitX);
    ctx.strokeRect(x, y, width, height);
    ctx.fillStyle = accent;
    ctx.fillRect(x + 2 * unitX, y + 2 * unitY, 5 * unitX, height - 4 * unitY);
    ctx.textAlign = 'left';
    ctx.textBaseline = 'middle';
    ctx.fillStyle = accent;
    ctx.font = `700 ${Math.max(8, 9 * unitX)}px Segoe UI, sans-serif`;
    ctx.fillText(`${String(toast.label || 'REMINDER')}  ·  ${timeText}`, x + 22 * unitX, y + 22 * unitY, width - 44 * unitX);
    ctx.fillStyle = '#FFFFFF';
    ctx.font = `700 ${Math.max(12, 17 * unitX)}px Segoe UI, sans-serif`;
    ctx.fillText(title, x + 22 * unitX, y + 66 * unitY, width - 44 * unitX);
    ctx.restore();
  }

  function playSound(kind) {
    try {
      const AudioContextCtor = window.AudioContext || window.webkitAudioContext;
      if (!AudioContextCtor) return;
      if (!audioContext) audioContext = new AudioContextCtor();
      if (audioContext.state === 'suspended') audioContext.resume().catch(() => {});
      const patterns = { success: [587.33, 783.99], notification: [523.25, 659.25], warning: [440, 329.63], chime: [659.25, 783.99, 987.77], soft: [392, 523.25] };
      const notes = patterns[kind] || patterns.notification;
      const now = audioContext.currentTime;
      notes.forEach((frequency, index) => {
        const start = now + index * .105;
        const oscillator = audioContext.createOscillator();
        const gain = audioContext.createGain();
        oscillator.type = 'sine';
        oscillator.frequency.setValueAtTime(frequency, start);
        gain.gain.setValueAtTime(.0001, start);
        gain.gain.exponentialRampToValueAtTime(.05, start + .025);
        gain.gain.exponentialRampToValueAtTime(.0001, start + .24);
        oscillator.connect(gain); gain.connect(audioContext.destination);
        oscillator.start(start); oscillator.stop(start + .26);
      });
    } catch (_) { /* OBS may block source audio until interaction. */ }
  }

  function drawParticles(layers, scaleX, scaleY, profileScale, now) {
    // Smoke is simulated here (see Smoke); the server's own `soft` puffs are ignored
    // so the effect is not drawn twice. Plain dust dots from the server are still drawn.
    const incoming = Array.isArray(layers.particles) ? layers.particles : [];
    for (const particle of incoming) {
      if (particle.soft) continue;
      const px = cursor.x + Number(particle.x || 0) * scaleX * profileScale;
      const py = cursor.y + Number(particle.y || 0) * scaleY * profileScale;
      const radius = Math.max(.5, Number(particle.radius || 1.2) * scaleX * profileScale);
      ctx.globalAlpha = clamp(Number(particle.opacity ?? .6), 0, 1);
      ctx.fillStyle = colorOr(particle.color);
      ctx.beginPath();
      ctx.arc(px, py, radius, 0, Math.PI * 2);
      ctx.fill();
    }
    ctx.globalAlpha = 1;

    for (let index = clickRipples.length - 1; index >= 0; index--) {
      const ripple = clickRipples[index];
      const age = (now - ripple.start) / 650;
      if (age >= 1) { clickRipples.splice(index, 1); continue; }
      const scale = Number(profileScale || 1);
      const base = 40 * scale * ((Number((state.profile || {}).scale) || 1));
      ctx.globalAlpha = 1 - age;
      ctx.strokeStyle = colorOr((layers.ring || {}).color);
      ctx.lineWidth = Math.max(1, 2.5 * (1 - age));
      ctx.beginPath();
      ctx.arc(ripple.x, ripple.y, base + age * 45 * scale, 0, Math.PI * 2);
      ctx.stroke();
    }
    ctx.globalAlpha = 1;
  }

  function drawEvents(events, profile, now) {
    for (const event of events) {
      if (event.sound && !playedEvents.has(event.event_id)) {
        playSound(event.sound);
        playedEvents.add(event.event_id);
      }
      const layers = event.layers || {};
      if (layers.ring) {
        const color = colorOr(event.color || profile.ring_color);
        const radius = Math.max(5, Number(profile.ring_radius || 24) * Number(profile.scale || 1));
        const pulse = 1 + .045 * Math.sin(now / 90);
        ctx.save();
        ctx.shadowColor = color; ctx.shadowBlur = 20;
        ctx.strokeStyle = color; ctx.lineWidth = Math.max(2, Number(profile.ring_thickness || 3));
        ctx.beginPath(); ctx.arc(cursor.x, cursor.y, radius * pulse, 0, Math.PI * 2); ctx.stroke();
        ctx.restore();
      }
      if (layers.particles) {
        const color = colorOr(event.color || profile.ring_color);
        ctx.save(); ctx.globalAlpha = .5; ctx.fillStyle = color;
        for (let i = 0; i < 10; i++) {
          const angle = now / 500 + i * Math.PI / 5;
          const radius = 30 + 7 * Math.sin(now / 120 + i);
          ctx.beginPath(); ctx.arc(cursor.x + Math.cos(angle) * radius, cursor.y + Math.sin(angle) * radius, 1.5, 0, Math.PI * 2); ctx.fill();
        }
        ctx.restore();
      }
    }
    while (playedEvents.size > 80) playedEvents.delete(playedEvents.values().next().value);
  }

  function draw(now) {
    requestAnimationFrame(draw);
    if (!state) return;
    const profile = state.profile || {};
    const output = profile.output || { width: canvas.width, height: canvas.height };
    const scaleX = canvas.width / Math.max(1, Number(output.width) || canvas.width);
    const scaleY = canvas.height / Math.max(1, Number(output.height) || canvas.height);
    const quality = profile.quality || 'balanced';
    const fpsTarget = quality === 'battery' ? 30 : quality === 'smooth' ? 120 : quality === 'unlimited' ? 240 : Number(profile.target_fps || 60);
    const frameInterval = 1000 / clamp(fpsTarget, 15, 240);
    if (now - lastFrame < frameInterval * .8) return;
    lastFrame = now;
    mapCursor();
    const smoothing = quality === 'smooth' || quality === 'unlimited' ? .34 : .24;
    cursor.x += (cursor.tx - cursor.x) * smoothing;
    cursor.y += (cursor.ty - cursor.y) * smoothing;

    const profileScale = clamp(Number(profile.scale || 1), .25, 4);
    const layers = state.overlay_layers || {};
    const events = state.events?.active || [];
    detectSmokeTriggers(layers, profile, profileScale, scaleX, scaleY);
    const smokeDt = smokeClock ? clamp((now - smokeClock) / 1000, 0, .05) : 0;
    smokeClock = now;
    trackSmokeLoad(smokeDt * 1000, frameInterval);
    Smoke.update(smokeDt, clamp(Number(layers.ui_scale || 1), .75, 2) * profileScale * scaleX);

    // Nothing visible and nothing cleared since: skip the canvas work entirely.
    const active = Smoke.count > 0 || clickRipples.length > 0 || contentActive(layers, events);
    if (active || !canvasClean) {
      // Critical: clear alpha to zero instead of painting a keyed background.
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.clearRect(0, 0, canvas.width, canvas.height);
      ctx.save();
      Smoke.draw(ctx);
      drawParticles(layers, scaleX, scaleY, profileScale, now);
      drawRing(layers, scaleX, scaleY, profileScale);
      drawHorizontal(layers, scaleX, scaleY, profileScale);
      drawPixelMap(layers, scaleX, scaleY, profileScale);
      drawVisualizer(layers, scaleX, scaleY, profileScale);
      drawChat(layers, scaleX, scaleY, profileScale);
      drawEvents(events, profile, now);
      drawToast(layers, profileScale, scaleX, scaleY);
      ctx.restore();
      canvasClean = !active;
    }

    fpsFrames++;
    if (now - fpsStarted >= 1000) {
      fps = fpsFrames * 1000 / (now - fpsStarted);
      fpsFrames = 0; fpsStarted = now;
    }
    if (now - lastHeartbeat > 5000) {
      lastHeartbeat = now;
      post('/diagnostics', { fps: Number(fps.toFixed(1)), browser_source: 'connected-canvas-alpha' });
    }
  }

  post('/diagnostics', { browser_source: 'connected-canvas-alpha' });
  requestAnimationFrame(draw);
})();
