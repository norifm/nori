import { tick } from "svelte";

/** Reveal the selected tab after navigation or a resize without scrolling the page underneath. */
export function revealTab(strip: HTMLElement, _selection: unknown) {
  function reveal() {
    const active = strip.querySelector('[aria-selected="true"]');
    if (!active) return;
    const box = active.getBoundingClientRect();
    const row = strip.getBoundingClientRect();
    const gutter = parseFloat(getComputedStyle(strip).paddingInlineStart);
    if (box.left < row.left + gutter) strip.scrollLeft += box.left - row.left - gutter;
    else if (box.right > row.right - gutter) strip.scrollLeft += box.right - row.right + gutter;
  }
  const resize = new ResizeObserver(reveal);
  resize.observe(strip);
  return { update: () => void tick().then(reveal), destroy: () => resize.disconnect() };
}
