// The library as the pages read it: each page's read, done again on every visit and after every change
// (a playlist edited, a heart, another profile opened); the changes themselves are the core's.

import { tick, untrack } from "svelte";
import { failure, type Failure } from "../errors";
import { W } from "../words";
import * as rpc from "../rpc";
import { ask, ask as call, facts, onSaid } from "../rpc";
import { route } from "./route.svelte";

class Library {
  /** Edits made here and session changes invalidate the contents of every page. */
  edits = $state(0);

  /** Favorites changed, here or elsewhere. */
  get marks() {
    return seals.rev;
  }

  /** Favorites can also change the contents of a list. A plugin's Artists and Albums are the account's
   * subscriptions and saved releases. */
  get rev() {
    return this.edits + this.marks;
  }

  /** Another profile opened: no page shows what it read before. */
  opened = $state(0);

  /** Asks the server for a change (`{ kind, ... }`, crates/web pages.rs `Change`). */
  async change(c: Record<string, unknown>) {
    await ask("change", JSON.stringify(c));
    if (c.kind === "star") seals.rev++;
    else this.edits++;
  }

  /** The profile changed under the pages (a jam joined or left, another profile opened). */
  changed() {
    this.edits++;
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
  const changed = await ask<number>("imports_update_due").catch(() => 0);
  if (changed > 0) library.changed();
}
document.addEventListener("visibilitychange", () => !document.hidden && void syncImports());
rpc.onPlayerUp(() => !document.hidden && void syncImports());

/** Fills the open profile's offline index when it is empty or behind its server; the pages read again then.
 * The player's worker does it itself as it starts, and a folder's files are read once they are handed. */
export async function syncIndex() {
  if (!rpc.player) return;
  try {
    if (!(await ask("local_waits")) && (await ask<boolean>("sync_index"))) library.changed();
  } catch (e) {
    rpc.indexStopped(e);
  }
}

/** Marks changed here, on another device or when favorites were loaded again. */
const seals = $state({ rev: 0 });
onSaid((s) => {
  if (s.kind === "starred") seals.rev++;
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
  const before = call<string | undefined>("open_profile");
  const value = read();
  return Promise.all([before, value]).then(async ([b, v]) => ((await call<string | undefined>("open_profile")) === b ? { value: v } : null));
}

/** A page as read ([`reading`]). */
export type Reading<T> = { readonly data: T | undefined; readonly error: Failure | undefined; again(): void };

/** A page's read: `asks` names what the page shows, from its props (a plain value, its JSON the key), and
 * `reader` reads it. `data` is the answer to what `asks` names now, once in: an answer to another ask, or
 * read while another profile was open, is not shown, while one read again (every visit and change) stays
 * until the newer comes. What the reader reads besides (an order picked on the page) reads it again, the last answer kept meanwhile.
 * What the reader hands `shown` before its answer (a long playlist's first pages) shows until the answer comes.
 * Called while a component starts. */
export function reading<A, T>(top: string, asks: () => A, reader: (ask: A, shown: (part: T) => void) => Promise<T>): Reading<T> {
  const ask = $derived(asks());
  const key = $derived(JSON.stringify([library.opened, ask]));
  let data = $state.raw<{ key: string; data: T }>();
  let error = $state.raw<{ key: string; error: Failure }>();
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
    // What the page shows before its answer (`readShowing`), until the answer comes; none over an answer it
    // shows already, which one read again stands for until the newer comes.
    const had = untrack(() => data?.key === of);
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
      return data?.key === key ? data.data : undefined;
    },
    // One shown already stays, though the server could not be asked for a newer.
    get error() {
      return error?.key === key && data?.key !== key ? error.error : undefined;
    },
    /** Reads it again, after a failure or a change made on the page. */
    again() {
      error = undefined;
      tries++;
    },
  };
}

type CollectionOrder = { name: string; reversed: boolean; way: string; all: string[] };

/** Read the order and rows together, keeping the previous rows while the order changes. */
export function collections<T>(top: "all" | "playlists" | "genres", kind: "library" | "playlists" | "genres", rows: (order: CollectionOrder, shown: (rows: T[]) => void) => Promise<T[]>) {
  let order = $state.raw<CollectionOrder>();
  const menu = async (name?: string): Promise<CollectionOrder> => JSON.parse(await ask<string>("collection_order", kind, name));
  const page = reading(top, () => kind, async (_, shown: (part: { order: CollectionOrder; rows: T[] }) => void) => {
    const current = order ?? await menu();
    return { order: current, rows: await rows(current, (rows) => shown({ order: current, rows })) };
  });
  return {
    get data() { return page.data?.rows; },
    get order() { return page.data?.order; },
    get error() { return page.error; },
    again: page.again,
    async choose(name: string) { order = await menu(name); },
  };
}

/** An item a list shows a seal on, as its read gave it: its seal then (`starred`) and its record (`record`). */
type Sealable = { id: string; source: string | null | undefined; starred?: boolean; record?: boolean };

/** The seal of an item of `kind` a list shows (`items`), as the core has it: its read's, until the marks move
 * after it was first shown (`seals.rev`); then the items shown before the move are asked for once
 * (`seals`), and an answer a newer move outran is dropped. Nothing is asked while the marks stay. Called while
 * a component starts. */
export function sealed(kind: "song" | "album" | "artist" | "playlist", items: () => readonly Sealable[]): (x: Sealable) => boolean {
  /** The revision each item was first shown at, and the one its seal was last answered at. */
  const shownAt = new WeakMap<Sealable, number>();
  const answeredAt = new WeakMap<Sealable, number>();
  const answers = new WeakMap<Sealable, boolean>();
  /** Bumped by each answer kept: the seals draw again. */
  let answered = $state(0);
  $effect(() => {
    const rev = seals.rev;
    const shown = items();
    for (const x of shown) if (!shownAt.has(x)) shownAt.set(x, rev);
    const due = shown.filter((x) => shownAt.get(x)! < rev && answeredAt.get(x) !== rev);
    if (!due.length) return;
    let gone = false;
    const asked = due.map((x) => ({ id: x.id, source: x.source ?? null, record: !!x.record }));
    void ask<string>("seals", kind, JSON.stringify(asked)).then(
      (r) => {
        if (gone) return;
        (JSON.parse(r) as boolean[]).forEach((on, k) => {
          answers.set(due[k], on);
          answeredAt.set(due[k], rev);
        });
        answered++;
      },
      // The seals stay as read.
      () => {},
    );
    return () => {
      gone = true;
    };
  });
  return (x) => {
    void answered;
    return answers.get(x) ?? !!x.starred;
  };
}
