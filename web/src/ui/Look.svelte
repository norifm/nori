<script lang="ts">
  // The look, as Android's Appearance has it: the four season tiles (each its season's paper with its kanji in
  // its accent and its name under it, the one worn ringed in that accent; picking one stops following the
  // calendar), Follow the seasons, then System, Day, Night or Midnight. The core keeps the settings and hands
  // out the colors.
  import { unpack } from "../records";
  import { ask } from "../rpc";
  import { refreshLanguage } from "../state/i18n.svelte";
  import { looks, refreshTheme, worn } from "../state/theme.svelte";
  import { W } from "../words";
  import { ui } from "../state/ui.svelte";
  import { choices } from "./choices";
  import { underline } from "./underline";
  import Icon from "./Icon.svelte";

  let { showLanguage = true }: { showLanguage?: boolean } = $props();

  type Look = { season: string; theme: string; language: string };
  let look = $state<Look>({ season: "FOLLOW", theme: "SYSTEM", language: "SYSTEM" });
  const read = async () => {
    const v = unpack(await ask("settings", "season,theme,language")) as Partial<Look>;
    look = {
      season: (v.season ?? "FOLLOW").toUpperCase(),
      theme: (v.theme ?? "SYSTEM").toUpperCase(),
      language: (v.language ?? "SYSTEM").toUpperCase(),
    };
  };
  // Again whenever the colors change, whatever changed the settings.
  $effect(() => {
    void looks.rev;
    void read();
  });

  const kanji: Record<string, string> = { SPRING: "kanji-spring", SUMMER: "kanji-summer", AUTUMN: "kanji-autumn", WINTER: "kanji-winter" };
  const themes = ["SYSTEM", "LIGHT", "DARK", "MIDNIGHT"];
  const languages = ["SYSTEM", "ENGLISH", "SPANISH", "POLISH", "CHINESE_SIMPLIFIED", "CHINESE_TRADITIONAL"];
  const following = $derived(look.season === "FOLLOW");
  /** The tile worn: the calendar's while following. */
  const shown = $derived(following ? worn.season : look.season);
  const named = (season: string) => W.seasons[season] ?? season;

  async function set(name: keyof Look, value: string) {
    look[name] = value;
    await ask("setting", name, value);
    if (name === "language") await refreshLanguage();
    else await refreshTheme();
  }
</script>

<div class="look">
  <div class="group-label">{W.season}</div>
  <div class="tiles" role="radiogroup" aria-label={W.season}>
    {#each worn.tiles as t (t.season)}
      {@const on = shown === t.season}
      <button class="tile" class:on role="radio" aria-checked={on} data-season={t.season} style:--tile-accent={t.accent} onclick={() => (!on || following) && void set("season", t.season)}>
        <span class="paper" style:background={t.page}><Icon name={kanji[t.season]} /></span>
        <span class="name">{named(t.season)}</span>
      </button>
    {/each}
  </div>
  <div class="group">
    <label class="group-row" data-setting="season">
      <span class="words">{W.seasonFollow}</span>
      <input type="checkbox" class="switch" checked={following} onchange={(e) => void set("season", e.currentTarget.checked ? "FOLLOW" : worn.season)} />
    </label>
  </div>
  <div class="group-label">{W.sections.Theme}</div>
  <div class="group">
    <div class="group-row chips-row" data-setting="theme">
      <span class="words">{W.settingNames.theme}</span>
      <div class="choices" role="radiogroup" aria-label={W.settingNames.theme} use:choices={themes.map((id) => W.choice("theme", id))} use:underline={look.theme}>
        {#each themes as id (id)}
          <button class="chip" class:on={look.theme === id} role="radio" aria-checked={look.theme === id} data-theme={id} onclick={() => look.theme !== id && void set("theme", id)}><span>{W.choice("theme", id)}</span></button>
        {/each}
      </div>
    </div>
    {#if showLanguage}
      <button
        class="group-row" data-setting="language" aria-haspopup="menu"
        onclick={(e) => ui.drop(e, languages.map((id) => ({
          label: W.choice("language", id), chosen: look.language === id, run: () => set("language", id),
        })))}
      >
        <span class="words">{W.settingNames.language}</span>
        <span class="value">{W.choice("language", look.language)}</span>
        <Icon name="nav-arrow-right" />
      </button>
    {/if}
  </div>
</div>

<style>
  .tiles {
    display: flex;
    gap: 10px;
    margin-bottom: 10px;
  }
  .tile {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    color: var(--ink2);
  }
  .paper {
    align-self: stretch;
    height: 72px;
    display: grid;
    place-items: center;
    border-radius: var(--r-tile);
    box-shadow: inset 0 0 0 var(--hairline) var(--hair);
    color: var(--tile-accent);
  }
  .tile.on .paper {
    box-shadow: inset 0 0 0 2px var(--tile-accent);
  }
  .tile :global(.icon) {
    width: 32px;
    height: 32px;
  }
  .name {
    max-width: 100%;
    font-size: 12px;
    font-weight: 500;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .tile.on .name {
    color: var(--ink);
  }
  /* The top bar's menu as the desktop's gear menu: the four on one line, centered, under the calendar's
     switch with no heading or card of their own. */
  :global(.popover) .choices {
    flex-wrap: nowrap;
    justify-content: center;
    gap: 2px;
  }
  :global(.popover) .chip {
    flex: none;
    height: 30px;
    padding: 0 10px;
    font-size: 13px;
  }
  :global(.popover) .chips-row {
    padding: 2px 0 6px;
    background: none;
    border: 0;
  }
  :global(.popover) .chips-row .words,
  :global(.popover) .group-label {
    display: none;
  }
  :global(.popover) .group {
    background: none;
    border: 0;
  }
  :global(.popover) .group-row {
    min-height: 0;
    padding-left: 6px;
    padding-right: 6px;
  }
  /* In the top bar's menu what is round is round by the menu's inner corner. */
  :global(.popover) .paper,
  :global(.popover) .group {
    border-radius: var(--inner);
  }
</style>
