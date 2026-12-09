<script lang="ts">
  // The Library's All list, as Android's: the favorite songs, then the playlists and favorite albums and
  // artists as one grid (the core's `library_list`), the pinned first, under a bar: the order and which way it
  // runs, then a pill per kind it holds, narrowing it to that kind until pressed again.
  import { ask, read } from "../rpc";
  import { reading } from "../state/library.svelte";
  import { itemHref, itemKey, href } from "../state/route.svelte";
  import { know } from "../state/known";
  import { sources } from "../state/sources.svelte";
  import { ui } from "../state/ui.svelte";
  import type { Album, Artist, Playlist } from "../state/types";
  import { W } from "../words";
  import Card from "../ui/Card.svelte";
  import Cards from "../ui/Cards.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import { come, go, settle } from "../ui/motion";

  type Row = { item: "songs"; count: number } | { item: "playlist"; playlist: Playlist; pinned: boolean } | { item: "album"; album: Album; pinned: boolean } | { item: "artist"; artist: Artist; pinned: boolean };
  type Sort = { name: string; reversed: boolean; way: string };
  let sorts = $state<string[]>([]);
  let sort = $state<Sort>();
  let only = $state<string | null>(null);
  void Promise.all([ask<string>("library_sorts"), ask<string>("library_sort")]).then(([all, kept]) => {
    sorts = JSON.parse(all);
    sort = JSON.parse(kept);
  });
  async function choose(name: string) {
    sort = JSON.parse(await ask<string>("pick_library_sort", name));
  }

  const page = reading("all", () => [sort?.name, sort?.reversed, only] as const, ([name, reversed, kind]) => {
    if (!name) return new Promise<{ rows: Row[]; kinds: string[] }>(() => {});
    return read<{ rows: Row[]; kinds: string[] }>({ kind: "library", sort: name, reversed, only: kind });
  });
  // The kinds the whole list holds stay while another order or kind is read.
  let kinds = $state<string[]>([]);
  $effect(() => {
    if (page.data) kinds = page.data.kinds;
  });
  const key = (r: Row) => (r.item === "songs" ? "songs" : r.item === "playlist" ? `p-${itemKey(r.playlist.id, r.playlist)}` : r.item === "album" ? `al-${itemKey(r.album.id, r.album)}` : `ar-${itemKey(r.artist.id, r.artist)}`);
  const line = (kind: string, sub: string) => (sub ? `${W.libraryItemKinds[kind]} · ${sub}` : W.libraryItemKinds[kind]);
</script>

<Page title={W.librarySections.All} back={!ui.wide} places sketch="Playlists" ready={!!page.data} error={page.error}>
  {#if sort}
    <div class="bar">
      <button
        class="chip on"
        aria-label="{W.sortBy} {W.librarySorts[sort.name] ?? sort.name}"
        onclick={(e) => ui.drop(e, sorts.map((s) => ({ label: W.librarySorts[s] ?? s, chosen: s === sort?.name, run: () => void choose(s) })))}
      >
        {W.librarySorts[sort.name] ?? sort.name}
        {#if sort.way === "up"}<Icon name="arrow-up" />{:else if sort.way === "down"}<Icon name="arrow-down" />{/if}
        <Icon name="nav-arrow-down" />
      </button>
      {#each kinds as k (k)}
        <button class="chip kind" class:on={only === k} aria-pressed={only === k} onclick={() => (only = only === k ? null : k)}>{W.libraryKinds[k] ?? k}</button>
      {/each}
    </div>
  {/if}
  {#if page.data && !page.data.rows.length}
    <p class="empty"><Icon name="album-list" />{W.nothingKept}</p>
  {:else}
    <Cards>
      {#each page.data?.rows ?? [] as r (key(r))}
        <div class="cell" animate:settle in:come out:go>
          {#if r.item === "songs"}
            <Card href={href("mix", "favourites")} kind="mix" id="favourites" title={W.favoriteSongs} sub={W.songCount(r.count)} fallback="sealed" kept={{ source: null }} />
          {:else if r.item === "playlist"}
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
  .bar {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin: 0 0 18px;
  }
  .bar .chip {
    gap: 6px;
  }
  .bar .chip :global(svg) {
    width: 15px;
    height: 15px;
  }
  .kind {
    border: var(--hairline) solid var(--hair);
  }
  .cell {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  @media (min-width: 720px) {
    .bar {
      margin: -12px 0 22px;
    }
  }
</style>
