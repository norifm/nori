<script lang="ts">
  import { keyAt } from "../state/keys";
  // Adding songs to a playlist, as Spotify's picker: a field that finds a playlist as it is typed in, or
  // names a new one; the playlists under it, each saying what it has of the songs already (the core's
  // `playlist_choices`), a click adding the ones it lacks. One that has them all is checked and takes
  // nothing. New playlist with nothing typed asks for its name in the field, as the desktop's turns into one.
  import { ask } from "../rpc";
  import { library } from "../state/library.svelte";
  import { sources } from "../state/sources.svelte";
  import { changePlaylist } from "../state/menus";
  import { itemKey } from "../state/route.svelte";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import type { PlaylistChoice } from "../state/types";

  let dialog = $state<HTMLDialogElement>();
  const p = $derived(ui.picking!);
  let name = $state("");
  let field = $state<HTMLInputElement>();
  /** New playlist was pressed with nothing typed: the field asks for its name. */
  let naming = $state(false);
  const typed = $derived(name.trim());
  /** The playlists the typed name finds (the core's `filter_value_matches`), as places in `of`. */
  let kept = $state.raw<{ of: PlaylistChoice[]; at: number[] } | undefined>(undefined);
  $effect(() => {
    const all = p.choices ?? [];
    const q = typed;
    if (!q) return void (kept = undefined);
    let gone = false;
    void ask<string>("filter_values", all.map((c) => c.playlist.name), q).then((r) => !gone && (kept = { of: all, at: (JSON.parse(r) as { kept: number[] }).kept }));
    return () => {
      gone = true;
    };
  });
  const found = $derived(typed && kept ? kept.at.map((i) => kept!.of[i]) : (p.choices ?? []));
  const close = () => (ui.picking = null);
  $effect(() => dialog?.showModal());

  async function add(c: PlaylistChoice) {
    close();
    if (await changePlaylist({ kind: "addToPlaylist", playlist: c.playlist, songs: c.adds })) ui.say(W.addedTo(c.playlist.name));
  }
  async function create() {
    if (!typed) {
      naming = true;
      field?.focus();
      return;
    }
    const [name, songs] = [typed, p.songs];
    close();
    if (await changePlaylist({ kind: "createPlaylist", name, songs })) ui.say(W.addedTo(name));
  }
</script>

<dialog class="card" id="playlist-picker" bind:this={dialog} onclose={close}>
  <h2>{W.addToPlaylist}</h2>
  <form
    class="field"
    onsubmit={(e) => {
      e.preventDefault();
      void create();
    }}
  >
    <Icon name="search" />
    <input bind:this={field} bind:value={name} placeholder={naming ? W.playlistName : W.findOrName} aria-label={naming ? W.playlistName : W.findOrName} autocomplete="off" />
  </form>
  <div class="group">
    <button class="group-row row new" onclick={() => void create()}><Icon name="plus" /><span class="words">{typed ? W.newPlaylistNamed(typed) : W.newPlaylist}</span></button>
  </div>
  {#if found.length}
    <div class="group list">
      {#each found as c, ki (keyAt(found, ki, (c) => itemKey(c.playlist.id, c.playlist)))}
        {@const full = c.adds.length === 0}
        <button class="group-row row" disabled={full} onclick={() => void add(c)}>
          <span class="art"><Cover src={c.playlist.cover} mark={sources.mark(c.playlist)} /></span>
          <span class="words text"><span class="clip">{c.playlist.name}</span><span class="sub">{W.playlistHolds(c.holds, p.songs.length, c.playlist.songCount)}</span></span>
          {#if full}<Icon name="check" />{/if}
        </button>
      {/each}
    </div>
  {/if}
  <div class="end"><button type="button" class="text-action" onclick={close}>{W.cancel}</button></div>
</dialog>

<style>
  .card {
    max-height: min(600px, calc(100dvh - 64px));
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
  /* It has them all: in ink, the check saying so, only nothing to press. */
  .row:disabled {
    opacity: 1;
  }
  /* The hairline starts where the name does, past the cover. */
  .list .row::after {
    left: 64px;
  }
  .row > :global(.icon:last-child:not(:first-child)) {
    color: var(--ink);
    margin-left: 0;
  }
  .art {
    width: 36px;
    flex: none;
  }
</style>
