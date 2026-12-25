// The page shown, by its address (`#/album/<id>`): read from the hash whenever it changes.

import { ui } from "./ui.svelte";
import { ITEM } from "./items";
import type { Kept } from "./types";

/** Pages under the Library tab on a phone. */
const LIBRARY = ["library", "all", "albums", "artists", "playlists", "genres", "decades", "folders", "radio", "songs", "favorites", "history", "stats"];
/** Library hub sections remembered when reopening the Library tab. */
const LIBRARY_SECTIONS: Record<string, string> = { all: "All", albums: "Albums", artists: "Artists", songs: "Songs", playlists: "Playlists", genres: "Genres", decades: "Decades", folders: "Folders", radio: "Radio" };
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
  tab = $derived(LIBRARY.includes(this.from) ? "library" : this.from === "row" ? "home" : this.from === "equalizer" || this.from === "home-rows" || this.from === "support" || this.from === "devices" ? "settings" : this.from);

  read() {
    // A Jam key is not a route. Never save it as the previous page in history.state.
    const hash = location.pathname === "/jam" ? "" : location.hash;
    const [, top = "", a = "", b = "", c = ""] = hash.replace(/^#\/?/, "/").split("/");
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

// Where each step of the history was left, kept on its entry: the page's scroll and the item that had the
// focus (its place among the page's items), so Back and Forward find the page as it was, as the desktop's
// do. A new step starts at the top. Kept a little after the page moves, and at once on a press, which may
// be the one leaving it.
history.scrollRestoration = "manual";
let keeping: ReturnType<typeof setTimeout> | undefined;

// What a page keeps of itself besides, by its parts' names (what Find holds, a filter, the artist picked), on the
// same entry: Back and a reload find it. Not another profile's, told by how often one opened in this tab.
const ERA = "nori-era";
const era = () => {
  try {
    return sessionStorage.getItem(ERA) ?? "0";
  } catch {
    return "0";
  }
};
const keptParts = (): Record<string, unknown> => {
  const own = (history.state as { own?: { era: string; parts: Record<string, unknown> } } | null)?.own;
  return own?.era === era() ? own.parts : {};
};
let parts = keptParts();
/** Part `name` as the page now shown was left with it; none as it opens anew. */
export const keptPart = <T>(name: string) => parts[name] as T | undefined;
/** Drops the parts named, as a page shows another of its lists: what was set for one says nothing of the next. */
export function dropParts(...names: string[]) {
  parts = Object.fromEntries(Object.entries(parts).filter(([name]) => !names.includes(name)));
  keepSoon();
}
/** Keeps `value`, plain data, as part `name` of the page shown. */
export function keepPart(name: string, value: unknown) {
  parts = { ...parts, [name]: value };
  keepSoon();
}
function keepNow() {
  clearTimeout(keeping);
  keeping = undefined;
  const main = document.getElementById("main");
  if (!main) return;
  const focused = document.activeElement;
  const pane = focused?.closest<HTMLElement>("main [data-key-pane]")?.dataset.keyPane;
  const item = focused instanceof HTMLElement && main.contains(focused) ? itemsOf(main, pane).indexOf(focused) : -1;
  try {
    history.replaceState({ ...history.state, scroll: main.scrollTop, item, pane, place: item >= 0 ? placeInLong(focused!) : undefined, own: { era: era(), parts } }, "");
  } catch {
    // A browser's cap on how often an entry changes: the next keeps it.
  }
}
/** The page's items, or pane `pane`'s where it shows one list beside another: how many of the other's rows are
 * drawn changes with its scroll, and both number their own. */
function itemsOf(main: HTMLElement, pane?: string): HTMLElement[] {
  const within = pane ? main.querySelector(`[data-key-pane="${pane}"]`) : main;
  return within ? [...within.querySelectorAll<HTMLElement>(ITEM)] : [];
}
/** The place in its list of the row `el` is in, where that list draws only its rows near sight (near.svelte.ts):
 * such a row is not told by its place among what is drawn. With the list's own class: a pane may show two
 * (a folder's subfolders over its songs), each numbering its rows. */
function placeInLong(el: Element): string | undefined {
  const row = el.closest<HTMLElement>("[data-piece]");
  const list = row?.parentElement;
  return list?.querySelector(":scope > .gap") ? `${list.classList[0] ?? ""}:${row!.dataset.piece}` : undefined;
}
const keepSoon = () => (keeping ??= setTimeout(keepNow, 300));
const keepPressed = () => keeping !== undefined && keepNow();
addEventListener("scroll", keepSoon, { capture: true, passive: true });
addEventListener("focusin", keepSoon);
addEventListener("pointerdown", keepPressed, { capture: true });
addEventListener("keydown", keepPressed, { capture: true });

/** Scrolls the page back to `scroll` and gives item `item` of `pane`, or the one at `place` in its long list, the focus
 * again, once the page has drawn that far; three seconds at most. */
function restore(scroll: number, item: number, pane?: string, place?: string) {
  let tries = 0;
  const again = () => {
    const main = document.getElementById("main");
    if (!main) return;
    main.scrollTop = scroll;
    const reached = Math.abs(main.scrollTop - scroll) < 2;
    const all = item >= 0 ? itemsOf(main, pane) : [];
    const el = place === undefined ? all[item] : all.find((x) => placeInLong(x) === place);
    if (reached && (item < 0 || el)) return el?.focus({ preventScroll: true });
    if (tries++ < 60) setTimeout(again, 50);
  };
  again();
}

addEventListener("hashchange", () => {
  // What was pending was the page left's, kept on its entry already at the press that left it.
  clearTimeout(keeping);
  keeping = undefined;
  parts = keptParts();
  route.read();
  const kept = history.state as { scroll?: number; item?: number; pane?: string; place?: string } | null;
  if (typeof kept?.scroll === "number") return restore(kept.scroll, kept.item ?? -1, kept.pane, kept.place);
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
  try {
    sessionStorage.setItem(ERA, String(Number(era()) + 1));
  } catch {
    // No storage: nothing kept is found again.
  }
  parts = {};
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
