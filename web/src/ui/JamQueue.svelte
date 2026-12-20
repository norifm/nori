<script lang="ts">
  import { keyAt } from "../state/keys";
  // The jam over the queue, as Android has it: a guest's jam (whose it is, Listen here, Leave, its own
  // requests waiting), or the requests to the jam this browser hosts. Hosting is in the devices pane.
  import { ask } from "../rpc";
  import { remote } from "../state/remote.svelte";
  import { W } from "../words";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import type { Jam } from "../state/types";

  const j = $derived(remote.jam);
  const mine = $derived(j?.guest ? j.pending.filter((p) => p.fromId === j.you) : []);
  const decide = (request: number, accept: boolean) => void remote.act(() => ask("jam_decide", request, accept));
  const admit = (member: string, accept: boolean) => void remote.act(() => ask("jam_admit", member, accept));
  $effect(() => void remote.read());
</script>

<!-- The jam's note, and who knocks under Ask me first for the host and its admins to let in. -->
{#snippet notes(j: Jam)}
  {#if j.note}<p class="sub" id="jam-note">{W.jamNote(j.note)}</p>{/if}
  {#each j.knocking as m (m.id)}
    <div class="request knock">
      <Icon name="user" />
      <div class="text"><span class="clip">{W.jamKnocking(m.name)}</span></div>
      <button class="glyph" aria-label={W.decline} title={W.decline} onclick={() => admit(m.id, false)}><Icon name="xmark" /></button>
      <button class="glyph solid" aria-label={W.jamLetIn} title={W.jamLetIn} onclick={() => admit(m.id, true)}><Icon name="check" /></button>
    </div>
  {/each}
{/snippet}

{#if j?.guest}
  <div class="jam-head" id="jam">
    <div class="line">
      <Icon name="community" />
      <span class="name clip">{j.host ? W.jamOf(j.host) : W.jam}</span>
      <button class="glyph" aria-label={W.jamLeave} title={W.jamLeave} onclick={() => void remote.leave()}><Icon name="log-out" /></button>
    </div>
    <div class="line members">
      <p class="sub">{W.jamListening(j.members.filter((m) => m.role !== "Host").length)}</p>
      {#if j.along || j.listening !== "Watching"}
        <button class="pill small" id="jam-listen" onclick={() => void remote.listen(j.listening === "Watching")}>
          <Icon name="computer" />{j.listening === "Playing" ? W.jamPlayingHere : W.jamListenHere}
        </button>
      {/if}
    </div>
    {#if remote.nativeInvite}
      <button class="text-action" id="jam-native" onclick={() => (location.href = remote.nativeInvite)}>{W.openInNori}</button>
    {/if}
    {#if j.listening === "Watching" && j.along}<p class="sub">{W.jamWatching}</p>{/if}
    {#if j.listening === "HostOff"}<p class="sub">{W.jamHostOff}</p>{/if}
    {#if j.listening === "Refused"}<p class="sub">{W.jamRefused}</p>{/if}
    {@render notes(j)}
    {#if mine.length}
      <h4>{W.jamYoursWaiting}</h4>
      {#each mine as p, ki (keyAt(mine, ki, (p) => p.request))}
        <div class="request">
          <span class="art"><Cover src={p.song.cover} /></span>
          <div class="text"><span class="clip">{p.song.title}</span><span class="sub clip">{W.jamWaitingForHost}</span></div>
        </div>
      {/each}
    {/if}
  </div>
{:else if j?.hosting && (j.pending.length || j.knocking.length || j.note)}
  <div class="jam-head" id="jam">
    {@render notes(j)}
    {#if j.pending.length}<h4>{W.jamRequests}</h4>{/if}
    {#each j.pending as p, ki (keyAt(j.pending, ki, (p) => p.request))}
      <div class="request">
        <span class="art"><Cover src={p.song.cover} /></span>
        <div class="text">
          <span class="clip">{p.song.title}</span>
          <span class="sub clip">{W.jamAskedBy(p.from)}</span>
          {#if p.provider}<span class="sub">{W.jamWillDownload}</span>{/if}
        </div>
        <button class="glyph" aria-label={W.decline} title={W.decline} onclick={() => decide(p.request, false)}><Icon name="xmark" /></button>
        <button class="glyph solid" aria-label={W.accept} title={W.accept} onclick={() => decide(p.request, true)}><Icon name="check" /></button>
      </div>
    {/each}
  </div>
{/if}

<style>
  .jam-head {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 4px 8px 12px;
    border-bottom: 1px solid var(--hair);
    margin-bottom: 4px;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .members {
    justify-content: space-between;
    flex-wrap: wrap;
  }
  .line .name {
    flex: 1;
    font-size: 16px;
    font-weight: 700;
  }
  h4 {
    font-size: 13px;
    margin: 8px 0 2px;
  }
  .sub {
    margin: 0;
  }
  .request {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 4px 0;
  }
  .art {
    width: 40px;
    height: 40px;
    flex: none;
  }
  .art :global(.cover) {
    border-radius: var(--r-cover);
  }
  .text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .glyph.solid {
    background: var(--ink);
    color: var(--page);
  }
</style>
