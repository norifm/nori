<script lang="ts">
  // The transition planned or heard, in a dialog over the full player, as the desktop's See mix. It opens at
  // its final size once the worker has both songs, and follows the plan the player holds until it is closed.
  import { ask, Elsewhere, latest } from "../rpc";
  import { unpack } from "../records";
  import { player } from "../state/player.svelte";
  import type { MixView as Mix, Now } from "../state/types";
  import { ui } from "../state/ui.svelte";
  import { W } from "../words";
  import Icon from "./Icon.svelte";
  import MixView from "./MixView.svelte";

  let { plan }: { plan: NonNullable<Now["mix"]> } = $props();
  const close = () => (ui.mix = false);

  const key = $derived([plan.from, plan.to, plan.startMs, plan.durationMs, player.now?.transition?.reason].join());
  // The last plan drawn stays until the next one's picture comes, so the dialog does not blink between them.
  let view = $state.raw<Mix | null>(null);
  const current = $derived(view?.from_seq === plan.from && view.to_seq === plan.to);
  // A fallback plan can arrive before the song is measured. Try again on the next player report.
  const unmeasured = $derived(!!view && !(view.outgoing.wave.length && view.incoming.wave.length));
  $effect(() => {
    void key;
    if (unmeasured) void player.now;
    return latest(ask("mix_screen"), (bytes) => {
      view = unpack<Mix | null>(bytes);
      if (!view) close();
    }, (e) => {
      close();
      if (!(e instanceof Elsewhere)) ui.say(W.playbackFailed(e));
    });
  });

  let dialog = $state<HTMLDialogElement>();
  $effect(() => {
    dialog?.showModal();
    dialog?.focus();
  });
  /** A click on the backdrop, not on the card's own padding (both target the dialog). */
  function backdrop(e: MouseEvent) {
    const r = dialog!.getBoundingClientRect();
    if (e.target === dialog && (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom)) close();
  }
</script>

{#if view}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions, a11y_no_noninteractive_tabindex -->
  <dialog class="card" id="mix" tabindex="-1" bind:this={dialog} onclose={close} onclick={backdrop} aria-labelledby="mix-title">
    <header>
      <h2 id="mix-title">{W.autoMix}</h2>
      <button class="glyph quiet" aria-label={W.close} data-hint onclick={close}><Icon name="xmark" /></button>
    </header>
    <MixView {view} live={plan.live && current} />
  </dialog>
{/if}

<style>
  /* As wide as the desktop's. Holding the first focus, the card itself draws no ring. */
  #mix {
    --pad-foot: var(--pad-dialog);
    width: min(660px, calc(100vw - 32px));
  }
  #mix:focus-visible {
    outline: none;
  }
  header {
    flex: none;
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin: -8px -10px -8px 0;
  }
  /* A landscape phone or a short window gives the graph the height the card's margins would take. */
  @media (max-height: 480px) {
    #mix {
      --edge: max(12px, var(--notice-room));
      margin-block: var(--edge) auto;
      max-height: calc(100dvh - var(--edge) - 12px);
    }
  }
</style>
