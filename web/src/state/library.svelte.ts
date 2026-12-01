// The library as the pages read it: each page's read, done again on every visit and after every change
// (a playlist edited, a heart, another profile opened); the changes themselves are the core's.

import { tick } from "svelte";
import { failure, type Failure } from "../errors";
import { W } from "../words";
import { ask, facts } from "../rpc";
import { route } from "./route.svelte";
import type { Kept } from "./types";

class Library {
  /** Bumped by every change: the pages read themselves again. */
  rev = $state(0);

  /** Asks the server for a change (`{ kind, ... }`, crates/web pages.rs `Change`). */
  async change(c: Record<string, unknown>) {
    await ask("change", JSON.stringify(c));
    this.rev++;
  }

  /** Pins playlist `id`, kept where `kept` says, in this browser, or lets it go. */
  async pin(id: string, kept: Kept, on: boolean) {
    await ask("pin_playlist", id, kept.source ?? null, !!kept.mixed, on);
    this.rev++;
  }

  /** The profile changed under the pages (a jam joined or left, another profile opened). */
  changed() {
    this.rev++;
  }
}

export const library = new Library();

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

/** A page's read (`reader` names what it reads from its props, read inside it): `data` once in, read
 * again on every visit and change. Called while a component starts. */
export function reading<T>(top: string, reader: () => Promise<T>): { readonly data: T | undefined; readonly error: Failure | undefined } {
  let data = $state.raw<T>();
  let error = $state.raw<Failure>();
  $effect(() => {
    void route.visit;
    void library.rev;
    let gone = false;
    reader().then(
      (d) => {
        if (gone) return;
        data = d;
        error = undefined;
        void shown(top);
      },
      (e) => {
        if (gone) return;
        error = failure(e);
        void shown(top, W.pageFailed(error));
      },
    );
    return () => {
      gone = true;
    };
  });
  return {
    get data() {
      return data;
    },
    get error() {
      return error;
    },
  };
}
