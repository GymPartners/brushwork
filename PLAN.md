# Brushwork v2 — Rust rewrite

Started 2026-11-30. Revised after 2 plan reviews (graphics engineer + oil painter/phone UX), same day.

## Goal
Rewrite Brushwork in Rust. Output must look like a real loose oil painting (Sorolla/Sargent), not a 2000s web filter.

## Facts
- v1: single HTML file, WebGL2 (structure tensor → Kuwahara → LIC → medium shader). 5 mediums + 8 artist styles.
- Home server: 4 cores, 7 GB RAM, Intel HD 530, no NVIDIA GPU. Rust 1.100.1 + wasm32 target installed 2026-11-30.

## Research (agent, 2026-11-30)
- Filters (Kuwahara/LIC) cannot make real strokes: that is the "old filter" look.
- Stroke-based rendering (Hertzmann 1998, Im2Oil) is the right family; impasto height field + lighting (Hertzmann 2002, IMPaSTo) is the biggest single win.
- Colour mixing: Kubelka-Munk (spectral.js maths, MIT). Mixbox is non-commercial: avoid.
- Watercolour later: Curtis 1997 grid sim.
- Diffusion skipped: minutes/image on this CPU, changes faces, not on phones.

## Answers (interview)
1. Method: real stroke-based painting (no AI repaint).
2. Runs: in the phone browser (Rust → WASM + WebGPU). Main device: the owner's Android flagship phone (Adreno 750). Photos stay on device.
3. Users: just the owner. No accounts, no payments.
4. Scope: oil first, made excellent; then watercolour; then others one at a time, each signed off by eye.
5. Oil look: loose painterly (Sorolla/Sargent): visible confident strokes, thick paint; reads as photo from afar.
6. Painting shown live: coarse→fine over ~5–10 s; option to save as video.
7. Controls: stroke size, detail, paint thickness + Repaint (new seed).
8. Access: home-screen web app.
9. Hosting: home server, HTTPS with a private CA installed once on the phone (Q11, 2026-11-30) → real secure context, installable PWA, offline.
10. Done: test set beside real Sorolla/Sargent; the owner signs off on the phone + 2 reviewer agents score.

## Key lesson from reviews
Quality comes from how a painter DECIDES (simplify into masses, one focal area, edge hierarchy, limited palette, wet paint), not from Rust or the GPU. Plain Hertzmann "paint where error is high" puts most strokes on gravel and leaves — that is the fake look. So: plan like a painter, and prove the look on CPU before GPU plumbing.

## Painter rules (the planner must do these)
1. **Toned ground**: start on warm ochre/sienna; early layers leave gaps so it shows.
2. **Value block-in**: group image into 3–5 value masses (superpixels merged by Oklab lightness bands). Layer 1 paints each mass flat from a posterised reference; shadow shapes merged into one value.
3. **Limited palette**: k-means the photo to ~8–12 pigments; mix from those (KM). Lights warm, shadows cool (follow light source); boost chroma in half-tones; squeeze value range.
4. **Focal hierarchy**: focal map = faces (Chrome FaceDetector API on Android) + saliency peak, or tap-to-set. Stroke budget falls off with distance; background stops at big strokes; fine layers only near focus.
5. **Edge hierarchy**: hard ("found") edges only where value contrast is high AND near focus; elsewhere lost edges via wet-into-wet.
6. **Stroke shape by region**: mostly short, straight flat-brush strokes. Along the form on hair/contours/folds; across planes on skin/walls; vertical in water reflections; one gestural angle per background mass; some chisel marks.
7. **Wet paint brush**: dabs stamped along each stroke; brush reservoir picks up canvas paint and lays it down (smear, dirty brush, broken colour); load decays → dry-brush tail skipping canvas weave peaks.
8. **Thickness follows light**: thick impasto in lights, thin transparent darks with canvas showing. Ridges from paint pushed to stroke edges + bristle grooves along stroke, not added height.
9. **Broken colour**: jitter hue/chroma, keep value fixed.
10. **Accents last**: a few calligraphic darkest darks and highlights at the end.
11. **Faces**: smaller brush + more detail at eyes/mouth to keep likeness; loose elsewhere.
12. **Variety**: several brush variants (splay, width, pressure); stroke count capped. No plastic sheen: one low-angle key light, weak tight specular.

## Architecture
- Repo: `~/brushwork/` → v1 moves to `v1/`. Cargo workspace:
  - `engine/` lib crate `brushwork`: analysis, painter planner, CPU reference renderer, later wgpu/WGSL renderer. Builds native + wasm32.
  - `cli/` native: photo → PNG + debug maps + contact sheets.
  - `web/` mobile-first page (plain HTML/TS) + wasm-bindgen glue.
- Crates: `image`, `rayon`, `palette` (Oklab), `kurbo` (curves), `rand_chacha` (seeded), `kmeans_colors`, `simple_clustering` (SLIC/SNIC), `wgpu` later.
- Planner works on a 1024 px CPU proxy canvas for error sampling (deterministic, testable; no GPU readback).
- Renderer:
  - Stage A (CPU reference, rayon): full painter model at ≤ 2048 px, colour + pigment + height, lighting pass. Test oracle.
  - Stage B (GPU, wgpu compute): port once the look is approved. Pigment weights in rgba16float, KM mix in compute with ping-pong per batch of non-overlapping strokes (no framebuffer fetch in WebGPU). Texture memory budget; request limits explicitly. If the CPU path in WASM is fast enough on the the phone, stage B may shrink.
- Lighting: normals from height → diffuse + weak specular, low-angle key light; canvas weave in thin areas. Height scale tuned at phone viewing size.
- Live paint: draw stroke batches per frame, coarse first. Tap to skip to the end.
- Video: render a 1080p copy; WebCodecs VideoEncoder (H.264) + mp4-muxer → MP4 (plays in Samsung Gallery, uploads to TikTok). Photo→painting start, 2 s hold at end.

## Phone UX
- Pick from gallery/camera (`<input type=file accept=image/*>`), honour EXIF rotation.
- Crop before painting: 9:16, 4:5, 1:1, original.
- Controls in bottom thumb zone. Sliders repaint on release. Repaint = new seed; strip of last few seeds to step back.
- Pinch-zoom to 100% to inspect brushwork.
- Compare = toggle button (hold clashes with Chrome long-press menu).
- Save via `navigator.share({files})` → share sheet (Gallery, TikTok, Instagram); fallback download.
- Keep last result, settings and seed in IndexedDB (Android kills big background tabs). Wake lock while painting.

## P0 results (test phone, Android 17, Chrome 158 — 2026-11-30)
- Private CA trusted: secure context ✓. Cross-origin isolated ✓ (WASM threads OK), 8 cores, 8 GB hint.
- WebGPU ✓ Adreno 7xx; max texture 16384; storage buffer 128 MB; shader-f16, float32-blendable, float32-filterable, read-write storage textures, subgroups, texture-formats-tier2 ✓.
- Share files ✓ (image + video). WebCodecs H.264 1080p ✓. Wake lock ✓. Service worker ✓.
- Built-in FaceDetector ✗ → faces via small ONNX/TFLite detector (e.g. YuNet ~230 KB) later, tap-to-set focus always available.
- Gotcha: nginx `types {}` inside server replaces all MIME types → page downloaded as a file; removed (alpine mime.types already has wasm).

## Phases
- **P0 Setup + risk probes** (½ day): workspace skeleton; probe page on  → the owner opens on the phone: WebGPU available, share-with-files, WebCodecs H.264, FaceDetector API, WASM threads.
- **P1 CPU look prototype** (target: first contact sheet in ~3–4 days): analysis (Oklab, tensor field, value masses, palette, saliency), painter planner, CPU renderer with wet brush + height + lighting, CLI. Unit tests.
- **P2 Quality loop** (CPU): test set + reference paintings → contact sheet artifact; 2 reviewer agents score; the owner judges; tune until approved.
- **P3 Web app**: engine → WASM, UI above, live paint, save image/video, deploy . Time on the phone. Port hot paths to WebGPU compute if CPU-WASM is too slow (target ≤ 10 s compute at full size).
- **P4 Final sign-off on the real web app on the phone** (native and browser output can differ), blind test, freeze goldens.
- **P5+** Watercolour (Curtis-lite), then gouache, pastel, pencil, artist styles — each its own sign-off.

## Done criteria (oil)
- Test set: 6 Pexels photos (portrait, landscape, harbour, pet, street, flowers) + 4 hard cases (backlit, night, cluttered, group shot).
- Reads as the photo at thumbnail size; strokes clearly visible in a 100% crop.
- Background simpler than focal area (checked: background stroke count < focal stroke count).
- ≤ 5 value masses at layer 1; hard edges only above contrast threshold.
- Portrait keeps the likeness.
- ≤ 10 s compute on the phone (separate from animation).
- Video plays in Samsung Gallery and uploads to TikTok.
- Blind test: v2 vs v1 vs crops of real paintings.
- 2 reviewer agents score; the owner signs off on the phone.

## Risks
- Tuning by eye takes time → P2 is a loop, not a fixed step.
- Phone memory: 3072 px rgba16f ≈ 56 MB per target; budget textures, pack height into one channel.
- Native vs browser floats differ → goldens compared with perceptual threshold (nv-flip), plus headless Chromium WebGPU screenshots.
- WebGPU/PWA on a self-signed cert → P0 probe.

## Review decisions
- Accepted: all painter rules; CPU-first prototype; proxy canvas; KM in compute; palette; focal/edge hierarchy; MP4 via WebCodecs; share sheet; crop; IndexedDB; perceptual goldens; face handling; harder test set; sign-off on the real web app.
- Changed: faces via Chrome's built-in FaceDetector (no model download) instead of MediaPipe; CLI takes face boxes as an argument for tests.
- Not taken: the owner's own photos in the test set (the owner chose the curated set); hard cases from Pexels cover this.

## Open questions
- (resolved) Cert: private CA on the phone.

## Test plan
- Rust unit tests: tensor field, value masses ≤ 5, planner budget falls off from focus, hard edges only above threshold, seed determinism.
- Golden renders of test set at fixed seed (perceptual compare).
- Timing on the phone. Headless Chromium screenshot of web build.

## Deploy
- `./deploy.sh`: build WASM → `site/` → recreate the `brushwork` nginx container. Plain HTTP on :8080 by default; HTTPS when `TLS_CERT`/`TLS_KEY` are set (env or a local `deploy.env`, not in git).
- 2026-12-02: repo made public. Personal details removed; works over plain HTTP too (video, offline mode and share sheet need HTTPS or localhost).
- 2026-12-02: video over plain HTTP. Owner: "remove the need for https". Worker video() split into encoderSink (WebCodecs, secure pages) and jpegSink (JPEG q0.88 per distinct frame + repeat count); the page plays them onto a canvas at 30 fps into MediaRecorder (mp4 avc1 first, webm fallback), redrawing every tick (an unchanged canvas sends no frame; the end hold was lost without it). Headless: 318 frames, 10.56 s, ~40 s total vs ~28 s WebCodecs. Aborts with "Keep the app open" if the page is hidden. Still HTTPS-only: offline, share sheet (falls back to download), wake lock.

## Progress log
- 2026-11-30: P0 done (phone check passed). P1 started: Rust workspace (engine + cli), analysis, planner, CPU renderer, tools/run_set.sh contact sheets. Round 1 preview /preview/r1/.
- 2026-12-01: Reviews (painter 3–5/10; engineer 12 items) applied: edge clipping (Litwinowicz-style) against per-layer guides, block-in strokes clipped to their value mass, thin mass underpainting, sharper refs for fine layers, brush fitting (shrink width to shape), fine face layer (L5), multi-peak focus, mass merge by running mean + edge test, relief scale bug fixed, capsule scratch-buffer raster (paint ~7 s → was 10–26 s). Round 2 preview /preview/r2/.
- Next: faces (YuNet), stroke-direction variety (cross-contour), night/background flatness, tile-parallel paint, then reviewers re-score.
- 2026-12-01 (later): Round 3 at /preview/r3/. Fixes: L1 strokes stay inside their mass and take colour only from inside (head no longer sky-coloured); L1 fill pass for small shapes; colour-edge map (Oklab, chroma x2) so masses clip hard only at real edges (smooth night sky / bokeh); blur guard vs sharp image; gentler warm/cool + palette pull; more opaque paint (ground no longer tints everything); error override for L3/L4 outside focus. Paint now 3.3-6 s. Painter + engineer reviewers running on set11.
- 2026-12-01 (later 2): Round 4 at /preview/r4/. Reviews: painter (set11 scores 2-5/10; blur not edges, texture not following paint, no size hierarchy, lost features, dark dashes) and engineer (tiny-image crashes, L5 guide index, half-pixel offset, grey input, thin images, memory, perf). Fixed: all listed correctness bugs + tests (6 pass, wasm32 no-rayon build OK); area-average loader from bytes; wave-parallel paint (identical output, paint 5.7 s -> ~2 s); parallel finish/LUTs. Painter: fine detail refs only near real edges (no worm hatching), height buried by new paint, crisper stroke edges, fewer accents on edges only. NEW: subject finder = MediaPipe tasks-vision (DeepLab v3 mask + BlazeFace on tiles, faces filtered by mask) in web/lab/subject.js, dev tool tools/subject.mjs (headless Chromium, same code as phone); engine Subject input -> focus, face peaks, masses split at outline, outline added to edge map.
- Next: dark dashes (L5/accents in hair), size hierarchy in backgrounds (bigger strokes away from subject), sky ridges, then P3 web app.
- Q12 answered 2026-12-01: "2" = close, but bigger, bolder strokes. Round 5 (/preview/r5/): bold specs (widths L1 .09 L2 .05 L3 .025 L4 .012 L5 .0055, longer strokes, less wet blending, stronger broken colour, stronger ridges/relief), fewer corrections away from focus, streaked "dragged" cut edges (pull-in only, scaled by drag=1-0.8f), L2 never crosses real edges, subject outline firm edge + traces never cross it, lone detail dabs dropped away from faces.
- Q13 answered 2026-12-01: "1" = round 5 boldness is right. Keep this level. Next: painter + engineer reviewers on set20, fix (grass/bush blobs, sky ridges, flowers, profile faces, dark flecks), then P3 web app.
- 2026-12-01: Painter review of round 5: portrait 8.5, pet 8, harbour/backlit/group 6.5, flowers 6, street 5.5, landscape/night/cluttered 5. Ranked fixes: (1) soft base shows through in busy background areas → coverage fill so every pixel is a real stroke; (2) grass/wheat camouflage → one dominant direction per low-structure region, shadows as bands; (3) dark flecks → no mark darker than local 10th-percentile dark unless on an aligned edge, drop tiny high-contrast chips; (4) thin lines (lamp posts, poles) lost and lamp cores dim → line detector + single long strokes after mass passes, bright light cores; (5) profile faces blank → selfie multiclass (face-skin/hair) on person crops; (6) lumpy flowers → 3 values, radial petal strokes. Keep: portrait face, dog fur, boat hull, dry-brush skies, sand strokes.
- P3 started: engine Session API (step/preview/finish, test passes), wasm/ crate with C-ABI exports (no wasm-bindgen, 200 KB), web/engine.js wrapper, web/build.sh, tools/speed.mjs. Headless Chromium on this PC, one thread: portrait analyse+plan 3.7 s + paint 8.9 s (preview 2 s of that) + finish 0.4 s.
- 2026-12-01: Engineer review of round 5: no correctness/race bugs (wave scheduler sound, output identical across threads). Applied: drag offset capped (16 work px) and skipped near focus; cut test evaluated lazily on a working-size grid; stroke paths simplified (RDP 0.3 px) before raster; subject-outline test uses mask side (>0.5) not difference; dead code removed. Profile: L1 big strokes are 60% of paint time (canvas covered ~18x) — accepted for the look; revisit if the phone is slow.
- Round 6 (/preview/r6/): cut edges crisp per-bristle (no see-through fades); two-scale edges only in texture (grass/scrub no longer cut into blobs); mass directions from a very coarse field, near level on the ground; block-in wash laid as bands along the gesture where nothing gives direction (Plan.under); coverage fill pass (L1 pass 2) where the wash still shows; dark floor (no mark darker than nearby source dark unless on an edge); lone dabs dropped from L3 too; small faceless subject no longer drains detail (market stall); new lines.rs: thin-line finder (Hessian ridges, edge flanks rejected, straight, >= 8 sigma long) painted as single fine strokes + point lights in dark scenes (round glow + near-white core). Still open: soft look of busy backgrounds (mass shapes), profile faces (selfie multiclass), flowers.
- Q14 answered 2026-12-01: "Ok" = round 6 is better; keep going. Next: P3 web app (live paint in a Worker), then side-on faces, flowers, busy backgrounds.
- 2026-12-01: P3 app v1 live on the home server (phone check moved to /check/). web/: index.html, app.css, app.js (pick → crop with aspect chips/drag/pinch/tap focus → live paint in worker.js → compare, adjust sheet, repaint, versions strip, pinch viewer, save picture via share sheet, MP4 time-lapse via WebCodecs + mp4-muxer), sw.js offline cache, manifest + icons, IndexedDB keeps last painting. Timings reported to nginx access log via /report. tools/app.mjs = headless end-to-end test. PC headless: painting 17 s wall (plan 4.5, paint 11.6 incl. preview 3.2), video 28 s. Engineer + phone-UX reviewers running.
- 2026-12-01: App reviews. Phone UX (10 items) applied: home hero = harbour photo→painting wipe; Save is the ochre pill, New photo = "+" in header; "Finding the subject" / "Planning strokes" with shimmer + creeping bar; % beside the status, Skip 44 px, no dots; fade-in finish + vibrate + one-time "Tap to zoom · Hold to see the photo"; hold painting = photo (with label); "New version" / "Apply", slider end words; versions from 1; crop corner handles, short hint, "Detail here" label; video sheet that loops the time-lapse with Share/Save, video kept per version; Retry buttons on errors; swipe down closes viewer. Engineer (10 items) applied: Paint token (back during subject search no longer paints), worker jobs serialised (one owns the engine; encoder closed in finally), bw_reset zeroes size, models load once, H.264 level from frame size, wake lock re-taken after app switch, IndexedDB abort handling + storage.persist, one back press exits from home, service worker = versioned precache, cache-first (build.sh stamps a hash). Not done: 200 MP decode memory (test on phone). Live frames every ~110 ms (preview overhead 3.6 → 1.9 s).
- 2026-12-06: Added GNU AGPLv3 licence and 6 new stroke-based mediums alongside Oil: Watercolour (transparent glazes on 300 gsm cold-press paper, capillary rims, reserved whites), Ink & Wash (watercolour + fountain-pen contours and shadow hatching), Graphite Pencil (diagonal hatching, shadow cross-hatching, cartridge tooth), Soft Pastel (dry chalk on toned grey paper), Charcoal & Chalk (trois crayons on warm tan laid paper), and Palette Knife (angular heavy impasto slabs). Wired all 7 mediums into WASM, CLI (`--medium`), and the phone UI (Crop + Adjust medium strip). All 9 Rust tests pass.
