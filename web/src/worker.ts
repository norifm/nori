// The core in a Dedicated Worker: answers the page's calls (`{ id, call, args }` -> `{ id, value }` or
// `{ id, error }`), hands on the session's reports (`{ said }`), and feeds the AudioWorklet over its own
// port. Which module it runs (core or player) is the page's choice, in the worker's URL.

import { failure } from "./errors";
import type { ForWords } from "./letters";
import type { End } from "./rhythm";

type Module = {
  default: (init: { module_or_path: WebAssembly.Module | Response }) => Promise<unknown>;
  Nori: { open(tell: (said: string) => void, wake: () => void, hear: (end: End) => void, spell: (given: ForWords) => void): Promise<Record<string, (...a: unknown[]) => unknown>> };
};

const scope = self as unknown as Worker;
/** The Web Lock a worker holds over the databases' files for its life. */
const FILES = "nori-files";
/** Interleaved frames pulled per message to the worklet. */
const CHUNK = 8192;

let nori: Record<string, (...a: unknown[]) => unknown> | undefined;
let worklet: MessagePort | undefined;
let timer: number | undefined;
let woken = false;
/** What the worklet was last told: the player holds (paused or stopped). */
let held = true;
// The worker's name says which module it runs (its address is the same for both, so it can be kept).
const player = self.name === "player";

/** The engine asked for a turn (a command, or a song's bytes arrived): one turn soon, however many asks. */
function wake() {
  if (woken) return;
  woken = true;
  queueMicrotask(() => {
    woken = false;
    pump();
  });
}

/** The rhythm model's worker, started with the first song AutoMix wants read and let go when it has been idle. */
let listener: Worker | undefined;
let reading = 0;
let resting: number | undefined;
/** It cannot run in this browser: not asked again. */
let deaf = false;
/** How long it is kept with nothing to read, ms: the next song's ends come minutes later. */
const REST = 30_000;

/** Fetch the singer removal network only when a mix first needs it. */
let singers = false;
async function tellSingers() {
  singers = true;
  try {
    const got = await fetch(new URL("../pkg/solo.weights", self.location.href));
    if (!got.ok || !nori!.singers_network(new Uint8Array(await got.arrayBuffer()))) throw new Error(`${got.status}`);
  } catch (err) {
    // Mixes do without it for now.
    console.warn(`the singers' network did not come: ${err}`);
    setTimeout(() => (singers = false), REST);
  }
  wake();
}

function hear(end: End) {
  if (deaf) return noReader();
  clearTimeout(resting);
  if (!listener) {
    if (typeof Worker === "undefined") return unheard("no workers in a worker", true);
    listener = new Worker(new URL("./rhythm.ts", import.meta.url), { type: "module" });
    listener.onmessage = (e: MessageEvent) => {
      if (e.data.failed) return unheard(e.data.failed, e.data.never);
      reading--;
      nori!.end_read(e.data.key, e.data.intro, e.data.read);
      if (e.data.broke) return unheard(e.data.broke, false);
      if (reading === 0) resting = setTimeout(rest, REST) as unknown as number;
      wake();
    };
    listener.onerror = (e) => unheard(e.message, false);
  }
  reading++;
  listener.postMessage(end, [end.x.buffer]);
}

function rest() {
  listener?.terminate();
  listener = undefined;
  reading = 0;
}

/** The model did not answer: `never` where this browser cannot run it, else a download that broke off, say, and the
 * next song tries again. The songs handed over keep the beats the player found. */
function unheard(why: string, never: boolean) {
  console.warn(`the rhythm model did not run: ${why}`);
  clearTimeout(resting);
  rest();
  if (!never) return;
  deaf = true;
  noReader();
}

/** Tells the player, once it is out of the turn that asked: each profile has one of its own to tell. */
function noReader() {
  queueMicrotask(() => nori!.no_reader());
}

/** The worker that places the words of lyrics nobody timed, started with the first such song and let go when it has been
 * idle. */
let speller: Worker | undefined;
let spelled: number | undefined;
/** The song it was given last. */
let spelling = 0;

function spell(given: ForWords) {
  clearTimeout(spelled);
  spelling = given.song;
  if (!speller) {
    if ("dropped" in given) return;
    if (typeof Worker === "undefined") return unspelled("no workers in a worker", true);
    speller = new Worker(new URL("./letters.ts", import.meta.url), { type: "module" });
    speller.onmessage = (e: MessageEvent) => {
      const { song, taken, placed, failed, never } = e.data;
      if (failed) return unspelled(failed, never);
      if (taken) return void nori!.words_taken(song);
      if (song === spelling) spelled = setTimeout(spellerRests, REST) as unknown as number;
      nori!.words_placed(song, placed);
    };
    speller.onerror = (e) => unspelled(e.message, false);
  }
  speller.postMessage(given, "x" in given ? [given.x.buffer] : []);
  if ("dropped" in given) spelled = setTimeout(spellerRests, REST) as unknown as number;
}

function spellerRests() {
  clearTimeout(spelled);
  speller?.terminate();
  speller = undefined;
}

/** The words of this song stay without times, those of every song where this browser can `never` place them. The player
 * is told once it is out of the turn that asked. */
function unspelled(why: string, never: boolean) {
  console.warn(`the words of a song were not placed: ${why}`);
  spellerRests();
  const song = spelling;
  queueMicrotask(() => (never ? nori!.no_words() : nori!.words_placed(song, undefined)));
}

function tell(said: string) {
  scope.postMessage({ said: JSON.parse(said) });
}

/** A module's glue in dist/pkg, from this worker's place in dist/assets. */
function pkg(name: string): string {
  return new URL(`../pkg/${name}.js`, self.location.href).href;
}

/** The player module, and the decoders' beside it if they came in time, as the page compiled them while they
 * downloaded. */
type Handed = { module: WebAssembly.Module; codecs?: WebAssembly.Module };
let hand: (h: Handed) => void = () => {};
const handed = new Promise<Handed>((r) => (hand = r));

const ready = (async () => {
  const t0 = performance.now();
  // The browser's own decoders, asked before the player starts: it decodes with them what they can.
  // dist/decoder.js, the very module the player's glue imports (so the codecs probed are its).
  const decoder = player ? ((await import(/* @vite-ignore */ new URL("../decoder.js", self.location.href).href)) as typeof import("./decoder")) : undefined;
  const codecs = (await decoder?.probe(wake)) ?? [];
  const given = player ? await handed : undefined;
  // The decoders no browser or not this one has. Without them (the network went away) the rest still plays.
  const beside = decoder?.codecsModule(given?.codecs).catch(() => {});
  // Start the core download alongside its glue. The page already compiled the player.
  const [m, module] = await Promise.all([
    import(/* @vite-ignore */ pkg(given ? "player" : "core")) as Promise<Module>,
    given?.module ?? fetch(new URL("../pkg/core.wasm", self.location.href)),
  ]);
  await m.default({ module_or_path: module });
  // The databases' files are this worker's while it lives. A worker started after another (the player's
  // after the core's, one after a crash, another tab's) waits here until the browser has let the old one
  // go, which closes its handles on the files: opened sooner, they would be busy.
  await new Promise<void>((got) => void navigator.locks.request(FILES, () => {
    got();
    return new Promise<void>(() => {});
  }));
  // Not waited for while they still download: every call would wait with them.
  if (given?.codecs) await beside;
  nori = await m.Nori.open(tell, wake, hear, spell);
  scope.postMessage({ ready: { ms: Math.round(performance.now() - t0), stored: nori.stored, player, codecs } });
  void forgetPictures();
  void inPictures(picturesHanded);
})();

/** What a worker reaches of the origin's private files that the DOM's types leave out. */
type SyncFile = { truncate(size: number): void; write(data: Uint8Array, options: { at: number }): number; flush(): void; close(): void };
type WorkerFile = { createSyncAccessHandle(): Promise<SyncFile> };
type Names = { keys(): AsyncIterable<string> };

/** The folder of the origin's private files the pictures picked for profiles' circles are kept in. */
async function pictures(): Promise<FileSystemDirectoryHandle> {
  return (await navigator.storage.getDirectory()).getDirectoryHandle("pictures", { create: true });
}

/** The pictures' files, changed one at a time: a sweep never runs between a picture's file made and the
 * profile naming it. */
let picturesBusy: Promise<unknown> = Promise.resolve();

/** `change` to the pictures' files once those before it are done. */
function inPictures<T>(change: () => Promise<T>): Promise<T> {
  const run = picturesBusy.then(change, change);
  picturesBusy = run.catch(() => {});
  return run;
}

/** The picture `picked` for profile `id`'s circle, read no further than the core takes, made square by
 * it, kept under the name it gives, then shown. */
function pictureKept(id: string, picked: Blob) {
  return inPictures(() => pictureWritten(id, picked));
}

async function pictureWritten(id: string, picked: Blob) {
  const bytes = new Uint8Array(await picked.slice(0, nori!.picture_read_most() as number).arrayBuffer());
  const [name, png] = nori!.picture_made(id, bytes) as [string, Uint8Array];
  const handle = await (await pictures()).getFileHandle(name, { create: true });
  const file = await (handle as unknown as WorkerFile).createSyncAccessHandle();
  try {
    file.truncate(0);
    // A short write leaves the picture shown before.
    if (file.write(png, { at: 0 }) !== png.length) throw new Error("picture not kept whole");
    file.flush();
  } finally {
    file.close();
  }
  nori!.profile_picture(id, name);
}

/** The calls after which a picture may be one no saved profile shows: one replaced (or not kept whole),
 * an icon changed, a profile removed. */
const DROPS_PICTURES = new Set(["picture_kept", "profile_icon", "profile_remove", "profile_place"]);

/** Removes the pictures no saved profile shows (the core's `pictures_unused`, which reads the profiles
 * written). */
function forgetPictures() {
  return inPictures(picturesSwept);
}

async function picturesSwept() {
  const folder = await pictures();
  const names: string[] = [];
  for await (const name of (folder as unknown as Names).keys()) names.push(name);
  for (const name of nori!.pictures_unused(names) as string[]) await folder.removeEntry(name).catch(() => {});
}

/** Hands sync the pictures picked here that the other devices have yet to get. */
async function picturesHanded() {
  for (const name of nori!.pictures_unsent() as string[]) {
    const file = await (await pictures()).getFileHandle(name).then((f) => f.getFile(), () => undefined);
    if (file) nori!.hand_picture(name, new Uint8Array(await file.arrayBuffer()));
  }
}
void ready.catch((err) => scope.postMessage({ startupError: failure(err) }));

/** The pull buffer, kept between passes; a transferred one is detached (length 0) and so replaced. */
let out = new Float32Array(0);

/** Runs the engine, tops the worklet up, and comes back when the engine asks to. */
function pump() {
  if (!nori || !player) return;
  if (timer !== undefined) clearTimeout(timer);
  timer = undefined;
  let next = nori.turn() as number;
  order();
  if (!singers && nori.wants_singers()) void tellSingers();
  while (worklet) {
    // wasm-bindgen copies the whole buffer both ways even when pull returns zero.
    const channels = nori.channels() as number;
    if (channels === 0) break;
    if (out.length !== CHUNK * channels) out = new Float32Array(CHUNK * channels);
    const frames = nori.pull(out) as number;
    if (frames === 0) break;
    const pcm = frames === CHUNK ? out : out.slice(0, frames * channels);
    worklet.postMessage({ pcm, channels }, [pcm.buffer]);
    next = nori.turn() as number;
    order();
  }
  const nowHeld = !(nori.playing() as boolean);
  if (worklet && nowHeld !== held) {
    held = nowHeld;
    worklet.postMessage({ held });
  }
  stepping();
  // Fed and idle: the worklet's next report brings the next turn.
  if (next >= 0) timer = setTimeout(pump, Math.max(next, 1)) as unknown as number;
}

/** Hands the worklet what the engine's output told it. */
function order() {
  if (!worklet) return;
  const orders = nori!.orders() as string;
  if (orders) for (const o of JSON.parse(orders)) worklet.postMessage(o);
}

/** Who waits for the worklet's diagnostics. */
const diagnosing: ((h: unknown) => void)[] = [];

/** What the worklet heard, asked for once (null before there is a sound card). */
function diagnose(): Promise<unknown> {
  if (!worklet) return Promise.resolve(null);
  return new Promise((r) => {
    diagnosing.push(r);
    worklet!.postMessage({ diagnose: true });
  });
}

/** The sound card's port and rate, from the page on the first Play, and its clock. */
function audio(port: MessagePort, rate: number, clock: CardClock) {
  nori!.set_card(rate);
  hears(clock);
  worklet = port;
  worklet.onmessage = (w: MessageEvent) => {
    if (w.data.heard) return diagnosing.splice(0).forEach((r) => r(w.data.heard));
    const { played, frame, starts, runs, flushed } = w.data;
    if (flushed) nori!.flushed(played, frame, runs, flushed.dropped, flushed.flushes);
    else nori!.played(played, frame, runs);
    // A sound card tells its latency only once it plays.
    if (starts) askHeard();
    pump();
  };
}

/** What the sound card plays to the ear, on its own clock: `context` (ms) was heard at `at` (ms since the
 * epoch), and what it makes now is heard `ear` ms later. A card just started is not `steady` yet: its first
 * readings are guesses, and a jam's guest waits for better. */
export type CardClock = { context: number; at: number; ear: number; steady: boolean };

/** While others play in step with this browser, what is heard is asked for again after this long, ms: a
 * card's clock runs at its own pace, some 0.05 ms a second. */
const HEARD_FOR = 2000;
let heardAt = -Infinity;
let inStep = false;

/** Asks the page what is heard now: only it can read the sound card's clock. */
function askHeard() {
  heardAt = performance.now();
  scope.postMessage({ hears: true });
}

function hears({ context, at, ear, steady }: CardClock) {
  heardAt = performance.now();
  nori!.card_heard(context, at, ear, steady);
}

/** Keeps the sound card's clock known while devices play in step. */
function stepping() {
  const was = inStep;
  inStep = !!worklet && (nori!.in_step() as boolean);
  if (inStep && (!was || performance.now() - heardAt > HEARD_FOR)) askHeard();
}

scope.onmessage = async (e: MessageEvent) => {
  if (e.data.handed) return hand(e.data.handed);
  const { id, call, args } = e.data as { id: number; call: string; args: unknown[] };
  try {
    await ready;
    let value: unknown;
    if (call === "audio") audio(args[0] as MessagePort, args[1] as number, args[2] as CardClock);
    else if (call === "card_heard") hears(args[0] as CardClock);
    else if (call === "heard") value = await diagnose();
    else if (call === "picture_kept") value = await pictureKept(args[0] as string, args[1] as Blob);
    // What the page shows before the answer goes to it as it comes, a part of this call.
    else {
      const f = nori![call];
      if (typeof f !== "function") throw new Error(`no call ${call}`);
      const given = call.endsWith("_showing") ? [...args, (part: string) => scope.postMessage({ id, part })] : args;
      value = await f.apply(nori, given);
    }
    scope.postMessage({ id, value });
  } catch (err) {
    scope.postMessage({ id, error: failure(err) });
    // A panic in Rust aborts the module: nothing it holds can be used any more.
    if (err instanceof WebAssembly.RuntimeError) scope.postMessage({ crashed: String(err) });
  }
  if (DROPS_PICTURES.has(call)) void forgetPictures().catch(() => {});
  pump();
};
