<script lang="ts" module>
  import type { FilterField, LibraryFilter } from "../state/types";
  import type { FilterChoices } from "../state/filterChoices.svelte";
  import Icon from "./Icon.svelte";
  import { W } from "../words";

  const fields = ["genre", "year", "grouping", "mood", "releaseType", "compilation"] as const;
  export { filterBar };

  export function filterEmpty(f: LibraryFilter): boolean {
    return !f.genre && !f.yearFrom && !f.yearTo && !f.grouping && !f.mood && f.compilation == null && !f.releaseType;
  }

  function picked(f: LibraryFilter, field: FilterField) {
    if (field === "compilation") return f.compilation == null ? "" : f.compilation ? "1" : "0";
    if (field === "year") return String(f.yearFrom || "");
    return f[field] ?? "";
  }

  function label(field: FilterField, value: string) {
    if (!value) return W.any;
    return field === "compilation" ? value === "1" ? W.compilations : W.notCompilations : value;
  }

  function chips(filter: LibraryFilter) {
    const out: { field: FilterField; text: string }[] = [];
    for (const field of fields) {
      const value = picked(filter, field);
      if (!value) continue;
      const range = field === "year" && filter.yearTo && filter.yearTo > Number(value);
      out.push({ field, text: range ? `${value}–${filter.yearTo}` : label(field, value) });
    }
    return out;
  }

  function removeFilterField(f: LibraryFilter, field: FilterField): LibraryFilter {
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
  import { ask, latest } from "../rpc";

  let { panel }: { panel: FilterChoices } = $props();
  const filter = $derived(panel.selected.metaFilter);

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
    if (e.target === dialog && (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom)) panel.close();
  }

  // Active fields stay removable while a profile's tags are loading or no longer present.
  const rows = $derived(fields.filter((field) => picked(filter, field) || panel.facets?.some((r) => r.field === field && r.values.length)));
  const facet = $derived(panel.facets?.find((row) => row.field === picking));
  const searchable = $derived(facet?.searchable);
  const selectedValue = $derived(picking && !(picking === "year" && filter.yearFrom && filter.yearFrom !== filter.yearTo)
    ? picked(filter, picking) : undefined);
  const values = $derived(picking === "compilation" ? ["1", "0"] : facet?.values ?? []);
  const searching = $derived(searchable && query.trim().length > 0);
  const keys = $derived(searching ? ask("choice_keys", values) : undefined);
  let matches = $state.raw<{ values: string[]; shown: string[] }>();
  $effect(() => {
    if (!keys) return;
    const all = values;
    return latest(Promise.all([keys, ask("choice_keys", [query])]), ([folded, [q]]) => {
      matches = { values: all, shown: all.filter((_, i) => folded[i].includes(q)) };
    });
  });
  const shownChoices = $derived(searching && matches?.values === values ? matches.shown : ["", ...values]);

  const title = $derived(picking ? W[picking] : panel.albums ? W.filterAlbums : W.filterSongs);

  function pickValue(value: string) {
    if (!picking) return;
    if (!value) panel.selected.metaFilter = removeFilterField(filter, picking);
    else if (picking === "year") panel.selected.metaFilter = { ...filter, yearFrom: Number(value), yearTo: Number(value) };
    else if (picking === "compilation") panel.selected.metaFilter = { ...filter, compilation: value === "1" };
    else panel.selected.metaFilter = { ...filter, [picking]: value };
    picking = null;
  }
</script>

{#snippet filterBar(panel: FilterChoices, shuffle?: () => unknown)}
  {@const selected = panel.selected}
  {@const filtered = selected.favorites || !filterEmpty(selected.metaFilter)}
  <button class="chip list-action filter" class:on={filtered} aria-pressed={filtered} aria-busy={panel.phase === "waiting"} onpointerdown={panel.read} onclick={() => void panel.show()}>
    <Icon name="filter-list" />{W.filter}
  </button>
  {#if shuffle}
    <div class="list-tools">
      <button aria-label={W.shuffle} data-hint class="glyph bar-glyph" onclick={shuffle}><Icon name="shuffle" /></button>
    </div>
  {/if}
  {#if selected.favorites}
    <button class="chip on list-action active-filter" onclick={() => (selected.favorites = false)}>
      <Icon name="sealed" />{W.favorites}<Icon name="xmark" />
    </button>
  {/if}
  {#each chips(selected.metaFilter) as { field, text } (field)}
    <button class="chip on list-action active-filter" onclick={() => (selected.metaFilter = removeFilterField(selected.metaFilter, field))}>
      {text}<Icon name="xmark" />
    </button>
  {/each}
{/snippet}

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<dialog class="menu card" bind:this={dialog} onclose={panel.close} onclick={backdrop} aria-label={title}>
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
          <input type="checkbox" class="switch" bind:checked={panel.selected.favorites} />
        </label>
      </div>
      {#if rows.length}
      <div class="group">
        {#each rows as field (field)}
          {@const current = picked(filter, field)}
          <button type="button" class="group-row" onclick={() => (picking = field)}>
            <span class="words">{W[field]}</span>
            <span class="val" class:active={!!current}>{label(field, current)}</span>
            <Icon name="nav-arrow-right" />
          </button>
        {/each}
      </div>
      {/if}
      <div class="end">
        {#if !filterEmpty(filter) || panel.selected.favorites}
          <button type="button" class="text-action" onclick={() => { panel.selected.metaFilter = {}; panel.selected.favorites = false; }}>{W.clear}</button>
        {/if}
        <button type="button" class="text-action" onclick={panel.close}>{W.done}</button>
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
                pickValue(shownChoices[0]);
              }
            }}
          />
        </div>
      {/if}
      <div class="group scroll">
        {#if shownChoices.length === 0}
          <p class="none">{W.nothingMatchesValues}</p>
        {:else}
          {#each shownChoices as value (value)}
            <button type="button" class="group-row" onclick={() => pickValue(value)}>
              <span class="words">{label(picking, value)}</span>
              {#if value === selectedValue}<span class="check"><Icon name="check" /></span>{/if}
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
    unicode-bidi: plaintext;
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
