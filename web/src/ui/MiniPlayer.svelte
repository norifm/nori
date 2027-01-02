<script lang="ts">
  // A phone's mini player, over the tabs in the one outline: the cover, what plays, where it plays, the
  // seal and play or pause. A click opens the full player. No progress bar: it would tick for as long as
  // the page is open.
  import { player } from "../state/player.svelte";
  import { ui } from "../state/ui.svelte";
  import { remote } from "../state/remote.svelte";
  import { isolate, W } from "../words";
  import Controls from "./Controls.svelte";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import OutputButton from "./OutputButton.svelte";
  import Seal from "./Seal.svelte";
  import Volume from "./Volume.svelte";

  const s = $derived(player.song!);
  const n = $derived(player.now);
</script>

<div class="mini">
  <button id="mini" aria-label="{W.nowPlayingBar} · {isolate(s.title)} · {isolate(s.artist)}" onclick={() => (ui.full = true)}>
    <span class="art"><Cover src={s.cover} /></span>
    <span class="text">
      <span class="title clip">{s.title}</span>
      <span class="line clip">{remote.guestAudio === "HostPaused" ? W.jamHostPaused : remote.jam?.musicWaits ? W.waitingForServer : s.station && s.album ? `${isolate(s.artist)} · ${isolate(s.album)}` : s.artist}</span>
    </span>
  </button>
  {#if !n?.asks}
    <OutputButton />
    {#if !s.unsealed}<Seal what="song" id={s.id} source={s.source} on={!!s.starred} />{/if}
  {/if}
  {#if remote.adminSpeaker}<Volume speakerOnly />{/if}
  {#if remote.guestAudio || !remote.can("playPause")}
    <button class="glyph" aria-label={W.jam} onclick={() => (ui.jam = "jam")}><Icon name="community" /></button>
  {/if}
  {#if remote.guestAudio}
    <Controls ends={false} />
  {:else if remote.can("playPause")}
    <button class="glyph" aria-label={player.playing ? W.pause : W.play} onclick={() => void player.control("toggle")}>
      <Icon name={player.playing ? "pause-solid" : "play-solid"} />
    </button>
  {/if}
</div>

<style>
  .mini {
    display: flex;
    align-items: center;
    padding-right: 4px;
  }
  #mini {
    display: flex;
    align-items: center;
    flex: 1;
    min-width: 0;
    padding: 8px 0 8px 8px;
    border-radius: var(--r-tile);
    text-align: left;
    outline-offset: -2px;
  }
  .art {
    width: 40px;
    flex: none;
  }
  .text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    padding: 0 11px;
  }
  .title {
    font-weight: 600;
    font-size: 16px;
    line-height: 21px;
  }
  .line {
    font-size: 13px;
    line-height: 17px;
    color: var(--ink2);
  }
  .mini :global(.output),
  .mini :global(.seal) {
    color: var(--idle);
  }
  .mini :global(.output.lit) {
    color: var(--ink);
  }
  .mini :global(.seal.on) {
    color: var(--accent);
  }
  /* The line glyphs (where it plays, the seal) one size, so their lines match; play and pause, solid, larger. */
  .mini :global(.output .icon),
  .mini :global(.seal .icon) {
    width: 22px;
    height: 22px;
  }
  .glyph :global(.icon) {
    width: 26px;
    height: 26px;
  }
</style>
