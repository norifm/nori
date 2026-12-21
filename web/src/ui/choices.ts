// A row of chips ([.choices]) laid out as Android's: on one line they share its width, the narrower ones
// widened to a common width; when their words don't fit on one line, a grid of equal columns, as few rows
// as fit (two of two, not three and one), else one to a line.

const GAP = 8;

/** How many equal columns chips this wide take in `room`, as few rows as fit: one to a line if none do. */
export function gridColumns(natural: number[], room: number, gap: number): number {
  if (natural.length === 0) return 1;
  const widest = Math.max(...natural);
  for (let rows = 2; rows <= natural.length; rows++) {
    const columns = Math.ceil(natural.length / rows);
    if (columns > 1 && natural.length % columns === 1) continue;
    if (widest <= (room - gap * (columns - 1)) / columns) return columns;
  }
  return 1;
}

/** `use:choices={words}`: the chips' words, for a new language to lay them out again. */
export function choices(row: HTMLElement, _words?: unknown) {
  row.classList.add("fitted");
  const fit = () => {
    const chips = [...row.children].filter((c): c is HTMLElement => !c.classList.contains("selection-line"));
    row.style.gridTemplateColumns = `repeat(${chips.length}, max-content)`;
    const natural = chips.map((c) => c.offsetWidth);
    const room = row.clientWidth;
    row.style.gridTemplateColumns =
      natural.reduce((a, b) => a + b, 0) + GAP * (chips.length - 1) <= room
        ? `repeat(${chips.length}, minmax(max-content, 1fr))`
        : `repeat(${gridColumns(natural, room, GAP)}, minmax(0, 1fr))`;
  };
  const seen = new ResizeObserver(fit);
  seen.observe(row);
  fit();
  return { update: fit, destroy: () => seen.disconnect() };
}
