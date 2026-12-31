// The search, one for the top bar's field and the search page: the core's search session in the worker
// (`search_typed`, `search_showing`, `search_pick`). Every key is answered from the offline
// index at once, the server once the typing pauses; which answer still stands, its layout and its chips
// are the core's.
import { unpack } from "../records";
import { failure, type Failure } from "../errors";
import { ask, onPlayerUp, onRestart, stream } from "../rpc";
import { bound } from "./library.svelte";
import type { Found } from "./types";

export type Kind = "songs" | "albums" | "artists" | "playlists";
export type Item = { kind: Kind; at: number };
export type Line = { line: "top" } | { line: "head"; kind: Kind } | { line: "artist" | "album" | "playlist" | "song"; at: number } | { line: "all" };
/** What a plugin found, under its name. */
export type Group = Found & { plugin: string; title: string; preview: Line[] };
export type View = Found & {
  state: "blank" | "asking" | "failed" | "found" | "nothing";
  query: string;
  /** What each plugin found, below the answer whatever its state; none of them empty. */
  groups: Group[];
  preview: Line[];
  layout: { top: Item | null; sections: { kind: Kind; items: number[]; more: boolean }[] };
  kinds: Kind[];
  kind: Kind | null;
  /** The kinds the server has another page of, and the one on its way (the core's `more_to_load`). */
  moreToLoad: Kind[];
  loadingMore: Kind | null;
  libraryOnly: boolean;
  fallback: string | null;
};

export const search = $state<{ view: View | null; error?: Failure; recent: string[] }>({ view: null, recent: [] });
let request: { query: string } | undefined;
let timer: ReturnType<typeof setTimeout> | undefined;

/** What shows for the field's `text`: its answer, and until one comes the last there was, rather than nothing
 * at every key ([`View.query`] says whose it is). */
export function results(text: string) {
  return text.trim() || search.view?.state === "blank" ? search.view : null;
}

/** The index, the server's first matches and its full answer belong to the same edit, even when
 * the field returns to an earlier query. */
async function show(call: (part: (bytes: Uint8Array) => void) => Promise<Uint8Array>) {
  const edit = request;
  function apply(bytes: Uint8Array) {
    if (!edit || edit !== request) return;
    const v = unpack<View | null>(bytes);
    if (!v || v.query !== edit.query || v.state === "blank") return;
    if (v.state === "asking" && !v.kinds.length && !v.groups.length) return;
    search.view = v;
    search.error = undefined;
  }
  try {
    const got = await bound(() => call(apply));
    if (got) apply(got.value);
  } catch (e) {
    if (edit === request) {
      if (search.view?.query !== edit?.query) search.view = null;
      search.error = failure(e);
    }
  }
}

/** Another profile opened: no answer or scheduled search carries over. */
export function forgetSearch() {
  clearTimeout(timer);
  request = undefined;
  search.view = null;
  search.error = undefined;
  search.recent = [];
}

/** The field now holds `text`. The same query again asks nothing. */
export async function typed(text: string) {
  const query = text.trim();
  if (query === request?.query) return;
  const edit = { query };
  request = edit;
  clearTimeout(timer);
  if (!query) search.view = null;
  search.error = undefined;
  await show(() => ask("search_typed", text));
  if (edit !== request) return;
  if (!query) {
    const recent = await ask("search_history").catch(() => []);
    if (edit === request) search.recent = recent;
    return;
  }
  try {
    const ms = await ask("search_delay", query);
    if (edit === request) timer = setTimeout(() => void show((part) => stream("search_showing", [query], part)), ms);
  } catch (e) {
    if (edit === request) search.error = failure(e);
  }
}

const asked = () => request?.query;

/** Another worker took over, which holds no search: the one shown is asked of it, and its kind picked again. */
async function again() {
  const query = request?.query, kind = search.view?.kind ?? null;
  if (!query) return;
  request = undefined;
  await typed(query);
  if (kind && asked() === query) await pick(kind);
}
onPlayerUp(() => void again());
onRestart(() => void again());

/** Keep the current kind and replace the old matches in place after a playlist write. */
export function refreshPlaylistSearch() {
  const query = request?.query;
  if (!query || ![search.view, ...(search.view?.groups ?? [])].some((f) => f?.playlists.length)) return;
  request = { query };
  clearTimeout(timer);
  void show((part) => stream("search_showing", [query], part));
}

/** The plugins changed: the new search excludes the groups that went (null: it stays). */
export const pluginsChanged = (bytes: Uint8Array) => show(async () => bytes);

/** The kind picked nears the end of its list: the server's next page of it, if it has one. */
export function more() {
  const v = search.view;
  const kind = v?.kind;
  if (!kind || v.query !== request?.query || !v.moreToLoad.includes(kind) || v.loadingMore) return;
  void show((part) => stream("search_more_showing", [kind], part));
}

/** Kind chip `kind` picked, null for All. */
export async function pick(kind: Kind | null) {
  await show(() => ask("search_pick", kind));
}

/** The query in the field is worth keeping in the recent searches: it was sent, or acted on. */
export function remember() {
  const q = request?.query;
  if (q) void ask("search_remember", q).catch(() => {});
}

export async function forgetSearches() {
  await ask("search_forget").catch(() => {});
  search.recent = [];
}
