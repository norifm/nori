<script lang="ts">
  // A genre or a decade as Android's tile: its name in Literata on the surface, its songs counted under it, a
  // cover of its songs at the end running into the paper. Opens the genre's or the decade's songs. Search lays
  // genres in a grid, the Library's All page both on a shelf. `mosaic`: covers drawn as a mix's in place of
  // the genre's own (the core's); a decade has no picture of its own, so without one it has no art.
  import { href } from "../state/route.svelte";
  import type { Decade, Genre } from "../state/types";
  import { W } from "../words";
  import Cover from "./Cover.svelte";

  let { genre, decade, mosaic = [] }: { genre?: Genre; decade?: Decade; mosaic?: string[] } = $props();
  const to = $derived(genre ? href("genre", genre.name) : decade ? href("decade", String(decade.start)) : "");
  const name = $derived(genre?.name ?? (decade ? W.decade(decade.start) : ""));
  const songs = $derived(genre?.songCount ?? decade?.songCount ?? 0);
</script>

<a class="genre" href={to} data-key-item>
  {#if genre || mosaic.length}<span class="art"><Cover src={genre?.cover} {mosaic} radius="0" /></span>{/if}
  <span class="words"><span class="name clip">{name}</span><span class="sub clip">{W.songCount(songs)}</span></span>
</a>

<style>
  .genre {
    position: relative;
    display: flex;
    align-items: center;
    height: var(--genre-tile);
    border-radius: var(--r-tile);
    overflow: hidden;
    background: var(--surface);
    border: var(--hairline) solid var(--hair);
  }
  .genre:hover {
    background: color-mix(in srgb, var(--ink) 5%, var(--surface));
  }
  .art {
    position: absolute;
    top: 0;
    right: 0;
    width: var(--genre-tile);
    height: var(--genre-tile);
    -webkit-mask-image: linear-gradient(to right, transparent, #000 75%);
    mask-image: linear-gradient(to right, transparent, #000 75%);
  }
  .art :global(.cover) {
    height: 100%;
  }
  .words {
    position: relative;
    min-width: 0;
    display: flex;
    flex-direction: column;
    padding: 0 36px 0 14px;
  }
  .name {
    font: 600 17px/22px var(--display);
  }
</style>
