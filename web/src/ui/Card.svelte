<script lang="ts">
  // An album's, artist's or playlist's card: its cover with the card's corners (an artist's round, its
  // name under it in the middle), its name and a quiet line under it. A right click opens its menu (with
  // Delete for a playlist the account may change, `editable`). A provider's (`remote`, not in the library
  // yet) has the cloud before its line, as Android's. Opened, it tells `onopen`. `mosaic`: covers drawn as a
  // mix's in place of its own (a playlist's whose source gives none, nori's own).
  import { fade } from "svelte/transition";
  import { still } from "./motion";
  import { itemMark } from "../state/menus";
  import type { Kept, Profile, Whole } from "../state/types";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";

  let { stationary = false, href, kind, id, cover, mosaic = [], title, sub = "", round = false, fallback = "music-note", editable = false, remote = false, kept, mark, onopen }: { stationary?: boolean; href: string; kind: Whole; id: string; cover?: string; mosaic?: string[]; title: string; sub?: string; round?: boolean; fallback?: string; editable?: boolean; remote?: boolean; kept: Kept; /** The profile it comes from, where the core marks it. */ mark?: Profile; onopen?: () => void } = $props();
  let icon = $derived(remote ? "cloud-download" : "");
  const dissolve = (node: Element) => fade(node, { duration: still() ? 0 : 220 });
</script>

<a class="card" class:stationary class:round {href} onclick={onopen} {...itemMark(kind, id, { title, line: sub, cover: mosaic[0] ?? cover }, kept, editable)}>
  {#if stationary}
    {#key JSON.stringify([cover, mosaic, title, sub, icon, mark?.id])}
      <div class="face" out:dissolve>{@render face()}</div>
    {/key}
  {:else}
    {@render face()}
  {/if}
</a>

{#snippet face()}
  <Cover src={cover} {mosaic} {round} radius="var(--r-card)" {fallback} {mark} />
  <span class="title" class:clip={!round}>{#if icon && !sub}<Icon name={icon} inline />{/if}{title}</span>
  {#if sub}<span class="sub clip">{#if icon}<Icon name={icon} inline />{/if}{sub}</span>{/if}
{/snippet}

<style>
  .card.stationary {
    position: relative;
  }
  /* Svelte makes the outgoing face inert. Keep it over the opaque new one
     from the first frame so the page never shows through the blend. */
  .face:global([inert]) {
    position: absolute;
    inset: 0;
    z-index: 1;
    background: var(--page);
    pointer-events: none;
  }
  .card,
  .face {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .title {
    margin-top: 8px;
    font-size: 14px;
    line-height: 19px;
    font-weight: 500;
  }
  .sub {
    font-size: 12.5px;
    line-height: 16px;
  }
  .round {
    text-align: center;
  }
  /* Pressed, its cover takes a wash of ink, as Android's ripple. */
  .card:active :global(.cover)::after {
    content: "";
    position: absolute;
    inset: 0;
    background: var(--press);
  }
  /* Two lines: names that start alike ("Aphex Twin", "Aphex Twin & …") are told apart by how they end. */
  .round .title {
    margin-top: 7px;
    font-weight: 400;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  /* The desktop's caption: the title 8 px under the cover, the line 18 px under it, 46 px in all. */
  @media (min-width: 720px) {
    .card {
      padding-bottom: 4px;
    }
    .title {
      line-height: 18px;
    }
    .round .title {
      margin-top: 8px;
      font-weight: 500;
    }
  }
</style>
