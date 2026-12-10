<script lang="ts">
  // A page: its big title (with a way back where it is not a top page, and its own controls beside),
  // then what it shows; while its read is out, its `sketch` (Reads: a `sketch::Reading` by name) or else a
  // quiet word; if it failed, why. `narrow`: on a wide window, the page stands in one column centered in
  // it, the top bar's and the player's, edge to edge with them. `section`: a section of the Library page
  // (the core's `LibrarySection`), as Android's: the page is the Library, and under its title a row of the
  // places it keeps, then a chip per section, All first, the chosen one lit. The section shows the same room
  // under the chips as there is between the two rows.
  import type { Snippet } from "svelte";
  import { ask } from "../rpc";
  import { hostConfig } from "../state/hostConfig.svelte";
  import { ui } from "../state/ui.svelte";
  import type { Failure } from "../errors";
  import { W } from "../words";
  import Icon from "./Icon.svelte";
  import Reads from "./Reads.svelte";
  import { PLACES, sectionPage } from "./TopPill.svelte";

  let { title = "", back = false, narrow = false, section, error, ready = true, sketch, head, children }: { title?: string; back?: boolean; narrow?: boolean; section?: string; error?: Failure | string; ready?: boolean; sketch?: string; head?: Snippet; children: Snippet } = $props();
  const heading = $derived(section ? W.library : title);
  let sections = $state<string[]>([]);
  $effect(() => {
    if (section) void ask<string>("library_sections").then((s) => (sections = (JSON.parse(s) as string[]).filter((x) => x in sectionPage)));
  });
  const places = $derived(sections.filter((s) => PLACES.includes(s)));
  /** On a phone a Library section's own controls go under the chips, the rows staying first, as Android's. */
  const headBelow = $derived(!!section && !ui.wide);
  const chips = $derived(sections.filter((s) => !PLACES.includes(s)));
</script>

<div class="page" class:narrow class:has-back={back} class:titled={!!heading}>
  {#if back && !heading && !ui.wide && hostConfig.navidromeUi}
    <div class="mobile-bar">
      <button class="glyph back" aria-label={W.back} title={W.back} onclick={() => history.back()}><Icon name="arrow-left" /></button>
      <a class="glyph quiet navi-btn" id="navidrome-link" href={hostConfig.target.href} target="_blank" rel="noopener" aria-label={hostConfig.target.label} title={hostConfig.target.label}><Icon name="server" /></a>
    </div>
  {:else if back}<button class="glyph back" aria-label={W.back} title={W.back} onclick={() => history.back()}><Icon name="arrow-left" /></button>{/if}
  {#if heading}
    <header class="page-head">
      <h1>{heading}</h1>
      {#if !headBelow}{@render head?.()}{/if}
      {#if !ui.wide && hostConfig.navidromeUi}
        <a class="glyph quiet navi-btn" id="navidrome-link" href={hostConfig.target.href} target="_blank" rel="noopener" aria-label={hostConfig.target.label} title={hostConfig.target.label}><Icon name="server" /></a>
      {/if}
    </header>
  {/if}
  {#if section && sections.length}
    <div class="library-rows">
      {#if places.length}
        <div class="places">
          {#each places as p (p)}<a class="chip edged place" href={sectionPage[p][0]}><Icon name={sectionPage[p][1]} />{W.librarySections[p]}</a>{/each}
        </div>
      {/if}
      <div class="chips library-chips" role="tablist" aria-label={W.library}>
        {#each chips as s (s)}<button class="chip" class:on={s === section} role="tab" aria-selected={s === section} data-section={s} onclick={() => location.replace(sectionPage[s][0])}>{W.librarySections[s]}</button>{/each}
      </div>
    </div>
  {/if}
  {#if headBelow && head}<div class="section-head">{@render head()}</div>{/if}
  {#if error}<p class="empty">{typeof error === "string" ? error : W.pageFailed(error)}</p>
  {:else}
    {#if sketch}<Reads {ready} reading={sketch} />{/if}
    {#if ready}{@render children()}{:else if !sketch}<p class="loading">{W.loading}</p>{/if}
  {/if}
</div>

<style>
  /* The page scrolls under the chrome; this keeps its content clear of it at rest. */
  .page {
    padding: var(--top-h) var(--gutter) calc(var(--bar-h) + var(--gap-section));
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
  h1 {
    font-size: 34px;
    line-height: 42px;
  }
  /* The Library's two rows, the same room between them as under them, over the section. */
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
  .library-chips {
    padding-block: 0;
  }
  .library-chips .chip:not(.on):hover {
    color: var(--ink);
  }
  .place {
    gap: 6px;
    color: var(--ink);
    font-size: 13px;
  }
  .place:hover {
    background: var(--hover);
  }
  .place :global(.icon) {
    width: 16px;
    height: 16px;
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
  /* The desktop's frame on a wide window: the title 84 px down, the way back a disc beside it (or alone
     above what the page shows, which starts 140 px down). */
  @media (min-width: 720px) {
    .page {
      position: relative;
    }
    .page.has-back:not(.titled) {
      padding-top: 140px;
    }
    .back {
      position: absolute;
      top: 87px;
      left: var(--gutter);
      width: 40px;
      height: 40px;
      margin: 0;
      border: 1px solid var(--outline);
      background: color-mix(in srgb, var(--page) 70%, transparent);
    }
    .narrow .back {
      left: 0;
    }
    .back :global(.icon) {
      width: 20px;
      height: 20px;
    }
    .page-head {
      margin: -1px 0 17px;
    }
    .has-back .page-head {
      padding-left: 52px;
    }
    /* A page of one column (Settings) stands its title 8 px higher, as the desktop's. */
    .narrow:not(.has-back) .page-head {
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
