// The installed plugins: what's on, each one's worker and sound stage, and what they answer. Loaded only
// once a plugin is installed, or by the Plugins page.

import { untrack } from "svelte";
import { SvelteMap } from "svelte/reactivity";
import { ask, onPlayerUp, onRestart, onSaid, unlessElsewhere, workers } from "../rpc";
import { player } from "../state/player.svelte";
import { pluginsChanged } from "../state/search.svelte";
import { sleeves } from "../state/sleeve.svelte";
import { slots } from "../state/slots.svelte";
import { refreshTheme } from "../state/theme.svelte";
import { ui } from "../state/ui.svelte";
import * as db from "./db";
import { overridesIn, type Call, type RowSet, type Start } from "./runner";
import { stageModule } from "./stage";
import type { Code, Installed, Read, Row, Value, Version, WebPlugin } from "./types";
import { numbers, Refused, witValue } from "./types";

/** What says a plugin is installed, read at the page's start so none costs nothing. */
const MARK = "nori-plugins";
const PROXY = new URL("plugin-http", document.baseURI).href;

export const anyInstalled = () => localStorage.getItem(MARK) === "1";

/** Whether this page's server carries requests to other sites: a plugin's, and the core's to a site a
 * browser won't read (a Spotify playlist's). */
export async function proxyAnswers() {
  const r = await fetch(`${PROXY}?ping`).catch(() => null);
  return r?.headers.get("X-Plugin-Http") === "1";
}

/** Longest a plugin may take over one call, ms: its requests wait 30 s at most. One that never returns is stopped. */
const CALL_MS = 60_000;

/** A running plugin's thread. */
class Running {
  private worker = new Worker(new URL("./runner.ts", import.meta.url), { type: "module" });
  private next = 1;
  private ended = false;
  private calls = new Map<number, { resolve(v: unknown): void; reject(e: Error): void }>();
  started: Promise<void>;
  /** Queue the current song after lifecycle.start, even while that call is still running. */
  songState: "starting" | "due" | "sent" = "starting";
  private startFailed!: (e: Error) => void;
  status = $state<Record<string, string>>({});
  shown = $state<Record<string, { shown: boolean; enabled: boolean }>>({});
  /** What the plugin says is true now, by row: a device's settings, a meter's level. */
  now = $state<Record<string, number>>({});
  overrides?: [string, string][];

  constructor(
    i: Installed,
    code: Code,
    data: Map<string, Uint8Array>,
    servers: string[],
    proxy: string | null,
    overridden: () => void,
    private timedOut: (worker: Running) => void,
  ) {
    const id = i.plugin.id;
    this.started = new Promise((started, failed) => {
      this.startFailed = failed;
      this.worker.onmessage = (e: MessageEvent) => {
        const m = e.data;
        if (m.started) started();
        else if (m.failed) failed(new Error(m.failed));
        else if (m.n) {
          const c = this.calls.get(m.n)!;
          this.calls.delete(m.n);
          if (m.error) c.reject(new Error(m.error));
          else c.resolve(m.value);
        } else if (m.set !== undefined) void db.put(id, m.set, m.value);
        else if (m.unset !== undefined) void db.drop(id, m.unset);
        else if (m.log) console.info(`[${id}]`, m.log);
        else if (m.notice) ui.say(m.notice.words);
        else if (m.status) this.status[m.status.row] = m.status.words;
        else if (m.shown) this.shown[m.shown.row] = m.shown;
        else if (m.now) for (const [row, v] of m.now as [string, number][]) this.now[row] = v;
        else if (m.overrides) {
          this.overrides = m.overrides;
          overridden();
        }
      };
    });
    const { plugin, values } = $state.snapshot(i);
    const start: Start = { code, net: plugin.net, servers, anyHost: !!i.anyHost, overrides: plugin.overrides, proxy, rows: plugin.rows, values, data };
    this.worker.postMessage(start);
    let up = false;
    void this.started.then(() => (up = true), () => (up = true));
    this.within(() => !up);
  }

  call<T>(at: Call["at"], call: string, ...args: unknown[]): Promise<T> {
    if (this.ended) return Promise.reject(new Error("the plugin stopped"));
    const n = this.next++;
    return new Promise<T>((resolve, reject) => {
      this.calls.set(n, { resolve: resolve as (v: unknown) => void, reject });
      this.worker.postMessage({ n, at, call, args } satisfies Call);
      this.within(() => this.calls.has(n));
    });
  }

  hook(event: { tag: string; val?: ReturnType<typeof song> }) {
    void this.call("hooks", "on", event).catch((e) => console.warn(`plugin hook: ${e}`));
  }

  /** Row `row` holds `value` now, for the calls after. */
  set(row: string, value: Value) {
    this.worker.postMessage({ row, value } satisfies RowSet);
  }

  /** Ends the worker when `waits` still holds after the longest a call takes. */
  private within(waits: () => boolean) {
    setTimeout(() => {
      if (!waits()) return;
      console.warn("a plugin did not answer: stopped");
      this.timedOut(this);
    }, CALL_MS);
  }

  /** Ends the worker: what it was asked and has not answered fails. */
  stop() {
    this.ended = true;
    this.worker.terminate();
    const stopped = new Error("the plugin stopped");
    this.startFailed(stopped);
    for (const c of this.calls.values()) c.reject(stopped);
    this.calls.clear();
  }
}

/** The plugin API's `song`, from the page's. */
function song(s: NonNullable<typeof player.song>) {
  return {
    id: s.id,
    title: s.title,
    artist: s.artist,
    artistId: s.artistId,
    artists: (s.artists ?? []).map((a) => ({ id: a.id || undefined, name: a.name })),
    album: s.album,
    albumId: s.albumId,
    cover: s.cover,
    duration: Math.round(s.duration),
    track: s.track ?? 0,
    disc: s.discNumber ?? 0,
    year: s.year ?? 0,
    genre: s.genre,
    starred: !!s.starred,
    external: !!s.isExternal,
    explicit: s.explicitStatus || "unknown",
    replayGain: s.replayGain && { trackDb: s.replayGain.trackGain, albumDb: s.replayGain.albumGain, trackPeak: s.replayGain.trackPeak, albumPeak: s.replayGain.albumPeak },
    bpm: s.bpm ?? 0,
    rating: s.userRating ?? 0,
  };
}

/** A call of the core's on a plugin that fills Home or Search (crates/web companions.rs). */
type PluginAsk = { id: number; plugin: string; call: "shelf" | "search"; arg: string };

type Sleeve = { tag: "still"; val: string } | { tag: "loop"; val: { video: string; poster?: string } };

class Plugins {
  installed = $state<Installed[]>([]);
  proxied = $state(false);
  /** The switch over every plugin (`pluginsOff`). */
  allOff = $state(false);
  /** The workers of the plugins on, starting or started; one that could not start has none. A page open as one
   * starts shows what it says. */
  private running = new SvelteMap<string, Running>();
  /** While saving an update, the list still shows the old manifest but the code may already be new. */
  private replacing = new Set<string>();
  /** Stages added to the worklet, as `id` at `version`: a worklet can't take a module away. */
  private added = new Set<string>();
  private loaded?: Promise<void>;
  /** The core's calls it still waits for, and by plugin the last of its queue: one at a time, as one given up
   * can only be left out before its plugin has it. */
  private wanted = new Set<number>();
  private queues = new Map<string, Promise<void>>();
  /** Settles once the plugins on at the page's start had theirs. */
  private begun: Promise<unknown> = Promise.resolve();
  /** What the core was last told they fill, and which worker's core. */
  private filled = "";
  /** The layer may already have reached this core during lifecycle.start. */
  private lastLayer = "";
  /** Startup can finish while a song's artwork is on the way. Reuse even empty answers. */
  private sleeveRequest?: { song: string; answers: WeakMap<Running, Promise<Sleeve | undefined>> };

  /** The list as kept, and everything that's on started. */
  load(): Promise<void> {
    return (this.loaded ??= (async () => {
      this.proxied = await proxyAnswers();
      this.allOff = JSON.parse(await ask<string>("settings", "pluginsOff")).pluginsOff === "true";
      this.installed = (await db.list()).sort((a, b) => (a.at ?? 0) - (b.at ?? 0));
      sleeves.failed = (id, status) => this.sleeveFailed(id, status);
      player.onCard = () => void this.stages();
      // The core keeps them in memory, and each worker has its own.
      onPlayerUp(() => this.told());
      onRestart(() => this.told());
      onSaid((s) => {
        if (s.kind === "pluginAsk") this.answer(s as unknown as PluginAsk);
        else if (s.kind === "pluginAskOver") this.wanted.delete(s.id as number);
      });
      $effect.root(() => {
        // Once a song: `player.song` is new on every refresh, and a new sleeve starts its loop again.
        const id = $derived(player.song?.key);
        $effect(() => {
          void id;
          untrack(() => void this.asked(player.song));
        });
        $effect(() => {
          const event = player.playing ? "playback-started" : "playback-paused";
          for (const r of untrack(() => this.withHooks())) r.hook({ tag: event });
        });
      });
      // Each on its own: one that hangs holds up no other, nor the page that turns it off.
      this.begun = Promise.all(this.installed.filter((i) => this.runs(i)).map((i) => this.begin(i)));
      void this.begun.then(() => {
        this.lay();
        void this.asked(player.song, true);
      });
      this.fill();
      await this.stages();
    })());
  }

  private runs = (i: Installed) => i.on && !this.allOff;

  find(id: string) {
    return this.installed.find((i) => i.plugin.id === id);
  }

  runningOf(id: string) {
    return this.running.get(id);
  }

  private withHooks() {
    return this.installed.filter((i) => this.runs(i) && i.plugin.points.includes("hooks")).flatMap((i) => this.runningOf(i.plugin.id) ?? []);
  }

  private needsWorker = (p: WebPlugin) => p.points.some((x) => x !== "sound-stage" && x !== "lifecycle") || (p.points.includes("lifecycle") && !p.stage);

  /** Starts `i`'s worker, if it has one. One that can't start stays installed and on, its worker gone. */
  private async begin(i: Installed) {
    const id = i.plugin.id;
    if (!this.needsWorker(i.plugin) || this.runningOf(id)) return;
    let worker: Running | undefined;
    try {
      const servers = i.plugin.net.includes("server") ? ask<string[]>("plugin_server_urls") : Promise.resolve([]);
      const [code, data, urls] = await Promise.all([db.code(id), db.data(id), servers]);
      // Moving a plugin keeps its installation. Replacing it invalidates a pending start.
      if (this.runningOf(id) || this.replacing.has(id) || this.find(id) !== i || !this.runs(i)) return;
      worker = new Running(i, code, data, urls, this.proxied ? PROXY : null, () => this.lay(), (r) => this.timedOut(id, r));
      this.running.set(id, worker);
      await worker.started;
      worker.songState = "due";
      if (i.plugin.points.includes("lifecycle")) await worker.call("lifecycle", "start");
      // Unless start set or cleared overrides, restore them without waiting for other plugins.
      if (!worker.overrides) {
        worker.overrides = overridesIn(data, i.plugin.overrides);
        if (worker.overrides.length) this.lay();
      }
    } catch (e) {
      // Stopped while it started (perhaps for another one): nothing failed.
      if (this.runningOf(id) !== worker) return;
      console.warn(`plugin ${id}: can't start: ${e}`);
      this.stop(id);
    }
  }

  /** Tells the core what the plugins running override, in their order: the last says. The page then wears the look in effect. */
  private lay() {
    const overrides = JSON.stringify(this.installed.flatMap((i) => this.runningOf(i.plugin.id)?.overrides ?? []));
    const layer = `${workers} ${overrides}`;
    if (layer === this.lastLayer) return;
    this.lastLayer = layer;
    void ask("plugin_overrides", overrides).then(refreshTheme).catch(unlessElsewhere);
  }

  /** Tells the core what the plugins on fill of Home and Search, where that is not what it holds or a row of one
   * was set (`moved`): Home is read again then, and Search loses the groups of those that went. */
  private fill(moved = false) {
    const on = this.installed.filter((i) => this.runs(i) && i.plugin.points.includes("slots")).map(({ plugin: p }) => ({
      plugin: p.id,
      name: p.name,
      shelves: $state.snapshot(p.shelves) ?? [],
      search: !!p.search,
      subsonic: !!p.permissions?.includes("Subsonic"),
    }));
    const running = on.filter((f) => f.shelves.length || f.search);
    if (!running.length && !this.filled) return;
    const slotsNow = JSON.stringify({ installed: this.installed.map((i) => i.plugin.id), running });
    const filled = `${workers} ${slotsNow}`;
    if (filled === this.filled && !moved) return;
    this.filled = filled;
    ask<string>("plugin_slots", slotsNow).then((search) => {
      slots.rev++;
      return pluginsChanged(search);
    }).catch(unlessElsewhere);
  }

  /** A worker's core that knows nothing of the plugins hears what they override and fill. */
  private told() {
    this.lay();
    this.fill();
  }

  /** Has the plugin named answer the core's call, after those before it. */
  private answer({ id, plugin, call, arg }: PluginAsk) {
    this.wanted.add(id);
    const turn = (this.queues.get(plugin) ?? Promise.resolve()).then(async () => {
      await this.begun;
      if (!this.wanted.has(id)) return;
      const items = await this.runningOf(plugin)?.call<{ tag: string; val: { id: string } }[]>("slots", call, arg).catch((e) => console.warn(`plugin ${call}: ${e}`));
      if (this.wanted.delete(id)) await ask("plugin_items", id, JSON.stringify(items ? items.map((i) => [i.tag, i.val.id]) : null));
    });
    this.queues.set(plugin, turn.catch(unlessElsewhere));
  }

  /** What's on, in the sound card, once there is one. */
  private async stages() {
    const card = player.card();
    if (!card) return;
    card.node.port.onmessage = (e) => console.warn(`plugin stage ${e.data.stageFailed}: ${e.data.error}`);
    const list = [];
    for (const i of this.installed) {
      if (!this.runs(i) || !i.plugin.stage) continue;
      const code = await db.code(i.plugin.id);
      const key = `${i.plugin.id}@${i.plugin.version}`;
      if (!this.added.has(key)) {
        const url = stageModule(key, code.js);
        const added = await card.ctx.audioWorklet.addModule(url).then(
          () => true,
          (e) => console.warn(`plugin stage ${key}: ${e}`),
        );
        URL.revokeObjectURL(url);
        if (!added) continue;
        this.added.add(key);
      }
      list.push({ id: key, cores: code.cores, numbers: numbers(i), lifecycle: i.plugin.points.includes("lifecycle") });
    }
    card.node.port.postMessage({ stages: list });
  }

  /** Asks the plugins with a sleeve for the song, and tells those listening that it changed. */
  private async asked(s: typeof player.song, starting = false) {
    if (sleeves.current?.song !== s?.key) sleeves.current = null;
    // Replacing a plugin clears its cover even if the new worker fails to start.
    let artwork = !starting || !sleeves.current;
    for (const i of this.installed) {
      if (!this.runs(i)) continue;
      const worker = this.runningOf(i.plugin.id);
      if (!worker || worker.songState === "starting" || (starting && worker.songState === "sent")) continue;
      worker.songState = "sent";
      if (i.plugin.points.includes("hooks")) worker.hook({ tag: "song-changed", val: s ? song(s) : undefined });
      if (i.plugin.points.includes("slots")) artwork = true;
    }
    if (s && artwork) await this.sleeve(s, starting);
  }

  /** The first sleeve an installed plugin gives for `s`, shown while it plays. */
  async sleeve(s: NonNullable<typeof player.song>, resume = false) {
    const answers = resume && this.sleeveRequest?.song === s.key
      ? this.sleeveRequest.answers
      : new WeakMap<Running, Promise<Sleeve | undefined>>();
    // A new pass takes priority over a late answer from the previous order.
    const request = (this.sleeveRequest = { song: s.key, answers });
    for (const i of this.installed) {
      if (!this.runs(i) || !i.plugin.points.includes("slots")) continue;
      const plugin = i.plugin.id;
      const worker = this.runningOf(plugin);
      if (worker?.songState !== "sent") continue;
      let pending = answers.get(worker);
      if (!pending) {
        pending = worker.call<Sleeve | undefined>("slots", "artwork", song(s)).catch((e) => {
          console.warn(`plugin artwork: ${e}`);
          return undefined;
        });
        answers.set(worker, pending);
      }
      const answer = await pending;
      if (request !== this.sleeveRequest || player.song?.key !== s.key) return null;
      if (!answer || !this.runs(i) || this.runningOf(plugin) !== worker) continue;
      sleeves.current = answer.tag === "loop" ? { plugin, song: s.key, video: answer.val.video, poster: answer.val.poster } : { plugin, song: s.key, still: answer.val };
      return sleeves.current;
    }
    return null;
  }

  private sleeveFailed(id: string, status: number) {
    const s = player.song;
    if (s?.key !== id) return;
    // Another worker may already be fetching a replacement for the same song.
    const failed = sleeves.current && this.runningOf(sleeves.current.plugin);
    if (failed) this.sleeveRequest?.answers.delete(failed);
    sleeves.current = null;
    for (const i of this.installed) if (this.runs(i) && i.plugin.points.includes("slots")) void this.runningOf(i.plugin.id)?.call("slots", "artworkFailed", song(s), status).catch(() => {});
  }

  /** What a package says of itself, nothing kept; refused when its plugin pinned another key than
   * `listed`'s (a file has none). */
  async read(pack: Uint8Array, listed?: Version): Promise<Read> {
    const { read } = await import("./install");
    const got = await read(pack, this.proxied, listed);
    if (!(await ask<boolean>("plugin_admits", this.find(got.plugin.id)?.key ?? "", got.key ?? ""))) throw new Refused("OtherKey");
    return got;
  }

  /** Keeps a package read, standing as the core says (`standing::installed_over`): an update keeps its
   * standing and values. Installing `fromFile` leaves its repo behind. */
  async install({ plugin, code, icon, readme, key }: Read, fromFile = false, anyHost = false) {
    const id = plugin.id;
    const had = this.find(id);
    const standing = had && JSON.stringify({ on: had.on, held: !!had.held, place: had.at ?? 0 });
    const next = Math.max(-1, ...this.installed.map((x) => x.at ?? 0)) + 1;
    const s = JSON.parse(await ask<string>("plugin_installed_over", standing ?? "", next)) as { on: boolean; held: boolean; place: number };
    this.stop(id);
    const i: Installed = { plugin, on: s.on, values: had ? $state.snapshot(had.values) : {}, icon, readme, held: s.held, fromFile, key: had?.key ?? key, at: s.place, anyHost };
    this.replacing.add(id);
    try {
      await db.saveCode(id, code);
      await db.save(i);
    } finally {
      this.replacing.delete(id);
    }
    this.installed = had ? this.installed.map((x) => (x.plugin.id === id ? i : x)) : [...this.installed, i];
    localStorage.setItem(MARK, "1");
    await this.apply(this.find(id)!);
  }

  /** The package at `url`, through this server when it carries requests. */
  async download(url: string): Promise<Uint8Array> {
    const r = this.proxied ? await fetch(`${PROXY}?to=${encodeURIComponent(url)}`, { headers: { "X-Plugin-Headers": "[]" } }) : await fetch(url);
    if (!r.ok) throw new Error(`HTTP ${r.status}`);
    return new Uint8Array(await r.arrayBuffer());
  }

  async setOn(id: string, on: boolean) {
    const i = this.find(id)!;
    i.on = on;
    await db.save($state.snapshot(i));
    await this.apply(i);
  }

  /** Starts or stops `i` as its switch says, then the sound and the sleeve follow. */
  private async apply(i: Installed) {
    const starting = this.runs(i);
    if (starting) await this.begin(i);
    else this.stop(i.plugin.id);
    await this.settled(starting);
  }

  private async settled(starting = false) {
    this.fill();
    await this.stages();
    await this.asked(player.song, starting);
  }

  /** The switch over every plugin: each one's own switch stays as it is. */
  async setAllOff(off: boolean) {
    await ask("setting", "pluginsOff", off ? "true" : "false");
    this.allOff = off;
    for (const i of this.installed) {
      // A replacement may have started while an earlier plugin was loading.
      if (this.find(i.plugin.id) !== i) continue;
      if (this.runs(i)) await this.begin(i);
      else this.stop(i.plugin.id);
    }
    await this.settled(!off);
  }

  async hold(id: string, held: boolean) {
    const i = this.find(id)!;
    i.held = held;
    await db.save($state.snapshot(i));
  }

  /** Moves plugin `id` by `by` places in the order they apply in. */
  async move(id: string, by: number) {
    const list = [...this.installed];
    const from = list.findIndex((i) => i.plugin.id === id);
    if (from < 0) return;
    const to = Math.min(Math.max(from + by, 0), list.length - 1);
    if (from === to) return;
    list.splice(to, 0, ...list.splice(from, 1));
    this.installed = list;
    for (const [at, i] of list.entries()) {
      i.at = at;
      await db.save($state.snapshot(i));
    }
    this.told();
    await this.stages();
  }

  async setRow(id: string, row: Row, value: Value) {
    const i = this.find(id)!;
    i.values[row.id] = value;
    await db.save($state.snapshot(i));
    if (!i.on) return;
    if (i.plugin.stage) player.card()?.node.port.postMessage({ numbers: { id: `${id}@${i.plugin.version}`, numbers: numbers(i) } });
    this.runningOf(id)?.set(row.id, value);
    if (i.plugin.points.includes("lifecycle")) await this.runningOf(id)?.call("lifecycle", "changed", row.id, witValue(row, value));
    if (i.plugin.shelves?.length) this.fill(true);
  }

  async act(id: string, row: string) {
    await this.runningOf(id)?.call("lifecycle", "action", row);
  }

  private timedOut(id: string, worker: Running) {
    if (this.runningOf(id) !== worker) return;
    const current = sleeves.current;
    this.stop(id);
    const s = player.song;
    if (s && current?.plugin === id && current.song === s.key) void this.sleeve(s, true);
  }

  private stop(id: string) {
    const worker = this.running.get(id);
    if (!worker) return;
    if (sleeves.current?.plugin === id) sleeves.current = null;
    this.running.delete(id);
    worker.stop();
    this.lay();
  }

  async remove(id: string) {
    this.stop(id);
    this.installed = this.installed.filter((i) => i.plugin.id !== id);
    await db.remove(id);
    if (this.installed.length === 0) localStorage.removeItem(MARK);
    await this.settled();
  }
}

export const plugins = new Plugins();
// For a check driving the page.
Object.assign(window, { plugins, player });
