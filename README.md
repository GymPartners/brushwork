# Brushwork

Turns a photo into a hand-painted artwork, one planned stroke at a time — no
filters and no AI repainting. A Rust engine analyses the photo (value masses,
flow directions, edges, subject focus) and paints it stroke by stroke across
**7 physical mediums**:

- **Oil** — wet bristle brush with thick lit impasto on woven canvas.
- **Watercolour** — transparent glazes over 300 gsm cold-press paper with capillary edge darkening and reserved white highlights.
- **Ink & Wash** — loose watercolour washes finished with crisp waterproof fountain-pen contours and shadow hatching.
- **Graphite Pencil** — diagonal hatching, shadow cross-hatching, and crisp pencil contours on toothy sketch paper.
- **Soft Pastel** — velvety dry chalk catching coarse toned-paper tooth.
- **Charcoal & Chalk** — *trois crayons* chiaroscuro on warm tan laid paper (dark vine charcoal shadows, raw paper midtones, white chalk highlights).
- **Palette Knife** — bold straight angular oil slabs with heavy scraped impasto ridges.

The engine runs in the browser as WebAssembly. Photos stay on the device.

## Parts

| Folder | What it is |
| --- | --- |
| `engine/` | Rust library: analysis, stroke planner, renderer |
| `cli/` | Command-line tool: photo → painting (+ debug layers) |
| `wasm/` | C-ABI WebAssembly build of the engine (no wasm-bindgen) |
| `web/` | Phone web app (PWA): pick, crop, live paint, save picture or time-lapse MP4 |
| `tools/` | Headless-Chromium test and timing scripts |
| `testset/` | Test photos (Pexels) and reference paintings (public domain), see credits |
| `site/preview/` | Contact sheets from each tuning round |
| `PLAN.md` | Goals, decisions, review notes and progress log |

## Run it

Needs Rust with the `wasm32-unknown-unknown` target, and Docker.

```sh
./deploy.sh            # builds, then serves on http://localhost:8080/
```

Plain HTTP works on any device, video export included: without WebCodecs the
app records the time-lapse with MediaRecorder in real time (about 11 s). HTTPS
adds offline mode, the share sheet, a screen wake lock and faster video
(browsers only allow these on a secure address). Optional:

```sh
PORT=8443 TLS_CERT=server.crt TLS_KEY=server.key ./deploy.sh
```

Command line:

```sh
cargo run --release -p brushwork-cli -- photo.jpg -o painting.jpg
cargo run --release -p brushwork-cli -- photo.jpg --medium watercolour -o watercolour.jpg
# Mediums: oil | watercolour | inkwash | pencil | pastel | charcoal | knife
```

Tests: `cargo test --release -p brushwork` and
`node tools/app.mjs OUT testset/photos/01-portrait.jpg --video [--insecure]` (after `npm i` in `tools/`; `--insecure` opens the app on the LAN address to test the plain-HTTP path).

## Third-party

- MediaPipe Tasks Vision (Apache-2.0) in `web/vendor/mediapipe/`
- mp4-muxer (MIT) in `web/vendor/mp4-muxer/`

## License

GNU Affero General Public License v3.0 (AGPL-3.0). See [LICENSE](LICENSE).
