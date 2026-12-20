<script lang="ts">
  // A page: its big title (with a way back where it is not a top page, and its own controls beside),
  // then what it shows. While it reads, its sketch stands in (bare lines for a page of words).
  // If the read failed, it says why. `narrow`: on a wide window, the page stands in one column centered in
  // it, the top bar's and the player's, edge to edge with them. `section`: a section of the Library page
  // (the core's `LibrarySection`), with shortcuts beside the title and section tabs below.
  import type { Snippet } from "svelte";
  import { ask, Elsewhere, playerUp } from "../rpc";
  import { hostConfig } from "../state/hostConfig.svelte";
  import { shown } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import { ui } from "../state/ui.svelte";
  import { remote } from "../state/remote.svelte";
  import type { Failure } from "../errors";
  import { W } from "../words";
  import Icon from "./Icon.svelte";
  import Reads from "./Reads.svelte";
  import { PLACES, sectionPage } from "./TopPill.svelte";

  let { title = "", back = false, narrow = false, libraryPage = false, section, error, ready = true, sketch = "Genres", inner = false, lead, head, children }: { title?: string; back?: boolean; narrow?: boolean; libraryPage?: boolean; section?: string; error?: Failure | string; ready?: boolean; sketch?: string; inner?: boolean; lead?: Snippet; head?: Snippet; children: Snippet } = $props();
  const heading = $derived(section ? W.library : title);
  const waiting = $derived((libraryPage || !!section) && remote.waitingForFiles);
  const starting = $derived(waiting && remote.needsPlayer && !player.onDemand);
  $effect(() => {
    // Albums starts its read inside the grid. While the owner is unavailable the grid
    // stays unmounted, but drawing this page must still let the player start.
    if (waiting) void shown();
  });
  let connecting = $state(false);
  async function connect() {
    connecting = true;
    try {
      await playerUp();
    } catch (e) {
      if (!(e instanceof Elsewhere)) ui.say(W.pageFailed(e));
    } finally {
      connecting = false;
    }
  }

  let sections = $state<string[]>([]);
  $effect(() => {
    if (section && !waiting) void ask<string>("library_sections").then((s) => (sections = (JSON.parse(s) as string[]).filter((x) => x in sectionPage)));
  });
  // On wide screens Favorites sits in the top pill, so the Library header keeps the remaining places beside the title.
  const places = $derived(sections.filter((s) => PLACES.includes(s) && (!ui.wide || s !== "Favourites")));
  /** On a phone a Library section's own controls go under the chips, the rows staying first, as Android's. */
  const headBelow = $derived(!!section && !ui.wide);
  const chips = $derived(sections.filter((s) => !PLACES.includes(s)));
  let strip = $state<HTMLDivElement>();
  $effect(() => {
    if (!strip || !section || !chips.length) return;
    // Keep a restored selection visible without scrolling the page underneath the header.
    const active = strip.querySelector('[aria-selected="true"]');
    if (!active) return;
    const box = active.getBoundingClientRect();
    const row = strip.getBoundingClientRect();
    const gutter = parseFloat(getComputedStyle(strip).paddingInlineStart);
    if (box.left < row.left + gutter) strip.scrollLeft += box.left - row.left - gutter;
    else if (box.right > row.right - gutter) strip.scrollLeft += box.right - row.right + gutter;
  });
</script>

{#if inner}
  <div class="section-head inner">{@render lead?.()}{@render head?.()}</div>
  {@render body()}
{:else}
<div class="page" class:narrow>
  {#if back && !heading && !ui.wide && hostConfig.navidromeUi}
    <div class="mobile-bar">
      <button class="glyph back" aria-label={W.back} title={W.back} onclick={() => history.back()}><Icon name="arrow-left" /></button>
      <a class="glyph quiet navi-btn" id="navidrome-link" href={hostConfig.target.href} target="_blank" rel="noopener" aria-label={hostConfig.target.label} title={hostConfig.target.label}><Icon name="server" /></a>
    </div>
  {:else if back && !ui.wide}<button class="glyph back" aria-label={W.back} title={W.back} onclick={() => history.back()}><Icon name="arrow-left" /></button>{/if}
  {#if heading}
    <header class="page-head" class:library-head={!!section && ui.wide}>
      <h1>{heading}</h1>
      {#if !waiting && !headBelow && ((section && ui.wide && places.length) || head)}
        <div class="head-end">
          {#if section && ui.wide && places.length}
            <div class="places">
              {#each places as p (p)}<a class="chip list-action place" href={sectionPage[p][0]}><Icon name={sectionPage[p][1]} />{W.librarySections[p]}</a>{/each}
            </div>
          {/if}
          {@render head?.()}
        </div>
      {/if}
      {#if section && !waiting && !ui.wide && places.length}
        <div class="places">
          {#each places as p (p)}
            <a class="glyph quiet" href={sectionPage[p][0]} aria-label={W.librarySections[p]} title={W.librarySections[p]}><Icon name={sectionPage[p][1]} /></a>
          {/each}
        </div>
      {/if}
      {#if !ui.wide && hostConfig.navidromeUi}
        <a class="glyph quiet navi-btn" id="navidrome-link" href={hostConfig.target.href} target="_blank" rel="noopener" aria-label={hostConfig.target.label} title={hostConfig.target.label}><Icon name="server" /></a>
      {/if}
    </header>
  {/if}
  {#if section && !waiting && sections.length}
    <div class="library-rows">
      <div bind:this={strip} class="chips library-chips" role="tablist" aria-label={W.library}>
        {#each chips as s (s)}<button class="chip" class:on={s === section} role="tab" aria-selected={s === section} data-section={s} onclick={() => location.replace(sectionPage[s][0])}>{W.librarySections[s]}</button>{/each}
      </div>
    </div>
  {/if}
  {#if headBelow && !waiting && head}<div class="section-head">{@render head()}</div>{/if}
  {@render body()}
</div>
{/if}

{#snippet body()}
  <Reads ready={!starting && (waiting || ready || !!error)} reading={sketch} />
  {#if waiting && !starting}
    <div class="empty files-wait" role="status">
      <Icon name="computer" />
      {#if remote.needsPlayer}
        {W.loadPairedLibrary}
        <button class="pill" onclick={connect} disabled={connecting}>{connecting ? W.connecting : W.welcomeConnect}</button>
      {:else}
        {W.waitingForFiles}
        <a class="pill quiet" href="#/devices">{W.yourDevices}</a>
      {/if}
    </div>
  {:else if !waiting && error}<p class="empty">{typeof error === "string" ? error : W.pageFailed(error)}</p>
  {:else if !waiting && ready}{@render children()}{/if}
{/snippet}

<style>
  .files-wait { max-width: 46ch; margin-inline: auto; }
  .files-wait :is(a, button) { margin-top: 16px; }

  /* The page scrolls under the chrome; this keeps its content clear of it at rest. */
  .page {
    padding: var(--top-h) var(--gutter) calc(var(--bar-h) + var(--gap-section));
  }
  .page:has(:global(.illustrated)) .back,
  .page:has(:global(.illustrated)) .navi-btn {
    background: var(--glass);
    border: var(--hairline) solid var(--outline);
    -webkit-backdrop-filter: var(--frost);
    backdrop-filter: var(--frost);
    width: 38px;
    height: 38px;
  }
  .page:has(:global(.illustrated)) .back {
    margin-bottom: 12px;
  }
  .back, .mobile-bar {
    position: relative;
    z-index: 1;
  }
  .back {
    margin: 0 0 2px -12px;
  }
  .mobile-bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .navi-btn {
    width: 36px;
    height: 36px;
  }
  .navi-btn :global(.icon) {
    width: 20px;
    height: 20px;
  }
  .back :global(.icon) {
    width: 22px;
    height: 22px;
  }
  .page-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    margin: 6px 0 18px;
    flex-wrap: wrap;
  }
  .head-end {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
  }
  .head-end:empty {
    display: none;
  }
  .head-end:has(:global(#continue)) {
    order: 2;
    width: 100%;
    min-width: 0;
  }
  @media (min-width: 860px) {
    .head-end:has(:global(#continue)) {
      width: min(54%, 540px);
    }
  }
  h1 {
    font-size: 34px;
    line-height: 42px;
  }
  /* Leave room for the section controls under the tabs. */
  .library-rows {
    --rows-gap: 12px;
    display: flex;
    flex-direction: column;
    gap: var(--rows-gap);
    margin-bottom: var(--rows-gap);
  }
  .places {
    display: flex;
    gap: 8px;
  }
  .section-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin-bottom: 12px;
  }
  /* The page's lead at the start, the list's controls at the end; on a narrow window, wrapped under it. */
  .section-head.inner {
    justify-content: space-between;
  }
  .library-chips {
    padding-block: 0;
  }
  .library-chips .chip:not(.on):hover {
    color: var(--ink);
  }
  .place {
    font-size: 13px;
  }
  @media (min-width: 720px) {
    .narrow {
      width: var(--pill-w);
      margin-inline: auto;
      padding-inline: 0;
    }
  }
  @media (max-width: 719px) {
    .page {
      padding-bottom: calc(var(--bar-h) + var(--gap-section) + env(safe-area-inset-bottom));
    }
    .places {
      margin-inline-start: auto;
      gap: 0;
    }
    h1 {
      font-size: 31px;
      line-height: 40px;
    }
  }
  .page :global(h2.section) {
    font-size: 19px;
    line-height: 24px;
    letter-spacing: -0.2px;
    margin: 30px 0 14px;
  }
  @media (min-width: 720px) {
    .page-head {
      margin: -1px 0 17px;
    }
    .page-head.library-head {
      margin-bottom: 10px;
    }
    .library-rows {
      margin-bottom: 14px;
    }
    /* A page of one column (Settings) stands its title 8 px higher, as the desktop's. */
    .narrow .page-head {
      margin-top: -9px;
    }
    h1 {
      line-height: 52px;
      letter-spacing: -0.5px;
    }
    .page :global(h2.section) {
      font-size: 21px;
      line-height: 32px;
      margin: 26px 0 14px;
    }
  }
</style>
