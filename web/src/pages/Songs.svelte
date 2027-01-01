<script lang="ts">
  // The library's songs in the order picked, under a bar as the Albums page's: the order and which way it
  // runs, which opens the others (the core's `song_sorts`; picking the one in use turns it around, kept by
  // the core), and Favorites apart from them. Shuffle, at its end, plays the core's random songs. With `scope`,
  // a genre's or a decade's page's (ScopePage): the same list locked to it, the Filter offering its songs'
  // tags, Find after the page's `lead`, no Shuffle of its own; `top` names the page for a check.
  // The library's songs come a page at a time as the list nears its end, and Find looks through all of them
  // in the core; a scope's come whole, so Find and a click's queue have every one.
  import type { Snippet } from "svelte";
  import { read } from "../rpc";
  import { collectionOrder, type CollectionOrder } from "../state/library.svelte";
  import { filterChoices } from "../state/filterChoices.svelte";
  import { found } from "../state/find.svelte";
  import { paged } from "../state/paged.svelte";
  import { player } from "../state/player.svelte";
  import type { LibraryFilter } from "../state/types";
  import { W } from "../words";
  import Empty from "../ui/Empty.svelte";
  import FilterDialog, { filterBar, filterEmpty } from "../ui/FilterDialog.svelte";
  import SortButton from "../ui/SortButton.svelte";
  import Page from "../ui/Page.svelte";
  import ReadOn from "../ui/ReadOn.svelte";
  import SongList from "../ui/SongList.svelte";

  let { scope, top = "songs", lead }: { scope?: LibraryFilter; top?: string; lead?: Snippet } = $props();
  const choices = filterChoices(false, () => scope);
  let sort = $state.raw<CollectionOrder>();
  void choose();
  async function choose(name?: string) {
    sort = await collectionOrder("songs", name);
  }
  const { selected } = choices;
  const filtered = $derived(selected.favorites || !filterEmpty(selected.metaFilter));
  let find = $state("");
  /** What Find holds once the typing rests. */
  let words = $state("");
  $effect(() => {
    const typed = find.trim() ? find : "";
    if (scope || typed === words) return;
    const rested = setTimeout(() => (words = typed), 150);
    return () => clearTimeout(rested);
  });
  const asked = $derived(sort && { kind: "songs" as const, sort: sort.name, reversed: sort.reversed, favorites: selected.favorites, filter: { ...selected.metaFilter, find: words }, scope });
  // Read once the order is known, and again whenever it or the filter changes; not shown before.
  // The page's name for a check: it does not change while the page is shown.
  // svelte-ignore state_referenced_locally
  const page = paged(top, () => asked, async (list, from: number = 0) => {
    if (!list) return new Promise<never>(() => {});
    const p = await read({ ...list, offset: from });
    return { rows: p.songs ?? [], next: p.exhausted ? null : from + p.songs.length };
  });
  /** What is listed narrows with each letter, before the core's answer and where it has no index to ask. */
  const kept = found(() => page.rows ?? [], (s) => [s.title, s.artist, s.album], () => find);
  /** None listed are none there: the answer to these words is in, whole. */
  const none = $derived(page.answered && !page.more && (!!scope || words === (find.trim() ? find : "")));
</script>

<Page bind:find findLabel={W.findIn(W.songs)} section={scope ? undefined : "Songs"} inner={!!scope} {lead} sketch="Songs" ready={!!page.rows} error={page.error} again={page.again}>
  {#if sort}
    <div class="bar list-bar">
      <SortButton name={sort.name} way={sort.way} orders={sort.all} labels={W.songSorts} {choose} />
      {@render filterBar(choices, scope ? undefined : () => player.shuffleLibrary({ favorites: selected.favorites, filter: { ...selected.metaFilter, find } }))}
    </div>
  {/if}
  {#if kept.rows.length}<SongList songs={kept.rows} kind="Songs" />{:else if none && filtered}<Empty icon="filter-list" title={W.nothingMatchesFilter} {find} />{:else if none}<Empty icon="music-note" title={W.none.Songs} line={W.noneYet} {find} />{/if}
  <ReadOn list={page} />
  {#if choices.phase === "open"}<FilterDialog panel={choices} />{/if}
</Page>
