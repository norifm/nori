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
  import Icon from "./Icon.svelte";
  import JamHost from "./JamHost.svelte";
  import PanelRow from "./PanelRow.svelte";
  import { kindGlyph } from "./OutputButton.svelte";

  let { anchor }: { anchor: DOMRect } = $props();
  const d = $derived(remote.devices);
  // A disappearing row finishes its transition with the data it was drawn with.
  const rows = $derived(d.places?.rows.map(row => ({ row, device: d.list[row.index], output: d.outputs?.[row.index] })) ?? []);
  const close = () => (ui.output = null);
  const covered = $derived(!!ui.jam || ui.joining || sync.pairing);
  $effect(() => {
    untrack(() => {
      void sync.read();
      if (player.up) void remote.read();
      else void playerUp().then(() => remote.read()).catch((error) => ui.say(W.playbackFailed(error)));
    });
    return () => { remote.expanded = false; };
  });
  function manage() {
    close();
    ui.full = false;
    navigate("devices");
  }
  function more() {
    remote.expanded = true;
    void remote.read();
  }
</script>

<svelte:window onresize={close} onkeydown={(e) => {
  if (!covered && e.key === "Escape") { e.preventDefault(); close(); }
}} />

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="outside" in:come|global out:go|global onclick={(e) => e.target === e.currentTarget && close()}>
  <div class="devices tinted" id="devices" role="dialog" aria-label={W.outputTitle}
    style:--left={`${anchor.left + anchor.width / 2 - 160}px`}
    style:--bottom={`${Math.max(8, innerHeight - anchor.top + 6)}px`}>
    <header>
      <h2>{W.outputTitle}</h2>
      {#if !remote.jam?.guest}
        <button class="glyph quiet" aria-label={W.yourDevices} title={W.yourDevices} onclick={manage}><Icon name="settings" /></button>
      {/if}
    </header>
    {#if !remote.jam?.guest}
      {#each rows as {row, device, output} (row.key)}
        <div in:come out:go animate:settle>
          {#if row.kind === "Here"}
            <PanelRow icon="computer" title={W.thisBrowser} lit={row.active} data-device="" onclick={() => { if (!row.active) void remote.pick(""); }} />
          {:else if row.kind === "Device"}
            {@const x = device}
            <PanelRow icon={kindGlyph[x.kind] ?? "computer"} title={x.name} lit={row.active} data-device={x.id}
              sub={row.detail === "Refused" ? W.refused[x.refused!] : row.detail === "Playing" ? W.devicePlaying(x.title!) : row.detail === "Offline" ? W.offline : ""}
              onclick={() => void remote.pick(x.id)} />
          {:else}
            {@const x = output!}
            <PanelRow icon={x.look === "Tv" ? "tv" : "sound-high"} title={x.name} sub={W.throughDevice(x.via)} onclick={() => void remote.act(() => ask("cast_on", x.plugin, x.id))} />
          {/if}
        </div>
      {/each}
      {#if d.places?.more}<div in:come out:go><PanelRow icon="nav-arrow-down" title={W.moreDevices(d.places.more)} onclick={more} /></div>{/if}
      {#if d.places?.pair && sync.view && !sync.view.devices.length}
        <div in:come out:go><PanelRow icon="plus" title={W.syncPair} onclick={() => sync.view?.on ? (sync.pairing = true) : manage()} /></div>
      {/if}
    {/if}
    {#if d.on || remote.jam?.guest}<JamHost />{/if}
  </div>
</div>

<style>
  .outside { position: fixed; inset: 0; z-index: 60; }
  .devices {
    position: absolute;
    left: clamp(8px, var(--left), 100% - 328px);
    bottom: min(var(--bottom), 45vh);
    width: 320px;
    max-height: calc(100dvh - min(var(--bottom), 45vh) - 8px);
    padding: 6px;
    background: var(--surface);
    color: var(--ink);
    border: var(--hairline) solid var(--hair);
    border-radius: var(--r-tile);
    overflow-y: auto;
  }
  header { display: flex; align-items: center; justify-content: space-between; padding-left: 10px; min-height: 44px; }
  h2 { font-size: 17px; margin: 0; }
  @media (max-width: 999px) {
    .outside { background: color-mix(in srgb, var(--page) 60%, transparent); }
    .devices { inset: auto 0 0; width: auto; max-height: 90dvh; border-radius: var(--r-tile) var(--r-tile) 0 0; padding-bottom: max(8px, env(safe-area-inset-bottom)); }
  }
</style>
