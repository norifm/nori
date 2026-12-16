<script lang="ts">
  // What this browser played, newest first, a page at a time as the list nears its end; and a way to
  // forget it (the core's `history_page`, `history_clear`).
  import { ask, read } from "../rpc";
  import { library, reading } from "../state/library.svelte";
  import { href } from "../state/route.svelte";
  import { ui } from "../state/ui.svelte";
  import type { Song } from "../state/types";
  import { W } from "../words";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import SongList from "../ui/SongList.svelte";

  type Place = { startedMs: number; row: number };
  let more = $state<Song[]>([]);
  let next = $state<Place | null>(null);
  let asking = false;
  const page = reading("history", () => "history", async () => {
    const p = await read<{ songs: Song[]; next: Place | null }>({ kind: "history", after: null });
    more = [];
    next = p.next;
    return p.songs ?? [];
  });
  // Another profile's pages read on go with it.
  $effect.pre(() => {
    void library.opened;
    more = [];
    next = null;
    asking = false;
  });
  const songs = $derived([...(page.data ?? []), ...more]);

  /** The page after those shown; dropped when another profile opened meanwhile. One that fails is said,
   * and the list nearing its end again asks again. */
  async function readOn() {
    if (!next || asking) return;
    asking = true;
    const opened = library.opened;
    try {
      const p = await read<{ songs: Song[]; next: Place | null }>({ kind: "history", after: next });
      if (opened !== library.opened) return;
      more = [...more, ...(p.songs ?? [])];
      next = p.next;
    } catch (e) {
      if (opened === library.opened) ui.say(W.pageFailed(e));
    } finally {
      if (opened === library.opened) asking = false;
    }
  }

  let end = $state<HTMLElement>();
  $effect(() => {
    if (!end) return;
    const seen = new IntersectionObserver((e) => e.some((x) => x.isIntersecting) && void readOn(), { rootMargin: "800px" });
    seen.observe(end);
    return () => seen.disconnect();
  });

  async function clear() {
    await ask("history_clear");
    library.changed();
  }
</script>

<Page title={W.history} back sketch="Songs" ready={!!page.data} error={page.error}>
  {#snippet head()}
    <span class="actions">
      <a class="text-action" href={href("stats")}>{W.listeningStats}</a>
      {#if songs.length}
        <button class="glyph" aria-label={W.more} title={W.more} onclick={(e) => ui.drop(e, [{ label: W.clearHistory, icon: "trash", run: clear }])}>
          <Icon name="more-horiz" />
        </button>
      {/if}
    </span>
  {/snippet}
  {#if songs.length}<SongList {songs} />{:else}<p class="empty">{W.nothingPlayed}</p>{/if}
  <div bind:this={end}></div>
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
