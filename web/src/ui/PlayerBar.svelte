<script lang="ts">
  // The player bar on a wide screen, as the desktop's player pill: one outline along the bottom. The song
  // on the left (its cover opens the full player, a right click its menu); shuffle, previous, play, next
  // and repeat with the seek bar under them in the middle; on the right, together at its end, the seal, where
  // it plays, the lyrics and the queue (each opening the side sheet, lit while it shows) and the volume. A narrow bar gives way in turn: the volume, the
  // transport's place in the middle, the song's words (its cover stays), then the seek bar's length.
  import { player } from "../state/player.svelte";
  import { songMenu } from "../state/menus";
  import { itemHref } from "../state/route.svelte";
  import { pointer, ui, type Pane } from "../state/ui.svelte";
  import { remote } from "../state/remote.svelte";
  import { isolate, W } from "../words";
  import Controls from "./Controls.svelte";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import OutputButton from "./OutputButton.svelte";
  import Seal from "./Seal.svelte";
  import Seek from "./Seek.svelte";
  import Volume from "./Volume.svelte";

  const s = $derived(player.song);
  const n = $derived(player.now);
  const panes: [Pane, string, string][] = [
    ["lyrics", "quote-message", W.lyrics],
    ["queue", "playlist", W.queue],
  ];
  /** The pane showing: the full player's while it is open, else the side sheet's. */
  const showing = $derived(ui.full ? ui.pane : ui.side);
</script>

<footer class="bar chrome" id="bar" aria-label={W.nowPlayingBar}>
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="song" oncontextmenu={(e) => s && (e.preventDefault(), void songMenu(s, pointer(e), { inPlayer: true }))}>
    {#if s}
      <button class="art" aria-label={s.title} onclick={() => (ui.full = true)}><Cover src={s.cover} radius="14px" /></button>
      <div class="text">
        <span class="title clip">{s.title}</span>
        {#if remote.jam?.call && !remote.callsShown && !remote.asked.length}<button class="held clip" onclick={() => (ui.jam = "jam")}>{W.jamCall(remote.jam.call)}</button>{:else}
        <span class="sub clip">
          {#if remote.guestAudio === "HostPaused"}{W.jamHostPaused}{:else if remote.jam?.musicWaits}{W.waitingForServer}{:else}
          {@const artist = s.albumId || (s.station && s.album) || n?.mixing ? isolate(s.artist) : s.artist}
          {#if s.artistId}<a href={itemHref("artist", s.artistId, s)}>{artist}</a>{:else}{artist}{/if}{#if s.albumId}&nbsp;·&nbsp;<a href={itemHref("album", s.albumId, s)}>{isolate(s.album)}</a>{:else if s.station && s.album}&nbsp;·&nbsp;{isolate(s.album)}{/if}{#if n?.mixing}&nbsp;·&nbsp;{W.autoMix}{/if}
          {/if}
        </span>
        {/if}
        {#if player.held}<button class="held" onclick={() => player.unhold()}>{W.tapToPlay}</button>{/if}
      </div>
    {:else}
      <div class="art"><Cover radius="14px" /></div>
      <span class="title">{W.nothingPlaying}</span>
    {/if}
  </div>
  <div class="middle">
    <Controls />
    <Seek inline covered={ui.full} />
  </div>
  <div class="right" class:guest={!!remote.jam?.audio}>
    {#if s && !s.unsealed && !n?.asks}<Seal what="song" id={s.id} source={s.source} on={!!s.starred} />{/if}
    <span class="output-slot" class:on={ui.output}><OutputButton named={!!n?.deviceKind} /></span>
    {#each panes as [pane, icon, label] (pane)}
      <button class="glyph quiet" class:on={showing === pane} data-hint aria-label={label} aria-pressed={showing === pane} data-pane={pane} onclick={() => ui.show(pane)}><Icon name={icon} /></button>
    {/each}
    {#if remote.can("volume") || remote.adminSpeaker}<Volume mute />{/if}
  </div>
</footer>

<style>
  .bar {
    position: fixed;
    left: var(--chrome-x);
    bottom: 12px;
    width: var(--chrome-w);
    container: bar / inline-size;
    height: 64px;
    z-index: 30;
    display: grid;
    /* Equal sides, so the transport sits in the middle whatever the song is called, while the buttons fit in
       one; past that the song's side gives them their room down to its cover, then the seek bar shortens. */
    grid-template-columns: minmax(52px, 1fr) minmax(216px, clamp(260px, 34%, 420px)) minmax(max-content, 1fr);
    align-items: center;
    gap: 12px;
    /* The cover sits 6px in; the corner is its 14px corner plus that. */
    padding: 0 12px 0 6px;
    border-radius: 20px;
    border: 1px solid var(--chrome);
  }
  .song {
    container: song / inline-size;
    display: flex;
    align-items: center;
    gap: 10px;
    min-width: 0;
  }
  /* The song's words go where they would say too little. */
  @container song (max-width: 157px) {
    .text,
    .song > .title {
      display: none;
    }
  }
  .art {
    width: 52px;
    flex: none;
  }
  .text {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .title {
    font-size: 13px;
    font-weight: 600;
    line-height: 18px;
  }
  .sub {
    color: var(--ink2);
    font-size: 12px;
    line-height: 16px;
  }
  .sub a:hover {
    color: var(--ink);
  }
  .held {
    font-size: 12px;
    font-weight: 600;
    line-height: 16px;
    text-align: left;
    color: var(--accent);
  }
  .middle {
    display: flex;
    flex-direction: column;
    align-items: stretch;
    padding-top: 3px;
  }
  .middle :global(.inline) {
    gap: 8px;
    margin-top: -3px;
  }
  .middle :global(.time) {
    font-size: 11px;
    min-width: 34px;
    text-align: center;
  }
  .middle :global(.track) {
    height: 3px;
  }
  /* As the desktop's: a 3 px track that grows to 5 under the pointer, its playhead a 4 px dot grown to 12. */
  .middle :global(.bar:hover .track),
  .middle :global(.bar:active .track) {
    height: 5px;
  }
  .middle :global(.run::after) {
    width: 4px;
    height: 4px;
    right: -2px;
    top: calc(50% - 2px);
  }
  .middle :global(.bar:hover .run::after),
  .middle :global(.bar:active .run::after) {
    transform: scale(3);
  }
  .right {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 2px;
  }
  .right :global(.glyph),
  .right :global(.output) {
    width: 34px;
    min-width: 34px;
    height: 34px;
  }
  /* Every line glyph here one size (the seal's too), so their lines match. */
  .right :global(.icon),
  .right :global(.output .icon) {
    width: 20px;
    height: 20px;
  }
  .right :global(.seal:not(.on)) {
    color: var(--idle);
  }
  .output-slot :global(.output.named) {
    padding: 0;
  }
  @container bar (min-width: 1000px) or (720px <= width < 900px) {
    .output-slot :global(.output.named) {
      width: 130px;
      gap: 6px;
      padding: 0 6px;
      font-size: 13px;
    }
  }
  @container bar (width < 720px) or (900px <= width < 1000px) {
    .output-slot :global(.output span.clip) { display: none; }
  }
  @container bar (1000px <= width < 1100px) {
    .right :global(.vol .range) { width: 48px; }
  }
  .output-slot.on :global(.output) {
    color: var(--accent);
  }
  .right :global(.vol) {
    margin-left: 4px;
  }
  /* The volume as the desktop's: a bar in a tenth of the ink, filled with the ink, no knob. */
  .right :global(.vol .range) {
    background: linear-gradient(to right, var(--ink) var(--v, 0%), color-mix(in srgb, var(--ink) 10%, transparent) var(--v, 0%)) center / 100% 3px no-repeat;
  }
  .right :global(.vol .range::-webkit-slider-thumb) {
    background: transparent;
    box-shadow: none;
  }
  .right :global(.vol .range::-moz-range-thumb) {
    background: transparent;
  }
  /* A listener has room for local volume even with the queue open. */
  @container bar (max-width: 899px) {
    .right:not(.guest) :global(.vol) {
      display: none;
    }
  }
</style>
