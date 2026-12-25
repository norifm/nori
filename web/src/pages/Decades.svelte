<script lang="ts">
  // The decades with songs in the index, as Android's list: each its songs counted, opening its songs (the
  // core's `browse_decades`). The newest first, or the oldest while turned around (`decade_order`: the page's
  // own, kept by nothing), and Find, which keeps the decades a year or a name matches (`matching_decades`).
  import { ask, read } from "../rpc";
  import { reading } from "../state/library.svelte";
  import { href } from "../state/route.svelte";
  import type { Decade } from "../state/types";
  import { W } from "../words";
  import Empty from "../ui/Empty.svelte";
  import Lines from "../ui/Lines.svelte";
  import SortButton from "../ui/SortButton.svelte";
  import Page from "../ui/Page.svelte";

  type Order = { name: string; reversed: boolean; way: string; all: string[] };
  /** The order turned to on this page; none until the first turn, which starts from the core's (the newest first). */
  let turned = $state.raw<Order>();
  // Read again in the order turned to, the decades shown until the new answer, as Genres' order.
  const page = reading("decades", () => "decades", async () => {
    const order: Order = turned ?? JSON.parse(await ask<string>("decade_order", false));
    const asked = { kind: "decades", sort: order.name, reversed: order.reversed };
    return { order, decades: (await read<{ decades: Decade[] }>(asked)).decades ?? [] };
  });
  const order = $derived(page.data?.order);
  const decades = $derived(page.data?.decades ?? []);
  async function turn() {
    if (order) turned = JSON.parse(await ask<string>("decade_order", order.reversed, order.name));
  }

  let find = $state("");
  /** Those Find keeps, by their place in the list and the names shown; all of them while it is blank. */
  let kept = $state.raw<Decade[]>([]);
  $effect(() => {
    const all = decades;
    const query = find;
    if (!query.trim()) return void (kept = all);
    let gone = false;
    const starts = JSON.stringify(all.map((d) => d.start));
    const labels = JSON.stringify(all.map((d) => W.decade(d.start)));
    void ask<string>("matching_decades", starts, labels, query).then((r) => !gone && (kept = (JSON.parse(r) as number[]).map((i) => all[i])));
    return () => {
      gone = true;
    };
  });
</script>

<Page bind:find section="Decades" ready={!!page.data} error={page.error} again={page.again}>
  <div class="bar list-bar">
    {#if order}<SortButton name={order.name} way={order.way} orders={order.all} labels={W.decadeSorts} ways={W.decadeWays} choose={() => void turn()} />{/if}
  </div>
  {#if decades.length}
    {#if find.trim() && !kept.length}<Empty icon="calendar" title={W.none.Decades} {find} />{/if}
    <Lines lines={kept.map((d) => ({ key: String(d.start), href: href("decade", String(d.start)), name: W.decade(d.start), count: d.songCount }))} />
  {:else}<Empty icon="calendar" title={W.none.Decades} line={W.noneLine.Decades} />{/if}
</Page>
