// What a list's Filter offers (the core's `library_facets`). Finding it looks through the whole index, over a
// gigabyte of a big library, while the worker answers nothing else: asked for as Filter is pressed, not with
// every list opened.

import { untrack } from "svelte";
import { ask } from "../rpc";
import { library } from "./library.svelte";
import type { LibraryFacets, LibraryFilter } from "./types";

/** Longest the dialog waits for its choices, ms: a worker busy for longer does not hold up its Favorites. */
const WAIT_MS = 1000;

/** The Filter of a page's Albums (`albums`) or Songs in `scope`. The dialog opens once its choices are in, so
 * none come in under it, or after `WAIT_MS`; they are kept while the page stays open. Called while a component starts. */
export function filterChoices(albums: boolean, scope: () => LibraryFilter | undefined) {
  let facets = $state.raw<LibraryFacets | null>(null);
  let open = $state(false);
  let waiting = $state(false);
  let reading: Promise<void> | undefined;
  let gone = false;
  $effect(() => () => {
    gone = true;
  });

  // The choices are the profile's: with another opened, the last one's are no one's.
  let of = library.opened;
  function drop() {
    if (library.opened === of) return;
    of = library.opened;
    facets = null;
    reading = undefined;
  }

  /** Reads the choices unless they are here or on their way. */
  function read(): Promise<void> {
    drop();
    if (reading) return reading;
    const mine: Promise<void> = ask<string>("library_facets", albums, scope() && JSON.stringify(scope())).then(
      (f) => {
        if (reading === mine) facets = JSON.parse(f);
      },
      () => {
        // Asked again at the next press.
        if (reading === mine) reading = undefined;
      },
    );
    return (reading = mine);
  }

  // The next press reads them again; a dialog that shows them does now.
  $effect.pre(() => {
    if (library.opened === of) return;
    untrack(() => {
      drop();
      if (open) void read();
    });
  });

  return {
    /** Null where they could not be read. */
    get facets() {
      return facets;
    },
    get open() {
      return open;
    },
    /** Pressed, its choices still on their way. */
    get waiting() {
      return waiting;
    },
    /** At the press, so its click finds them read or on their way. */
    read: () => void read(),
    async show() {
      // A press while it waits opened the dialog a second time, over one closed meanwhile.
      if (waiting || open) return;
      waiting = true;
      const late = new Promise<void>((r) => setTimeout(r, WAIT_MS));
      let asked;
      do {
        asked = library.opened;
        await Promise.race([read(), late]);
      } while (asked !== library.opened && !gone);
      waiting = false;
      open = true;
    },
    close() {
      open = false;
    },
  };
}
