<script lang="ts">
  // What this browser played, newest first, a page at a time as the list nears its end; and a way to
  // forget it (the core's `history_page`, `history_clear`).
  import { ask, read } from "../rpc";
  import { library } from "../state/library.svelte";
  import { paged } from "../state/paged.svelte";
  import { href } from "../state/route.svelte";
  import type { Song } from "../state/types";
  import { W } from "../words";
  import Empty from "../ui/Empty.svelte";
  import Page from "../ui/Page.svelte";
  import ReadOn from "../ui/ReadOn.svelte";
  import SongList from "../ui/SongList.svelte";

  type Place = { startedMs: number; row: number };
  const page = paged("history", () => "history", async (_, after?: Place) => {
    const p = await read<{ songs: Song[]; next: Place | null }>({ kind: "history", after: after ?? null });
    return { rows: p.songs ?? [], next: p.next };
  });
  const songs = $derived(page.rows ?? []);

  async function clear() {
    await ask("history_clear");
    library.changed();
  }
</script>

<Page title={W.history} back sketch="Songs" ready={!!page.rows} error={page.error} again={page.again}>
  {#snippet head()}
    <span class="actions">
      <a class="text-action" href={href("stats")}>{W.listeningStats}</a>
      {#if songs.length}<button class="text-action" onclick={() => void clear()}>{W.clearHistory}</button>{/if}
    </span>
  {/snippet}
  {#if songs.length}<SongList {songs} />{:else}<Empty icon="clock-rotate-right" title={W.none.History} line={W.noneLine.History} />{/if}
  <ReadOn list={page} />
</Page>

<style>
  .actions {
    display: flex;
    gap: 4px;
  }
  .actions a {
    display: inline-flex;
    align-items: center;
    color: var(--ink);
    text-decoration: none;
  }
  .actions a:hover {
    background: var(--hover);
  }
  .actions a:active {
    background: var(--press);
  }
</style>
