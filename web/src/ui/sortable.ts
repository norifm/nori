// A list whose rows ([data-row], each with its place in `data-at`) are dragged to another place, by mouse
// or touch, as Android's queue: the row held follows the pointer, the rows it passes step out of its way,
// and on letting go it glides into its slot and `moved(from, to)` is asked. A row with a handle
// ([data-handle]) is taken by it at once; with `whole`, a row is taken anywhere but on its own buttons
// ([data-still]): by a mouse once it moves a little (a click still plays), by a finger once it has rested
// a moment (a swipe still scrolls). The rows keep where they were drawn until the list has changed, so
// nothing slides back first; while they land the list carries `landing`, for its own animation to wait.

const STEP_MS = 160;
const DROP_MS = 120;
/** A move that never changes the list does not hold the rows up for good. */
const LANDING_MS = 1000;
/** How far a mouse moves a row before it is a drag, not a click, px. */
const MOUSE_SLOP = 4;
/** How long a finger rests on a row to take it, ms, and how far it may wander meanwhile, px. */
const PRESS_MS = 350;
const PRESS_SLOP = 8;

type Options = { moved: (from: number, to: number) => unknown; whole?: boolean; edgeScroll?: true | "page" };

export function sortable(list: HTMLElement, options: Options) {
  let opts = options;
  let held: { row: HTMLElement; rows: HTMLElement[]; rects: DOMRect[]; at: number; to: number; y: number; pointer: number; start: number; origin: number } | null = null;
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
  const reset = (rows: HTMLElement[]) => {
    for (const r of rows) {
      place(r, 0, 0);
      r.classList.remove("held");
    }
    list.classList.remove("landing");
  };

  function take(row: HTMLElement, pointer: number, y: number) {
    const rows = [...list.querySelectorAll<HTMLElement>("[data-row]")];
    const at = rows.indexOf(row);
    if (at < 0) return;
    held = { row, rows, rects: rows.map((r) => r.getBoundingClientRect()), at, to: at, y, pointer, start: y, origin: opts.edgeScroll ? scroller().scrollTop - scroller().getBoundingClientRect().top : 0 };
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
    const { row, rows, rects, at, y, start, origin } = held;
    const tall = rects[at].height;
    let dy = y - start;
    if (opts.edgeScroll) {
      // Keep the lifted row visible when the pointer leaves the list.
      const bounds = viewport();
      const rowTop = Math.max(bounds.top, Math.min(rects[at].top + dy, bounds.bottom - tall));
      // During a drag both the scroll offset and the header above the queue can change.
      dy = rowTop - rects[at].top + (scroller().scrollTop - scroller().getBoundingClientRect().top - origin);
    }
    const mid = rects[at].top + tall / 2 + dy;
    const center = (i: number) => rects[i].top + rects[i].height / 2;
    // With edge scrolling, drop in the closest slot even at the last visible row.
    const boundary = (i: number) => opts.edgeScroll ? (center(i) + center(i + 1)) / 2 : center(i < at ? i : i + 1);
    let to = held.to;
    while (to < rows.length - 1 && mid > boundary(to)) to++;
    while (to > 0 && mid < boundary(to - 1)) to--;
    place(row, dy, 0);
    if (held.to === to) return;
    // Only the rows crossed since the previous frame need to change.
    for (let i = Math.min(held.to, to); i <= Math.max(held.to, to); i++) {
      if (i !== at) place(rows[i], i > at && i <= to ? -tall : i < at && i >= to ? tall : 0, STEP_MS);
    }
    held.to = to;
  }

  function speed() {
    if (!held) return 0;
    const area = scroller();
    const { top, bottom, height } = viewport();
    const row = held.rects[held.at].height;
    const band = Math.min(row, height / 4);
    if (band <= 0) return 0;
    const y = held.y;
    const scrolled = area.scrollTop - area.getBoundingClientRect().top - held.origin;
    // The queue may have history above the first movable song and padding below the last.
    if (y < top + band && held.rects[0].top - scrolled < top - 0.5 && area.scrollTop > 0)
      return -10 * row * Math.min(1, (top + band - y) / band);
    if (y > bottom - band && held.rects[held.rects.length - 1].bottom - scrolled > bottom + 0.5 && area.scrollTop + area.clientHeight < area.scrollHeight)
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
    const { row, rows, rects, at, to } = held;
    held = null;
    if (to === at) {
      place(row, 0, STEP_MS);
      row.classList.remove("held");
      return;
    }
    // Its slot: where the row it lands on starts, or ends when it went down.
    const slot = to > at ? rects[to].bottom - rects[at].bottom : rects[to].top - rects[at].top;
    dropping = true;
    place(row, slot, DROP_MS);
    setTimeout(() => {
      list.classList.add("landing");
      const finish = () => {
        watch.disconnect();
        clearTimeout(timeout);
        reset(rows);
        dropping = false;
      };
      // A cover or playing indicator can change before the new row order arrives.
      const watch = new MutationObserver(() => {
        if (list.querySelectorAll("[data-row]")[at] !== row) finish();
      });
      watch.observe(list, { childList: true });
      const timeout = setTimeout(finish, LANDING_MS);
      // The rows' places as drawn now: the list may have changed during the drop. A row gone from it (its
      // song taken out meanwhile) has no place left to move from or to.
      if (!rows[at].isConnected || !rows[to].isConnected) return;
      if (opts.edgeScroll && (!rows[at].hasAttribute("data-row") || !rows[to].hasAttribute("data-row"))) return;
      void opts.moved(Number(rows[at].dataset.at), Number(rows[to].dataset.at));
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
