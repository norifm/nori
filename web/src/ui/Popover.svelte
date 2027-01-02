<script lang="ts">
  // Every menu on a wide window (and a phone's menus about no one thing): one surface on the paper with a
  // hairline edge and no backdrop, beside the button that opened it or at the pointer, turned or moved to
  // stay inside the window. Its head (a song's cover, title and line, its seal beside them), the bare
  // glyphs on a line under it, then its rows, each a hairline from the next and each group a full line from
  // the next; the chosen one ticked. Its corners are the tile's; what sits in them is round by the tile's
  // corner less the inset (`--inner`). A click outside or Escape closes it.
  import { ui } from "../state/ui.svelte";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";
  import ProfileMark from "./ProfileMark.svelte";
  import type { Item } from "../state/ui.svelte";

  const m = $derived(ui.open!);
  const profiles = $derived(m.groups.some((g) => g.some((it) => it.mark)));
  let menu = $state<HTMLElement>();
  let place = $state("visibility:hidden");
  const EDGE = 8;
  // Placed once drawn: below a button and level with its right edge, or with its top left at the pointer;
  // turned up or left where the window ends. In a row marked `data-menu-row` (the queue's pills, in the
  // sidebar), from the button's left edge, as Android's, or at the row's end where that runs out of it.
  $effect(() => {
    if (!menu) return;
    const { width: w, height: h } = menu.getBoundingClientRect();
    const a = m.at;
    let x = a.point ? a.left : a.right - w;
    let y = a.point ? a.top : a.bottom + 4;
    if (a.point && x + w > innerWidth - EDGE) x = a.left - w;
    if (y + h > innerHeight - EDGE) y = a.point ? a.top - h : a.top - h - 4;
    if (a.rowEnd !== undefined) x = a.left + w > a.rowEnd ? a.rowEnd - w : a.left;
    x = Math.min(Math.max(EDGE, x), innerWidth - w - EDGE);
    y = Math.min(Math.max(EDGE, y), innerHeight - h - EDGE);
    place = `left:${x}px;top:${y}px`;
  });
  $effect(() => {
    const first = menu?.querySelector<HTMLElement>('[aria-checked="true"]') ?? menu?.querySelector<HTMLElement>("button:not(:disabled)");
    first?.focus({ preventScroll: true });
  });
  // The choices follow a row in a scrollable pane. Close if it scrolls out from under them.
  $effect(() => {
    const trigger = m.picker;
    if (!trigger) return;
    const scrolled = (e: Event) => {
      if ((e.target as Node).contains(trigger)) ui.open = null;
    };
    document.addEventListener("scroll", scrolled, true);
    return () => document.removeEventListener("scroll", scrolled, true);
  });
  // Opened from a modal dialog: drawn inside it, the only part of the page that takes input then, and
  // Escape closes the menu alone.
  $effect(() => {
    const dialog = m.at.within;
    if (!menu || !dialog) return;
    dialog.append(menu);
    const kept = (e: Event) => e.preventDefault();
    dialog.addEventListener("cancel", kept);
    return () => dialog.removeEventListener("cancel", kept);
  });
  const close = () => (ui.open = null);
  function escape(e: KeyboardEvent) {
    if (e.key !== "Escape") return;
    ui.open?.picker?.focus({ preventScroll: true });
    close();
  }
  // The seal just pressed on: it is stamped down.
  let stamped = $state<Item>();
</script>

<svelte:window onpointerdown={(e) => !menu?.contains(e.target as Node) && !m.picker?.contains(e.target as Node) && close()} onkeydown={escape} onhashchange={close} onresize={close} />

{#snippet row(it: Item)}
  <button
    class="popover-item menu-item"
    role={m.picker && it.chosen !== undefined ? "menuitemradio" : "menuitem"}
    aria-checked={m.picker ? it.chosen : undefined}
    disabled={it.disabled}
    class:profile={!!it.mark}
    onclick={() => { m.picker?.focus({ preventScroll: true }); ui.choose(it); }}
    >{#if it.mark}<ProfileMark icon={it.mark.icon} letter={it.mark.letter} kind={it.mark.kind} picture={it.mark.picture} side={30} /><span class="words"><span class="clip" class:in-use={it.chosen}>{it.label}</span>{#if it.line}<span class="sub clip">{it.line}</span>{/if}</span>{:else}{#if it.icon}<Icon name={it.icon} />{/if}<span class="clip">{it.label}</span>{/if}{#if it.chosen}<Icon name="check" />{/if}</button
  >
{/snippet}

{#snippet glyph(it: Item)}
  <button
    class="glyph quiet small"
    class:on={it.lit}
    class:stamp={it === stamped && it.lit}
    aria-label={it.label}
    data-hint
    disabled={it.disabled}
    onclick={() => (stamped = ui.choose(it))}><Icon name={it.icon ?? "more-horiz"} /></button
  >
{/snippet}

<div class="popover drop" class:picker={!!m.picker} class:wide={profiles} class:fit={!m.head && !m.tools.length && !profiles} role="menu" aria-label={m.head?.title} aria-labelledby={m.picker?.id} bind:this={menu} style={place}>
  {#if m.head}
    <div class="head">
      {#if m.head.cover !== undefined}<span class="art"><Cover src={m.head.cover || undefined} fallback={m.head.fallback} radius="var(--inner)" /></span>{/if}
      <span class="words"><span class="title clip">{m.head.title}</span>{#if m.head.line}<span class="sub clip">{m.head.line}</span>{/if}</span>
      {#each m.head.glyphs ?? [] as it, i (i)}{@render glyph(it)}{/each}
    </div>
  {/if}
  {#if m.tools.length || m.head?.quality}<div class="tools"><span class="quality clip">{m.head?.quality ?? ""}</span>{#each m.tools as it, i (i)}{@render glyph(it)}{/each}</div>{/if}
  {#each m.groups as g, n (n)}
    {#if n}<span class="split"></span>{/if}
    {#each g as it, i (i)}{@render row(it)}{/each}
  {/each}
</div>

<style>
  .drop {
    position: fixed;
    z-index: 70;
    width: 260px;
    max-height: calc(100vh - 16px);
    overflow-y: auto;
  }
  /* With profiles: the desktop's 300 px, each a 48 px line. */
  .drop.wide {
    width: 300px;
  }
  /* Choices or actions alone, as Android's popover: as wide as its rows, 160 to 280 px. */
  .drop.fit {
    width: max-content;
    min-width: 160px;
    max-width: 280px;
  }
  .picker .popover-item { min-height: 40px; }
  @media (pointer: coarse) {
    .picker .popover-item { min-height: 48px; }
  }
  .profile {
    min-height: 48px;
    gap: 10px;
  }
  .profile .words {
    gap: 1px;
  }
  .in-use {
    font-weight: 600;
  }
  .profile > :global(.icon:last-child) {
    color: var(--accent);
  }
  .head {
    position: relative;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 0 4px 6px 0;
    margin-bottom: 1px;
  }
  .head::after {
    content: "";
    position: absolute;
    left: -6px;
    right: -6px;
    bottom: 0;
    height: 1px;
    background: var(--line);
  }
  .art {
    width: 40px;
    flex: none;
  }
  .words {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .title {
    font-size: 15px;
    line-height: 20px;
    font-weight: 600;
  }
  .sub {
    font-size: 13px;
  }
  /* A full line between groups and under the glyphs, edge to edge as the head's. */
  .split,
  .tools {
    position: relative;
  }
  .split {
    display: block;
    height: 7px;
  }
  .split::after,
  .tools::after {
    content: "";
    position: absolute;
    left: -6px;
    right: -6px;
    top: 3px;
    height: 1px;
    background: var(--line);
  }
  .tools {
    display: flex;
    align-items: center;
    min-height: 36px;
    padding: 0 0 7px 10px;
  }
  .quality {
    flex: 1;
    font-size: 13px;
    color: var(--ink2);
  }
  .tools::after {
    top: auto;
    bottom: 3px;
  }
  .glyph.small {
    width: 36px;
    height: 36px;
  }
  .glyph.small :global(.icon) {
    width: 20px;
    height: 20px;
  }
</style>
