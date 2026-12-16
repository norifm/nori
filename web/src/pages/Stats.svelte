<script lang="ts">
  import { ui } from "../state/ui.svelte";
  import Icon from "../ui/Icon.svelte";
  import { MediaQuery } from "svelte/reactivity";
  import { untrack } from "svelte";
  import { ask } from "../rpc";
  import { library, reading } from "../state/library.svelte";
  import { W } from "../words";
  import Cover from "../ui/Cover.svelte";
  import Page from "../ui/Page.svelte";
  import SectionTitle from "../ui/SectionTitle.svelte";

  type Entry = { name: string; artist?: string; plays: number; listenedMs: number; cover?: string };
  type Stats = {
    source: string;
    server: string | null;
    plays: number;
    listenedMs: number;
    tiles: { kind: string; value: number }[];
    hours: number[];
    busiestHour: number | null;
    busiestWeekday: number | null;
    songs: Entry[];
    artists: Entry[];
    albums: Entry[];
    genres: Entry[];
  };
  type Choices = { periods: string[]; sources: string[]; opened: string };

  const wide = new MediaQuery("(min-width: 960px)");
  const offered = ask<string>("stats_choices").then((c) => JSON.parse(c) as Choices);
  let choices = $state<Choices>();
  let period = $state<string>();
  let source = $state<string>();
  /** How the server account's plays stood when first asked for, and the profile's opening they are of:
   * asked for once a visit of each profile. */
  let synced = $state.raw<{ opened: number; said: string } | null>(null);
  const server = $derived(synced?.opened === library.opened ? synced.said : null);
  const shownPeriod = $derived(period ?? choices?.opened);
  const shownSource = $derived(source ?? choices?.sources[0]);

  const page = reading("stats", () => "stats", async () => {
    const [p, s] = [period, source];
    const c = await offered;
    choices = c;
    const from = s ?? c.sources[0];
    const [opened, said] = untrack(() => [library.opened, server] as const);
    const sync = from === "ServerAccount" && said === null;
    const d = JSON.parse(await ask<string>("stats", p ?? c.opened, from, sync)) as Stats;
    if (d.server) synced = { opened, said: d.server };
    return d;
  });

  const fromServer = $derived(page.data?.source === "ServerAccount");
  /** The top lists with something in them: a line under each name, an artist's cover round. */
  const lists = $derived.by(() => {
    const d = page.data;
    if (!d) return [];
    const timed = (e: Entry) => (fromServer ? "" : W.time(e.listenedMs));
    return [
      { title: W.topSongs, round: false, rows: d.songs.map((e) => ({ ...e, sub: e.artist ?? "" })) },
      { title: W.topArtists, round: true, rows: d.artists.map((e) => ({ ...e, sub: timed(e) })) },
      { title: W.topAlbums, round: false, rows: d.albums.map((e) => ({ ...e, sub: "" })) },
      { title: W.topGenres, round: false, rows: d.genres.map((e) => ({ ...e, sub: "" })) },
    ].filter((l) => l.rows.length > 0);
  });
  // Use the same monotone cubic as the native charts. A peak never overshoots its hour.
  function curve(hours: number[]) {
    const y = hours.map((share) => 100 * (1 - share));
    const slopes = y.map((v, i) => {
      const a = v - y[i - 1], b = y[i + 1] - v;
      return a * b > 0 ? (2 * a * b) / (a + b) : 0;
    });
    let path = "M 15 " + y[0];
    for (let i = 1; i < y.length; i++) {
      const x = 15 + i * 30;
      path += ` C ${x - 20} ${y[i - 1] + slopes[i - 1] / 3} ${x - 10} ${y[i] - slopes[i] / 3} ${x} ${y[i]}`;
    }
    return path;
  }
  const music = new Set(["Artists", "Songs", "Albums"]);
  const TICKS = [0, 6, 12, 18, 23];
</script>

<Page title={W.listening} back ready={!!page.data} error={page.error}>
  {#snippet head()}
    {#if choices && shownSource}
      <button class="stats-source" aria-haspopup="menu" onclick={(e) => ui.drop(e, choices!.sources.map((s) => ({
        label: W.statsSources[s], chosen: s === shownSource, run: () => (source = s),
      })))}>
        {W.statsSources[shownSource]}<Icon name="nav-arrow-down" />
      </button>
    {/if}
  {/snippet}
  {#if choices}
    <div class="periods" data-key-chips>
      {#each choices.periods as p (p)}
        <button class="chip" class:on={p === shownPeriod} aria-pressed={p === shownPeriod} onclick={() => (period = p)}>{W.statsPeriods[p]}</button>
      {/each}
    </div>
  {/if}
  {#if page.data}
    {@const d = page.data}
    {@const covers = [...new Set(d.songs.flatMap((e) => e.cover ? [e.cover] : []))].slice(0, 3)}
    {@const activity = d.tiles.filter((t) => !music.has(t.kind))}
    {@const warning = fromServer && (server === "Unavailable" || server === "Unreached")}
    {#snippet day()}
      {#if d.busiestHour !== null || activity.some((t) => t.value)}
        <section class="day">
          <SectionTitle title={W.whenYouListen} />
          {#if d.busiestHour !== null && d.hours.length === 24}
            {@const line = curve(d.hours)}
            {@const peak = ((d.busiestHour + 0.5) / 24) * 100}
            {#if d.busiestWeekday !== null}<p class="habit">{W.statsDay(d.busiestWeekday)}</p>{/if}
            <div class="chart" role="img" aria-label={W.statsHour(d.busiestHour)}>
              <svg viewBox="0 0 720 100" preserveAspectRatio="none">
                <path d={line + " L705 100 L15 100 Z"} fill="currentColor" opacity=".1" />
                <path d={line} fill="none" stroke="currentColor" stroke-width="2" vector-effect="non-scaling-stroke" />
              </svg>
              <b class="hour" style:left="clamp(22px, {peak}%, calc(100% - 22px))">{String(d.busiestHour).padStart(2, "0")}:00</b>
              <span class="peak" style:left="{peak}%"></span>
            </div>
            <div class="ticks" aria-hidden="true">
              {#each TICKS as h (h)}<span style:grid-column={h + 1}>{String(h).padStart(2, "0")}</span>{/each}
            </div>
          {/if}
          <div class="activity">{#each activity as t (t.kind)}<span>{W.statsCount(t)}</span>{/each}</div>
        </section>
      {/if}
    {/snippet}
    {#if warning}<p class="note">{W.statsServerNote(server)}</p>{/if}
    <div class="overview">
      <section class="headline">
        <div class="total">
          <p class="plays">{W.statsPlays(d.plays)}</p>
          {#if !fromServer}<p class="time">{W.statsTime(d.listenedMs)}</p>{/if}
          <div class="music" class:inline={!covers.length}>
            {#each d.tiles.filter((t) => music.has(t.kind)) as t (t.kind)}<span>{W.statsCount(t)}</span>{/each}
          </div>
        </div>
        {#if covers.length}
          <div class="fan" aria-hidden="true" style:--count={covers.length}>
            {#each covers as cover, i (cover)}
              <div class="sleeve" style:--rank={i}><Cover src={cover} radius="var(--r-card)" /></div>
            {/each}
          </div>
        {/if}
      </section>
      {#if wide.current}{@render day()}{/if}
    </div>
    <div class="tops">
      {#each lists as l, index (l.title)}
        {@const artwork = l.rows.some((e) => !!e.cover)}
        <section>
          <SectionTitle title={l.title} />
          <ol>
            {#each l.rows as r, i (i)}
              <li class:artwork>
                <span class="rank">{i + 1}</span>
                {#if artwork}<span class="art"><Cover src={r.cover} round={l.round} fallback={l.round ? "user" : "music-note"} /></span>{/if}
                <span class="text"><span class="name">{r.name}</span>{#if r.sub}<span class="sub">{r.sub}</span>{/if}</span>
                <span class="count">{r.plays}</span>
              </li>
            {/each}
          </ol>
        </section>
        {#if index === 0 && !wide.current}{@render day()}{/if}
      {/each}
      {#if !lists.length && !wide.current}{@render day()}{/if}
    </div>
    {#if fromServer && !warning}<p class="note">{W.statsServerNote(server)}</p>{/if}
  {/if}
</Page>

<style>
  .stats-source {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--ink2);
    font-size: 14px;
    font-weight: 500;
    min-height: 40px;
  }
  .stats-source:hover { color: var(--ink); }
  .stats-source :global(.icon) { width: 16px; height: 16px; }
  .periods {
    display: flex;
    gap: var(--gap-section);
    overflow-x: auto;
  }
  .periods .chip {
    flex: none;
    color: var(--ink2);
    background: none;
    border: none;
    border-bottom: 2px solid transparent;
    border-radius: 0;
    padding-inline: 0;
    min-height: 40px;
  }
  .periods .chip.on { color: var(--ink); border-bottom-color: var(--accent); }
  .overview, .tops { display: grid; gap: 32px 48px; }
  .overview {
    align-items: center;
    border-bottom: 1px solid var(--hair);
    padding-block: var(--gap-section);
    margin-bottom: var(--gap-section);
  }
  .headline {
    min-width: 0;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
  }
  .total { min-width: 0; overflow-wrap: anywhere; }
  .fan {
    flex: 0 0 min(46%, 236px);
    position: relative;
    aspect-ratio: calc(1 + .21 * (var(--count) - 1) / 1.16);
  }
  .sleeve {
    width: calc(100% / (1.16 + .21 * (var(--count) - 1)));
    position: absolute;
    inset: 50% auto auto 50%;
    z-index: calc(3 - var(--rank));
    --place: calc(var(--rank) - (var(--count) - 1) / 2);
    transform: translate(calc(-50% + 21% * var(--place)), -50%) rotate(calc(11deg * var(--place)));
    border: 2px solid var(--page);
    border-radius: calc(var(--r-card) + 2px);
  }
  .fan:has(> :only-child) { max-width: 164px; }
  .plays { margin: 0; font: 700 clamp(24px, 6.8vw, 34px)/1.2 var(--display); letter-spacing: -.7px; }
  .time { margin: 6px 0; font-size: 15px; }
  .music, .activity, .habit, .note { color: var(--ink2); font-size: 14px; }
  .music { display: grid; gap: 3px; margin-top: 6px; }
  /* Keep the separator in the gap so a wrapped line starts flush. */
  .activity, .music.inline { display: flex; flex-wrap: wrap; gap: 4px 24px; overflow: clip; }
  .activity span, .inline span { position: relative; }
  .activity span::before, .inline span::before { content: "·"; position: absolute; left: -14px; }
  .note { margin-block: 16px; }
  .day { min-width: 0; }
  .tops :global(.section-title), .day :global(.section-title) { padding-top: 0; }
  .tops { row-gap: var(--gap-section); }
  .habit { margin: 4px 0 0; }
  .hour { position: absolute; top: -25px; transform: translateX(-50%); font-size: 13px; font-variant-numeric: tabular-nums; }
  .chart { margin-top: 30px; height: 68px; color: var(--accent); position: relative; }
  svg { display: block; width: 100%; height: 100%; }
  .peak::before {
    content: "";
    position: absolute;
    top: 3px;
    left: 50%;
    width: 1px;
    height: 68px;
    background: currentColor;
    opacity: .3;
  }
  .peak { position: absolute; top: -3px; margin-left: -3px; width: 6px; height: 6px; background: currentColor; border-radius: 50%; }
  .ticks { display: grid; grid-template-columns: repeat(24, 1fr); font-size: 11px; color: var(--ink2); margin: 4px 0 8px; }
  .ticks span { justify-self: center; }
  .tops section { min-width: 0; }
  ol { list-style: none; margin: 6px 0 0; padding: 0; }
  li { display: grid; grid-template-columns: 18px minmax(0, 1fr) auto; align-items: center; gap: 12px; min-height: 48px; }
  li.artwork { grid-template-columns: 18px 44px minmax(0, 1fr) auto; min-height: 56px; }
  .art { width: 44px; }
  .text { display: grid; min-width: 0; gap: 2px; }
  .name, .sub { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .name { font-weight: 500; }
  .sub, .count, .rank { color: var(--ink2); font-size: 13px; font-variant-numeric: tabular-nums; }
  @media (min-width: 960px) {
    .overview, .tops { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  }
</style>
