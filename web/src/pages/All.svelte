<script lang="ts">
  // The Library's All page, as Android's: a shelf for each section the profile offers, in the core's order
  // (`library_overview`), each the head of that section in the page's one order. A shelf's title opens its
  // section, which keeps its own order. Random is shuffled once per opening of the page: a heart or a
  // refresh leaves it in place.
  import { read } from "../rpc";
  import { keyAt } from "../state/keys";
  import { collections } from "../state/library.svelte";
  import { href } from "../state/route.svelte";
  import type { Album, Artist, Decade, Genre, Playlist, Song } from "../state/types";
  import { W } from "../words";
  import Cards from "../ui/Cards.svelte";
  import CollectionOrder from "../ui/CollectionOrder.svelte";
  import GenreTile from "../ui/GenreTile.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import SectionTitle from "../ui/SectionTitle.svelte";
  import Shelf from "../ui/Shelf.svelte";
  import SongShelf from "../ui/SongShelf.svelte";
  import { sectionPage } from "../ui/TopPill.svelte";
  import { come, go, settle } from "../ui/motion";

  /** A shelf as crates/web's `library_page` sends it: the `LibrarySection` its title opens, and its items. */
  type LibraryShelf = { section: string } & (
    | { kind: "playlists"; items: Playlist[] }
    | { kind: "albums"; items: Album[] }
    | { kind: "artists"; items: Artist[] }
    | { kind: "songs"; items: Song[] }
    | { kind: "genres"; items: Genre[] }
    | { kind: "decades"; items: Decade[] }
  );

  /** This opening's shuffle, for Random. */
  const seed = crypto.getRandomValues(new Uint32Array(1))[0];
  const page = collections("all", "library", (by) => read<LibraryShelf[]>({ kind: "library", sort: by.name, reversed: by.reversed, seed }));
</script>

<Page section="All" sketch="Home" ready={!!page.data} error={page.error}>
  <CollectionOrder {page} labels={W.librarySorts} />
  {#if page.data && !page.data.length}
    <p class="empty"><Icon name="album-list" />{W.empty}</p>
  {:else}
    {#each page.data ?? [] as s (s.section)}
      <section class="shelf" data-section={s.section}>
        <SectionTitle title={W.librarySections[s.section] ?? s.section} href={sectionPage[s.section]?.[0]} />
        {#if s.kind === "songs"}
          <SongShelf songs={s.items} />
        {:else if s.kind === "genres"}
          <div class="genres">
            <Shelf count={s.items.length} least={220}>
              {#each s.items as g, ki (keyAt(s.items, ki, (g) => g.name))}<div class="cell" animate:settle in:come out:go><GenreTile genre={g} /></div>{/each}
            </Shelf>
          </div>
        {:else if s.kind === "decades"}
          <div class="chips decades">
            {#each s.items as d (d.start)}<a class="chip on" href={href("decade", String(d.start))}>{W.decade(d.start)}</a>{/each}
          </div>
        {:else}
          <Cards albums={s.kind === "albums" ? s.items : []} artists={s.kind === "artists" ? s.items : []} playlists={s.kind === "playlists" ? s.items : []} row />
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
  /* On a phone a genre runs as wide as Search's narrowest, the next one showing at the window's edge. */
  .genres :global(.shelf-cards:not(.whole) .row) {
    grid-auto-columns: 220px;
  }
  /* Over the gutters, level with the middle of a tile. */
  .genres :global(.arrow) {
    top: calc(var(--genre-tile) / 2 - 17px);
  }
  .decades {
    padding-top: 0;
  }
</style>
