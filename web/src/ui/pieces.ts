// What of a long list is drawn (near.svelte.ts).

/** A row (`gap` 0) at its place in the list, or a gap standing for the `gap` rows from `at` on: the `nth`
 * of the gaps, which is the same gap as the list scrolls. */
export type Piece = { at: number; gap: number; nth: number };

/** The pieces of a list of `count` rows: the rows from `from` to before `to`, those `kept` and two at either
 * end, for the keys that go there (g, G), with gaps for the others. */
export function pieces(count: number, from: number, to: number, kept: readonly number[]): Piece[] {
  const out: Piece[] = [];
  let [next, gaps] = [0, 0];
  const gap = (to: number) => out.push({ at: next, gap: to - next, nth: gaps++ });
  const draw = (at: number) => {
    if (at < next) return;
    if (at > next) gap(at);
    out.push({ at, gap: 0, nth: 0 });
    next = at + 1;
  };
  const apart = [0, 1, count - 2, count - 1, ...kept].filter((at) => at >= 0 && at < count).sort((a, b) => a - b);
  const [first, last] = [Math.max(0, Math.min(from, count)), Math.min(to, count)];
  for (const at of apart) if (at < first) draw(at);
  for (let at = first; at < last; at++) draw(at);
  for (const at of apart) if (at >= last) draw(at);
  if (next < count) gap(count);
  return out;
}

/** How far past sight rows are drawn on either side, px, at least: a scroll meets them drawn. */
const SPARE = 1344;
/** The stretch moves about this far at once, px, not with every row scrolled past. */
const STEP = 448;

/** The rows to draw, each `pitch` px tall, with `above` px of the list over what is in sight and `seen` px in
 * it: from the first to before the last. */
export function stretch(above: number, seen: number, pitch: number): [number, number] {
  const spare = Math.max(SPARE, seen);
  const step = Math.max(1, Math.round(STEP / pitch));
  const at = (px: number, round: (x: number) => number) => Math.max(0, round(px / pitch / step) * step);
  return [at(above - spare, Math.floor), at(above + seen + spare, Math.ceil)];
}

/** Where the rows of `was` from place `from` to before `to` stand in `now`, both lists by their rows' keys: none in
 * another order, where the list stays as far down as it was, not with its rows. */
export function followed(was: readonly string[], now: readonly string[], from: number, to: number): number[] {
  const at = was
    .slice(Math.max(0, from), Math.max(0, to))
    .map((key) => now.indexOf(key))
    .filter((i) => i >= 0);
  return at.every((x, i) => i === 0 || x > at[i - 1]) ? at : [];
}
