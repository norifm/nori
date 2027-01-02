<script lang="ts">
  // Albums as two rows of small tiles that scroll sideways (`Shelf`), to go back to: Home's recently played,
  // as the other clients draw it. Each slot stays in place as its album changes, like a card's (`Cards`).
  import { know } from "../state/known";
  import { itemHref } from "../state/route.svelte";
  import { sources } from "../state/sources.svelte";
  import type { Album } from "../state/types";
  import Card from "./Card.svelte";
  import Shelf from "./Shelf.svelte";

  let { albums }: { albums: Album[] } = $props();
  /** Tiles in a column. */
  const ROWS = 2;
  const columns = $derived(Array.from({ length: Math.ceil(albums.length / ROWS) }, (_, c) => albums.slice(c * ROWS, (c + 1) * ROWS)));
</script>

<div class="tile-shelf">
  <Shelf count={columns.length} least={240}>
    {#each columns as column, c (c)}
      <div class="column">
        {#each column as a, r (r)}
          <Card tile stationary href={itemHref("album", a.id, a)} kind="album" id={a.id} cover={a.cover} title={a.name} sub={a.subtitle ?? a.artist} remote={a.isExternal} kept={a} mark={sources.mark(a)} onopen={() => know("album", a)} />
        {/each}
      </div>
    {/each}
  </Shelf>
</div>

<style>
  .tile-shelf {
    --grid-gap: 8px;
  }
  .tile-shelf :global(.shelf-cards:not(.whole) .row) {
    grid-auto-columns: 220px;
  }
  .column {
    display: flex;
    flex-direction: column;
    gap: var(--grid-gap);
    min-width: 0;
  }
  @media (min-width: 720px) {
    .tile-shelf {
      --grid-gap: 12px;
    }
    /* Level with the gap between the two rows, in the middle of the 132 px they take. */
    .tile-shelf :global(.arrow) {
      top: 49px;
    }
  }
</style>
