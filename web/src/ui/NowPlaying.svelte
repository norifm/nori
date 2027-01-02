<script lang="ts">
  // The full player. On a wide screen, as the desktop's: the cover, the song, the seek bar, the controls
  // and the volume in the middle of the left half; in the right half, with nothing round it, the devices, the lyrics
  // or the queue (with the jam over it) under their tabs, one always showing. On a phone the
  // cover, the song and the controls, the pane in the cover's place. It wears the season's paper dyed with
  // the cover, the cover blurred behind it (not in Midnight). A right click on the cover or the song opens
  // the song's menu.
  import { player } from "../state/player.svelte";
  import { songMenu } from "../state/menus";
  import { goItem, itemHref, type ItemPage } from "../state/route.svelte";
  import { looks, RECOLOR_MS, worn } from "../state/theme.svelte";
  import { beside, pointer, ui, type Pane } from "../state/ui.svelte";
  import { motion, still } from "./motion";
  import { remote } from "../state/remote.svelte";
  import { W } from "../words";
  import Controls from "./Controls.svelte";
  import Cover from "./Cover.svelte";
  import Sleeve from "./Sleeve.svelte";
  import Seal from "./Seal.svelte";
  import Icon from "./Icon.svelte";
  import OutputButton from "./OutputButton.svelte";
  import Seek from "./Seek.svelte";
  import MixSheet from "./MixSheet.svelte";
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
  // The transition planned or heard here, which the word under the seek bar opens over the player.
  const plan = $derived(n && !n.device && !n.jam && !s.station && !player.held && !player.outputMissing ? n.mix : null);
  const mixOpen = $derived(ui.mix && !!plan);
  let word = $state<HTMLButtonElement>();
  let back = $state<HTMLButtonElement>();
  $effect(() => {
    if (!plan) ui.mix = false;
  });
  // However it closes, the focus returns to the word, or to Back once no transition is left to name.
  $effect(() => {
    if (mixOpen) return () => (word ?? back)?.focus();
  });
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
</script>

<!-- Between the times under the seek bar: the transition planned out of the song or heard, which opens it. -->
{#snippet transition()}
  {#if plan}
    <button
      class="mix"
      class:live={plan.live}
      bind:this={word}
      aria-haspopup="dialog"
      data-hint={W.seeMix}
      in:fade={{ duration: still() ? 0 : motion.fadeMs }}
      onclick={() => (ui.mix = true)}
    ><Icon name="sine-wave" />{plan.live ? W.mixing : W.mix}</button>
  {:else if ui.wide && n?.mixing && !n.mix}
    <span class="mix">{W.autoMix}</span>
  {/if}
{/snippet}

<div class="full tinted recolors" class:wide={ui.wide} class:paned={!!pane} class:queued={pane === "queue"} role="dialog" aria-modal="true" aria-label={s.title} id="full" style={look?.vars ?? worn.vars}>
  <!-- The next song's wash fades in over the last one's, as the desktop's two layers cross; the same
       cover's dyed on new paper crosses as the colors do. -->
  {#key look?.wash}{#if look?.wash}<canvas class="wash" use:paint={look.wash} transition:fade={{ duration: still() ? 0 : recolored ? RECOLOR_MS : 800 }} aria-hidden="true"></canvas>{/if}{/key}
  <button class="close" bind:this={back} aria-label={W.back} data-hint onclick={close}><Icon name="arrow-left" /></button>
  {#if ui.wide}
    <section class="left">
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="art" oncontextmenu={menu}><Cover src={s.cover} radius="var(--r-cover)" /><Sleeve song={s.key} /></div>
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="title-row" oncontextmenu={menu}>
        <span class="title clip descends">{s.title}</span>
        {#if !s.unsealed && !n?.asks}<Seal what="song" id={s.id} source={s.source} on={!!s.starred} />{/if}
      </div>
      <div class="line">
        {#if s.artistId}<a class="artist clip" href={itemHref("artist", s.artistId, s)} onclick={(e) => leave(e, "artist", s.artistId!)}>{s.artist}</a>{:else if s.artist}<span class="artist clip">{s.artist}</span>{/if}{#if s.album || s.albumId}<span class="album">{#if s.artist}<span class="dash">&nbsp;—&nbsp;</span>{/if}{#if s.albumId}<a class="clip" href={itemHref("album", s.albumId, s)} onclick={(e) => leave(e, "album", s.albumId!)}>{s.album || W.single}</a>{:else}<span class="clip">{s.album}</span>{/if}</span>{/if}
      </div>
      <OutputButton named />
      {#if player.held}<button class="badge held" onclick={() => player.unhold()}>{W.tapToPlay}</button>{/if}
      <div class="seek"><Seek middle={transition} /></div>
      <div class="transport" class:local={!!remote.guestAudio}><Controls big /></div>
      {#if remote.guestAudio || remote.can("volume") || remote.adminSpeaker}
        <div class="volume" class:local={!!remote.guestAudio}>
          {#if remote.guestAudio === "HostPaused"}
            <span class="badge">{W.jamHostPaused}</span>
          {:else if remote.can("volume") || remote.adminSpeaker}
            <Volume ends />
          {/if}
        </div>
      {/if}
    </section>
    <div class="tabs"><PanelTabs current={pane} pick={(p) => (ui.pane = p)} /></div>
    <section class="side {pane}">{#if pane}<PaneView {pane} look="full" />{/if}</section>
  {:else}
    <section class="main">
      {#if !pane}
        <div class="art-space">
          <div class="art">
            {#key cover}
              <div class="sleeve soft-edge" transition:fade={{ duration: still() ? 0 : motion.moveMs }}><Cover src={cover} radius="0" /></div>
            {/key}
            <Sleeve song={s.key} />
          </div>
        </div>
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
          <span class="name clip descends">{s.title}</span>
          {#if s.artistId}<a class="artist clip" href={itemHref("artist", s.artistId, s)} onclick={(e) => leave(e, "artist", s.artistId!)}>{s.artist}</a>{:else}<span class="artist clip">{s.artist}</span>{/if}
          {#if s.albumId}<a class="album clip" href={itemHref("album", s.albumId, s)} onclick={(e) => leave(e, "album", s.albumId!)}>{s.album || W.single}</a>{:else if s.album}<span class="album clip">{s.album}</span>{/if}
        </div>
        {#if !s.unsealed && !n?.asks}<Seal what="song" id={s.id} source={s.source} on={!!s.starred} />{/if}
        <button class="glyph" aria-label={W.more} data-hint onclick={(e) => void songMenu(s, beside(e), { inPlayer: true })}><Icon name="more-horiz" /></button>
      </div>
      <Seek middle={transition} />
      <div class="pane-tabs">
        <button class="glyph quiet" class:on={pane === "lyrics"} aria-pressed={pane === "lyrics"} aria-label={W.lyrics} data-hint data-pane="lyrics" onclick={() => ui.show("lyrics")}><Icon name="quote-message" /></button>
        <Controls big ends={false} />
        <button class="glyph quiet" class:on={pane === "queue"} aria-pressed={pane === "queue"} aria-label={W.queue} data-hint data-pane="queue" onclick={() => ui.show("queue")}><Icon name="playlist" /></button>
      </div>
      <div class="badges">
        <OutputButton named />
        {#if n?.device && !n.jam}<Volume />{/if}
        {#if n?.mixing && !n.mix}<span class="badge">{W.autoMix}</span>{/if}
        {#if remote.adminSpeaker}<Volume speakerOnly />{:else if n?.jam}<span class="badge">{remote.guestAudio === "HostPaused" ? W.jamHostPaused : W.jam}</span>{/if}
        {#if player.held}<button class="badge held" onclick={() => player.unhold()}>{W.tapToPlay}</button>{/if}
      </div>
    </section>
  {/if}
</div>
{#if ui.mix && plan}<MixSheet {plan} />{/if}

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
    top: calc(8px + env(safe-area-inset-top));
    left: 12px;
    z-index: 1;
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    border-radius: 50%;
    background: var(--glass);
    -webkit-backdrop-filter: var(--frost);
    backdrop-filter: var(--frost);
    border: 1px solid var(--chrome);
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

  /* The cover and seek bar share a column at least as wide as the transport. */
  .left {
    --column: clamp(248px, 100vh - 366px, min(460px, 50vw - 120px));
    position: absolute;
    left: calc(25vw - var(--column) / 2);
    top: 50%;
    width: var(--column);
    transform: translateY(clamp(-50%, 64px - 50vh, 50vh - 100% - 16px));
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
    width: 100%;
    margin-bottom: 26px;
    cursor: default;
  }
  .art {
    position: relative;
  }
  /* A quiet word with a target around it, in the height the times have. */
  .mix {
    position: relative;
    display: flex;
    align-items: center;
    gap: 4px;
    height: 20px;
    font-weight: 600;
    color: inherit;
  }
  span.mix {
    letter-spacing: 1.4px;
    text-transform: uppercase;
  }
  button.mix::before {
    content: "";
    position: absolute;
    inset: 0 -14px -12px;
  }
  button.mix:not(.live):hover {
    color: var(--ink);
  }
  .mix :global(.icon) {
    width: 14px;
    height: 14px;
    transition: color var(--move-ms) ease-in-out;
  }
  button.mix.live {
    color: var(--accent);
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
    display: flex;
    font-size: 15px;
    line-height: 21px;
    color: color-mix(in srgb, var(--ink) 80%, transparent);
  }
  .line .artist {
    flex: none;
    max-width: 100%;
    font: inherit;
    color: inherit;
  }
  /* A long artist leaves the album room to say something. */
  .line .artist:not(:last-child) {
    max-width: 60%;
  }
  .album {
    color: var(--ink2);
  }
  /* The dash stays beside the album, whichever way its name reads. */
  .line .album {
    display: flex;
    min-width: 0;
  }
  .dash {
    flex: none;
  }
  .names a:hover,
  .line a:hover {
    color: var(--ink);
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
    height: 24px;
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
  .transport.local :global(.controls.big) {
    justify-content: center;
  }
  /* Keep the button in place when pausing drops the volume slider. */
  .volume.local {
    min-height: 28px;
    display: flex;
    align-items: center;
    justify-content: center;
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
    -webkit-backdrop-filter: none;
    backdrop-filter: none;
    border: none;
  }
  .wide .close:hover {
    background: var(--hover);
  }
  .wide .close:active {
    background: var(--press);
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
    padding: 0 var(--gutter) max(20px, env(safe-area-inset-bottom));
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
  /* Leave the controls their natural height, even on a short phone. */
  .art-space {
    flex: 1;
    min-height: 0;
    container-type: size;
    display: grid;
    place-items: center;
  }
  .main .art {
    position: relative;
    width: 100%;
    height: 100%;
    overflow: hidden;
  }
  .sleeve {
    position: absolute;
    inset: 0;
  }
  .sleeve :global(.cover) {
    height: 100%;
  }
  .main .art :global([data-sleeve]) {
    border-radius: 0;
  }
  .paned .main {
    padding-top: calc(52px + env(safe-area-inset-top));
  }
  @media (max-width: 529px), (min-height: 541px) {
    .art-space {
      align-self: center;
      width: 100vw;
      max-height: 100vw;
      margin-bottom: -48px;
      mask-image: linear-gradient(black 62%, transparent);
    }
    .main:has(.art-space) {
      justify-content: space-between;
    }
    .phone-title {
      position: relative;
    }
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
    --queue-side: var(--gutter);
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
    font: 700 clamp(24px, 6.7vw, 29px)/1.25 var(--display);
    letter-spacing: -0.3px;
  }
  .artist {
    font-size: 17px;
    font-weight: 500;
    color: color-mix(in srgb, var(--ink) 80%, transparent);
  }
  .names .album {
    font-size: 15px;
    line-height: 21px;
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
    margin-top: 2px;
  }
  .badges :global(.output.named) {
    flex-shrink: 1;
    height: 40px;
    font-size: 14px;
  }
  .badges :global(.output .icon) {
    width: 20px;
    height: 20px;
  }
  .pane-tabs .on {
    color: var(--accent);
  }
  @media (max-height: 680px) {
    .main {
      gap: 8px;
    }
  }
  .pane-tabs {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin: 8px -12px 0;
  }
  .pane-tabs :global(.controls) {
    flex: 1;
    max-width: 236px;
    justify-content: space-evenly;
    gap: 0;
  }
  .pane-tabs :global(.skip .icon) {
    width: 38px;
    height: 38px;
  }
  /* A landscape phone has room beside the transport for the artwork or a scrollable pane. */
  @media (min-width: 530px) and (max-width: 719px) and (max-height: 540px) {
    .full:not(.wide) {
      padding-block: 10px max(10px, env(safe-area-inset-bottom));
      overflow-y: auto;
    }
    .paned .main {
      padding-top: 0;
    }
    .main {
      max-width: none;
      min-height: 290px;
      display: grid;
      grid-template-columns: minmax(0, 1fr) max(252px, 46%);
      grid-template-rows: auto auto auto auto auto;
      column-gap: 20px;
      align-items: center;
    }
    .art-space, .pane-phone {
      --queue-side: 0px;
      grid-area: 1 / 1 / -1 / 2;
      align-self: stretch;
      margin: 42px 0 0;
      padding: 0;
    }
    .main .art {
      width: min(100%, 100cqh);
      height: auto;
      aspect-ratio: 1;
      border-radius: var(--r-card);
    }
    .paned:not(.queued) .phone-title {
      display: flex;
    }
    .small-head {
      display: none;
    }
    .pane-tabs {
      margin-block: 0;
    }
    .pane-tabs > .glyph {
      width: 42px;
      height: 42px;
    }
  }
  /* A short desktop window keeps its volume slider and both panels within reach. */
  @media (min-width: 720px) and (max-height: 570px) {
    .left {
      --column: clamp(248px, 36vw, 360px);
      top: 0;
      height: 100%;
      padding-block: 12px;
      transform: none;
      overflow-y: auto;
    }
    .left > * {
      flex: none;
    }
    .wide .art {
      width: clamp(62px, 100vh - 274px, 100%);
      margin: auto auto 12px;
    }
    .volume {
      margin-bottom: auto;
    }
    .seek, .transport, .volume {
      margin-top: 8px;
    }
  }
</style>
