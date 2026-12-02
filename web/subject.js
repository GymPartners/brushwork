// Subject finder: people/animal mask (DeepLab v3) + faces (BlazeFace, run on
// the whole image and on overlapping tiles so small faces in group shots are
// found). Shared by the dev tool (headless Chrome) and, later, the phone app.
import { FilesetResolver, FaceDetector, ImageSegmenter } from './vendor/mediapipe/vision_bundle.mjs';

const BASE = new URL('./vendor/mediapipe/', import.meta.url).href;
// Pascal VOC classes a painter treats as the subject
const SUBJECT = { 3: 1, 8: 1, 10: 0.8, 12: 1, 13: 1, 15: 1, 17: 0.8 }; // bird cat cow dog horse person sheep

let tasks = null;
function load() {
  tasks ??= build().catch((e) => { tasks = null; throw e; });
  return tasks;
}
async function build() {
  const vision = await FilesetResolver.forVisionTasks(BASE + 'wasm');
  const face = await FaceDetector.createFromOptions(vision, {
    baseOptions: { modelAssetPath: BASE + 'blaze_face_short_range.tflite', delegate: 'CPU' },
    runningMode: 'IMAGE', minDetectionConfidence: 0.55,
  });
  const seg = await ImageSegmenter.createFromOptions(vision, {
    baseOptions: { modelAssetPath: BASE + 'deeplab_v3.tflite', delegate: 'CPU' },
    runningMode: 'IMAGE', outputCategoryMask: false, outputConfidenceMasks: true,
  });
  return { face, seg };
}

function canvasOf(src, x, y, w, h, outW, outH) {
  const c = new OffscreenCanvas(outW, outH);
  c.getContext('2d').drawImage(src, x, y, w, h, 0, 0, outW, outH);
  return c;
}

function iou(a, b) {
  const x0 = Math.max(a.x, b.x), y0 = Math.max(a.y, b.y);
  const x1 = Math.min(a.x + a.w, b.x + b.w), y1 = Math.min(a.y + a.h, b.y + b.h);
  const i = Math.max(0, x1 - x0) * Math.max(0, y1 - y0);
  return i / (a.w * a.h + b.w * b.h - i);
}

/**
 * @param {ImageBitmap|HTMLImageElement} img
 * @returns {{w:number,h:number,mask:Uint8Array,faces:Array<{x,y,w,h,score}>}}
 *   mask is subject confidence 0..255 at w x h (long side <= 512);
 *   face boxes are normalised 0..1.
 */
/** Start loading the models early (while the user crops). */
export const warm = () => load();

export async function findSubject(img) {
  const { face, seg } = await load();
  const W = img.width, H = img.height;
  const k = Math.min(1, 512 / Math.max(W, H));
  const mw = Math.round(W * k), mh = Math.round(H * k);
  const small = canvasOf(img, 0, 0, W, H, mw, mh);

  // subject mask: weighted sum of subject-class confidences
  const mask = new Uint8Array(mw * mh);
  const r = seg.segment(small);
  const conf = r.confidenceMasks;
  const acc = new Float32Array(mw * mh);
  for (const [cls, wgt] of Object.entries(SUBJECT)) {
    const m = conf[+cls];
    if (!m) continue;
    const d = m.getAsFloat32Array();
    for (let i = 0; i < acc.length; i++) acc[i] += d[i] * wgt;
  }
  for (let i = 0; i < acc.length; i++) mask[i] = Math.min(255, Math.round(acc[i] * 255));
  r.close();

  // faces: whole image + 2x2 and 3x3 overlapping tiles (short-range model
  // only finds faces that fill a good part of its input)
  const found = [];
  const run = (x, y, w, h) => {
    const s = Math.min(1, 640 / Math.max(w, h));
    const c = canvasOf(img, x, y, w, h, Math.round(w * s), Math.round(h * s));
    for (const d of face.detect(c).detections) {
      const b = d.boundingBox;
      found.push({
        x: (x + b.originX / s) / W, y: (y + b.originY / s) / H,
        w: b.width / s / W, h: b.height / s / H, score: d.categories[0].score,
      });
    }
  };
  run(0, 0, W, H);
  for (const n of [2, 3]) {
    const tw = W / n * 1.5, th = H / n * 1.5;
    for (let j = 0; j < n; j++) for (let i = 0; i < n; i++) {
      const x = Math.max(0, Math.min(W - tw, (i + 0.5) * W / n - tw / 2));
      const y = Math.max(0, Math.min(H - th, (j + 0.5) * H / n - th / 2));
      run(x, y, Math.min(tw, W), Math.min(th, H));
    }
  }
  // keep confident faces, or weaker ones that sit on a person/animal
  const onSubject = (f) => {
    let s = 0, n = 0;
    for (let y = Math.floor(f.y * mh); y < Math.min(mh, Math.ceil((f.y + f.h) * mh)); y++)
      for (let x = Math.floor(f.x * mw); x < Math.min(mw, Math.ceil((f.x + f.w) * mw)); x++) { s += mask[y * mw + x]; n++; }
    return n ? s / n / 255 : 0;
  };
  found.sort((a, b) => b.score - a.score);
  const faces = [];
  for (const f of found) {
    const m = onSubject(f);
    if (!(f.score >= 0.8 || (f.score >= 0.55 && m > 0.45))) continue;
    if (!faces.some(g => iou(f, g) > 0.3)) faces.push(f);
  }
  return { w: mw, h: mh, mask, faces };
}
