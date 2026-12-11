<script lang="ts">
  // A mix on Home's "For you", as the desktop's and Android's: a card on the season's paper dyed with the
  // mix (the core's `mix_card_colours`), as tall as a shelf's card with its words, its covers a square on top
  // (four as a mosaic) running into that paper, its name in Literata in the card's ink. A right click opens
  // its menu.
  import { itemMark } from "../state/menus";
  import { href } from "../state/route.svelte";
  import type { MixTile } from "../state/types";
  import { W } from "../words";

  let { mix }: { mix: MixTile } = $props();
  const title = $derived(W.mixNames[mix.name] ?? mix.name);
  const covers = $derived(mix.covers.length >= 4 ? mix.covers.slice(0, 4) : mix.covers.slice(0, 1));
</script>

<a
  class="mix"
  href={href("mix", mix.id)}
  style:--card={mix.page}
  style:--card-ink={mix.ink}
  {...itemMark("mix", mix.id, { title, cover: mix.covers[0] }, { source: null })}
>
  <span class="art" class:mosaic={covers.length === 4}>
    {#each covers as c (c)}<img src={c} alt="" loading="lazy" decoding="async" />{/each}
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
    padding-bottom: 46px;
    border-radius: 18px;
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
    grid-template-columns: 1fr 1fr;
  }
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
    background: linear-gradient(transparent 45%, var(--card));
  }
  /* The name low on the paper, over the end of the fade. */
  .words {
    position: absolute;
    left: 13px;
    right: 13px;
    bottom: 12px;
  }
  .title {
    font: 600 20px/22px var(--display);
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
    background: color-mix(in srgb, var(--card) 15%, transparent);
  }
  .mix:active::after {
    background: color-mix(in srgb, var(--card) 30%, transparent);
    transition-duration: 0ms;
  }
  /* The desktop's name sits over its line's descent: 17 px up from the foot. */
  @media (min-width: 720px) {
    .words {
      bottom: 17px;
    }
  }
</style>
