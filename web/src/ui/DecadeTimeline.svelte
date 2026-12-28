<script lang="ts">
  import { href } from "../state/route.svelte";
  import type { Decade } from "../state/types";
  import { W } from "../words";

  let { decades }: { decades: Decade[] } = $props();
</script>

<div class="decades-rail">
  {#each decades as d (d.start)}
    <a class="decade-stop" href={href("decade", String(d.start))} data-key-item>
      <span>{W.decade(d.start)}</span>
    </a>
  {/each}
</div>

<style>
  .decades-rail {
    --spacing: 28px;
    display: flex;
    overflow-x: auto;
    scrollbar-width: none;
    margin-inline: calc(-1 * var(--gutter));
    padding: 4px var(--gutter) 8px;
  }
  .decades-rail::-webkit-scrollbar {
    display: none;
  }
  .decade-stop {
    flex: none;
    padding-block: 2px 4px;
    -webkit-tap-highlight-color: transparent;
  }
  .decade-stop:not(:last-child) {
    padding-inline-end: var(--spacing);
  }
  /* The link includes the gap. Measure the tick from the label alone. */
  span {
    display: block;
    position: relative;
    padding-bottom: 9px;
    font: 600 17px/20px var(--display);
    color: var(--ink);
    transition: color var(--fade-ms, 160ms) ease-out;
  }
  span::before,
  span::after {
    content: "";
    position: absolute;
  }
  span::before {
    inset-inline: 0 calc(-1 * var(--spacing));
    bottom: 0;
    height: 1px;
    background: color-mix(in srgb, var(--ink) 28%, transparent);
    transform: scaleY(0.5);
  }
  .decade-stop:first-child span::before {
    inset-inline-start: 50%;
  }
  .decade-stop:last-child span::before {
    inset-inline-end: 50%;
  }
  .decade-stop:only-child span::before {
    content: none;
  }
  span::after {
    left: calc(50% - 0.5px);
    bottom: -3px;
    width: 1px;
    height: 7px;
    background: color-mix(in srgb, var(--ink) 45%, transparent);
    transition: background-color var(--fade-ms, 160ms) ease-out;
  }
  .decade-stop:is(:hover, :active, :focus-visible) span {
    color: var(--accent);
  }
  .decade-stop:is(:hover, :active, :focus-visible) span::after {
    background: var(--accent);
  }
  @media (min-width: 720px) {
    .decades-rail {
      margin: 0;
      padding-inline: 0;
    }
    :global(.way-in) + .decades-rail {
      padding-inline: 8px;
    }
  }
</style>
