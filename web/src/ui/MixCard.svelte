<script lang="ts">
  import Icon from "./Icon.svelte";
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
  style:--paper={mix.page}
  style:--label={mix.ink}
  {...itemMark("mix", mix.id, { title, cover: mix.covers[0] }, { source: null })}
>
  <span class="record" aria-hidden="true"></span>
  <span class="art" class:mosaic={!mix.favourites && covers.length === 4} class:favorite={mix.favourites}>
    {#if mix.favourites}
      <Icon name="sealed" />
    {:else if covers.length}
      {#each covers as c, i (i)}<img src={c} alt="" loading="lazy" decoding="async" />{/each}
    {:else}
      <Icon name="sparks" />
    {/if}
  </span>
  <span class="title">{title}</span>
</a>

<style>
  .mix {
    position: relative;
    display: block;
    border-radius: 8px;
    transition: transform var(--move-ms) var(--move-ease);
  }
  .record, .art {
    width: 74%;
    aspect-ratio: 1;
    overflow: hidden;
  }
  .record {
    position: absolute;
    top: 0;
    left: 21%;
    border-radius: 50%;
    box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--ink) 24%, transparent);
    background:
      radial-gradient(circle closest-side, var(--paper) 40%, transparent 41%),
      repeating-radial-gradient(circle closest-side, transparent 0 8%, #ffffff18 8.4% 9%),
      linear-gradient(135deg, #171619, #08080a 33%, #38373c 57%, #101012 72%, #242327);
    transition: transform var(--move-ms) var(--move-ease);
  }
  @media (hover: hover) {
    :global(html:not(.still)) .mix:hover .record {
      transform: translateX(6.7%);
    }
  }
  :global(html:not(.still)) .mix:active {
    transform: scale(0.97);
    transition-duration: 80ms;
  }
  .art {
    position: relative;
    display: grid;
    place-items: center;
    border-radius: 8px;
    background: var(--paper);
    color: var(--label);
  }
  .art.mosaic {
    grid-template: repeat(2, minmax(0, 1fr)) / repeat(2, minmax(0, 1fr));
  }
  .art :global(.icon) {
    width: 48%;
    height: 48%;
  }
  .favorite {
    background: #faf3e6;
    color: #bd3b24;
  }
  .favorite :global(.icon) {
    width: 58%;
    height: 58%;
    transform: rotate(-5deg);
  }
  img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
  }
  .title {
    margin-top: 9px;
    font: 600 17px/21px var(--display);
    letter-spacing: -0.3px;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
</style>
