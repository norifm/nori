<script lang="ts">
  // Settings. On a wide screen as the desktop's: the servers first, the pages the core lays out for a
  // browser (`settings_pages`), then the plugins, as tabs under the title, the one open below them. On a phone as
  // Android's: the root lists them, each with its glyph and what it holds, and a page (`#/settings/<page>`)
  // opens on its own. A page has its sections as small-caps labels over grouped cards, each row drawn by
  // its kind and worded here. A row says only what is not obvious from its name. Appearance is the look
  // the top bar's menu has too. Servers lists the saved profiles as Android does: the one in use checked,
  // another opened with a click, each with its icon picked from its circle and a menu to rename it, edit it
  // (its page, `#/settings/Servers/<id>`, with its scrobbling), move it to a group or remove it; then adding
  // one. A group's members are listed in its dialog. A profile dragged onto a group goes into it, onto
  // another profile makes a group of the two; a member dragged out of its dialog's list is on its own. Plugins come
  // before About, the last, as Android lists them; About draws itself, with its licenses page under it.
  import { ask } from "../rpc";
  import { reading } from "../state/library.svelte";
  import { folder } from "../state/folder.svelte";
  import { refreshLanguage } from "../state/i18n.svelte";
  import { remote } from "../state/remote.svelte";
  import { route, href, startOver } from "../state/route.svelte";
  import { refreshTheme, worn } from "../state/theme.svelte";
  import { ui } from "../state/ui.svelte";
  import type { GroupMembers, Member, MusicFolderSwitch, Profile, ProfileIcon, ProfilePlace, Profiles, SettingRow, SettingsSection } from "../state/types";
  import { W } from "../words";
  import About from "../ui/About.svelte";
  import AddProfile from "../ui/AddProfile.svelte";
  import Icon from "../ui/Icon.svelte";
  import { choices } from "../ui/choices";
  import Licences from "../ui/Licences.svelte";
  import Look from "../ui/Look.svelte";
  import Page from "../ui/Page.svelte";
  import Plugins from "../ui/Plugins.svelte";
  import ProfileEdit from "../ui/ProfileEdit.svelte";
  import ProfileIconPicker from "../ui/ProfileIconPicker.svelte";
  import ProfileMark from "../ui/ProfileMark.svelte";
  import ProfilePlaces from "../ui/ProfilePlaces.svelte";
  import SourcePickerDialog from "../ui/SourcePickerDialog.svelte";

  const glyphs: Record<string, string> = { Playing: "play", Sound: "control-slider", Look: "palette", Lyrics: "quote-message", Library: "album-list", Data: "cloud-download", Servers: "server", Plugins: "view-grid", About: "info-circle" };
  let rev = $state(0);
  const page = reading("settings", () => "settings", async () => {
    void rev;
    void ui.profilesRev;
    const names = JSON.parse(await ask<string>("settings_pages")) as string[];
    const name = route.arg;
    const sections = names.includes(name) ? (JSON.parse(await ask<string>("settings_page", name)) as SettingsSection[]) : [];
    const profiles = JSON.parse(await ask<string>("profiles")) as Profiles;
    const folders = name === "Servers" || (!name && ui.wide) ? (JSON.parse(await ask<string>("music_folders").catch(() => "[]")) as MusicFolderSwitch[]) : [];
    // A build with a support service offers its page last.
    const supported = await ask<boolean>("support_offered");
    const version = name === "About" ? (JSON.parse(await ask<string>("about")) as { version: string }).version : "";
    return { names, sections, profiles, folders, supported, version };
  });
  /** The page open: on a wide screen the first while none is asked for. */
  const name = $derived(route.arg || (ui.wide ? "Servers" : ""));
  /** The core's pages but About, which follows Plugins. */
  const pages = $derived((page.data?.names ?? []).filter((n) => n !== "About"));
  const about = $derived(page.data?.names.includes("About") ?? false);
  const tabs = $derived([["Servers", W.servers], ...pages.map((n) => [n, W.settingsPages[n]?.[0] ?? n]), ["Plugins", W.plugins], ...(about ? [["About", W.settingsPages.About[0]]] : [])]);
  /** The page's sections the rows draw: Appearance is the look, drawn whole, then the row opening Home's rows. */
  const drawn = $derived((page.data?.sections ?? []).filter((s) => name !== "Look" || s.id === "Home"));

  async function set(setting: string, value: string) {
    await ask("setting", setting, value);
    if (setting === "season" || setting === "theme" || setting === "motion") await refreshTheme();
    if (setting === "language") await refreshLanguage();
    rev++;
  }

  const profiles = $derived(page.data?.profiles);
  const named = (p: Profile) => p.label || (p.kind === "local" ? W.local : W.subsonic);
  /** Under its name: who signs in; a group's, its members. */
  const sub = (p: Profile) => (p.kind === "group" ? W.membersLine(p.members) : p.user);
  // A group's member in use is listed in its group: the page names it all the same.
  const inUse = $derived(profiles?.saved.find((p) => p.on));
  /** The profile whose icon is being picked. */
  let picking = $state.raw<Profile | null>(null);
  async function pickIcon(p: Profile, icon: ProfileIcon) {
    await ask("profile_icon", p.id, icon);
    looksChanged();
  }
  /** Profile `p`'s circle shows the picture in `file`, made square and kept by the core. */
  async function pickPicture(p: Profile, file: File) {
    try {
      await ask("picture_kept", p.id, file);
    } catch (e) {
      return ui.say(W.pictureError(e));
    }
    looksChanged();
  }
  /** A profile's circle changed: the list and the group open show it. */
  function looksChanged() {
    ui.profilesRev++;
    if (group && !group.adding) void openGroup(group.id);
  }
  /** A profile being added. */
  let adding = $state(false);
  /** A group whose members' dialog is open, and whether its picker of profiles to add is (`adding`). */
  let group = $state<{ id: string; adding: boolean; data: GroupMembers } | null>(null);
  /** The group a profile being signed in to joins. */
  let signingInFor = $state<string | null>(null);
  let membersDialog = $state<HTMLDialogElement>();
  $effect(() => {
    if (group && !group.adding) membersDialog?.showModal();
  });

  const memberDetail = (m: Member) => m.under ?? (m.noUser ? W.noUser(m.kind) : "");

  /** Opens group `id`'s members (`adding`: its picker of profiles to add). */
  async function openGroup(id: string, adding = false) {
    const data = JSON.parse(await ask<string>("group_members", id)) as GroupMembers;
    group = { id, adding, data };
  }

  /** A change to group `id`'s members (`call`, the worker's): the group reads again, open where it was. */
  async function memberChange(id: string, call: string, ...args: unknown[]) {
    // The group in use opens again with its members as they are now; one that does not shows why.
    if (!(await ui.opening(() => ask(call, id, ...args)))) return;
    reopened();
    await openGroup(id);
  }

  /** A new group, named as asked, its members' dialog open to add them. */
  async function newGroup() {
    const name = await ui.ask(W.newGroup);
    if (!name) return;
    const id = await ask<string>("group_new", name);
    ui.profilesRev++;
    await openGroup(id, true);
  }

  /** The profile whose Move to group dialog is open, and the places it offers. */
  let placing = $state.raw<{ profile: Profile; places: ProfilePlace[] } | null>(null);
  async function openPlaces(p: Profile) {
    placing = { profile: p, places: JSON.parse(await ask<string>("profile_places", p.id)) as ProfilePlace[] };
  }
  /** Profile `p` moved into `to`, or out of every group (null). A move that leaves groups with no member
   * asks first to remove them, as their Remove does, and asks again when they changed meanwhile. */
  async function place(p: Profile, to: string | null) {
    const emptied = JSON.parse(await ask<string>("profile_place_empties", p.id, to)) as Profile[];
    if (emptied.length && !(await ui.confirm(W.removeProfileTitle(emptied.map(named).join(", ")), W.removeProfileLine, W.remove))) return;
    const agreed = emptied.map((g) => g.id);
    let left = "";
    if (!(await profilesSaved(() => ui.opening(async () => (left = await ask<string>("profile_place", p.id, to, agreed)))))) return;
    if (left === "Unmoved") return;
    if (left === "Changed") return place(p, to);
    if (left === "None") return signedOut();
    if (left === "Opened") opened();
    else reopened();
    if (group && !group.adding) {
      if (agreed.includes(group.id)) group = null;
      else await openGroup(group.id);
    }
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
  /** Profile `id` dropped on `onto`: into that group, or a new group of the two, named as asked. */
  async function dropped(id: string, onto: string, how: "Into" | "NewGroup") {
    const p = profiles?.saved.find((s) => s.id === id);
    if (!p) return;
    if (how === "Into") return place(p, onto);
    const name = await ui.ask(W.newGroup);
    if (!name) return;
    await ask("profiles_grouped", onto, id, name);
    ui.profilesRev++;
  }

  /** A profile held and dragged: its row's id, where the press started, how far it moved, the rows that
   * take it and how (`profile_drops`; a member's: none, it goes out), and the row it is over ("out": the
   * member's way out of its group). */
  let held = $state<{ id: string; y0: number; dy: number; drops: Record<string, "Into" | "NewGroup">; member: boolean; over: string | null } | null>(null);
  /** Moved this far, a press drags its row. */
  const DRAG = 4;
  /** A press on a profile's row, away from its circle and menu, which drags it once it moves. */
  function press(e: PointerEvent, id: string, member: boolean) {
    if (e.button !== 0 || !profiles?.picks || (e.target as Element).closest(".mark, .glyph")) return;
    const y0 = e.clientY;
    let started = false;
    const move = (m: PointerEvent) => {
      if (!started && Math.abs(m.clientY - y0) <= DRAG) return;
      if (!started) {
        started = true;
        held = { id, y0, dy: 0, drops: {}, member, over: null };
        if (!member) void ask<string>("profile_drops", id).then((d) => held?.id === id && (held.drops = JSON.parse(d)));
      }
      held!.dy = m.clientY - y0;
      held!.over = target(m);
    };
    /** What the drag is over at `m`: "out" for a member's way out, a row that takes it, or null. */
    const target = (m: PointerEvent) => {
      const under = document.elementFromPoint(m.clientX, m.clientY);
      const row = under?.closest<HTMLElement>("[data-profile]")?.dataset.profile;
      return member ? (under?.closest("#member-out") ? "out" : null) : row && held!.drops[row] ? row : null;
    };
    // A drag the browser cancels drops nothing.
    const up = (e: PointerEvent) => {
      removeEventListener("pointermove", move);
      removeEventListener("pointerup", up);
      removeEventListener("pointercancel", up);
      const h = held;
      if (h && e.type === "pointerup") h.over = target(e);
      held = null;
      if (!started || !h || e.type === "pointercancel") return;
      // The click that ends a drag opens nothing.
      const swallow = (c: MouseEvent) => c.stopPropagation();
      addEventListener("click", swallow, { capture: true, once: true });
      setTimeout(() => removeEventListener("click", swallow, { capture: true }));
      const p = profiles?.saved.find((s) => s.id === h.id);
      if (p && h.over === "out") void place(p, null);
      else if (h.over && h.drops[h.over]) void dropped(h.id, h.over, h.drops[h.over]);
    };
    addEventListener("pointermove", move);
    addEventListener("pointerup", up);
    addEventListener("pointercancel", up);
  }

  /** The profile in use as the settings keep it now (a group's members changed): the page stays. */
  function reopened() {
    remote.switched();
    ui.profilesRev++;
    void folder.opened();
  }
  /** The library and the player are another profile's now. */
  function opened() {
    reopened();
    startOver();
  }
  async function open(p: Profile) {
    if (await ui.opening(() => ask("profile_open", p.id))) opened();
  }
  async function remove(p: Profile) {
    if (!(await ui.confirm(W.removeProfileTitle(named(p)), W.removeProfileLine, W.remove))) return;
    // None left: the next start signs in. A profile opened by the removal (the next one, or the group
    // open without the member removed) is another library.
    let left = "";
    if (!(await profilesSaved(() => ui.opening(async () => (left = await ask<string>("profile_remove", p.id)))))) return;
    if (left === "None") return signedOut();
    if (left === "Opened") opened();
    else ui.profilesRev++;
  }
  const menu = (e: MouseEvent, p: Profile & { moves: boolean }) =>
    ui.drop(e, [
      {
        label: W.rename,
        run: async () => {
          const name = await ui.ask(W.rename, named(p));
          if (name === null) return;
          await ask("profile_rename", p.id, name);
          ui.profilesRev++;
        },
      },
      { label: W.edit, run: () => (p.kind === "group" ? void openGroup(p.id) : (location.hash = `${href("settings", "Servers")}/${encodeURIComponent(p.id)}`)) },
      ...(p.moves ? [{ label: W.moveToGroup, run: () => openPlaces(p) }] : []),
      { label: W.remove, run: () => remove(p) },
    ]);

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
  const label = (setting: string) => W.settingNames[setting] ?? setting;
</script>

{#if name === "Plugins" && (route.sub || !ui.wide)}
  <Plugins />
{:else if name === "Servers" && route.sub}
  <ProfileEdit id={route.sub} />
{:else if name === "About" && route.sub}
  <Licences />
{:else if ui.wide}
  <!-- One block centered in the page, in the top bar's column: the title, the categories as a rail at its
       left on a wide window (the settings' column ending at its right) and as chips under the title
       otherwise, over the column in its middle. A category's words and the title share one line, its pill
       drawn round them; the rail's first row stands level with the column's first header. -->
  <Page title={W.settings} narrow ready={!!page.data} error={page.error}>
    <div class="framed">
      <nav class="tabs" aria-label={W.settings}>
        {#each tabs as [n, label] (n)}
          <a class="tab" class:on={n === name} aria-current={n === name ? "page" : undefined} href={href("settings", n)} data-page={n}>{label}</a>
        {/each}
      </nav>
      <div class="column">
        {#if name === "Servers"}{@render serversPage()}{:else if name === "Plugins"}<Plugins tabbed />{:else}{@render settingsPage()}{/if}
      </div>
    </div>
  </Page>
{:else if !name}
  <Page title={W.settings} narrow ready={!!page.data} error={page.error}>
    <div class="group root">
      <a class="group-row" href={href("settings", "Servers")}><Icon name="server" /><span class="words"><span>{W.servers}</span>{#if inUse}<span class="sub">{named(inUse)}</span>{/if}</span><Icon name="nav-arrow-right" /></a>
      {#each pages as n (n)}{@render rootRow(n)}{/each}
      <a class="group-row" href={href("settings", "Plugins")}><Icon name="view-grid" /><span class="words">{W.plugins}</span><Icon name="nav-arrow-right" /></a>
      {#if about}{@render rootRow("About")}{/if}
      {#if page.data?.supported}<a class="group-row" href={href("support")}><Icon name="seal" /><span class="words">{W.supportTitle}</span><Icon name="nav-arrow-right" /></a>{/if}
    </div>
  </Page>
{:else if name === "Servers"}
  <Page title={W.servers} back narrow ready={!!page.data} error={page.error}>{@render serversPage()}</Page>
{:else}
  <Page title={W.settingsPages[name]?.[0] ?? name} back narrow ready={!!page.data} error={page.error}>{@render settingsPage()}</Page>
{/if}

{#snippet rootRow(n: string)}
  <a class="group-row" href={href("settings", n)} data-page={n}><Icon name={glyphs[n] ?? "settings"} /><span class="words"><span>{W.settingsPages[n]?.[0] ?? n}</span><span class="sub">{W.settingsPages[n]?.[1] ?? ""}</span></span><Icon name="nav-arrow-right" /></a>
{/snippet}

{#snippet serversPage()}
  <div class="group-label">{W.profiles}</div>
  <div class="group" id="profiles" role="list" class:lifted={held && !held.member}>
    {#each profiles?.list ?? [] as p (p.id)}
      <div
        class="group-row profile"
        role="listitem"
        class:on={p.on}
        class:held={held?.id === p.id}
        class:over={held?.over === p.id}
        style:translate={held?.id === p.id ? `0 ${held.dy}px` : null}
        data-profile={p.id}
        onpointerdown={(e) => press(e, p.id, false)}
      >
        {#if profiles?.picks}
          <button class="mark" aria-label={W.profileIcon} title={W.profileIcon} onclick={() => (picking = p)}><ProfileMark icon={p.icon} letter={p.letter} kind={p.kind} picture={p.picture} /></button>
        {:else}
          <ProfileMark icon={p.icon} letter={p.letter} kind={p.kind} picture={p.picture} />
        {/if}
        <button class="opens" disabled={p.on} onclick={() => void open(p)}><span class="words"><span>{named(p)}</span>{#if sub(p)}<span class="sub">{sub(p)}</span>{/if}</span></button>
        {#if p.on}<span class="in-use" title={W.inUse} aria-label={W.inUse}><Icon name="check" /></span>{/if}
        {#if profiles?.picks}<button class="glyph" aria-label={W.more} title={W.more} onclick={(e) => menu(e, p)}><Icon name="more-horiz" /></button>{/if}
      </div>
    {/each}
    {#if profiles?.picks}<button class="group-row" id="add-profile-row" onclick={() => (adding = true)}><Icon name="plus" /><span class="words">{W.addProfile}</span></button>{/if}
    {#if profiles?.picks}<button class="group-row" id="new-group-row" onclick={() => void newGroup()}><Icon name="community" /><span class="words">{W.newGroup}</span></button>{/if}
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
  {#if adding}<AddProfile close={() => (adding = false)} added={() => ((adding = false), opened())} />{/if}
  {#if picking && profiles}{@const p = picking}<ProfileIconPicker profile={p} icons={profiles.icons} pick={(icon) => void pickIcon(p, icon)} picked={(file) => void pickPicture(p, file)} close={() => (picking = null)} />{/if}
  {#if placing}{@const pl = placing}<ProfilePlaces profile={pl.profile} places={pl.places} pick={(to) => void place(pl.profile, to)} close={() => (placing = null)} />{/if}
  {#if group?.adding}
    {@const g = group}
    <SourcePickerDialog
      title={W.addMember}
      offered={g.data.offered}
      pick={(oid) => void memberChange(g.id, "member_add", oid)}
      signIn={() => {
        group = null;
        signingInFor = g.id;
      }}
      close={() => void openGroup(g.id)}
    />
  {:else if group}
    {@const g = group}
    <dialog class="menu card" id="group-members" bind:this={membersDialog} onclose={() => group?.adding || (group = null)}>
      <div class="body">
        <h2>{named(g.data.profile)}</h2>
        <div class="group" role="list" class:lifted={held?.member}>
          {#each g.data.members as s, i (s.id)}
            <div
              class="group-row profile member"
              role="listitem"
              class:held={held?.id === s.id}
              style:translate={held?.id === s.id ? `0 ${held.dy}px` : null}
              data-member={s.id}
              onpointerdown={(e) => press(e, s.id, true)}
            >
              <button class="mark" aria-label={W.profileIcon} title={W.profileIcon} onclick={() => (picking = s)}><ProfileMark icon={s.icon} letter={s.letter} kind={s.kind} picture={s.picture} /></button>
              <button class="opens" disabled={s.on} onclick={() => ((group = null), void open(s))}><span class="words"><span>{s.called || named(s)}</span>{#if memberDetail(s)}<span class="sub">{memberDetail(s)}</span>{/if}</span></button>
              {#if s.on}<span class="in-use" title={W.inUse} aria-label={W.inUse}><Icon name="check" /></span>{/if}
              <button
                class="glyph"
                aria-label={W.more}
                title={W.more}
                onclick={(e) =>
                  ui.drop(e, [
                    { label: W.edit, run: () => ((group = null), (location.hash = `${href("settings", "Servers")}/${encodeURIComponent(s.id)}`)) },
                    ...(i > 0 ? [{ label: W.moveUp, run: () => memberChange(g.id, "member_move", s.id, -1) }] : []),
                    ...(i < g.data.members.length - 1 ? [{ label: W.moveDown, run: () => memberChange(g.id, "member_move", s.id, 1) }] : []),
                    { label: W.moveToGroup, run: () => openPlaces(s) },
                    { label: W.removeFromGroup, run: () => place(s, null) },
                  ])}><Icon name="more-horiz" /></button
              >
            </div>
          {/each}
          <button class="group-row" id="add-member-row" onclick={() => (group = { ...g, adding: true })}>
            <Icon name="plus" />
            <span class="words">{W.addMember}</span>
          </button>
        </div>
        <!-- While a member is held, its way out of the group, where Done stands. -->
        {#if held?.member}
          <div class="out" id="member-out" class:over={held.over === "out"}>{W.noGroup}</div>
        {:else}
          <div class="end"><button type="button" class="text-action" onclick={() => (group = null)}>{W.done}</button></div>
        {/if}
      </div>
    </dialog>
  {/if}
  {#if signingInFor}
    {@const target = signingInFor}
    <AddProfile
      forGroup={target}
      close={() => (signingInFor = null)}
      added={() => {
        signingInFor = null;
        reopened();
        void openGroup(target);
      }}
    />
  {/if}
{/snippet}

{#snippet settingsPage()}
  {#if name === "Look"}<Look />{/if}
  {#if name === "About" && page.data}<About version={page.data.version} />{/if}
  {#each drawn as sec (sec.id)}
    {@const rest = shownRows(sec)}
    {#if rest.length}
      <div class="group-label">{W.sections[sec.id] ?? sec.id}</div>
      <div class="group">
        {#each rest as r, i (i)}{@render row(r)}{/each}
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
    <a class="group-row" href={href(r.item.to)} data-link={r.item.to}><span class="words">{r.item.to === "home-rows" ? W.homeRowsPage : W.equalizer}</span><Icon name="nav-arrow-right" /></a>
  {:else if r.item.kind === "setting"}
    {@const it = r.item}
    {#if it.type === "Switch"}
      <label class="group-row" class:under={r.depth > 0} class:off={!r.enabled} data-setting={it.name}>
        <span class="words">{label(it.name)}</span>
        <input type="checkbox" class="switch" aria-label={label(it.name)} checked={it.value === "true"} disabled={!r.enabled} onchange={(e) => void set(it.name, e.currentTarget.checked ? "true" : "false")} />
      </label>
    {:else if it.type === "Choice" && it.chips}
      <div class="group-row chips-row" class:under={r.depth > 0} class:off={!r.enabled} data-setting={it.name}>
        <span class="words">{label(it.name)}</span>
        <div class="choices" role="radiogroup" aria-label={label(it.name)} use:choices={it.options.map((o) => W.choice(it.name, o))}>
          {#each it.options as o (o)}
            <button class="chip" class:on={o === it.value} role="radio" aria-checked={o === it.value} disabled={!r.enabled} onclick={() => o !== it.value && void set(it.name, o)}>{W.choice(it.name, o)}</button>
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
      <div class="group-row level" class:under={r.depth > 0} class:off={!r.enabled} data-setting={it.name}>
        <span class="words">{label(it.name)}</span>
        <span class="value">{W.level(it.name, Number(it.value))}</span>
        <input
          class="range"
          type="range"
          min={it.min}
          max={it.max}
          step={(it.max - it.min) / 24}
          value={it.value}
          style:--v="{((Number(it.value) - it.min) / (it.max - it.min || 1)) * 100}%"
          aria-label={label(it.name)}
          disabled={!r.enabled}
          onchange={(e) => void set(it.name, e.currentTarget.value)}
        />
      </div>
    {/if}
  {/if}
{/snippet}

<style>
  /* The title's words where a category's start, inside its pill. */
  :global(.page:has(> .framed) > .page-head h1) {
    padding-left: 14px;
  }
  /* The pages as chips under the title, as the desktop's; the one open raised on the paper. Without the
     room for a rail, the block is the column, in the top bar's middle. */
  :global(.page:has(> .framed)) {
    width: min(720px, var(--pill-w));
  }
  .tabs {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin: -4px 0 6px;
  }
  .column {
    max-width: 720px;
  }
  @media (min-width: 1280px) {
    :global(.page:has(> .framed)) {
      width: var(--pill-w);
    }
    .framed {
      display: grid;
      grid-template-columns: minmax(0, 1fr) minmax(0, 720px);
      column-gap: 40px;
      align-items: start;
    }
    /* Its first row level with the column's first header, whose words stand 22 px down (`.group-label`). */
    .tabs {
      position: sticky;
      top: var(--top-h);
      flex-direction: column;
      flex-wrap: nowrap;
      gap: 2px;
      margin: 12px 0 0;
    }
    .tab {
      height: 36px;
      border-radius: 18px;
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
  .tab.on {
    color: var(--ink);
    background: var(--surface);
    border-color: var(--hair);
  }
  .root {
    margin: 10px -4px 0;
  }
  /* As chips, the desktop's: 16 px under the title, 12 over what the page shows, its names at 13 px on one
     line wider than the column, centered over it. */
  @media (min-width: 720px) and (max-width: 1279px) {
    .tabs {
      margin: 0 -120px 12px;
    }
    .tab {
      font-size: 13px;
    }
  }
  .group {
    margin: 0 -4px;
  }
  .under {
    padding-left: 34px;
  }
  /* A profile's row: its mark, its words, the check on the one in use and its menu; the hairline from where
     its words start. A click anywhere else on it opens it. */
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
  .opens {
    flex: 1;
    min-width: 0;
    display: flex;
    text-align: left;
  }
  /* The one in use opens nothing, and stays in ink. */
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
  .profile,
  .member {
    touch-action: pan-x;
  }
  /* A held member's way out of its group: a pill where Done stands, ringed in ink once it is over it. */
  .out {
    display: grid;
    place-items: center;
    height: 40px;
    margin-top: 12px;
    border-radius: 20px;
    box-shadow: inset 0 0 0 1px var(--hair);
    color: var(--ink2);
    font-size: 13px;
  }
  .out.over {
    background: var(--raised);
    box-shadow: inset 0 0 0 2px var(--ink);
    color: var(--ink);
  }
  .mark {
    display: grid;
    border-radius: 50%;
  }
  .in-use {
    display: grid;
    color: var(--accent);
  }
  .in-use :global(.icon) {
    width: 20px;
    height: 20px;
  }
  .off {
    opacity: 0.38;
  }
  .note {
    margin: 0;
    padding: 0 14px 12px;
    font-size: 13px;
    color: var(--ink2);
  }
  .level {
    flex-wrap: wrap;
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
  }
</style>
