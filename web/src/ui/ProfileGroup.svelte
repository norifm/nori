<script lang="ts">
  // The main list keeps the group as one profile. Its accounts are ordered separately within each
  // role, while the core owns the saved order and which accounts may change role.
  import type { Tween } from "svelte/motion";
  import { unpack } from "../records";
  import { ask } from "../rpc";
  import { folder } from "../state/folder.svelte";
  import { reading } from "../state/library.svelte";
  import { remote } from "../state/remote.svelte";
  import { profileName } from "../state/sources.svelte";
  import type { Place, Profile, ProfileRow } from "../state/types";
  import { ui } from "../state/ui.svelte";
  import { isolate, W } from "../words";
  import Icon from "./Icon.svelte";
  import ProfileMark from "./ProfileMark.svelte";
  import { motion, moveEase, still } from "./motion";
  import { sortable } from "./sortable";

  type Choice = { id: string; on: boolean; enabled: boolean };
  type Member = { profile: ProfileRow; choice: Choice };
  let { group, reveal, members, groupCount, editable, close, edit, place, moveOut, remove, move, pick }: {
    group: Profile;
    reveal: Tween<number>;
    members: ProfileRow[];
    groupCount: number;
    editable: boolean;
    close: () => void;
    edit: (id: string) => void;
    place: (p: Profile, to: Place) => Promise<boolean>;
    moveOut: (p: Profile) => Promise<void>;
    remove: (p: Profile) => Promise<void>;
    move: (p: Profile) => Promise<void>;
    pick: (p: Profile) => void;
  } = $props();

  const page = reading("settings", () => group.id, async (id) => {
    // Refresh with the parent list so the two reads see the same saved membership.
    void members;
    return unpack<{ playback: Choice[]; candidates: Profile[] }>(await ask("profile", id));
  });
  const accounts = $derived((page.data?.playback ?? []).flatMap((choice) => {
    const profile = members.find((p) => p.id === choice.id);
    return profile ? [{ profile, choice }] : [];
  }));
  const label = (p: ProfileRow) => p.called || W.provider(p.kind);
  function detail(p: ProfileRow) {
    if (p.unavailable) return W.profileUnavailable;
    if (ui.signedOut.includes(p.id)) return W.signedOut;
    return p.under ?? (p.noUser ? (p.elsewhere ? W.libraryElsewhere : W.noUser(p.kind)) : "");
  }

  let busy = $state(false);
  /** Whether `change` was made (false from it: it was not). */
  async function save(change: () => Promise<unknown>) {
    if (busy) return false;
    busy = true;
    try {
      return (await change()) !== false;
    } catch {
      ui.say(W.profilesUnsaved);
      page.again();
      return false;
    } finally {
      busy = false;
    }
  }

  function changeRole(choice: Choice) {
    return save(async () => {
      await ui.opening(async () => {
        if (await ask("group_playback_only", group.id, choice.id, !choice.on)) {
          remote.switched();
          void folder.opened();
        }
      });
      ui.profilesRev++;
    });
  }

  function menu(event: MouseEvent, { profile, choice }: Member) {
    ui.drop(event, [
      ...(choice.enabled ? [{ label: choice.on ? W.showInLibrary : W.useForPlayback, icon: "music-note", run: () => changeRole(choice) }] : []),
      { label: W.editProfile, icon: "edit-pencil", run: () => edit(profile.id) },
      ...(profile.moves && groupCount > 1 ? [{ label: W.moveToGroup, icon: "folder-plus", run: () => move(profile) }] : []),
      ...(profile.moves ? [{ label: W.moveOut, icon: "log-out", run: () => save(() => moveOut(profile)) }] : []),
      { label: W.remove, icon: "trash", run: () => remove(profile) },
    ]);
  }

  function reorder(list: Member[], from: number, to: number) {
    if (to < 0 || to >= list.length || from === to) return;
    const { profile } = list[from];
    return save(async () => {
      const target = unpack<Place | null>(await ask("group_member_place", group.id, profile.id, to));
      return !!target && place(profile, target);
    });
  }

  let dialog = $state<HTMLDialogElement>();
  function settle(target: number) {
    return reveal.set(target, { duration: still() ? 0 : motion.moveMs * Math.abs(target - reveal.current), easing: moveEase });
  }
  $effect(() => {
    if (!dialog) return;
    dialog.showModal();
    void reveal.set(1, { duration: still() ? 0 : motion.moveMs, easing: moveEase });
  });
  function dismiss() {
    void settle(0).then(close);
  }
  function backdrop(e: MouseEvent) {
    if (!dialog || e.target !== dialog) return;
    const r = dialog.getBoundingClientRect();
    if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) dismiss();
  }
  let drag: { pointer: number; y: number; start: number } | undefined;
  function grab(e: PointerEvent) {
    if (!e.isPrimary || e.button !== 0 || still()) return;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    drag = { pointer: e.pointerId, y: e.clientY, start: reveal.current };
  }
  function follow(e: PointerEvent) {
    if (drag?.pointer !== e.pointerId || !dialog) return;
    void reveal.set(Math.min(1, Math.max(0, drag.start - (e.clientY - drag.y) / dialog.offsetHeight)), { duration: 0 });
  }
  function release(e: PointerEvent) {
    if (drag?.pointer !== e.pointerId) return;
    drag = undefined;
    if (e.type === "pointerup" && reveal.current < 0.65) dismiss();
    else void settle(1);
  }
</script>

{#if page.data || page.error}
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <dialog class="sheet" id="profile-group" bind:this={dialog} aria-labelledby="group-title"
    style:--reveal={reveal.current} style:transform={reveal.current === 1 ? "none" : null}
    onkeydown={(e) => { if (e.key === "Escape" && ui.open) e.preventDefault(); }}
    onclick={backdrop} oncancel={(e) => { e.preventDefault(); if (!ui.open) dismiss(); }}>
    <div class="grab" role="presentation" onpointerdown={grab} onpointermove={follow} onpointerup={release} onlostpointercapture={release}><span class="handle"></span></div>
    <header>
      <button class="mark" disabled={!editable} data-hint aria-label={W.profileIcon} onclick={() => pick(group)}>
        <ProfileMark icon={group.icon} letter={group.letter} kind={group.kind} picture={group.picture} side={36} />
      </button>
      <h2 class="clip" id="group-title">{profileName(group)}</h2>
      {#if editable}<button class="glyph" data-hint aria-label={W.editGroup} onclick={() => edit(group.id)}><Icon name="edit-pencil" /></button>{/if}
      <button class="glyph" data-hint aria-label={W.close} onclick={dismiss}><Icon name="xmark" /></button>
    </header>
    {#if page.error}
      <p class="error">{W.pageFailed(page.error)}</p>
      <button class="text-action" onclick={page.again}>{W.tryAgain}</button>
    {:else if page.data}
      {#each [false, true] as playback (playback)}
        {@const list = accounts.filter((m) => m.choice.on === playback)}
        {#if list.length || !playback}
          <div class="group-label">{playback ? W.playbackOnly : W.library}</div>
          <div class="group" data-role={playback ? "playback" : "library"} use:sortable={{ moved: (from, to) => reorder(list, from, to), edgeScroll: true }}>
            {#each list as member, i (member.profile.id)}
              {@const p = member.profile}
              <div class="group-row member" data-member={p.id} data-at={i} data-row={editable && list.length > 1 && !busy ? "" : undefined}>
                <button class="mark" disabled={!editable} aria-label={W.profileIcon} data-hint onclick={() => pick(p)}>
                  <ProfileMark icon={p.icon} letter={p.letter} kind={p.kind} picture={p.picture} side={34} />
                </button>
                <button class="words" disabled={!editable || busy} onclick={() => edit(p.id)}>
                  <span>{label(p)}</span>
                  {#if detail(p)}<span class="sub clip">{detail(p)}</span>{/if}
                </button>
                {#if editable}
                  {#if list.length > 1}
                    <button class="glyph grip" data-handle data-hint={W.reorder} aria-label="{W.reorder} · {isolate(label(p))}" disabled={busy}
                      onkeydown={(e) => {
                        if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
                        e.preventDefault();
                        e.stopPropagation();
                        if (!e.repeat) void reorder(list, i, i + (e.key === "ArrowUp" ? -1 : 1));
                      }}><Icon name="menu" /></button>
                  {/if}
                  <button class="glyph" data-hint={W.more} aria-label="{W.more} · {isolate(label(p))}" aria-haspopup="menu" disabled={busy} onclick={(e) => menu(e, member)}><Icon name="more-horiz" /></button>
                {/if}
              </div>
            {:else}
              <div class="group-row">{W.noLibrary}</div>
            {/each}
          </div>
        {/if}
      {/each}
      {#if editable && page.data.candidates.length}
        <div class="group add">
          <button class="group-row" id="group-add-profile" aria-haspopup="menu" disabled={busy}
            onclick={(e) => ui.drop(e, page.data!.candidates.map((p) => ({
              label: profileName(p), line: p.user, mark: p, run: () => save(() => place(p, { group: group.id, before: null })),
            })))}><Icon name="plus" />{W.addProfiles}</button>
        </div>
      {/if}
    {/if}
  </dialog>
{/if}

<style>
  .sheet::backdrop { backdrop-filter: blur(6px); }
  .grab { touch-action: none; margin: -8px -16px -4px; padding: 8px 16px 4px; }
  header { display: flex; align-items: center; }
  h2 { flex: 1; font-size: 19px; font-weight: 600; margin-inline: 12px 4px; }
  .mark { display: grid; flex: none; border-radius: 50%; }
  .group-label { margin-top: 12px; }
  .group { background: color-mix(in srgb, var(--ink) 5%, var(--surface)); }
  .group[data-role] { max-height: 55dvh; overflow-y: auto; }
  .add { margin-top: 12px; }
  .member { gap: 0; padding: 6px 6px 6px 14px; min-height: 58px; }
  .member::after { left: 60px; }
  .words { text-align: left; padding: 0 12px; align-self: stretch; justify-content: center; }
  .glyph { color: var(--ink2); }
  .grip { touch-action: none; cursor: grab; }
  .member:global(.held) { background: var(--surface); z-index: 1; }
  .member:has(.words:hover:enabled) { background: var(--hover); }
</style>
