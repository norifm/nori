<script lang="ts">
  import { feather } from "../state/coverLook";
  // An album's, playlist's or artist's head: the cover, the title, who, what the list holds ("2026 · 4 songs ·
  // 8:00 · MP3 128 kbps"), Play and Shuffle (dimmed until the songs are read, and on a list with none,
  // `playable`), and the page's own buttons (the seal, what the core offers for its songs, a menu). A right
  // click on the cover or the title opens the menu of the page's `item` (its `itemMark`). The page and the
  // chrome wear the season's paper dyed with the cover except in Midnight.
  import type { Snippet } from "svelte";
  import { lendCover } from "../state/lend.svelte";
  import type { itemMark } from "../state/menus";
  import { fade } from "svelte/transition";
  import { W } from "../words";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import { motion, still } from "./motion";

  let {
    cover,
    title,
    round = false,
    fallback = "compact-disc",
    by,
    label = "",
    onplay,
    playable = true,
    favorite,
    actions,
    item,
    record,
  }: { cover?: string; title: string; round?: boolean; fallback?: string; by?: Snippet; label?: string; onplay: (shuffle: boolean) => void; playable?: boolean; favorite?: Snippet; actions?: Snippet; item?: ReturnType<typeof itemMark>; record?: string } = $props();

  // The cover's colors, lent to the page and the chrome while it is open; the season's until they come. The
  // page of one `record` (its id) keeps those of the first cover it had.
  const lent = lendCover(() => cover, () => record);
</script>

<div class="hero" class:illustrated={!!cover} style:--melt={lent.look?.melt}>
  <div class="art" use:feather {...item}><Cover src={cover} {round} radius="var(--hero-art)" {fallback} /></div>
  <div class="text">
    <h1 {...item}>{title}</h1>
    {#if by}<div class="by">{@render by()}</div>{/if}
    <div class="hero-actions">
      <div class="primary">
        <button class="glyph shuffle" disabled={!playable} data-key-shuffle aria-label={W.shuffle} title={W.shuffle} onclick={() => onplay(true)}><Icon name="shuffle" /></button>
        <button class="pill" disabled={!playable} data-key-play onclick={() => onplay(false)}><Icon name="play-solid" />{W.play}</button>
        {@render favorite?.()}
      </div>
      <div class="label">{@render held()}</div>
      <div class="tools">{@render actions?.()}</div>
    </div>
  </div>
</div>
<!-- What the list holds fades in when the page's answer brings it, and from one count to the next. -->
{#snippet held()}{#key label}<span in:fade={{ duration: still() ? 0 : motion.fadeMs }}>{label}</span>{/key}{/snippet}

<style>
  .hero {
    --hero-art: var(--r-cover);
    display: flex;
    align-items: flex-end;
    gap: 28px;
    margin-bottom: var(--gap-section);
    padding-bottom: 22px;
    border-bottom: 1px solid var(--hair);
  }
  .art {
    width: clamp(180px, 24%, 270px);
    flex: none;
  }
  .text {
    width: 100%;
    min-width: 0;
    container-type: inline-size;
    overflow-wrap: anywhere;
  }
  h1 {
    font-size: clamp(28px, 3vw, 38px);
    letter-spacing: -0.5px;
    line-height: 1.15;
  }
  .by {
    margin-top: 5px;
    font-size: 19px;
    font-weight: 500;
    color: color-mix(in srgb, var(--ink) 80%, transparent);
  }
  .by :global(a:hover) {
    color: var(--ink);
  }
  .hero-actions {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    margin-top: 5px;
    gap: 12px 0;
  }
  .label {
    order: -1;
    width: 100%;
    min-height: 20px;
    font-size: 13px;
    line-height: 18px;
    color: var(--ink2);
  }
  .primary, .tools {
    display: flex;
    align-items: center;
  }
  .primary {
    gap: 8px;
    margin-left: -12px;
  }
  .primary .pill {
    min-width: 180px;
  }
  .tools {
    margin-left: auto;
    margin-right: -12px;
    flex-wrap: wrap;
    justify-content: flex-end;
  }
  .tools:empty {
    display: none;
  }
  .hero-actions :global(.glyph .icon) {
    width: 24px;
    height: 24px;
  }
  @media (min-width: 720px) {
    .illustrated {
      gap: 8px;
    }
    .illustrated .art {
      mask-image: var(--art-fade);
    }
  }
  @media (max-width: 719px) {
    .hero {
      flex-direction: column;
      align-items: center;
      text-align: center;
      padding-bottom: 0;
      gap: 14px;
      margin-bottom: 8px;
    }
    .art {
      width: min(160px, 42vw);
    }
    /* The sleeve runs underneath Back and dissolves into the page at the title. */
    .illustrated .art {
      margin-top: calc(-1 * var(--top-h) - 50px);
      width: calc(100% + 2 * var(--gutter));
      height: min(100vw, 54dvh);
      mask-image: linear-gradient(black calc((1 - var(--melt, 0.38)) * 100%), transparent);
    }
    .illustrated .art :global(.cover) {
      height: 100%;
      border-radius: 0 !important;
    }
    .illustrated .text {
      margin-top: -36px;
      position: relative;
    }
    h1 {
      font-size: clamp(27px, 7vw, 34px);
      text-wrap: balance;
    }
    .by {
      font-size: 17px;
      margin-top: 4px;
    }
    .hero-actions {
      margin-top: 12px;
      row-gap: 8px;
    }
    .primary {
      width: calc(100% + 24px);
      margin-inline: -12px;
      flex: none;
    }
    .primary .pill {
      flex: 1;
      min-width: 0;
      white-space: normal;
    }
    .primary:not(:has(:global(.seal))) {
      padding-right: 56px;
    }
    .label {
      order: 0;
      flex: 1;
      text-align: left;
      padding-block: 8px;
      text-wrap: pretty;
    }
    .tools :global(.glyph) {
      width: 42px;
    }
    .tools :global(.glyph .icon) {
      width: 21px;
      height: 21px;
    }
  }
  @container (max-width: 445px) {
    .primary .pill {
      min-width: 0;
      flex: 1;
    }
    .primary {
      flex-grow: 1;
    }
  }
</style>
