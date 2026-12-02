//! Thin structures a painter states last with one long stroke of a fine brush
//! (lamp posts, masts, ropes, branches), and point lights (lamp cores).
//! Both get lost under broad strokes otherwise.

use crate::color::*;
use crate::grid::*;

pub struct Line {
    /// Centre line, working pixels.
    pub pts: Vec<[f32; 2]>,
    pub width: f32,
    /// Mean colour along the centre (Oklab).
    pub colour: Lab,
}

pub struct Light {
    pub at: [f32; 2],
    pub radius: f32,
    pub colour: Lab,
}

/// Ridge strength (line contrast, Oklab L units) and direction along the line.
fn ridges(l: &Plane, s: f32) -> (Plane, Grid<[f32; 2]>) {
    let b = blur(l, s);
    let (w, h) = (l.w, l.h);
    let mut r = Plane::new(w, h);
    let mut t = Grid::filled(w, h, [1.0f32, 0.0]);
    for y in 0..h {
        for x in 0..w {
            let (xi, yi) = (x as isize, y as isize);
            let c = b.at(x, y);
            let lxx = b.at_clamped(xi + 1, yi) + b.at_clamped(xi - 1, yi) - 2.0 * c;
            let lyy = b.at_clamped(xi, yi + 1) + b.at_clamped(xi, yi - 1) - 2.0 * c;
            let lxy = 0.25 * (b.at_clamped(xi + 1, yi + 1) - b.at_clamped(xi + 1, yi - 1) - b.at_clamped(xi - 1, yi + 1) + b.at_clamped(xi - 1, yi - 1));
            // eigenvalues of the Hessian
            let tr = 0.5 * (lxx + lyy);
            let d = (0.25 * (lxx - lyy).powi(2) + lxy * lxy).sqrt();
            let (e1, e2) = (tr + d, tr - d);
            let (big, small) = if e1.abs() >= e2.abs() { (e1, e2) } else { (e2, e1) };
            // a line: strong curvature across, little along
            let v = (big.abs() - small.abs()).max(0.0) * s * s * 2.0;
            // the flank of a step edge also curves, but a line's centre is flat
            let gx = 0.5 * (b.at_clamped(xi + 1, yi) - b.at_clamped(xi - 1, yi));
            let gy = 0.5 * (b.at_clamped(xi, yi + 1) - b.at_clamped(xi, yi - 1));
            let g = (gx * gx + gy * gy).sqrt() * s;
            r.set(x, y, v * (1.0 - smoothstep(0.25, 0.6, g / v.max(1e-6))));
            // eigenvector of the small eigenvalue = along the line
            let (vx, vy) = if lxy.abs() > 1e-9 { (small - lyy, lxy) } else if (lxx - small).abs() < (lyy - small).abs() { (1.0, 0.0) } else { (0.0, 1.0) };
            let n = (vx * vx + vy * vy).sqrt().max(1e-9);
            t.set(x, y, [vx / n, vy / n]);
        }
    }
    (r, t)
}

/// Find long thin lines. `skip` (0..1) marks areas to leave alone (people,
/// texture). Returns at most `max_n` lines, strongest first.
pub fn find_lines(lab: &Grid3, short: f32, skip: &Plane, max_n: usize) -> Vec<Line> {
    let (w, h) = (lab.w, lab.h);
    let l = Plane { w, h, data: lab.data.iter().map(|c| c[0]).collect() };
    let s = (short * 0.0016).max(1.0);
    let (r, t) = ridges(&l, s);
    let thr = 0.05;
    // non-maximum suppression across the line
    let mut seeds: Vec<(f32, usize, usize)> = Vec::new();
    for y in 2..h.saturating_sub(2) {
        for x in 2..w.saturating_sub(2) {
            let v = r.at(x, y);
            if v < thr || skip.at(x, y) > 0.5 {
                continue;
            }
            let d = t.at(x, y);
            let (nx, ny) = (-d[1], d[0]);
            let a = r.sample(x as f32 + 0.5 + nx, y as f32 + 0.5 + ny);
            let b = r.sample(x as f32 + 0.5 - nx, y as f32 + 0.5 - ny);
            if v >= a && v >= b {
                seeds.push((v, x, y));
            }
        }
    }
    seeds.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    let mut used = Grid::filled(w, h, false);
    let mark = |used: &mut Grid<bool>, p: [f32; 2]| {
        let (cx, cy) = (p[0] as isize, p[1] as isize);
        for dy in -2..=2 {
            for dx in -2..=2 {
                let (x, y) = (cx + dx, cy + dy);
                if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
                    used.set(x as usize, y as usize, true);
                }
            }
        }
    };
    let min_len = (8.0 * s).max(short * 0.035);
    let mut out = Vec::new();
    for (_, sx, sy) in seeds {
        if out.len() >= max_n {
            break;
        }
        if used.at(sx, sy) {
            continue;
        }
        let start = [sx as f32 + 0.5, sy as f32 + 0.5];
        let d0 = t.at(sx, sy);
        let mut halves: Vec<Vec<[f32; 2]>> = Vec::new();
        for sign in [1.0f32, -1.0] {
            let mut pts = Vec::new();
            let mut p = start;
            let mut d = [d0[0] * sign, d0[1] * sign];
            for _ in 0..(short as usize) {
                let mut nd = t.at((p[0] as usize).min(w - 1), (p[1] as usize).min(h - 1));
                if nd[0] * d[0] + nd[1] * d[1] < 0.0 {
                    nd = [-nd[0], -nd[1]];
                }
                if nd[0] * d[0] + nd[1] * d[1] < 0.94 {
                    break; // turns too sharply
                }
                let mut q = [p[0] + nd[0], p[1] + nd[1]];
                // snap onto the ridge across the line
                let (nx, ny) = (-nd[1], nd[0]);
                let (mut best, mut bo) = (r.sample(q[0], q[1]), 0.0);
                for o in [-1.0f32, -0.5, 0.5, 1.0] {
                    let v = r.sample(q[0] + nx * o, q[1] + ny * o);
                    if v > best {
                        best = v;
                        bo = o;
                    }
                }
                q = [q[0] + nx * bo, q[1] + ny * bo];
                if best < thr * 0.6 || q[0] < 1.0 || q[1] < 1.0 || q[0] >= w as f32 - 1.0 || q[1] >= h as f32 - 1.0 {
                    break;
                }
                let (qi, qj) = (q[0] as usize, q[1] as usize);
                if skip.at(qi, qj) > 0.5 || (used.at(qi, qj) && pts.len() > 2) {
                    break;
                }
                pts.push(q);
                p = q;
                d = nd;
            }
            halves.push(pts);
        }
        let mut pts: Vec<[f32; 2]> = halves[1].iter().rev().cloned().collect();
        pts.push(start);
        pts.extend(halves[0].iter().cloned());
        let len = pts.len() as f32;
        if len < min_len {
            continue;
        }
        let (a, b) = (pts[0], pts[pts.len() - 1]);
        let straight = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt() / len;
        if straight < 0.75 {
            continue;
        }
        for p in &pts {
            mark(&mut used, *p);
        }
        let mut c = [0.0f32; 3];
        for p in &pts {
            let v = lab.sample(p[0], p[1]);
            c = [c[0] + v[0], c[1] + v[1], c[2] + v[2]];
        }
        let n = pts.len() as f32;
        // keep every 3rd point: the renderer only needs the shape
        let pts: Vec<[f32; 2]> = pts.iter().enumerate().filter(|(i, _)| i % 3 == 0 || *i == pts.len() - 1).map(|(_, p)| *p).collect();
        out.push(Line { pts, width: (1.6 * s).max(1.5), colour: [c[0] / n, c[1] / n, c[2] / n] });
    }
    out
}

/// Point lights: small bright peaks well above their surroundings.
pub fn find_lights(lab: &Grid3, short: f32, max_n: usize) -> Vec<Light> {
    let (w, h) = (lab.w, lab.h);
    let l = Plane { w, h, data: lab.data.iter().map(|c| c[0]).collect() };
    // only night and dark interiors: in daylight, bright specks are glints
    let mut ls: Vec<f32> = l.data.iter().step_by(97).cloned().collect();
    ls.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if ls.is_empty() || ls[ls.len() / 2] > 0.42 {
        return Vec::new();
    }
    let b = blur(&l, (short * 0.001).max(0.8));
    let ring = (short * 0.012).max(4.0);
    let mut cands = Vec::new();
    let step = 2usize;
    for y in (step..h.saturating_sub(step)).step_by(step) {
        for x in (step..w.saturating_sub(step)).step_by(step) {
            let v = b.at(x, y);
            if v < 0.82 {
                continue;
            }
            let mut around = 0.0;
            for k in 0..8 {
                let (sn, cs) = (k as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                around += b.sample(x as f32 + 0.5 + cs * ring, y as f32 + 0.5 + sn * ring);
            }
            around /= 8.0;
            // a light glows out of the dark; a white wall in sun is not one
            if v - around > 0.25 && around < 0.5 {
                cands.push((v - around, x, y));
            }
        }
    }
    cands.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    let mut out: Vec<Light> = Vec::new();
    for (_, x, y) in cands {
        if out.len() >= max_n {
            break;
        }
        let p = [x as f32 + 0.5, y as f32 + 0.5];
        if out.iter().any(|o| (o.at[0] - p[0]).powi(2) + (o.at[1] - p[1]).powi(2) < (ring * 2.0).powi(2)) {
            continue;
        }
        // climb to the local peak
        let (mut bx, mut by, mut bv) = (x, y, b.at(x, y));
        for dy in -3isize..=3 {
            for dx in -3isize..=3 {
                let v = b.at_clamped(x as isize + dx, y as isize + dy);
                if v > bv {
                    bv = v;
                    bx = (x as isize + dx).clamp(0, w as isize - 1) as usize;
                    by = (y as isize + dy).clamp(0, h as isize - 1) as usize;
                }
            }
        }
        // radius: where brightness falls halfway to the surroundings
        let half = 0.5 * (bv + 0.0f32.max(bv - 0.3));
        let mut rad = 1.0;
        while rad < ring && b.sample(bx as f32 + 0.5 + rad, by as f32 + 0.5) > half {
            rad += 0.5;
        }
        let mut c = lab.at(bx, by);
        c[0] = (c[0] + 0.04).min(0.99);
        out.push(Light { at: [bx as f32 + 0.5, by as f32 + 0.5], radius: rad.max(1.2), colour: c });
    }
    out
}
