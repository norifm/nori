// The library as the pages read it: each page's read, done again on every visit and after every change
// (a playlist edited, a heart, another profile opened); the changes themselves are the core's.

import { pack, same, unpack } from "../records";
import { tick, untrack } from "svelte";
import { failure, type Failure } from "../errors";
import { W } from "../words";
import * as rpc from "../rpc";
import { ask, facts, latest, onSaid, read, type Pages } from "../rpc";
import { route } from "./route.svelte";
import type { ImportAsk, Pick } from "./imports.svelte";
import type { ImportList, PlaylistAt, SongAt } from "./types";

/** The edits accepted by crates/web's pages::Change. */
export type PlaylistChange =
  | { kind: "createPlaylist"; name: string; songs: SongAt[] }
  | { kind: "importPlaylist"; name: string; link: string | null; list: ImportList; picks: Pick[] }
  | { kind: "importAnswer"; playlist: PlaylistAt; asked: ImportAsk[]; picks: Pick[] }
  | { kind: "addToPlaylist"; playlist: PlaylistAt; songs: SongAt[] }
  | { kind: "editPlaylist"; playlist: PlaylistAt; songIds: string[]; index: number; edit: "Remove" | "MoveUp" | "MoveDown" }
  | { kind: "movePlaylistSong"; playlist: PlaylistAt; songIds: string[]; from: number; to: number }
  | { kind: "deletePlaylist"; playlist: PlaylistAt };
export type StationChange = { kind: "createStation"; name: string; url: string } | { kind: "deleteStation"; id: string; source?: string };
export type Starrable = "song" | "album" | "artist" | "playlist";
type Star = { kind: "star"; what: Starrable; id: string; source?: string; on: boolean };

class Library {
  /** Edits made here and session changes invalidate the contents of every page. */
  edits = $state(0);

  /** Filter choices also depend on the offline index. */
  indexed = $state(0);

  /** Favorites changed, here or elsewhere. */
  marks = $state(0);

  /** Favorites can also change the contents of a list. A plugin's Artists and Albums are the account's
   * subscriptions and saved releases. */
  get rev() {
    return this.edits + this.marks;
  }

  /** Another profile opened: no page shows what it read before. */
  opened = $state(0);

  /** Asks the server for a change (`{ kind, ... }`, crates/web pages.rs `Change`). */
  async change(c: PlaylistChange | StationChange | Star) {
    await ask("change", pack(c));
    if (c.kind === "star") this.marks++;
    else this.edits++;
  }

  /** The profile changed under the pages (a jam joined or left, another profile opened). */
  changed() {
    this.edits++;
  }

  indexChanged() {
    this.indexed++;
    this.changed();
  }

  /** Another profile is open: the pages read themselves again, showing nothing of the last one's meanwhile.
   * Part of [`switched`]'s one step. */
  switched() {
    this.opened++;
    this.edits++;
  }
}

export const library = new Library();

/** Imported playlists not synced for a day are, while the page is in sight (`imports_update_due`): at a
 * profile's opening and as the page comes back into sight; the pages read again if any changed. */
export async function syncImports() {
  // By the player's worker, which stays: looking for many songs takes minutes, and the one before it would hold
  // up every page and Play until it ended.
  if (!rpc.player) return;
  const changed = await ask("imports_update_due").catch(() => 0);
  if (changed > 0) library.changed();
}
document.addEventListener("visibilitychange", () => !document.hidden && void syncImports());
rpc.onPlayerUp(() => !document.hidden && void syncImports());

/** Fills the open profile's offline index when it is empty or behind its server; the pages read again then.
 * Start on the worker that stays. A scan on the first worker would delay the handoff or be cut short. */
export async function syncIndex() {
  if (!rpc.player) return;
  try {
    if (!(await ask("local_waits")) && (await ask("sync_index"))) library.indexChanged();
  } catch (e) {
    rpc.indexStopped(e);
  }
}

rpc.onPlayerUp(syncIndex);

/** Marks changed here, on another device or when favorites were loaded again. */
onSaid((s) => {
  if (s.kind === "starred") library.marks++;
});

let firstDrawn: () => void;
/** The first page drew: the player module loads after it. */
export const drawn = new Promise<void>((r) => (firstDrawn = r));

/** A read finished or the page drew its waiting state before it could start a read. */
export async function shown(top: string = route.top, error?: string) {
  await tick();
  firstDrawn();
  facts.page = top;
  if (error) facts.pageError = error;
  else delete facts.pageError;
}

/** `read`, started at once: null when another profile opened meanwhile, so what it read is no one's. `read` is called before anything here waits, so what it reads of a page's
 * state before its own first wait is tracked by the effect calling this, as a page's reader must be. */
export function bound<T>(read: () => Promise<T>): Promise<{ value: T } | null> {
  // Asked before `read` asks anything, so the worker answers it first.
  const before = ask("open_profile");
  const value = read();
  return Promise.all([before, value]).then(async ([b, v]) => ((await ask("open_profile")) === b ? { value: v } : null));
}

/** A page as read ([`reading`]). */
export type Reading<T> = { readonly data: T | undefined; readonly error: Failure | undefined; again(): void };

/** A page's read: `asks` names what the page shows, from its props (compared by value), and
 * `reader` reads it. `data` is the answer to what `asks` names now, once in: an answer to another ask, or
 * read while another profile was open, is not shown, while one read again (every visit and change) stays
 * until the newer comes. What the reader reads besides (an order picked on the page) reads it again, the last answer kept meanwhile.
 * What the reader hands `shown` before its answer (a long playlist's first pages) shows until the answer comes.
 * Called while a component starts. */
export function reading<A, T>(top: string, asks: () => A, reader: (ask: A, shown: (part: T) => void) => Promise<T>): Reading<T> {
  const ask = $derived(asks());
  const key = $derived({ opened: library.opened, ask });
  let data = $state.raw<{ key: typeof key; data: T }>();
  let error = $state.raw<{ key: typeof key; error: Failure }>();
  /** Counts the page's own tries after a failure. */
  let tries = $state(0);
  $effect(() => {
    void route.visit;
    // What an album, an artist or a playlist holds doesn't change with favorites: their own seals and their
    // songs' update in place (`sealed`). Lists still refresh their membership.
    const sealsOnly = top === "album" || top === "artist" || top === "playlist";
    void (sealsOnly ? library.edits : library.rev);
    const marks = untrack(() => library.marks);
    void tries;
    const of = key;
    let gone = false;
    // What the page shows before its answer (`read`), until the answer comes; none over an answer it
    // shows already, which one read again stands for until the newer comes.
    const had = untrack(() => same(data?.key, of));
    const shownPart = (part: T) => {
      if (gone || had) return;
      data = { key: of, data: part };
      void shown(top);
    };
    bound(() => reader(ask, shownPart)).then(
      (got) => {
        if (gone || !got) return;
        data = { key: of, data: got.value };
        error = undefined;
        void shown(top);
        // A heart pressed while it was read may not be in it, and its items are too new to be asked for (`sealed`).
        if (sealsOnly && library.marks !== marks) tries++;
      },
      (e) => {
        if (gone) return;
        error = { key: of, error: failure(e) };
        void shown(top, W.pageFailed(error.error));
      },
    );
    return () => {
      gone = true;
    };
  });
  return {
    get data() {
      return same(data?.key, key) ? data?.data : undefined;
    },
    // One shown already stays, though the server could not be asked for a newer.
    get error() {
      return same(error?.key, key) && !same(data?.key, key) ? error?.error : undefined;
    },
    /** Reads it again, after a failure or a change made on the page. */
    again() {
      error = undefined;
      tries++;
    },
  };
}

/** A page whose read needs no further work. */
export function libraryPage<const P extends rpc.PageRequest>(top: string, page: () => P) {
  return reading(top, page, read<P>);
}

export type PageAction = "Update" | "AddToQueue" | "InstantMix" | "Share";

/** Attach the actions to each distinct page once. Rust confirms the last streamed page with an empty reply. */
export function detailPage<const P extends rpc.DetailRequest>(address: () => P, beside?: () => void) {
  type Part = Pages[P["kind"]];
  type Shown = Part & { marks: number; tools: PageAction[] };
  return reading(untrack(address).kind, address, async (at, shown: (part: Shown) => void) => {
    const marks = untrack(() => library.marks);
    beside?.();
    const withTools = async (part: Part): Promise<Shown> => {
      const n = part.songs.length;
      const tools = "album" in part ? await ask("page_actions", "Album", n, null, null, !part.album.remote)
        : "artist" in part ? await ask("page_actions", "Artist", n, at.id)
        : await ask("page_actions", "Playlist", n, at.id, part.imported && !!part.playlist.editable, !at.mixed && !part.playlist.remote);
      return { ...part, marks, tools: unpack<PageAction[]>(tools) };
    };
    let last: { part: Part; page: Promise<Shown> } | undefined;
    const final = await read(at, (part) => {
      const page = withTools(part);
      last = { part, page };
      void page.then((p) => last?.part === part && shown(p), () => {});
    });
    if (last?.part === final) return last.page;
    last = undefined;
    return withTools(final);
  });
}

export type CollectionOrder = { name: string; reversed: boolean; way: "up" | "down" | ""; all: string[] };

export async function collectionOrder(kind: "songs" | "artists" | "library" | "playlists" | "genres", name?: string): Promise<CollectionOrder> {
  return unpack(await ask("collection_order", kind, name));
}

/** Read the order and rows together, keeping the previous rows while the order changes. */
export function collections<const P extends { kind: "library"; seed: number } | { kind: "playlists" | "genres" }>(request: P) {
  const { kind } = request;
  let order = $state.raw<CollectionOrder>();
  const page = reading(kind === "library" ? "all" : kind, () => kind, async (_, shown: (part: { order: CollectionOrder; rows: Pages[P["kind"]] }) => void) => {
    const current = order ?? await collectionOrder(kind);
    const sorted = { ...request, sort: current.name, reversed: current.reversed };
    const rows = await read<P>(sorted, (rows) => shown({ order: current, rows }));
    return { order: current, rows };
  });
  return {
    get data() { return page.data?.rows; },
    get order() { return page.data?.order; },
    get error() { return page.error; },
    again: page.again,
    async choose(name: string) { order = await collectionOrder(kind, name); },
  };
}

/** An item a list shows a seal on, as its read gave it: its seal then (`starred`) and its record (`record`). */
type Sealable = { id: string; source: string | null | undefined; starred?: boolean; record?: boolean };

/** The seal of an item of `kind` a list shows (`items`), as the core has it: its read's, until the marks move
 * after it was first shown (`library.marks`); then the items shown before the move are asked for once
 * (`seals`), and an answer a newer move outran is dropped. Nothing is asked while the marks stay. Called while
 * a component starts. */
export function sealed(kind: Starrable, items: () => readonly Sealable[]): (x: Sealable) => boolean {
  /** Revision of the initial page or the most recent answer for this item. */
  const revision = new WeakMap<Sealable, number>();
  const answers = new WeakMap<Sealable, boolean>();
  /** Bumped by each answer kept: the seals draw again. */
  let answered = $state(0);
  $effect(() => {
    const rev = library.marks;
    const due = items().filter((x) => {
      const known = revision.get(x);
      if (known === undefined) revision.set(x, rev);
      return known !== undefined && known < rev;
    });
    if (!due.length) return;
    const asked = due.map((x) => ({ id: x.id, source: x.source ?? null, record: !!x.record }));
    return latest(ask("seals", kind, pack(asked)), (r) => {
      r.forEach((on, k) => {
        answers.set(due[k], !!on);
        revision.set(due[k], rev);
      });
      answered++;
    }, () => {}); // On failure keep the seals as read.
  });
  return (x) => {
    void answered;
    return answers.get(x) ?? !!x.starred;
  };
}
