<script lang="ts">
  import Icon from "./Icon.svelte";
  import { itemMark } from "../state/menus";
  import { href } from "../state/route.svelte";
  import type { MixTile } from "../state/types";
  import { W } from "../words";

  let { mix }: { mix: MixTile } = $props();
  const title = $derived(W.mixNames[mix.name] ?? mix.name);
  const covers = $derived(mix.covers.length >= 4 ? mix.covers.slice(0, 4) : mix.covers.slice(0, 1));
  const seal = $derived(mix.favourites);
</script>

<a
  class="mix"
  href={href("mix", mix.id)}
  style:--card={seal ? "#faf3e6" : mix.page}
  style:--card-ink={seal ? "#52281d" : mix.ink}
  {...itemMark("mix", mix.id, { title, cover: mix.covers[0] }, { source: null })}
>
  <span class="art" class:mosaic={!seal && covers.length === 4}>
    {#if !seal && covers.length}
      {#each covers as c, i (i)}<img src={c} alt="" loading="lazy" decoding="async" />{/each}
    {:else}
      <span class="stamp" class:seal><Icon name={seal ? "sealed" : "sparks"} /></span>
    {/if}
  </span>
  <span class="words">
    <span class="title">{title}</span>
  </span>
</a>

<style>
  .mix {
    position: relative;
    display: flex;
    flex-direction: column;
    padding-bottom: 30px;
    border-radius: 14px;
    overflow: hidden;
    background: var(--card);
    color: var(--card-ink);
    /* A new paper (the appearance changed): the card, its fade and its name change with the page. */
    transition:
      --card var(--recolor),
      --card-ink var(--recolor);
  }
  .art {
    position: relative;
    display: grid;
    aspect-ratio: 1;
    background: color-mix(in srgb, var(--card-ink) 10%, var(--card));
  }
  .art.mosaic {
    grid-template: repeat(2, minmax(0, 1fr)) / repeat(2, minmax(0, 1fr));
  }
  .stamp {
    display: grid;
    place-items: center;
    background: var(--card);
  }
  .stamp :global(.icon) { width: 32%; height: auto; }
  .seal :global(.icon) { color: #bd3b24; width: 46%; }
  img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
  }
  /* The covers rubbed out into the card's paper from under halfway down. */
  .art::after {
    content: "";
    position: absolute;
    inset: 0;
    background: linear-gradient(transparent 52%, color-mix(in srgb, var(--card) 16%, transparent) 65%, color-mix(in srgb, var(--card) 84%, transparent) 87%, var(--card));
  }
  /* The name low on the paper, over the end of the fade. */
  .words {
    position: absolute;
    left: 12px;
    right: 12px;
    bottom: 12px;
  }
  .title {
    font: 600 18px/21px var(--display);
    letter-spacing: -0.3px;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .mix::after {
    content: "";
    position: absolute;
    inset: 0;
    background: transparent;
    transition: background 180ms ease-out;
    pointer-events: none;
  }
  .mix:hover::after {
    background: color-mix(in srgb, var(--card) 8%, transparent);
  }
  .mix:active::after {
    background: color-mix(in srgb, var(--card) 18%, transparent);
    transition-duration: 0ms;
  }
  @media (min-width: 720px) {
    .mix { padding-bottom: 32px; }
    .title { font-size: 19px; line-height: 22px; }
  }
</style>
