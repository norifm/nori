<script lang="ts">
  // A genre as Android's tile: its name in Literata on the surface, its songs counted under it, a cover of
  // its songs at the end running into the paper. Opens the genre's songs. Search lays them in a grid, the
  // Library's All page on a shelf.
  import { href } from "../state/route.svelte";
  import type { Genre } from "../state/types";
  import { W } from "../words";
  import Cover from "./Cover.svelte";

  let { genre }: { genre: Genre } = $props();
</script>

<a class="genre" href={href("genre", genre.name)}>
  <span class="art"><Cover src={genre.cover} radius="0" /></span>
  <span class="words"><span class="name clip">{genre.name}</span><span class="sub clip">{W.songCount(genre.songCount)}</span></span>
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
