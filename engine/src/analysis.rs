//! Image analysis: what a painter "sees" before picking up a brush.
//! - direction fields (structure tensor) at two scales
//! - edge step estimate (how big is the value jump at an edge)
//! - value masses (superpixels merged into 3-5 value bands)
//! - limited palette (k-means in Oklab)
//! - focus map (where detail is allowed)

use crate::color::*;
use crate::grid::*;

pub struct FocusPoint {
    /// Normalised centre (0..1) and radius as a fraction of the short side.
    pub x: f32,
    pub y: f32,
    pub r: f32,
}

/// What the subject finder (people/animal mask + faces) reported.
pub struct Subject {
    /// Subject confidence 0..1 at any resolution (resampled to the work size).
    pub mask: Plane,
    /// Face boxes, normalised (x, y, w, h).
    pub faces: Vec<[f32; 4]>,
}

pub struct Analysis {
    pub w: usize,
    pub h: usize,
    pub lab: Grid3,
    /// Unit tangent (along edges) and coherence (0..1), fine and coarse scales.
    pub tan_fine: Grid<[f32; 2]>,
    pub coh_fine: Plane,
    pub tan_coarse: Grid<[f32; 2]>,
    pub coh_coarse: Plane,
    /// Estimated value step across the local edge (Oklab L units).
    pub step: Plane,
    pub focus: Plane,
    pub focus_centre: (f32, f32),
    pub palette: Vec<Lab>,
    /// Region id per pixel, region data.
    pub mass_id: Grid<u32>,
    pub mass_colour: Vec<Lab>,
    pub mass_band: Vec<u8>,
    pub mass_angle: Vec<f32>,
    pub band_centres: Vec<f32>,
    /// Block-in reference: each mass painted flat.
    pub mass_ref: Grid3,
    /// Toned ground colour chosen for this picture.
    pub ground: Lab,
    /// Subject mask at work size (0..1), if a subject was found.
    pub subject: Option<Plane>,
}

pub fn structure_tensor(lab: &Grid3, pre: f32, sigma: f32) -> (Grid<[f32; 2]>, Plane) {
    let (w, h) = (lab.w, lab.h);
    let ch: Vec<Plane> = (0..3).map(|c| blur(&lab.channel(c), pre)).collect();
    let weights = [1.0f32, 0.6, 0.6];
    let mut e = Plane::new(w, h);
    let mut f = Plane::new(w, h);
    let mut g = Plane::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let (xi, yi) = (x as isize, y as isize);
            let (mut ee, mut ff, mut gg) = (0.0, 0.0, 0.0);
            for c in 0..3 {
                let p = &ch[c];
                // Sobel
                let gx = (p.at_clamped(xi + 1, yi - 1) + 2.0 * p.at_clamped(xi + 1, yi) + p.at_clamped(xi + 1, yi + 1))
                    - (p.at_clamped(xi - 1, yi - 1) + 2.0 * p.at_clamped(xi - 1, yi) + p.at_clamped(xi - 1, yi + 1));
                let gy = (p.at_clamped(xi - 1, yi + 1) + 2.0 * p.at_clamped(xi, yi + 1) + p.at_clamped(xi + 1, yi + 1))
                    - (p.at_clamped(xi - 1, yi - 1) + 2.0 * p.at_clamped(xi, yi - 1) + p.at_clamped(xi + 1, yi - 1));
                let (gx, gy) = (gx * 0.125 * weights[c], gy * 0.125 * weights[c]);
                ee += gx * gx;
                ff += gx * gy;
                gg += gy * gy;
            }
            e.set(x, y, ee);
            f.set(x, y, ff);
            g.set(x, y, gg);
        }
    }
    let (e, f, g) = (blur(&e, sigma), blur(&f, sigma), blur(&g, sigma));
    let mut tan = Grid::<[f32; 2]>::new(w, h);
    let mut coh = Plane::new(w, h);
    for i in 0..w * h {
        let (a, b, c) = (e.data[i], f.data[i], g.data[i]);
        let tr = a + c;
        let disc = ((a - c) * (a - c) + 4.0 * b * b).sqrt();
        let l1 = 0.5 * (tr + disc);
        let l2 = 0.5 * (tr - disc);
        // gradient (major) direction; tangent is perpendicular
        let theta = 0.5 * (2.0 * b).atan2(a - c);
        tan.data[i] = [-theta.sin(), theta.cos()];
        let c_ = if l1 + l2 > 1e-10 { (l1 - l2) / (l1 + l2) } else { 0.0 };
        coh.data[i] = c_ * c_;
    }
    (tan, coh)
}

fn gradient_step(l: &Plane, sigma: f32) -> Plane {
    let b = blur(l, sigma);
    let mut out = Plane::new(l.w, l.h);
    for y in 0..l.h {
        for x in 0..l.w {
            let (xi, yi) = (x as isize, y as isize);
            let gx = 0.5 * (b.at_clamped(xi + 1, yi) - b.at_clamped(xi - 1, yi));
            let gy = 0.5 * (b.at_clamped(xi, yi + 1) - b.at_clamped(xi, yi - 1));
            // max gradient of a blurred step of height d is d / (sigma*sqrt(2pi))
            out.set(x, y, (gx * gx + gy * gy).sqrt() * sigma.max(1.0) * 2.5066);
        }
    }
    out
}

pub fn kmeans(samples: &[Lab], k: usize, iters: usize, rng: &mut Rng) -> Vec<Lab> {
    if samples.is_empty() {
        return vec![[0.5, 0.0, 0.0]; k];
    }
    // k-means++ init
    let mut centres = vec![samples[rng.below(samples.len())]];
    let mut d2: Vec<f32> = samples.iter().map(|s| dist2(*s, centres[0])).collect();
    while centres.len() < k {
        let total: f32 = d2.iter().sum();
        let mut t = rng.f() * total;
        let mut pick = samples.len() - 1;
        for (i, d) in d2.iter().enumerate() {
            t -= d;
            if t <= 0.0 {
                pick = i;
                break;
            }
        }
        let c = samples[pick];
        centres.push(c);
        for (i, s) in samples.iter().enumerate() {
            d2[i] = d2[i].min(dist2(*s, c));
        }
    }
    for _ in 0..iters {
        let mut acc = vec![[0.0f32; 4]; k];
        for s in samples {
            let mut best = 0;
            let mut bd = f32::MAX;
            for (j, c) in centres.iter().enumerate() {
                let d = dist2(*s, *c);
                if d < bd {
                    bd = d;
                    best = j;
                }
            }
            acc[best][0] += s[0];
            acc[best][1] += s[1];
            acc[best][2] += s[2];
            acc[best][3] += 1.0;
        }
        for j in 0..k {
            if acc[j][3] > 0.0 {
                centres[j] = [acc[j][0] / acc[j][3], acc[j][1] / acc[j][3], acc[j][2] / acc[j][3]];
            }
        }
    }
    centres
}

/// SLIC superpixels in Oklab + xy. Returns label per pixel and label count.
fn slic(lab: &Grid3, step: usize, m: f32, iters: usize) -> (Grid<u32>, usize) {
    let (w, h) = (lab.w, lab.h);
    let s = step.max(4);
    let mut centres: Vec<[f32; 5]> = Vec::new();
    let mut y = (s / 2).min(h - 1);
    while y < h {
        let mut x = (s / 2).min(w - 1);
        while x < w {
            let c = lab.at(x, y);
            centres.push([c[0], c[1], c[2], x as f32, y as f32]);
            x += s;
        }
        y += s;
    }
    let n = centres.len();
    let mut labels = Grid::<u32>::filled(w, h, u32::MAX);
    let mut dist = Plane::filled(w, h, f32::MAX);
    let inv_m2 = 1.0 / (m * m);
    let inv_s2 = 1.0 / (s * s) as f32;
    for _ in 0..iters {
        dist.data.iter_mut().for_each(|d| *d = f32::MAX);
        for (k, c) in centres.iter().enumerate() {
            let x0 = (c[3] as isize - s as isize).max(0) as usize;
            let x1 = ((c[3] as usize) + s).min(w);
            let y0 = (c[4] as isize - s as isize).max(0) as usize;
            let y1 = ((c[4] as usize) + s).min(h);
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let p = lab.at(xx, yy);
                    let dc = dist2(p, [c[0], c[1], c[2]]);
                    let dx = xx as f32 - c[3];
                    let dy = yy as f32 - c[4];
                    let d = dc * inv_m2 + (dx * dx + dy * dy) * inv_s2;
                    let i = yy * w + xx;
                    if d < dist.data[i] {
                        dist.data[i] = d;
                        labels.data[i] = k as u32;
                    }
                }
            }
        }
        let mut acc = vec![[0.0f32; 6]; n];
        for yy in 0..h {
            for xx in 0..w {
                let l = labels.at(xx, yy) as usize;
                if l >= n {
                    continue;
                }
                let p = lab.at(xx, yy);
                let a = &mut acc[l];
                a[0] += p[0];
                a[1] += p[1];
                a[2] += p[2];
                a[3] += xx as f32;
                a[4] += yy as f32;
                a[5] += 1.0;
            }
        }
        for k in 0..n {
            let a = acc[k];
            if a[5] > 0.0 {
                centres[k] = [a[0] / a[5], a[1] / a[5], a[2] / a[5], a[3] / a[5], a[4] / a[5]];
            }
        }
    }
    for l in labels.data.iter_mut() {
        if *l == u32::MAX {
            *l = 0;
        }
    }
    (labels, n)
}

struct Dsu(Vec<u32>);
impl Dsu {
    fn find(&mut self, mut x: u32) -> u32 {
        while self.0[x as usize] != x {
            let p = self.0[self.0[x as usize] as usize];
            self.0[x as usize] = p;
            x = p;
        }
        x
    }
    fn union(&mut self, a: u32, b: u32) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            self.0[ra.max(rb) as usize] = ra.min(rb);
        }
    }
}

pub fn analyse(lin: &Grid3, focus_points: &[FocusPoint], subject: Option<&Subject>, n_bands: usize, seed: u64) -> Analysis {
    let (w, h) = (lin.w, lin.h);
    let short = w.min(h) as f32;
    let mut rng = Rng::new(seed ^ 0xA11CE);
    let lab = lin.map(linear_to_oklab);
    let l = lab.channel(0);

    let (tan_fine, coh_fine) = structure_tensor(&lab, (short * 0.0015).max(0.7), short * 0.006);
    let (tan_coarse, coh_coarse) = structure_tensor(&lab, short * 0.004, short * 0.02);
    let step = gradient_step(&l, (short * 0.002).max(1.0));

    // --- palette
    let mut samples = Vec::with_capacity(30000);
    for _ in 0..30000 {
        samples.push(lab.data[rng.below(lab.data.len())]);
    }
    let palette = kmeans(&samples, 12, 12, &mut rng);

    // --- focus
    let big = blur(&l, short * 0.03);
    let a_b = blur(&lab.channel(1), short * 0.03);
    let b_b = blur(&lab.channel(2), short * 0.03);
    let mut contrast = Plane::new(w, h);
    for i in 0..w * h {
        let p = lab.data[i];
        contrast.data[i] = (p[0] - big.data[i]).abs() + 0.7 * ((p[1] - a_b.data[i]).powi(2) + (p[2] - b_b.data[i]).powi(2)).sqrt();
    }
    let mut sal = blur(&contrast, short * 0.05);
    let (cx, cy) = (w as f32 * 0.5, h as f32 * 0.47);
    for y in 0..h {
        for x in 0..w {
            let dx = (x as f32 - cx) / (short * 0.45);
            let dy = (y as f32 - cy) / (short * 0.45);
            let v = sal.at(x, y) * (0.55 + 0.45 * (-(dx * dx + dy * dy) * 0.5).exp());
            sal.set(x, y, v);
        }
    }
    sal.normalize();
    let mut focus = Plane::new(w, h);
    let focus_centre;
    if focus_points.is_empty() {
        // up to 3 peaks (people in a group, several subjects), weaker ones count less
        let mut peaks: Vec<(f32, f32, f32)> = Vec::new();
        let sup = short * 0.2;
        for _ in 0..3 {
            let mut best = (0.0f32, 0.0f32, -1.0f32);
            for y in (0..h).step_by(3) {
                for x in (0..w).step_by(3) {
                    let (fx, fy) = (x as f32, y as f32);
                    if peaks.iter().any(|p| (p.0 - fx).powi(2) + (p.1 - fy).powi(2) < sup * sup) {
                        continue;
                    }
                    let v = sal.at(x, y);
                    if v > best.2 {
                        best = (fx, fy, v);
                    }
                }
            }
            if best.2 <= 0.0 || (!peaks.is_empty() && best.2 < 0.3 * peaks[0].2) {
                break;
            }
            peaks.push(best);
        }
        if peaks.is_empty() {
            peaks.push((w as f32 * 0.5, h as f32 * 0.5, 1.0));
        }
        focus_centre = (peaks[0].0, peaks[0].1);
        let r = short * 0.26;
        let top = peaks[0].2.max(1e-6);
        for y in 0..h {
            for x in 0..w {
                let mut g: f32 = 0.0;
                for p in &peaks {
                    let dx = x as f32 - p.0;
                    let dy = y as f32 - p.1;
                    g = g.max((p.2 / top).sqrt() * (-(dx * dx + dy * dy) / (2.0 * r * r)).exp());
                }
                focus.set(x, y, (0.8 * g + 0.3 * sal.at(x, y)).min(1.0));
            }
        }
    } else {
        focus_centre = (focus_points[0].x * w as f32, focus_points[0].y * h as f32);
        for y in 0..h {
            for x in 0..w {
                let mut v: f32 = 0.0;
                for fp in focus_points {
                    let r = fp.r * short;
                    let dx = x as f32 - fp.x * w as f32;
                    let dy = y as f32 - fp.y * h as f32;
                    v = v.max((-(dx * dx + dy * dy) / (2.0 * r * r)).exp());
                }
                focus.set(x, y, (0.85 * v + 0.15 * sal.at(x, y)).min(1.0));
            }
        }
    }

    // --- subject: people/animals get the detail, faces the most
    let subj: Option<(Plane, f32)> = subject.and_then(|sb| {
        let (mw, mh) = (sb.mask.w as f32, sb.mask.h as f32);
        let mut m = Plane::new(w, h);
        for y in 0..h {
            for x in 0..w {
                m.set(x, y, sb.mask.sample((x as f32 + 0.5) / w as f32 * mw, (y as f32 + 0.5) / h as f32 * mh).clamp(0.0, 1.0));
            }
        }
        let area = m.data.iter().sum::<f32>() / (w * h) as f32;
        if area > 0.005 || !sb.faces.is_empty() { Some((m, area)) } else { None }
    });
    // a small figure with no face found (a stallholder in a busy market) must
    // not drain detail from the rest of the picture
    let (subj, keep_rest) = match subj {
        Some((m, area)) => (Some(m), if subject.is_some_and(|sb| sb.faces.is_empty()) && area < 0.05 { 0.9 } else { 0.55 }),
        None => (None, 1.0),
    };
    let mut focus_centre = focus_centre;
    if let (Some(sb), Some(m)) = (subject, subj.as_ref()) {
        if focus_points.is_empty() {
            let ms = blur(m, short * 0.03);
            for i in 0..w * h {
                focus.data[i] = (focus.data[i] * keep_rest).max(0.9 * ms.data[i]);
            }
            let mut best = 0.0;
            for f in &sb.faces {
                let (fx, fy) = ((f[0] + f[2] * 0.5) * w as f32, (f[1] + f[3] * 0.5) * h as f32);
                let r = 0.7 * (f[2] * w as f32).max(f[3] * h as f32);
                if r > best {
                    best = r;
                    focus_centre = (fx, fy);
                }
                for y in 0..h {
                    for x in 0..w {
                        let d2 = (x as f32 - fx).powi(2) + (y as f32 - fy).powi(2);
                        let g = (-d2 / (2.0 * r * r)).exp();
                        let v = focus.at(x, y).max(g);
                        focus.set(x, y, v);
                    }
                }
            }
        }
    }

    // --- value masses: superpixels on a gently smoothed image, merged by value band
    let smooth = blur3(&lab, short * 0.003);
    let sp = (short / 28.0) as usize;
    let (labels, n) = slic(&smooth, sp, 0.06, 5);
    let mut acc = vec![[0.0f32; 4]; n];
    for i in 0..w * h {
        let k = labels.data[i] as usize;
        let p = lab.data[i];
        acc[k][0] += p[0];
        acc[k][1] += p[1];
        acc[k][2] += p[2];
        acc[k][3] += 1.0;
    }
    let sp_subj: Vec<f32> = match subj.as_ref() {
        Some(m) => {
            let mut sacc = vec![0.0f32; n];
            for i in 0..w * h {
                sacc[labels.data[i] as usize] += m.data[i];
            }
            sacc.iter().zip(acc.iter()).map(|(s, a)| s / a[3].max(1.0)).collect()
        }
        None => vec![0.0; n],
    };
    let sp_mean: Vec<Lab> = acc.iter().map(|a| if a[3] > 0.0 { [a[0] / a[3], a[1] / a[3], a[2] / a[3]] } else { [0.5, 0.0, 0.0] }).collect();
    // 1-D k-means on superpixel L, weighted by area
    let mut ls: Vec<(f32, f32)> = sp_mean.iter().zip(acc.iter()).filter(|(_, a)| a[3] > 0.0).map(|(m, a)| (m[0], a[3])).collect();
    ls.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    let total: f32 = ls.iter().map(|v| v.1).sum();
    let mut band_centres: Vec<f32> = (0..n_bands)
        .map(|b| {
            let target = total * (b as f32 + 0.5) / n_bands as f32;
            let mut run = 0.0;
            for v in &ls {
                run += v.1;
                if run >= target {
                    return v.0;
                }
            }
            ls.last().map(|v| v.0).unwrap_or(0.5)
        })
        .collect();
    for _ in 0..20 {
        let mut s = vec![(0.0f32, 0.0f32); n_bands];
        for v in &ls {
            let b = nearest_band(&band_centres, v.0);
            s[b].0 += v.0 * v.1;
            s[b].1 += v.1;
        }
        for b in 0..n_bands {
            if s[b].1 > 0.0 {
                band_centres[b] = s[b].0 / s[b].1;
            }
        }
    }
    let sp_band: Vec<u8> = sp_mean.iter().map(|m| nearest_band(&band_centres, m[0]) as u8).collect();
    let mut dsu = Dsu((0..n as u32).collect());
    let mut root_sum: Vec<[f32; 4]> = (0..n).map(|k| { let m = sp_mean[k]; let a = acc[k][3].max(1.0); [m[0] * a, m[1] * a, m[2] * a, a] }).collect();
    for y in 0..h {
        for x in 0..w {
            let a = labels.at(x, y);
            for (nx, ny) in [(x + 1, y), (x, y + 1)] {
                if nx >= w || ny >= h {
                    continue;
                }
                let b = labels.at(nx, ny);
                if a != b && sp_band[a as usize] == sp_band[b as usize] && step.at(x, y) < 0.08 && (sp_subj[a as usize] - sp_subj[b as usize]).abs() < 0.35 {
                    let (ra, rb) = (dsu.find(a), dsu.find(b));
                    if ra == rb {
                        continue;
                    }
                    let (sa, sb) = (root_sum[ra as usize], root_sum[rb as usize]);
                    let ma = [sa[0] / sa[3], sa[1] / sa[3], sa[2] / sa[3]];
                    let mb = [sb[0] / sb[3], sb[1] / sb[3], sb[2] / sb[3]];
                    let dab = ((ma[1] - mb[1]).powi(2) + (ma[2] - mb[2]).powi(2)).sqrt();
                    if dab < 0.035 && (ma[0] - mb[0]).abs() < 0.05 {
                        dsu.union(ra, rb);
                        let r = dsu.find(ra) as usize;
                        root_sum[r] = [sa[0] + sb[0], sa[1] + sb[1], sa[2] + sb[2], sa[3] + sb[3]];
                    }
                }
            }
        }
    }
    let mut root_to_mass = vec![u32::MAX; n];
    let mut n_mass = 0u32;
    for k in 0..n {
        let r = dsu.find(k as u32) as usize;
        if root_to_mass[r] == u32::MAX {
            root_to_mass[r] = n_mass;
            n_mass += 1;
        }
    }
    let mass_id = labels.map(|k| root_to_mass[dsu.0[k as usize] as usize]);
    // fix up: dsu.0 may not be fully compressed, recompute via find
    let mut mass_id = mass_id;
    {
        let mut lut = vec![0u32; n];
        for k in 0..n {
            lut[k] = root_to_mass[dsu.find(k as u32) as usize];
        }
        for i in 0..w * h {
            mass_id.data[i] = lut[labels.data[i] as usize];
        }
    }
    let nm = n_mass as usize;
    // mass direction comes from a very coarse field so neighbouring masses in
    // texture (grass, scrub) share one gesture instead of a random angle each
    let (tan_vc, coh_vc) = structure_tensor(&lab, short * 0.004, short * 0.06);
    let mut cy = vec![0.0f32; nm];
    let mut macc = vec![[0.0f32; 4]; nm];
    let mut ang = vec![[0.0f32; 3]; nm];
    for i in 0..w * h {
        let m = mass_id.data[i] as usize;
        let p = lab.data[i];
        macc[m][0] += p[0];
        macc[m][1] += p[1];
        macc[m][2] += p[2];
        macc[m][3] += 1.0;
        cy[m] += (i / w) as f32;
        let t = tan_vc.data[i];
        let c = coh_vc.data[i];
        // doubled-angle average
        ang[m][0] += (t[0] * t[0] - t[1] * t[1]) * c;
        ang[m][1] += 2.0 * t[0] * t[1] * c;
        ang[m][2] += c;
    }
    let mut mass_colour = Vec::with_capacity(nm);
    let mut mass_band = Vec::with_capacity(nm);
    let mut mass_angle = Vec::with_capacity(nm);
    // one gesture for the whole picture where nothing gives a direction:
    // a diagonal above the horizon, near level on the ground
    let diag = rng.range(0.6, 1.1);
    for m in 0..nm {
        let a = macc[m];
        let mean = [a[0] / a[3], a[1] / a[3], a[2] / a[3]];
        let band = nearest_band(&band_centres, mean[0]);
        let bc = band_centres[band];
        // darkest band: merge shadow shapes into one value
        let lv = if band == 0 { bc } else { 0.55 * bc + 0.45 * mean[0] };
        mass_colour.push([lv, mean[1], mean[2]]);
        mass_band.push(band as u8);
        let (sx, sy, sc) = (ang[m][0], ang[m][1], ang[m][2]);
        let res = (sx * sx + sy * sy).sqrt() / sc.max(1e-6);
        let low = cy[m] / macc[m][3].max(1.0) > 0.45 * h as f32;
        let (base, jit) = if res > 0.25 { (0.5 * sy.atan2(sx), 0.08) } else if low { (0.0, 0.07) } else { (diag, 0.06) };
        mass_angle.push(base + rng.normal() * jit);
    }
    let mass_ref = mass_id.map(|m| mass_colour[m as usize]);
    let median_l = {
        let mut v: Vec<f32> = samples.iter().map(|c| c[0]).collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v[v.len() / 2]
    };

    Analysis {
        w,
        h,
        lab,
        tan_fine,
        coh_fine,
        tan_coarse,
        coh_coarse,
        step,
        focus,
        focus_centre,
        palette,
        mass_id,
        mass_colour,
        mass_band,
        mass_angle,
        band_centres,
        mass_ref,
        ground: crate::plan::ground_colour(median_l),
        subject: subj,
    }
}

fn nearest_band(c: &[f32], v: f32) -> usize {
    let mut best = 0;
    let mut bd = f32::MAX;
    for (i, &x) in c.iter().enumerate() {
        if (x - v).abs() < bd {
            bd = (x - v).abs();
            best = i;
        }
    }
    best
}
