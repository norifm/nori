<script lang="ts">
  // An import under review, as Android's page: the list read (a link's, by the core) or picked (a file's),
  // each song as the core found it a page at a time, a click on one offering what may stand in for it or
  // leaving it out; then Create playlist makes the playlist of those chosen.
  import { ask } from "../rpc";
  import { imports } from "../state/imports.svelte";
  import { library } from "../state/library.svelte";
  import { changePlaylist } from "../state/menus";
  import { sources } from "../state/sources.svelte";
  import { go } from "../state/route.svelte";
  import { ui } from "../state/ui.svelte";
  import type { ImportEntry, ImportList, LinkRead, Song } from "../state/types";
  import { W } from "../words";
  import Cover from "../ui/Cover.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";

  /** What one song of the list became: still looked for, the song standing for it, none found, left out. */
  type Pick = { kind: "looking" } | { kind: "found"; song: Song } | { kind: "missing" } | { kind: "leftOut" };

  let list = $state.raw<ImportList | null>(null);
  let cut = $state(false);
  let picks = $state.raw<Pick[]>([]);
  let error = $state<string>();
  const opened = library.opened;

  async function open() {
    const asked = imports.asked;
    if (!asked) return void go("playlists");
    try {
      let read: ImportList;
      if ("link" in asked) {
        const got = JSON.parse(await ask<string>("playlist_link_read", asked.link)) as LinkRead;
        if (got.kind !== "list") return void (error = W.linkUnread(got.kind));
        [read, cut] = [got.list, got.cut];
      } else read = asked.list;
      list = read;
      picks = read.songs.map(() => ({ kind: "looking" }));
      let from: number | null = 0;
      while (from !== null && opened === library.opened) {
        const at: number = from;
        const page = JSON.parse(await ask<string>("playlist_link_match", JSON.stringify(read.songs), at)) as { found: (Song | null)[]; next: number | null };
        picks = picks.map((p, i) => (i >= at && i < at + page.found.length ? (page.found[i - at] ? { kind: "found", song: page.found[i - at]! } : { kind: "missing" }) : p));
        from = page.next;
      }
    } catch (e) {
      error = W.pageFailed(e);
    }
  }
  void open();

  const chosen = $derived(picks.flatMap((p) => (p.kind === "found" ? [p.song] : [])));
  const ready = $derived(chosen.length > 0 && !picks.some((p) => p.kind === "looking"));
  const name = $derived(list ? W.importName(list.name) : "");

  async function create() {
    if (await changePlaylist({ kind: "createPlaylist", name, songs: chosen })) {
      ui.say(W.playlistCreated(name));
      go("playlists");
    }
  }

  // What may stand in for one song: the profile's search for its words, changeable.
  let standing = $state<number | null>(null);
  let query = $state("");
  let standIns = $state.raw<Song[] | null>(null);
  let dialog = $state<HTMLDialogElement>();
  $effect(() => {
    if (standing !== null) dialog?.showModal();
  });
  async function standInsOpen(i: number) {
    const entry = list!.songs[i];
    standing = i;
    query = await ask<string>("import_query", JSON.stringify(entry));
    void search(entry);
  }
  async function search(entry: ImportEntry) {
    standIns = null;
    const asked = query;
    try {
      const found = JSON.parse(await ask<string>("playlist_import_candidates", JSON.stringify(entry), asked)) as Song[];
      if (asked === query) standIns = found;
    } catch {
      if (asked === query) standIns = [];
    }
  }
  function choose(song: Song | null) {
    const i = standing!;
    picks = picks.map((p, at) => (at === i ? (song ? { kind: "found", song } : { kind: "leftOut" }) : p));
    standing = null;
  }
</script>

<Page title={name} back ready={!!list || !!error} sketch="Songs" {error}>
  {#snippet head()}
    <button class="pill small" id="import-create" disabled={!ready} onclick={() => void create()}><Icon name="plus" />{W.createPlaylist}</button>
  {/snippet}
  {#if list}
    <p class="line">{W.importFound(chosen.length, picks.length)}{#if cut}{" · "}{W.importCut(picks.length)}{/if}</p>
    <ol class="rows">
      {#each list.songs as entry, i (i)}
        {@const pick = picks[i]}
        <li>
          <button class="row" disabled={pick.kind === "looking"} onclick={() => void standInsOpen(i)}>
            <span class="art">{#if pick.kind === "found"}<Cover src={pick.song.cover} mark={sources.mark(pick.song)} />{:else}<Cover />{/if}</span>
            <span class="words">
              <span class="clip" class:quiet={pick.kind !== "found"}>{pick.kind === "found" ? pick.song.title : entry.title}</span>
              <span class="sub clip">{pick.kind === "found" ? pick.song.artist : entry.artist}</span>
            </span>
            {#if pick.kind === "missing"}<span class="sub">{W.notFound}</span>{:else if pick.kind === "leftOut"}<span class="sub">{W.leftOut}</span>{/if}
          </button>
        </li>
      {/each}
    </ol>
  {/if}
</Page>

{#if standing !== null && list}
  {@const entry = list.songs[standing]}
  <dialog class="card" id="stand-ins" bind:this={dialog} onclose={() => (standing = null)}>
    <h2>{entry.title}</h2>
    {#if entry.artist}<p class="sub">{entry.artist}</p>{/if}
    <form
      class="field"
      onsubmit={(e) => {
        e.preventDefault();
        void search(entry);
      }}
    >
      <Icon name="search" />
      <input bind:value={query} placeholder={W.search} aria-label={W.search} autocomplete="off" />
    </form>
    {#if standIns === null}<p class="sub">{W.searching}</p>
    {:else if standIns.length === 0}<p class="sub">{W.notFound}</p>
    {:else}
      <div class="group list">
        {#each standIns as s, i (i)}
          <button class="group-row row" onclick={() => choose(s)}>
            <span class="art"><Cover src={s.cover} mark={sources.mark(s)} /></span>
            <span class="words text"><span class="clip">{s.title}</span><span class="sub">{s.artist}</span></span>
          </button>
        {/each}
      </div>
    {/if}
    <div class="end"><button type="button" class="text-action" onclick={() => choose(null)}>{W.leaveOut}</button></div>
  </dialog>
{/if}

<style>
  .line {
    margin: 0 0 12px;
    color: var(--ink2);
    font-size: 13px;
  }
  .rows {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    padding: 6px 8px;
    border-radius: var(--r-tile);
    text-align: left;
  }
  .rows .row:hover:enabled {
    background: var(--hover);
  }
  .art {
    width: 44px;
    flex: none;
  }
  .words {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .quiet {
    color: var(--ink2);
  }
  .card {
    max-height: min(600px, calc(100dvh - 64px));
  }
  .card .art {
    width: 36px;
  }
  .field {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 40px;
    padding: 0 14px;
    border-radius: 20px;
    border: var(--hairline) solid var(--hair);
    background: var(--page);
  }
  .field:focus-within {
    border-color: var(--accent);
  }
  .field :global(.icon) {
    width: 18px;
    height: 18px;
    color: var(--ink2);
  }
  input {
    all: unset;
    flex: 1;
    min-width: 0;
    font-size: 15px;
  }
  .list {
    overflow-y: auto;
    min-height: 0;
    flex-shrink: 1;
  }
</style>
