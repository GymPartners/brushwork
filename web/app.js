// Brushwork phone app: pick → crop → live paint → save.
const $ = (id) => document.getElementById(id);
const body = document.body;

const SRC_LONG = 1600;   // engine plans at 1200 px; more source detail is unused
const OUT_LONG = 2400;   // saved painting
const VIDEO_LONG = 1920; // time-lapse
const MAX_VERSIONS = 6;

const S = {
  photo: null,          // ImageBitmap, long side <= 3000
  aspect: 0,            // 0 = original
  box: null,            // crop in photo px {x,y,w,h}
  focus: null,          // tapped point in photo px {x,y}
  src: null,            // {w,h,data} cropped source for the engine
  srcBlob: null, srcUrl: null,
  subject: null,
  settings: { size: 1, detail: 0.5, thickness: 1, medium: 'oil' },
  focusN: null,         // focus normalised to the crop
  versions: [],         // {seed, settings, blob, thumb, url, thumbUrl, w, h}
  cur: -1,
  job: 0,
  painting: false,
};

// ---------- small helpers ----------
let toastT = 0;
function toast(msg, ms = 2600, action = null) {
  const t = $('toast');
  t.textContent = msg; t.hidden = false;
  if (action) {
    const b = document.createElement('button');
    b.className = 'btn primary small';
    b.textContent = action.label;
    b.onclick = () => { t.hidden = true; action.fn(); };
    t.append(b);
  }
  clearTimeout(toastT);
  toastT = setTimeout(() => (t.hidden = true), action ? Math.max(ms, 8000) : ms);
}
const status = () => {};
const newSeed = () => (crypto.getRandomValues(new Uint32Array(1))[0] % 2147483647) + 1;

let lock = null, wantLock = false;
async function wake(on) {
  wantLock = on;
  try {
    if (on && !lock && navigator.wakeLock) {
      const l = await navigator.wakeLock.request('screen');
      l.addEventListener('release', () => { if (lock === l) lock = null; });
      if (wantLock && !lock) lock = l; else l.release();
    }
    if (!on && lock) { const l = lock; lock = null; await l.release(); }
  } catch { lock = null; }
}
// the system drops the lock when the app is hidden; take it again on return
document.addEventListener('visibilitychange', () => { if (document.visibilityState === 'visible' && wantLock) wake(true); });

function report(d) {
  fetch('report?d=' + encodeURIComponent(JSON.stringify(d)), { cache: 'no-store' }).catch(() => {});
}

// ---------- storage (IndexedDB) ----------
const db = new Promise((res, rej) => {
  const r = indexedDB.open('brushwork', 1);
  r.onupgradeneeded = () => r.result.createObjectStore('kv');
  r.onsuccess = () => res(r.result);
  r.onerror = () => rej(r.error);
});
async function idb(mode, fn) {
  const d = await db;
  return new Promise((res, rej) => {
    const tx = d.transaction('kv', mode);
    const q = fn(tx.objectStore('kv'));
    tx.oncomplete = () => res(q?.result);
    tx.onerror = tx.onabort = () => rej(tx.error || new Error('aborted'));
  });
}
const kvGet = (k) => idb('readonly', (s) => s.get(k));
const kvSet = (k, v) => idb('readwrite', (s) => s.put(v, k));

async function persist() {
  navigator.storage?.persist?.().catch(() => {});
  try {
    await kvSet('last', {
      srcBlob: S.srcBlob, subject: S.subject, focusN: S.focusN,
      settings: S.settings, cur: S.cur,
      versions: S.versions.map(({ seed, settings, blob, thumb, w, h }) => ({ seed, settings, blob, thumb, w, h })),
    });
  } catch (e) { console.warn('save failed', e); }
}

// ---------- screens ----------
function show(screen) {
  body.dataset.screen = screen;
  for (const id of ['home', 'crop', 'paint']) $(id).hidden = id !== screen;
  $('back').hidden = screen === 'home';
  $('plus').hidden = screen !== 'paint';
  $('title').textContent = screen === 'crop' ? 'Crop' : '';
  closeSheets();
  if (screen !== 'home') guard();
  requestAnimationFrame(layout);
}

function layout() {
  if (body.dataset.screen === 'crop' && S.photo) layoutCrop();
  if (body.dataset.screen === 'paint') layoutFrame();
}
addEventListener('resize', layout);

// fit w x h into an element's content box
function fitIn(el, w, h, padX = 0, padY = 0) {
  const r = el.getBoundingClientRect();
  const cs = getComputedStyle(el);
  const aw = r.width - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight) - padX;
  const ah = r.height - parseFloat(cs.paddingTop) - parseFloat(cs.paddingBottom) - padY;
  const k = Math.min(aw / w, ah / h);
  return [Math.max(1, Math.floor(w * k)), Math.max(1, Math.floor(h * k))];
}

$('back').onclick = () => {
  if (body.dataset.screen === 'paint') {
    cancel();
    if (S.photo) show('crop'); else goHome();
  } else goHome();
  refreshHome();
};
function goHome() {
  show('home');
  // drop the guard entry so one Android back press leaves the app
  if (guarded) { guarded = false; skipPop = true; history.back(); }
}

// ---------- home ----------
async function refreshHome() {
  const last = await kvGet('last').catch(() => null);
  const v = last?.versions?.[last.cur ?? 0];
  $('lastCard').hidden = !v;
  if (v) {
    const u = $('lastImg').src;
    if (u.startsWith('blob:')) URL.revokeObjectURL(u);
    $('lastImg').src = URL.createObjectURL(v.thumb);
  }
}

$('lastCard').onclick = async () => {
  const last = await kvGet('last').catch(() => null);
  if (!last?.versions?.length) { toast('The last painting is gone.'); refreshHome(); return; }
  resetVersions();
  S.photo = null;
  S.srcBlob = last.srcBlob;
  setSrcUrl();
  S.src = null; // decoded on demand
  S.subject = last.subject;
  S.focusN = last.focusN;
  S.settings = { ...S.settings, ...last.settings };
  S.versions = last.versions.map((v) => ({ ...v, url: URL.createObjectURL(v.blob), thumbUrl: URL.createObjectURL(v.thumb) }));
  syncSliders();
  show('paint');
  showVersion(Math.min(last.cur ?? 0, S.versions.length - 1));
};

for (const id of ['pick', 'snap', 'pick2']) {
  $(id).onchange = async (e) => {
    const f = e.target.files?.[0];
    e.target.value = '';
    if (f) await openFile(f);
  };
}

async function openFile(file) {
  cancel();
  status('Opening');
  try {
    const url = URL.createObjectURL(file);
    const im = new Image();
    im.src = url;
    await im.decode();
    const W = im.naturalWidth, H = im.naturalHeight;
    const k = Math.min(1, 3000 / Math.max(W, H));
    S.photo?.close?.();
    S.photo = await createImageBitmap(im, { resizeWidth: Math.round(W * k), resizeHeight: Math.round(H * k), resizeQuality: 'high' });
    URL.revokeObjectURL(url);
  } catch (e) {
    status('');
    toast('This photo cannot be opened. Try a JPEG.');
    return;
  }
  status('');
  S.focus = null;
  setAspect(0);
  show('crop');
  import('./subject.js').then((m) => m.warm()).catch(() => {});
}

// ---------- crop ----------
const cc = $('cropCanvas');
let view = { k: 1 }; // css px per photo px

function setAspect(a) {
  S.aspect = a;
  for (const b of $('aspects').children) b.setAttribute('aria-checked', String(+b.dataset.a === a));
  const { width: W, height: H } = S.photo;
  const r = a || W / H;
  let w = W, h = W / r;
  if (h > H) { h = H; w = H * r; }
  S.box = { x: (W - w) / 2, y: (H - h) / 2, w, h };
  drawBox();
}
$('aspects').onclick = (e) => {
  const b = e.target.closest('button');
  if (b) setAspect(+b.dataset.a);
};

function layoutCrop() {
  const { width: W, height: H } = S.photo;
  const k = Math.min(1, 1400 / Math.max(W, H));
  const cw = Math.round(W * k), ch = Math.round(H * k);
  if (cc.width !== cw || cc.height !== ch || cc.dataset.src !== String(W * 7 + H)) {
    cc.width = cw; cc.height = ch; cc.dataset.src = String(W * 7 + H);
    const g = cc.getContext('2d');
    g.imageSmoothingQuality = 'high';
    g.drawImage(S.photo, 0, 0, cw, ch);
  }
  const [dw, dh] = fitIn($('crop'), W, H);
  cc.style.width = dw + 'px'; cc.style.height = dh + 'px';
  view.k = dw / W;
  drawBox();
}

function drawBox() {
  if (!S.box) return;
  const { x, y, w, h } = S.box, k = view.k;
  Object.assign($('cropBox').style, { left: x * k + 'px', top: y * k + 'px', width: w * k + 'px', height: h * k + 'px' });
  const fr = $('focusRing');
  fr.hidden = !S.focus;
  if (S.focus) Object.assign(fr.style, { left: S.focus.x * k + 'px', top: S.focus.y * k + 'px' });
}

function clampBox(b) {
  const { width: W, height: H } = S.photo;
  const r = b.w / b.h;
  if (b.w > W) { b.w = W; b.h = W / r; }
  if (b.h > H) { b.h = H; b.w = H * r; }
  const minS = Math.min(W, H) * 0.15;
  if (Math.min(b.w, b.h) < minS) { const s = minS / Math.min(b.w, b.h); b.w *= s; b.h *= s; }
  b.x = Math.max(0, Math.min(W - b.w, b.x));
  b.y = Math.max(0, Math.min(H - b.h, b.y));
  return b;
}

{
  const pts = new Map();
  let start = null, moved = false;
  const area = $('cropArea');
  const pos = (e) => { const r = cc.getBoundingClientRect(); return { x: (e.clientX - r.left) / view.k, y: (e.clientY - r.top) / view.k }; };
  const snapshot = () => {
    const p = [...pts.values()];
    const c = p.length > 1 ? { x: (p[0].x + p[1].x) / 2, y: (p[0].y + p[1].y) / 2 } : p[0];
    const d = p.length > 1 ? Math.hypot(p[0].x - p[1].x, p[0].y - p[1].y) : 0;
    return { c, d, box: { ...S.box } };
  };
  area.addEventListener('pointerdown', (e) => {
    area.setPointerCapture(e.pointerId);
    pts.set(e.pointerId, pos(e));
    start = snapshot();
    if (pts.size === 1) moved = false;
  });
  area.addEventListener('pointermove', (e) => {
    if (!pts.has(e.pointerId)) return;
    pts.set(e.pointerId, pos(e));
    const now = snapshot();
    if (Math.hypot(now.c.x - start.c.x, now.c.y - start.c.y) * view.k > 6 || pts.size > 1) moved = true;
    if (!moved) return;
    const b = { ...start.box };
    if (pts.size > 1 && start.d > 0) {
      const s = start.d / now.d;
      const cx = b.x + b.w / 2, cy = b.y + b.h / 2;
      b.w *= s; b.h *= s; b.x = cx - b.w / 2; b.y = cy - b.h / 2;
    }
    b.x += now.c.x - start.c.x; b.y += now.c.y - start.c.y;
    S.box = clampBox(b);
    drawBox();
  });
  const up = (e) => {
    if (!pts.has(e.pointerId)) return;
    const p = pts.get(e.pointerId);
    pts.delete(e.pointerId);
    if (!moved && pts.size === 0 && e.type === 'pointerup') {
      const b = S.box;
      const inside = p.x >= b.x && p.x <= b.x + b.w && p.y >= b.y && p.y <= b.y + b.h;
      S.focus = inside && !(S.focus && Math.hypot(S.focus.x - p.x, S.focus.y - p.y) * view.k < 24) ? p : null;
      drawBox();
    }
    start = pts.size ? snapshot() : null;
  };
  area.addEventListener('pointerup', up);
  area.addEventListener('pointercancel', up);
}

$('go').onclick = async () => {
  if (!S.photo || S.painting) return;
  S.painting = true;
  const tok = ++S.job;
  const { x, y, w, h } = S.box;
  const k = Math.min(1, SRC_LONG / Math.max(w, h));
  const sw = Math.max(2, Math.round(w * k) & ~1), sh = Math.max(2, Math.round(h * k) & ~1);
  const c = new OffscreenCanvas(sw, sh);
  const g = c.getContext('2d');
  g.imageSmoothingQuality = 'high';
  g.drawImage(S.photo, x, y, w, h, 0, 0, sw, sh);
  S.src = { w: sw, h: sh, data: g.getImageData(0, 0, sw, sh).data };
  S.srcBlob = await c.convertToBlob({ type: 'image/jpeg', quality: 0.9 });
  if (tok !== S.job) return;
  setSrcUrl();
  const f = S.focus;
  S.focusN = f && f.x >= x && f.x <= x + w && f.y >= y && f.y <= y + h ? { x: (f.x - x) / w, y: (f.y - y) / h } : null;
  resetVersions();
  show('paint');
  // live canvas starts as the photo
  const lc = $('live');
  lc.width = sw; lc.height = sh;
  lc.getContext('2d').putImageData(new ImageData(S.src.data, sw, sh), 0, 0);
  lc.style.visibility = ''; $('final').hidden = true;
  layoutFrame();
  setPainting(true, 'Finding the subject');
  studying(true);
  progress(0); creep(4);
  S.subject = null;
  try {
    const { findSubject } = await import('./subject.js');
    const t0 = performance.now();
    S.subject = await findSubject(c);
    S.subjectMs = performance.now() - t0;
  } catch (e) { console.warn('subject finder failed', e); }
  if (tok !== S.job || body.dataset.screen !== 'paint') return;
  paint(newSeed());
};

function setSrcUrl() {
  if (S.srcUrl) URL.revokeObjectURL(S.srcUrl);
  S.srcUrl = URL.createObjectURL(S.srcBlob);
  $('photo').src = S.srcUrl;
}

// ---------- painting ----------
const worker = new Worker(new URL('./worker.js', import.meta.url), { type: 'module' });
const jobs = new Map();
worker.onmessage = (e) => jobs.get(e.data.id)?.(e.data);
worker.onerror = (e) => { console.error(e); setPainting(false); studying(false); toast('The painter stopped.', 8000, { label: 'Reload', fn: () => location.reload() }); };

function cancel() {
  if (!S.painting) return;
  S.painting = false;
  worker.postMessage({ type: 'cancel' });
  jobs.delete(S.job);
  S.job++;
  setPainting(false);
  studying(false);
}

function setPainting(on, text) {
  S.painting = on;
  body.classList.toggle('painting', on);
  body.classList.toggle('done', !on);
  if (text) $('busyText').textContent = text;
  $('skip').hidden = text !== 'Painting';
  wake(on);
  if (!on) $('pct').textContent = '';
}

async function ensureSrc() {
  if (S.src) return;
  const bm = await createImageBitmap(S.srcBlob);
  const c = new OffscreenCanvas(bm.width, bm.height);
  c.getContext('2d').drawImage(bm, 0, 0);
  S.src = { w: bm.width, h: bm.height, data: c.getContext('2d').getImageData(0, 0, bm.width, bm.height).data };
}

function engineOpts(seed, settings, out) {
  return {
    size: settings.size, detail: settings.detail, thickness: settings.thickness,
    medium: settings.medium || 'oil', seed,
    work: 1200, out, fx: S.focusN?.x ?? -1, fy: S.focusN?.y ?? -1,
  };
}

async function paint(seed, settings = { ...S.settings }) {
  await ensureSrc();
  const id = ++S.job;
  const t0 = performance.now();
  setPainting(true, 'Planning strokes');
  showPhoto(false);
  $('coach').hidden = true;
  studying(true);
  const lc = $('live');
  const fin = $('final');
  // keep showing the last image until the first frame arrives
  const r = $('frame').getBoundingClientRect();
  const viewLong = Math.min(1600, Math.round(Math.max(r.width, r.height) * devicePixelRatio));
  let ctx = null;
  jobs.set(id, (m) => {
    if (id !== S.job) return;
    if (m.type === 'planned') {
      $('busyText').textContent = 'Painting';
      $('skip').hidden = false;
      studying(false);
    } else if (m.type === 'frame') {
      if (lc.width !== m.w || lc.height !== m.h || !ctx) {
        lc.width = m.w; lc.height = m.h; ctx = lc.getContext('2d');
      }
      ctx.putImageData(new ImageData(new Uint8ClampedArray(m.data), m.w, m.h), 0, 0);
      if (!fin.hidden) { lc.style.visibility = ''; fin.hidden = true; layoutFrame(); }
      progress(1 - m.left / m.total);
    } else if (m.type === 'left') {
      progress(1 - m.left / m.total);
    } else if (m.type === 'final') {
      jobs.delete(id);
      const v = { seed, settings, blob: m.blob, thumb: m.thumb, w: m.w, h: m.h, url: URL.createObjectURL(m.blob), thumbUrl: URL.createObjectURL(m.thumb) };
      S.versions.push(v);
      while (S.versions.length > MAX_VERSIONS) dropVersion(0);
      setPainting(false);
      showVersion(S.versions.length - 1, true);
      navigator.vibrate?.(15);
      persist();
      const tm = m.timings;
      report({ ev: 'paint', w: m.w, h: m.h, wall: Math.round(performance.now() - t0), subject: Math.round(S.subjectMs || 0), plan: Math.round(tm.plan), paint: Math.round(tm.paint), preview: Math.round(tm.preview), frames: tm.frames, finish: Math.round(tm.finish), jpeg: Math.round(tm.jpeg), strokes: tm.strokes, cores: navigator.hardwareConcurrency, ua: navigator.userAgent.replace(/^Mozilla\/5.0 /, '').slice(0, 90) });
    } else if (m.type === 'error') {
      jobs.delete(id);
      setPainting(false);
      studying(false);
      console.error(m.msg);
      toast('Painting failed.', 8000, { label: 'Try again', fn: () => paint(seed, settings) });
    }
  });
  progress(0); creep(8);
  worker.postMessage({ type: 'paint', id, img: S.src, subject: S.subject, opts: engineOpts(seed, settings, OUT_LONG), view: viewLong });
}

function progress(p) {
  const f = $('barFill');
  f.classList.remove('creep');
  f.style.width = (p * 100).toFixed(1) + '%';
  $('pct').textContent = S.painting && p > 0 ? Math.round(p * 100) + '%' : '';
}
// slow crawl while the engine plans (no progress events then)
function creep(to) {
  const f = $('barFill');
  f.classList.add('creep');
  requestAnimationFrame(() => (f.style.width = to + '%'));
}
const studying = (on) => $('frame').classList.toggle('studying', on);

$('skip').onclick = () => {
  worker.postMessage({ type: 'fast', id: S.job });
  $('busyText').textContent = 'Finishing';
  $('skip').hidden = true;
};

function layoutFrame() {
  const lc = $('live'), fin = $('final');
  const el = !fin.hidden ? fin : lc;
  const w = !fin.hidden ? (S.versions[S.cur]?.w || lc.width) : lc.width;
  const h = !fin.hidden ? (S.versions[S.cur]?.h || lc.height) : lc.height;
  if (!w || !h) return;
  const [dw, dh] = fitIn($('paint'), w, h, 0, 14);
  for (const e of [lc, fin]) { e.style.width = dw + 'px'; e.style.height = dh + 'px'; }
  void el;
}

function showVersion(i, fresh = false) {
  S.cur = i;
  const v = S.versions[i];
  if (!v) return;
  const fin = $('final');
  fin.onload = () => {
    const wasHidden = fin.hidden;
    if (wasHidden && fresh) fin.classList.add('in');
    fin.hidden = false;
    layoutFrame();
    requestAnimationFrame(() => requestAnimationFrame(() => fin.classList.remove('in')));
    setTimeout(() => { if (!fin.hidden) $('live').style.visibility = 'hidden'; }, wasHidden && fresh ? 400 : 0);
    if (fresh && !localStorage.coached) {
      localStorage.coached = 1;
      $('coach').hidden = false;
      setTimeout(() => ($('coach').hidden = true), 5000);
    }
  };
  fin.src = v.url;
  syncSliders(v.settings);
  renderVersions();
  $('picInfo').textContent = `${v.w} × ${v.h} JPEG`;
  $('vidInfo').textContent = v.video ? 'Ready to share' : '10 seconds, made on this phone';
}

function dropVersion(i) {
  const [v] = S.versions.splice(i, 1);
  URL.revokeObjectURL(v.url); URL.revokeObjectURL(v.thumbUrl);
  if (S.cur >= i) S.cur--;
}
function resetVersions() {
  while (S.versions.length) dropVersion(0);
  S.cur = -1;
  renderVersions();
}

function renderVersions() {
  const box = $('versions');
  box.textContent = '';
  S.versions.forEach((v, i) => {
    const b = document.createElement('button');
    b.setAttribute('aria-label', `Version ${i + 1}`);
    b.setAttribute('aria-current', String(i === S.cur));
    const im = document.createElement('img');
    im.src = v.thumbUrl; im.alt = '';
    b.append(im);
    b.onclick = () => { if (!S.painting) { showVersion(i); persist(); } };
    box.append(b);
  });
}

// compare: button toggles; holding the painting shows the photo
function showPhoto(on) {
  $('photo').hidden = !on;
  $('photoTag').hidden = !on;
  $('cmp').setAttribute('aria-pressed', String(on));
}
$('cmp').onclick = () => { if (!S.painting) showPhoto($('photo').hidden); };
{
  const fr = $('frame');
  let t = 0, held = false, down = null;
  fr.addEventListener('contextmenu', (e) => e.preventDefault());
  fr.addEventListener('pointerdown', (e) => {
    if (S.painting || $('final').hidden) return;
    down = { x: e.clientX, y: e.clientY }; held = false;
    $('coach').hidden = true;
    t = setTimeout(() => { held = true; showPhoto(true); }, 220);
  });
  const end = (e) => {
    clearTimeout(t);
    if (!down) return;
    const tap = !held && e.type === 'pointerup' && Math.hypot(e.clientX - down.x, e.clientY - down.y) < 10;
    down = null;
    if (held) showPhoto(false);
    else if (tap && $('photo').hidden) openViewer();
    else if (tap) showPhoto(false);
  };
  fr.addEventListener('pointerup', end);
  fr.addEventListener('pointercancel', end);
  fr.addEventListener('pointerleave', end);
}

$('again').onclick = () => { if (!S.painting) paint(newSeed()); };

// ---------- adjust ----------
const MEDIUMS = {
  oil: ['Paint thickness', 'Thin', 'Thick'],
  watercolour: ['Wash & grain', 'Light', 'Rich'],
  inkwash: ['Wash & grain', 'Light', 'Rich'],
  pencil: ['Shading & tooth', 'Light', 'Heavy'],
  pastel: ['Chalk & tooth', 'Soft', 'Bold'],
  charcoal: ['Chalk & tooth', 'Soft', 'Bold'],
  knife: ['Paint thickness', 'Thin', 'Thick'],
};
const sliders = { size: $('size'), detail: $('detail'), thickness: $('thick') };
let adjMediumVal = 'oil';
function setMediumUI(m) {
  const med = Object.hasOwn(MEDIUMS, m) ? m : 'oil';
  adjMediumVal = med;
  for (const boxId of ['cropMedium', 'adjMedium']) {
    const box = $(boxId);
    if (!box) continue;
    for (const b of box.querySelectorAll('button')) {
      const on = b.dataset.m === med;
      b.setAttribute('aria-checked', String(on));
      if (on) b.scrollIntoView?.({ inline: 'nearest', block: 'nearest' });
    }
  }
  const [lbl, lo, hi] = MEDIUMS[med];
  $('thickLabel').textContent = lbl;
  $('thickLo').textContent = lo;
  $('thickHi').textContent = hi;
}
$('cropMedium').onclick = (e) => {
  const b = e.target.closest('button');
  if (!b) return;
  S.settings.medium = b.dataset.m;
  setMediumUI(b.dataset.m);
};
$('adjMedium').onclick = (e) => {
  const b = e.target.closest('button');
  if (!b) return;
  setMediumUI(b.dataset.m);
};
function syncSliders(st = S.settings) {
  for (const k in sliders) { sliders[k].value = st[k]; paintSlider(k); }
  setMediumUI(st.medium || 'oil');
}
function paintSlider(k) {
  const s = sliders[k];
  const p = (s.value - s.min) / (s.max - s.min) * 100;
  s.style.setProperty('--p', p + '%');
}
for (const k in sliders) sliders[k].oninput = () => paintSlider(k);
$('adj').onclick = () => { if (!S.painting) { syncSliders(S.versions[S.cur]?.settings || S.settings); openSheet('adjust'); } };
$('reset').onclick = () => syncSliders({ size: 1, detail: 0.5, thickness: 1, medium: adjMediumVal });
$('adjDone').onclick = () => {
  const st = { size: +sliders.size.value, detail: +sliders.detail.value, thickness: +sliders.thickness.value, medium: adjMediumVal };
  S.settings = st;
  closeSheets();
  const seed = S.versions[S.cur]?.seed ?? newSeed();
  paint(seed, st);
};

function openSheet(id) {
  closeSheets();
  $(id).hidden = false;
  if (id === 'adjust') $('adj').setAttribute('aria-expanded', 'true');
}
function closeSheets() {
  for (const id of ['adjust', 'saveSheet', 'videoSheet']) $(id).hidden = true;
  const vd = $('vid'); vd.pause(); vd.removeAttribute('src'); vd.load();
  $('adj').setAttribute('aria-expanded', 'false');
}
for (const id of ['adjust', 'saveSheet', 'videoSheet']) $(id).addEventListener('click', (e) => { if (e.target.id === id) closeSheets(); });

// ---------- save ----------
$('save').onclick = () => { if (!S.painting && S.versions[S.cur]) openSheet('saveSheet'); };

async function share(file) {
  if (navigator.canShare?.({ files: [file] })) {
    try { await navigator.share({ files: [file], title: 'Brushwork' }); return; } catch (e) { if (e.name === 'AbortError') return; }
  }
  download(file);
}
function download(file) {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(file); a.download = file.name;
  document.body.append(a); a.click(); a.remove();
  setTimeout(() => URL.revokeObjectURL(a.href), 30000);
  toast('Saved to Downloads');
}

$('savePic').onclick = () => {
  const v = S.versions[S.cur];
  closeSheets();
  const med = Object.hasOwn(MEDIUMS, v.settings?.medium) ? v.settings.medium : 'oil';
  share(new File([v.blob], `brushwork-${med}-${v.seed}.jpg`, { type: 'image/jpeg' }));
};


// Video: WebCodecs makes the MP4 in the worker when the page is secure.
// On plain http the worker sends JPEG frames and the page records them in
// real time with MediaRecorder (about 11 s).
const recType = () => typeof MediaRecorder !== 'undefined' &&
  ['video/mp4;codecs=avc1.640028', 'video/mp4;codecs=avc1', 'video/mp4', 'video/webm;codecs=vp9', 'video/webm;codecs=vp8', 'video/webm']
    .find((t) => MediaRecorder.isTypeSupported(t));

$('saveVid').onclick = async () => {
  const v = S.versions[S.cur];
  closeSheets();
  if (v.video) { offerShare(v.video); return; }
  const mp4 = 'VideoEncoder' in self;
  const rec = mp4 ? null : recType();
  if (!mp4 && !rec) { toast('This browser cannot make video.'); return; }
  await ensureSrc();
  const id = ++S.job;
  const t0 = performance.now();
  setPainting(true, 'Making the video');
  progress(0);
  const frames = [];
  const fail = (e) => {
    if (id !== S.job) return;
    jobs.delete(id);
    setPainting(false);
    console.error(e);
    toast(e?.message === 'hidden' ? 'Keep the app open while the video records.' : 'The video failed.', 8000, { label: 'Try again', fn: () => $('saveVid').click() });
  };
  const ready = (blob, ext, w, h) => {
    jobs.delete(id);
    setPainting(false);
    const med = Object.hasOwn(MEDIUMS, v.settings?.medium) ? v.settings.medium : 'oil';
    const file = new File([blob], `brushwork-${med}-${v.seed}.${ext}`, { type: blob.type });
    v.video = file;
    $('vidInfo').textContent = 'Ready to share';
    report({ ev: 'video', how: mp4 ? 'webcodecs' : rec, w, h, ms: Math.round(performance.now() - t0), mb: +(blob.size / 1e6).toFixed(1) });
    offerShare(file);
  };
  jobs.set(id, (m) => {
    if (id !== S.job) return;
    if (m.type === 'progress') progress(mp4 ? m.p : m.p * 0.6);
    else if (m.type === 'video') ready(new Blob([m.data], { type: 'video/mp4' }), 'mp4', m.w, m.h);
    else if (m.type === 'vframe') frames.push(m);
    else if (m.type === 'vframes') {
      $('busyText').textContent = 'Recording the video';
      record(frames, m.w, m.h, rec, id, (p) => progress(0.6 + p * 0.4))
        .then((blob) => { if (id === S.job) ready(blob, rec.startsWith('video/mp4') ? 'mp4' : 'webm', m.w, m.h); })
        .catch(fail);
    } else if (m.type === 'error') fail(m.msg);
  });
  worker.postMessage({ type: 'video', id, mode: mp4 ? 'mp4' : 'frames', img: S.src, subject: S.subject, opts: engineOpts(v.seed, v.settings, VIDEO_LONG) });
};

// Play the frames onto a canvas at 30 fps and record its stream.
async function record(frames, w, h, type, id, onProgress) {
  const fps = 30, total = frames.reduce((a, f) => a + f.repeat, 0);
  const c = document.createElement('canvas');
  c.width = w; c.height = h;
  const g = c.getContext('2d');
  const stream = c.captureStream(0);
  const track = stream.getVideoTracks()[0];
  const mr = new MediaRecorder(stream, { mimeType: type, videoBitsPerSecond: 14e6 });
  const chunks = [];
  mr.ondataavailable = (e) => e.data.size && chunks.push(e.data);
  const stopped = new Promise((r) => (mr.onstop = r));
  // decode a few frames ahead so drawing never waits
  const bm = [];
  const decode = (i) => (bm[i] ??= i < frames.length ? createImageBitmap(frames[i].blob) : null);
  for (let i = 0; i < 6; i++) decode(i);
  const wait = (t) => new Promise((r) => setTimeout(r, Math.max(0, t - performance.now())));
  let err = null;
  try {
    g.drawImage(await decode(0), 0, 0);
    track.requestFrame();
    mr.start();
    const t0 = performance.now();
    let n = 0;
    for (let i = 0; i < frames.length; i++) {
      const img = await decode(i);
      decode(i + 6);
      for (let r = 0; r < frames[i].repeat; r++, n++) {
        await wait(t0 + n * 1000 / fps);
        if (id !== S.job) throw new Error('cancelled');
        if (document.hidden) throw new Error('hidden');
        g.drawImage(img, 0, 0); // redraw each tick: an unchanged canvas sends no frame
        track.requestFrame();
      }
      img.close();
      bm[i] = null;
      frames[i].blob = null;
      onProgress(n / total);
    }
    await wait(t0 + n * 1000 / fps);
  } catch (e) { err = e; }
  if (mr.state !== 'inactive') mr.stop();
  await stopped;
  track.stop();
  for (const p of bm) p?.then((b) => b?.close());
  if (err) throw err;
  return new Blob(chunks, { type: type.split(';')[0] });
}

// sharing needs a fresh tap, so show the video with Share / Save buttons
function offerShare(file) {
  openSheet('videoSheet');
  const vd = $('vid');
  if (vd.dataset.url) URL.revokeObjectURL(vd.dataset.url);
  vd.dataset.url = URL.createObjectURL(file);
  vd.src = vd.dataset.url;
  vd.play().catch(() => {});
  $('vidShare').onclick = () => share(file);
  $('vidSave').onclick = () => download(file);
}

// ---------- full-size viewer ----------
function openViewer() {
  const v = S.versions[S.cur];
  const vw = $('viewer'), im = $('viewImg');
  im.src = v.url;
  im.width = v.w; im.height = v.h;
  vw.hidden = false;
  const W = innerWidth, H = innerHeight;
  const fit = Math.min(W / v.w, H / v.h);
  const one = 1 / devicePixelRatio;
  const max = Math.max(fit * 1.01, one * 2);
  let s = fit, tx = (W - v.w * s) / 2, ty = (H - v.h * s) / 2;
  const apply = () => {
    // keep the image on screen
    const iw = v.w * s, ih = v.h * s;
    tx = iw <= W ? (W - iw) / 2 : Math.min(0, Math.max(W - iw, tx));
    ty = ih <= H ? (H - ih) / 2 : Math.min(0, Math.max(H - ih, ty));
    im.style.transform = `translate(${tx}px,${ty}px) scale(${s})`;
  };
  const zoomAt = (cx, cy, ns) => {
    ns = Math.min(max, Math.max(fit, ns));
    tx = cx - (cx - tx) * ns / s; ty = cy - (cy - ty) * ns / s; s = ns;
    apply();
  };
  apply();
  const pts = new Map();
  let last = null, lastTap = 0;
  const snap = () => {
    const p = [...pts.values()];
    return p.length > 1 ? { x: (p[0].x + p[1].x) / 2, y: (p[0].y + p[1].y) / 2, d: Math.hypot(p[0].x - p[1].x, p[0].y - p[1].y) } : { ...p[0], d: 0 };
  };
  vw.onpointerdown = (e) => {
    if (e.target.closest('.close')) return;
    vw.setPointerCapture(e.pointerId);
    pts.set(e.pointerId, { x: e.clientX, y: e.clientY });
    last = snap();
    vw.querySelector('.vhint').style.opacity = 0;
    if (pts.size === 1) {
      const t = performance.now();
      if (t - lastTap < 300) { zoomAt(e.clientX, e.clientY, s < one * 0.95 ? one : fit); lastTap = 0; } else lastTap = t;
    }
  };
  let pull = null;
  vw.onpointermove = (e) => {
    if (!pts.has(e.pointerId)) return;
    pts.set(e.pointerId, { x: e.clientX, y: e.clientY });
    const n = snap();
    if (pts.size === 1 && s <= fit * 1.001) {
      // at fit size a vertical drag pulls the viewer away
      pull = (pull ?? 0) + (n.y - last.y);
      im.style.transform = `translate(${tx}px,${ty + Math.max(0, pull)}px) scale(${s})`;
      vw.style.background = `rgba(0,0,0,${Math.max(0.3, 1 - Math.max(0, pull) / 400)})`;
      last = n;
      return;
    }
    tx += n.x - last.x; ty += n.y - last.y;
    if (n.d && last.d) zoomAt(n.x, n.y, s * n.d / last.d); else apply();
    last = n;
  };
  vw.onpointerup = vw.onpointercancel = (e) => {
    pts.delete(e.pointerId);
    last = pts.size ? snap() : null;
    if (pull !== null && !pts.size) {
      if (pull > 110) $('viewClose').click();
      else { vw.style.background = ''; apply(); }
      pull = null;
    }
  };
}
$('viewClose').onclick = () => { $('viewer').hidden = true; $('viewer').style.background = ''; $('viewImg').removeAttribute('src'); };

// Android back button closes the viewer / sheets / screen first
let guarded = false, skipPop = false;
function guard() { if (!guarded) { history.pushState(null, ''); guarded = true; } }
addEventListener('popstate', () => {
  guarded = false;
  if (skipPop) { skipPop = false; return; }
  if (!$('viewer').hidden) $('viewClose').click();
  else if (!$('adjust').hidden || !$('saveSheet').hidden || !$('videoSheet').hidden) closeSheets();
  else if (body.dataset.screen !== 'home') $('back').click();
  if (body.dataset.screen !== 'home') guard();
});

// ---------- start ----------
syncSliders();
show('home');
refreshHome();
if ('serviceWorker' in navigator) navigator.serviceWorker.register('sw.js').catch(() => {});
