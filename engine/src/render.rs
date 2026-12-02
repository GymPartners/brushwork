//! CPU reference renderer: a flat bristle brush laying wet paint on canvas.
//! Each stroke has a bristle profile (streaks, ragged edges), a paint load that
//! runs out (dry-brush tail catching the canvas tooth), a reservoir that picks up
//! wet paint from the canvas (smear, dirty brush), and a height deposit (impasto).
//! The finish pass lights the height field over a canvas weave.

use crate::color::*;
use crate::grid::*;
use crate::color::Lab;
use crate::plan::{keep_at, Stroke};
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

impl Canvas {
    pub fn new(w: usize, h: usize, scale: f32, seed: u32, ground: Lab) -> Self {
        let g = oklab_to_linear(ground);
        let weave = weave(w, h, (w.min(h) as f32 / 330.0).max(3.2), seed);
        // the ground is thin and slightly uneven
        let mut col = Grid3::filled(w, h, g);
        rows_mut(&mut col.data, w, |y, row| {
            for (x, c) in row.iter_mut().enumerate() {
                let n = value_noise(x as f32 * 0.01, y as f32 * 0.01, seed + 11) - 0.5;
                *c = [c[0] * (1.0 + n * 0.12), c[1] * (1.0 + n * 0.1), c[2] * (1.0 + n * 0.08)];
            }
        });
        Canvas { w, h, col, height: Plane::new(w, h), weave, scale, guides: Vec::new(), mass_id: None, edge: None }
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
            for wave in &waves {
                #[cfg(feature = "parallel")]
                wave.par_iter().for_each(|&i| unsafe { me.paint_one(&strokes[i], rc, rh) });
                #[cfg(not(feature = "parallel"))]
                wave.iter().for_each(|&i| unsafe { me.paint_one(&strokes[i], rc, rh) });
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

    /// Final image: light the paint surface. Returns linear RGB.
    pub fn finish(&self, relief: f32) -> Grid3 {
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
