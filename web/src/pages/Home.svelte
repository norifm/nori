<script lang="ts" module>
  import { ask, askShowing, facts, readShowing } from "../rpc";
  import type { Album, Found, MixTile, Playlist, Song } from "../state/types";

  /** A plugin's shelf, in its words. */
  export type FeedShelf = Found & { title: string };
  /** One of Home's rows, or of the plugins' shelves. */
  type Place = ["row" | "feed", number];
  type HomeFeed = { shelves: FeedShelf[]; places: Place[] };
  /** The plugins' shelves in their places among the rows: `shown` has them as kept, then as they change. */
  export const homeFeed = (shown: (feed: HomeFeed) => void) => askShowing<HomeFeed>("home_feed_showing", [], shown);
  /** One of Home's rows as the core lays it out (`home_rows`): its albums, its playlists, or its songs. */
  export type HomeRow = { row: string; kind: "albums"; sort: string; size: number } | { row: string; kind: "playlists"; take: number } | { row: string; kind: "songs" };
</script>

<script lang="ts">
  import { keyAt } from "../state/keys";
  // Home: a local profile's folder to allow again, when this visit may not read it yet; the queue another
  // device left, offered to carry on here; then "For you", the mixes made from
  // what plays here and the favourites (as the desktop's and Android's Home: at once as last drawn, then
  // brought up to date); then the rows kept in their order (the core's, from the Home rows setting), each
  // a shelf of prints (of songs, rows in columns) whose title opens the whole row, the plugins' shelves in
  // their places among them (the core's `home_woven`). A row with nothing in it is not drawn.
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
  import { come, go, settle } from "../ui/motion";

  type Row = { row: string; albums: Album[]; playlists: Playlist[]; songs: Song[] };
  const page = reading("home", () => "home", async (_, shown: (part: Row[]) => void) => {
    const rows = JSON.parse(await ask<string>("home_rows")) as HomeRow[];
    const shelves: (Row | undefined)[] = rows.map(() => undefined);
    let whole = false;
    /** Each shelf as it comes, what is kept of it first. A shelf waits for those above it, or it would push
     * itself down as they come. */
    const came = (at: number, row: Partial<Row>) => {
      shelves[at] = { row: rows[at].row, albums: [], playlists: [], songs: [], ...row };
      const next = shelves.findIndex((s) => !s);
      if (!whole && next !== 0) shown(shelves.slice(0, next < 0 ? undefined : next) as Row[]);
    };
    await Promise.all(
      rows.map(async (r, at) => {
        type Part = { albums?: Album[]; playlists?: Playlist[]; songs?: Song[] } | null;
        // Playlists in the core's order for Home (`home_playlists`): the sealed first, then the last played.
        const part = (p: Part) => came(at, { albums: p?.albums ?? [], playlists: (p?.playlists ?? []).slice(0, r.kind === "playlists" ? r.take : 0), songs: p?.songs ?? [] });
        const read = r.kind === "albums"
          ? readShowing<Part>({ kind: "albums", sort: r.sort, size: r.size, offset: 0 }, part)
          : askShowing<Part>("home_row_page_showing", [r.row, 0], part);
        // One that can't be read leaves what is kept of it, or has nothing.
        await read.then(part, () => shelves[at] ?? part(null));
      }),
    );
    whole = true;
    const all = shelves as Row[];
    facts.albums = all.reduce((n, s) => n + s.albums.length, 0);
    return all;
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
  const places = $derived.by<Place[]>(() => {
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
      const tiles = JSON.parse(await ask<string>("mixes", warm, ...today())) as MixTile[];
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
        {#if s.songs.length}<SongShelf songs={s.songs} />{:else}<Cards albums={s.albums} playlists={s.playlists} row stationary />{/if}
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
    :global(.page-head) + :global(.reads) + .shelf > :global(.section-title) {
      padding-top: 6px;
    }
    :global(.offer) + .shelf > :global(.section-title) {
      padding-top: 14px;
    }
  }
</style>
