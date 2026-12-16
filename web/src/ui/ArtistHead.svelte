<script lang="ts">
  // An artist page's head, as the desktop's (after iOS's artist pages): the artist's picture across the
  // page's whole width, at most 40 % of the window's height, on the cover's own wash, dissolving into the
  // page's paper; it drifts up slower than the page as the page scrolls and fades as it goes. Over its foot,
  // at the gutter (centered on a phone), the name and, as Android's and the desktop's pages, Shuffle as a
  // bare glyph, Play as the ink pill, then the page's own buttons. The page and the chrome wear the picture's colors while it is open.
  import { itemMark } from "../state/menus";
  import type { Snippet } from "svelte";
  import { fade } from "svelte/transition";
  import { lendCover } from "../state/lend.svelte";
  import { RECOLOR_MS } from "../state/theme.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";
  import { still } from "./motion";

  // A right click on the name opens the artist's menu.
  let { id, name, cover, picture, source, onplay, actions }: { id: string; name: string; cover?: string; picture?: string; source: string | null | undefined; onplay: (shuffle: boolean) => void; actions?: Snippet } = $props();

  import { MediaQuery } from "svelte/reactivity";
  const wide = new MediaQuery("(min-width: 720px)");
  const lent = lendCover(() => cover, () => id, () => picture ? { src: picture, wide: wide.current } : undefined);
  const panorama = $derived(wide.current && lent.look?.portrait === picture ? lent.look?.panorama : undefined);
  let loaded = $state(false);
  let missing = $state(false);
  $effect(() => {
    void picture;
    loaded = false;
    missing = false;
  });

  function paint(canvas: HTMLCanvasElement, w: ImageData) {
    const draw = (w: ImageData) => {
      canvas.width = w.width;
      canvas.height = w.height;
      canvas.getContext("2d")?.putImageData(w, 0, 0);
    };
    draw(w);
    return { update: draw };
  }

  // How far the page has scrolled: the picture keeps 55 % of it back, and fades to a fifth over its height.
  let banner = $state<HTMLElement>();
  $effect(() => {
    const page = document.getElementById("main");
    if (!page || !banner) return;
    const b = banner;
    const moved = () => {
      const top = still() ? 0 : page.scrollTop;
      b.style.transform = `translateY(${(top * 0.55).toFixed(1)}px)`;
      b.style.opacity = String(1 + Math.max(-0.8, -top / b.offsetHeight));
    };
    moved();
    page.addEventListener("scroll", moved, { passive: true });
    return () => page.removeEventListener("scroll", moved);
  });
</script>

<div class="banner" class:compact={!picture || missing} bind:this={banner} aria-hidden="true">
  <!-- Another picture's wash comes in afresh; the same one's goes as the colors do (Midnight wears none). -->
  {#if lent.look?.own}{#key lent.look.cover}<canvas class="wash" use:paint={lent.look.own} out:fade={{ duration: still() ? 0 : RECOLOR_MS }}></canvas>{/key}{/if}
  {#if panorama}
    <canvas class="panorama" use:paint={panorama}></canvas>
  {:else if picture}<img src={picture} alt="" class:loaded onload={() => (loaded = true)} onerror={() => (missing = true)} />{/if}
</div>
<header class="head" class:compact={!picture || missing}>
  <h1 {...itemMark("artist", id, { title: name, cover }, { source })}>{name}</h1>
  <div class="actions">
    <button class="glyph shuffle" data-key-shuffle aria-label={W.shuffle} title={W.shuffle} onclick={() => onplay(true)}><Icon name="shuffle" /></button>
    <button class="pill play" data-key-play onclick={() => onplay(false)}><Icon name="play-solid" />{W.play}</button>
    {@render actions?.()}
  </div>
</header>

<style>
  /* Across the top of the page that scrolls (main), behind the head. */
  .banner {
    --tall: max(280px, 40vh);
    position: absolute;
    top: 0;
    left: 0;
    width: 100%;
    height: var(--tall);
    z-index: -1;
    pointer-events: none;
    overflow: hidden;
    will-change: transform;
  }
  .banner.compact {
    height: 235px;
  }
  .head.compact {
    min-height: 0;
    padding-top: 12px;
  }
  .wash,
  img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
  }
  .wash {
    animation: shown 400ms ease-out;
  }
  img {
    object-fit: cover;
    opacity: 0;
    transition: opacity 400ms ease-out;
  }
  @media (min-width: 720px) {
    .panorama {
      position: absolute;
      right: 0;
      top: 0;
      height: 100%;
      max-width: 138%;
      object-fit: contain;
      object-position: right top;
      animation: shown 400ms ease-out;
      mask-image: linear-gradient(to right, transparent, #000 55%),
        linear-gradient(to bottom, #000 66%, rgb(0 0 0 / 54%) 87%, transparent);
      mask-composite: intersect;
    }
    .wash {
      mask-image: linear-gradient(to right, transparent, #000 84%);
    }
    img {
      left: auto;
      top: 46px;
      height: calc(100% - 46px);
      width: min(70%, 1.24 * var(--tall));
      object-position: center top;
      mask-image: linear-gradient(to right, transparent, rgb(0 0 0 / 6%) 7%, rgb(0 0 0 / 42%) 20%, rgb(0 0 0 / 88%) 34%, #000 46%),
        linear-gradient(to bottom, transparent, rgb(0 0 0 / 48%) 5%, #000 13%);
      mask-composite: intersect;
    }
  }
  img.loaded {
    opacity: 1;
  }
  @keyframes shown {
    from {
      opacity: 0;
    }
  }
  /* Clear over the top half, then the page's paper. */
  .banner::after {
    content: "";
    position: absolute;
    inset: 0;
    background: linear-gradient(transparent 45%, color-mix(in srgb, var(--page) 70%, transparent) 78%, var(--page));
  }
  @media (min-width: 720px) {
    .banner:has(.panorama)::after {
      top: 0;
      background: linear-gradient(to right, var(--page), transparent 62%);
    }
    .banner::after {
      top: 46px;
      background: linear-gradient(transparent 51%, color-mix(in srgb, var(--page) 14%, transparent) 63%,
        color-mix(in srgb, var(--page) 68%, transparent) 81%, color-mix(in srgb, var(--page) 96%, transparent) 94%, var(--page));
    }
  }
  .head {
    min-height: calc(max(280px, 40vh) - var(--top-h) - 26px);
    display: flex;
    flex-direction: column;
    justify-content: flex-end;
    align-items: flex-start;
    gap: 12px;
    padding-bottom: 8px;
  }
  h1 {
    font-family: var(--display);
    font-size: 44px;
    font-weight: 800;
    letter-spacing: -1px;
    line-height: 1.1;
  }
  @media (min-width: 720px) {
    .head {
      align-items: center;
      justify-content: center;
      text-align: center;
      gap: 16px;
    }
    .head:not(.compact) {
      padding-right: min(43%, 1.12 * max(280px, 40vh), max(0px, 100% - 344px));
    }
    .head:not(.compact) h1 {
      font-size: clamp(32px, 5vw, 56px);
      overflow-wrap: anywhere;
      text-wrap: balance;
    }
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .shuffle {
    width: 48px;
    height: 48px;
  }
  .shuffle :global(.icon) {
    width: 24px;
    height: 24px;
  }
  .play {
    min-width: 180px;
  }
  @media (max-width: 719px) {
    h1 {
      font-size: clamp(29px, 8.7vw, 36px);
      overflow-wrap: anywhere;
      text-wrap: balance;
    }
    .banner::after {
      background: linear-gradient(transparent 46%, color-mix(in srgb, var(--page) 12%, transparent) 57%,
        color-mix(in srgb, var(--page) 76%, transparent) 74%, var(--page) 94%);
    }
    .banner {
      --tall: max(340px, 52vh);
    }
    .head {
      min-height: calc(max(340px, 52vh) - var(--top-h) - 26px);
      align-items: center;
      text-align: center;
    }
    /* Play fills the row between the glyphs, as on Android. */
    .actions {
      align-self: stretch;
    }
    .play {
      flex: 1;
      min-width: 0;
    }
  }
</style>
