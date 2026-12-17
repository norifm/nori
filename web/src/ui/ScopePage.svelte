<script lang="ts">
  // A genre's or a decade's page (Genre, Decade), as Android's: under its head (its picture, its name, Play,
  // Shuffle and ⋯, which take all its songs), its views as pills, each saying how many it holds, the one shown
  // raised (the core's `SongsView`: one choice for every such page, kept by the core, `songs_view`); then the
  // Library's own Albums, Artists or Songs list with the genre or the decade locked in its filter (`scope`),
  // with the Library's bar, orders, Filter and Find. Without an offline index, or with neither albums nor
  // artists, it lists its songs alone, as it always did. `kind`, `id`: where its songs play from.
  import { ask, read } from "../rpc";
  import { addToPlaylist } from "../state/menus";
  import { reading } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import type { LibraryFilter, ScopeRead, SongsView } from "../state/types";
  import { W } from "../words";
  import Albums from "../pages/Albums.svelte";
  import Artists from "../pages/Artists.svelte";
  import Songs from "../pages/Songs.svelte";
  import Hero from "./Hero.svelte";
  import Icon from "./Icon.svelte";
  import Page from "./Page.svelte";
  import SongList from "./SongList.svelte";

  let { top, title, asks, kind, id }: { top: string; title: string; asks: () => Record<string, unknown>; kind: string; id: string } = $props();
  // The page's name for a check: it does not change while the page is shown.
  // svelte-ignore state_referenced_locally
  const page = reading(top, () => asks(), (asked) => read<ScopeRead>(asked));
  const songs = $derived(page.data?.songs ?? []);
  const summary = $derived(page.data?.summary);
  // By their JSON, so a page read again with the same leaves the list under it as it is.
  const summaryJson = $derived(summary ? JSON.stringify(summary) : "");
  const scopeJson = $derived(page.data ? JSON.stringify(page.data.scope) : "");
  const scope = $derived(scopeJson ? (JSON.parse(scopeJson) as LibraryFilter) : undefined);

  /** The views the page's summary offers and the one shown (`of`: that summary), as the core says; asked
   * again with each read, as the view left may have changed meanwhile. */
  let views = $state.raw<{ of: string; views: SongsView[]; shown: SongsView }>();
  $effect(() => {
    const [of] = [summaryJson, page.data];
    if (!of) return;
    let gone = false;
    void ask<string>("songs_view", of).then((v) => !gone && (views = { of, ...JSON.parse(v) }));
    return () => {
      gone = true;
    };
  });
  async function pick(view: SongsView) {
    const of = summaryJson;
    views = { of, ...JSON.parse(await ask<string>("songs_view", of, view)) };
  }
  const now = $derived(views?.of === summaryJson ? views : undefined);
  const alone = $derived(!!page.data && (!summary || now?.views.length === 0));
  const count = (view: SongsView) => (view === "albums" ? W.albumCount(summary?.albums ?? 0) : view === "artists" ? W.artistCount(summary?.artists ?? 0) : W.songCount(summary?.songs ?? 0));
  const seconds = $derived(songs.reduce((n, s) => n + (s.duration ?? 0), 0));
  const play = (shuffle: boolean) => void player.play(songs, 0, shuffle, kind, id);
</script>

<Page title={alone ? title : ""} back sketch="Grouped" ready={!!page.data && (alone || !!now)} error={page.error} head={alone ? songsHead : undefined}>
  {#if alone}
    <SongList {songs} {kind} {id} />
  {:else if now && scope}
    <Hero cover={summary?.covers[0]} mosaic={summary?.covers} {title} label={songs.length ? W.listCaption(songs.length, seconds) : ""} playable={songs.length > 0} onplay={play}>
      {#snippet actions()}{@render more()}{/snippet}
    </Hero>
    <!-- Another genre's lists start over: their filter and Find were this one's. -->
    {#key scopeJson}
      {#if now.shown === "albums"}<Albums {scope} {top} lead={pills} />
      {:else if now.shown === "artists"}<Artists {scope} {top} lead={pills} />
      {:else}<Songs {scope} {top} lead={pills} />{/if}
    {/key}
  {/if}
</Page>

<!-- Its songs into a playlist, a new one or another, as an album's ⋯ offers. -->
{#snippet more()}<button class="glyph" aria-label={W.more} title={W.more} disabled={!songs.length} onclick={() => void addToPlaylist(songs)}><Icon name="more-horiz" /></button>{/snippet}

<!-- Without lists to choose, the head the page always had over its songs. -->
{#snippet songsHead()}
  <div class="actions">
    <button class="pill small" onclick={() => play(false)}><Icon name="play-solid" />{W.play}</button>
    <button class="pill small quiet" onclick={() => play(true)}><Icon name="shuffle" />{W.shuffle}</button>
    <span class="grow"></span>
    {@render more()}
  </div>
{/snippet}

{#snippet pills()}
  <div class="views" role="tablist" aria-label={title}>
    {#each now?.views ?? [] as v (v)}<button class="chip" class:on={v === now?.shown} role="tab" aria-selected={v === now?.shown} data-view={v} onclick={() => void pick(v)}>{count(v)}</button>{/each}
  </div>
{/snippet}

<style>
  .actions {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .grow {
    flex: 1;
  }
  .views {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .views .chip {
    cursor: pointer;
  }
  .views .chip:not(.on):hover {
    color: var(--ink);
  }
</style>
