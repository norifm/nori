<script lang="ts">
  // Covers as one square filling the box it is in, as a mix's: four as a mosaic, fewer the first alone. A mix
  // card's art, and a cover's where the item has no picture of its own (a genre's, a decade's, a playlist's).
  import { coverMissed } from "../state/covers.svelte";
  import { held, heldCover } from "../state/heldCover";

  let { covers }: { covers: string[] } = $props();
  const shown = $derived(covers.length >= 4 ? covers.slice(0, 4) : covers.slice(0, 1));
  function missed(e: Event) {
    coverMissed(e);
    (e.currentTarget as HTMLImageElement).style.visibility = "hidden";
  }
</script>

<span class="mosaic" class:four={shown.length === 4}>
  {#each shown as c (c)}{#if held(c)}<img use:heldCover={c} alt="" decoding="async" />{:else}<img src={c} alt="" loading="lazy" decoding="async" onerror={missed} />{/if}{/each}
</span>

<style>
  /* Tracks that never grow to a picture's own size, whatever its shape. */
  .mosaic {
    position: absolute;
    inset: 0;
    display: grid;
    grid-template: minmax(0, 1fr) / minmax(0, 1fr);
  }
  .four {
    grid-template: repeat(2, minmax(0, 1fr)) / repeat(2, minmax(0, 1fr));
  }
  img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
  }
</style>
