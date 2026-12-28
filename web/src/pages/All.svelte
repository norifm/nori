<script lang="ts">
  // The Library's All page, as Android's: a shelf for each section the profile offers, in the core's order
  // (`library_overview`), with decades always newest first. A shelf's title opens its
  // section, which keeps its own order; Find keeps what is typed in each of them. Random is shuffled once per opening of the page: a heart or a
  // refresh leaves it in place. Genres are tiles as in Search, in two rows that scroll
  // sideways together as Home's songs; an item with no picture of its own shows the core's mosaic.
  import { filterIndex } from "../state/find.svelte";
  import { readShowing } from "../rpc";
  import { keyAt } from "../state/keys";
  import { collections } from "../state/library.svelte";
  import type { Album, Artist, Decade, Genre, Playlist, Song } from "../state/types";
  import { W } from "../words";
  import Cards from "../ui/Cards.svelte";
  import CollectionOrder from "../ui/CollectionOrder.svelte";
  import DecadeTimeline from "../ui/DecadeTimeline.svelte";
  import Empty from "../ui/Empty.svelte";
  import GenreTile from "../ui/GenreTile.svelte";
  import Page from "../ui/Page.svelte";
  import SectionTitle from "../ui/SectionTitle.svelte";
  import Shelf from "../ui/Shelf.svelte";
  import SongShelf from "../ui/SongShelf.svelte";
  import { sectionPage } from "../ui/TopPill.svelte";
  import { come, go, settle } from "../ui/motion";

  /** A shelf as crates/web's `library_page` sends it: the `LibrarySection` its title opens, its items, and
   * each item's mosaic in their order (empty where its own picture stands). */
  type LibraryShelf = { section: string; covers: string[][] } & (
    | { kind: "playlists"; items: Playlist[] }
    | { kind: "albums"; items: Album[] }
    | { kind: "artists"; items: Artist[] }
    | { kind: "songs"; items: Song[] }
    | { kind: "genres"; items: Genre[] }
    | { kind: "decades"; items: Decade[] }
  );

  /** This opening's shuffle, for Random. */
  const seed = crypto.getRandomValues(new Uint32Array(1))[0];
  /** Rows a shelf of tiles has. */
  const ROWS = 2;
  const page = collections<LibraryShelf>("all", "library", (by, shown) => readShowing<LibraryShelf[]>({ kind: "library", sort: by.name, reversed: by.reversed, seed }, shown));

  let find = $state("");
  /** What Find looks at in each of a shelf's items. */
  function words(s: LibraryShelf): string[][] {
    switch (s.kind) {
      case "songs": return s.items.map((x) => [x.title, x.artist, x.album]);
      case "albums": return s.items.map((x) => [x.name, x.artist]);
      case "decades": return s.items.map((x) => [W.decade(x.start)]);
      default: return s.items.map((x) => [x.name]);
    }
  }
  /** The shelves with what Find keeps of each (the core's `filter_rows`), those left with nothing gone. */
  let kept = $state.raw<LibraryShelf[]>([]);
  const filtering = $derived(!!find.trim());
  $effect(() => {
    const all = page.data ?? [];
    if (!filtering) return void (kept = all);
    const searches = all.map((s) => filterIndex(words(s)));
    $effect(() => {
      const query = find;
      let gone = false;
      void Promise.all(all.map(async (s, at) => {
        const rows = await searches[at](query);
        return { ...s, items: rows.map((i) => s.items[i]), covers: rows.map((i) => s.covers[i]) } as LibraryShelf;
      })).then((v) => !gone && (kept = v.filter((s) => s.items.length)));
      return () => { gone = true; };
    });
  });
</script>

<Page bind:find section="All" sketch="Home" ready={!!page.data} error={page.error} again={page.again}>
  <CollectionOrder {page} labels={W.librarySorts} />
  {#if page.data && !kept.length}
    <Empty icon="album-list" title={W.none.All} line={W.noneYet} find={page.data.length ? find : ""} />
  {:else}
    {#each kept as s (s.section)}
      <section class="shelf" data-section={s.section}>
        <SectionTitle title={W.librarySections[s.section] ?? s.section} href={sectionPage[s.section]?.[0]} />
        {#if s.kind === "songs"}
          <SongShelf songs={s.items} />
        {:else if s.kind === "decades"}
          <DecadeTimeline decades={s.items} />
        {:else if s.kind === "genres"}
          {@const rows = Math.min(ROWS, s.items.length)}
          <div class="tiles" style:--rows={rows}>
            <Shelf count={Math.ceil(s.items.length / rows)} least={220}>
              {#each s.items as g, ki (keyAt(s.items, ki, (g) => g.name))}<div class="cell" animate:settle in:come out:go><GenreTile genre={g} mosaic={s.covers[ki]} /></div>{/each}
            </Shelf>
          </div>
        {:else}
          <Cards albums={s.kind === "albums" ? s.items : []} artists={s.kind === "artists" ? s.items : []} playlists={s.kind === "playlists" ? s.items : []} mosaics={s.kind === "playlists" ? s.covers : []} row />
        {/if}
      </section>
    {/each}
  {/if}
</Page>

<style>
  .cell {
    display: grid;
    min-width: 0;
  }
  /* The first shelf's title sits under the order as Home's first row under its title. */
  :global(.bar) + .shelf > :global(.section-title) {
    padding-top: 0;
  }
  @media (min-width: 720px) {
    :global(.bar) + .shelf > :global(.section-title) {
      padding-top: 24px;
    }
  }
  /* Tiles fill the shelf's rows a column at a time, as far apart down as Search's grid. */
  .tiles :global(.row) {
    grid-template-rows: repeat(var(--rows), var(--genre-tile));
    row-gap: 12px;
  }
  /* On a phone a tile runs as wide as Search's narrowest, the next column showing at the window's edge. */
  .tiles :global(.shelf-cards:not(.whole) .row) {
    grid-auto-columns: 220px;
  }
  /* Over the gutters, level with the middle of the rows. */
  .tiles :global(.arrow) {
    top: calc((var(--rows) * var(--genre-tile) + (var(--rows) - 1) * 12px) / 2 - 17px);
  }
</style>
