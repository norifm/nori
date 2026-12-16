// A cover's page, as Android's album, artist and playlist pages and its player wear one: the page decodes a
// small copy of the cover, the core works out its colors on the season's paper and the wash (`cover_look`).
// Midnight wears no cover colors: then there is none.
import { jamPicture } from "./jamCover";
import { ask } from "../rpc";
import { today } from "./theme.svelte";

const SIDE = 64;

/** The page colors, the player's dyed backdrop, the artist's undyed backdrop and the player sleeve's fade. */
export type CoverLook = { cover: string; vars: string; wash: ImageData | null; own: ImageData | null; melt: number };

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
export async function coverLook(src: string): Promise<CoverLook | null> {
  try {
    const blob = src.startsWith("nori-jam://")
      ? await jamPicture(src)
      : await fetch(src).then((answer) => answer.ok ? answer.blob() : null);
    if (!blob) return null;
    const bitmap = await createImageBitmap(blob, { resizeWidth: SIDE, resizeHeight: SIDE, resizeQuality: "medium" });
    const canvas = new OffscreenCanvas(SIDE, SIDE);
    const g = canvas.getContext("2d")!;
    g.drawImage(bitmap, 0, 0);
    bitmap.close();
    const rgba = new Uint8Array(g.getImageData(0, 0, SIDE, SIDE).data.buffer);
    const [json, wash, own] = await ask<[string | null, Uint8ClampedArray | null, Uint8ClampedArray | null]>("cover_look", rgba, SIDE, SIDE, ...today());
    if (!json) return null;
    const c = JSON.parse(json) as Colors;
    const vars = `--page:${c.page};--surface:${c.surface};--ink:${c.ink};--ink2:${c.ink2};--idle:${c.idle};--outline:${c.outline};--hair:${c.hair};--accent:${c.accent};--on-accent:${c.onAccent}`;
    const image = (px: Uint8ClampedArray | null) => (px && c.washSide ? new ImageData(new Uint8ClampedArray(px), c.washSide, c.washSide) : null);
    return { cover: src, vars, wash: image(wash), own: image(own), melt: c.melt };
  } catch {
    return null;
  }
}
