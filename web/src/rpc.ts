// The page's line to the worker: calls answered by promise, the session's reports to whoever listens.
// The worker first runs the core module (sign-in, the library), so the first page comes quickly; once it
// shows, it is replaced in the background by one running the player module, which opens the same
// databases. Only one worker may hold them, so only one tab runs nori at a time (a Web Lock), and a
// worker that crashed is started again over the saved session.

import { connectPeer, stopWorker } from "./jamPeer";
import { pack, unpack } from "./records";
import { RpcError, type Failure } from "./errors";
import type { Nori } from "./pkg/player";
import type { Album, Artist, Decade, Directory, Folder, Found, Genre, LibraryFilter, LyricsNow, MixPage, Playlist, ScopeRead, Song, Station } from "./state/types";
import type { SyncEventSaid } from "./words";
import type { CardClock, WorkerCalls } from "./worker";

/** Session messages from crates/web's play.rs, sync.rs and companions.rs. */
export type PluginAsk = { kind: "pluginAsk"; id: number; plugin: string; call: "shelf" | "search"; arg: string };
type Note =
  | { what: "queued"; songs: number; next: boolean }
  | { what: "songsFailed" | "starFailed" | "indexStopped"; error: Failure }
  | { what: "nothingToPlay" | "nothingToPutBack" | "other" };
type Said =
  | { kind: "engine" | "waiting" | "remote" | "starred" | "profile" | "settings" }
  | { kind: "signedOut"; profiles: string[]; needsAccount: string[] }
  | { kind: "playbackError"; song: string | null; error: Failure }
  | { kind: "note"; note: Note }
  | { kind: "reachable"; ok: boolean }
  | { kind: "jamEnded"; host: string | null }
  | { kind: "volume"; volume: number }
  | ({ kind: "lyrics" } & LyricsNow)
  | ({ kind: "sync" } & ({ event: SyncEventSaid } | { profiles: "Same" | "Edited" | "Switched" } | { changed: true }))
  | PluginAsk
  | { kind: "pluginAskOver"; id: number };

type Calls = Omit<Nori, "free" | "stored"> & WorkerCalls;
type Name = keyof Calls & string;
type Showing = Extract<Name, `${string}_showing`>;
type PageParts = {
  album_page_showing: { albums: Album[] };
  home_row_page_showing: { albums: Album[] } | { playlists: Playlist[] } | { songs: Song[] };
};
type Paged = keyof PageParts;
export type Method = Exclude<Name, Showing>;
// The worker supplies the callback for a streaming call.
export type Args<C extends Name> = C extends Showing ? Parameters<Calls[C]> extends [...infer A, unknown] ? A : never : Parameters<Calls[C]>;
type Result<C extends Name> = Awaited<ReturnType<Calls[C]>>;
type Request = { [C in Name]: { call: C; args: Args<C> } }[Name];
export type Handed = { module: WebAssembly.Module; codecs?: WebAssembly.Module };
type Build = { kind: "core" } | ({ kind: "player" } & Handed);
export type FromPage = { handed: Handed } | ({ id: number } & Request);
export type FromWorker =
  | { ready: { ms: number; stored: boolean; player: boolean; codecs: string[] } }
  | { startupError: Failure } | { panicked: string } | { crashed: string } | { said: Uint8Array }
  | { jamPeer: MessagePort; offer?: string; stun: string } | { hears: true }
  | { id: number; part: Uint8Array } | { id: number; error: Failure } | { id: number; value: unknown };

/** Timings and what was heard, for a headless browser checking the page. */
export const facts: Record<string, unknown> = { shellMs: Math.round(performance.now()) };
Object.assign(window, { nori: facts });

/** Where this tab's line to the worker is. Calls wait while a worker is on its way (booting, switching
 * to the player, restarting after a crash) and fail once none will come (another tab has nori). */
type Phase = "booting" | "lockedOut" | "core" | "switching" | "player" | "restarting" | "movedAway" | { failed: unknown; at: number };
let phase: Phase = "booting";

let worker: Worker;
let build: Build = { kind: "core" };
let calls = 0;
type Call = { call: Name; args: unknown[]; done: (v: unknown) => void; failed: (e: unknown) => void; part?: (bytes: Uint8Array) => void };
const waiting = new Map<number, Call>();
/** Reads a new worker is asked again where the old one had not answered: they change nothing, and stand on
 * nothing asked before them. */
const ASKED_AGAIN = new Set<Name>([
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
function dropWaiting(why: () => unknown) {
  for (const [, c] of waiting) c.failed(why());
  waiting.clear();
  answeredOne();
}

function channel<T = void>() {
  const listeners: ((value: T) => void)[] = [];
  return {
    on: (listen: (value: T) => void) => { listeners.push(listen); },
    emit: (value: T) => { for (const listen of listeners) listen(value); },
  };
}

const { on: onSaid, emit: say } = channel<Said>();
const { on: onPlayerUp, emit: playerReady } = channel();
const { on: onRestart, emit: restarted } = channel<boolean>();
/** Told once no worker is left. A tab still holding the databases can try again. */
const { on: onLost, emit: lost } = channel();
const { on: onUnopened, emit: unopened } = channel<RpcError>();
const { on: onMovedAway, emit: movedAway } = channel();
export { onSaid, onPlayerUp, onRestart, onLost, onUnopened, onMovedAway };

/** A `sync_index` failure is reported like the session's own index note. */
export function indexStopped(e: unknown) {
  if (!(e instanceof Elsewhere)) say({ kind: "note", note: { what: "indexStopped", error: e instanceof RpcError ? e.failure : { kind: "other" } } });
}

/** What ended the last worker that crashed: its panic where it said one, else the error the page saw. */
export let lastCrash = "";
let panicked = "";

/** Who waits for calls to be answered: every one, or all but those asked again of the next worker. */
let quiet: { reads: boolean; go: () => void }[] = [];
function over(reads: boolean) {
  if (!reads) return waiting.size === 0;
  for (const c of waiting.values()) if (!ASKED_AGAIN.has(c.call)) return false;
  return true;
}

function settled(reads = false): Promise<void> {
  return over(reads) ? Promise.resolve() : new Promise((go) => quiet.push({ reads, go }));
}

/** A call was answered or dropped. */
function answeredOne() {
  if (!quiet.length) return;
  quiet = quiet.filter(({ reads, go }) => {
    if (!over(reads)) return true;
    go();
    return false;
  });
}

/** Starts a worker over `b`; resolves once it is up. */
function start(b: Build): Promise<void> {
  const w = new Worker(new URL("./worker.ts", import.meta.url), { type: "module", name: b.kind });
  worker = w;
  workers++;
  build = b;
  if (b.kind === "player") w.postMessage({ handed: b } satisfies FromPage);
  let up = false;
  return new Promise((ready, failed) => {
    w.onerror = (e) => {
      if (!up) return failed(new Error(e.message));
      e.preventDefault();
      crashed(w, e.message);
    };
    w.onmessage = ({ data: m }: MessageEvent<FromWorker>) => {
      if ("jamPeer" in m) {
        void connectPeer(w, m.jamPeer, m.offer, m.stun);
      } else if ("ready" in m) {
        facts[`${b.kind}Ms`] = m.ready.ms;
        facts.stored = m.ready.stored;
        facts.codecs = m.ready.codecs;
        up = true;
        ready();
      } else if ("startupError" in m) {
        failed(new RpcError(m.startupError));
      } else if ("panicked" in m) {
        panicked = m.panicked;
      } else if ("crashed" in m) {
        crashed(w, m.crashed);
      } else if ("hears" in m) {
        tellHeard(w);
      } else if ("said" in m) {
        say(unpack<Said>(m.said));
      } else if ("part" in m) {
        waiting.get(m.id)?.part?.(m.part);
      } else {
        const c = waiting.get(m.id);
        waiting.delete(m.id);
        answeredOne();
        if ("error" in m) {
          facts.error = m.error;
          c?.failed(new RpcError(m.error));
        } else c?.done(m.value);
      }
    };
  });
}

function send<C extends Name>(call: C, args: Args<C>, transfer: Transferable[] = [], part?: (bytes: Uint8Array) => void): Promise<Result<C>> {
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
export async function ask<C extends Method>(call: C, ...args: Args<C>): Promise<Result<C>> {
  await callable();
  // The player creates a fresh song buffer for each command. Other callers may reuse theirs.
  const data = args[0];
  const move = (call === "play" || call === "enqueue") && data instanceof Uint8Array && data.buffer instanceof ArrayBuffer;
  return send(call, args, move ? [data.buffer] : []);
}

/** Return this from a Svelte effect to ignore an answer after its inputs change or the view closes. */
export function latest<T>(request: Promise<T>, apply: (value: T) => void, failed?: (error: unknown) => void) {
  let active = true;
  void request.then((value) => active && apply(value), failed && ((error) => active && failed(error)));
  return () => { active = false; };
}

/** Settles once calls may go to a worker; fails when none will come. One that did not start is tried again:
 * the network it loads over may be back. */
async function callable() {
  await gate;
  if (typeof phase === "object" && release && performance.now() - phase.at > REVIVE_MS) await restoreCore([]);
  if (phase === "lockedOut" || phase === "movedAway") throw new Elsewhere("nori is open in another tab");
  if (typeof phase === "object") throw phase.failed;
}

type HistoryPlace = { startedMs: number; row: number };
type Disc = { disc: number; headed: boolean; title: string; songs: number[]; lines: string[] };
type ShelfItems = Found & { genres: Genre[]; decades: Decade[] };
export type LibraryShelf = { section: string; covers: string[][] } & {
  [K in keyof ShelfItems]: { kind: K; items: ShelfItems[K] }
}[keyof ShelfItems];

/** Decoded pages from crates/web/src/pages.rs. The request chooses the result, including streamed parts. */
export type Pages = {
  album: { album: Album; songs: Song[]; seconds: number; discs: Disc[]; quality: string | null };
  artist: { artist: Artist; picture: string | null; albums: Album[]; songs: Song[]; few: number; groups: { kind: string; albums: number[] }[]; releaseSongs: number | null; filling: boolean };
  artistAbout: { biography: string | null; lastFm: string | null; musicbrainz: string | null; similar: Artist[] };
  /** `profile`: the one it was read in, as a queue action can reach the worker after another opened. */
  playlist: { profile: string; m3u: boolean; note: string | null; playlist: Playlist; songs: Song[]; seconds: number; total: number; filling: boolean; imported: boolean };
  folder: Directory;
  folderAhead: Directory | null;
  starred: Found;
  stations: { stations: Station[] };
  folders: { folders: Folder[] };
  browse: { genres: Genre[]; decades: Decade[] };
  history: { songs: (Song & { startedMs?: number })[]; next: HistoryPlace | null };
  albums: { albums: Album[]; next: number | null } | null;
  songs: { songs: Song[]; exhausted: boolean };
  artists: { artists: Artist[] };
  playlists: { playlists: Playlist[] };
  genres: { genres: Genre[] };
  decades: { decades: Decade[] };
  library: LibraryShelf[];
  genre: ScopeRead;
  decade: ScopeRead;
};

type Sorted = { sort?: string; reversed?: boolean };
type LibraryPage = Sorted & { sort: string; filter?: LibraryFilter; favorites?: boolean };
export type ScopeRequest = { kind: "genre"; name: string; songs?: boolean } | { kind: "decade"; start: number; songs?: boolean };
export type DetailRequest = { id: string; source?: string | null } & (
  | { kind: "album" | "artist"; mixed?: never }
  | { kind: "playlist"; mixed?: boolean }
);
/** The discriminant matches the Rust page request in crates/web/src/pages.rs. */
export type PageRequest =
  | DetailRequest
  | { kind: "artistAbout" | "folder" | "folderAhead"; id: string; source?: string | null }
  | { kind: "starred" | "stations" | "folders" | "browse" }
  | { kind: "history"; after?: HistoryPlace | null }
  | ({ kind: "albums"; size: number; offset: number } & LibraryPage)
  | ({ kind: "songs"; offset?: number; scope?: LibraryFilter } & LibraryPage)
  | ({ kind: "artists"; scope?: LibraryFilter } & Sorted)
  | ({ kind: "playlists" | "genres" | "decades" } & Sorted)
  | ({ kind: "library"; seed?: number } & Sorted)
  | ScopeRequest;

/** Pass `shown` to see cached data and partial lists while the server is answering. */
export function read<P extends PageRequest>(page: P, shown?: (part: Pages[P["kind"]]) => void): Promise<Pages[P["kind"]]> {
  const bytes = pack(page);
  return shown ? askShowing("read_showing", [bytes], shown) : ask("read", bytes).then(unpack<Pages[P["kind"]]>);
}

/** The page owns each buffer as soon as the worker sends it. */
export async function stream<C extends Showing>(call: C, args: Args<C>, part: (bytes: Uint8Array) => void): Promise<Result<C>> {
  await callable();
  return send(call, args, [], part);
}

/** The worker streams each page once. Advance only after it confirms the final page. */
export async function paged<C extends Paged>(call: C, args: Args<C>, shown: (part: PageParts[C]) => void) {
  let last: PageParts[C] | undefined;
  const more = await stream(call, args, (p) => shown((last = unpack<PageParts[C]>(p))));
  return last && more !== undefined ? { ...last, more } : null;
}

export type HomeFeed = { shelves: (Found & { title: string })[]; places: ["row" | "feed", number][] };
export const homeFeed = (shown: (feed: HomeFeed) => void) => askShowing<HomeFeed>("home_feed_showing", [], shown);
export const mixPage = (id: string, shown: (page: MixPage | null) => void) => askShowing<MixPage | null>("mix_page_showing", [id], shown);

/** Tell the page each view as it comes. An empty answer means it already has the last view. */
export async function askShowing<T>(
  ...[call, args, shown]: { [C in Exclude<Showing, Paged>]: [call: C, args: Args<C>, shown: (part: T) => void] }[Exclude<Showing, Paged>]
): Promise<T> {
  let last: T;
  const answer = await stream(call, args, (p) => shown((last = unpack<T>(p))));
  return answer.length ? unpack<T>(answer) : last!;
}

/** The files of each local profile's folder as last handed (`handFolder`), by the profile's id: every
 * worker that takes over is handed them all too, before it opens the profile. */
const folderFiles = new Map<string, Args<"local_files">[1]>();

/** Hands the worker the files of the folder local profile `id` reads (crates/web files.rs). */
export async function handFolder(id: string, files: Args<"local_files">[1]) {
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
  if (typeof phase === "object") throw phase.failed;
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
    if (!answered) crashedMeanwhile = true;
    // The library stays usable without the player.
    if (b.kind === "player") await restoreCore(left, e);
    else failed(e);
    throw e;
  }
  player = b.kind === "player";
  enter(b.kind);
  if (crashedMeanwhile) {
    crashedMeanwhile = false;
    if (!restart) restarted(true);
  }
  if (player) {
    playerReady();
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
    unopened(e);
  }
  for (const [id, c] of left) if (waiting.get(id) === c) worker.postMessage({ id, call: c.call, args: c.args });
  if (sound && b.kind === "player") await connectSound(sound());
}

/** No worker started: calls fail with `e` until one does ([`callable`]). */
function failed(e: unknown) {
  enter({ failed: e, at: performance.now() });
  dropWaiting(() => e);
  lost();
}

/** Restore the library after a failed player switch, or retry after a worker failed to start. */
async function restoreCore(left: [number, Call][], originalError?: unknown) {
  enter("restarting");
  try {
    await bring({ kind: "core" }, left);
    const crash = crashedMeanwhile;
    crashedMeanwhile = false;
    enter("core");
    restarted(crash);
  } catch (e) {
    stopWorker(worker);
    failed(originalError ?? e);
  }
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
    .then(() => restarted(true))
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
  void send("card_clock", [clock]).catch(() => {});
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
  movedAway();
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
