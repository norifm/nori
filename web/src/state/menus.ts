// Menus: a song's (the core's `song_menu`, worded and done here), a card's, adding to a playlist, a
// playlist's name. What each does is the core's; this offers it.

import { ask, Elsewhere, read } from "../rpc";
import { W } from "../words";
import { bound, library } from "./library.svelte";
import { sources } from "./sources.svelte";
import { player } from "./player.svelte";
import { remote } from "./remote.svelte";
import { go, goItem, href, itemHref, route } from "./route.svelte";
import { refreshPlaylistSearch } from "./search.svelte";
import { pointer, ui, type Anchor, type Head, type Item } from "./ui.svelte";
import type { Directory, Kept, MenuAction, PlaylistChoice, PlaylistAt, Song, SongAt, Whole } from "./types";

/** Picks a playlist for `songs`, or makes a new one with them: offered once the choices are read of the
 * profile open. */
export async function addToPlaylist(songs: Song[]) {
  const at: SongAt[] = songs.map((s) => ({ id: s.id, source: s.source ?? null }));
  ui.open = null;
  const picking = (ui.picking = { songs: at, choices: null });
  const got = await bound(() => ask<string>("playlist_choices", JSON.stringify(at)).then((j) => ({ choices: JSON.parse(j) as PlaylistChoice[] }), (failed: unknown) => ({ failed })));
  if (ui.picking !== picking) return;
  const read = got?.value;
  if (read && "failed" in read) {
    ui.picking = null;
    if (!(read.failed instanceof Elsewhere)) ui.say(W.playlistLoadFailed(read.failed));
  } else ui.picking = read ? { songs: at, choices: read.choices } : null;
}

async function addAlbum(id: string, kept: Kept) {
  ui.open = null;
  const got = await bound(() => read<{ songs: Song[] }>({ kind: "album", id, source: kept.source ?? null }).then(
    (album) => ({ songs: album?.songs }),
    (failed: unknown) => ({ failed }),
  ));
  if (!got) return;
  const result = got.value;
  if ("failed" in result) {
    if (!(result.failed instanceof Elsewhere)) ui.say(W.playlistLoadFailed(result.failed));
  } else if (result.songs?.length) await addToPlaylist(result.songs);
  else ui.say(W.nothingToPlay);
}

/** An album's, playlist's, artist's or mix's card menu, opening `at`, as the desktop's: play it, play it
 * next, add it to the queue, pin it to the All list or let it go where it is on it (`pinned` says which),
 * start a jam with it where one can start, and for a playlist the account may change (`editable`), edit or delete it. */
export function wholeMenu(kind: Whole, id: string, head: Head, at: Anchor, kept: Kept, editable = false, pinned?: boolean) {
  ui.menu(
    head,
    [[
      { label: W.play, icon: "play", run: () => player.playWhole(kind, id, false, kept) },
      { label: W.playNext, icon: "playlist-play", run: () => player.queueWhole(kind, id, true, kept) },
      { label: W.addToQueue, icon: "playlist", run: () => player.queueWhole(kind, id, false, kept) },
      ...(kind === "album" && sources.profiles?.playlists && !remote.jam?.guest ? [{ label: W.addToPlaylist, icon: "plus-circle", run: () => addAlbum(id, kept) }] : []),
      ...(pinned === undefined ? [] : [{ label: pinned ? W.unpin : W.pin, icon: "pin", run: () => void library.pinToLibrary(kind, id, kept, !pinned) }]),
      ...(remote.jam?.start === "Offered" ? [{ label: W.startJam, icon: "community", run: () => jamWith(kind, id, kept) }] : []),
    ], ...(editable ? [playlistActions({ id, ...kept }, head)] : [])],
    at,
  );
}

export function playlistActions(playlist: PlaylistAt, head: Head): Item[] {
  return [
    { label: W.editPlaylist, icon: "edit-pencil", run: () => (ui.editingPlaylist = { playlist, head }) },
    { label: W.deletePlaylist, icon: "trash", run: async () => {
      if (await deletePlaylist(playlist, head.title) && location.hash === itemHref("playlist", playlist.id, playlist)) go("playlists");
    } },
  ];
}

const WHOLES: readonly string[] = ["album", "artist", "playlist", "mix"] satisfies Whole[];

/** What makes an element album, artist, playlist or mix `id`, kept where `kept` says: a right click on it
 * opens its menu ([`itemMenu`]), with `head` at the menu's head, Edit and Delete for a playlist the account may
 * change (`editable`), and Pin or Unpin on the All list (`pinned`). Spread on the element. */
export const itemMark = (kind: Whole, id: string, head: Head, kept: Kept, editable = false, pinned?: boolean) => ({
  "data-item": (kind === "mix" ? href(kind, id) : itemHref(kind, id, kept)).slice(2),
  "data-title": head.title,
  "data-line": head.line ?? "",
  "data-cover": head.cover ?? "",
  "data-editable": editable ? "" : undefined,
  "data-pinned": pinned === undefined ? undefined : String(pinned),
});

/** Reads the direct songs of folder `id` (`Read::FolderById`), or notifies if the folder holds none. */
async function folderSongs(id: string, kept: Kept): Promise<Song[] | null> {
  const got = await bound(() => read<Directory>({ kind: "folder", id, source: kept.source ?? null }).then(
    (dir) => ({ songs: dir?.songs ?? [] }),
    (failed: unknown) => ({ failed }),
  ));
  if (!got) return null;
  const result = got.value;
  if ("failed" in result) {
    if (!(result.failed instanceof Elsewhere)) ui.say(W.playlistLoadFailed(result.failed));
    return null;
  }
  if (!result.songs.length) {
    ui.say(W.nothingToPlay);
    return null;
  }
  return result.songs;
}

/** A folder's context menu, matching Desktop's and Android's: Play, Shuffle, Play next, Add to queue,
 * Add to playlist, and Start a jam. */
export function folderMenu(id: string, title: string, at: Anchor, kept: Kept) {
  const withSongs = (run: (songs: Song[]) => unknown) => () =>
    void folderSongs(id, kept).then((songs) => (songs ? run(songs) : undefined));
  ui.menu(
    { title },
    [[
      ...(!remote.jam?.guest ? [
        { label: W.play, icon: "play", run: withSongs((songs) => player.play(songs, 0, false, "Folder", id)) },
        { label: W.shuffle, icon: "shuffle", run: withSongs((songs) => player.play(songs, 0, true, "Folder", id)) },
      ] : []),
      { label: W.playNext, icon: "playlist-play", run: withSongs((songs) => player.enqueue(songs, true)) },
      { label: W.addToQueue, icon: "playlist", run: withSongs((songs) => player.enqueue(songs, false)) },
      ...(sources.profiles?.playlists && !remote.jam?.guest ? [{ label: W.addToPlaylist, icon: "plus-circle", run: withSongs((songs) => addToPlaylist(songs)) }] : []),
      ...(remote.jam?.start === "Offered" ? [{
        label: W.startJam,
        icon: "community",
        run: withSongs(async (songs) => {
          if (!(await player.play(songs, 0, false, "Folder", id))) return;
          try {
            await remote.act(() => ask("jam_open"));
            await player.refresh();
            ui.show("devices");
          } catch (e) {
            ui.say(W.jamFailed(e, false));
          }
        }),
      }] : []),
    ]],
    at,
  );
}

/** Marks an element representing folder `id` so right-clicking or long-pressing opens [`folderMenu`]. */
export const folderMark = (id: string, title: string, kept: Kept) => ({
  "data-item": itemHref("folder", id, kept).slice(2),
  "data-title": title,
});

/** Every item's right click, wherever it is drawn: an element marked by [`itemMark`] or [`folderMark`], or a
 * link to an item's page (titled by its words), opens that item's menu at the pointer. Listened for on the
 * window, before the element's own handlers: a link inside a song's row opens the linked item's menu, not the
 * song's. */
export function itemMenu(e: MouseEvent) {
  const t = (e.target as Element | null)?.closest?.("[data-item], a[href^='#/']");
  if (!(t instanceof HTMLElement)) return;
  // The item's address, as `itemHref` writes it: its source after its id, or `~` for nori's own.
  const [kind = "", id = "", at = ""] = (t.dataset.item ?? t.getAttribute("href")!.replace(/^#\//, "")).split("/");
  if (kind === "folder" && id) {
    e.preventDefault();
    e.stopPropagation();
    const title = t.dataset.title ?? t.textContent?.trim() ?? "";
    const kept: Kept = { source: at ? decodeURIComponent(at) : null };
    folderMenu(decodeURIComponent(id), title, pointer(e), kept);
    return;
  }
  if (!WHOLES.includes(kind) || !id) return;
  e.preventDefault();
  e.stopPropagation();
  const head = { title: t.dataset.title ?? t.textContent?.trim() ?? "", line: t.dataset.line || undefined, cover: t.dataset.cover || undefined };
  const kept: Kept = at === "~" ? { source: null, mixed: true } : { source: at ? decodeURIComponent(at) : null };
  const pinned = t.dataset.pinned === undefined ? undefined : t.dataset.pinned === "true";
  wholeMenu(kind as Whole, decodeURIComponent(id), head, pointer(e), kept, t.dataset.editable !== undefined, pinned);
}

/** Plays album, playlist, artist or mix `id` and opens a jam around it, as a song's Start jam does. */
async function jamWith(kind: Whole, id: string, kept: Kept) {
  if (!(await player.playWhole(kind, id, false, kept))) return;
  try {
    await remote.act(() => ask("jam_open"));
    await player.refresh();
    ui.show("devices");
  } catch (e) {
    ui.say(W.jamFailed(e, false));
  }
}

/** Whether the playlist change went through. */
export async function changePlaylist(change: Record<string, unknown>): Promise<boolean> {
  try {
    await library.change(change);
    refreshPlaylistSearch();
    return true;
  } catch (e) {
    if (!(e instanceof Elsewhere)) ui.say(W.playlistChangeFailed(e));
    return false;
  }
}

/** Deletes `playlist` (called `name`) where it is kept, once asked whether to; whether it was. */
export async function deletePlaylist(playlist: PlaylistAt, name: string): Promise<boolean> {
  if (!(await ui.confirm(W.deleteConfirm(name), W.deleteLine, W.delete))) return false;
  return changePlaylist({ kind: "deletePlaylist", playlist });
}

/** Asks for a name and makes a playlist called that, with nothing in it. */
export async function newPlaylist() {
  const name = await ui.ask(W.newPlaylist);
  if (name) await library.change({ kind: "createPlaylist", name, songs: [] });
}

/** The sleep timer's choices; the timer itself is the core's. */
async function sleepMenu() {
  const still = ui.still();
  const choices = JSON.parse(await ask<string>("sleep_choices")) as { minutes: number; end: boolean; songs: number }[];
  if (!still()) return;
  ui.menu({ title: W.sleepTimer }, [choices.map((c) => ({ label: W.sleepChoice(c.minutes, c.end, c.songs), run: () => ask("sleep_pick", c.minutes, c.end, c.songs) }))]);
}

/** The seal on song `s`'s menu, `on` what pressing it sets; pressed, it turns and the menu stays open. */
function seal(s: Song, on: boolean): Item {
  return {
    label: on ? W.addToFavorites : W.removeFromFavorites,
    icon: on ? "seal" : "sealed",
    lit: !on,
    run: () => library.change({ kind: "star", what: "song", id: s.id, source: s.source ?? undefined, on }).then(() => player.refresh()),
    turns: () => seal(s, !on),
  };
}

/** What a song menu's action is, or null for one a browser has nothing for (downloads, details). */
function item(a: MenuAction, s: Song): Item | null {
  switch (a.action) {
    case "Favourite":
      return seal(s, !!a.on);
    case "PlayNext":
      return { label: W.playNext, icon: "playlist-play", run: () => player.enqueue([s], true) };
    case "AddToQueue":
      return { label: W.addToQueue, icon: "playlist", run: () => player.enqueue([s], false) };
    case "AddToPlaylist":
      return { label: W.addToPlaylist, icon: "plus-circle", run: () => addToPlaylist([s]) };
    case "GoToAlbum":
      return { label: W.goToAlbum, icon: "compact-disc", run: () => goItem("album", a.id!, s) };
    case "GoToArtist":
      return { label: W.goToArtist(a.name ?? "", !!a.named), icon: "user", run: () => goItem("artist", a.id!, s) };
    case "Lyrics":
      return { label: W.lyricsTimingMenu, icon: "quote-message", run: () => (ui.lyricsInfo = true) };
    case "Radio":
      return { label: W.radio, icon: "sparks", run: () => player.radio(s) };
    case "SleepTimer":
      return { label: W.sleepTimer, icon: "half-moon", run: sleepMenu };
    case "Share":
      return { label: W.share, icon: "share-ios", run: () => (ui.sharing = { kind: "Song", id: s.id, source: s.source ?? undefined, title: s.title, line: s.line || s.artist, cover: s.cover ?? "" }) };
    default:
      return null;
  }
}

/** Song `s`'s menu, opening `at`, laid out as the core places it: the seal beside the title, the bare glyphs
 * under it, then the lines most reached for, the album and artist, and the rest. Opened on a row it starts
 * with Play (`play`, what clicking the row does); `extra` the page's own entries; `inPlayer` when opened
 * from the player. */
export async function songMenu(s: Song, at: Anchor, { play, extra = [], inPlayer = false }: { play?: () => unknown; extra?: Item[] | Promise<Item[]>; inPlayer?: boolean } = {}) {
  const still = ui.still();
  const lyrics = inPlayer && !!player.shown && player.shown.song === s.key;
  const page = inPlayer ? "" : route.top;
  const { items: actions, quality } = JSON.parse(await ask<string>("menu", JSON.stringify(s), inPlayer, lyrics, page, route.arg)) as { items: MenuAction[]; quality: string | null };
  const of = (place: MenuAction["place"], more?: boolean) =>
    actions.flatMap((a): Item[] => {
      const i = a.place === place && (more === undefined || !!a.more === more) ? item(a, s) : null;
      return i ? [{ ...i, disabled: !a.enabled }] : [];
    });
  const first: Item[] = play ? [{ label: W.play, icon: "play", run: play }] : [];
  const own = await extra;
  if (!still()) return;
  ui.menu(
    { title: s.title, line: s.line || s.artist, cover: s.cover ?? "", glyphs: of("Title"), quality: quality ?? undefined },
    [[...first, ...of("Line", false), ...own], of("Names"), of("Line", true)],
    at,
    of("Glyphs"),
  );
}
