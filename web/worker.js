// Paint worker: runs the Rust engine off the main thread and streams frames.
// Messages in:  {type:'paint', id, img:{w,h,data}, subject, opts, view}
//               {type:'video', id, img, subject, opts, mode:'mp4'|'frames'}
//               {type:'cancel'}
// Messages out: {type:'planned'|'frame'|'final'|'progress'|'video'|'vframe'|'vframes'|'error', id, ...}
import { loadEngine } from './engine.js';

let engine = null;
let current = 0; // id of the job that may run; others stop at the next yield
let fast = 0;    // id of a job told to skip live frames

const ready = loadEngine().then(e => (engine = e));

// zero-delay yield so 'cancel' messages get through between batches
const chan = new MessageChannel();
const waiters = [];
chan.port1.onmessage = () => waiters.shift()?.();
const tick = () => new Promise(r => { waiters.push(r); chan.port2.postMessage(0); });

const now = () => performance.now();

self.onmessage = async (ev) => {
  const m = ev.data;
  if (m.type === 'cancel') { current = 0; return; }
  if (m.type === 'fast') { fast = m.id; return; }
  current = m.id;
  // one job owns the engine at a time: a new job waits until the old one
  // has seen that it is superseded and stopped
  chain = chain.then(() => run(m));
};
let chain = Promise.resolve();

async function run(m) {
  try {
    await ready;
    if (current !== m.id) return;
    if (m.type === 'paint') await paint(m);
    else if (m.type === 'video') await video(m);
  } catch (e) {
    if (current === m.id) post({ type: 'error', id: m.id, msg: String(e?.message || e) });
  } finally {
    engine?.reset();
  }
}

function post(msg, transfer = []) { self.postMessage(msg, transfer); }

function frame(id, type, f, extra = {}) {
  post({ type, id, w: f.w, h: f.h, data: f.data.buffer, ...extra }, [f.data.buffer]);
}

async function paint(m) {
  const { id } = m;
  const t0 = now();
  const total = engine.start(m.img, m.subject, m.opts);
  const tPlan = now() - t0;
  post({ type: 'planned', id, total, planMs: tPlan });
  frame(id, 'frame', engine.preview(m.view), { left: total, total });
  await tick();
  if (current !== id) return;
  // paint in batches of ~110 ms of compute between frames (a frame costs ~35 ms)
  let batch = Math.max(20, total / 200 | 0), left = total, prevMs = 0, frames = 0;
  const t1 = now();
  while (left > 0) {
    const a = now();
    left = engine.step(batch);
    const dt = now() - a;
    batch = Math.max(10, Math.min(4000, Math.round(batch * Math.min(2, Math.max(0.5, 110 / Math.max(dt, 1))))));
    const b = now();
    if (fast !== id) frame(id, 'frame', engine.preview(m.view), { left, total });
    else post({ type: 'left', id, left, total });
    prevMs += now() - b; frames++;
    await tick();
    if (current !== id) return;
  }
  const tPaint = now() - t1;
  const t2 = now();
  const fin = engine.finish();
  const tFin = now() - t2;
  engine.reset();
  const t3 = now();
  const blob = await encode(fin, fin.w, fin.h, 0.92);
  const k = 160 / Math.max(fin.w, fin.h);
  const thumb = await encode(fin, Math.round(fin.w * k), Math.round(fin.h * k), 0.8);
  post({ type: 'final', id, blob, thumb, w: fin.w, h: fin.h, timings: { plan: tPlan, paint: tPaint, preview: prevMs, frames, finish: tFin, jpeg: now() - t3, strokes: total } });
}

// Time-lapse: photo (0.8 s) → painting → final with relief (2.2 s hold).
// m.mode 'mp4': encode H.264 here with WebCodecs (needs a secure page).
// m.mode 'frames': post each distinct frame as a JPEG with a repeat count;
// the page plays them into a MediaRecorder (works on plain http too).
async function video(m) {
  const { id } = m;
  const fps = 30, paintSec = 7;
  const mp4 = m.mode !== 'frames';
  const lib = mp4 ? await import('./vendor/mp4-muxer/mp4-muxer.mjs') : null;
  if (current !== id) return;
  const total = engine.start(m.img, m.subject, m.opts);
  let f = engine.preview(m.opts.out);
  const W = f.w & ~1, H = f.h & ~1;
  const sink = mp4 ? await encoderSink(id, W, H, fps, lib) : jpegSink(id, W, H);
  try {
    const crop = (px, w) => {
      if (w === W && px.length === W * H * 4) return px;
      const o = new Uint8Array(W * H * 4);
      for (let y = 0; y < H; y++) o.set(px.subarray(y * w * 4, y * w * 4 + W * 4), y * W * 4);
      return o;
    };
    const put = async (px, repeat = 1) => {
      await sink.put(px, repeat);
      if (current !== id) throw new Error('cancelled');
    };
    // photo first, then a short fade into the underpainting
    const photo = crop(scaleTo(m.img, f.w, f.h), f.w);
    const under = crop(f.data, f.w);
    await put(photo, Math.round(fps * 0.8));
    for (let i = 1; i <= 8; i++) await put(mix(photo, under, i / 9));
    const per = Math.max(1, Math.ceil(total / (fps * paintSec)));
    let left = total;
    while (left > 0) {
      left = engine.step(per);
      f = engine.preview(m.opts.out);
      await put(crop(f.data, f.w));
      post({ type: 'progress', id, p: 1 - left / total });
      await tick();
    }
    const last = crop(f.data, f.w);
    const fin = engine.finish();
    engine.reset();
    const fpx = crop(scaleTo(fin, f.w, f.h), f.w);
    for (let i = 1; i <= 10; i++) await put(mix(last, fpx, i / 10));
    await put(fpx, Math.round(fps * 2.2));
    await sink.done();
  } finally {
    sink.close();
  }
}

async function encoderSink(id, W, H, fps, { Muxer, ArrayBufferTarget }) {
  // H.264 level from the frame size in macroblocks (4.0: 8192, 5.1: 36864)
  const mbs = Math.ceil(W / 16) * Math.ceil(H / 16);
  const lv = mbs <= 8192 ? ['28', '32', '33'] : mbs <= 22080 ? ['32', '33'] : ['33', '34'];
  const codecs = lv.flatMap((l) => ['avc1.6400' + l, 'avc1.4d00' + l, 'avc1.4200' + l]);
  let config = null;
  for (const codec of codecs) {
    const c = { codec, width: W, height: H, bitrate: 14e6, framerate: fps, avc: { format: 'avc' } };
    if ((await VideoEncoder.isConfigSupported(c)).supported) { config = c; break; }
  }
  if (!config) throw new Error('This phone cannot make H.264 video');
  const target = new ArrayBufferTarget();
  const muxer = new Muxer({ target, video: { codec: 'avc', width: W, height: H, frameRate: fps }, fastStart: 'in-memory' });
  let encErr = null, n = 0;
  const enc = new VideoEncoder({ output: (chunk, meta) => muxer.addVideoChunk(chunk, meta), error: e => (encErr = e) });
  enc.configure(config);
  return {
    async put(px, repeat) {
      for (let r = 0; r < repeat; r++) {
        const vf = new VideoFrame(px, { format: 'RGBA', codedWidth: W, codedHeight: H, timestamp: Math.round(n * 1e6 / fps), duration: Math.round(1e6 / fps) });
        enc.encode(vf, { keyFrame: n % (fps * 2) === 0 });
        vf.close();
        n++;
        while (enc.encodeQueueSize > 4) await tick();
        if (encErr) throw encErr;
        if (current !== id) return;
      }
    },
    async done() {
      await enc.flush();
      if (encErr) throw encErr;
      muxer.finalize();
      const buf = target.buffer;
      post({ type: 'video', id, data: buf, w: W, h: H }, [buf]);
    },
    close() { if (enc.state !== 'closed') enc.close(); },
  };
}

function jpegSink(id, W, H) {
  const c = new OffscreenCanvas(W, H);
  const g = c.getContext('2d');
  let count = 0;
  return {
    async put(px, repeat) {
      g.putImageData(new ImageData(new Uint8ClampedArray(px.buffer, px.byteOffset, W * H * 4), W, H), 0, 0);
      const blob = await c.convertToBlob({ type: 'image/jpeg', quality: 0.88 });
      count += repeat;
      post({ type: 'vframe', id, blob, repeat });
    },
    async done() { post({ type: 'vframes', id, w: W, h: H, count }); },
    close() {},
  };
}

async function encode(img, w, h, quality) {
  const src = new OffscreenCanvas(img.w, img.h);
  src.getContext('2d').putImageData(new ImageData(new Uint8ClampedArray(img.data.buffer, img.data.byteOffset, img.w * img.h * 4), img.w, img.h), 0, 0);
  let c = src;
  if (w !== img.w || h !== img.h) {
    c = new OffscreenCanvas(w, h);
    const g = c.getContext('2d');
    g.imageSmoothingQuality = 'high';
    g.drawImage(src, 0, 0, w, h);
  }
  return c.convertToBlob({ type: 'image/jpeg', quality });
}

function mix(a, b, t) {
  const o = new Uint8Array(a.length);
  for (let i = 0; i < a.length; i++) o[i] = a[i] + (b[i] - a[i]) * t;
  return o;
}

// Resize RGBA {w,h,data} to w x h (area average; sizes here are close).
function scaleTo(img, w, h) {
  const src = new OffscreenCanvas(img.w, img.h);
  src.getContext('2d').putImageData(new ImageData(new Uint8ClampedArray(img.data.buffer ?? img.data, img.data.byteOffset ?? 0, img.w * img.h * 4), img.w, img.h), 0, 0);
  const dst = new OffscreenCanvas(w, h);
  const g = dst.getContext('2d');
  g.imageSmoothingQuality = 'high';
  g.drawImage(src, 0, 0, w, h);
  return new Uint8Array(g.getImageData(0, 0, w, h).data.buffer);
}
