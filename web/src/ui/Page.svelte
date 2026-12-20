<script lang="ts">
  // A page: its big title (with a way back where it is not a top page, and its own controls beside),
  // then what it shows. While it reads, its sketch stands in (bare lines for a page of words).
  // If the read failed, it says why. `narrow`: on a wide window, the page stands in one column centered in
  // it, the top bar's and the player's, edge to edge with them. `section`: a section of the Library page
  // (the core's `LibrarySection`), with shortcuts beside the title and section tabs below.
  import { tick, type Snippet } from "svelte";
  import { ask } from "../rpc";
  import { hostConfig } from "../state/hostConfig.svelte";
  import { ui } from "../state/ui.svelte";
  import type { Failure } from "../errors";
  import { W } from "../words";
  import FindField from "./FindField.svelte";
  import Icon from "./Icon.svelte";
  import Reads from "./Reads.svelte";
  import { PLACES, sectionPage } from "./TopPill.svelte";

  let { title = "", back = false, narrow = false, section, find = $bindable(), findLabel = W.find, error, ready = true, sketch = "Genres", inner = false, lead, head, children }: { title?: string; back?: boolean; narrow?: boolean; section?: string; find?: string; findLabel?: string; error?: Failure | string; ready?: boolean; sketch?: string; inner?: boolean; lead?: Snippet; head?: Snippet; children: Snippet } = $props();
  const heading = $derived(section ? W.library : title);
  let sections = $state<string[]>([]);
  $effect(() => {
    if (section) void ask<string>("library_sections").then((s) => (sections = (JSON.parse(s) as string[]).filter((x) => x in sectionPage)));
  });
  // On wide screens Favorites sits in the top pill, so the Library header keeps the remaining places beside the title.
  const places = $derived(sections.filter((s) => PLACES.includes(s) && (!ui.wide || s !== "Favourites")));
  /** On a phone a Library section's own controls go under the chips, the rows staying first, as Android's. */
  const headBelow = $derived(!!section && !ui.wide);
  let expanded = $state(false);
  const finding = $derived(headBelow && (expanded || !!find));
  let field = $state<HTMLInputElement>();
  let trigger = $state<HTMLButtonElement>();
  async function toggleFind(open: boolean) {
    expanded = open;
    if (!open) find = "";
    await tick();
    (open ? field : trigger)?.focus();
  }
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
      {#if !headBelow || !finding}<h1>{heading}</h1>{/if}
      {#if section && finding}
        <div class="finding">
          <label class="field search-field find">
            <Icon name="search" />
            <input type="search" bind:this={field} bind:value={find} aria-label={findLabel} placeholder={findLabel}
              onkeydown={(e) => {
                if (e.key === "Escape") {
                  e.preventDefault();
                  e.stopPropagation();
                  void toggleFind(false);
                }
              }} />
          </label>
          <button class="glyph quiet close-find" aria-label={W.close} title={W.close} onclick={() => toggleFind(false)}><Icon name="xmark" /></button>
        </div>
      {:else if section || head}
        <div class="head-end">
          {#if section && places.length}
            <div class="places">
              {#each places as p (p)}
                {#if ui.wide}
                  <a class="chip list-action place" href={sectionPage[p][0]}><Icon name={sectionPage[p][1]} />{W.librarySections[p]}</a>
                {:else}
                  <a class="glyph quiet" href={sectionPage[p][0]} aria-label={W.librarySections[p]} title={W.librarySections[p]}><Icon name={sectionPage[p][1]} /></a>
                {/if}
              {/each}
            </div>
          {/if}
          {#if !headBelow}{@render head?.()}{/if}
          {#if section && find !== undefined}
            {#if ui.wide}
              <FindField bind:value={find} label={findLabel} />
            {:else}
              <button class="glyph quiet find-button" bind:this={trigger} aria-label={findLabel} title={findLabel} onclick={() => toggleFind(true)}><Icon name="search" /></button>
            {/if}
          {/if}
        </div>
      {/if}
      {#if !ui.wide && hostConfig.navidromeUi && !finding}
        <a class="glyph quiet navi-btn" id="navidrome-link" href={hostConfig.target.href} target="_blank" rel="noopener" aria-label={hostConfig.target.label} title={hostConfig.target.label}><Icon name="server" /></a>
      {/if}
    </header>
  {/if}
  {#if section && sections.length}
    <div class="library-rows">
      <div bind:this={strip} class="chips library-chips" role="tablist" aria-label={W.library}>
        {#each chips as s (s)}<button class="chip" class:on={s === section} role="tab" aria-selected={s === section} data-section={s} onclick={() => location.replace(sectionPage[s][0])}>{W.librarySections[s]}</button>{/each}
      </div>
    </div>
  {/if}
  {#if headBelow && head}<div class="section-head">{@render head()}</div>{/if}
  {@render body()}
</div>
{/if}

{#snippet body()}
  <Reads ready={ready || !!error} reading={sketch} />
  {#if error}<p class="empty">{typeof error === "string" ? error : W.pageFailed(error)}</p>
  {:else if ready}{@render children()}{/if}
{/snippet}

<style>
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
  .page-head .find {
    flex: 1;
    min-width: 0;
  }
  .section-head:empty {
    display: none;
  }
  .finding {
    display: flex;
    align-items: center;
    flex: 1;
    gap: 6px;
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
  .library-rows {
    margin-bottom: 4px;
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
    .head-end, .places {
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
