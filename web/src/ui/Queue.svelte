<script lang="ts">
  import { unpack } from "../records";
  import { keyAt } from "../state/keys";
  // The queue in play order: what played (dimmed), the song heard, what plays next. A click plays a
  // song, its button beside takes it out, and a song is dragged anywhere on its row to another place among
  // those still to come, one that has played too. As the desktop's, rows glide to where a move or
  // the next song puts them, and come and go folding.
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { sources } from "../state/sources.svelte";
  import { ask } from "../rpc";
  import { addToPlaylist, songMenu } from "../state/menus";
  import { itemHref } from "../state/route.svelte";
  import { beside, pointer, ui } from "../state/ui.svelte";
  import { W } from "../words";
  import type { PreviousQueue, QueueSong, Song } from "../state/types";
  import Cover from "./Cover.svelte";
  import { describedHint } from "./hints";
  import Icon from "./Icon.svelte";
  import PlayingBars from "./PlayingBars.svelte";
  import { Near } from "./near.svelte";
  import { sortable } from "./sortable";
  import { flip } from "svelte/animate";
  import { cubicOut } from "svelte/easing";
  import { fade, slide } from "svelte/transition";

  const n = $derived(player.now);
  const rows = $derived(n?.queue ?? []);
  const current = $derived(n?.current ?? -1);
  /** How many songs follow the one heard. */
  const after = $derived(current >= 0 ? rows.length - current - 1 : 0);
  /** What the whole queue takes (the core's `queue_actions`). */
  let offers = $state<string[]>([]);
  $effect(() => {
    void ask("queue_actions", rows.filter((s) => !s.unsealed).length, after, !!remote.jam?.guest).then((j) => (offers = unpack(j) as string[]));
  });
  /** AutoMix and autofill as the device playing the queue has them (the core's `queue_settings`); none in a
   * jam. Asked again after a setting changes, here (`ui.settingsRev`) or on that device (`now.modes`). */
  type QueueSetting = { name: string; options: string[]; value: string; on: boolean };
  let settings = $state<QueueSetting[]>([]);
  const plays = $derived(`${n?.device} ${n?.modes} ${!!remote.jam?.guest}`);
  $effect(() => {
    void ui.settingsRev;
    void plays;
    void ask("queue_settings").then((j) => (settings = unpack(j) as QueueSetting[]));
  });
  /** Autoplay before AutoMix, as Android's row has them (`queue_settings` gives AutoMix first). */
  const modes = $derived([...settings].sort((a, b) => Number(a.name === "autoMix") - Number(b.name === "autoMix")));
  const set = (q: QueueSetting, o: string) => void ask("queue_setting", q.name, o).then(() => ui.settingsRev++);
  const choose = (e: MouseEvent, q: QueueSetting) => {
    ui.drop(e, q.options.map((o) => ({ label: W.choice(q.name, o), chosen: o === q.value, run: () => set(q, o) })));
  };
  const guest = $derived(!!remote.jam?.guest);
  const canSkip = $derived(remote.can("skip"));
  let list = $state<HTMLOListElement>();
  /** A row's glide, ms, on one curve for both ways rows move at once ([cubicOut] in CSS), so they keep step. */
  const GLIDE_MS = 240;
  const CUBIC_OUT = "cubic-bezier(0.33, 1, 0.68, 1)";
  const still = () => document.documentElement.classList.contains("still");
  /** The rows and their captions, each kept by what it is (a song by its id and which copy of it), so a
   * song moved is the same row moved. "Playing next" is kept by the song it follows: a new song brings a
   * new caption rather than gliding one through the rows. */
  const items = $derived.by(() => {
    const copies = new Map<string, number>();
    const out: { key: string; head?: string; previous?: PreviousQueue; q?: QueueSong; at: number }[] = [];
    rows.forEach((q, at) => {
      if (at === 0 && current > 0) out.push({ key: "history", head: W.history, at });
      // With no song heard (`current` -1) it heads the list.
      if (at === current + 1) out.push({ key: `next:${out.at(-1)?.key ?? ""}`, head: W.playingNext, at });
      // Over the song heard, as Android's card: it goes along to the next one.
      if (at === current && n?.previousQueue) out.push({ key: `previous:${n.previousQueue.id}`, previous: n.previousQueue, at });
      const id = q.id ?? q.title ?? "";
      const copy = copies.get(id) ?? 0;
      copies.set(id, copy + 1);
      out.push({ key: `${id}#${copy}`, q, at });
    });
    return out;
  });
  /** More rows than this coming or going at once (a clear, its undo, another queue) draw the list anew,
   * as a new play order does: a row that leaves is measured and pinned for the others to glide past it,
   * and the browser lays out the whole list for each, so clearing 10,000 songs froze the page for minutes. */
  const MANY = 50;
  let drawn = new Set<string>();
  /** The rows the last change brought or took, and when. */
  let changed = new Set<string>();
  let changedAt = 0;
  let redrawn = 0;
  const whole = $derived.by(() => {
    const keys = new Set(items.map((item) => item.key));
    changed = new Set();
    for (const k of keys) if (!drawn.has(k)) changed.add(k);
    for (const k of drawn) if (!keys.has(k)) changed.add(k);
    if (changed.size > MANY) redrawn++;
    [drawn, changedAt] = [keys, performance.now()];
    return redrawn;
  });
  /** A long queue draws the rows near sight, its captions and the song heard. */
  const stays = $derived([...items.keys()].filter((i) => items[i].head || items[i].previous || items[i].at === current));
  const near = new Near(() => items.length, ".row", () => stays);
  /** A long queue's rows also come into the page and leave it as it scrolls: only a change of the queue
   * itself moves or folds them. */
  const settled = () => near.long && performance.now() - changedAt > GLIDE_MS;
  const fold = (node: Element, { key }: { key: string }) => (still() || settled() || (near.long && !changed.has(key)) ? { duration: 0 } : slide(node, { duration: 180 }));
  /** Rows glide to their new places, except while a dropped row lands where it was drawn already, and rows
   * nowhere near sight, which move at once: each glide starts a row at a time, and the browser lays out the
   * whole list again for each, so taking one song out of 10,000 froze the page for most of a minute. */
  const moved = (node: Element, places: { from: DOMRect; to: DOMRect }) => {
    const seen = list?.getBoundingClientRect();
    const near = (r: DOMRect) => !!seen && r.bottom > seen.top - seen.height && r.top < seen.bottom + seen.height;
    if (still() || settled() || node.matches(".gap, .landing *") || !(near(places.from) || near(places.to))) return { duration: 0 };
    return flip(node, places, { duration: GLIDE_MS, easing: cubicOut });
  };
  // The song heard is the list's first row, what played above it: when the list opens, and when the next
  // song takes over while the list rests on the one before. Scrolled somewhere else, it stays where it
  // was put; a song clicked in it is followed wherever the list was.
  let pinned = true;
  const shuffled = $derived(!!n?.shuffle);
  let shownShuffle: boolean | undefined;
  // By its place too: the row of the song before may still be leaving, marked as it was.
  const playing = () => list?.querySelector<HTMLElement>(`.current[data-at="${current}"]`);
  let direction = $state<"arrow-up" | "arrow-down" | null>(null);
  $effect(() => {
    void current;
    void whole;
    void shuffled;
    const row = playing();
    direction = null;
    if (!row || !list) return;
    const observer = new IntersectionObserver(([entry]) => {
      direction = entry.intersectionRatio >= 0.5 ? null : entry.boundingClientRect.top < (entry.rootBounds?.top ?? 0) ? "arrow-up" : "arrow-down";
    }, { root: list, threshold: 0.5 });
    observer.observe(row);
    return () => observer.disconnect();
  });
  function follow() {
    const row = playing();
    if (!list || !row) return;
    pinned = true;
    list.scrollTop = rowTop(list, row);
  }
  // Only narrow layouts leave room for a fade above the first row.
  const rowTop = (list: HTMLElement, row: HTMLElement) => {
    // The card over the song heard comes with it.
    const card = row.previousElementSibling as HTMLElement | null;
    return (card?.matches(".previous") ? card : row).offsetTop - parseFloat(getComputedStyle(list).paddingTop);
  };
  $effect(() => {
    void current;
    const sameOrder = shownShuffle === shuffled;
    shownShuffle = shuffled;
    const el = playing();
    if (!list || !el || !pinned) return;
    // Where it is laid out, not where a glide draws it just now. Followed to the next song, the rows in
    // sight glide up from where they were drawn rather than the list jumping.
    const top = rowTop(list, el);
    const by = top - list.scrollTop;
    list.scrollTop = top;
    if (sameOrder && by && !still()) glide(list, by);
  });
  /** The rows in sight drawn `by` px lower than they are, gliding home; the captions fade back in. */
  function glide(list: HTMLElement, by: number) {
    const top = list.scrollTop - Math.abs(by);
    const bottom = list.scrollTop + list.clientHeight + Math.abs(by);
    for (const row of list.children as HTMLCollectionOf<HTMLElement>) {
      if (row.offsetTop + row.offsetHeight < top || row.offsetTop > bottom) continue;
      row.animate([{ transform: `translateY(${by}px)` }, { transform: "none" }], { duration: GLIDE_MS, easing: CUBIC_OUT, composite: "add" });
      // A caption the song passes on its way up comes back where it now is rather than under it.
      if (row.classList.contains("head")) row.animate([{ opacity: 0 }, { opacity: 0, offset: 0.85 }, { opacity: 1 }], { duration: GLIDE_MS + 120 });
    }
  }
  /** Where a scroll left the list decides whether it follows the next song. */
  function rested() {
    const el = playing();
    if (!list || !el) return;
    pinned = Math.abs(rowTop(list, el) - list.scrollTop) < el.offsetHeight / 2;
  }
  /** Plays song `q` where the queue holds it now (a menu's song, wherever the queue moved it). */
  const jump = (q: QueueSong) => {
    pinned = true;
    void player.control("jump", q.index, q.key);
  };
  /** On a touch screen a swipe either way lets the card go, as Home's Continue card on the phone. */
  const swiped = (card: HTMLElement, go: () => void) => {
    let from: { x: number; y: number; on: boolean } | null = null;
    const down = (e: PointerEvent) => (from = e.pointerType !== "mouse" && !(e.target as Element).closest("button") ? { x: e.clientX, y: e.clientY, on: false } : null);
    const drag = (e: PointerEvent) => {
      if (!from) return;
      const [x, y] = [e.clientX - from.x, e.clientY - from.y];
      if (!from.on && Math.hypot(x, y) > 8) {
        if (Math.abs(x) < 2 * Math.abs(y)) return void (from = null);
        from.on = true;
        card.setPointerCapture(e.pointerId);
      }
      if (from.on) card.style.transform = `translateX(${x}px)`;
    };
    const up = (e: PointerEvent) => {
      const active = from?.on;
      const x = from ? e.clientX - from.x : 0;
      from = null;
      if (!active) return;
      const gone = e.type === "pointerup" && Math.abs(x) > card.offsetWidth * 0.3;
      const to = gone ? `translateX(${Math.sign(x) * (list?.clientWidth ?? card.offsetWidth)}px)` : "none";
      const slid = card.animate([{ transform: card.style.transform }, { transform: to }], { duration: still() ? 0 : 160, easing: CUBIC_OUT });
      card.style.transform = gone ? to : "";
      if (gone) slid.onfinish = go;
    };
    card.addEventListener("pointerdown", down);
    card.addEventListener("pointermove", drag);
    card.addEventListener("pointerup", up);
    card.addEventListener("pointercancel", up);
  };
  /** The song heard stays where it is, its card over it and "Playing next" under it. */
  const fixed = () => {
    const row = playing();
    return row ? {
      at: current,
      row,
      over: list?.querySelector<HTMLElement>('[data-rides="over"]'),
      under: list?.querySelector<HTMLElement>('[data-rides="under"]'),
    } : null;
  };
  const move = (from: number, to: number) => player.control("move_song", from, to);
</script>

<div class="box">
{#if offers.length > 0 || n?.from || n?.nextSongs}
  <div class="top">
    <!-- Where what plays next comes from (the core's `QueueRows::from`), else how much plays next. -->
    <span class="from clip">{n?.from ? W.queueFrom(n.from) : n?.nextSongs ? W.nextCaption(n.nextSongs, n.nextSeconds) : ""}</span>
    {#if direction}
      <button class="glyph follow" aria-label={W.showCurrentSong} data-hint onclick={follow}><Icon name={direction} /></button>
    {/if}
    {#if offers.includes("Clear")}<button class="clear" onclick={() => void player.clear(after)}>{W.clear}</button>{/if}
    {#if offers.includes("AddToPlaylist")}<button class="keep" aria-label={W.addToPlaylist} data-hint onclick={() => void addToPlaylist(rows as Song[])}><Icon name="plus-circle" /></button>{/if}
  </div>
{/if}
{#if !guest || modes.length > 0}
  <!-- One row of controls, as Android's queue: autoplay and AutoMix, then shuffle and repeat at the right. -->
  <div class="modes" data-menu-row>
    {#each modes as q (q.name)}
      {@const name = W.settingNames[q.name] ?? q.name}
      {@const hint = `${name}: ${W.choice(q.name, q.value)}`}
      <button class="mode wide" class:on={q.on} data-setting={q.name} aria-pressed={q.on} aria-label={hint} data-hint onclick={(e) => choose(e, q)}>
        <Icon name={q.name === "autoMix" ? "sine-wave" : "sparks"} />
        <span class="clip">{q.name === "autoMix" ? name : W.autoplay}</span>
      </button>
    {/each}
    {#if !guest}
      <button class="mode" class:on={!!n?.shuffle} aria-pressed={!!n?.shuffle} aria-label={W.shuffle} data-hint onclick={() => void player.control("shuffle", !n?.shuffle)}><Icon name="shuffle" /></button>
      <button class="mode" class:on={!!n?.repeat} aria-pressed={!!n?.repeat} aria-label={W.repeat} {...describedHint(n?.repeat === 1 ? W.repeatOne : undefined)} onclick={() => void player.control("cycle_repeat")}><Icon name={n?.repeat === 1 ? "repeat-once" : "repeat"} /></button>
    {/if}
  </div>
{/if}
<ol class="queue" id="queue" bind:this={list} onscrollend={rested} use:near.watch use:sortable={{ moved: (from, to) => move(rows[from].index, rows[to].index), whole: true, edgeScroll: true, long: () => (near.long ? { first: 0, count: rows.length } : null), fixed, hold: (at) => near.hold(at === null ? null : items.findIndex((item) => item.q && item.at === at)) }}>
  <!-- A new play order, or most rows changed at once, replaces the rows in place, without a move or a fold
       for every song. -->
  {#key shuffled}{#key whole}
    {#each near.pieces as p (p.gap ? `gap:${p.nth}` : keyAt(items, p.at, (item) => item.key))}
      {@const item = items[p.at]}
      {@const q = p.gap ? undefined : item.q}
      {@const at = item.at}
      <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
      <li
        class={p.gap ? "gap" : q ? "row" : item.previous ? "previous" : "head"}
        style:height={p.gap ? near.tall(p) : undefined}
        aria-hidden={p.gap ? "true" : undefined}
        aria-setsize={near.long && q ? rows.length : undefined}
        aria-posinset={near.long && q ? at + 1 : undefined}
        data-piece={p.at}
        animate:moved
        transition:fold={{ key: p.gap ? "" : item.key }}
        oncontextmenu={(e) => q?.id && (e.preventDefault(), void songMenu(q as Song, pointer(e), canSkip ? { play: () => jump(q) } : {}))}
        class:current={q && at === current}
        aria-current={q && at === current ? "true" : undefined}
        class:past={q && at < current}
        data-row={q && n?.reorderable ? "" : undefined}
        data-rides={!q && !p.gap && item.key !== "history" ? (item.previous ? "over" : "under") : undefined}
        data-at={q ? at : undefined}
      >
        {#if q}
          <span class="art">
            <Cover src={q.cover} mark={sources.mark(q)} />
            <!-- The song playing: its cover darkened under the playing bars, as the desktop's. -->
            {#if at === current}<span class="now"><PlayingBars moving={player.advancing} /></span>{/if}
          </span>
          <span class="text">
            {#if canSkip}
              <button class="play title clip" onclick={() => jump(q)}>{q.title ?? q.id ?? ""}</button>
            {:else}
              <span class="title clip">{q.title ?? q.id ?? ""}</span>
            {/if}
            <!-- The artists, then the album with the dash before it; each opens its page. -->
            <span class="sub">
              {#if q.artistId}<a class="artist clip" data-still href={itemHref("artist", q.artistId, { source: q.source })}>{q.artist ?? ""}</a>{:else}<span class="artist clip">{q.artist ?? ""}</span>{/if}
              {#if q.album || q.albumId}<span class="album">{#if q.artist}<span class="dash">&nbsp;—&nbsp;</span>{/if}{#if q.albumId}<a class="clip" data-still href={itemHref("album", q.albumId, { source: q.source })}>{q.album || W.single}</a>{:else}<span class="clip">{q.album}</span>{/if}</span>{/if}
            </span>
          </span>
          <!-- Who asked for it in the jam. -->
          {#if q.by}<span class="by clip" title={W.jamAddedBy(q.by)}>{q.by}</span>
          {:else if q.id && remote.jam?.unplayable.includes(q.id)}<span class="by clip">{W.jamSkippedHere}</span>{/if}
          {#if q.id}
            <button class="tool" data-still aria-label={W.more} data-hint onclick={(e) => void songMenu(q as Song, beside(e), canSkip ? { play: () => jump(q) } : {})}><Icon name="more-horiz" /></button>
          {/if}
          {#if at !== current && remote.can("reorder")}
            <button class="tool" data-still aria-label={W.remove} data-hint onclick={() => void player.remove(q)}><Icon name="xmark" /></button>
          {/if}
        {:else if !p.gap && item.previous}
          {@const previous = item.previous}
          {@const go = () => void player.dismissQueue(previous.id)}
          <div class="row card" use:swiped={go}>
            <span class="art pile" class:one={previous.covers.length < 2}>
              {#each previous.covers as cover, i (i)}
                <span style:--at={previous.covers.length > 1 ? i / (previous.covers.length - 1) : 0} style:z-index={3 - i}><Cover src={cover} radius="6px" /></span>
              {:else}
                <span><Cover /></span>
              {/each}
            </span>
            <span class="text">
              <span class="label clip">{W.previousQueue}</span>
              <span class="title clip">{W.songCount(previous.songs)}</span>
            </span>
            <button class="clear restore" onclick={() => void player.restoreQueue(previous.id)}>{W.restoreQueue}</button>
            <button class="tool" aria-label={W.close} data-hint onclick={go}><Icon name="xmark" /></button>
          </div>
        {:else if !p.gap}
          {item.head}
          {#if at === current + 1 && n?.from && n.nextSongs}
            <span class="remaining clip">{W.nextCaption(n.nextSongs, n.nextSeconds)}</span>
          {/if}
        {/if}
      </li>
    {:else}
      <li class="none">{W.nothingPlaying}</li>
    {/each}
  {/key}{/key}
</ol>
{#if ui.undo}
  <!-- What was just taken out, while the core still puts it back. -->
  <div class="undo" role="status" in:fade={{ duration: still() ? 0 : 180 }} out:fade={{ duration: still() ? 0 : 120 }}>
    <span class="clip">{ui.undo.text}</span>
    <button onclick={() => void player.putBack()}>{W.undo}</button>
  </div>
{/if}
</div>

<style>
  .box {
    position: relative;
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
  }
  /* The queue's head: where what plays next comes from, Clear and the glyph that keeps it as a playlist, in
     the quiet ink, as the desktop's. */
  /* On the rows' edges: "From" where a row's cover starts, the + glyph's ring where its buttons end (4px in).
   * Center Repeat under +. Their hit areas reach 3px past the edge so the ring sits 4px in. */
  /* Showing the shortcut during a drag must leave the list edge in place. */
  .follow {
    width: 32px;
    height: 32px;
  }
  .follow :global(.icon) {
    width: 16px;
    height: 16px;
  }
  .top {
    display: flex;
    align-items: center;
  }
  .keep {
    margin-right: -3px;
  }
  .from {
    flex: 1;
    min-width: 0;
    padding-left: 8px;
    font-size: 12px;
    color: var(--ink2);
  }
  .clear {
    flex: none;
    min-height: 32px;
    min-width: 64px;
    padding: 0 10px;
    white-space: nowrap;
    border-radius: 999px;
    color: var(--ink2);
    font-size: 13px;
    font-weight: 600;
  }
  .keep {
    display: grid;
    place-items: center;
    width: 32px;
    height: 32px;
    border-radius: 999px;
    color: var(--ink2);
  }
  .keep :global(.icon) {
    width: 20px;
    height: 20px;
  }
  .clear:hover,
  .keep:hover {
    background: var(--hover);
  }
  .restore {
    color: var(--ink);
    font-weight: 600;
  }
  /* Keep the mode controls on one line. */
  /* On the rows' edges, as the line above: from where a row's cover starts to where its buttons end. */
  .modes {
    container-type: inline-size;
    display: flex;
    gap: 8px;
    padding: 2px 0 10px 8px;
  }
  .mode {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    flex: none;
    width: 64px;
    height: 36px;
    padding: 0 10px;
    border-radius: var(--r-card);
    position: relative;
    color: var(--ink2);
    font-size: 13px;
    font-weight: 600;
    transition: background-color var(--feedback), color var(--feedback);
  }
  .mode:last-child:not(.wide) {
    width: 32px;
    padding: 0;
    margin-right: -3px;
    margin-left: -8px;
  }
  .mode.wide {
    justify-content: flex-start;
    padding: 0;
    flex: 1;
    width: auto;
    /* Leave room for the translated label before sharing the remaining space. */
    min-width: max-content;
  }
  .mode.on {
    color: var(--accent);
  }
  .mode.on:not(.wide) :global(.icon) {
    transform: scale(1.1);
  }
  .mode :global(.icon) {
    flex: none;
    width: 19px;
    height: 19px;
  }
  .mode:hover {
    background: var(--hover);
  }
  .mode:active,
  .clear:active,
  .keep:active {
    background: var(--press);
  }
  .undo {
    position: absolute;
    left: 50%;
    bottom: 12px;
    transform: translateX(-50%);
    display: flex;
    align-items: center;
    gap: 12px;
    max-width: min(320px, calc(100% - 24px));
    padding: 6px 10px 6px 14px;
    border-radius: 24px;
    background: var(--surface);
    border: var(--hairline) solid var(--hair);
    font-size: 13px;
  }
  .undo button {
    font-weight: 600;
    font-size: 15px;
  }
  /* Rows go soft at both ends, as the lyrics do: a mask, since a colour laid over the cover's wash meets it
     in a line. */
  .queue {
    --fade-top: 20px;
    position: relative;
    list-style: none;
    /* The mask reaches the panel edges so the card can slide through the gutters. */
    --side: var(--queue-side, 12px);
    --art-inset: 8px;
    margin: 0 calc(-1 * var(--side));
    padding: var(--fade-top) var(--side) 0;
    overflow-x: hidden;
    overflow-y: auto;
    overflow-anchor: none;
    flex: 1;
    min-height: 0;
    mask-image: linear-gradient(transparent, #000 var(--fade-top), #000 calc(100% - 64px), transparent);
  }
  /* Keep the song under the pointer legible while the list moves past it. */
  .queue:has(:global(.held)) {
    mask-image: none;
  }
  /* Room after the last song, so any song, the last too, can be the list's first row. */
  .queue::after {
    content: "";
    display: block;
    height: calc(100% - 52px);
  }
  .remaining {
    margin-inline-start: auto;
    font-weight: 500;
    text-transform: none;
    letter-spacing: normal;
  }
  .head {
    display: flex;
    gap: 8px;
    font-size: 11.5px;
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--ink2);
    padding: 18px 8px 8px;
  }
  /* A row: its cover, its words and its buttons; a click anywhere but on a link or button plays it. */
  .row {
    position: relative;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 4px 6px var(--art-inset);
    border-radius: 12px;
  }
  .row:hover {
    background: var(--hover);
  }
  .row:not(:global(.held)):has(.play:active) {
    background: var(--press);
  }
  .row.current .title {
    color: var(--accent);
    font-weight: 600;
  }
  .row.past:not(:global(.held)) {
    opacity: 0.5;
  }
  .row:global(.held) {
    z-index: 1;
    background: var(--surface);
    box-shadow: 0 0 0 var(--hairline) var(--hair);
  }
  /* A row to come is taken anywhere: no words picked or callout on a long press. */
  .row[data-row] {
    user-select: none;
    -webkit-user-select: none;
    -webkit-touch-callout: none;
  }
  .play {
    display: block;
    width: 100%;
    text-align: left;
  }
  .play::before {
    content: "";
    position: absolute;
    inset: 0;
    border-radius: inherit;
  }
  .sub a,
  .row .tool,
  .by {
    position: relative;
    z-index: 1;
  }
  .art {
    position: relative;
    width: 40px;
    flex: none;
  }
  .now {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    border-radius: var(--r-cover);
    background: #0006;
    color: #fff;
  }
  .text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .title {
    font-size: 15px;
  }
  .sub {
    display: flex;
    min-width: 0;
    font-size: 13px;
    color: var(--ink2);
  }
  .sub .artist {
    flex: none;
    max-width: 100%;
  }
  /* A long artist leaves the album room to say something. */
  .sub .artist:not(:last-child) {
    max-width: 60%;
  }
  /* The dash stays beside the album, whichever way its name reads. */
  .sub .album {
    display: flex;
    flex: 1 1 0;
    min-width: 0;
  }
  .dash {
    flex: none;
  }
  .sub a:hover {
    color: var(--ink);
    text-decoration: underline;
  }
  /* Who asked for it in the jam, on a small plate. */
  .by {
    flex: none;
    max-width: 86px;
    padding: 2px 7px;
    border-radius: 9px;
    background: var(--line);
    color: var(--ink2);
    font-size: 10px;
    font-weight: 600;
  }
  .tool {
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    border-radius: 50%;
    color: var(--ink2);
    opacity: 0;
  }
  .tool :global(.icon) {
    width: 20px;
    height: 20px;
  }
  /* The queue played before this one: Home's Continue card as tall as a row, its covers and its × in the
     rows' own columns. */
  .previous {
    padding-bottom: 6px;
  }
  .card,
  .card:hover {
    background: var(--surface);
  }
  .row.card {
    --extra: min(var(--side), 14px - var(--art-inset));
    margin-inline: calc(-1 * var(--extra));
    padding-block: var(--gap-tight);
    padding-inline: calc(var(--art-inset) + var(--extra)) calc(4px + var(--extra));
    border-radius: var(--r-tile);
    touch-action: pan-y;
  }
  .card .label {
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--ink2);
  }
  .card .tool {
    opacity: 1;
  }
  .card .restore {
    min-width: 0;
  }
  .pile {
    height: 40px;
  }
  .pile > span {
    position: absolute;
    width: 29px;
    left: calc(11px * var(--at, 0));
    bottom: calc(11px * var(--at, 0));
    border-radius: 6px;
    box-shadow: 0 0 0 1.5px var(--surface);
  }
  .pile.one > span {
    width: 40px;
  }
  .row:hover .tool,
  .tool:focus-visible {
    opacity: 1;
  }
  @media (hover: none) {
    .tool {
      opacity: 1;
    }
  }
  .none {
    color: var(--ink2);
    padding: 24px 8px;
  }
  /* The desktop's measures on a wide window: rows 54 px high, the cover 7 px in, the captions small. */
  @media (min-width: 720px) {
    /* A row's cover starts 7px in, and the + button is 26px: its ring 4px inside, on the edge. */
    .top {
      padding: 0 0 4px;
    }
    .from {
      padding-left: 7px;
    }
    .keep {
      width: 26px;
      height: 26px;
      margin-right: 0;
    }
    .modes {
      gap: 6px;
      padding: 2px 0 8px 7px;
    }
    .mode:last-child:not(.wide) {
      width: 26px;
      margin-right: 0;
      margin-left: -6px;
    }
    .mode.wide {
      max-width: 108px;
    }
    .mode:not(.wide):nth-last-child(2) {
      margin-left: auto;
    }
    .mode {
      width: 64px;
      height: 30px;
      border-radius: 9px;
      font-size: 12px;
    }
    .mode :global(.icon) {
      width: 17px;
      height: 17px;
    }
    .follow {
      width: 28px;
      height: 28px;
    }
    .clear {
      min-height: 28px;
    }
    .head {
      padding: 10px 7px 4px;
      font-size: 11px;
      letter-spacing: 0.5px;
    }
    .queue {
      --art-inset: 7px;
      padding-top: 0;
      mask-image: linear-gradient(#000 calc(100% - 64px), transparent);
    }
    .row {
      gap: 12px;
      padding: 7px 4px 7px var(--art-inset);
      border-radius: 15px;
    }
    .row.past:not(:global(.held)) {
      opacity: 0.45;
    }
    .title {
      font-size: 14px;
      line-height: 18px;
    }
    .sub {
      font-size: 12px;
      line-height: 16px;
    }
    .tool {
      width: 26px;
      height: 26px;
    }
    .tool :global(.icon) {
      width: 13px;
      height: 13px;
    }
  }
  @container (max-width: 326px) {
    .mode {
      width: 40px;
      padding-inline: 5px;
      font-size: 12px;
    }
    .mode.wide :global(.icon) {
      display: none;
    }
  }
  @container (max-width: 240px) {
    .mode.wide :global(.icon) {
      display: block;
    }
    .mode.wide span {
      display: none;
    }
  }
</style>
