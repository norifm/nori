import type { player } from "./player.svelte";
import type { Song } from "./types";

export type SongRows = { songs: Song[]; kind?: string; id?: string; source?: string | null; one?: boolean };

/** A menu stays open when removing a favorite refreshes the list. Keep the row's
 * original list and position for Play, even if another song takes its place. */
export function rowPlay(target: Pick<typeof player, "play">, { songs, kind, id, source, one }: SongRows, index: number) {
  return () => target.play(one ? [songs[index]] : songs, one ? 0 : index, false, kind, id, source);
}
