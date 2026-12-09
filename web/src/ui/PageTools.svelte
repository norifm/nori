<script lang="ts">
  // The bare glyphs at the end of a page's list head, as the core offers them (`page_actions`): a browser
  // keeps no downloads, so what is left is Add to queue, an artist's Instant mix and an imported playlist's
  // Sync (`onsync`). `artist`: an artist's page queues everything theirs.
  import { player } from "../state/player.svelte";
  import type { Kept, Song } from "../state/types";
  import { W } from "../words";
  import Icon from "./Icon.svelte";

  let { tools, songs = [], artist, onsync }: { tools: string[]; songs?: Song[]; artist?: Kept & { id: string }; onsync?: () => void } = $props();
</script>

{#each tools as t (t)}
  {#if t === "Update" && onsync}
    <button class="glyph quiet" aria-label={W.sync} title={W.sync} onclick={onsync}><Icon name="refresh-double" /></button>
  {:else if t === "AddToQueue"}
    <button class="glyph quiet" aria-label={W.addToQueue} title={W.addToQueue} onclick={() => void (artist ? player.queueWhole("artist", artist.id, false, artist) : player.enqueue(songs, false))}><Icon name="playlist" /></button>
  {:else if t === "InstantMix" && artist}
    <button class="glyph quiet" aria-label={W.radio} title={W.radio} onclick={() => void player.artistRadio(artist.id, artist)}><Icon name="sparks" /></button>
  {/if}
{/each}
