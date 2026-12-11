<script lang="ts">
  // Every genre with songs, by name, as Android's list: each its songs counted (the core's `genres_listed`).
  import { read } from "../rpc";
  import { found } from "../state/find.svelte";
  import { reading } from "../state/library.svelte";
  import { href } from "../state/route.svelte";
  import type { Genre } from "../state/types";
  import { W } from "../words";
  import FindField from "../ui/FindField.svelte";
  import Icon from "../ui/Icon.svelte";
  import Lines from "../ui/Lines.svelte";
  import Page from "../ui/Page.svelte";

  const page = reading("genres", () => ({ kind: "genres" }), (asked) => read<{ genres: Genre[] }>(asked).then((p) => p.genres ?? []));
  let find = $state("");
  const kept = found(() => page.data ?? [], (g) => [g.name], () => find);
</script>

<Page section="Genres" sketch="Genres" ready={!!page.data} error={page.error}>
  {#snippet head()}<FindField bind:value={find} label={W.find} />{/snippet}
  {#if find.trim() && !kept.rows.length}<p class="empty"><Icon name="search" />{W.nothingMatches(find.trim())}</p>{/if}
  <Lines lines={kept.rows.map((g) => ({ key: g.name, href: href("genre", g.name), name: g.name, count: g.songCount }))} />
</Page>
