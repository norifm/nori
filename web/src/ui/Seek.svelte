<script lang="ts" module>
  import { facts } from "../rpc";

  /** Second timers pending across the seek bars: none while nothing plays or the page is hidden. */
  let pending = 0;
  const count = (d: number) => (facts.clockTimers = pending += d);
</script>

<script lang="ts">
  // The seek bar. While the song plays the bar moves in steps of about a pixel of the screen, by a timer: an
  // animation would keep the browser drawing at the display's rate for a bar that stands still in most of
  // those frames. A second of the song is an even number of steps, so the times change in a step's frame,
  // as the core's `wait_ms` has it for the other clients. Nothing runs while the song holds or the page is
  // hidden, or behind the full player. With no song it stands empty at 0:00; a radio station, which has no
  // length, says that it is live in its place.
  import { untrack, type Snippet } from "svelte";
  import { wheel } from "./wheel";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { W } from "../words";

  /** `inline`: the times at the ends of the bar, in a row; `covered`: the full player is over it, so it
   * stands still; `middle`: what stands between the times. */
  let { inline = false, covered = false, middle }: { inline?: boolean; covered?: boolean; middle?: Snippet } = $props();

  let run = $state<HTMLDivElement>();
  let width = $state(0);
  let dragging = $state(false);
  let dragMs = $state(0);
  /** The position the times show. */
  let at = $state(0);
  const length = $derived(player.anchor.length);
  const [into, out] = $derived(player.now?.mixMarks ?? [0, 1]);
  const shownMs = $derived(dragging ? dragMs : at);

  /** The bar's place for `ms`: shifted left by what is still to play. */
  const shift = (ms: number) => `translateX(${length ? (Math.min(ms, length) / length - 1) * 100 : -100}%)`;

  /** How far the bar moves at a time, px: half of one, and at least a pixel of the screen's. */
  const stepPx = () => Math.max(0.5, 1 / devicePixelRatio);
  /** The wait before the bar and the times are next drawn, the song at `ms`; ms. */
  const wait = (ms: number, pace: number) => {
    const step = 1000 / Math.min(60, Math.max(1, Math.round((width * 1000) / (length || Infinity) / stepPx())));
    return (step - (ms % step)) / pace + 1;
  };

  $effect(() => {
    const a = player.anchor;
    if (!run) return;
    const bar = run;
    if (dragging && !remote.can("seek")) dragging = false;
    if (dragging) {
      bar.style.transform = shift(dragMs);
      return;
    }
    let timer: ReturnType<typeof setTimeout> | undefined;
    const stop = () => {
      if (timer === undefined) return;
      clearTimeout(timer);
      timer = undefined;
      count(-1);
    };
    const tick = () => {
      stop();
      const ms = player.position();
      bar.style.transform = shift(ms);
      // Moved within its second it would only make the same words again.
      if (Math.floor(ms / 1000) !== Math.floor(untrack(() => at) / 1000)) at = ms;
      if (a.pace > 0 && !covered && !document.hidden && ms < a.length && performance.now() < a.until) {
        timer = setTimeout(tick, wait(ms, a.pace));
        count(1);
      }
    };
    tick();
    document.addEventListener("visibilitychange", tick);
    return () => {
      stop();
      document.removeEventListener("visibilitychange", tick);
    };
  });
</script>

{#if player.song?.station}
  <div class="seek live" class:inline>{W.live}</div>
{:else}
<div class="seek" class:inline>
  {#if inline}<span class="time">{W.time(shownMs)}</span>{/if}
  <div class="bar" use:wheel={(steps) => remote.can("seek") && !dragging && length > 0 && void player.control("wheel_seek", steps)}>
    <div class="track" bind:clientWidth={width}>
      <div class="mix" style:left="0" style:right="{(1 - into) * 100}%" style:opacity={into > 0 ? 1 : 0}></div>
      <div class="mix" style:left="{out * 100}%" style:right="0" style:opacity={out < 1 ? 1 : 0}></div>
      <div class="run" bind:this={run}></div>
    </div>
    {#if length > 0 && remote.can("seek")}
      <input
        type="range"
        min="0"
        max={Math.max(1, length)}
        step="1000"
        value={shownMs}
        aria-label={W.seek}
        oninput={(e) => {
          dragging = true;
          dragMs = Number(e.currentTarget.value);
        }}
        onchange={(e) => {
          const ms = Number(e.currentTarget.value);
          at = ms;
          dragging = false;
          void player.seek(ms);
        }}
      />
    {/if}
  </div>
  {#if inline}<span class="time">{length ? "-" : ""}{W.time(length - shownMs)}</span>{/if}
  {#if !inline}
    <div class="times"><span>{W.time(shownMs)}</span><span>{@render middle?.()}</span><span class="remaining">-{W.time(length - shownMs)}</span></div>
  {/if}
</div>
{/if}

<style>
  .seek {
    position: relative;
    width: 100%;
    padding: 6px 0 0;
  }
  .inline {
    display: flex;
    align-items: center;
    gap: 9px;
    padding: 0;
  }
  /* As tall as the bar and its times, so nothing moves from a song to a station. */
  .live {
    justify-content: center;
    min-height: 30px;
    text-align: center;
    font-size: 12px;
    font-weight: 600;
    color: var(--accent);
  }
  .live.inline {
    min-height: 0;
  }
  .bar {
    position: relative;
    flex: 1;
    min-width: 0;
  }
  /* Clipped at its start only, so the playhead stands out over its edges. */
  .track {
    position: relative;
    height: 4px;
    border-radius: 2px;
    background: color-mix(in srgb, var(--ink) 22%, transparent);
    clip-path: inset(-8px -8px -8px 0);
  }
  /* The mixes into and out of the song, under the run. */
  .mix {
    position: absolute;
    top: 0;
    bottom: 0;
    background: color-mix(in srgb, var(--ink) 45%, transparent);
    transition: left var(--move-ms) ease-in-out, right var(--move-ms) ease-in-out, opacity var(--move-ms) ease-in-out;
    border-radius: 2px;
  }
  .run {
    position: relative;
    height: 100%;
    background: var(--ink);
    border-radius: 2px;
    transform: translateX(-100%);
    will-change: transform;
  }
  /* The playhead: a dot in the accent. */
  .run::after {
    content: "";
    position: absolute;
    right: -5px;
    top: -3px;
    width: 10px;
    height: 10px;
    border-radius: 50%;
    background: var(--accent);
    transition: transform 120ms;
  }
  .bar:hover .run::after,
  .bar:active .run::after {
    transform: scale(1.4);
  }
  input {
    position: absolute;
    left: 0;
    right: 0;
    top: -9px;
    /* Keep the whole seek target above the control between the times. */
    z-index: 1;
    width: 100%;
    height: 22px;
    margin: 0;
    opacity: 0;
    cursor: pointer;
  }
  .time,
  .times {
    font-size: 12px;
    font-weight: 500;
    color: var(--ink2);
    font-variant-numeric: tabular-nums;
  }
  .time {
    min-width: 34px;
  }
  .time:last-child {
    text-align: right;
  }
  /* The middle keeps its place and the row its height, with something there or nothing. */
  .times {
    display: grid;
    grid-template-columns: 1fr auto 1fr;
    align-items: center;
    height: 26px;
    padding-top: 6px;
  }
  .remaining {
    text-align: right;
  }
</style>
