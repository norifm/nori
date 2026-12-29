<script lang="ts">
  // Songs as rows on the page's paper, under their columns' heads as the desktop's: a click plays them from
  // there, as the page's list (`kind`, `id`, `source`); each has its menu (`extra`: the page's own entries).
  // `numbered` shows track numbers instead of covers (an album's); `rows` the positions shown (a disc's), `lines`
  // what stands beside each one's title (the core's: nothing for the album's own artist);
  // `shown` only the first few, with Show all under them; `moved`, each row's handle drags it to another
  // place (a playlist's); `one`, a click plays that song alone (a search's results). Each seal is the core's,
  // asked again once the marks move elsewhere (`sealed`).
  import { library, sealed } from "../state/library.svelte";
  import { keyed } from "../state/shortcuts.svelte";
  import { player } from "../state/player.svelte";
  import { songMenu } from "../state/menus";
  import { rowPlay, type SongRows } from "../state/songRows";
  import { sources } from "../state/sources.svelte";
  import { beside, pointer, ui, type Item } from "../state/ui.svelte";
  import type { Song } from "../state/types";
  import { W } from "../words";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import { Near } from "./near.svelte";
  import PlayingBars from "./PlayingBars.svelte";
  import { sortable } from "./sortable";

  let {
    songs,
    kind = "",
    id = "",
    source,
    headings,
    numbered = false,
    rows,
    lines,
    shown,
    moved,
    one = false,
    libraryOnly = false,
    extra = () => [],
  }: SongRows & { headings?: Map<number, string>; numbered?: boolean; rows?: number[]; lines?: string[]; shown?: number; moved?: (from: number, to: number) => unknown; libraryOnly?: boolean; extra?: (s: Song, i: number) => Item[] | Promise<Item[]> } = $props();
  const playingKey = $derived(player.song?.key);
  let all = $state(false);
  const at = $derived(rows ?? songs.map((_, i) => i));
  const seal = sealed("song", () => at.map((i) => songs[i]));
  /** Song `s` with its seal as shown, for its menu. */
  const shownAs = (s: Song) => ({ ...s, starred: seal(s) });
  const drawn = $derived(all || shown === undefined ? at : at.slice(0, shown));
  // Day headings take one virtual row. Song actions always use the original queue position.
  const pieces = $derived(headings?.size ? drawn.flatMap((i): (string | number)[] => {
    const label = headings?.get(i);
    return label ? [label, i] : [i];
  }) : drawn);
  const pieceKey = (row: number | string, at: number) => typeof row === "string" ? `day:${at}` : `${row}:${songs[row].id}`;
  const near = new Near(() => pieces.length, "li:not(.gap)");
  /** What the keys do to a row (shortcuts.svelte.ts): x plays from it, X shuffles the list, a and A queue it,
   * f seals it or not. */
  const keysOf = (s: Song, play: () => unknown) => ({
    play,
    shuffle: one ? undefined : () => player.play(songs, 0, true, kind, id, source),
    queue: (next: boolean) => player.enqueue([s], next),
    star: () => !s.unsealed && library.change({ kind: "star", what: "song", id: s.id, source: s.source ?? undefined, on: !seal(s) }).then(() => player.refresh()),
  });
</script>

{#if ui.wide && !numbered && !one && !headings?.size}
  <div class="heads" aria-hidden="true">
    <span class="cols"><span></span><span>{W.songHeads.song}</span><span>{W.songHeads.artist}</span><span>{W.songHeads.album}</span></span>
    <span class="seal"></span><span class="len">{W.songHeads.time}</span><span class="room dots"></span>{#if moved}<span class="room"></span>{/if}
  </div>
{/if}
<ol class="songs" class:numbered class:bare={lines?.every((l) => !l)} use:near.watch use:sortable={{ moved: (from, to) => moved?.(from, to), edgeScroll: "page", long: () => (near.long ? { first: 0, count: drawn.length } : null), hold: (at) => near.hold(at) }}>
  {#each near.pieces as p (p.gap ? `gap:${p.nth}` : pieceKey(pieces[p.at], p.at))}
    {#if p.gap}<li class="gap" aria-hidden="true" style:height={near.tall(p)}></li>{:else}
    {@const row = pieces[p.at]}
    {#if typeof row === "string"}
      <li class="day" data-piece={p.at}><h2 class="section-title">{row}</h2></li>
    {:else}
    {@const i = row}
    {@const s = songs[i]}
    {@const play = rowPlay(player, { songs, kind, id, source, one }, i)}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <li inert={libraryOnly && !!s.isExternal} oncontextmenu={(e) => (e.preventDefault(), void songMenu(shownAs(s), pointer(e), { play, extra: extra(s, i) }))} class:now={s.key === playingKey} data-row={moved ? "" : undefined} data-at={i} data-piece={p.at} aria-setsize={near.long ? drawn.length : undefined} aria-posinset={near.long ? (headings?.size ? i : p.at) + 1 : undefined} use:keyed={keysOf(s, play)}>
      <button class="play" onclick={play}>
        {#if numbered}
          <span class="n">{#if s.key === playingKey}<span class="now-bars"><PlayingBars moving={player.advancing} w={14} h={13} /></span>{:else}{s.track || i + 1}{/if}</span>
        {:else}
          <span class="art"><Cover src={s.cover} radius="var(--row-art)" mark={sources.mark(s)} /></span>
        {/if}
        <span class="title clip">{#if one && s.isExternal && !s.artist}<Icon name="cloud-download" inline />{/if}{s.title}</span>
        {#if !lines || lines[p.at]}<span class="artist clip">{#if one && s.isExternal && s.artist}<Icon name="cloud-download" inline />{/if}{lines?.[p.at] ?? s.artist}</span>{/if}
        {#if !numbered}<span class="album clip">{s.album}</span>{/if}
      </button>
      <span class="seal">{#if seal(s)}<span class="starred" aria-label={W.favorite}><Icon name="sealed" /></span>{/if}</span>
      <span class="len">{W.time(s.duration * 1000)}</span>
      <button class="more" aria-label={W.more} title={W.more} onclick={(e) => void songMenu(shownAs(s), beside(e), { play, extra: extra(s, i) })}><Icon name="more-horiz" /></button>
      {#if moved}
        <button class="handle" data-handle aria-label={W.reorder} title={W.reorder} onkeydown={(e) => {
          if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
          e.preventDefault();
          e.stopPropagation();
          const to = i + (e.key === "ArrowUp" ? -1 : 1);
          if (!e.repeat && to >= 0 && to < songs.length) void moved?.(i, to);
        }}><Icon name="menu" /></button>
      {/if}
    </li>
    {/if}
    {/if}
  {/each}
</ol>
{#if drawn.length < at.length}<button class="text-action all" onclick={() => (all = true)}>{W.showAll}</button>{/if}

<style>
  .all {
    margin-top: 8px;
  }
  /* The rows' words start at the page's edge; their hover reaches 8 px past it. */
  .songs {
    list-style: none;
    margin: 0 -8px;
    padding: 0;
  }
  li {
    position: relative;
    display: flex;
    align-items: center;
    gap: 8px;
    padding-right: 8px;
    border-radius: 10px;
  }
  .day {
    padding-left: 8px;
    height: 62px;
  }
  @media (min-width: 720px) {
    .day { height: 56px; }
  }
  li:not(.gap, .day):hover {
    background: var(--hover);
  }
  li:has(> .play:active) {
    background: var(--press);
  }
  li:global(.held) {
    z-index: 1;
    background: var(--surface);
    box-shadow: 0 0 0 var(--hairline) var(--hair);
  }
  .handle {
    display: grid;
    place-items: center;
    width: 32px;
    height: 32px;
    color: var(--ink2);
    cursor: grab;
    touch-action: none;
  }
  .handle :global(.icon) {
    width: 20px;
    height: 20px;
  }
  .play {
    flex: 1;
    min-width: 0;
    display: grid;
    grid-template-columns: 44px 2fr 1.4fr 1.4fr;
    align-items: center;
    column-gap: 14px;
    padding: 9px 8px;
    text-align: left;
  }
  .numbered .play {
    grid-template-columns: 30px 2fr 1.4fr;
  }
  .n {
    color: var(--ink2);
    font-variant-numeric: tabular-nums;
    display: flex;
    justify-content: center;
  }
  .art {
    width: 44px;
  }
  .title {
    font-size: 16px;
    line-height: 21px;
  }
  .now .title {
    color: var(--accent);
  }
  .artist,
  .album {
    color: var(--ink2);
  }
  /* A column of its own, so the times stand under their head whether a row is sealed or not. */
  .seal {
    display: flex;
    width: 20px;
    flex: none;
  }
  .starred {
    color: var(--accent);
  }
  /* The seal the size of the row's other glyphs, so its line is theirs. */
  .starred :global(.icon) {
    width: 20px;
    height: 20px;
  }
  .len {
    color: var(--ink2);
    font-size: 13px;
    font-variant-numeric: tabular-nums;
    min-width: 44px;
    text-align: right;
  }
  .more {
    display: grid;
    place-items: center;
    width: 40px;
    height: 40px;
    border-radius: 50%;
    color: var(--ink2);
    flex: none;
  }
  .more :global(.icon) {
    width: 20px;
    height: 20px;
  }
  .more:hover {
    background: var(--hover);
  }
  .more:active {
    background: var(--press);
  }
  @media (hover: hover) {
    .more {
      opacity: 0;
    }
    li:hover .more,
    .more:focus-visible {
      opacity: 1;
    }
  }
  /* The desktop's list on a wide window: rows 56 px high with covers (44 numbered), small words, the song,
     artist and album sharing the room 4:3:3 under their heads. */
  @media (min-width: 720px) {
    .songs {
      --row-art: 5px;
    }
    li {
      border-radius: 7px;
      gap: 8px;
      padding-right: 12px;
    }
    .play {
      grid-template-columns: 44px 4fr 3fr 3fr;
      column-gap: 12px;
      min-height: 56px;
      padding: 6px 0 6px 8px;
      font-size: 13px;
    }
    /* Over the columns, as the desktop's: 28 px high, small and quiet. */
    .heads {
      display: flex;
      align-items: center;
      gap: 8px;
      height: 28px;
      margin: 0 -8px;
      padding-right: 12px;
      font-size: 12px;
      font-weight: 600;
      color: var(--ink2);
    }
    .cols {
      flex: 1;
      min-width: 0;
      display: grid;
      grid-template-columns: 44px 4fr 3fr 3fr;
      column-gap: 12px;
      padding-left: 8px;
    }
    .room {
      width: 32px;
      flex: none;
    }
    .heads .len {
      font-size: 12px;
    }
    /* An album's keep to the page's column, as its head does. */
    .numbered {
      margin: 0;
    }
    .numbered .play {
      grid-template-columns: 24px 2fr 1fr;
      min-height: 44px;
      padding-block: 0;
    }
    .bare .play {
      grid-template-columns: 24px 1fr;
    }
    .n {
      justify-content: flex-end;
    }
    .title {
      font-size: 13px;
      line-height: 17px;
    }
    .seal {
      width: 15px;
    }
    .starred :global(.icon) {
      width: 15px;
      height: 15px;
    }
    .more {
      width: 32px;
      height: 32px;
    }
  }
  /* With a pointer the time stands at the row's end, and the menu's dots in its place under the pointer. */
  @media (min-width: 720px) and (hover: hover) {
    .dots {
      display: none;
    }
    .more {
      position: absolute;
      right: 6px;
    }
    li:has(.handle) .more {
      right: 46px;
    }
    .len {
      transition: opacity 120ms;
    }
    li:hover .len,
    li:has(.more:focus-visible) .len {
      opacity: 0;
    }
  }
  @media (max-width: 719px) {
    .songs {
      --row-art: var(--r-cover);
    }
    .play {
      grid-template-columns: 44px 1fr;
      row-gap: 1px;
      padding-left: 8px;
    }
    /* A title alone takes the height of two lines, and stands level with its number. */
    .numbered .play {
      grid-template-columns: 30px 1fr;
      min-height: 58px;
    }
    .title:last-child {
      grid-row: span 2;
    }
    .art,
    .n {
      grid-row: span 2;
    }
    .title,
    .artist {
      grid-column: 2;
    }
    .artist {
      font-size: 13px;
    }
    .album {
      display: none;
    }
  }
  /* The song playing: its bars in the accent. */
  .now-bars {
    display: flex;
    color: var(--accent);
  }
</style>
