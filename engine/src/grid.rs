//! Simple 2D grids, fast Gaussian blur and a small seeded RNG.

#[cfg(feature = "parallel")]
use rayon::prelude::*;

#[derive(Clone)]
pub struct Grid<T: Copy> {
    pub w: usize,
    pub h: usize,
    pub data: Vec<T>,
}

impl<T: Copy + Default> Grid<T> {
    pub fn new(w: usize, h: usize) -> Self {
        Self { w, h, data: vec![T::default(); w * h] }
    }
    pub fn filled(w: usize, h: usize, v: T) -> Self {
        Self { w, h, data: vec![v; w * h] }
    }
}

impl<T: Copy> Grid<T> {
    #[inline]
    pub fn at(&self, x: usize, y: usize) -> T {
        self.data[y * self.w + x]
    }
    #[inline]
    pub fn at_clamped(&self, x: isize, y: isize) -> T {
        let x = x.clamp(0, self.w as isize - 1) as usize;
        let y = y.clamp(0, self.h as isize - 1) as usize;
        self.data[y * self.w + x]
    }
    #[inline]
    pub fn set(&mut self, x: usize, y: usize, v: T) {
        self.data[y * self.w + x] = v;
    }
    pub fn map<U: Copy + Send, F: Fn(T) -> U + Sync + Send>(&self, f: F) -> Grid<U>
    where
        T: Sync,
    {
        #[cfg(feature = "parallel")]
        let data = self.data.par_iter().map(|&v| f(v)).collect();
        #[cfg(not(feature = "parallel"))]
        let data = self.data.iter().map(|&v| f(v)).collect();
        Grid { w: self.w, h: self.h, data }
    }
}

pub type Plane = Grid<f32>;
pub type Grid3 = Grid<[f32; 3]>;

impl Plane {
    /// Bilinear sample in continuous pixel coordinates (pixel i covers i..i+1,
    /// its centre is i+0.5).
    pub fn sample(&self, x: f32, y: f32) -> f32 {
        let x = (x - 0.5).clamp(0.0, (self.w - 1) as f32);
        let y = (y - 0.5).clamp(0.0, (self.h - 1) as f32);
        let x0 = x.floor() as usize;
        let y0 = y.floor() as usize;
        let x1 = (x0 + 1).min(self.w - 1);
        let y1 = (y0 + 1).min(self.h - 1);
        let fx = x - x0 as f32;
        let fy = y - y0 as f32;
        let a = self.at(x0, y0) * (1.0 - fx) + self.at(x1, y0) * fx;
        let b = self.at(x0, y1) * (1.0 - fx) + self.at(x1, y1) * fx;
        a * (1.0 - fy) + b * fy
    }
    pub fn max(&self) -> f32 {
        self.data.iter().cloned().fold(f32::MIN, f32::max)
    }
    pub fn normalize(&mut self) {
        let mx = self.max().max(1e-9);
        for v in &mut self.data {
            *v /= mx;
        }
    }
}

impl Grid3 {
    /// Bilinear sample in continuous pixel coordinates (centre of pixel i is i+0.5).
    pub fn sample(&self, x: f32, y: f32) -> [f32; 3] {
        let x = (x - 0.5).clamp(0.0, (self.w - 1) as f32);
        let y = (y - 0.5).clamp(0.0, (self.h - 1) as f32);
        let x0 = x.floor() as usize;
        let y0 = y.floor() as usize;
        let x1 = (x0 + 1).min(self.w - 1);
        let y1 = (y0 + 1).min(self.h - 1);
        let fx = x - x0 as f32;
        let fy = y - y0 as f32;
        let mut out = [0.0; 3];
        let (p00, p10, p01, p11) = (self.at(x0, y0), self.at(x1, y0), self.at(x0, y1), self.at(x1, y1));
        for i in 0..3 {
            let a = p00[i] * (1.0 - fx) + p10[i] * fx;
            let b = p01[i] * (1.0 - fx) + p11[i] * fx;
            out[i] = a * (1.0 - fy) + b * fy;
        }
        out
    }
    pub fn channel(&self, c: usize) -> Plane {
        self.map(|v| v[c])
    }
}

/// Box blur of one row with radius r (sliding window, clamped edges).
fn box_row(src: &[f32], dst: &mut [f32], r: usize) {
    let n = src.len();
    if r == 0 || n == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let norm = 1.0 / (2 * r + 1) as f32;
    let get = |i: isize| src[i.clamp(0, n as isize - 1) as usize];
    let mut acc: f32 = (-(r as isize)..=r as isize).map(get).sum();
    for i in 0..n {
        dst[i] = acc * norm;
        acc += get(i as isize + r as isize + 1) - get(i as isize - r as isize);
    }
}

fn blur_rows(data: &mut [f32], w: usize, r: usize) {
    #[cfg(feature = "parallel")]
    data.par_chunks_mut(w).for_each(|row| {
        let src = row.to_vec();
        box_row(&src, row, r);
    });
    #[cfg(not(feature = "parallel"))]
    data.chunks_mut(w).for_each(|row| {
        let src = row.to_vec();
        box_row(&src, row, r);
    });
}

fn transpose(src: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut out = vec![0.0; w * h];
    const B: usize = 32;
    for by in (0..h).step_by(B) {
        for bx in (0..w).step_by(B) {
            for y in by..(by + B).min(h) {
                for x in bx..(bx + B).min(w) {
                    out[x * h + y] = src[y * w + x];
                }
            }
        }
    }
    out
}

/// Gaussian blur approximated by three box passes.
pub fn blur(p: &Plane, sigma: f32) -> Plane {
    if sigma < 0.3 {
        return p.clone();
    }
    // box radii for 3 passes (Kovesi)
    let n = 3.0;
    let wi = ((12.0 * sigma * sigma / n) + 1.0).sqrt().floor();
    let wl = if (wi as i32) % 2 == 0 { wi - 1.0 } else { wi };
    let wu = wl + 2.0;
    let m = ((12.0 * sigma * sigma - n * wl * wl - 4.0 * n * wl - 3.0 * n) / (-4.0 * wl - 4.0)).round();
    let radii: Vec<usize> = (0..3).map(|i| (if (i as f32) < m { wl } else { wu } as usize - 1) / 2).collect();
    let mut d = p.data.clone();
    for &r in &radii {
        blur_rows(&mut d, p.w, r);
    }
    let mut t = transpose(&d, p.w, p.h);
    for &r in &radii {
        blur_rows(&mut t, p.h, r);
    }
    Plane { w: p.w, h: p.h, data: transpose(&t, p.h, p.w) }
}

pub fn blur3(g: &Grid3, sigma: f32) -> Grid3 {
    let c: Vec<Plane> = (0..3).map(|i| blur(&g.channel(i), sigma)).collect();
    let mut out = Grid3::new(g.w, g.h);
    for i in 0..out.data.len() {
        out.data[i] = [c[0].data[i], c[1].data[i], c[2].data[i]];
    }
    out
}

/// Downscale (area average) by integer-ish factor to target size.
pub fn resize3(g: &Grid3, w: usize, h: usize) -> Grid3 {
    let mut out = Grid3::new(w, h);
    let sx = g.w as f32 / w as f32;
    let sy = g.h as f32 / h as f32;
    for y in 0..h {
        for x in 0..w {
            let x0 = (x as f32 * sx) as usize;
            let y0 = (y as f32 * sy) as usize;
            let x1 = (((x + 1) as f32 * sx) as usize).max(x0 + 1).min(g.w);
            let y1 = (((y + 1) as f32 * sy) as usize).max(y0 + 1).min(g.h);
            let mut acc = [0.0f32; 3];
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let v = g.at(xx, yy);
                    acc[0] += v[0];
                    acc[1] += v[1];
                    acc[2] += v[2];
                }
            }
            let n = ((x1 - x0) * (y1 - y0)) as f32;
            out.set(x, y, [acc[0] / n, acc[1] / n, acc[2] / n]);
        }
    }
    out
}

/// SplitMix64-seeded xorshift RNG. Small, fast, deterministic on every target.
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E3779B97F4A7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        Rng((z ^ (z >> 31)) | 1)
    }
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    /// Uniform in [0, 1).
    #[inline]
    pub fn f(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    #[inline]
    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }
    /// Approx. normal(0,1).
    pub fn normal(&mut self) -> f32 {
        (self.f() + self.f() + self.f() + self.f() - 2.0) * 1.732
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
    pub fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = self.below(i + 1);
            v.swap(i, j);
        }
    }
}

/// Cheap value noise in [0,1], smooth, tileable-free.
pub fn hash2(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(374761393) ^ (y as u32).wrapping_mul(668265263) ^ seed.wrapping_mul(2246822519);
    h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    h ^= h >> 16;
    (h & 0xFFFFFF) as f32 / 16777216.0
}

pub fn value_noise(x: f32, y: f32, seed: u32) -> f32 {
    let xi = x.floor() as i32;
    let yi = y.floor() as i32;
    let fx = x - xi as f32;
    let fy = y - yi as f32;
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);
    let a = hash2(xi, yi, seed);
    let b = hash2(xi + 1, yi, seed);
    let c = hash2(xi, yi + 1, seed);
    let d = hash2(xi + 1, yi + 1, seed);
    (a + (b - a) * sx) * (1.0 - sy) + (c + (d - c) * sx) * sy
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blur_keeps_mean() {
        let mut p = Plane::new(64, 48);
        p.set(32, 24, 100.0);
        let b = blur(&p, 4.0);
        let s: f32 = b.data.iter().sum();
        assert!((s - 100.0).abs() < 1.0, "sum {s}");
        assert!(b.at(32, 24) < 10.0);
    }
    #[test]
    fn rng_deterministic() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        let mut r = Rng::new(1);
        for _ in 0..1000 {
            let v = r.f();
            assert!((0.0..1.0).contains(&v));
        }
    }
}
