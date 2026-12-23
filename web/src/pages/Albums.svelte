<script lang="ts">
  // Every album, in the order picked, under a bar: the order and which way it runs, which drops the core's
  // others (`album_order`; the one left last when the address names none, kept by the core), and the Filter
  // (only the favorites, in that order, and the tags), a chip for each part on, and Shuffle (random albums, each
  // whole) at its end; a field finding albums by name or artist as it is typed heads the page. Then the albums: a
  // grid, or a shelf per artist in the Artist order. With `scope`, a genre's or a decade's page's (ScopePage):
  // the same grid locked to it, the Filter offering its albums' tags, the field after the page's `lead`, no
  // Shuffle; `top` names the page for a check.
  import type { Snippet } from "svelte";
  import { ask } from "../rpc";
  import { library } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import { go, keepPart, keptPart } from "../state/route.svelte";
  import type { LibraryFacets, LibraryFilter } from "../state/types";
  import { W } from "../words";
  import AlbumGrid from "../ui/AlbumGrid.svelte";
  import FilterDialog, { filterChips, filterEmpty, NO_FACETS, removeFilterField } from "../ui/FilterDialog.svelte";
  import Icon from "../ui/Icon.svelte";
  import SortButton from "../ui/SortButton.svelte";
  import Page from "../ui/Page.svelte";

  let { sort: named = "", scope, top = "albums", lead }: { sort?: string; scope?: LibraryFilter; top?: string; lead?: Snippet } = $props();
  type Order = { names: string[]; name: string; reversed: boolean; way: string };
  let order = $state<Order>();
  const left = keptPart<{ favorites: boolean; metaFilter: LibraryFilter }>("filter");
  let favorites = $state(left?.favorites ?? false);
  let filter = $state("");
  let metaFilter = $state<LibraryFilter>(left?.metaFilter ?? {});
  let facets = $state<LibraryFacets | null>(null);
  let filterOpen = $state(false);
  $effect(() => {
    void library.opened;
    let gone = false;
    void ask<string>("album_order", named).then((value) => {
      if (!gone) order = JSON.parse(value);
    });
    return () => { gone = true; };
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
  /** The grid has its first albums. */
  let listed = $state(false);
  // What the Filter offers takes looking through the whole index: after the list, which waits for nothing else.
  const due = $derived(listed || filterOpen);
  $effect(() => {
    void library.opened;
    if (!due || facets) return;
    let gone = false;
    void ask<string>("library_facets", true, scope && JSON.stringify(scope)).then((f) => !gone && (facets = JSON.parse(f)), () => {});
    return () => {
      gone = true;
    };
  });
  const sort = $derived(order?.name ?? "");
  const way = $derived(order?.way);
  const chips = $derived(filterChips(metaFilter));
  const filtered = $derived(favorites || !filterEmpty(metaFilter));

  async function choose(s: string) {
    order = JSON.parse(await ask<string>("album_order", sort, s));
    if (!scope) go("albums", s);
  }
</script>

<Page bind:find={filter} findLabel={W.findIn(W.albums)} section={scope ? undefined : "Albums"} inner={!!scope} {lead}>
  {#if sort}
    <AlbumGrid {sort} reversed={order?.reversed} {favorites} {filter} {metaFilter} {scope} {top} onlisted={() => (listed = true)}>
      {#snippet head()}
        <div class="bar list-bar">
          <SortButton name={sort} {way} orders={order?.names ?? []} labels={W.albumSorts} {choose} />
          <button class="chip list-action filter" class:on={filtered} aria-pressed={filtered} onclick={() => (filterOpen = true)}>
            <Icon name="filter-list" />{W.filter}
          </button>
          {#if !scope}
            <div class="list-tools">
              <button aria-label={W.shuffle} title={W.shuffle} class="glyph bar-glyph" onclick={() => void player.shuffleLibrary(true)}><Icon name="shuffle" /></button>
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
      {/snippet}
    </AlbumGrid>
  {/if}
  {#if filterOpen}
    <FilterDialog albums={true} facets={facets ?? NO_FACETS} filter={metaFilter} onchange={(next) => (metaFilter = next)} {favorites} onfavorites={(on) => (favorites = on)} close={() => (filterOpen = false)} />
  {/if}
</Page>
