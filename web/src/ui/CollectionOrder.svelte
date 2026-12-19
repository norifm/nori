<script lang="ts">
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";

  // A list's order and which way it runs, which opens the others (`order.all`, by name); picking the one in
  // use turns it around. A collection's (`collections`) or a playlist's songs'.
  type Ordered = { order?: { name: string; way: string; all: string[] }; choose: (name: string) => unknown };
  let { page, labels = W.playlistSorts }: { page: Ordered; labels?: Record<string, string> } = $props();
  const sort = $derived(page.order);
</script>

{#if sort}
  <div class="bar">
    <button
      class="chip on"
      aria-label="{W.sortBy} {labels[sort.name] ?? sort.name}"
      onclick={(e) => ui.drop(e, sort.all.map((s) => ({ label: labels[s] ?? s, chosen: s === sort.name, run: () => void page.choose(s) })))}
    >
      {labels[sort.name] ?? sort.name}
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
