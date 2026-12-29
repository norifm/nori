// The page's line to the worker: calls answered by promise, the session's reports to whoever listens.
// The worker first runs the core module (sign-in, the library), so the first page comes quickly; once it
// shows, it is replaced in the background by one running the player module, which opens the same
// databases. Only one worker may hold them, so only one tab runs nori at a time (a Web Lock), and a
// worker that crashed is started again over the saved session.

import { connectPeer, stopWorker } from "./jamPeer";
import { RpcError } from "./errors";
import type { CardClock } from "./worker";

export type Said = { kind: string; [k: string]: unknown };
export type Heard = { played: number; dry: number; dryAt: number[]; peak: number; silences: [number, number][]; lastLoud: number; soundAt: number; freshAt: number };
/** A worker's build: the core, or the player with its compiled module. */
type Build = { kind: "core" } | { kind: "player"; module: WebAssembly.Module; codecs?: WebAssembly.Module };

/** Timings and what was heard, for a headless browser checking the page. */
export const facts: Record<string, unknown> = { shellMs: Math.round(performance.now()) };
(window as unknown as { nori: unknown }).nori = facts;

/** Where this tab's line to the worker is. Calls wait while a worker is on its way (booting, switching
 * to the player, restarting after a crash) and fail once none will come (another tab has nori). */
type Phase = "booting" | "lockedOut" | "core" | "switching" | "player" | "restarting" | "movedAway" | "failed";
let phase: Phase = "booting";
let workerFailure: unknown;

let worker: Worker;
let build: Build = { kind: "core" };
let calls = 0;
type Call = { call: string; args: unknown[]; done: (v: unknown) => void; failed: (e: Error) => void; part?: (v: unknown) => void };
const waiting = new Map<number, Call>();
/** Reads a new worker is asked again where the old one had not answered: they change nothing, and stand on
 * nothing asked before them. */
const ASKED_AGAIN = new Set([
  "read", "read_showing", "search_typed", "search_showing", "home_row_page_showing", "home_feed_showing", "mix_page_showing", "album_page_showing",
  "mixes", "queue_offer_kept", "queue_offer", "stats", "music_folders", "playlist_link_match",
]);
/** Counts the workers started: what a page asked one to keep for it (its place in a list), the next has not. */
export let workers = 0;
let opened!: () => void;
/** Settles when calls may go on; pending while a worker is on its way. */
let gate = new Promise<void>((r) => (opened = r));
/** The worker answering (or on its way) runs the player module. */
export let player = false;

/** Enters `p`: calls wait while a worker is on its way, and go on (or fail) once it is up (or none
 * will come). */
function enter(p: Phase) {
  const waits = p === "switching" || p === "restarting";
  if (waits && !(phase === "switching" || phase === "restarting")) gate = new Promise((r) => (opened = r));
  phase = p;
  if (!waits) opened();
}

/** A call that fails because nori runs in another tab. */
export class Elsewhere extends Error {}

/** For a call the page makes by itself (a report read, a lyric step): nothing to say once nori runs in
 * another tab; any other failure goes on. */
export function unlessElsewhere(e: unknown) {
  if (!(e instanceof Elsewhere)) throw e;
}

/** The calls not answered fail with `why`. */
function dropWaiting(why: () => Error) {
  for (const [, c] of waiting) c.failed(why());
  waiting.clear();
  answeredOne();
}

const listeners: ((s: Said) => void)[] = [];
const up: (() => void)[] = [];
const restarted: ((crash: boolean) => void)[] = [];

export function onSaid(f: (s: Said) => void) {
  listeners.push(f);
}

/** A `sync_index` that failed is said as the session's own index note says it (`indexStopped`). */
export function indexStopped(e: unknown) {
  if (e instanceof Elsewhere) return;
  const said: Said = { kind: "note", note: { what: "indexStopped", error: e instanceof RpcError ? e.failure : { kind: "other" } } };
  listeners.forEach((l) => l(said));
}

/** `f` runs once the player worker answers (the first time, and after a crash). */
export function onPlayerUp(f: () => void) {
  up.push(f);
}

/** `f` runs once another worker is up over the saved session: in place of one that crashed (`crash`), or of one
 * that did not start. */
export function onRestart(f: (crash: boolean) => void) {
  restarted.push(f);
}

/** What ended the last worker that crashed: its panic where it said one, else the error the page saw. */
export let lastCrash = "";
/** The panic the worker said last, before its module aborted. */
let panicked = "";

const lost: (() => void)[] = [];

/** `f` runs once no worker is left. A tab still holding the databases can try again. */
export function onLost(f: () => void) {
  lost.push(f);
}

const unopened: ((failure: RpcError) => void)[] = [];

/** `f` hears that a worker taking over could not open the profile (`failure.unopened`); that worker stays. */
export function onUnopened(f: (failure: RpcError) => void) {
  unopened.push(f);
}

/** Who waits for calls to be answered: every one, or all but those asked again of the next worker. */
let quiet: { reads: boolean; go: () => void }[] = [];
const over = (reads: boolean) => [...waiting.values()].every((c) => reads && ASKED_AGAIN.has(c.call));

function settled(reads = false): Promise<void> {
  return over(reads) ? Promise.resolve() : new Promise((go) => quiet.push({ reads, go }));
}

/** A call was answered or dropped. */
function answeredOne() {
  const go = quiet.filter((q) => over(q.reads));
  quiet = quiet.filter((q) => !go.includes(q));
  go.forEach((q) => q.go());
}

/** Starts a worker over `b`; resolves once it is up. */
function start(b: Build): Promise<void> {
  const w = new Worker(new URL("./worker.ts", import.meta.url), { type: "module", name: b.kind });
  worker = w;
  workers++;
  build = b;
  if (b.kind === "player") w.postMessage({ handed: { module: b.module, codecs: b.codecs } });
  let up = false;
  return new Promise((ready, failed) => {
    w.onerror = (e) => {
      if (!up) return failed(new Error(e.message));
      e.preventDefault();
      crashed(w, e.message);
    };
    w.onmessage = (e: MessageEvent) => {
      const m = e.data;
      if (m.jamPeer) return void connectPeer(w, m.jamPeer, m.offer, m.stun);
      if (m.ready) {
        facts[`${b.kind}Ms`] = m.ready.ms;
        facts.stored = m.ready.stored;
        if (m.ready.codecs) facts.codecs = m.ready.codecs;
        up = true;
        ready();
      } else if (m.startupError) {
        failed(new RpcError(m.startupError));
      } else if (m.panicked) {
        panicked = m.panicked;
      } else if (m.crashed) {
        crashed(w, m.crashed);
      } else if (m.hears) {
        tellHeard(w);
      } else if (m.said) {
        listeners.forEach((l) => l(m.said));
      } else if (m.id && m.part !== undefined) {
        waiting.get(m.id)?.part?.(m.part);
      } else if (m.id) {
        const c = waiting.get(m.id);
        waiting.delete(m.id);
        answeredOne();
        if (m.error !== undefined) {
          facts.error = m.error;
          c?.failed(new RpcError(m.error));
        } else c?.done(m.value);
      }
    };
  });
}

function send<T>(call: string, args: unknown[], transfer: Transferable[] = [], part?: (v: unknown) => void): Promise<T> {
  const id = ++calls;
  return new Promise((done, failed) => {
    waiting.set(id, { call, args, done: done as (v: unknown) => void, failed, part });
    try {
      worker.postMessage({ id, call, args }, transfer);
    } catch (e) {
      waiting.delete(id);
      answeredOne();
      failed(e);
    }
  });
}

/** Calls the worker's `call` with `args`; while the worker is being replaced, once it is. Fails when
 * another tab has nori. */
export async function ask<T = unknown>(call: string, ...args: unknown[]): Promise<T> {
  await callable();
  return send<T>(call, args);
}

/** Settles once calls may go to a worker; fails when none will come. One that did not start is tried again:
 * the network it loads over may be back. */
async function callable() {
  await gate;
  if (phase === "failed" && release && performance.now() - failedAt > REVIVE_MS) await revive();
  if (phase === "lockedOut" || phase === "movedAway") throw new Elsewhere("nori is open in another tab");
  if (phase === "failed") throw workerFailure;
}

/** Reads a page (`{ kind, ... }`) as its JSON. */
export async function read<T = Record<string, unknown>>(ask_: Record<string, unknown>): Promise<T> {
  return JSON.parse(await ask<string>("read", JSON.stringify(ask_)));
}

/** [`read`], telling `shown` each page as it comes: what is kept of it at once, a long playlist's first pages,
 * then the server's (the worker's `read_showing`). */
export function readShowing<T = Record<string, unknown>>(ask_: Record<string, unknown>, shown: (part: T) => void): Promise<T> {
  return askShowing<T>("read_showing", [JSON.stringify(ask_)], shown);
}

/** The worker's `call` (one ending in `_showing`), its JSON read; `shown` hears each answer before the last. */
export async function askShowing<T>(call: string, args: unknown[], shown: (part: T) => void): Promise<T> {
  await callable();
  let last: T;
  const answer = await send<string>(call, args, [], (p) => shown((last = JSON.parse(p as string) as T)));
  // Empty: the last one shown is the answer.
  return answer ? (JSON.parse(answer) as T) : last!;
}

/** The complete search view, with any earlier matches sent to the same caller. */
export async function searchShowing(query: string, shown: (json: string) => void): Promise<string> {
  await callable();
  return send<string>("search_showing", [query], [], (part) => shown(part as string));
}

/** The server's next page of the search's `kind`: its loading view on `shown`, then the page added. */
export async function searchMoreShowing(kind: string, shown: (json: string) => void): Promise<string> {
  await callable();
  return send<string>("search_more_showing", [kind], [], (part) => shown(part as string));
}

/** The files of each local profile's folder as last handed (`handFolder`), by the profile's id: every
 * worker that takes over is handed them all too, before it opens the profile. */
const folderFiles = new Map<string, unknown[]>();

/** Hands the worker the files of the folder local profile `id` reads (crates/web files.rs). */
export async function handFolder(id: string, files: unknown[]) {
  folderFiles.set(id, files);
  await ask("local_files", id, files);
}

/** Longest a new worker waits for a moment the old one has nothing left to answer, ms; not at all once a press
 * waits for it ([`playerUp`]). */
const SETTLE_MS = 6000;
/** Least time between two tries to start a worker after one did not, ms. */
const REVIVE_MS = 3000;
/** Longest the player waits for the decoders beside it (`codecs.wasm`) once its own module is here, ms. */
const CODECS_MS = 2000;
const after = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));
let hurry!: () => void;
const hurried = new Promise<void>((r) => (hurry = r));

/** Replaces the worker with one over `b` while calls wait: the old one answers what it was asked and
 * goes, the new one opens the profile signed in last. */
async function replace(b: Build, answered: boolean) {
  while (phase === "booting" || phase === "switching" || phase === "restarting") await gate;
  if (phase === "failed") throw workerFailure;
  if (phase !== "core" && phase !== "player") return;
  // Calls go on to the old worker until it has answered them all, or a slow server's answer would hold up
  // every page and press made meanwhile; for a while, as calls may never stop coming. What only reads is
  // asked again of the next one, so the rest are all it waits for then.
  if (answered) {
    await Promise.race([settled(), after(SETTLE_MS), hurried]);
    while (!over(true)) await settled(true);
  }
  if (phase !== "core" && phase !== "player") return replace(b, answered);
  enter(answered ? "switching" : "restarting");
  if (!answered) dropWaiting(() => new Error("the worker stopped"));
  const left = [...waiting];
  stopWorker(worker);
  try {
    await bring(b, left);
  } catch (e) {
    stopWorker(worker);
    player = false;
    // The next Play loads the player anew.
    switching = undefined;
    // The library stays usable without the player.
    if (b.kind === "player") {
      try {
        await bring({ kind: "core" }, left);
        const crash = !answered || crashedMeanwhile;
        crashedMeanwhile = false;
        enter("core");
        restarted.forEach((f) => f(crash));
        throw e;
      } catch (e2) {
        if (e2 === e) throw e;
        stopWorker(worker);
      }
    }
    // Said once one is up again.
    if (!answered) crashedMeanwhile = true;
    failed(e);
    throw e;
  }
  player = b.kind === "player";
  enter(b.kind);
  if (crashedMeanwhile) {
    crashedMeanwhile = false;
    if (!restart) restarted.forEach((f) => f(true));
  }
  if (player) {
    up.forEach((f) => f());
    // Here, not before: this worker stays, where a call on the core's would hold up the move or be cut.
    send("sync_index", []).catch(indexStopped);
  }
}

/** Starts a worker over `b` with the folders handed and the profile signed in last, and asks it the calls
 * `left` again. */
async function bring(b: Build, left: [number, Call][]) {
  await start(b);
  for (const handed of folderFiles) await send("local_files", handed);
  try {
    await send("resume", []);
  } catch (e) {
    // The profile did not open here: this worker stays, for Try Again to ask it, and the page says why.
    if (!(e instanceof RpcError && e.failure.unopened !== undefined)) throw e;
    unopened.forEach((f) => f(e));
  }
  for (const [id, c] of left) if (waiting.get(id) === c) worker.postMessage({ id, call: c.call, args: c.args });
  if (sound && b.kind === "player") await connectSound(sound());
}

let failedAt = 0;
/** No worker started: calls fail with `e` until one does ([`callable`]). */
function failed(e: unknown) {
  workerFailure = e;
  failedAt = performance.now();
  enter("failed");
  dropWaiting(() => e as Error);
  lost.forEach((f) => f());
}

let reviving: Promise<void> | undefined;
/** Starts the library's worker again after none did; [`failed`] again when it can't. */
function revive(): Promise<void> {
  return (reviving ??= (async () => {
    enter("restarting");
    try {
      await bring({ kind: "core" }, []);
      const crash = crashedMeanwhile;
      crashedMeanwhile = false;
      enter("core");
      restarted.forEach((f) => f(crash));
    } catch (e) {
      stopWorker(worker);
      failed(e);
    }
  })().finally(() => (reviving = undefined)));
}

let restart: Promise<void> | undefined;
/** A worker crashed while another was taking its place: said once that one is up. */
let crashedMeanwhile = false;

/** The worker `w` crashed (a panic in Rust aborts its module): another starts over the saved session. */
function crashed(w: Worker, why: string) {
  if (w !== worker) return;
  facts.crashes = ((facts.crashes as number) ?? 0) + 1;
  facts.crashed = why;
  // The page open: its kind and the opaque id of what it shows; not a search's typed words.
  const [top = "", arg = ""] = location.hash.replace(/^#\/?/, "").split("/");
  const page = !top ? "home" : top === "search" || !arg ? top : `${top} ${arg}`;
  lastCrash = `${panicked ? `${panicked}\n\n${why}` : why}\n\n## Page open\n${page}`;
  panicked = "";
  // Its module is gone: nothing it was asked is answered any more. A change of workers under way waits for
  // those answers, and goes on with a new worker without them.
  dropWaiting(() => new Error("the worker stopped"));
  if (restart || phase === "switching" || phase === "restarting") {
    crashedMeanwhile = true;
    return;
  }
  restart = replace(build, false)
    .then(() => restarted.forEach((f) => f(true)))
    .catch((e) => console.error("Could not restart the worker", e))
    .finally(() => (restart = undefined));
}

let switching: Promise<void> | undefined;

/** Moves to the player module, once. Its build is downloaded and compiled here while the core worker
 * goes on answering; then the core worker makes way for one over the compiled module. Started in the
 * background once the first page shows (`soon`); a Play before then waits for the same move, which no longer
 * waits for a quiet moment. */
export function playerUp(soon = false): Promise<void> {
  if (!soon) hurry();
  if (switching) return switching;
  switching = (async () => {
    // None at all: the library's comes back first.
    await callable();
    const t0 = performance.now();
    const compiled = (file: string) => WebAssembly.compileStreaming(fetch(new URL(`pkg/${file}`, document.baseURI)));
    // Without them the player starts all the same, and its worker loads them itself.
    const beside = compiled("codecs.wasm").catch(() => undefined);
    const module = await compiled("player.wasm");
    const codecs = await Promise.race([beside, after(CODECS_MS).then(() => undefined)]);
    facts.playerCompiledMs = Math.round(performance.now() - t0);
    const t1 = performance.now();
    await replace({ kind: "player", module, codecs }, true);
    facts.playerSwitchMs = Math.round(performance.now() - t1);
    facts.playerReadyAt = Math.round(performance.now());
  })().catch((e) => {
    switching = undefined;
    throw e;
  });
  return switching;
}

/** A line to the sound card: its port for the player worker, and the card's rate and clock. */
type Line = { port: MessagePort; rate: number; clock: () => CardClock };
/** Reads the sound card's clock, for the player worker. */
let cardClock: (() => CardClock) | undefined;
/** Tells the player worker what the sound card plays now, and again until its clock runs steady. */
function tellHeard(w: Worker) {
  if (!cardClock || w !== worker) return;
  const clock = cardClock();
  void send("card_heard", [clock]).catch(() => {});
  if (!clock.steady) setTimeout(tellHeard, 100, w);
}
/** Makes a new line to the sound card. */
let sound: (() => Line) | undefined;

function connectSound({ port, rate, clock }: Line) {
  cardClock = clock;
  return send("audio", [port, rate, clock()], [port]);
}

/** Joins the sound card to the player worker, now and after every restart. */
export async function soundTo(line: () => Line) {
  await playerUp();
  await connectSound(line());
  sound = line;
}

// ---- one tab ----

const LOCK = "nori-databases";
const tabs = new BroadcastChannel("nori-tabs");
/** Ends this tab's hold on the databases. */
let release: (() => void) | undefined;
const movedAway: (() => void)[] = [];

/** `f` runs when another tab took nori over: this one's worker has gone. */
export function onMovedAway(f: () => void) {
  movedAway.push(f);
}

/** Holds the databases for this tab until another asks for them (`take`); false, at once, when another
 * tab holds them. Asked and taken in one step, so two tabs opening together never both think them free. */
function hold(): Promise<boolean> {
  return new Promise((held, failed) => {
    navigator.locks.request(LOCK, { ifAvailable: true }, (lock) => {
      held(lock !== null);
      if (lock === null) return;
      return new Promise<void>((r) => (release = r));
    }).catch(failed);
  });
}

function releaseDatabases() {
  stopWorker(worker);
  player = false;
  release?.();
  release = undefined;
}

tabs.onmessage = async (e: MessageEvent) => {
  if (e.data !== "take" || !release) return;
  // Another tab wants nori: the session is saved and closed, the worker goes, the lock is let go.
  await ask("close").catch(() => {});
  // Boot may have failed and let go while the close waited for a worker.
  if (!release) return;
  releaseDatabases();
  enter("movedAway");
  dropWaiting(() => new Elsewhere("nori moved to another tab"));
  movedAway.forEach((f) => f());
};

/** Starts nori in this tab: false when another tab has it (then nothing starts). */
export async function boot(): Promise<boolean> {
  try {
    if (!(await hold())) {
      enter("lockedOut");
      return false;
    }
    await start({ kind: "core" });
  } catch (e) {
    releaseDatabases();
    failed(e);
    throw e;
  }
  enter("core");
  return true;
}

/** Takes nori over from the tab that has it: once that one let go, this page starts again. */
export async function takeOver(): Promise<void> {
  tabs.postMessage("take");
  await navigator.locks.request(LOCK, () => {});
  location.reload();
}

// ---- a page left for another ----

/** A browser may keep a page left for another frozen for Back, its connections open and nobody
 * answering: a jam's guests would wait for a host that is not there. While `connected`, such a page ends
 * as a closed tab does and starts again on Back. A frozen worker gets no turn to close them itself. */
export function endWhenLeft(connected: () => boolean) {
  let ended = false;
  addEventListener("pagehide", (e) => {
    if (!e.persisted || !connected()) return;
    ended = true;
    stopWorker(worker);
  });
  addEventListener("pageshow", () => ended && location.reload());
}
