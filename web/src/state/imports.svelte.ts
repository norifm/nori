// The import under way, apart from its review page (pages/Import.svelte) so its songs go on being looked
// for, a page at a time, while another page shows: a link the core reads, or a list a picked file held.

import { pack, unpack } from "../records";
import { ask } from "../rpc";
import { library } from "./library.svelte";
import type { ImportList, LinkRead, Playlist, Song } from "./types";
import { ui } from "./ui.svelte";
import { W } from "../words";

export type ImportAsked = { link: string } | { list: ImportList };

/** A song a sync of an imported playlist could not find: its place in what the import keeps, and its entry. */
export type ImportAsk = { at: number; entry: ImportList["songs"][number] };

/** What one song of the list became: still looked for, the song standing for it, none found, left out. */
export type Pick = { kind: "looking" } | { kind: "found"; song: Song } | { kind: "missing" } | { kind: "leftOut" };

/**
 * The import open: the list once read, whether Spotify gave only part of it, what each song became,
 * about how many seconds looking for the rest takes (`m3u::import_seconds_left`), and why it failed; or
 * the songs a sync of an imported playlist could not find (`answering`), to choose songs for.
 */
export const imports = $state<{
  asked: ImportAsked | null;
  list: ImportList | null;
  cut: boolean;
  picks: Pick[];
  secondsLeft: number | null;
  error: string | undefined;
  answering: { playlist: Playlist; asked: ImportAsk[] } | null;
}>({ asked: null, list: null, cut: false, picks: [], secondsLeft: null, error: undefined, answering: null });

/** Counts the imports opened: a newer one ends the older one's looking. */
let serial = 0;

/** Opens the import of `asked` in place of any other, and looks for its songs. */
export async function importOpen(asked: ImportAsked) {
  const mine = ++serial;
  const opened = library.opened;
  Object.assign(imports, { asked, list: null, cut: false, picks: [], secondsLeft: null, error: undefined, answering: null });
  const current = () => mine === serial && opened === library.opened;
  try {
    let read: ImportList;
    if ("link" in asked) {
      const got = unpack(await ask("playlist_link_read", asked.link)) as LinkRead;
      if (!current()) return;
      if (got.kind !== "list") return void (imports.error = W.linkUnread(got.kind));
      [read, imports.cut] = [got.list, got.cut];
    } else read = asked.list;
    imports.list = read;
    imports.picks = read.songs.map(() => ({ kind: "looking" }));
    const started = performance.now();
    // Matching advances through the same list. Only play and enqueue transfer their input buffers.
    const songs = pack(read.songs);
    let from: number | null = 0;
    while (from !== null && current()) {
      const at: number = from;
      const page = unpack<{ found: (Song | null)[]; next: number | null }>(await ask("playlist_link_match", songs, at));
      if (!current()) return;
      page.found.forEach((song, i) => {
        imports.picks[at + i] = song ? { kind: "found", song } : { kind: "missing" };
      });
      const remaining = await ask("import_seconds_left", at + page.found.length, imports.picks.length, performance.now() - started);
      if (current()) imports.secondsLeft = remaining ?? null;
      from = page.next;
    }
  } catch (e) {
    if (!current()) return;
    // What was found and chosen stays; the rest is as good as not found.
    if (imports.picks.some((p) => p.kind !== "looking")) {
      imports.picks = imports.picks.map((p) => (p.kind === "looking" ? { kind: "missing" } : p));
      ui.say(W.pageFailed(e));
    } else imports.error = W.pageFailed(e);
  }
}

/** The songs a sync of `playlist` could not find (`asked`), each not found, to choose songs for. */
export function importMissed(playlist: Playlist, asked: ImportAsk[]) {
  serial++;
  const list = { name: playlist.name, songs: asked.map((a) => a.entry) };
  Object.assign(imports, { asked: { list }, list, cut: false, picks: asked.map(() => ({ kind: "missing" })), secondsLeft: null, error: undefined, answering: { playlist, asked } });
}

/** Song `i` takes `song`, or is left out. */
export function importChoose(i: number, song: Song | null) {
  if (i in imports.picks) imports.picks[i] = song ? { kind: "found", song } : { kind: "leftOut" };
}

/** The import is over: made a playlist, or another profile opened. */
export function importClose() {
  serial++;
  Object.assign(imports, { asked: null, list: null, cut: false, picks: [], secondsLeft: null, error: undefined, answering: null });
}
