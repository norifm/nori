<script lang="ts">
  // Which rows Home shows, in what order (Settings › Appearance › Home rows), as the core pages them: those
  // shown, a row taken anywhere but its switch and dragged to another place, then those not shown. A row
  // switched off goes under Not shown; switched on, it comes back at the end of those shown.
  import { unpack } from "../records";
  import { ask } from "../rpc";
  import { reading } from "../state/library.svelte";
  import type { SettingRow, SettingsSection } from "../state/types";
  import { W } from "../words";
  import Page from "../ui/Page.svelte";
  import { sortable } from "../ui/sortable";

  let rev = $state(0);
  const page = reading("home-rows", () => rev, async () => unpack(await ask("settings_page", "HomeRows")) as SettingsSection[]);

  async function set(setting: string, value: string) {
    const done = await ask("setting", setting, value);
    rev++;
    return done;
  }

  /** A row shown, dragged from place `from` to `to` among `rows`. */
  function moved(rows: SettingRow[], from: number, to: number) {
    const it = rows[from]?.item;
    if (it?.kind === "homeRow" && to !== from) return set("homeMove", `${it.name}:${to - from}`);
  }
</script>

<Page title={W.homeRowsPage} back ready={!!page.data} error={page.error} again={page.again}>
  {#each page.data ?? [] as sec (sec.id)}
    {@const rows = sec.rows.filter((r) => r.shown)}
    <div class="group-label">{W.sections[sec.id] ?? sec.id}</div>
    <div class="group" use:sortable={{ moved: (from, to) => moved(rows, from, to), whole: sec.id === "HomeRows" }}>
      {#each rows as r, i (r.item.kind === "homeRow" ? r.item.name : i)}
        {#if r.item.kind === "homeRow"}
          {@const it = r.item}
          <div class="group-row" class:off={!r.enabled} data-row={it.on ? "home" : undefined} data-at={i} data-home-row={it.name}>
            <span class="words">{W.homeRows[it.row] ?? it.row}</span>
            <input type="checkbox" class="switch" data-still aria-label={W.homeRows[it.row] ?? it.row} checked={it.on} disabled={!r.enabled} onchange={(e) => void set(`homeRow:${it.name}`, e.currentTarget.checked ? "true" : "false")} />
          </div>
        {/if}
      {/each}
    </div>
  {/each}
</Page>

<style>
  /* A row shown is taken anywhere but its switch: lifted on its plate while held, no words picked. */
  [data-row="home"] {
    position: relative;
    user-select: none;
    -webkit-user-select: none;
    -webkit-touch-callout: none;
  }
  [data-row="home"]:global(.held) {
    z-index: 1;
    background: var(--surface);
    box-shadow: 0 0 0 var(--hairline) var(--hair);
  }
</style>
