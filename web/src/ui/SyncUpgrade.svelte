<script lang="ts">
  // Once after the update that made devices pair, over the app as it opens: why, which sync server and the
  // copy kept there, and Pair a device, or Later. Escape and a click outside are Later.
  import { sync } from "../state/sync.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";
  import SyncServer from "./SyncServer.svelte";

  let dialog = $state<HTMLDialogElement>();
  $effect(() => {
    dialog?.showModal();
    // The sheet has the keys, not its first row, which would open ringed.
    dialog?.focus();
  });
  const later = () => void sync.movedSeen();
  async function pair() {
    if (!(await sync.server.keep())) return;
    later();
    sync.pairing = true;
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
<dialog id="moved-notice" bind:this={dialog} tabindex="-1" aria-label={W.syncMoved} onclose={later} onclick={(e) => e.target === dialog && later()}>
  <div class="body">
    <h2>{W.syncMoved}</h2>
    <p>{W.syncMovedPair}</p>
    <SyncServer toggle={false} />
    <button class="pill" id="moved-pair" onclick={() => void pair()}><Icon name="plus" />{W.syncPair}</button>
    <button class="text-action" id="moved-later" onclick={later}>{W.later}</button>
  </div>
</dialog>

<style>
  dialog {
    width: min(480px, calc(100% - 32px));
    max-height: calc(100dvh - max(32px, 2 * var(--notice-room)));
    margin: auto;
    padding: 0;
    border: 1px solid var(--hair);
    border-radius: 30px;
    background: var(--page);
    color: var(--ink);
    outline: none;
    overflow-y: auto;
  }
  dialog::backdrop {
    background: var(--scrim);
    -webkit-backdrop-filter: blur(12px);
    backdrop-filter: blur(12px);
  }
  .body {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 20px 16px 10px;
  }
  h2 {
    margin: 0 16px;
    font: 700 19px/24px var(--font);
  }
  p {
    margin: 0 16px 4px;
    font-size: 14px;
    line-height: 20px;
    color: var(--ink2);
  }
  .pill {
    width: 100%;
    margin-top: 4px;
  }
  .text-action {
    align-self: center;
  }
</style>
