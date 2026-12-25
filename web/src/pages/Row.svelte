<script lang="ts">
  // One of Home's rows in full, as the core pages it (`home_row_page`): first what its shelf shows, in its
  // order, then a page after another once that is in (albums, or songs as a list); or its playlists, whole. A
  // plugin's shelf (`feed-<place>`), whole.
  import { untrack } from "svelte";
  import { askShowing } from "../rpc";
  import { reading } from "../state/library.svelte";
  import { itemKey, route } from "../state/route.svelte";
  import type { Album, Artist, Playlist, Song } from "../state/types";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Cards from "../ui/Cards.svelte";
  import Empty from "../ui/Empty.svelte";
  import Page from "../ui/Page.svelte";
  import { homeFeed } from "./Home.svelte";
  import SongList from "../ui/SongList.svelte";

  type RowPage = { albums?: Album[]; playlists?: Playlist[]; songs?: Song[]; artists?: Artist[]; title?: string; more?: boolean } | null;
  const name = $derived(route.arg);
  const page = (offset: number, shown: (part: RowPage) => void = () => {}) => askShowing<RowPage>("home_row_page_showing", [route.arg, offset], shown);
  /** The plugins' shelf at `place` on Home. */
  const shelf = async (place: number, shown: (part: RowPage) => void): Promise<RowPage> => {
    const at = (f: Awaited<ReturnType<typeof homeFeed>>) => f.shelves[place] ?? null;
    return at(await homeFeed((f) => at(f) && shown(at(f))));
  };
  const first = reading("row", () => name, (of, shown: (part: RowPage) => void) => (of.startsWith("feed-") ? shelf(Number(of.slice(5)), shown) : page(0, shown)));
  /** The pages after the first. */
  let rest = $state.raw<Album[]>([]);
  let restSongs = $state.raw<Song[]>([]);
  /** The row `rest` is of. */
  let restOf = "";
  $effect(() => {
    const p = first.data;
    // Read again for a heart or an edit, those after the first stay listed until as many came anew: a list cut
    // short would lose the place in it.
    const before = restOf === name && p?.more ? untrack(() => Math.max(rest.length, restSongs.length)) : 0;
    restOf = name;
    let [readAlbums, readSongs]: [Album[], Song[]] = [[], []];
    if (!before) [rest, restSongs] = [readAlbums, readSongs];
    let gone = false;
    void (async () => {
      let offset = p?.albums?.length ?? p?.songs?.length ?? 0;
      const seen = new Set([...(p?.albums ?? []), ...(p?.songs ?? [])].map((i) => itemKey(i.id, i)));
      // A page that fails is said and ends the reading here; the row shown again reads it again.
      for (let more = p?.more; more && !gone; ) {
        const next = await page(offset).catch((e) => {
          if (!gone) ui.say(W.pageFailed(e));
          return null;
        });
        if (gone || !next) return;
        // A page of none but those seen: the server ignores the offset, and would send it without end.
        const items = next.songs ?? next.albums ?? [];
        if (items.length && items.every((i) => seen.has(itemKey(i.id, i)))) return;
        items.forEach((i) => seen.add(itemKey(i.id, i)));
        if (next.songs) readSongs = [...readSongs, ...next.songs];
        else if (next.albums) readAlbums = [...readAlbums, ...next.albums];
        else return;
        offset += items.length;
        more = next.more;
        if (Math.max(readAlbums.length, readSongs.length) >= before || !more) [rest, restSongs] = [readAlbums, readSongs];
      }
    })();
    return () => {
      gone = true;
    };
  });
  const albums = $derived([...(first.data?.albums ?? []), ...rest]);
  const songs = $derived([...(first.data?.songs ?? []), ...restSongs]);
</script>

<Page libraryPage title={first.data?.title ?? W.homeRows[name] ?? ""} back sketch="Albums" ready={!!first.data || first.data === null} error={first.error} again={first.again}>
  {#if first.data?.title}
    {#if songs.length}<SongList {songs} />{/if}
    {#if albums.length || first.data.artists?.length || first.data.playlists?.length}<Cards {albums} artists={first.data.artists} playlists={first.data.playlists} />{/if}
  {:else if first.data?.playlists}<Cards playlists={first.data.playlists} />
  {:else if songs.length}<SongList {songs} />
  {:else if albums.length}<Cards {albums} />
  {:else if first.data !== undefined}<Empty icon="compact-disc" title={W.none.Albums} line={W.noneYet} />{/if}
</Page>
