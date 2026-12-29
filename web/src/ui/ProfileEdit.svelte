<script lang="ts">
  // A saved profile's page, as Android's Edit: its server's address, then its user and password, then where
  // its plays go; Save at its foot signs in with them and keeps them (`profile_edit`: what is in use stays
  // in use, playing on), then back to where it was opened from. Where its plays go
  // (`scrobblers`): its own server first, built in, where it takes them, then its scrobbling accounts, each
  // with its switch and a menu to remove it, then a row adding one. Its icon can also be picked from
  // its row in the list; its circle heads the page, a click picking what it shows. A group's page holds
  // its circle and whether its items show the member each comes from.
  import { ask } from "../rpc";
  import { folder } from "../state/folder.svelte";
  import { reading } from "../state/library.svelte";
  import { remote } from "../state/remote.svelte";
  import { sync } from "../state/sync.svelte";
  import type { Profile, Scrobbling, ScrobblerKindForm } from "../state/types";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import AddScrobbler from "./AddScrobbler.svelte";
  import QuickConnect from "./QuickConnect.svelte";
  import Icon from "./Icon.svelte";
  import Page from "./Page.svelte";
  import ProfileMark from "./ProfileMark.svelte";

  type PlaybackChoice = Pick<Profile, "id" | "label" | "kind"> & { on: boolean; enabled: boolean };

  let { id, pick, move, editMember, moveMember }: {
    id: string;
    move?: () => void;
    pick: (p: Profile) => void;
    editMember: (id: string) => void;
    moveMember: (id: string, group: string | null) => void;
  } = $props();
  void sync.read();
  let rev = $state(0);
  const page = reading("settings", () => id, async () => {
    void rev;
    void ui.profilesRev;
    // Fails for a profile that is not saved.
    const scrobbling = JSON.parse(await ask<string>("scrobblers", id)) as Scrobbling;
    const kinds = JSON.parse(await ask<string>("scrobbler_kinds")) as ScrobblerKindForm[];
    const profile = JSON.parse(await ask<string>("profile", id)) as Profile & { playback?: PlaybackChoice[]; candidates?: Profile[] };
    return { profile, scrobbling, kinds };
  });

  /** The form as it stands; filled from the saved profile once it is read. */
  let form = $state({ name: "", url: "", user: "", password: "" });
  let savedUrl = $state("");
  $effect(() => {
    void ask<string>("profile_form", id).then((j) => {
      form = JSON.parse(j);
      savedUrl = form.url;
    });
  });
  let busy = $state(false);
  let quick = $state(false);
  let failed = $state("");
  const connection = $derived(["subsonic", "jellyfin"].includes(page.data?.profile.kind ?? ""));
  const ready = $derived(!connection || (!!form.url.trim() && !!form.user.trim()));

  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (!ready || busy) return;
    busy = true;
    failed = "";
    try {
      if (!connection) {
        await ask("profile_rename", id, form.name.trim());
        ui.profilesRev++;
        history.back();
        return;
      }
      const url = form.url.trim().replace(/\/$/, "");
      // An address the other paired devices do not have: theirs too, or only this one's.
      let own = false;
      if (await ask<boolean>("sync_asks_address", id, url)) {
        const answer = await ui.either(W.syncAddressTitle, W.syncAddressText, W.syncAddressAll, W.syncAddressHere);
        if (!answer) return void (busy = false);
        own = answer !== "yes";
      }
      await ask("profile_edit", id, form.name.trim(), url, form.user.trim(), form.password, own);
      saved();
    } catch (err) {
      failed = W.signInFailed(err);
    }
    busy = false;
  }

  function saved() {
    ui.signedOut = ui.signedOut.filter((p) => p !== id);
    remote.switched();
    history.back();
  }

  /** Something of the profile changed: the page reads it again. */
  async function change(call: string, ...args: unknown[]) {
    await ask(call, id, ...args);
    rev++;
  }

  async function playbackOnly(member: PlaybackChoice) {
    const on = !member.on;
    if (busy) return;
    busy = true;
    try {
      await ui.opening(async () => {
        if (await ask<boolean>("group_playback_only", id, member.id, on)) {
          remote.switched();
          void folder.opened();
        }
      });
      ui.profilesRev++;
    } catch {
      ui.say(W.profilesUnsaved);
      rev++;
    } finally {
      busy = false;
    }
  }

  const sourceLabel = (p: Pick<Profile, "label" | "kind">) => p.label || W.provider(p.kind);

  function memberMenu(event: MouseEvent, member: PlaybackChoice) {
    const role = { label: member.on ? W.showInLibrary : W.useForPlayback, run: () => playbackOnly(member) };
    ui.drop(event, [
      ...(member.enabled ? [role] : []),
      { label: W.editProfile, run: () => editMember(member.id) },
      { label: W.moveOut, run: () => moveMember(member.id, null) },
    ]);
  }

  async function renameGroup(input: HTMLInputElement) {
    const name = input.value.trim();
    input.value = name || form.name;
    if (!name || name === form.name) return;
    try {
      await ask("profile_rename", id, name);
      form.name = name;
      ui.profilesRev++;
    } catch {
      input.value = form.name;
      ui.say(W.profilesUnsaved);
    }
  }

  /** A scrobbling account being added. */
  let adding = $state(false);

  /** Sync this profile: turned off on a profile that syncs, the other devices keep it or remove it too. */
  async function syncSwitch(on: boolean, input: HTMLInputElement) {
    const name = page.data ? sourceLabel(page.data.profile) : "";
    let elsewhere = false;
    if (!on && sync.view?.paired && sync.view.synced.includes(id)) {
      const answer = await ui.either(W.syncProfileOffTitle(name), W.syncProfileOffText, W.syncProfileOffRemove, W.syncProfileOffKeep);
      if (!answer) return void (input.checked = true);
      elsewhere = answer === "yes";
    }
    await ask("sync_profile", id, on, elsewhere);
    await sync.read();
    rev++;
  }
</script>

<Page title={page.data?.profile.kind === "group" ? W.editGroup : page.data?.profile ? sourceLabel(page.data.profile) : ""} back narrow ready={!!page.data} error={page.error} again={page.again}>
  {#if page.data}
    {@const p = page.data.profile}
    <div class="head">
      <button class="mark" id="profile-head" aria-label={W.profileIcon} title={W.profileIcon} onclick={() => pick(p)}><ProfileMark icon={p.icon} letter={p.letter} kind={p.kind} picture={p.picture} side={88} /></button>
      <button class="text-action" id="edit-picture" onclick={() => pick(p)}>{W.editPicture}</button>
    </div>
    {#if p.kind !== "group"}
    <form id="profile-form" onsubmit={save}>
      <div class="group">
        <label class="group-row"><span class="name">{W.profileName}</span><input class="plain" bind:value={form.name} data-field="name" /></label>
        {#if move}<button class="group-row" type="button" onclick={move}>{W.moveToGroup}<Icon name="nav-arrow-right" /></button>{/if}
      </div>
    </form>
    {:else}
      <div class="group">
        <label class="group-row"><span class="name">{W.groupName}</span>
          <input class="plain" data-field="name" value={form.name} onchange={(e) => void renameGroup(e.currentTarget)}
            onkeydown={(e) => { if (e.key === "Enter" && !e.isComposing) e.currentTarget.blur(); }} />
        </label>
      </div>
    {/if}
  {/if}
  {#if page.data?.profile.kind === "group"}
    {@const group = page.data.profile}
    {@const candidates = group.candidates ?? []}
    {#each [false, true] as playback}
      {@const members = group.playback?.filter((m) => m.on === playback) ?? []}
      {#if members.length}
        <div class="group-label">{playback ? W.playbackOnly : W.library}</div>
        <div class="group">
          {#each members as member (member.id)}
            <button class="group-row" data-member={member.id} disabled={busy} aria-haspopup="menu" onclick={(e) => memberMenu(e, member)}>
              <span class="words">{sourceLabel(member)}</span><Icon name="nav-arrow-right" />
            </button>
          {/each}
        </div>
      {/if}
    {/each}
    {#if candidates.length}
      <div class="group">
        <button class="group-row" id="group-add-profile" aria-haspopup="menu" onclick={(e) => ui.drop(e, candidates.map((p) => ({
          label: sourceLabel(p), line: p.user, run: () => moveMember(p.id, id),
        })))}>
          <Icon name="plus" />{W.addProfile}
        </button>
      </div>
    {:else if !group.playback?.length}
      <p class="note">{W.groupNeedsLibrary}</p>
    {/if}
    <div class="group">
      <label class="group-row" id="show-sources">
        <span class="words"><span>{W.showSources}</span><span class="sub">{W.badgesDetail}</span></span>
        <input type="checkbox" class="switch" aria-label={W.showSources} checked={!page.data.profile.hidesSources} onchange={(e) => void change("sources_show", e.currentTarget.checked).then(() => ui.profilesRev++)} />
      </label>
    </div>
  {:else if quick && page.data}
    <QuickConnect url={form.url} edit={id} done={saved} back={() => (quick = false)} />
  {:else if page.data && connection}
    <div>
      <div class="group-label">{W.formServer}</div>
      <div class="group">
        <label class="group-row"><span class="name">{W.server}</span><input class="plain" form="profile-form" type="url" bind:value={form.url} placeholder={W.serverUrlExample} autocomplete="url" data-field="url" /></label>
      </div>
      <div class="group-label">{W.formAccount}</div>
      <div class="group">
        <label class="group-row"><span class="name">{W.user}</span><input class="plain" form="profile-form" bind:value={form.user} autocomplete="username" data-field="user" /></label>
        <label class="group-row"><span class="name">{W.password}</span><input class="plain" form="profile-form" type="password" bind:value={form.password} autocomplete="current-password" data-field="password" /></label>
        {#if page.data.profile.kind === "jellyfin"}
          <button type="button" class="group-row" disabled={busy || !savedUrl || form.url !== savedUrl} onclick={() => (quick = true)}>{W.quickConnect}<Icon name="nav-arrow-right" /></button>
        {/if}
      </div>
    </div>
  {/if}
  {#if page.data && page.data.profile.kind !== "group"}
    {@const s = page.data.scrobbling}
    <div class="group-label">{W.scrobbling}</div>
    <div class="group" id="scrobblers">
      {#if s.itself}
        <label class="group-row" id="scrobble-itself">
          <span class="words"><span>{W.provider(page.data.profile.kind)}</span><span class="sub">{W.scrobblerBuiltIn}</span></span>
          <input type="checkbox" class="switch" aria-label={W.provider(page.data.profile.kind)} checked={s.itself.on} onchange={(e) => void change("scrobble_itself_switch", e.currentTarget.checked)} />
          <!-- In line with the accounts' switches, which have their menu after them. -->
          <span class="glyph" aria-hidden="true"></span>
        </label>
      {/if}
      {#each s.list as a (a.id)}
        <label class="group-row" data-scrobbler={a.id}>
          <span class="words"><span>{W.scrobbler(a.kind)}</span><span class="sub">{[a.user, a.host].filter(Boolean).join(" · ")}</span></span>
          <input type="checkbox" class="switch" aria-label={W.scrobbler(a.kind)} checked={a.on} onchange={(e) => void change("scrobbler_switch", a.id, e.currentTarget.checked)} />
          <button class="glyph" aria-label={W.more} title={W.more} onclick={(e) => ui.drop(e, [{ label: W.remove, run: () => change("scrobbler_remove", a.id) }])}><Icon name="more-horiz" /></button>
        </label>
      {/each}
      <button class="group-row" id="add-scrobbler-row" onclick={() => (adding = true)}>
        <Icon name="plus" />
        <span class="words"><span>{W.addScrobblerAccount}</span>{#if !s.list.length && !s.itself}<span class="sub">{W.scrobblingNote}</span>{/if}</span>
      </button>
    </div>
    <div class="group-label">{W.advanced}</div>
    <div class="group">
      <label class="group-row" id="sync-profile">
        <span class="words">{W.syncProfile}</span>
        <input type="checkbox" class="switch" aria-label={W.syncProfile} checked={!page.data.profile.syncOff} onchange={(e) => void syncSwitch(e.currentTarget.checked, e.currentTarget)} />
      </label>
    </div>
    {#if adding}<AddScrobbler profile={id} kinds={page.data.kinds} close={() => (adding = false)} added={() => ((adding = false), rev++)} />{/if}
  {/if}
  {#if !quick && page.data && page.data.profile.kind !== "group"}
    <div class="foot">
      {#if failed}<p class="error" id="profile-failed">{failed}</p>{/if}
      <button class="pill" form="profile-form" id="profile-save" disabled={busy || !ready}>{busy ? W.connecting : W.save}</button>
    </div>
  {/if}
</Page>

<style>
  .head {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 4px;
    margin: 12px 0 8px;
  }
  .head .mark {
    width: 88px;
    height: 88px;
    padding: 0;
    border: 0;
    border-radius: 50%;
    background: none;
    cursor: pointer;
  }
  /* Save ends the page, under everything it keeps. */
  .foot {
    display: flex;
    flex-direction: column;
    gap: 12px;
    margin-top: var(--gap-section);
  }
  .group {
    margin: 0 -4px;
  }
  /* A field's name, then what it holds, typed in place. */
  .name {
    flex: none;
    width: 96px;
  }
  .plain {
    flex: 1;
    min-width: 0;
    height: 36px;
    border: 0;
    outline: none;
    background: transparent;
    color: var(--ink);
    font-size: 16px;
  }
  .group-row:focus-within .name {
    color: var(--accent);
  }
  .pill {
    align-self: stretch;
  }
  .error {
    margin: 0 14px;
  }
</style>
