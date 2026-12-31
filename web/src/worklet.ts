// The sound card: plays the interleaved chunks the worker sends over this node's port, does what the
// engine's output tells it (pause, resume, flush, fade), and says how many frames it played and dropped
// so the engine knows what was heard. Nothing here decides anything.

import { wasi } from "./plugins/wasi.ts";

declare abstract class AudioWorkletProcessor {
  readonly port: MessagePort;
  constructor();
}
declare function registerProcessor(name: string, processor: unknown): void;
declare const sampleRate: number;
declare const currentTime: number;
declare const currentFrame: number;
declare const noriStages: Record<string, (core: (name: string) => WebAssembly.Module | undefined, imports: unknown, make: unknown) => Promise<{ soundStage: Stage["calls"]; lifecycle: { start(): void } }>>;

/** Frames between reports to the worker, which tops the music up at each (it keeps a second here, `play.rs`'s
 * `AHEAD_MS`): the worker sleeps for half a second at a time. */
const REPORT = sampleRate / 2;
/** Frames held before playing starts, and again after running dry: a little slack for the worker. */
const START = 4096;
/** The fade a pause, a resume or a flush makes so nothing clicks, per frame (15 ms). */
const EDGE_STEP = 1 / (0.015 * sampleRate);
/** How far the listener's volume moves per frame toward where it was set: a whole turn in 30 ms, so a
 * dragged slider does not click. */
const VOLUME_STEP = 1 / (0.03 * sampleRate);

/** A plugin's sound stage from the page: its module was added by that id (`plugins/stage.ts`). */
type StageSpec = { id: string; cores: Record<string, Uint8Array>; numbers: number[]; lifecycle: boolean };
type Stage = { id: string; calls: { configure(format: unknown, inputs: unknown): void; process(samples: Float32Array): Float32Array } };
type PageMessage = MessagePort | { stages: StageSpec[] } | { numbers: { id: string; numbers: number[] } };

const inputs = (rows: number[]) => ({ rows: Float64Array.from(rows), volumeDb: 0, route: "speaker" });

type Chunk = { pcm: Float32Array; channels: number };
/** From the engine's output: stop where it is keeping the music held, go on from there, drop the music
 * held (answered with the frames dropped), fade to `to` over `ms` (from `from`, or where it is), or the
 * listener's volume. A resume told `at` plays the next frame of the music at that frame of the sound card's
 * clock and every one after it in turn: what comes too late is passed over, not played late. */
export type Order = { do: "pause" } | { do: "resume"; at?: number | null } | { do: "flush" } | { do: "ramp"; from: number | null; to: number; ms: number } | { do: "volume"; level: number };
/** From the worker: music, an order, whether the player is holding (paused or stopped: running out is
 * no fault), or a request for the diagnostics. */
export type Message = Chunk | Order | { held: boolean } | { diagnose: true };

/** What the page's check reads: the dry spells, the peak, the silences and the sound card's clock at
 * the moments that matter. */
type Diagnostics = {
  /** Times the music ran out while playing, and the seconds played at the first of them. */
  dry: number;
  dryAt: number[];
  peak: number;
  /** Silent frames in a row now, and the last silences over 20 ms as [seconds played at their start, ms
   * long]: a gap between songs shows. */
  quiet: number;
  silences: [number, number][];
  /** On the sound card's clock: the last frame with sound, the first after more than 10 ms without, and
   * the first frame played after the last flush. */
  lastLoud: number;
  soundAt: number;
  freshAt: number;
  fresh: boolean;
  /** Plugins' sound stages: the frames through them, how much they moved the sound (the sum of each
   * frame's change over both channels), and the peak each channel left them at. */
  staged: number;
  moved: number;
  stagedPeak: [number, number];
};

export type Heard = Diagnostics & { played: number };
export type Report = { heard: Heard } | { played: number; frame: number; runs: boolean; starts: boolean; flushed?: { dropped: number; flushes: number } };

const noDiagnostics = (): Diagnostics => ({ dry: 0, dryAt: [], peak: 0, quiet: 0, silences: [], lastLoud: 0, soundAt: 0, freshAt: 0, fresh: false, staged: 0, moved: 0, stagedPeak: [0, 0] });

class Out extends AudioWorkletProcessor {
  private chunks: Chunk[] = [];
  private queued = 0;
  private at = 0;
  private played = 0;
  private reported = 0;
  /** The last block played nothing. */
  private silent = true;
  /** Playing, as opposed to filling up to START. */
  private running = false;
  private held = true;
  /** Paused: stopped where it is, once the edge has closed. */
  private paused = true;
  /** The sound card's frame that the first of the music goes at (`played` 0), while it was told. */
  private origin?: number;
  /** Flushes told: the music held goes once the edge has closed. */
  private flushes = 0;
  /** The short fade of a pause or flush: 0 closed, 1 open. */
  private edge = 0;
  /** The engine's fade: the level, where it goes and its step per frame. */
  private level = 1;
  private levelTo = 1;
  private levelStep = 0;
  /** A ramp sent after a flush starts with the new music, once the old music has faded out. */
  private rampAfterFlush = false;
  /** The listener's volume, and where it was set. */
  private volume = 1;
  private volumeTo = 1;
  private readonly measureSamples: boolean;
  private diag = noDiagnostics();
  private worker?: MessagePort;
  private stages: Stage[] = [];
  /** Both channels of a block, one after the other, as a stage takes them. */
  private planar = new Float32Array(2048);

  constructor(options?: AudioWorkletNodeOptions) {
    super();
    this.measureSamples = options?.processorOptions?.diagnostics === true;
    // The page hands over the port the worker writes to, and plugins' sound stages.
    this.port.onmessage = ({ data: page }: MessageEvent<PageMessage>) => {
      if ("stages" in page) return void this.setStages(page.stages);
      if ("numbers" in page) {
        const { id, numbers } = page.numbers;
        return this.stages.find((s) => s.id === id)?.calls.configure({ rate: sampleRate, channels: 2 }, inputs(numbers));
      }
      // A new worker (the first, or one started again after a crash) counts from nothing.
      this.worker = page;
      this.chunks = [];
      this.queued = 0;
      this.at = 0;
      this.played = 0;
      this.reported = 0;
      this.silent = true;
      this.running = false;
      this.held = true;
      this.diag = noDiagnostics();
      this.paused = true;
      this.flushes = 0;
      this.edge = 0;
      this.level = this.levelTo = 1;
      this.levelStep = 0;
      this.rampAfterFlush = false;
      this.worker.onmessage = (m: MessageEvent<Message>) => this.take(m.data);
    };
  }

  /** The stages to run, in order; one already running goes on. */
  private async setStages(specs: StageSpec[]) {
    const made: Stage[] = [];
    for (const { id, cores, numbers, lifecycle } of specs) {
      const kept = this.stages.find((s) => s.id === id);
      if (kept) {
        made.push(kept);
        continue;
      }
      try {
        // Compiled here: a page can't post a compiled module to a worklet.
        const modules = new Map(await Promise.all(Object.entries(cores).map(async ([name, bytes]) => [name, await WebAssembly.compile(bytes as BufferSource)] as const)));
        const stage = await noriStages[id]((name) => modules.get(name), wasi(() => {}), WebAssembly.instantiate);
        if (lifecycle) stage.lifecycle.start();
        stage.soundStage.configure({ rate: sampleRate, channels: 2 }, inputs(numbers));
        made.push({ id, calls: stage.soundStage });
      } catch (err) {
        this.port.postMessage({ stageFailed: id, error: String(err) });
      }
    }
    this.stages = made;
  }

  /** The block's `made` frames through the stages; one that fails is taken out. */
  private stage(out: Float32Array[], made: number) {
    const both = this.planar.subarray(0, made * 2);
    both.set(out[0].subarray(0, made));
    both.set(out[1].subarray(0, made), made);
    let sound: Float32Array = both;
    for (const s of this.stages) {
      try {
        sound = s.calls.process(sound);
      } catch (err) {
        this.stages = this.stages.filter((x) => x !== s);
        this.port.postMessage({ stageFailed: s.id, error: String(err) });
      }
    }
    if (sound === both) return;
    if (this.measureSamples) {
      const d = this.diag;
      for (let f = 0; f < made; f++) {
        const l = sound[f] ?? 0;
        const r = sound[made + f] ?? 0;
        d.moved += Math.abs(l - out[0][f]) + Math.abs(r - out[1][f]);
        if (Math.abs(l) > d.stagedPeak[0]) d.stagedPeak[0] = Math.abs(l);
        if (Math.abs(r) > d.stagedPeak[1]) d.stagedPeak[1] = Math.abs(r);
      }
      d.staged += made;
    }
    for (let f = 0; f < made; f++) {
      out[0][f] = sound[f] ?? 0;
      out[1][f] = sound[made + f] ?? 0;
    }
  }

  private take(m: Message) {
    if ("held" in m) this.held = m.held;
    else if ("diagnose" in m) this.worker?.postMessage({ heard: { played: this.played, ...this.diag } } satisfies Report);
    else if ("pcm" in m) {
      this.chunks.push(m);
      this.queued += m.pcm.length / m.channels;
    } else if (m.do === "pause") {
      this.paused = true;
      this.origin = undefined;
    } else if (m.do === "resume") {
      this.paused = false;
      this.origin = m.at == null ? undefined : m.at - this.played;
    }
    else if (m.do === "flush") this.flushes++;
    else if (m.do === "volume") {
      // Start at the saved level, including silence. Ramp only after playback has begun.
      if (this.played === 0) this.volume = m.level;
      this.volumeTo = m.level;
    }
    else {
      if (m.from !== null) this.level = m.from;
      this.levelTo = m.to;
      this.levelStep = (m.to - this.level) / Math.max(1, (m.ms * sampleRate) / 1000);
      this.rampAfterFlush = this.flushes > 0;
    }
  }

  /** The headless check measures only the frames rendered, before plugins change them. */
  private measure(out: Float32Array[], made: number) {
    const d = this.diag;
    if (d.fresh) {
      d.fresh = false;
      d.freshAt = currentTime;
    }
    for (let f = 0; f < made; f++) {
      let loud = false;
      for (let c = 0; c < out.length; c++) {
        const v = out[c][f];
        if (v > d.peak) d.peak = v;
        if (v > 1e-4 || v < -1e-4) loud = true;
      }
      if (!loud) {
        d.quiet++;
        continue;
      }
      const t = currentTime + f / sampleRate;
      if (t - d.lastLoud > 0.01) d.soundAt = t;
      d.lastLoud = t;
      if (d.quiet > sampleRate / 50) {
        const at = this.played + f - d.quiet;
        d.silences.push([Math.round((at / sampleRate) * 1000) / 1000, Math.round((d.quiet / sampleRate) * 1000)]);
        if (d.silences.length > 32) d.silences.shift();
      }
      d.quiet = 0;
    }
  }

  process(_inputs: Float32Array[][], outputs: Float32Array[][]): boolean {
    const out = outputs[0];
    const d = this.diag;
    const frames = out[0].length;
    if (!this.running && (this.queued >= START || (this.held && this.queued > 0))) this.running = true;
    const closing = this.paused || this.flushes > 0;
    // Told when to play: the frames of this block before then stay silent, and music late by then goes.
    const due = this.origin === undefined || !this.running || closing ? currentFrame : this.origin + this.played;
    if (due < currentFrame) this.pass(currentFrame - due);
    const from = Math.max(0, Math.min(frames, due - currentFrame));
    let made = from;
    while (this.running && made < frames && this.chunks.length > 0 && !(closing && this.edge === 0)) {
      const { pcm, channels } = this.chunks[0];
      const n = Math.min(pcm.length / channels - this.at, frames - made);
      let f = 0;
      // Nothing fades: one gain for the whole run, as almost every block has.
      if (!closing && this.edge === 1 && this.level === this.levelTo && this.volume === this.volumeTo) {
        const gain = this.level * this.volume;
        for (let c = 0; c < out.length; c++) {
          const to = out[c];
          for (let at = this.at * channels + Math.min(c, channels - 1), i = made; i < made + n; i++, at += channels) to[i] = pcm[at] * gain;
        }
        f = n;
      }
      for (; f < n; f++) {
        this.edge = closing ? Math.max(0, this.edge - EDGE_STEP) : Math.min(1, this.edge + EDGE_STEP);
        if (closing && this.edge === 0) break;
        if (this.level !== this.levelTo && !this.rampAfterFlush) {
          this.level += this.levelStep;
          if ((this.levelStep >= 0 && this.level >= this.levelTo) || (this.levelStep < 0 && this.level <= this.levelTo)) this.level = this.levelTo;
        }
        if (this.volume !== this.volumeTo) this.volume += Math.max(-VOLUME_STEP, Math.min(VOLUME_STEP, this.volumeTo - this.volume));
        const gain = this.level * this.edge * this.volume;
        for (let c = 0; c < out.length; c++) {
          out[c][made + f] = pcm[(this.at + f) * channels + Math.min(c, channels - 1)] * gain;
        }
      }
      made += f;
      this.at += f;
      if (this.at * channels >= pcm.length) {
        this.chunks.shift();
        this.at = 0;
      }
    }
    if (made > 0) {
      if (this.measureSamples) this.measure(out, made);
      if (this.stages.length > 0) this.stage(out, made);
    }
    const played = made - from;
    this.queued -= played;
    this.played += played;
    if (this.running && made < frames && !closing) {
      this.running = false;
      if (!this.held) {
        d.dry++;
        if (d.dryAt.length < 32) d.dryAt.push(Math.round((this.played / sampleRate) * 1000) / 1000);
      }
    }
    // Closed, or nothing sounding to close: the music held goes, and what follows fades in.
    if (this.flushes > 0 && (this.edge === 0 || !this.running || this.chunks.length === 0)) {
      const [dropped, flushes] = [this.queued, this.flushes];
      this.chunks = [];
      this.queued = 0;
      this.at = 0;
      this.running = false;
      this.edge = 0;
      d.fresh = this.measureSamples;
      this.flushes = 0;
      this.rampAfterFlush = false;
      this.report(currentFrame + made, { dropped, flushes });
    } else if (this.played - this.reported >= REPORT || (made < frames && this.played > this.reported) || (played > 0 && this.silent)) {
      // Also as music starts: the worker counts on from the report until the next.
      this.report(currentFrame + made);
    }
    this.silent = played === 0;
    return true;
  }

  /** Passes over the next `n` frames of the music, or all it holds. */
  private pass(n: number) {
    for (let left = Math.min(n, this.queued); left > 0; ) {
      const { pcm, channels } = this.chunks[0];
      const some = Math.min(pcm.length / channels - this.at, left);
      this.at += some;
      this.played += some;
      this.queued -= some;
      left -= some;
      if (this.at * channels < pcm.length) break;
      this.chunks.shift();
      this.at = 0;
    }
  }

  /** Tells the worker what was played, up to which frame of the sound card's clock (`frame`), whether what
   * follows plays right after it (`runs`), whether the music starts now, and with `flushed` the flushes done and the frames they dropped. The diagnostics wait
   * until it asks for them. */
  private report(frame: number, flushed?: { dropped: number; flushes: number }) {
    if (!this.worker) return;
    this.reported = this.played;
    this.worker.postMessage({ played: this.played, frame: this.origin === undefined ? frame : this.origin + this.played, runs: this.running || this.origin !== undefined, starts: this.silent, flushed } satisfies Report);
  }
}

registerProcessor("nori-out", Out);
