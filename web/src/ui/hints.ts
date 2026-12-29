// Keep supplementary words available to screen readers even while the hint is closed.
export function describedHint(description: string | undefined) {
  return { "data-hint": "", "aria-description": description };
}

// One hint for the whole shell, including controls in native dialogs. A bare data-hint
// follows the accessible description or name. Give it a value when the pointer needs different words.
export function startHints() {
  const hint = document.createElement("div");
  hint.className = "control-hint";
  hint.setAttribute("aria-hidden", "true");
  // The top layer escapes scrolling lists, transformed pills and dialog backdrops.
  hint.popover = "manual";
  let anchor: HTMLElement | null = null;
  let timer: number | undefined;
  let keyboard = false;
  const labels = new MutationObserver(show);
  const size = new ResizeObserver(place);

  function hide() {
    if (!anchor) return;
    clearTimeout(timer);
    labels.disconnect();
    size.disconnect();
    hint.remove();
    anchor = null;
  }

  function place() {
    if (!anchor || !anchor.getClientRects().length) return hide();
    const box = anchor.getBoundingClientRect();
    const { offsetWidth: width, offsetHeight: height } = hint;
    const above = box.top - height - 8;
    const below = box.bottom + 16;
    const player = anchor.closest("#bar, .mini, #full, .controls");
    const up = above >= 8 && (player || below + height > innerHeight - 8);
    const clamp = (n: number, max: number) => Math.max(8, Math.min(n, max - 8));
    hint.style.left = clamp(box.left + (box.width - width) / 2, innerWidth - width) + "px";
    hint.style.top = clamp(up ? above : below, innerHeight - height) + "px";
  }

  function show() {
    const label = anchor?.dataset.hint || anchor?.getAttribute("aria-description") || anchor?.getAttribute("aria-label");
    if (!anchor || !label || !anchor.matches("[data-hint]:not(:disabled)") || !anchor.isConnected) return hide();
    hint.textContent = label;
    if (!hint.isConnected) {
      (anchor.closest("dialog, .tinted") ?? document.body).append(hint);
      hint.showPopover?.();
      labels.observe(anchor, { attributeFilter: ["aria-label", "aria-description", "data-hint", "disabled"] });
      size.observe(anchor);
    }
    place();
  }

  function control(target: EventTarget | null) {
    return target instanceof Element ? target.closest<HTMLElement>("[data-hint]") : null;
  }

  document.addEventListener("pointerover", (e) => {
    const next = control(e.target);
    if (!next || next === control(e.relatedTarget) || e.pointerType === "touch" || e.buttons) return;
    hide();
    anchor = next;
    timer = window.setTimeout(show, 500);
  });
  document.addEventListener("pointerout", (e) => {
    if (anchor && control(e.target) === anchor && control(e.relatedTarget) !== anchor) hide();
  });
  window.addEventListener("pointerdown", () => {
    keyboard = false;
    hide();
  }, true);
  window.addEventListener("keydown", (e) => {
    keyboard = true;
    if (e.key === "Escape" && anchor) {
      if (hint.isConnected) {
        e.preventDefault();
        e.stopImmediatePropagation();
      }
      hide();
    }
  }, true);
  document.addEventListener("focusin", (e) => {
    if (!keyboard) return;
    hide();
    anchor = control(e.target);
    if (anchor) show();
  });
  document.addEventListener("focusout", (e) => {
    if (control(e.target) === anchor) hide();
  });
  window.addEventListener("blur", hide);
  window.addEventListener("scroll", (e) => {
    if (anchor && e.target instanceof Node && e.target.contains(anchor)) hide();
  }, true);
  window.addEventListener("resize", hide);
}
