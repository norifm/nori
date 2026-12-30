<script lang="ts">
  // The lyrics, as the desktop draws them: the sung line lit (and in it the words sung so far, where the
  // lyrics time their words) by the core's lyric clock, asked again only when the clock says the next
  // change comes; nothing runs while the song holds or the page is hidden. The lines glide to keep the
  // sung one in place. A wheel or drag pauses following while the listener reads. In the full player
  // the lines away from the sung one go soft. A click on a line plays from it.
  import { untrack } from "svelte";
  import { pieces } from "../lyricwords";
  import { unlessElsewhere } from "../rpc";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { W } from "../words";

  /** `full`: the full player's, beside the cover; `side`: the side sheet's; `phone`: in the cover's place. */
  let { look = "phone" }: { look?: "full" | "side" | "phone" } = $props();

  let visibility = $state<DocumentVisibilityState>();
  let box = $state<HTMLDivElement>();
  let height = $state(0);
  // Play and pause can replace the whole song object. Only a different song resets the scroll.
  const songKey = $derived(player.song?.key);
  const shown = $derived(player.shown && player.shown.song === songKey ? player.shown : null);
  const failed = $derived(player.lyrics?.state === "failed" && player.lyrics.song === songKey);
  const synced = $derived(!!shown?.lyrics.synced);
  /** Lines play from where they are sung on a click, unless this jam guest may not seek. */
  const taps = $derived(synced && remote.can("seek"));
  /** Where the sung line rests, as a share of the height. */
  const rest = $derived(look === "full" ? 0.36 : look === "side" ? 1 / 3 : 0.38);

  $effect(() => {
    untrack(() => player.lyricsView(true));
    return () => player.lyricsView(false);
  });

  $effect(() => {
    void songKey;
    untrack(() => player.lyricsHeard());
  });

  $effect(() => {
    const a = player.anchor;
    if (visibility !== "visible" || !shown || !synced) return;
    let gone = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let frame: number | undefined;
    const step = async () => {
      let wait: number;
      try {
        wait = await player.lyricsStep(16);
      } catch (e) {
        return unlessElsewhere(e);
      }
      if (gone || a.pace === 0 || performance.now() >= a.until || wait <= 0) return;
      if (wait <= 20) frame = requestAnimationFrame(() => void step());
      else timer = setTimeout(() => void step(), wait / a.pace);
    };
    void step();
    return () => {
      gone = true;
      clearTimeout(timer);
      if (frame !== undefined) cancelAnimationFrame(frame);
    };
  });

  /** The line the lines are moved to: the one sung, the first before it, or the last once all are over. */
  const aimed = $derived(shown ? Math.max(0, Math.min(player.line, shown.lyrics.lines.length - 1)) : -1);
  /** Each line's top and height, measured once laid out and again when a resize wraps them. */
  let tops = $state<{ top: number; height: number }[]>([]);
  /** Moved by hand from where the sung line puts them; null while they follow it. */
  let browsed = $state<number | null>(null);
  $effect(() => {
    void songKey;
    browsed = null;
    dragFrom = null;
  });
  const measure = () => {
    if (!box) return;
    tops = [...box.querySelectorAll<HTMLElement>("[data-i]")].map((e) => ({ top: e.offsetTop, height: e.offsetHeight }));
  };
  $effect(() => {
    void shown;
    if (!box) return;
    measure();
    const seen = new ResizeObserver(measure);
    seen.observe(box);
    return () => seen.disconnect();
  });
  const aimedTop = $derived(aimed >= 0 && tops[aimed] ? tops[aimed].top : 0);
  const restY = $derived(height * rest);
  const limit = (at: number) => Math.max(-restY, Math.min((tops.at(-1)?.top ?? 0) - restY, at));
  const offset = $derived(browsed === null ? aimedTop - restY : limit(browsed));

  function browse(at: number) {
    const next = limit(at);
    if (next !== offset) browsed = next;
  }

  function wheel(e: WheelEvent) {
    e.preventDefault();
    browse(offset + e.deltaY);
  }

  let dragFrom = $state.raw<{ y: number; at: number } | null>(null);
  const readingMs = $derived(synced ? shown?.readingMs : undefined);
  $effect(() => {
    if (!readingMs || browsed === null || dragFrom || visibility !== "visible") return;
    const timer = setTimeout(() => (browsed = null), readingMs);
    return () => clearTimeout(timer);
  });

  function drag(e: PointerEvent & { currentTarget: HTMLDivElement }) {
    if (!dragFrom) return;
    const dy = e.clientY - dragFrom.y;
    if (Math.abs(dy) < 6 && !e.currentTarget.hasPointerCapture(e.pointerId)) return;
    // Capture on the viewport once dragging so lifting over a line cannot also seek.
    e.currentTarget.setPointerCapture(e.pointerId);
    browse(dragFrom.at - dy);
  }

  /** The first line being sung: the aimed one, or one before it still sung with it. */
  const from = $derived(player.beside.reduce((first, [line]) => Math.min(first, line), aimed));

  /** How soft line `i` is: by how far it stands from those sung, none while they are browsed. */
  function blur(i: number): number {
    if (look !== "full" || browsed !== null || aimed < 0 || !synced || !tops[i] || !tops[aimed] || !tops[from]) return 0;
    const a = tops[aimed];
    const t = tops[i];
    const away = t.top > a.top ? t.top - (a.top + a.height) : tops[from].top - (t.top + t.height);
    return Math.min(5, Math.max(0, away + 16) / 90);
  }

  /** How much of a word from `from` to `to` is sung, 0 to 1, with `cut` units of its line sung. */
  const part = (from: number, to: number, cut: number) => Math.min(1, Math.max(0, (cut - from) / Math.max(1, to - from)));
</script>

<svelte:document bind:visibilityState={visibility} />

<!-- `text` as it is sung up to `cut` (below 0: not a line being sung). Lyrics that time their words keep every
     line in words, lit or not: a line cut up only while sung moved as it lit, and dropped its last word as it
     went. The sung edge glides through each word as the core's place moves, softly, as the other clients draw it. -->
{#snippet words(text: string, cut: number)}
  {#if shown?.lyrics.word_timed}{#each pieces(text) as w}{@const p = cut < 0 ? 0 : part(w.from, w.to, cut)}<span class="word" class:lift={p > 0 && p < 1} style:--p={p}>{w.word}</span>{w.space}{/each}{:else}{text}{/if}
{/snippet}

<div class="lyrics {look}" class:synced id="lyrics" bind:clientHeight={height}>
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="viewport"
    onwheel={wheel}
    onpointerdown={(e) => e.pointerType !== "mouse" && (dragFrom = { y: e.clientY, at: offset })}
    onpointermove={drag}
    onpointerup={() => (dragFrom = null)}
    onpointercancel={() => (dragFrom = null)}
  >
    {#if failed}
      <p class="none">{W.lyricsFailed}</p>
    {:else if !player.song || player.song.station}
      <p class="none">{W.noLyrics}</p>
    {:else if !shown}
      <p class="none">{W.lyricsLoading}</p>
    {:else if shown.lyrics.lines.length === 0}
      <p class="none">{W.noLyrics}</p>
    {:else}
      <div class="lines" class:held={browsed !== null} bind:this={box} style:transform="translateY({-offset}px)">
        {#each shown.lyrics.lines as l, i (i)}
          {@const lit = i === player.line}
          {@const beside = player.beside.find(([line]) => line === i)}
          {@const cut = lit ? player.sung : (beside?.[1] ?? -1)}
          {@const swept = cut >= 0}
          {#if synced}
            <button class="line" class:on={lit || beside} class:swept class:back={l.background} class:duet={l.voice === 1} disabled={!taps} data-i={i} style:filter={blur(i) ? `blur(${blur(i).toFixed(2)}px)` : null} onclick={() => { browsed = null; void player.tapLine(i); }}>
              {@render words(l.text, cut)}
              {#if l.backing}
                <!-- Backing vocals sung over the line: smaller, under it, lit as they are sung. -->
                <span class="backing">
                  {@render words(l.backing, swept ? (lit ? player.backingSung : (beside?.[2] ?? 0)) : -1)}
                </span>
              {/if}
              {#if l.translation}<span class="tr">{l.translation}</span>{/if}
            </button>
          {:else}
            <p class="plain" data-i={i}>{l.text}</p>
          {/if}
        {/each}
      </div>
    {/if}
  </div>
  {#if synced && browsed !== null}
    <button class="pill small follow" onclick={() => (browsed = null)}>{W.followLyrics}</button>
  {/if}
</div>

<style>
  .lyrics {
    --quiet: color-mix(in srgb, var(--ink) 36%, transparent);
    --fade: 48px;
    position: relative;
    flex: 1;
    min-height: 0;
  }
  .follow {
    position: absolute;
    bottom: var(--gap-tight);
    left: 50%;
    translate: -50% 0;
  }
  .viewport {
    position: absolute;
    inset: 0;
    overflow: clip;
    touch-action: none;
    mask-image: linear-gradient(transparent, #000 var(--fade), #000 calc(100% - var(--fade)), transparent);
  }
  .lines {
    display: flex;
    flex-direction: column;
    gap: 22px;
    padding: 0 22px 100vh;
    will-change: transform;
    transition: transform 560ms cubic-bezier(0.25, 0.8, 0.3, 1);
  }
  .lines.held {
    transition: none;
  }
  .none {
    color: var(--ink2);
    text-align: center;
    padding-top: 30%;
  }
  .line {
    display: block;
    width: 100%;
    text-align: left;
    padding: 0;
    font: 700 22px/1.25 var(--font);
    letter-spacing: -0.01em;
    color: var(--quiet);
    transition:
      color 420ms ease-out,
      filter 640ms ease-out;
  }
  .line:disabled {
    cursor: default;
    opacity: 1;
  }
  .line.on {
    color: var(--ink);
  }
  .back {
    font-weight: 400;
    font-size: 0.72em;
  }
  .duet {
    text-align: right;
  }
  .backing {
    display: block;
    font-weight: 400;
    font-size: 0.72em;
    margin-top: 2px;
  }
  /* A word as it is sung: the ink up to where the line is sung, softly, then the quiet ink. The soft edge
     runs from before the word to past it, so a word not yet sung is all quiet and one sung all ink.
     The space after it stays outside, to hang past a row's end as it does in the unlit line. */
  .word {
    display: inline-block;
    transition: translate 420ms ease-out;
  }
  .swept .word {
    --feather: 0.3em;
    color: transparent;
    background: linear-gradient(90deg, var(--ink) calc(var(--p) * (100% + 2 * var(--feather)) - 2 * var(--feather)), var(--quiet) calc(var(--p) * (100% + 2 * var(--feather))));
    background-clip: text;
    -webkit-background-clip: text;
  }
  .word.lift {
    translate: 0 -2px;
    transition: translate 180ms ease-out;
  }
  .tr {
    display: block;
    font-size: 15px;
    font-weight: 500;
    margin-top: 4px;
  }
  .plain {
    font: 600 20px/1.4 var(--font);
    margin: 0;
  }
  /* The full player's: big, the sung line at 36 % of the height. */
  .full {
    --fade: 72px;
  }
  .full .lines {
    gap: 36px;
    padding: 0 0 100vh;
    transition-duration: 640ms;
  }
  .full .line {
    font-size: 44px;
    transition:
      color 500ms ease-out,
      filter 640ms ease-out;
  }
  .full .word.lift {
    translate: 0 -3px;
  }
  .full .plain {
    font-size: 30px;
  }
  .full .none {
    font-size: 26px;
    font-weight: 700;
    text-align: left;
    padding-top: 0;
    margin: calc(36vh - 48px) 0 0;
  }
  .phone .lines {
    gap: 14px;
    padding: 0 4px 100vh;
  }
  .phone .line {
    font-size: 24px;
  }
</style>
