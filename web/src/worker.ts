// The core in a Dedicated Worker: answers the page's calls (`{ id, call, args }` -> `{ id, value }` or
// `{ id, error }`), hands on the session's reports (`{ said }`), and feeds the AudioWorklet over its own
// port. Which module it runs (core or player) is the page's choice, in the worker's URL.

import { unpack } from "./records";
import { failure } from "./errors";
import type { ForWords, Words } from "./letters";
import type { Nori as Core } from "./pkg/core";
import type { Nori as Player } from "./pkg/player";
import type { Beats, End } from "./rhythm";
import type { FromPage, FromWorker, Handed } from "./rpc";
import type { Heard, Message, Order, Report } from "./worklet";

function reply(message: FromWorker) {
  const bytes = "part" in message ? message.part : "said" in message ? message.said : "value" in message ? message.value : undefined;
  if (bytes instanceof Uint8Array && bytes.buffer instanceof ArrayBuffer) self.postMessage(message, { transfer: [bytes.buffer] });
  else self.postMessage(message);
}
/** The Web Lock a worker holds over the databases' files for its life. */
const FILES = "nori-files";
/** Interleaved frames pulled per message to the worklet. */
const CHUNK = 8192;

// Extend the generated API once, keeping the same receiver for wasm-bindgen's methods.
// `card_clock` is told apart from the module's own `card_heard`, which it calls.
const local = { audio, card_clock: hears, heard: diagnose, picture_kept: pictureKept };
export type WorkerCalls = typeof local;
let nori: Core & Partial<Player> & WorkerCalls;
// Only the player build installs playback callbacks.
let player: Player;
const isPlayer = (core: Core): core is Player => "turn" in core;
let worklet: MessagePort | undefined;
let timer: ReturnType<typeof setTimeout> | undefined;
let woken = false;
/** What the worklet was last told: the player holds (paused or stopped). */
let held = true;
// The worker's name says which module it runs (its address is the same for both, so it can be kept).
const plays = self.name === "player";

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
let resting: ReturnType<typeof setTimeout> | undefined;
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
    if (!got.ok || !player.singers_network(new Uint8Array(await got.arrayBuffer()))) throw new Error(`${got.status}`);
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
    listener.onmessage = (e: MessageEvent<Beats>) => {
      if ("failed" in e.data) return unheard(e.data.failed, e.data.never);
      reading--;
      player.end_read(e.data.key, e.data.intro, e.data.read);
      if (e.data.broke) return unheard(e.data.broke, false);
      if (reading === 0) resting = setTimeout(rest, REST);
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
  queueMicrotask(() => player.no_reader());
}

/** The worker that places the words of lyrics nobody timed, started with the first such song and let go when it has been
 * idle. */
let speller: Worker | undefined;
let spelled: ReturnType<typeof setTimeout> | undefined;
/** The song it was given last. */
let spelling = 0;

function spell(given: ForWords) {
  clearTimeout(spelled);
  spelling = given.song;
  if (!speller) {
    if ("dropped" in given) return;
    if (typeof Worker === "undefined") return unspelled("no workers in a worker", true);
    speller = new Worker(new URL("./letters.ts", import.meta.url), { type: "module" });
    speller.onmessage = ({ data }: MessageEvent<Words>) => {
      if ("failed" in data) return unspelled(data.failed, data.never);
      if ("taken" in data) return player.words_taken(data.song);
      if (data.song === spelling) spelled = setTimeout(spellerRests, REST);
      player.words_placed(data.song, data.placed);
    };
    speller.onerror = (e) => unspelled(e.message, false);
  }
  speller.postMessage(given, "x" in given ? [given.x.buffer] : []);
  if ("dropped" in given) spelled = setTimeout(spellerRests, REST);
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
  queueMicrotask(() => (never ? player.no_words() : player.words_placed(song, undefined)));
}

/** A module's glue in dist/pkg, from this worker's place in dist/assets. */
function pkg(name: string): string {
  return new URL(`../pkg/${name}.js`, self.location.href).href;
}

/** The player module, and the decoders' beside it if they came in time, as the page compiled them while they
 * downloaded. */
let hand: (h: Handed) => void = () => {};
const handed = new Promise<Handed>((r) => (hand = r));

const ready = (async () => {
  const t0 = performance.now();
  // The browser's own decoders, asked before the player starts: it decodes with them what they can.
  // dist/decoder.js, the very module the player's glue imports (so the codecs probed are its).
  const decoder = plays ? ((await import(/* @vite-ignore */ new URL("../decoder.js", self.location.href).href)) as typeof import("./decoder")) : undefined;
  const codecs = (await decoder?.probe(wake)) ?? [];
  const given = plays ? await handed : undefined;
  // The decoders no browser or not this one has. Without them (the network went away) the rest still plays.
  const beside = decoder?.codecsModule(given?.codecs).catch(() => {});
  // Start the core download alongside its glue. The page already compiled the player.
  const [m, module]: [typeof import("./pkg/player") | typeof import("./pkg/core"), WebAssembly.Module | Response] = await Promise.all([
    import(/* @vite-ignore */ pkg(given ? "player" : "core")),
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
  nori = Object.assign(await m.Nori.open((said: Uint8Array) => reply({ said }), wake, hear, spell), local);
  if (isPlayer(nori)) player = nori;
  reply({ ready: { ms: Math.round(performance.now() - t0), stored: nori.stored, player: plays, codecs } });
  void inPictures(picturesSwept);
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
  const bytes = new Uint8Array(await picked.slice(0, nori.picture_read_most()).arrayBuffer());
  const [name, png] = nori.picture_made(id, bytes);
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
  nori.profile_picture(id, name);
}

/** The calls after which a picture may be one no saved profile shows: one replaced (or not kept whole),
 * an icon changed, a profile removed. */
const DROPS_PICTURES = new Set<keyof typeof nori>(["picture_kept", "profile_icon", "profile_remove", "profile_place"]);

/** Removes the pictures no saved profile shows (the core's `pictures_unused`, which reads the profiles
 * written). */
async function picturesSwept() {
  const folder = await pictures();
  const names: string[] = [];
  for await (const name of (folder as unknown as Names).keys()) names.push(name);
  for (const name of nori.pictures_unused(names)) await folder.removeEntry(name).catch(() => {});
}

/** Hands sync the pictures picked here that the other devices have yet to get. */
async function picturesHanded() {
  for (const name of nori.pictures_unsent()) {
    const file = await (await pictures()).getFileHandle(name).then((f) => f.getFile(), () => undefined);
    if (file) nori.hand_picture(name, new Uint8Array(await file.arrayBuffer()));
  }
}
void ready.catch((err) => reply({ startupError: failure(err) }));

/** The pull buffer, kept between passes; a transferred one is detached (length 0) and so replaced. */
let out = new Float32Array(0);

/** Runs the engine, tops the worklet up, and comes back when the engine asks to. */
function pump() {
  if (!player) return;
  if (timer !== undefined) clearTimeout(timer);
  timer = undefined;
  let next = player.turn();
  order();
  if (!singers && player.wants_singers()) void tellSingers();
  while (worklet) {
    const channels = player.channels();
    if (channels === 0) break;
    if (out.length !== CHUNK * channels) out = new Float32Array(CHUNK * channels);
    const frames = player.pull(out);
    if (frames === 0) break;
    const pcm = frames === CHUNK ? out : out.slice(0, frames * channels);
    worklet.postMessage({ pcm, channels } satisfies Message, [pcm.buffer]);
    next = player.turn();
    order();
  }
  const nowHeld = !player.playing();
  if (worklet && nowHeld !== held) {
    held = nowHeld;
    worklet.postMessage({ held } satisfies Message);
  }
  stepping();
  // Fed and idle: the worklet's next report brings the next turn.
  if (next >= 0) timer = setTimeout(pump, Math.max(next, 1));
}

/** Hands the worklet what the engine's output told it. */
function order() {
  if (!worklet) return;
  const orders = player.orders();
  if (orders) for (const o of unpack<Order[]>(orders)) worklet.postMessage(o);
}

/** Who waits for the worklet's diagnostics. */
const diagnosing: ((h: Heard) => void)[] = [];

/** What the worklet heard, asked for once (null before there is a sound card). */
function diagnose(): Promise<Heard | null> {
  if (!worklet) return Promise.resolve(null);
  return new Promise((r) => {
    diagnosing.push(r);
    worklet!.postMessage({ diagnose: true } satisfies Message);
  });
}

/** The sound card's port and rate, from the page on the first Play, and its clock. */
function audio(port: MessagePort, rate: number, clock: CardClock) {
  player.set_card(rate);
  hears(clock);
  worklet = port;
  worklet.onmessage = ({ data }: MessageEvent<Report>) => {
    if ("heard" in data) return diagnosing.splice(0).forEach((r) => r(data.heard));
    const { played, frame, starts, runs, flushed } = data;
    if (flushed) player.flushed(played, frame, runs, flushed.dropped, flushed.flushes);
    else player.played(played, frame, runs);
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
  reply({ hears: true });
}

function hears({ context, at, ear, steady }: CardClock) {
  heardAt = performance.now();
  player.card_heard(context, at, ear, steady);
}

/** Keeps the sound card's clock known while devices play in step. */
function stepping() {
  const was = inStep;
  inStep = !!worklet && player.in_step();
  if (inStep && (!was || performance.now() - heardAt > HEARD_FOR)) askHeard();
}

self.onmessage = async ({ data }: MessageEvent<FromPage>) => {
  if ("handed" in data) return hand(data.handed);
  const { id, call, args } = data;
  try {
    await ready;
    const method = nori[call];
    if (typeof method !== "function") throw new Error(`no call ${call}`);
    const given = call.endsWith("_showing") ? [...args, (part: Uint8Array) => reply({ id, part })] : args;
    reply({ id, value: await Reflect.apply(method, nori, given) });
  } catch (err) {
    reply({ id, error: failure(err) });
    // A panic in Rust aborts the module: nothing it holds can be used any more.
    if (err instanceof WebAssembly.RuntimeError) reply({ crashed: String(err) });
  }
  if (DROPS_PICTURES.has(call)) void inPictures(picturesSwept).catch(() => {});
  pump();
};
