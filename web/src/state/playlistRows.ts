import type { Playlist, Song } from "./types";
import type { player } from "./player.svelte";

type Page = { profile: string; playlist: Playlist; songs: Song[]; filling: boolean };
export type SongOrder = { name: string; reversed: boolean; own: boolean; way: string; all: string[]; places: number[] };
export type Ordered = { of: Song[]; order?: SongOrder; rows: Song[] };

/** A refresh and a sort choice both replace the order in flight. Only the latest answer may draw,
 * but a queue press keeps the page and order it asked for even if the listener leaves. */
export function playlistRows(
  orderOf: (playlist: Playlist, songs: Song[], pick?: string) => Promise<Ordered>,
  show: (ordered?: Ordered) => void,
  queue: Pick<typeof player, "enqueue" | "queuePlaylist">,
  opened: () => number,
) {
  let current: { page: Page; answer: Promise<Ordered>; opening: number } | undefined;

  async function load(page?: Page, pick?: string) {
    if (!page) {
      current = undefined;
      return show(undefined);
    }
    const answer = orderOf(page.playlist, page.songs, pick);
    current = { page, answer, opening: opened() };
    const ordered = await answer;
    if (current?.answer === answer) show(ordered);
  }

  async function enqueue() {
    if (!current) return;
    const { page, answer, opening } = current;
    const { rows, order } = await answer;
    if (opening !== opened()) return;
    if (page.filling) return queue.queuePlaylist(page.playlist, page.profile, order);
    if (rows.length) return queue.enqueue(rows, false, page.profile);
  }

  return { load, enqueue };
}
