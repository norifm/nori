<script lang="ts">
  import { pack, unpack, same } from "../records";
  import type { ScopeRequest } from "../rpc";
  // A genre's or a decade's page (Genre, Decade), as Android's: under its head (its picture, its name, Play,
  // Shuffle and ⋯, which take all its songs), its views as tabs, each saying how many it holds, the one shown
  // underlined (the core's `SongsView`: one choice for every such page, kept by the core, `songs_view`); then the
  // Library's own Albums, Artists or Songs list with the genre or the decade locked in its filter (`scope`),
  // with the Library's bar, orders, Filter and Find. Without an offline index, or with neither albums nor
  // artists, it lists its songs alone, as it always did. `kind`, `id`: where its songs play from. With an index it
  // stands so from the start (`scope_opening`): its name and the list it was left on, its picture, counts and
  // songs filling in once read, rather than an album's head until then.
  import { ask, latest, read } from "../rpc";
  import { addToPlaylist } from "../state/menus";
  import { reading } from "../state/library.svelte";
  import { dropParts } from "../state/route.svelte";
  import { player } from "../state/player.svelte";
  import type { LibraryFilter, SongsView } from "../state/types";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Albums from "../pages/Albums.svelte";
  import Artists from "../pages/Artists.svelte";
  import Songs from "../pages/Songs.svelte";
  import Hero from "./Hero.svelte";
  import Icon from "./Icon.svelte";
  import { revealTab } from "./revealTab";
  import { underline } from "./underline";
  import Page from "./Page.svelte";
  import SongList from "./SongList.svelte";

  let { top, title, asks, kind, id }: { top: string; title: string; asks: () => ScopeRequest; kind: string; id: string } = $props();
  // The page's name for a check: it does not change while the page is shown.
  // svelte-ignore state_referenced_locally
  const page = reading(top, () => asks(), (asked) => read(asked));
  const songs = $derived(page.data?.songs ?? []);
  const summary = $derived(page.data?.summary);
  type Views = { views: SongsView[]; shown: SongsView };
  /** What its lists are locked to and the view it was left on, before its read; null without an index. */
  let opening = $state.raw<{ scope: LibraryFilter; shown: SongsView } | null>(null);
  // Asked once, as its read is: leaving, the page is handed the next one's address before it goes.
  // svelte-ignore state_referenced_locally
  void ask("scope_opening", pack(asks())).then(
    (v) => (opening = unpack(v)),
    () => {},
  );
  // Keep the list's input stable when only the counts change. It already follows library edits.
  const scope = $derived(same(opening?.scope, page.data?.scope) ? opening?.scope : page.data?.scope ?? opening?.scope);
  /** Keep this page's tabs and list mounted while the core checks the new summary. */
  let views = $state.raw<{ of: string } & Views>();
  $effect(() => {
    const of = summary;
    if (!of) return;
    const pageId = id;
    return latest(ask("songs_view", pack(of)), (v) => {
      const next = unpack<Views>(v);
      // The saved tab may have been unavailable when this page opened.
      if (views?.of === pageId && next.views.includes(views.shown)) next.shown = views.shown;
      views = { of: pageId, ...next };
    });
  });
  async function pick(view: SongsView) {
    const of = summary;
    if (!of) return;
    const next = unpack<Views>(await ask("songs_view", pack(of), view));
    if (next.shown !== views?.shown) dropParts("filter", "find", "picked");
    views = { of: id, ...next };
  }
  const now = $derived(summary && views?.of === id ? views : undefined);
  const alone = $derived(!!page.data && (!summary || now?.views.length === 0));
  /** The view shown: the one its summary picks, and until then the one it was left on. */
  const shown = $derived(now?.shown ?? opening?.shown);
  const sections = { albums: "Albums", artists: "Artists", songs: "Songs" };
  /** How many songs it has and how long they are: said by its summary where the page came without them. */
  const count = $derived(songs.length || (summary?.songs ?? 0));
  const seconds = $derived(songs.length ? songs.reduce((n, s) => n + (s.duration ?? 0), 0) : (summary?.seconds ?? 0));
  const play = (shuffle: boolean) => {
    const asked = asks();
    void (songs.length ? player.play(songs, 0, shuffle, kind, id) : player.playWhole(asked.kind, asked.kind === "genre" ? asked.name : String(asked.start), shuffle, { source: null }));
  };
  const save = async () => void addToPlaylist(songs.length ? songs : (await read({ ...asks(), songs: true })).songs);
</script>

<Page libraryPage title={alone ? title : ""} back sketch="Grouped" ready={alone || (!!scope && !!shown)} error={page.error} again={page.again} head={alone ? songsHead : undefined}>
  {#if alone}
    <SongList {songs} {kind} {id} />
  {:else if shown && scope}
    <Hero cover={summary?.covers[0]} mosaic={summary?.covers ?? []} collection pending={!page.data} {title} label={count ? W.listCaption(count, seconds) : ""} playable={count > 0} page={id ? { kind, id } : undefined} onplay={play}>
      {#snippet actions()}{@render more()}{/snippet}
    </Hero>
    <!-- Another genre's lists start over: their filter and Find were this one's. -->
    {#key id}
      {#if shown === "albums"}<Albums {scope} {top} lead={tabs} />
      {:else if shown === "artists"}<Artists {scope} {top} lead={tabs} />
      {:else}<Songs {scope} {top} lead={tabs} />{/if}
    {/key}
  {/if}
</Page>

<!-- Its songs into a playlist, a new one or another, as an album's ⋯ offers. -->
{#snippet more()}<button class="glyph" aria-label={W.more} data-hint disabled={!count} onclick={() => void save().catch((e) => ui.say(W.pageFailed(e)))}><Icon name="more-horiz" /></button>{/snippet}

<!-- Without lists to choose, the head the page always had over its songs. -->
{#snippet songsHead()}
  <div class="actions">
    <button class="pill small" onclick={() => play(false)}><Icon name="play-solid" />{W.play}</button>
    <button class="pill small quiet" onclick={() => play(true)}><Icon name="shuffle" />{W.shuffle}</button>
    <span class="grow"></span>
    {@render more()}
  </div>
{/snippet}

{#snippet tabs()}
  <div class="views" use:revealTab={now?.shown} use:underline={now?.shown} role="tablist" aria-label={title}>
    <!-- Reserve the tab row until the counts arrive. -->
    {#if !now && shown}{#each Object.values(sections) as s (s)}<span class="chip held" role="tab" aria-selected="false" aria-hidden="true">{W.librarySections[s]} <small>00</small></span>{/each}{/if}
    {#each now?.views ?? [] as v (v)}<button class="chip" class:on={v === now?.shown} role="tab" aria-selected={v === now?.shown} data-view={v} onclick={() => void pick(v)}>{W.librarySections[sections[v]]} <small>{summary?.[v]}</small></button>{/each}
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
    overflow-x: auto;
    scrollbar-width: none;
    margin-inline-start: -8px;
    gap: 4px;
  }
  .views .chip {
    cursor: pointer;
  }
  @media (max-width: 379px) {
    .views {
      gap: 0;
      margin-inline-start: -5px;
    }
    .views .chip {
      --chip-inset: 5px;
      font-size: 14px;
    }
  }
  .views .held {
    visibility: hidden;
  }
  .views .chip:not(.on):hover {
    color: var(--ink);
  }
</style>
