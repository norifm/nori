// The search, one for the top bar's field and the search page: the core's search session in the worker
// (`search_typed`, `search_ask`, `search_pick`, `search_narrow`). Every key is answered from the offline
// index at once, the server once the typing pauses; which answer still stands, its layout and its chips
// are the core's.
import { ask } from "../rpc";
import { bound } from "./library.svelte";
import type { Album, Artist, Playlist, Song } from "./types";

export type Kind = "songs" | "albums" | "artists" | "playlists";
export type Scope = "everything" | "library" | "providers";
export type Item = { kind: Kind; at: number };
export type Line = { line: "top" } | { line: "head"; kind: Kind } | { line: "artist" | "album" | "playlist" | "song"; at: number } | { line: "all" };
export type View = {
  state: "blank" | "asking" | "failed" | "found" | "nothing";
  query: string;
  artists: Artist[];
  albums: Album[];
  playlists: Playlist[];
  songs: Song[];
  preview: Line[];
  layout: { top: Item | null; sections: { kind: Kind; items: number[] }[] };
  kinds: Kind[];
  kind: Kind | null;
  scope: Scope;
  scopes: Scope[];
  fallback: string | null;
};

/** `profile`: the profile the view was read of, which a change made from it is for. */
export const search = $state<{ view: View | null; text: string; recent: string[]; profile: string | null }>({ view: null, text: "", recent: [], profile: null });
let timer: ReturnType<typeof setTimeout> | undefined;

/** The view `call` asks the worker for; none (stale, or read while another profile opened) changes
 * nothing. */
async function show(call: () => Promise<string>) {
  const got = await bound(() => call().catch(() => "null"));
  const v: View | null = got?.value ? JSON.parse(got.value) : null;
  if (v && got) [search.view, search.profile] = [v, got.profile];
}

/** Another profile opened: the search, its results and the text they answer go, so the same text typed
 * again is asked of the profile open now. */
export function forgetSearch() {
  clearTimeout(timer);
  [search.view, search.text, search.recent, search.profile] = [null, "", [], null];
}

/** The field now holds `text`. The same text again asks nothing. */
export async function typed(text: string) {
  if (text === search.text && search.view) return;
  search.text = text;
  clearTimeout(timer);
  await show(() => ask<string>("search_typed", text));
  const q = text.trim();
  if (!q) {
    search.recent = JSON.parse(await ask<string>("search_history").catch(() => "[]"));
    return;
  }
  const ms = await ask<number>("search_delay", q);
  if (search.text.trim() !== q) return;
  clearTimeout(timer);
  timer = setTimeout(() => void show(() => ask<string>("search_ask", q)), ms);
}

/** Kind chip `kind` picked, null for All. */
export async function pick(kind: Kind | null) {
  await show(() => ask<string>("search_pick", kind));
}

/** Scope chip `scope` tapped. */
export async function narrow(scope: Scope) {
  await show(() => ask<string>("search_narrow", scope));
}

/** The query in the field is worth keeping in the recent searches: it was sent, or acted on. */
export function remember() {
  const q = search.text.trim();
  if (q) void ask("search_remember", q).catch(() => {});
}

export async function forgetSearches() {
  await ask("search_forget").catch(() => {});
  search.recent = [];
}
