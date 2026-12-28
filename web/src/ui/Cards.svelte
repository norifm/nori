<script lang="ts">
  import { keyAt } from "../state/keys";
  // Albums, artists or playlists as cards: a grid filling the page, or a shelf of one row that scrolls
  // sideways (`Shelf`). An album's line is the core's (`subtitle`: its artist and year). A card opened is
  // kept for its page's head (`known`). Given cells of its own (`children`), it lays those out in its grid.
  // `mosaics`: each playlist's mosaic, in their order, drawn in place of its cover where it has one.
  import { know } from "../state/known";
  import { itemHref, itemKey } from "../state/route.svelte";
  import { sources } from "../state/sources.svelte";
  import { W } from "../words";
  import type { Snippet } from "svelte";
  import type { Album, Artist, Playlist } from "../state/types";
  import Card from "./Card.svelte";
  import Icon from "./Icon.svelte";
  import Shelf from "./Shelf.svelte";
  import { come, go, settle } from "./motion";
  import { Near } from "./near.svelte";

  let { albums = [], artists = [], playlists = [], mosaics = [], row = false, stationary = false, libraryOnly = false, sub, children }: { albums?: Album[]; artists?: Artist[]; playlists?: Playlist[]; mosaics?: string[][]; row?: boolean; stationary?: boolean; libraryOnly?: boolean; sub?: (a: Album) => string; children?: Snippet } = $props();
  const near = new Near(() => (row ? 0 : albums.length), ".cell");
  // Home updates the contents of each slot so a reorder keeps the focused link
  // and the scroll snap target in place. Card fades only the contents.
  // A long grid's cards still appear directly as it scrolls.
  const settled: typeof settle = (node, places) => (stationary || near.long ? { duration: 0 } : settle(node, places));
  const came: typeof come = (node) => (stationary || near.long ? { duration: 0 } : come(node));
  const went: typeof go = (node) => (stationary || near.long ? { duration: 0 } : go(node));
</script>

{#if children}
  <div class="grid">{@render children()}</div>
{:else if albums.length === 0 && artists.length === 0 && playlists.length === 0}
  <p class="empty"><Icon name="music-note" />{W.empty}</p>
{:else if row}
  <Shelf count={albums.length + artists.length + playlists.length}>{@render cells()}</Shelf>
{:else}
  <div class="grid" use:near.watch>{@render cells()}</div>
{/if}

{#snippet cells()}
  {#each artists as a, ki (stationary ? ki : keyAt(artists, ki, (a) => itemKey(a.id, a)))}
    <!-- How many albums: two artists of one name are told apart. -->
    <div class="cell" inert={libraryOnly && !!a.isExternal} animate:settled in:came out:went><Card {stationary} href={itemHref("artist", a.id, a)} kind="artist" id={a.id} cover={a.cover} title={a.name} sub={a.albumCount ? W.albumCount(a.albumCount) : ""} round fallback="user" remote={a.isExternal} kept={a} mark={sources.mark(a)} onopen={() => know("artist", a)} /></div>
  {/each}
  {#each row ? albums.map((_, at) => ({ at, gap: 0, nth: 0 })) : near.pieces as p (stationary ? p.at : p.gap ? `gap:${p.nth}` : keyAt(albums, p.at, (a) => itemKey(a.id, a)))}
    {@const a = albums[p.at]}
    <div class={p.gap ? "gap" : "cell"} style:height={p.gap ? near.tall(p) : undefined} data-piece={p.at} inert={!!p.gap || (libraryOnly && !!a.isExternal)} animate:settled in:came out:went>{#if !p.gap}<Card {stationary} href={itemHref("album", a.id, a)} kind="album" id={a.id} cover={a.cover} title={a.name} sub={sub ? sub(a) : (a.subtitle ?? a.artist)} remote={a.isExternal} kept={a} mark={sources.mark(a)} onopen={() => know("album", a)} />{/if}</div>
  {/each}
  {#each playlists as p, ki (stationary ? ki : keyAt(playlists, ki, (p) => itemKey(p.id, p)))}
    {@const count = p.songCount ? W.songCount(p.songCount) : (p.comment ?? "")}
    {@const subText = p.shared && p.owner ? (count ? `${p.owner} · ${count}` : p.owner) : count}
    <div class="cell" inert={libraryOnly && !!p.remote} animate:settled in:came out:went><Card {stationary} href={itemHref("playlist", p.id, p)} kind="playlist" id={p.id} cover={p.cover} mosaic={mosaics[ki]} title={p.name} sub={subText} fallback="playlist" editable={!!p.editable} remote={p.remote} kept={p} mark={sources.mark(p)} onopen={() => know("playlist", p)} /></div>
  {/each}
{/snippet}

<style>
  .cell {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .gap {
    grid-column: 1 / -1;
  }
  /* The desktop's grid: as many columns as fit at 150 px at least, grown to fill the row. */
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
    gap: 24px var(--grid-gap);
  }
  @media (max-width: 719px) {
    .grid {
      grid-template-columns: repeat(auto-fill, minmax(140px, 1fr));
      gap: 18px var(--grid-gap);
    }
  }
</style>
