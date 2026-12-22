<script lang="ts">
  import { tick } from "svelte";
  import { keyAt } from "../state/keys";
  // The jam over the queue, as Android has it: a guest's jam (whose it is, Leave, its own
  // requests waiting), or the requests to the jam this browser hosts. Hosting is in the devices pane.
  import { ask } from "../rpc";
  import { remote } from "../state/remote.svelte";
  import { W } from "../words";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import Knocks from "./Knocks.svelte";
  import type { Jam } from "../state/types";

  const j = $derived(remote.jam);
  const mine = $derived(j?.guest ? j.pending.filter((p) => p.fromId === j.you) : []);
  const decide = (request: number, accept: boolean) => void remote.act(() => ask("jam_decide", request, accept));
  $effect(() => void remote.read());

  /** Marks `box` while more of it is below, for the row cut at its foot to go soft; looked at again as `_count` changes. */
  function foot(box: HTMLElement, _count: number) {
    const look = () => box.toggleAttribute("data-more", box.scrollTop + box.clientHeight < box.scrollHeight - 1);
    const sized = new ResizeObserver(look);
    sized.observe(box);
    box.addEventListener("scroll", look, { passive: true });
    return { update: () => void tick().then(look), destroy: () => sized.disconnect() };
  }
</script>

<!-- The jam's note, and who knocks under Ask me first for the host and its admins to let in. -->
{#snippet notes(j: Jam)}
  {#if j.note}<p class="sub" id="jam-note">{W.jamNote(j.note)}</p>{/if}
  <Knocks />
{/snippet}

{#if j?.guest}
  <div class="jam-head" id="jam">
    <div class="line">
      <Icon name="community" />
      <div class="text">
        <span class="name clip">{j.host ? W.jamOf(j.host) : W.jam}</span>
        {#if j.listsPeople}<span class="sub">{W.jamListening(j.members.filter((m) => m.role !== "Host").length)}</span>{/if}
      </div>
      <button class="glyph" aria-label={W.jamLeave} title={W.jamLeave} onclick={() => void remote.leave()}><Icon name="log-out" /></button>
    </div>
    {#if remote.nativeInvite}
      <button class="pill small quiet" id="jam-native" onclick={() => (location.href = remote.nativeInvite)}>{W.openInNori}</button>
    {/if}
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
    <div class="requests" use:foot={j.pending.length}>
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
  </div>
{/if}

<style>
  .jam-head {
    display: flex;
    flex-direction: column;
    gap: var(--gap-tight);
    padding: 4px 8px 12px;
    border-bottom: 1px solid var(--hair);
    margin-bottom: 4px;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .glyph {
    width: 40px;
    height: 40px;
  }
  .glyph :global(.icon) {
    width: 20px;
    height: 20px;
  }
  .line .name {
    font-size: 16px;
    font-weight: 600;
  }
  h4 {
    font-size: 13px;
    margin: 8px 0 2px;
  }
  .sub {
    margin: 0;
  }
  /* A long line of requests scrolls within its own room, and the queue keeps the rest. */
  .requests {
    max-height: min(232px, 30vh);
    overflow-y: auto;
  }
  .requests:global([data-more]) {
    mask-image: linear-gradient(#000 calc(100% - 28px), transparent);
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
