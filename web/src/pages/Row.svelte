<script lang="ts">
  // One of Home's rows in full, as the core pages it (`home_row_page`): first what its shelf shows, in its
  // order, then a page after another once that is in (albums, or songs as a list); or its playlists, whole.
  import { ask } from "../rpc";
  import { reading } from "../state/library.svelte";
  import { route } from "../state/route.svelte";
  import type { Album, Playlist, Song } from "../state/types";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Cards from "../ui/Cards.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import SongList from "../ui/SongList.svelte";

  type RowPage = { albums?: Album[]; playlists?: Playlist[]; songs?: Song[]; more: boolean } | null;
  const name = $derived(route.arg);
  const page = (offset: number) => ask<string>("home_row_page", route.arg, offset).then((p) => JSON.parse(p) as RowPage);
  const first = reading("row", () => name, () => page(0));
  /** The pages after the first. */
  let rest = $state.raw<Album[]>([]);
  let restSongs = $state.raw<Song[]>([]);
  $effect(() => {
    const p = first.data;
    rest = [];
    restSongs = [];
    let gone = false;
    void (async () => {
      let offset = p?.albums?.length ?? p?.songs?.length ?? 0;
      // A page that fails is said and ends the reading here; the row shown again reads it again.
      for (let more = p?.more; more && !gone; ) {
        const next = await page(offset).catch((e) => {
          if (!gone) ui.say(W.pageFailed(e));
          return null;
        });
        if (gone || !next) return;
        if (next.songs) restSongs = [...restSongs, ...next.songs];
        else if (next.albums) rest = [...rest, ...next.albums];
        else return;
        offset += next.songs?.length ?? next.albums?.length ?? 0;
        more = next.more;
      }
    })();
    return () => {
      gone = true;
    };
  });
  const albums = $derived([...(first.data?.albums ?? []), ...rest]);
  const songs = $derived([...(first.data?.songs ?? []), ...restSongs]);
</script>

<Page title={W.homeRows[name] ?? name} back sketch="Albums" ready={!!first.data || first.data === null} error={first.error}>
  {#if first.data?.playlists}<Cards playlists={first.data.playlists} profile={first.profile} />
  {:else if songs.length}<SongList {songs} />
  {:else if albums.length}<Cards {albums} />
  {:else if first.data !== undefined}<p class="empty"><Icon name="compact-disc" />{W.noAlbums}</p>{/if}
</Page>

<style>
  .empty {
    display: flex;
    align-items: center;
    gap: 8px;
    color: var(--ink2);
  }
</style>
