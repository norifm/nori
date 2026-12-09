<script lang="ts">
  // Every album, in the order picked, under a bar: the order and which way it runs, which drops the core's
  // others (`album_sorts`; the one left last when the address names none, kept by the core), and the Filter
  // (only the favorites, in that order, and the tags), a chip for each part on; Shuffle (random albums, each
  // whole) and a field finding albums by name or artist as it is typed head the page. Then the albums: a
  // grid, or a shelf per artist in the Artist order.
  import { ask } from "../rpc";
  import { library } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import { go } from "../state/route.svelte";
  import { ui } from "../state/ui.svelte";
  import type { LibraryFacets, LibraryFilter } from "../state/types";
  import { W } from "../words";
  import AlbumGrid from "../ui/AlbumGrid.svelte";
  import FilterDialog, { filterChips, filterEmpty, NO_FACETS, removeFilterField } from "../ui/FilterDialog.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";

  let { sort: named }: { sort: string } = $props();
  let sorts = $state<{ name: string; way: string }[]>([]);
  let kept = $state("");
  let favorites = $state(false);
  let filter = $state("");
  let metaFilter = $state<LibraryFilter>({});
  let facets = $state<LibraryFacets | null>(null);
  let filterOpen = $state(false);
  void Promise.all([ask<string>("album_sorts"), ask<string>("album_sort")]).then(([all, k]) => {
    sorts = JSON.parse(all);
    kept = k;
  });
  // The filter and its choices are the profile's: another opened, the filter goes and they are read again.
  $effect.pre(() => {
    void library.opened;
    metaFilter = {};
    facets = null;
    let gone = false;
    void ask<string>("library_facets", true).then((f) => !gone && (facets = JSON.parse(f)), () => {});
    return () => {
      gone = true;
    };
  });
  const sort = $derived(named || kept);
  const way = $derived(sorts.find((s) => s.name === sort)?.way ?? "");
  const chips = $derived(filterChips(metaFilter));
  const filtered = $derived(favorites || !filterEmpty(metaFilter));

  function choose(s: string) {
    void ask("keep_album_sort", s);
    go("albums", s);
  }
</script>

<Page title={W.albums} back={!ui.wide} places>
  {#snippet head()}
    <div class="tools">
      <button class="pill quiet small" onclick={() => void player.shuffleLibrary(true)}><Icon name="shuffle" />{W.shuffle}</button>
      <label class="field search-field filter"><Icon name="search" /><input type="search" placeholder={W.filterAlbums} aria-label={W.filterAlbums} bind:value={filter} /></label>
    </div>
  {/snippet}
  {#if sort}
    <AlbumGrid {sort} {favorites} {filter} {metaFilter} top="albums">
      {#snippet head()}
        <div class="bar">
          <button
            class="chip on"
            aria-label="{W.sortBy} {W.albumSorts[sort] ?? sort}"
            onclick={(e) => ui.drop(e, sorts.map((s) => ({ label: W.albumSorts[s.name] ?? s.name, chosen: s.name === sort, run: () => choose(s.name) })))}
          >
            {W.albumSorts[sort] ?? sort}
            {#if way === "up"}<Icon name="arrow-up" />{:else if way === "down"}<Icon name="arrow-down" />{/if}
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
      {/snippet}
    </AlbumGrid>
  {/if}
  {#if filterOpen}
    <FilterDialog albums={true} facets={facets ?? NO_FACETS} filter={metaFilter} onchange={(next) => (metaFilter = next)} {favorites} onfavorites={(on) => (favorites = on)} close={() => (filterOpen = false)} />
  {/if}
</Page>

<style>
  .tools {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .tools .filter {
    width: 226px;
  }
  /* The order raised, the filter quiet until it is on; both edged, so the filter reads as a control. */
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
  .bar .filter {
    border: var(--hairline) solid var(--hair);
  }
  .bar .filter.on :global(svg) {
    color: var(--accent);
  }
  /* The desktop's order bar: 140 px down, 22 px over the grid. */
  @media (min-width: 720px) {
    .bar {
      margin: -12px 0 22px;
    }
  }
</style>
