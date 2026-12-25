<script lang="ts">
  // Every playlist, and a new one.
  import { ui } from "../state/ui.svelte";
  import { ask, readShowing } from "../rpc";
  import { found } from "../state/find.svelte";
  import { collections } from "../state/library.svelte";
  import CollectionOrder from "../ui/CollectionOrder.svelte";
  import { newPlaylist } from "../state/menus";
  import { proxyAnswers } from "../plugins/host.svelte";
  import { importOpen } from "../state/imports.svelte";
  import { go } from "../state/route.svelte";
  import type { ImportList, Playlist } from "../state/types";
  import { W } from "../words";
  import Cards from "../ui/Cards.svelte";
  import Empty from "../ui/Empty.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import SectionTitle from "../ui/SectionTitle.svelte";

  const page = collections<Playlist>("playlists", "playlists", (by, shown) =>
    readShowing<{ playlists: Playlist[] }>({ kind: "playlists", sort: by.name, reversed: by.reversed }, (p) => shown(p.playlists ?? [])).then((p) => p.playlists ?? []),
  );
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

<Page bind:find section="Playlists" sketch="Playlists" ready={!!page.data} error={page.error} again={page.again}>
  <input type="file" hidden bind:this={filePicker} onchange={() => void fileChosen()} />
  <CollectionOrder {page}>
    <button aria-label={W.importPlaylist} title={W.importPlaylist} class="chip list-action import" id="import-playlist" onclick={importFrom}><Icon name="download" /><span>{W.importPlaylist}</span></button>
    <div class="list-tools">
      <button aria-label={W.newPlaylist} title={W.newPlaylist} class="chip list-action" id="new-playlist" onclick={() => void newPlaylist()}><Icon name="plus" /><span>{W.newPlaylist}</span></button>
    </div>
  </CollectionOrder>
  {#if !kept.rows.length}
    <Empty icon="playlist" title={W.none.Playlists} line={W.noneLine.Playlists} find={page.data?.length ? find : ""} />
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
  .import :global(.icon) {
    color: var(--ink2);
  }
  .lists {
    overflow-y: auto;
    min-height: 0;
    flex-shrink: 1;
  }
</style>
