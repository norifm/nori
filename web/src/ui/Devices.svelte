<script lang="ts">
  import { untrack } from "svelte";
  import { ask, playerUp } from "../rpc";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { sync } from "../state/sync.svelte";
  import { ui } from "../state/ui.svelte";
  import { go as navigate } from "../state/route.svelte";
  import { W } from "../words";
  import { come, go, settle } from "./motion";
  import AudioOutput from "./AudioOutput.svelte";
  import JamHost from "./JamHost.svelte";
  import PanelRow from "./PanelRow.svelte";
  import { kindGlyph } from "./OutputButton.svelte";

  const d = $derived(remote.devices);
  // A disappearing row finishes its transition with the data it was drawn with.
  const rows = $derived(d.places?.rows.map(row => ({ row, device: d.list[row.index], output: d.outputs?.[row.index] })) ?? []);
  $effect(() => {
    untrack(() => {
      void sync.read();
      if (player.up) void remote.read();
      else void playerUp().then(() => remote.read()).catch((error) => ui.say(W.playbackFailed(error)));
    });
    return () => { remote.expanded = false; };
  });
  function manage() {
    ui.side = null;
    ui.pane = null;
    navigate("devices");
  }
  function more() {
    remote.expanded = true;
    void remote.read();
  }
</script>

<div class="devices" id="devices">
  <h2>{W.outputTitle}</h2>
  <div class="places">
    {#if remote.jam?.guest}
      <AudioOutput away={false} />
    {:else}
      {#each rows as { row, device, output } (row.key)}
        <div class:local={row.kind === "Here"} class:here={row.kind === "Here" && row.active} in:come out:go animate:settle>
          {#if row.kind === "Here"}
            <PanelRow icon="computer" title={W.thisBrowser} lit={row.active} data-device="" onclick={() => { if (!row.active) void remote.pick(""); }} />
            <AudioOutput away={!row.active} />
          {:else if row.kind === "Device"}
            {@const x = device}
            <PanelRow icon={kindGlyph[x.kind] ?? "computer"} title={x.name} lit={row.active} data-device={x.id}
              sub={row.detail === "Refused" ? W.refused[x.refused!] : row.detail === "Playing" ? W.devicePlaying(x.title!) : row.detail === "Offline" ? W.offline : ""}
              onclick={() => { if (!row.active) void remote.pick(x.id); }} />
          {:else}
            {@const x = output!}
            <PanelRow icon={x.look === "Tv" ? "tv" : "sound-high"} title={x.name} sub={W.throughDevice(x.via)} onclick={() => void remote.act(() => ask("cast_on", x.plugin, x.id))} />
          {/if}
        </div>
      {/each}
      {#if d.places?.more}<div in:come out:go><PanelRow icon="nav-arrow-down" title={W.moreDevices(d.places.more)} onclick={more} /></div>{/if}
    {/if}
  </div>
  {#if !remote.jam?.guest}
    {#if d.places?.pair && sync.view && !sync.view.devices.length}
      <PanelRow icon="plus" title={W.syncPair} onclick={() => sync.view?.on ? (sync.pairing = true) : manage()} />
    {:else}
      <PanelRow icon="settings" title={W.manageDevices} onclick={manage} />
    {/if}
  {/if}
  {#if d.on || remote.jam?.guest}<JamHost />{/if}
</div>

<style>
  .devices {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
    padding-bottom: 12px;
    overflow-y: auto;
  }
  h2 {
    font-size: 17px;
    margin: 8px 8px 12px;
  }
  .places {
    flex: 1;
    overflow-y: auto;
    min-height: 124px;
    scrollbar-width: thin;
  }
  .local {
    margin-bottom: 8px;
    border: var(--hairline) solid var(--hair);
    border-radius: var(--r-tile);
    overflow: hidden;
  }
  .local.here { background: color-mix(in srgb, var(--accent) 8%, transparent); }
  .local :global(.panel-row) {
    padding: 0 12px;
    border-radius: 0;
    min-height: 52px;
    position: relative;
  }
  .local :global(.panel-row.lit) { background: transparent; }
  .local :global(.panel-row)::after {
    content: "";
    position: absolute;
    inset: auto 0 0 46px;
    border-bottom: var(--hairline) solid var(--hair);
  }
</style>
