// Covers shared between the page, its colors and system media controls. The worker reads
// Jam and folder artwork. Public shares have signed image URLs that can expire between reads.
import { ask } from "../rpc";

export const sharePicture = (address: string) => /^https?:\/\/[^?#]+\/share\/img\//i.test(address);
export const held = (address: string) => /^nori-(jam|file):/.test(address) || sharePicture(address);

// A jam has a small number of simultaneous reads, and a file is read on the thread that also plays.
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

/** A transferred picture usually owns the entire buffer. Preserve the bounds of a subarray. */
export function pictureBlob(bytes: Uint8Array, type = "") {
  const { buffer } = bytes;
  return new Blob([buffer instanceof ArrayBuffer && buffer.byteLength === bytes.byteLength ? buffer : bytes.slice()], { type });
}

async function picture(address: string) {
  if (sharePicture(address)) {
    const response = await fetch(address, { credentials: "omit", signal: AbortSignal.timeout(15000) });
    if (!response.ok) return null;
    const blob = await response.blob();
    // Only make object URLs on this origin for raster pictures.
    return /^image\/(jpeg|png|webp|gif|avif)$/i.test(blob.type) && blob.size ? blob : null;
  }
  const bytes = await ask("held_cover", address);
  return bytes?.length ? pictureBlob(bytes) : null;
}

// A player, its backdrop and a queue row often show the same art. Share the in-flight
// request and keep a small, session-scoped set of compressed images in memory.
const maxShareBytes = 1024 * 1024; // Keep at most 1 MiB per public picture after display.
const images = new Map<string, Promise<Blob | null>>();
export function heldPicture(address: string): Promise<Blob | null> {
  const cached = images.get(address);
  if (cached) return cached;
  const image = picture(address).catch(() => null);
  images.set(address, image);
  void image.then((blob) => {
    if ((!blob || (sharePicture(address) && blob.size > maxShareBytes)) && images.get(address) === image) images.delete(address);
  });
  if (images.size > 24) images.delete(images.keys().next().value!);
  return image;
}

/** Asks for the picture only once it scrolls into view. */
export function heldCover(node: HTMLImageElement, address: string) {
  let disposed = false;
  let url: string | undefined;
  async function load() {
    try {
      const blob = await heldPicture(address);
      if (disposed) return;
      if (blob) {
        url = URL.createObjectURL(blob);
        node.src = url;
      } else if (sharePicture(address)) {
        // A server can allow display without allowing the browser to read the bytes.
        node.src = address;
      } else return;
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
