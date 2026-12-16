<script lang="ts">
  // A Home row of songs, as the desktop's: rows of four in columns that scroll sideways (`Shelf`), each the
  // cover, the title and artist and the time, raised under the pointer with a play glyph over the cover. A
  // click plays the row from that song; a right click opens the song's menu.
  import { player } from "../state/player.svelte";
  import { songMenu } from "../state/menus";
  import { sources } from "../state/sources.svelte";
  import { pointer } from "../state/ui.svelte";
  import type { Song } from "../state/types";
  import { W } from "../words";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import Shelf from "./Shelf.svelte";

  let { songs }: { songs: Song[] } = $props();
  /** Songs a column holds, as the desktop's shelf. */
  const ROWS = 3;
  const columns = $derived(Array.from({ length: Math.ceil(songs.length / ROWS) }, (_, c) => songs.slice(c * ROWS, c * ROWS + ROWS).map((_, r) => c * ROWS + r)));
  const play = (i: number) => void player.play(songs, i);
</script>

<div class="song-shelf">
  <Shelf count={columns.length} least={280}>
    {#each columns as column, c (c)}
      <ol class="column">
        {#each column as i (`${i}:${songs[i].key}`)}
          {@const s = songs[i]}
          <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
          <li class:now={s.key === player.song?.key} oncontextmenu={(e) => (e.preventDefault(), void songMenu(s, pointer(e), { play: () => play(i) }))}>
            <button onclick={() => play(i)}>
              <span class="art"><Cover src={s.cover} mark={sources.mark(s)} /><Icon name="play-solid" /></span>
              <span class="words"><span class="title clip">{s.title}</span><span class="sub clip">{s.artist}</span></span>
              <span class="len">{W.time(s.duration * 1000)}</span>
            </button>
          </li>
        {/each}
      </ol>
    {/each}
  </Shelf>
</div>

<style>
  /* On a phone a column is most of the window, the next one showing at its edge. */
  .song-shelf :global(.shelf-cards:not(.whole) .row) {
    grid-auto-columns: 85%;
  }
  .column {
    list-style: none;
    margin: 0 -6px;
    padding: 0;
    min-width: 0;
  }
  button {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 6px;
    border-radius: 14px;
    text-align: left;
  }
  button:hover {
    background: var(--hover);
  }
  button:active {
    background: var(--press);
  }
  .art {
    position: relative;
    width: 44px;
    flex: none;
  }
  .art :global(.icon) {
    position: absolute;
    inset: 0;
    margin: auto;
    width: 16px;
    height: 16px;
    color: var(--ink);
    opacity: 0;
  }
  button:hover .art :global(.icon) {
    opacity: 1;
  }
  button:hover .art :global(.cover) {
    opacity: 0.45;
  }
  .words {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .title {
    font-size: 14px;
    line-height: 19px;
    font-weight: 500;
  }
  .now .title {
    font-weight: 600;
    color: var(--accent);
  }
  .sub {
    font-size: 12.5px;
    line-height: 16px;
    color: var(--ink2);
  }
  .len {
    color: var(--ink2);
    font-size: 13px;
    font-variant-numeric: tabular-nums;
  }
</style>
