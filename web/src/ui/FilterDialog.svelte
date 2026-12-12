<script lang="ts" module>
  import type { LibraryFacets, LibraryFilter } from "../state/types";
  import { W } from "../words";

  export type FilterField = "genre" | "year" | "grouping" | "mood" | "releaseType" | "compilation";

  export function filterEmpty(f: LibraryFilter): boolean {
    return !f.genre && !f.yearFrom && !f.yearTo && !f.grouping && !f.mood && f.compilation == null && !f.releaseType;
  }

  export function filterChips(f: LibraryFilter): { field: FilterField; label: string }[] {
    const out: { field: FilterField; label: string }[] = [];
    if (f.genre) out.push({ field: "genre", label: f.genre });
    if (f.yearFrom) out.push({ field: "year", label: f.yearTo && f.yearTo > f.yearFrom ? `${f.yearFrom}–${f.yearTo}` : String(f.yearFrom) });
    if (f.grouping) out.push({ field: "grouping", label: f.grouping });
    if (f.mood) out.push({ field: "mood", label: f.mood });
    if (f.releaseType) out.push({ field: "releaseType", label: f.releaseType });
    if (f.compilation != null) out.push({ field: "compilation", label: f.compilation ? W.compilations : W.notCompilations });
    return out;
  }

  /** No facets: a list whose songs have no tags read, which the Filter still narrows to its favorites. */
  export const NO_FACETS: LibraryFacets = { genres: [], years: [], groupings: [], moods: [], releaseTypes: [], hasCompilations: false };

  export function removeFilterField(f: LibraryFilter, field: FilterField): LibraryFilter {
    const next = { ...f };
    if (field === "year") {
      delete next.yearFrom;
      delete next.yearTo;
    } else {
      delete next[field];
    }
    return next;
  }
</script>

<script lang="ts">
  // Two-step filter sheet matching Desktop and Android: the favorites switched on or off, then pick a facet
  // (Genre, Year, Grouping, Mood, Release type, Compilation), then a value (or Any). Only facets present in
  // the library are shown.
  import { ask } from "../rpc";
  import Icon from "./Icon.svelte";

  let {
    albums,
    facets,
    filter,
    onchange,
    favorites,
    onfavorites,
    close,
  }: {
    albums: boolean;
    facets: LibraryFacets;
    filter: LibraryFilter;
    onchange: (next: LibraryFilter) => void;
    favorites: boolean;
    onfavorites: (on: boolean) => void;
    close: () => void;
  } = $props();

  let dialog = $state<HTMLDialogElement>();
  let picking = $state<FilterField | null>(null);
  let query = $state("");
  let searchInput = $state<HTMLInputElement>();
  $effect(() => {
    dialog?.showModal();
  });
  $effect(() => {
    // Clear search whenever switching facets; auto-focus on pointer-fine devices so typing works immediately.
    void picking;
    query = "";
  });
  $effect(() => {
    if (picking && searchable && searchInput && !window.matchMedia("(pointer: coarse)").matches) {
      searchInput.focus();
    }
  });

  function backdrop(e: MouseEvent) {
    const r = dialog!.getBoundingClientRect();
    if (e.target === dialog && (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom)) close();
  }

  const rows = $derived.by(() => {
    const out: { field: FilterField; label: string; value: string; active: boolean }[] = [];
    if (facets.genres.length || filter.genre) out.push({ field: "genre", label: W.genre, value: filter.genre || W.any, active: !!filter.genre });
    if (facets.years.length || filter.yearFrom) out.push({ field: "year", label: W.year, value: filter.yearFrom ? String(filter.yearFrom) : W.any, active: !!filter.yearFrom });
    if (facets.groupings.length || filter.grouping) out.push({ field: "grouping", label: W.grouping, value: filter.grouping || W.any, active: !!filter.grouping });
    if (facets.moods.length || filter.mood) out.push({ field: "mood", label: W.mood, value: filter.mood || W.any, active: !!filter.mood });
    if (albums && (facets.releaseTypes.length || filter.releaseType)) out.push({ field: "releaseType", label: W.releaseType, value: filter.releaseType || W.any, active: !!filter.releaseType });
    if (albums && (facets.hasCompilations || filter.compilation != null)) {
      const v = filter.compilation == null ? W.any : filter.compilation ? W.compilations : W.notCompilations;
      out.push({ field: "compilation", label: W.compilation, value: v, active: filter.compilation != null });
    }
    return out;
  });

  const choices = $derived.by((): { value: string; label: string; chosen: boolean }[] => {
    switch (picking) {
      case "genre":
        return [{ value: "", label: W.any, chosen: !filter.genre }, ...facets.genres.map((g) => ({ value: g, label: g, chosen: filter.genre === g }))];
      case "year":
        return [{ value: "", label: W.any, chosen: !filter.yearFrom }, ...facets.years.map((y) => ({ value: String(y), label: String(y), chosen: filter.yearFrom === y && filter.yearTo === y }))];
      case "grouping":
        return [{ value: "", label: W.any, chosen: !filter.grouping }, ...facets.groupings.map((g) => ({ value: g, label: g, chosen: filter.grouping === g }))];
      case "mood":
        return [{ value: "", label: W.any, chosen: !filter.mood }, ...facets.moods.map((m) => ({ value: m, label: m, chosen: filter.mood === m }))];
      case "releaseType":
        return [{ value: "", label: W.any, chosen: !filter.releaseType }, ...facets.releaseTypes.map((r) => ({ value: r, label: r, chosen: filter.releaseType === r }))];
      case "compilation":
        return [
          { value: "", label: W.any, chosen: filter.compilation == null },
          { value: "1", label: W.compilations, chosen: filter.compilation === true },
          { value: "0", label: W.notCompilations, chosen: filter.compilation === false },
        ];
      default:
        return [];
    }
  });

  // Whether the values offer a search, and those the query keeps, as the core decides (`filter_values`); Any
  // stands aside while one is typed.
  let searched = $state.raw<{ of: typeof choices; query: string; offered: boolean; kept: Set<number> } | null>(null);
  $effect(() => {
    const of = choices;
    const q = query;
    let gone = false;
    void ask<string>("filter_values", of.map((c) => c.label), q).then((r) => {
      if (gone) return;
      const v = JSON.parse(r) as { offered: boolean; kept: number[] };
      searched = { of, query: q, offered: v.offered, kept: new Set(v.kept) };
    });
    return () => {
      gone = true;
    };
  });
  const known = $derived(searched?.of === choices ? searched : null);
  const searchable = $derived(known?.offered ?? false);
  const shownChoices = $derived(known?.offered && known.query.trim() ? choices.filter((c, i) => c.value !== "" && known.kept.has(i)) : choices);

  const title = $derived(
    picking === "genre" ? W.genre
    : picking === "year" ? W.year
    : picking === "grouping" ? W.grouping
    : picking === "mood" ? W.mood
    : picking === "releaseType" ? W.releaseType
    : picking === "compilation" ? W.compilation
    : albums ? W.filterAlbums : W.filterSongs,
  );

  function pickValue(value: string) {
    if (!picking) return;
    const next: LibraryFilter = { ...filter };
    if (!value) {
      onchange(removeFilterField(next, picking));
    } else if (picking === "year") {
      const y = Number(value);
      next.yearFrom = y;
      next.yearTo = y;
      onchange(next);
    } else if (picking === "compilation") {
      next.compilation = value === "1";
      onchange(next);
    } else {
      next[picking] = value;
      onchange(next);
    }
    picking = null;
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<dialog class="menu card" bind:this={dialog} onclose={close} onclick={backdrop} aria-label={title}>
  <div class="body">
    <div class="head">
      {#if picking}
        <button type="button" class="icon-btn" aria-label={W.back} onclick={() => (picking = null)}><Icon name="nav-arrow-left" /></button>
      {/if}
      <h2>{title}</h2>
    </div>
    {#if !picking}
      <div class="group">
        <label class="group-row">
          <Icon name="sealed" /><span class="words">{W.favorites}</span>
          <input type="checkbox" class="switch" checked={favorites} onchange={(e) => onfavorites(e.currentTarget.checked)} />
        </label>
      </div>
      {#if rows.length}
      <div class="group">
        {#each rows as r (r.field)}
          <button type="button" class="group-row" onclick={() => (picking = r.field)}>
            <span class="words">{r.label}</span>
            <span class="val" class:active={r.active}>{r.value}</span>
            <Icon name="nav-arrow-right" />
          </button>
        {/each}
      </div>
      {/if}
      <div class="end">
        {#if !filterEmpty(filter) || favorites}
          <button type="button" class="text-action" onclick={() => (onchange({}), onfavorites(false))}>{W.clear}</button>
        {/if}
        <button type="button" class="text-action" onclick={close}>{W.done}</button>
      </div>
    {:else}
      {#if searchable}
        <div class="search-field">
          <Icon name="search" />
          <input
            bind:this={searchInput}
            type="search"
            bind:value={query}
            placeholder={W.filterValues}
            aria-label={W.filterValues}
            onkeydown={(e) => {
              if (e.key === "Enter" && shownChoices.length > 0) {
                e.preventDefault();
                pickValue(shownChoices[0].value);
              }
            }}
          />
        </div>
      {/if}
      <div class="group scroll">
        {#if shownChoices.length === 0}
          <p class="none">{W.nothingMatchesValues}</p>
        {:else}
          {#each shownChoices as c (c.value)}
            <button type="button" class="group-row" onclick={() => pickValue(c.value)}>
              <span class="words">{c.label}</span>
              {#if c.chosen}<span class="check"><Icon name="check" /></span>{/if}
            </button>
          {/each}
        {/if}
      </div>
    {/if}
  </div>
</dialog>

<style>
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 12px;
  }
  .head h2 {
    margin: 0;
  }
  .icon-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 30px;
    height: 30px;
    border-radius: 50%;
    color: var(--ink);
  }
  .icon-btn:hover {
    background: var(--hover);
  }
  .icon-btn:active {
    background: var(--press);
  }
  .val {
    font-size: 13px;
    color: var(--ink2);
    max-width: 160px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .val.active {
    color: var(--accent);
    font-weight: 500;
  }
  .scroll {
    max-height: 360px;
    overflow-y: auto;
  }
  .check {
    color: var(--accent);
    display: inline-flex;
  }
  .check :global(svg) {
    width: 16px;
    height: 16px;
  }
  .search-field {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 36px;
    padding: 0 11px;
    margin-bottom: 10px;
    border-radius: 10px;
    background: var(--surface);
    border: 1px solid var(--hair);
    color: var(--ink2);
  }
  .search-field:focus-within {
    border-color: var(--accent);
  }
  .search-field input {
    flex: 1;
    min-width: 0;
    border: 0;
    background: transparent;
    color: var(--ink);
    font: inherit;
    font-size: 13.5px;
    outline: none;
  }
  .search-field input::placeholder {
    color: color-mix(in srgb, var(--ink) 35%, transparent);
  }
  .none {
    margin: 0;
    padding: 12px 14px;
    font-size: 13px;
    color: var(--ink2);
  }
</style>
