<script lang="ts">
  // The volume of the device playing: a speaker glyph and a slider. `ends`: the quiet speaker before the
  // slider and the loud one after it, as the full player's; `mute`: the speaker a button that mutes, and
  // again brings back the level it had, as the player bar's. A phone's Jam shows just the speaker.
  import { wheel } from "./wheel";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";

  let { ends = false, mute = false, speakerOnly = false }: { ends?: boolean; mute?: boolean; speakerOnly?: boolean } = $props();
  const guest = $derived(remote.jamAudio);
  const watching = $derived(guest && remote.jam?.listening !== "Playing");
  const level = $derived(player.now?.volume ?? 1);
  const glyph = $derived(watching || level === 0 ? "sound-off" : level < 0.5 ? "sound-low" : "sound-high");
  const label = $derived(guest ? (watching || level === 0 ? W.jamUnmute : W.jamMute) : W.volume);
  /** The level before a mute. */
  let before = 1;
  function set(v: number) {
    if (guest && v === 0) void remote.listen(false);
    else void player.control("volume", v);
  }
  function toggle() {
    // Muting a guest ends the local stream without changing the saved volume or pausing the host.
    if (watching) {
      void remote.listen(true);
      if (level === 0) set(before);
      return;
    }
    if (level > 0) {
      before = level;
      set(0);
    } else set(before || 1);
  }
</script>

<div class="vol" class:mute class:guest use:wheel={(steps) => !watching && void player.control("wheel_volume", steps)}>
  {#if mute || guest}
    <button class="glyph" class:quiet={!guest} class:jam-speaker={guest} aria-label={label} title={label} onclick={toggle}><Icon name={glyph} /></button>
  {:else}
    <Icon name={ends ? "sound-low" : glyph} />
  {/if}
  {#if !speakerOnly && !watching}
    <input class="range" type="range" min="0" max="1" step="0.01" value={level} style:--v="{level * 100}%" aria-label={W.volume} oninput={(e) => set(Number(e.currentTarget.value))} />
  {/if}
  {#if ends && !guest}<Icon name="sound-high" />{/if}
</div>

<style>
  .vol {
    display: flex;
    align-items: center;
    gap: 7px;
    width: 110px;
    color: var(--ink2);
  }
  .vol :global(.icon) {
    width: 20px;
    height: 20px;
  }
  .mute {
    width: auto;
    gap: 4px;
  }
  .guest {
    width: auto;
    justify-content: center;
  }
  .guest.mute input {
    order: -1;
  }
  .mute input {
    width: 84px;
    flex: none;
  }
  input {
    flex: 1;
    min-width: 0;
  }
</style>
