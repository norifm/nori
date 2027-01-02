<script lang="ts">
  // A phone's menu about one thing (a song), as Android's sheet: its head as the row it came from looked with
  // its seal beside the title, the bare glyphs on a line under it, then its actions as grouped rows, each
  // with its glyph, every group on one plate.
  // Opaque paper on the surface with a hairline edge, no shadow, from the bottom. A click outside or Escape
  // closes it.
  import { untrack } from "svelte";
  import { Tween } from "svelte/motion";
  import { motion, moveEase, still } from "./motion";
  import { ui, type Item, type Menu } from "../state/ui.svelte";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";

  let dialog = $state<HTMLDialogElement>();
  // Keep the dialog mounted during dismissal. Reopening reverses the same motion.
  let sheet = $state.raw<Menu | null>(null);
  const reveal = new Tween(0);
  function settle(target: number) {
    const distance = Math.abs(target - reveal.current);
    return reveal.set(target, { duration: still() ? 0 : motion.moveMs * distance, easing: moveEase });
  }
  $effect(() => {
    const next = ui.open;
    untrack(() => {
      if (next?.head) {
        if (!sheet || !reveal.target) void settle(1);
        sheet = next;
      } else if (sheet) {
        drag = undefined;
        void settle(0).then(() => {
          if (!ui.open?.head) {
            dialog?.close();
            sheet = null;
          }
        });
      }
    });
  });
  $effect(() => {
    if (!dialog) return;
    dialog.showModal();
    const page = document.getElementById("full") ?? document.querySelector<HTMLElement>(".shell");
    if (!page || still()) return;
    $effect(() => { page.style.scale = String(1 - 0.02 * reveal.current); });
    return () => { page.style.removeProperty("scale"); };
  });
  const close = () => (ui.open = null);
  // Only the grab area owns a drag. The list below it stays scrollable.
  let drag: { id: number; y: number; height: number } | undefined;
  function grab(e: PointerEvent) {
    if (!dialog || still() || !e.isPrimary || e.button !== 0 || !ui.open) return;
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    drag = { id: e.pointerId, y: e.clientY, height: dialog.offsetHeight };
    void reveal.set(reveal.current, { duration: 0 });
  }
  function follow(e: PointerEvent) {
    if (drag?.id !== e.pointerId) return;
    const change = (e.clientY - drag.y) / drag.height;
    drag.y = e.clientY;
    void reveal.set(Math.min(1, Math.max(0, reveal.current - change)), { duration: 0 });
  }
  function release(e: PointerEvent) {
    if (drag?.id !== e.pointerId) return;
    drag = undefined;
    if (e.type === "pointerup" && reveal.current < 0.65) close();
    else if (ui.open) void settle(1);
  }
  // The seal just pressed on: it is stamped down.
  let stamped = $state<Item>();
  /** A click on the backdrop, not on the sheet's own padding (both target the dialog). */
  function backdrop(e: MouseEvent) {
    const r = dialog!.getBoundingClientRect();
    if (e.target === dialog && (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom)) close();
  }
</script>

{#snippet row(it: Item)}
  <button
    class="group-row menu-item"
    disabled={it.disabled}
    onclick={() => ui.choose(it)}>{#if it.icon}<Icon name={it.icon} />{/if}<span class="words">{it.label}</span></button
  >
{/snippet}

{#snippet glyph(it: Item)}
  <button
    class="glyph quiet"
    class:on={it.lit}
    class:stamp={it === stamped && it.lit}
    aria-label={it.label}
    data-hint
    disabled={it.disabled}
    onclick={() => (stamped = ui.choose(it))}><Icon name={it.icon ?? "more-horiz"} /></button
  >
{/snippet}

{#if sheet}
<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<dialog class="menu sheet" bind:this={dialog} style:--reveal={reveal.current} inert={!ui.open?.head} oncancel={(e) => { e.preventDefault(); close(); }} onclick={backdrop} aria-label={sheet.head?.title}>
  <div class="grab" role="presentation" onpointerdown={grab} onpointermove={follow} onpointerup={release} onlostpointercapture={release}><span class="handle"></span></div>
  <header class="head">
    {#if sheet.head?.cover !== undefined}<span class="art"><Cover src={sheet.head?.cover || undefined} fallback={sheet.head?.fallback} /></span>{/if}
    <span class="words">
      <span class="title clip">{sheet.head?.title}</span>
      {#if sheet.head?.line}<span class="sub clip">{sheet.head?.line}</span>{/if}
    </span>
    {#each sheet.head?.glyphs ?? [] as it, i (i)}{@render glyph(it)}{/each}
  </header>
  {#if sheet.tools.length || sheet.head?.quality}<div class="tools"><span class="quality clip">{sheet.head?.quality ?? ""}</span>{#each sheet.tools as it, i (i)}{@render glyph(it)}{/each}</div>{/if}
  <div class="group">
    {#each sheet.groups.flat() as it, i (i)}{@render row(it)}{/each}
  </div>
</dialog>
{/if}

<style>
  .grab {
    touch-action: none;
    margin: -8px -16px -4px;
    padding: 8px 16px 4px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 4px 4px 12px;
  }
  .art {
    width: 52px;
    flex: none;
  }
  .words {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .title {
    font-size: 16px;
    line-height: 22px;
    font-weight: 600;
  }
  .group-row:disabled {
    opacity: 0.38;
  }
  .tools {
    display: flex;
    align-items: center;
    min-height: 48px;
    margin: -4px 0 8px;
    padding-left: 4px;
  }
  .quality {
    flex: 1;
    font-size: 14px;
    color: var(--ink2);
  }
</style>
