#!/bin/sh
# Build the engine to WASM and copy the web app into site/.
set -e
cd "$(dirname "$0")/.."
export PATH=$HOME/.cargo/bin:$PATH
RUSTFLAGS="-C target-feature=+simd128,+bulk-memory,+nontrapping-fptoint" \
  cargo build --release --target wasm32-unknown-unknown -p brushwork-wasm
mkdir -p web/wasm
cp target/wasm32-unknown-unknown/release/brushwork_wasm.wasm web/wasm/brushwork.wasm
# app files → site root (previews, v1 and the CA cert stay)
mkdir -p site/samples; cp web/samples/*.jpg site/samples/
for f in index.html app.css app.js worker.js engine.js subject.js sw.js manifest.webmanifest; do cp web/$f site/$f; done
mkdir -p site/icons site/wasm site/vendor/mediapipe/wasm site/vendor/mp4-muxer
cp web/icons/*.png site/icons/
cp web/wasm/brushwork.wasm site/wasm/
cp web/vendor/mp4-muxer/* site/vendor/mp4-muxer/
cp web/vendor/mediapipe/vision_bundle.mjs web/vendor/mediapipe/deeplab_v3.tflite web/vendor/mediapipe/blaze_face_short_range.tflite site/vendor/mediapipe/
cp web/vendor/mediapipe/wasm/* site/vendor/mediapipe/wasm/
# stamp the service worker with a hash of the app files so phones update
V=$(cd site && cat index.html app.css app.js worker.js engine.js subject.js manifest.webmanifest wasm/brushwork.wasm samples/*.jpg | sha1sum | cut -c1-10)
sed -i "s/^const VERSION = .*/const VERSION = '$V';/" site/sw.js
