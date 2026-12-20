import { tick } from "svelte";

/** Reveal the selected tab after navigation or a resize without scrolling the page underneath. */
export function revealTab(strip: HTMLElement, _selection: unknown) {
  function edges() {
    strip.toggleAttribute("data-fade-start", strip.scrollLeft > 1);
    strip.toggleAttribute("data-fade-end", strip.scrollLeft + strip.clientWidth < strip.scrollWidth - 1);
  }
  function wheel(e: WheelEvent) {
    if (e.ctrlKey || e.metaKey || e.shiftKey || e.deltaX || !e.deltaY || !e.cancelable) return;
    const before = strip.scrollLeft;
    const unit = e.deltaMode === WheelEvent.DOM_DELTA_LINE ? 16 : e.deltaMode === WheelEvent.DOM_DELTA_PAGE ? strip.clientWidth : 1;
    strip.scrollLeft += e.deltaY * unit;
    // At the end of the row a mouse wheel should still scroll the page.
    if (before !== strip.scrollLeft) e.preventDefault();
  }
  function reveal() {
    const active = strip.querySelector('[aria-selected="true"]');
    if (!active) return edges();
    const box = active.getBoundingClientRect();
    const row = strip.getBoundingClientRect();
    const gutter = parseFloat(getComputedStyle(strip).paddingInlineStart);
    if (box.left < row.left + gutter) strip.scrollLeft += box.left - row.left - gutter;
    else if (box.right > row.right - gutter) strip.scrollLeft += box.right - row.right + gutter;
    edges();
  }
  const resize = new ResizeObserver(reveal);
  resize.observe(strip);
  strip.addEventListener("scroll", edges, { passive: true });
  strip.addEventListener("wheel", wheel, { passive: false });
  return {
    update: () => void tick().then(reveal),
    destroy() {
      resize.disconnect();
      strip.removeEventListener("scroll", edges);
      strip.removeEventListener("wheel", wheel);
    },
  };
}
