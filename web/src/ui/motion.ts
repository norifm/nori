// A page's newer answer replacing what it showed (Android's `itemMotion`): kept items move to their new
// places, new ones fade in, gone ones fade out. nori's Motion setting (the `still` class) makes each direct.
import { unpack } from "../records";
import { flip } from "svelte/animate";
import { fade, fly, slide } from "svelte/transition";
import { ask } from "../rpc";

/** nori's Motion setting asks for less. */
export const still = () => document.documentElement.classList.contains("still");

/** The core's motion (crates/web `motion`), read once at start. A read answering within `quickLoadMs`
 * is shown without placeholders; their shimmer's pass is the page's `--sheen-ms`, a move in CSS `--move-ms`. */
export const motion = { quickLoadMs: 0, moveMs: 0, fadeMs: 0, fadeOutMs: 0, pageMs: 0, pageShift: 0 };
export let moveEase = (t: number) => t;
let pageEase = (t: number) => t;

export async function readMotion() {
  const m = unpack(await ask("motion")) as typeof motion & { sheenMs: number; moveEase: number[]; pageEase: number[] };
  Object.assign(motion, { quickLoadMs: m.quickLoadMs, moveMs: m.moveMs, fadeMs: m.fadeMs, fadeOutMs: m.fadeOutMs, pageMs: m.pageMs, pageShift: m.pageShift });
  moveEase = bezier(m.moveEase);
  document.documentElement.style.setProperty("--move-ease", `cubic-bezier(${m.moveEase.join(",")})`);
  pageEase = bezier(m.pageEase);
  document.documentElement.style.setProperty("--sheen-ms", `${m.sheenMs}ms`);
  document.documentElement.style.setProperty("--move-ms", `${m.moveMs}ms`);
}

/** CSS's `cubic-bezier(x1, y1, x2, y2)` as an easing: the curve's x solved for `t` by bisection. */
function bezier([x1, y1, x2, y2]: number[]) {
  const at = (a: number, b: number, s: number) => 3 * a * s * (1 - s) ** 2 + 3 * b * s * s * (1 - s) + s ** 3;
  return (t: number) => {
    let lo = 0;
    let hi = 1;
    for (let i = 0; i < 20; i++) {
      const mid = (lo + hi) / 2;
      if (at(x1, x2, mid) < t) lo = mid;
      else hi = mid;
    }
    return at(y1, y2, (lo + hi) / 2);
  };
}

/** `animate:settle` on a keyed each block's element: a move from rest. */
export const settle = (node: Element, places: { from: DOMRect; to: DOMRect }) => flip(node, places, { duration: still() ? 0 : motion.moveMs, easing: moveEase });

/** `in:come` on the same element: it fades in. */
export const come = (node: Element) => fade(node, { duration: still() ? 0 : motion.fadeMs });

/** `out:go` on the same element: it fades out, quicker than it came. */
export const go = (node: Element) => fade(node, { duration: still() ? 0 : motion.fadeOutMs });

/** Keep the slot full while its contents fade with `out:go`, then close the gap. */
export const foldAfterFade = (node: Element) => still() ? { duration: 0 } : slide(node, {
  delay: motion.fadeOutMs,
  duration: motion.moveMs - motion.fadeOutMs,
  easing: moveEase,
});

/** `in:rise` / `out:lift` on a count that changed: the new one comes up from below as the old one rises
 * and fades; with nori's Motion setting asking for less, it changes in place. */
export const rise = (node: Element) => fly(node, { y: still() ? 0 : 6, duration: still() ? 0 : motion.moveMs, easing: moveEase });
export const lift = (node: Element) => fly(node, { y: still() ? 0 : -6, duration: still() ? 0 : motion.fadeOutMs, easing: moveEase });

/** `in:arrive={{ way }}` on a first-run page: a change of page, coming from the side moved toward (1
 * forward, -1 back). */
export const arrive = (node: Element, { way }: { way: number }) => fly(node, { x: motion.pageShift * way, duration: still() ? 0 : motion.pageMs, easing: pageEase });
