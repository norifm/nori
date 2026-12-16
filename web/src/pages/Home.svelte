<script lang="ts" module>
  /** One of Home's rows as the core lays it out (`home_rows`): its albums, its playlists, or its songs. */
  export type HomeRow = { row: string; kind: "albums"; sort: string; size: number } | { row: string; kind: "playlists"; take: number } | { row: string; kind: "pinned" } | { row: string; kind: "songs" };
</script>

<script lang="ts">
  import { keyAt } from "../state/keys";
  // Home: a local profile's folder to allow again, when this visit may not read it yet; the queue another
  // device left, offered to carry on here; then "For you", the mixes made from
  // what plays here and the favourites (as the desktop's and Android's Home: at once as last drawn, then
  // brought up to date); then the rows kept in their order (the core's, from the Home rows setting), each
  // a shelf of prints (of songs, rows in columns) whose title opens the whole row. A row with nothing in it
  // is not drawn.
  import { ask, facts, read } from "../rpc";
  import { folder } from "../state/folder.svelte";
  import { library, reading } from "../state/library.svelte";
  import { looks, today } from "../state/theme.svelte";
  import { href, route } from "../state/route.svelte";
  import type { Album, MixTile, Playlist, Song } from "../state/types";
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
  const page = reading("home", () => "home", async () => {
    const rows = JSON.parse(await ask<string>("home_rows")) as HomeRow[];
    const shelves = await Promise.all(
      rows.map(async (r): Promise<Row> => {
        if (r.kind === "pinned") {
          const p = await read<{ pinned?: Playlist[] }>({ kind: "playlists" }).catch(() => ({ pinned: [] }));
          return { row: r.row, albums: [], playlists: p.pinned ?? [], songs: [] };
        }
        if (r.kind === "playlists") {
          const p = await read<{ playlists?: Playlist[] }>({ kind: "playlists" }).catch(() => ({ playlists: [] }));
          return { row: r.row, albums: [], playlists: (p.playlists ?? []).slice(0, r.take), songs: [] };
        }
        if (r.kind === "songs") {
          const p = await ask<string>("home_row_page", r.row, 0).then((x) => JSON.parse(x) as { songs?: Song[] } | null, () => null);
          return { row: r.row, albums: [], playlists: [], songs: p?.songs ?? [] };
        }
        const a = await read<{ albums?: Album[] }>({ kind: "albums", sort: r.sort, size: r.size, offset: 0 }).catch(() => ({ albums: [] }));
        return { row: r.row, albums: a.albums ?? [], playlists: [], songs: [] };
      }),
    );
    facts.albums = shelves.reduce((n, s) => n + s.albums.length, 0);
    return shelves;
  });

  let mixes = $state.raw<MixTile[]>([]);
  $effect(() => {
    void route.visit;
    void library.rev;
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

<Page title={W.listenNow} sketch="Home" ready={!!page.data} error={page.error}>
  {#snippet head()}{#key route.visit}<Continue />{/key}{/snippet}
  {#if folder.waits}
    <div class="group again"><button class="group-row" id="folder-again" onclick={() => void folder.allow()}><Icon name="folder" /><span class="words"><span>{W.folderAgain(folder.name)}</span></span><Icon name="nav-arrow-right" /></button></div>
  {/if}
  {#if mixes.length}
    <section class="shelf" data-row="ForYou">
      <SectionTitle title={W.forYou} />
      <Shelf count={mixes.length} least={176}>
        {#each mixes as m, ki (keyAt(mixes, ki, (m) => m.id))}<div class="cell" animate:settle in:come out:go><MixCard mix={m} /></div>{/each}
      </Shelf>
    </section>
  {/if}
  {#each page.data ?? [] as s (s.row)}
    {#if s.albums.length || s.playlists.length || s.songs.length}
      <section class="shelf" data-row={s.row}>
        <SectionTitle title={W.homeRows[s.row] ?? s.row} href={href("row", s.row)} />
        {#if s.songs.length}<SongShelf songs={s.songs} />{:else}<Cards albums={s.albums} playlists={s.playlists} row />{/if}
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
  /* First row sits closer under the page title so the heading stays anchored to its shelf. */
  :global(.page-head) + :global(.reads) + .shelf > :global(.section-title) {
    padding-top: 12px;
  }
  /* The desktop's Home: the first row 22 px under the title (36 under the card to carry on). */
  @media (min-width: 720px) {
    :global(.page-head) + :global(.reads) + .shelf > :global(.section-title) {
      padding-top: 6px;
    }
    :global(#continue) + .shelf > :global(.section-title) {
      padding-top: 36px;
    }
  }
</style>
