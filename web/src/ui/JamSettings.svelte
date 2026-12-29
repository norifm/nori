<script lang="ts">
  // A jam's settings on one plate, the same before it starts and while it is on; accepting by itself is offered
  // once there is a jam to ask in.
  import { W } from "../words";
  import { choices } from "./choices";

  type What = "askFirst" | "along" | "remoteSongs" | "autoAccept";
  let { askFirst, along, remoteSongs, remoteSongsOffered, autoAccept, peer, onPeer, set }: { peer?: boolean; onPeer?: (on: boolean) => void; askFirst: boolean; along: boolean; remoteSongs: boolean; remoteSongsOffered: boolean; autoAccept?: boolean; set: (what: What, on: boolean) => void } = $props();
</script>

{#snippet line(what: What, title: string, sub: string, on: boolean)}
  <label class="group-row">
    <span class="words"><span>{title}</span>{#if sub}<span class="sub">{sub}</span>{/if}</span>
    <input type="checkbox" class="switch" checked={on} onchange={(e) => set(what, e.currentTarget.checked)} />
  </label>
{/snippet}

<div class="group">
  <div class="who-joins">
    <span>{W.jamWhoJoins}</span>
    <div class="choices" use:choices={[W.jamAnyone, W.jamAskFirst]} role="radiogroup" aria-label={W.jamWhoJoins}>
      <button class="chip" class:on={!askFirst} role="radio" aria-checked={!askFirst} onclick={() => askFirst && set("askFirst", false)}><span>{W.jamAnyone}</span></button>
      <button class="chip" class:on={askFirst} role="radio" aria-checked={askFirst} id="jam-ask-first" onclick={() => !askFirst && set("askFirst", true)}><span>{W.jamAskFirst}</span></button>
    </div>
  </div>
  {@render line("along", W.jamAlong, "", along)}
  {#if along && onPeer}
    <div class="who-joins">
      <span>{W.jamTransport}</span>
      <div class="choices" use:choices={[W.jamAuto, W.jamNoPeer]} role="radiogroup" aria-label={W.jamTransport}>
        <button class="chip" class:on={peer} role="radio" aria-checked={!!peer} onclick={() => onPeer?.(true)}><span>{W.jamAuto}</span></button>
        <button class="chip" class:on={!peer} role="radio" aria-checked={!peer} onclick={() => onPeer?.(false)}><span>{W.jamNoPeer}</span></button>
      </div>
    </div>
  {/if}
  {#if remoteSongsOffered}{@render line("remoteSongs", W.jamRemoteSongs, W.jamRemoteSongsLine, remoteSongs)}{/if}
  {#if autoAccept !== undefined}{@render line("autoAccept", W.jamAutoAccept, W.jamAutoAcceptLine, autoAccept)}{/if}
</div>

<style>
  .group {
    flex: none;
  }
  .who-joins {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 12px 14px 6px 16px;
    font-size: 14px;
  }
  .choices .chip {
    padding-inline: 8px;
  }
</style>
