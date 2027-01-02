import type { Kept, Playlist } from "./types";

// What the keys treat as a page's items (shortcuts.svelte.ts), and where Back finds the one they had
// (route.svelte.ts): an album's, artist's, playlist's, mix's or folder's mark, a song's row, a genre's or a
// decade's line, a folder of the tree; and anything a page marks so.
export const ITEM = "[data-item], .songs li > .play, .lines a, [data-key-item]";

/** The glyph standing in for a cover that is missing. */
export const PLACEHOLDER = { song: "music-note", album: "music-note", artist: "user", playlist: "playlist", mix: "sparks" } as const;

/** How many songs playlist `p` says it holds. A provider's 0 stands for a count it gives only once opened. */
export const knownCount = (p: Playlist) => (p.songCount || !p.remote ? (p.songCount ?? undefined) : undefined);

/** The address shared by the item's menu and its keyboard shortcuts (see itemHref). */
export function itemOf(target: EventTarget | null) {
  if (!(target instanceof Element)) return;
  const node = target.closest("[data-item], a[href^='#/']");
  if (!(node instanceof HTMLElement)) return;
  const [kind, id, at] = (node.dataset.item ?? node.getAttribute("href")?.slice(2) ?? "").split("/");
  if (!id || (kind !== "folder" && kind !== "album" && kind !== "artist" && kind !== "playlist" && kind !== "mix")) return;
  const kept: Kept = kind !== "folder" && at === "~" ? { source: null, mixed: true } : { source: at ? decodeURIComponent(at) : null };
  return { node, kind, id: decodeURIComponent(id), kept } as const;
}
