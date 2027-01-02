// The drawing of a transition (MixView.svelte), as Android's `MixGraph` has it: the outgoing song over the
// incoming one on one time axis, each with its level, bass and filter curves over its sound. Only what is in
// sight is drawn, a point for each pixel of the screen.
import type { MixLane, MixMove, MixView } from "../state/types";

export const OUTGOING = "#ff98af";
export const INCOMING = "#79d8ec";
export const VOLUME = "#f2f4ff";
export const BASS = "#ffca59";
export const FILTER = "#85e3b2";
export const PAPER = "#18181b";
export const cueInk = (move: MixMove) => (move === "BassSwap" || move === "Handoff" ? BASS : move === "Blend" ? VOLUME : FILTER);

/** A cue letter's radius, px. */
export const MARK = 10;

/** The graph's box in px, and the part of it in sight: the mix is `zoom` boxes long and `left` boxes of it are
 * past the left edge (under 0: what plays before the mix shows too). */
export type Sight = { width: number; height: number; zoom: number; left: number };

/** Which part of the mix is in sight with the place `at` (0 to 1) heard: all of it with both songs' solos
 * around it, or, closer, what is around that place. */
export const leftOf = (zoom: number, at: number) => (zoom < 1 ? (zoom - 1) / 2 : Math.min(Math.max(at * zoom - 0.5, 0), zoom - 1));

/** Sizes `canvas` for the screen's pixels and clears it. */
function fresh(canvas: HTMLCanvasElement, { width, height }: Sight) {
  const dpr = devicePixelRatio || 1;
  const [w, h] = [Math.round(width * dpr), Math.round(height * dpr)];
  if (canvas.width !== w || canvas.height !== h) [canvas.width, canvas.height] = [w, h];
  const c = canvas.getContext("2d")!;
  c.setTransform(dpr, 0, 0, dpr, 0, 0);
  c.clearRect(0, 0, width, height);
  return c;
}

/** Draws both songs, without the playhead. */
export function drawMix(canvas: HTMLCanvasElement, view: MixView, sight: Sight) {
  const c = fresh(canvas, sight);
  const { width, height: h } = sight;
  const long = width * sight.zoom;
  const from = sight.left * width;
  const step = 1 / (devicePixelRatio || 1);
  const upright = (x: number, ink: string, to = h) => {
    c.fillStyle = ink;
    c.fillRect(x - step / 2, 0, step, to);
  };
  upright(-from, "rgb(242 244 255 / 0.4)");
  upright(long - from, "rgb(242 244 255 / 0.4)");
  for (const beat of view.beats_ms) {
    const x = (beat / view.duration_ms) * long - from;
    if (x < 0 || x > width) continue;
    upright(x, "rgb(255 255 255 / 0.1)");
    upright(x, "rgb(255 255 255 / 0.38)", 4);
  }

  /** `data`'s points in sight, drawn over `span` of the mix from `start`: each pixel's loudest as a wave,
   * the value there as a curve. */
  const points = (data: number[], start: number, span: number, wave: boolean) => {
    const found: [x: number, value: number][] = [];
    const last = data.length - 1;
    const scale = last / (span * long);
    const first = Math.max(0, start * long - from);
    const end = Math.min(width, (start + span) * long - from);
    for (let x = first; x <= end; x += step) {
      const i = Math.min(Math.max((x + from - start * long) * scale, 0), last);
      const a = Math.floor(i);
      let value = data[a] + ((data[a + 1] ?? data[a]) - data[a]) * (i - a);
      if (wave) for (let k = a + 1; k < i + step * scale && k <= last; k++) value = Math.max(value, data[k]);
      // Between on and off a filter's curve has no slope of its own.
      else if (data[a] === 0 || data[a + 1] === 0) value = data[a];
      found.push([x, (value * h) / 255]);
    }
    return found;
  };
  const fill = (data: number[], mid: number, size: number, ink: string, start = 0, span = 1) => {
    if (data.length < 2) return;
    const line = points(data, start, span, true);
    if (!line.length) return;
    c.beginPath();
    for (const [x, y] of line) c.lineTo(x, mid * h - y * size);
    for (const [x, y] of line.reverse()) c.lineTo(x, mid * h + y * size);
    c.fillStyle = ink;
    c.fill();
  };
  const curve = (data: number[], base: number, size: number, ink: string, gaps = false) => {
    if (data.length < 2) return;
    c.beginPath();
    let open = false;
    for (const [x, y] of points(data, 0, 1, false)) {
      if (gaps && y === 0) open = false;
      else {
        if (open) c.lineTo(x, base * h - y * size);
        else c.moveTo(x, base * h - y * size);
        open = true;
      }
    }
    for (const [style, width] of [["rgb(0 0 0 / 0.52)", 3], [ink, 1.6]] as const) {
      c.strokeStyle = style;
      c.lineWidth = width;
      c.stroke();
    }
  };
  c.lineJoin = "round";
  const lane = (l: MixLane, mid: number, base: string, light: string, solo: number) => {
    fill(l.solo, mid, 0.18, light, solo, 0.5);
    c.globalAlpha = 0.19;
    fill(l.source, mid, 0.195, light);
    c.globalAlpha = 1;
    fill(l.wave, mid, 0.195, base);
    fill(l.upper, mid, 0.155, light);
    curve(l.volume, mid + 0.155, 0.35, VOLUME);
    curve(l.bass, mid + 0.19, 0.38, BASS);
    curve(l.filter, mid + 0.14, 0.32, FILTER, true);
  };
  lane(view.outgoing, 0.24, "#c24764", OUTGOING, -0.5);
  lane(view.incoming, 0.76, "#248caa", INCOMING, 1);
}

/** Draws the cues' lines and the playhead at `head` (0 to 1 along the mix), over the songs. */
export function drawHead(canvas: HTMLCanvasElement, view: MixView, sight: Sight, head: number) {
  const c = fresh(canvas, sight);
  const { width, height: h } = sight;
  const x = (head * sight.zoom - sight.left) * width;
  if (x >= 0 && x <= width) {
    const upright = (ink: string, w: number) => {
      c.fillStyle = ink;
      c.fillRect(x - w / 2, 0, w, h);
    };
    c.fillStyle = "rgb(0 0 0 / 0.16)";
    c.fillRect(x, 0, width - x, h);
    upright("rgb(0 0 0 / 0.55)", 3);
    upright("#fff", 1.6);
    for (const y of [5, h - 5]) {
      c.beginPath();
      c.arc(x, y, 4, 0, 2 * Math.PI);
      c.fill();
    }
  }
  c.globalAlpha = 0.65;
  for (const cue of view.cues) {
    const at = ((cue.at_ms / view.duration_ms) * sight.zoom - sight.left) * width;
    if (at < 0 || at > width) continue;
    c.fillStyle = cueInk(cue.action);
    c.fillRect(at - 0.5, 0, 1, h);
  }
  c.globalAlpha = 1;
}

/** Where each cue's letter stands, px from the left (null: out of sight): at its time, and apart from its
 * neighbors so each stays legible. */
export function markPlaces(view: Pick<MixView, "cues" | "duration_ms">, { width, zoom, left }: Omit<Sight, "height">): (number | null)[] {
  const gap = 2.25 * MARK;
  const inset = MARK + 2;
  let last = -gap;
  const places = view.cues.map((cue) => {
    const x = ((cue.at_ms / view.duration_ms) * zoom - left) * width;
    if (x < 0 || x > width) return null;
    return (last = Math.max(last + gap, x, inset));
  });
  let limit = width - inset;
  for (let i = places.length - 1; i >= 0; i--) {
    const x = places[i];
    if (x === null) continue;
    places[i] = Math.min(x, limit);
    limit = places[i]! - gap;
  }
  return places;
}
