<script lang="ts">
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";

  // A list's order and which way it runs (`way`), which opens the others; picking the one in use turns it
  // around. A list with one order (Decades) has nothing to pick: the button turns it around at once, and
  // `ways` names where it runs now ("Newest first") for a screen reader and the pointer's tip.
  let { name, way, orders, labels, choose, ways }: {
    name: string;
    way: string | undefined;
    orders: string[];
    labels: Record<string, string>;
    choose: (name: string) => unknown;
    ways?: Record<string, string>;
  } = $props();
  const label = $derived(labels[name] ?? name);
  const runs = $derived(way ? ways?.[way] : undefined);
</script>

<button
  class="chip on sort-chip list-action"
  aria-label={runs ? `${W.sortBy} ${label}, ${runs}` : `${W.sortBy} ${label}`}
  data-hint={runs}
  onclick={(e) => (orders.length <= 1 ? void choose(name) : ui.drop(e, orders.map((s) => ({ label: labels[s] ?? s, chosen: s === name, run: () => void choose(s) }))))}
>
  {label}
  {#if way === "up"}<Icon name="arrow-up" />{:else if way === "down"}<Icon name="arrow-down" />{/if}
</button>
