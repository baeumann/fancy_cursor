(() => {
  'use strict';

  // OBS Browser Source is a genuine alpha surface. Every frame begins with a
  // clear to transparent pixels; there is no colour key and no desktop capture.
  const canvas = document.getElementById('overlay');
  const status = document.getElementById('status');
  const ctx = canvas.getContext('2d', { alpha: true, desynchronized: true });
  const API = `${location.origin}/v1`;
  const particles = [];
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

  function resize() {
    const dpr = clamp(window.devicePixelRatio || 1, 1, 2);
    const width = Math.max(1, Math.round(window.innerWidth * dpr));
    const height = Math.max(1, Math.round(window.innerHeight * dpr));
    if (canvas.width !== width || canvas.height !== height) {
      canvas.width = width;
      canvas.height = height;
    }
  }
  addEventListener('resize', resize);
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

  function drawVisualizer(layers, scaleX, scaleY, profileScale) {
    const layer = layers.visualizer || {};
    if (!layer.visible) return;
    const cells = Array.isArray(layer.cells) ? layer.cells : [];
    const size = Math.max(2, Number(layer.pixel_size || 5) * Number(layers.ui_scale || 1) * scaleX * profileScale);
    ctx.save();
    for (const cell of cells) {
      const px = cursor.x + Number(cell.x || 0) * scaleX * profileScale;
      const py = cursor.y + Number(cell.y || 0) * scaleY * profileScale;
      ctx.fillStyle = colorOr(cell.color);
      ctx.fillRect(Math.round(px), Math.round(py), Math.ceil(size), Math.ceil(size));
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
    const uiScale = clamp(Number(layers.ui_scale || 1), .75, 2);
    const unitX = uiScale * profileScale * scaleX;
    const unitY = uiScale * profileScale * scaleY;
    const width = Math.min(390 * unitX, Math.max(280 * unitX, canvas.width - 40 * unitX));
    const height = 112 * unitY;
    const x = Math.max(20 * unitX, canvas.width - width - 28 * unitX);
    const y = 28 * unitY;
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
    const incoming = Array.isArray(layers.particles) ? layers.particles : [];
    for (const particle of incoming) {
      const px = cursor.x + Number(particle.x || 0) * scaleX * profileScale;
      const py = cursor.y + Number(particle.y || 0) * scaleY * profileScale;
      const radius = Math.max(.5, Number(particle.radius || 1.2) * scaleX * profileScale);
      ctx.globalAlpha = clamp(Number(particle.opacity ?? .6), 0, 1);
      if (particle.soft) {
        // smoke: a soft, fading puff instead of a hard dot (the overlay window uses textured sprites)
        const hex = /^#([0-9a-f]{6})$/i.exec(colorOr(particle.color) || '');
        const rgb = hex ? [0, 2, 4].map(i => parseInt(hex[1].slice(i, i + 2), 16)) : [220, 235, 255];
        const gradient = ctx.createRadialGradient(px, py, 0, px, py, radius);
        // Dense centre with a broad feathered shoulder: the desktop renderer uses
        // overlapping textured puffs, while OBS reproduces their volume with alpha
        // gradients on the transparent Browser Source canvas.
        gradient.addColorStop(0, `rgba(${rgb[0]},${rgb[1]},${rgb[2]},1)`);
        gradient.addColorStop(.24, `rgba(${rgb[0]},${rgb[1]},${rgb[2]},.88)`);
        gradient.addColorStop(.62, `rgba(${rgb[0]},${rgb[1]},${rgb[2]},.48)`);
        gradient.addColorStop(1, `rgba(${rgb[0]},${rgb[1]},${rgb[2]},0)`);
        ctx.fillStyle = gradient;
      } else {
        ctx.fillStyle = colorOr(particle.color);
      }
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

    // Critical: clear alpha to zero instead of painting a keyed background.
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    ctx.save();
    const profileScale = clamp(Number(profile.scale || 1), .25, 4);
    const layers = state.overlay_layers || {};
    drawParticles(layers, scaleX, scaleY, profileScale, now);
    drawRing(layers, scaleX, scaleY, profileScale);
    drawHorizontal(layers, scaleX, scaleY, profileScale);
    drawPixelMap(layers, scaleX, scaleY, profileScale);
    drawVisualizer(layers, scaleX, scaleY, profileScale);
    drawChat(layers, scaleX, scaleY, profileScale);
    drawEvents(state.events?.active || [], profile, now);
    drawToast(layers, profileScale, scaleX, scaleY);
    ctx.restore();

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
