// Nori's rhythm model in a worker of its own: the player's worker hands it the ends of a song AutoMix is to mix
// (`{ key, intro, from, rate, x }`), and a second or two later gets back what it read of each (`{ key, intro, read }`).

type Rhythm = { read(x: Float32Array, rate: number, intro: boolean, from: number): string };
type Module = { default: () => Promise<unknown>; Rhythm: new () => Rhythm };
/** One end of a song, cut out by the core. */
export type End = { key: string; intro: boolean; from: number; rate: number; x: Float32Array };

const scope = self as unknown as Worker;
const ready = (async () => {
  const m = (await import(/* @vite-ignore */ new URL("../pkg/rhythm.js", self.location.href).href)) as Module;
  await m.default();
  return new m.Rhythm();
})();

scope.onmessage = async (e: MessageEvent<End>) => {
  const { key, intro, from, rate, x } = e.data;
  let model: Rhythm;
  try {
    model = await ready;
  } catch (err) {
    // No SIMD here, which stays so, or the module did not come.
    scope.postMessage({ failed: String(err), never: err instanceof WebAssembly.CompileError });
    return;
  }
  try {
    scope.postMessage({ key, intro, read: model.read(x, rate, intro, from) });
  } catch (err) {
    // This end breaks it, and would again: it has been read, and nothing was found.
    scope.postMessage({ key, intro, read: "", broke: String(err) });
  }
};
