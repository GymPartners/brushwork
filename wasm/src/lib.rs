//! Plain C-ABI exports for the browser (no wasm-bindgen). One painting per
//! module instance (one Web Worker). JS writes inputs into memory from
//! `bw_alloc`, calls `bw_start`, then `bw_step` + `bw_preview` per frame and
//! `bw_finish` at the end. Results are read from `bw_out_ptr/len/w/h`.
use brushwork::grid::Plane;
use brushwork::{FocusPoint, Medium, Params, Photo, Session, Subject};
use std::cell::UnsafeCell;

struct State {
    session: Option<Session>,
    out: Vec<u8>,
    out_w: usize,
    out_h: usize,
}
struct Global(UnsafeCell<State>);
// wasm32 without atomics is single-threaded
unsafe impl Sync for Global {}
static G: Global = Global(UnsafeCell::new(State { session: None, out: Vec::new(), out_w: 0, out_h: 0 }));
fn st() -> &'static mut State {
    unsafe { &mut *G.0.get() }
}

#[no_mangle]
pub extern "C" fn bw_alloc(n: usize) -> *mut u8 {
    let mut v = Vec::<u8>::with_capacity(n.max(1));
    let p = v.as_mut_ptr();
    std::mem::forget(v);
    p
}

/// # Safety
/// `p`, `n` must come from `bw_alloc`.
#[no_mangle]
pub unsafe extern "C" fn bw_free(p: *mut u8, n: usize) {
    drop(Vec::from_raw_parts(p, 0, n.max(1)));
}

/// Start a painting. Photo is RGBA bytes. Mask (optional, `mw*mh` bytes,
/// 0..255) and faces (`nf` x [x, y, w, h] normalised f32) from subject.js.
/// `fx < 0` = no tapped focus. Returns 0 on success; on error the message is
/// in the out buffer.
///
/// # Safety
/// Pointers must be valid for the given sizes.
#[no_mangle]
pub unsafe extern "C" fn bw_start(
    photo: *const u8, w: usize, h: usize,
    mask: *const u8, mw: usize, mh: usize,
    faces: *const f32, nf: usize,
    fx: f32, fy: f32,
    size: f32, detail: f32, thickness: f32, seed: u32,
    work: usize, out: usize,
    medium: u32,
) -> i32 {
    let s = st();
    s.session = None;
    let n = w.saturating_mul(h).saturating_mul(4);
    if photo.is_null() || n == 0 {
        return err(s, "empty image");
    }
    let rgba = std::slice::from_raw_parts(photo, n);
    let subject = if !mask.is_null() && mw > 0 && mh > 0 {
        let m = std::slice::from_raw_parts(mask, mw * mh);
        let mut p = Plane::new(mw, mh);
        for (d, &v) in p.data.iter_mut().zip(m) {
            *d = v as f32 / 255.0;
        }
        let fs = if faces.is_null() { &[][..] } else { std::slice::from_raw_parts(faces, nf * 4) };
        let faces = fs.chunks_exact(4).filter(|f| f.iter().all(|v| v.is_finite())).map(|f| [f[0], f[1], f[2], f[3]]).collect();
        Some(Subject { mask: p, faces })
    } else {
        None
    };
    let focus: Vec<FocusPoint> = if fx >= 0.0 && fy >= 0.0 { vec![FocusPoint { x: fx.min(1.0), y: fy.min(1.0), r: 0.25 }] } else { vec![] };
    let medium = if medium == 1 { Medium::Watercolour } else { Medium::Oil };
    let params = Params { size: size.clamp(0.3, 3.0), detail: detail.clamp(0.0, 1.0), thickness: thickness.clamp(0.0, 3.0), seed: seed as u64, medium };
    let photo = Photo { w, h, rgba, channels: 4 };
    match Session::new(&photo, &params, &focus, subject.as_ref(), work.clamp(256, 2048), out.clamp(256, 4096)) {
        Ok(sess) => {
            s.session = Some(sess);
            0
        }
        Err(e) => err(s, &e),
    }
}

fn err(s: &mut State, msg: &str) -> i32 {
    s.out = msg.as_bytes().to_vec();
    s.out_w = 0;
    s.out_h = 0;
    1
}

#[no_mangle]
pub extern "C" fn bw_total() -> usize {
    st().session.as_ref().map_or(0, |s| s.strokes.len())
}

/// Paint up to `n` more strokes; returns strokes left.
#[no_mangle]
pub extern "C" fn bw_step(n: usize) -> usize {
    st().session.as_mut().map_or(0, |s| s.step(n))
}

/// Flat preview, long side <= `long`, into the out buffer.
#[no_mangle]
pub extern "C" fn bw_preview(long: usize) {
    let s = st();
    if let Some(sess) = s.session.as_ref() {
        let (w, h, px) = sess.preview(long);
        (s.out, s.out_w, s.out_h) = (px, w, h);
    }
}

/// Final image with relief at full size, into the out buffer.
#[no_mangle]
pub extern "C" fn bw_finish() {
    let s = st();
    if let Some(sess) = s.session.as_ref() {
        let (w, h) = (sess.canvas.w, sess.canvas.h);
        s.out = sess.finish();
        (s.out_w, s.out_h) = (w, h);
    }
}

#[no_mangle]
pub extern "C" fn bw_out_ptr() -> *const u8 {
    st().out.as_ptr()
}
#[no_mangle]
pub extern "C" fn bw_out_len() -> usize {
    st().out.len()
}
#[no_mangle]
pub extern "C" fn bw_out_w() -> usize {
    st().out_w
}
#[no_mangle]
pub extern "C" fn bw_out_h() -> usize {
    st().out_h
}

/// Drop the session and buffers (frees most memory).
#[no_mangle]
pub extern "C" fn bw_reset() {
    let s = st();
    s.session = None;
    s.out = Vec::new();
    s.out_w = 0;
    s.out_h = 0;
}
