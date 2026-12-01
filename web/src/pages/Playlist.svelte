<script lang="ts">
  // A playlist: its head ("8 songs · 36:28", what the core offers for its songs, its menu: rename, delete),
  // and its songs, each movable and removable; the menu and the edits only where the account may change
  // it (the core's `playlist_editable`). Deleting asks first. Its head shows at once from what the card that
  // opened it knew (`known`).
  import { ask, read } from "../rpc";
  import { known } from "../state/known";
  import { reading } from "../state/library.svelte";
  import { changePlaylist, deletePlaylist, itemMark } from "../state/menus";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { go } from "../state/route.svelte";
  import { ui, type Item } from "../state/ui.svelte";
  import type { Playlist, PlaylistAt, Song } from "../state/types";
  import { W } from "../words";
  import Hero from "../ui/Hero.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import Reads from "../ui/Reads.svelte";
  import Seal from "../ui/Seal.svelte";
  import PageTools from "../ui/PageTools.svelte";
  import SongList from "../ui/SongList.svelte";

  let { id, source, mixed = false }: { id: string; source?: string; mixed?: boolean } = $props();
  const page = reading("playlist", async () => {
    const d = await read<{ playlist: Playlist; songs: Song[]; seconds: number }>({ kind: "playlist", id, source, mixed });
    return { ...d, tools: JSON.parse(await ask<string>("page_actions", "Playlist", d.songs.length)) as string[] };
  });
  // The answer while it is this page's: the page stays mounted when another playlist opens over it.
  const data = $derived(page.data?.playlist.id === id ? page.data : undefined);
  // Until the playlist is read, what the card that opened it knew.
  const pl = $derived(data?.playlist ?? known("playlist", id));
  const songs = $derived(data?.songs ?? []);
  // A long list's filter (offered by the core's `filter_offered`), narrowing it by the core's `filter_rows`.
  let filter = $state("");
  let offered = $state(false);
  /** The rows the filter keeps, as places in `of`. */
  let kept = $state.raw<{ of: Song[]; rows: number[] } | undefined>(undefined);
  // Places in the songs they were found in only: a newer list (a song removed) waits for its own.
  const rows = $derived(kept?.of === songs ? kept.rows : undefined);
  $effect(() => {
    void ask<boolean>("filter_offered", songs.length, filter.trim() !== "").then((o) => (offered = o));
  });
  $effect(() => {
    const all = songs;
    const f = filter;
    if (!f.trim()) return void (kept = undefined);
    let gone = false;
    void ask<string>("filter_rows", JSON.stringify(all.map((s) => [s.title, s.artist])), f).then((r) => !gone && (kept = { of: all, rows: JSON.parse(r) as number[] }));
    return () => {
      gone = true;
    };
  });

  /** Where the playlist is kept, which its changes go to. */
  const at = $derived<PlaylistAt>({ id, source, mixed });
  /** Row `i` moved or taken out (`edit`, the core's `PlaylistEdit`), where the playlist is kept. */
  const edited = (i: number, edit: string) => changePlaylist({ kind: "editPlaylist", playlist: at, songIds: songs.map((s) => s.id), index: i, edit });
  const moved = (from: number, to: number) => changePlaylist({ kind: "movePlaylistSong", playlist: at, songIds: songs.map((s) => s.id), from, to });
  const edit: Record<string, (i: number) => Item> = {
    MoveUp: (i) => ({ label: W.moveUp, icon: "nav-arrow-up", run: () => edited(i, "MoveUp") }),
    MoveDown: (i) => ({ label: W.moveDown, icon: "nav-arrow-down", run: () => edited(i, "MoveDown") }),
    Remove: (i) => ({ label: W.removeFromPlaylist, icon: "xmark", run: () => edited(i, "Remove") }),
  };
  const edits = async (_: Song, i: number): Promise<Item[]> =>
    (JSON.parse(await ask<string>("playlist_edits", i, songs.length, !!pl?.editable)) as string[]).map((e) => edit[e](i));
  const more = (e: MouseEvent) =>
    ui.drop(e, [
      {
        label: W.rename,
        run: async () => {
          const name = await ui.ask(W.playlistName, pl!.name);
          if (name) await changePlaylist({ kind: "renamePlaylist", playlist: at, name });
        },
      },
      {
        label: W.deletePlaylist,
        run: async () => {
          if (await deletePlaylist(at, pl!.name)) go("playlists");
        },
      },
    ]);
</script>

<Page back sketch="Playlist" ready={!!pl} error={page.error}>
  {#if pl}
    <Hero
      cover={pl.cover}
      title={pl.name}
      fallback="playlist"
      item={itemMark("playlist", id, { title: pl.name, line: pl.owner ?? "", cover: pl.cover }, at, !!pl.editable)}
      label={data ? (songs.length ? W.listCaption(songs.length, data.seconds) : "") : pl.songCount ? (pl.duration ? W.listCaption(pl.songCount, pl.duration) : W.songCount(pl.songCount)) : ""}
      playable={!!data && songs.length > 0}
      onplay={(s) => void player.play(songs, 0, s, "Playlist", id)}
    >
      {#snippet by()}{#if pl.comment}<span class="comment">{pl.comment}</span>{/if}{/snippet}
      {#snippet actions()}
        {#if !remote.jam?.guest}<Seal what="playlist" id={pl.id} source={at.source} mixed={at.mixed} on={!!pl.pinned} />{/if}
        {#if data}<PageTools tools={data.tools} {songs} />{/if}
        {#if data && pl.editable}<button class="glyph" aria-label={W.more} title={W.more} onclick={more}><Icon name="more-horiz" /></button>{/if}
      {/snippet}
    </Hero>
    {#if offered}<label class="field search-field filter"><Icon name="search" /><input type="search" placeholder={W.filter} aria-label={W.filter} bind:value={filter} /></label>{/if}
    {#if rows?.length === 0}<p class="empty">{W.nothingMatches(filter)}</p>{/if}
    <Reads ready={!!data || !!page.error} reading="Playlist" known />
    {#if data}
      {#if songs.length}<SongList {songs} {rows} kind="Playlist" {id} extra={edits} moved={pl.editable && !rows ? moved : undefined} />
      {:else}<p class="empty"><Icon name="music-note" />{W.noSongs}</p>{/if}
    {/if}
  {/if}
</Page>

<style>
  .filter {
    width: min(320px, 100%);
    margin: 0 0 14px;
  }
  .comment {
    font-size: 15px;
    font-weight: 400;
  }
</style>
