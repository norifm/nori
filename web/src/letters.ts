// Hears where the words of a song's lyrics are sung, in a worker of its own. The player's worker hands it a song's samples
// (`{ rate, x }`, each answered with `{ taken }`), then the lyrics (`{ lyrics }`), and gets them back with their words placed
// (`{ placed }`, empty when they are not what is sung). `{ dropped }`: the rest does not come. Everything names its `song`.

export type Words = { song: number } & ({ taken: true } | { placed: Uint8Array } | { failed: string; never: boolean });
export type ForWords = { song: number } & ({ rate: number; x: Float32Array } | { lyrics: Uint8Array } | { dropped: true });

const reply = (message: Words) => self.postMessage(message);
const ready = (async () => {
  const m: typeof import("./pkg/letters") = await import(/* @vite-ignore */ new URL("../pkg/letters.js", self.location.href).href);
  await m.default();
  return new m.Letters();
})();

// One after the other: the samples come while the module still loads.
let before: Promise<void> = Promise.resolve();
self.onmessage = (e: MessageEvent<ForWords>) => {
  before = before.then(() => take(e.data));
};

/** The song `letters` hears. */
let hears: number | undefined;

async function take(given: ForWords) {
  const { song } = given;
  try {
    const letters = await ready;
    if (song !== hears) letters.forget();
    hears = song;
    if ("x" in given) {
      letters.feed(given.x, given.rate);
      reply({ song, taken: true });
    } else if ("lyrics" in given) reply({ song, placed: letters.place(given.lyrics) });
    else letters.forget();
  } catch (err) {
    // `never`: no SIMD here, which stays so. Else the module did not come, or this song breaks it.
    reply({ song, failed: String(err), never: err instanceof WebAssembly.CompileError });
  }
}
