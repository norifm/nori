<script lang="ts">
  // Asks for a line of text (a playlist's name, what to call a device): the shell's dialog card, its buttons
  // words in ink.
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";

  let dialog = $state<HTMLDialogElement>();
  let field = $state<HTMLInputElement>();
  const p = $derived(ui.prompt!);
  let value = $state(ui.prompt?.value ?? "");
  /** A device's name is cut as the core cuts it, by characters: maxlength would count an emoji twice. */
  function fit() {
    const all = [...value];
    if (p.naming && all.length > 64) value = all.slice(0, 64).join("");
  }
  $effect(() => {
    dialog?.showModal();
    field?.select();
  });
</script>

<dialog class="menu card" bind:this={dialog} onclose={() => ui.prompt && p.done(null)}>
  <form
    class="body"
    onsubmit={(e) => {
      e.preventDefault();
      p.done(value);
    }}
  >
    <h2>{p.title}</h2>
    <input class="field" bind:this={field} bind:value aria-label={p.naming ? W.rename : p.title} placeholder={p.naming?.own} oninput={fit} />
    {#if p.naming}<p class="sub">{W.syncRenameNote}</p>{/if}
    <div class="end">
      {#if p.naming?.unpair}<button type="button" class="text-action unpair" onclick={p.naming.unpair}>{W.syncResetConfirm}</button>{/if}
      <button type="button" class="text-action" onclick={() => p.done(null)}>{W.cancel}</button>
      <button class="text-action" disabled={!p.naming && !value.trim()}>{p.naming ? W.save : W.done}</button>
    </div>
  </form>
</dialog>

<style>
  /* At the left, its word in line with the text on a phone as the last one is at the right. */
  .unpair {
    margin-right: auto;
    margin-left: -12px;
  }
  @media (min-width: 720px) {
    .unpair {
      margin-left: 0;
    }
  }
</style>
