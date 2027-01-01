// Nori's rhythm model in a worker of its own: the player's worker hands it the ends of a song AutoMix is to mix
// and gets back what it read of each (`{ key, intro, read }`).

import type { Rhythm } from "./pkg/rhythm";
export type Beats = { failed: string; never: boolean } | { key: string; intro: boolean; read: Uint8Array; broke?: string };

/** One end of a song, cut out by the core. */
export type End = { key: string; intro: boolean; from: number; rate: number; coda: number; x: Float32Array };

const reply = (message: Beats) => self.postMessage(message, { transfer: "read" in message ? [message.read.buffer] : [] });
const ready = (async () => {
  const m: typeof import("./pkg/rhythm") = await import(/* @vite-ignore */ new URL("../pkg/rhythm.js", self.location.href).href);
  await m.default();
  return new m.Rhythm();
})();

self.onmessage = async (e: MessageEvent<End>) => {
  const { key, intro, from, rate, coda, x } = e.data;
  let model: Rhythm;
  try {
    model = await ready;
  } catch (err) {
    // No SIMD here, which stays so, or the module did not come.
    reply({ failed: String(err), never: err instanceof WebAssembly.CompileError });
    return;
  }
  try {
    reply({ key, intro, read: model.read(x, rate, intro, from, coda) });
  } catch (err) {
    // This end breaks it, and would again: it has been read, and nothing was found.
    reply({ key, intro, read: new Uint8Array(), broke: String(err) });
  }
};
