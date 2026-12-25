<script lang="ts">
  // What carries the seal: artists, albums, saved playlists and songs; read again once the marks move elsewhere.
  import { ui } from "../state/ui.svelte";
  import { readShowing } from "../rpc";
  import { found } from "../state/find.svelte";
  import { reading } from "../state/library.svelte";
  import type { Album, Artist, Playlist, Song } from "../state/types";
  import { W } from "../words";
  import Cards from "../ui/Cards.svelte";
  import Empty from "../ui/Empty.svelte";
  import Page from "../ui/Page.svelte";
  import SongList from "../ui/SongList.svelte";

  type Listed = { artists: Artist[]; albums: Album[]; playlists?: Playlist[]; songs: Song[] };
  const page = reading(
    "favorites",
    () => ({ kind: "starred" }),
    (asked, shown: (part: Listed) => void) => readShowing<Listed>(asked, shown),
  );
  const d = $derived(page.data);
  let find = $state("");
  const artists = found(() => d?.artists ?? [], (a) => [a.name], () => find);
  const albums = found(() => d?.albums ?? [], (a) => [a.name, a.artist], () => find);
  const playlists = found(() => d?.playlists ?? [], (p) => [p.name, p.owner ?? ""], () => find);
  const songs = found(() => d?.songs ?? [], (s) => [s.title, s.artist, s.album], () => find);
  const none = $derived(!artists.rows.length && !albums.rows.length && !playlists.rows.length && !songs.rows.length);
</script>

<Page libraryPage bind:find findLabel={W.findIn(W.favorites)} title={W.favorites} back={!ui.wide} sketch="Favorites" ready={!!d} error={page.error} again={page.again}>
  {#if d}
    {#if artists.rows.length}<h2 class="section">{W.artists}</h2><Cards artists={artists.rows} row />{/if}
    {#if albums.rows.length}<h2 class="section">{W.albums}</h2><Cards albums={albums.rows} />{/if}
    {#if playlists.rows.length}<h2 class="section">{W.playlists}</h2><Cards playlists={playlists.rows} />{/if}
    {#if songs.rows.length}<h2 class="section">{W.songs}</h2><SongList songs={songs.rows} />{/if}
    {#if none}<Empty icon="seal" title={W.none.Favourites} line={W.noneLine.Favourites} {find} />{/if}
  {/if}
</Page>
