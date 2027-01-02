<script lang="ts">
  import { unpack } from "../records";
  import { ask, facts, homeFeed, paged, type HomeFeed } from "../rpc";
  import type { Album, MixTile, Playlist, Song } from "../state/types";
  import { keyAt } from "../state/keys";
  // Home: a local profile's folder to allow again, when this visit may not read it yet; the queue another
  // device left, offered to carry on here; then "For you", the mixes made from
  // what plays here and the favourites (as the desktop's and Android's Home: at once as last drawn, then
  // brought up to date); then the rows kept in their order (the core's, from the Home rows setting), each
  // a shelf of prints (of songs, rows in columns; `Tiles`, the core's `home_shapes`: two rows of small tiles)
  // whose title opens the whole row, the plugins' shelves in their places among them (the core's
  // `home_woven`). A row with nothing in it is not drawn.
  import { folder } from "../state/folder.svelte";
  import { bound, library, reading } from "../state/library.svelte";
  import { slots } from "../state/slots.svelte";
  import { looks, today } from "../state/theme.svelte";
  import { href, route } from "../state/route.svelte";
  import { W } from "../words";
  import Cards from "../ui/Cards.svelte";
  import Continue from "../ui/Continue.svelte";
  import Icon from "../ui/Icon.svelte";
  import MixCard from "../ui/MixCard.svelte";
  import Page from "../ui/Page.svelte";
  import SectionTitle from "../ui/SectionTitle.svelte";
  import Shelf from "../ui/Shelf.svelte";
  import SongShelf from "../ui/SongShelf.svelte";
  import TileShelf from "../ui/TileShelf.svelte";
  import { come, go, settle } from "../ui/motion";

  type Row = { row: string; shape: string; albums: Album[]; playlists: Playlist[]; songs: Song[] };
  const page = reading("home", () => "home", async (_, shown: (part: Row[]) => void) => {
    const rows = unpack<[string, string][]>(await ask("home_rows"));
    const shelves: Row[] = [];
    // A shelf waits for all those above it, including any that failed without showing a cached page.
    let ready = 0;
    await Promise.all(rows.map(async ([row, shape], at) => {
      const came = (part: Partial<Row>) => {
        shelves[at] = { row, shape, albums: [], playlists: [], songs: [], ...part };
        while (shelves[ready]) ready++;
        if (at < ready) shown(shelves.slice(0, ready));
      };
      await paged("home_row_page_showing", [row, undefined], came).catch(() => null);
      if (!shelves[at]) came({});
    }));
    facts.albums = shelves.reduce((n, s) => n + s.albums.length, 0);
    return shelves;
  });

  /** The plugins' shelves, and the order they and the rows show in. */
  let fed = $state.raw<{ opened: number; feed: HomeFeed }>();
  $effect(() => {
    void route.visit;
    void library.rev;
    const opened = library.opened;
    if (!slots.rev) return;
    let gone = false;
    const came = (feed: HomeFeed) => {
      if (!gone) fed = { opened, feed };
    };
    // One that can't be read leaves what shows.
    bound(() => homeFeed(came)).then((got) => got && came(got.value), () => {});
    return () => {
      gone = true;
    };
  });
  const feed = $derived(fed?.opened === library.opened ? fed.feed : undefined);
  /** What shows: as the rows, a shelf waits for those above it. */
  const places = $derived.by<HomeFeed["places"]>(() => {
    const rows = page.data ?? [];
    if (!feed) return rows.map((_, at) => ["row", at]);
    const next = feed.places.findIndex(([of, at]) => of === "row" && at >= rows.length);
    return next < 0 ? feed.places : feed.places.slice(0, next);
  });

  let mixes = $state.raw<MixTile[]>([]);
  $effect(() => {
    void route.visit;
    void library.rev;
    void looks.day;
    void looks.rev;
    let gone = false;
    const read = async (warm: boolean) => {
      const tiles = unpack<MixTile[]>(await ask("mixes", warm, ...today()));
      if (!gone) mixes = tiles;
    };
    void read(false).then(() => (gone ? undefined : read(true)));
    return () => {
      gone = true;
    };
  });
</script>

<Page libraryPage title={W.listenNow} sketch="Home" ready={!!page.data} error={page.error} again={page.again}>
  {#if folder.waits}
    <div class="group again"><button class="group-row" id="folder-again" onclick={() => void folder.allow()}><Icon name="folder" /><span class="words"><span>{W.folderAgain(folder.name)}</span></span><Icon name="nav-arrow-right" /></button></div>
  {/if}
  {#key route.visit}<Continue />{/key}
  {#if mixes.length}
    <section class="shelf" data-row="ForYou">
      <SectionTitle title={W.forYou} />
      <Shelf count={mixes.length}>
        {#each mixes as m, ki (keyAt(mixes, ki, (m) => m.id))}<div class="cell" animate:settle in:come out:go><MixCard mix={m} /></div>{/each}
      </Shelf>
    </section>
  {/if}
  {#each places as [of, at] (`${of} ${at}`)}
    {@const s = of === "row" ? page.data?.[at] : undefined}
    {@const f = of === "feed" ? feed?.shelves[at] : undefined}
    {#if s && (s.albums.length || s.playlists.length || s.songs.length)}
      <section class="shelf" data-row={s.row}>
        <SectionTitle title={W.homeRows[s.row] ?? s.row} href={href("row", s.row)} />
        {#if s.songs.length}<SongShelf songs={s.songs} />{:else if s.shape === "Tiles" && s.albums.length}<TileShelf albums={s.albums} />{:else}<Cards albums={s.albums} playlists={s.playlists} row stationary />{/if}
      </section>
    {:else if f}
      <section class="shelf" data-feed={at}>
        <SectionTitle title={f.title} href={href("row", `feed-${at}`)} />
        {#if f.songs.length}<SongShelf songs={f.songs} />{/if}
        {#if f.albums.length || f.artists.length || f.playlists.length}<Cards albums={f.albums} artists={f.artists} playlists={f.playlists} row stationary />{/if}
      </section>
    {/if}
  {/each}
</Page>

<style>
  .again {
    margin-bottom: 24px;
  }
  .cell {
    display: grid;
    min-width: 0;
  }
  /* First row sits closer under the page title, or the card to carry on, so the heading stays anchored to its shelf. */
  :global(.page-head) + :global(.reads) + .shelf > :global(.section-title),
  :global(.offer) + .shelf > :global(.section-title) {
    padding-top: 12px;
  }
  /* The desktop's Home: the first row 22 px under the title, or 40 under the card to carry on. */
  @media (min-width: 720px) {
    :global(.page-head) + :global(.reads) + .shelf > :global(.section-title),
    :global(.offer) + .shelf > :global(.section-title) {
      padding-top: 6px;
    }
  }
</style>
