// A long list draws only its rows near sight. Ten thousand rows took the page seconds to make and hundreds
// of megabytes to keep, and it stood still for half a second at every change of them. The rows away from
// sight are gaps as tall as they would be, so the page scrolls as if they were there. A shorter list is
// drawn whole.
import { untrack } from "svelte";
import { followed, pieces, stretch, type Piece } from "./pieces";

/** Lists this long are still drawn whole. */
export const LONG = 200;

/** What scrolls `el`: the nearest thing around it that does, itself included. */
function scrollerOf(el: HTMLElement): HTMLElement {
  for (let at: HTMLElement | null = el; at; at = at.parentElement) {
    if (/auto|scroll/.test(getComputedStyle(at).overflowY)) return at;
  }
  return document.documentElement;
}

/** The rows of one list to draw. Made while its component is set up; `use:near.watch` goes on the list. */
export class Near {
  /** The stretch of rows drawn, from the first to before the last. */
  #from = $state(0);
  #to = $state(64);
  /** From one row's top to the next one's, px, and how much of it lies between them (a grid's). */
  #pitch = $state(56);
  #between = $state(0);
  /** A grid's cards in a row. */
  #columns = $state(1);
  /** The rows that stay drawn wherever the list is: the one dragged and the one with the focus. */
  #held = $state<number | null>(null);
  #focused = $state<number | null>(null);
  /** Where the rows in sight went as others came in above them. */
  #moved = $state.raw<number[]>([]);
  #list?: HTMLElement;
  /** The rows' height is known for the list as it is laid out. */
  #measured = false;
  #count: () => number;
  #row: string;
  #always: () => number[];
  readonly long: boolean = $derived.by(() => this.#count() > LONG);
  /** What to draw, in order: rows (a grid's cards) by their places, and the gaps between them. */
  readonly pieces: Piece[] = $derived.by(() => {
    const n = this.#count();
    if (!this.long) return pieces(n, 0, n, []);
    const across = this.#columns;
    const kept = [...this.#always(), ...this.#moved, this.#held].filter((i) => i !== null).map((i) => Math.floor(i / across));
    // With the rows beside it, for the arrow keys to go on to.
    if (this.#focused !== null) kept.push(...[-1, 0, 1].map((by) => Math.floor(this.#focused! / across) + by));
    const rows = pieces(Math.ceil(n / across), this.#from, this.#to, kept);
    if (across === 1) return rows;
    return rows.flatMap((p) => (p.gap ? [p] : Array.from({ length: Math.min(across, n - p.at * across) }, (_, i) => ({ at: p.at * across + i, gap: 0, nth: 0 }))));
  });

  /** `count` rows, each a `row` (a selector) as tall as the others and marked with its place (`data-piece`),
   * or as many of a grid's cards; those `always` gives are drawn whatever is in sight, and may differ in
   * height. With `keys`, the rows' own: those in sight stay drawn as rows come in above, for the browser to
   * keep them where they are, as it does in a list drawn whole. */
  constructor(count: () => number, row: string, always: () => number[] = () => [], keys?: () => string[]) {
    this.#count = count;
    this.#row = row;
    this.#always = always;
    let was: string[] = [];
    // Before the page changes: what is in sight is still the rows as they were.
    if (keys)
      $effect.pre(() => {
        const now = keys();
        untrack(() => this.#follow(was, now));
        was = now;
      });
    $effect(() => {
      if (this.long) this.look();
    });
  }

  /** How tall the rows gap `p` stands for are, in CSS. */
  tall(p: Piece): string {
    return `${p.gap * this.#pitch - this.#between}px`;
  }

  /** Row `at` stays drawn while it is dragged; null once it is let go. */
  hold(at: number | null) {
    this.#held = at;
  }

  /** The rows were `was` and are `now`: those in sight stay drawn at their new places. */
  #follow(was: string[], now: string[]) {
    const list = this.#list;
    if (!list || !this.long || (was.length === now.length && was.every((k, i) => k === now[i]))) return;
    if (!this.#measured) this.#measured = this.#measure(list);
    const { above, seen } = this.#sight(list);
    this.#moved = followed(was, now, Math.floor(above / this.#pitch), Math.ceil((above + seen) / this.#pitch));
  }

  /** How much of the list is over what is in sight, and how much is seen, px. */
  #sight(list: HTMLElement) {
    const scroller = scrollerOf(list);
    const above = scroller === list ? list.scrollTop : scroller.getBoundingClientRect().top - list.getBoundingClientRect().top;
    return { above, seen: scroller.clientHeight };
  }

  /** Draws what is near sight now. */
  look() {
    const list = this.#list;
    if (!list || !this.long) return;
    if (!this.#measured) this.#measured = this.#measure(list);
    const { above, seen } = this.#sight(list);
    [this.#from, this.#to] = stretch(above, seen, this.#pitch);
  }

  /** Reads how far apart the rows stand; false when they do not stand yet. A row read while it glides or folds
   * would be off by less than a pixel, and the gaps by that for every row they stand for. */
  #measure(list: HTMLElement): boolean {
    const style = getComputedStyle(list);
    const across = style.display === "grid" ? style.gridTemplateColumns.split(" ").length : 1;
    const between = across > 1 ? parseFloat(style.rowGap) || 0 : 0;
    const rows = [...list.querySelectorAll<HTMLElement>(this.#row)];
    // Two rows one under the other.
    const i = rows.findIndex((r, i) => Number(rows[i + across]?.dataset.piece) === Number(r.dataset.piece) + across);
    const [one, under] = [rows[i], rows[i + across]];
    if (i < 0 || this.#held !== null || one.getAnimations().length || under.getAnimations().length) return false;
    const pitch = under.getBoundingClientRect().top - one.getBoundingClientRect().top;
    if (pitch <= 0) return false;
    [this.#columns, this.#between, this.#pitch] = [across, between, pitch];
    return true;
  }

  watch = (list: HTMLElement) => {
    [this.#list, this.#measured] = [list, false];
    const scrolled = (e: Event) => {
      if (!(e.target as Node).contains?.(list)) return;
      if (this.#moved.length) this.#moved = [];
      this.look();
    };
    // Asked a moment later: a row taken out of the page while it is drawn loses the focus there and then.
    const focus = () =>
      queueMicrotask(() => {
        const row = list.contains(document.activeElement) ? document.activeElement!.closest<HTMLElement>("[data-piece]") : null;
        this.#focused = row ? Number(row.dataset.piece) : null;
      });
    const sized = new ResizeObserver(() => {
      this.#measured = false;
      this.look();
    });
    sized.observe(list);
    // A window made taller shows more of it.
    sized.observe(scrollerOf(list));
    document.addEventListener("scroll", scrolled, { capture: true, passive: true });
    list.addEventListener("focusin", focus);
    list.addEventListener("focusout", focus);
    return {
      destroy: () => {
        sized.disconnect();
        document.removeEventListener("scroll", scrolled, { capture: true });
        list.removeEventListener("focusin", focus);
        list.removeEventListener("focusout", focus);
      },
    };
  };
}
