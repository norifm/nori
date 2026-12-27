// What a page's sound card really plays, against the clock on the wall: the checks compare two browsers by it, not
// by what either says of itself.

/** The recorder's rate is the card's over this. */
const EVERY = 6;

/** Records what `page`'s player hands its sound card, from its first Play on, and hands the card next to
 * nothing: the computer's own card runs, unheard. Call before the page loads. */
export async function tap(page) {
  await page.evaluateOnNewDocument((every) => {
    const heard = (window.heardCard = { rate: 0, chunks: [], clock: [] });
    const source = `registerProcessor("tap", class extends AudioWorkletProcessor {
      constructor() { super(); this.kept = new Float32Array(2048); this.n = 0; this.sum = 0; this.k = 0; this.from = 0; }
      process([input]) {
        const x = input[0];
        for (let f = 0; f < 128; f++) {
          this.sum += x ? x[f] : 0;
          if (++this.k < ${every}) continue;
          if (this.n === 0) this.from = currentFrame + f + 1 - ${every};
          this.kept[this.n++] = this.sum / ${every};
          this.sum = this.k = 0;
          if (this.n < this.kept.length) continue;
          this.port.postMessage({ from: this.from, x: this.kept }, [this.kept.buffer]);
          this.kept = new Float32Array(2048);
          this.n = 0;
        }
        return true;
      }
    });`;
    const connect = AudioNode.prototype.connect;
    const tapped = new WeakSet();
    AudioNode.prototype.connect = function (to, ...rest) {
      if (!(this instanceof AudioWorkletNode && to instanceof AudioDestinationNode) || tapped.has(this.context)) return connect.call(this, to, ...rest);
      const ctx = this.context;
      const unheard = ctx.createGain();
      // Not silence: Chrome lets a card fed only that sleep after 30 s, its clock another from then on.
      unheard.gain.value = 1e-5;
      connect.call(unheard, to);
      const answer = connect.call(this, unheard, ...rest);
      {
        tapped.add(ctx);
        heard.rate = ctx.sampleRate;
        void ctx.audioWorklet.addModule(URL.createObjectURL(new Blob([source], { type: "text/javascript" }))).then(() => {
          const node = new AudioWorkletNode(ctx, "tap");
          node.port.onmessage = (e) => heard.chunks.push(e.data);
          connect.call(this, node);
          connect.call(node, ctx.destination);
          setInterval(() => {
            const t = ctx.getOutputTimestamp();
            if (t.contextTime > (heard.clock.at(-1)?.[0] ?? 0)) heard.clock.push([t.contextTime, performance.timeOrigin + t.performanceTime]);
          }, 100);
        });
      }
      return answer;
    };
  }, EVERY);
}

/** How far `page`'s clock is ahead of this process's, ms: two browsers read the time apart. */
async function ahead(page) {
  const here = () => performance.timeOrigin + performance.now();
  let best = { took: Infinity, by: 0 };
  for (let i = 0; i < 20; i++) {
    const from = here();
    const there = await page.evaluate(() => performance.timeOrigin + performance.now());
    const to = here();
    if (to - from < best.took) best = { took: to - from, by: there - (from + to) / 2 };
  }
  return best.by;
}

/** What the page played: `at(ms)`, the sample heard at that time on this process's clock. */
export async function recording(page) {
  const by = await ahead(page);
  const got = await page.evaluate((every) => {
    const { rate, chunks, clock } = window.heardCard;
    // By the frame each says it is from: a graph that held still for a moment leaves a gap, not a shift.
    const place = (c) => Math.round((c.from - chunks[0].from) / every);
    const all = new Float32Array(chunks.length ? place(chunks.at(-1)) + 2048 : 0);
    for (const c of chunks) all.set(c.x, place(c));
    let text = "";
    const bytes = new Uint8Array(all.buffer);
    for (let i = 0; i < bytes.length; i += 32768) text += String.fromCharCode(...bytes.subarray(i, i + 32768));
    return { rate, clock, from: chunks[0]?.from ?? 0, samples: btoa(text), shifted: chunks.map((c, i) => c.from - chunks[0].from - i * 2048 * every).filter((d, i, a) => d !== (a[i - 1] ?? 0)) };
  }, EVERY);
  const bytes = Buffer.from(got.samples, "base64");
  const x = new Float32Array(bytes.buffer, bytes.byteOffset, bytes.length / 4);
  // The card's time heard at `ms`: between the two readings around it, as a card can stall.
  const clock = got.clock.map(([card, wall]) => [card, wall - by]);
  const heard = (ms) => {
    let [lo, hi] = [0, clock.length - 1];
    if (hi < 1) return 0;
    while (hi - lo > 1) {
      const mid = (lo + hi) >> 1;
      if (clock[mid][1] <= ms) lo = mid;
      else hi = mid;
    }
    const [[c, w], [c2, w2]] = [clock[lo], clock[hi]];
    return ms < w || ms > w2 ? c + (ms - w) / 1000 : c + ((ms - w) * (c2 - c)) / (w2 - w);
  };
  const at = (ms) => {
    const f = (heard(ms) * got.rate - got.from) / EVERY - 0.5;
    const i = Math.floor(f);
    return i < 0 || i + 1 >= x.length ? 0 : x[i] + (x[i + 1] - x[i]) * (f - i);
  };
  return { at, clock, ahead: by, shifted: got.shifted };
}

const STEP_MS = 0.25;

function part(r, from, ms) {
  const x = new Float32Array(Math.round(ms / STEP_MS));
  // The kick drum of a dance song repeats: what changes from sample to sample tells one beat from the next.
  let before = r.at(from - STEP_MS);
  for (let i = 0; i < x.length; i++) {
    const v = r.at(from + i * STEP_MS);
    x[i] = v - before;
    before = v;
  }
  return x;
}

const level = (x) => Math.sqrt(x.reduce((s, v) => s + v * v, 0) / x.length);

/** How loud `r` is over `ms` from `from`. */
export const loud = (r, from, ms) => level(part(r, from, ms));

/** How `guest` plays beside `host` at `from` on the wall: ms it is late (early below zero), how alike the two are
 * there (1: the same), and how loud each is. */
export function beside(host, guest, from, ms = 1000, reach = 400) {
  const h = part(host, from, ms);
  const g = part(guest, from - reach, ms + 2 * reach);
  const [hl, gl] = [level(h), level(part(guest, from, ms))];
  const most = Math.round((2 * reach) / STEP_MS);
  const score = (lag) => {
    let [dot, gg] = [0, 0];
    for (let i = 0; i < h.length; i++) {
      const v = g[lag + i];
      dot += h[i] * v;
      gg += v * v;
    }
    return gg > 0 && hl > 0 ? dot / Math.sqrt(gg * hl * hl * h.length) : 0;
  };
  let [best, like] = [0, -1];
  for (let lag = 0; lag <= most; lag++) {
    const s = score(lag);
    if (s > like) [best, like] = [lag, s];
  }
  return { lateMs: best * STEP_MS - reach, like, host: hl, guest: gl };
}
