<script lang="ts">
  // An import under review, as Android's page: the list read (a link's, by the core) or picked (a file's),
  // each song as the core found it a page at a time (state/imports, which goes on while another page
  // shows), a click on one offering what may stand in for it or leaving it out; then Create playlist asks its
  // name, the list's to start with, and makes the playlist of those chosen. Opened on the songs a sync of an
  // imported playlist could not find, Done adds those chosen to it.
  import { pack, unpack } from "../records";
  import { ask } from "../rpc";
  import { imports, importChoose, importClose } from "../state/imports.svelte";
  import { changePlaylist } from "../state/menus";
  import { sources } from "../state/sources.svelte";
  import { go } from "../state/route.svelte";
  import { ui } from "../state/ui.svelte";
  import type { ImportEntry, Song } from "../state/types";
  import { W } from "../words";
  import Cover from "../ui/Cover.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";

  if (!imports.asked) go("playlists");

  const list = $derived(imports.list);
  const picks = $derived(imports.picks);
  const firstPending = $derived(picks.findIndex((p) => p.kind === "looking"));
  const matching = $derived(firstPending >= 0);
  const looked = $derived(matching ? firstPending : picks.length);
  const chosen = $derived(picks.reduce((n, p) => n + Number(p.kind === "found"), 0));
  const ready = $derived(!matching && chosen > 0);
  const name = $derived(list ? W.importName(list.name) : "");

  async function create() {
    const named = await ui.ask(W.newPlaylist, name);
    const link = imports.asked && "link" in imports.asked ? imports.asked.link : null;
    if (named && list && (await changePlaylist({ kind: "importPlaylist", name: named, link, list, picks }))) {
      ui.say(W.playlistCreated(named));
      importClose();
      go("playlists");
    }
  }

  /** The songs a sync asked about answered with those chosen; back to the playlist. */
  async function done() {
    const answering = imports.answering!;
    if (await changePlaylist({ kind: "importAnswer", playlist: answering.playlist, asked: answering.asked, picks })) {
      if (chosen) ui.say(W.addedTo(answering.playlist.name));
      importClose();
      history.back();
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
    query = await ask("import_query", pack(entry));
    void search(entry);
  }
  async function search(entry: ImportEntry) {
    standIns = null;
    const asked = query;
    try {
      const found = unpack(await ask("playlist_import_candidates", pack(entry), asked)) as Song[];
      if (asked === query) standIns = found;
    } catch {
      if (asked === query) standIns = [];
    }
  }
  function choose(song: Song | null) {
    importChoose(standing!, song);
    standing = null;
  }
</script>

<Page title={name} back ready={!!list || !!imports.error} sketch="Songs" error={imports.error}>
  {#snippet head()}
    {#if imports.answering}<button class="pill small" id="import-done" onclick={() => void done()}><Icon name="check" />{W.done}</button>
    {:else}<button class="pill small" id="import-create" disabled={!ready} onclick={() => void create()}><Icon name="plus" />{W.createPlaylist}</button>{/if}
  {/snippet}
  {#if list}
    <p class="line">
      {matching ? W.importFinding(looked, picks.length, imports.secondsLeft) : W.importFound(chosen, picks.length)}{#if imports.cut}{" · "}{W.importCut(picks.length)}{/if}
    </p>
    {#if matching}<div class="progress" role="progressbar" aria-valuemin="0" aria-valuemax={picks.length} aria-valuenow={looked}><span style:width="{(looked / picks.length) * 100}%"></span></div>{/if}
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
  .progress {
    height: 3px;
    margin: 0 0 12px;
    border-radius: 1.5px;
    background: color-mix(in srgb, var(--ink) 22%, transparent);
    overflow: hidden;
  }
  .progress span {
    display: block;
    height: 100%;
    border-radius: inherit;
    background: var(--ink);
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
  .rows .row:active:enabled {
    background: var(--press);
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
  /* One height whatever it holds, searching or one song or twenty: the dialog never jumps. */
  .card {
    height: min(600px, calc(100dvh - 64px));
  }
  .card .end {
    margin-top: auto;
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
