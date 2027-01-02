//! Small software raster helpers on premultiplied RGBA8 buffers, and the glyph cache.
//!
//! Text is rasterised with `fontdue` at 4x size and box-filtered down at quarter-pixel phases, which gives
//! crisp, sub-pixel positioned glyphs (the ring glyphs move continuously) from a bounded cache.  Glyphs with
//! the eight-copy dark outline of the Python overlay are cached with a pre-composited outline mask.

use std::collections::HashMap;

/// Mutable view of a premultiplied RGBA8 buffer.
pub struct Canvas<'a> {
    /// Pixels, `w * h * 4` bytes.
    pub buf: &'a mut [u8],
    /// Width in pixels.
    pub w: usize,
    /// Height in pixels.
    pub h: usize,
}

#[inline]
fn div255(x: u32) -> u32 {
    (x + 128 + ((x + 128) >> 8)) >> 8
}

/// Source-over of a packed premultiplied pixel (`r | g << 8 | b << 16 | a << 24`) onto `dst`.
#[inline]
fn over(dst: &mut [u8], src: u32) {
    let d = u32::from_le_bytes([dst[0], dst[1], dst[2], dst[3]]);
    let v = src.wrapping_add(crate::smoke::scale_packed(d, 255 - (src >> 24)));
    dst.copy_from_slice(&v.to_le_bytes());
}

/// Packed premultiplied pixel from straight colour and 0..255 alpha.
#[inline]
fn premul(rgb: [u8; 3], a: u32) -> u32 {
    div255(u32::from(rgb[0]) * a)
        | (div255(u32::from(rgb[1]) * a) << 8)
        | (div255(u32::from(rgb[2]) * a) << 16)
        | (a << 24)
}

impl Canvas<'_> {
    /// Fills the integer rectangle `[x0, x1) x [y0, y1)` with a straight colour at `opacity` (0..1).
    pub fn fill_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, rgb: [u8; 3], opacity: f32) {
        let a = (opacity.clamp(0.0, 1.0) * 255.0).round() as u32;
        if a == 0 {
            return;
        }
        let src = premul(rgb, a);
        let (x0, x1) = (x0.max(0) as usize, (x1.max(0) as usize).min(self.w));
        let (y0, y1) = (y0.max(0) as usize, (y1.max(0) as usize).min(self.h));
        if x0 >= x1 {
            return;
        }
        for y in y0..y1 {
            let row = &mut self.buf[(y * self.w + x0) * 4..(y * self.w + x1) * 4];
            if a == 255 {
                for px in row.chunks_exact_mut(4) {
                    px.copy_from_slice(&src.to_le_bytes());
                }
            } else {
                for px in row.chunks_exact_mut(4) {
                    over(px, src);
                }
            }
        }
    }

    /// Source-over blit of a premultiplied RGBA8 image with global `opacity` at integer position.
    pub fn blit(&mut self, img: &[u8], iw: usize, ih: usize, x: i32, y: i32, opacity: f32) {
        let o = (opacity.clamp(0.0, 1.0) * 256.0).round() as u32;
        if o == 0 || iw == 0 || ih == 0 {
            return;
        }
        let sx0 = (-x).max(0) as usize;
        let sy0 = (-y).max(0) as usize;
        let dx0 = x.max(0) as usize;
        let dy0 = y.max(0) as usize;
        if sx0 >= iw || sy0 >= ih || dx0 >= self.w || dy0 >= self.h {
            return;
        }
        let cw = (iw - sx0).min(self.w - dx0);
        let ch = (ih - sy0).min(self.h - dy0);
        for r in 0..ch {
            let src = &img[((sy0 + r) * iw + sx0) * 4..((sy0 + r) * iw + sx0 + cw) * 4];
            let dst =
                &mut self.buf[((dy0 + r) * self.w + dx0) * 4..((dy0 + r) * self.w + dx0 + cw) * 4];
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                let mut p = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                if p >> 24 == 0 {
                    continue;
                }
                if o < 256 {
                    p = crate::smoke::scale_packed(p, o);
                }
                if p >> 24 == 255 {
                    d.copy_from_slice(&p.to_le_bytes());
                } else {
                    over(d, p);
                }
            }
        }
    }

    /// Anti-aliased filled circle.
    pub fn disc(&mut self, cx: f32, cy: f32, r: f32, rgb: [u8; 3], opacity: f32) {
        self.capsule(cx, cy, cx, cy, r * 2.0, rgb, opacity);
    }

    /// Anti-aliased line with round ends, `width` wide.
    #[allow(clippy::too_many_arguments)]
    pub fn capsule(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        width: f32,
        rgb: [u8; 3],
        opacity: f32,
    ) {
        let half = width / 2.0;
        if !(half > 0.0) || !(opacity > 0.0) || ![x0, y0, x1, y1].iter().all(|v| v.is_finite()) {
            return;
        }
        let m = half + 1.0;
        let left = (x0.min(x1) - m).floor().max(0.0) as usize;
        let right = ((x0.max(x1) + m).ceil().max(0.0) as usize).min(self.w);
        let top = (y0.min(y1) - m).floor().max(0.0) as usize;
        let bottom = ((y0.max(y1) + m).ceil().max(0.0) as usize).min(self.h);
        let (dx, dy) = (x1 - x0, y1 - y0);
        let length2 = dx * dx + dy * dy;
        let full = premul(rgb, (opacity.min(1.0) * 255.0).round() as u32);
        for y in top..bottom {
            let py = y as f32 + 0.5;
            for x in left..right {
                let px = x as f32 + 0.5;
                let t = if length2 > 0.0 {
                    (((px - x0) * dx + (py - y0) * dy) / length2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (ex, ey) = (px - x0 - t * dx, py - y0 - t * dy);
                let d2 = ex * ex + ey * ey;
                let i = (y * self.w + x) * 4;
                if half > 0.5 && d2 <= (half - 0.5) * (half - 0.5) {
                    over(&mut self.buf[i..i + 4], full);
                } else if d2 < (half + 0.5) * (half + 0.5) {
                    let cov = (half + 0.5 - d2.sqrt()).clamp(0.0, 1.0) * opacity.min(1.0);
                    let a = (cov * 255.0).round() as u32;
                    if a > 0 {
                        over(&mut self.buf[i..i + 4], premul(rgb, a));
                    }
                }
            }
        }
    }

    /// Anti-aliased ring (circle outline) of radius `r` and line width `lw`.
    pub fn ring(&mut self, cx: f32, cy: f32, r: f32, lw: f32, rgb: [u8; 3], opacity: f32) {
        if !(r > 0.0) || !(lw > 0.0) || !cx.is_finite() || !cy.is_finite() {
            return;
        }
        let m = lw / 2.0 + 1.0;
        let y0 = ((cy - r - m).floor().max(0.0)) as usize;
        let y1 = ((cy + r + m).ceil().min(self.h as f32 - 1.0)).max(-1.0);
        if y1 < 0.0 {
            return;
        }
        for y in y0..=(y1 as usize) {
            let dy = y as f32 + 0.5 - cy;
            let outer2 = (r + m) * (r + m) - dy * dy;
            if outer2 <= 0.0 {
                continue;
            }
            let outer = outer2.sqrt();
            let inner2 = (r - m) * (r - m) - dy * dy;
            let inner = if r - m > 0.0 && inner2 > 0.0 {
                inner2.sqrt()
            } else {
                0.0
            };
            // where the two halves of a row meet, no pixel may be blended twice
            let mut done = 0usize;
            for (a, b) in [(cx - outer, cx - inner), (cx + inner, cx + outer)] {
                let xa = ((a - 0.5).floor().max(0.0) as usize).max(done);
                let xb = ((b + 0.5).ceil().min(self.w as f32)).max(0.0) as usize;
                done = xb;
                for x in xa..xb {
                    let dx = x as f32 + 0.5 - cx;
                    let dist = (dx * dx + dy * dy).sqrt();
                    let cov = (lw / 2.0 + 0.5 - (dist - r).abs()).clamp(0.0, 1.0) * opacity;
                    let a = (cov * 255.0).round() as u32;
                    if a > 0 {
                        let i = (y * self.w + x) * 4;
                        over(&mut self.buf[i..i + 4], premul(rgb, a));
                    }
                }
            }
        }
    }

    /// Several circle strokes `(width, colour, opacity)` around one centre and radius, the first one undermost.
    /// Gives the same picture as one [`Canvas::ring`] per stroke, but measures and blends every pixel only once:
    /// the strokes are mixed beforehand into a table by distance from the circle.
    pub fn halo(&mut self, cx: f32, cy: f32, r: f32, strokes: &[(f32, [u8; 3], f32)]) {
        /// Table entries per pixel of distance.
        const FINE: f32 = 8.0;
        const SIZE: usize = 512;
        let widest = strokes.iter().fold(0.0f32, |w, s| w.max(s.0));
        if !(r > 0.0) || !(widest > 0.0) || !cx.is_finite() || !cy.is_finite() {
            return;
        }
        // distance from the circle up to which anything is drawn
        let reach = (widest / 2.0 + 0.5).min((SIZE - 2) as f32 / FINE);
        let mut table = [0u32; SIZE];
        for (i, entry) in table
            .iter_mut()
            .enumerate()
            .take((reach * FINE) as usize + 1)
        {
            let off = i as f32 / FINE;
            let mut mixed = [0u8; 4];
            for &(lw, rgb, opacity) in strokes {
                let a = ((lw / 2.0 + 0.5 - off).clamp(0.0, 1.0) * opacity * 255.0).round() as u32;
                if a > 0 {
                    over(&mut mixed, premul(rgb, a));
                }
            }
            *entry = u32::from_le_bytes(mixed);
        }
        let (far, near) = (r + reach, r - reach);
        let y0 = (cy - far - 1.0).floor().max(0.0) as usize;
        let y1 = (cy + far + 1.0).ceil().min(self.h as f32).max(0.0) as usize;
        for y in y0..y1 {
            let dy = y as f32 + 0.5 - cy;
            let outer2 = far * far - dy * dy;
            if outer2 <= 0.0 {
                continue;
            }
            let outer = outer2.sqrt();
            let inner2 = near * near - dy * dy;
            let inner = if near > 0.0 && inner2 > 0.0 {
                inner2.sqrt()
            } else {
                0.0
            };
            let mut done = 0usize;
            for (a, b) in [(cx - outer, cx - inner), (cx + inner, cx + outer)] {
                let xa = ((a - 0.5).floor().max(0.0) as usize).max(done);
                let xb = (((b + 0.5).ceil().max(0.0)) as usize).min(self.w);
                if xa >= xb {
                    continue;
                }
                done = xb;
                let row = &mut self.buf[(y * self.w + xa) * 4..(y * self.w + xb) * 4];
                for (x, pixel) in (xa..xb).zip(row.chunks_exact_mut(4)) {
                    let dx = x as f32 + 0.5 - cx;
                    let off = ((dx * dx + dy * dy).sqrt() - r).abs();
                    let src = table[((off * FINE + 0.5) as usize).min(SIZE - 1)];
                    if src != 0 {
                        over(pixel, src);
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn blend_mask(
        &mut self,
        mask: &[u8],
        mw: usize,
        mh: usize,
        x: i32,
        y: i32,
        rgb: [u8; 3],
        alpha256: u32,
    ) {
        let sx0 = (-x).max(0) as usize;
        let sy0 = (-y).max(0) as usize;
        let dx0 = x.max(0) as usize;
        let dy0 = y.max(0) as usize;
        if sx0 >= mw || sy0 >= mh || dx0 >= self.w || dy0 >= self.h {
            return;
        }
        let cw = (mw - sx0).min(self.w - dx0);
        let ch = (mh - sy0).min(self.h - dy0);
        for r in 0..ch {
            let src = &mask[(sy0 + r) * mw + sx0..(sy0 + r) * mw + sx0 + cw];
            let dst =
                &mut self.buf[((dy0 + r) * self.w + dx0) * 4..((dy0 + r) * self.w + dx0 + cw) * 4];
            for (d, &c) in dst.chunks_exact_mut(4).zip(src) {
                if c == 0 {
                    continue;
                }
                let a = (u32::from(c) * alpha256) >> 8;
                if a == 0 {
                    continue;
                }
                over(d, premul(rgb, a.min(255)));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// glyph cache
// ---------------------------------------------------------------------------------------------------------------------

struct Hi {
    xmin: i32,
    /// Top edge relative to the baseline, y down, in hi-res pixels.
    top: i32,
    w: usize,
    h: usize,
    data: Vec<u8>,
}

struct Glyph {
    left: i32,
    top: i32,
    w: usize,
    h: usize,
    fill: Vec<u8>,
    outline: Vec<u8>,
}

#[derive(Hash, PartialEq, Eq, Clone, Copy)]
struct GKey {
    ch: char,
    px4: u32,
    sx: u8,
    sy: u8,
    outline_q: u16,
}

const SS: i32 = 4;

fn floor_div(a: i32, b: i32) -> i32 {
    a.div_euclid(b)
}

/// Which layers of an outlined glyph to draw (the ring draws every outline first, then every fill).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parts {
    /// Outline then fill.
    Both,
    /// Dark outline only.
    Outline,
    /// Fill only.
    Fill,
}

/// Font plus glyph caches.
pub struct TextEngine {
    font: fontdue::Font,
    hi: HashMap<(char, u32), Hi>,
    glyphs: HashMap<GKey, Glyph>,
    /// Dark outline offsets (design pixels) used for outlined glyphs.
    pub outline_offsets: Vec<(f64, f64)>,
}

impl TextEngine {
    /// Engine with the given TTF bytes.
    pub fn new(ttf: &[u8]) -> Result<TextEngine, String> {
        let font = fontdue::Font::from_bytes(ttf, fontdue::FontSettings::default())
            .map_err(|e| e.to_string())?;
        Ok(TextEngine {
            font,
            hi: HashMap::new(),
            glyphs: HashMap::new(),
            outline_offsets: rr_core::consts::OUTLINE_OFFSETS.to_vec(),
        })
    }

    /// Replaces the font and clears the caches.
    pub fn set_font(&mut self, ttf: &[u8]) -> Result<(), String> {
        let font = fontdue::Font::from_bytes(ttf, fontdue::FontSettings::default())
            .map_err(|e| e.to_string())?;
        self.font = font;
        self.hi.clear();
        self.glyphs.clear();
        Ok(())
    }

    /// Advance width of `ch` at `px`.
    pub fn advance(&self, ch: char, px: f32) -> f32 {
        self.font.metrics(ch, px).advance_width
    }

    /// Width of a string at `px`.
    pub fn measure(&self, text: &str, px: f32) -> f32 {
        text.chars().map(|c| self.advance(c, px)).sum()
    }

    /// `(ascent, descent)` at `px` (descent is negative).
    pub fn vmetrics(&self, px: f32) -> (f32, f32) {
        match self.font.horizontal_line_metrics(px) {
            Some(m) => (m.ascent, m.descent),
            None => (px * 0.8, -px * 0.2),
        }
    }

    fn quant(px: f32) -> u32 {
        ((px.clamp(1.0, 400.0)) * 4.0).round() as u32
    }

    fn ensure_hi(&mut self, ch: char, px4: u32) {
        if self.hi.contains_key(&(ch, px4)) {
            return;
        }
        if self.hi.len() > 4000 {
            self.hi.clear();
        }
        // px4 is px*4, so the hi-res (4x) size in pixels equals px4
        let (m, data) = self.font.rasterize(ch, (px4 as f32).max(4.0));
        self.hi.insert(
            (ch, px4),
            Hi {
                xmin: m.xmin,
                top: -(m.ymin + m.height as i32),
                w: m.width,
                h: m.height,
                data,
            },
        );
    }

    fn ensure_glyph(&mut self, key: GKey, ui: f32) {
        if self.glyphs.contains_key(&key) {
            return;
        }
        if self.glyphs.len() > 20_000 {
            self.glyphs.clear();
        }
        self.ensure_hi(key.ch, key.px4);
        let hi = &self.hi[&(key.ch, key.px4)];
        let offs: Vec<(i32, i32)> = if key.outline_q > 0 {
            self.outline_offsets
                .iter()
                .map(|&(x, y)| {
                    (
                        (x as f32 * ui * SS as f32).round() as i32,
                        (y as f32 * ui * SS as f32).round() as i32,
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        let g = build_glyph(hi, i32::from(key.sx), i32::from(key.sy), &offs);
        self.glyphs.insert(key, g);
    }

    /// Draws one glyph with its pen origin (left edge, baseline) at `(x, y)`.  `outline` = ui scale for the
    /// eight-copy dark outline, `None` for plain text.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_glyph(
        &mut self,
        cv: &mut Canvas,
        ch: char,
        px: f32,
        x: f32,
        y: f32,
        rgb: [u8; 3],
        opacity: f32,
        outline: Option<(f32, [u8; 3])>,
        parts: Parts,
    ) {
        if ch == ' ' || !x.is_finite() || !y.is_finite() {
            return;
        }
        let px4 = Self::quant(px);
        let (xi, yi) = (x.floor(), y.floor());
        let sx = (((x - xi) * SS as f32) as i32).clamp(0, SS - 1) as u8;
        let sy = (((y - yi) * SS as f32) as i32).clamp(0, SS - 1) as u8;
        let (ui, outline_q) = match outline {
            Some((ui, _)) => (ui, ((ui * 100.0).round() as u16).max(1)),
            None => (0.0, 0),
        };
        let key = GKey {
            ch,
            px4,
            sx,
            sy,
            outline_q,
        };
        self.ensure_glyph(key, ui);
        let g = &self.glyphs[&key];
        let a256 = (opacity.clamp(0.0, 1.0) * 256.0).round() as u32;
        let (gx, gy) = (xi as i32 + g.left, yi as i32 + g.top);
        if let (Some((_, orgb)), true) = (outline, parts != Parts::Fill) {
            cv.blend_mask(&g.outline, g.w, g.h, gx, gy, orgb, a256);
        }
        if parts != Parts::Outline {
            cv.blend_mask(&g.fill, g.w, g.h, gx, gy, rgb, a256);
        }
    }

    /// Draws a string left-aligned from pen position `(x, y_baseline)`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_str(
        &mut self,
        cv: &mut Canvas,
        text: &str,
        px: f32,
        x: f32,
        y: f32,
        rgb: [u8; 3],
        opacity: f32,
    ) {
        let mut pen = x;
        for ch in text.chars() {
            self.draw_glyph(cv, ch, px, pen, y, rgb, opacity, None, Parts::Both);
            pen += self.advance(ch, px);
        }
    }

    /// Draws a glyph centred on `(cx, cy)` (Tk `anchor=center`), optionally outlined.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_centered(
        &mut self,
        cv: &mut Canvas,
        ch: char,
        px: f32,
        cx: f32,
        cy: f32,
        rgb: [u8; 3],
        outline: Option<(f32, [u8; 3])>,
        parts: Parts,
    ) {
        let (asc, desc) = self.vmetrics(px);
        let adv = self.advance(ch, px);
        self.draw_glyph(
            cv,
            ch,
            px,
            cx - adv / 2.0,
            cy + (asc + desc) / 2.0,
            rgb,
            1.0,
            outline,
            parts,
        );
    }
}

fn build_glyph(hi: &Hi, ox: i32, oy: i32, outline: &[(i32, i32)]) -> Glyph {
    // all shifts that touch the cell grid
    let mut min_sx = ox;
    let mut max_sx = ox;
    let mut min_sy = oy;
    let mut max_sy = oy;
    for &(dx, dy) in outline {
        min_sx = min_sx.min(ox + dx);
        max_sx = max_sx.max(ox + dx);
        min_sy = min_sy.min(oy + dy);
        max_sy = max_sy.max(oy + dy);
    }
    let (hw, hh) = (hi.w as i32, hi.h as i32);
    if hw == 0 || hh == 0 {
        return Glyph {
            left: 0,
            top: 0,
            w: 0,
            h: 0,
            fill: Vec::new(),
            outline: Vec::new(),
        };
    }
    let lx0 = floor_div(hi.xmin + min_sx, SS);
    let lx1 = floor_div(hi.xmin + hw - 1 + max_sx, SS);
    let ly0 = floor_div(hi.top + min_sy, SS);
    let ly1 = floor_div(hi.top + hh - 1 + max_sy, SS);
    let (lw, lh) = ((lx1 - lx0 + 1) as usize, (ly1 - ly0 + 1) as usize);
    let accumulate = |sx: i32, sy: i32| -> Vec<u8> {
        let mut acc = vec![0u32; lw * lh];
        for r in 0..hi.h {
            let ly = (floor_div(hi.top + r as i32 + sy, SS) - ly0) as usize;
            let row = &hi.data[r * hi.w..(r + 1) * hi.w];
            for (c, &cov) in row.iter().enumerate() {
                if cov == 0 {
                    continue;
                }
                let lx = (floor_div(hi.xmin + c as i32 + sx, SS) - lx0) as usize;
                acc[ly * lw + lx] += u32::from(cov);
            }
        }
        acc.iter()
            .map(|&v| (v / (SS * SS) as u32).min(255) as u8)
            .collect()
    };
    let fill = accumulate(ox, oy);
    let mut out_mask = vec![0u8; if outline.is_empty() { 0 } else { lw * lh }];
    for &(dx, dy) in outline {
        let m = accumulate(ox + dx, oy + dy);
        for (o, &c) in out_mask.iter_mut().zip(&m) {
            let (o32, c32) = (u32::from(*o), u32::from(c));
            *o = (o32 + c32 - div255(o32 * c32)).min(255) as u8;
        }
    }
    Glyph {
        left: lx0,
        top: ly0,
        w: lw,
        h: lh,
        fill,
        outline: out_mask,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: &[u8] = include_bytes!("../assets/LiberationMono-Bold.ttf");

    #[test]
    fn glyph_is_drawn_and_premultiplied() {
        let mut t = TextEngine::new(FONT).unwrap();
        let mut buf = vec![0u8; 40 * 40 * 4];
        let mut cv = Canvas {
            buf: &mut buf,
            w: 40,
            h: 40,
        };
        t.draw_centered(
            &mut cv,
            'A',
            16.0,
            20.0,
            20.0,
            [255, 128, 0],
            Some((1.0, [0, 0, 0])),
            Parts::Both,
        );
        let mut lit = 0;
        for p in buf.chunks_exact(4) {
            assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]);
            if p[3] > 0 {
                lit += 1;
            }
        }
        assert!(lit > 40, "{lit}");
    }

    #[test]
    fn subpixel_phases_differ() {
        let mut t = TextEngine::new(FONT).unwrap();
        let draw = |t: &mut TextEngine, x: f32| {
            let mut buf = vec![0u8; 30 * 30 * 4];
            let mut cv = Canvas {
                buf: &mut buf,
                w: 30,
                h: 30,
            };
            t.draw_glyph(
                &mut cv,
                'I',
                14.0,
                x,
                20.0,
                [255, 255, 255],
                1.0,
                None,
                Parts::Both,
            );
            buf
        };
        assert_ne!(draw(&mut t, 10.0), draw(&mut t, 10.5));
        assert_eq!(draw(&mut t, 10.0), draw(&mut t, 10.0));
    }
}
