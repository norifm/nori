/** A wheel notch or the same distance on a trackpad. Leave zoom and sideways scrolling alone. */
export function wheel(node: HTMLElement, step: (steps: number) => void) {
  let remainder = 0;
  let last = 0;
  function scroll(e: WheelEvent) {
    if (e.ctrlKey || e.metaKey || e.shiftKey || !e.deltaY || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return;
    e.preventDefault();
    const dy = -e.deltaY;
    if (e.timeStamp - last > 250 || remainder * dy < 0) remainder = 0;
    last = e.timeStamp;
    remainder += dy;
    if (e.deltaMode !== WheelEvent.DOM_DELTA_PIXEL || Math.abs(remainder) >= 60) {
      step(Math.sign(remainder));
      remainder = 0;
    }
  }
  node.addEventListener("wheel", scroll, { passive: false });
  return { destroy: () => node.removeEventListener("wheel", scroll) };
}
