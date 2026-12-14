// The page shown, by its address (`#/album/<id>`): read from the hash whenever it changes.

import { ui } from "./ui.svelte";
import type { Kept } from "./types";

/** Pages under the Library tab on a phone. */
const LIBRARY = ["library", "all", "albums", "artists", "playlists", "genres", "decades", "folders", "songs", "favorites", "history", "stats"];
/** Library hub sections remembered when reopening the Library tab. */
const LIBRARY_SECTIONS: Record<string, string> = { all: "All", albums: "Albums", artists: "Artists", songs: "Songs", playlists: "Playlists", genres: "Genres", decades: "Decades", folders: "Folders" };
/** Pages opened from a tab's page, each with the one it sits under when its address is opened alone. */
const OPENED: Record<string, string> = { album: "albums", artist: "artists", playlist: "playlists", import: "playlists", genre: "genres", decade: "decades", folder: "folders", mix: "home" };

/** `a` unescaped; as typed when it holds a malformed escape. */
function decoded(a: string): string {
  try {
    return decodeURIComponent(a);
  } catch {
    return a;
  }
}

class Route {
  top = $state("home");
  arg = $state("");
  /** A page under `arg` (a plugin's, under Settings › Plugins). */
  sub = $state("");
  /** A page under `sub` (one of that plugin's own pages, by its page row). */
  page = $state("");
  /** Bumped by every visit, the same address again too: a page reads itself again. */
  visit = $state(0);

  /** The tab's page the page shown was opened from (an album opened from Home: "home"); a tab's page is its
   * own. Kept in the history entry, so Back and Forward find it again. */
  from = $state("");
  /** The Library hub section last shown, reopened when clicking the Library tab. */
  librarySection = $state("");
  /** The tab the page sits under on a phone. */
  tab = $derived(LIBRARY.includes(this.from) ? "library" : this.from === "row" ? "home" : this.from === "equalizer" || this.from === "home-rows" || this.from === "support" ? "settings" : this.from);

  read() {
    const [, top = "", a = "", b = "", c = ""] = location.hash.replace(/^#\/?/, "/").split("/");
    this.top = top || "home";
    if (this.top in LIBRARY_SECTIONS) this.librarySection = LIBRARY_SECTIONS[this.top];
    const kept = (history.state as { from?: string } | null)?.from;
    this.from = !(this.top in OPENED) ? this.top : (kept ?? (this.from || OPENED[this.top]));
    // A direct link has no earlier page in the app. Keep that fact on the entry across reloads.
    const back = history.state?.back ?? this.visit > 0;
    history.replaceState({ ...history.state, from: this.from, back }, "");
    this.arg = decoded(a);
    this.sub = decoded(b);
    this.page = decoded(c);
    this.visit++;
  }
}

export const route = new Route();
route.read();
addEventListener("hashchange", () => {
  route.read();
  scrollTo(0, 0);
  document.getElementById("main")?.scrollTo(0, 0);
});

/** The pages of an item kept in a source: their addresses carry it ([`itemHref`]). */
export type ItemPage = "album" | "artist" | "playlist" | "folder";
/** Any page but an item's, which [`itemHref`] and [`goItem`] address with its source. */
type Plain<T extends string> = T extends ItemPage ? never : T;

/** The address of a page. */
export const href = <T extends string>(top: Plain<T>, arg = "") => (arg ? `#/${top}/${encodeURIComponent(arg)}` : `#/${top}`);

/** The address of an album, artist or playlist, carrying where it is kept when that is not the profile's own. */
export const itemHref = (top: ItemPage, id: string, kept: Kept) =>
  kept.mixed ? `#/${top}/${encodeURIComponent(id)}/~` : kept.source ? `#/${top}/${encodeURIComponent(id)}/${encodeURIComponent(kept.source)}` : `#/${top}/${encodeURIComponent(id)}`;

/** What tells item `id` kept where `kept` says from another source's item of the same id. */
export const itemKey = (id: string, kept: Kept) => `${id}\x1f${kept.mixed ? "~" : (kept.source ?? "")}`;

/** Opens address `to`; from the full player it takes the player's step in the history, so Back from it comes
 * to where the player was opened. */
function open(to: string) {
  if (ui.leaving()) location.replace(to);
  else location.hash = to;
}

/** Another profile opened: its Home, as a new step, so Forward finds none of the last profile's pages. */
export function startOver() {
  route.librarySection = "";
  history.pushState(null, "", href("home"));
  route.read();
  scrollTo(0, 0);
  document.getElementById("main")?.scrollTo(0, 0);
}

/** Opens page `top`. */
export const go = <T extends string>(top: Plain<T>, arg = "") => open(href(top, arg));

/** Opens album, artist or playlist `id`, kept where `kept` says. */
export const goItem = (top: ItemPage, id: string, kept: Kept) => open(itemHref(top, id, kept));

/** Searches for `q`: on the search page the address follows the field, without a step back for each key.
 *  A search's first letters are one step, so Back comes to the blank search page rather than before it. */
export function searchFor(q: string) {
  if (route.top !== "search") return go("search", q);
  if (!route.arg.trim() && q.trim()) history.pushState({ back: true }, "", href("search", q));
  else history.replaceState(history.state, "", href("search", q));
  route.arg = q;
}
