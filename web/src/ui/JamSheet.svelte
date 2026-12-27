<script lang="ts">
  import { keyAt } from "../state/keys";
  // The jam over the page: its invite (the code, and its link to copy), or the jam itself: who and what waits,
  // who is in (admins made and people removed here), its settings, and ending it. A guest sees who is in, and leaves.
  import { ask } from "../rpc";
  import { remote } from "../state/remote.svelte";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import { copyLink } from "./copyLink";
  import Icon from "./Icon.svelte";
  import JamNotes from "./JamNotes.svelte";
  import JamSettings from "./JamSettings.svelte";
  import JamWaiting from "./JamWaiting.svelte";
  import Knocks from "./Knocks.svelte";
  import { come, go } from "./motion";

  let dialog = $state<HTMLDialogElement>();
  $effect(() => {
    dialog?.showModal();
    dialog?.focus();
  });
  // What it shows as it fades out, once the jam or the asking for it is gone.
  let j = $state.raw(remote.jam!);
  let page = $state(ui.jam!);
  $effect(() => {
    const now = remote.jam;
    if (now?.hosting || now?.guest) j = now;
    else ui.jam = null;
  });
  $effect(() => {
    if (ui.jam) page = ui.jam;
  });
  const close = () => (ui.jam = null);
  const people = $derived([...j.members.filter((m) => j.guest && m.role === "Host"), ...j.members.filter((m) => m.role !== "Host")]);
  const waits = $derived(j.knocking.length > 0 || j.pending.some((p) => j.hosting || p.fromId === j.you));
  const act = (f: () => Promise<unknown>) => void remote.act(f).catch((e) => ui.say(W.jamFailed(e, false)));

  let qr = $state<{ size: number; dark: string } | null>(null);
  let failed = $state(false);
  const link = $derived(page === "invite" ? j.link : null);
  $effect(() => {
    const asked = link;
    qr = null;
    failed = false;
    if (asked) void ask<string>("qr", asked).then((q) => {
      if (link === asked) qr = JSON.parse(q);
    });
  });
  async function copy() {
    if (!link) return;
    if (await copyLink(link)) {
      ui.say(W.linkCopied);
      close();
    } else failed = true;
  }
  /** One square per dark module, as one path. */
  const path = (q: { size: number; dark: string }) => {
    let d = "";
    for (let i = 0; i < q.dark.length; i++) if (q.dark[i] === "1") d += `M${i % q.size} ${Math.floor(i / q.size)}h1v1h-1z`;
    return d;
  };
  function end() {
    close();
    if (j.guest) void remote.leave();
    else act(() => ask("jam_close"));
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
<dialog class="card" class:invite={page === "invite"} id="jam-sheet" tabindex="-1" bind:this={dialog} in:come|global out:go|global oncancel={(e) => (e.preventDefault(), close())} onclose={close} onclick={(e) => e.target === dialog && close()} aria-labelledby="jam-sheet-title">
  {#if page === "invite"}
    <h2 id="jam-sheet-title">{W.jamInviteTitle}</h2>
    <!-- Its room is kept while the code is made. -->
    <div class="qr">
      {#if qr}<svg viewBox="-2 -2 {qr.size + 4} {qr.size + 4}" role="img" aria-label={W.jamInviteTitle}><path d={path(qr)} fill="black" /></svg>{/if}
    </div>
    <p class="sub">{j.homeOnly ? W.jamHomeOnly(j.homeOnly) : W.jamInviteHint}</p>
    <!-- Only where the browser won't copy it: the link to take by hand. -->
    {#if failed}
      <p role="status">{W.copyLinkFailed}</p>
      <input class="field" readonly value={link} aria-label={W.jamLink} onfocus={(e) => e.currentTarget.select()} />
    {/if}
    <button class="pill small" id="jam-copy" disabled={!link} onclick={() => void copy()}><Icon name="copy" />{W.copyLink}</button>
    <Knocks />
  {:else}
    <header>
      <h2 id="jam-sheet-title">{j.hosting ? W.jamYours : j.host ? W.jamOf(j.host) : W.jam}</h2>
      <button class="glyph quiet" aria-label={W.close} title={W.close} onclick={close}><Icon name="xmark" /></button>
    </header>
    <div class="body">
      <JamNotes />
      <Knocks />
      <JamWaiting />
      {#if j.hosting || j.listsPeople}
        {#if waits}<h4>{W.jamIn}</h4>{/if}
        <ul class="members">
          {#each people as m, ki (keyAt(people, ki, (m) => m.id))}
            <li>
              <span class="face">{[...m.name.trim()][0]?.toUpperCase() ?? "?"}</span>
              <span class="who"><span class="clip">{m.name}</span><span class="sub">{W.roles[m.role] ?? m.role}</span></span>
              {#if j.hosting}
                <button class="glyph" class:on={m.role === "Admin"} class:quiet={m.role !== "Admin"} aria-pressed={m.role === "Admin"} aria-label={m.role === "Admin" ? W.jamMakeGuest : W.jamMakeAdmin} title={m.role === "Admin" ? W.jamMakeGuest : W.jamMakeAdmin} onclick={() => act(() => ask("jam_promote", m.id, m.role !== "Admin"))}><Icon name="key" /></button>
                <button class="glyph quiet" aria-label={W.jamSendOut} title={W.jamSendOut} onclick={() => act(() => ask("jam_kick", m.id))}><Icon name="xmark" /></button>
              {/if}
            </li>
          {:else}
            <li>
              <span class="who sub">{W.jamNoOne}</span>
              <button class="pill small" onclick={() => (ui.jam = "invite")}>{W.jamInvite}</button>
            </li>
          {/each}
        </ul>
      {/if}
      {#if j.hosting}
        <JamSettings
          askFirst={j.askFirst}
          along={j.along}
          remoteSongs={j.remoteSongs}
          remoteSongsOffered={j.remoteSongsOffered}
          autoAccept={j.autoAccept}
          set={(what, on) => act(() => ask({ askFirst: "jam_ask_first", along: "jam_along", remoteSongs: "jam_remote_songs", autoAccept: "jam_auto_accept" }[what], on))}
        />
      {/if}
    </div>
    <button class="text-action" id="jam-end" onclick={end}>{j.guest ? W.jamLeave : W.jamEnd}</button>
  {/if}
</dialog>

<style>
  #jam-sheet {
    --pad-foot: var(--pad-dialog);
  }
  /* The page dims and clears with the dialog (inert while it fades out). */
  #jam-sheet::backdrop {
    transition: opacity var(--move-ms);
  }
  :global(#jam-sheet[inert])::backdrop {
    opacity: 0;
    transition-duration: 100ms;
  }
  @starting-style {
    #jam-sheet::backdrop {
      opacity: 0;
    }
  }
  :global(.still) #jam-sheet::backdrop {
    transition: none;
  }
  #jam-sheet:focus-visible {
    outline: none;
  }
  #jam-sheet.invite {
    width: min(320px, calc(100vw - 32px));
    text-align: center;
  }
  .invite .pill {
    align-self: center;
  }
  .invite > * {
    flex: none;
  }
  .sub {
    margin: 0;
  }
  .qr {
    align-self: center;
    width: 236px;
    height: 236px;
    border-radius: 14px;
    background: white;
    overflow: hidden;
  }
  .qr svg {
    display: block;
    shape-rendering: crispEdges;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin: -8px -10px -8px 0;
  }
  .body {
    display: flex;
    flex-direction: column;
    gap: 12px;
    min-height: 0;
    overflow-y: auto;
  }
  h4 {
    margin: 4px 0 -8px;
    font-size: 13px;
    color: var(--ink2);
  }
  .members {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .members li {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 48px;
  }
  .members .glyph {
    width: 36px;
    height: 36px;
  }
  .members .glyph :global(.icon) {
    width: 20px;
    height: 20px;
  }
  .face {
    display: grid;
    place-items: center;
    width: 32px;
    height: 32px;
    flex: none;
    border-radius: 50%;
    background: color-mix(in srgb, var(--ink) 14%, transparent);
    font-size: 14px;
    font-weight: 700;
  }
  .who {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  #jam-end {
    align-self: center;
  }
</style>
