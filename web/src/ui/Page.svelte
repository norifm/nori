<script lang="ts" module>
  /** The Library sections the profile offered at the last Library page, so the next section's page stands its
   * places and tabs at once rather than a moment after its ask: switching tabs moves nothing. */
  let offered = $state<string[]>([]);
</script>

<script lang="ts">
  // A page: its big title (with a way back where it is not a top page, and its own controls beside),
  // then what it shows. While it reads, its sketch stands in (bare lines for a page of words).
  // If the read failed, it says why, and `again` reads it anew: on a press, and as the browser is back online. `narrow`: on a wide window, the page stands in one column centered in
  // it, the top bar's and the player's, edge to edge with them. `section`: a section of the Library page
  // (the core's `LibrarySection`), with shortcuts beside the title and section tabs below.
  import { tick, untrack, type Snippet } from "svelte";
  import { ask, Elsewhere, playerUp } from "../rpc";
  import { hostConfig } from "../state/hostConfig.svelte";
  import { library, shown } from "../state/library.svelte";
  import { folder } from "../state/folder.svelte";
  import { player } from "../state/player.svelte";
  import { keepPart, keptPart, startOver } from "../state/route.svelte";
  import { ui } from "../state/ui.svelte";
  import { remote } from "../state/remote.svelte";
  import type { Failure } from "../errors";
  import { W } from "../words";
  import { revealTab } from "./revealTab";
  import { underline } from "./underline";
  import AddProfile from "./AddProfile.svelte";
  import FindField from "./FindField.svelte";
  import Icon from "./Icon.svelte";
  import Reads from "./Reads.svelte";
  import { PLACES, sectionPage } from "./TopPill.svelte";

  let { title = "", back = false, narrow = false, libraryPage = false, section, find = $bindable(), findLabel, error, again, ready = true, sketch = "Genres", inner = false, lead, head, children }: { title?: string; back?: boolean; narrow?: boolean; libraryPage?: boolean; section?: string; find?: string; findLabel?: string; error?: Failure | string; again?: () => void; ready?: boolean; sketch?: string; inner?: boolean; lead?: Snippet; head?: Snippet; children: Snippet } = $props();
  // Found again on Back as it was left.
  const LOOKED = "find";
  if (untrack(() => find) === "" && keptPart<string>(LOOKED)) find = keptPart<string>(LOOKED);
  $effect(() => {
    if (find !== undefined) keepPart(LOOKED, find);
  });
  const heading = $derived(section ? W.library : title);
  const looksIn = $derived(findLabel ?? W.findIn(section ? W.librarySections[section] : title));
  const waiting = $derived(libraryPage || section ? remote.libraryWaits : null);
  const starting = $derived(!!waiting && remote.needsPlayer && !player.onDemand);
  $effect(() => {
    // Albums starts its read inside the grid. While the owner is unavailable the grid
    // stays unmounted, but drawing this page must still let the player start.
    if (waiting) void shown();
  });
  $effect(() => {
    if (!error || !again) return;
    const back = again;
    addEventListener("online", back);
    return () => removeEventListener("online", back);
  });
  /** A profile being added, by a visitor who has none; `added` opens its library here. */
  let adding = $state(false);
  function added() {
    adding = false;
    remote.switched();
    ui.profilesRev++;
    void folder.opened();
    startOver();
  }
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

  const sections = $derived(section ? offered : []);
  $effect(() => {
    void library.opened;
    if (!section || waiting) return;
    let gone = false;
    void ask<string>("library_sections").then((s) => {
      if (!gone) offered = (JSON.parse(s) as string[]).filter((x) => x in sectionPage);
    });
    return () => {
      gone = true;
    };
  });
  // On wide screens Favorites sits in the top pill, so the Library header keeps the remaining places beside the title.
  const places = $derived(sections.filter((s) => PLACES.includes(s) && (!ui.wide || s !== "Favourites")));
  let expanded = $state(false);
  const finding = $derived(!waiting && !ui.wide && (expanded || !!find));
  let field = $state<HTMLInputElement>();
  let trigger = $state<HTMLButtonElement>();
  async function toggleFind(open: boolean) {
    expanded = open;
    if (!open) find = "";
    await tick();
    (open ? field : trigger)?.focus();
  }
  const chips = $derived(sections.filter((s) => !PLACES.includes(s)));
</script>

{#snippet findControl()}
  {#if find !== undefined}
    {#if ui.wide}
      <FindField bind:value={find} label={looksIn} />
    {:else if finding}
      <div class="finding">
        <FindField bind:value={find} label={looksIn} bind:input={field} close={() => toggleFind(false)} />
        <button class="glyph quiet close-find" aria-label={W.close} title={W.close} onclick={() => toggleFind(false)}><Icon name="xmark" /></button>
      </div>
    {:else}
      <button class="glyph quiet find-button" bind:this={trigger} aria-label={looksIn} title={looksIn} onclick={() => toggleFind(true)}><Icon name="search" /></button>
    {/if}
  {/if}
{/snippet}

{#if inner}
  <div class="section-head">
    {#if !finding}{@render lead?.()}{/if}
    {@render findControl()}
  </div>
  {@render body()}
{:else}
<div class="page" class:narrow class:library={!!section}>
  {#if back && !heading && !ui.wide && hostConfig.navidromeUi}
    <div class="mobile-bar">
      <button class="glyph back" aria-label={W.back} title={W.back} onclick={() => history.back()}><Icon name="arrow-left" /></button>
      <a class="glyph quiet navi-btn" id="navidrome-link" href={hostConfig.target.href} target="_blank" rel="noopener" aria-label={hostConfig.target.label} title={hostConfig.target.label}><Icon name="server" /></a>
    </div>
  {:else if back && !ui.wide}<button class="glyph back" aria-label={W.back} title={W.back} onclick={() => history.back()}><Icon name="arrow-left" /></button>{/if}
  {#if heading}
    <header class="page-head" class:library-head={!!section}>
      {#if finding}
        {@render findControl()}
      {:else}
        <h1><span>{heading}</span></h1>
        {#if !waiting}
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
            {@render head?.()}
            {@render findControl()}
          </div>
        {/if}
      {/if}
      {#if !ui.wide && hostConfig.navidromeUi && !finding}
        <a class="glyph quiet navi-btn" id="navidrome-link" href={hostConfig.target.href} target="_blank" rel="noopener" aria-label={hostConfig.target.label} title={hostConfig.target.label}><Icon name="server" /></a>
      {/if}
    </header>
  {/if}
  {#if section && !waiting && sections.length}
    <div class="library-rows">
      <div use:revealTab={section} use:underline={{ key: section, id: "library" }} class="chips library-chips" role="tablist" aria-label={W.library}>
        {#each chips as s (s)}<button class="chip" class:on={s === section} role="tab" aria-selected={s === section} data-section={s} onclick={() => location.replace(sectionPage[s][0])}>{W.librarySections[s]}</button>{/each}
      </div>
    </div>
  {/if}
  {@render body()}
</div>
{/if}

{#if adding}<AddProfile close={() => (adding = false)} {added} />{/if}

{#snippet body()}
  <Reads ready={!starting && (!!waiting || ready || !!error)} reading={sketch} />
  {#if waiting && !starting}
    <div class="empty library-wait" role="status">
      <Icon name={waiting === "Host" ? "community" : waiting === "Profile" ? "music-note" : "computer"} />
      {#if waiting === "Host"}
        {W.jamNote({ kind: "Waiting" })}
      {:else if waiting === "Profile"}
        {W.empty}
        <button class="pill" id="wait-add-profile" onclick={() => (adding = true)}>{W.addProfile}</button>
      {:else if remote.needsPlayer}
        {W.loadPairedLibrary}
        <button class="pill" onclick={connect} disabled={connecting}>{connecting ? W.connecting : W.welcomeConnect}</button>
      {:else}
        {W.waitingForFiles}
        <a class="pill quiet" href="#/devices">{W.yourDevices}</a>
      {/if}
    </div>
  {:else if !waiting && error}
    <div class="empty" role="status">
      {typeof error === "string" ? error : W.pageFailed(error)}
      {#if again}<br /><button class="pill again" id="page-again" onclick={again}>{W.tryAgain}</button>{/if}
    </div>
  {:else if !waiting && ready}{@render children()}{/if}
{/snippet}

<style>
  .again { margin-top: 16px; }
  .library-wait { max-width: 46ch; margin-inline: auto; }
  .library-wait :is(a, button) { margin-top: 16px; }

  /* The page scrolls under the chrome; this keeps its content clear of it at rest. */
  .page {
    padding: var(--top-h) var(--gutter) calc(var(--bar-h) + var(--gap-section));
  }
  .page:has(:global(.illustrated)) .back,
  .page:has(:global(.illustrated)) .navi-btn {
    background: var(--glass);
    border: var(--hairline) solid var(--chrome);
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
  .finding {
    display: flex;
    align-items: center;
    flex: 1;
    min-width: 0;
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
  h1 {
    font-size: 34px;
    line-height: 42px;
  }
  /* Literata sits low in its line box. Center the letters on the controls without
     changing the header height when Find opens or the title wraps. */
  h1 > span {
    position: relative;
    bottom: 0.11em;
  }
  .library-rows {
    margin-bottom: 4px;
  }
  .places {
    display: flex;
    gap: 8px;
  }
  /* A tab still reading: its sketch stands where its rows will, under the room of the list's bar (.list-bar). */
  .library > :global(.reads > .sketch) {
    top: 52px;
  }
  .section-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin-bottom: 4px;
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
  @media (max-width: 379px) {
    .library-head {
      gap: 4px;
    }
    .library-head h1 {
      font-size: 28px;
    }
    .library-head .head-end .glyph {
      width: 40px;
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
      margin: 3px 0 13px;
    }
    /* The Library's title 82 to 133 px down, its tabs under it, then the list's bar at 172. */
    .page-head.library-head {
      margin: -3px 0 1px;
    }
    .library-chips .chip {
      height: 34px;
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
