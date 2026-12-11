<script lang="ts">
  // Every playlist, and a new one.
  import { ui } from "../state/ui.svelte";
  import { ask, read } from "../rpc";
  import { found } from "../state/find.svelte";
  import { reading } from "../state/library.svelte";
  import { newPlaylist } from "../state/menus";
  import { proxyAnswers } from "../plugins/host.svelte";
  import { importOpen } from "../state/imports.svelte";
  import { go } from "../state/route.svelte";
  import type { ImportList, Playlist } from "../state/types";
  import { W } from "../words";
  import Cards from "../ui/Cards.svelte";
  import FindField from "../ui/FindField.svelte";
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
    const link = (await ui.ask(W.importFromSpotify))?.trim();
    if (!link) return;
    void importOpen({ link });
    go("import");
  }
  /** Where an import's songs come from: a Spotify link, or a file (an M3U, a Spotify data export). */
  function importFrom(e: MouseEvent) {
    ui.drop(e, [
      ...(linkable ? [{ label: W.importFromLink, icon: "globe", run: () => void importLink() }] : []),
      { label: W.importFromFile, icon: "download", run: () => filePicker?.click() },
    ]);
  }
  /** A picked file's lists (the core's `playlist_file_read`): one is reviewed, several are offered first. */
  let fileLists = $state.raw<ImportList[] | null>(null);
  let filePicker = $state<HTMLInputElement>();
  let listsDialog = $state<HTMLDialogElement>();
  $effect(() => {
    if (fileLists) listsDialog?.showModal();
  });
  async function fileChosen() {
    const file = filePicker?.files?.[0];
    if (!file) return;
    filePicker!.value = "";
    const lists = JSON.parse(await ask<string>("playlist_file_read", file.name, new Uint8Array(await file.arrayBuffer()))) as ImportList[];
    if (lists.length === 0) ui.say(W.importFileEmpty);
    else if (lists.length === 1) review(lists[0]);
    else fileLists = lists;
  }
  function review(list: ImportList) {
    fileLists = null;
    void importOpen({ list });
    go("import");
  }

  let find = $state("");
  const kept = found(() => page.data ?? [], (p) => [p.name], () => find);
  const mine = $derived(kept.rows.filter((p) => !p.shared));
  const shared = $derived(kept.rows.filter((p) => p.shared));
</script>

<Page section="Playlists" sketch="Playlists" ready={!!page.data} error={page.error}>
  {#snippet head()}
    <button class="pill small quiet" id="new-playlist" onclick={() => void newPlaylist()}><Icon name="plus" />{W.newPlaylist}</button>
    <button class="pill small quiet" id="import-playlist" onclick={importFrom}><Icon name="download" />{W.importPlaylist}</button>
    <FindField bind:value={find} label={W.find} />
    <input type="file" hidden bind:this={filePicker} onchange={() => void fileChosen()} />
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
  {#if page.data?.length && !kept.rows.length}
    <p class="empty"><Icon name="search" />{W.nothingMatches(find.trim())}</p>
  {:else if !page.data?.length}
    <p class="empty"><Icon name="playlist" />{W.noPlaylists}</p>
  {:else if shared.length}
    {#if mine.length}
      <SectionTitle title={W.myPlaylists} />
      <Cards playlists={mine} />
    {/if}
    <SectionTitle title={W.sharedPlaylists} />
    <Cards playlists={shared} />
  {:else}
    <Cards playlists={kept.rows} />
  {/if}
</Page>

{#if fileLists}
  <dialog class="card" id="file-lists" bind:this={listsDialog} onclose={() => (fileLists = null)}>
    <h2>{W.playlistsInFile}</h2>
    <div class="group lists">
      {#each fileLists as list, i (i)}
        <button class="group-row" onclick={() => review(list)}>
          <span class="words"><span>{W.importName(list.name)}</span><span class="sub">{W.songCount(list.songs.length)}</span></span>
          <Icon name="nav-arrow-right" />
        </button>
      {/each}
    </div>
    <div class="end"><button type="button" class="text-action" onclick={() => (fileLists = null)}>{W.cancel}</button></div>
  </dialog>
{/if}

<style>
  .lists {
    overflow-y: auto;
    min-height: 0;
    flex-shrink: 1;
  }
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
