<script lang="ts">
  // Settings. On a wide screen as the desktop's: the servers first, the pages the core lays out for a
  // browser (`settings_pages`), then the plugins, as tabs under the title, the one open below them. On a phone as
  // Android's: the root lists them and a page opens on its own. Profiles shows one row per group.
  // Drag onto a group to join it, onto another profile to make a group, or between rows to reorder.
  // The group sheet keeps members in their own lists while the page uses the folded placement rules.
  import { pack, unpack } from "../records";
  import { Tween } from "svelte/motion";
  import { found } from "../state/find.svelte";
  import { ask } from "../rpc";
  import { reading, syncIndex } from "../state/library.svelte";
  import { profileName, savedProfiles } from "../state/sources.svelte";
  import { refreshLanguage } from "../state/i18n.svelte";
  import { remote } from "../state/remote.svelte";
  import { route, href } from "../state/route.svelte";
  import { sync } from "../state/sync.svelte";
  import { refreshTheme, worn } from "../state/theme.svelte";
  import { ui } from "../state/ui.svelte";
  import type { MusicFolderSwitch, Place, Profile, ProfileIcon, ProfilePlace, ProfileRow, SettingRow, SettingsSection } from "../state/types";
  import { isolate, W } from "../words";
  import About from "../ui/About.svelte";
  import AddProfile from "../ui/AddProfile.svelte";
  import Icon from "../ui/Icon.svelte";
  import { choices } from "../ui/choices";
  import { underline } from "../ui/underline";
  import Licences from "../ui/Licences.svelte";
  import Look from "../ui/Look.svelte";
  import Page from "../ui/Page.svelte";
  import Plugins from "../ui/Plugins.svelte";
  import Support from "./Support.svelte";
  import ProfileGroup from "../ui/ProfileGroup.svelte";
  import ProfileEdit from "../ui/ProfileEdit.svelte";
  import ProfileIconPicker from "../ui/ProfileIconPicker.svelte";
  import ProfileMark from "../ui/ProfileMark.svelte";
  import ProfilePlaces from "../ui/ProfilePlaces.svelte";

  const glyphs: Record<string, string> = { Playing: "play", Sound: "control-slider", Look: "palette", Lyrics: "quote-message", Library: "album-list", Devices: "computer", Data: "cloud-download", Servers: "server", Plugins: "view-grid", About: "info-circle" };
  let rev = $state(0);
  void sync.read();
  let query = $state("");
  let advanced = $state(false);
  // Keep the thumb, fill and label together during a drag. Commit only on change.
  let preview = $state.raw<{ row: SettingRow; value: number }>();
  const searching = $derived(!!query.trim());
  $effect(() => {
    void route.visit;
    query = "";
    if (route.arg !== "Sound") advanced = false;
  });
  const eqWords = $derived([
    W.equalizer, W.eq.graphic, W.eq.parametric, W.eq.headphones, "AutoEQ", W.eq.profiles, W.eq.presets,
    W.eq.preampAuto, W.eq.balance, W.eq.mono, W.eq.limiter, W.eq.ceiling, W.eq.frequency, W.eq.gain, W.eq.filterType, W.eq.channel,
  ]);
  /** The page an address names: none for one that is not a page here. */
  const pageAt = (asked: string, names: string[], supported: boolean) =>
    names.includes(asked) || asked === "Servers" || asked === "Plugins" || (asked === "Support" && supported) ? asked : "";
  const page = reading("settings", () => "settings", async () => {
    void rev;
    void ui.settingsRev;
    void ui.profilesRev;
    const index = searching;
    const names = unpack(await ask("settings_pages")) as string[];
    // A build with a support service offers its page last.
    const supported = await ask("support_offered");
    const name = pageAt(route.arg, names, supported);
    const sections = names.includes(name) ? (unpack(await ask("settings_page", name)) as SettingsSection[]) : [];
    const profiles = await savedProfiles();
    const folders = name === "Servers" || (!name && ui.wide) ? await ask("music_folders").then(unpack<MusicFolderSwitch[]>).catch(() => []) : [];
    const version = name === "About" ? (unpack(await ask("about")) as { version: string }).version : "";
    // Only read other pages while finding a setting. Further keystrokes filter locally.
    const options = new Map<string, string[]>();
    let advancedWords: string[] = [];
    if (index) {
      for (const n of names) {
        const groups = n === name ? sections : unpack(await ask("settings_page", n)) as SettingsSection[];
        const titles = groups.flatMap((s) => {
          const rows = shownRows(s);
          if (!rows.length) return [];
          const words = rows.flatMap(({ item }) => {
            if (item.kind === "setting") return [label(item.name)];
            if (item.kind === "link") return item.to === "home-rows" ? [W.homeRowsPage] : item.to === "devices" ? [W.yourDevices, W.syncServer, W.syncPair, W.syncKeepCopy] : eqWords;
            if (item.kind === "stored") return [W.storedHere];
            return item.kind === "action" ? [W.clearLyrics] : [];
          });
          if (s.id === "AdvancedOutput") {
            advancedWords = [W.advanced, ...words];
            return advancedWords;
          }
          return [W.sections[s.id] ?? "", ...words];
        });
        if (n === "Look") titles.push(W.settingNames.language, W.settingNames.theme, W.season, W.seasonFollow);
        options.set(n, titles);
      }
    }
    return { names, sections, profiles, folders, supported, version, options, advancedWords };
  });
  /** The page open: on a wide screen the first while none is asked for, or one there is not. */
  const name = $derived((page.data ? pageAt(route.arg, page.data.names, page.data.supported) : route.arg) || (ui.wide ? "Servers" : ""));
  /** What is open under that page: nothing where the address names another. */
  const under = $derived(name === route.arg ? route.sub : "");
  /** The core's pages but About, which follows Plugins. */
  const pages = $derived((page.data?.names ?? []).filter((n) => n !== "About"));
  const about = $derived(page.data?.names.includes("About") ?? false);
  const tabs = $derived([["Servers", W.profiles], ...pages.map((n) => [n, W.settingsPages[n]?.[0] ?? n]), ["Plugins", W.plugins], ...(about ? [["About", W.settingsPages.About[0]]] : []), ...(page.data?.supported ? [["Support", W.supportTitle]] : [])]);
  /** The page's sections the rows draw: Appearance is the look, drawn whole, then the row opening Home's rows. */
  const drawn = $derived((page.data?.sections ?? []).filter((s) => name !== "Look" || s.id === "Home"));

  async function set(setting: string, value: string, drag?: typeof preview) {
    if (!(await ask("setting", setting, value).catch(() => false))) {
      // An earlier change can finish while the next drag is in progress.
      if (drag && preview === drag) preview = undefined;
      ui.say(W.tryAgain);
      return;
    }
    if (setting === "season" || setting === "theme" || setting === "motion" || setting === "playlistNotes") await refreshTheme();
    if (setting === "language") await refreshLanguage();
    if (setting === "musicFolders") void syncIndex();
    rev++;
    ui.settingsRev++;
  }

  const profiles = $derived(page.data?.profiles);
  /** Under its name: who signs in; a group's, its members. */
  const sub = (p: Profile) => (p.kind === "group" ? W.membersLine(p.members) : p.elsewhere ? W.libraryElsewhere : p.guest ? W.roles.Guest : p.user);
  // A group's member in use is listed in its group: the page names it all the same.
  const inUse = $derived(profiles?.saved.find((p) => p.on));
  /** The profile whose icon is being picked. */
  let picking = $state.raw<Profile | null>(null);
  async function pickIcon(p: Profile, icon: ProfileIcon) {
    await ask("profile_icon", p.id, icon);
    ui.profilesRev++;
  }
  /** Profile `p`'s circle shows the picture in `file`, made square and kept by the core. */
  async function pickPicture(p: Profile, file: File) {
    try {
      await ask("picture_kept", p.id, file);
    } catch (e) {
      return ui.say(W.pictureError(e));
    }
    ui.profilesRev++;
  }
  /** A profile being added. */
  let adding = $state(false);
  const rows = $derived(profiles?.list.filter((r) => !r.group) ?? []);
  const folded = $derived(rows.filter((r) => r.kind === "group").map((r) => r.id));
  const members = (group: string) => profiles?.list.filter((r) => r.group === group) ?? [];
  const detail = (r: ProfileRow) => ui.signedOut.includes(r.id) ? [isolate(sub(r)), W.signedOut].filter(Boolean).join(" · ") : sub(r);
  // Reopening the active library refreshes Settings. Keep the sheet raised across that refresh.
  let managing = $state.raw<{ id: string; reveal: Tween<number> }>();
  const group = $derived(rows.find((r) => r.id === managing?.id));
  const edit = (id: string) => (location.hash = `${href("settings", "Servers")}/${encodeURIComponent(id)}`);

  const placesOf = async (p: Profile) => unpack<ProfilePlace[]>(await ask("profile_places", p.id));
  async function moveOut(p: Profile) {
    const out = (await placesOf(p)).find((to) => !to.group);
    if (out) await place(p, out);
  }

  function profileMenu(e: MouseEvent, p: ProfileRow) {
    ui.drop(e, [
      { label: p.kind === "group" ? W.editGroup : W.editProfile, icon: "edit-pencil", run: () => edit(p.id) },
      ...(p.moves ? [{ label: W.moveToGroup, icon: "folder-plus", run: () => openPlaces(p) }] : []),
      { label: W.remove, icon: "trash", run: () => remove(p) },
    ]);
  }

  /** The profile whose Move to group dialog is open, and the places it offers. */
  let placing = $state.raw<{ profile: Profile; places: ProfilePlace[] } | null>(null);
  async function openPlaces(p: Profile) {
    placing = { profile: p, places: await placesOf(p) };
  }
  /** Profile `p` put at `to`. A move that leaves groups with no member asks first to remove them, as their
   * Remove does. Whether it was put there. */
  async function place(p: Profile, to: Place): Promise<boolean> {
    const at = pack({ group: to.group, before: to.before });
    const emptied = unpack<Profile[]>(await ask("profile_place_empties", p.id, at));
    if (emptied.length && !(await ui.confirm(W.removeProfileTitle(emptied.map(profileName).join(", ")), W.removeGroupLine, W.remove))) return false;
    let left = "";
    if (!(await profilesSaved(() => ui.opening(async () => (left = await ask("profile_place", p.id, at, emptied.map((g) => g.id))))))) return false;
    if (left === "Unmoved") return false;
    if (emptied.some((group) => group.id === route.sub) && left === "Same") history.back();
    if (left === "None") signedOut();
    else remote.opened(left === "Opened" ? "home" : "settings");
    return true;
  }
  /** `change` to the saved profiles, which `ui.opening` runs; one that couldn't be written changed nothing,
   * and says so. Whether it went through. */
  async function profilesSaved(change: () => Promise<boolean>): Promise<boolean> {
    try {
      return await change();
    } catch {
      ui.say(W.profilesUnsaved);
      return false;
    }
  }
  /** Profile `id` dropped on `onto`: into that group, or a new group of the two, named as asked. Whether it went. */
  async function dropped(id: string, onto: string, how: "Into" | "NewGroup"): Promise<boolean> {
    const p = profiles?.saved.find((s) => s.id === id);
    if (!p) return false;
    if (how === "Into") return place(p, { group: onto, before: null });
    const name = await ui.ask(W.newGroup);
    if (!name) return false;
    await ask("profiles_grouped", onto, id, name);
    ui.profilesRev++;
    return true;
  }

  /** A profile held and dragged: its row's id, how far it moved, the rows that take it and how
   * (`profile_drops`), the row it is over, and else how many of the other rows drawn are over it and whether
   * it is under them all, which say where it is let go. Let go, it rests there (`landing`, the list it waits
   * to see changed) and the rows it passed step `aside`, until the list has it so. */
  let held = $state<{ id: string; dy: number; drops: Record<string, "Into" | "NewGroup">; over: string | null; above: number; under: boolean; landing?: string; aside?: Record<string, number> } | null>(null);
  const listed = $derived(rows.map((r) => r.id).join("\n"));
  $effect.pre(() => {
    if (held?.landing !== undefined && held.landing !== listed) held = null;
  });
  /** The held row, let go, rests until `went` is answered and the list read again, or goes back home. */
  async function land(id: string, went: Promise<boolean>) {
    const mine = () => held?.id === id && held.landing !== undefined;
    if (await went.catch(() => false)) await new Promise((over) => setTimeout(over, 4000));
    if (!mine()) return;
    Object.assign(held!, { dy: 0, aside: {}, over: null });
    setTimeout(() => mine() && (held = null), 160);
  }
  /** Moved this far, a press drags its row. */
  const DRAG = 4;
  /** The share of a row's height, at its top and bottom, where a held row is put beside it, not dropped on it. */
  const DROP_EDGE = 0.25;
  const others = $derived(held ? rows.filter((r) => r.id !== held?.id) : []);
  /** A press on a profile's row, away from its circle, chevron and menu, which drags it once it moves. */
  function press(e: PointerEvent, id: string) {
    if (e.button !== 0 || held || !profiles?.picks || (e.target as Element).closest(".mark, .glyph")) return;
    const y0 = e.clientY;
    const list = document.getElementById("profiles");
    const box = (rid: string) => list?.querySelector<HTMLElement>(`[data-profile="${CSS.escape(rid)}"]`)?.getBoundingClientRect();
    const start = box(id);
    let started = false;
    const move = (m: PointerEvent) => {
      if (!started && Math.abs(m.clientY - y0) <= DRAG) return;
      if (!started) {
        started = true;
        held = { id, dy: 0, drops: {}, over: null, above: 0, under: false };
        void ask("profile_drops", id).then((d) => held?.id === id && (held.drops = unpack(d)));
      }
      aim(m);
    };
    /** What the drag is over at `m`: a row that takes it, its middle half under the held row's middle, else
     * its place between the rows. */
    const aim = (m: PointerEvent) => {
      const h = held!;
      h.dy = m.clientY - y0;
      if (!start) return;
      const middle = start.top + start.height / 2 + h.dy;
      const shown = others.flatMap((r) => {
        const b = box(r.id);
        return b ? [{ id: r.id, b }] : [];
      });
      const edge = (b: DOMRect) => b.height * DROP_EDGE;
      h.over = shown.find(({ id, b }) => h.drops[id] && middle > b.top + edge(b) && middle < b.bottom - edge(b))?.id ?? null;
      h.above = shown.filter(({ b }) => b.top + b.height / 2 < middle).length;
      const end = shown.at(-1)?.b;
      h.under = !!end && h.above === shown.length && middle > end.bottom + start.height / 2;
    };
    // A drag the browser cancels drops nothing.
    const up = (e: PointerEvent) => {
      removeEventListener("pointermove", move);
      removeEventListener("pointerup", up);
      removeEventListener("pointercancel", up);
      const h = held;
      if (h && e.type === "pointerup") aim(e);
      if (!started || !h || e.type === "pointercancel") return void (held = null);
      // The click that ends a drag opens nothing.
      const swallow = (c: MouseEvent) => c.stopPropagation();
      addEventListener("click", swallow, { capture: true, once: true });
      setTimeout(() => removeEventListener("click", swallow, { capture: true }));
      const { over, above, under } = h;
      if (over) {
        h.landing = listed;
        return void land(id, dropped(id, over, h.drops[over]));
      }
      // Its slot, and the rows between it and its old place a row aside, as the list will have them.
      const from = rows.findIndex((r) => r.id === id);
      const tall = start?.height ?? 0;
      const passed = others.slice(Math.min(from, above), Math.max(from, above));
      h.dy = passed.reduce((sum, r) => sum + (box(r.id)?.height ?? 0), 0) * (above > from ? 1 : -1);
      h.aside = Object.fromEntries(passed.map((r) => [r.id, above > from ? -tall : tall]));
      h.landing = listed;
      const p = profiles?.saved.find((s) => s.id === id);
      const went = async () => {
        const to = unpack<Place | null>(await ask("profile_slot", id, $state.snapshot(folded), above, under));
        return !!p && !!to && place(p, to);
      };
      void land(id, went());
    };
    addEventListener("pointermove", move);
    addEventListener("pointerup", up);
    addEventListener("pointercancel", up);
  }

  async function remove(p: Profile) {
    // A profile that syncs goes from every paired device.
    const everywhere = !!sync.view?.paired && sync.view.synced.includes(p.id);
    const line = p.kind === "group" ? W.removeGroupLine : W.removeProfileLine;
    if (!(await ui.confirm(W.removeProfileTitle(profileName(p)), everywhere ? [line, W.removeProfileEverywhere].join(" ") : line, W.remove))) return;
    // None left: the next start signs in. A profile opened by the removal (the next one, or the group
    // open without the member removed) is another library.
    let left = "";
    if (!(await profilesSaved(() => ui.opening(async () => (left = await ask("profile_remove", p.id)))))) return;
    if (left === "None") return signedOut();
    if (left === "Opened") remote.opened();
    else ui.profilesRev++;
  }
  async function signOut() {
    await ask("logout");
    signedOut();
  }
  function signedOut() {
    location.hash = "";
    location.reload();
  }

  /** A chore that frees space: done, the page reads itself again. */
  async function clearLyrics() {
    await ask("clear_lyrics");
    ui.say(W.clearedLyrics);
    rev++;
  }

  const shownRows = (s: SettingsSection) => s.rows.filter((r) => r.shown);
  const revealAdvanced = (group: HTMLElement) => group.scrollIntoView({ block: "nearest" });
  const label = (setting: string) => setting === "season" ? W.season : W.settingNames[setting] ?? setting;
  // The familiar abbreviation and the full name work even when the editor has a localized title.
  const term = $derived(/^(eq|equalizer)$/i.test(query.trim()) ? W.equalizer : query.trim());
  const results = found(() => tabs, ([key, title]) => [title, W.settingsPages[key]?.[1] ?? "", ...(page.data?.options.get(key) ?? [])], () => term);
</script>

{#snippet matches()}
  <div class="group root">
    {#each results.rows as [key, title] (key)}
      {@const detail = page.data?.options.get(key)?.find((word) => word.toLocaleLowerCase().includes(term.toLocaleLowerCase())) ?? W.settingsPages[key]?.[1]}
      {@const editor = key === "Sound" && detail && eqWords.includes(detail)}
      <a class="group-row" data-result={key} href={editor ? href("equalizer") : key === "Support" && !ui.wide ? href("support") : href("settings", key)}
        onclick={() => {
          advanced = key === "Sound" && !!detail && !!page.data?.advancedWords.includes(detail);
          query = "";
        }}>
        <Icon name={glyphs[key] ?? "settings"} /><span class="words">
          {editor ? W.equalizer : title}
          {#if detail}<span class="sub">{editor && detail === W.equalizer ? title : detail}</span>{/if}
        </span><Icon name="nav-arrow-right" />
      </a>
    {:else}
      <p class="empty">{W.nothingHas(query.trim())}</p>
    {/each}
  </div>
{/snippet}

  {#if picking && profiles}{@const p = picking}<ProfileIconPicker profile={p} icons={profiles.icons} pick={(icon) => void pickIcon(p, icon)} picked={(file) => void pickPicture(p, file)} close={() => (picking = null)} />{/if}
  {#if placing}{@const pl = placing}<ProfilePlaces profile={pl.profile} places={pl.places} pick={(to) => void place(pl.profile, to)} close={() => (placing = null)} />{/if}

{#if name === "Plugins" && (under || !ui.wide)}
  <Plugins />
{:else if name === "Servers" && under}
  {@const editing = profiles?.list.find((p) => p.id === under)}
  {#key under}
    <ProfileEdit id={under} pick={(p) => (picking = p)} move={editing?.moves ? () => void openPlaces(editing) : undefined} />
  {/key}
{:else if name === "About" && under}
  <Licences />
{:else if ui.wide}
  <!-- One block centered in the page, in the top bar's column: the title, the categories as a rail at its
       left on a wide window (the settings' column ending at its right) and as chips under the title
       otherwise. The rail's first row stands level with the column's first header. -->
  <Page title={W.settings} narrow bind:find={query} findLabel={W.search} ready={!!page.data} error={page.error} again={page.again}>
    <div class="framed">
      {#if searching}
        <div class="column">{@render matches()}</div>
      {:else}
      {#snippet categories(horizontal = false)}
        {#each tabs as [n, label] (n)}
          <a class="tab" class:chip={horizontal} class:on={n === name} aria-current={n === name ? "page" : undefined} href={href("settings", n)} data-page={n}>{label}</a>
        {/each}
      {/snippet}
      <!-- Whichever shows is the chips [ and ] step (shortcuts.svelte.ts). -->
      <div class="category-strip"><nav class="tabs" aria-label={W.settings} data-key-chips use:underline={name}>{@render categories(true)}</nav></div>
      <nav class="rail" aria-label={W.settings} data-key-chips>{@render categories()}</nav>
      <div class="column">
        {#if name === "Servers"}{@render serversPage()}{:else if name === "Plugins"}<Plugins tabbed />{:else if name === "Support"}<Support tabbed />{:else}{@render settingsPage()}{/if}
      </div>
      {/if}
    </div>
  </Page>
{:else if !name}
  <Page title={W.settings} narrow bind:find={query} findLabel={W.search} ready={!!page.data} error={page.error} again={page.again}>
    {#if searching}{@render matches()}{:else}
    <div class="group root">
      <a class="group-row" href={href("settings", "Servers")}><Icon name="server" /><span class="words"><span>{W.profiles}</span>{#if inUse}<span class="sub">{profileName(inUse)}</span>{/if}</span><Icon name="nav-arrow-right" /></a>
      {#each pages as n (n)}{@render rootRow(n)}{/each}
      <a class="group-row" href={href("settings", "Plugins")}><Icon name="view-grid" /><span class="words">{W.plugins}</span><Icon name="nav-arrow-right" /></a>
      {#if about}{@render rootRow("About")}{/if}
      {#if page.data?.supported}<a class="group-row" href={href("support")}><Icon name="seal" /><span class="words">{W.supportTitle}</span><Icon name="nav-arrow-right" /></a>{/if}
    </div>
    {/if}
  </Page>
{:else if name === "Support"}
  <Support />
{:else if name === "Servers"}
  <Page title={W.profiles} back narrow ready={!!page.data} error={page.error} again={page.again}>{@render serversPage()}</Page>
{:else}
  <Page title={W.settingsPages[name]?.[0] ?? name} back narrow ready={!!page.data} error={page.error} again={page.again}>{@render settingsPage()}</Page>
{/if}

{#snippet rootRow(n: string)}
  <a class="group-row" href={href("settings", n)} data-page={n}><Icon name={glyphs[n] ?? "settings"} /><span class="words"><span>{W.settingsPages[n]?.[0] ?? n}</span><span class="sub">{W.settingsPages[n]?.[1] ?? ""}</span></span><Icon name="nav-arrow-right" /></a>
{/snippet}

{#snippet serversPage()}
  {#if managing && group && profiles}
    <ProfileGroup {group} reveal={managing.reveal} groupCount={folded.length} members={members(group.id)} editable={profiles.picks} close={() => (managing = undefined)}
      {edit} {place} {moveOut} {remove} move={openPlaces} pick={(p) => (picking = p)} />
  {/if}
  <div class="group-label">{W.profiles}</div>
  <div class="group" id="profiles" role="list" class:lifted={held} class:landing={held?.landing !== undefined}>
    {#each rows as p (p.id)}
      <div
        class="group-row profile"
        role="listitem"
        class:held={held?.id === p.id}
        class:over={held?.over === p.id}
        class:gap-above={held && held.landing === undefined && !held.over && others[held.above]?.id === p.id}
        class:gap-below={held && held.landing === undefined && !held.over && held.above === others.length && others.at(-1)?.id === p.id}
        style:translate={held?.id === p.id ? `0 ${held.dy}px` : held?.aside?.[p.id] ? `0 ${held.aside[p.id]}px` : null}
        data-profile={p.id}
        onpointerdown={(e) => press(e, p.id)}
      >
        {#if profiles?.picks}
          <button class="mark" aria-label={W.profileIcon} data-hint onclick={() => (picking = p)}><ProfileMark icon={p.icon} letter={p.letter} kind={p.kind} picture={p.picture} /></button>
        {:else}
          <ProfileMark icon={p.icon} letter={p.letter} kind={p.kind} picture={p.picture} />
        {/if}
        <button class="opens" disabled={!profiles?.picks && p.kind !== "group"} aria-haspopup={p.kind === "group" ? "dialog" : undefined}
          onclick={() => p.kind === "group" ? (managing = { id: p.id, reveal: new Tween(0) }) : edit(p.id)}>
          <span class="words"><span>{profileName(p)}</span>{#if p.unavailable}<span class="sub">{W.profileUnavailable}</span>{:else if detail(p)}<span class="sub clip">{detail(p)}</span>{/if}</span>
          {#if p.kind === "group"}
            <span class="stack" aria-hidden="true">
              {#each members(p.id).slice(0, 3) as member (member.id)}
                <span><ProfileMark icon={member.icon} letter={member.letter} kind={member.kind} picture={member.picture} side={24} /></span>
              {/each}
            </span>
            <Icon name="nav-arrow-right" />
          {/if}
        </button>
        {#if profiles?.picks}
          <button class="glyph" aria-label="{W.more} · {isolate(profileName(p))}" data-hint={W.more} aria-haspopup="menu" onclick={(e) => profileMenu(e, p)}><Icon name="more-horiz" /></button>
        {/if}
      </div>
    {/each}
    {#if profiles?.picks}<button class="group-row" id="add-profile-row" onclick={() => (adding = true)}><Icon name="plus" /><span class="words">{W.addProfile}</span></button>{/if}
    <button class="group-row" onclick={() => void signOut()}><Icon name="log-out" /><span class="words">{W.signOut}</span></button>
  </div>
  {#if page.data?.folders.length}
    <div class="group-label">{W.thisProfile}</div>
    <div class="group" id="music-folders">
      {#each page.data.folders as f (f.id)}
        <label class="group-row" data-folder={f.id}>
          <span class="words">{f.name}</span>
          <input
            type="checkbox"
            class="switch"
            aria-label={f.name}
            checked={f.on}
            onchange={(e) => {
              e.currentTarget.checked = f.on;
              void set("musicFolders", f.tapped);
            }}
          />
        </label>
      {/each}
    </div>
  {/if}
  {#each sync.view?.offers ?? [] as o (o.a + o.b)}
    {@const a = profiles?.saved.find((p) => p.id === o.a)}
    {@const b = profiles?.saved.find((p) => p.id === o.b)}
    {#if a && b}
      <div class="group-label">{W.syncMergeTitle}</div>
      <div class="group merge-offer">
        {#each [a, b] as p (p.id)}<div class="group-row profile"><ProfileMark icon={p.icon} letter={p.letter} kind={p.kind} picture={p.picture} /><span class="words"><span>{profileName(p)}</span><span class="sub">{p.user}</span></span></div>{/each}
        <div class="merge-buttons">
          <button class="text-action" onclick={() => void sync.act("sync_keep_apart", o.a, o.b)}>{W.syncKeepBoth}</button>
          <button class="text-action" id="merge" onclick={() => void sync.act("sync_merge", o.a, o.b).then(() => remote.opened())}>{W.syncMerge}</button>
        </div>
      </div>
    {/if}
  {/each}
  {#if adding}<AddProfile close={() => (adding = false)} added={() => ((adding = false), remote.opened())} grouped={() => ((adding = false), ui.profilesRev++)} />{/if}
{/snippet}

{#snippet settingsPage()}
  {#if name === "Look"}<Look />{/if}
  {#if name === "About" && page.data}<About version={page.data.version} />{/if}
  {#each drawn as sec (sec.id)}
    {@const rest = shownRows(sec)}
    {@const expandable = sec.id === "AdvancedOutput"}
    {#if rest.length}
      {#if !expandable && !(rest.length === 1 && (sec.id === "Equalizer" || sec.id === name))}
        <div class="group-label">{W.sections[sec.id] ?? sec.id}</div>
      {/if}
      <div class="group" class:advanced={expandable} {@attach expandable && advanced ? revealAdvanced : undefined}>
        {#if expandable}
          <button class="group-row" aria-expanded={advanced} onclick={() => (advanced = !advanced)}>
            <span class="words">{W.advanced}</span><Icon name={advanced ? "nav-arrow-up" : "nav-arrow-down"} />
          </button>
        {/if}
        {#if !expandable || advanced}
          {#each rest as r, i (i)}{@render row(r)}{/each}
        {/if}
      </div>
    {/if}
  {/each}
{/snippet}

{#snippet row(r: SettingRow)}
  {#if r.item.kind === "note"}
    <p class="note">{W.notes[r.item.note] ?? ""}</p>
  {:else if r.item.kind === "stored"}
    <!-- What is kept, by part: one bar in the parts' colors, then a line each, as the desktop's. -->
    {@const it = r.item}
    <div class="group-row stored" data-row="stored">
      <span class="words"><span>{W.storedHere}</span><span class="sub">{it.total}</span></span>
      <span class="bar">{#each it.parts as p, i (p.part)}<i style:width="{p.share * 100}%" style:background={worn.usage[i] ?? "var(--ink2)"}></i>{/each}</span>
      <span class="parts">{#each it.parts as p, i (p.part)}<span class="part"><i style:background={worn.usage[i] ?? "var(--ink2)"}></i>{W.storedParts[p.part] ?? p.part} · {p.size}</span>{/each}</span>
    </div>
  {:else if r.item.kind === "unsent"}
    <div class="group-row" data-row="unsent"><span class="words"><span>{W.unsent}</span><span class="sub">{W.unsentLine(r.item.waiting, r.item.dropped)}</span></span></div>
  {:else if r.item.kind === "action"}
    <div class="group-row" class:off={!r.enabled} data-action={r.item.action}>
      <span class="words"><span>{W.clearLyrics}</span><span class="sub">{W.clearLyricsLine(r.item.size)}</span></span>
      <button class="pill quiet small" disabled={!r.enabled} onclick={() => void clearLyrics()}>{W.clear}</button>
    </div>
  {:else if r.item.kind === "link"}
    {@const devices = r.item.to === "devices"}
    <a class="group-row" href={href(r.item.to)} data-link={r.item.to}>
      <span class="words">{r.item.to === "home-rows" ? W.homeRowsPage : devices ? W.yourDevices : W.equalizer}</span>
      {#if devices && sync.view}<span class="value">{W.yourDevicesCount(sync.view.paired, sync.view.devices.length)}</span>
      {:else if r.item.eqStatus}<span class="value">{W.eqStatus[r.item.eqStatus]}</span>{/if}
      <Icon name="nav-arrow-right" />
    </a>
  {:else if r.item.kind === "setting"}
    {@const it = r.item}
    {#if it.type === "Switch"}
      <label class="group-row" class:under={r.depth > 0} class:off={!r.enabled} data-setting={it.name}>
        {#if W.settingLines[it.name]}<span class="words"><span>{label(it.name)}</span><span class="sub">{W.settingLines[it.name]}</span></span>
        {:else}<span class="words">{label(it.name)}</span>{/if}
        <input type="checkbox" class="switch" aria-label={label(it.name)} checked={it.value} disabled={!r.enabled} onchange={(e) => void set(it.name, e.currentTarget.checked ? "true" : "false")} />
      </label>
    {:else if it.type === "Choice" && it.chips}
      <div class="group-row chips-row" class:under={r.depth > 0} class:off={!r.enabled} data-setting={it.name}>
        <span class="words">{label(it.name)}</span>
        <div class="choices" role="radiogroup" aria-label={label(it.name)} use:choices={it.options.map((o) => W.choice(it.name, o))} use:underline={it.value}>
          {#each it.options as o (o)}
            <button class="chip" class:on={o === it.value} role="radio" aria-checked={o === it.value} disabled={!r.enabled} onclick={() => o !== it.value && void set(it.name, o)}><span>{W.choice(it.name, o)}</span></button>
          {/each}
        </div>
      </div>
    {:else if it.type === "Choice"}
      <button
        class="group-row"
        class:under={r.depth > 0}
        class:off={!r.enabled}
        data-setting={it.name}
        disabled={!r.enabled}
        onclick={(e) => ui.drop(e, it.options.map((o) => ({ label: W.choice(it.name, o), chosen: o === it.value || Number(o) === Number(it.value), run: () => set(it.name, o) })))}
        ><span class="words">{label(it.name)}</span><span class="value">{W.choice(it.name, it.value)}</span><Icon name="nav-arrow-right" /></button
      >
    {:else if it.type === "Level"}
      {@const value = preview?.row === r ? preview.value : it.value}
      {@const shown = W.level(it.name, value)}
      <div class="group-row level" class:under={r.depth > 0} class:off={!r.enabled} data-setting={it.name}>
        <span class="words">{label(it.name)}</span>
        <span class="value">{shown}</span>
        <input
          class="range"
          type="range"
          min={it.min}
          max={it.max}
          step={(it.max - it.min) / 24}
          {value}
          style:--v="{((value - it.min) / (it.max - it.min || 1)) * 100}%"
          aria-label={label(it.name)}
          aria-valuetext={shown}
          disabled={!r.enabled}
          oninput={(e) => (preview = { row: r, value: e.currentTarget.valueAsNumber })}
          onchange={(e) => void set(it.name, e.currentTarget.value, preview)}
        />
      </div>
    {/if}
  {/if}
{/snippet}

<style>
  /* The title's words where a category's start, inside its pill, and Find as far in at the other end. */
  :global(.page:has(> .framed) > .page-head) {
    padding-inline: 14px;
    margin-bottom: -2px;
  }
  :global(.page:has(> .framed) .find) {
    width: 320px;
  }
  /* The column and both rows follow the sidebar. A folded row takes no space or clicks. */
  :global(.page:has(> .framed)) {
    width: min(720px, var(--pill-w));
  }
  .tabs {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-bottom: 12px;
  }
  .rail {
    display: none;
  }
  @media (min-width: 1280px) {
    :global(.page:has(> .framed)) {
      width: 1040px;
      transition: width var(--slide);
    }
    .framed {
      display: grid;
      grid-template-rows: 0fr auto;
      transition: grid-template-rows var(--slide);
    }
    .category-strip {
      overflow: hidden;
      visibility: hidden;
      opacity: 0;
    }
    .tabs, .column {
      width: 720px;
      margin-left: auto;
    }
    .column, .rail {
      grid-area: 2 / 1;
    }
    .rail {
      display: flex;
      flex-direction: column;
      position: sticky;
      top: var(--top-h);
      align-self: start;
      width: 280px;
      gap: 2px;
      margin-top: 12px;
    }
    .rail .tab {
      height: 36px;
      border-radius: 18px;
    }
    .rail, .category-strip {
      transition: opacity 120ms, visibility 120ms;
    }
  }
  /* A 352 px sidebar leaves room for the rail again at 1632 px. */
  @media (1280px <= width < 1632px) {
    :global(.docked .page:has(> .framed)) {
      width: 720px;
    }
    :global(.docked) .framed {
      grid-template-rows: 1fr auto;
    }
    :global(.docked) .category-strip {
      visibility: visible;
      opacity: 1;
    }
    :global(.docked) .rail {
      visibility: hidden;
      opacity: 0;
    }
  }
  .tab {
    display: flex;
    align-items: center;
    height: 34px;
    padding: 0 14px;
    border-radius: 17px;
    border: 1px solid transparent;
    color: var(--ink2);
    font-size: 14px;
    font-weight: 500;
  }
  .tab:hover {
    color: var(--ink);
  }
  .rail .tab.on {
    color: var(--ink);
    background: var(--surface);
    border-color: var(--hair);
  }
  .group {
    margin: 0 -4px;
  }
  .framed .group {
    margin-inline: 0;
  }
  /* A first group without a label starts where the rail does. */
  @media (min-width: 1280px) {
    .framed .column > .group:first-child {
      margin-top: 12px;
    }
  }
  .root {
    margin-top: 10px;
  }
  [data-setting] .words, .root .words > span {
    text-wrap: balance;
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .under {
    padding-left: 34px;
  }
  .group.advanced {
    margin-top: var(--gap-tight);
    scroll-margin-bottom: calc(var(--bar-h) + var(--gap-section) + env(safe-area-inset-bottom));
  }
  /* Keep the actions at the same edge even when a group has a long name. */
  .profile {
    padding-top: 10px;
    padding-bottom: 10px;
    padding-right: 4px;
  }
  .profile::after {
    left: 68px;
  }
  .profile:has(.opens:hover:enabled) {
    background: var(--hover);
  }
  .profile:has(.opens:active:enabled) {
    background: var(--press);
  }
  .stack {
    display: flex;
    margin-inline-start: 12px;
  }
  .stack > span {
    display: grid;
    margin-inline-start: -8px;
    border: 2px solid var(--surface);
    border-radius: 50%;
  }
  .opens :global(.icon) {
    color: var(--ink2);
    width: 20px;
    height: 20px;
    flex: none;
  }
  .opens {
    align-items: center;
    gap: 4px;
    flex: 1;
    min-width: 0;
    display: flex;
    text-align: left;
  }
  /* A guest can see these profiles but cannot edit them. */
  .opens:disabled {
    opacity: 1;
  }
  .opens::before {
    content: "";
    position: absolute;
    inset: 0;
  }
  .mark,
  .profile .glyph {
    position: relative;
    z-index: 1;
  }
  /* A profile held: a plate of its own over the rows it passes, out of its card's edge too; one that
     takes it, ringed in ink. */
  .lifted {
    overflow: visible;
  }
  /* Let go: it glides into its slot, and the rows it passed make room. */
  .landing .profile {
    transition: translate 160ms ease-out;
  }
  :global(.still) .landing .profile {
    transition: none;
  }
  /* Never under the pointer itself: the row it is dragged over takes the drop. */
  .held {
    pointer-events: none;
    z-index: 2;
    background: var(--surface);
    box-shadow: inset 0 0 0 var(--hairline) var(--hair);
    border-radius: var(--r-tile);
  }
  .held::after,
  .over::after {
    display: none;
  }
  .over {
    background: var(--hover);
    box-shadow: inset 0 0 0 2px var(--ink);
    border-radius: var(--r-tile);
  }
  .profile {
    touch-action: pan-x;
  }
  /* Where a held profile would be let go between the rows: a line of ink. */
  .gap-above {
    box-shadow: inset 0 2px 0 var(--ink);
  }
  .gap-below {
    box-shadow: inset 0 -2px 0 var(--ink);
  }
  .mark {
    display: grid;
    border-radius: 50%;
  }
  .off {
    opacity: 0.38;
  }
  .merge-buttons {
    display: flex;
    justify-content: flex-end;
    gap: 4px;
    padding: 4px 8px;
  }
  .note {
    margin: 0;
    padding: 0 14px 12px;
    font-size: 13px;
    color: var(--ink2);
  }
  .level {
    flex-wrap: wrap;
    row-gap: 0;
    padding-block: 8px 4px;
  }
  @media (min-width: 720px) {
    .level {
      padding-right: 16px;
    }
  }
  .stored {
    flex-wrap: wrap;
    row-gap: 8px;
  }
  .stored .words {
    flex-basis: 100%;
  }
  .bar {
    display: flex;
    gap: 2px;
    width: 100%;
    height: 10px;
    border-radius: 5px;
    overflow: hidden;
    background: var(--line);
  }
  .bar i {
    min-width: 0;
  }
  .parts {
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-size: 12px;
    color: var(--ink2);
  }
  .part {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .part i {
    width: 8px;
    height: 8px;
    border-radius: 50%;
  }
  .level .range {
    width: 100%;
    padding: 0;
  }
</style>
