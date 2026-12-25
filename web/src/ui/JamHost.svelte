<script lang="ts">
  // The jam in the devices pane, as Android's devices sheet has it: the one on as the row over the queue has it
  // (JamRow), or starting one and joining someone's. The rules are the core's; this draws them.
  import { ask, playerUp } from "../rpc";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { sync } from "../state/sync.svelte";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import JamRow from "./JamRow.svelte";
  import JamSettings from "./JamSettings.svelte";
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
  let starting = $state(false);
  let choice = $state({ askFirst: false, along: true, remoteSongs: false });
  const start = act(async () => {
    await ask("jam_open", choice.askFirst, choice.along, choice.remoteSongs);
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
      if (r === "joined") ui.show("queue");
      else said = r === "own" ? W.jamOwn : W.jamEnded;
    } catch (e) {
      said = W.jamFailed(e, true);
    }
    joining = "";
  }
</script>

<div class="jam" id="jam-host">
  {#if !player.up || !j}
    <!-- The player module runs the remote: it loads in the background, or now. -->
    <PanelRow icon="community" title={W.jamStart} onclick={act(() => playerUp())} />
  {:else if j.hosting || j.guest}
    <JamRow calls />
  {:else}
    {#if j.start === "Unsupported"}
      <!-- Grayed, with the reason: no guest could get anything from this library. -->
      <PanelRow icon="community" title={W.jamStart} id="jam-start" disabled />
      <p class="sub">{W.jamUnavailable}</p>
    {:else if j.start !== "Unavailable" && starting}
      <h3>{W.jamStart}</h3>
      <JamSettings {...choice} remoteSongsOffered={j.remoteSongsOffered} set={(what, on) => (choice = { ...choice, [what]: on })} />
      <p class="sub">{W.jamStreams}</p>
      {#if j.homeOnly}<p class="sub">{W.jamHomeOnly(j.homeOnly)}</p>{/if}
      <div class="actions">
        <button class="pill small quiet" onclick={() => (starting = false)}>{W.cancel}</button>
        <button class="pill small" id="jam-start-go" onclick={start}>{W.jamStart}</button>
      </div>
    {:else if j.start !== "Unavailable"}
      <PanelRow icon="community" title={W.jamStart} id="jam-start" onclick={() => (starting = true)} />
    {/if}
    {#if !starting}<PanelRow icon="user-plus" title={W.jamJoin} id="jam-join-open" onclick={() => (ui.joining = true)} />
      {#each sync.view?.jams ?? [] as x (x.link)}
        <PanelRow icon="antenna-signal" title={W.jamOf(x.host)} sub={joining === x.link ? W.joining : ""} disabled={!!joining} data-jam={x.link} onclick={() => void join(x.link)} />
      {/each}
    {/if}
  {/if}
  {#if said}<p class="sub">{said}</p>{/if}
</div>

<style>
  .jam {
    display: flex;
    flex-direction: column;
    gap: var(--gap-tight);
    align-items: stretch;
    padding: 12px 8px 16px;
    border-top: var(--hairline) solid var(--hair);
    margin-top: 8px;
  }
  .jam:has(> :global(.panel-row), > :global(.jam-row)) {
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
  .actions {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
    margin-top: 8px;
  }
  .actions .pill {
    white-space: normal;
    padding: 6px 8px;
  }
</style>
