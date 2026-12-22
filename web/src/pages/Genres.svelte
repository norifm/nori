<script lang="ts">
  // Every genre with songs, ordered by song count or name (the core's `genre_sorts`).
  import { read } from "../rpc";
  import { found } from "../state/find.svelte";
  import { collections } from "../state/library.svelte";
  import { href } from "../state/route.svelte";
  import type { Genre } from "../state/types";
  import { W } from "../words";
  import CollectionOrder from "../ui/CollectionOrder.svelte";
  import Empty from "../ui/Empty.svelte";
  import Lines from "../ui/Lines.svelte";
  import Page from "../ui/Page.svelte";

  const page = collections("genres", "genres", (by) =>
    read<{ genres: Genre[] }>({ kind: "genres", sort: by.name, reversed: by.reversed }).then((p) => p.genres ?? []),
  );
  let find = $state("");
  const kept = found(() => page.data ?? [], (g) => [g.name], () => find);
</script>

<Page bind:find section="Genres" sketch="Genres" ready={!!page.data} error={page.error}>
  <CollectionOrder {page} labels={W.genreSorts} />
  {#if !kept.rows.length}<Empty icon="view-grid" title={W.none.Genres} line={W.noneYet} find={page.data?.length ? find : ""} />{/if}
  <Lines lines={kept.rows.map((g) => ({ key: g.name, href: href("genre", g.name), name: g.name, count: g.songCount }))} />
</Page>
