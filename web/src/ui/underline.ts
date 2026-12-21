// One accent underline that glides smoothly from the old selected chip to the new one,
// matching Android's SectionStrip and ChipRow across horizontal strips and wrapped grids.
import { tick } from "svelte";

type Rect = { x: number; y: number; w: number };
type Param = unknown | { key?: unknown; id?: string };

// Remember the last underline position for cross-route strips (such as Library tabs)
// so remounting on navigation still glides smoothly from the previous tab.
const remembered = new Map<string, Rect>();

function parse(param: Param): { id?: string } {
  if (param && typeof param === "object" && "id" in param) {
    const id = (param as { id?: unknown }).id;
    return typeof id === "string" ? { id } : {};
  }
  return {};
}

function measure(host: HTMLElement): Rect | null {
  const active = host.querySelector<HTMLElement>(
    '.chip.on:not(.toggle):not(.list-action), [role="tab"][aria-selected="true"]',
  );
  if (!active) return null;
  const hostBox = host.getBoundingClientRect();
  const chipBox = active.getBoundingClientRect();
  if (chipBox.width <= 0 || chipBox.height <= 0) return null;

  const span = active.querySelector<HTMLElement>(":scope > span");
  let left: number;
  let width: number;
  if (span && span.getBoundingClientRect().width > 0) {
    const labelBox = span.getBoundingClientRect();
    left = labelBox.left - hostBox.left + host.scrollLeft;
    width = labelBox.width;
  } else {
    const cs = getComputedStyle(active);
    const padStart = parseFloat(cs.paddingInlineStart) || 0;
    const padEnd = parseFloat(cs.paddingInlineEnd) || 0;
    left = chipBox.left + padStart - hostBox.left + host.scrollLeft;
    width = Math.max(0, chipBox.width - padStart - padEnd);
  }
  const top = Math.min(chipBox.bottom - 2, chipBox.top + chipBox.height / 2 + 10) - hostBox.top + host.scrollTop;
  return { x: left, y: top, w: width };
}

/** `use:underline={selected}` or `use:underline={{ key: selected, id: "library" }}`. */
export function underline(node: HTMLElement, param?: Param) {
  let { id } = parse(param);
  node.setAttribute("data-sliding-underline", "");
  const line = document.createElement("span");
  line.className = "selection-line";
  line.setAttribute("aria-hidden", "true");
  node.appendChild(line);

  let placed = false;

  const apply = (r: Rect) => {
    line.style.setProperty("--line-x", `${r.x}px`);
    line.style.setProperty("--line-y", `${r.y}px`);
    line.style.setProperty("--line-w", `${r.w}px`);
    line.style.opacity = r.w > 0 ? "1" : "0";
  };

  const sync = (animate: boolean) => {
    const r = measure(node);
    if (!r) {
      line.style.opacity = "0";
      return;
    }
    if (!placed && id && remembered.has(id)) {
      const prev = remembered.get(id)!;
      line.classList.remove("animate");
      apply(prev);
      void line.offsetWidth;
      line.classList.add("animate");
      apply(r);
      placed = true;
      remembered.set(id, r);
      return;
    }
    line.classList.toggle("animate", animate && placed);
    apply(r);
    placed = true;
    if (id) remembered.set(id, r);
  };

  const ro = new ResizeObserver(() => sync(false));
  ro.observe(node);
  const mo = new MutationObserver(() => sync(true));
  mo.observe(node, { attributes: true, subtree: true, attributeFilter: ["class", "aria-selected", "aria-checked", "aria-pressed", "aria-current"] });

  void tick().then(() => {
    sync(false);
    // Re-measure after fonts/choices grid finish settling on first mount.
    requestAnimationFrame(() => sync(false));
  });

  return {
    update(next?: Param) {
      id = parse(next).id;
      void tick().then(() => sync(true));
    },
    destroy() {
      ro.disconnect();
      mo.disconnect();
      line.remove();
      node.removeAttribute("data-sliding-underline");
    },
  };
}
