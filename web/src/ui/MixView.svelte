<script lang="ts">
  // The transition out of the song playing, inside its dialog (MixSheet.svelte), as Android's See mix
  // draws it (MixSheet.kt): both songs on one time axis with what the plan does to them, and the playhead.
  // A click or a drag seeks there, a cue's letter shows what happens at it without moving the music. It
  // draws only the plan the player holds. Its dark paper and inks are the same in every season.
  import { Tween } from "svelte/motion";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import type { MixLane, MixView } from "../state/types";
  import { W } from "../words";
  import Icon from "./Icon.svelte";
  import { motion, moveEase, still } from "./motion";
  import { BASS, cueInk, drawHead, drawMix, FILTER, INCOMING, leftOf, markPlaces, OUTGOING, PAPER, VOLUME, type Sight } from "./mixGraph";

  let { view, live }: { view: MixView; live: boolean } = $props();
  /** The cue picked, whose moment is shown in place of the one heard. */
  let picked = $state<number | null>(null);
  let zoomed = $state(false);
  /** Where along the graph a drag is, or a seek went that has not been heard yet, 0 to 1. */
  let held = $state<number | null>(null);
  let landing = $state.raw<{ to: number; sent: boolean } | null>(null);
  const phase = $derived([view.from_seq, view.to_seq, view.duration_ms, live].join());
  $effect(() => {
    void phase;
    picked = null;
    zoomed = false;
    held = null;
    landing = null;
  });

  const zoom = new Tween(0.5);
  $effect(() => {
    const to = zoomed ? Math.min(Math.max(view.duration_ms / 8800, 1), 10) : 0.5;
    void zoom.set(to, { duration: still() ? 0 : motion.moveMs, easing: moveEase });
  });

  let songs = $state<HTMLCanvasElement>();
  let over = $state<HTMLCanvasElement>();
  let range = $state<HTMLInputElement>();
  const letters: HTMLButtonElement[] = $state([]);
  let width = $state(0);
  let height = $state(0);
  /** The moment the words read, in tenths of a second of the mix. */
  let tenths = $state(0);
  const shownMs = $derived(Math.min(tenths * 100, view.duration_ms));
  const canSeek = $derived(remote.can("seek"));

  /** The moment shown, ms into the mix, and the playhead's place along it, under 0 before it begins. */
  function place(v: MixView) {
    const along = (ms: number) => Math.min(Math.max(ms, 0), v.duration_ms);
    if (picked !== null) {
      const at = v.cues[picked]?.at_ms ?? 0;
      return { at, head: at / v.duration_ms };
    }
    const ms = live ? player.mixPosition() : player.position();
    const at = along(ms - v.start_ms);
    return { at, head: live || ms >= v.start_ms ? at / v.duration_ms : (ms / v.start_ms - 1) / 2 };
  }

  /** What is in sight, held still under a drag and until its seek is heard. */
  let left = 0;
  let drawn: unknown[] = [];
  function draw(v: MixView) {
    if (!songs || !over || !width || !height) return;
    let { at, head } = place(v);
    if (landing?.sent && (!live || Math.abs(at - (landing.to * 2 - 0.5) * v.duration_ms) < 1500)) landing = null;
    const asked = held ?? landing?.to;
    if (asked === undefined) left = leftOf(zoom.current, at / v.duration_ms);
    else {
      head = asked * 2 - 0.5;
      at = Math.min(Math.max(head, 0), 1) * v.duration_ms;
    }
    tenths = Math.round(at / 100);
    const sight: Sight = { width, height, zoom: zoom.current, left };
    const now = [v, width, height, sight.zoom, left, devicePixelRatio];
    if (now.some((x, i) => x !== drawn[i])) {
      drawMix(songs, v, sight);
      drawn = now;
      markPlaces(v, sight).forEach((x, i) => {
        const letter = letters[i];
        if (!letter) return;
        letter.style.visibility = x === null ? "hidden" : "";
        if (x !== null) letter.style.translate = `${x}px`;
      });
    }
    drawHead(over, v, sight, head);
    if (range && held === null) {
      const along = (x: number) => 0.25 + (left + x) / (2 * sight.zoom);
      [range.min, range.max] = [String(Math.max(0, along(0))), String(Math.min(1, along(1)))];
      range.value = String((head + 0.5) / 2);
    }
  }

  $effect(() => {
    const v = view;
    const a = live ? player.mixAnchor : player.anchor;
    void [width, height, zoom.current, picked, held, landing];
    let timer: ReturnType<typeof setTimeout> | undefined;
    const tick = () => {
      clearTimeout(timer);
      draw(v);
      if (picked === null && held === null && a.pace > 0 && performance.now() < a.until && !document.hidden) timer = setTimeout(tick, !live ? 500 : still() ? 200 : 33);
    };
    tick();
    document.addEventListener("visibilitychange", tick);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", tick);
    };
  });

  let waiting: ReturnType<typeof setTimeout> | undefined;
  $effect(() => () => clearTimeout(waiting));
  async function seek(to: number) {
    const v = view;
    held = null;
    picked = null;
    const mine = (landing = { to, sent: false });
    const moved = await player.seekMix(v.from_seq, v.to_seq, to);
    if (landing !== mine) return;
    landing = moved ? { to, sent: true } : null;
    clearTimeout(waiting);
    if (moved) waiting = setTimeout(() => (landing = null), 5000);
  }

  function pick(i: number) {
    landing = null;
    picked = picked === i ? null : i;
    if (picked !== null) zoomed = true;
  }

  /** Shows the moment heard again. The button goes, and the focus with it to the graph. */
  function follow() {
    picked = null;
    range?.focus();
  }

  /** The cue picked, else the last one begun and not over at the moment heard in the mix. */
  const cue = $derived.by(() => {
    const cues = view.cues;
    if (picked !== null) return cues[picked];
    if (!live) return;
    for (let i = cues.length - 1; i >= 0; i--) {
      const c = cues[i];
      if (shownMs < c.at_ms) continue;
      const end = c.end_ms > c.at_ms ? c.end_ms : (cues[i + 1]?.at_ms ?? Infinity);
      if (shownMs < end) return c;
    }
  });
  const hz = (c: { from_hz: number | null; to_hz: number | null }) => (c.from_hz === null ? "" : c.from_hz === c.to_hz ? ` · ${c.from_hz} Hz` : ` · ${c.from_hz} → ${c.to_hz} Hz`);
</script>

{#snippet deck(lane: MixLane, ink: string)}
  {@const reading = lane.readings[Math.round((shownMs / view.duration_ms) * (lane.readings.length - 1))]}
  {@const note = lane.analysis?.shifted_key ?? lane.analysis?.key}
  <div class="deck" style:--lane={ink}>
    <span class="song clip">{lane.song.title}</span>
    {#if note}<span class="key">{note.note} · {note.camelot}{note.tentative ? "?" : ""}</span>{/if}
    {#if lane.bpm > 0}<span class="bpm">{lane.bpm} BPM</span>{/if}
    <span class="db">{reading?.gain_db ?? "−∞"} dB</span>
    <span class="at">{reading?.song_ms == null ? "—" : W.mixTime(reading.song_ms)}</span>
  </div>
{/snippet}

{#snippet legend(label: string, ink: string)}
  <span class="legend"><i style:background={ink}></i>{label}</span>
{/snippet}

<div class="mix-view" data-phase={live ? "live" : "planned"} style:--paper={PAPER} style:--light={VOLUME}>
  <header>
    <span class="what">{live && picked === null ? W.mixing : W.mixPreview}</span>
    <span class="time">{W.mixTime(shownMs)} / {W.mixTime(view.duration_ms)}</span>
    {#if live && picked !== null}<button class="follow" onclick={follow}>{W.followMix}</button>{/if}
    <button class="zoom" aria-label={zoomed ? W.fullMix : W.zoomMix} data-hint onclick={() => (zoomed = !zoomed)}><Icon name="search" /><span class="sign"><Icon name={zoomed ? "minus" : "plus"} /></span></button>
  </header>
  {@render deck(view.outgoing, OUTGOING)}
  <div class="graph" bind:clientWidth={width} bind:clientHeight={height}>
    <canvas bind:this={songs} aria-hidden="true"></canvas>
    <canvas bind:this={over} aria-hidden="true"></canvas>
    <input
      bind:this={range}
      type="range"
      min="0"
      max="1"
      step="any"
      disabled={!canSeek}
      aria-label={W.seek}
      aria-valuetext={W.mixTime(shownMs)}
      oninput={(e) => (held = Number(e.currentTarget.value))}
      onchange={(e) => void seek(Number(e.currentTarget.value))}
    />
    {#each view.cues as c, i (i)}
      <button class="cue" bind:this={letters[i]} class:on={c === cue} style:--cue={cueInk(c.action)} aria-label={W.mixMove[c.action]} aria-pressed={picked === i} data-hint onclick={() => pick(i)}>{String.fromCharCode(65 + i)}</button>
    {/each}
  </div>
  {@render deck(view.incoming, INCOMING)}
  <footer>
    {#if cue}
      <span class="move clip">{W.mixMove[cue.action]}{hz(cue)}</span>
      <span class="when">{W.mixTime(cue.at_ms)}{cue.end_ms > cue.at_ms ? ` – ${W.mixTime(cue.end_ms)}` : ""}</span>
      <span class="info clip">{W.mixMoveInfo[cue.action]}</span>
    {:else}
      {@render legend(W.volume, VOLUME)}
      {#if view.outgoing.bass.length}{@render legend(W.mixBass, BASS)}{/if}
      {#if view.outgoing.filter.length || view.incoming.filter.length}{@render legend(W.filter, FILTER)}{/if}
    {/if}
  </footer>
</div>

<style>
  .mix-view {
    container-type: size;
    display: flex;
    flex-direction: column;
    flex: 0 1 340px;
    min-height: 0;
    overflow: hidden;
    border-radius: var(--r-cover);
    background: var(--paper);
    color: var(--light);
    font-size: 12px;
    line-height: 16px;
    font-variant-numeric: tabular-nums;
  }
  .clip {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  header,
  .deck {
    display: flex;
    align-items: center;
    flex: none;
    gap: 8px;
    padding: 0 12px;
    white-space: nowrap;
  }
  header {
    height: 40px;
    padding-right: 4px;
  }
  .what {
    font-size: 14px;
    font-weight: 600;
  }
  .time,
  .bpm,
  .info {
    color: color-mix(in srgb, var(--light) 75%, transparent);
  }
  .follow {
    overflow: hidden;
    text-overflow: ellipsis;
    margin-left: auto;
    padding: 4px 10px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--light) 14%, transparent);
    font-weight: 600;
  }
  .zoom {
    flex: none;
    position: relative;
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    margin-left: auto;
  }
  .follow + .zoom {
    margin-left: 0;
  }
  .zoom > :global(.icon) {
    width: 20px;
    height: 20px;
  }
  /* In the middle of the glass, whose handle is at the bottom right. */
  .sign {
    position: absolute;
    translate: -2px -2px;
    display: grid;
  }
  .sign :global(.icon) {
    width: 10px;
    height: 10px;
  }
  .deck {
    height: 34px;
  }
  .song {
    flex: 1;
    min-width: 0;
    font-size: 14px;
    font-weight: 600;
    line-height: 20px;
    color: var(--lane);
  }
  .key {
    padding: 1px 6px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--lane) 14%, transparent);
    color: var(--lane);
  }
  .db {
    min-width: 42px;
    text-align: right;
    color: var(--lane);
  }
  .at {
    min-width: 42px;
    text-align: right;
  }
  .graph {
    position: relative;
    flex: 1;
    min-height: 0;
    overflow: hidden;
  }
  canvas {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
  }
  /* The whole graph seeks. A thumb of no width keeps the pointer and the value in line. */
  input {
    appearance: none;
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    margin: 0;
    opacity: 0;
    cursor: pointer;
    touch-action: pan-y;
  }
  input:disabled {
    cursor: default;
  }
  input::-webkit-slider-thumb {
    appearance: none;
    width: 1px;
    height: 100%;
  }
  input::-moz-range-thumb {
    width: 1px;
    height: 100%;
    border: 0;
  }
  .graph:has(input:focus-visible) {
    outline: 2px solid var(--light);
    outline-offset: -2px;
  }
  .cue {
    position: absolute;
    top: calc(50% - 10px);
    left: -10px;
    width: 20px;
    height: 20px;
    border-radius: 50%;
    background: var(--cue);
    box-shadow: 0 0 0 1.5px var(--paper);
    color: #000;
    font-size: 12px;
    font-weight: 700;
  }
  .cue.on {
    box-shadow: 0 0 0 1.5px var(--paper), 0 0 0 3px var(--cue);
  }
  /* As tall for a cue's two lines as for the curves' names, so the graph keeps its size. */
  footer {
    flex: none;
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    align-content: center;
    column-gap: 8px;
    height: 44px;
    padding: 0 12px;
    background: rgb(255 255 255 / 0.05);
  }
  footer:has(.legend) {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 14px;
  }
  .move {
    font-weight: 600;
  }
  .info {
    grid-column: 1 / -1;
  }
  .legend {
    display: flex;
    align-items: center;
    gap: 5px;
  }
  .legend i {
    width: 14px;
    height: 2px;
    border-radius: 1px;
  }
  /* As the desktop's: the tempo goes first, then the key, before the title. */
  @container (width < 400px) {
    header:has(.follow) .what,
    .bpm {
      display: none;
    }
  }
  @container (width < 320px) {
    .key {
      display: none;
    }
  }
  @container (max-height: 240px) {
    header {
      height: 34px;
    }
    .deck {
      height: 26px;
    }
    footer,
    footer:has(.legend) {
      display: none;
    }
  }
</style>
