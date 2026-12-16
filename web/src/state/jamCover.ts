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

// A player, its backdrop and a queue row often show the same art. Share the in-flight
// request and keep a small, session-scoped set of compressed images in memory.
const images = new Map<string, Promise<Blob | null>>();
export function jamPicture(address: string): Promise<Blob | null> {
  const cached = images.get(address);
  if (cached) return cached;
  const image = ask<Uint8Array | undefined>("jam_cover", address)
    .then((bytes) => bytes?.length ? new Blob([new Uint8Array(bytes)]) : null)
    .catch(() => null);
  images.set(address, image);
  void image.then((blob) => {
    if (!blob && images.get(address) === image) images.delete(address);
  });
  if (images.size > 24) images.delete(images.keys().next().value!);
  return image;
}

/** Ask for a thumbnail only once it scrolls into view. Never pass a jam address to the browser. */
export function jamCover(node: HTMLImageElement, address: string) {
  let disposed = false;
  let url: string | undefined;
  async function load() {
    try {
      const blob = await jamPicture(address);
      if (disposed || !blob) return;
      url = URL.createObjectURL(blob);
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
