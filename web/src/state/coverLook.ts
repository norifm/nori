// A cover's page, as Android's album, artist and playlist pages and its player wear one: the page decodes a
// small copy of the cover, the core works out its colors on the season's paper and the wash (`cover_look`).
// Midnight wears no cover colors: then there is none.
import { ask } from "../rpc";
import { today } from "./theme.svelte";

const SIDE = 64;

/** The page colors, the player's dyed backdrop, the artist's undyed backdrop and the player sleeve's fade. */
export type CoverLook = { cover: string; vars: string; wash: ImageData | null; own: ImageData | null; melt: number; panorama?: ImageData; portrait?: string };

type Colors = {
  page: string;
  surface: string;
  ink: string;
  ink2: string;
  idle: string;
  outline: string;
  hair: string;
  accent: string;
  onAccent: string;
  melt: number;
  washSide: number;
};

/** The look for the cover at `src`, or null when it cannot be read or the appearance wears none. */
export async function coverLook(src: string, portrait?: string, wide = true): Promise<CoverLook | null> {
  try {
    const answer = await fetch(portrait ?? src);
    if (!answer.ok) return null;
    const blob = await answer.blob();
    const bitmap = await createImageBitmap(blob, portrait ? {} : { resizeWidth: SIDE, resizeHeight: SIDE, resizeQuality: "medium" });
    const pixels = (width: number, height: number) => {
      const g = new OffscreenCanvas(width, height).getContext("2d")!;
      g.drawImage(bitmap, 0, 0, width, height);
      return new Uint8Array(g.getImageData(0, 0, width, height).data.buffer);
    };
    // A phone draws the original photo. Only a small sample needs to reach
    // the worker to match the paper beneath it to the same studio or stage.
    const scale = Math.min(1, (wide ? 800 : 96) / Math.max(bitmap.width, bitmap.height));
    const w = Math.max(1, Math.round(bitmap.width * scale));
    const h = Math.max(1, Math.round(bitmap.height * scale));
    const rgba = pixels(SIDE, SIDE);
    const photo = portrait ? pixels(w, h) : undefined;
    bitmap.close();
    const [json, wash, own, banner] = await ask<[string | null, Uint8ClampedArray | null, Uint8ClampedArray | null, Uint8ClampedArray?]>(
      "cover_look", rgba, SIDE, SIDE, ...today(), photo, w,
    );
    if (!json) return null;
    const c = JSON.parse(json) as Colors;
    const vars = `--page:${c.page};--surface:${c.surface};--ink:${c.ink};--ink2:${c.ink2};--idle:${c.idle};--outline:${c.outline};--hair:${c.hair};--accent:${c.accent};--on-accent:${c.onAccent}`;
    const image = (px: Uint8ClampedArray | null) => (px && c.washSide ? new ImageData(new Uint8ClampedArray(px), c.washSide, c.washSide) : null);
    const panorama = wide && banner ? new ImageData(new Uint8ClampedArray(banner), 2 * w) : undefined;
    return { cover: src, vars, portrait, panorama, wash: image(wash), own: image(own), melt: c.melt };
  } catch {
    return null;
  }
}

/** Adapt only sleeves that meet text. Sample the already loaded picture once.
 * Cross-origin artwork without canvas access keeps the default detail-preserving fade. */
export function feather(node: HTMLElement) {
  let version = 0;
  async function sample() {
    const current = ++version;
    const image = node.querySelector<HTMLImageElement>(".cover > img");
    if (!image?.naturalWidth || !image.complete || !image.currentSrc) return;
    const url = image.currentSrc;
    try {
      const g = new OffscreenCanvas(9, 9).getContext("2d")!;
      g.drawImage(image, 0, 0, 9, 9);
      const rgba = new Uint8Array(g.getImageData(0, 0, 9, 9).data.buffer);
      const s = await ask<number>("sleeve_softness", rgba);
      if (current !== version || image.currentSrc !== url || !Number.isFinite(s)) return;
      node.style.setProperty("--art-fade", `linear-gradient(to right, #000, rgb(0 0 0 / ${1 - .06*s}) 24%, rgb(0 0 0 / ${1 - .32*s}) 48%, rgb(0 0 0 / ${.82 - .40*s}) 64%, rgb(0 0 0 / ${.14 - .05*s}) 88%, transparent)`);
    } catch {
      // A server can permit displaying its image but forbid reading its pixels.
    }
  }
  function reset() {
    ++version;
    node.style.removeProperty("--art-fade");
  }
  node.addEventListener("error", reset, true);
  node.addEventListener("load", sample, true);
  void sample();
  return {
    destroy() {
      ++version;
      node.removeEventListener("load", sample, true);
      node.removeEventListener("error", reset, true);
    },
  };
}
