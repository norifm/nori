<script lang="ts">
  import { keyAt } from "../state/keys";
  import { choices } from "./choices";
  // The jam in the devices pane, as Android's devices sheet has it: Start a Jam, or Your Jam with Invite
  // (the code and the link), its settings, who is in (admins made and people removed here) and End; and
  // joining someone's. A guest's jam is over its queue. The rules are the core's; this draws them.
  import { ask, playerUp } from "../rpc";
  import { player } from "../state/player.svelte";
  import { remote } from "../state/remote.svelte";
  import { sync } from "../state/sync.svelte";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import { copyLink } from "./copyLink";
  import Icon from "./Icon.svelte";
  import Knocks from "./Knocks.svelte";
  import PanelRow from "./PanelRow.svelte";

  const j = $derived(remote.jam);
  let inviting = $state(false);
  let copied = $state(false);
  let invite = $state<HTMLInputElement>();
  let said = $state("");
  let qr = $state<{ size: number; dark: string } | null>(null);
  const guests = $derived(j?.members.filter((m) => m.role !== "Host") ?? []);

  const act = (f: () => Promise<unknown>) => async () => {
    said = "";
    try {
      await remote.act(f);
    } catch (e) {
      said = W.jamFailed(e, false);
    }
  };
  // The start sheet: the jam's settings before it starts.
  let starting = $state(false);
  let choice = $state({ askFirst: false, along: true, remoteSongs: false });
  const start = act(async () => {
    await ask("jam_open", choice.askFirst, choice.along, choice.remoteSongs);
    starting = false;
  });
  const inviteLink = $derived(inviting ? j?.link : null);
  $effect(() => {
    const link = inviteLink;
    qr = null;
    copied = false;
    if (link) void ask<string>("qr", link).then((q) => {
      if (inviteLink === link) qr = JSON.parse(q);
    });
  });
  async function copyInvite() {
    const link = inviteLink;
    if (!link) return;
    const ok = await copyLink(link);
    if (inviteLink !== link) return;
    copied = ok;
    if (!ok) {
      invite?.select();
      ui.say(W.copyLinkFailed);
    }
  }
  // Joining a jam one of my other devices hosts, by its invite, from its row.
  let joining = $state("");
  async function join(link: string) {
    if (joining) return;
    joining = link;
    said = "";
    try {
      const r = await remote.join(link, "");
      if (r === "joined") ui.show("queue");
      else said = r === "own" ? W.jamOwn : W.jamEnded;
    } catch (e) {
      said = W.jamFailed(e, true);
    }
    joining = "";
  }
  /** One square per dark module, as one path. */
  const path = (q: { size: number; dark: string }) => {
    let d = "";
    for (let i = 0; i < q.dark.length; i++) if (q.dark[i] === "1") d += `M${i % q.size} ${Math.floor(i / q.size)}h1v1h-1z`;
    return d;
  };
</script>

{#snippet whoJoins(askFirst: boolean, set: (on: boolean) => void)}
  <div class="who-joins">
    <span>{W.jamWhoJoins}</span>
    <div class="choices" use:choices={[W.jamAnyone, W.jamAskFirst]} role="radiogroup" aria-label={W.jamWhoJoins}>
      <button class="chip" class:on={!askFirst} role="radio" aria-checked={!askFirst} onclick={() => askFirst && set(false)}><span>{W.jamAnyone}</span></button>
      <button class="chip" class:on={askFirst} role="radio" aria-checked={askFirst} id="jam-ask-first" onclick={() => !askFirst && set(true)}><span>{W.jamAskFirst}</span></button>
    </div>
  </div>
{/snippet}

<div class="jam" id="jam-host">
  {#if !player.up || !j}
    <!-- The player module runs the remote: it loads in the background, or now. -->
    <PanelRow icon="community" title={W.jamStart} onclick={act(() => playerUp())} />
  {:else if j.hosting && inviting}
    <div class="line">
      <button class="glyph back" aria-label={W.back} title={W.back} onclick={() => (inviting = false)}><Icon name="arrow-left" /></button>
      <h3>{W.jamInviteTitle}</h3>
    </div>
    {#if qr}
      <svg class="qr" viewBox="-2 -2 {qr.size + 4} {qr.size + 4}" role="img" aria-label={W.jamInviteTitle}><rect x="-2" y="-2" width={qr.size + 4} height={qr.size + 4} fill="white" /><path d={path(qr)} fill="black" /></svg>
    {/if}
    <p class="sub">{W.jamInviteHint}</p>
    <div class="invite">
      <input class="field link" bind:this={invite} readonly value={j.link ?? ""} aria-label={W.jamLink} />
      <button class="pill small quiet" disabled={!j.link} onclick={copyInvite}>{copied ? W.copied : W.copyLink}</button>
    </div>
    <Knocks />
  {:else if j.hosting}
    <div class="line">
      <Icon name="community" />
      <div class="name"><h3>{W.jamYours}</h3><span class="sub">{j.call ? W.jamCall(j.call) : W.jamListening(guests.length)}</span></div>
      <button class="pill small" id="jam-invite" onclick={() => (inviting = true)}><Icon name="user-plus" />{W.jamInvite}</button>
      <button class="glyph end" aria-label={W.jamEnd} title={W.jamEnd} onclick={act(() => ask("jam_close"))}><Icon name="log-out" /></button>
    </div>
    {@render whoJoins(j.askFirst, (on) => void act(() => ask("jam_ask_first", on))())}
    <label class="row">
      <span>{W.jamAlong}</span>
      <input type="checkbox" class="switch" checked={j.along} onchange={(e) => void act(() => ask("jam_along", e.currentTarget.checked))()} />
    </label>
    {#if j.remoteSongsOffered}
      <label class="row">
        <span>{W.jamRemoteSongs}<span class="sub line2">{W.jamRemoteSongsLine}</span></span>
        <input type="checkbox" class="switch" checked={j.remoteSongs} onchange={(e) => void act(() => ask("jam_remote_songs", e.currentTarget.checked))()} />
      </label>
    {/if}
    <label class="row">
      <span>{W.jamAutoAccept}<span class="sub line2">{W.jamAutoAcceptLine}</span></span>
      <input type="checkbox" class="switch" checked={j.autoAccept} onchange={(e) => void act(() => ask("jam_auto_accept", e.currentTarget.checked))()} />
    </label>
    <h4>{W.jamPeople}</h4>
    <Knocks />
    <ul class="members">
      {#each guests as m, ki (keyAt(guests, ki, (m) => m.id))}
        <li>
          <Icon name="user" /><span class="clip who">{m.name}<span class="sub line2">{W.roles[m.role] ?? m.role}</span></span>
          <button class="glyph" class:lit={m.role === "Admin"} aria-pressed={m.role === "Admin"} aria-label={m.role === "Admin" ? W.jamMakeGuest : W.jamMakeAdmin} title={m.role === "Admin" ? W.jamMakeGuest : W.jamMakeAdmin} onclick={act(() => ask("jam_promote", m.id, m.role !== "Admin"))}><Icon name="key" /></button>
          <button class="glyph" aria-label={W.jamSendOut} title={W.jamSendOut} onclick={act(() => ask("jam_kick", m.id))}><Icon name="xmark" /></button>
        </li>
      {:else}
        {#if !j.knocking.length}<li class="sub">{W.jamNoOne}</li>{/if}
      {/each}
    </ul>
  {:else if !j.guest}
    {#if j.start === "Unsupported"}
      <!-- Grayed, with the reason: no guest could get anything from this library. -->
      <PanelRow icon="community" title={W.jamStart} id="jam-start" disabled />
      <p class="sub">{W.jamUnavailable}</p>
    {:else if j.start !== "Unavailable" && starting}
      <h3>{W.jamStart}</h3>
      {@render whoJoins(choice.askFirst, (on) => (choice.askFirst = on))}
      <label class="row">
        <span>{W.jamAlong}</span>
        <input type="checkbox" class="switch" bind:checked={choice.along} />
      </label>
      {#if j.remoteSongsOffered}
        <label class="row">
          <span>{W.jamRemoteSongs}<span class="sub line2">{W.jamRemoteSongsLine}</span></span>
          <input type="checkbox" class="switch" bind:checked={choice.remoteSongs} />
        </label>
      {/if}
      <p class="sub">{W.jamStreams}</p>
      {#if j.homeOnly}<p class="sub">{W.jamHomeOnly(j.homeOnly)}</p>{/if}
      <div class="actions">
        <button class="pill small quiet" onclick={() => (starting = false)}>{W.cancel}</button>
        <button class="pill small" id="jam-start-go" onclick={start}>{W.jamStart}</button>
      </div>
    {:else if j.start !== "Unavailable"}
      <PanelRow icon="community" title={W.jamStart} id="jam-start" onclick={() => (starting = true)} />
    {/if}
    {#if !starting}<PanelRow icon="user-plus" title={W.jamJoin} id="jam-join-open" onclick={() => (ui.joining = true)} />
      {#each sync.view?.jams ?? [] as x (x.link)}
        <PanelRow icon="antenna-signal" title={W.jamOf(x.host)} sub={joining === x.link ? W.joining : ""} disabled={!!joining} data-jam={x.link} onclick={() => void join(x.link)} />
      {/each}
    {/if}
  {/if}
  {#if said}<p class="sub">{said}</p>{/if}
</div>

<style>
  .jam {
    display: flex;
    flex-direction: column;
    gap: var(--gap-tight);
    align-items: stretch;
    padding: 12px 8px 16px;
    border-top: var(--hairline) solid var(--hair);
    margin-top: 8px;
  }
  .jam:has(> :global(.panel-row)) {
    padding: 4px 0;
    gap: 2px;
  }
  .glyph {
    width: 40px;
    height: 40px;
  }
  .glyph :global(.icon) {
    width: 20px;
    height: 20px;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .lit {
    color: var(--accent);
  }
  .line .name {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  h3 {
    font-size: 16px;
    font-weight: 600;
    margin: 0;
  }
  h4 {
    font-size: 14px;
    border-top: var(--hairline) solid var(--hair);
    padding-top: 12px;
    margin: 4px 0 0;
  }
  .sub {
    margin: 0;
  }
  .line2 {
    display: block;
  }
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    min-height: 40px;
    font-size: 14px;
  }
  .invite {
    display: flex;
    gap: 8px;
  }
  .link {
    min-width: 0;
    height: 34px;
    font-size: 13px;
  }
  .qr {
    width: 232px;
    height: 232px;
    align-self: center;
    border-radius: 16px;
    shape-rendering: crispEdges;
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
    padding: 6px 0;
  }
  .who {
    flex: 1;
  }
  .who-joins {
    display: flex;
    flex-direction: column;
    gap: 8px;
    font-size: 14px;
    padding: 6px 0;
  }
  .choices .chip {
    padding-inline: 8px;
  }
  .actions {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 8px;
    margin-top: 8px;
  }
  .actions .pill {
    white-space: normal;
    padding: 6px 8px;
  }
</style>
