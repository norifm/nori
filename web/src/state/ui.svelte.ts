// What the shell shows over the pages: a line of news, a menu, a question and the full player.

import type { PlaylistAt, PlaylistChoice, ProfileIcon, SongAt } from "./types";
import { failure } from "../errors";
import { W } from "../words";

/** A menu's line, or a bare glyph (`lit`: in the accent, a favorite's seal). One that switches a state (the seal)
 * `turns` into the line that switches it back, and the menu stays open. A profile's line leads with its
 * `mark` and has a second `line` under its name. */
export type Item = { label: string; icon?: string; run: () => unknown; disabled?: boolean; chosen?: boolean; lit?: boolean; turns?: () => Item; mark?: { icon: ProfileIcon; letter: string; kind: string; picture?: string | null }; line?: string };
/** What the full player shows beside the cover (on a phone: in its place). */
export type Pane = "lyrics" | "queue" | "devices";
/** A menu's head: what it is about (a song: its cover, or the `fallback` glyph, its title and line), the bare
 * glyphs beside its title, and its format ("FLAC 16/44.1"), said on the line of glyphs under it. */
export type Head = { title: string; line?: string; cover?: string; fallback?: string; glyphs?: Item[]; quality?: string };
/** Where a menu opens: beside a button's box, or at the pointer (`point`, a box of no size). */
export type Anchor = {
  left: number;
  top: number;
  right: number;
  bottom: number;
  point: boolean;
  /** The modal dialog the button is in: the page outside it takes no input, so its menu is drawn inside it. */
  within?: HTMLDialogElement;
  /** Where the row marked `data-menu-row` the button is in ends, inside its padding: its menu stays short of it. */
  rowEnd?: number;
};
/** A menu: `head` what it is about, `tools` bare glyphs on a line under it, then its rows in groups. */
export type Menu = { head?: Head; tools: Item[]; groups: Item[][]; at: Anchor; picker?: HTMLButtonElement };

/** Beside the button `e` came from. */
export const beside = (e: MouseEvent): Anchor => {
  const button = e.currentTarget as HTMLElement;
  const r = button.getBoundingClientRect();
  const row = button.closest<HTMLElement>("[data-menu-row]");
  const rowEnd = row ? row.getBoundingClientRect().right - parseFloat(getComputedStyle(row).paddingRight) : undefined;
  return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, point: false, within: button.closest<HTMLDialogElement>("dialog:modal") ?? undefined, rowEnd };
};

/** At the pointer, for a right click. */
export const pointer = (e: MouseEvent): Anchor => ({ left: e.clientX, top: e.clientY, right: e.clientX, bottom: e.clientY, point: true });

/** What the queue's undo puts back: a song by its id, all a clear took (null), or the offer of a queue played before. */
type Taken = string | null | { previous: number };

class Ui {
  /** Counts settings changed on this page or from another device, for what shows one of them elsewhere (the queue's pills). */
  settingsRev = $state(0);
  toast = $state("");
  /** The toast's button: what it says and does; none on a plain line. */
  toastAction = $state.raw<{ label: string; run: () => void } | null>(null);
  /** The profile in use did not open: its name and why, shown in place of the pages until it opens. */
  unopened = $state.raw<{ name: string; reason: string } | null>(null);

  /**
   * Runs `open`, which opens a profile (`resume`, `profile_open`): true once it did, the shown failure gone.
   * One whose profile did not open is shown as [unopened] instead: false. Any other failure goes on to the
   * caller.
   */
  async opening(open: () => Promise<unknown>): Promise<boolean> {
    this.signedOut = [];
    try {
      await open();
      this.unopened = null;
      return true;
    } catch (err) {
      if (!this.notOpened(err)) throw err;
      return false;
    }
  }

  /** Shows `err` as [unopened] when it says a profile did not open; whether it did. */
  notOpened(err: unknown): boolean {
    const said = failure(err);
    if (said.unopened === undefined) return false;
    this.unopened = { name: said.unopened, reason: W.unopened(err) };
    return true;
  }
  /** The profiles whose servers refuse their login, by id; `asked` the one a question to sign in again is open for. */
  signedOut = $state.raw<string[]>([]);
  private asked = "";
  /** The servers of the profiles `now` refuse their login. One that came to refuse it is asked about: its id if the
   * user wants to sign in again. One that takes it again closes its question. */
  async loginsRefused(refused: string[], named: (id: string) => Promise<string>, needs: string[] = []): Promise<string | null> {
    const now = [...refused, ...needs];
    const id = now.find((p) => !this.signedOut.includes(p));
    this.signedOut = now;
    if (this.asked && !now.includes(this.asked)) this.confirming?.done(false);
    if (!id) return null;
    const name = await named(id);
    if (!this.signedOut.includes(id)) return null;
    const asked = this.confirm(W.signInAgainTitle(name), needs.includes(id) ? W.signInHere : W.signInAgainLine(name), W.signIn);
    this.asked = id;
    const yes = await asked;
    this.asked = "";
    return yes ? id : null;
  }
  /** Moves on whenever a saved profile changes (added, renamed, removed, its icon), for what shows them. */
  profilesRev = $state(0);
  /** The menu open: on a wide window a popover beside what opened it; on a phone a menu with a head is a
   * sheet from the bottom. */
  open = $state.raw<Menu | null>(null);
  /** The sheet or dialog taking the keys, even before its element opens. */
  get modal() {
    return !!(this.prompt || this.confirming || this.joining || this.picking || this.editingPlaylist || this.lyricsInfo || this.sharing || this.jam || this.#mix);
  }

  /** Asks for a line of text. One renaming a device (`naming`) may be left blank for its `own` name, and may offer to `unpair` it. */
  prompt = $state.raw<{ title: string; value: string; naming?: { own: string; unpair?: () => void }; done: (v: string | null) => void } | null>(null);
  /** A question before something that cannot be undone (deleting a playlist). */
  confirming = $state.raw<{ title: string; line: string; action: string; other?: string; done: (answer: boolean | "other") => void } | null>(null);
  /** What of the jam stands over the page: its invite, or who is in it and its settings. */
  jam = $state<"invite" | "jam" | null>(null);
  /** Joining someone's jam: the sheet asking for its link. */
  joining = $state(false);
  editingPlaylist = $state.raw<{ playlist: PlaylistAt; head: Head } | null>(null);
  /** Adding `songs` to a playlist: where they can go (the core's `playlist_choices`), null while read. */
  picking = $state.raw<{ songs: SongAt[]; choices: PlaylistChoice[] | null } | null>(null);
  /** The share sheet: what it makes a link to (`kind` the core's `ShareKind`), as its head shows it. */
  sharing = $state.raw<{ kind: "Song" | "Album" | "Playlist"; id: string; source?: string; title: string; line: string; cover: string } | null>(null);
  /** The full player, and what it shows beside the cover (on a phone: in its place). Open, it is a step in
   * the browser's history, so Back closes it rather than leaving the page under it. */
  #full = $state(false);
  get full() {
    return this.#full;
  }
  set full(on: boolean) {
    if (on === this.#full) return;
    this.#full = on;
    this.#mix = false;
    if (on) history.pushState({ full: true }, "");
    else if (history.state?.full) history.go(history.state.mix ? -2 : -1);
  }
  /** The transition's dialog over the full player (MixSheet.svelte): a step after the player's own, so Back
   * closes only it. */
  #mix = $state(false);
  get mix() {
    return this.#mix;
  }
  set mix(on: boolean) {
    if (on === this.#mix || !this.#full) return;
    this.#mix = on;
    if (on) history.pushState({ full: true, mix: true }, "");
    else if (history.state?.mix) history.back();
  }
  /** Closes the full player for a page opened from it; whether the player's step in the history is the one
   * shown, for the page to take its place. */
  leaving(): boolean {
    const step = this.#full && !!history.state?.full;
    this.#full = this.#mix = false;
    return step;
  }
  pane = $state<Pane | null>(null);
  /** On a wide screen, the sheet beside the pages and what it shows; closed while null. */
  side = $state<Pane | null>(null);
  /** The window is wide enough for the side sheet to be the sidebar at its edge, beside the page, rather than
   * float over it: as wide as the desktop's least window. */
  docks = $state(matchMedia("(min-width: 1000px)").matches);
  /** The lyrics' source and timing, over the player. */
  lyricsInfo = $state(false);
  /** The colors a page about one cover lends the page and the chrome (`coverLook`'s), and who lent them. */
  tint = $state.raw<{ by: object; vars: string } | null>(null);
  /** The browser is wide enough for the top bar and the player bar (below it: the phone's layout). */
  wide = $state(matchMedia("(min-width: 720px)").matches);
  output = $derived(this.full ? this.pane === "devices" : this.wide && this.side === "devices");
  private toastTimer: ReturnType<typeof setTimeout> | undefined;
  /** What was just taken out of the queue, while its undo is offered: what it says, and the song's id
   * (null: what a clear took). */
  undo = $state.raw<{ text: string; id: Taken } | null>(null);
  private undoTimer: ReturnType<typeof setTimeout> | undefined;

  constructor() {
    matchMedia("(min-width: 720px)").addEventListener("change", (e) => (this.wide = e.matches));
    matchMedia("(min-width: 1000px)").addEventListener("change", (e) => (this.docks = e.matches));
    addEventListener("popstate", () => {
      this.#full = !!history.state?.full;
      this.#mix = !!history.state?.mix;
    });
    // Reloaded on the full player's step: nothing is open over the page it was taken on.
    if (history.state?.full) history.go(history.state.mix ? -2 : -1);
  }

  /** A line of news for a few seconds (`ms`). */
  say(text: string, ms = 4000) {
    this.toast = text;
    this.toastAction = null;
    clearTimeout(this.toastTimer);
    if (text) this.toastTimer = setTimeout(() => (this.toast = ""), ms);
  }

  /** A line of news with a button that does `run`, for longer (`ms`); the button takes the line down. */
  offer(text: string, label: string, run: () => void, ms = 10000) {
    this.say(text, ms);
    this.toastAction = {
      label,
      run: () => {
        this.say("");
        run();
      },
    };
  }

  /** Offers the undo of song `id` taken out of the queue (null: a clear), saying `text`, for `ms`, the
   * core's window; a later one replaces it. */
  offerUndo(text: string, id: Taken, ms: number) {
    this.undo = { text, id };
    clearTimeout(this.undoTimer);
    this.undoTimer = setTimeout(() => (this.undo = null), ms);
  }

  /** The undo offered, taken: it is offered no more. */
  takeUndo() {
    const u = this.undo;
    this.undo = null;
    clearTimeout(this.undoTimer);
    return u;
  }

  /** A menu about `head` at `at`, its rows in `groups`; one that follows another (Add to playlist) opens
   * where it was. */
  menu(head: Head, groups: Item[][], at: Anchor | undefined = this.last, tools: Item[] = []) {
    this.last = at;
    this.open = { head, tools, groups: groups.filter((g) => g.length), at: at ?? { left: innerWidth / 2, top: innerHeight / 3, right: innerWidth / 2, bottom: innerHeight / 3, point: true } };
  }

  /** Does the open menu's `it`: a line that switches a state turns in place and the menu stays open, any other
   * closes it. The line it turned into, if any. */
  choose(it: Item): Item | undefined {
    const next = it.turns?.();
    const m = this.open;
    if (next && m) {
      const swap = (items: Item[]) => items.map((x) => (x === it ? next : x));
      this.open = { ...m, head: m.head && { ...m.head, glyphs: m.head.glyphs && swap(m.head.glyphs) }, tools: swap(m.tools), groups: m.groups.map(swap) };
    } else {
      this.open = null;
    }
    void it.run();
    return next;
  }

  /** A menu of `items`, then the groups `more`, dropped from the button `e` came from. */
  drop(e: MouseEvent, items: Item[], more: Item[][] = []) {
    this.last = beside(e);
    this.open = { tools: [], groups: [items, ...more], at: this.last };
  }

  /** Where the last menu opened. */
  private last: Anchor | undefined;

  /** Asks for a line of text (a playlist's name); null when cancelled. */
  ask(title: string, value = ""): Promise<string | null> {
    return new Promise((done) => {
      this.prompt = {
        title,
        value,
        done: (v) => {
          this.prompt = null;
          done(v && v.trim() ? v.trim() : null);
        },
      };
    });
  }

  /** Asks what to call the device listed as `title`: "" for its own name, null when canceled. `unpair` closes this and runs. */
  rename(title: string, device: { ownName: string; chosenName: string | null }, unpair?: () => void): Promise<string | null> {
    return new Promise((done) => {
      const close = (v: string | null) => {
        this.prompt = null;
        done(v && v.trim());
      };
      const leave = unpair && (() => (close(null), unpair()));
      this.prompt = { title, value: device.chosenName ?? device.ownName, naming: { own: device.ownName, unpair: leave }, done: close };
    });
  }

  /** Asks whether to `action` or `other` (the buttons' words), `title` and `line` saying what each does:
   * "yes", "other", or null when neither. */
  either(title: string, line: string, action: string, other: string): Promise<"yes" | "other" | null> {
    return new Promise((done) => {
      this.confirming = {
        title,
        line,
        action,
        other,
        done: (answer) => {
          this.confirming = null;
          done(answer === true ? "yes" : answer === "other" ? "other" : null);
        },
      };
    });
  }

  /** Asks whether to `action` (the button's word), `title` and `line` saying what goes; true for yes. */
  confirm(title: string, line: string, action: string): Promise<boolean> {
    return new Promise((done) => {
      this.confirming = {
        title,
        line,
        action,
        done: (yes) => {
          this.confirming = null;
          done(yes === true);
        },
      };
    });
  }

  /** Bumped by `closeAll`. */
  private closings = 0;

  /** Whether nothing closed every menu (`closeAll`: another page, another profile) since this was called: a
   * menu whose lines are still being read when one did belongs to what was shown before, and is not opened. */
  still(): () => boolean {
    const at = this.closings;
    return () => at === this.closings;
  }

  /** The page changed: no menu or dialog opened over the last one stays open over this one. */
  closeAll() {
    this.closings++;
    this.open = null;
    this.prompt?.done(null);
    this.confirming?.done(false);
    this.joining = false;
    this.picking = null;
    this.editingPlaylist = null;
    this.sharing = null;
    this.jam = null;
  }

  /** Joining a second Jam can start with the previous queue still open behind Devices. */
  showQueue() {
    if (this.wide && !this.full) this.side = "queue";
    else {
      this.full = true;
      this.pane = "queue";
    }
  }

  /** Shows `pane`: on a wide screen in the full player when it is open, else in the side sheet (closed
   * by asking for it again); on a phone in the full player, and asked again it goes back to the cover. */
  show(pane: Pane) {
    if (this.wide && this.full) this.pane = pane;
    else if (this.wide) this.side = this.side === pane ? null : pane;
    else {
      this.full = true;
      this.pane = this.pane === pane ? null : pane;
    }
  }
}

export const ui = new Ui();
