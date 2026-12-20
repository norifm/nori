<script lang="ts">
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";

  let { name, way, orders, labels, choose }: {
    name: string;
    way: string | undefined;
    orders: string[];
    labels: Record<string, string>;
    choose: (name: string) => unknown;
  } = $props();
  const label = $derived(labels[name] ?? name);
</script>

<button
  class="chip on sort-chip list-action"
  aria-label="{W.sortBy} {label}"
  onclick={(e) => orders.length === 1 ? choose(name) : ui.drop(e, orders.map((s) => ({ label: labels[s] ?? s, chosen: s === name, run: () => void choose(s) })))}
>
  {label}
  {#if way === "up"}<Icon name="arrow-up" />{:else if way === "down"}<Icon name="arrow-down" />{/if}
</button>
