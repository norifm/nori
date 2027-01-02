// What a list's Filter offers (the core's `library_facets`). Finding it looks through the whole index, over a
// gigabyte of a big library, while the worker answers nothing else: asked for as Filter is pressed, not with
// every list opened.

import { pack, unpack } from "../records";
import { untrack } from "svelte";
import { ask } from "../rpc";
import { library } from "./library.svelte";
import { keepPart, keptPart } from "./route.svelte";
import type { FilterFacet, LibraryFilter } from "./types";

/** Longest the dialog waits for its choices, ms: a worker busy for longer does not hold up its Favorites. */
const WAIT_MS = 1000;

/** The Filter of a page's Albums (`albums`) or Songs in `scope`. The dialog opens once its choices are in, so
 * none come in under it, or after `WAIT_MS`; they are kept while the page stays open. Called while a component starts. */
export function filterChoices(albums: boolean, scope: () => LibraryFilter | undefined) {
  let facets = $state.raw<FilterFacet[] | null>(null);
  let phase = $state<"closed" | "waiting" | "open">("closed");
  const selected = $state(keptPart<{ favorites: boolean; metaFilter: LibraryFilter }>("filter") ?? { favorites: false, metaFilter: {} });
  $effect(() => keepPart("filter", $state.snapshot(selected)));
  let reading: Promise<void> | undefined;
  let gone = false;
  $effect(() => () => {
    gone = true;
  });

  // The choices are the profile's: with another opened, the last one's are no one's.
  let of = library.opened;
  let indexed = library.indexed;
  function drop() {
    if (library.opened === of && library.indexed === indexed) return;
    if (library.opened !== of) selected.metaFilter = {};
    of = library.opened;
    indexed = library.indexed;
    facets = null;
    reading = undefined;
  }

  /** Reads the choices unless they are here or on their way. */
  function read(): Promise<void> {
    drop();
    if (reading) return reading;
    const filter = scope();
    const mine: Promise<void> = ask("library_facets", albums, filter && pack(filter)).then(
      (f) => {
        if (reading === mine) facets = unpack(f);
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
    if (library.opened === of && library.indexed === indexed) return;
    untrack(() => {
      drop();
      if (phase === "open") void read();
    });
  });

  return {
    albums,
    selected,
    get phase() {
      return phase;
    },
    /** Null where they could not be read. */
    get facets() {
      return facets;
    },
    /** At the press, so its click finds them read or on their way. */
    read: () => void read(),
    async show() {
      // A press while it waits opened the dialog a second time, over one closed meanwhile.
      if (phase !== "closed") return;
      phase = "waiting";
      const late = new Promise<void>((r) => setTimeout(r, WAIT_MS));
      let asked;
      do {
        asked = library.opened + library.indexed;
        await Promise.race([read(), late]);
      } while (asked !== library.opened + library.indexed && !gone);
      phase = "open";
    },
    close() {
      phase = "closed";
    },
  };
}

export type FilterChoices = ReturnType<typeof filterChoices>;
