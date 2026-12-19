<script lang="ts">
  import { W } from "../words";
  import SortButton from "./SortButton.svelte";

  // A list's order and which way it runs, which opens the others (`order.all`, by name); picking the one in
  // use turns it around. A collection's (`collections`) or a playlist's songs'.
  type Ordered = { order?: { name: string; way: string; all: string[] }; choose: (name: string) => unknown };
  let { page, labels = W.playlistSorts }: { page: Ordered; labels?: Record<string, string> } = $props();
  const sort = $derived(page.order);
</script>

{#if sort}
  <div class="bar list-bar">
    <SortButton name={sort.name} way={sort.way} orders={sort.all} {labels} choose={(name) => page.choose(name)} />
  </div>
{/if}
