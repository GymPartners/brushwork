// Offline cache. App files are precached under a versioned name (build.sh
// stamps VERSION from the file hashes), served cache-first, so the app opens
// at once even when the home server is out of reach. A new deploy changes
// this file, the new worker precaches everything, then takes over.
const VERSION = 'dev';
const CACHE = 'brushwork-' + VERSION;
const SHELL = [
  './', 'app.css', 'app.js', 'worker.js', 'engine.js', 'subject.js',
  'manifest.webmanifest', 'icons/icon-192.png', 'samples/photo.jpg', 'samples/paint.jpg',
  'wasm/brushwork.wasm', 'vendor/mp4-muxer/mp4-muxer.mjs', 'vendor/mediapipe/vision_bundle.mjs',
  'vendor/mediapipe/wasm/vision_wasm_internal.js', 'vendor/mediapipe/wasm/vision_wasm_internal.wasm',
  'vendor/mediapipe/deeplab_v3.tflite', 'vendor/mediapipe/blaze_face_short_range.tflite',
];
const scope = new URL(self.registration.scope);
const shellPaths = new Set(SHELL.map((p) => new URL(p, scope).pathname));
shellPaths.add(new URL('index.html', scope).pathname);

self.addEventListener('install', (e) => {
  e.waitUntil(caches.open(CACHE).then((c) => c.addAll(SHELL.map((p) => new Request(p, { cache: 'no-cache' })))).then(() => self.skipWaiting()));
});
self.addEventListener('activate', (e) => {
  e.waitUntil(caches.keys().then((ks) => Promise.all(ks.filter((k) => k.startsWith('brushwork-') && k !== CACHE).map((k) => caches.delete(k)))).then(() => self.clients.claim()));
});
self.addEventListener('fetch', (e) => {
  const u = new URL(e.request.url);
  if (e.request.method !== 'GET' || u.origin !== location.origin || !shellPaths.has(u.pathname)) return;
  e.respondWith((async () => {
    const c = await caches.open(CACHE);
    const key = u.pathname.endsWith('/index.html') ? new URL('./', scope).href : u.pathname;
    return (await c.match(key, { ignoreSearch: true })) || fetch(e.request);
  })());
});
