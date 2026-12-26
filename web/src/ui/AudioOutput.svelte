<script lang="ts">
  import { player } from "../state/player.svelte";
  import { beside, ui, type Item } from "../state/ui.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";

  let { away }: { away: boolean } = $props();
  // Only list outputs this origin can use. Never ask for a microphone to reveal speaker names.
  const media = navigator.mediaDevices as (MediaDevices & { selectAudioOutput?(): Promise<MediaDeviceInfo> }) | undefined;
  const supported = media && typeof AudioContext !== "undefined" && "setSinkId" in AudioContext.prototype;
  const canChoose = $derived(!!supported && !!(media?.selectAudioOutput || player.outputs?.length || player.output));
  let button = $state<HTMLButtonElement>();
  const expanded = $derived(!!button && ui.open?.picker === button);
  const name = $derived(player.output?.label || W.systemDefault);
  $effect(() => {
    if (!supported || player.output) return;
    // A named route is watched by the player even while this pane is closed.
    const refresh = () => void player.readOutputs();
    refresh();
    media.addEventListener("devicechange", refresh);
    return () => media.removeEventListener("devicechange", refresh);
  });

  // A handoff or a device change invalidates the available choices.
  $effect(() => {
    if (!expanded) return;
    const menu = ui.open;
    void player.outputs;
    if (away || !canChoose) ui.open = null;
    return () => { if (ui.open === menu) ui.open = null; };
  });

  async function choose() {
    try {
      const device = await media?.selectAudioOutput?.();
      if (device) {
        await player.setOutput(device.deviceId === "default" ? null : device);
        void player.readOutputs();
      }
    } catch (e) {
      if (!(e instanceof DOMException && (e.name === "NotAllowedError" || e.name === "AbortError"))) ui.say(W.outputFailed);
    }
  }

  function open(e: MouseEvent) {
    if (expanded) {
      ui.open = null;
      return;
    }
    const option = (x: MediaDeviceInfo | null): Item => ({
      label: x?.label || W.systemDefault,
      chosen: !player.outputMissing && x?.deviceId === player.output?.deviceId,
      run: () => player.setOutput(x),
    });
    const groups = [[option(null), ...(player.outputs ?? []).map(option)]];
    if (media?.selectAudioOutput) groups.push([{ label: W.chooseOutput, icon: "plus", run: choose }]);
    ui.open = { picker: button, at: beside(e), tools: [], groups };
  }
</script>

<button class="audio-output" id="audio-output" aria-haspopup={canChoose ? "menu" : undefined} aria-expanded={canChoose ? expanded : undefined}
  bind:this={button}
  title={name} disabled={away || !canChoose || player.switchingOutput} onclick={open}>
  <Icon name="sound-high" />
  <span class="label">{W.audioOutput}</span>
  <span class="value clip">{away ? W.outputHere : name}</span>
  {#if !away && canChoose}<Icon name="nav-arrow-down" />{/if}
</button>
{#if !away && (player.outputMissing || (!canChoose && (!supported || player.outputs)))}
  <p class="sub" role="status">{player.outputMissing ? W.outputLost : W.outputSettings}</p>
{/if}

<style>
  .audio-output {
    display: flex;
    align-items: center;
    gap: 13px;
    width: 100%;
    padding: 0 15px;
    min-height: 48px;
    text-align: left;
    border-radius: 0;
    font-size: 13px;
  }
  .audio-output:enabled:hover { background: var(--hover); }
  .audio-output:enabled:active { background: var(--press); }
  .audio-output:disabled { cursor: default; }
  .audio-output :global(.icon) { width: 18px; height: 18px; flex: none; }
  .label { font-weight: 600; }
  .value { margin-left: auto; color: var(--ink2); max-width: 48%; }
  .sub { margin: -4px 15px 10px 46px; color: var(--ink2); font-size: 12px; }
</style>
