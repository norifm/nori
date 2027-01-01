<script lang="ts">
  // Every album, in the order picked, under a bar: the order and which way it runs, which drops the core's
  // others (`album_order`; the one left last when the address names none, kept by the core), and the Filter
  // (only the favorites, in that order, and the tags), a chip for each part on, and Shuffle (random albums, each
  // whole) at its end; a field finding albums by name or artist as it is typed heads the page. Then the albums: a
  // grid, or a shelf per artist in the Artist order. With `scope`, a genre's or a decade's page's (ScopePage):
  // the same grid locked to it, the Filter offering its albums' tags, the field after the page's `lead`, no
  // Shuffle; `top` names the page for a check.
  import { unpack } from "../records";
  import type { Snippet } from "svelte";
  import { ask, latest } from "../rpc";
  import { filterChoices } from "../state/filterChoices.svelte";
  import { library } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import { go } from "../state/route.svelte";
  import type { LibraryFilter } from "../state/types";
  import { W } from "../words";
  import AlbumGrid from "../ui/AlbumGrid.svelte";
  import FilterDialog, { filterBar } from "../ui/FilterDialog.svelte";
  import SortButton from "../ui/SortButton.svelte";
  import Page from "../ui/Page.svelte";

  let { sort: named = "", scope, top = "albums", lead }: { sort?: string; scope?: LibraryFilter; top?: string; lead?: Snippet } = $props();
  type Order = { names: string[]; name: string; reversed: boolean; way: string };
  let order = $state<Order>();
  let filter = $state("");
  const choices = filterChoices(true, () => scope);
  $effect(() => {
    void library.opened;
    return latest(ask("album_order", named), (value) => (order = unpack(value)));
  });
  const sort = $derived(order?.name ?? "");
  const way = $derived(order?.way);

  async function choose(s: string) {
    order = unpack(await ask("album_order", sort, s));
    if (!scope) go("albums", s);
  }
</script>

<Page bind:find={filter} findLabel={W.findIn(W.albums)} section={scope ? undefined : "Albums"} inner={!!scope} {lead}>
  {#if sort}
    <AlbumGrid {sort} reversed={order?.reversed} favorites={choices.selected.favorites} metaFilter={choices.selected.metaFilter} {filter} {scope} {top}>
      {#snippet head()}
        <div class="bar list-bar">
          <SortButton name={sort} {way} orders={order?.names ?? []} labels={W.albumSorts} {choose} />
          {@render filterBar(choices, scope ? undefined : () => player.shuffleLibrary())}
        </div>
      {/snippet}
    </AlbumGrid>
  {/if}
  {#if choices.phase === "open"}<FilterDialog panel={choices} />{/if}
</Page>
