<script lang="ts">
  import { keyAt } from "../state/keys";
  // Every album in the order `sort` (the server's name for it), or with `favorites` the starred ones, read a
  // page after another once the first is in: a grid of cards or, in the Artist order (`artistRows`), a shelf
  // per artist under their name and how many, the name a way to the artist. `filter` keeps those whose
  // name or artist has it (the core's `filter_rows`). `head` goes above (a page's places and orders). `scope`:
  // the genre or the decade a page locks the grid to.
  import type { Snippet } from "svelte";
  import { untrack } from "svelte";
  import * as rpc from "../rpc";
  import { ask, askShowing } from "../rpc";
  import { found } from "../state/find.svelte";
  import { reading } from "../state/library.svelte";
  import { itemHref, itemKey } from "../state/route.svelte";
  import type { Album, LibraryFilter } from "../state/types";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Cards from "./Cards.svelte";
  import Empty from "./Empty.svelte";
  import { filterEmpty } from "./FilterDialog.svelte";
  import Icon from "./Icon.svelte";
  import { Near } from "./near.svelte";
  import Reads from "./Reads.svelte";

  let { sort, reversed = false, favorites = false, filter = "", metaFilter = {}, scope, top, head, onlisted }: { sort: string; reversed?: boolean; favorites?: boolean; filter?: string; metaFilter?: LibraryFilter; scope?: LibraryFilter; top: string; head?: Snippet; onlisted?: () => void } = $props();
  /** This grid's pages, as the core reads them (`album_page`): `first` from the top again; null when none is to be read. */
  const list = ++grids;
  const metaJson = $derived(filterEmpty(metaFilter) ? "" : JSON.stringify(metaFilter));
  type GridPage = { albums?: Album[]; more?: boolean } | null;
  const page = (first: boolean, shown: (part: GridPage) => void = () => {}) =>
    askShowing<GridPage>("album_page_showing", [list, sort, favorites, first, metaJson || undefined, reversed, scope && JSON.stringify(scope)], shown);
  // The page's name for a check: it does not change while the grid is shown.
  // svelte-ignore state_referenced_locally
  const first = reading(top, () => top, (_, shown: (part: GridPage) => void) => page(true, shown));
  $effect(() => {
    if (first.data) onlisted?.();
  });
  // As a page's own failure: tried again once the browser is back online.
  $effect(() => {
    if (!first.error) return;
    addEventListener("online", first.again);
    return () => removeEventListener("online", first.again);
  });
  /** The pages after the first, and the question they answer. */
  let rest = $state.raw<Album[]>([]);
  const question = $derived(JSON.stringify([sort, reversed, favorites, metaJson, scope]));
  let restOf = "";
  /** The worker the grid was last read anew for. */
  let of = rpc.workers;
  $effect(() => {
    const p = first.data;
    // Read again for a heart or an edit, those after the first stay listed until as many came anew: a list cut
    // short would lose the place in it. Another order or filter starts over.
    const same = restOf === untrack(() => question);
    restOf = untrack(() => question);
    const before = same ? untrack(() => rest.length) : 0;
    let read: Album[] = [];
    if (!same || !p?.more) rest = read;
    let gone = false;
    void (async () => {
      // An album the server moved between two pages comes once.
      const seen = new Set(p?.albums?.map((a) => itemKey(a.id, a)));
      // A page that fails is said and ends the reading here; the grid shown again reads it again.
      for (let more = p?.more; more && !gone; ) {
        let part: GridPage = null;
        const next = await page(false, (p) => (part = p)).catch((e) => {
          if (!gone) ui.say(W.pageFailed(e));
          return undefined;
        });
        if (gone) return;
        // Another worker took over between two pages, which knows nothing of the place in the list: read from
        // the top again, those listed staying.
        if (next === null && of !== rpc.workers) {
          of = rpc.workers;
          return first.again();
        }
        // What came of a page that failed is listed: a source is away, and the others hold no more.
        const came: GridPage = next ?? part;
        if (!came) return;
        const fresh = (came.albums ?? []).filter((a) => !seen.has(itemKey(a.id, a)) && !!seen.add(itemKey(a.id, a)));
        // A page of none but those seen: the server ignores the offset, and would send it without end.
        if (came.albums?.length && !fresh.length) return;
        read = [...read, ...fresh];
        more = next?.more;
        // One that failed is not the list's end: those after it stay.
        if (read.length >= before || (next && !more)) rest = read;
      }
    })();
    return () => {
      gone = true;
    };
  });
  const read = $derived([...(first.data?.albums ?? []), ...rest]);
  /** Those the filter keeps. */
  const kept = found(() => read, (a) => [a.name, a.artist], () => filter);
  const albums = $derived(kept.rows);
  /** In the Artist order: where each artist's shelf starts in `of` (the core's `artist_rows`). */
  let grouped = $state.raw<{ of: Album[]; starts: number[] }>({ of: [], starts: [] });
  $effect(() => {
    const all = albums;
    if (sort !== "artistRows" || !all.length) return void (grouped = { of: all, starts: [] });
    let gone = false;
    void ask<string>("artist_rows", JSON.stringify(all.map((a) => ({ id: a.id, artist: a.artist, artistId: a.artistId })))).then((s) => !gone && (grouped = { of: all, starts: JSON.parse(s) }));
    return () => {
      gone = true;
    };
  });
  // The starts cut only the albums they were found in: a newer list waits for its own.
  const shelves = $derived.by(() => {
    const { of, starts } = grouped;
    return starts.map((s, i) => of.slice(s, starts[i + 1] ?? of.length));
  });
  const near = new Near(() => shelves.length, ".artist");
</script>

<script lang="ts" module>
  /** Grids made so far, each its own list of pages in the core. */
  let grids = 0;
</script>

{@render head?.()}
<Reads ready={first.data !== undefined || !!first.error} reading="Albums" />
{#if first.error}<p class="empty">{W.pageFailed(first.error)}<br /><button class="pill again" onclick={first.again}>{W.tryAgain}</button></p>
{:else if first.data && !albums.length && (favorites || !filterEmpty(metaFilter))}<Empty icon="filter-list" title={W.nothingMatchesFilter} find={filter} />
{:else if first.data && !albums.length}<Empty icon="compact-disc" title={W.none.Albums} line={W.noneYet} find={filter} />
{:else if sort === "artistRows"}
  <div use:near.watch>
  {#each near.pieces as p (p.gap ? `gap:${p.nth}` : keyAt(shelves, p.at, (row) => itemKey(row[0].id, row[0])))}
    {#if p.gap}<div class="gap" style:height={near.tall(p)}></div>{:else}
    {@const row = shelves[p.at]}
    <section class="artist" data-piece={p.at}>
      {#if row[0].artistId}
        <a class="name" href={itemHref("artist", row[0].artistId, row[0])}><span class="clip">{row[0].artist}</span><span class="count">{W.albumCount(row.length)}</span><Icon name="nav-arrow-right" /></a>
      {:else}
        <span class="name"><span class="clip">{row[0].artist}</span><span class="count">{W.albumCount(row.length)}</span></span>
      {/if}
      <Cards albums={row} row sub={(a) => (a.year ? String(a.year) : "")} />
    </section>
    {/if}
  {/each}
  </div>
{:else}
  <Cards {albums} />
{/if}

<style>
  .again {
    margin-top: 16px;
  }
  .artist {
    margin-bottom: 22px;
  }
  .name {
    display: flex;
    align-items: center;
    padding-bottom: 12px;
    font-size: 17px;
    line-height: 22px;
    font-weight: 600;
  }
  .count {
    flex: 1;
    padding-left: 8px;
    font-size: 12.5px;
    font-weight: 400;
    color: var(--ink2);
    white-space: nowrap;
  }
  .name :global(.icon) {
    width: 20px;
    height: 20px;
    color: var(--ink2);
  }
</style>
