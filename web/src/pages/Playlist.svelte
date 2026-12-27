<script lang="ts">
  // A playlist: its head ("8 songs · 36:28", what the core offers for its songs, its menu: edit, delete),
  // and its songs in the order picked for it, each removable, and movable while they show in its own order;
  // the menu and the edits only where the account may change
  // it (the core's `playlist_editable`). Deleting asks first. Its head shows at once from what the card that
  // opened it knew (`known`).
  import { untrack } from "svelte";
  import { ask, readShowing } from "../rpc";
  import { hostConfig } from "../state/hostConfig.svelte";
  import { known } from "../state/known";
  import { reading, sealed } from "../state/library.svelte";
  import { importMissed, type ImportAsk } from "../state/imports.svelte";
  import { library } from "../state/library.svelte";
  import { changePlaylist, playlistActions, itemMark } from "../state/menus";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { go } from "../state/route.svelte";
  import { ui, type Item } from "../state/ui.svelte";
  import type { Playlist, PlaylistAt, Song } from "../state/types";
  import { W } from "../words";
  import CollectionOrder from "../ui/CollectionOrder.svelte";
  import Empty from "../ui/Empty.svelte";
  import Hero from "../ui/Hero.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import Reads from "../ui/Reads.svelte";
  import Seal from "../ui/Seal.svelte";
  import PageTools from "../ui/PageTools.svelte";
  import SongList from "../ui/SongList.svelte";

  let { id, source, mixed = false }: { id: string; source?: string; mixed?: boolean } = $props();
  type PlaylistRead = { m3u?: boolean; playlist: Playlist; songs: Song[]; seconds: number; total: number; filling: boolean; imported: boolean };
  /** `marks`: the favorites (`library.marks`) it was read after. */
  type Shown = PlaylistRead & { tools: string[]; marks: number };
  const page = reading(
    "playlist",
    () => ({ kind: "playlist", id, source, mixed }),
    async (asked, shown: (part: Shown) => void): Promise<Shown> => {
      const marks = untrack(() => library.marks);
      const tools = async (d: PlaylistRead) => JSON.parse(await ask<string>("page_actions", "Playlist", d.songs.length, null, d.imported && !!d.playlist.editable, !mixed && !d.playlist.remote)) as string[];
      // A long playlist's first pages show while the rest comes (`filling`), their tools with them; none
      // once the whole has come.
      let whole = false;
      const d = await readShowing<PlaylistRead>(asked, (part) => void tools(part).then((t) => !whole && shown({ ...part, tools: t, marks })));
      const t = await tools(d);
      whole = true;
      return { ...d, tools: t, marks };
    },
  );
  const data = $derived(page.data);
  // Until the playlist is read, what the card that opened it knew.
  const pl = $derived(data?.playlist ?? known("playlist", id, { source, mixed }));
  // Its seal, where it shows one: saved to the account's library, or sealed in this browser where the account
  // can't keep it (the core's).
  const seals = $derived(typeof pl?.starred === "boolean");
  const playlistSeal = sealed("playlist", () => (seals && pl ? [pl] : []));
  $effect(() => {
    if (pl) hostConfig.shown = { id: pl.id, own: !pl.remote };
  });
  /** The playlist's own list, in its own order: what its changes name rows of. */
  const songs = $derived(data?.songs ?? []);
  type SongOrder = { name: string; reversed: boolean; own: boolean; way: string; all: string[]; places: number[] };
  /** The order the songs show and play in (the core's `playlist_song_order`, kept per playlist), found for the
   * list `of`; `rows` its songs in that order. Until a newer list's is found, the last one's stays shown. */
  let ordered = $state.raw<{ of: Song[]; order?: SongOrder; rows: Song[] }>();
  /** `of` in the order kept, or with `pick` that order picked; in its own order, with no choice, if the core
   * can't tell. Only the fields the orders compare are sent. */
  const orderOf = async (playlist: Playlist, of: Song[], pick?: string) => {
    const fields = of.map((s) => ({ title: s.title, artist: s.artist, album: s.album, albumId: s.albumId, discNumber: s.discNumber, track: s.track, duration: s.duration, created: s.created, starredAt: s.starredAt }));
    try {
      const order = JSON.parse(await ask<string>("playlist_song_order", JSON.stringify(playlist), JSON.stringify(fields), pick)) as SongOrder;
      return { of, order, rows: order.places.map((i) => of[i]) };
    } catch {
      return { of, rows: of };
    }
  };
  const ordering = $derived(data && orderOf(data.playlist, songs));
  $effect(() => {
    if (!ordering) return void (ordered = undefined);
    let gone = false;
    void ordering.then((o) => !gone && (ordered = o));
    return () => {
      gone = true;
    };
  });
  // When a song became a favorite comes only with the playlist, so it is read again once favorites changed while
  // its songs are in that order, or while that order is not offered yet (no song had such a date). So is one
  // not edited here: a server's smart playlist may be of favorites.
  $effect(() => {
    const order = ordered?.order;
    if (data && order && data.marks !== library.marks && (!data.playlist.editable || order.name === "favorite" || (order.all.length && !order.all.includes("favorite")))) untrack(page.again);
  });
  /** What the order control shows and picks (CollectionOrder). */
  const sorting = {
    get order() {
      return ordered?.order;
    },
    async choose(name: string) {
      const [playlist, of] = [data?.playlist, ordered?.of];
      if (playlist && of) ordered = await orderOf(playlist, of, name);
    },
  };
  /** The songs as shown; the playlist's own order while its row edits move them where they are seen. */
  const shownSongs = $derived(ordered?.rows ?? []);
  // The full list can arrive while the first rows still show. Queue the current list once its order is ready.
  async function enqueue() {
    const all = ordered?.of === songs ? shownSongs : (await ordering)?.rows;
    if (all?.length) void player.enqueue(all, false);
  }
  const ownOrder = $derived(ordered?.order?.own ?? true);
  // The description comes only with the page: its line's room is held with a placeholder until then
  // (the core's `head_line_awaited`), and given back smoothly when there is none.
  let lineAwaited = $state(false);
  $effect(() => {
    void ask<boolean>("head_line_awaited", "Playlist").then((a) => (lineAwaited = a));
  });
  // A long list's filter (offered by the core's `filter_offered`), narrowing it by the core's `filter_rows`.
  let filter = $state("");
  let offered = $state(false);
  /** The rows the filter keeps, as places in `of` (the songs as shown). */
  let kept = $state.raw<{ of: Song[]; rows: number[] } | undefined>(undefined);
  // Places in the songs they were found in only: a newer list (a song removed, another order) waits for its own.
  const rows = $derived(kept?.of === shownSongs ? kept.rows : undefined);
  $effect(() => {
    void ask<boolean>("filter_offered", songs.length, filter.trim() !== "").then((o) => (offered = o));
  });
  $effect(() => {
    const all = shownSongs;
    const f = filter;
    if (!f.trim()) return void (kept = undefined);
    let gone = false;
    void ask<string>("filter_rows", JSON.stringify(all.map((s) => [s.title, s.artist])), f).then((r) => !gone && (kept = { of: all, rows: JSON.parse(r) as number[] }));
    return () => {
      gone = true;
    };
  });

  /** Where the playlist shown is kept, which its changes go to. */
  const at = $derived<PlaylistAt>(pl ? { id: pl.id, source: pl.source, mixed: !!pl.mixed } : { id, source, mixed });
  /** What a change made now is about, taken as its control is offered: the playlist where it is kept, its
   * own list as the rows shown were found in, where each row shown is in it (`places`; the same row unless
   * sorted). A change made later (after a prompt, from a menu
   * opened before) is still about these. */
  const shown = () => {
    const o = ordered;
    return { at, ids: (o?.of ?? songs).map((s) => s.id), places: o?.order?.places };
  };
  /** Row `from` dragged to `to`, of the rows as they were drawn when it was let go. */
  const moved = (from: number, to: number) => {
    const b = shown();
    return changePlaylist({ kind: "movePlaylistSong", playlist: b.at, songIds: b.ids, from, to });
  };
  /** Remove still names the original position, even on a sorted or filtered page. */
  const edits = async (_: Song, i: number): Promise<Item[]> => {
    const b = shown();
    const index = b.places?.[i] ?? i;
    const offered = JSON.parse(await ask<string>("playlist_edits", index, b.ids.length, !!pl?.editable, false)) as string[];
    return offered.includes("Remove") ? [{
      label: W.removeFromPlaylist, icon: "xmark",
      run: () => changePlaylist({ kind: "editPlaylist", playlist: b.at, songIds: b.ids, index, edit: "Remove" }),
    }] : [];
  };
  /** Syncs the imported playlist from its link: says what changed, and offers the songs it could not find. */
  async function sync() {
    const playlist = data?.playlist;
    if (!playlist) return;
    ui.say(W.syncing);
    try {
      const done = JSON.parse(await ask<string>("playlist_import_update", JSON.stringify(playlist))) as { kind: "done"; added: number; removed: number; ask: ImportAsk[] } | { kind: "unreadable" } | { kind: "busy" };
      if (done.kind === "unreadable") return ui.say(W.syncUnreadable);
      if (done.kind === "busy") return;
      ui.say(W.synced(done.added, done.removed));
      library.changed();
      if (done.ask.length) {
        importMissed(playlist, done.ask);
        go("import");
      }
    } catch (e) {
      ui.say(W.syncFailed(e));
    }
  }
  const more = (e: MouseEvent) => {
    if (!pl) return;
    const items = playlistActions(at, { title: pl.name, cover: pl.cover });
    const playlist = data?.playlist;
    if (data?.m3u && playlist) items.unshift({ label: W.saveM3u, icon: "download", run: async () => {
      let text: string;
      try {
        text = await ask<string>("playlist_m3u", JSON.stringify(playlist));
      } catch (e) {
        return ui.say(W.playlistLoadFailed(e));
      }
      const link = document.createElement("a");
      link.download = "playlist.m3u8";
      link.href = URL.createObjectURL(new Blob([text], { type: "audio/x-mpegurl;charset=utf-8" }));
      link.click();
      setTimeout(() => URL.revokeObjectURL(link.href), 1000);
    } });
    ui.drop(e, items);
  };
</script>

<Page libraryPage back sketch="Playlist" ready={!!pl} error={page.error} again={page.again}>
  {#if pl}
    <Hero
      cover={pl.cover}
      record={id}
      title={pl.name}
      fallback="playlist"
      item={itemMark("playlist", id, { title: pl.name, line: pl.owner ?? "", cover: pl.cover }, at, !!pl.editable)}
      label={data ? (!songs.length ? "" : data.filling ? W.songCount(data.total) : W.listCaption(data.total, data.seconds)) : pl.songCount ? (pl.duration ? W.listCaption(pl.songCount, pl.duration) : W.songCount(pl.songCount)) : ""}
      playable={!!data && songs.length > 0}
      page={{ kind: "Playlist", id, source: at.source }}
      onplay={(s) => void player.play(shownSongs, 0, s, "Playlist", id, at.source)}
    >
      {#snippet by()}
        {#if data?.playlist.comment}<span class="comment">{data.playlist.comment}</span>
        {:else if lineAwaited}<span class="awaited" class:given={!!data || !!page.error}><Reads ready={!!data || !!page.error} reading="Playlist" known line /></span>{/if}
      {/snippet}
      {#snippet actions()}
        {#if remote.jam?.guest}{:else if seals}<Seal what="playlist" id={pl.id} source={at.source} on={playlistSeal(pl)} />{/if}
        {#if data}<PageTools tools={data.tools} onqueue={enqueue} onsync={() => void sync()} share={{ kind: "Playlist", id: data.playlist.id, source: data.playlist.source ?? undefined, title: data.playlist.name, line: data.playlist.owner ?? "", cover: data.playlist.cover ?? "" }} />{/if}
        {#if data && pl.editable}<button class="glyph" aria-label={W.more} title={W.more} onclick={more}><Icon name="more-horiz" /></button>{/if}
      {/snippet}
    </Hero>
    <!-- None offered for a song or two in their own order (the core's `playlist_songs_ordered`). -->
    {#if data && ordered?.order?.all.length}<CollectionOrder page={sorting} labels={W.playlistSongSorts} />{/if}
    {#if offered}<label class="field search-field filter"><Icon name="search" /><input type="search" placeholder={W.filter} aria-label={W.filter} bind:value={filter} /></label>{/if}
    {#if rows?.length === 0}<p class="empty">{W.nothingMatches(filter)}</p>{/if}
    <Reads ready={!!data || !!page.error} reading="Playlist" known />
    {#if data}
      {#if songs.length}{#if ordered}<SongList songs={shownSongs} {rows} kind="Playlist" {id} source={at.source} extra={edits} moved={pl.editable && ordered.of === songs && songs.length > 1 && !filter.trim() && !rows && !data.filling && ownOrder ? moved : undefined} />{/if}
      {:else}<Empty icon="music-note" title={W.noSongs} />{/if}
      {#if data.filling}<p class="filling" role="status">{W.moreSongsComing}</p>{/if}
    {/if}
  {/if}
</Page>

<style>
  .filter {
    width: min(320px, 100%);
    margin: 0 0 14px;
  }
  .filling {
    height: 44px;
    margin: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--ink2);
  }
  .comment {
    font-size: 15px;
    font-weight: 400;
  }
  .awaited {
    display: block;
    height: 1.25em;
    overflow: hidden;
    transition: height var(--move-ms) ease-out;
  }
  .awaited.given {
    height: 0;
  }
  :global(.still) .awaited {
    transition: none;
  }
</style>
