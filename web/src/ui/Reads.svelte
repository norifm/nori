<script lang="ts">
  // Where a page shows what it is still reading (`reading`, a `sketch::Reading` by name; `known`: its head
  // shows already): past the core's quick-load time, the sketch of what will stand there (Sketch), fading
  // in; once `ready`, what follows this place fades in over the sketch as it fades out, and nothing moves.
  // An answer inside the quick-load time is simply there. nori's Motion setting asking for less makes each
  // change direct. Its place is a box of no height, so the page's margins and its own rules run as before.
  // `line`: only the line under a known hero's name (Sketch's `line`).
  import { tick } from "svelte";
  import { fade } from "svelte/transition";
  import { ask } from "../rpc";
  import Sketch, { type Part } from "./Sketch.svelte";
  import { motion, still } from "./motion";

  let { ready, reading, known = false, line = false, compact = false }: { ready: boolean; reading: string; known?: boolean; line?: boolean; compact?: boolean } = $props();

  let at = $state<HTMLElement>();
  /** The read outlasted the quick-load time: the sketch shows, and the answer will fade in over it. */
  let parts = $state.raw<Part[]>();
  $effect.pre(() => {
    if (ready) return;
    parts = undefined;
    let gone = false;
    const wait = setTimeout(async () => {
      const json = line ? "[]" : await ask<string>("sketch", reading, known).catch(() => null);
      if (!gone && json) parts = JSON.parse(json);
    }, motion.quickLoadMs);
    return () => {
      gone = true;
      clearTimeout(wait);
    };
  });
  $effect(() => {
    if (!ready || !parts || still()) return;
    void tick().then(() => {
      if (!ready) return;
      for (let n = at?.nextElementSibling; n; n = n.nextElementSibling) n.animate({ opacity: [0, 1] }, { duration: motion.fadeMs, easing: "ease-out" });
    });
  });
  const shown = () => ({ duration: still() ? 0 : motion.fadeMs });
</script>

<div class="reads" class:compact={compact && !ready} bind:this={at}>
  {#if parts && !ready}<div class="sketch" transition:fade={shown()}><Sketch {parts} {line} {compact} /></div>{/if}
</div>

<style>
  .reads {
    position: relative;
  }
  /* The search preview takes the height of its rows until the answer replaces them. */
  .compact .sketch {
    position: relative;
  }
  /* Over the page where what it reads will stand, cut at the window's foot. */
  .sketch {
    position: absolute;
    inset: 0 0 auto;
    max-height: 100vh;
    overflow: hidden;
    pointer-events: none;
  }
</style>
