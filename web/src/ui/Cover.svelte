<script lang="ts">
  // A cover, lazily loaded, on a soft two-tone plate in the page's ink that shows while it loads; with no
  // cover, or one that can't be had, the plate keeps a note (an artist's, its figure). Round for an artist; `radius` a card's or a
  // cover's corner (0 for a sleeve that runs to the edges). `mark`: the profile it comes from, where the
  // core marks it (a group member's item): its circle in the bottom corner on a plate of the page's paper,
  // centered on the corner's arc so its edge follows the corner; on a round cover, inside its edge. `mosaic`:
  // covers drawn as a mix's in its place, for an item with no picture of its own (the core's).
  import type { Profile } from "../state/types";
  import { coverMissed, covers } from "../state/covers.svelte";
  import { held, heldCover, sharePicture } from "../state/heldCover";
  import Icon from "./Icon.svelte";
  import Mosaic from "./Mosaic.svelte";
  import ProfileMark from "./ProfileMark.svelte";

  let { src, mosaic = [], round = false, radius = "var(--r-cover)", fallback = "music-note", mark, onmiss }: { src?: string; mosaic?: string[]; round?: boolean; radius?: string; fallback?: string; mark?: Profile; onmiss?: (src: string) => void } = $props();
  /** The cover that could not be loaded, by its picture's own address (the page may be gone by then), and the
   * try it was. */
  let failed = $state.raw<{ src: string; at: number }>();
  const gone = $derived(!!failed && failed.src === src && failed.at === covers.tries);
  function missed(address: string) {
    failed = { src: address, at: covers.tries };
    onmiss?.(address);
  }
</script>

<div class="cover" style:border-radius={round ? "50%" : radius} style:--corner={round ? "11px" : radius}>
  {#if mosaic.length}
    <Mosaic covers={mosaic} />
  {:else if src && !gone && held(src)}
    <Icon name={fallback} />
    {#key src}
      {@const address = src}
      <img use:heldCover={address} hidden alt="" decoding="async" onerror={() => sharePicture(address) && missed(address)} />
    {/key}
  {:else if src && !gone}
    <img {src} alt="" loading="lazy" decoding="async" onerror={(e) => missed(coverMissed(e))} />
  {:else}
    <Icon name={fallback} />
  {/if}
  {#if mark}<span class="source" class:round title={mark.label} data-source={mark.id}><ProfileMark icon={mark.icon} letter={mark.letter} kind={mark.kind} picture={mark.picture} side={16} /></span>{/if}
</div>

<style>
  .cover {
    position: relative;
    aspect-ratio: 1;
    width: 100%;
    overflow: hidden;
    background: var(--plate);
    display: grid;
    place-items: center;
    color: color-mix(in srgb, var(--ink) 22%, transparent);
  }
  img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
  .cover > :global(.icon) {
    width: 34%;
    height: 34%;
  }
  /* Over whatever a card lays over the cover's edge (the top result's fade). */
  .source {
    --plate: max(var(--corner) * 2, 20px);
    position: absolute;
    z-index: 1;
    right: 0;
    bottom: 0;
    width: var(--plate);
    height: var(--plate);
    border-radius: 50%;
    background: var(--page);
    display: grid;
    place-items: center;
  }
  /* Inside a round cover's edge, where the corner's arc would be. */
  .source.round {
    right: calc(50% - (50% - 11px) * 0.7071 - 11px);
    bottom: calc(50% - (50% - 11px) * 0.7071 - 11px);
  }
</style>
