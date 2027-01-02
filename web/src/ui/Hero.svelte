<script lang="ts">
  // An album's, playlist's or artist's head: the cover, the title, who, what the list holds ("2026 · 4 songs ·
  // 8:00 · MP3 128 kbps"), Play and Shuffle (dimmed until the songs are read, and on a list with none,
  // `playable`; only on one with none where the page says it is still `reading`, and no Pause on one known to be
  // `empty`; Play is Pause while the queue `page` started sounds), and the page's own buttons (the seal, what the core offers for its songs, a menu). A right
  // click on the cover or the title opens the menu of the page's `item` (its `itemMark`). The page and the
  // chrome wear the season's paper dyed with the cover except in Midnight. `mosaic`: covers drawn as a mix's in
  // the cover's place; `collection`: a page with no picture of its own (a genre's, a decade's); `pending` while that page
  // is read, its picture and what it holds keeping their room until they come.
  import type { Snippet } from "svelte";
  import { lendCover } from "../state/lend.svelte";
  import { covers } from "../state/covers.svelte";
  import type { itemMark } from "../state/menus";
  import { pagePlay, type PlayedPage } from "../state/pagePlay.svelte";
  import { fade } from "svelte/transition";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import { motion, still } from "./motion";

  let {
    cover,
    standIn,
    mosaic,
    title,
    round = false,
    fallback = "music-note",
    by,
    note,
    label = "",
    page,
    onplay,
    playable = true,
    reading = false,
    empty = false,
    seal,
    actions,
    item,
    record,
    collection = false,
    pending = false,
  }: { cover?: string; standIn?: string; mosaic?: string[]; title: string; round?: boolean; fallback?: string; by?: Snippet; note?: string | null; label?: string; page?: PlayedPage; onplay: (shuffle: boolean) => void; playable?: boolean; reading?: boolean; empty?: boolean; seal?: Snippet; actions?: Snippet; item?: ReturnType<typeof itemMark>; record?: string; collection?: boolean; pending?: boolean } = $props();

  // The share's own picture can fail independently of its songs' pictures.
  let missed = $state.raw<{ src: string; at: number }>();
  const picture = $derived(standIn && missed && missed.src === cover && missed.at === covers.tries ? standIn : cover);
  function onmiss(src: string) {
    if (standIn && src === cover) missed = { src, at: covers.tries };
  }

  // The cover's colors, lent to the page and the chrome while it is open; the season's until they come. The
  // page of one `record` (its id) keeps those of the first cover it had.
  lendCover(() => picture, () => picture === cover ? record : undefined);
  // A page with nothing in it does not stand for the queue it once started.
  const play = pagePlay(() => (empty ? undefined : page));
  const playlist = $derived(page?.kind === "Playlist");
</script>

<div class="hero" class:collection class:circle={round} class:pending class:bare={playlist && !picture && !mosaic} class:vacant={playlist && !playable && !reading} class:illustrated={!ui.wide && (collection || !!(record && cover))}>
  <div class="art" class:soft-edge={!!record && !!cover && !ui.wide} {...item}><Cover src={picture} {mosaic} {round} radius="var(--hero-art)" {fallback} {onmiss} /></div>
  <div class="text" class:playlist={page?.kind === "Playlist"} class:described={!!note} style:--note-ms={`${motion.fadeMs}ms`}>
    <h1 class="descends" {title} {...item}>{title}</h1>
    {#if page?.kind === "Playlist"}
      <div class="by"><div class="comment clip" title={note ?? undefined}>{note ?? ""}</div></div>
    {:else if by}<div class="by">{@render by()}</div>{/if}
    <!-- What the list holds fades in when the page's answer brings it, and from one count to the next.
         On a phone it moves into the list head under the transport row, matching Android and iOS. -->
    {#if ui.wide && (label || pending || page?.kind === "Playlist")}<div class="label">{#key label}<span in:fade={{ duration: still() ? 0 : motion.fadeMs }}>{label || "\u00a0"}</span>{/key}</div>{/if}
    <div class="hero-actions" class:reading>
      <button class="pill" disabled={!playable && !play.toggles} data-key-play onclick={() => play.press(() => onplay(false))}><Icon name={play.pausing ? "pause-solid" : "play-solid"} />{play.pausing ? W.pause : W.play}</button>
      <button class="pill quiet shuffle" disabled={!playable} data-key-shuffle aria-label={W.shuffle} data-hint onclick={() => onplay(true)}><Icon name="shuffle" /><span>{W.shuffle}</span></button>
      {#if ui.wide}
        {@render seal?.()}
        <span class="grow"></span>
        {@render actions?.()}
      {:else}
        <span class="seal-slot">{@render seal?.()}</span>
      {/if}
    </div>
    {#if !ui.wide && (label || pending || actions)}
      <div class="list-head">
        <div class="label">{#if label || pending}{#key label}<span in:fade={{ duration: still() ? 0 : motion.fadeMs }}>{label || "\u00a0"}</span>{/key}{/if}</div>
        {#if actions}<div class="head-actions">{@render actions()}</div>{/if}
      </div>
    {/if}
  </div>
</div>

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
  /* A long name is cut so Play stays on the first screen; its title attribute has all of it. */
  h1 {
    --descent: 0.035em;
    font-size: 34px;
    line-height: 1.25;
    display: -webkit-box;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    -webkit-box-orient: vertical;
    overflow: hidden;
    overflow-wrap: anywhere;
  }
  .by {
    font-size: 20px;
    font-weight: 500;
    color: var(--ink2);
  }
  /* Grow into the space above the title. Neither the artwork nor the transport moves. */
  .playlist {
    --note-line: 20px;
  }
  .playlist .by {
    height: 0;
    opacity: 0;
  }
  .comment {
    font-size: 15px;
    font-weight: 400;
    line-height: var(--note-line);
    /* Reveal only the space the title has freed above the song count. */
    clip-path: inset(0 0 100%);
    transition: clip-path var(--note-ms) ease-out;
  }
  .described .comment {
    clip-path: inset(0);
  }
  .described h1,
  .described .by {
    transform: translateY(calc(-1 * var(--note-line)));
    opacity: 1;
  }
  .playlist h1,
  .playlist .by {
    transition: transform var(--note-ms) ease-out, opacity var(--note-ms) ease-out;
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
  .reading .pill {
    opacity: 1;
  }
  .grow {
    flex: 1;
  }
  /* The desktop's head on a wide window: the words and the buttons on the cover's foot, Shuffle a bare glyph
     before Play and the seal right after it, the page's other glyphs at the end, a hairline under. The cover
     gives way so the buttons stand on one line. */
  @media (min-width: 720px) {
    .hero {
      --hero-art: 8px;
      gap: 28px;
      padding-bottom: 24px;
      margin-bottom: 26px;
      border-bottom: 1px solid var(--hair);
    }
    .art {
      width: clamp(160px, 100cqw - 32px - 28px - 428px, 240px);
    }
    .text {
      gap: 2px;
    }
    h1 {
      margin-bottom: calc(2px - var(--descent));
      line-height: 1.45;
      letter-spacing: -0.5px;
    }
    .by {
      color: var(--ink);
    }
    .hero-actions {
      gap: 6px;
      margin-top: 14px;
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
    .grow {
      order: 1;
    }
    .hero-actions > :global(.glyph:not(.seal)) {
      order: 2;
    }
    .hero-actions :global(.glyph .icon) {
      width: 24px;
      height: 24px;
    }
  }
  @container (min-width: 720px) and (max-width: 849px) {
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
      margin-bottom: 16px;
    }
    .art {
      width: min(260px, 70vw);
    }
    /* An empty playlist's note shows under its head, over the mini player, a title of two lines too: its
       picture gives way. `--below`: what stands under the picture, the note and the dock with it. */
    .hero {
      --below: 520px;
    }
    .bare .art {
      width: min(260px, 70vw, max(96px, 100dvh - var(--below)));
    }
    .illustrated .art {
      --hero-art: 0px;
      position: relative;
      margin-top: calc(-1 * var(--top-h) - 50px);
      margin-bottom: -64px;
      width: 100vw;
      height: min(calc(100vw + 44px), 58dvh);
      /* Eased fade matching crates/look/src/sleeve.rs sleeve_keep(t) over 58.2%..100%:
         zero slope at both ends so no cutoff line appears where the cover meets the page. */
      mask-image: linear-gradient(
        black 0%,
        black 58.2%,
        rgb(0 0 0 / 0.961) 62.4%,
        rgb(0 0 0 / 0.859) 66.6%,
        rgb(0 0 0 / 0.717) 70.7%,
        rgb(0 0 0 / 0.558) 74.9%,
        rgb(0 0 0 / 0.398) 79.1%,
        rgb(0 0 0 / 0.253) 83.3%,
        rgb(0 0 0 / 0.136) 87.5%,
        rgb(0 0 0 / 0.054) 91.6%,
        rgb(0 0 0 / 0.01) 95.8%,
        transparent 100%
      );
    }
    .illustrated .art :global(.cover) {
      height: 100%;
    }
    .vacant.illustrated .art {
      height: min(calc(100vw + 44px), 58dvh, max(150px, 100dvh - var(--below) + 130px));
    }
    .text {
      position: relative;
      width: 100%;
    }
    h1 {
      font-size: 27px;
      -webkit-line-clamp: 2;
      line-clamp: 2;
      /* Chrome adds a cut name's dots past its centered line: into the gutter, where they still show. */
      margin-inline: -0.5em;
      padding-inline: 0.5em;
    }
    .by {
      font-size: 17px;
    }
    /* A playlist's holds its note, which is clipped on its own. */
    .text:not(.playlist) .by {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    /* Phone transport row: Shuffle, Play and Seal only, mirroring Android and iOS. */
    .hero-actions {
      align-self: stretch;
      justify-content: center;
      gap: 6px;
      margin-top: 14px;
    }
    .hero-actions .pill {
      flex: 1;
      min-width: 0;
      padding: 0 16px;
    }
    .hero-actions .shuffle {
      order: -1;
      flex: 0 0 48px;
      width: 48px;
      height: 48px;
      padding: 0;
      background: transparent;
    }
    .shuffle span {
      display: none;
    }
    /* Keep the seal's slot even on pages without one so Play stays centered. */
    .seal-slot {
      flex: 0 0 48px;
      min-width: 48px;
      min-height: 48px;
      display: flex;
      align-items: center;
      justify-content: center;
    }
    .list-head {
      display: flex;
      align-items: center;
      gap: 4px;
      min-height: 48px;
      margin-top: 10px;
      border-bottom: 1px solid var(--hair);
      text-align: left;
    }
    .list-head .label {
      flex: 1;
      min-width: 0;
      color: var(--ink2);
      font-size: clamp(12px, 3.5vw, 13px);
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
    .head-actions {
      display: flex;
      align-items: center;
      gap: 2px;
      flex: none;
    }
  }
  /* The note goes without its glyph (Empty). */
  @media (max-width: 719px) and (max-height: 640px) {
    .hero {
      --below: 458px;
    }
  }
  @media (max-width: 359px) {
    .hero-actions {
      gap: 4px;
    }
    .hero-actions .shuffle,
    .seal-slot {
      flex-basis: 40px;
      min-width: 40px;
      width: 40px;
    }
    .hero-actions .pill:not(.shuffle) {
      padding-inline: 12px;
    }
    .hero-actions :global(.glyph),
    .head-actions :global(.glyph) {
      width: 40px;
    }
  }
  /* Genre and decade pages keep the album head's layout with a smaller cover. */
  @media (min-width: 720px) {
    .hero.collection {
      margin-bottom: 16px;
    }
    .collection .art {
      width: 144px;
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
    .collection .list-head {
      margin-top: 6px;
      border-bottom: none;
    }
    .collection .hero-actions {
      margin-top: 8px;
    }
  }
</style>
