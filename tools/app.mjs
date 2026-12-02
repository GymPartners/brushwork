// End-to-end test of the phone app in headless Chromium (Pixel-size viewport).
// Usage: node tools/app.mjs OUTDIR photo.jpg [--video] [--insecure]
// --insecure opens the app on the LAN address, so the page is not a secure
// context (like plain http on a phone).
// Serves site/ with COOP/COEP like nginx, picks the photo, paints, saves
// screenshots of each step and prints the timing report.
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { chromium } from 'playwright-core';

const [outDir, photo, ...flags] = process.argv.slice(2);
const root = path.resolve(path.dirname(new URL(import.meta.url).pathname), '../site');
const types = { '.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.css': 'text/css', '.wasm': 'application/wasm', '.png': 'image/png', '.webmanifest': 'application/manifest+json' };
const reports = [];
const srv = http.createServer((req, res) => {
  const u = new URL(req.url, 'http://x');
  if (u.pathname === '/report') { reports.push(JSON.parse(u.searchParams.get('d'))); res.writeHead(204); return res.end(); }
  let f = path.join(root, path.normalize(decodeURIComponent(u.pathname)));
  if (f.endsWith('/')) f += 'index.html';
  if (!f.startsWith(root) || !fs.existsSync(f)) { res.writeHead(404); return res.end(); }
  res.writeHead(200, { 'Content-Type': types[path.extname(f)] || 'application/octet-stream', 'Cross-Origin-Opener-Policy': 'same-origin', 'Cross-Origin-Embedder-Policy': 'require-corp' });
  fs.createReadStream(f).pipe(res);
}).listen(0, flags.includes('--insecure') ? '0.0.0.0' : '127.0.0.1');
await new Promise((r) => srv.once('listening', r));
const port = srv.address().port;
const exe = fs.readdirSync(path.join(os.homedir(), '.cache/ms-playwright')).filter((d) => d.startsWith('chromium_headless_shell')).sort().pop();
const browser = await chromium.launch({ executablePath: path.join(os.homedir(), '.cache/ms-playwright', exe, 'chrome-headless-shell-linux64/chrome-headless-shell') });
const ctx = await browser.newContext({ acceptDownloads: true, viewport: { width: 412, height: 892 }, deviceScaleFactor: 2.625, isMobile: true, hasTouch: true });
const page = await ctx.newPage();
page.on('console', (m) => { if (m.type() !== 'debug') console.error('page:', m.text()); });
page.on('pageerror', (e) => console.error('pageerror:', e.message));
fs.mkdirSync(outDir, { recursive: true });
const shot = (n) => page.screenshot({ path: path.join(outDir, n + '.png') });
const t0 = Date.now();
const lan = Object.values(os.networkInterfaces()).flat().find((a) => a.family === 'IPv4' && !a.internal)?.address;
await page.goto(process.env.APP_URL || `http://${flags.includes('--insecure') ? lan : '127.0.0.1'}:${port}/`);
console.error('secure context:', await page.evaluate(() => isSecureContext));
await page.waitForTimeout(400);
await shot('1-home');
await page.setInputFiles('#pick', photo);
await page.waitForSelector('#crop:not([hidden])');
await page.waitForTimeout(300);
await page.click('#aspects button[data-a="0.8"]');
await page.waitForTimeout(200);
await shot('2-crop');
await page.click('#go');
let mid = false;
for (;;) {
  await page.waitForTimeout(500);
  const st = await page.evaluate(() => ({ painting: document.body.classList.contains('painting'), text: document.getElementById('busyText').textContent, pct: document.getElementById('pct').textContent }));
  if (!mid && st.pct && parseInt(st.pct) > 25) { await shot('3-painting'); mid = true; }
  if (!st.painting && st.pct === '' && await page.evaluate(() => !document.getElementById('final').hidden)) break;
  if (Date.now() - t0 > 180000) throw new Error('timeout');
}
await page.waitForTimeout(300);
await shot('4-done');
await page.click('#cmp');
await shot('5-compare');
await page.click('#cmp');
await page.click('#adj');
await page.waitForTimeout(300);
await shot('6-adjust');
await page.click('#adjust', { position: { x: 200, y: 50 } });
await page.click('#frame');
await page.waitForTimeout(400);
await shot('7-viewer');
await page.click('#viewClose');
if (flags.includes('--video')) {
  await page.click('#save');
  await page.waitForTimeout(300);
  await shot('8-save');
  await page.click('#saveVid');
  await page.waitForSelector('#videoSheet:not([hidden])', { timeout: 240000 }); await page.waitForTimeout(800);
  await shot('9-video-ready');
  const [dl] = await Promise.all([page.waitForEvent('download'), page.click('#vidSave')]);
  await dl.saveAs(path.join(outDir, dl.suggestedFilename()));
  console.error('video saved:', dl.suggestedFilename());
}
console.log(JSON.stringify(reports, null, 1));
await browser.close();
srv.close();
