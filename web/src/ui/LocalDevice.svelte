<script lang="ts">
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { beside, ui, type Item } from "../state/ui.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";
  import PanelRow from "./PanelRow.svelte";

  let { active, detail }: { active: boolean; detail: string } = $props();
  // Core says Playing while another device plays too, even with the music here paused.
  const playing = $derived(detail === "Playing" && player.now?.state === "Playing" ? player.now.song?.title : undefined);
  // Only list outputs this origin can use. Never ask for a microphone to reveal speaker names.
  const media = navigator.mediaDevices as (MediaDevices & { selectAudioOutput?(): Promise<MediaDeviceInfo> }) | undefined;
  const supported = media && typeof AudioContext !== "undefined" && "setSinkId" in AudioContext.prototype;
  const canChoose = $derived(!!supported && !!(media?.selectAudioOutput || player.outputs?.length || player.output));
  let button = $state<HTMLButtonElement>();
  const expanded = $derived(!!button && ui.open?.picker === button);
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
    if (!active || !canChoose) ui.open = null;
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

  function click(e: MouseEvent) {
    if (!active) return void remote.pick("");
    if (!canChoose) return ui.say(W.outputSettings);
    if (player.switchingOutput) return;
    if (expanded) {
      ui.open = null;
      return;
    }
    button = e.currentTarget as HTMLButtonElement;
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

{#snippet chevron()}<Icon name="nav-arrow-down" />{/snippet}
<PanelRow icon="globe" title={W.thisBrowser} sub={active ? player.output?.label || (playing && W.devicePlaying(playing)) : detail === "Bring" ? W.moveHere : ""} lit={active} data-device=""
  aria-haspopup={active && canChoose ? "menu" : undefined} aria-expanded={active && canChoose ? expanded : undefined}
  aria-description={active ? (canChoose ? W.audioOutput : W.outputSettings) : undefined}
  onclick={click} end={active && canChoose ? chevron : undefined} />
{#if active && player.outputMissing}<p class="sub" role="status">{W.outputLost}</p>{/if}

<style>
  .sub { margin: 4px 8px 8px 42px; color: var(--ink2); font-size: 12px; }
</style>
