<script lang="ts">
  // The library's songs in the order picked, under a bar as the Albums page's: the order and which way it
  // runs, which opens the others (the core's `song_sorts`; picking the one in use turns it around, kept by
  // the core), and Favorites apart from them. Play plays them, Shuffle the core's random songs.
  import { ask, read } from "../rpc";
  import { found } from "../state/find.svelte";
  import { library, reading } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import { ui } from "../state/ui.svelte";
  import type { LibraryFacets, LibraryFilter, Song } from "../state/types";
  import { W } from "../words";
  import FilterDialog, { filterChips, filterEmpty, NO_FACETS, removeFilterField } from "../ui/FilterDialog.svelte";
  import FindField from "../ui/FindField.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import SongList from "../ui/SongList.svelte";

  type Sort = { name: string; reversed: boolean; way: string };
  let sorts = $state<string[]>([]);
  let sort = $state<Sort>();
  let favorites = $state(false);
  let metaFilter = $state<LibraryFilter>({});
  let facets = $state<LibraryFacets | null>(null);
  let filterOpen = $state(false);
  void Promise.all([ask<string>("song_sorts"), ask<string>("song_sort")]).then(([all, kept]) => {
    sorts = JSON.parse(all);
    sort = JSON.parse(kept);
  });
  // The filter and its choices are the profile's: another opened, the filter goes and they are read again.
  $effect.pre(() => {
    void library.opened;
    metaFilter = {};
    facets = null;
    let gone = false;
    void ask<string>("library_facets", false).then((f) => !gone && (facets = JSON.parse(f)), () => {});
    return () => {
      gone = true;
    };
  });
  const chips = $derived(filterChips(metaFilter));
  const filtered = $derived(favorites || !filterEmpty(metaFilter));
  // Read once the order is known, and again whenever it or the filter changes; not shown before.
  const page = reading("songs", () => "songs", () => {
    const [by, starred, filter] = [sort, favorites, metaFilter];
    if (!by) return new Promise<Song[]>(() => {});
    return read<{ songs: Song[] }>({ kind: "songs", sort: by.name, reversed: by.reversed, favorites: starred, filter }).then((p) => p.songs ?? []);
  });

  let find = $state("");
  const kept = found(() => page.data ?? [], (s) => [s.title, s.artist, s.album], () => find);

  async function choose(name: string) {
    sort = JSON.parse(await ask<string>("pick_song_sort", name));
  }
</script>

<Page section="Songs" sketch="Songs" ready={!!page.data} error={page.error}>
  {#snippet head()}
    <div class="actions">
      <button class="pill small" onclick={() => void player.play(kept.rows, 0, false, "Songs", "")}><Icon name="play-solid" />{W.play}</button>
      <button class="pill small quiet" onclick={() => void player.shuffleLibrary(false)}><Icon name="shuffle" />{W.shuffle}</button>
      <FindField bind:value={find} label={W.find} />
    </div>
  {/snippet}
  {#if sort}
    <div class="bar">
      <button
        class="chip on"
        aria-label="{W.sortBy} {W.songSorts[sort.name] ?? sort.name}"
        onclick={(e) => ui.drop(e, sorts.map((s) => ({ label: W.songSorts[s] ?? s, chosen: s === sort?.name, run: () => void choose(s) })))}
      >
        {W.songSorts[sort.name] ?? sort.name}
        {#if sort.way === "up"}<Icon name="arrow-up" />{:else if sort.way === "down"}<Icon name="arrow-down" />{/if}
        <Icon name="nav-arrow-down" />
      </button>
      <button class="chip filter" class:on={filtered} aria-pressed={filtered} onclick={() => (filterOpen = true)}>
        <Icon name="filter-list" />{W.filter}
      </button>
      {#if favorites}
        <button class="chip on active-filter" onclick={() => (favorites = false)}>
          <Icon name="sealed" />{W.favorites}<Icon name="xmark" />
        </button>
      {/if}
      {#each chips as c (c.field)}
        <button class="chip on active-filter" onclick={() => (metaFilter = removeFilterField(metaFilter, c.field))}>
          {c.label}<Icon name="xmark" />
        </button>
      {/each}
    </div>
  {/if}
  {#if kept.rows.length}<SongList songs={kept.rows} kind="Songs" />{:else}<p class="empty">{find.trim() ? W.nothingMatches(find.trim()) : !filterEmpty(metaFilter) ? W.nothingMatchesFilter : favorites ? W.noFavoriteSongs : W.noLibrarySongs}</p>{/if}
  {#if filterOpen}
    <FilterDialog albums={false} facets={facets ?? NO_FACETS} filter={metaFilter} onchange={(next) => (metaFilter = next)} {favorites} onfavorites={(on) => (favorites = on)} close={() => (filterOpen = false)} />
  {/if}
</Page>

<style>
  .actions {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  /* As the Albums page's bar: the order raised, the filter quiet until it is on. */
  .bar {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin: 0 0 18px;
  }
  .bar .chip {
    gap: 6px;
  }
  .bar .chip :global(svg) {
    width: 15px;
    height: 15px;
  }
  .filter {
    border: var(--hairline) solid var(--hair);
  }
  .filter.on :global(svg) {
    color: var(--accent);
  }
</style>
