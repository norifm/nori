import { ask } from "../rpc";

// A jam has a small number of simultaneous reads. Leave room for navigation and search.
const queue = new Set<() => Promise<void>>();
let active = 0;
function pump() {
  while (active < 3 && queue.size) {
    const next = queue.values().next().value!;
    queue.delete(next);
    active++;
    void next().finally(() => {
      active--;
      pump();
    });
  }
}

/** Ask for a thumbnail only once it scrolls into view. Never pass a jam address to the browser. */
export function jamCover(node: HTMLImageElement, address: string) {
  let disposed = false;
  let url: string | undefined;
  async function load() {
    try {
      const bytes = await ask<Uint8Array | undefined>("jam_cover", address);
      if (disposed || !bytes?.length) return;
      url = URL.createObjectURL(new Blob([new Uint8Array(bytes)]));
      node.src = url;
      node.hidden = false;
    } catch {
      // The note underneath remains visible when the guest leaves or the host has no art.
    }
  }
  const visible = new IntersectionObserver((entries) => {
    if (disposed || !entries.some((e) => e.isIntersecting)) return;
    visible.disconnect();
    queue.add(load);
    pump();
  });
  visible.observe(node.parentElement!);
  return {
    destroy() {
      disposed = true;
      visible.disconnect();
      queue.delete(load);
      if (url) URL.revokeObjectURL(url);
    },
  };
}
