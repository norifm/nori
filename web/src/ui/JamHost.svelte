<script lang="ts">
  // The jam in the devices pane, as Android's devices sheet has it: the one on (JamRow), with who and what waits
  // for an answer, or starting one and joining someone's. The rules are the core's; this draws them.
  import { ask, playerUp } from "../rpc";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { sync } from "../state/sync.svelte";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import { come, go } from "./motion";
  import JamNotes from "./JamNotes.svelte";
  import JamRow from "./JamRow.svelte";
  import JamSettings from "./JamSettings.svelte";
  import JamWaiting from "./JamWaiting.svelte";
  import Knocks from "./Knocks.svelte";
  import PanelRow from "./PanelRow.svelte";

  const j = $derived(remote.jam);
  let said = $state("");

  const act = (f: () => Promise<unknown>) => async () => {
    said = "";
    try {
      await remote.act(f);
    } catch (e) {
      said = W.jamFailed(e, false);
    }
  };
  // The start sheet: the jam's settings before it starts.
  let starting = $state(remote.startingJam);
  remote.startingJam = false;
  let choice = $state({ askFirst: false, along: true, remoteSongs: false, peer: true });
  const start = act(async () => {
    await ask("jam_open", choice.askFirst, choice.along, choice.remoteSongs, choice.peer && !!j?.peer);
    starting = false;
  });
  // Joining a jam one of my other devices hosts, by its invite, from its row.
  let joining = $state("");
  async function join(link: string) {
    if (joining) return;
    joining = link;
    said = "";
    try {
      const r = await remote.join(link, "");
      if (r === "joined") ui.showQueue();
      else said = r === "own" ? W.jamOwn : W.jamEnded;
    } catch (e) {
      said = W.jamFailed(e, true);
    }
    joining = "";
  }
</script>

<div class="jam" id="jam-host">
  {#if j?.hosting || j?.guest}
    <JamRow />
    <div class="inset">
      <JamNotes />
      <Knocks />
      <JamWaiting />
    </div>
  {:else if starting && j}
    <div class="setup" in:come out:go>
      <h3>{W.jamStart}</h3>
      <JamSettings {...choice} onPeer={j.peer ? (peer) => (choice.peer = peer) : undefined} remoteSongsOffered={j.remoteSongsOffered} set={(what, on) => (choice = { ...choice, [what]: on })} />
      {#if choice.along}
        <p class="sub">{W[`jam${j.route ?? "Unknown"}` as const]}</p>
      {/if}
      {#if j.homeOnly}<p class="sub">{W.jamHomeOnly(j.homeOnly)}</p>{/if}
      <div class="actions">
        <button class="pill small quiet" onclick={() => (starting = false)}>{W.cancel}</button>
        <button class="pill small" id="jam-start-go" onclick={start}>{W.jamStart}</button>
      </div>
    </div>
  {:else}
    {#each (sync.view?.jams ?? []).slice(0, 1) as x (x.link)}
      <div in:come out:go>
        <PanelRow icon="community" title={W.jamOf(x.host)} sub={joining === x.link ? W.joining : ""} disabled={!!joining} data-jam={x.link} onclick={() => void join(x.link)}>
          {#snippet end()}<span class="join">{W.join}</span>{/snippet}
        </PanelRow>
      </div>
    {/each}
    <div class="start" in:come out:go>
      <PanelRow icon="community" title={W.jamStart} id="jam-start" disabled={!!j && j.start !== "Offered"} onclick={act(async () => {
        if (!player.up) await playerUp();
        starting = true;
      })} />
      <button class="join" id="jam-join-open" onclick={() => (ui.joining = true)}>{W.join}</button>
    </div>
    {#if j?.start === "Unsupported"}<p class="sub">{W.jamUnavailable}</p>{/if}
  {/if}
  {#if said}<p class="sub">{said}</p>{/if}
</div>

<style>
  .start { display: flex; align-items: center; }
  .join { color: var(--accent); padding: 10px 12px; font-weight: 600; }
  .jam {
    display: flex;
    flex-direction: column;
    gap: var(--gap-tight);
    align-items: stretch;
    padding: 12px 8px 16px;
    border-top: var(--hairline) solid var(--hair);
    margin-top: 8px;
  }
  .jam:has(> .start, > :global(.jam-row)) {
    padding: 4px 0;
    gap: 2px;
  }
  h3 {
    font-size: 16px;
    font-weight: 600;
    margin: 0;
  }
  .sub {
    margin: 0;
  }
  .setup .sub { margin-top: 6px; }
  .actions {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
    margin-top: 8px;
  }
  .inset {
    display: flex;
    flex-direction: column;
    padding: 0 8px;
  }
  .actions .pill {
    white-space: normal;
    padding: 6px 8px;
  }
</style>
