<script lang="ts">
  // Every playlist, and a new one.
  import { ui } from "../state/ui.svelte";
  import { ask, read } from "../rpc";
  import { library, reading } from "../state/library.svelte";
  import { newPlaylist } from "../state/menus";
  import { proxyAnswers } from "../plugins/host.svelte";
  import type { LinkImport, Playlist } from "../state/types";
  import { W } from "../words";
  import Cards from "../ui/Cards.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import SectionTitle from "../ui/SectionTitle.svelte";

  type Sort = { name: string; reversed: boolean; way: string };
  let sorts = $state<string[]>([]);
  let sort = $state<Sort>();
  void Promise.all([ask<string>("playlist_sorts"), ask<string>("playlist_sort")]).then(([all, kept]) => {
    sorts = JSON.parse(all);
    sort = JSON.parse(kept);
  });
  async function choose(name: string) {
    sort = JSON.parse(await ask<string>("pick_playlist_sort", name));
  }

  const page = reading("playlists", () => "playlists", () => {
    const by = sort;
    if (!by) return new Promise<Playlist[]>(() => {});
    return read<{ playlists: Playlist[] }>({ kind: "playlists", sort: by.name, reversed: by.reversed }).then((p) => p.playlists ?? []);
  });
  // Spotify's page is read through this page's server, which a browser needs for another site's page.
  let linkable = $state(false);
  void proxyAnswers().then((p) => (linkable = p));
  async function importLink() {
    const link = await ui.ask(W.importSpotifyPlaylist);
    if (!link) return;
    ui.say(W.importing);
    try {
      const got = JSON.parse(await ask<string>("playlist_link_import", link)) as LinkImport;
      ui.say(W.linkImported(got));
      if (got.kind === "imported" && got.found > 0) library.changed();
    } catch (e) {
      ui.say(W.playlistChangeFailed(e));
    }
  }

  const mine = $derived((page.data ?? []).filter((p) => !p.shared));
  const shared = $derived((page.data ?? []).filter((p) => p.shared));
</script>

<Page title={W.playlists} back={!ui.wide} places sketch="Playlists" ready={!!page.data} error={page.error}>
  {#snippet head()}
    <button class="pill small quiet" id="new-playlist" onclick={() => void newPlaylist()}><Icon name="plus" />{W.newPlaylist}</button>
    {#if linkable}<button class="pill small quiet" id="import-link" onclick={() => void importLink()}><Icon name="cloud-download" />{W.importSpotifyPlaylist}</button>{/if}
  {/snippet}
  {#if sort}
    <div class="bar">
      <button
        class="chip on"
        aria-label="{W.sortBy} {W.playlistSorts[sort.name] ?? sort.name}"
        onclick={(e) => ui.drop(e, sorts.map((s) => ({ label: W.playlistSorts[s] ?? s, chosen: s === sort?.name, run: () => void choose(s) })))}
      >
        {W.playlistSorts[sort.name] ?? sort.name}
        {#if sort.way === "up"}<Icon name="arrow-up" />{:else if sort.way === "down"}<Icon name="arrow-down" />{/if}
        <Icon name="nav-arrow-down" />
      </button>
    </div>
  {/if}
  {#if !page.data?.length}
    <p class="empty"><Icon name="playlist" />{W.noPlaylists}</p>
  {:else if shared.length}
    {#if mine.length}
      <SectionTitle title={W.myPlaylists} />
      <Cards playlists={mine} />
    {/if}
    <SectionTitle title={W.sharedPlaylists} />
    <Cards playlists={shared} />
  {:else}
    <Cards playlists={page.data} />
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
</style>
