<script lang="ts">
  // Who knocks at the jam and the songs asked for, one at a time over whatever is shown, for its host (and its
  // admins) to answer. A press on it opens the jam, which lists them all; put off there, they wait in Devices.
  import { remote } from "../state/remote.svelte";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import { come, go } from "./motion";

  let prompt = $state<HTMLDialogElement>();
  $effect(() => prompt?.showModal());
  const c = $derived(remote.asked[0]);
  const more = $derived(remote.asked.length - 1);
</script>

{#if remote.jam?.peerPrompt}
  <dialog class="card" id="jam-peer" aria-labelledby="jam-peer-title" bind:this={prompt} oncancel={(event) => {
    event.preventDefault();
    void remote.peerAnswer(false);
  }}>
    <div>
      <h2 id="jam-peer-title">{W.jamPeerTitle}</h2>
      <p class="sub">{remote.jam.hosting ? W.jamPeerHost : W.jamPeerGuest}</p>
    </div>
    <div class="end">
      <button type="button" class="text-action" onclick={() => remote.peerAnswer(false)}>{W.cancel}</button>
      <button type="button" class="text-action" onclick={() => remote.peerAnswer(true)}>{W.jamPeerYes}</button>
    </div>
  </dialog>
{:else if c}
  <div class="call chrome" class:top={ui.full} id="jam-call" role="status" in:come out:go>
    {#key c.key}
      <button class="open" in:come onclick={() => (ui.jam = "jam")}>
        {#if c.song}<span class="art"><Cover src={c.song.cover} radius="10px" /></span>{:else}<span class="face">{[...c.name.trim()][0]?.toUpperCase() ?? "?"}</span>{/if}
        <span class="words">
          {#if c.song}
            <span class="title clip">{c.song.title}</span>
            <span class="sub clip">{W.jamAskedBy(c.name)}</span>
          {:else}<span class="title two">{W.jamKnocking(c.name)}</span>{/if}
          {#if c.provider}<span class="sub clip">{W.jamWillDownload}</span>{/if}
        </span>
        {#if more}<span class="more">+{more}</span>{/if}
      </button>
    {/key}
    <button class="glyph" aria-label={W.decline} data-hint onclick={() => remote.answer(c, false)}><Icon name="xmark" /></button>
    <button class="glyph solid" aria-label={c.song ? W.accept : W.jamLetIn} data-hint onclick={() => remote.answer(c, true)}><Icon name="check" /></button>
  </div>
{/if}

<style>
  #jam-peer p { margin-top: 10px; }
  .call {
    position: fixed;
    left: 50%;
    bottom: calc(var(--bar-h) + 12px);
    translate: -50% 0;
    z-index: 59;
    width: min(400px, calc(100vw - 24px));
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 6px 10px 6px 6px;
    border: 1px solid var(--chrome);
    border-radius: 20px;
  }
  /* Between the full player's buttons at its head and those at its foot. */
  .top {
    bottom: auto;
    top: calc(env(safe-area-inset-top) + 64px);
  }
  .open {
    flex: 1;
    min-width: 0;
    min-height: 48px;
    display: flex;
    align-items: center;
    gap: 10px;
    border-radius: 14px;
    text-align: left;
  }
  .art,
  .face {
    width: 48px;
    height: 48px;
    flex: none;
  }
  .face {
    display: grid;
    place-items: center;
    border-radius: 50%;
    background: color-mix(in srgb, var(--ink) 14%, var(--page));
    font-size: 17px;
    font-weight: 700;
  }
  .words {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .title {
    font-size: 15px;
    font-weight: 600;
  }
  .two {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
    line-height: 1.25;
  }
  .sub {
    margin: 0;
    font-size: 13px;
  }
  .more {
    flex: none;
    padding: 0 6px;
    color: var(--ink2);
    font-size: 13px;
    font-weight: 600;
  }
  .glyph {
    width: 40px;
    height: 40px;
    flex: none;
  }
  .glyph.solid {
    background: var(--ink);
    color: var(--page);
  }
</style>
