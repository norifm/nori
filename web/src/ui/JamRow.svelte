<script lang="ts">
  import { keyAt } from "../state/keys";
  // The jam as one row, over the queue and in the devices pane: who joined (or the jam's glyph), whose it is, a
  // quiet line, and at its end Invite and ⋯ for its host, Leave for a guest. A press opens the jam (JamSheet).
  import { remote } from "../state/remote.svelte";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";

  /** `calls`: the line says who waits for an answer; off over the queue, where they stand right under the row. */
  let { calls = false }: { calls?: boolean } = $props();
  const j = $derived(remote.jam!);
  /** Who joined; for a guest everyone, its host first. */
  const faces = $derived([...j.members.filter((m) => !j.hosting && m.role === "Host"), ...j.members.filter((m) => m.role !== "Host")]);
  const known = $derived(j.hosting || j.listsPeople);
</script>

<div class="jam-row">
  <button class="open" onclick={() => (ui.jam = "jam")}>
    {#if known && faces.length}
      <span class="faces">{#each faces.slice(0, 3) as m, ki (keyAt(faces, ki, (m) => m.id))}<span class="face">{[...m.name.trim()][0]?.toUpperCase() ?? "?"}</span>{/each}</span>
    {:else}
      <span class="face disc"><Icon name="community" /></span>
    {/if}
    <span class="words">
      <span class="title clip">{j.hosting ? W.jamYours : j.host ? W.jamOf(j.host) : W.jam}</span>
      {#if known}<span class="sub clip">{j.device ? W.jamOn(j.device) : calls && j.call ? W.jamCall(j.call) : j.hosting ? W.jamListening(faces.length) : W.jamCount(faces.length)}</span>{/if}
    </span>
  </button>
  {#if j.hosting}
    <button class="pill small" id="jam-invite" onclick={() => (ui.jam = "invite")}>{W.jamInvite}</button>
    <button class="glyph" id="jam-more" aria-label={W.more} title={W.more} onclick={() => (ui.jam = "jam")}><Icon name="more-horiz" /></button>
  {:else}
    <button class="pill small quiet" onclick={() => void remote.leave()}>{W.leave}</button>
  {/if}
</div>

<style>
  .jam-row {
    display: flex;
    align-items: center;
    gap: 4px;
    padding-right: 4px;
  }
  .open {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 52px;
    padding: 0 8px;
    border-radius: 10px;
    text-align: left;
  }
  .open:hover {
    background: var(--hover);
  }
  .open:active {
    background: var(--press);
  }
  .faces {
    display: flex;
    flex: none;
  }
  .face {
    display: grid;
    place-items: center;
    width: 30px;
    height: 30px;
    flex: none;
    border-radius: 50%;
    background: color-mix(in srgb, var(--ink) 14%, var(--page));
    font-size: 13px;
    font-weight: 700;
  }
  /* Overlapping, each ringed in the paper so they read as separate. */
  .face + .face {
    margin-left: -5px;
    box-shadow: 0 0 0 2px var(--page);
  }
  .disc {
    width: 34px;
    height: 34px;
    color: var(--accent);
  }
  .disc :global(.icon) {
    width: 18px;
    height: 18px;
  }
  .words {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .title {
    font-size: 14px;
    font-weight: 600;
  }
  .sub {
    font-size: 12px;
  }
  .glyph {
    width: 36px;
    height: 36px;
    flex: none;
  }
  .pill {
    flex: none;
  }
</style>
