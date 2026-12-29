<script lang="ts">
  // The radio stations the server keeps, as Android's list: a new one first, then each under its logo with the
  // site it is from; a click plays it. The one playing wears the bars and the accent, and says what is on.
  import { ask, Elsewhere, readShowing } from "../rpc";
  import { found } from "../state/find.svelte";
  import { keyAt } from "../state/keys";
  import { library, reading } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import type { Station } from "../state/types";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Cover from "../ui/Cover.svelte";
  import Empty from "../ui/Empty.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import PlayingBars from "../ui/PlayingBars.svelte";

  const page = reading("radio", () => "radio", async (_, shown: (part: Station[]) => void) => (await readShowing<{ stations: Station[] }>({ kind: "stations" }, (p) => shown(p.stations ?? []))).stations ?? []);
  let find = $state("");
  const kept = found(() => page.data ?? [], (s) => [s.name], () => find);

  /** A station being added: its name and stream as typed. */
  let adding = $state(false);
  let name = $state("");
  let url = $state("");
  /** Whether what is typed makes a station (the core's `radio_can_add`). */
  let fits = $state(false);
  let busy = $state(false);
  let dialog = $state<HTMLDialogElement>();
  let first = $state<HTMLInputElement>();
  $effect(() => {
    if (!adding) return;
    dialog?.showModal();
    first?.focus();
  });
  $effect(() => {
    let gone = false;
    void ask<boolean>("station_ready", name, url).then((r) => !gone && (fits = r));
    return () => {
      gone = true;
    };
  });
  function start() {
    name = url = "";
    adding = true;
  }
  /** Changes the server's stations; whether it took it, said when not. */
  async function change(c: Record<string, unknown>): Promise<boolean> {
    try {
      await library.change(c);
      return true;
    } catch (e) {
      if (!(e instanceof Elsewhere)) ui.say(W.stationFailed(e));
      return false;
    }
  }
  async function add() {
    if (!fits || busy) return;
    busy = true;
    if (await change({ kind: "createStation", name: name.trim(), url: url.trim() })) dialog?.close();
    busy = false;
  }
  async function remove(s: Station) {
    if (await ui.confirm(W.deleteConfirm(s.name), W.deleteLine, W.delete)) await change({ kind: "deleteStation", id: s.id, source: s.source ?? undefined });
  }
</script>

<Page bind:find section="Radio" ready={!!page.data} error={page.error} again={page.again}>
  <div class="bar list-bar">
    <button class="chip list-action" id="new-station" onclick={start}><Icon name="plus" /><span>{W.newStation}</span></button>
  </div>
  {#if kept.rows.length}
    <ul class="stations">
      {#each kept.rows as s, i (keyAt(kept.rows, i, (s) => s.song.key))}
        {@const on = player.song?.key === s.song.key}
        <li class:on>
          <button class="play" data-key-item aria-current={on} onclick={() => void player.play([s.song], 0)}>
            <span class="art"><Cover src={s.song.cover} />{#if on}<span class="playing"><PlayingBars moving={player.advancing} w={18} h={17} /></span>{/if}</span>
            <span class="text">
              <span class="name clip">{s.name}</span>
              <span class="line clip">{on && player.song!.title !== s.name ? `${player.song!.title} · ${player.song!.artist}` : s.song.artist}</span>
            </span>
          </button>
          <button class="remove" aria-label="{W.delete} · {s.name}" data-hint={W.delete} onclick={() => void remove(s)}><Icon name="trash" /></button>
        </li>
      {/each}
    </ul>
  {:else}<Empty icon="antenna-signal" title={W.none.Radio} find={page.data?.length ? find : ""} />{/if}
</Page>

{#if adding}
  <dialog class="card" id="station" bind:this={dialog} onclose={() => (adding = false)} closedby="any">
    <form class="body" onsubmit={(e) => (e.preventDefault(), void add())}>
      <h2>{W.newStation}</h2>
      <input class="field" bind:this={first} bind:value={name} placeholder={W.stationName} aria-label={W.stationName} autocomplete="off" />
      <input class="field" type="url" inputmode="url" bind:value={url} placeholder={W.streamUrl} aria-label={W.streamUrl} autocomplete="off" spellcheck="false" />
      <div class="end">
        <button type="button" class="text-action" onclick={() => dialog?.close()}>{W.cancel}</button>
        <button class="text-action" disabled={!fits || busy}>{W.add}</button>
      </div>
    </form>
  </dialog>
{/if}

<style>
  .stations {
    list-style: none;
    margin: 0 -8px;
    padding: 0;
  }
  li {
    display: flex;
    align-items: center;
    height: 60px;
    border-radius: 10px;
  }
  li:hover {
    background: var(--hover);
  }
  li:active {
    background: var(--press);
  }
  .play {
    display: flex;
    align-items: center;
    gap: 12px;
    flex: 1;
    min-width: 0;
    height: 100%;
    padding: 0 8px;
    border-radius: 10px;
    text-align: left;
    font-size: 15px;
  }
  .art {
    position: relative;
    width: 44px;
    flex: none;
    --r-cover: 6px;
  }
  .playing {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    border-radius: 6px;
    background: rgb(0 0 0 / 55%);
    color: #fff;
  }
  .text {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }
  .line {
    font-size: 13px;
    color: var(--ink2);
  }
  .on .name {
    color: var(--accent);
  }
  .remove {
    display: flex;
    align-items: center;
    justify-content: center;
    width: 40px;
    height: 40px;
    flex: none;
    border-radius: 50%;
    color: var(--ink2);
  }
  .remove:hover {
    color: var(--ink);
  }
  .remove :global(.icon) {
    width: 18px;
    height: 18px;
  }
  /* Where there is a pointer, a row's Delete shows under it and with the keys. */
  @media (hover: hover) {
    li:not(:hover, :focus-within) .remove {
      opacity: 0;
    }
  }
</style>
