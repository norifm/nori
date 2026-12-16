<script lang="ts">
  import { feather } from "../state/coverLook";
  import { keyAt } from "../state/keys";
  // The search's results page, as the core lays it out (`search_layout`): the kind chips (All, then the kinds
  // found). All shows the top result with the best
  // songs beside it (under it on a phone), then a row of albums, artists and playlists; with a kind picked,
  // all of it in place. A click on a song plays that song alone (a search's results are not an album).
  import { facts, read } from "../rpc";
  import { library, reading } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import { itemMark, songMenu } from "../state/menus";
  import { sources } from "../state/sources.svelte";
  import { href, itemHref, route, searchFor } from "../state/route.svelte";
  import { forgetSearches, pick, remember, results, search, typed, type Item, type Kind, type View } from "../state/search.svelte";
  import { pointer, ui } from "../state/ui.svelte";
  import type { Decade, Genre, Song } from "../state/types";
  import { W } from "../words";
  import { come, go, settle } from "../ui/motion";
  import Cards from "../ui/Cards.svelte";
  import Cover from "../ui/Cover.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import Reads from "../ui/Reads.svelte";
  import SectionTitle from "../ui/SectionTitle.svelte";
  import SongList from "../ui/SongList.svelte";

  let field = $state<HTMLInputElement>();
  // The route holds the query: typed here, in the top bar, or reached by a link or Back.
  const page = reading("search", () => route.arg, typed);
  const query = $derived(route.arg.trim());
  const v = $derived(results(query));
  const error = $derived(page.error ?? search.error);
  $effect(() => {
    if (v && v.state !== "asking") facts.searched = { query: v.query, artists: v.artists.length, albums: v.albums.length, songs: v.songs.length };
  });
  const busy = $derived(!error && v?.state === "asking");
  // Before a search, ways in that need no words, as Android's: the library's biggest genres and its decades
  // (the core's `genre_tiles` and `browse_decades`).
  let browse = $state.raw<{ genres: Genre[]; decades: Decade[] } | null>();
  $effect(() => {
    void route.visit;
    // Another profile's tiles go as it opens; the new one's come.
    const at = library.opened;
    browse = undefined;
    void read<{ genres: Genre[]; decades: Decade[] }>({ kind: "browse" }).then(
      (b) => at === library.opened && (browse = b),
      () => at === library.opened && (browse = null),
    );
  });
  const items = (view: View, kind: Kind) => view.layout.sections.find((s) => s.kind === kind)?.items ?? [];
  const showAll = (view: View, kind: Kind) => view.layout.sections.some((s) => s.kind === kind && s.more) ? () => void pick(kind) : undefined;
  $effect(() => {
    if (!ui.wide) field?.focus();
  });

  /** A song found, played alone. */
  function playOne(s: Song) {
    remember();
    void player.play([s], 0, false, "Search", v?.query ?? "");
  }
  const kindNames: Record<Kind, string> = { songs: W.songs, albums: W.albums, artists: W.artists, playlists: W.playlists };

  /** The top result's name, its line, its cover and where it leads. */
  function top(view: View, t: Item) {
    switch (t.kind) {
      case "songs": {
        const s = view.songs[t.at];
        return { songKey: s.key, name: s.title, line: s.artist, cover: s.cover, remote: !!s.isExternal, href: undefined, round: false, mark: sources.mark(s) };
      }
      case "albums": {
        const a = view.albums[t.at];
        return { name: a.name, line: a.subtitle ?? a.artist, cover: a.cover, remote: !!a.isExternal, href: itemHref("album", a.id, a), round: false, mark: sources.mark(a) };
      }
      case "artists": {
        const a = view.artists[t.at];
        return { name: a.name, line: a.albumCount ? W.albumCount(a.albumCount) : "", cover: a.cover, remote: !!a.isExternal, href: itemHref("artist", a.id, a), round: true, mark: sources.mark(a) };
      }
      case "playlists": {
        const p = view.playlists[t.at];
        const line = p.songCount ? W.songCount(p.songCount) : (p.comment ?? "");
        const menu = itemMark("playlist", p.id, { title: p.name, line, cover: p.cover }, p, !!p.editable);
        return { name: p.name, line, cover: p.cover, remote: !!p.remote, href: itemHref("playlist", p.id, p), round: false, mark: sources.mark(p), menu };
      }
    }
  }
  /** The top result played: a song alone, else what it is from its start. */
  function playTop(view: View, t: Item) {
    remember();
    if (t.kind === "songs") return playOne(view.songs[t.at]);
    const item = t.kind === "albums" ? view.albums[t.at] : t.kind === "artists" ? view.artists[t.at] : view.playlists[t.at];
    void player.playWhole(t.kind === "albums" ? "album" : t.kind === "artists" ? "artist" : "playlist", item.id, false, item);
  }
</script>

<!-- Before a search, a narrow page: in the top bar's column, as the desktop's. -->
<Page title={W.search} narrow>
  {#if !ui.wide}
    <label class="field search-field box"><Icon name="search" /><input bind:this={field} type="search" placeholder={W.searchHint} aria-label={W.search} value={route.arg} oninput={(e) => searchFor(e.currentTarget.value)} onkeydown={(e) => e.key === "Enter" && (remember(), e.currentTarget.blur())} /></label>
  {/if}
  <div class="busy" class:on={busy} role="progressbar" aria-hidden={!busy} aria-label={W.loading}></div>
  <!-- A first answer on its way: its results' places. -->
  <Reads ready={!!error || (query ? !!v : !!search.recent.length || browse !== undefined)} reading="Search" />
  {#if error}<p class="empty">{W.pageFailed(error)}</p>
  {:else if !query}
    {#if search.recent.length}
      <div class="recent-head"><SectionTitle title={W.recentSearches} /><button class="text-action" onclick={() => void forgetSearches()}>{W.clearSearches}</button></div>
      <ul class="recent">
        {#each search.recent as q (q)}<li><button onclick={() => searchFor(q)}><Icon name="clock-rotate-right" /><span class="clip">{q}</span></button></li>{/each}
      </ul>
    {/if}
    {#if browse?.genres.length}
      <SectionTitle title={W.librarySections.Genres} href={href("genres")} />
      <div class="genres">
        {#each browse.genres as g, ki (keyAt(browse.genres, ki, (g) => g.name))}
          <a class="genre" href={href("genre", g.name)}>
            {#if g.cover}<span class="art" use:feather><Cover src={g.cover} radius="0" /></span>{/if}
            <span class="words"><span class="name">{g.name}</span><span class="sub clip">{W.songCount(g.songCount)}</span></span>
          </a>
        {/each}
      </div>
    {/if}
    {#if browse?.decades.length}
      <SectionTitle title={W.librarySections.Decades} href={href("decades")} />
      {@const largest = Math.max(1, ...browse.decades.map((d) => d.songCount))}
      <div class="decades">
        {#each browse.decades as d (d.start)}
          <a href={href("decade", String(d.start))}>
            <span>{W.decade(d.start)}</span><small>{d.songCount}</small>
            <span class="scale"><span style:width={100 * d.songCount / largest + "%"}></span></span>
          </a>
        {/each}
      </div>
    {/if}
  {:else if v?.state === "failed" && !v.kinds.length}
    <p class="empty">{v.fallback || W.pageFailed(null)}</p>
  {:else if v}
    {@const t = v.layout.top}
    {@const c = t && top(v, t)}
    {#if v.kinds.length}
      <div class="chips" id="search-kinds" role="tablist" aria-label={W.search}>
        <button role="tab" aria-selected={v.kind === null} data-kind="all" onclick={() => void pick(null)}>{W.searchAll}</button>
        {#each v.kinds as k (k)}<button role="tab" aria-selected={v.kind === k} data-kind={k} onclick={() => void pick(k)}>{kindNames[k]} <span>{v[k].length}</span></button>{/each}
      </div>
    {/if}
    {#if v.fallback !== null}<p class="note">{W.searchFallback(v.fallback)}</p>{/if}
    <div class="results">
      {#key v.kind ?? c?.href ?? c?.songKey}
        <div in:come out:go>
          {#if v.state === "nothing"}
            <p class="empty"><Icon name="search" />{W.noResults}</p>
          {:else if v.kind === null}
            {@const songs = items(v, "songs")}
            {#if t || songs.length}
              <div class="best" class:alone={!t}>
                {#if t && c}
                  <section class="top-col">
                    <SectionTitle title={W.topResult} />
                    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
                    <div class="top" class:short={songs.length < 4} {...c.menu} inert={v.libraryOnly && c.remote} onclick={() => (c.href ? (remember(), (location.hash = c.href)) : playTop(v, t))} id="search-top">
                      <div class="art" use:feather><Cover src={c.cover} radius="0px" fallback={t.kind === "artists" ? "user" : "music-note"} mark={c.mark} /></div>
                      <div class="words">
                        <span class="label">{W.topKind[t.kind]}</span>
                        <span class="title">{#if c.remote && !c.line}<Icon name="cloud-download" inline />{/if}{c.name}</span>
                        <span class="line clip">{#if c.remote && c.line}<Icon name="cloud-download" inline />{/if}{c.line}</span>
                        <button
                          class="play"
                          aria-label={W.play}
                          onclick={(e) => {
                            e.stopPropagation();
                            playTop(v, t);
                          }}><Icon name="play-solid" /><span>{W.play}</span></button
                        >
                      </div>
                    </div>
                  </section>
                {/if}
                {#if songs.length}
                  <section class="songs-col">
                    <SectionTitle title={W.songs} select={showAll(v, "songs")} />
                    <ol class="few">
                      {#each songs as i, ki (keyAt(songs, ki, (i) => v.songs[i].key))}
                        {@const s = v.songs[i]}
                        <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
                        <li animate:settle in:come out:go inert={v.libraryOnly && !!s.isExternal} class:now={s.key === player.song?.key} oncontextmenu={(e) => (e.preventDefault(), void songMenu(s, pointer(e), { play: () => playOne(s) }))}>
                          <button onclick={() => playOne(s)}>
                            <span class="art"><Cover src={s.cover} radius="4px" mark={sources.mark(s)} /><Icon name="play-solid" /></span>
                            <span class="words"><span class="title clip">{#if s.isExternal && !s.artist}<Icon name="cloud-download" inline />{/if}{s.title}</span><span class="sub clip">{#if s.isExternal && s.artist}<Icon name="cloud-download" inline />{/if}{s.artist}</span></span>
                            <span class="len">{W.time(s.duration * 1000)}</span>
                          </button>
                        </li>
                      {/each}
                    </ol>
                  </section>
                {/if}
              </div>
            {/if}
            {#if items(v, "albums").length}<SectionTitle title={W.albums} select={showAll(v, "albums")} /><Cards libraryOnly={v.libraryOnly} albums={items(v, "albums").map((i) => v.albums[i])} row />{/if}
            {#if items(v, "artists").length}<SectionTitle title={W.artists} select={showAll(v, "artists")} /><div class="artists"><Cards libraryOnly={v.libraryOnly} artists={items(v, "artists").map((i) => v.artists[i])} row /></div>{/if}
            {#if items(v, "playlists").length}<SectionTitle title={W.playlists} select={showAll(v, "playlists")} /><Cards libraryOnly={v.libraryOnly} playlists={items(v, "playlists").map((i) => v.playlists[i])} row />{/if}
          {:else if v.kind === "songs"}
            {#key v.query}<SongList libraryOnly={v.libraryOnly} songs={v.songs} kind="Search" id={v.query} one />{/key}
          {:else if v.kind === "albums"}
            <Cards libraryOnly={v.libraryOnly} albums={v.albums} />
          {:else if v.kind === "artists"}
            <Cards libraryOnly={v.libraryOnly} artists={v.artists} />
          {:else}
            <Cards libraryOnly={v.libraryOnly} playlists={v.playlists} />
          {/if}
        </div>
      {/key}
    </div>
  {/if}
</Page>

<style>
  .box {
    margin: 8px 0;
  }
  /* Always there, so the results never move as it shows; a sweep while the server answers. */
  .busy {
    height: 2px;
    overflow: hidden;
    position: relative;
  }
  .busy.on {
    background: var(--hair);
  }
  .busy.on::after {
    content: "";
    position: absolute;
    inset: 0 auto 0 0;
    width: 30%;
    background: var(--ink);
    animation: sweep 1.1s ease-in-out infinite;
  }
  @keyframes sweep {
    from {
      transform: translateX(-100%);
    }
    to {
      transform: translateX(340%);
    }
  }
  .chips {
    margin-bottom: 8px;
  }
  .chips button {
    cursor: pointer;
  }
  #search-kinds {
    margin: 0;
    padding-inline: 0;
    gap: 24px;
  }
  #search-kinds button {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: none;
    height: 36px;
    color: var(--ink2);
    font-size: 14px;
    font-weight: 500;
    border-bottom: 2px solid transparent;
    transition: color var(--feedback), border-color var(--feedback);
    outline-offset: -2px;
  }
  #search-kinds button:hover, #search-kinds [aria-selected="true"] {
    color: var(--ink);
  }
  #search-kinds [aria-selected="true"] {
    border-color: var(--accent);
  }
  #search-kinds span {
    font-size: 13px;
    font-variant-numeric: tabular-nums;
    color: var(--ink2);
  }
  .results {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
  }
  .results > div {
    grid-area: 1 / 1;
    min-width: 0;
  }
  .results :global([inert]) {
    opacity: 0.4;
  }
  .results :global(.cell), .results :global(.songs li), .top, .few li {
    transition: opacity var(--move-ms);
  }
  .note {
    margin: 0 0 12px;
    color: var(--ink2);
    font-size: 13px;
  }
  /* The top result and the best songs side by side on a wide page, one over the other on a narrow one. */
  .best {
    display: grid;
    grid-template-columns: minmax(0, 45%) minmax(0, 1fr);
    gap: 0 32px;
    max-width: 100%;
  }
  .best.alone {
    grid-template-columns: minmax(0, 1fr);
  }
  @container (max-width: 899px) {
    .best {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  .top-col {
    max-width: 520px;
  }
  .top {
    display: flex;
    --art-width: min(46%, 224px);
    --inset: 18px;
    position: relative;
    min-height: 224px;
    border-radius: var(--r-tile);
    overflow: hidden;
    background: var(--surface);
    cursor: pointer;
  }
  .top.short {
    --art-width: min(46%, 196px);
    --inset: 14px;
    min-height: 196px;
  }
  .top .art {
    position: relative;
    width: var(--art-width);
    flex: none;
    mask-image: var(--art-fade);
  }
  .top .art :global(.source) {
    inset: auto auto 12px 12px;
  }
  .top .art :global(.cover) {
    position: absolute;
    inset: 0;
    height: 100%;
  }
  .top .words {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    padding: var(--inset);
    padding-inline-start: 8px;
  }
  .label {
    font-size: 11.5px;
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: color-mix(in srgb, var(--ink) 65%, transparent);
  }
  .top .title {
    margin-top: 4px;
    font: 600 26px/30px var(--display);
    letter-spacing: -0.3px;
    overflow-wrap: anywhere;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .line {
    margin-top: 2px;
    font-size: 13px;
    color: color-mix(in srgb, var(--ink) 70%, transparent);
  }
  .play {
    margin-top: auto;
    align-self: flex-start;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 38px;
    padding: 0 16px 0 12px;
    border-radius: 19px;
    background: var(--ink);
    color: var(--surface);
    font-size: 14px;
    font-weight: 600;
  }
  .play:hover {
    background: var(--accent);
    color: var(--on-accent);
  }
  .play :global(.icon) {
    width: 18px;
    height: 18px;
  }
  @media (max-width: 719px) {
    .top, .top.short {
      --art-width: min(34%, 116px);
      --inset: 12px;
      min-height: 110px;
    }
    .top .words {
      justify-content: center;
      padding-inline-end: 52px;
    }
    .top .title {
      font-size: 20px;
      line-height: 23px;
    }
    .play {
      position: absolute;
      inset-inline-end: 4px;
      top: calc(50% - 24px);
      width: 48px;
      height: 48px;
      padding: 0;
      justify-content: center;
      background: transparent;
      color: var(--ink);
    }
    .play:hover {
      background: transparent;
      color: var(--accent);
    }
    .play :global(.icon) {
      width: 28px;
      height: 28px;
    }
    .play span {
      display: none;
    }
    .songs-col {
      margin-top: 8px;
    }
  }
  /* The best songs as Home's quick picks: the cover, the title and artist, the time; the row raised under the
     pointer, a play glyph over the cover. */
  .few {
    list-style: none;
    margin: 0 -6px;
    padding: 0;
  }
  .few button {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 6px;
    border-radius: 10px;
    text-align: left;
  }
  .few button:hover {
    background: var(--hover);
  }
  .few button:active {
    background: var(--press);
  }
  .few .art {
    position: relative;
    width: 44px;
    flex: none;
  }
  .few .art :global(.icon) {
    position: absolute;
    inset: 0;
    margin: auto;
    width: 16px;
    height: 16px;
    color: var(--ink);
    opacity: 0;
  }
  .few button:hover .art :global(.icon) {
    opacity: 1;
  }
  .few button:hover .art :global(.cover) {
    opacity: 0.45;
  }
  .few .words {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .few .title {
    font-size: 14px;
    line-height: 19px;
    font-weight: 500;
  }
  .few .now .title {
    color: var(--accent);
  }
  .few .sub {
    font-size: 12.5px;
    line-height: 16px;
    color: var(--ink2);
  }
  .len {
    color: var(--ink2);
    font-size: 13px;
    font-variant-numeric: tabular-nums;
  }
  .genres {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(220px, 1fr));
    gap: 12px;
  }
  @media (max-width: 719px) {
    .genres {
      grid-template-columns: repeat(auto-fill, minmax(min(150px, 100%), 1fr));
    }
    .genre .art {
      max-width: 38%;
    }
  }
  .genre {
    position: relative;
    display: flex;
    align-items: center;
    height: 72px;
    border-radius: var(--r-tile);
    overflow: hidden;
    background: var(--surface);
    padding-right: 12px;
  }
  .genre:hover {
    background: color-mix(in srgb, var(--ink) 5%, var(--surface));
  }
  .genre .art {
    flex: none;
    width: 72px;
    height: 72px;
    mask-image: var(--art-fade);
  }
  .genre .art :global(.cover) {
    height: 100%;
  }
  .genre .words {
    position: relative;
    min-width: 0;
    display: flex;
    flex-direction: column;
    padding-left: 14px;
  }
  .art + .words {
    padding-left: 4px;
  }
  .genre .name {
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
    overflow-wrap: anywhere;
    font: 600 17px/22px var(--display);
  }
  .decades {
    display: grid;
    gap: 12px 24px;
    grid-template-columns: repeat(auto-fill, minmax(124px, 1fr));
  }
  .decades a {
    display: grid;
    grid-template-columns: 1fr auto;
    align-items: baseline;
    gap: 8px;
    font: 600 18px/1.3 var(--display);
    padding-block: 8px;
  }
  .decades small {
    color: var(--ink2);
    font: 500 13px system-ui;
  }
  .scale {
    grid-column: 1 / -1;
    height: 4px;
    background: var(--line);
    border-radius: 2px;
  }
  .scale span {
    display: block;
    height: 100%;
    border-radius: inherit;
    background: var(--accent);
  }
  .decades a:hover {
    color: var(--accent);
  }
  .recent-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .recent {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .recent button {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 14px;
    padding: 9px 0;
    font-size: 16px;
    text-align: left;
  }
  .recent :global(.icon) {
    width: 20px;
    height: 20px;
    color: var(--ink2);
    flex: none;
  }
</style>
