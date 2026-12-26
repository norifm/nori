// The keyboard, as the desktop's and the terminal's (crates/desktop/src/keys.rs): the same single keys, and
// only while no text field has them. A chord with Ctrl, ⌘ or Alt is never taken: those are the browser's
// (find, its tabs, bookmarks, the address), as Back and Forward are (Alt+arrows, the mouse's buttons), which
// already step through the app's history. The arrows move the browser's own focus among a page's items, so a
// screen reader follows them, and ↑ and ↓ scroll the page as usual until an item has the focus (j and k
// start a list from nothing).
//
// Not yet done: WCAG 2.1.4 (Character Key Shortcuts, level A) asks that single-key shortcuts can be turned
// off or remapped; a setting for that is still to come.

import { ask } from "../rpc";
import { library } from "./library.svelte";
import { player } from "./player.svelte";
import { go, route } from "./route.svelte";
import { remote } from "./remote.svelte";
import { ui } from "./ui.svelte";
import * as rpc from "../rpc";

import { ITEM } from "./items";

/** What `x`, `X`, `a`, `A` and `f` do to an item a page knows more of than its mark (a song's row). */
export type ItemKeys = { play?: () => unknown; shuffle?: () => unknown; queue?: (next: boolean) => unknown; star?: () => unknown };
const itemKeys = new WeakMap<Element, ItemKeys>();

/** Gives element `node` what the keys do to it: `use:keyed={{ play, queue, star }}`. */
export function keyed(node: HTMLElement, keys: ItemKeys) {
  itemKeys.set(node, keys);
  return {
    update: (next: ItemKeys) => itemKeys.set(node, next),
    destroy: () => itemKeys.delete(node),
  };
}

/** The sections `1` … `0` open, as the top bar and the Library's chips order them; one the profile has no
 * room for is not opened (the core's `library_sections`, by its names). */
const GO: [string, string | null][] = [
  ["home", null],
  ["all", "All"],
  ["albums", "Albums"],
  ["artists", "Artists"],
  ["songs", "Songs"],
  ["playlists", "Playlists"],
  ["genres", "Genres"],
  ["decades", "Decades"],
  ["folders", "Folders"],
  ["favorites", "Favourites"],
];

class Shortcuts {
  /** The sheet listing the keys is open. */
  open = $state(false);
}
export const shortcuts = new Shortcuts();

const typing = (t: HTMLElement) => t instanceof HTMLInputElement || t instanceof HTMLTextAreaElement || t instanceof HTMLSelectElement || t.isContentEditable;
const shown = (el: HTMLElement) => el.getClientRects().length > 0 && !el.closest("[inert]");
/** An item the focus can go to: a page's cover carries its album's mark too, and is no stop. */
const stop = (el: HTMLElement) => shown(el) && el.tabIndex >= 0;

/** The page's items, within `pane` where one is given. */
function items(pane?: Element | null): HTMLElement[] {
  const within = pane ?? document.getElementById("main");
  return within ? [...within.querySelectorAll<HTMLElement>(ITEM)].filter(stop) : [];
}

/** The pane `el` is in: the list beside a page's other half (the artists, the folders' tree), or that half. */
const paneOf = (el: Element) => el.closest<HTMLElement>("[data-key-pane]");

/** Gives `el` the focus and brings it into view, clear of the chrome (app.css's scroll margins). */
function focusOn(el: HTMLElement) {
  el.focus({ preventScroll: true });
  el.scrollIntoView({ block: "nearest", inline: "nearest" });
}

type Way = "up" | "down" | "left" | "right";
/** The item of `among` nearest `from` going `way`: the next row down or up, nearest its column, or the next
 * along its row (a grid's, a shelf's); none in a list's row. */
function near(from: HTMLElement, way: Way, among: HTMLElement[]): HTMLElement | undefined {
  const r = from.getBoundingClientRect();
  const [cx, cy] = [(r.left + r.right) / 2, (r.top + r.bottom) / 2];
  let best: HTMLElement | undefined;
  let least = Infinity;
  for (const el of among) {
    if (el === from) continue;
    const c = el.getBoundingClientRect();
    const [x, y] = [(c.left + c.right) / 2, (c.top + c.bottom) / 2];
    const along = way === "down" ? c.top - r.top : way === "up" ? r.top - c.top : way === "right" ? c.left - r.left : r.left - c.left;
    if (along <= 4) continue;
    const sideways = way === "down" || way === "up" ? Math.abs(x - cx) : Math.abs(y - cy);
    // Left and right stay on the row.
    if ((way === "left" || way === "right") && (c.bottom <= r.top || c.top >= r.bottom)) continue;
    const score = along * 2 + sideways;
    if (score < least) [best, least] = [el, score];
  }
  return best;
}

/** The item with the focus, if one has it. */
function focused(): HTMLElement | null {
  const a = document.activeElement;
  return a instanceof HTMLElement && a.matches(ITEM) && document.getElementById("main")?.contains(a) ? a : null;
}

/** The row a pane beside the rest shows there (the artist, the folder): where ← from the rest returns. */
const chosenIn = (pane: Element) => pane.querySelector<HTMLElement>(`:is(${ITEM}):is([aria-selected=true], .chosen)`) ?? items(pane)[0];

/** Enter on an item of a pane beside the rest (an artist, a folder of the tree) shows it there: the keys follow
 * to its first item once it has drawn. */
function leadBeside() {
  const beside = () => document.querySelector("main [data-key-pane=beside]");
  const was = beside();
  const before = was && items(was)[0];
  let tries = 0;
  const look = () => {
    const pane = beside();
    // Another page took its place: nothing to follow to.
    if (!pane) return;
    const first = items(pane)[0];
    if (first && (first !== before || tries > 12)) focusOn(first);
    else if (tries++ < 60) setTimeout(look, 50);
  };
  setTimeout(look, 50);
}

/** The page's own row of chips `[` and `]` step through (Search's kinds, the Library's sections, the stats'
 * periods, Settings' categories): its chips and the one chosen. */
function chipRow(): { chips: HTMLElement[]; at: number } | null {
  for (const row of document.querySelectorAll<HTMLElement>("main [data-key-chips], main [role=tablist]")) {
    if (!shown(row)) continue;
    const chips = [...row.querySelectorAll<HTMLElement>("[role=tab], [aria-pressed], [aria-current], a, button")].filter(shown);
    const at = chips.findIndex((c) => c.matches("[aria-selected=true], [aria-pressed=true], [aria-current=page]"));
    if (chips.length > 1) return { chips, at };
  }
  return null;
}

/** `1` … `0`: section `n` of [GO], where the profile has it. */
async function goSection(n: number) {
  const [top, section] = GO[n];
  if (section) {
    const has = JSON.parse(await ask<string>("library_sections")) as string[];
    if (!has.includes(section)) return;
  }
  go(top);
}

/** `[` and `]`: the page's chip before or after the one chosen, else the section of [GO] before or after the one
 * shown, past those the profile lacks; nothing past the ends. */
async function step(on: boolean) {
  const row = chipRow();
  const library = row?.chips[0]?.closest(".library-chips");
  if (row && row.at >= 0) {
    const to = row.at + (on ? 1 : -1);
    if (to >= 0 && to < row.chips.length) return row.chips[to].click();
    // Past the Library's chips, on to Home or Favorites.
    if (!library) return;
  }
  const at = GO.findIndex(([top]) => top === route.top);
  if (at < 0) return;
  const has = JSON.parse(await ask<string>("library_sections")) as string[];
  const offered = (i: number) => GO[i][1] === null || has.includes(GO[i][1]!);
  for (let i = at + (on ? 1 : -1); i >= 0 && i < GO.length; i += on ? 1 : -1) {
    if (offered(i)) return go(GO[i][0]);
  }
}

/** The element's item, as the right click's menu reads it (menus.ts's `itemMenu`). */
function wholeOf(el: Element): { kind: string; id: string; kept: { source: string | null; mixed?: boolean } } | null {
  const t = el.closest<HTMLElement>("[data-item], a[href^='#/']");
  if (!t) return null;
  const [kind = "", id = "", at = ""] = (t.dataset.item ?? t.getAttribute("href")!.replace(/^#\//, "")).split("/");
  if (!id) return null;
  return { kind, id: decodeURIComponent(id), kept: at === "~" ? { source: null, mixed: true } : { source: at ? decodeURIComponent(at) : null } };
}

/** `x`, `X`, `a`, `A` or `f` on item `el`: what its menu's lines do. Whether it had any. */
function act(el: HTMLElement, key: string): boolean {
  const own = itemKeys.get(el) ?? itemKeys.get(el.closest("li") ?? el);
  if (own) {
    const run = key === "x" ? own.play : key === "X" ? own.shuffle : key === "a" ? () => own.queue?.(false) : key === "A" ? () => own.queue?.(true) : own.star;
    if (!run) return false;
    void run();
    return true;
  }
  if (key === "f") return false;
  const w = wholeOf(el);
  if (!w || !["album", "artist", "playlist", "mix"].includes(w.kind)) return false;
  const kind = w.kind as "album" | "artist" | "playlist" | "mix";
  if (key === "x" || key === "X") void player.playWhole(kind, w.id, key === "X", w.kept);
  else void player.queueWhole(kind, w.id, key === "A", w.kept);
  return true;
}

/** `m`: the menu of item `el`, as a right click on it opens it. */
function menuOf(el: HTMLElement) {
  const r = el.getBoundingClientRect();
  opener = el;
  el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: r.left + Math.min(r.width / 2, 120), clientY: r.top + r.height / 2 }));
  // Its first line has the keys once it has drawn (a menu may read its lines first).
  let tries = 0;
  const lineUp = () => {
    const line = document.querySelector<HTMLElement>(":is(.popover, dialog.menu) button:not(:disabled)");
    if (line) return line.closest(".popover, dialog.menu")!.contains(document.activeElement) || line.focus();
    if (tries++ < 40) setTimeout(lineUp, 25);
  };
  setTimeout(lineUp, 0);
}
/** The item whose menu the keys opened: it has the focus again once the menu closes. */
let opener: HTMLElement | null = null;

/** In an open menu, the arrows and `j`, `k` step through its lines. */
function inMenu(menu: Element, e: KeyboardEvent): boolean {
  const way = e.key === "ArrowDown" || e.key === "j" ? 1 : e.key === "ArrowUp" || e.key === "k" ? -1 : 0;
  if (!way) return false;
  const lines = [...menu.querySelectorAll<HTMLElement>("button:not(:disabled)")].filter(shown);
  const at = lines.indexOf(document.activeElement as HTMLElement);
  lines[Math.min(Math.max(at + way, 0), lines.length - 1)]?.focus();
  return true;
}

/** The search field takes the keys: the top bar's, or on a phone the search page. */
function search() {
  const field = document.querySelector<HTMLInputElement>("#nav input[type=search], main input[type=search]");
  if (field && shown(field)) field.focus();
  else go("search");
}

/** A dialog over the page has the keys: only Escape and its own. */
const blocked = () => !!(ui.prompt || ui.confirming || ui.joining || ui.picking || ui.editingPlaylist || ui.lyricsInfo || ui.sharing || document.querySelector("dialog:modal"));

function pressed(e: KeyboardEvent) {
  if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey || e.isComposing) return;
  const t = e.target as HTMLElement;
  if (typing(t)) return;
  const menu = t.closest?.(".popover, dialog.menu");
  if (menu) {
    if (inMenu(menu, e)) e.preventDefault();
    return;
  }
  if (shortcuts.open) {
    if (e.key === "?") (e.preventDefault(), (shortcuts.open = false));
    return;
  }
  if (blocked()) return;
  const item = focused();
  const pane = item && paneOf(item);
  const among = () => items(pane);
  const move = (way: Way) => {
    const to = item ? near(item, way, among()) : undefined;
    if (to) focusOn(to);
    return !!to;
  };
  const seek = (by: number) => player.song && void player.seek(Math.max(0, player.position() + by));
  let done = true;
  switch (e.key) {
    case " ":
      if (remote.guestAudio) void remote.toggleGuestAudio();
      else if (rpc.player) void player.control("toggle");
      else done = false;
      break;
    case "n":
      void player.control("next");
      break;
    case "p":
      void player.control("previous");
      break;
    case "s":
      void player.control("shuffle", !player.now?.shuffle);
      break;
    case "r":
      void player.control("cycle_repeat");
      break;
    case "+":
    case "=":
      void player.control("wheel_volume", 1);
      break;
    case "-":
      void player.control("wheel_volume", -1);
      break;
    case "ArrowLeft":
    case "ArrowRight": {
      const way = e.key === "ArrowLeft" ? "left" : "right";
      if (move(way)) break;
      // From the first item of the half beside a list, back to the row it shows there.
      if (way === "left" && pane?.dataset.keyPane === "beside") {
        const side = document.querySelector("main [data-key-pane=side]");
        const back = side && chosenIn(side);
        if (back) {
          focusOn(back);
          break;
        }
      }
      if (player.song) seek((way === "left" ? -1 : 1) * (e.shiftKey ? 30000 : 5000));
      else done = false;
      break;
    }
    case "ArrowDown":
    case "ArrowUp":
      // Until an item has the focus, the page scrolls as it does.
      done = !!item && (move(e.key === "ArrowDown" ? "down" : "up") || true);
      break;
    case "j":
    case "k": {
      if (item) move(e.key === "j" ? "down" : "up");
      else {
        const first = items()[0];
        if (first) focusOn(first);
      }
      break;
    }
    case "g":
    case "G": {
      const all = among();
      const to = e.key === "g" ? all[0] : all[all.length - 1];
      if (to) focusOn(to);
      break;
    }
    case "Escape":
      if (item) item.blur();
      else done = false;
      break;
    case "x":
    case "X":
    case "a":
    case "A":
    case "f":
      if (item) done = act(item, e.key);
      else if (e.key === "f" && player.song) {
        const s = player.song;
        void library.change({ kind: "star", what: "song", id: s.id, source: s.source ?? undefined, on: !s.starred }).then(() => player.refresh());
      } else if (e.key === "x" || e.key === "X") {
        // The page's own Play or Shuffle.
        const button = document.querySelector<HTMLButtonElement>(`main [data-key-${e.key === "x" ? "play" : "shuffle"}]:not(:disabled)`);
        if (button && shown(button)) button.click();
        else done = false;
      } else done = false;
      break;
    case "m":
      // With nothing chosen, the song playing's, as a right click on the player's.
      if (item) menuOf(item);
      else {
        const playing = document.querySelector<HTMLElement>("#bar .song");
        if (playing && player.song && shown(playing)) menuOf(playing);
        else done = false;
      }
      break;
    case "/":
      search();
      break;
    case "?":
      shortcuts.open = true;
      break;
    case "[":
    case "]":
      void step(e.key === "]");
      break;
    case "q":
    case "Q":
      ui.show("queue");
      break;
    case "l":
    case "L":
      ui.show("lyrics");
      break;
    case "c":
    case "C":
      if (!remote.jam?.guest) ui.show("devices");
      else done = false;
      break;
    case "F":
      if (player.song) ui.full = !ui.full;
      else done = false;
      break;
    default:
      if (/^[0-9]$/.test(e.key)) void goSection((Number(e.key) + 9) % 10);
      else done = false;
  }
  if (done) e.preventDefault();
}

/** Enter on an item of the pane beside the rest: its own click shows it there (heard before the item's own
 * handler, which may take the key), and the keys follow. */
function entered(e: KeyboardEvent) {
  if (e.key !== "Enter" || e.ctrlKey || e.metaKey || e.altKey) return;
  const item = focused();
  const pane = item && paneOf(item);
  if (pane?.dataset.keyPane !== "side") return;
  // On the row shown already, a pane may open its page instead (the artists'), as a double click.
  if (pane.dataset.keyOpenChosen !== undefined && item!.matches("[aria-selected=true], .chosen")) return;
  leadBeside();
}

/** The keys answer from now on. */
export function listenKeys() {
  addEventListener("keydown", entered, { capture: true });
  addEventListener("keydown", pressed);
  // A menu the keys opened closes: its item has the focus again.
  $effect.root(() => {
    $effect(() => {
      if (ui.open || !opener) return;
      const back = opener;
      opener = null;
      if (back.isConnected && (document.activeElement === document.body || !document.activeElement)) back.focus({ preventScroll: true });
    });
  });
}
