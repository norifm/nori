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
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import JamHost from "./JamHost.svelte";
  import LocalDevice from "./LocalDevice.svelte";
  import PanelRow from "./PanelRow.svelte";
  import { kindGlyph } from "./OutputButton.svelte";

  const d = $derived(remote.devices);
  // A disappearing row finishes its transition with the data it was drawn with.
  const rows = $derived(d.places?.rows.map(row => ({ row, device: d.list[row.index], output: d.outputs?.[row.index] })) ?? []);
  /** The device whose page is open. It goes with its device, or once there is nothing to do on it. */
  let page = $state("");
  const opened = $derived(d.list.find((x) => x.id === page && x.page));
  $effect(() => {
    if (!opened) page = "";
  });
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
  {#if opened}
    <div in:come>
      <div class="head">
        <button class="glyph" aria-label={W.back} data-hint onclick={() => (page = "")}><Icon name="nav-arrow-left" /></button>
        <h2 class="clip">{opened.name}</h2>
      </div>
      <div class="song">
        <span class="art"><Cover src={opened.cover ?? undefined} /></span>
        <span class="words"><span class="title clip">{opened.title ?? ""}</span><span class="sub clip">{opened.artist ?? ""}</span></span>
      </div>
      {#if opened.page === "Disconnect"}
        <PanelRow icon="link-slash" title={W.disconnect} sub={opened.playing ? W.keepsPlaying : W.queueComesBack} id="device-disconnect"
          onclick={() => { const id = page; page = ""; void remote.disconnect(id); }} />
      {:else}
        <PanelRow icon="link" title={W.welcomeConnect} sub={W.controlThere} id="device-connect"
          onclick={() => { const id = page; page = ""; void remote.connect(id); }} />
      {/if}
    </div>
  {:else}
    <h2>{W.outputTitle}</h2>
    <div class="places" in:come>
      {#each rows as { row, device, output } (row.key)}
        <div in:come out:go animate:settle>
          {#if row.kind === "Here"}
            <LocalDevice active={row.active} detail={row.detail} />
          {:else if row.kind === "Device"}
            {@const x = device}
            <div class="place">
              <PanelRow icon={kindGlyph[x.kind] ?? "computer"} title={x.name} lit={row.active} data-device={x.id}
                sub={row.detail === "Refused" ? W.refused[x.refused!] : row.detail === "Playing" ? W.devicePlaying(x.title!) : row.detail === "Offline" ? W.offline : ""}
                style={x.page ? "padding-inline-end: 40px" : undefined}
                onclick={() => { if (!row.active) void remote.pick(x.id); else if (x.page) page = x.id; }} />
              {#if x.page}<button class="options" aria-label={W.deviceOptions(x.name)} data-hint data-options={x.id} onclick={() => (page = x.id)}><Icon name="nav-arrow-right" /></button>{/if}
            </div>
          {:else}
            {@const x = output!}
            <PanelRow icon={x.look === "Tv" ? "tv" : "sound-high"} title={x.name} sub={W.throughDevice(x.via)} onclick={() => void remote.act(() => ask("cast_on", x.plugin, x.id))} />
          {/if}
        </div>
      {/each}
      {#if d.places?.more}<div in:come out:go><PanelRow icon="nav-arrow-down" title={W.moreDevices(d.places.more)} onclick={more} /></div>{/if}
    </div>
    {#if !remote.jam?.guest}
      {#if d.places?.pair && sync.view && !sync.view.devices.length}
        <PanelRow icon="plus" title={W.syncPair} onclick={() => sync.view?.on ? (sync.pairing = true) : manage()} />
      {:else}
        <PanelRow icon="settings" title={W.manageDevices} onclick={manage} />
      {/if}
    {/if}
    {#if d.on || remote.jam?.guest}<JamHost />{/if}
  {/if}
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
  .head {
    display: flex;
    align-items: center;
    margin: 0 0 8px;
  }
  .head h2 {
    margin: 0;
  }
  .song {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 4px 8px 10px;
  }
  .art {
    width: 48px;
    flex: none;
  }
  .words {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .title {
    font-size: 14px;
    font-weight: 600;
  }
  .sub {
    font-size: 12px;
  }
  /* Over the row's end, so a lit row's background runs under it. */
  .place {
    position: relative;
  }
  .options {
    position: absolute;
    inset-block: 0;
    inset-inline-end: 0;
    display: grid;
    place-items: center;
    width: 40px;
    border-radius: 10px;
    color: var(--ink2);
  }
  .options:hover {
    background: var(--hover);
  }
  .options:active {
    background: var(--press);
  }
  .options :global(.icon) {
    width: 18px;
    height: 18px;
  }
  .places {
    flex: 1;
    overflow-y: auto;
    min-height: 124px;
    scrollbar-width: thin;
  }
</style>
