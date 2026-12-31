<script lang="ts">
  // The bare glyphs at the end of a page's list head, as the core offers them (`page_actions`): a browser
  // keeps no downloads, so what is left is Add to queue, an artist's Instant mix and an imported playlist's
  // Sync (`onsync`) and Share (`share`, what the share sheet makes a link to). `artist`: an artist's page
  // queues everything theirs.
  import type { PageAction } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import { ui } from "../state/ui.svelte";
  import type { Kept, Song } from "../state/types";
  import { W } from "../words";
  import Icon from "./Icon.svelte";

  let { tools, songs = [], artist, onqueue, onsync, share }: { tools: PageAction[]; songs?: Song[]; artist?: Kept & { id: string }; onqueue?: () => void; onsync?: () => void; share?: NonNullable<typeof ui.sharing> } = $props();

  function enqueue() {
    if (artist) void player.queueWhole("artist", artist.id, false, artist);
    else void player.enqueue(songs, false);
  }
</script>

{#each tools as t (t)}
  {#if t === "Update" && onsync}
    <button class="glyph quiet" aria-label={W.sync} data-hint onclick={onsync}><Icon name="refresh-double" /></button>
  {:else if t === "AddToQueue"}
    <button class="glyph quiet" aria-label={W.addToQueue} data-hint onclick={onqueue ?? enqueue}><Icon name="playlist" /></button>
  {:else if t === "InstantMix" && artist}
    <button class="glyph quiet" aria-label={W.radio} data-hint onclick={() => void player.artistRadio(artist.id, artist)}><Icon name="sparks" /></button>
  {:else if t === "Share" && share}
    <button class="glyph quiet" id="page-share" aria-label={W.share} data-hint onclick={() => (ui.sharing = share)}><Icon name="share-ios" /></button>
  {/if}
{/each}
