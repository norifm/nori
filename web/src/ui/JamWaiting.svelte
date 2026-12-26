<script lang="ts">
  import { tick } from "svelte";
  import { slide } from "svelte/transition";
  import { keyAt } from "../state/keys";
  // The songs asked for in the jam: all of them for its host to accept or decline, a guest's own until the host has.
  import { ask } from "../rpc";
  import { remote } from "../state/remote.svelte";
  import { W } from "../words";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import { motion, still } from "./motion";

  const j = $derived(remote.jam);
  const asks = $derived(j ? (j.hosting ? j.pending : j.pending.filter((p) => p.fromId === j.you)) : []);
  const decide = (request: number, accept: boolean) => void remote.act(() => ask("jam_decide", request, accept));
  const fold = (node: Element) => slide(node, { duration: still() ? 0 : motion.moveMs });

  /** Marks `box` while more of it is below, for the row cut at its foot to go soft; looked at again as `_count` changes. */
  function foot(box: HTMLElement, _count: number) {
    const look = () => box.toggleAttribute("data-more", box.scrollTop + box.clientHeight < box.scrollHeight - 1);
    const sized = new ResizeObserver(look);
    sized.observe(box);
    box.addEventListener("scroll", look, { passive: true });
    return { update: () => void tick().then(look), destroy: () => sized.disconnect() };
  }
</script>

{#if j && asks.length}
  <div class="waiting" transition:fold>
    <h4>{j.hosting ? W.jamRequests : W.jamYoursWaiting}</h4>
    <div class="requests" use:foot={asks.length}>
      {#each asks as p, ki (keyAt(asks, ki, (p) => p.request))}
        <div class="request" transition:fold>
          <span class="art"><Cover src={p.song.cover} /></span>
          <div class="text">
            <span class="clip">{p.song.title}</span>
            <span class="sub clip">{j.hosting ? W.jamAskedBy(p.from) : W.jamWaitingForHost}</span>
            {#if p.provider && j.hosting}<span class="sub">{W.jamWillDownload}</span>{/if}
          </div>
          {#if j.hosting}
            <button class="glyph" aria-label={W.decline} title={W.decline} onclick={() => decide(p.request, false)}><Icon name="xmark" /></button>
            <button class="glyph solid" aria-label={W.accept} title={W.accept} onclick={() => decide(p.request, true)}><Icon name="check" /></button>
          {/if}
        </div>
      {/each}
    </div>
  </div>
{/if}

<style>
  .waiting {
    flex: none;
  }
  h4 {
    font-size: 13px;
    margin: 4px 0 2px;
    color: var(--ink2);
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
  .sub {
    margin: 0;
  }
  .glyph {
    width: 36px;
    height: 36px;
  }
  .glyph :global(.icon) {
    width: 18px;
    height: 18px;
  }
  .glyph.solid {
    background: var(--ink);
    color: var(--page);
  }
</style>
