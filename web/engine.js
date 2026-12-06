// Thin wrapper over the Rust engine (wasm/src/lib.rs C-ABI exports).
// One painting at a time per instance; run it inside a Web Worker.
export async function loadEngine(url = new URL('./wasm/brushwork.wasm', import.meta.url)) {
  const { instance } = await WebAssembly.instantiateStreaming(fetch(url), {});
  const x = instance.exports;
  const mem = () => new Uint8Array(x.memory.buffer);
  const put = (bytes) => {
    const p = x.bw_alloc(bytes.byteLength);
    mem().set(new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength), p);
    return [p, bytes.byteLength];
  };
  const out = () => {
    const p = x.bw_out_ptr(), n = x.bw_out_len();
    return { w: x.bw_out_w(), h: x.bw_out_h(), data: mem().slice(p, p + n) };
  };
  return {
    /** img: {w,h,data:Uint8ClampedArray RGBA}; subject: {w,h,mask,faces[]} | null */
    start(img, subject, o = {}) {
      const bufs = [];
      const [pp] = (bufs.push(put(img.data)), bufs.at(-1));
      let mp = 0, mw = 0, mh = 0, fp = 0, nf = 0;
      if (subject) {
        [mp] = (bufs.push(put(subject.mask)), bufs.at(-1));
        mw = subject.w; mh = subject.h;
        const f = new Float32Array(subject.faces.flatMap(b => [b.x, b.y, b.w, b.h]));
        nf = subject.faces.length;
        if (nf) [fp] = (bufs.push(put(f)), bufs.at(-1));
      }
      const MEDIUM_ID = { oil: 0, watercolour: 1, inkwash: 2, pencil: 3, pastel: 4, charcoal: 5, knife: 6 };
      const r = x.bw_start(pp, img.w, img.h, mp, mw, mh, fp, nf,
        o.fx ?? -1, o.fy ?? -1, o.size ?? 1, o.detail ?? 0.5, o.thickness ?? 1,
        o.seed ?? 1, o.work ?? 1200, o.out ?? 2400,
        MEDIUM_ID[o.medium] ?? 0);
      for (const [p, n] of bufs) x.bw_free(p, n);
      if (r !== 0) throw new Error(new TextDecoder().decode(out().data));
      return x.bw_total();
    },
    step: (n) => x.bw_step(n),
    preview(long) { x.bw_preview(long); return out(); },
    finish() { x.bw_finish(); return out(); },
    reset: () => x.bw_reset(),
  };
}
