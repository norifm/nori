// A list whose rows ([data-row], each with its place in `data-at`) are dragged to another place, by mouse
// or touch, as Android's queue: the row held follows the pointer, the rows it passes step out of its way,
// and on letting go it glides into its slot and `moved(from, to)` is asked. A row with a handle
// ([data-handle]) is taken by it at once; with `whole`, a row is taken anywhere but on its own buttons
// ([data-still]): by a mouse once it moves a little (a click still plays), by a finger once it has rested
// a moment (a swipe still scrolls). The rows keep where they were drawn until the list has changed, so
// nothing slides back first, however long the move takes: a promise `moved` returns says when it is done, and
// one that fails or gives false puts the rows back; while they land the list carries `landing`, for its own animation to wait.

const STEP_MS = 160;
const DROP_MS = 120;
/** A move that never changes the list does not hold the rows up for good: this long after it was asked, or
 * was done where it says so (the list is read again after). */
const LANDING_MS = 1000;
const DONE_MS = 4000;
/** How far a mouse moves a row before it is a drag, not a click, px. */
const MOUSE_SLOP = 4;
/** How long a finger rests on a row to take it, ms, and how far it may wander meanwhile, px. */
const PRESS_MS = 350;
const PRESS_SLOP = 8;

/** The row the others stay on their side of, and its place: rows after it are dragged among themselves, one before
 * it goes past it, right after it or further, or home. `over` and `under` are its captions, which go along. */
type Fixed = { at: number; row: HTMLElement; over?: HTMLElement | null; under?: HTMLElement | null };

/** `long`: while the list draws only its rows near sight (near.svelte.ts), the places its rows have, from
 * `first` on; `hold` has it keep the row dragged (null: let go). */
type Options = { moved: (from: number, to: number) => unknown; whole?: boolean; edgeScroll?: true | "page"; long?: () => { first: number; count: number } | null; hold?: (at: number | null) => void; fixed?: () => Fixed | null };

type Rect = { top: number; bottom: number; height: number };
/** The rows a drag moves among, by place, as they stood when it began. */
type Rows = { first: () => number; last: () => number; row: (i: number) => HTMLElement | undefined; rect: (i: number) => Rect; drawn: () => HTMLElement[] };

export function sortable(list: HTMLElement, options: Options) {
  let opts = options;
  let held: { row: HTMLElement; rows: Rows; fixed: Fixed | null; long: boolean; at: number; to: number; y: number; pointer: number; start: number; origin: number } | null = null;
  /** A row pressed, not taken yet. */
  let pressed: { row: HTMLElement; id: number; x: number; y: number; touch: boolean; timer?: ReturnType<typeof setTimeout> } | null = null;
  /** A drag just ended: the click it ends in is not a click on the row. */
  let dragged = false;
  let frame = 0;
  let last = 0;
  let leftover = 0;
  let dropping = false;
  const reduced = () => document.documentElement.classList.contains("still");

  // The queue scrolls itself. A playlist scrolls the page between the navigation and player.
  const scroller = () => opts.edgeScroll === "page" ? list.closest("main") ?? list : list;
  const viewport = () => {
    const rect = scroller().getBoundingClientRect();
    if (opts.edgeScroll !== "page") return rect;
    const top = Math.max(rect.top, document.querySelector("header#nav")?.getBoundingClientRect().bottom ?? 0);
    const bottom = Math.min(rect.bottom, document.querySelector("#bar, .dock")?.getBoundingClientRect().top ?? rect.bottom);
    return { top, bottom, height: bottom - top };
  };

  const place = (el: HTMLElement, dy: number, ms: number) => {
    el.style.transition = ms && !reduced() ? `transform ${ms}ms ease-out` : "none";
    el.style.transform = dy ? `translateY(${dy}px)` : "";
  };
  const reset = (rows: Rows, ms = 0) => {
    for (const r of list.querySelectorAll<HTMLElement>("[data-rides]")) place(r, 0, ms);
    for (const r of rows.drawn()) {
      place(r, 0, ms);
      r.classList.remove("held");
    }
    list.classList.remove("landing");
    coming?.disconnect();
    coming = undefined;
    opts.hold?.(null);
  };

  const all = () => [...list.querySelectorAll<HTMLElement>("[data-row]")];
  /** Rows all drawn: each by its element, where it stands. */
  const whole = (rows: HTMLElement[], first: number): Rows => {
    const rects = rows.map((r) => r.getBoundingClientRect());
    return { first: () => first, last: () => rows.length - 1, row: (i) => rows[i], rect: (i) => rects[i], drawn: () => rows };
  };
  /** A long list's, of which some are drawn: as tall as `row`, at `at`, one after another. */
  const some = (row: HTMLElement, at: number, least: number, fixed: Fixed | null): Rows => {
    const { height, top: here } = row.getBoundingClientRect();
    const span = () => opts.long?.() ?? { first: at, count: 1 };
    const [over, under] = [tallOf(fixed?.over), tallOf(fixed?.under)];
    // Dragged from before the fixed row, those from it on stand its captions lower.
    const top = (i: number) => here + (i - at) * height
      + (fixed && at < fixed.at ? (i >= fixed.at ? over : 0) + (i > fixed.at ? under : 0) : 0);
    return {
      first: () => Math.max(least, span().first),
      last: () => span().first + span().count - 1,
      row: (i) => list.querySelector<HTMLElement>(`[data-row][data-at="${i}"]`) ?? undefined,
      rect: (i) => ({ top: top(i), bottom: top(i) + height, height }),
      drawn: () => [...new Set([...all(), row])],
    };
  };
  /** Watches a long list while a row of it is held: a row drawn meanwhile steps aside as those it joins. */
  let coming: MutationObserver | undefined;
  const tallOf = (el?: HTMLElement | null) => el?.getBoundingClientRect().height ?? 0;
  /** How far row `i` steps aside, px. */
  const aside = (i: number, at: number, to: number, tall: number) => (i > at && i <= to ? -tall : i < at && i >= to ? tall : 0);

  function take(row: HTMLElement, pointer: number, y: number) {
    const long = !!opts.long?.();
    const drawn = long ? [] : all();
    const at = long ? Number(row.dataset.at) : drawn.indexOf(row);
    if (at < 0) return;
    const fixed = opts.fixed?.() ?? null;
    // A row still leaving has a place among those drawn too.
    if (fixed && !long) fixed.at = drawn.indexOf(fixed.row);
    if (fixed?.at === at) return;
    const least = !fixed ? 0 : at > fixed.at ? fixed.at + 1 : at;
    const rows = long ? some(row, at, least, fixed) : whole(drawn, least);
    if (long) {
      opts.hold?.(at);
      coming = new MutationObserver(() => {
        if (!held) return;
        // Its song has another place now: what was held is no longer what would be moved.
        if (Number(row.dataset.at) !== at) return cancel();
        const tall = rows.rect(at).height;
        for (const r of all()) if (r !== row && !r.style.transform) place(r, aside(Number(r.dataset.at), at, held.to, tall), 0);
      });
      coming.observe(list, { childList: true });
    }
    held = { row, rows, fixed, long, at, to: at, y, pointer, start: y, origin: opts.edgeScroll ? scroller().scrollTop - scroller().getBoundingClientRect().top : 0 };
    row.setPointerCapture(pointer);
    row.classList.add("held");
    dragged = true;
  }
  const letGo = () => {
    if (pressed?.timer) clearTimeout(pressed.timer);
    pressed = null;
  };

  const down = (e: PointerEvent) => {
    if (e.button !== 0 || held || dropping) return;
    const target = e.target as HTMLElement;
    const row = target.closest<HTMLElement>("[data-row]");
    if (!row) return;
    dragged = false;
    if (target.closest("[data-handle]")) {
      e.preventDefault();
      take(row, e.pointerId, e.clientY);
      return;
    }
    if (!opts.whole || target.closest("[data-still]")) return;
    const touch = e.pointerType !== "mouse";
    const p: NonNullable<typeof pressed> = { row, id: e.pointerId, x: e.clientX, y: e.clientY, touch };
    if (touch)
      p.timer = setTimeout(() => {
        pressed = null;
        take(p.row, p.id, p.y);
        navigator.vibrate?.(10);
      }, PRESS_MS);
    pressed = p;
  };

  const move = (e: PointerEvent) => {
    if (pressed && e.pointerId === pressed.id) {
      const far = Math.hypot(e.clientX - pressed.x, e.clientY - pressed.y);
      if (pressed.touch && far > PRESS_SLOP) letGo();
      else if (!pressed.touch && far > MOUSE_SLOP) {
        const { row, id, y } = pressed;
        letGo();
        take(row, id, y);
      }
    }
    if (!held || e.pointerId !== held.pointer) return;
    held.y = e.clientY;
    position();
    if (opts.edgeScroll && !frame && speed()) {
      last = performance.now();
      leftover = 0;
      frame = requestAnimationFrame(scroll);
    }
  };

  function position() {
    if (!held) return;
    const { row, rows, fixed, at, y, start, origin } = held;
    const here = rows.rect(at);
    const tall = here.height;
    let dy = y - start;
    if (opts.edgeScroll) {
      // Keep the lifted row visible when the pointer leaves the list.
      const bounds = viewport();
      const rowTop = Math.max(bounds.top, Math.min(here.top + dy, bounds.bottom - tall));
      // During a drag both the scroll offset and the header above the queue can change.
      dy = rowTop - here.top + (scroller().scrollTop - scroller().getBoundingClientRect().top - origin);
    }
    const mid = here.top + tall / 2 + dy;
    const center = (i: number) => rows.rect(i).top + rows.rect(i).height / 2;
    // With edge scrolling, drop in the closest slot even at the last visible row.
    const boundary = (i: number) => opts.edgeScroll ? (center(i) + center(i + 1)) / 2 : center(i < at ? i : i + 1);
    let to = held.to;
    const [first, last] = [rows.first(), rows.last()];
    while (to < last && mid > boundary(to)) to++;
    while (to > first && mid < boundary(to - 1)) to--;
    // From before the fixed row to past it, or home: not among the rows before it.
    if (fixed && at < fixed.at) {
      to = Math.min(last, first);
      while (to < last && mid > boundary(to)) to++;
      if (to < fixed.at) to = at;
      if (to >= fixed.at !== held.to >= fixed.at) for (const el of [fixed.over, fixed.under]) if (el) place(el, to === at ? 0 : -tall, STEP_MS);
    }
    place(row, dy, 0);
    if (held.to === to) return;
    // Only the rows crossed since the previous frame need to change.
    for (let i = Math.min(held.to, to); i <= Math.max(held.to, to); i++) {
      const passed = i === at ? undefined : rows.row(i);
      if (passed) place(passed, aside(i, at, to, tall), STEP_MS);
    }
    held.to = to;
  }

  function speed() {
    if (!held) return 0;
    const area = scroller();
    const { top, bottom, height } = viewport();
    const { rows, at } = held;
    const row = rows.rect(at).height;
    const band = Math.min(row, height / 4);
    if (band <= 0) return 0;
    const y = held.y;
    const scrolled = area.scrollTop - area.getBoundingClientRect().top - held.origin;
    // The queue may have history above the first movable song and padding below the last.
    if (y < top + band && rows.rect(rows.first()).top - scrolled < top - 0.5 && area.scrollTop > 0)
      return -10 * row * Math.min(1, (top + band - y) / band);
    if (y > bottom - band && rows.rect(rows.last()).bottom - scrolled > bottom + 0.5 && area.scrollTop + area.clientHeight < area.scrollHeight)
      return 10 * row * Math.min(1, (y - bottom + band) / band);
    return 0;
  }

  function scroll(now: number) {
    frame = 0;
    if (!held) return;
    if (!held.row.isConnected || !held.row.hasAttribute("data-row")) return cancel();
    const rate = speed();
    if (!rate) return;
    const area = scroller();
    const before = area.scrollTop;
    const by = rate * Math.min(50, Math.max(0, now - last)) / 1000 + leftover;
    last = now;
    area.scrollTop = before + by;
    leftover = by - (area.scrollTop - before);
    position();
    frame = requestAnimationFrame(scroll);
  }

  function cancel(e?: PointerEvent) {
    if (e && e.pointerId !== (held?.pointer ?? pressed?.id)) return;
    if (e?.type === "lostpointercapture" && e.target !== held?.row) return;
    letGo();
    if (frame) cancelAnimationFrame(frame);
    frame = 0;
    if (held) reset(held.rows);
    held = null;
  }

  const up = (e: PointerEvent) => {
    if (e.pointerId !== (held?.pointer ?? pressed?.id)) return;
    letGo();
    if (!held) return;
    if (frame) cancelAnimationFrame(frame);
    frame = 0;
    const { row, rows, fixed, long, at, to } = held;
    held = null;
    if (to === at) {
      place(row, 0, STEP_MS);
      row.classList.remove("held");
      coming?.disconnect();
      opts.hold?.(null);
      return;
    }
    // Its slot: where the row it lands on starts, or ends when it went down.
    // Right after the fixed row it lands under the caption there.
    const slot = to > at ? rows.rect(to).bottom - rows.rect(at).bottom + (to === fixed?.at ? tallOf(fixed.under) : 0) : rows.rect(to).top - rows.rect(at).top;
    dropping = true;
    place(row, slot, DROP_MS);
    setTimeout(() => {
      list.classList.add("landing");
      let over = false;
      const finish = (ms = 0) => {
        if (over) return;
        over = true;
        watch.disconnect();
        clearTimeout(timeout);
        reset(rows, ms);
        dropping = false;
      };
      // A cover or playing indicator can change before the new row order arrives.
      const watch = new MutationObserver(() => {
        if (long ? !row.isConnected || Number(row.dataset.at) !== at : list.querySelectorAll("[data-row]")[at] !== row) finish();
      });
      watch.observe(list, { childList: true });
      let timeout = setTimeout(finish, LANDING_MS);
      // The rows' places as drawn now: the list may have changed during the drop. A row gone from it (its
      // song taken out meanwhile) has no place left to move from or to.
      const slotRow = rows.row(to);
      if (!row.isConnected || !slotRow?.isConnected) return;
      if (opts.edgeScroll && (!row.hasAttribute("data-row") || !slotRow.hasAttribute("data-row"))) return;
      const asked = opts.moved(Number(row.dataset.at), Number(slotRow.dataset.at));
      if (!(asked instanceof Promise)) return;
      clearTimeout(timeout);
      asked.then(
        (done) => {
          if (done === false) finish(STEP_MS);
          else if (!over) timeout = setTimeout(finish, DONE_MS);
        },
        () => finish(STEP_MS),
      );
    }, reduced() ? 0 : DROP_MS);
  };

  // A finger holding a row moves it, not the page; a press held to take a row opens no menu.
  const touchMove = (e: TouchEvent) => {
    if (held) e.preventDefault();
  };
  const menu = (e: Event) => {
    if (held || pressed?.touch) {
      e.preventDefault();
      e.stopPropagation();
    }
  };
  const click = (e: Event) => {
    if (!dragged) return;
    e.preventDefault();
    e.stopPropagation();
    dragged = false;
  };

  list.addEventListener("pointerdown", down);
  list.addEventListener("pointermove", move);
  list.addEventListener("pointerup", up);
  list.addEventListener("pointercancel", cancel);
  list.addEventListener("lostpointercapture", cancel);
  list.addEventListener("touchmove", touchMove, { passive: false });
  list.addEventListener("contextmenu", menu, true);
  list.addEventListener("click", click, true);
  return {
    update(next: Options) {
      opts = next;
    },
    destroy() {
      cancel();
      list.removeEventListener("pointerdown", down);
      list.removeEventListener("pointermove", move);
      list.removeEventListener("pointerup", up);
      list.removeEventListener("pointercancel", cancel);
      list.removeEventListener("lostpointercapture", cancel);
      list.removeEventListener("touchmove", touchMove);
      list.removeEventListener("contextmenu", menu, true);
      list.removeEventListener("click", click, true);
    },
  };
}
