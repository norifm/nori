<script lang="ts" module>
  /** A device's glyph by its kind, as Android draws them. */
  export const kindGlyph: Record<string, string> = { Phone: "smartphone-device", Desktop: "computer", Terminal: "terminal", Guest: "user", Tv: "tv", Browser: "globe" };
</script>

<script lang="ts">
  // Where the music plays: this browser, or another device of the account's, its glyph lit; a click shows
  // the devices in the player. `named`: the device's name beside the glyph, both one button (the player's output line).
  import { player } from "../state/player.svelte";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";

  let { named = false }: { named?: boolean } = $props();
  const there = $derived(player.now?.deviceKind ?? null);
  const name = $derived(there ? (player.now?.device ?? "") : player.output?.label || W.thisBrowser);
  const label = $derived(!there && player.outputMissing ? W.outputLost : `${W.devices} · ${W.playingOn(name)}`);
</script>

<button
  class="output"
  class:named
  class:lit={!!there}
  aria-pressed={ui.output}
  aria-label={label}
  title={label}
  data-pane="devices"
  onclick={(e) => {
    e.stopPropagation();
    ui.show("devices");
  }}><Icon name={there ? (kindGlyph[there] ?? "computer") : player.output ? "sound-high" : "globe"} />{#if named}<span class="clip">{name}</span>{/if}</button
>

<style>
  .output {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 10px;
    min-width: 48px;
    height: 48px;
    border-radius: 999px;
    color: var(--idle);
    flex: none;
  }
  .output.named {
    color: var(--ink2);
  }
  .output.lit {
    color: var(--ink);
  }
  .output :global(.icon) {
    width: 22px;
    height: 22px;
  }
  .named {
    padding: 0 14px;
    max-width: 100%;
    font-size: 15px;
  }
  .output:hover {
    background: var(--hover);
  }
  .output:active {
    background: var(--press);
  }
</style>
