<script lang="ts" module>
  import { href, startOver } from "../state/route.svelte";

  /** A library section's page and glyph, by the core's `LibrarySection`. */
  export const sectionPage: Record<string, [string, string]> = {
    All: [href("all"), "album-list"],
    Albums: [href("albums"), "compact-disc"],
    Artists: [href("artists"), "user"],
    Songs: [href("songs"), "music-note"],
    Playlists: [href("playlists"), "playlist"],
    Genres: [href("genres"), "view-grid"],
    Decades: [href("decades"), "calendar"],
    Folders: [href("folders"), "folder"],
    Radio: [href("radio"), "antenna-signal"],
    Favourites: [href("favorites"), "seal"],
    History: [href("history"), "clock-rotate-right"],
  };

  /** The places the library keeps, the Library page's first row as Android's. */
  export const PLACES = ["Favourites", "History"];
</script>

<script lang="ts">
  // The top bar on a wide screen, as the desktop's top pill: one outline holding Back, Home, Library and
  // Favorites, the current one in the accent and named while there is room; then the search, the settings
  // button, which opens Settings, and the profile in use's mark, which opens the profiles: the one in use
  // checked, the others to switch to, then adding and managing them.
  import { ask } from "../rpc";
  import { hostConfig } from "../state/hostConfig.svelte";
  import { remote } from "../state/remote.svelte";
  import { go, route } from "../state/route.svelte";
  import { ui } from "../state/ui.svelte";
  import { sources } from "../state/sources.svelte";
  import type { Profile } from "../state/types";
  import { W } from "../words";
  import { folder } from "../state/folder.svelte";
  import AddProfile from "./AddProfile.svelte";
  import { describedHint } from "./hints";
  import Icon from "./Icon.svelte";
  import ProfileMark from "./ProfileMark.svelte";
  import SearchBox from "./SearchBox.svelte";

  let sections = $state<string[]>([]);
  $effect(() => {
    void remote.jam?.guest;
    void ui.profilesRev;
    void ask<string>("library_sections").then((s) => (sections = (JSON.parse(s) as string[]).filter((x) => x in sectionPage)));
  });
  const hasLibrary = $derived(sections.some((s) => s !== "Favourites"));
  const hasFavorites = $derived(sections.includes("Favourites"));
  const on = (...t: string[]) => t.includes(route.from);
  const onLibrary = $derived(route.tab === "library" && route.from !== "favorites");

  const profiles = $derived(sources.profiles);
  // A group's member in use is listed in its group: its mark shows all the same.
  const inUse = $derived(profiles?.saved.find((p) => p.on));
  /** A profile being added. */
  let adding = $state(false);
  /** Its name, and under it who signs in, or where when that is its name already (the desktop's). */
  const named = (p: Profile) => p.label || W.provider(p.kind);
  const line = (p: Profile) => {
    if (p.elsewhere) return W.libraryElsewhere;
    if (ui.signedOut.includes(p.id)) return W.signedOut;
    const base = p.user && p.user !== named(p) ? p.user : p.host;
    return p.kind === "group" ? W.membersLine(p.members) : base;
  };
  /** The library and the player are another profile's now. */
  function opened() {
    remote.switched();
    ui.profilesRev++;
    void folder.opened();
    startOver();
  }
  function open(e: MouseEvent) {
    const list = profiles?.list.filter((p) => p.listed && !p.unavailable) ?? [];
    const switches = list.map((p) => ({
      label: named(p),
      line: line(p),
      mark: { icon: p.icon, letter: p.letter, kind: p.kind, picture: p.picture },
      chosen: p.on,
      run: async () => {
        if (p.on) return;
        if (await ui.opening(() => ask("profile_open", p.id))) opened();
      },
    }));
    const manage = [
      ...(profiles?.picks ? [{ label: W.addProfile, icon: "plus", run: () => (adding = true) }] : []),
      { label: W.manageProfiles, icon: "settings", run: () => (location.hash = href("settings", "Servers")) },
    ];
    ui.drop(e, switches, [manage]);
  }
</script>

<header class="top chrome" id="nav">
  <button class="glyph back" aria-label={W.back} data-hint disabled={route.top === "home"} onclick={() => history.state?.back ? history.back() : go("home")}><Icon name="arrow-left" /></button>
  <nav class="tabs" aria-label={W.library}>
    <a class="tab" class:on={on("home", "row", "mix")} href={href("home")} data-top="home"><Icon name="home-simple" /><span class="name" data-name={W.home}>{W.home}</span></a>
    {#if hasLibrary}
      <a class="tab" class:on={onLibrary} href={href("library")} data-top="library"><Icon name="album-list" /><span class="name" data-name={W.library}>{W.library}</span></a>
    {/if}
    {#if hasFavorites}
      <a class="tab fav" class:on={on("favorites")} href={href("favorites")} data-top="favorites"><Icon name={on("favorites") ? "sealed" : "seal"} /><span class="name" data-name={W.favorites}>{W.favorites}</span></a>
    {/if}
  </nav>
  <SearchBox />
  {#if hostConfig.navidromeUi}
    <a class="glyph quiet gear" id="navidrome-link" href={hostConfig.target.href} target="_blank" rel="noopener" aria-label={hostConfig.target.label} data-hint><Icon name="server" /></a>
  {/if}
  <a class="glyph quiet gear" class:on={on("settings", "equalizer", "home-rows")} aria-label={W.settings} data-hint data-top="settings" href={href("settings")}><Icon name="settings" /></a>
  {#if inUse}
    <button class="profile" id="profile-mark" aria-label={W.profiles} {...describedHint(named(inUse))} aria-haspopup="menu" onclick={open}><ProfileMark icon={inUse.icon} letter={inUse.letter} kind={inUse.kind} picture={inUse.picture} side={28} /></button>
  {/if}
</header>
{#if adding}<AddProfile close={() => (adding = false)} added={() => ((adding = false), opened())} grouped={() => ((adding = false), ui.profilesRev++)} />{/if}

<style>
  .top {
    position: fixed;
    top: 12px;
    left: var(--chrome-x);
    width: var(--chrome-w);
    container: top / inline-size;
    /* Match SearchBox's cubicOut. Reversing a CSS transition starts at the current frame. */
    --search-motion: 240ms cubic-bezier(0.333, 1, 0.667, 1);
    height: 48px;
    z-index: 30;
    display: flex;
    align-items: center;
    gap: 2px;
    padding: 0 8px;
    border-radius: 24px;
    border: 1px solid var(--chrome);
  }
  .top > :is(.back, .gear, .profile), .tab {
    transition: scale var(--search-motion), opacity var(--search-motion);
  }
  .top:has(:global(.previewing)) :is(.back, .gear, .profile, .tab):not(:disabled, :hover, :focus-visible) {
    scale: 0.95;
    opacity: 0.88;
  }
  .tabs {
    flex: 1;
    min-width: max-content;
    display: flex;
    align-items: center;
    gap: 2px;
  }
  .tab {
    display: flex;
    align-items: center;
    gap: 7px;
    height: 36px;
    padding: 0 12px;
    border-radius: 18px;
    color: var(--ink2);
    font-size: 13px;
    white-space: nowrap;
  }
  .tab :global(.icon) {
    width: 20px;
    height: 20px;
  }
  .tab:hover {
    background: var(--hover);
    color: var(--ink);
  }
  .tab.on {
    color: var(--accent);
    font-weight: 700;
  }
  /* The bold name's room, held by an unseen copy, so nothing moves as a tab lights. */
  .name {
    display: inline-grid;
  }
  .name::after {
    content: attr(data-name);
    font-weight: 700;
    height: 0;
    visibility: hidden;
  }
  .gear, .back {
    flex: none;
    width: 36px;
    height: 36px;
  }
  .back:disabled {
    opacity: 0.3;
    pointer-events: none;
  }
  .gear {
    margin-left: 6px;
  }
  .back :global(.icon) {
    width: 18px;
    height: 18px;
  }
  .gear :global(.icon) {
    width: 20px;
    height: 20px;
  }
  /* The profile's mark on a 36 px disc, its edge a hairline, as the desktop's. */
  .profile {
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    flex: none;
    border-radius: 50%;
  }
  .profile:hover {
    background: var(--hover);
  }
  .profile:active {
    background: var(--press);
  }
  .profile :global(.mark) {
    box-shadow: 0 0 0 1px var(--hair);
  }
  /* Named only while there is room (the pill under 820 px), as the desktop's; the current one always. */
  @container top (max-width: 819px) {
    .tab:not(.on):not(:hover) {
      color: var(--idle);
    }
    .tab span {
      display: none;
    }
    .tab.on span {
      display: inline;
    }
  }
  @container top (max-width: 639px) {
    .tab {
      padding-inline: 8px;
    }
    .tab.on span {
      display: none;
    }
  }
</style>
