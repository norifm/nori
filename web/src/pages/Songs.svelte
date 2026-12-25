<script lang="ts">
  // The library's songs in the order picked, under a bar as the Albums page's: the order and which way it
  // runs, which opens the others (the core's `song_sorts`; picking the one in use turns it around, kept by
  // the core), and Favorites apart from them. Shuffle, at its end, plays the core's random songs. With `scope`,
  // a genre's or a decade's page's (ScopePage): the same list locked to it, the Filter offering its songs'
  // tags, Find after the page's `lead`, no Shuffle of its own; `top` names the page for a check.
  // The library's songs come a page at a time as the list nears its end, and Find looks through all of them
  // in the core; a scope's come whole, so Find and a click's queue have every one.
  import type { Snippet } from "svelte";
  import { ask, read } from "../rpc";
  import { found } from "../state/find.svelte";
  import { library } from "../state/library.svelte";
  import { paged } from "../state/paged.svelte";
  import { player } from "../state/player.svelte";
  import { keepPart, keptPart } from "../state/route.svelte";
  import type { LibraryFacets, LibraryFilter, Song } from "../state/types";
  import { W } from "../words";
  import Empty from "../ui/Empty.svelte";
  import FilterDialog, { filterChips, filterEmpty, NO_FACETS, removeFilterField } from "../ui/FilterDialog.svelte";
  import Icon from "../ui/Icon.svelte";
  import SortButton from "../ui/SortButton.svelte";
  import Page from "../ui/Page.svelte";
  import ReadOn from "../ui/ReadOn.svelte";
  import SongList from "../ui/SongList.svelte";

  let { scope, top = "songs", lead }: { scope?: LibraryFilter; top?: string; lead?: Snippet } = $props();
  type Sort = { name: string; reversed: boolean; way: string };
  let sorts = $state<string[]>([]);
  let sort = $state<Sort>();
  const left = keptPart<{ favorites: boolean; metaFilter: LibraryFilter }>("filter");
  let favorites = $state(left?.favorites ?? false);
  let metaFilter = $state<LibraryFilter>(left?.metaFilter ?? {});
  let facets = $state<LibraryFacets | null>(null);
  let filterOpen = $state(false);
  void Promise.all([ask<string>("song_sorts"), ask<string>("song_sort")]).then(([all, kept]) => {
    sorts = JSON.parse(all);
    sort = JSON.parse(kept);
  });
  // The filter is the profile's: another opened, it goes and its choices are read again.
  let of = library.opened;
  $effect.pre(() => {
    if (library.opened === of) return;
    of = library.opened;
    metaFilter = {};
    facets = null;
  });
  $effect(() => keepPart("filter", { favorites, metaFilter: $state.snapshot(metaFilter) }));
  const chips = $derived(filterChips(metaFilter));
  const filtered = $derived(favorites || !filterEmpty(metaFilter));
  let find = $state("");
  /** What Find holds once the typing rests. */
  let words = $state("");
  $effect(() => {
    const typed = find.trim() ? find : "";
    if (scope || typed === words) return;
    const rested = setTimeout(() => (words = typed), 150);
    return () => clearTimeout(rested);
  });
  const asked = $derived(sort && { kind: "songs", sort: sort.name, reversed: sort.reversed, favorites, filter: { ...metaFilter, find: words }, scope });
  // Read once the order is known, and again whenever it or the filter changes; not shown before.
  // The page's name for a check: it does not change while the page is shown.
  // svelte-ignore state_referenced_locally
  const page = paged(top, () => asked, async (list, from: number = 0) => {
    if (!list) return new Promise<never>(() => {});
    const p = await read<{ songs: Song[]; exhausted: boolean }>({ ...list, offset: from });
    return { rows: p.songs ?? [], next: p.exhausted ? null : from + p.songs.length };
  });
  // What the Filter offers takes looking through the whole index: after the list, which waits for nothing else.
  const due = $derived(!!page.rows || filterOpen);
  $effect(() => {
    void library.opened;
    if (!due || facets) return;
    let gone = false;
    void ask<string>("library_facets", false, scope && JSON.stringify(scope)).then((f) => !gone && (facets = JSON.parse(f)), () => {});
    return () => {
      gone = true;
    };
  });
  /** What is listed narrows with each letter, before the core's answer and where it has no index to ask. */
  const kept = found(() => page.rows ?? [], (s) => [s.title, s.artist, s.album], () => find);
  /** None listed are none there: the answer to these words is in, whole. */
  const none = $derived(page.answered && !page.more && (!!scope || words === (find.trim() ? find : "")));

  async function choose(name: string) {
    sort = JSON.parse(await ask<string>("pick_song_sort", name));
  }
</script>

<Page bind:find findLabel={W.findIn(W.songs)} section={scope ? undefined : "Songs"} inner={!!scope} {lead} sketch="Songs" ready={!!page.rows} error={page.error} again={page.again}>
  {#if sort}
    <div class="bar list-bar">
      <SortButton name={sort.name} way={sort.way} orders={sorts} labels={W.songSorts} {choose} />
      <button class="chip list-action filter" class:on={filtered} aria-pressed={filtered} onclick={() => (filterOpen = true)}>
        <Icon name="filter-list" />{W.filter}
      </button>
      {#if !scope}
        <div class="list-tools">
          <button aria-label={W.shuffle} title={W.shuffle} class="glyph bar-glyph" onclick={() => void player.shuffleLibrary({ favorites, filter: { ...metaFilter, find } })}><Icon name="shuffle" /></button>
        </div>
      {/if}
      {#if favorites}
        <button class="chip on list-action active-filter" onclick={() => (favorites = false)}>
          <Icon name="sealed" />{W.favorites}<Icon name="xmark" />
        </button>
      {/if}
      {#each chips as c (c.field)}
        <button class="chip on list-action active-filter" onclick={() => (metaFilter = removeFilterField(metaFilter, c.field))}>
          {c.label}<Icon name="xmark" />
        </button>
      {/each}
    </div>
  {/if}
  {#if kept.rows.length}<SongList songs={kept.rows} kind="Songs" />{:else if none && filtered}<Empty icon="filter-list" title={W.nothingMatchesFilter} {find} />{:else if none}<Empty icon="music-note" title={W.none.Songs} line={W.noneYet} {find} />{/if}
  <ReadOn list={page} />
  {#if filterOpen}
    <FilterDialog albums={false} facets={facets ?? NO_FACETS} filter={metaFilter} onchange={(next) => (metaFilter = next)} {favorites} onfavorites={(on) => (favorites = on)} close={() => (filterOpen = false)} />
  {/if}
</Page>
