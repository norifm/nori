<script lang="ts">
  import { revealTab } from "../ui/revealTab";
  import { underline } from "../ui/underline";
  import { keyAt } from "../state/keys";
  // The search's results page, as the core lays it out (`search_layout`): the kind chips (All, then the kinds
  // found). All shows the top result with the best
  // songs beside it (under it on a phone), then a row of albums, artists and playlists; with a kind picked,
  // all of it in place. What each plugin found shows below, whatever the answer. A click on a song plays that song alone (a search's results are not an album).
  import { facts, read } from "../rpc";
  import { library, reading } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { itemMark, songMenu } from "../state/menus";
  import { sources } from "../state/sources.svelte";
  import { know } from "../state/known";
  import { href, itemHref, route, searchFor } from "../state/route.svelte";
  import { forgetSearch, forgetSearches, more, pick, remember, results, search, typed, type Item, type Kind, type View } from "../state/search.svelte";
  import { pointer, ui } from "../state/ui.svelte";
  import type { Decade, Genre, Song } from "../state/types";
  import { W } from "../words";
  import { come, go, lift, rise, settle } from "../ui/motion";
  import Cards from "../ui/Cards.svelte";
  import Cover from "../ui/Cover.svelte";
  import Empty from "../ui/Empty.svelte";
  import GenreTile from "../ui/GenreTile.svelte";
  import Icon from "../ui/Icon.svelte";
  import Page from "../ui/Page.svelte";
  import Reads from "../ui/Reads.svelte";
  import SectionTitle from "../ui/SectionTitle.svelte";
  import SongList from "../ui/SongList.svelte";

  let field = $state<HTMLInputElement>();
  // The route holds the query: typed here, in the top bar, or reached by a link or Back.
  const page = reading("search", () => route.arg, async (text) => {
    // When the owner returns, allow the same query to run again.
    if (remote.libraryWaits) forgetSearch();
    else await typed(text);
  });
  const query = $derived(route.arg.trim());
  const v = $derived(results(query));
  const error = $derived(page.error ?? search.error);
  $effect(() => {
    if (v && v.state !== "asking") facts.searched = { query: v.query, artists: v.artists.length, albums: v.albums.length, songs: v.songs.length };
  });
  const busy = $derived(!error && !!v && (v.state === "asking" || v.query !== query));
  // Before a search, ways in that need no words, as Android's: the library's biggest genres and its decades
  // (the core's `genre_tiles` and `browse_decades`).
  let browse = $state.raw<{ genres: Genre[]; decades: Decade[] } | null>();
  $effect(() => {
    void route.visit;
    // Another profile's tiles go as it opens; the new one's come.
    const at = library.opened;
    browse = undefined;
    if (remote.libraryWaits) return;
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
  // The end of a kind's list in sight (or near): its next page. Watched anew as rows come, so a page that
  // leaves the end in sight asks for the next.
  let end = $state<HTMLElement>();
  $effect(() => {
    if (!end) return;
    void (v?.kind && v[v.kind].length);
    const seen = new IntersectionObserver((e) => e.some((x) => x.isIntersecting) && more(), { rootMargin: "800px" });
    seen.observe(end);
    return () => seen.disconnect();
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
  function openTop(view: View, t: Item, link: string) {
    remember();
    if (t.kind === "playlists") know("playlist", view.playlists[t.at]);
    location.hash = link;
  }
  /** The top result played: a song alone, else what it is from its start. */
  function playTop(view: View, t: Item) {
    remember();
    if (t.kind === "songs") return playOne(view.songs[t.at]);
    const item = t.kind === "albums" ? view.albums[t.at] : t.kind === "artists" ? view.artists[t.at] : view.playlists[t.at];
    void player.playWhole(t.kind === "albums" ? "album" : t.kind === "artists" ? "artist" : "playlist", item.id, false, item);
  }
</script>

<!-- Before a search, a narrow page: in the top bar's column, as the desktop's, whose field there names it. -->
<Page libraryPage title={ui.wide ? "" : W.search} narrow>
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
      <div class="way-in"><SectionTitle title={W.librarySections.Genres} href={href("genres")} /></div>
      <div class="genres">
        {#each browse.genres as g, ki (keyAt(browse.genres, ki, (g) => g.name))}<GenreTile genre={g} />{/each}
      </div>
    {/if}
    {#if browse?.decades.length}
      <div class="way-in"><SectionTitle title={W.librarySections.Decades} href={href("decades")} /></div>
      <div class="decades-rail">
        {#each browse.decades as d (d.start)}
          <a class="decade-stop" href={href("decade", String(d.start))}>
            <span class="yr">{W.decade(d.start)}</span>
            <span class="axis" aria-hidden="true"></span>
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
      <div class="chips" id="search-kinds" use:revealTab={v.kind} use:underline={v.kind} role="tablist" aria-label={W.search}>
        <button class="chip" class:on={v.kind === null} role="tab" aria-selected={v.kind === null} data-kind="all" onclick={() => void pick(null)}>{W.searchAll}</button>
        {#each v.kinds as k (k)}<button class="chip" class:on={v.kind === k} role="tab" aria-selected={v.kind === k} data-kind={k} onclick={() => void pick(k)}>{kindNames[k]} <small class="roll">{#key `${v[k].length}${v.moreToLoad.includes(k) || v.loadingMore === k ? "+" : ""}`}<span in:rise out:lift>{v[k].length}{v.moreToLoad.includes(k) || v.loadingMore === k ? "+" : ""}</span>{/key}</small></button>{/each}
      </div>
    {/if}
    {#if v.fallback !== null}<p class="note">{W.searchFallback(v.fallback)}</p>{/if}
    <div class="results">
      {#key v.kind ?? c?.href ?? c?.songKey}
        <div in:come out:go>
          {#if v.state === "nothing"}
            <Empty icon="search" title={W.noResults} />
          {:else if v.kind === null}
            {@const songs = items(v, "songs")}
            {#if t || songs.length}
              <div class="best" class:alone={!t}>
                {#if t && c}
                  <section class="top-col">
                    <SectionTitle title={W.topResult} />
                    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
                    <div class="top" {...c.menu} inert={v.libraryOnly && c.remote} onclick={() => (c.href ? openTop(v, t, c.href) : playTop(v, t))} id="search-top">
                      <div class="art"><Cover src={c.cover} radius="0" fallback={t.kind === "artists" ? "user" : "music-note"} mark={c.mark} /></div>
                      <div class="words">
                        <span class="label">{W.topKind[t.kind]}</span>
                        <span class="title">{#if c.remote && !c.line}<Icon name="cloud-download" inline />{/if}{c.name}</span>
                        <span class="line clip">{#if c.remote && c.line}<Icon name="cloud-download" inline />{/if}{c.line}</span>
                        <button
                          class="play"
                          onclick={(e) => {
                            e.stopPropagation();
                            playTop(v, t);
                          }}><Icon name="play-solid" />{W.play}</button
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
          {#if v.kind && (v.moreToLoad.includes(v.kind) || v.loadingMore === v.kind)}
            <!-- The kind's next page, asked for as its end comes near: its bar runs while it is on its way. -->
            <div class="busy more" bind:this={end} class:on={v.loadingMore === v.kind} role="progressbar" aria-hidden={v.loadingMore !== v.kind} aria-label={W.loading}></div>
          {/if}
        </div>
      {/key}
    </div>
  {/if}
  {#if !error && query}
    {#each v?.groups ?? [] as g (g.plugin)}
      <section data-group={g.plugin} in:come out:go>
        <SectionTitle title={g.title} />
        {#if g.songs.length}<SongList libraryOnly={v!.libraryOnly} songs={g.songs} kind="Search" id={v!.query} one />{/if}
        {#if g.albums.length || g.artists.length || g.playlists.length}<Cards libraryOnly={v!.libraryOnly} albums={g.albums} artists={g.artists} playlists={g.playlists} row />{/if}
      </section>
    {/each}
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
  .busy.more {
    margin: 16px 0 24px;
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
  .chips .chip:not(.on):hover {
    color: var(--ink);
  }
  #search-kinds {
    margin-inline: -8px;
    padding-inline: 0;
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
  /* As Home's Continue card: raised paper, the cover running into it, what it is, its name and Play. */
  .top {
    display: flex;
    height: 224px;
    border-radius: var(--r-tile);
    overflow: hidden;
    background: var(--surface);
    border: var(--hairline) solid var(--hair);
    cursor: pointer;
  }
  .top .art {
    position: relative;
    width: 224px;
    flex: none;
  }
  .top .art::after {
    content: "";
    position: absolute;
    inset: 0;
    background: linear-gradient(to right, transparent 55%, var(--surface));
  }
  .top .art :global(.cover) {
    height: 100%;
  }
  .top .words {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    padding: 18px 18px 16px 6px;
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
  .play :global(.icon) {
    width: 18px;
    height: 18px;
  }
  @media (max-width: 719px) {
    .top {
      height: 178px;
    }
    .top .art {
      width: 178px;
    }
    .top .title {
      font-size: 21px;
      line-height: 24px;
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
  /* Genre tiles in as many columns as the page holds. */
  .genres {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(220px, 1fr));
    gap: 12px;
  }
  .decades-rail {
    display: flex;
    overflow-x: auto;
    scrollbar-width: none;
    margin: 0 calc(-1 * var(--gutter));
    padding: 4px var(--gutter) 8px;
  }
  .decades-rail::-webkit-scrollbar {
    display: none;
  }
  .decade-stop {
    position: relative;
    flex: none;
    display: flex;
    flex-direction: column;
    padding: 2px 28px 4px 0;
    -webkit-tap-highlight-color: transparent;
  }
  .decade-stop:last-child {
    padding-right: 0;
  }
  .decade-stop .yr {
    padding-bottom: 8px;
    font: 600 17px/20px var(--display);
    color: var(--ink);
    transition: color var(--fade-ms, 160ms) ease-out;
  }
  .decade-stop .axis {
    position: relative;
    height: 1px;
    background: var(--hair);
    margin-right: -28px;
  }
  .decade-stop:last-child .axis {
    margin-right: 0;
  }
  .decade-stop .axis::before {
    content: "";
    position: absolute;
    left: 0;
    top: -3px;
    width: 1px;
    height: 7px;
    background: color-mix(in srgb, var(--ink) 45%, transparent);
    transition: background-color var(--fade-ms, 160ms) ease-out;
  }
  .decade-stop:hover .yr,
  .decade-stop:active .yr {
    color: var(--accent);
  }
  .decade-stop:hover .axis::before,
  .decade-stop:active .axis::before {
    width: 2px;
    background: var(--accent);
  }
  /* The desktop's start page: each heading 8 px in with its arrow beside it, 10 px over what it heads. */
  @media (min-width: 720px) {
    .busy:not(.more) {
      margin-bottom: -2px;
    }
    .way-in :global(.section-title),
    .recent-head :global(.section-title) {
      justify-content: flex-start;
      gap: 14px;
      padding: 28px 8px 10px;
    }
    .way-in :global(.section-title > span) {
      flex: none;
    }
    :global(.reads + .way-in > .section-title),
    :global(.reads + .recent-head > .section-title) {
      padding-top: 0;
    }
    .decades-rail {
      margin: 0;
      padding-inline: 8px;
    }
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
