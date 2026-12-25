<script lang="ts">
  import type { Snippet } from "svelte";
  import { keyAt } from "../state/keys";
  // Every artist, narrowed by name in the field over them (what it keeps is the core's, `filter_rows`). On
  // a wide window as the desktop's: the names down the left, the one chosen (the first, until another is)
  // on the right with Play, Shuffle and its releases, a double click or its name opening its page. On a
  // phone as Android's: a row each, its picture round, opening its page. With `scope`, a genre's or a decade's
  // page's (ScopePage): the artists of its songs and albums (the core's `artists_in`), in the same orders,
  // after the page's `lead`; `top` names the page for a check.
  import { itemMark } from "../state/menus";
  import { untrack } from "svelte";
  import { failure } from "../errors";
  import { ask, readShowing } from "../rpc";
  import { found } from "../state/find.svelte";
  import { library, reading } from "../state/library.svelte";
  import { player } from "../state/player.svelte";
  import { sources } from "../state/sources.svelte";
  import { goItem, href, itemHref, itemKey, keepPart, keptPart } from "../state/route.svelte";
  import { ui } from "../state/ui.svelte";
  import type { Album, Artist, LibraryFilter } from "../state/types";
  import { W } from "../words";
  import Cards from "../ui/Cards.svelte";
  import Cover from "../ui/Cover.svelte";
  import Empty from "../ui/Empty.svelte";
  import Icon from "../ui/Icon.svelte";
  import { Near } from "../ui/near.svelte";
  import Reads from "../ui/Reads.svelte";
  import SortButton from "../ui/SortButton.svelte";
  import Page from "../ui/Page.svelte";

  let { scope, top = "artists", lead }: { scope?: LibraryFilter; top?: string; lead?: Snippet } = $props();
  type Sort = { name: string; reversed: boolean; way: string };
  let sorts = $state<string[]>([]);
  let sort = $state<Sort>();
  void Promise.all([ask<string>("artist_sorts"), ask<string>("artist_sort")]).then(([all, kept]) => {
    sorts = JSON.parse(all);
    sort = JSON.parse(kept);
  });
  async function choose(name: string) {
    sort = JSON.parse(await ask<string>("pick_artist_sort", name));
  }

  // The page's name for a check: it does not change while the page is shown.
  // svelte-ignore state_referenced_locally
  const page = reading(top, () => "artists", (_, shown: (part: Artist[]) => void) => {
    const [by, locked] = [sort, scope];
    if (!by) return new Promise<Artist[]>(() => {});
    return readShowing<{ artists: Artist[] }>({ kind: "artists", sort: by.name, reversed: by.reversed, scope: locked }, (p) => shown(p.artists ?? [])).then((p) => p.artists ?? []);
  });
  let filter = $state("");
  const kept = found(() => page.data ?? [], (a) => [a.name], () => filter);
  const shown = $derived(kept.rows);

  /** The artist picked, by `itemKey`. */
  let picked = $state<string | null>(keptPart<string>("picked") ?? null);
  $effect(() => keepPart("picked", picked));
  /** The artist on the right: the one picked while it is listed, else the first listed. */
  const chosen = $derived(shown.find((a) => itemKey(a.id, a) === picked) ?? shown[0]);
  const near = new Near(() => shown.length, "li[data-piece]", () => (chosen ? [shown.indexOf(chosen)] : []));
  type Group = { kind: string; albums: number[] };
  let detail = $state.raw<{ of: string; albums: Album[]; groups: Group[] } | null>(null);
  /** Why the artist on the right could not be read, and the tries since. */
  let failed = $state<string>();
  let triedAgain = $state(0);
  $effect(() => {
    const a = ui.wide ? chosen : undefined;
    if (!a) return;
    const of = itemKey(a.id, a);
    let gone = false;
    void library.rev;
    void triedAgain;
    failed = undefined;
    const got = (d: { albums: Album[]; groups: Group[] }) => !gone && (detail = { of, albums: d.albums ?? [], groups: d.groups ?? [] });
    void readShowing<{ albums: Album[]; groups: Group[] }>({ kind: "artist", id: a.id, source: a.source }, got).then(got, (e) => {
      if (!gone && untrack(() => detail?.of) !== of) failed = W.pageFailed(failure(e));
    });
    return () => {
      gone = true;
    };
  });
  const here = $derived(chosen && detail?.of === itemKey(chosen.id, chosen) ? detail : null);
  const shelves = $derived((here?.groups ?? []).map((g) => ({ name: W.shelf(g.kind), albums: g.albums.map((i) => here!.albums[i]) })));
  const caption = $derived.by(() => {
    const albums = here?.albums ?? [];
    if (!albums.length) return "";
    const n = albums.reduce((s, x) => s + (x.songCount || 0), 0);
    return [W.releases(albums.length), n ? W.songCount(n) : ""].filter(Boolean).join(" · ");
  });
</script>

<Page bind:find={filter} findLabel={W.findIn(W.artists)} section={scope ? undefined : "Artists"} inner={!!scope} {lead} sketch="Artists" ready={!!page.data} error={page.error} again={page.again}>
  {#if !ui.wide}{@render bar()}{/if}
  {#if !shown.length && !ui.wide}
    <Empty icon="user" title={W.none.Artists} line={W.noneYet} find={filter} />
  {:else if ui.wide}
    <div class="panes">
      <!-- The keys (shortcuts.svelte.ts): Enter on an artist shows it beside and leads them to its albums; on
           the one shown, it opens its page, as a double click. -->
      <div class="side">
      {@render bar()}
      <ul class="names" use:near.watch role="listbox" aria-label={W.artists} data-key-pane="side" data-key-open-chosen>
        {#each near.pieces as p (p.gap ? `gap:${p.nth}` : keyAt(shown, p.at, (a) => itemKey(a.id, a)))}
          {#if p.gap}<li class="gap" aria-hidden="true" style:height={near.tall(p)}></li>{:else}
          {@const a = shown[p.at]}
          <li data-piece={p.at}>
            <button class="name" class:chosen={a === chosen} role="option" aria-selected={a === chosen} onclick={() => (picked = itemKey(a.id, a))} ondblclick={() => goItem("artist", a.id, a)} onkeydown={(e) => e.key === "Enter" && a === chosen && (e.preventDefault(), goItem("artist", a.id, a))} {...itemMark("artist", a.id, { title: a.name, line: a.albumCount ? W.albumCount(a.albumCount) : "", cover: a.cover }, a)}>
              <span class="art"><Cover src={a.cover} round fallback="user" mark={sources.mark(a)} /></span>
              <span class="words"><span class="clip">{a.name}</span>{#if a.albumCount}<span class="sub">{W.albumCount(a.albumCount)}</span>{/if}</span>
            </button>
          </li>
          {/if}
        {/each}
      </ul>
      </div>
      <section class="chosen-pane" data-key-pane="beside">
        <div class="title">
          {#if chosen}
            <a class="clip" href={itemHref("artist", chosen.id, chosen)}>{chosen.name}</a>
            <button class="plate" data-key-play aria-label={W.play} title={W.play} onclick={() => void player.playWhole("artist", chosen.id, false, chosen)}><Icon name="play-solid" /></button>
            <button class="plate" data-key-shuffle aria-label={W.shuffle} title={W.shuffle} onclick={() => void player.playWhole("artist", chosen.id, true, chosen)}><Icon name="shuffle" /></button>
          {/if}
        </div>
        {#if chosen}
          <div class="caption">{caption}</div>
          <Reads ready={!!here || !!failed} reading="Artist" known />
          {#if failed && !here}<p class="empty">{failed}<br /><button class="pill again" onclick={() => triedAgain++}>{W.tryAgain}</button></p>{/if}
          {#each shelves as s, n (n)}
            {#if n > 0}<h2 class="shelf">{s.name}</h2>{/if}
            <Cards albums={s.albums} row />
          {/each}
        {:else}
          <Empty icon="user" title={W.none.Artists} line={W.noneYet} find={filter} />
        {/if}
      </section>
    </div>
  {:else}
    <ul class="rows" use:near.watch>
      {#each near.pieces as p (p.gap ? `gap:${p.nth}` : keyAt(shown, p.at, (a) => itemKey(a.id, a)))}
        {#if p.gap}<li class="gap" aria-hidden="true" style:height={near.tall(p)}></li>{:else}
        {@const a = shown[p.at]}
        <li data-piece={p.at}>
          <a class="row" href={itemHref("artist", a.id, a)}>
            <span class="art big"><Cover src={a.cover} round fallback="user" mark={sources.mark(a)} /></span>
            <span class="words"><span class="clip">{a.name}</span>{#if a.albumCount}<span class="sub">{W.albumCount(a.albumCount)}</span>{/if}</span>
          </a>
        </li>
        {/if}
      {/each}
    </ul>
  {/if}
</Page>

{#snippet bar()}
  {#if sort}
    <div class="bar list-bar">
      <SortButton name={sort.name} way={sort.way} orders={sorts} labels={W.artistSorts} {choose} />
    </div>
  {/if}
{/snippet}

<style>
  .again { margin-top: 16px; }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  /* As the desktop's: the order and the names under the Library's tabs, the one chosen beside them; from
     the top bar to the window's foot once scrolled there, each side scrolling on its own under the player. */
  .panes {
    position: sticky;
    top: var(--top-h);
    height: calc(100dvh - var(--top-h));
    margin: 0 calc(-1 * var(--gutter)) calc(-1 * (var(--bar-h) + var(--gap-section)));
    display: grid;
    grid-template-columns: calc(var(--gutter) - 12px + clamp(208px, (100cqw - 2 * var(--gutter)) * 0.35, 300px)) minmax(0, 1fr);
  }
  .side {
    display: flex;
    flex-direction: column;
    min-height: 0;
    border-right: 1px solid var(--hair);
  }
  .side .list-bar {
    flex: none;
    margin: 0 12px 10px var(--gutter);
  }
  .names,
  .chosen-pane {
    overflow-y: auto;
    padding-bottom: calc(var(--bar-h) + 12px);
  }
  .names {
    padding: 2px 14px calc(var(--bar-h) + 12px) calc(var(--gutter) + 2px);
  }
  .name {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    height: 56px;
    padding: 0 10px;
    border-radius: 9px;
    font-size: 13px;
    text-align: left;
  }
  .name:hover {
    background: var(--hover);
  }
  .name:active {
    background: var(--press);
  }
  /* The one chosen is raised, never filled with the accent. */
  .name.chosen {
    background: var(--surface);
    box-shadow: inset 0 0 0 var(--hairline) var(--hair);
  }
  .art {
    width: 40px;
    flex: none;
  }
  .name .words {
    font-size: 13px;
    line-height: 16px;
  }
  .name .sub {
    font-size: 12px;
  }
  .art.big {
    width: 48px;
  }
  .chosen-pane {
    padding: 7px var(--gutter) calc(var(--bar-h) + 12px) 30px;
    min-width: 0;
  }
  .title {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .title a {
    flex: 1;
    min-width: 0;
    font-size: 28px;
    line-height: 36px;
    font-weight: 700;
  }
  .title a:hover {
    text-decoration: underline;
  }
  .plate {
    display: grid;
    place-items: center;
    width: 32px;
    height: 32px;
    border-radius: 50%;
    background: color-mix(in srgb, var(--ink) 14%, var(--page));
    color: var(--ink);
    flex: none;
  }
  .plate :global(.icon) {
    width: 15px;
    height: 15px;
  }
  .caption {
    margin: 7px 0 8px;
    padding-bottom: 8px;
    border-bottom: 1px solid var(--hair);
    font-size: 12px;
    line-height: 15px;
    font-weight: 600;
    color: var(--ink2);
    min-height: 15px;
  }
  .shelf {
    font-size: 17px;
    margin: 18px 0 10px;
  }
  .rows .row {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 7px 0;
    position: relative;
  }
  .rows li + li .row::before {
    content: "";
    position: absolute;
    top: 0;
    left: 60px;
    right: 0;
    height: var(--hairline);
    background: var(--hair);
  }
  .words {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    font-size: 16px;
  }
  .sub {
    font-size: 13px;
    color: var(--ink2);
  }
</style>
