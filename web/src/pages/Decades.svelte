<script lang="ts">
  // The decades with songs in the index, newest first, as Android's list: each its songs counted, opening its
  // songs (the core's `browse_decades`).
  import { read } from "../rpc";
  import { found } from "../state/find.svelte";
  import { reading } from "../state/library.svelte";
  import { href } from "../state/route.svelte";
  import type { Decade } from "../state/types";
  import { W } from "../words";
  import FindField from "../ui/FindField.svelte";
  import Icon from "../ui/Icon.svelte";
  import Lines from "../ui/Lines.svelte";
  import SortButton from "../ui/SortButton.svelte";
  import Page from "../ui/Page.svelte";

  const page = reading("decades", () => ({ kind: "decades" }), (asked) => read<{ decades: Decade[] }>(asked).then((p) => p.decades ?? []));
  let find = $state("");
  let reversed = $state(false);
  const kept = found(() => page.data ?? [], (d) => [W.decade(d.start)], () => find);
</script>

<Page section="Decades" ready={!!page.data} error={page.error}>
  {#snippet head()}<FindField bind:value={find} label={W.find} />{/snippet}
  {#if page.data?.length}
    <div class="bar list-bar">
      <SortButton name="year" way={reversed ? "up" : "down"} orders={["year"]} labels={{ year: W.year }} choose={() => reversed = !reversed} />
    </div>
  {/if}
  {#if page.data?.length}
    {#if find.trim() && !kept.rows.length}<p class="empty"><Icon name="search" />{W.nothingMatches(find.trim())}</p>{/if}
    <Lines lines={(reversed ? [...kept.rows].reverse() : kept.rows).map((d) => ({ key: String(d.start), href: href("decade", String(d.start)), name: W.decade(d.start), count: d.songCount }))} />
  {:else if page.data}<p class="empty"><Icon name="music-note" />{W.noIndex}</p>{/if}
</Page>
