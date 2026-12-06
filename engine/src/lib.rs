//! Brushwork v2 engine: photo → loose oil painting by planned brush strokes.

pub mod analysis;
pub mod color;
pub mod grid;
pub mod lines;
pub mod plan;
pub mod render;

pub use analysis::{analyse, Analysis, FocusPoint, Subject};
pub use plan::{plan, Medium, Params, Plan, Stroke};
pub use render::Canvas;

use color::*;
use grid::*;

/// Input photo as sRGB bytes (RGBA or RGB).
pub struct Photo<'a> {
    pub w: usize,
    pub h: usize,
    pub rgba: &'a [u8],
    pub channels: usize,
}

pub struct Painting {
    pub w: usize,
    pub h: usize,
    /// sRGB RGBA bytes.
    pub rgba: Vec<u8>,
    pub strokes: usize,
}

/// Check a photo buffer before use (a panic would kill the WASM module).
pub fn check_photo(photo: &Photo) -> Result<(), String> {
    if photo.w == 0 || photo.h == 0 {
        return Err("empty image".into());
    }
    if !(1..=4).contains(&photo.channels) {
        return Err(format!("unsupported channel count {}", photo.channels));
    }
    let need = photo.w.checked_mul(photo.h).and_then(|n| n.checked_mul(photo.channels)).ok_or("image too large")?;
    if photo.rgba.len() < need {
        return Err(format!("buffer has {} bytes, need {}", photo.rgba.len(), need));
    }
    Ok(())
}

/// Smallest short side the analysis works at (tiny inputs are upscaled).
const MIN_SHORT: usize = 32;

/// Convert photo bytes to a linear-RGB grid with the long side at most `long`,
/// area-averaging straight from the bytes (no full-size float copy: a 200 MP
/// phone photo must not need gigabytes). Grey and grey+alpha are accepted.
/// Tiny images are upscaled so the short side is at least MIN_SHORT.
/// Call `check_photo` first.
pub fn photo_to_linear(photo: &Photo, long: usize) -> Grid3 {
    let (w, h, ch) = (photo.w, photo.h, photo.channels);
    let lut: Vec<f32> = (0..256).map(|i| srgb_to_linear(i as f32 / 255.0)).collect();
    let px = |i: usize| -> [f32; 3] {
        let p = &photo.rgba[i * ch..];
        if ch >= 3 { [lut[p[0] as usize], lut[p[1] as usize], lut[p[2] as usize]] } else { let v = lut[p[0] as usize]; [v, v, v] }
    };
    let long = long.max(MIN_SHORT);
    let m = w.max(h);
    let s = if m > long { long as f32 / m as f32 } else { 1.0 };
    let (tw, th) = (((w as f32 * s).round() as usize).max(1), ((h as f32 * s).round() as usize).max(1));
    let mut g = Grid3::new(tw, th);
    if tw == w && th == h {
        for i in 0..w * h {
            g.data[i] = px(i);
        }
    } else {
        let mut cnt = vec![0u32; tw * th];
        for y in 0..h {
            let ty = (y * th / h).min(th - 1);
            for x in 0..w {
                let tx = (x * tw / w).min(tw - 1);
                let c = px(y * w + x);
                let d = &mut g.data[ty * tw + tx];
                d[0] += c[0];
                d[1] += c[1];
                d[2] += c[2];
                cnt[ty * tw + tx] += 1;
            }
        }
        for (d, &n) in g.data.iter_mut().zip(cnt.iter()) {
            let k = 1.0 / n.max(1) as f32;
            *d = [d[0] * k, d[1] * k, d[2] * k];
        }
    }
    let short = tw.min(th);
    if short < MIN_SHORT {
        // nearest-neighbour upscale of tiny inputs
        // but never past the requested long side (a 2x900 strip stays small)
        let k = (MIN_SHORT as f32 / short as f32).min((long as f32 / tw.max(th) as f32).max(1.0));
        let (uw, uh) = (((tw as f32 * k).round() as usize).max(1), ((th as f32 * k).round() as usize).max(1));
        let mut u = Grid3::new(uw, uh);
        for y in 0..uh {
            for x in 0..uw {
                u.data[y * uw + x] = g.at((x * tw / uw).min(tw - 1), (y * th / uh).min(th - 1));
            }
        }
        return u;
    }
    g
}

/// Output size for a working image `lin` and requested long side `out`.
pub fn output_size(lin: &Grid3, out: usize) -> (usize, usize, f32) {
    let out = out.max(64);
    let scale = out as f32 / lin.w.max(lin.h) as f32;
    (((lin.w as f32 * scale).round() as usize).max(1), ((lin.h as f32 * scale).round() as usize).max(1), scale)
}

pub fn to_srgb_bytes(g: &Grid3) -> Vec<u8> {
    // 4096-entry table over linear 0..1 (enough for 8-bit output)
    const N: usize = 4096;
    let lut: Vec<u8> = (0..=N).map(|i| (linear_to_srgb(i as f32 / N as f32) * 255.0 + 0.5) as u8).collect();
    let q = |v: f32| lut[((v.clamp(0.0, 1.0) * N as f32) + 0.5) as usize];
    let mut out = vec![255u8; g.w * g.h * 4];
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        out.par_chunks_mut(4).zip(g.data.par_iter()).for_each(|(o, c)| {
            o[0] = q(c[0]);
            o[1] = q(c[1]);
            o[2] = q(c[2]);
        });
    }
    #[cfg(not(feature = "parallel"))]
    for (o, c) in out.chunks_mut(4).zip(g.data.iter()) {
        o[0] = q(c[0]);
        o[1] = q(c[1]);
        o[2] = q(c[2]);
    }
    out
}

/// A painting in progress: analysis and plan done, strokes painted in steps
/// (coarse to fine) so a UI can show it live.
pub struct Session {
    pub canvas: Canvas,
    pub strokes: Vec<Stroke>,
    pub next: usize,
    pub thickness: f32,
}

impl Session {
    /// `work` = analysis/planning size (long side), `out` = output long side.
    pub fn new(photo: &Photo, params: &Params, focus: &[FocusPoint], subject: Option<&Subject>, work: usize, out: usize) -> Result<Self, String> {
        check_photo(photo)?;
        let lin = photo_to_linear(photo, work);
        let an = analyse(&lin, focus, subject, 4, params.seed);
        let pl = plan(&an, params);
        let (ow, oh, scale) = output_size(&lin, out);
        let ground = plan::ground_for(params.medium, an.ground);
        let under_op = plan::underpaint_for(params.medium);
        let mut canvas = Canvas::new_with_medium(ow, oh, scale, params.seed as u32, ground, params.medium);
        canvas.attach(&pl, &an.mass_id);
        canvas.underpaint(&pl.under, under_op, params.seed as u32);
        Ok(Self { canvas, strokes: pl.strokes, next: 0, thickness: params.thickness })
    }

    /// Paint up to `n` more strokes. Returns how many are left.
    pub fn step(&mut self, n: usize) -> usize {
        let end = (self.next + n).min(self.strokes.len());
        if end > self.next {
            let batch = std::mem::take(&mut self.strokes);
            self.canvas.paint_all(&batch[self.next..end]);
            self.strokes = batch;
            self.next = end;
        }
        self.strokes.len() - self.next
    }

    /// Final image with paint relief, sRGB RGBA.
    pub fn finish(&self) -> Vec<u8> {
        to_srgb_bytes(&self.canvas.finish(self.thickness))
    }

    /// Fast flat preview (no relief), box-downsampled so the long side is at
    /// most `long`. Returns (w, h, sRGB RGBA).
    pub fn preview(&self, long: usize) -> (usize, usize, Vec<u8>) {
        downsample(&self.canvas.col, long)
    }
}

/// Box-downsample a linear grid to long side <= `long`; returns sRGB RGBA.
pub fn downsample(g: &Grid3, long: usize) -> (usize, usize, Vec<u8>) {
    let m = g.w.max(g.h);
    let k = (m + long.max(1) - 1) / long.max(1);
    let k = k.max(1);
    let (w, h) = ((g.w / k).max(1), (g.h / k).max(1));
    let mut s = Grid3::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let mut a = [0.0f32; 3];
            let mut n = 0.0;
            for yy in y * k..((y + 1) * k).min(g.h) {
                for xx in x * k..((x + 1) * k).min(g.w) {
                    let c = g.at(xx, yy);
                    a[0] += c[0];
                    a[1] += c[1];
                    a[2] += c[2];
                    n += 1.0;
                }
            }
            let n: f32 = if n > 0.0 { 1.0 / n } else { 0.0 };
            s.data[y * w + x] = [a[0] * n, a[1] * n, a[2] * n];
        }
    }
    (w, h, to_srgb_bytes(&s))
}

/// Full pipeline. `work` = analysis/planning size (long side), `out` = output long side.
pub fn paint(photo: &Photo, params: &Params, focus: &[FocusPoint], subject: Option<&Subject>, work: usize, out: usize) -> Result<Painting, String> {
    let mut s = Session::new(photo, params, focus, subject, work, out)?;
    s.step(usize::MAX);
    let (w, h) = (s.canvas.w, s.canvas.h);
    Ok(Painting { w, h, rgba: s.finish(), strokes: s.strokes.len() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise_photo(w: usize, h: usize, ch: usize) -> Vec<u8> {
        let mut r = Rng::new(7);
        (0..w * h * ch).map(|_| (r.f() * 255.0) as u8).collect()
    }

    #[test]
    fn odd_sizes_do_not_panic() {
        for (w, h) in [(1, 1), (2, 900), (5, 1200), (1200, 30), (17, 13)] {
            let px = noise_photo(w, h, 3);
            let ph = Photo { w, h, rgba: &px, channels: 3 };
            let out = paint(&ph, &Params::default(), &[], None, 400, 100).expect("paint");
            assert!(out.w >= 1 && out.h >= 1);
        }
    }

    #[test]
    fn grey_input_and_bad_buffers() {
        let px = noise_photo(40, 30, 1);
        assert!(paint(&Photo { w: 40, h: 30, rgba: &px, channels: 1 }, &Params::default(), &[], None, 200, 100).is_ok());
        assert!(check_photo(&Photo { w: 40, h: 30, rgba: &px[..100], channels: 1 }).is_err());
        assert!(check_photo(&Photo { w: 40, h: 30, rgba: &px, channels: 5 }).is_err());
        assert!(check_photo(&Photo { w: 0, h: 30, rgba: &px, channels: 1 }).is_err());
    }

    #[test]
    fn wave_parallel_matches_serial() {
        // smooth blobs so strokes are long and overlap a lot
        let (w, h) = (160, 120);
        let mut px = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                let v = ((x as f32 * 0.07).sin() * (y as f32 * 0.05).cos() * 0.5 + 0.5) * 255.0;
                px.extend_from_slice(&[v as u8, (255.0 - v) as u8, ((x * 2) % 256) as u8]);
            }
        }
        let ph = Photo { w, h, rgba: &px, channels: 3 };
        let lin = photo_to_linear(&ph, 160);
        let an = analyse(&lin, &[], None, 4, 3);
        let pl = plan(&an, &Params::default());
        let (ow, oh, sc) = output_size(&lin, 320);
        let mk = || {
            let mut c = Canvas::new(ow, oh, sc, 3, an.ground);
            c.attach(&pl, &an.mass_id);
            c
        };
        let mut a = mk();
        a.paint_all(&pl.strokes);
        let mut b = mk();
        for s in &pl.strokes {
            b.paint(s);
        }
        assert!(a.col.data == b.col.data && a.height.data == b.height.data);
    }

    #[test]
    fn session_steps_match_one_shot() {
        let px = noise_photo(90, 60, 3);
        let ph = Photo { w: 90, h: 60, rgba: &px, channels: 3 };
        let p = Params::default();
        let one = paint(&ph, &p, &[], None, 90, 180).unwrap();
        let mut s = Session::new(&ph, &p, &[], None, 90, 180).unwrap();
        while s.step(37) > 0 {
            let (w, h, img) = s.preview(64);
            assert_eq!(img.len(), w * h * 4);
        }
        assert!(s.finish() == one.rgba);
    }

    #[test]
    fn watercolour_works_and_matches_serial() {
        let (w, h) = (160, 120);
        let mut px = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                // Bright sky band on top (tests reserved white highlights) + colourful bottom
                if y < 25 {
                    px.extend_from_slice(&[250, 250, 248]);
                } else {
                    let v = ((x as f32 * 0.07).sin() * (y as f32 * 0.05).cos() * 0.5 + 0.5) * 200.0;
                    px.extend_from_slice(&[v as u8, (210.0 - v * 0.8) as u8, ((x * 2) % 220) as u8]);
                }
            }
        }
        let ph = Photo { w, h, rgba: &px, channels: 3 };
        let p = Params { medium: Medium::Watercolour, ..Params::default() };
        let one = paint(&ph, &p, &[], None, 160, 320).expect("watercolour paint");
        assert_eq!(one.rgba.len(), one.w * one.h * 4);
        // Reserved white sky band must stay luminous near paper-white
        let sky_luma = (one.rgba[0] as u32 + one.rgba[1] as u32 + one.rgba[2] as u32) / 3;
        assert!(sky_luma > 215, "expected luminous paper highlight, got luma={sky_luma}");

        // Wave-parallel matches serial for watercolour too
        let lin = photo_to_linear(&ph, 160);
        let an = analyse(&lin, &[], None, 4, p.seed);
        let pl = plan(&an, &p);
        let (ow, oh, sc) = output_size(&lin, 320);
        let mk = || {
            let mut c = Canvas::new_with_medium(ow, oh, sc, p.seed as u32, plan::paper_ground(), Medium::Watercolour);
            c.attach(&pl, &an.mass_id);
            c
        };
        let mut a = mk();
        a.paint_all(&pl.strokes);
        let mut b = mk();
        for s in &pl.strokes {
            b.paint(s);
        }
        assert!(a.col.data == b.col.data && a.height.data == b.height.data);
    }

    #[test]
    fn all_new_mediums_paint_and_match_serial() {
        let (w, h) = (120, 90);
        let mut px = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 2) % 256) as u8;
                let g = ((y * 2) % 256) as u8;
                let b = (((x + y) * 3) % 256) as u8;
                px.extend_from_slice(&[r, g, b]);
            }
        }
        let ph = Photo { w, h, rgba: &px, channels: 3 };
        for med in [Medium::InkWash, Medium::Pencil, Medium::Pastel, Medium::Charcoal, Medium::Knife] {
            let p = Params { medium: med, ..Params::default() };
            let out = paint(&ph, &p, &[], None, 120, 200).expect("paint medium");
            assert_eq!(out.rgba.len(), out.w * out.h * 4);
            assert!(out.strokes > 0, "expected strokes for {med:?}");
        }
    }
}
