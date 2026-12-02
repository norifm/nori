// The library as the pages read it: each page's read, done again on every visit and after every change
// (a playlist edited, a heart, another profile opened); the changes themselves are the core's.

import { tick } from "svelte";
import { failure, type Failure } from "../errors";
import { W } from "../words";
import { ask, ask as call, facts, onSaid } from "../rpc";
import { route } from "./route.svelte";
import type { Kept } from "./types";

class Library {
  /** Bumped by every change: the pages read themselves again. */
  rev = $state(0);

  /** Another profile opened: no page shows what it read before, and a change made from it goes nowhere. */
  opened = $state(0);

  /** The profile the pages show (the worker's `open_profile`), which a change made from them is for;
   * undefined while another opens, when nothing that changes the library is offered. */
  shown = $state<string | null | undefined>(undefined);

  /** Learns the profile open now, for `shown`; a later opening outranks it. */
  async learn() {
    const at = this.opened;
    const profile = (await call<string | undefined>("open_profile")) ?? null;
    if (at === this.opened) this.shown = profile;
  }

  /** Asks the server for a change (`{ kind, ... }`, crates/web pages.rs `Change`) for `profile`, the profile
   * whose rows it was made from: the worker refuses it if that is not the one open. */
  async change(c: Record<string, unknown>, profile: string | null | undefined) {
    await ask("change", JSON.stringify(c), profile ?? null);
    this.rev++;
  }

  /** Pins playlist `id`, kept where `kept` says, in this browser, or lets it go, for `profile` (as
   * `change`). */
  async pin(id: string, kept: Kept, on: boolean, profile: string | null | undefined) {
    await ask("pin_playlist", id, kept.source ?? null, !!kept.mixed, on, profile ?? null);
    this.rev++;
  }

  /** The profile changed under the pages (a jam joined or left, another profile opened). */
  changed() {
    this.rev++;
  }

  /** Another profile is open: the pages read themselves again, showing nothing of the last one's meanwhile,
   * and offer no change until the profile open is learned. Part of [`switched`]'s one step. */
  switched() {
    this.opened++;
    this.rev++;
    this.shown = undefined;
    void this.learn();
  }
}

export const library = new Library();

/** The marks moved elsewhere (another device; the favourites read anew), as the player worker says
 * (`starred`): a list shown asks for its seals again (`sealed`). A seal pressed here reads the pages again
 * instead. */
class Seals {
  rev = $state(0);
}

export const seals = new Seals();
onSaid((s) => {
  if (s.kind === "starred") seals.rev++;
});

let firstDrawn: () => void;
/** The first page drew: the player module loads after it. */
export const drawn = new Promise<void>((r) => (firstDrawn = r));

/** Page `top` drew, with what it read or why it could not: for a check driving the page. */
async function shown(top: string, error?: string) {
  await tick();
  firstDrawn();
  facts.page = top;
  if (error) facts.pageError = error;
  else delete facts.pageError;
}

/** `read`, started at once, and the profile open while it read: null when another opened meanwhile,
 * so what it read is no one's. `read` is called before anything here waits, so what it reads of a page's
 * state before its own first wait is tracked by the effect calling this, as a page's reader must be. */
export function bound<T>(read: () => Promise<T>): Promise<{ value: T; profile: string | null } | null> {
  // Asked before `read` asks anything, so the worker answers it first.
  const before = call<string | undefined>("open_profile");
  const value = read();
  return Promise.all([before, value]).then(async ([b, v]) => {
    const profile = b ?? null;
    return ((await call<string | undefined>("open_profile")) ?? null) === profile ? { value: v, profile } : null;
  });
}

/** A page's read: `asks` names what the page shows, from its props (a plain value, its JSON the key), and
 * `reader` reads it. `data` is the answer to what `asks` names now, once in: an answer to another ask, or
 * read while another profile was open, is not shown, while one read again (every visit and change) stays
 * until the newer comes. `profile` is the profile it was read of, which a change made from it is for. What
 * the reader reads besides (an order picked on the page) reads it again, the last answer kept meanwhile.
 * Called while a component starts. */
export function reading<A, T>(top: string, asks: () => A, reader: (ask: A) => Promise<T>): { readonly data: T | undefined; readonly error: Failure | undefined; readonly profile: string | null | undefined } {
  const ask = $derived(asks());
  const key = $derived(JSON.stringify([library.opened, ask]));
  let data = $state.raw<{ key: string; data: T; profile: string | null }>();
  let error = $state.raw<{ key: string; error: Failure }>();
  $effect(() => {
    void route.visit;
    void library.rev;
    const of = key;
    let gone = false;
    bound(() => reader(ask)).then(
      (got) => {
        if (gone || !got) return;
        data = { key: of, data: got.value, profile: got.profile };
        error = undefined;
        void shown(top);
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
    get error() {
      return error?.key === key ? error.error : undefined;
    },
    get profile() {
      return data?.key === key ? data.profile : undefined;
    },
  };
}

/** An item a list shows a seal on, as its read gave it: its seal then (`starred`) and its record (`record`). */
type Sealable = { id: string; source: string | null | undefined; starred?: boolean; record?: boolean };

/** The seal of an item of `kind` a list shows (`items`), as the core has it: its read's, until the marks move
 * elsewhere after it was first shown (`seals.rev`); then the items shown before the move are asked for once
 * (`seals`), and an answer a newer move outran is dropped. Nothing is asked while the marks stay. Called while
 * a component starts. */
export function sealed(kind: "song" | "album" | "artist", items: () => readonly Sealable[]): (x: Sealable) => boolean {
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
