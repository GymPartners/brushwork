// Dev tool: run the phone's subject finder (web/lab/subject.js) in headless
// Chromium. Usage: node tools/subject.mjs OUTDIR photo.jpg [photo2.jpg ...]
// Writes OUTDIR/<name>.mask.png and OUTDIR/<name>.faces.json
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { chromium } from 'playwright-core';

const [outDir, ...photos] = process.argv.slice(2);
const webRoot = path.resolve(path.dirname(new URL(import.meta.url).pathname), '../web');
const types = { '.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.wasm': 'application/wasm', '.jpg': 'image/jpeg', '.png': 'image/png', '.tflite': 'application/octet-stream' };
const srv = http.createServer((req, res) => {
  const u = decodeURIComponent(new URL(req.url, 'http://x').pathname);
  const f = u.startsWith('/input/') ? photos[+u.slice(7)] : path.join(webRoot, path.normalize(u));
  if (!f || (!u.startsWith('/input/') && !f.startsWith(webRoot)) || !fs.existsSync(f)) { res.writeHead(404); return res.end(); }
  res.writeHead(200, { 'Content-Type': types[path.extname(f)] || 'application/octet-stream' });
  fs.createReadStream(f).pipe(res);
}).listen(0, '127.0.0.1');
await new Promise(r => srv.once('listening', r));
const port = srv.address().port;
const exe = fs.readdirSync(path.join(os.homedir(), '.cache/ms-playwright')).filter(d => d.startsWith('chromium_headless_shell')).sort().pop();
const browser = await chromium.launch({ executablePath: path.join(os.homedir(), '.cache/ms-playwright', exe, 'chrome-headless-shell-linux64/chrome-headless-shell') });
const page = await browser.newPage();
page.on('console', m => { if (m.type() === 'error') console.error('page:', m.text()); });
await page.goto(`http://127.0.0.1:${port}/lab/subject.html`);
await page.waitForFunction(() => window.ready === true);
fs.mkdirSync(outDir, { recursive: true });
for (let i = 0; i < photos.length; i++) {
  const name = path.basename(photos[i]).replace(/\.[^.]+$/, '');
  const r = await page.evaluate(u => window.runSubject(u), `/input/${i}`);
  fs.writeFileSync(path.join(outDir, name + '.mask.png'), Buffer.from(r.png, 'base64'));
  fs.writeFileSync(path.join(outDir, name + '.faces.json'), JSON.stringify(r.faces, null, 1));
  fs.writeFileSync(path.join(outDir, name + '.faces.txt'), r.faces.map(f => [f.x, f.y, f.w, f.h, f.score].map(v => v.toFixed(5)).join(' ')).join('\n') + '\n');
  console.log(`${name}: ${r.faces.length} faces, mask ${r.w}x${r.h}, ${r.ms.toFixed(0)} ms`);
}
await browser.close();
srv.close();
