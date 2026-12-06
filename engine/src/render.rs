//! CPU reference renderer: a flat bristle brush laying wet paint on canvas.
//! Each stroke has a bristle profile (streaks, ragged edges), a paint load that
//! runs out (dry-brush tail catching the canvas tooth), a reservoir that picks up
//! wet paint from the canvas (smear, dirty brush), and a height deposit (impasto).
//! The finish pass lights the height field over a canvas weave.

use crate::color::*;
use crate::grid::*;
use crate::color::Lab;
use crate::plan::{glaze_linear, keep_at, Medium, Stroke};
#[cfg(feature = "parallel")]
use rayon::prelude::*;

/// Run `f(y, row)` over the rows of a w-wide buffer, in parallel when enabled.
fn rows_mut<T: Send>(data: &mut [T], w: usize, f: impl Fn(usize, &mut [T]) + Sync + Send) {
    #[cfg(feature = "parallel")]
    data.par_chunks_mut(w).enumerate().for_each(|(y, r)| f(y, r));
    #[cfg(not(feature = "parallel"))]
    data.chunks_mut(w).enumerate().for_each(|(y, r)| f(y, r));
}

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    /// Linear RGB paint colour.
    pub col: Grid3,
    /// Paint thickness.
    pub height: Plane,
    /// Canvas weave tooth (0..1).
    pub weave: Plane,
    /// Pixels per working-image pixel.
    pub scale: f32,
    /// Guide images (working-image size) that clip strokes at shape edges.
    pub guides: Vec<Grid3>,
    /// Value-mass id map (working-image size).
    pub mass_id: Option<Grid<u32>>,
    /// Colour edge strength (working size).
    pub edge: Option<Plane>,
    /// Painting medium (Oil impasto vs Watercolour transparent washes).
    pub medium: Medium,
}

const BINS: usize = 96;

struct Bristles {
    amount: [f32; BINS],
    end: [f32; BINS],
    lift: [f32; BINS],
}

fn bristles(seed: u32, width_px: f32) -> Bristles {
    let mut rng = Rng::new(seed as u64 ^ 0xB415);
    let n = (30.0 + width_px * 0.9).min(110.0) as usize;
    let mut amount = [0.0f32; BINS];
    let mut end = [1.0f32; BINS];
    let mut lift = [0.0f32; BINS];
    let splay = rng.range(0.85, 1.0);
    for _ in 0..n {
        // bristles crowd the centre a little; outer ones are sparse (ragged edge)
        let pos = (rng.f() * 2.0 - 1.0) * splay;
        let pos = pos.signum() * pos.abs().powf(0.9);
        let wdt = rng.range(0.025, 0.07);
        let load = rng.range(0.5, 1.0);
        let e = rng.range(0.72, 1.0);
        let lf = rng.range(0.6, 1.0);
        // exp(-d^2) > 0.01 only for |d| < 2.15
        let lo = (((pos - 2.2 * wdt + 1.0) * 0.5 * BINS as f32).floor().max(0.0)) as usize;
        let hi = (((pos + 2.2 * wdt + 1.0) * 0.5 * BINS as f32).ceil().max(0.0) as usize).min(BINS);
        for b in lo..hi {
            let t = (b as f32 + 0.5) / BINS as f32 * 2.0 - 1.0;
            let d = (t - pos) / wdt;
            let k = (-d * d).exp();
            if k > 0.01 {
                amount[b] += k * load;
                end[b] = end[b].min(1.0) * (1.0 - k) + e * k;
                lift[b] += k * lf;
            }
        }
    }
    let mx = amount.iter().cloned().fold(0.0, f32::max).max(1e-6);
    for b in 0..BINS {
        let t = (b as f32 + 0.5) / BINS as f32 * 2.0 - 1.0;
        let edge = 1.0 - smoothstep(0.9, 1.0, t.abs());
        // mostly solid paint with streaky variation; true gaps are rare
        let v = (amount[b] / mx * 2.2).min(1.0);
        amount[b] = (0.8 + 0.2 * v) * edge * if v < 0.18 { 0.6 } else { 1.0 };
        lift[b] = (lift[b] / mx).min(1.0);
    }
    Bristles { amount, end, lift }
}

/// Ramer-Douglas-Peucker polyline simplification (keeps both ends).
fn simplify(p: &[[f32; 2]], tol: f32) -> Vec<[f32; 2]> {
    if p.len() <= 2 {
        return p.to_vec();
    }
    let mut keep = vec![false; p.len()];
    keep[0] = true;
    keep[p.len() - 1] = true;
    let mut stack = vec![(0usize, p.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let (ax, ay) = (p[a][0], p[a][1]);
        let (dx, dy) = (p[b][0] - ax, p[b][1] - ay);
        let l2 = (dx * dx + dy * dy).max(1e-12);
        let (mut best, mut bi) = (-1.0f32, a);
        for (i, q) in p.iter().enumerate().take(b).skip(a + 1) {
            let t = (((q[0] - ax) * dx + (q[1] - ay) * dy) / l2).clamp(0.0, 1.0);
            let (ex, ey) = (ax + t * dx - q[0], ay + t * dy - q[1]);
            let d = ex * ex + ey * ey;
            if d > best {
                best = d;
                bi = i;
            }
        }
        if best > tol * tol {
            keep[bi] = true;
            stack.push((a, bi));
            stack.push((bi, b));
        }
    }
    p.iter().zip(keep).filter(|(_, k)| *k).map(|(q, _)| *q).collect()
}

pub fn weave(w: usize, h: usize, period: f32, seed: u32) -> Plane {
    let mut p = Plane::new(w, h);
    let k = std::f32::consts::TAU / period;
    rows_mut(&mut p.data, w, |y, row| {
        for x in 0..w {
            let (fx, fy) = (x as f32, y as f32);
            // warp threads slightly irregular
            let jx = value_noise(fx * 0.05, fy * 0.004, seed) * 2.0;
            let jy = value_noise(fx * 0.004, fy * 0.05, seed + 7) * 2.0;
            let wx = ((fx + jy) * k).sin();
            let wy = ((fy + jx) * k).sin();
            // over-under: alternate which thread is on top
            let checker = (((fx + jy) / period).floor() as i32 + ((fy + jx) / period).floor() as i32) & 1;
            let top = if checker == 0 { wx.abs() } else { wy.abs() };
            let n = value_noise(fx * 0.3, fy * 0.3, seed + 3) * 0.25;
            row[x] = (0.55 * top + 0.25 * (wx * wy).abs() + n).min(1.0);
        }
    });
    p
}

/// Organic 300 gsm cold-press cotton watercolour paper grain (0 = deep valley, 1 = peak).
pub fn paper_grain(w: usize, h: usize, seed: u32) -> Plane {
    let mut p = Plane::new(w, h);
    let short = w.min(h) as f32;
    let f_coarse = 1.0 / (short / 130.0).max(5.0);
    let f_mid = 1.0 / (short / 320.0).max(2.6);
    let f_fine = 1.0 / (short / 650.0).max(1.4);
    rows_mut(&mut p.data, w, |y, row| {
        for (x, dst) in row.iter_mut().enumerate() {
            let (fx, fy) = (x as f32, y as f32);
            // Warp slightly so dimples look isotropic and organic rather than grid-aligned
            let wx = (value_noise(fx * f_coarse * 0.45, fy * f_coarse * 0.45, seed + 13) - 0.5) * 4.0;
            let wy = (value_noise(fx * f_coarse * 0.45, fy * f_coarse * 0.45, seed + 29) - 0.5) * 4.0;
            let n1 = value_noise((fx + wx) * f_coarse, (fy + wy) * f_coarse, seed + 3);
            let n2 = value_noise((fx + wy * 0.5) * f_mid, (fy + wx * 0.5) * f_mid, seed + 17);
            let n3 = value_noise(fx * f_fine, fy * f_fine, seed + 41);
            // Slight cotton fibre streaks
            let fib = value_noise(fx * f_fine * 0.35, fy * f_fine * 1.4, seed + 59) * 0.5
                + value_noise(fx * f_fine * 1.4, fy * f_fine * 0.35, seed + 71) * 0.5;
            *dst = (0.40 * n1 + 0.32 * n2 + 0.18 * n3 + 0.10 * fib).clamp(0.0, 1.0);
        }
    });
    p
}

/// Fine toothy cartridge sketch paper grain for graphite pencil (0 = valley, 1 = peak).
pub fn sketch_paper_grain(w: usize, h: usize, seed: u32) -> Plane {
    let mut p = Plane::new(w, h);
    let short = w.min(h) as f32;
    let f_fine = 1.0 / (short / 520.0).max(1.5);
    let f_mid = 1.0 / (short / 220.0).max(3.0);
    let laid = std::f32::consts::TAU / (short / 260.0).max(2.8);
    rows_mut(&mut p.data, w, |y, row| {
        for (x, dst) in row.iter_mut().enumerate() {
            let (fx, fy) = (x as f32, y as f32);
            let n1 = value_noise(fx * f_fine, fy * f_fine, seed + 5);
            let n2 = value_noise(fx * f_mid, fy * f_mid, seed + 19);
            let rib = 0.5 + 0.5 * (fy * laid + value_noise(fx * 0.02, fy * 0.02, seed + 31) * 1.4).sin();
            *dst = (0.50 * n1 + 0.30 * n2 + 0.20 * rib).clamp(0.0, 1.0);
        }
    });
    p
}

/// Coarse velvety laid/honeycomb pastel paper tooth (Canson Mi-Teintes style).
pub fn pastel_paper_grain(w: usize, h: usize, seed: u32) -> Plane {
    let mut p = Plane::new(w, h);
    let short = w.min(h) as f32;
    let per = (short / 240.0).max(3.2);
    let k = std::f32::consts::TAU / per;
    let f_tooth = 1.0 / (short / 440.0).max(1.7);
    rows_mut(&mut p.data, w, |y, row| {
        for (x, dst) in row.iter_mut().enumerate() {
            let (fx, fy) = (x as f32, y as f32);
            let jx = (value_noise(fx * 0.03, fy * 0.03, seed + 7) - 0.5) * 1.8;
            let jy = (value_noise(fx * 0.03, fy * 0.03, seed + 17) - 0.5) * 1.8;
            // Subtle laid ribs + organic honeycomb dimples
            let rib_y = 0.5 + 0.5 * ((fy + jy) * k).sin();
            let rib_x = 0.5 + 0.5 * ((fx + jx) * k * 0.65).sin();
            let tooth = value_noise((fx + jx) * f_tooth, (fy + jy) * f_tooth, seed + 37);
            let coarse = value_noise(fx * f_tooth * 0.35, fy * f_tooth * 0.35, seed + 53);
            *dst = (0.34 * rib_y + 0.16 * rib_x + 0.32 * tooth + 0.18 * coarse).clamp(0.0, 1.0);
        }
    });
    p
}

impl Canvas {
    pub fn new(w: usize, h: usize, scale: f32, seed: u32, ground: Lab) -> Self {
        Self::new_with_medium(w, h, scale, seed, ground, Medium::Oil)
    }

    pub fn new_with_medium(w: usize, h: usize, scale: f32, seed: u32, ground: Lab, medium: Medium) -> Self {
        let g = oklab_to_linear(ground);
        let weave = match medium {
            Medium::Oil | Medium::Knife => weave(w, h, (w.min(h) as f32 / 330.0).max(3.2), seed),
            Medium::Watercolour | Medium::InkWash => paper_grain(w, h, seed),
            Medium::Pencil => sketch_paper_grain(w, h, seed),
            Medium::Pastel | Medium::Charcoal => pastel_paper_grain(w, h, seed),
        };
        let mut col = Grid3::filled(w, h, g);
        let var = match medium {
            Medium::Watercolour | Medium::InkWash | Medium::Pencil => 0.025,
            Medium::Pastel | Medium::Charcoal => 0.06,
            Medium::Oil | Medium::Knife => 0.12,
        };
        rows_mut(&mut col.data, w, |y, row| {
            for (x, c) in row.iter_mut().enumerate() {
                let n = value_noise(x as f32 * 0.01, y as f32 * 0.01, seed + 11) - 0.5;
                let grain_tint = match medium {
                    Medium::Watercolour | Medium::InkWash | Medium::Pencil => (weave.data[y * w + x] - 0.5) * 0.025,
                    Medium::Pastel | Medium::Charcoal => (weave.data[y * w + x] - 0.5) * 0.07,
                    Medium::Oil | Medium::Knife => 0.0,
                };
                *c = [
                    (c[0] * (1.0 + n * var + grain_tint)).clamp(0.0, 1.0),
                    (c[1] * (1.0 + n * var * 0.9 + grain_tint)).clamp(0.0, 1.0),
                    (c[2] * (1.0 + n * var * 0.75 + grain_tint)).clamp(0.0, 1.0),
                ];
            }
        });
        Canvas { w, h, col, height: Plane::new(w, h), weave, scale, guides: Vec::new(), mass_id: None, edge: None, medium }
    }

    /// Attach the plan's clipping data (guides, masses, edges).
    pub fn attach(&mut self, plan: &crate::plan::Plan, mass_id: &Grid<u32>) {
        self.guides = plan.guides.clone();
        self.mass_id = Some(mass_id.clone());
        self.edge = Some(plan.edge.clone());
    }

    /// Thin scrubbed-in underpainting of the value masses (block-in wash).
    /// `masses` is the working-size mass reference (Oklab).
    pub fn underpaint(&mut self, masses: &Grid3, opacity: f32, seed: u32) {
        if self.medium.is_wash() {
            self.underpaint_watercolour(masses, opacity, seed);
            return;
        }
        if self.medium.is_dry() {
            self.underpaint_dry(masses, opacity, seed);
            return;
        }
        let soft = crate::grid::blur3(masses, 2.0);
        let sc = self.scale;
        let w = self.w;
        rows_mut(&mut self.col.data, w, |y, row| {
            for (x, c) in row.iter_mut().enumerate() {
                let m = oklab_to_linear(soft.sample((x as f32 + 0.5) / sc, (y as f32 + 0.5) / sc));
                // scrubbed: uneven, a little ground glows through
                let n = value_noise(x as f32 / (14.0 * sc), y as f32 / (5.0 * sc), seed + 21);
                let a = opacity * (0.8 + 0.2 * n);
                *c = lerp3(*c, m, a);
            }
        });
    }

    /// Dusty dry-media tonal rub (Pencil, Pastel, Charcoal) catching raised paper tooth.
    fn underpaint_dry(&mut self, masses: &Grid3, opacity: f32, seed: u32) {
        let soft = crate::grid::blur3(masses, 1.6);
        let sc = self.scale;
        let w = self.w;
        let grain = &self.weave.data;
        let med = self.medium;
        rows_mut(&mut self.col.data, w, |y, row| {
            for (x, c) in row.iter_mut().enumerate() {
                let lab = soft.sample((x as f32 + 0.5) / sc, (y as f32 + 0.5) / sc);
                if med == Medium::Pencil && lab[0] > 0.80 {
                    continue; // untouched white paper in highlights
                }
                let m = oklab_to_linear(lab);
                let g = grain[y * w + x];
                let tooth = if med == Medium::Pencil {
                    0.52 + 0.48 * smoothstep(0.15, 0.78, g)
                } else {
                    smoothstep(0.22, 0.78, g)
                };
                let n = value_noise(x as f32 / (16.0 * sc), y as f32 / (12.0 * sc), seed + 23);
                let a = (opacity * tooth * (0.65 + 0.35 * n)).clamp(0.0, 0.72);
                *c = lerp3(*c, m, a);
            }
        });
    }

    /// Translucent wet first wash over white cold-press paper, reserving bright highlights.
    fn underpaint_watercolour(&mut self, masses: &Grid3, opacity: f32, seed: u32) {
        let soft = crate::grid::blur3(masses, 0.9);
        let sc = self.scale;
        let w = self.w;
        let grain = &self.weave.data;
        let mut hgt = std::mem::take(&mut self.height.data);
        rows_mut(&mut self.col.data, w, |y, row| {
            for (x, c) in row.iter_mut().enumerate() {
                let lab = soft.sample((x as f32 + 0.5) / sc, (y as f32 + 0.5) / sc);
                let l = (0.14 + lab[0] * 0.84).clamp(0.12, 0.98);
                let reserve = 1.0 - smoothstep(0.87, 0.96, l);
                if reserve <= 0.005 {
                    continue;
                }
                let m = oklab_to_linear([l, lab[1], lab[2]]);
                // Wet pooling variation + settling gently into paper valleys
                let pool = value_noise(x as f32 / (22.0 * sc), y as f32 / (22.0 * sc), seed + 21);
                let g = grain[y * w + x];
                let settle = 0.90 + 0.20 * (1.0 - g);
                let a = (opacity * reserve * (0.86 + 0.20 * pool) * settle).clamp(0.0, 0.94);
                *c = glaze_linear(*c, m, a, 0.0);
            }
        });
        rows_mut(&mut hgt, w, |y, row| {
            for (x, h) in row.iter_mut().enumerate() {
                let lab = soft.sample((x as f32 + 0.5) / sc, (y as f32 + 0.5) / sc);
                let l = (0.14 + lab[0] * 0.84).clamp(0.12, 0.98);
                let reserve = 1.0 - smoothstep(0.88, 0.96, l);
                *h = opacity * reserve * 0.35;
            }
        });
        self.height.data = hgt;
    }

    /// Paint one stroke.
    pub fn paint(&mut self, s: &Stroke) {
        self.paint_all(std::slice::from_ref(s));
    }

    /// Canvas-pixel bounding box a stroke may touch (None if it paints nothing).
    fn stroke_bbox(&self, s: &Stroke) -> Option<(usize, usize, usize, usize)> {
        let sc = self.scale;
        let half = s.width * sc * 0.5;
        if s.pts.len() < 2 || half < 0.3 {
            return None;
        }
        let reach = half * 1.15 + 1.0;
        let x0 = (s.pts.iter().map(|p| p[0] * sc).fold(f32::MAX, f32::min) - reach).max(0.0) as usize;
        let y0 = (s.pts.iter().map(|p| p[1] * sc).fold(f32::MAX, f32::min) - reach).max(0.0) as usize;
        let x1 = ((s.pts.iter().map(|p| p[0] * sc).fold(f32::MIN, f32::max) + reach).max(0.0) as usize).min(self.w - 1);
        let y1 = ((s.pts.iter().map(|p| p[1] * sc).fold(f32::MIN, f32::max) + reach).max(0.0) as usize).min(self.h - 1);
        if x0 > x1 || y0 > y1 { None } else { Some((x0, y0, x1, y1)) }
    }

    /// Paint strokes in order. Strokes are grouped into waves of strokes
    /// whose bounding boxes do not overlap; a wave paints in parallel. A stroke
    /// always lands in a later wave than every earlier stroke it overlaps, so
    /// the result is identical to painting one by one.
    pub fn paint_all(&mut self, strokes: &[Stroke]) {
        const CELL: usize = 32;
        let (cw, ch) = (self.w.div_ceil(CELL), self.h.div_ceil(CELL));
        let mut last = vec![0u32; cw * ch];
        let mut waves: Vec<Vec<usize>> = Vec::new();
        for (i, s) in strokes.iter().enumerate() {
            let Some((x0, y0, x1, y1)) = self.stroke_bbox(s) else { continue };
            let (cx0, cy0, cx1, cy1) = (x0 / CELL, y0 / CELL, x1 / CELL, y1 / CELL);
            let mut wv = 0;
            for cy in cy0..=cy1 {
                for cx in cx0..=cx1 {
                    wv = wv.max(last[cy * cw + cx]);
                }
            }
            for cy in cy0..=cy1 {
                for cx in cx0..=cx1 {
                    last[cy * cw + cx] = wv + 1;
                }
            }
            if waves.len() <= wv as usize {
                waves.push(Vec::new());
            }
            waves[wv as usize].push(i);
        }
        let mut col = std::mem::take(&mut self.col.data);
        let mut hgt = std::mem::take(&mut self.height.data);
        let rc = Raw { p: col.as_mut_ptr(), w: self.w, h: self.h };
        let rh = Raw { p: hgt.as_mut_ptr(), w: self.w, h: self.h };
        {
            let me = &*self;
            let med = self.medium;
            let paint_stroke = |s: &Stroke| unsafe {
                match med {
                    Medium::Oil => me.paint_one(s, rc, rh),
                    Medium::Watercolour => me.paint_one_watercolour(s, rc, rh),
                    Medium::InkWash => {
                        if s.layer >= 6 {
                            me.paint_one_ink_pen(s, rc, rh);
                        } else {
                            me.paint_one_watercolour(s, rc, rh);
                        }
                    }
                    Medium::Pencil => me.paint_one_pencil(s, rc, rh),
                    Medium::Pastel | Medium::Charcoal => me.paint_one_chalk(s, rc, rh),
                    Medium::Knife => me.paint_one_knife(s, rc, rh),
                }
            };
            for wave in &waves {
                #[cfg(feature = "parallel")]
                wave.par_iter().for_each(|&i| paint_stroke(&strokes[i]));
                #[cfg(not(feature = "parallel"))]
                wave.iter().for_each(|&i| paint_stroke(&strokes[i]));
            }
        }
        self.col.data = col;
        self.height.data = hgt;
    }

    /// Paint one stroke (all writes stay inside the stroke's bounding box).
    /// Safety: `col`/`hgt` point to this canvas's buffers and no other thread
    /// touches this stroke's bounding box meanwhile.
    unsafe fn paint_one(&self, s: &Stroke, col: Raw<[f32; 3]>, hgt: Raw<f32>) {
        let sc = self.scale;
        // planner paths are dense (a point every 0.35 widths); drop points that
        // lie within 0.3 px of the simplified line so each pixel meets few
        // segments (the kept points are a subset, so the box only shrinks)
        let pts = simplify(&s.pts.iter().map(|p| [p[0] * sc, p[1] * sc]).collect::<Vec<_>>(), 0.3);
        let half = s.width * sc * 0.5;
        if pts.len() < 2 || half < 0.3 {
            return;
        }
        let mut cum = vec![0.0f32];
        for i in 1..pts.len() {
            let d = ((pts[i][0] - pts[i - 1][0]).powi(2) + (pts[i][1] - pts[i - 1][1]).powi(2)).sqrt();
            cum.push(cum[i - 1] + d);
        }
        let total = *cum.last().unwrap();
        if total < 0.5 {
            return;
        }
        let br = bristles(s.seed, half * 2.0);
        let mut rng = Rng::new(s.seed as u64);
        let decay = rng.range(0.6, 1.2);
        let dry = rng.f() < 0.45 && s.colour[0] > 0.35;

        // reservoir colour along the stroke (smear / dirty brush)
        let ns = ((total / (half * 0.5)).ceil() as usize).clamp(2, 64);
        let paint_lin = oklab_to_linear(s.colour);
        let mut res = vec![paint_lin; ns + 1];
        let mut cur = paint_lin;
        for k in 0..=ns {
            let sd = total * k as f32 / ns as f32;
            let p = point_at(&pts, &cum, sd);
            let under = col.sample(p[0], p[1]);
            let wet = s.wet * (total / ns as f32) / (half * 2.0);
            cur = lerp3(cur, under, wet.min(0.5));
            res[k] = cur;
        }

        // per-stroke lookup tables along the length (1 entry per pixel)
        let nl = total.ceil() as usize + 2;
        let seed_e = s.seed.wrapping_mul(31);
        let wob_t: Vec<f32> = (0..nl)
            .map(|i| {
                let sd = i as f32;
                (value_noise(sd / (half * 1.6), 0.0, seed_e) - 0.5) * 0.22 + (value_noise(sd / (half * 0.35), 3.0, seed_e) - 0.5) * 0.05
            })
            .collect();
        // unit tangent along the stroke per length pixel (for streaked cut edges)
        let tan_t: Vec<[f32; 2]> = (0..nl)
            .map(|i| {
                let sd = (i as f32).min(total);
                let a = point_at(&pts, &cum, (sd - 1.0).max(0.0));
                let b = point_at(&pts, &cum, (sd + 1.0).min(total));
                let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                let l = (dx * dx + dy * dy).sqrt().max(1e-6);
                [dx / l, dy / l]
            })
            .collect();
        let load_t: Vec<f32> = (0..nl).map(|i| s.load * (1.0 - 0.6 * (i as f32 / total).min(1.0).powf(1.6) * decay).max(0.2)).collect();

        // rasterise segment capsules into a scratch buffer: nearest (d2, sd, signed)
        let reach = half * 1.15 + 1.0;
        let bx0 = (pts.iter().map(|p| p[0]).fold(f32::MAX, f32::min) - reach).max(0.0) as usize;
        let by0 = (pts.iter().map(|p| p[1]).fold(f32::MAX, f32::min) - reach).max(0.0) as usize;
        let bx1 = ((pts.iter().map(|p| p[0]).fold(f32::MIN, f32::max) + reach) as usize).min(self.w - 1);
        let by1 = ((pts.iter().map(|p| p[1]).fold(f32::MIN, f32::max) + reach) as usize).min(self.h - 1);
        if bx0 > bx1 || by0 > by1 {
            return;
        }
        let (bw, bh) = (bx1 - bx0 + 1, by1 - by0 + 1);
        let mut near = vec![(f32::MAX, 0.0f32, 0.0f32); bw * bh];
        for i in 0..pts.len() - 1 {
            let (ax, ay) = (pts[i][0], pts[i][1]);
            let (dx, dy) = (pts[i + 1][0] - ax, pts[i + 1][1] - ay);
            let l2 = dx * dx + dy * dy;
            if l2 < 1e-6 {
                continue;
            }
            let len = l2.sqrt();
            let sx0 = ((ax.min(ax + dx) - reach).max(bx0 as f32)) as usize;
            let sy0 = ((ay.min(ay + dy) - reach).max(by0 as f32)) as usize;
            let sx1 = ((ax.max(ax + dx) + reach) as usize).min(bx1);
            let sy1 = ((ay.max(ay + dy) + reach) as usize).min(by1);
            let r2 = reach * reach;
            for y in sy0..=sy1 {
                let py = y as f32 + 0.5;
                for x in sx0..=sx1 {
                    let px = x as f32 + 0.5;
                    let t = (((px - ax) * dx + (py - ay) * dy) / l2).clamp(0.0, 1.0);
                    let (qx, qy) = (ax + t * dx - px, ay + t * dy - py);
                    let d2 = qx * qx + qy * qy;
                    if d2 > r2 {
                        continue;
                    }
                    let slot = &mut near[(y - by0) * bw + (x - bx0)];
                    if d2 < slot.0 {
                        let side = dx * (py - ay) - dy * (px - ax);
                        *slot = (d2, cum[i] + t * len, side.signum() * d2.sqrt());
                    }
                }
            }
        }

        let head = half * 0.4;
        let thick = s.thick;
        let guide = self.guides.get(s.guide as usize);
        let ids = self.mass_id.as_ref();
        let edge = self.edge.as_ref();
        let clipping = s.clip > 0.0 || s.mass != u32::MAX;
        // the cut test is smooth at working resolution: evaluate it lazily on a
        // working-size grid over the stroke box (plus drag reach), then read it
        // bilinearly (far fewer keep_at calls than one or two per canvas pixel)
        let drag_cap = 16.0 * sc;
        let reach_w = (drag_cap / sc).ceil() as isize + 2;
        let gx0 = (bx0 as f32 / sc).floor() as isize - reach_w;
        let gy0 = (by0 as f32 / sc).floor() as isize - reach_w;
        let gw = ((bx1 + 1) as f32 / sc).ceil() as isize + reach_w - gx0 + 1;
        let gh = ((by1 + 1) as f32 / sc).ceil() as isize + reach_w - gy0 + 1;
        let mut kgrid: Vec<f32> = if clipping { vec![-1.0; (gw * gh) as usize] } else { Vec::new() };
        let mut keep = |u: f32, v: f32| -> f32 {
            // u, v in working pixels; grid node i sits at pixel centre i + 0.5
            let fu = (u - 0.5 - gx0 as f32).clamp(0.0, (gw - 1) as f32 - 0.001);
            let fv = (v - 0.5 - gy0 as f32).clamp(0.0, (gh - 1) as f32 - 0.001);
            let (iu, iv) = (fu as isize, fv as isize);
            let (tu, tv) = (fu - iu as f32, fv - iv as f32);
            let mut node = |i: isize, j: isize| -> f32 {
                let k = (j * gw + i) as usize;
                if kgrid[k] < 0.0 {
                    kgrid[k] = keep_at(s, guide, ids, edge, (gx0 + i) as f32 + 0.5, (gy0 + j) as f32 + 0.5);
                }
                kgrid[k]
            };
            let a = node(iu, iv) + (node(iu + 1, iv) - node(iu, iv)) * tu;
            let b = node(iu, iv + 1) + (node(iu + 1, iv + 1) - node(iu, iv + 1)) * tu;
            a + (b - a) * tv
        };
        for y in by0..=by1 {
            for x in bx0..=bx1 {
                let (d2, sd, signed) = near[(y - by0) * bw + (x - bx0)];
                if d2 == f32::MAX {
                    continue;
                }
                let li = (sd as usize).min(nl - 1);
                let taper = 1.0 - 0.28 * (sd / total).powi(2);
                let t = signed / (half * taper) * (1.0 + wob_t[li]);
                if t.abs() >= 1.0 {
                    continue;
                }
                let u = sd / total;
                let bin = (((t + 1.0) * 0.5 * BINS as f32) as usize).min(BINS - 1);
                if u > br.end[bin] {
                    continue;
                }
                let load = load_t[li];
                let head_k = smoothstep(0.0, head, sd + head * 0.35 * (1.0 - t * t));
                let tail_k = 1.0 - smoothstep(br.end[bin] - 0.12, br.end[bin], u);
                let catch = if dry {
                    let tooth = (self.weave.at(x, y) * 0.6 + hgt.at(x, y).min(1.0) * 0.4) + (hash2(x as i32, y as i32, s.seed) - 0.5) * 0.25;
                    let dry_need = 1.15 - load * 1.6;
                    smoothstep(dry_need - 0.15, dry_need + 0.15, tooth)
                } else {
                    1.0
                };
                // feathered own edge (shape edges come from clipping)
                let feather = 1.0 - smoothstep(0.84, 1.0, t.abs());
                let mut a = (br.amount[bin] * head_k * tail_k * catch * feather * (0.55 + 0.45 * load / s.load.max(0.01))).clamp(0.0, 1.0) * s.load;
                if clipping {
                    // test the cut a little along the stroke, by an amount set per bristle:
                    // the clipped edge becomes ragged streaks of dragged paint, not a blob outline
                    // (only ever pulls the edge in, so paint never spills into the next shape)
                    // (capped, so a tiny island cannot carve a long hole in a big stroke)
                    let off = (((br.lift[bin] - 0.55) * half * 0.9 + (br.end[bin] - 0.86) * half * 1.2) * s.drag).clamp(-drag_cap, drag_cap);
                    let tg = tan_t[li];
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let k0 = keep(px / sc, py / sc);
                    let k1 = if k0 > 0.0 && s.drag > 0.15 && off.abs() > 0.3 { keep((px + tg[0] * off) / sc, (py + tg[1] * off) / sc) } else { k0 };
                    // paint is there or not: a partial keep becomes a crisp cut at a
                    // per-bristle threshold (ragged streaks), never a see-through fade
                    let thr = 0.3 + 0.4 * hash2(bin as i32, 17, s.seed);
                    a *= smoothstep(thr - 0.12, thr + 0.12, k0.min(k1));
                }
                if a <= 0.004 {
                    continue;
                }
                let k = ((u * ns as f32) as usize).min(ns);
                let r = res[k];
                let old = col.at(x, y);
                // wet-into-wet: a running-dry brush mixes with the paint under it
                let r = lerp3(r, old, (s.wet * 1.5 * (1.0 - load / s.load.max(0.01))).min(0.4));
                let streak = 1.0 + (br.lift[bin] - 0.6) * 0.14 * s.texture;
                let c = [r[0] * streak, r[1] * streak, r[2] * streak];
                let op = a.min(1.0);
                col.set(x, y, lerp3(old, c, op));
                let ridge = 0.6 + 0.8 * smoothstep(0.55, 0.92, t.abs());
                let groove = 1.0 - 0.35 * s.texture * (1.0 - br.lift[bin]);
                let blob = 1.0 + 0.6 * (-(sd / (half * 1.2))).exp();
                let dep = thick * ridge * groove * blob * load;
                let hold = hgt.at(x, y);
                // new paint mostly buries the ridges under it, so relief follows the top colour
                hgt.set(x, y, hold * (1.0 - 0.85 * op) + dep * op);
            }
        }
    }

    /// Paint one transparent watercolour wash/glaze stroke with capillary edge
    /// darkening (backrun rim), paper valley granulation, and dry-brush accents.
    unsafe fn paint_one_watercolour(&self, s: &Stroke, col: Raw<[f32; 3]>, hgt: Raw<f32>) {
        let sc = self.scale;
        let pts = simplify(&s.pts.iter().map(|p| [p[0] * sc, p[1] * sc]).collect::<Vec<_>>(), 0.35);
        let half = s.width * sc * 0.5;
        if pts.len() < 2 || half < 0.3 {
            return;
        }
        let mut cum = vec![0.0f32; pts.len()];
        for i in 1..pts.len() {
            let (dx, dy) = (pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1]);
            cum[i] = cum[i - 1] + (dx * dx + dy * dy).sqrt();
        }
        let total = cum[pts.len() - 1];
        if total < 0.5 {
            return;
        }
        let pig = oklab_to_linear(s.colour);
        let mut rng = Rng::new(s.seed as u64 ^ 0x57C0);
        // Subtle water-flow pigment variation along the stroke (wet-in-wet bleed)
        let ns = ((total / (half * 0.7).max(2.0)).ceil() as usize).clamp(4, 96);
        let mut flow = Vec::with_capacity(ns + 1);
        let mut cur = pig;
        flow.push(cur);
        for i in 1..=ns {
            let u = i as f32 / ns as f32;
            let p = point_at(&pts, &cum, u * total);
            let old = col.sample(p[0], p[1]);
            // Wet-on-wet washes pick up a whisper of wet pigment already on the paper
            let pickup = (s.wet * 0.28).min(0.18);
            cur = lerp3(cur, old, pickup);
            // Pull back toward the brush's own pigment so colours stay lively
            cur = lerp3(cur, pig, 0.45);
            flow.push(cur);
        }

        let nl = (total as usize).max(2);
        let mut wob_t = Vec::with_capacity(nl);
        let mut load_t = Vec::with_capacity(nl);
        for i in 0..nl {
            let u = i as f32 / nl as f32;
            let wv = (value_noise(u * 6.5, s.seed as f32 * 0.013, s.seed + 3) - 0.5) * 0.26;
            wob_t.push(wv);
            // Wash stays juicy across most of the stroke, tapering at the tail
            let decay = 1.0 - 0.35 * u * u;
            load_t.push((s.load * decay).max(0.04));
        }

        let reach = half * 1.15 + 1.0;
        let bx0 = (pts.iter().map(|p| p[0]).fold(f32::MAX, f32::min) - reach).max(0.0) as usize;
        let by0 = (pts.iter().map(|p| p[1]).fold(f32::MAX, f32::min) - reach).max(0.0) as usize;
        let bx1 = ((pts.iter().map(|p| p[0]).fold(f32::MIN, f32::max) + reach) as usize).min(self.w - 1);
        let by1 = ((pts.iter().map(|p| p[1]).fold(f32::MIN, f32::max) + reach) as usize).min(self.h - 1);
        if bx0 > bx1 || by0 > by1 {
            return;
        }
        let (bw, bh) = (bx1 - bx0 + 1, by1 - by0 + 1);
        let mut near = vec![(f32::MAX, 0.0f32, 0.0f32); bw * bh];
        for i in 0..pts.len() - 1 {
            let (ax, ay) = (pts[i][0], pts[i][1]);
            let (dx, dy) = (pts[i + 1][0] - ax, pts[i + 1][1] - ay);
            let l2 = dx * dx + dy * dy;
            if l2 < 1e-6 {
                continue;
            }
            let len = l2.sqrt();
            let sx0 = ((ax.min(ax + dx) - reach).max(bx0 as f32)) as usize;
            let sy0 = ((ay.min(ay + dy) - reach).max(by0 as f32)) as usize;
            let sx1 = ((ax.max(ax + dx) + reach) as usize).min(bx1);
            let sy1 = ((ay.max(ay + dy) + reach) as usize).min(by1);
            let r2 = reach * reach;
            for y in sy0..=sy1 {
                let py = y as f32 + 0.5;
                for x in sx0..=sx1 {
                    let px = x as f32 + 0.5;
                    let t = (((px - ax) * dx + (py - ay) * dy) / l2).clamp(0.0, 1.0);
                    let (qx, qy) = (ax + t * dx - px, ay + t * dy - py);
                    let d2 = qx * qx + qy * qy;
                    if d2 > r2 {
                        continue;
                    }
                    let slot = &mut near[(y - by0) * bw + (x - bx0)];
                    if d2 < slot.0 {
                        let side = dx * (py - ay) - dy * (px - ax);
                        *slot = (d2, cum[i] + t * len, side.signum() * d2.sqrt());
                    }
                }
            }
        }

        let guide = self.guides.get(s.guide as usize);
        let ids = self.mass_id.as_ref();
        let edge = self.edge.as_ref();
        let clipping = s.clip > 0.0 || s.mass != u32::MAX;
        let gx0 = (bx0 as f32 / sc).floor() as isize - 2;
        let gy0 = (by0 as f32 / sc).floor() as isize - 2;
        let gw = ((bx1 + 1) as f32 / sc).ceil() as isize + 2 - gx0 + 1;
        let gh = ((by1 + 1) as f32 / sc).ceil() as isize + 2 - gy0 + 1;
        let mut kgrid: Vec<f32> = if clipping { vec![-1.0; (gw * gh) as usize] } else { Vec::new() };
        let mut keep = |u: f32, v: f32| -> f32 {
            let fu = (u - 0.5 - gx0 as f32).clamp(0.0, (gw - 1) as f32 - 0.001);
            let fv = (v - 0.5 - gy0 as f32).clamp(0.0, (gh - 1) as f32 - 0.001);
            let (iu, iv) = (fu as isize, fv as isize);
            let (tu, tv) = (fu - iu as f32, fv - iv as f32);
            let mut node = |i: isize, j: isize| -> f32 {
                let k = (j * gw + i) as usize;
                if kgrid[k] < 0.0 {
                    kgrid[k] = keep_at(s, guide, ids, edge, (gx0 + i) as f32 + 0.5, (gy0 + j) as f32 + 0.5);
                }
                kgrid[k]
            };
            let a = node(iu, iv) + (node(iu + 1, iv) - node(iu, iv)) * tu;
            let b = node(iu, iv + 1) + (node(iu + 1, iv + 1) - node(iu, iv + 1)) * tu;
            a + (b - a) * tv
        };

        let gran_str = s.thick.clamp(0.0, 2.2);
        let body = if s.layer >= 5 { 0.34 } else if s.layer == 4 { 0.14 } else { 0.04 };
        let dry_brush = s.layer >= 4 && rng.f() < 0.45;
        let head = half * 0.45;

        for y in by0..=by1 {
            for x in bx0..=bx1 {
                let (d2, sd, signed) = near[(y - by0) * bw + (x - bx0)];
                if d2 == f32::MAX {
                    continue;
                }
                let li = (sd as usize).min(nl - 1);
                let u = sd / total;
                // Taper gently at both ends like a pointed sable/mop brush
                let taper = 1.0 - 0.22 * (u * 2.0 - 1.0).powi(2);
                let t = signed / (half * taper) * (1.0 + wob_t[li]);
                let ta = t.abs();
                if ta >= 1.0 {
                    continue;
                }
                let head_k = smoothstep(0.0, head, sd + head * 0.3 * (1.0 - t * t));
                let tail_k = 1.0 - smoothstep(0.84, 1.0, u);
                // Soft watercolour wash edge (gentler feather than stiff flat oil bristles)
                let edge_feather = 1.0 - smoothstep(0.76, 1.0, ta);
                let mut a = load_t[li] * head_k * tail_k * edge_feather;

                let mut clip_rim = 0.0f32;
                if clipping {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let k0 = keep(px / sc, py / sc);
                    // Light washes flow smoothly up to the boundary; darker glazes cut crisply
                    let cut = if s.colour[0] > 0.58 {
                        smoothstep(0.02, 0.28, k0)
                    } else {
                        smoothstep(0.05, 0.36, k0)
                    };
                    a *= cut;
                    // Subtle capillary pigment rim right inside clipped shape edge
                    clip_rim = smoothstep(0.16, 0.48, k0) * (1.0 - smoothstep(0.48, 0.82, k0));
                }
                if a <= 0.003 {
                    continue;
                }

                let grain = self.weave.at(x, y);
                // Dry-brush detail strokes skip over raised paper peaks (classic sparkle!)
                if dry_brush {
                    let skip = smoothstep(0.40, 0.84, grain + (u - 0.5) * 0.22);
                    a *= 1.0 - 0.55 * skip;
                    if a <= 0.003 {
                        continue;
                    }
                }

                // Capillary edge darkening: delicate darker pigment tide-mark at wash edge
                let stroke_rim = smoothstep(0.62, 0.92, ta) * (1.0 - smoothstep(0.92, 1.0, ta));
                let rim = (stroke_rim + clip_rim * 0.65).min(1.0) * (0.20 + s.wet * 1.1) * gran_str.min(1.5);
                // Granulation: pigment settles slightly thicker in cold-press paper valleys
                let valley = 1.0 + (0.5 - grain) * 0.42 * gran_str.min(1.6);
                let op = (a * valley * (1.0 + 0.28 * rim)).clamp(0.0, 0.88);

                let ki = ((u * ns as f32) as usize).min(ns);
                let mut c = flow[ki];
                // Subtle internal pooling variation + delicate darker pigment at capillary rim
                let pool = 0.95 + 0.10 * value_noise(x as f32 / (18.0 * sc), y as f32 / (18.0 * sc), s.seed + 91);
                let rim_tint = 1.0 - 0.14 * rim;
                let mul_c = pool * rim_tint;
                c = [(c[0] * mul_c).clamp(0.02, 1.0), (c[1] * mul_c).clamp(0.02, 1.0), (c[2] * mul_c).clamp(0.02, 1.0)];

                let old = col.at(x, y);
                col.set(x, y, glaze_linear(old, c, op, body));
                let hold = hgt.at(x, y);
                hgt.set(x, y, (hold + op * (0.35 + 0.30 * rim)).min(2.5));
            }
        }
    }

    /// Crisp fountain-pen / fineliner nib stroke for Ink & Wash contours & hatching.
    unsafe fn paint_one_ink_pen(&self, s: &Stroke, col: Raw<[f32; 3]>, hgt: Raw<f32>) {
        let sc = self.scale;
        let pts = simplify(&s.pts.iter().map(|p| [p[0] * sc, p[1] * sc]).collect::<Vec<_>>(), 0.25);
        let half = (s.width * sc * 0.5).max(0.55);
        if pts.len() < 2 {
            return;
        }
        let mut cum = vec![0.0f32; pts.len()];
        for i in 1..pts.len() {
            let (dx, dy) = (pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1]);
            cum[i] = cum[i - 1] + (dx * dx + dy * dy).sqrt();
        }
        let total = cum[pts.len() - 1];
        if total < 0.5 {
            return;
        }
        let ink = oklab_to_linear(s.colour);
        let reach = half * 1.25 + 1.0;
        let bx0 = (pts.iter().map(|p| p[0]).fold(f32::MAX, f32::min) - reach).max(0.0) as usize;
        let by0 = (pts.iter().map(|p| p[1]).fold(f32::MAX, f32::min) - reach).max(0.0) as usize;
        let bx1 = ((pts.iter().map(|p| p[0]).fold(f32::MIN, f32::max) + reach) as usize).min(self.w - 1);
        let by1 = ((pts.iter().map(|p| p[1]).fold(f32::MIN, f32::max) + reach) as usize).min(self.h - 1);
        if bx0 > bx1 || by0 > by1 {
            return;
        }
        let (bw, bh) = (bx1 - bx0 + 1, by1 - by0 + 1);
        let mut near = vec![(f32::MAX, 0.0f32); bw * bh];
        for i in 0..pts.len() - 1 {
            let (ax, ay) = (pts[i][0], pts[i][1]);
            let (dx, dy) = (pts[i + 1][0] - ax, pts[i + 1][1] - ay);
            let l2 = dx * dx + dy * dy;
            if l2 < 1e-6 {
                continue;
            }
            let len = l2.sqrt();
            let sx0 = ((ax.min(ax + dx) - reach).max(bx0 as f32)) as usize;
            let sy0 = ((ay.min(ay + dy) - reach).max(by0 as f32)) as usize;
            let sx1 = ((ax.max(ax + dx) + reach) as usize).min(bx1);
            let sy1 = ((ay.max(ay + dy) + reach) as usize).min(by1);
            let r2 = reach * reach;
            for y in sy0..=sy1 {
                let py = y as f32 + 0.5;
                for x in sx0..=sx1 {
                    let px = x as f32 + 0.5;
                    let t = (((px - ax) * dx + (py - ay) * dy) / l2).clamp(0.0, 1.0);
                    let (qx, qy) = (ax + t * dx - px, ay + t * dy - py);
                    let d2 = qx * qx + qy * qy;
                    if d2 > r2 {
                        continue;
                    }
                    let slot = &mut near[(y - by0) * bw + (x - bx0)];
                    if d2 < slot.0 {
                        *slot = (d2, cum[i] + t * len);
                    }
                }
            }
        }
        for y in by0..=by1 {
            for x in bx0..=bx1 {
                let (d2, sd) = near[(y - by0) * bw + (x - bx0)];
                if d2 == f32::MAX {
                    continue;
                }
                let u = sd / total;
                // Natural fountain-pen nib taper at start & tail + slight hand pressure modulation
                let nib = (1.0 - 0.52 * (u * 2.0 - 1.0).powi(4))
                    * (0.82 + 0.32 * value_noise(u * 5.0, s.seed as f32 * 0.01, s.seed));
                let r = (half * nib).max(0.45);
                let dist = d2.sqrt();
                if dist >= r + 0.6 {
                    continue;
                }
                let cov = 1.0 - smoothstep((r - 0.55).max(0.0), r + 0.55, dist);
                // Tiny ink skip on deep paper valleys gives real pen-on-cold-press charm
                let grain = self.weave.at(x, y);
                let bite = 0.78 + 0.22 * smoothstep(0.18, 0.55, grain);
                let op = (s.load * cov * bite).clamp(0.0, 0.94);
                if op <= 0.004 {
                    continue;
                }
                let old = col.at(x, y);
                col.set(x, y, lerp3(old, ink, op));
                hgt.set(x, y, (hgt.at(x, y) + op * 0.2).min(2.5));
            }
        }
    }

    /// Graphite pencil stroke: sharp tapering lead catching raised cartridge-paper peaks.
    unsafe fn paint_one_pencil(&self, s: &Stroke, col: Raw<[f32; 3]>, hgt: Raw<f32>) {
        let sc = self.scale;
        let pts = simplify(&s.pts.iter().map(|p| [p[0] * sc, p[1] * sc]).collect::<Vec<_>>(), 0.25);
        let half = (s.width * sc * 0.5).max(0.55);
        if pts.len() < 2 {
            return;
        }
        let mut cum = vec![0.0f32; pts.len()];
        for i in 1..pts.len() {
            let (dx, dy) = (pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1]);
            cum[i] = cum[i - 1] + (dx * dx + dy * dy).sqrt();
        }
        let total = cum[pts.len() - 1];
        if total < 0.5 {
            return;
        }
        let lead = oklab_to_linear(s.colour);
        let reach = half * 1.2 + 1.0;
        let bx0 = (pts.iter().map(|p| p[0]).fold(f32::MAX, f32::min) - reach).max(0.0) as usize;
        let by0 = (pts.iter().map(|p| p[1]).fold(f32::MAX, f32::min) - reach).max(0.0) as usize;
        let bx1 = ((pts.iter().map(|p| p[0]).fold(f32::MIN, f32::max) + reach) as usize).min(self.w - 1);
        let by1 = ((pts.iter().map(|p| p[1]).fold(f32::MIN, f32::max) + reach) as usize).min(self.h - 1);
        if bx0 > bx1 || by0 > by1 {
            return;
        }
        let (bw, bh) = (bx1 - bx0 + 1, by1 - by0 + 1);
        let mut near = vec![(f32::MAX, 0.0f32); bw * bh];
        for i in 0..pts.len() - 1 {
            let (ax, ay) = (pts[i][0], pts[i][1]);
            let (dx, dy) = (pts[i + 1][0] - ax, pts[i + 1][1] - ay);
            let l2 = dx * dx + dy * dy;
            if l2 < 1e-6 {
                continue;
            }
            let len = l2.sqrt();
            let sx0 = ((ax.min(ax + dx) - reach).max(bx0 as f32)) as usize;
            let sy0 = ((ay.min(ay + dy) - reach).max(by0 as f32)) as usize;
            let sx1 = ((ax.max(ax + dx) + reach) as usize).min(bx1);
            let sy1 = ((ay.max(ay + dy) + reach) as usize).min(by1);
            let r2 = reach * reach;
            for y in sy0..=sy1 {
                let py = y as f32 + 0.5;
                for x in sx0..=sx1 {
                    let px = x as f32 + 0.5;
                    let t = (((px - ax) * dx + (py - ay) * dy) / l2).clamp(0.0, 1.0);
                    let (qx, qy) = (ax + t * dx - px, ay + t * dy - py);
                    let d2 = qx * qx + qy * qy;
                    if d2 > r2 {
                        continue;
                    }
                    let slot = &mut near[(y - by0) * bw + (x - bx0)];
                    if d2 < slot.0 {
                        *slot = (d2, cum[i] + t * len);
                    }
                }
            }
        }
        let contour = s.layer >= 6;
        let tooth_str = s.thick.clamp(0.2, 2.0);
        for y in by0..=by1 {
            for x in bx0..=bx1 {
                let (d2, sd) = near[(y - by0) * bw + (x - bx0)];
                if d2 == f32::MAX {
                    continue;
                }
                let u = sd / total;
                let taper = 1.0 - 0.55 * (u * 2.0 - 1.0).powi(2);
                let r = (half * taper).max(0.45);
                let dist = d2.sqrt();
                if dist >= r + 0.6 {
                    continue;
                }
                let radial = 1.0 - smoothstep(r * 0.25, r + 0.5, dist);
                let grain = self.weave.at(x, y);
                // Silky graphite stroke with soft cartridge-paper tooth (continuous pencil lines, not static noise)
                let tooth = smoothstep(0.14, 0.78, grain + (hash2(x as i32, y as i32, s.seed) - 0.5) * 0.08);
                let deposit = if contour { 0.65 + 0.35 * tooth } else { 0.42 + 0.58 * tooth };
                let op = (s.load * radial * deposit * (0.72 + 0.28 * tooth_str.min(1.5))).clamp(0.0, 0.88);
                if op <= 0.004 {
                    continue;
                }
                let old = col.at(x, y);
                // Graphite only darkens toward the target lead tone (never lightens!)
                let target = [old[0].min(lead[0]), old[1].min(lead[1]), old[2].min(lead[2])];
                col.set(x, y, lerp3(old, target, op));
                hgt.set(x, y, (hgt.at(x, y) + op * 0.4).min(2.5));
            }
        }
    }

    /// Velvety dry chalk / soft pastel / vine charcoal stroke catching coarse paper tooth.
    unsafe fn paint_one_chalk(&self, s: &Stroke, col: Raw<[f32; 3]>, hgt: Raw<f32>) {
        let sc = self.scale;
        let pts = simplify(&s.pts.iter().map(|p| [p[0] * sc, p[1] * sc]).collect::<Vec<_>>(), 0.35);
        let half = (s.width * sc * 0.5).max(0.55);
        if pts.len() < 2 {
            return;
        }
        let mut cum = vec![0.0f32; pts.len()];
        for i in 1..pts.len() {
            let (dx, dy) = (pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1]);
            cum[i] = cum[i - 1] + (dx * dx + dy * dy).sqrt();
        }
        let total = cum[pts.len() - 1];
        if total < 0.5 {
            return;
        }
        let pig = oklab_to_linear(s.colour);
        let reach = half * 1.2 + 1.0;
        let bx0 = (pts.iter().map(|p| p[0]).fold(f32::MAX, f32::min) - reach).max(0.0) as usize;
        let by0 = (pts.iter().map(|p| p[1]).fold(f32::MAX, f32::min) - reach).max(0.0) as usize;
        let bx1 = ((pts.iter().map(|p| p[0]).fold(f32::MIN, f32::max) + reach) as usize).min(self.w - 1);
        let by1 = ((pts.iter().map(|p| p[1]).fold(f32::MIN, f32::max) + reach) as usize).min(self.h - 1);
        if bx0 > bx1 || by0 > by1 {
            return;
        }
        let (bw, bh) = (bx1 - bx0 + 1, by1 - by0 + 1);
        let mut near = vec![(f32::MAX, 0.0f32, 0.0f32); bw * bh];
        for i in 0..pts.len() - 1 {
            let (ax, ay) = (pts[i][0], pts[i][1]);
            let (dx, dy) = (pts[i + 1][0] - ax, pts[i + 1][1] - ay);
            let l2 = dx * dx + dy * dy;
            if l2 < 1e-6 {
                continue;
            }
            let len = l2.sqrt();
            let sx0 = ((ax.min(ax + dx) - reach).max(bx0 as f32)) as usize;
            let sy0 = ((ay.min(ay + dy) - reach).max(by0 as f32)) as usize;
            let sx1 = ((ax.max(ax + dx) + reach) as usize).min(bx1);
            let sy1 = ((ay.max(ay + dy) + reach) as usize).min(by1);
            let r2 = reach * reach;
            for y in sy0..=sy1 {
                let py = y as f32 + 0.5;
                for x in sx0..=sx1 {
                    let px = x as f32 + 0.5;
                    let t = (((px - ax) * dx + (py - ay) * dy) / l2).clamp(0.0, 1.0);
                    let (qx, qy) = (ax + t * dx - px, ay + t * dy - py);
                    let d2 = qx * qx + qy * qy;
                    if d2 > r2 {
                        continue;
                    }
                    let slot = &mut near[(y - by0) * bw + (x - bx0)];
                    if d2 < slot.0 {
                        let side = dx * (py - ay) - dy * (px - ax);
                        *slot = (d2, cum[i] + t * len, side.signum() * d2.sqrt());
                    }
                }
            }
        }

        let guide = self.guides.get(s.guide as usize);
        let ids = self.mass_id.as_ref();
        let edge = self.edge.as_ref();
        let clipping = self.medium == Medium::Pastel && (s.clip > 0.0 || s.mass != u32::MAX);
        let gx0 = (bx0 as f32 / sc).floor() as isize - 2;
        let gy0 = (by0 as f32 / sc).floor() as isize - 2;
        let gw = ((bx1 + 1) as f32 / sc).ceil() as isize + 2 - gx0 + 1;
        let gh = ((by1 + 1) as f32 / sc).ceil() as isize + 2 - gy0 + 1;
        let mut kgrid: Vec<f32> = if clipping { vec![-1.0; (gw * gh) as usize] } else { Vec::new() };
        let mut keep = |u: f32, v: f32| -> f32 {
            let fu = (u - 0.5 - gx0 as f32).clamp(0.0, (gw - 1) as f32 - 0.001);
            let fv = (v - 0.5 - gy0 as f32).clamp(0.0, (gh - 1) as f32 - 0.001);
            let (iu, iv) = (fu as isize, fv as isize);
            let (tu, tv) = (fu - iu as f32, fv - iv as f32);
            let mut node = |i: isize, j: isize| -> f32 {
                let k = (j * gw + i) as usize;
                if kgrid[k] < 0.0 {
                    kgrid[k] = keep_at(s, guide, ids, edge, (gx0 + i) as f32 + 0.5, (gy0 + j) as f32 + 0.5);
                }
                kgrid[k]
            };
            let a = node(iu, iv) + (node(iu + 1, iv) - node(iu, iv)) * tu;
            let b = node(iu, iv + 1) + (node(iu + 1, iv + 1) - node(iu, iv + 1)) * tu;
            a + (b - a) * tv
        };

        let is_charcoal_shadow = self.medium == Medium::Charcoal && s.wet < 0.5;
        let tooth_amt = s.thick.clamp(0.1, 2.0);
        for y in by0..=by1 {
            for x in bx0..=bx1 {
                let (d2, sd, signed) = near[(y - by0) * bw + (x - bx0)];
                if d2 == f32::MAX {
                    continue;
                }
                let u = sd / total;
                let taper = 1.0 - 0.20 * (u * 2.0 - 1.0).powi(2);
                let ta = (signed / (half * taper)).abs();
                if ta >= 1.0 {
                    continue;
                }
                // Dusty chalk edges break up organically with pixel-scale powder noise
                let dust = hash2(x as i32, y as i32, s.seed);
                let edge_k = 1.0 - smoothstep(0.62, 1.0, ta + (dust - 0.5) * 0.22);
                let tail_k = 1.0 - smoothstep(0.80, 1.0, u);
                let mut a = s.load * edge_k * tail_k;
                if clipping {
                    let k0 = keep((x as f32 + 0.5) / sc, (y as f32 + 0.5) / sc);
                    a *= smoothstep(0.15, 0.58, k0);
                }
                if a <= 0.004 {
                    continue;
                }
                // Dry chalk catches coarse paper peaks; heavy chalk fills deeper into valleys
                let grain = self.weave.at(x, y);
                let fill = (s.load * 0.55 * (1.0 - 0.22 * (tooth_amt - 1.0).max(0.0))).clamp(0.1, 0.72);
                let tooth = smoothstep(0.66 - fill, 0.94 - fill * 0.7, grain + (dust - 0.5) * 0.16);
                let op = (a * (0.18 + 0.82 * tooth)).clamp(0.0, 0.94);
                if op <= 0.004 {
                    continue;
                }
                let old = col.at(x, y);
                if is_charcoal_shadow {
                    // Vine charcoal deepens shadows smoothly without washing out darker marks
                    let target = [old[0].min(pig[0]), old[1].min(pig[1]), old[2].min(pig[2])];
                    col.set(x, y, lerp3(old, target, op));
                } else {
                    // Opaque soft pastel & white chalk sit vibrantly on paper peaks
                    col.set(x, y, lerp3(old, pig, op));
                }
                hgt.set(x, y, (hgt.at(x, y) + op * 0.35).min(2.5));
            }
        }
    }

    /// Palette knife impasto slab: crisp straight blade edges, marbled colour pickup,
    /// dry canvas scrapes, and dramatic thick paint beads pushed to the blade rims.
    unsafe fn paint_one_knife(&self, s: &Stroke, col: Raw<[f32; 3]>, hgt: Raw<f32>) {
        let sc = self.scale;
        let pts = simplify(&s.pts.iter().map(|p| [p[0] * sc, p[1] * sc]).collect::<Vec<_>>(), 0.5);
        let half = s.width * sc * 0.5;
        if pts.len() < 2 || half < 0.4 {
            return;
        }
        let mut cum = vec![0.0f32; pts.len()];
        for i in 1..pts.len() {
            let (dx, dy) = (pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1]);
            cum[i] = cum[i - 1] + (dx * dx + dy * dy).sqrt();
        }
        let total = cum[pts.len() - 1];
        if total < 0.5 {
            return;
        }
        let base_rgb = oklab_to_linear(s.colour);
        // Sample marbled colour pickup along the blade path
        let ns = ((total / (half * 0.5).max(2.0)).ceil() as usize).clamp(4, 64);
        let mut res = Vec::with_capacity(ns + 1);
        let mut cur = base_rgb;
        res.push(cur);
        for i in 1..=ns {
            let u = i as f32 / ns as f32;
            let p = point_at(&pts, &cum, u * total);
            let under = col.sample(p[0], p[1]);
            let pick = (s.wet * 0.55).min(0.25);
            cur = lerp3(cur, under, pick);
            res.push(cur);
        }

        let reach = half * 1.12 + 1.0;
        let bx0 = (pts.iter().map(|p| p[0]).fold(f32::MAX, f32::min) - reach).max(0.0) as usize;
        let by0 = (pts.iter().map(|p| p[1]).fold(f32::MAX, f32::min) - reach).max(0.0) as usize;
        let bx1 = ((pts.iter().map(|p| p[0]).fold(f32::MIN, f32::max) + reach) as usize).min(self.w - 1);
        let by1 = ((pts.iter().map(|p| p[1]).fold(f32::MIN, f32::max) + reach) as usize).min(self.h - 1);
        if bx0 > bx1 || by0 > by1 {
            return;
        }
        let (bw, bh) = (bx1 - bx0 + 1, by1 - by0 + 1);
        let mut near = vec![(f32::MAX, 0.0f32, 0.0f32); bw * bh];
        for i in 0..pts.len() - 1 {
            let (ax, ay) = (pts[i][0], pts[i][1]);
            let (dx, dy) = (pts[i + 1][0] - ax, pts[i + 1][1] - ay);
            let l2 = dx * dx + dy * dy;
            if l2 < 1e-6 {
                continue;
            }
            let len = l2.sqrt();
            let sx0 = ((ax.min(ax + dx) - reach).max(bx0 as f32)) as usize;
            let sy0 = ((ay.min(ay + dy) - reach).max(by0 as f32)) as usize;
            let sx1 = ((ax.max(ax + dx) + reach) as usize).min(bx1);
            let sy1 = ((ay.max(ay + dy) + reach) as usize).min(by1);
            let r2 = reach * reach;
            for y in sy0..=sy1 {
                let py = y as f32 + 0.5;
                for x in sx0..=sx1 {
                    let px = x as f32 + 0.5;
                    let t = (((px - ax) * dx + (py - ay) * dy) / l2).clamp(0.0, 1.0);
                    let (qx, qy) = (ax + t * dx - px, ay + t * dy - py);
                    let d2 = qx * qx + qy * qy;
                    if d2 > r2 {
                        continue;
                    }
                    let slot = &mut near[(y - by0) * bw + (x - bx0)];
                    if d2 < slot.0 {
                        let side = dx * (py - ay) - dy * (px - ax);
                        *slot = (d2, cum[i] + t * len, side.signum() * d2.sqrt());
                    }
                }
            }
        }

        let guide = self.guides.get(s.guide as usize);
        let ids = self.mass_id.as_ref();
        let edge = self.edge.as_ref();
        let clipping = s.clip > 0.0 || s.mass != u32::MAX;
        let gx0 = (bx0 as f32 / sc).floor() as isize - 2;
        let gy0 = (by0 as f32 / sc).floor() as isize - 2;
        let gw = ((bx1 + 1) as f32 / sc).ceil() as isize + 2 - gx0 + 1;
        let gh = ((by1 + 1) as f32 / sc).ceil() as isize + 2 - gy0 + 1;
        let mut kgrid: Vec<f32> = if clipping { vec![-1.0; (gw * gh) as usize] } else { Vec::new() };
        let mut keep = |u: f32, v: f32| -> f32 {
            let fu = (u - 0.5 - gx0 as f32).clamp(0.0, (gw - 1) as f32 - 0.001);
            let fv = (v - 0.5 - gy0 as f32).clamp(0.0, (gh - 1) as f32 - 0.001);
            let (iu, iv) = (fu as isize, fv as isize);
            let (tu, tv) = (fu - iu as f32, fv - iv as f32);
            let mut node = |i: isize, j: isize| -> f32 {
                let k = (j * gw + i) as usize;
                if kgrid[k] < 0.0 {
                    kgrid[k] = keep_at(s, guide, ids, edge, (gx0 + i) as f32 + 0.5, (gy0 + j) as f32 + 0.5);
                }
                kgrid[k]
            };
            let a = node(iu, iv) + (node(iu + 1, iv) - node(iu, iv)) * tu;
            let b = node(iu, iv + 1) + (node(iu + 1, iv + 1) - node(iu, iv + 1)) * tu;
            a + (b - a) * tv
        };

        let mut rng = Rng::new(s.seed as u64 ^ 0x4B4E);
        // Occasional scraped dry-blade tail where knife skims canvas tooth
        let scrape_start = rng.range(0.55, 0.92);
        let thick = s.thick;

        for y in by0..=by1 {
            for x in bx0..=bx1 {
                let (d2, sd, signed) = near[(y - by0) * bw + (x - bx0)];
                if d2 == f32::MAX {
                    continue;
                }
                let u = sd / total;
                // Flat angular metal blade (almost no taper — crisp slab!)
                let ta = (signed / half).abs();
                if ta >= 1.0 {
                    continue;
                }
                // Crisp straight blade edge (much sharper than soft bristles)
                let edge_k = 1.0 - smoothstep(0.92, 1.0, ta);
                let end_k = 1.0 - smoothstep(0.95, 1.0, u);
                let mut a = s.load * edge_k * end_k;
                if clipping {
                    let k0 = keep((x as f32 + 0.5) / sc, (y as f32 + 0.5) / sc);
                    a *= smoothstep(0.32, 0.52, k0);
                }
                // Dry-scrape skip near the trailing end of the knife smear
                if u > scrape_start {
                    let frac = (u - scrape_start) / (1.0 - scrape_start).max(0.05);
                    let tooth = self.weave.at(x, y) * 0.55 + hgt.at(x, y).min(1.2) * 0.45;
                    let catch = smoothstep(0.25 + frac * 0.65, 0.55 + frac * 0.65, tooth + (hash2(x as i32, y as i32, s.seed) - 0.5) * 0.2);
                    a *= catch;
                }
                if a <= 0.005 {
                    continue;
                }

                let ki = ((u * ns as f32) as usize).min(ns);
                let old = col.at(x, y);
                // Slight marbled streaking across the metal blade width
                let marble = value_noise(ta * 4.5, u * 2.0, s.seed + 13);
                let c = lerp3(res[ki], base_rgb, 0.35 + 0.45 * marble);
                let op = a.min(1.0);
                col.set(x, y, lerp3(old, c, op));

                // Dramatic pushed-up paint bead along both blade edges & trailing end!
                let side_bead = smoothstep(0.76, 0.96, ta);
                let end_bead = smoothstep(0.84, 0.97, u);
                let bead = 0.42 + 1.55 * side_bead.max(end_bead * 0.9);
                let dep = thick * bead;
                let hold = hgt.at(x, y);
                // Metal knife flattens paint under the blade and piles thick beads at edges
                hgt.set(x, y, hold * (1.0 - 0.92 * op) + dep * op);
            }
        }
    }

    /// Final image: light the paint surface (oil/knife impasto, matte watercolour, or dry paper).
    pub fn finish(&self, relief: f32) -> Grid3 {
        match self.medium {
            Medium::Watercolour | Medium::InkWash => return self.finish_watercolour(relief),
            Medium::Pencil => return self.finish_dry(relief, true),
            Medium::Pastel | Medium::Charcoal => return self.finish_dry(relief, false),
            Medium::Knife => return self.finish_oil(relief * 1.55),
            Medium::Oil => return self.finish_oil(relief),
        }
    }

    fn finish_oil(&self, relief: f32) -> Grid3 {
        let (w, h) = (self.w, self.h);
        let px_scale = self.w.min(self.h) as f32 / 1000.0;
        // total surface = canvas weave (fades under thick paint) + paint
        let mut surf = Plane::new(w, h);
        rows_mut(&mut surf.data, w, |y, row| {
            for (x, v) in row.iter_mut().enumerate() {
                let p = self.height.data[y * w + x];
                *v = self.weave.data[y * w + x] * 0.22 * (-p / 0.35).exp() + p * 0.9;
            }
        });
        let surf = blur(&surf, 0.6 * px_scale.max(1.0));
        let l = normalize3([-0.55, -0.65, 0.52]);
        let hv = normalize3([l[0], l[1], l[2] + 1.0]);
        let mut out = Grid3::new(w, h);
        let k = 0.9 * relief * px_scale.max(0.5);
        rows_mut(&mut out.data, w, |y, row| {
            for x in 0..w {
                let (xi, yi) = (x as isize, y as isize);
                let dx = (surf.at_clamped(xi + 1, yi) - surf.at_clamped(xi - 1, yi)) * 0.5 * k;
                let dy = (surf.at_clamped(xi, yi + 1) - surf.at_clamped(xi, yi - 1)) * 0.5 * k;
                let n = normalize3([-dx, -dy, 1.0]);
                let ndl = (n[0] * l[0] + n[1] * l[1] + n[2] * l[2]).max(0.0);
                let shade = 1.0 + 0.85 * (ndl / l[2] - 1.0);
                let ndh = (n[0] * hv[0] + n[1] * hv[1] + n[2] * hv[2]).max(0.0);
                let paint = self.height.at(x, y);
                // ndh^64 by repeated squaring (cheap, close to the old ^60)
                let mut p64 = ndh * ndh;
                p64 *= p64;
                p64 *= p64;
                p64 *= p64;
                p64 *= p64;
                p64 *= p64;
                let spec = p64 * 0.025 * smoothstep(0.05, 0.5, paint) * relief.min(1.5);
                let c = self.col.at(x, y);
                // canvas tooth shows through thin paint as slight darkening in the grooves
                let thin = (-paint / 0.15).exp();
                let tooth = 1.0 - thin * (1.0 - self.weave.at(x, y)) * 0.12;
                row[x] = [c[0] * shade * tooth + spec, c[1] * shade * tooth + spec, c[2] * shade * tooth + spec * 0.95];
            }
        });
        out
    }

    /// Final watercolour finish: matte 300 gsm cold-press paper grain & subtle
    /// dried-wash granulation (no glossy oil specular).
    fn finish_watercolour(&self, grain_strength: f32) -> Grid3 {
        let (w, h) = (self.w, self.h);
        let px_scale = w.min(h) as f32 / 1000.0;
        let paper = blur(&self.weave, 0.55 * px_scale.max(0.8));
        // Pigment density gradient gives a delicate dried-wash edge crispness
        let dens = blur(&self.height, 0.9 * px_scale.max(0.8));
        let l = normalize3([-0.52, -0.62, 0.58]);
        let g_amt = grain_strength.clamp(0.0, 2.0);
        let k = 0.78 * g_amt * px_scale.max(0.5);
        let mut out = Grid3::new(w, h);
        rows_mut(&mut out.data, w, |y, row| {
            for x in 0..w {
                let (xi, yi) = (x as isize, y as isize);
                let dx = (paper.at_clamped(xi + 1, yi) - paper.at_clamped(xi - 1, yi)) * 0.5 * k;
                let dy = (paper.at_clamped(xi, yi + 1) - paper.at_clamped(xi, yi - 1)) * 0.5 * k;
                let n = normalize3([-dx, -dy, 1.0]);
                let ndl = (n[0] * l[0] + n[1] * l[1] + n[2] * l[2]).max(0.0);
                // Tactile matte 300 gsm cold-press paper relief (zero specular)
                let shade = 1.0 + 0.65 * (ndl / l[2] - 1.0);

                // Subtle backrun micro-darkening right on dried wash boundaries
                let ddx = dens.at_clamped(xi + 1, yi) - dens.at_clamped(xi - 1, yi);
                let ddy = dens.at_clamped(xi, yi + 1) - dens.at_clamped(xi, yi - 1);
                let edge_grad = (ddx * ddx + ddy * ddy).sqrt().min(0.6);
                let rim_dark = 1.0 - edge_grad * 0.16 * g_amt.min(1.5);

                // Granulation texture in pigmented valleys (paper tooth clearly reads!)
                let p_dens = self.height.at(x, y).min(1.5);
                let valley = 1.0 - (1.0 - self.weave.at(x, y)) * (0.05 + 0.09 * p_dens) * g_amt.min(1.5);

                let c = self.col.at(x, y);
                let f = shade * rim_dark * valley;
                row[x] = [(c[0] * f).clamp(0.0, 1.0), (c[1] * f).clamp(0.0, 1.0), (c[2] * f).clamp(0.0, 1.0)];
            }
        });
        out
    }

    /// Final finish for dry media (Graphite Pencil, Soft Pastel, Charcoal & Chalk):
    /// matte tactile paper tooth, dead-matte chalk, optional subtle graphite sheen.
    fn finish_dry(&self, tooth_strength: f32, graphite_sheen: bool) -> Grid3 {
        let (w, h) = (self.w, self.h);
        let px_scale = w.min(h) as f32 / 1000.0;
        let paper = blur(&self.weave, 0.45 * px_scale.max(0.7));
        let l = normalize3([-0.50, -0.60, 0.62]);
        let g_amt = tooth_strength.clamp(0.0, 2.0);
        let k = (if graphite_sheen { 0.55 } else { 0.72 }) * g_amt * px_scale.max(0.5);
        let mut out = Grid3::new(w, h);
        rows_mut(&mut out.data, w, |y, row| {
            for x in 0..w {
                let (xi, yi) = (x as isize, y as isize);
                let dx = (paper.at_clamped(xi + 1, yi) - paper.at_clamped(xi - 1, yi)) * 0.5 * k;
                let dy = (paper.at_clamped(xi, yi + 1) - paper.at_clamped(xi, yi - 1)) * 0.5 * k;
                let n = normalize3([-dx, -dy, 1.0]);
                let ndl = (n[0] * l[0] + n[1] * l[1] + n[2] * l[2]).max(0.0);
                let shade = 1.0 + 0.48 * (ndl / l[2] - 1.0);
                let c = self.col.at(x, y);
                // Subtle silvery graphite sheen only on heavy 6B pencil darks
                let sheen = if graphite_sheen {
                    let h = self.height.at(x, y);
                    smoothstep(0.9, 2.2, h) * 0.025 * self.weave.at(x, y)
                } else {
                    0.0
                };
                row[x] = [
                    (c[0] * shade + sheen).clamp(0.0, 1.0),
                    (c[1] * shade + sheen).clamp(0.0, 1.0),
                    (c[2] * shade + sheen * 1.05).clamp(0.0, 1.0),
                ];
            }
        });
        out
    }
}

/// Shared raw view of a canvas buffer for wave-parallel painting.
#[derive(Clone, Copy)]
struct Raw<T> {
    p: *mut T,
    w: usize,
    h: usize,
}
unsafe impl<T> Send for Raw<T> {}
unsafe impl<T> Sync for Raw<T> {}

impl<T: Copy> Raw<T> {
    #[inline]
    unsafe fn at(&self, x: usize, y: usize) -> T {
        *self.p.add(y * self.w + x)
    }
    #[inline]
    unsafe fn set(&self, x: usize, y: usize, v: T) {
        *self.p.add(y * self.w + x) = v;
    }
}

impl Raw<[f32; 3]> {
    /// Bilinear sample, same convention as `Grid3::sample`.
    unsafe fn sample(&self, x: f32, y: f32) -> [f32; 3] {
        let x = (x - 0.5).clamp(0.0, (self.w - 1) as f32);
        let y = (y - 0.5).clamp(0.0, (self.h - 1) as f32);
        let (x0, y0) = (x as usize, y as usize);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let (p00, p10, p01, p11) = (self.at(x0, y0), self.at(x1, y0), self.at(x0, y1), self.at(x1, y1));
        let mut out = [0.0; 3];
        for i in 0..3 {
            out[i] = (p00[i] * (1.0 - fx) + p10[i] * fx) * (1.0 - fy) + (p01[i] * (1.0 - fx) + p11[i] * fx) * fy;
        }
        out
    }
}

fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
    [v[0] / l, v[1] / l, v[2] / l]
}

fn point_at(pts: &[[f32; 2]], cum: &[f32], s: f32) -> [f32; 2] {
    for i in 0..pts.len() - 1 {
        if s <= cum[i + 1] || i == pts.len() - 2 {
            let seg = (cum[i + 1] - cum[i]).max(1e-6);
            let t = ((s - cum[i]) / seg).clamp(0.0, 1.0);
            return [pts[i][0] + (pts[i + 1][0] - pts[i][0]) * t, pts[i][1] + (pts[i + 1][1] - pts[i][1]) * t];
        }
    }
    pts[0]
}
