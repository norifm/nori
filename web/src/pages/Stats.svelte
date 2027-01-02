<script lang="ts">
  // One ranking at a time. Changing the ranking never re-reads the account.
  import { unpack } from "../records";
  import { player } from "../state/player.svelte";
  import { href, itemHref } from "../state/route.svelte";
  import type { Song } from "../state/types";
  import { untrack } from "svelte";
  import { ask } from "../rpc";
  import { library, reading } from "../state/library.svelte";
  import { W } from "../words";
  import Cover from "../ui/Cover.svelte";
  import Page from "../ui/Page.svelte";
  import SectionTitle from "../ui/SectionTitle.svelte";
  import { underline } from "../ui/underline";

  type Entry = { id: string; source?: string | null; name: string; plays: number; listenedMs: number; cover?: string };
  type Stats = {
    source: string;
    server: string | null;
    dated: boolean;
    plays: number;
    listenedMs: number;
    tiles: { kind: string; value: number }[];
    hours: number[];
    busiestHour: number | null;
    busiestWeekday: number | null;
    songs: { song: Song; plays: number }[];
    artists: Entry[];
    albums: Entry[];
    genres: Entry[];
  };
  type Choices = { periods: string[]; sources: string[]; opened: string };

  const offered = ask("stats_choices").then((c) => unpack(c) as Choices);
  let choices = $state<Choices>();
  let period = $state<string>();
  let source = $state<string>();
  /** How the server account's plays stood when first asked for, and the profile's opening they are of:
   * asked for once a visit of each profile. */
  let synced = $state.raw<{ opened: number; said: string } | null>(null);
  const server = $derived(synced?.opened === library.opened ? synced.said : null);
  const shownPeriod = $derived(period ?? choices?.opened);
  const shownSource = $derived(source ?? choices?.sources[0]);

  const page = reading("stats", () => "stats", async (_, shown: (part: Stats) => void) => {
    const [p, s] = [period, source];
    const c = await offered;
    choices = c;
    const from = s ?? c.sources[0];
    const [opened, said] = untrack(() => [library.opened, server] as const);
    const sync = from === "ServerAccount" && said === null;
    const of = async (sync: boolean) => unpack(await ask("stats", p ?? c.opened, from, sync)) as Stats;
    // The plays kept from before show while the server is asked for the new ones.
    const kept = sync && (await of(false));
    if (kept && kept.dated && kept.plays) shown(kept);
    // An undated snapshot already came from the provider. Read it only once.
    const d = kept && !kept.dated ? kept : await of(sync);
    if (d.server) synced = { opened, said: d.server };
    return d;
  });

  const fromServer = $derived(page.data?.source === "ServerAccount");
  type Row = { name: string; plays: number; cover?: string; sub?: string; link?: string; song?: Song };
  type Ranking = { kind: string; title: string; rows: Row[] };
  let chosen = $state("Songs");
  let expanded = $state(false);
  const lists = $derived.by(() => {
    const d = page.data;
    if (!d) return [];
    const detail = (e: Entry, kind: "artist" | "album") => e.id ? itemHref(kind, e.id, { source: e.source }) : undefined;
    const groups: Ranking[] = [
      { kind: "Songs", title: W.topSongs, rows: d.songs.map(({ song, plays }) => ({ song, plays, name: song.title, sub: song.artist, cover: song.cover })) },
      { kind: "Artists", title: W.topArtists, rows: d.artists.map((e) => ({ ...e, sub: W.statsDuration(e.listenedMs, fromServer), link: detail(e, "artist") })) },
      { kind: "Albums", title: W.topAlbums, rows: d.albums.map((e) => ({ ...e, link: detail(e, "album") })) },
      { kind: "Genres", title: W.topGenres, rows: d.genres.map((e) => ({ ...e, link: href("genre", e.name) })) },
    ];
    return groups.filter((l) => l.rows.length);
  });
  const active = $derived(lists.find((l) => l.kind === chosen) ?? lists[0]);
  const covers = $derived([...new Set(page.data?.songs.map(({ song }) => song.cover).filter((c): c is string => !!c))].slice(0, 3));
  const TICKS = [0, 6, 12, 18, 23];
</script>

<Page title={W.listening} back narrow ready={!!page.data} error={page.error} again={page.again}>
  {#if choices}
    <div class="choices-bar">
      <span class="sources" use:underline={shownSource}>
        {#each choices.sources as s (s)}
          <button class="chip" class:on={s === shownSource} aria-pressed={s === shownSource} onclick={() => { source = s; expanded = false; }}>{W.statsSources[s]}</button>
        {/each}
      </span>
      {#if shownSource === "Device" || page.data?.dated !== false}
        <span class="rule" aria-hidden="true"></span>
        <!-- The periods are the chips [ and ] step (shortcuts.svelte.ts). -->
        <span class="periods" data-key-chips use:underline={shownPeriod}>
          {#each choices.periods as p (p)}
            <button class="chip" class:on={p === shownPeriod} aria-pressed={p === shownPeriod} onclick={() => { period = p; expanded = false; }}>{W.statsPeriods[p]}</button>
          {/each}
        </span>
      {/if}
    </div>
  {/if}
  {#if page.data}
    {@const d = page.data}
    <section class="hero">
      <div class="headline">
        <p class="plays">{d.plays}</p>
        <p class="what">{W.statsHeadline(W.statsDuration(d.listenedMs, fromServer))}</p>
        <ul class="tiles">
          {#each d.tiles.filter((t) => ["Songs", "Artists", "Albums"].includes(t.kind)) as t (t.kind)}
            <li><b>{t.value}</b> <span>{W.statKinds[t.kind]}</span></li>
          {/each}
        </ul>
      </div>
      {#if covers.length}
        <div class="sleeves" aria-hidden="true">
          {#each covers as cover, i (cover)}
            <div class="sleeve" style:z-index={covers.length - i} style:transform="translateX({(i - (covers.length - 1) / 2) * 18}%) rotate({(i - (covers.length - 1) / 2) * 11}deg)">
              <Cover src={cover} radius="var(--r-card)" />
            </div>
          {/each}
        </div>
      {/if}
    </section>
    {#if fromServer}<p class="note">{W.statsServerNote(server)}</p>{/if}
    {#if active}
      <section class="ranking" aria-label={active.title}>
        <div class="kinds" use:underline={active.kind}>
          {#each lists as l (l.kind)}
            <button class="chip" class:on={l === active} aria-pressed={l === active} onclick={() => { chosen = l.kind; expanded = false; }}>{W.librarySections[l.kind]}</button>
          {/each}
        </div>
        <ol>
          {#each active.rows.slice(0, expanded ? undefined : 5) as r, i}
            {#snippet content()}
              <span class="rank">{i + 1}</span>
              {#if active.kind !== "Genres"}<span class="art"><Cover src={r.cover} round={active.kind === "Artists"} fallback={active.kind === "Artists" ? "user" : "music-note"} /></span>{/if}
              <span class="text"><span class="name">{r.name}</span>{#if r.sub}<span class="sub">{r.sub}</span>{/if}</span>
              <span class="count">{r.plays}</span>
            {/snippet}
            <li>
              {#if r.song?.id}
                {@const song = r.song}
                <button class="row" onclick={() => player.play([song], 0)}>{@render content()}</button>
              {:else if r.link}
                <a class="row" href={r.link}>{@render content()}</a>
              {:else}
                <div class="row">{@render content()}</div>
              {/if}
            </li>
          {/each}
        </ol>
        {#if active.rows.length > 5}
          <button class="text-action more" aria-expanded={expanded} onclick={() => (expanded = !expanded)}>{expanded ? W.showLess : W.showAll}</button>
        {/if}
      </section>
    {/if}
    {@const activity = d.tiles.filter((t) => !["Songs", "Artists", "Albums"].includes(t.kind))}
    {#if d.busiestHour !== null || activity.some((t) => t.value)}
      <section class="day">
        <SectionTitle title={W.whenYouListen} />
        {#if d.busiestHour !== null}
        <div class="bars" aria-hidden="true">
          {#each d.hours as share, h (h)}<span class="bar" class:peak={h === d.busiestHour}><span style:height="{share * 100}%"></span></span>{/each}
        </div>
        <div class="ticks" aria-hidden="true">
          {#each TICKS as h (h)}<span style:grid-column={h + 1}>{String(h).padStart(2, "0")}</span>{/each}
        </div>
        <p class="habit">{W.statsHabit(d.busiestHour, d.busiestWeekday)}</p>
        {/if}
        <ul class="tiles">
          {#each activity as t (t.kind)}<li><b>{t.value}</b> <span>{W.statKinds[t.kind]}</span></li>{/each}
        </ul>
      </section>
    {/if}
  {/if}
</Page>

<style>
  .choices-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin: -6px 0 var(--gap-row);
  }
  .rule {
    width: 1px;
    height: 20px;
    margin: 0 8px;
    background: var(--line);
  }
  .hero {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--gap-row);
    padding-block: var(--gap-section);
  }
  .sleeves {
    flex: none;
    width: min(42%, 210px);
    display: grid;
    place-items: center;
  }
  .sleeve {
    grid-area: 1 / 1;
    width: 65%;
    border: 2px solid var(--page);
    border-radius: calc(var(--r-card) + 2px);
  }
  .plays {
    margin: 0;
    font-size: clamp(32px, 7vw, 52px);
    line-height: 1.05;
    font-weight: 700;
    letter-spacing: -1.5px;
    font-variant-numeric: tabular-nums;
  }
  .what {
    margin: 8px 0 0;
    color: var(--ink2);
    font-size: 15px;
    font-weight: 500;
  }
  .note {
    margin: 0 0 var(--gap-section);
    color: var(--ink2);
    font-size: 13px;
    max-width: 46ch;
  }
  .tiles {
    list-style: none;
    margin: var(--gap-row) 0 0;
    padding: 0;
    display: flex;
    flex-wrap: wrap;
    gap: 4px var(--gap-section);
    color: var(--ink2);
    font-size: 14px;
  }
  .tiles b { color: var(--ink); font-weight: 500; font-variant-numeric: tabular-nums; }
  .ranking, .day { border-top: var(--hairline) solid var(--hair); }
  .ranking { padding: var(--gap-row) 0; }
  .kinds {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 0 var(--gap-tight);
    max-width: 440px;
  }
  .kinds .chip, .choices-bar .chip { --chip-inset: 0px; border: 0; height: 40px; }
  .kinds .chip { font-weight: 600; }
  .more { display: block; margin: var(--gap-tight) auto 0; }
  .day :global(.section-title) { margin: 0; }
  .bars {
    display: grid;
    grid-template-columns: repeat(24, 1fr);
    height: 64px;
    margin-top: 12px;
  }
  .bar {
    justify-self: center;
    width: min(62%, 24px);
    display: flex;
    align-items: flex-end;
    border-radius: 999px;
    background: color-mix(in srgb, var(--ink) 12%, transparent);
    overflow: hidden;
  }
  .bar span {
    width: 100%;
    border-radius: 999px;
    background: var(--ink);
  }
  .bar.peak span { background: var(--accent); }
  .ticks {
    display: grid;
    grid-template-columns: repeat(24, 1fr);
    margin-top: 6px;
    color: var(--ink2);
    font-size: 11px;
    font-weight: 600;
  }
  .ticks span {
    text-align: center;
  }
  .habit {
    margin: 6px 0 0;
    color: var(--ink2);
    font-size: 14px;
  }
  ol {
    list-style: none;
    margin: 6px 0 0;
    padding: 0;
  }
  .row {
    display: flex;
    width: calc(100% + 16px);
    margin-inline: -8px;
    padding-inline: 8px;
    text-align: left;
    text-decoration: none;
    border-radius: var(--r-cover);
    color: inherit;
    align-items: center;
    gap: 12px;
    height: 56px;
  }
  button.row:hover, a.row:hover { background: var(--hover); }
  .rank {
    flex: none;
    width: 20px;
    color: var(--ink2);
    font-size: 14px;
    font-weight: 600;
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .art {
    flex: none; width: 44px;
  }
  .text {
    flex: 1;
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .name,
  .sub {
    unicode-bidi: plaintext;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .name {
    font-size: 14px;
    font-weight: 500;
  }
  .sub,
  .count {
    color: var(--ink2);
    font-size: 13px;
  }
  .count {
    font-variant-numeric: tabular-nums;
  }
  .sources, .periods {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0 var(--gap-section);
  }
  @media (max-width: 580px) {
    .rule { display: none; }
    .periods { width: 100%; justify-content: space-between; gap: 4px; }
    .headline .tiles { flex-direction: column; }
  }
</style>
