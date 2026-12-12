<script lang="ts">
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";
  import type { collections } from "../state/library.svelte";

  let { page }: { page: ReturnType<typeof collections> } = $props();
  const sort = $derived(page.order);
</script>

{#if sort}
  <div class="bar">
    <button
      class="chip on"
      aria-label="{W.sortBy} {W.playlistSorts[sort.name] ?? sort.name}"
      onclick={(e) => ui.drop(e, sort.all.map((s) => ({ label: W.playlistSorts[s] ?? s, chosen: s === sort.name, run: () => void page.choose(s) })))}
    >
      {W.playlistSorts[sort.name] ?? sort.name}
      {#if sort.way === "up"}<Icon name="arrow-up" />{:else if sort.way === "down"}<Icon name="arrow-down" />{/if}
      <Icon name="nav-arrow-down" />
    </button>
  </div>
{/if}

<style>
  .bar {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin: 0 0 18px;
  }
  .bar .chip {
    gap: 6px;
  }
  .bar .chip :global(svg) {
    width: 15px;
    height: 15px;
  }
</style>
