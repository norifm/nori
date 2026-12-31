<script lang="ts">
  import { unpack } from "../records";
  import type { Equalizer } from "../state/types";
  // A preset pasted as text (AutoEQ's ParametricEQ.txt or GraphicEQ.txt, an Equalizer APO config), as
  // Android's: read by the core into the equalizer, or, when it holds no filters, said so with the text kept.
  import { ask } from "../rpc";
  import { failure } from "../errors";
  import { W } from "../words";

  let { pasted, close }: { pasted: (page: Equalizer) => void; close: () => void } = $props();

  let dialog = $state<HTMLDialogElement>();
  let text = $state("");
  /** Why the last text was not used: no filters in it, or the core's failure. */
  let wrong = $state("");
  let busy = $state(false);
  $effect(() => dialog?.showModal());

  async function apply() {
    if (!text.trim() || busy) return;
    busy = true;
    try {
      const page = unpack<Equalizer | null>(await ask("eq_import", text));
      if (page === null) wrong = W.eq.pasteNothing;
      else pasted(page);
    } catch (e) {
      wrong = W.eq.pasteFailed(failure(e).detail);
    }
    busy = false;
  }
</script>

<dialog class="card" id="eq-paste" bind:this={dialog} onclose={close} closedby="any">
  <form class="body" onsubmit={(e) => (e.preventDefault(), void apply())}>
    <h2>{W.eq.pasteTitle}</h2>
    <p class="hint">{W.eq.pasteHint}</p>
    <!-- svelte-ignore a11y_autofocus -->
    <textarea class="text" rows="6" spellcheck="false" autocomplete="off" autofocus placeholder={W.eq.pasteExample} aria-label={W.eq.pasteTitle} bind:value={text} oninput={() => (wrong = "")}></textarea>
    {#if wrong}<p class="wrong" role="alert">{wrong}</p>{/if}
    <div class="end">
      <button type="button" class="text-action" onclick={() => dialog?.close()}>{W.cancel}</button>
      <button class="text-action" disabled={!text.trim() || busy}>{W.eq.pasteApply}</button>
    </div>
  </form>
</dialog>

<style>
  .hint {
    margin: 0;
    color: var(--ink2);
    font-size: 14px;
    line-height: 20px;
  }
  .text {
    width: 100%;
    resize: vertical;
    padding: 10px 12px;
    border-radius: var(--r-card);
    border: var(--hairline) solid var(--hair);
    background: var(--page);
    color: var(--ink);
    font: 13px/18px ui-monospace, SFMono-Regular, Menlo, monospace;
    outline: none;
  }
  .text:focus {
    border: 1px solid var(--accent);
  }
  .text::placeholder {
    color: var(--ink2);
  }
  .wrong {
    margin: 0;
    font-size: 13px;
    color: var(--accent);
  }
</style>
