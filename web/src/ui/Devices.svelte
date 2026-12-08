<script lang="ts">
  import { keyAt } from "../state/keys";
  // The devices, as the desktop's panel: this browser and the other devices paired with it, each with
  // its kind's glyph in a disc, the one playing lit and ticked; a click moves the music there (through the
  // sync server: a browser cannot reach devices on its network itself). Under them the jam, as in
  // Android's devices sheet.
  import { remote } from "../state/remote.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";
  import JamHost from "./JamHost.svelte";
  import PanelRow from "./PanelRow.svelte";
  import { kindGlyph } from "./OutputButton.svelte";

  const d = $derived(remote.devices);
  $effect(() => void remote.read());
</script>

<div class="devices" id="devices">
  {#if !d.on}
    <p class="sub">{W.devicesOff}</p>
  {:else}
    <div class="rows">
      <PanelRow icon="computer" title={W.thisBrowser} lit={d.here} data-device="" onclick={() => void remote.pick("")}>
        {#snippet end()}{#if d.here}<Icon name="check" />{/if}{/snippet}
      </PanelRow>
      {#each d.list as x, ki (keyAt(d.list, ki, (x) => x.id))}
        <PanelRow icon={kindGlyph[x.kind] ?? "computer"} title={x.name} sub={(x.refused && W.refused[x.refused]) || (x.playing ? (d.active !== x.id ? W.devicePlaying : "") : W.deviceIdle)} lit={d.active === x.id} data-device={x.id} onclick={() => void remote.pick(x.id)}>
          {#snippet end()}{#if d.active === x.id}<Icon name="check" />{/if}{/snippet}
        </PanelRow>
      {/each}
    </div>
    {#if !d.list.length}<p class="sub">{W.devicesNone}</p>{/if}
    <JamHost />
  {/if}
</div>

<style>
  .devices {
    display: flex;
    flex-direction: column;
    gap: 4px;
    overflow-y: auto;
  }
  .rows {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .sub {
    margin: 0;
    padding: 4px;
  }
</style>
