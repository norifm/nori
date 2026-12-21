<script lang="ts">
  import type { Snippet } from "svelte";
  import { W } from "../words";
  import SortButton from "./SortButton.svelte";

  // A list's order and which way it runs, which opens the others (`order.all`, by name); picking the one in
  // use turns it around. A collection's (`collections`) or a playlist's songs'.
  type Ordered = { order?: { name: string; way: string; all: string[] }; choose: (name: string) => unknown };
  let { page, children, labels = W.playlistSorts }: { page: Ordered; children?: Snippet; labels?: Record<string, string> } = $props();
  const sort = $derived(page.order);
</script>

{#if sort || children}
  <div class="bar list-bar">
    {#if sort}<SortButton name={sort.name} way={sort.way} orders={sort.all} {labels} choose={(name) => page.choose(name)} />{/if}
    {@render children?.()}
  </div>
{/if}
