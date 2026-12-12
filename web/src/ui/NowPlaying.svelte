<script lang="ts">
  // The full player. On a wide screen, as the desktop's: the cover, the song, the seek bar, the controls
  // and the volume in the middle of the left half; in the right half, with nothing round it, the devices,
  // the lyrics or the queue (with the jam over it) under their tabs, one always showing. On a phone the
  // cover, the song and the controls, the pane in the cover's place. It wears the season's paper dyed with
  // the cover, the cover blurred behind it (not in Midnight). A right click on the cover or the song opens
  // the song's menu.
  import { player } from "../state/player.svelte";
  import { songMenu } from "../state/menus";
  import { goItem, itemHref, type ItemPage } from "../state/route.svelte";
  import { looks, RECOLOR_MS, worn } from "../state/theme.svelte";
  import { beside, pointer, ui, type Pane } from "../state/ui.svelte";
  import { remote } from "../state/remote.svelte";
  import { W } from "../words";
  import Controls from "./Controls.svelte";
  import Cover from "./Cover.svelte";
  import Sleeve from "./Sleeve.svelte";
  import Seal from "./Seal.svelte";
  import Icon from "./Icon.svelte";
  import OutputButton, { kindGlyph } from "./OutputButton.svelte";
  import Seek from "./Seek.svelte";
  import PaneView from "./PaneView.svelte";
  import PanelTabs from "./PanelTabs.svelte";
  import Volume from "./Volume.svelte";
  import { coverLook, type CoverLook } from "../state/coverLook";
  import { fade } from "svelte/transition";

  const s = $derived(player.song!);
  const n = $derived(player.now);
  // `s` is new on every refresh; the cover's address compares by value.
  const cover = $derived(s.cover);
  /** On a wide screen something is always beside the cover: the lyrics unless another was picked. */
  const pane = $derived<Pane | null>(ui.pane ?? (ui.wide ? "lyrics" : null));
  const close = () => {
    ui.full = false;
    ui.pane = null;
  };
  /** A name's page, opened from the player: it takes the player's step in the history (`go`). */
  const leave = (e: MouseEvent, top: ItemPage, id: string) => {
    e.preventDefault();
    ui.pane = null;
    goItem(top, id, s);
  };
  const menu = (e: MouseEvent) => {
    e.preventDefault();
    void songMenu(s, pointer(e), { inPlayer: true });
  };

  // The cover's colors and wash; the season's until they come.
  let look = $state<CoverLook | null>(null);
  /** The look last changed for the paper under the same cover (the appearance), not for another song's. */
  let recolored = $state(false);
  $effect(() => {
    void looks.rev;
    const src = cover;
    let gone = false;
    const wear = (l: CoverLook | null) => {
      if (gone) return;
      recolored = look?.cover === src;
      look = l;
    };
    if (src) void coverLook(src).then(wear);
    else wear(null);
    return () => (gone = true);
  });
  /** Draws a wash into its canvas. */
  function paint(canvas: HTMLCanvasElement, w: ImageData) {
    canvas.width = w.width;
    canvas.height = w.height;
    canvas.getContext("2d")?.putImageData(w, 0, 0);
  }
  const still = () => document.documentElement.classList.contains("still");
</script>

<div class="full tinted recolors" class:wide={ui.wide} class:paned={!!pane} class:queued={pane === "queue"} role="dialog" aria-modal="true" aria-label={s.title} id="full" style={look?.vars ?? worn.vars}>
  <!-- The next song's wash fades in over the last one's, as the desktop's two layers cross; the same
       cover's dyed on new paper crosses as the colors do. -->
  {#key look?.wash}{#if look?.wash}<canvas class="wash" use:paint={look.wash} transition:fade={{ duration: still() ? 0 : recolored ? RECOLOR_MS : 800 }} aria-hidden="true"></canvas>{/if}{/key}
  <button class="close" aria-label={W.back} title={W.back} onclick={close}><Icon name="arrow-left" /></button>
  {#if ui.wide}
    <section class="left">
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="art" class:held={!player.playing} oncontextmenu={menu}><Cover src={s.cover} radius="var(--r-cover)" /><Sleeve song={s.key} /></div>
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="title-row" oncontextmenu={menu}>
        <span class="title clip">{s.title}</span>
        {#if !n?.asks}<Seal what="song" id={s.id} source={s.source} on={!!s.starred} />{/if}
      </div>
      <div class="line clip">
        {#if s.artistId}<a href={itemHref("artist", s.artistId, s)} onclick={(e) => leave(e, "artist", s.artistId!)}>{s.artist}</a>{:else}{s.artist}{/if}{#if s.album || s.albumId}<span class="album">&nbsp;— {#if s.albumId}<a href={itemHref("album", s.albumId, s)} onclick={(e) => leave(e, "album", s.albumId!)}>{s.album || W.single}</a>{:else}{s.album}{/if}</span>{/if}
      </div>
      {#if n?.device}
        <button class="there" onclick={() => (ui.pane = "devices")}><Icon name={kindGlyph[n.deviceKind ?? ""] ?? "computer"} />{W.playingOn(n.device)}</button>
      {/if}
      {#if player.held}<button class="badge held" onclick={() => player.unhold()}>{W.tapToPlay}</button>{/if}
      <div class="seek"><Seek mixing={n?.mixing ? W.autoMix : ""} /></div>
      <div class="transport"><Controls big /></div>
      <div class="volume"><Volume ends /></div>
    </section>
    <div class="tabs"><PanelTabs current={pane} pick={(p) => (ui.pane = p)} /></div>
    <section class="side {pane}">{#if pane}<PaneView {pane} look="full" />{/if}</section>
  {:else}
    <section class="main">
      {#if !pane}
        <div class="art" class:held={!player.playing}><Cover src={s.cover} radius="var(--r-card)" /><Sleeve song={s.key} /></div>
      {:else}
        <!-- The queue shows the song playing as its own first row, and the song's name stays under it, as on
             Android; another pane keeps the song at its head. -->
        {#if pane !== "queue"}
          <div class="small-head">
            <div class="small-art"><Cover src={s.cover} /></div>
            <div class="clip"><div class="clip title-s">{s.title}</div><div class="sub clip">{s.artist}</div></div>
          </div>
        {/if}
        <div class="pane-phone"><PaneView {pane} /></div>
      {/if}
      <div class="phone-title">
        <div class="names">
          <span class="name clip">{s.title}</span>
          {#if s.artistId}<a class="artist clip" href={itemHref("artist", s.artistId, s)} onclick={(e) => leave(e, "artist", s.artistId!)}>{s.artist}</a>{:else}<span class="artist clip">{s.artist}</span>{/if}
        </div>
        {#if !n?.asks}<Seal what="song" id={s.id} source={s.source} on={!!s.starred} />{/if}
        <button class="glyph" aria-label={W.more} title={W.more} onclick={(e) => void songMenu(s, beside(e), { inPlayer: true })}><Icon name="more-horiz" /></button>
      </div>
      <Seek />
      <div class="badges">
        {#if !n?.asks}<OutputButton named />{/if}
        {#if n?.mixing}<span class="badge">{W.autoMix}</span>{/if}
        {#if n?.jam}<span class="badge">{W.jam}</span>{/if}
        {#if player.held}<button class="badge held" onclick={() => player.unhold()}>{W.tapToPlay}</button>{/if}
      </div>
      <Controls big />
      <nav class="pane-tabs">
        {#each [["lyrics", "quote-message", W.lyrics], ["devices", "computer", W.devices], ["queue", "playlist", W.queue]] as [p, icon, label] (p)}
          {#if p !== "devices" || remote.devices.on}
            <button class="glyph quiet" class:on={pane === p} aria-pressed={pane === p} aria-label={label} title={label} data-pane={p} onclick={() => (ui.pane = ui.pane === p ? null : (p as Pane))}><Icon name={icon} /></button>
          {/if}
        {/each}
      </nav>
    </section>
  {/if}
</div>

<style>
  .full {
    position: fixed;
    inset: 0;
    z-index: 40;
    background: var(--page);
    color: var(--ink);
    overflow: hidden;
    animation: shown 300ms ease-out;
  }
  @keyframes shown {
    from {
      opacity: 0;
    }
  }
  /* The cover blurred, behind everything; drawn small and stretched, as it is already soft. */
  .wash {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    pointer-events: none;
  }
  .close {
    position: absolute;
    top: 8px;
    left: 8px;
    z-index: 1;
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    border-radius: 50%;
    background: color-mix(in srgb, var(--page) 60%, transparent);
    border: 1px solid var(--outline);
    color: var(--ink);
  }
  .close :global(.icon) {
    width: 20px;
    height: 20px;
  }
  .clip {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* Wide: the cover and the controls centred in the left half, as tall as they are. The cover shrinks
     with the window; the column keeps at least the transport's width (36 + 50 + 76 + 50 + 36), the cover
     centred over it, so the controls and the seek bar never get narrower than the transport. */
  .left {
    --side: min(460px, 100vh - 366px, 50vw - 120px);
    --column: max(var(--side), 248px);
    position: absolute;
    left: calc(25vw - var(--column) / 2);
    top: 50%;
    width: var(--column);
    transform: translateY(max(-50%, 64px - 50vh));
    display: flex;
    flex-direction: column;
    animation: rise 420ms cubic-bezier(0.2, 0.9, 0.3, 1);
  }
  @keyframes rise {
    from {
      translate: 0 30px;
    }
  }
  .wide .art {
    width: var(--side);
    align-self: center;
    margin-bottom: 26px;
    cursor: default;
  }
  .art {
    position: relative;
    transition: transform 500ms cubic-bezier(0.3, 1.35, 0.6, 1);
  }
  .art.held {
    transform: scale(0.9);
  }
  .title-row {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  /* Large Literata over the artist and album, as Android's player names the song. */
  .title {
    flex: 1;
    min-width: 0;
    font-family: var(--display);
    font-size: 28px;
    font-weight: 700;
    letter-spacing: -0.4px;
    line-height: 36px;
  }
  .title-row :global(.seal) {
    width: 36px;
    height: 36px;
    min-width: 36px;
    margin: -4px -4px -4px 0;
    color: var(--ink);
  }
  .title-row :global(.seal .icon) {
    width: 28px;
    height: 28px;
  }
  .title-row :global(.seal.on) {
    color: var(--accent);
  }
  .line {
    font-size: 15px;
    line-height: 21px;
    color: color-mix(in srgb, var(--ink) 60%, transparent);
  }
  .album {
    color: color-mix(in srgb, var(--ink) 45%, transparent);
  }
  .line a:hover {
    color: var(--ink);
  }
  .there {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-top: 6px;
    font-size: 12px;
    font-weight: 600;
    color: var(--ink);
    align-self: flex-start;
  }
  .there :global(.icon) {
    width: 15px;
    height: 15px;
  }
  .badge {
    font-size: 12px;
    font-weight: 600;
    color: var(--ink2);
  }
  .badge.held {
    color: var(--accent);
    align-self: flex-start;
    margin-top: 6px;
  }
  .seek {
    margin-top: 20px;
  }
  .seek :global(.track) {
    height: 5px;
    border-radius: 3px;
  }
  .seek :global(.times) {
    padding-top: 4px;
    font-size: 10px;
  }
  .transport {
    margin-top: 16px;
  }
  .transport :global(.controls.big) {
    justify-content: space-between;
    gap: 0;
  }
  .volume {
    margin-top: 14px;
  }
  .volume :global(.vol) {
    width: 100%;
  }
  /* The right half: the tabs, then what they show, with nothing round it. */
  .full.wide {
    --panel-x: calc(50vw + 29px);
    --toolbar-y: 12px;
  }
  .wide .close {
    top: var(--toolbar-y);
    left: 16px;
    background: transparent;
    border: none;
  }
  .wide .close:hover {
    background: var(--hover);
  }
  .tabs {
    position: absolute;
    left: calc(var(--panel-x) - 12px);
    top: var(--toolbar-y);
  }
  .side {
    position: absolute;
    left: calc(var(--panel-x) - 8px);
    right: 60px;
    top: 64px;
    bottom: 32px;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .side.lyrics {
    left: var(--panel-x);
    right: 120px;
    top: 48px;
    bottom: 56px;
  }
  .side.queue {
    left: calc(var(--panel-x) - 7px);
    padding-right: 12px;
    bottom: 70px;
  }

  /* A phone: the cover, the song, the controls; the pane in the cover's place. */
  .full:not(.wide) {
    display: flex;
    justify-content: center;
    padding: 56px var(--gutter) calc(16px + env(safe-area-inset-bottom));
  }
  .main {
    position: relative;
    width: 100%;
    max-width: 420px;
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-height: 0;
  }
  .main .art {
    width: 100%;
    max-width: min(420px, 52vh);
    margin: auto auto 8px;
  }
  .small-head {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .small-art {
    width: 56px;
    flex: none;
  }
  .title-s {
    font-weight: 600;
  }
  .pane-phone {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow-y: auto;
    margin: 0 calc(-1 * var(--gutter));
    padding: 0 var(--gutter);
  }
  .paned:not(.queued) .phone-title {
    display: none;
  }
  .phone-title {
    display: flex;
    align-items: center;
    gap: 2px;
    margin-right: -8px;
  }
  .names {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .name {
    font: 700 24px/1.25 var(--display);
    letter-spacing: -0.3px;
  }
  .artist {
    font-size: 17px;
    font-weight: 500;
    color: color-mix(in srgb, var(--ink) 60%, transparent);
  }
  .phone-title :global(.seal) {
    color: var(--ink);
  }
  .phone-title :global(.seal.on) {
    color: var(--accent);
  }
  .phone-title :global(.icon) {
    width: 26px;
    height: 26px;
  }
  .badges {
    display: flex;
    gap: 10px;
    justify-content: center;
    align-items: center;
    min-height: 32px;
    margin: -6px 0 -4px;
  }
  .badges :global(.output.named) {
    height: 32px;
    font-size: 14px;
  }
  .badges :global(.output .icon) {
    width: 20px;
    height: 20px;
  }
  .pane-tabs {
    display: flex;
    justify-content: space-around;
    margin-top: auto;
    padding-top: 6px;
  }
</style>
