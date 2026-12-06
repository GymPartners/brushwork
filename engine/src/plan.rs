//! The painter: decides where every stroke goes, how big, which way and what colour.
//! Coarse to fine: block-in of value masses, then form, then detail only near the
//! focus, then a few accents. A low-res proxy canvas tracks what is already painted.

use crate::analysis::Analysis;
use crate::color::*;
use crate::grid::*;

#[derive(Clone, Debug)]
pub struct Stroke {
    /// Centre line in working-image pixels.
    pub pts: Vec<[f32; 2]>,
    pub width: f32,
    /// Paint colour (Oklab).
    pub colour: Lab,
    pub layer: u8,
    /// Paint load at the start (opacity, 0..1).
    pub load: f32,
    /// Impasto thickness multiplier.
    pub thick: f32,
    /// How much wet paint the brush picks up from the canvas (0..1 per width).
    pub wet: f32,
    pub seed: u32,
    /// Reference colour the stroke stands for (before colour treatment).
    pub base: Lab,
    /// Which guide image clips this stroke, and how hard (0 = no clipping).
    pub guide: u8,
    pub clip: f32,
    /// Bristle streak / groove strength (big soft brushes are smoother).
    pub texture: f32,
    /// Value mass the stroke belongs to (u32::MAX = none). Block-in strokes stay
    /// inside their mass; form strokes may cross only into similar colour.
    pub mass: u32,
    pub mass_strict: bool,
    /// How ragged (dragged) the clipped edges are: 1 = loose, 0 = clean (focus).
    pub drag: f32,
}

/// Anti-aliased "same mass" weight at a working-image position.
#[inline]
pub fn mass_keep(ids: &Grid<u32>, x: f32, y: f32, mass: u32) -> f32 {
    let x = (x - 0.5).clamp(0.0, (ids.w - 1) as f32);
    let y = (y - 0.5).clamp(0.0, (ids.h - 1) as f32);
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = ((x0 + 1).min(ids.w - 1), (y0 + 1).min(ids.h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let m = |xx, yy| if ids.at(xx, yy) == mass { 1.0 } else { 0.0 };
    let a = m(x0, y0) * (1.0 - fx) + m(x1, y0) * fx;
    let b = m(x0, y1) * (1.0 - fx) + m(x1, y1) * fx;
    let k = a * (1.0 - fy) + b * fy;
    smoothstep(0.25, 0.75, k)
}

/// Combined keep factor for a stroke at working-image position (x, y).
#[inline]
pub fn keep_at(s: &Stroke, guide: Option<&Grid3>, ids: Option<&Grid<u32>>, edge: Option<&Plane>, x: f32, y: f32) -> f32 {
    let colour_keep = |clip: f32| match guide {
        Some(g) if clip > 0.0 => clip_keep(g.sample(x, y), s.base, clip),
        _ => 1.0,
    };
    match ids {
        Some(ids) if s.mass != u32::MAX => {
            let same = mass_keep(ids, x, y, s.mass);
            if same >= 1.0 {
                return 1.0;
            }
            // a mass boundary is only a hard edge where the photo has one; across
            // a smooth gradient (night sky, out-of-focus background) paint flows on
            let real = edge.map(|e| edge_hard(e.sample(x, y))).unwrap_or(1.0);
            let cross = if s.mass_strict { (1.0 - real) * guide.map(|g| clip_keep(g.sample(x, y), s.base, 0.1)).unwrap_or(1.0) } else { (1.0 - real) * colour_keep(s.clip) };
            same + (1.0 - same) * cross
        }
        _ => colour_keep(s.clip),
    }
}

/// How much an edge-strength value counts as a real (hard) edge.
#[inline]
pub fn edge_hard(e: f32) -> f32 {
    smoothstep(0.015, 0.04, e)
}

/// Colour edge strength: estimated Oklab step across the local edge, with
/// chroma weighted up so hue-only edges (pale blue shirt on sky) still count.
fn colour_edges(lab: &Grid3, sigma: f32) -> Plane {
    let b = blur3(lab, sigma);
    let mut out = Plane::new(lab.w, lab.h);
    for y in 0..lab.h {
        for x in 0..lab.w {
            let (xi, yi) = (x as isize, y as isize);
            let (l, r) = (b.at_clamped(xi - 1, yi), b.at_clamped(xi + 1, yi));
            let (u, d) = (b.at_clamped(xi, yi - 1), b.at_clamped(xi, yi + 1));
            let mut g = 0.0;
            for c in 0..3 {
                let wgt = if c == 0 { 1.0 } else { 2.0 };
                let gx = 0.5 * (r[c] - l[c]) * wgt;
                let gy = 0.5 * (d[c] - u[c]) * wgt;
                g += gx * gx + gy * gy;
            }
            out.set(x, y, g.sqrt() * sigma.max(1.0) * 2.5066);
        }
    }
    blur(&out, 1.0)
}

/// The planned painting: strokes in paint order + guide images used to clip them.
pub struct Plan {
    pub strokes: Vec<Stroke>,
    pub guides: Vec<Grid3>,
    /// Colour edge strength (working size), see `edge_hard`.
    pub edge: Plane,
    /// Block-in wash under the strokes (Oklab, working size).
    pub under: Grid3,
}

/// Fraction of the stroke kept at a pixel whose guide colour is `g`:
/// strokes are "cut in" at shape boundaries (Litwinowicz-style clipping).
#[inline]
pub fn clip_keep(g: Lab, base: Lab, clip: f32) -> f32 {
    if clip <= 0.0 {
        return 1.0;
    }
    let d = dist2(g, base).sqrt();
    1.0 - smoothstep(clip, clip * 1.5, d)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Medium {
    #[default]
    Oil,
    Watercolour,
}

#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// Brush size multiplier (1.0 = default).
    pub size: f32,
    /// 0..1: how much detail near the focus.
    pub detail: f32,
    /// Impasto thickness multiplier (Oil) or granulation/wash richness (Watercolour).
    pub thickness: f32,
    pub seed: u64,
    pub medium: Medium,
}

impl Default for Params {
    fn default() -> Self {
        Self { size: 1.0, detail: 0.5, thickness: 1.0, seed: 1, medium: Medium::Oil }
    }
}

/// Warm off-white 300 gsm cold-press watercolour paper ground.
pub fn paper_ground() -> Lab {
    linear_to_oklab([srgb_to_linear(0.975), srgb_to_linear(0.960), srgb_to_linear(0.930)])
}

/// Warm ochre/sienna imprimatura, its value set near the picture's median so
/// a night scene gets a dark umber ground and a beach a light ochre one.
/// Opacity of the scrubbed-in mass underpainting (Oil) and first wash (Watercolour).
pub const UNDERPAINT: f32 = 0.92;
pub const UNDERPAINT_WC: f32 = 0.86;

pub fn ground_colour(median_l: f32) -> Lab {
    let s = [0.62f32, 0.46, 0.30];
    let g = linear_to_oklab([srgb_to_linear(s[0]), srgb_to_linear(s[1]), srgb_to_linear(s[2])]);
    let l = median_l.clamp(0.25, 0.76);
    let k = l / g[0];
    [l, g[1] * k.min(1.0), g[2] * k.min(1.0)]
}

struct LayerSpec {
    width: f32,
    spacing: f32,
    len: (f32, f32),
    max_turn: f32,
    stop: f32,
    load: f32,
    thick: f32,
    wet: f32,
}

/// Colour decisions a painter makes: squeeze values, warm lights, cool shadows,
/// richer half-tones, pull towards the limited palette, broken colour.
fn treat(c: Lab, palette: &[Lab], rng: &mut Rng, jitter: f32, pos: [f32; 2], scale: f32) -> Lab {
    let mut l = 0.5 + (c[0] - 0.5) * 0.97;
    let (mut a, mut b) = (c[1], c[2]);
    let warm = smoothstep(0.55, 0.92, l);
    let cool = 1.0 - smoothstep(0.12, 0.5, l);
    // temperature shifts are small next to the local colour, so a pale blue
    // shirt in sunlight stays blue
    b += 0.009 * warm - 0.02 * cool;
    a += 0.003 * warm + 0.009 * cool;
    let bell = (1.0 - (l - 0.52).abs() * 2.4).max(0.0);
    let boost = 1.0 + 0.28 * bell;
    a *= boost;
    b *= boost;
    // pull towards nearest palette pigment (hue/chroma mostly)
    let mut best = palette[0];
    let mut bd = f32::MAX;
    for p in palette {
        let d = dist2([l, a, b], *p);
        if d < bd {
            bd = d;
            best = *p;
        }
    }
    a += (best[1] - a) * 0.15;
    b += (best[2] - b) * 0.15;
    l += (best[0] - l) * 0.04;
    // broken colour: hue/chroma jitter, value nearly fixed
    let n1 = value_noise(pos[0] / scale, pos[1] / scale, 101) - 0.5;
    let n2 = value_noise(pos[0] / scale, pos[1] / scale, 202) - 0.5;
    let ang = (n1 * 0.3 + rng.normal() * 0.045) * jitter;
    let cr = 1.0 + (n2 * 0.3 + rng.normal() * 0.06) * jitter;
    let (s, co) = ang.sin_cos();
    let (a2, b2) = ((a * co - b * s) * cr, (a * s + b * co) * cr);
    l += rng.normal() * 0.016 * jitter;
    [l.clamp(0.02, 0.99), a2, b2]
}

/// Watercolour colour treatment: airy, luminous transparent pigments with lifted
/// shadows (no black mud), delicate chroma, and gentle warm/cool temperature shift.
fn treat_watercolour(c: Lab, palette: &[Lab], rng: &mut Rng, jitter: f32, pos: [f32; 2], scale: f32) -> Lab {
    // High-key luminous watercolour range: shadows stay transparent (never tar black)
    let mut l = (0.14 + c[0] * 0.84).clamp(0.12, 0.98);
    let (mut a, mut b) = (c[1], c[2]);
    let warm = smoothstep(0.55, 0.92, l);
    let cool = 1.0 - smoothstep(0.16, 0.55, l);
    b += 0.008 * warm - 0.018 * cool;
    a += 0.002 * warm + 0.006 * cool;
    // Gentle luminous chroma boost in midtones (restrained so skin stays natural)
    let bell = (1.0 - (l - 0.56).abs() * 2.2).max(0.0);
    let boost = 1.0 + 0.16 * bell;
    a *= boost;
    b *= boost;
    let mut best = palette[0];
    let mut bd = f32::MAX;
    for p in palette {
        let d = dist2([l, a, b], *p);
        if d < bd {
            bd = d;
            best = *p;
        }
    }
    a += (best[1] - a) * 0.10;
    b += (best[2] - b) * 0.10;
    let n1 = value_noise(pos[0] / scale, pos[1] / scale, 131) - 0.5;
    let n2 = value_noise(pos[0] / scale, pos[1] / scale, 233) - 0.5;
    let ang = (n1 * 0.24 + rng.normal() * 0.03) * jitter;
    let cr = 1.0 + (n2 * 0.22 + rng.normal() * 0.05) * jitter;
    let (s, co) = ang.sin_cos();
    let (a2, b2) = ((a * co - b * s) * cr, (a * s + b * co) * cr);
    l += rng.normal() * 0.015 * jitter;
    [l.clamp(0.12, 0.99), a2, b2]
}

/// Equilibrium watercolour glaze mix in linear RGB: blends optically like
/// transparent pigment over paper without compounding repeated strokes to black.
#[inline]
pub fn glaze_linear(old: Rgb, pigment: Rgb, alpha: f32, body: f32) -> Rgb {
    let a = alpha.clamp(0.0, 1.0);
    let p = [pigment[0].clamp(0.02, 1.0), pigment[1].clamp(0.02, 1.0), pigment[2].clamp(0.02, 1.0)];
    // Pure optical multiply (gives real transparent colour mixing over paper/other hues)
    let mul = [
        (old[0] * (1.0 - a + a * p[0])).max(p[0] * 0.78),
        (old[1] * (1.0 - a + a * p[1])).max(p[1] * 0.78),
        (old[2] * (1.0 - a + a * p[2])).max(p[2] * 0.78),
    ];
    let direct = lerp3(old, p, a);
    // Keep optical multiply strongest on bright washes, converging to pigment on repeats
    let glaze_k = (0.36 * (1.0 - body)).clamp(0.0, 0.40);
    lerp3(direct, mul, glaze_k)
}

/// Rasterise a transparent watercolour glaze capsule into the Oklab proxy canvas.
fn stamp_wc(proxy: &mut Grid3, cov: &mut Plane, scale: f32, a: [f32; 2], b: [f32; 2], r: f32, alpha: f32, st: &Stroke, guide: &Grid3, ids: &Grid<u32>, edge: &Plane) {
    let pig = oklab_to_linear(st.colour);
    let body = if st.layer >= 5 { 0.32 } else if st.layer == 4 { 0.14 } else { 0.04 };
    let (ax, ay, bx, by, r) = (a[0] * scale, a[1] * scale, b[0] * scale, b[1] * scale, (r * scale).max(0.7));
    let x0 = (ax.min(bx) - r).floor().max(0.0) as usize;
    let y0 = (ay.min(by) - r).floor().max(0.0) as usize;
    let x1 = ((ax.max(bx) + r).ceil() as usize).min(proxy.w.saturating_sub(1));
    let y1 = ((ay.max(by) + r).ceil() as usize).min(proxy.h.saturating_sub(1));
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = (dx * dx + dy * dy).max(1e-6);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let (px, py) = (x as f32 + 0.5 - ax, y as f32 + 0.5 - ay);
            let t = ((px * dx + py * dy) / len2).clamp(0.0, 1.0);
            let (qx, qy) = (px - t * dx, py - t * dy);
            if qx * qx + qy * qy <= r * r {
                let keep = keep_at(st, Some(guide), Some(ids), Some(edge), (x as f32 + 0.5) / scale, (y as f32 + 0.5) / scale);
                let old_lin = oklab_to_linear(proxy.at(x, y));
                let mixed = glaze_linear(old_lin, pig, alpha * keep, body);
                proxy.set(x, y, linear_to_oklab(mixed));
                let k = cov.at(x, y);
                cov.set(x, y, (k + alpha * keep * (1.0 - k)).min(1.0));
            }
        }
    }
}

fn sample_lab(g: &Grid3, x: f32, y: f32) -> Lab {
    g.sample(x, y)
}

/// Rasterise a capsule (thick segment) into the proxy canvas.
fn stamp(proxy: &mut Grid3, cov: &mut Plane, scale: f32, a: [f32; 2], b: [f32; 2], r: f32, alpha: f32, st: &Stroke, guide: &Grid3, ids: &Grid<u32>, edge: &Plane) {
    let c = st.colour;
    let (ax, ay, bx, by, r) = (a[0] * scale, a[1] * scale, b[0] * scale, b[1] * scale, (r * scale).max(0.7));
    let x0 = (ax.min(bx) - r).floor().max(0.0) as usize;
    let y0 = (ay.min(by) - r).floor().max(0.0) as usize;
    let x1 = ((ax.max(bx) + r).ceil() as usize).min(proxy.w.saturating_sub(1));
    let y1 = ((ay.max(by) + r).ceil() as usize).min(proxy.h.saturating_sub(1));
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = (dx * dx + dy * dy).max(1e-6);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let (px, py) = (x as f32 + 0.5 - ax, y as f32 + 0.5 - ay);
            let t = ((px * dx + py * dy) / len2).clamp(0.0, 1.0);
            let (qx, qy) = (px - t * dx, py - t * dy);
            if qx * qx + qy * qy <= r * r {
                let keep = keep_at(st, Some(guide), Some(ids), Some(edge), (x as f32 + 0.5) / scale, (y as f32 + 0.5) / scale);
                let old = proxy.at(x, y);
                proxy.set(x, y, lerp3(old, c, alpha * keep));
                let k = cov.at(x, y);
                cov.set(x, y, k + (1.0 - k) * alpha * keep);
            }
        }
    }
}

fn dir_at(an: &Analysis, layer: u8, x: f32, y: f32) -> [f32; 2] {
    let xi = (x as usize).min(an.w - 1);
    let yi = (y as usize).min(an.h - 1);
    let mass_dir = || {
        let a = an.mass_angle[an.mass_id.at(xi, yi) as usize];
        [a.cos(), a.sin()]
    };
    match layer {
        1 => {
            if an.coh_coarse.at(xi, yi) > 0.45 && an.step.at(xi, yi) > 0.02 { an.tan_coarse.at(xi, yi) } else { mass_dir() }
        }
        2 => {
            if an.coh_coarse.at(xi, yi) > 0.3 && an.step.at(xi, yi) > 0.02 { an.tan_coarse.at(xi, yi) } else { mass_dir() }
        }
        _ => {
            if an.coh_fine.at(xi, yi) > 0.25 {
                an.tan_fine.at(xi, yi)
            } else if an.coh_coarse.at(xi, yi) > 0.2 {
                an.tan_coarse.at(xi, yi)
            } else {
                mass_dir()
            }
        }
    }
}

fn trace_half(an: &Analysis, edge: &Plane, fine_edge: &Plane, refg: &Grid3, layer: u8, start: [f32; 2], d0: [f32; 2], colour: Lab, spec: &LayerSpec, max_len: f32, focus: f32, mass: u32) -> Vec<[f32; 2]> {
    let step = spec.width * 0.35;
    let mut pts = Vec::new();
    let mut p = start;
    let mut d = d0;
    let mut travelled = 0.0;
    let tol = spec.stop * (1.0 + 0.9 * (1.0 - focus));
    let tol2 = tol * tol;
    let max_cos = spec.max_turn.cos();
    let start_in = an.subject.as_ref().is_some_and(|m| m.sample(start[0], start[1]) > 0.5);
    while travelled + step <= max_len {
        let mut nd = dir_at(an, layer, p[0], p[1]);
        if nd[0] * d[0] + nd[1] * d[1] < 0.0 {
            nd = [-nd[0], -nd[1]];
        }
        // limit curvature: flat-brush strokes stay mostly straight
        let c = nd[0] * d[0] + nd[1] * d[1];
        if c < max_cos {
            let cross = d[0] * nd[1] - d[1] * nd[0];
            let ang = spec.max_turn * cross.signum();
            let (s, co) = ang.sin_cos();
            nd = [d[0] * co - d[1] * s, d[0] * s + d[1] * co];
        }
        let q = [p[0] + nd[0] * step, p[1] + nd[1] * step];
        let m = spec.width;
        if q[0] < -m || q[1] < -m || q[0] >= an.w as f32 + m || q[1] >= an.h as f32 + m {
            break;
        }
        let rc = sample_lab(refg, q[0], q[1]);
        if dist2(rc, colour) > tol2 {
            break;
        }
        // found (hard) edges only where contrast is high and near the focus
        let qf = an.focus.sample(q[0], q[1]);
        let e = if layer >= 3 { fine_edge } else { edge };
        if layer >= 2 && e.sample(q[0], q[1]) > 0.10 + 0.14 * (1.0 - qf) {
            break;
        }
        // no stroke runs across the subject outline (figure vs background)
        if let Some(m) = &an.subject {
            if (m.sample(q[0], q[1]) > 0.5) != start_in {
                break;
            }
        }
        // block-in strokes stay inside their own value mass
        if mass != u32::MAX && an.mass_id.at((q[0].max(0.0) as usize).min(an.w - 1), (q[1].max(0.0) as usize).min(an.h - 1)) != mass && (edge_hard(edge.sample(q[0], q[1])) > 0.5 || dist2(rc, colour) > 0.05 * 0.05) {
            break;
        }
        pts.push(q);
        p = q;
        d = nd;
        travelled += step;
    }
    pts
}

pub fn plan(an: &Analysis, params: &Params) -> Plan {
    let (w, h) = (an.w, an.h);
    // brush sizes follow the short side, but a very thin panorama uses its area
    let short = (w.min(h) as f32).max(0.75 * ((w * h) as f32).sqrt());
    let mut rng = Rng::new(params.seed);
    let size = params.size.clamp(0.4, 2.5);
    let detail = params.detail.clamp(0.0, 1.0);
    let thick = params.thickness.max(0.0);

    let is_wc = params.medium == Medium::Watercolour;

    let specs = if is_wc {
        [
            LayerSpec { width: 0.115, spacing: 0.60, len: (4.0, 9.5), max_turn: 0.18, stop: 0.19, load: 0.52, thick: 0.55, wet: 0.42 },
            LayerSpec { width: 0.060, spacing: 0.88, len: (3.5, 8.0), max_turn: 0.22, stop: 0.14, load: 0.58, thick: 0.75, wet: 0.30 },
            LayerSpec { width: 0.028, spacing: 0.90, len: (3.0, 6.5), max_turn: 0.26, stop: 0.11, load: 0.64, thick: 0.85, wet: 0.20 },
            LayerSpec { width: 0.013, spacing: 0.94, len: (2.5, 5.0), max_turn: 0.32, stop: 0.08, load: 0.72, thick: 0.75, wet: 0.12 },
            LayerSpec { width: 0.006, spacing: 0.94, len: (2.0, 4.0), max_turn: 0.36, stop: 0.055, load: 0.82, thick: 0.55, wet: 0.05 },
        ]
    } else {
        [
            LayerSpec { width: 0.09, spacing: 0.55, len: (4.0, 9.0), max_turn: 0.14, stop: 0.17, load: 0.95, thick: 0.45, wet: 0.12 },
            LayerSpec { width: 0.05, spacing: 0.85, len: (3.5, 8.0), max_turn: 0.18, stop: 0.13, load: 0.97, thick: 0.95, wet: 0.09 },
            LayerSpec { width: 0.025, spacing: 0.85, len: (3.0, 6.5), max_turn: 0.24, stop: 0.10, load: 0.97, thick: 0.95, wet: 0.08 },
            LayerSpec { width: 0.012, spacing: 0.9, len: (2.5, 5.0), max_turn: 0.3, stop: 0.07, load: 1.0, thick: 0.7, wet: 0.06 },
            LayerSpec { width: 0.0055, spacing: 0.9, len: (2.0, 4.0), max_turn: 0.35, stop: 0.05, load: 1.0, thick: 0.45, wet: 0.04 },
        ]
    };

    // references per layer: block-in masses, then progressively truer detail
    let lab = &an.lab;
    let mix = |a: &Grid3, b: &Grid3, k: &dyn Fn(usize) -> f32| -> Grid3 {
        let mut out = a.clone();
        for i in 0..out.data.len() {
            out.data[i] = lerp3(a.data[i], b.data[i], k(i));
        }
        out
    };
    // A blur must not carry one shape's colour across an edge into another
    // (sky leaking into a figure). Where the blurred colour drifts far from the
    // sharper one, fall back to the sharper one.
    let guard = |blurred: &Grid3, sharp: &Grid3, lo: f32, hi: f32| -> Vec<f32> {
        (0..blurred.data.len()).map(|i| smoothstep(lo, hi, dist2(blurred.data[i], sharp.data[i]).sqrt())).collect()
    };
    let r3b = blur3(lab, (short * 0.0012).max(0.8));
    let fine_edge = colour_edges(lab, (short * 0.002).max(1.2));
    // a shape edge is real only if it also shows at a coarser scale: grass and
    // scrub texture is not a shape (cut lines there make camouflage blobs)
    let coarse_edge = colour_edges(lab, (short * 0.008).max(2.5));
    // texture: many fine edges that vanish at the coarse scale, with no one
    // direction (thin coherent lines such as legs and poles are shapes)
    let texture = {
        let t = Plane { w, h, data: fine_edge.data.iter().zip(&coarse_edge.data).map(|(f, c)| smoothstep(0.012, 0.04, f - c)).collect() };
        let t = blur(&t, short * 0.02);
        Plane {
            w,
            h,
            data: (0..w * h)
                .map(|i| {
                    let subj = an.subject.as_ref().map_or(0.0, |m| m.data[i]);
                    smoothstep(0.15, 0.4, t.data[i]) * (1.0 - smoothstep(0.4, 0.7, an.coh_fine.data[i])) * (1.0 - smoothstep(0.1, 0.4, subj))
                })
                .collect(),
        }
    };
    let mut edge = fine_edge.clone();
    for i in 0..w * h {
        let e = edge.data[i];
        edge.data[i] = e + (e.min(coarse_edge.data[i]) - e) * texture.data[i];
    }
    // the subject outline is a real edge even where skin meets sand in colour
    if let Some(m) = &an.subject {
        let sg = (short * 0.002).max(1.2);
        let mb = blur(m, sg);
        for y in 0..h {
            for x in 0..w {
                let (xi, yi) = (x as isize, y as isize);
                let gx = 0.5 * (mb.at_clamped(xi + 1, yi) - mb.at_clamped(xi - 1, yi));
                let gy = 0.5 * (mb.at_clamped(xi, yi + 1) - mb.at_clamped(xi, yi - 1));
                let g = ((gx * gx + gy * gy).sqrt() * sg * 2.5066).min(1.0);
                edge.data[y * w + x] += 0.15 * g;
            }
        }
    }
    let r1b = blur3(lab, specs[0].width * short * size * 0.25);
    let g1 = guard(&r1b, &r3b, 0.04, 0.1);
    // texture (grass, scrub, foliage): many fine edges, few coarse ones. There
    // superpixel masses are random blobs (camouflage); a painter lays bands
    // along one gesture instead, so the block-in there is a long blur along
    // the stroke direction.
    let tex = {
        Plane {
            w,
            h,
            data: (0..w * h)
                .map(|i| {
                    let free = (1.0 - smoothstep(0.3, 0.6, an.coh_coarse.data[i])) * (1.0 - edge_hard(edge.data[i]));
                    let t = texture.data[i];
                    let subj = an.subject.as_ref().map_or(0.0, |m| m.data[i]);
                    t.max(0.9 * free) * (1.0 - smoothstep(0.45, 0.85, an.focus.data[i])) * (1.0 - smoothstep(0.1, 0.4, subj))
                })
                .collect(),
        }
    };
    let band = {
        let src = blur3(lab, (short * 0.004).max(1.5));
        let hl = short * 0.05;
        let n = 12;
        let mut out = src.clone();
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if tex.data[i] <= 0.0 {
                    continue;
                }
                let d = dir_at(an, 1, x as f32, y as f32);
                let mut acc = [0.0f32; 3];
                for k in 0..=n {
                    let o = (k as f32 / n as f32 * 2.0 - 1.0) * hl;
                    let c = src.sample(x as f32 + 0.5 + d[0] * o, y as f32 + 0.5 + d[1] * o);
                    acc = [acc[0] + c[0], acc[1] + c[1], acc[2] + c[2]];
                }
                let k = 1.0 / (n + 1) as f32;
                out.data[i] = [acc[0] * k, acc[1] * k, acc[2] * k];
            }
        }
        out
    };
    // never smear one shape's colour into another (tree across sky)
    let tex = Plane {
        w,
        h,
        data: (0..w * h)
            .map(|i| {
                let dl = (band.data[i][0] - r3b.data[i][0]).abs();
                tex.data[i] * (1.0 - smoothstep(0.04, 0.09, dist2(band.data[i], r1b.data[i]).sqrt())) * (1.0 - smoothstep(0.12, 0.2, dl))
            })
            .collect(),
    };
    let under = mix(&an.mass_ref, &band, &|i| tex.data[i]);
    let ref1 = mix(&under, &r1b, &|i| 0.6 * (1.0 - g1[i]) * (1.0 - tex.data[i]));
    let r2b = blur3(lab, specs[1].width * short * size * 0.22);
    let g2 = guard(&r2b, &r3b, 0.035, 0.09);
    let r2b = mix(&r2b, &r3b, &|i| g2[i]);
    let ref2 = mix(&r2b, &under, &|i| 0.3 * (1.0 - an.focus.data[i]));
    let ref3 = mix(&r3b, &ref2, &|i| 0.35 * (1.0 - an.focus.data[i]));
    let ref4s = blur3(lab, (short * 0.0008).max(0.6));
    let near_edge = blur(&fine_edge.map(|e| edge_hard(e)), (short * 0.004).max(2.0));
    let flat = blur3(lab, (short * 0.006).max(3.0));
    let ref4 = mix(&flat, &ref4s, &|i| (near_edge.data[i] * 2.0).min(1.0));
    let ref3 = mix(&ref3, &flat, &|i| 0.6 * (1.0 - (near_edge.data[i] * 2.0).min(1.0)));
    let refs = [&ref1, &ref2, &ref3, &ref4, &ref4];

    let pscale = (512.0 / short).min(1.0);
    let (pw, ph) = (((w as f32) * pscale).ceil() as usize, ((h as f32) * pscale).ceil() as usize);
    let init_ground = if is_wc { paper_ground() } else { an.ground };
    let mut proxy = Grid3::filled(pw.max(1), ph.max(1), init_ground);
    if is_wc {
        let paper_lin = oklab_to_linear(init_ground);
        for y in 0..proxy.h {
            for x in 0..proxy.w {
                let m = under.sample((x as f32 + 0.5) / pscale, (y as f32 + 0.5) / pscale);
                let ml = (0.14 + m[0] * 0.84).clamp(0.12, 0.98);
                let reserve = 1.0 - smoothstep(0.88, 0.96, ml);
                let a = UNDERPAINT_WC * reserve;
                if a > 0.005 {
                    let mixed = glaze_linear(paper_lin, oklab_to_linear([ml, m[1], m[2]]), a, 0.0);
                    proxy.set(x, y, linear_to_oklab(mixed));
                }
            }
        }
    } else {
        for y in 0..proxy.h {
            for x in 0..proxy.w {
                let m = under.sample((x as f32 + 0.5) / pscale, (y as f32 + 0.5) / pscale);
                let g = proxy.at(x, y);
                proxy.set(x, y, lerp3(g, m, UNDERPAINT));
            }
        }
    }

    // how much real paint covers each proxy pixel (the wash does not count)
    let mut cov = Plane::new(proxy.w, proxy.h);
    let mut strokes = Vec::new();
    let mut n_fine = 0usize;
    // (layer index, pass): layer 1 gets a second, finer pass that fills small
    // shapes the big brush missed (a head against the sky).
    // pass 2 covers any wash still showing (every final pixel is a real stroke)
    let passes = [(0usize, 0u8), (0, 1), (0, 2), (1, 0), (2, 0), (3, 0), (4, 0)];
    for &(li, pass) in passes.iter() {
        let spec = &specs[li];
        let layer = (li + 1) as u8;
        let bw = (spec.width * short * size * if pass >= 1 { 0.55 } else { 1.0 }).max(1.5);
        let refg = refs[li];
        let spacing = bw * spec.spacing;
        let mut anchors = Vec::new();
        let mut y = -spacing * 0.3;
        while y < h as f32 + spacing * 0.3 {
            let mut x = -spacing * 0.3;
            while x < w as f32 + spacing * 0.3 {
                let jx = x + rng.range(-0.45, 0.45) * spacing;
                let jy = y + rng.range(-0.45, 0.45) * spacing;
                anchors.push([jx.clamp(0.0, w as f32 - 1.0), jy.clamp(0.0, h as f32 - 1.0)]);
                x += spacing;
            }
            y += spacing;
        }
        rng.shuffle(&mut anchors);
        // Watercolour paints light-to-dark: sort broad wash anchors lighter first
        if is_wc && layer <= 2 {
            anchors.sort_by(|a, b| {
                let la = sample_lab(refg, a[0], a[1])[0];
                let lb = sample_lab(refg, b[0], b[1])[0];
                lb.partial_cmp(&la).unwrap_or(std::cmp::Ordering::Equal)
            });
        }
        let thr_scale = 1.45 - 0.9 * detail;
        for a in anchors {
            let f = an.focus.sample(a[0], a[1]);
            let mut override_only = false;
            match layer {
                1 => {
                    if pass == 0 && rng.f() < 0.025 {
                        continue; // leave a little ground showing
                    }
                }
                2 => {}
                3 => {
                    if f < 0.32 - 0.2 * detail {
                        override_only = true;
                    }
                }
                4 => {
                    if f < 0.62 - 0.22 * detail {
                        if f < 0.2 {
                            continue;
                        }
                        override_only = true;
                    }
                }
                _ => {
                    if f < 0.93 - 0.1 * detail || n_fine >= 1500 + (2000.0 * detail) as usize {
                        continue;
                    }
                }
            }
            if pass == 2 {
                let r = bw * 0.35;
                let c: f32 = [(0.0, 0.0), (r, 0.0), (-r, 0.0), (0.0, r), (0.0, -r)].iter().map(|(ox, oy)| cov.sample((a[0] + ox) * pscale, (a[1] + oy) * pscale)).sum::<f32>() / 5.0;
                if c > 0.8 {
                    continue;
                }
            }
            let target = sample_lab(refg, a[0], a[1]);
            if layer > 1 || pass == 1 {
                let r = bw * 0.35;
                let mut err = 0.0;
                for (ox, oy) in [(0.0, 0.0), (r, 0.0), (-r, 0.0), (0.0, r), (0.0, -r)] {
                    let p = proxy.sample((a[0] + ox) * pscale, (a[1] + oy) * pscale);
                    let t = sample_lab(refg, a[0] + ox, a[1] + oy);
                    err += dist2(p, t).sqrt();
                }
                err /= 5.0;
                let thr = match layer {
                    1 => 0.045,
                    2 => 0.018 + 0.03 * (1.0 - f),
                    3 => 0.028 + 0.06 * (1.0 - f),
                    4 => 0.034 + 0.05 * (1.0 - f),
                    _ => 0.03,
                } * thr_scale * (1.0 + 0.6 * (1.0 - f));
                if err < thr * if override_only { 3.0 } else { 1.0 } {
                    continue;
                }
            }
            let mut width = bw * (rng.normal() * 0.22).exp().clamp(0.6, 1.8);
            {
                let dd = dir_at(an, layer, a[0], a[1]);
                let tol = spec.stop * 0.8;
                for _ in 0..2 {
                    let o = width * 0.42;
                    let l = sample_lab(refs[(li + 1).min(4)], a[0] - dd[1] * o, a[1] + dd[0] * o);
                    let r = sample_lab(refs[(li + 1).min(4)], a[0] + dd[1] * o, a[1] - dd[0] * o);
                    if dist2(l, target).max(dist2(r, target)) > tol * tol {
                        width *= 0.6;
                    } else {
                        break;
                    }
                }
            }
            let len = width * rng.range(spec.len.0, spec.len.1);
            let d0 = dir_at(an, layer, a[0], a[1]);
            let jit = rng.normal() * [0.0, 0.22, 0.17, 0.12, 0.1, 0.08][layer as usize];
            let (s, c) = jit.sin_cos();
            let d0 = [d0[0] * c - d0[1] * s, d0[0] * s + d0[1] * c];
            let sp = LayerSpec { width, ..*spec };
            let amass = an.mass_id.at((a[0] as usize).min(w - 1), (a[1] as usize).min(h - 1));
            let tmass = if layer <= 2 { amass } else { u32::MAX };
            let fwd = trace_half(an, &edge, &fine_edge, refg, layer, a, d0, target, &sp, len * 0.5, f, tmass);
            let back = trace_half(an, &edge, &fine_edge, refg, layer, a, [-d0[0], -d0[1]], target, &sp, len * 0.5, f, tmass);
            let mut pts: Vec<[f32; 2]> = back.into_iter().rev().collect();
            pts.push(a);
            pts.extend(fwd);
            let plen = (pts.len() as f32 - 1.0) * width * 0.35;
            if plen < width * 1.4 && layer >= 3 && f < 0.85 {
                // a lone dab of detail away from the face reads as a fleck: leave it out
                continue;
            }
            if plen < width * 1.4 {
                // too short to read as a stroke: use a smaller brush within the traced length
                let c = pts[pts.len() / 2];
                let hl = (plen * 0.5).max(width * 0.35);
                width = (hl * 2.0 / 1.4).max(width * 0.5).min(width);
                pts = vec![[c[0] - d0[0] * hl, c[1] - d0[1] * hl], c, [c[0] + d0[0] * hl, c[1] + d0[1] * hl]];
            }
            // painters often stroke in one consistent hand direction
            if rng.f() < 0.7 && pts[0][0] > pts[pts.len() - 1][0] {
                pts.reverse();
            }
            // colour = mean of the reference along the path, but only where the
            // stroke will actually show (its own mass for clipped layers)
            let mut avg = [0.0f32; 3];
            let mut n = 0.0f32;
            for p in &pts {
                let inside = layer > 2 || an.mass_id.at((p[0].max(0.0) as usize).min(w - 1), (p[1].max(0.0) as usize).min(h - 1)) == amass;
                if inside {
                    let c = sample_lab(refg, p[0], p[1]);
                    avg = [avg[0] + c[0], avg[1] + c[1], avg[2] + c[2]];
                    n += 1.0;
                }
            }
            let base = if n > 0.0 { [avg[0] / n, avg[1] / n, avg[2] / n] } else { target };
            // Watercolour reserves unpainted white paper only for genuine bright highlights
            if is_wc && layer <= 4 && base[0] > 0.93 {
                continue;
            }
            let pull_jit = if layer == 5 { 0.0 } else if layer == 1 { 0.7 } else { 1.0 };
            let mut colour = if layer == 5 {
                if is_wc { [(0.14 + base[0] * 0.84).clamp(0.12, 0.98), base[1], base[2]] } else { base }
            } else if is_wc {
                treat_watercolour(base, &an.palette, &mut rng, pull_jit, a, short * 0.06)
            } else {
                treat(base, &an.palette, &mut rng, pull_jit, a, short * 0.06)
            };
            // no mark darker than the darkest nearby part of the photo, unless
            // it sits on a real edge (stray dark flecks read as dirt)
            if edge_hard(fine_edge.sample(a[0], a[1])) < 0.6 {
                let r = width * 1.5;
                let mut lo = r3b.sample(a[0], a[1])[0];
                for k in 0..8 {
                    let (sn, cs) = (k as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
                    lo = lo.min(r3b.sample(a[0] + cs * r, a[1] + sn * r)[0]);
                }
                colour[0] = colour[0].max(lo - 0.01);
            }
            // Oil: thin darks, thick lights. Watercolour: richer granulation in mid/darks.
            let lthick = if is_wc {
                thick * spec.thick * (0.45 + 0.85 * (1.0 - smoothstep(0.25, 0.85, colour[0])))
            } else {
                thick * spec.thick * (0.26 + 1.16 * smoothstep(0.38, 0.9, colour[0])) * (0.6 + 0.5 * f)
            };
            // cut in hard where contrast is high near the focus, melt edges elsewhere
            let clip = [0.0, 0.10, 0.06, 0.05, 0.045, 0.04][layer as usize]
                * (1.0 + 0.3 * (1.0 - f))
                * if is_wc && layer <= 2 { 1.25 } else { 1.0 };
            let load = if is_wc {
                let reserve = 1.0 - smoothstep(0.84, 0.95, base[0]);
                (spec.load * reserve).clamp(0.08, 0.88)
            } else if colour[0] < 0.35 {
                spec.load.max(0.97)
            } else {
                spec.load
            };
            if layer == 5 {
                n_fine += 1;
            }
            let mass = if layer <= 2 { amass } else { u32::MAX };
            let st = Stroke { pts, width, colour, layer, load, thick: lthick, wet: spec.wet, seed: rng.next_u64() as u32, base, guide: if layer == 2 { 2 } else { li.min(3) as u8 }, clip, texture: [0.0, 0.35, 0.6, 0.9, 1.0, 0.7][layer as usize], mass, mass_strict: layer == 1, drag: 1.0 - 0.8 * f };
            for i in 0..st.pts.len() - 1 {
                if is_wc {
                    stamp_wc(&mut proxy, &mut cov, pscale, st.pts[i], st.pts[i + 1], width * 0.48, load, &st, refs[st.guide as usize], &an.mass_id, &edge);
                } else {
                    stamp(&mut proxy, &mut cov, pscale, st.pts[i], st.pts[i + 1], width * 0.45, spec.load, &st, refs[st.guide as usize], &an.mass_id, &edge);
                }
            }
            strokes.push(st);
        }
    }

    // thin lines (poles, masts, ropes, branches): one long fine stroke each,
    // laid over the masses; people and texture are left to the brush layers
    let skip = Plane { w, h, data: (0..w * h).map(|i| an.subject.as_ref().map_or(0.0, |m| m.data[i]).max(texture.data[i])).collect() };
    let lines = crate::lines::find_lines(lab, short, &skip, 120);
    if std::env::var("BW_DEBUG").is_ok() {
        eprintln!("lines {}", lines.len());
        for ln in &lines {
            eprintln!("LINE {} {:.2} {}", ln.width, ln.colour[0], ln.pts.iter().map(|p| format!("{:.1},{:.1}", p[0], p[1])).collect::<Vec<_>>().join(" "));
        }
    }
    for ln in lines {
        if is_wc && ln.colour[0] > 0.72 {
            continue; // watercolour leaves light lines to paper, paints crisp dark lines
        }
        let colour = if is_wc {
            treat_watercolour(ln.colour, &an.palette, &mut rng, 0.25, ln.pts[0], short * 0.06)
        } else {
            treat(ln.colour, &an.palette, &mut rng, 0.3, ln.pts[0], short * 0.06)
        };
        let th = thick * if colour[0] > 0.6 { 0.8 } else { 0.3 };
        let load = if is_wc { 0.82 } else { 1.0 };
        strokes.push(Stroke { pts: ln.pts, width: ln.width * size.min(1.3), colour, layer: 6, load, thick: th, wet: 0.03, seed: rng.next_u64() as u32, base: ln.colour, guide: 3, clip: 0.0, texture: 0.5, mass: u32::MAX, mass_strict: false, drag: 0.0 });
    }
    // point lights: opaque white cores are oil-only (watercolour uses reserved paper)
    if !is_wc {
    for li in crate::lines::find_lights(lab, short, 40) {
        let r = li.radius;
        // soft round glow first (covers block-in strokes that radiate from the lamp)
        let gr = r * 3.0;
        let mut glow = [0.0f32; 3];
        for k in 0..8 {
            let (sn, cs) = (k as f32 * std::f32::consts::FRAC_PI_4).sin_cos();
            let c = r3b.sample(li.at[0] + cs * gr * 0.6, li.at[1] + sn * gr * 0.6);
            glow = [glow[0] + c[0] / 8.0, glow[1] + c[1] / 8.0, glow[2] + c[2] / 8.0];
        }
        for k in 0..3 {
            let a = k as f32 * 1.047 + rng.range(-0.3, 0.3);
            let (sn, cs) = a.sin_cos();
            let pts = vec![[li.at[0] - cs * gr * 0.5, li.at[1] - sn * gr * 0.5], li.at, [li.at[0] + cs * gr * 0.5, li.at[1] + sn * gr * 0.5]];
            strokes.push(Stroke { pts, width: gr * 1.1, colour: glow, layer: 6, load: 0.75, thick: thick * 0.4, wet: 0.3, seed: rng.next_u64() as u32, base: glow, guide: 3, clip: 0.0, texture: 0.2, mass: u32::MAX, mass_strict: false, drag: 0.0 });
        }
        let pts = vec![[li.at[0] - r * 0.3, li.at[1] - r * 0.15], li.at, [li.at[0] + r * 0.3, li.at[1] + r * 0.15]];
        strokes.push(Stroke { pts, width: 1.8 * r, colour: li.colour, layer: 6, load: 1.0, thick: thick * 1.4, wet: 0.0, seed: rng.next_u64() as u32, base: li.colour, guide: 3, clip: 0.0, texture: 0.3, mass: u32::MAX, mass_strict: false, drag: 0.0 });
    }
    }

    // accents: darkest darks (and brightest lights in oil) near the focus, painted last
    let n_acc = (10.0 + 25.0 * detail) as usize;
    let mut cands: Vec<([f32; 2], f32, bool)> = Vec::new();
    let mut ls: Vec<f32> = (0..4000).map(|_| lab.data[rng.below(lab.data.len())][0]).collect();
    ls.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let (lo, hi) = (ls[(ls.len() as f32 * 0.04) as usize], ls[(ls.len() as f32 * 0.975) as usize]);
    for _ in 0..6000 {
        let x = rng.range(0.0, w as f32 - 1.0);
        let y = rng.range(0.0, h as f32 - 1.0);
        let f = an.focus.sample(x, y);
        if f < 0.5 || edge_hard(fine_edge.sample(x, y)) < 0.6 {
            continue;
        }
        let l = ref4.sample(x, y)[0];
        if l <= lo {
            cands.push(([x, y], f * (lo - l + 0.01), false));
        } else if !is_wc && l >= hi {
            cands.push(([x, y], f * (l - hi + 0.01), true));
        }
    }
    cands.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    let aw = specs[3].width * short * size * 0.9;
    let mut placed: Vec<[f32; 2]> = Vec::new();
    for (p, _, light) in cands {
        if placed.len() >= n_acc {
            break;
        }
        if placed.iter().any(|q| (q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2) < (aw * 2.5).powi(2)) {
            continue;
        }
        placed.push(p);
        let d = dir_at(an, 4, p[0], p[1]);
        let len = aw * rng.range(1.5, 3.2) * 0.5;
        let bend = rng.normal() * 0.25;
        let mid = [p[0] - d[1] * bend * aw, p[1] + d[0] * bend * aw];
        let pts = vec![[p[0] - d[0] * len, p[1] - d[1] * len], mid, [p[0] + d[0] * len, p[1] + d[1] * len]];
        let base = ref4.sample(p[0], p[1]);
        let mut colour = if is_wc {
            treat_watercolour(base, &an.palette, &mut rng, 0.4, p, short * 0.06)
        } else {
            treat(base, &an.palette, &mut rng, 0.5, p, short * 0.06)
        };
        if light {
            colour[0] = (colour[0] + 0.03).min(0.99);
            colour[2] += 0.01;
        } else {
            colour[0] *= 0.85;
        }
        let th = thick * if light { 1.6 } else { 0.45 };
        let load = if is_wc { 0.85 } else { 1.0 };
        strokes.push(Stroke { pts, width: aw * rng.range(0.7, 1.0), colour, layer: 6, load, thick: th, wet: 0.04, seed: rng.next_u64() as u32, base, guide: 3, clip: 0.0, texture: 1.0, mass: u32::MAX, mass_strict: false, drag: 0.0 });
    }
    Plan { strokes, guides: vec![ref1, ref2, ref3, ref4], edge, under }
}
