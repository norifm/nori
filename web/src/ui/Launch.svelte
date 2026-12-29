<script lang="ts">
  import { onMount } from "svelte";
  import wordmark from "../../../docs/brand/nori-wordmark.svg?raw";
  import { clamp, ease, expansion, rad, sector, vinyl } from "./launch";
  import { still } from "./motion";

  let { ready, done }: { ready: boolean; done: () => void } = $props();
  const share = location.pathname === "/share";
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  let start = 0;
  let shown = $state(false);
  let disc = $state<SVGSVGElement>()!;
  let letters = $state<HTMLDivElement>()!;
  let band = $state<SVGPathElement>()!;
  let top = $state<SVGPathElement>()!;
  let paper = $state<SVGCircleElement>()!;
  let frame = 0;

  function load(now: number) {
    if (reduced.matches || still()) return;
    band.setAttribute("d", vinyl(now - start));
    frame = requestAnimationFrame(load);
  }

  onMount(() => {
    const timer = setTimeout(() => {
      if (!ready) {
        start = performance.now();
        shown = true;
      }
    }, 150);
    return () => {
      clearTimeout(timer);
      cancelAnimationFrame(frame);
    };
  });

  $effect(() => {
    if (!shown) {
      if (ready) done();
      return;
    }
    if (!ready) {
      frame = requestAnimationFrame(load);
      return () => cancelAnimationFrame(frame);
    }
    if (still() || reduced.matches || document.hidden) return done();

    const opened = performance.now();
    const scale = disc.getBoundingClientRect().width / 332;
    if (!scale) return done();
    const cx = innerWidth / 2 - 3 * scale;
    const cy = innerHeight / 2 + 23 * scale;
    let target: DOMRect | undefined;
    let picked = !share;

    function reveal(now: number) {
      const elapsed = Math.max(0, now - opened);
      // Use the header's own image, once, as the letters disappear. Never wait for art.
      if (!picked && elapsed >= 90) {
        const img = document.querySelector<HTMLImageElement>(".hero .art .cover > img");
        if (img?.complete && img.naturalWidth && !img.hidden) {
          const box = img.getBoundingClientRect();
          if (box.width && box.height) target = box;
        }
        picked = true;
      }
      // Both paths share the first 90 ms. Choosing the longer one must never rewind a frame.
      const t = clamp(target ? 0.125 + 0.875 * (elapsed - 90) / 670 : elapsed / 720);
      if (t >= 1 || still() || reduced.matches) return done();
      const move = target ? ease((t - 0.125) / 0.445) : ease((t - 0.12) / 0.4);
      const x = cx + ((target ? target.x + target.width / 2 : innerWidth / 2) - cx) * move;
      const y = cy + ((target ? target.y + target.height / 2 : innerHeight / 2) - cy) * move;
      const far = Math.hypot(Math.max(x, innerWidth - x), Math.max(y, innerHeight - y));
      const { spin, zoom } = expansion(t, 51 * scale, far);
      const u = clamp((t - 0.155) / 0.845);
      const shift = `translate(${x - cx}px, ${y - cy}px)`;
      letters.style.transform = shift;
      letters.style.opacity = String(1 - ease(t / 0.245));
      disc.style.transform = `${shift} rotate(${spin}deg) scale(${zoom})`;
      paper.setAttribute("fill-opacity", String(1 - ease(u / 0.36)));
      const distance = (lag: number) => far * 0.94 * ease((u - lag) / 0.77) ** 2 / (scale * zoom);
      const d = distance(0.31);
      top.setAttribute("transform", `translate(${d * Math.cos(250 * rad)} ${d * Math.sin(250 * rad)})`);
      if (t <= 0.29) {
        band.setAttribute("d", vinyl(now - start, spin, ease((t - 0.015) / 0.26)));
      } else {
        const f = ease((t - 0.345) / 0.155);
        const piece = (a: number, b: number, dir: number, r: number) => sector(a, b, r * Math.cos(dir * rad), r * Math.sin(dir * rad));
        band.setAttribute("d", piece(-16, 36.5 - 4.5 * f, 8, distance(0.2))
          + piece(36.5 + 4.5 * f, 62 - 13 * f, 45, distance(0.04) * ease((t - 0.29) / 0.19))
          + piece(62 + 13 * f, 156, 115, distance(0.26)));
      }
      frame = requestAnimationFrame(reveal);
    }

    frame = requestAnimationFrame(reveal);
    const dismiss = () => done();
    const events = ["pointerdown", "keydown", "resize", "pagehide", "visibilitychange"];
    for (const event of events) window.addEventListener(event, dismiss, true);
    return () => {
      cancelAnimationFrame(frame);
      for (const event of events) window.removeEventListener(event, dismiss, true);
    };
  });
</script>

{#if shown}
  <div class="launch" aria-hidden="true">
    <svg bind:this={disc} viewBox="-163 -101 332 156" fill="currentColor">
      <path fill="var(--page)" fill-rule="evenodd" d="M-10000 -10000h20000v20000h-20000Z M-51 0a51 51 0 1 0 102 0a51 51 0 1 0 -102 0Z" />
      <circle bind:this={paper} fill="var(--page)" r="51" />
      <path bind:this={top} d="M-48.867 14.594A51 51 0 0 1 46.815 -20.232L17.555 -9.582A20 20 0 0 0 -19.607 3.944Z" />
      <path bind:this={band} d={vinyl(0)} />
    </svg>
    <div bind:this={letters}>{@html wordmark}</div>
  </div>
{/if}

<style>
  .launch {
    position: fixed;
    inset: 0;
    z-index: 1000;
    display: grid;
    place-items: center;
    color: var(--ink);
    pointer-events: none;
    overflow: hidden;
  }
  .launch > * {
    grid-area: 1 / 1;
    width: min(220px, 60vw);
  }
  .launch > svg {
    overflow: visible;
    /* The o is centered at (163, 101) in the 332 × 156 wordmark. */
    transform-origin: calc(100% * 163 / 332) calc(100% * 101 / 156);
  }
  .launch :global(svg) {
    display: block;
  }
  /* The animated record replaces the second path of the wordmark. */
  .launch div :global(svg > path:nth-child(2)) {
    display: none;
  }
</style>
