<script lang="ts">
  // A question before something that cannot be undone: what goes, and the button that does it.
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";

  let dialog = $state<HTMLDialogElement>();
  const c = $derived(ui.confirming!);
  $effect(() => dialog?.showModal());
</script>

<dialog class="card" id="confirm" bind:this={dialog} onclose={() => ui.confirming && c.done(false)}>
  <div class="question">
    <h2>{c.title}</h2>
    <p class="line">{c.line}</p>
  </div>
  <div class="end">
    <button type="button" class="text-action" onclick={() => c.done(false)}>{W.cancel}</button>
    {#if c.other}<button type="button" class="text-action" id="confirm-other" onclick={() => c.done("other")}>{c.other}</button>{/if}
    <!-- svelte-ignore a11y_autofocus -->
    <button type="button" class="text-action" id="confirm-yes" autofocus onclick={() => c.done(true)}>{c.action}</button>
  </div>
</dialog>

<style>
  .question {
    overflow: auto;
    overflow-wrap: anywhere;
  }
  .line {
    margin-top: 10px;
    color: var(--ink2);
    white-space: pre-line;
  }
</style>
