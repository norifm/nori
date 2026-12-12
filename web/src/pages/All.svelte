<script lang="ts">
  import { keyAt } from "../state/keys";
  // Playlists and favorite albums and artists share one grid, with pinned items first.
  import { read } from "../rpc";
  import { collections } from "../state/library.svelte";
  import CollectionOrder from "../ui/CollectionOrder.svelte";
  import { itemHref, itemKey } from "../state/route.svelte";
  import { know } from "../state/known";
  import { sources } from "../state/sources.svelte";
  import type { Album, Artist, Playlist } from "../state/types";
  import { W } from "../words";
  import Card from "../ui/Card.svelte";
  import Cards from "../ui/Cards.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import { come, go, settle } from "../ui/motion";

  type Row = { item: "playlist"; playlist: Playlist; pinned: boolean } | { item: "album"; album: Album; pinned: boolean } | { item: "artist"; artist: Artist; pinned: boolean };
  const page = collections("all", "library", (by) => read<Row[]>({ kind: "library", sort: by.name, reversed: by.reversed }));
  const key = (r: Row) => (r.item === "playlist" ? `p-${itemKey(r.playlist.id, r.playlist)}` : r.item === "album" ? `al-${itemKey(r.album.id, r.album)}` : `ar-${itemKey(r.artist.id, r.artist)}`);
  const line = (kind: string, sub: string) => (sub ? `${W.libraryItemKinds[kind]} · ${sub}` : W.libraryItemKinds[kind]);
</script>

<Page section="All" sketch="Playlists" ready={!!page.data} error={page.error}>
  <CollectionOrder {page} />
  {#if page.data && !page.data.length}
    <p class="empty"><Icon name="album-list" />{W.nothingKept}</p>
  {:else}
    <Cards>
      {#each page.data ?? [] as r, ki (keyAt(page.data ?? [], ki, (r) => key(r)))}
        <div class="cell" animate:settle in:come out:go>
          {#if r.item === "playlist"}
            {@const p = r.playlist}
            <Card href={itemHref("playlist", p.id, p)} kind="playlist" id={p.id} cover={p.cover} title={p.name} sub={line("playlist", p.songCount ? W.songCount(p.songCount) : (p.comment ?? ""))} fallback="playlist" editable={!!p.editable} remote={p.remote} pinned={r.pinned} kept={p} mark={sources.mark(p)} onopen={() => know("playlist", p)} />
          {:else if r.item === "album"}
            {@const a = r.album}
            <Card href={itemHref("album", a.id, a)} kind="album" id={a.id} cover={a.cover} title={a.name} sub={line("album", a.subtitle ?? a.artist)} remote={a.isExternal} pinned={r.pinned} kept={a} mark={sources.mark(a)} onopen={() => know("album", a)} />
          {:else}
            {@const a = r.artist}
            <Card href={itemHref("artist", a.id, a)} kind="artist" id={a.id} cover={a.cover} title={a.name} sub={line("artist", "")} round fallback="user" remote={a.isExternal} pinned={r.pinned} kept={a} mark={sources.mark(a)} onopen={() => know("artist", a)} />
          {/if}
        </div>
      {/each}
    </Cards>
  {/if}
</Page>

<style>
  .cell {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
</style>
