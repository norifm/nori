// The player as the page shows it: what plays (this browser's playback, another device's while it plays,
// or a jam's), where it is, the lyrics, and the sound card. What plays and how is the session's (in the
// worker); this reads it and asks.

import { pack, unpack } from "../records";
import * as rpc from "../rpc";
import { ask, facts, unlessElsewhere } from "../rpc";
import workletUrl from "../worklet.ts?worker&url";
import { bound, library, type Starrable } from "./library.svelte";
import { held, heldPicture, sharePicture } from "./heldCover";
import { oneAtATime, PlaybackReads } from "./playback";
import { href } from "./route.svelte";
import { ui } from "./ui.svelte";
import { W } from "../words";
import type { CardClock } from "../worker";
import type { Kept, LibraryFilter, LyricsNow, Now, Playlist, Profile, Song, Whole } from "./types";

/** What a sound card adds to a browser's own latency, s, until the browser can tell: about what computers have. */
const CARD_LATENCY = 0.045;

/** `ctx`'s clock as the player worker takes it; it runs since its time `since`, s. The browser's own reading of
 * what is heard is exact to a fraction of a ms once it has run a while, where its latencies are a guess. */
function cardClock(ctx: AudioContext, since: number): CardClock {
  const now = performance.now();
  const ear = (ctx.baseLatency + (ctx.outputLatency || CARD_LATENCY)) * 1000;
  const heard = ctx.getOutputTimestamp?.();
  // Nothing before the first sound, and an old one after the card slept.
  if (heard?.contextTime && heard.performanceTime && now - heard.performanceTime < 1000) return { context: heard.contextTime * 1000, at: performance.timeOrigin + heard.performanceTime, ear, steady: heard.contextTime - since > 0.3 };
  // A browser without that reading, or whose card sleeps, has no better one to come.
  return { context: ctx.currentTime * 1000 - ear, at: performance.timeOrigin + now, ear, steady: !ctx.getOutputTimestamp || ctx.state !== "running" || ctx.currentTime - since > 2 };
}

/** Where the song was at a moment of the page's clock, and how fast it runs on from there (0: it holds). */
/** The place `ms` at `at` runs on at `pace` until `until` (page clock, ms). */
export type Anchor = { ms: number; at: number; pace: number; until: number; length: number };

/** Silence this long puts the sound card to sleep: awake, it wakes for every block, playing or not. */
const REST_AFTER_MS = 20_000;
/** A card that has not woken this long after it was asked to is the browser's to hold. */
const WAKE_MS = 1500;

type Control = "toggle" | "play_on" | "play_original" | "pause" | "jump" | "next" | "previous" | "seek" | "volume" | "wheel_seek" | "wheel_volume" | "shuffle" | "cycle_repeat" | "move_song";

class Player {
  now = $state.raw<Now | null>(null);
  anchor = $state.raw<Anchor>({ ms: 0, at: 0, pace: 0, until: 0, length: 0 });
  /** The same for the transition heard, on its outgoing song's clock. */
  mixAnchor = $state.raw<Anchor>({ ms: 0, at: 0, pace: 0, until: 0, length: 0 });
  /** What the lyrics view shows, the lyrics found among it, and the lit line and how much of it is sung. */
  lyrics = $state.raw<LyricsNow | null>(null);
  shown = $derived(this.lyrics?.state === "shown" ? this.lyrics : null);
  line = $state(-1);
  /** How much of the lit line is sung; -1 when its words do not light up one by one. */
  sung = $state(-1);
  /** How much of the lit line's backing vocals is sung, while its words light up. */
  backingSung = $state(0);
  /** The lines before the lit one still sung with it: each line, how much of it is sung (-1 for one lit whole) and of its backing vocals. */
  beside = $state.raw<[number, number, number][]>([]);
  /** The player worker answers (the core worker answers only the library before). */
  up = $state(false);
  /** Counts the player's workers: another starts after a crash. */
  workers = $state(0);
  /** Offer a manual start only when Data Saver deferred the download or automatic startup failed. */
  onDemand = $state(false);

  startSoon() {
    this.onDemand = !!(navigator as Navigator & { connection?: { saveData?: boolean } }).connection?.saveData;
    facts.playerEarly = !this.onDemand;
    if (this.onDemand) return;
    const go = () => void rpc.playerUp(true).catch((e) => {
      this.onDemand = true;
      console.error("Could not load the player", e);
    });
    if ("requestIdleCallback" in window) requestIdleCallback(go, { timeout: 2000 });
    else setTimeout(go, 200);
  }

  /** The session plays here and the browser holds the sound card until the page is clicked. */
  held = $state(false);

  song = $derived(this.now?.song ?? null);
  playing = $derived(this.now?.playing ?? false);
  /** The music moves now (playing, not waiting for bytes), heard here or only followed: the playing bars move
   * only then. */
  advancing = $derived(this.now?.state === "Playing" && !this.now?.buffering);
  /** Another device plays: the controls reach it, nothing plays here. */
  elsewhere = $derived(!!this.now?.device);

  /** The sound card, from the first Play: its context, and its worklet once added (when `made` settles). */
  private sound?: { ctx: AudioContext; made: Promise<void>; node?: AudioWorkletNode };
  /** Its time when it last began to run, s. */
  private runsSince = 0;
  /** The page put the sound card to sleep itself, or is waking it: the browser does not hold it. */
  private resting = false;
  private restAt?: ReturnType<typeof setTimeout>;
  /** Told when there is a sound card: plugins' sound stages go in it. */
  onCard: () => void = () => {};
  private reads = new PlaybackReads();
  /** `now` as last drawn, without its position: drawn again only when the rest changes. */
  private key = -1;

  /** Where the song is at `t` on the page's clock. */
  position(t = performance.now()): number {
    return this.placeOn(this.anchor, t);
  }

  /** Where the transition heard is, on its outgoing song's clock. */
  mixPosition(t = performance.now()): number {
    return this.placeOn(this.mixAnchor, t);
  }

  private placeOn(a: Anchor, t: number): number {
    return Math.max(0, Math.min(a.ms + (Math.min(t, a.until) - a.at) * a.pace, a.length || Infinity));
  }

  /** The sound card, once it is made. */
  card() {
    const s = this.sound;
    return s?.node ? { ctx: s.ctx, node: s.node } : null;
  }

  // Keep the choice in this tab. The browser may rotate device IDs between visits.
  output = $state.raw<MediaDeviceInfo | null>(null);
  outputMissing = $state(false);
  switchingOutput = $state(false);
  outputs = $state.raw<MediaDeviceInfo[] | null>(null);
  private outputRead = 0;

  /** A device change can also mean the browser revoked permission to use an output. */
  readOutputs = async () => {
    const read = ++this.outputRead;
    try {
      const devices = await navigator.mediaDevices.enumerateDevices();
      if (read !== this.outputRead) return;
      this.outputs = devices.filter((x) => x.kind === "audiooutput" && x.deviceId && x.label && x.deviceId !== "default");
      if (this.output && !devices.some((x) => x.deviceId === this.output?.deviceId)) this.lostOutput();
    } catch {
      // Enumeration is unavailable in some frames, even in a browser with setSinkId.
      if (read === this.outputRead) this.outputs = [];
    }
  };

  private lostOutput = () => {
    if (!this.output || this.outputMissing) return;
    this.outputMissing = true;
    // Never wake the default speakers after losing a named output. A guest must not pause the host.
    void this.sound?.ctx.suspend().catch(() => {});
    if (this.playing && !this.elsewhere && !this.now?.jam) void this.control("pause");
    if (!ui.output && !this.elsewhere) ui.say(W.outputLost);
  };

  async setOutput(next: MediaDeviceInfo | null) {
    if (this.switchingOutput || (!this.outputMissing && next?.deviceId === this.output?.deviceId)) return;
    this.switchingOutput = true;
    try {
      if (!this.sound && !(await this.soundCard(false))) return;
      const ctx = this.sound!.ctx as AudioContext & { setSinkId(id: string): Promise<void> };
      await ctx.setSinkId(next?.deviceId ?? "");
      this.outputRead++;
      this.output = next;
      const resume = this.outputMissing && this.sounding;
      this.outputMissing = false;
      if (next) {
        navigator.mediaDevices.addEventListener("devicechange", this.readOutputs);
        ctx.addEventListener("error", this.lostOutput);
      } else {
        navigator.mediaDevices.removeEventListener("devicechange", this.readOutputs);
        ctx.removeEventListener("error", this.lostOutput);
      }
      if (ui.toast === W.outputLost) ui.say("");
      if (resume) await ctx.resume();
    } catch {
      ui.say(W.outputFailed);
    } finally {
      this.switchingOutput = false;
    }
  }

  /** Gets audio ready before a playback command. The browser can resume it on a user gesture. */
  async soundCard(resume = true): Promise<boolean> {
    if (this.outputMissing) {
      ui.say(W.outputLost);
      return false;
    }
    try {
      if (!this.sound) {
        const ctx = new AudioContext({ latencyHint: "playback" });
        ctx.onstatechange = () => {
          if (ctx.state === "running") this.runsSince = ctx.currentTime;
          this.heldNow();
        };
        const made = this.attach(ctx).then((node) => {
          this.sound!.node = node;
          this.onCard();
        }).catch((e) => {
          this.sound = undefined;
          void ctx.close().catch(() => {});
          throw e;
        });
        this.sound = { ctx, made };
      }
      const { ctx, made } = this.sound;
      await Promise.all([made.then(() => this.playerBack()), resume && (this.resting || ctx.state !== "running") ? ctx.resume() : undefined]);
      this.restLater();
      return true;
    } catch (e) {
      this.audioFailed(e);
      return false;
    }
  }

  /** The player worker again where the library's took its place, as it does after one that would not start. */
  private async playerBack() {
    if (rpc.player) return;
    ui.say(W.loadingPlayer);
    await rpc.playerUp();
    if (ui.toast === W.loadingPlayer) ui.say("");
  }

  /** Adds the worklet to `ctx` and joins it to the player worker. */
  private async attach(ctx: AudioContext) {
    await ctx.audioWorklet.addModule(workletUrl);
    const node = new AudioWorkletNode(ctx, "nori-out", {
      outputChannelCount: [2],
      processorOptions: { diagnostics: navigator.webdriver },
    });
    node.connect(ctx.destination);
    facts.rate = ctx.sampleRate;
    // The sound card's clock, which the worklet's times are on.
    Object.defineProperty(facts, "audioTime", { get: () => ctx.currentTime, enumerable: true, configurable: true });
    if (!rpc.player) ui.say(W.loadingPlayer);
    // A new line each time the player worker starts (again, after a crash).
    await rpc.soundTo(() => {
      const line = new MessageChannel();
      node.port.postMessage(line.port1, [line.port1]);
      return { port: line.port2, rate: ctx.sampleRate, clock: () => cardClock(ctx, this.runsSince) };
    });
    if (ui.toast === W.loadingPlayer) ui.say("");
    return node;
  }

  private audioFailed(error: unknown) {
    if (error instanceof rpc.Elsewhere) return;
    console.warn("Browser audio setup failed", error);
    ui.say(W.playbackFailed({ kind: "output" }));
  }

  /** The browser holds the sound card while the session plays here. */
  private heldNow() {
    this.held = !this.outputMissing && !this.resting && this.sound?.ctx.state === "suspended" && this.now?.state === "Playing";
  }

  /** Something plays here, or may at any moment (a jam). */
  private get sounding() {
    const n = this.now;
    return !!n && !n.device && (n.state === "Playing" || !!n.jam);
  }

  /** The sound card sleeps once nothing has played here for a while. */
  private restLater() {
    clearTimeout(this.restAt);
    if (!this.sound || this.sounding) return;
    this.restAt = setTimeout(() => {
      const ctx = this.sound?.ctx;
      if (this.sounding || ctx?.state !== "running") return;
      this.resting = true;
      void ctx.suspend().catch(() => (this.resting = false));
    }, REST_AFTER_MS);
  }

  /** Wakes a sound card the page put to sleep, for music started without a click here (another device, a jam). */
  private wake() {
    const ctx = this.sound?.ctx;
    if (this.outputMissing || !this.resting || !ctx) return;
    const awake = () => {
      this.resting = false;
      this.heldNow();
    };
    void Promise.race([ctx.resume(), new Promise((done) => setTimeout(done, WAKE_MS))]).then(awake, awake);
  }

  /** A click anywhere lets a held sound card play. */
  unhold() {
    if (!this.outputMissing && this.held && this.sound?.ctx.state === "suspended") {
      void this.sound.ctx.resume().catch((e) => this.audioFailed(e));
    }
  }

  private async command<C extends rpc.Method>(call: C, args: rpc.Args<C>, audio: boolean, empty?: string, opening?: number): Promise<boolean> {
    if (audio && !(await this.soundCard())) return false;
    if (opening !== undefined && opening !== library.opened) return false;
    try {
      const result = await ask(call, ...args);
      if (opening !== undefined && opening !== library.opened) return false;
      await this.refresh();
      if (empty && result === 0) {
        ui.say(empty);
        return false;
      }
      return true;
    } catch (e) {
      if (!(e instanceof rpc.Elsewhere)) ui.say(W.playbackFailed(e));
      return false;
    }
  }

  /** Plays `songs` from `start`; `kind`, `id` and `source` name the page they are the list of. Call from a click. */
  play(songs: Song[], start: number, shuffle = false, kind = "", id = "", source?: string | null) {
    return this.command("play", [pack(songs), start, shuffle, kind, id, source ?? undefined], true);
  }

  enqueue(songs: Song[], next: boolean, profile?: string) {
    return this.command("enqueue", [pack(songs), next, profile], true, undefined, profile === undefined ? undefined : library.opened);
  }

  queuePlaylist(playlist: Playlist, profile: string, order?: { name: string; reversed: boolean }) {
    return this.command("queue_playlist", [pack(playlist), order?.name ?? "custom", !!order?.reversed, profile], true, W.nothingToPlay, library.opened);
  }

  async star(what: Starrable, id: string, source: Kept["source"], on: boolean) {
    await library.change({ kind: "star", what, id, source: source ?? undefined, on });
    await this.refresh();
  }

  /** A radio from `song`, in its source. */
  radio(song: Song) {
    return this.command("radio", [song.key], true, W.mixEmpty);
  }

  /** An instant mix from artist `id`, in `kept`'s source. */
  artistRadio(id: string, kept: Kept) {
    return this.command("artist_radio", [id, kept.source ?? null], true, W.mixEmpty);
  }

  /** An album, a playlist, everything an artist has in the library, or a genre's or decade's songs. */
  playWhole(kind: Whole | "genre" | "decade", id: string, shuffle: boolean, kept: Kept) {
    return this.command("play_whole", [kind, id, shuffle, kept.source ?? null, !!kept.mixed], true, W.nothingToPlay);
  }

  /** An album, a playlist, or everything an artist has, after the song playing (`next`) or at the end. */
  queueWhole(kind: Whole, id: string, next: boolean, kept: Kept) {
    return this.command("queue_whole", [kind, id, next, kept.source ?? null, !!kept.mixed], true, W.nothingToPlay);
  }

  /** The Library's Shuffle: random albums, each whole, or random songs of those the songs list keeps (`listed`). */
  shuffleLibrary(listed?: { favorites: boolean; filter: LibraryFilter }) {
    return this.command("shuffle_library", [listed ? pack(listed) : null], true, W.nothingToPlay);
  }

  /** One of the session's controls (`toggle`, `next`, `seek`, ...). */
  async control<C extends Control>(call: C, ...args: rpc.Args<C>) {
    const starts = (call === "toggle" && !this.playing) || call === "play_on" || call === "play_original" || call === "jump" || call === "next" || call === "previous";
    // Gone after a crash, the player comes back with the press that starts music.
    if (!rpc.player && !(starts && this.sound)) return;
    await this.command(call, args, starts && (!rpc.player || (!this.elsewhere && !this.now?.jam)));
  }

  /** Takes song `q` out of the queue and offers its undo for as long as the core keeps it. */
  async remove(q: { index: number; id?: string; key?: string; title?: string }) {
    if (!rpc.player) return;
    const ms = await ask("remove", q.index);
    await this.refresh();
    if (q.key) ui.offerUndo(W.removed(q.title ?? q.id ?? ""), q.key, ms);
  }

  /** Takes the `count` songs after the one heard out of the queue and offers their undo. */
  async clear(count: number) {
    if (!rpc.player) return;
    const ms = await ask("clear_upcoming");
    await this.refresh();
    ui.offerUndo(W.cleared(count), null, ms);
  }

  /** The undo offered: the songs go back where they were. */
  async putBack() {
    const u = ui.takeUndo();
    if (!u || !rpc.player) return;
    if (typeof u.id === "object" && u.id) await ask("dismiss_queue", u.id.previous, true);
    else await (u.id ? ask("put_back", u.id) : ask("put_back_cleared"));
    await this.refresh();
  }

  /** Takes back queue `id`, played before the one shown; the two swap. */
  async restoreQueue(id: number) {
    if (!rpc.player) return;
    ui.takeUndo();
    await ask("restore_queue", id);
    await this.refresh();
  }

  /** Lets go of queue `id`, played before the one shown, with its undo. */
  async dismissQueue(id: number) {
    if (!rpc.player) return;
    const ms = await ask("dismiss_queue", id, false);
    await this.refresh();
    ui.offerUndo(W.removed(W.previousQueue), { previous: id }, ms);
  }

  async seek(ms: number) {
    // Shown there at once; the session's answer follows.
    this.anchor = { ...this.anchor, ms, at: performance.now() };
    await this.control("seek", ms);
  }

  /** Seeks to `position` (0 to 1) of the mix between queue entries `from` and `to`; false when they no
   * longer follow each other. */
  async seekMix(from: number, to: number, position: number): Promise<boolean> {
    if (!rpc.player) return false;
    try {
      const moved = await ask("mix_seek", from, to, position);
      await this.refresh();
      return moved;
    } catch (e) {
      if (!(e instanceof rpc.Elsewhere)) ui.say(W.playbackFailed(e));
      return false;
    }
  }

  /** Reads what plays; draws it again only when more than the position moved. Read while another profile
   * opened, it is no one's, and the next read draws. */
  readonly refresh = oneAtATime(() => this.read());

  private async read() {
    if (!rpc.player) return;
    const got = await this.reads.read(library.rev, (request, held) => bound(() => ask("now", request, held, true)));
    if (!got) return;
    const { now: n, key } = got;
    const t = performance.now();
    const running = n?.state === "Playing" && !n.buffering;
    const fading = !running && (n?.fadingMs ?? 0) > 0;
    const until = running ? Infinity : t + (n?.fadingMs ?? 0);
    const a: Anchor = { ms: n?.positionMs ?? 0, at: t, pace: running || fading ? n!.pace || 1 : 0, until, length: (n?.song?.duration ?? 0) * 1000 };
    // The position as it runs on is kept unless it is off by more than a frame or two.
    const was = this.anchor;
    if (a.pace !== was.pace || a.until !== was.until || a.length !== was.length || Math.abs(this.position(t) - a.ms) > 40) this.anchor = a;
    if (n?.mix?.live) {
      // The mix clock follows playback speed, independent of the tempo of the song on screen.
      const pace = running || fading ? n.mix.speed : 0;
      const previous = this.mixAnchor;
      if (!this.now?.mix?.live || pace !== previous.pace || until !== previous.until || Math.abs(this.mixPosition(t) - n.mixMs) > 40) {
        this.mixAnchor = { ms: n.mixMs, at: t, pace, until, length: 0 };
      }
    }
    if (key === this.key) return;
    this.key = key;
    const [before, shown, cover] = [this.now?.id, this.now?.system, this.now?.song?.cover];
    this.now = n;
    if (this.sounding) this.wake();
    this.restLater();
    this.heldNow();
    // Its cover's address changes with the account's password.
    if (n?.id !== before || n?.system !== shown || n?.song?.cover !== cover) this.songChanged();
    // Music handed over from another device plays here: the sound card is made for it.
    if (n?.state === "Playing" && !n.device && !n.jam && !this.sound) void this.soundCard(false);
  }

  private songChanged() {
    const s = this.now?.system ? this.song : null;
    if ("mediaSession" in navigator) {
      // Give the system a URL for the same bytes the player shows so it need not fetch the share again.
      const show = (src?: string) => (navigator.mediaSession.metadata = s && new MediaMetadata({ title: s.title, artist: s.artist, album: s.album, artwork: src ? [{ src, sizes: "300x300" }] : [] }));
      const was = this.artwork;
      this.artwork = undefined;
      if (!s?.cover || !held(s.cover)) show(s?.cover && /^(https?:|blob:|data:)/i.test(s.cover) ? s.cover : undefined);
      else {
        // Returning to this song can reuse the same pending picture. Only update this visit's metadata.
        const pending = show();
        const cover = s.cover;
        void heldPicture(cover).then((blob) => {
          if (navigator.mediaSession.metadata !== pending) return;
          if (!blob) {
            if (sharePicture(cover)) show(cover);
            return;
          }
          this.artwork = URL.createObjectURL(blob);
          show(this.artwork);
        });
      }
      if (was) URL.revokeObjectURL(was);
    }
  }
  /** Covers are worth loading again: the system loads the one it shows by itself. */
  coversAgain() {
    this.songChanged();
  }

  /** The address made for the cover the system shows. */
  private artwork?: string;

  /** The lyrics views in sight: the session looks lyrics up only while one is. */
  private lyricsViews = 0;

  /** A lyrics view came in sight (`open`) or left it. */
  lyricsView(open: boolean) {
    this.lyricsViews += open ? 1 : -1;
    if (this.lyricsViews === (open ? 1 : 0)) this.tellLyrics();
  }

  /** Tells the session the song heard, while a lyrics view is in sight. */
  lyricsHeard() {
    if (this.lyricsViews > 0 && rpc.player) void ask("lyrics_heard", this.song?.key ?? null).catch(unlessElsewhere);
  }

  /** Tells the session the song heard and whether a lyrics view is in sight. */
  private tellLyrics() {
    if (!rpc.player) return;
    this.lyricsHeard();
    void ask("lyrics_view", this.lyricsViews > 0).catch(unlessElsewhere);
  }

  /** The lyrics' state now, lit; ms until it changes (0: not until the position jumps). */
  async lyricsStep(frameMs: number): Promise<number> {
    const s = unpack(await ask("lyrics_now", frameMs)) as { song: string; active: number; swept: boolean; sung: number; backing: number; held: [number, number, number][]; wait: number } | null;
    if (!s || s.song !== this.shown?.song) return 0;
    this.line = s.active;
    this.sung = s.swept ? s.sung : -1;
    this.backingSung = s.backing;
    if (this.beside.length || s.held.length) this.beside = s.held;
    facts.lyricLine = s.active;
    return s.wait;
  }

  /** Plays from lyric line `line`, lit at once (nothing for a jam guest who asks the host). */
  async tapLine(line: number) {
    const tap = unpack(await ask("lyrics_tap", line)) as { active: number; swept: boolean; ms: number } | null;
    if (!tap) return;
    facts.tapped = tap;
    this.line = tap.active;
    this.sung = tap.swept ? 0 : -1;
    this.backingSung = 0;
    this.beside = [];
    facts.lyricLine = tap.active;
    await this.refresh();
  }

  /** The song the worker last crashed on, and when (`performance.now()`). */
  private crashed: { song?: string | null; at: number } = { at: -Infinity };

  /** No worker plays: nothing does until the next press brings one back. */
  private gone() {
    this.up = false;
    this.key = -1;
    const ms = this.position();
    if (this.now && !this.now.device) this.now = { ...this.now, state: "Paused", playing: false, buffering: false, mix: null };
    this.anchor = { ...this.anchor, ms, at: performance.now(), pace: 0 };
  }

  /** Listens to the worker: the session's reports, what the sound card heard, a restart. */
  listen() {
    rpc.onPlayerUp(() => {
      this.up = true;
      this.workers++;
      if (this.lyricsViews > 0) this.tellLyrics();
      void this.refresh().catch(unlessElsewhere);
    });
    rpc.onLost(() => this.gone());
    rpc.onRestart((crash) => {
      if (crash) ui.say(W.restarted);
      // The library's worker alone came up.
      if (!rpc.player) return this.gone();
      // The player worker crashed and started again over the saved queue: it plays on if it played.
      // A song that crashed it moments ago too stays paused, or it would crash and start again without end.
      const [song, at, now] = [this.now?.id, this.position(), performance.now()];
      const again = !!song && song === this.crashed.song && now - this.crashed.at < 30_000;
      const was = this.now?.state === "Playing" && !again;
      this.crashed = { song, at: now };
      facts.restartedAt = { song, ms: Math.round(at) };
      void (async () => {
        if (song) await ask("carry_on", song, Math.round(at), was);
        if (this.lyricsViews > 0) this.tellLyrics();
        await this.refresh();
      })();
    });
    rpc.onSaid((s) => {
      if (s.kind === "lyrics") {
        if (s.song !== this.shown?.song) this.line = -1;
        this.lyrics = s;
        if (s.state === "shown") facts.lyrics = { song: s.song, lines: s.lyrics.lines.length, synced: s.lyrics.synced, timing: s.timing };
      } else if (s.kind === "note") {
        const n = s.note;
        if (n.what === "queued") ui.say(W.queued(n.songs, n.next));
        else if (n.what === "songsFailed") ui.say(W.songsFailed);
        else if (n.what === "starFailed") ui.say(W.starFailed(n.error));
        else if (n.what === "indexStopped") ui.say(W.indexStopped(n.error));
      } else if (s.kind === "settings") ui.settingsRev++;
      else if (s.kind === "reachable" && !s.ok) ui.say(W.offline);
      else if (s.kind === "signedOut") {
        const named = async (id: string) => {
          const profile = unpack<Profile>(await ask("profile", id));
          return profile.server || W.provider(profile.kind);
        };
        void ui.loginsRefused(s.profiles, named, s.needsAccount).then((id) => id && (location.hash = `${href("settings", "Servers")}/${encodeURIComponent(id)}`)).catch(unlessElsewhere);
      } else {
        if (s.kind === "playbackError") ui.say(W.playbackFailed(s.error));
        else if (s.kind === "waiting") ui.say(W.waitingForServer);
        else if (s.kind !== "engine" && s.kind !== "remote" && s.kind !== "starred" && s.kind !== "profile") return;
        void this.refresh().catch(unlessElsewhere);
      }
    });
    // What the sound card heard, asked for when read (the headless check's), so nothing is sent while playing.
    facts.heard = async () => {
      const heard = rpc.player ? await ask("heard") : null;
      return heard && { seconds: heard.played / (this.sound?.ctx.sampleRate ?? 48000), dry: heard.dry, dryAt: heard.dryAt, peak: heard.peak, silences: heard.silences, lastLoud: heard.lastLoud, soundAt: heard.soundAt, freshAt: heard.freshAt };
    };
    if ("mediaSession" in navigator) {
      const m = navigator.mediaSession;
      m.setActionHandler("play", () => void this.control("play_on"));
      m.setActionHandler("pause", () => void this.control("pause"));
      m.setActionHandler("nexttrack", () => void this.control("next"));
      m.setActionHandler("previoustrack", () => void this.control("previous"));
      m.setActionHandler("seekto", (d) => d.seekTime !== undefined && void this.seek(d.seekTime * 1000));
    }
    // A browser may close a page out of sight without a word: the queue is kept as it goes.
    const hide = () => rpc.player && void ask("hidden").catch(() => {});
    document.addEventListener("visibilitychange", () => {
      if (rpc.player) void ask("in_sight", !document.hidden).catch(() => {});
      if (document.hidden) hide();
    });
    addEventListener("pagehide", hide);
    // A song waiting for the server is asked for at once.
    addEventListener("online", () => rpc.player && void ask("network_back").catch(() => {}));
    addEventListener("pointerdown", () => this.unhold(), { capture: true });
    addEventListener("keydown", (e) => {
      const t = e.target as HTMLElement;
      // Space and the rest are the shortcuts' (shortcuts.svelte.ts). A dialog over the player (a sheet, the lyrics' source) closes itself on Escape, and only it.
      if (e.key === "Escape" && !t.closest?.("dialog") && ui.full) ui[ui.mix ? "mix" : "full"] = false;
    });
  }
}

export const player = new Player();

/** The lock screen's position, kept with what the page shows. */
$effect.root(() => {
  $effect(() => {
    const a = player.anchor;
    const n = player.now;
    if (!("mediaSession" in navigator)) return;
    navigator.mediaSession.playbackState = n?.system ? (n.playing ? "playing" : "paused") : "none";
    if (n?.system && a.length > 0) {
      try {
        navigator.mediaSession.setPositionState({ duration: a.length / 1000, position: Math.min(player.position(), a.length) / 1000, playbackRate: a.pace || 1 });
      } catch {
        // A position past the length while a song changes.
      }
    }
  });
});
