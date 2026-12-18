<script lang="ts">
  // An album's, playlist's or artist's head: the cover, the title, who, what the list holds ("2026 · 4 songs ·
  // 8:00 · MP3 128 kbps"), Play and Shuffle (dimmed until the songs are read, and on a list with none,
  // `playable`), and the page's own buttons (the seal, what the core offers for its songs, a menu). A right
  // click on the cover or the title opens the menu of the page's `item` (its `itemMark`). The page and the
  // chrome wear the season's paper dyed with the cover except in Midnight. `mosaic`: covers drawn as a mix's in
  // the cover's place, for a page with no picture of its own (a genre's, a decade's); `pending` while that page
  // is read, its picture and what it holds keeping their room until they come.
  import type { Snippet } from "svelte";
  import { lendCover } from "../state/lend.svelte";
  import type { itemMark } from "../state/menus";
  import { fade } from "svelte/transition";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import { motion, still } from "./motion";

  let {
    cover,
    mosaic,
    title,
    round = false,
    fallback = "compact-disc",
    by,
    label = "",
    onplay,
    playable = true,
    actions,
    item,
    record,
    pending = false,
  }: { cover?: string; mosaic?: string[]; title: string; round?: boolean; fallback?: string; by?: Snippet; label?: string; onplay: (shuffle: boolean) => void; playable?: boolean; actions?: Snippet; item?: ReturnType<typeof itemMark>; record?: string; pending?: boolean } = $props();

  // The cover's colors, lent to the page and the chrome while it is open; the season's until they come. The
  // page of one `record` (its id) keeps those of the first cover it had.
  lendCover(() => cover, () => record);
</script>

<div class="hero" class:collection={!!mosaic} class:circle={round} class:pending class:illustrated={!ui.wide && (mosaic !== undefined || !!(record && cover))}>
  <div class="art" class:soft-edge={!!record && !!cover && !ui.wide} {...item}><Cover src={cover} {mosaic} {round} radius="var(--hero-art)" {fallback} /></div>
  <div class="text">
    <h1 {...item}>{title}</h1>
    {#if by}<div class="by">{@render by()}</div>{/if}
    {#if (label || pending) && !ui.wide}<div class="label">{@render held()}</div>{/if}
    <div class="hero-actions">
      <button class="pill" disabled={!playable} data-key-play onclick={() => onplay(false)}><Icon name="play-solid" />{W.play}</button>
      <button class="pill quiet shuffle" disabled={!playable} data-key-shuffle aria-label={W.shuffle} title={W.shuffle} onclick={() => onplay(true)}><Icon name="shuffle" /><span>{W.shuffle}</span></button>
      <span class="grow"></span>
      {@render actions?.()}
    </div>
  </div>
</div>
<!-- On a wide window what the list holds stands on a line of its own over it, as the desktop's. -->
{#if ui.wide}<div class="info clip">{@render held()}</div>{/if}
<!-- What the list holds fades in when the page's answer brings it, and from one count to the next. -->
{#snippet held()}{#key label}<span in:fade={{ duration: still() ? 0 : motion.fadeMs }}>{label || (pending ? "\u00a0" : "")}</span>{/key}{/snippet}

<style>
  /* A picture still on its way: its plate, without the glyph of a page that has none. */
  .pending .art :global(.cover > *) {
    visibility: hidden;
  }
  .hero {
    --hero-art: var(--r-card);
    display: flex;
    align-items: flex-end;
    gap: 32px;
    margin-bottom: 28px;
  }
  .art {
    width: 240px;
    flex: none;
  }
  .text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  h1 {
    font-size: 34px;
    line-height: 1.15;
  }
  .by {
    font-size: 20px;
    font-weight: 500;
    color: var(--ink2);
  }
  .by :global(a:hover) {
    color: var(--ink);
  }
  .label {
    font-size: 13px;
    color: var(--ink2);
  }
  .hero-actions {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-top: 18px;
  }
  .hero-actions .pill {
    min-width: 116px;
  }
  .grow {
    flex: 1;
  }
  /* The desktop's head on a wide window: the cover 270 px, the name 70 px down its side, the buttons at its
     foot: Shuffle a bare glyph before Play, as on Android. */
  @media (min-width: 720px) {
    .hero {
      --hero-art: 8px;
      align-items: stretch;
      gap: 28px;
      margin-bottom: 26px;
    }
    .art {
      width: 270px;
    }
    .text {
      gap: 2px;
      padding-top: 70px;
    }
    h1 {
      font-size: 30px;
      letter-spacing: -0.3px;
    }
    .by {
      color: var(--ink);
    }
    .hero-actions {
      gap: 6px;
      margin-top: auto;
      padding-top: 16px;
    }
    .hero-actions .pill {
      min-width: 180px;
      padding: 0 24px;
    }
    .hero-actions .shuffle {
      order: -1;
      min-width: 48px;
      width: 48px;
      height: 48px;
      padding: 0;
      background: none;
    }
    .shuffle :global(.icon) {
      width: 24px;
      height: 24px;
    }
    .shuffle span {
      display: none;
    }
    .hero-actions :global(.glyph .icon) {
      width: 24px;
      height: 24px;
    }
    .info {
      height: 49px;
      line-height: 48px;
      margin-bottom: 26px;
      border-bottom: 1px solid var(--hair);
      font-size: 13px;
      color: var(--ink2);
    }
  }
  @media (min-width: 720px) and (max-width: 849px) {
    .hero-actions .pill:not(.shuffle) {
      min-width: 100px;
      padding-inline: 14px;
    }
  }
  @media (max-width: 719px) {
    .hero {
      flex-direction: column;
      align-items: center;
      text-align: center;
      gap: 18px;
    }
    .art {
      width: min(260px, 70vw);
    }
    .illustrated .art {
      --hero-art: 0px;
      position: relative;
      margin-top: calc(-1 * var(--top-h) - 50px);
      margin-bottom: -48px;
      width: 100vw;
      height: min(100vw, 54dvh);
      mask-image: linear-gradient(black 62%, transparent);
    }
    .illustrated .art :global(.cover) {
      height: 100%;
    }
    .text {
      position: relative;
      width: 100%;
    }
    .label {
      color: var(--ink2);
      font-size: clamp(12px, 3.5vw, 13px);
      white-space: nowrap;
      overflow-x: auto;
      scrollbar-width: none;
    }
    h1 {
      font-size: 27px;
    }
    .by {
      font-size: 17px;
    }
    .hero-actions {
      align-self: stretch;
      justify-content: center;
      gap: 4px;
    }
    .hero-actions .pill {
      flex: 1;
      min-width: 0;
      max-width: 170px;
      padding: 0 12px;
    }
    .hero-actions .shuffle {
      order: -1;
      flex: 0 0 40px;
      padding: 0;
      background: transparent;
    }
    .shuffle span {
      display: none;
    }
    .grow {
      display: none;
    }
  }
  @media (max-width: 359px) {
    .hero-actions {
      gap: 0;
    }
    .hero-actions .pill:not(.shuffle) {
      padding-inline: 4px;
    }
    .hero-actions :global(.glyph) {
      width: 40px;
    }
  }
  /* Genre and decade pages keep the album head's button layout and info bar with a smaller cover. */
  @media (min-width: 720px) {
    .hero.collection {
      margin-bottom: 14px;
    }
    .collection .art {
      width: 144px;
    }
    .collection .text {
      padding-top: 20px;
    }
    .hero.collection + .info {
      margin-bottom: 16px;
    }
  }
  @media (max-width: 719px) {
    .hero.collection {
      display: contents;
    }
    .collection .art {
      display: none;
    }
    .collection.illustrated .art {
      width: 100vw;
      display: block;
      margin-inline: calc(-1 * var(--gutter));
      margin-bottom: 0;
      height: clamp(120px, 42vw, 190px);
    }
    .collection .text {
      position: sticky;
      top: 0;
      z-index: 1;
      padding-block: 8px;
      margin-bottom: 8px;
      text-align: center;
      background: var(--page);
      border-bottom: 1px solid var(--hair);
    }
    .collection h1 {
      overflow-wrap: anywhere;
    }
    .collection .label {
      order: 1;
      text-align: left;
      margin-top: 8px;
    }
    .collection .hero-actions {
      margin-top: 8px;
    }
    .collection .pill:not(.shuffle) {
      flex: 1;
      max-width: none;
    }
  }
</style>
