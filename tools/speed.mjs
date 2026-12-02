// Time the WASM engine in headless Chromium. Usage: node tools/speed.mjs OUTDIR photo.jpg...
// Uses testset/subject/<name>.mask.png + .faces.json when present.
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { chromium } from 'playwright-core';

const [outDir, ...photos] = process.argv.slice(2);
const root = path.resolve(path.dirname(new URL(import.meta.url).pathname), '..');
const webRoot = path.join(root, 'web');
const types = { '.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.wasm': 'application/wasm', '.jpg': 'image/jpeg', '.png': 'image/png' };
const inputs = [];
const srv = http.createServer((req, res) => {
  const u = decodeURIComponent(new URL(req.url, 'http://x').pathname);
  const f = u.startsWith('/input/') ? inputs[+u.slice(7)] : path.join(webRoot, path.normalize(u));
  if (!f || (!u.startsWith('/input/') && !f.startsWith(webRoot)) || !fs.existsSync(f)) { res.writeHead(404); return res.end(); }
  res.writeHead(200, { 'Content-Type': types[path.extname(f)] || 'application/octet-stream' });
  fs.createReadStream(f).pipe(res);
}).listen(0, '127.0.0.1');
await new Promise(r => srv.once('listening', r));
const port = srv.address().port;
const exe = fs.readdirSync(path.join(os.homedir(), '.cache/ms-playwright')).filter(d => d.startsWith('chromium_headless_shell')).sort().pop();
const browser = await chromium.launch({ executablePath: path.join(os.homedir(), '.cache/ms-playwright', exe, 'chrome-headless-shell-linux64/chrome-headless-shell') });
const page = await browser.newPage();
page.on('console', m => console.error('page:', m.text()));
page.on('pageerror', e => console.error('pageerror:', e.message));
await page.goto(`http://127.0.0.1:${port}/lab/speed.html`);
await page.waitForFunction(() => window.ready === true);
fs.mkdirSync(outDir, { recursive: true });
for (const p of photos) {
  const name = path.basename(p).replace(/\.[^.]+$/, '');
  const m = path.join(root, 'testset/subject', name + '.mask.png');
  const fj = path.join(root, 'testset/subject', name + '.faces.json');
  inputs.push(p); const pi = inputs.length - 1;
  let mi = null, faces = [];
  if (fs.existsSync(m)) { inputs.push(m); mi = inputs.length - 1; faces = JSON.parse(fs.readFileSync(fj)); }
  const r = await page.evaluate(([u, mu, f]) => window.runSpeed(u, mu, f, {}), [`/input/${pi}`, mi === null ? null : `/input/${mi}`, faces]);
  fs.writeFileSync(path.join(outDir, name + '.jpg'), Buffer.from(r.jpg, 'base64'));
  const s = v => (v / 1000).toFixed(2) + 's';
  console.log(`${name}: ${r.w}x${r.h} strokes ${r.total} | decode ${s(r.load)} analyse+plan ${s(r.plan)} paint ${s(r.paint)} (preview ${s(r.prevMs)}, ${r.frames} frames) finish ${s(r.finish)}`);
}
await browser.close();
srv.close();
