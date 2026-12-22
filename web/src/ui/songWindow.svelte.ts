/** Keep both ends for g/G, plus the focused row and its neighbors so arrows
 * and Tab still work after manual scrolling. Positions can outlive a filter. */
export function songPositions(count: number, start: number, end: number, focused: number) {
  const positions = new Set<number>();
  const add = (from: number, to: number) => {
    for (let i = Math.max(0, from); i < Math.min(count, to); i++) positions.add(i);
  };
  add(0, 2);
  add(start, end);
  add(focused - 1, focused + 2);
  add(count - 2, count);
  return [...positions].sort((a, b) => a - b);
}

/** Leave gaps the height of the offscreen songs in a long, equal-height list. */
export function songWindow(list: () => HTMLOListElement | undefined, length: () => number) {
  let start = $state(0);
  let end = $state(48);
  let height = $state(0);
  let focused = $state(-1);
  $effect(() => {
    const count = length();
    const node = list();
    const main = node?.closest("main");
    if (!count || !node || !main) return;

    const measure = () => {
      const step = node.firstElementChild?.getBoundingClientRect().height;
      if (!step) return;
      const top = main.getBoundingClientRect().top - node.getBoundingClientRect().top;
      const rows = Math.ceil(main.clientHeight / step) + 1;
      const at = Math.floor(top / step);
      height = step;
      // One viewport on either side keeps a page jump inside the drawn rows.
      start = Math.max(0, at - rows);
      end = Math.min(count, at + 2 * rows);
    };

    // Leaving the page can fire focusout while Svelte is removing the row.
    const focus = () => queueMicrotask(() => {
      if (!node.isConnected) return;
      const row = document.activeElement?.closest<HTMLElement>("li[data-at]");
      focused = row && node.contains(row) ? Number(row.dataset.at) : -1;
    });
    measure();
    focus();
    const observer = new ResizeObserver(measure);
    observer.observe(main);
    observer.observe(node);
    if (node.parentElement) observer.observe(node.parentElement);
    main.addEventListener("scroll", measure, { passive: true });
    node.addEventListener("focusin", focus);
    node.addEventListener("focusout", focus);
    return () => {
      observer.disconnect();
      main.removeEventListener("scroll", measure);
      node.removeEventListener("focusin", focus);
      node.removeEventListener("focusout", focus);
    };
  });

  const rows = $derived(length() ? songPositions(length(), start, end, focused) : undefined);
  return {
    get rows() { return rows; },
    gap(index: number) {
      if (!rows || !index) return null;
      const skipped = rows[index] - rows[index - 1] - 1;
      return skipped > 0 ? `${skipped * height}px` : null;
    },
  };
}
