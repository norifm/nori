<script lang="ts">
  // The top bar's search: a field that widens when focused and, as you type, a preview under it of the
  // results page in small (the core's `search_preview`: the top result, the best few of each kind; then the
  // first of what each plugin found, `group_preview`), then a way to every result. Focusing it leaves the page as it is. Arrows walk the preview, Enter opens the
  // line walked to or the search page (with nothing typed, what to browse),
  // Escape shuts the preview, then on the search page clears the field, then leaves. The answers are the
  // shared search's (state/search.svelte.ts). Not on the search page, which shows the answer itself.
  import { fly } from "svelte/transition";
  import { cubicOut } from "svelte/easing";
  import { itemMark, songMenu } from "../state/menus";
  import { know } from "../state/known";
  import { go, goItem, route, searchFor } from "../state/route.svelte";
  import { pointer } from "../state/ui.svelte";
  import { sources } from "../state/sources.svelte";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { remember, results, search, typed, type Kind, type Line } from "../state/search.svelte";
  import type { Found } from "../state/types";
  import { W } from "../words";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import Reads from "./Reads.svelte";
  import { come, still } from "./motion";

  /** Resolve each place against the group it belongs to once, for the line, its menu and the keys. */
  function preview(l: Line, of: Found) {
    switch (l.line) {
      case "artist": return { line: l.line, item: of.artists[l.at] } as const;
      case "album": return { line: l.line, item: of.albums[l.at] } as const;
      case "playlist": return { line: l.line, item: of.playlists[l.at] } as const;
      case "song": return { line: l.line, item: of.songs[l.at] } as const;
      default: return l;
    }
  }
  type Shown = ReturnType<typeof preview> | { line: "cap"; cap: string };

  let query = $state("");
  // The search page's query, however it was reached (typed, a link, Back).
  $effect(() => {
    if (route.top === "search") query = route.arg;
  });
  const blank = $derived(!query.trim());
  const found = $derived(blank ? null : results(query));
  const canPreview = $derived(!remote.libraryWaits && route.top !== "search");
  let open = $state(false);
  let focused = $state(false);
  /** The line the arrows are on, by its place in the preview it was walked in (`of`); -1 for none. */
  let walked = $state.raw<{ of: Shown[]; at: number }>({ of: [], at: -1 });
  let box = $state<HTMLDivElement>();

  function edited(text: string) {
    query = text;
    open = canPreview;
    walk(-1);
    if (route.top === "search") searchFor(query);
    if (!remote.libraryWaits) void typed(query);
  }

  const shown = $derived(open && canPreview);
  const lines = $derived.by<Shown[]>(() => {
    if (!found) return [];
    const out: Shown[] = [];
    for (const l of found.preview) if (!found.groups.length || l.line !== "all") out.push(preview(l, found));
    for (const g of found.groups) {
      out.push({ line: "cap", cap: g.title });
      for (const l of g.preview) out.push(preview(l, g));
    }
    if (found.groups.length) out.push({ line: "all" });
    return out;
  });
  // A newer preview (the server's answer after the index's) has lines of its own: none is walked to yet.
  const at = $derived(walked.of === lines ? walked.at : -1);
  const walk = (i: number) => (walked = { of: lines, at: i });
  function disabled(l: Shown) {
    return !!found?.libraryOnly && "item" in l && !!(l.line === "playlist" ? l.item.remote : l.item.isExternal);
  }
  const stops = $derived.by(() => {
    const out: number[] = [];
    lines.forEach((l, i) => { if (l.line === "all" || ("item" in l && !disabled(l))) out.push(i); });
    return out;
  });

  const close = () => {
    open = false;
    walk(-1);
  };
  const fallback = { artist: "user", album: "compact-disc", playlist: "playlist", song: "music-note" };

  function subtitle(l: Extract<Shown, { item: unknown }>) {
    if (l.line === "artist") return;
    if (l.line === "playlist") return l.item.songCount ? W.songCount(l.item.songCount) : (l.item.comment ?? "");
    return l.item.artist;
  }

  function lineItem(l: Shown) {
    if (!("item" in l) || l.line === "song") return {};
    const head = { title: l.item.name, line: subtitle(l), cover: l.item.cover };
    return itemMark(l.line, l.item.id, head, l.item, l.line === "playlist" && !!l.item.editable);
  }

  /** A song line's right click: the song's menu, its Play as choosing the line. */
  function lineMenu(e: MouseEvent, l: Shown) {
    if (l.line !== "song") return;
    e.preventDefault();
    void songMenu(l.item, pointer(e), { play: () => choose(l) });
  }

  function choose(l: Shown) {
    close();
    remember();
    if (l.line === "all") return searchFor(query);
    if (l.line === "song") return void player.play([l.item], 0);
    if (l.line === "playlist") know("playlist", l.item);
    if ("item" in l) goItem(l.line, l.item.id, l.item);
  }

  function keys(e: KeyboardEvent & { currentTarget: HTMLInputElement }) {
    if (e.key === "Escape") {
      e.preventDefault();
      // The preview shut; on the search page, the field cleared, then the search left.
      if (shown) close();
      else if (route.top === "search" && query) {
        edited("");
      } else if (route.top === "search") {
        e.currentTarget.blur();
        history.back();
      } else e.currentTarget.blur();
    } else if (e.key === "Tab") {
      close();
    } else if ((e.key === "ArrowDown" || e.key === "ArrowUp") && shown && stops.length) {
      e.preventDefault();
      const k = stops.indexOf(at);
      const next = e.key === "ArrowDown" ? (k + 1) % stops.length : k <= 0 ? stops.length - 1 : k - 1;
      walk(stops[next]);
      box?.querySelector(`[data-line="${stops[next]}"]`)?.scrollIntoView({ block: "nearest" });
    }
  }
  function submit(e: SubmitEvent) {
    e.preventDefault();
    if (shown && at >= 0) return choose(lines[at]);
    close();
    if (blank) return go("search", "");
    remember();
    searchFor(query);
  }

  const heads: Record<Kind, string> = { artists: W.artists, albums: W.albums, playlists: W.playlists, songs: W.songs };
</script>

<svelte:window onpointerdown={(e) => open && !box?.contains(e.target as Node) && close()} />

<div class="box" bind:this={box}>
  <form id="top-search-form" class="search" class:on={route.tab === "search" || focused} class:previewing={shown} role="search" onsubmit={submit}>
    <label for="top-search"><Icon name="search" /></label>
    <input
      id="top-search"
      type="search"
      placeholder={focused ? W.searchHint : W.search}
      aria-label={W.search}
      aria-expanded={shown}
      aria-controls="search-preview"
      aria-activedescendant={shown && blank ? "search-browse" : shown && at >= 0 ? `search-line-${at}` : undefined}
      role="combobox"
      autocomplete="off"
      value={query}
      oninput={(e) => edited(e.currentTarget.value)}
      onfocus={() => {
        focused = true;
        open = canPreview;
        if (open && !blank) void typed(query);
      }}
      onclick={() => (open = canPreview)}
      onblur={() => (focused = false)}
      onkeydown={keys}
    />
  </form>
  {#if shown}
    <div class="popover results" id="search-preview" role="listbox" aria-label={W.search} transition:fly={{ y: -14, duration: still() ? 0 : 240, easing: cubicOut }}>
      {#if blank}
        <button id="search-browse" class="res browse" role="option" aria-selected="true" tabindex="-1" type="submit" form="top-search-form">
          <Icon name="view-grid" />
          <span class="words"><span class="clip">{W.openFullSearch}</span><span class="sub clip">{W.recentSearches} · {W.librarySections.Genres} · {W.librarySections.Decades}</span></span>
          <Icon name="nav-arrow-right" />
        </button>
      {:else}
        <Reads ready={!!found || !!search.error} reading="Search" compact />
      {/if}
      {#if !blank && search.error}<p class="empty">{W.pageFailed(search.error)}</p>
      {:else if found?.state === "nothing"}<p class="empty">{W.noResults}</p>
      {:else if found}
        {#if found.state === "failed" && !found.preview.length}<p class="empty">{found.fallback || W.pageFailed(null)}</p>{/if}
        {#each lines as l, i (i)}
          {#if l.line === "top"}
            <div class="cap" class:first={i === 0}>{W.topResult}</div>
          {:else if l.line === "head"}
            <div class="cap" class:first={i === 0}>{heads[l.kind]}</div>
          {:else if l.line === "cap"}
            <div class="cap" class:first={i === 0}>{l.cap}</div>
          {:else}
            <!-- svelte-ignore a11y_click_events_have_key_events -->
            <div class="res" in:come inert={disabled(l)} class:all={l.line === "all"} class:lit={i === at} id="search-line-{i}" data-line={i} role="option" tabindex="-1" aria-selected={i === at} onpointerenter={() => walk(i)} onclick={() => choose(l)} oncontextmenu={(e) => lineMenu(e, l)} {...lineItem(l)}>
              {#if "item" in l}
                <span class="art"><Cover src={l.item.cover} round={l.line === "artist"} radius="var(--inner-art)" fallback={fallback[l.line]} mark={sources.mark(l.item)} /></span>
                <span class="words">
                  <span class="clip">{l.line === "song" ? l.item.title : l.item.name}</span>
                  {#if l.line !== "artist"}<span class="sub clip">{subtitle(l)}</span>{/if}
                </span>
                {#if l.line === "song"}<Icon name="play-solid" />{/if}
              {:else}
                <span class="words"><span class="clip">{W.moreResults}</span></span><Icon name="nav-arrow-right" />
              {/if}
            </div>
          {/if}
        {/each}
      {/if}
    </div>
  {/if}
</div>

<style>
  .res[inert] {
    opacity: 0.4;
  }
  .box {
    --preview-width: 360px;
    min-width: 0;
    width: 180px;
    position: relative;
  }
  .search label {
    display: flex;
    cursor: text;
  }
  /* Keep one width for the field and the preview, including its outgoing transition. */
  .box:focus-within, .box:has(.results) {
    width: var(--preview-width);
  }
  .search {
    display: flex;
    align-items: center;
    gap: 7px;
    width: 100%;
    height: 36px;
    padding: 0 12px 0 10px;
    border-radius: 18px;
    background: var(--surface);
    border: 1px solid var(--hair);
    transition: border-color var(--search-motion);
    color: var(--ink2);
  }
  .search:hover {
    background: color-mix(in srgb, var(--ink) 4%, var(--surface));
  }
  .search.on {
    color: var(--accent);
  }
  .search:focus-within {
    border-color: var(--accent);
  }
  .search :global(.icon) {
    width: 18px;
    height: 18px;
    flex: none;
  }
  /* A circle in a top bar under 820 px. */
  @container top (max-width: 819px) {
    .box {
      --preview-width: 300px;
      width: 36px;
    }
    .search {
      padding: 0 8px;
    }
    .box:focus-within .search, .box:has(.results) .search {
      padding: 0 12px 0 10px;
    }
  }
  input {
    all: unset;
    flex: 1;
    min-width: 0;
    color: var(--ink);
    font-size: 13px;
  }
  input::placeholder {
    color: var(--ink2);
  }
  input:focus::placeholder {
    color: color-mix(in srgb, var(--ink) 35%, transparent);
  }
  input::-webkit-search-cancel-button {
    display: none;
  }
  /* As the desktop's: hanging from the field, as wide as it, the chrome's paper and outline. Its rows'
     corners are its own less the inset. */
  .results {
    --inner: 18px;
    --inner-art: 6px;
    border-radius: 24px;
    background: color-mix(in srgb, var(--page) 88%, transparent);
    border: 1px solid var(--chrome);
    position: absolute;
    top: 46px;
    width: 100%;
    right: 0;
    max-height: calc(100vh - 160px);
    overflow-y: auto;
    z-index: 5;
  }
  .results:has(> :global(.reads:empty:only-child)) {
    visibility: hidden;
  }
  .cap {
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.5px;
    text-transform: uppercase;
    color: var(--ink2);
    padding: 12px 10px 4px;
    border-top: 1px solid var(--line);
    margin-top: 6px;
  }
  .cap.first {
    border-top: 0;
    margin-top: 0;
    padding-top: 6px;
  }
  .res {
    display: flex;
    align-items: center;
    gap: 12px;
    min-height: 48px;
    padding: 6px;
    border-radius: var(--inner);
    cursor: pointer;
  }
  .browse {
    width: 100%;
    padding-inline: 10px;
    gap: 8px;
    text-align: start;
  }
  .browse .sub {
    font-size: 11px;
    white-space: normal;
  }
  .browse:hover,
  .res.lit {
    background: var(--hover);
  }
  .art {
    width: 36px;
    flex: none;
  }
  .words {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    font-size: 13px;
    line-height: 17px;
  }
  .sub {
    font-size: 12px;
    color: var(--ink2);
  }
  .res > :global(.icon) {
    width: 16px;
    height: 16px;
    flex: none;
    margin-right: 6px;
    color: var(--ink2);
    opacity: 0;
  }
  .browse > :global(.icon),
  .res.lit > :global(.icon),
  .res.all > :global(.icon) {
    opacity: 1;
  }
  .res.all {
    min-height: 40px;
    margin-top: 6px;
    padding-left: 10px;
    border-top: 1px solid var(--line);
    border-radius: 0 0 var(--inner) var(--inner);
    color: var(--ink2);
  }
  .res.all.lit {
    color: var(--ink);
  }
  .empty {
    margin: 0;
    padding: 12px 10px;
    color: var(--ink2);
    font-size: 14px;
  }
</style>
