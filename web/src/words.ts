// Every word the web client shows, as the Android app words it (android/app/src/main/res/values). The core says
// what happened; the words are the client's.

import { failure } from "./errors";
import { i18n, localized, t, ta, tf, tp } from "./state/i18n.svelte";
import type { SyncState } from "./state/sync.svelte";
import { knownCount } from "./state/items";
import type { JamCall, Playlist } from "./state/types";

// JavaScript has no Bidi_Class escape. These are Unicode 16's R and AL ranges, as in
// unicode-bidi in nori-model. Arabic digits and combining marks alone aren't strong RTL.
const strongRtl = /[\u0590\u05be\u05c0\u05c3\u05c6\u05c8-\u05ff\u0608\u060b\u060d\u061b-\u064a\u066d-\u066f\u0671-\u06d5\u06e5-\u06e6\u06ee-\u06ef\u06fa-\u0710\u0712-\u072f\u074b-\u07a5\u07b1-\u07ea\u07f4-\u07f5\u07fa-\u07fc\u07fe-\u0815\u081a\u0824\u0828\u082e-\u0858\u085c-\u088f\u0892-\u0896\u08a0-\u08c9\u200f\ufb1d\ufb1f-\ufb28\ufb2a-\ufd3d\ufd50-\ufdce\ufdf0-\ufdfc\ufe70-\ufefe\u{10800}-\u{1091e}\u{10920}-\u{10a00}\u{10a04}\u{10a07}-\u{10a0b}\u{10a10}-\u{10a37}\u{10a3b}-\u{10a3e}\u{10a40}-\u{10ae4}\u{10ae7}-\u{10b38}\u{10b40}-\u{10d23}\u{10d28}-\u{10d2f}\u{10d3a}-\u{10d3f}\u{10d4a}-\u{10d68}\u{10d6f}-\u{10e5f}\u{10e7f}-\u{10eaa}\u{10ead}-\u{10efb}\u{10f00}-\u{10f45}\u{10f51}-\u{10f81}\u{10f86}-\u{10fff}\u{1e800}-\u{1e8cf}\u{1e8d7}-\u{1e943}\u{1e94b}-\u{1eeef}\u{1eef2}-\u{1efff}]/u;

/** Use only when mixing a name with other display text. */
export function isolate(name: string): string {
  return strongRtl.test(name) ? `\u2068${name}\u2069` : name;
}

/** The hosts a plugin names by name: not `lan`, `server` or `*`. */
const named = (net: string[]) => net.filter((h) => !["lan", "server", "*"].includes(h));

/** A `SyncEvent` as the worker says it: its `kind`, its fields beside it. */
export type SyncEventSaid =
  | { kind: "NewDevice" | "DeviceLeft" | "Unpaired" | "UpdateOther"; name: string }
  | { kind: "UpdateThis" | "CopyTooLarge" }
  | { kind: "Refused"; refused: string }
  | { kind: "Conflict"; id: string; profile: string; kept: string; other: string }
  | { kind: "RemovedWhileChanged"; id: string; profile: string; removed: string; changed: string }
  | { kind: "CertificateDropped"; profile: string };

/** A length: "3:07", or "1:02:03" from an hour. */
const clock = (ms: number) => {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
};

function statsDuration(ms: number, estimated: boolean) {
  if (estimated && ms <= 0) return "";
  const unit = (value: number, unit: string) => new Intl.NumberFormat(i18n.lang, { style: "unit", unit, unitDisplay: "narrow" }).format(value);
  const minutes = Math.floor(ms / 60000);
  const hours = Math.floor(minutes / 60);
  const duration = [hours && unit(hours, "hour"), minutes % 60 && unit(minutes % 60, "minute")].filter(Boolean).join(" ");
  return (estimated ? "≈" : "") + (duration || unit(Math.floor(ms / 1000), "second"));
}

const serverUnreachable = () => t("The browser couldn’t reach the server. Check the address, HTTPS, and whether the server allows requests from this site (CORS).");

function serverProblem(error: unknown, signingIn = false): string | undefined {
  const e = failure(error);
  switch (e.kind) {
    case "transport":
      switch (e.failureKind) {
        case "Other": return t("Check the server address.");
        case "Timeout": return t("The server took too long to respond. Try again.");
        default: return serverUnreachable();
      }
    case "http":
      switch (e.status) {
        case 401: return signingIn ? t("Check your username and password (HTTP 401).") : t("The server requires sign-in (HTTP 401).");
        case 403: return t("The server denied access (HTTP 403).");
        case 404: return signingIn ? t("The server API wasn’t found (HTTP 404). Check the server address.") : t("The requested resource wasn’t found (HTTP 404).");
        case 429: return t("The server is receiving too many requests (HTTP 429). Try again in a moment.");
        default:
          return e.status >= 500 ? tf("The server returned an error (HTTP %1$d). Try again later.", e.status) : tf("The server refused the request (HTTP %1$d).", e.status);
      }
    case "api":
      switch (e.apiCode) {
        case 40: return t("Check your username and password.");
        case 50: return t("This account doesn’t have access.");
        case 70: return t("The requested item wasn’t found on the server.");
        default: return e.detail || t("The server rejected the request.");
      }
    case "playlistReadOnly": return t("This playlist is read-only for your account.");
    case "playlistChanged": return t("This playlist changed. Reopen it and try again.");
    case "libraryUnconfirmed": return t("The device with the files didn’t confirm the change.");
    case "parse": return t("That address answered, but not as expected. Check the URL (and any reverse-proxy path).");
    case "storage": return t("Couldn’t access the browser’s saved data.");
  }
}

function playbackFailed(error: unknown): string {
  const e = failure(error);
  switch (e.kind) {
    case "output": return t("Couldn’t start audio in this browser. Check your audio output.");
    case "network": return serverUnreachable();
    case "audio": return t("This track’s audio format is unsupported or the file is damaged.");
    case "missingFile": return t("This track couldn’t be found.");
    case "source": return t("Couldn’t read this track.");
    case "signIn": return t("Sign in to play.");
    case "blocked": return t("Blocked by the music service.");
    case "other": return t("Couldn’t play this track.");
    case "api":
      if (e.apiCode === 70) return t("This track couldn’t be found.");
      break;
  }
  return serverProblem(e) || t("Couldn’t play this track.");
}

function jamFailed(error: unknown, joining: boolean): string {
  const e = failure(error);
  switch (e.kind) {
    case "browserLan": return t("Open this Jam in the nori app");
    case "invalidInvite": return t("Not a Jam invite");
    case "noSyncServer": return t("To start a Jam, turn on “Use a sync server”.");
    case "remoteOff": return t("Turn on remote control and Jams in Settings.");
    default: return serverProblem(e) || (joining ? t("Couldn’t join the Jam") : t("Couldn’t update the Jam."));
  }
}

/** What a repair couldn't read back whole, by the core's `UserData` name. */
function lostWords(data: string): string {
  switch (data) {
    case "Settings": return t("settings");
    case "SoundProfiles": return t("sound profiles");
    case "Favorites": return t("favorites");
    case "Playlists": return t("playlists");
    case "Searches": return t("recent searches");
    case "History": return t("play history");
    case "MixExclusions": return t("songs excluded from mixes");
    case "Unsent": return t("changes not yet sent");
    case "Downloads": return t("downloads");
    default: return t("the queue");
  }
}

/** What repairing the damaged databases did as they opened (the core's `Repair`). */
function repaired(repair: { lost: string[]; saved: boolean }): string {
  const done = repair.saved ? t("nori found its data damaged and repaired it.") : t("nori can’t save its data in this browser; changes last until the page closes.");
  return repair.lost.length ? tf("%1$s Some of it was lost: %2$s.", done, repair.lost.map(lostWords).join(", ")) : done;
}

export const W = localized({
  appName: "nori",
  server: "Server",
  user: "User",
  password: "Password",
  signIn: "Sign In",
  signingIn: "Signing In",
  signInFailed: (error: unknown) => `${t("Couldn’t sign in.")} ${serverProblem(error, true) ?? t("Try again.")}`,
  httpsRequired: "Open nori over HTTPS, or use localhost on the computer running nori.",
  startupFailed: "Couldn’t start nori. Reload the page to try again.",
  /** Why the profile in use did not open: its data unreadable, or what was said. */
  unopened: (error: unknown) => {
    const e = failure(error);
    if (e.kind === "repairing") return t("nori’s data is being repaired. Try again in a moment.");
    if (e.kind === "noProvider") return t("This profile’s plugin isn’t installed here.");
    return serverProblem(error) ?? e.detail ?? "";
  },
  tryAgain: "Try Again",
  repaired,
  pageFailed: (error: unknown) => `${t("Couldn’t load this page.")} ${serverProblem(error) ?? t("Try again.")}`,
  playbackFailed,
  signOut: "Sign out",
  // The first run: the welcome, where the music is, then the questions once it signs in (the core's `setup`).
  welcomeWhere: "Where's your music?",
  welcomeLibrary: "Your library",
  welcomeServerAbout: "Or another OpenSubsonic server",
  subsonic: "OpenSubsonic",
  jellyfin: "Jellyfin",
  jellyfinAbout: "Music on your Jellyfin server",
  jellyfinHint: "Leave user and password blank for Quick Connect.",
  quickConnect: "Quick Connect",
  quickConnectHow: "In Jellyfin, open Quick Connect and enter this code.",
  provider: (kind: string) => kind === "local" ? t("Local files") : kind === "jellyfin" ? "Jellyfin" : "OpenSubsonic",
  subsonicAbout: "Navidrome and other servers",
  local: "Local files",
  libraryElsewhere: "On another device",
  loadPairedLibrary: "Load the player to browse music on your other device.",
  waitingForFiles: "These files are on another device. Open nori there.",
  /** Under a profile no one signs in to (the desktop's `no_user`). */
  noUser: (kind: string) => (kind === "local" ? t("On this computer") : kind === "jellyfin" ? t("Not signed in") : t("API key")),
  localAbout: "Music in a folder on this computer",
  welcomeSignIn: "Sign in",
  entryServer: "Navidrome, Jellyfin or another server",
  serverSignIn: "Sign in to your server",
  welcomeConnect: "Connect",
  providerChoose: "Choose a provider",
  chooseFolder: "Choose folder",
  readingFolder: "Reading the folder…",
  /** A local profile's folder this visit hasn't been allowed to read yet: what its row asks. */
  folderAgain: (name: string) => (name ? tf("Allow nori to read %1$s again", isolate(name)) : t("Choose your music folder again")),
  continueOn: "Continue",
  setupSkip: "Skip",
  setupStart: "Start listening",
  /** A question's title, by the core's `SetupStep`. */
  setupSteps: { Listening: "Between songs", Online: "Online extras", Look: "Make it yours", Pair: "Pair a device" } as Record<string, string>,
  /** An answer's name and line, by the core's `SetupAnswer`. */
  setupAnswers: {
    NoMixing: ["No mixing", "Songs play whole, one after another"],
    AutoMix: ["AutoMix", "Loops, tempo bends and drops, like a DJ"],
  } as Record<string, [string, string]>,
  home: "Home",
  library: "Library",
  search: "Search",
  settings: "Settings",
  listenNow: "Listen now",
  continueLabel: "Continue",
  resume: "Resume",
  /** Where an offered queue stands: "Nori Sessions · 3 of 16". */
  offerPlace: (artist: string, at: number, of: number) => tf("%1$s · %2$d of %3$d", isolate(artist), at, of),
  artists: "Artists",
  albums: "Albums",
  songs: "Songs",
  favorites: "Favorites",
  playlists: "Playlists",
  myPlaylists: "My playlists",
  sharedPlaylists: "Shared playlists",
  favorite: "Favorite",
  autoMix: "AutoMix",
  /** The transition planned or heard, drawn in the player (MixView.svelte). */
  mix: "Mix",
  mixing: "Mixing",
  mixPreview: "Preview",
  seeMix: "See mix",
  followMix: "Follow mix",
  fullMix: "Full mix",
  zoomMix: "Zoom in",
  mixBass: "Bass",
  /** What a transition does at a cue, and in a line (the core's `MixMove`). */
  mixMove: { Blend: "Blend in", Roll: "Roll", Filter: "Filter", RollFilter: "Roll & filter", BassSwap: "Bass swap", Handoff: "Handoff", Echo: "Echo", Reverb: "Reverb", Brake: "Brake", Loop: "Loop" },
  mixMoveInfo: {
    Blend: "The next song fades in.",
    Roll: "The beat repeats in shorter slices.",
    Filter: "The filter changes the tone.",
    RollFilter: "The beat repeats as the filter sweeps.",
    BassSwap: "The bass moves to the next song.",
    Handoff: "The next song takes over.",
    Echo: "The outgoing song echoes away.",
    Reverb: "The sound trails off into reverb.",
    Brake: "The outgoing song slows to a stop.",
    Loop: "A section repeats to keep the beat.",
  },
  /** A place in a mix, to a tenth of a second: "0:07.4". */
  mixTime: (ms: number) => {
    const tenths = Math.floor((ms + 50) / 100);
    return `${Math.floor(tenths / 600)}:${String(Math.floor(tenths / 10) % 60).padStart(2, "0")}.${tenths % 10}`;
  },
  /** A song's album as the player names it, when it has none but a release to open. */
  single: "Single",
  empty: "Nothing here yet",
  /** A list with nothing in it, by the core's `LibrarySection`, and the line under. */
  none: { All: "No playlists or favorites yet", Albums: "No albums", Artists: "No artists", Songs: "No songs", Playlists: "No playlists", Genres: "No genres", Decades: "Decades", Folders: "No folders", Radio: "No stations yet", Favourites: "No favorites", History: "Nothing played yet" } as Record<string, string>,
  noneLine: { Decades: "No songs with a release year", Playlists: "Playlists you make or save gather here.", Favourites: "Songs you mark with the seal gather here.", History: "Or listening history is off in Settings, under Library." } as Record<string, string>,
  /** Where the seek bar would be while a radio station plays. */
  live: "Live",
  newStation: "New station",
  stationName: "Name",
  streamUrl: "Stream URL",
  stationFailed: (e: unknown) => serverProblem(e) || t("Failed"),
  noneYet: "Your library has none yet.",
  /** Under a list its field left nothing of. */
  nothingHas: (text: string) => t("Nothing here has “{text}” in its name.").replace("{text}", text),
  forYou: "For you",
  /** The mixes on "For you", by the core's `MixName`. */
  mixNames: { Favourites: "Favorites", QuickPicks: "Quick picks", Discover: "Discover", Rewind: "Rewind", ListenAgain: "Listen again", Top: "Top songs" } as Record<string, string>,
  /** Under a mix's name: what it is made from. */
  /** The page of which rows Home shows, in what order. */
  homeRowsPage: "Home rows",
  /** Home's rows, by the core's `HomeRow`. */
  homeRows: {
    Playlists: "Playlists",
    Recent: "Recently played",
    Newest: "Recently added",
    NewReleases: "New releases",
    Frequent: "Most played albums",
    TopSongs: "Most played songs",
    Random: "Random",
    Starred: "Favorite albums",
  } as Record<string, string>,
  /** The Library's sections, by the core's `LibrarySection`. */
  librarySections: { All: "All", Albums: "Albums", Artists: "Artists", Songs: "Songs", Playlists: "Playlists", Genres: "Genres", Decades: "Decades", Folders: "Folders", Radio: "Radio", Favourites: "Favorites", History: "History" } as Record<string, string>,
  /** A decade by its first year: "1990s". */
  decade: (start: number) => tf("%1$ds", start),
  /** A folder's title: its name, or Folder when unnamed. */
  folderTitle: (name: string) => name.trim() || t("Folder"),
  /** A folder's list head (folders, songs and duration), each part only when present. */
  folderCaption: (folders: number, songs: number, seconds: number) => {
    const parts: string[] = [];
    if (folders > 0) parts.push(tp("folders", folders, "%d folder", "%d folders"));
    if (songs > 0) {
      parts.push(tp("songs", songs, "%d song", "%d songs"));
      if (seconds > 0) parts.push(clock(seconds * 1000));
    }
    return parts.join(" · ");
  },
  /** The songs list's orders, by the core's names (`song_sorts`). */
  songSorts: { TITLE: "Title", ARTIST: "Artist", ALBUM: "Album", YEAR: "Year", ADDED: "Added", RECENT: "Played", PLAYS: "Most played", LONGEST: "Longest" } as Record<string, string>,
  /** The artists list's orders, by the core's names (`artist_sorts`). */
  artistSorts: { name: "Name", recent: "Played", frequent: "Most played", favorite: "Favorites" } as Record<string, string>,
  /** The All page's orders, by the core's names (`library_sorts`). */
  librarySorts: { favorite: "Favorites", recent: "Played", frequent: "Most played", name: "Name", random: "Random" } as Record<string, string>,
  /** The playlists list's orders, by the core's names (`playlist_sorts`). */
  playlistSorts: { name: "Name", recent: "Played", favorite: "Favorites" } as Record<string, string>,
  /** A playlist's own songs' orders, by the core's names (`PlaylistSongSort`). */
  playlistSongSorts: { custom: "Custom order", title: "Title", artist: "Artist", album: "Album", added: "Added", favorite: "Favorites", length: "Length" } as Record<string, string>,
  /** The genres list's orders, by the core's names (`genre_sorts`). */
  genreSorts: { songs: "Songs", name: "Name" } as Record<string, string>,
  /** The decades list's one order, by the core's name (`decade_sorts`). */
  decadeSorts: { decade: "Decade" } as Record<string, string>,
  /** Which way the decades list runs, by the core's `way`. */
  decadeWays: { down: "Newest first", up: "Oldest first" } as Record<string, string>,
  clearHistory: "Clear history",
  listeningStats: "Listening stats",
  listening: "Listening",
  /** The listening stats' choices, by the core's names (`StatsPeriod`, `StatsSource`). */
  statsPeriods: { Week: "Week", Month: "Month", Year: "Year", AllTime: "All time" } as Record<string, string>,
  statsSources: { Device: "This device", ServerAccount: "All devices" } as Record<string, string>,
  statsDuration,
  statsHeadline: (time: string) => time ? tf("plays · %1$s listened", time) : t("plays on your server account"),
  statsServerNote: (h: string | null) => {
    switch (h) {
      case "Recent": return t("Only recent account history is available. Time is estimated from known song lengths.");
      case "SignInRequired": return t("Sign in to see listening history across devices.");
      case "Unsupported": return t("This source doesn’t share listening history across devices.");
      case "Failed": return t("Couldn’t load your account’s listening history.");
      case "Unreached": return t("Your server didn’t answer. Showing the plays fetched before.");
      case "Unavailable": return t("Your server doesn’t share listening history. It needs Navidrome 0.59 or later and a password login.");
      default: return t("Navidrome counts plays since version 0.59. Time is estimated from known song lengths.");
    }
  },
  /** "Most around 21:00, mostly on Fridays". */
  statsHabit: (hour: number, weekday: number | null) => {
    const days = ta("stats_weekdays", ["Mondays", "Tuesdays", "Wednesdays", "Thursdays", "Fridays", "Saturdays", "Sundays"]);
    return weekday === null ? tf("Most around %1$d:00", hour) : tf("Most around %1$d:00, mostly on %2$s", hour, days[weekday]);
  },
  /** What a number of the listening stats counts, by the core's `StatKind`. */
  statKinds: { Songs: "songs", Artists: "artists", Albums: "albums", Skips: "skips", ActiveDays: "active days", DayStreak: "day streak" } as Record<string, string>,
  whenYouListen: "When you listen",
  topSongs: "Top songs",
  topArtists: "Top artists",
  topAlbums: "Top albums",
  topGenres: "Top genres",
  filter: "Filter",
  filterValues: "Filter values",
  nothingMatchesValues: "Nothing matches",
  filterSongs: "Filter songs",
  any: "Any",
  genre: "Genre",
  year: "Year",
  grouping: "Grouping",
  mood: "Mood",
  releaseType: "Release type",
  compilation: "Compilation",
  compilations: "Compilations",
  notCompilations: "Not compilations",
  nothingMatchesFilter: "Nothing matches these filters",
  nothingMatches: (q: string) => tf("Nothing matches \"%1$s\"", q),
  /** The album grid's orders, by the server's names (`album_sorts`). */
  albumSorts: {
    alphabeticalByName: "Title",
    artistRows: "Artist",
    byYear: "Year",
    newReleases: "New releases",
    newest: "Added",
    frequent: "Most played",
    random: "Random",
    recent: "Played",
  } as Record<string, string>,
  sortBy: "Sort by",
  filterAlbums: "Filter albums",
  /** A page's field, by what it lists. */
  findIn: (list: string) => t("Find in {value}").replace("{value}", list),
  /** An artist's shelf, by the core's `ReleaseKind`. */
  shelf: (kind: string) =>
    t(({ Album: "Albums", Ep: "EPs", Single: "Singles", Live: "Live", Compilation: "Compilations", Soundtrack: "Soundtracks", Remix: "Remixes", Other: "Others" } as Record<string, string>)[kind] ?? ""),
  releases: (n: number) => tp("releases", n, "%d release", "%d releases"),
  disc: (n: number) => tf("Disc %1$d", n),
  discTitled: (n: number, title: string) => tf("Disc %1$d · %2$s", n, isolate(title)),
  showAll: "Show all",
  showLess: "Show less",
  back: "Back",
  play: "Play",
  playOriginal: "Play original",
  pause: "Pause",
  shuffle: "Shuffle",
  next: "Next",
  previous: "Previous",
  repeat: "Repeat",
  repeatOne: "Repeat one",
  autoplay: "Autoplay",
  seek: "Position",
  playNext: "Play next",
  addToQueue: "Add to queue",
  remove: "Remove",
  removed: (title: string) => tf("Removed “%1$s”", isolate(title)),
  clear: "Clear",
  cleared: (n: number) => tp("queue_cleared", n, "Cleared %1$d song", "Cleared %1$d songs"),
  previousQueue: "Previous queue",
  restoreQueue: "Restore",
  undo: "Undo",
  more: "More",
  newMix: "New mix",
  less: "Less",
  similarArtists: "Similar artists",
  lastFm: "last.fm",
  musicBrainz: "MusicBrainz",
  cancel: "Cancel",
  done: "Done",
  close: "Close",
  /** The keys' sheet (`?`): its groups and rows, in the desktop's words (crates/desktop/src/keys.rs). */
  keys: {
    title: "Keyboard shortcuts",
    controls: "Controls",
    view: "View",
    list: "Lists and pages",
    play: "Play or pause",
    skip: "Next song, previous (or the start of this one)",
    seek: "Back or forward 5 seconds",
    seekLong: "Back or forward 30 seconds",
    volume: "Volume up or down",
    shuffle: "Shuffle the queue on or off",
    repeat: "Repeat: off, all, one",
    search: "Search",
    sections: "Home, All, Albums, Artists, Songs, Playlists, Genres, Decades, Folders, Favorites",
    step: "The page's kind, tab or period before or after, or the section",
    queue: "Playing Next",
    lyrics: "Lyrics",
    devices: "Devices",
    nowPlaying: "Now Playing",
    move: "Move",
    grid: "Move in a grid once a card is chosen, or open and close a folder",
    ends: "First or last",
    open: "Open, or play from here",
    queueIt: "Add to the queue, or play next",
    playIt: "Play what is chosen, or shuffle it; with nothing chosen, the page",
    star: "Favorite or not",
    menu: "The menu of what is selected, or of the song playing in the player",
    letGo: "Let go of what is chosen",
  },
  addToFavorites: "Add to favorites",
  removeFromFavorites: "Remove from favorites",
  addToPlaylist: "Add to playlist",
  playlistChangeFailed: (e: unknown) => serverProblem(e) || t("Could not edit the playlist"),
  playlistLoadFailed: (e: unknown) => serverProblem(e) || t("Could not load playlists"),
  newPlaylist: "New playlist",
  importFromSpotify: "Import from Spotify",
  importPlaylist: "Import playlist",
  importFromLink: "From a Spotify link",
  importFromFile: "From a file",
  /** "Finding songs: 48 of 201 · 3:40 left", the time once it can be said. */
  importFinding: (looked: number, songs: number, secondsLeft: number | null) => {
    const finding = tf("Finding songs: %1$d of %2$d", looked, songs);
    if (secondsLeft === null) return finding;
    return `${finding} · ${secondsLeft < 60 ? tf("%1$d s left", secondsLeft) : tf("%1$s left", clock(secondsLeft * 1000))}`;
  },
  importFileEmpty: "No playlists in this file",
  playlistsInFile: "Playlists in this file",
  /** Why a link gave no list to import (the worker's `playlist_link_read`). */
  linkUnread: (kind: "notAList" | "unreadable") => (kind === "unreadable" ? t("Spotify doesn’t show this. A playlist may be private.") : t("Not a Spotify playlist or album link")),
  /** An import list's name: a Spotify export's liked songs have none. */
  importName: (name: string | null) => name ?? t("Liked Songs"),
  importFound: (found: number, songs: number) => tf("%1$d of %2$d found", found, songs),
  importCut: (songs: number) => tf("Spotify gave only the first %1$d songs.", songs),
  notFound: "Not found",
  leftOut: "Left out",
  leaveOut: "Leave out",
  createPlaylist: "Create playlist",
  sync: "Sync",
  syncing: "Syncing…",
  /** What syncing an imported playlist changed, the added and the removed, or that nothing did. */
  synced: (added: number, removed: number) => {
    const parts = [...(added ? [tf("%1$d added", added)] : []), ...(removed ? [tf("%1$d removed", removed)] : [])];
    return parts.length ? parts.join(" · ") : t("Already in sync");
  },
  syncUnreadable: "Its link no longer shows this playlist",
  syncFailed: (e: unknown) => serverProblem(e) || t("Could not sync the playlist"),
  searching: "Searching…",
  playlistCreated: (name: string) => tf("Created %1$s", isolate(name)),
  newPlaylistNamed: (name: string) => `${t("New playlist")} “${isolate(name)}”`,
  findOrName: "Find a playlist or name a new one",
  addedTo: (name: string) => tf("Added to %1$s", isolate(name)),
  delete: "Delete",
  playlistName: "Playlist name",
  /** What a playlist offered for `asked` songs has of them: its size when none, if known. */
  playlistHolds: (holds: number, asked: number, songs?: number) =>
    holds === 0 ? (songs === undefined ? "" : W.songCount(songs)) : holds === asked ? tp("playlist_has_all", asked, "Has it", "Has all %d") : tf("Has %1$d of %2$d", holds, asked),
  rename: "Rename",
  editPlaylist: "Edit playlist",
  playlistSaved: "Playlist saved",
  saveM3u: "Save M3U",
  deletePlaylist: "Delete playlist",
  deleteConfirm: (name: string) => tf("Delete “%1$s”?", isolate(name)),
  deleteLine: "This can’t be undone.",
  reorder: "Drag to reorder",
  moveUp: "Move up",
  moveDown: "Move down",
  removeFromPlaylist: "Remove from playlist",
  goToAlbum: "Go to album",
  goToArtist: (name: string, named: boolean) => (named ? tf("Go to %1$s", isolate(name)) : t("Go to artist")),
  radio: "Instant mix",
  startJam: "Start a Jam here",
  sleepTimer: "Sleep timer",
  lyricsTimingMenu: "Lyrics timing",
  /** One of the sleep timer's choices: "30 minutes", "End of track", "After 3 songs", or "Off" (all zeros). */
  sleepChoice: (minutes: number, end: boolean, songs: number) =>
    end ? t("End of track") : songs > 0 ? tp("sleep_songs", songs, "After 1 song", "After %d songs") : minutes > 0 ? tp("sleep_minutes", minutes, "1 minute", "%d minutes") : t("Off"),
  mixEmpty: "The server has nothing like it.",
  nothingToPlay: "Nothing to play.",
  lyrics: "Lyrics",
  queue: "Queue",
  playingNext: "Playing next",
  history: "History",
  showCurrentSong: t("Show current song"),
  queueFrom: (album: string) => tf("From %1$s", isolate(album)),
  noLyrics: "No lyrics",
  lyricsFailed: "Couldn’t check lyrics. Reopen Lyrics to try again.",
  lyricsLoading: "Looking for lyrics",
  followLyrics: "Follow lyrics",
  lyricsInfo: "Lyrics",
  lyricsFrom: "Source",
  lyricsTiming: "Timing",
  lyricsSooner: "Earlier",
  lyricsLater: "Later",
  lyricsReset: "Reset",
  timing: (at: { kind: string; ms: number; automatic?: number | null }) => {
    const ms = (v: number) => `${v > 0 ? "+" : ""}${Math.round(v)}`;
    const automatic = (v: number) => (v === 0 ? t("Checked against the singing: on time") : tf("Adjusted automatically by %1$+d ms", ms(v)));
    if (at.kind === "Yours") return [tf("Adjusted by you: %1$+d ms", ms(at.ms)), ...(at.automatic != null ? [automatic(at.automatic)] : [])].join(" · ");
    if (at.kind === "DoesNotFit") return t("Checked against the singing: does not fit");
    if (at.kind === "Unsure") return t("Checked against the singing: can't tell");
    if (at.kind === "Automatic") return automatic(at.ms);
    return t("Not checked against the singing yet");
  },
  origins: {
    Server: "Your server",
    Binilyrics: "Binilyrics",
    BetterLyrics: "BetterLyrics",
    Paxsenix: "Paxsenix",
    LyricsPlus: "Lyrics+",
    PaxsenixMusixmatch: "Musixmatch",
    Unison: "Unison",
    Netease: "NetEase",
    Kugou: "KuGou",
    Lrclib: "LRCLIB",
    PaxsenixSpotify: "Spotify",
    YoutubeMusic: "YouTube Music",
  } as Record<string, string>,
  nothingPlaying: "Not playing",
  nowPlayingBar: "Now playing bar",
  loadingPlayer: "Starting the player",
  searchHint: "Artists, albums and songs",
  noResults: "Nothing found",
  searchAll: "All",
  topResult: "Top result",
  /** What the search's top result is, over its name. */
  topKind: { songs: "Song", albums: "Album", artists: "Artist", playlists: "Playlist" } as Record<string, string>,
  /** A scope's chip on the search page, as Android's. */
  notInLibraryYet: "Not in library yet",
  searchFallback: (reason: string) => (reason ? tf("Server search failed: %1$s — showing offline results", reason) : t("Server search failed — showing offline results")),
  recentSearches: "Recent searches",
  clearSearches: "Clear",
  noSongs: "No songs yet",
  moreSongsComing: "More songs on the way",
  loading: "Loading",
  failed: (why: string) => tf("Something went wrong: %1$s", why),
  songCount: (n: number) => tp("songs", n, "%d song", "%d songs"),
  /** The quiet line under a playlist: how many songs it holds or, where its source does not count them, its comment. */
  playlistLine: (p: Playlist): string => {
    const count = knownCount(p);
    return count === undefined ? (p.comment ?? "") : W.songCount(count);
  },
  albumCount: (n: number) => tp("albums", n, "%d album", "%d albums"),
  /** A list's head: "8 songs · 36:28". */
  /** What plays next in the queue: its song count, then its length when known. */
  nextCaption: (n: number, seconds: number) => (seconds > 0 ? W.listCaption(n, seconds) : W.songCount(n)),
  listCaption: (n: number, seconds: number) => `${tp("songs", n, "%d song", "%d songs")} · ${clock(seconds * 1000)}`,
  time: clock,
  /** The heads over a list of songs in columns. */
  songHeads: { song: "Song", artist: "Artist", album: "Album", time: "Time" },
  profiles: "Profiles",
  thisProfile: "This profile",
  addProfile: "Add profile",
  manageProfiles: "Manage profiles",
  inUse: "In use",
  edit: "Edit",
  save: "Save",
  connecting: "Connecting…",
  signedOut: "Signed out",
  signInHere: "Sign in to see your own Home, your library and your likes.",
  signInAgainTitle: (name: string) => tf("Sign in to %1$s?", isolate(name)),
  signInAgainLine: (name: string) => tf("%1$s signed you out. Sign in again to see your library and likes.", isolate(name)),
  removeProfileTitle: (name: string) => tf("Remove %1$s?", isolate(name)),
  removeProfileLine: "What nori keeps for it on this device goes with it.",
  profilesUnsaved: "Could not save the profiles.",
  removeProfileEverywhere: "It’s removed from all your devices.",
  /** A plugin's profile, synced to a browser, which runs no plugins. */
  profileUnavailable: "Unavailable: its plugin can’t run here",
  scrobbling: "Scrobbling",
  newGroup: "New group",
  newGroupAbout: "Several profiles as one library",
  newGroupHow: "Open the group to add profiles, or drag them onto it in Settings.",
  groupNameExample: "Everything",
  createGroup: "Create group",
  formServer: "Server",
  formAccount: "Account",
  serverUrlExample: "https://music.example.com",
  moveToGroup: "Move to group",
  noGroup: "No group",
  showProfiles: "Show profiles",
  hideProfiles: "Hide profiles",
  choosePicture: "Choose picture",
  removePicture: "Remove picture",
  /** Why a picture picked for a profile's circle wasn't taken (the core's `PictureError`). */
  pictureError: (error: unknown) => {
    const e = failure(error);
    switch (e.kind === "picture" && e.failureKind) {
      case "TooLarge": return t("That picture is too large");
      case "Unreadable": return t("nori can't read that picture");
      default: return t("The picture couldn't be saved");
    }
  },
  /** The members a group's line names (the core's `group_line`; null: none), each by what it is called among them (`member_label`), else by its kind. */
  membersLine: (members: { label: string; kind: string }[] | null) =>
    !members ? "" : members.length ? members.map((m) => m.label || W.provider(m.kind)).join(", ") : t("No profiles yet"),
  scrobblingNote: "Plays go to each one that's on, whatever this profile plays from",
  scrobbler: (kind: string) => ({ listenbrainz: "ListenBrainz", librefm: "Libre.fm", lastfm: "Last.fm" })[kind] ?? kind,
  addScrobbler: (kind: string) => tf("Add %1$s", W.scrobbler(kind)),
  addScrobblerAccount: "Add scrobbler",
  /** The profile's own server, first among where its plays go. */
  scrobblerBuiltIn: "Built in",
  profileName: "Name",
  showSources: "Show source badges",
  badgesDetail: "Mark covers with the profile each song comes from.",
  playbackOnly: "Playback only",
  addProfiles: "Add profiles",
  noLibrary: "No library yet",
  showInLibrary: "Show in library",
  useForPlayback: "Use for playback only",
  editProfile: "Edit profile",
  groupName: "Group name",
  editGroup: "Edit group",
  moveOut: "Move out of group",
  removeGroupLine: "The profiles will stay in nori. The group’s queue and mixes will be deleted.",
  groupNeedsLibrary: "Add a library profile in Settings to use this group.",
  editPicture: "Edit picture",
  advanced: "Advanced",
  jamUser: "Jam guest username",
  jamPassword: "Jam guest password",
  jamAccessHint: "Use a separate, restricted account. Requires HTTPS. Anyone admitted to a Jam can reuse its access after leaving. Revoke the guest account on your server to end access.",
  addScrobblerTitle: "Add a scrobbler",
  /** What an account costs, where it does. */
  scrobblerCost: (kind: string) => (kind === "lastfm" ? t("Needs Last.fm Pro") : ""),
  scrobblerHelp: (kind: string) => (kind === "lastfm" ? t("Get an API key") : t("Get your token")),
  scrobblerContinue: (kind: string) => tf("Continue on %1$s", W.scrobbler(kind)),
  openInBrowser: "Open in browser",
  openInNori: "Open in nori",
  signInBrowserFailed: "Couldn’t open the browser. Copy the link to open it yourself.",
  copyLinkFailed: "Couldn’t copy the link",
  linkCopied: "Link copied",
  scrobblerAllow: (kind: string) => tf("Allow nori on %1$s, then come back and tap Done.", W.scrobbler(kind)),
  scrobblerPasswordNote: "The password signs in once; only the session is kept.",
  scrobblerAddressNote: (kind: string) =>
    kind === "librefm" ? t("Empty for Libre.fm. Another GNU FM server: its API address.") : t("Empty for ListenBrainz. Maloja, Koito: their ListenBrainz API address."),
  /** What a field adding a scrobbling account asks. */
  scrobblerField: { token: "User token", apiKey: "API key", secret: "Shared secret", user: "User", password: "Password", address: "Address" },
  add: "Add",
  profileIcon: "Icon",
  /** What an icon is called on the picker; a server's own mark is named after its kind of server. */
  profileIcons: { Letter: "Letter", Provider: "OpenSubsonic", Sing: "Singing", Surprise: "Surprised", Talking: "Talking", LookUp: "Looking up", Satisfied: "Smiling", Think: "Thinking", Picture: "Your picture" } as Record<string, string>,
  plugins: "Plugins",
  pluginsGet: "Get plugins",
  pluginsEmpty: "Plugins add music sources, sounds and more.",
  pluginsEvery: "All plugins",
  pluginsSearch: "Search plugins",
  pluginsNoneFound: "No plugins found",
  pluginsUpdates: "Updates",
  pluginsAsking: "Asking the repo…",
  pluginRepoUnreachable: "Couldn’t reach nori’s plugins",
  pluginRepoOfficial: "nori",
  pluginFit: {
    Unknown: "Not checked for a browser yet",
  },
  pluginsInstalled: "Installed",
  /** A category of plugins (`section::CATEGORIES`), as its page is called. */
  pluginCategory: (c: string) => t(({ service: "Services", device: "Devices", playback: "Playback" } as Record<string, string>)[c] ?? "More"),
  pluginInstall: "Install",
  pluginInstalling: "Installing…",
  pluginInstallFailed: "Couldn’t install it. Nothing changed.",
  pluginCatalogRefreshFailed: "Couldn’t refresh the plugin catalog.",
  pluginRefused: {
    NotListed: "It isn’t the package its repo lists. Nothing changed.",
    Signature: "Its signature doesn’t match its author’s key. Nothing changed.",
    OtherKey: "It isn’t signed by the author it was installed from. Remove the plugin to install it.",
  },
  pluginsInstallFile: "Install from file",
  pluginFromFile: "From a file",
  pluginFromFileLine: "Installed from a file",
  pluginVersion: (v: string) => tf("Version %1$s", v),
  pluginUpdate: "Update",
  pluginUpdateTo: (v: string) => tf("Update to %1$s", v),
  pluginUpdateLine: (from: string, to: string) => `${from} → ${to}`,
  pluginUpToDate: "Installed",
  pluginAbout: "About",
  pluginVersions: "Versions",
  pluginSource: "Source",
  pluginKeepVersion: "Keep this version",
  pluginMoveUp: "Move up",
  pluginMoveDown: "Move down",
  pluginOn: "On",
  pluginRemove: "Remove",
  pluginRemoveTitle: (name: string) => tf("Remove %1$s?", isolate(name)),
  pluginRemoveText: "Its own settings go with it.",
  pluginLevel: (label: string, value: string) => `${isolate(label)} · ${isolate(value)}`,
  pluginMayTitle: "What it may do",
  allowAnyHostTitle: (name: string) => tf("Let %1$s reach any website?", isolate(name)),
  anyHostReach: "It can send what it sees to any site, not only those it names.",
  allow: "Allow",
  /** What a plugin is: its extension points and whether it changes nori's values. */
  pluginKinds(points: string[], overrides: boolean) {
    const kinds: Record<string, string> = {
      provider: "Music source",
      "sound-stage": "Sound",
      lyrics: "Lyrics",
      automix: "AutoMix",
      scrobbler: "Scrobbling",
      "device-control": "Device controls",
      slots: "Adds to screens",
      deciders: "Chooses what plays",
      preparation: "Prepares songs",
      notification: "Notification buttons",
    };
    return [...points.flatMap((p) => (kinds[p] ? [t(kinds[p])] : [])), ...(overrides ? [t("Changes playback values")] : [])].join(" · ");
  },
  /** What a plugin may do, one line each. */
  pluginMay(p: { net: string[]; points: string[]; overrides: string[]; permissions?: string[] }) {
    const permissions: Record<string, string> = {
      PlaybackRead: "See what plays and the queue",
      PlaybackControl: "Control playback and the queue",
      LibraryRead: "Search your library",
      LibraryWrite: "Change favorites and playlists",
      Subsonic: "Use your server's API as you",
      Schedule: "Wake now and then, never while music plays with the screen off",
    };
    return [
      ...(named(p.net).length > 0 ? [tf("Reach %1$s", named(p.net).join(", "))] : []),
      ...(p.net.includes("server") ? [t("Reach your server")] : []),
      ...(p.net.includes("*") ? [t("Reach any website")] : []),
      ...(p.points.includes("provider") ? [t("Play music as a music source")] : []),
      ...(p.points.includes("sound-stage") ? [t("Change the sound")] : []),
      ...(p.overrides.length > 0 ? [tf("Change settings: %1$s", p.overrides.join(", "))] : []),
      ...(p.permissions ?? []).flatMap((x) => (permissions[x] ? [t(permissions[x])] : [])),
    ];
  },
  // Why a plugin can't run in a browser, by the core's `WebBlock`.
  webBlocks: {
    Sockets: "Needs direct network connections",
    LocalNetwork: "Needs devices on your network",
    Discovery: "Needs to find devices nearby",
    Serving: "Needs to serve other devices",
    Casting: "Needs to send audio to a device",
    Bluetooth: "Needs Bluetooth",
    Usb: "Needs a USB device",
    DeviceControl: "Needs to control your headphones",
    Wake: "Needs to start while nori is closed",
    LocalApps: "Needs apps on this computer",
    SignIn: "Needs a sign-in page browsers don't allow",
    OtherSites: "Needs sites that block web pages",
    Provider: "Needs streams browsers don't allow",
    NotYet: "Not available in a browser yet",
  } as Record<string, string>,
  // Settings, by the core's pages (their title and what they hold), sections and setting names.
  settingsPages: {
    Playing: ["Playback", "Transitions, queue and autoplay"],
    Sound: ["Sound", "Equalizer, effects, volume"],
    Look: ["Appearance", "Season, theme, language"],
    Lyrics: ["Lyrics", "Display and sources"],
    Library: ["Library", "History, lookups, playlists"],
    Devices: ["Devices", "Remote control and Jams"],
    Data: ["Data and storage", "Stream quality, browser storage"],
    About: ["About", "Version, licenses"],
  } as Record<string, [string, string]>,
  // About, as Android's: what this is and what it is built out of; a click on the first row copies it all.
  aboutTitle: (version: string) => tf("nori %1$s", version),
  aboutBuild: (browser: string) => `${t("Web")} · ${browser}`,
  copyIt: "Copy",
  crashClosed: "nori closed unexpectedly",
  crashReport: "Report",
  underTheHood: "Under the hood",
  playback: "Playback",
  libraryAndSearch: "Library and search",
  automix: "AutoMix",
  interfaceTitle: "Interface",
  aboutPlayback: "Decoded by the browser's WebCodecs, played through an AudioWorklet · equalizer, crossfeed and limiter in the Rust core",
  aboutLibrary: "SQLite with full-text search, kept in this browser · the Rust core in a worker, compiled to WebAssembly",
  aboutAutomix: "Beat and key analysis with RustFFT · tempo changes by Signalsmith Stretch, ported to Rust",
  aboutUi: "Svelte 5 · covers fetched and kept by the browser",
  aboutReport: (title: string, build: string, lines: [string, string][], source: string) =>
    [`${title} (${build})`, ...lines.map(([what, line]) => `${what}: ${line}`), ...(source ? [`${t("Source")}: ${source.trimEnd()}`] : [])].join("\n"),
  openSource: "Open source",
  freeSoftware: "nori is free software",
  licenceLine: "AGPL-3.0 license · Copyright (c) 2026 norifm",
  licences: "Licenses",
  licencesDetail: "The libraries, fonts and data this app is made of, and their terms",
  creditGroups: { core: "Rust core", web: "Web", data: "Fonts and data" } as Record<string, string>,
  noLicenceText: "No license text to reproduce.",
  licenceUnreadable: "The license text could not be read.",
  sections: {
    Between: "Between songs",
    Autoplay: "Autoplay",
    Queue: "Queue",
    Equalizer: "Equalizer",
    Effects: "Effects",
    Volume: "Volume",
    Display: "Display",
    Sources: "Online lyrics",
    History: "Listening history",
    Online: "Online services",
    Devices: "Other devices",
    Theme: "Theme",
    Home: "Layout",
    HomeRows: "Hold a row to move it",
    HomeHidden: "Not shown",
    Motion: "Motion",
    Streaming: "Streaming",
    Storage: "Storage",
  } as Record<string, string>,
  /** What this browser keeps, by part, and what clears it. */
  storedHere: "Stored in this browser",
  storesNothing: "This browser keeps nothing. You'll sign in each time.",
  storedParts: { lyrics: "Lyrics", index: "Library index" } as Record<string, string>,
  clearLyrics: "Lyrics",
  clearLyricsLine: (size: string) => tf("%1$s from the web. Fetched again when needed.", size),
  clearedLyrics: "Cleared the lyrics found online",
  unsent: "Changes not sent",
  unsentLine: (waiting: number, dropped: number) =>
    [waiting ? tp("settings_unsent_waiting", waiting, "%1$d waiting for the server", "%1$d waiting for the server") : "", dropped ? tp("settings_unsent_dropped", dropped, "%1$d the server would not take", "%1$d the server would not take") : ""]
      .filter(Boolean)
      .join(" · "),
  settingNames: {
    wifi: "Streaming quality",
    crossfadeSec: "Crossfade",
    autoMix: "AutoMix",
    crossfadeKeepAlbums: "Keep albums gapless",
    skipExplicit: "Skip explicit songs",
    offerPreviousQueue: "Offer to restore previous queue",
    autoFill: "When the queue ends",
    autoFillBasis: "Choose by",
    autoFillRemote: "Include remote songs",
    autoFillLive: "Include live songs",
    similarListenBrainz: "Similar music from ListenBrainz",
    compressor: "Compressor",
    replayGain: "Volume leveling",
    loudnessLevel: "Target loudness",
    volumeBoostDb: "Volume boost",
    headphoneSound: "Headphone sound",
    lyricsAutoSync: "Sync lyrics automatically",
    lyricsSweep: "Prefer highlighting",
    lyricsTranslation: "Show translations",
    lyricsOnline: "Find missing lyrics online",
    tasteModel: "Keep listening history",
    thirdPartyLookups: "Look things up online",
    updateImports: "Sync imported playlists",
    remoteControl: "Remote control and Jams",
    theme: "Appearance",
    language: "Language",
    motion: "Motion",
  } as Record<string, string>,
  /** The line under a setting, where it says what leaves this browser. */
  settingLines: {
    similarListenBrainz: "Shares artist and song names",
  } as Record<string, string>,
  /** A setting's value in words, by setting and value. */
  choices: {
    autoFill: { OFF: "Stop", SONGS: "Add songs", ALBUMS: "Add albums" },
    autoMix: { OFF: "Off", DJ: "DJ" },
    autoFillBasis: { SIMILAR: "Similar music", ARTIST: "The same artist", GENRE: "The same genre", ERA: "The same era" },
    compressor: { OFF: "Off", LIGHT: "Light", CAR: "Car", NIGHT: "Night" },
    replayGain: { OFF: "Off", TRACK: "Song", ALBUM: "Album", AUTO: "Auto" },
    loudnessLevel: { QUIET: "Quiet", NORMAL: "Normal", LOUD: "Loud" },
    headphoneSound: { OFF: "Off", NATURAL: "Natural", WIDE: "Wide" },
    theme: { SYSTEM: "System", LIGHT: "Day", DARK: "Night", MIDNIGHT: "Midnight" },
    language: { SYSTEM: "System", ENGLISH: "English", SPANISH: "Español", POLISH: "Polski", CHINESE_SIMPLIFIED: "简体中文", CHINESE_TRADITIONAL: "繁體中文" },
    lyricsSweep: { FALSE: "Lines", TRUE: "Words", SYLLABLES: "Syllables" },
    motion: { FULL: "Full", REDUCED: "Reduced", EINK: "E-ink" },
  } as Record<string, Record<string, string>>,
  choice: (name: string, v: string) => {
    if (name === "crossfadeSec") return v === "0" ? t("Off") : tf("%1$s s", v);
    if (name === "wifi") {
      // A bit rate and format ("320:mp3"), none for the original.
      const [rate, format = ""] = v.split(":");
      return !format ? t("Original") : format === "mp3" ? `MP3 ${rate}` : format === "opus" ? `Opus ${rate}` : `${rate} ${format}`;
    }
    return W.choices[name]?.[v.toUpperCase()] ?? v;
  },
  level: (name: string, v: number) => (name === "volumeBoostDb" ? (v === 0 ? t("Off") : tf("%1$s dB", `+${v.toFixed(1)}`)) : String(v)),
  notes: {
    HeldByDac: "Off in bit-perfect mode.",
  } as Record<string, string>,
  // The equalizer.
  equalizer: "Equalizer",
  eqStatus: { On: "On", Off: "Off", NoProcessing: "EQ and effects bypassed" },
  supportTitle: "Support nori",
  supportLine: "nori is and always will be free. Tips are optional and don't unlock anything.",
  supportAmount: "Amount",
  supportOther: "Other",
  supportEveryMonth: "Every month",
  supportCurrency: "Currency",
  supportChoose: "Choose an amount",
  /** The Give button: "Give €10", "Give 40 zł a month". */
  supportGive: (amount: string, monthly: boolean) => (monthly ? tf("Give %1$s a month", amount) : tf("Give %1$s", amount)),
  supportLeast: (amount: string) => tf("At least %1$s", amount),
  supportMost: (amount: string) => tf("At most %1$s", amount),
  supportMonthly: "Monthly support",
  supportMonthlyOn: "On",
  supportEnds: (date: string) => tf("Ends %1$s", date),
  supportCard: "Card and receipts",
  supportStop: "Stop",
  supportKeep: "Keep going",
  supportThanksMonths: (n: number) => tp("support_thanks_months", n, "Thank you for a month of support.", "Thank you for %d months of support."),
  supportOtherCurrency: "Your monthly support is in another currency",
  supportFailed: "The payment didn't go through",
  supportThanks: "Thank you",
  currencyNames: { EUR: "Euro", USD: "US Dollar", GBP: "British Pound", PLN: "Polish Zloty", CHF: "Swiss Franc", CZK: "Czech Koruna", SEK: "Swedish Krona", NOK: "Norwegian Krone", DKK: "Danish Krone", CAD: "Canadian Dollar", AUD: "Australian Dollar", JPY: "Japanese Yen" } as Record<string, string>,
  eq: {
    graphic: "Graphic",
    parametric: "Parametric",
    bands: (n: number) => tf("%1$d bands", n),
    reset: "Reset",
    presets: "Presets",
    custom: "Custom",
    headphones: "Headphones",
    autoeqDownload: "Download the list",
    autoeqDownloading: "Downloading…",
    autoeqSearch: (n: number) => tf("Search %1$d headphones", n),
    autoeqCaption: (e: { source: string; form: string; target: string }) => {
      const form = e.form === "over-ear" ? t("over-ear") : e.form === "in-ear" ? t("in-ear") : e.form === "earbud" ? t("earbud") : e.form;
      return [e.source, form, e.target].filter(Boolean).map(isolate).join(" · ");
    },
    autoeqApplied: (name: string) => t("The equalizer is now {name}’s AutoEQ curve.").replace("{name}", name),
    autoeqNoCurve: "AutoEQ has no curve for these headphones.",
    autoeqCredit: "Curves from AutoEQ (autoeq.app), measured by the reviewers named under each.",
    profiles: "Profiles",
    profilesNone: "No saved profiles",
    profileUse: (outputs: string[]) => (outputs.length ? t("Used on {outputs}").replace("{outputs}", outputs.join(", ")) : ""),
    profileDeleteLine: (outputs: string[]) => (outputs.length ? `${tf("%1$s will stop using it.", outputs.join(", "))} ${t("This can’t be undone.")}` : t("This can’t be undone.")),
    saveAs: "Save the sound as…",
    replaceTitle: (name: string) => tf("Replace “%1$s”?", isolate(name)),
    replaceLine: (outputs: string[]) => [t("The current sound takes its place."), outputs.length ? tf("It stays assigned to %1$s.", outputs.join(", ")) : ""].filter(Boolean).join(" "),
    replace: "Replace",
    saveFailed: (detail?: string | null) => `${t("Couldn’t save the sound profile.")}${detail ? ` ${detail}` : ""}`,
    profilesRefreshFailed: "Saved the sound profile. Couldn’t refresh the list.",
    autoeqFailed: (error: unknown) => `${t("Couldn’t load AutoEQ data.")} ${serverProblem(error) ?? t("Try again.")}`,
    pasteTitle: "Paste a preset",
    pasteHint: "Paste an AutoEQ ParametricEQ.txt or GraphicEQ.txt, or an Equalizer APO config.",
    pasteExample: "Preamp: -6.2 dB\nFilter 1: ON PK Fc 105 Hz Gain -3.5 dB Q 0.70",
    pasteNothing: "No filters found in that text",
    pasteFailed: (detail?: string | null) => `${t("Couldn’t use the preset.")}${detail ? ` ${detail}` : ""}`,
    pasteApply: "Import",
    resetTitle: (graphic: boolean) => (graphic ? t("Reset the graphic equalizer?") : t("Reset the parametric equalizer?")),
    resetLine: (graphic: boolean) => (graphic ? t("Every band goes back to 0 dB and Auto pre-amp turns on.") : t("Every band is removed and Auto pre-amp turns on.")),
    save: "Save",
    addBand: "Add band",
    removeProfile: (name: string) => tf("Delete %1$s", isolate(name)),
    preamp: "Pre-amp",
    preampAuto: "Auto pre-amp",
    output: "Output",
    balance: "Balance",
    mono: "Mono",
    limiter: "Limiter",
    limiterLine: "Prevents clipping. Adds 5 ms of delay.",
    ceiling: "Ceiling",
    gain: "Gain",
    frequency: "Frequency",
    q: "Q",
    slope: "Slope",
    remove: "Remove band",
    lower: "Lower",
    raise: "Raise",
    previous: "Previous band",
    next: "Next band",
    db: (v: string) => tf("%1$s dB", v.replace("-", "−")),
    balanceAt: (v: number) => (Math.abs(v) < 0.005 ? t("center") : tf(v < 0 ? "L %1$s%%" : "R %1$s%%", Math.round(Math.abs(v) * 100)).replace("%%", "%")),
    hintGraphic: "Drag a point, or click it to set it exactly.",
    hintEmpty: "Click the curve to add a band.",
    hintParametric: "Drag a band to move it, click it to edit it, or click the curve to add one.",
    filterType: "Filter type",
    channel: "Audio channel",
    channels: ["Both sides", "Left only", "Right only"],
    kinds: ["Peak", "Low shelf", "High shelf", "Low pass", "High pass", "Band pass", "Notch", "All pass", "Low shelf (slope)", "High shelf (slope)"],
    presetNames: {
      Flat: "Flat",
      BassBoost: "Bass boost",
      BassCut: "Bass cut",
      TrebleBoost: "Treble boost",
      TrebleCut: "Treble cut",
      VocalBoost: "Vocal boost",
      Loudness: "Loudness",
      SmallSpeakers: "Small speakers",
    } as Record<string, string>,
    bypass: {
      BitPerfect: "Bit-perfect output plays the file untouched, so nothing here changes the sound.",
      Output: "EQ and effects bypassed",
    } as Record<string, string>,
  },
  // The season.
  season: "Season",
  seasonFollow: "Follow the seasons",
  seasons: { SPRING: "Spring", SUMMER: "Summer", AUTUMN: "Autumn", WINTER: "Winter" } as Record<string, string>,
  volume: "Volume",
  openFullSearch: "Open full search",
  moreResults: "All results",
  // Jams.
  jam: "Jam",
  jamStart: "Start a Jam",
  jamJoin: "Join a Jam…",
  jamJoinTitle: "Join a Jam",
  jamJoinLead: "Paste the invite link",
  jamJoinField: "https://…/jam#…",
  join: "Join",
  joining: "Joining…",
  jamYours: "Your Jam",
  jamOf: (host: string) => tf("%1$s’s Jam", isolate(host)),
  jamLink: "Invite link",
  jamGuestName: "Guest",
  jamAlong: "Guests can listen along",
  jamHostOff: "The host turned off listening along",
  jamRefused: "You can only listen on the host’s network",
  jamRequests: "Requests",
  jamAskedBy: (who: string) => tf("Asked by %1$s", isolate(who)),
  jamAddedBy: (who: string) => tf("Added by %1$s", isolate(who)),
  jamPeople: "People",
  jamEnd: "End the Jam",
  jamLeave: "Leave the Jam",
  leave: "Leave",
  jamUnavailable: "This library can’t play for guests",
  jamWhoJoins: "Who can join",
  jamAnyone: "Anyone with the link",
  jamAskFirst: "Ask me first",
  jamPeerTitle: "Use P2P for this Jam?",
  jamPeerYes: "Use P2P",
  jamPeerHost: "A listener needs another way to play audio. Your device will upload to each listener who uses P2P. You can see each other’s IP address.",
  jamPeerGuest: "Other ways to play this audio didn’t work. P2P connects you directly to the host. You can see each other’s IP address.",
  jamDedicated: "If sharing fails, guests can use the dedicated guest account.",
  jamPlaylist: "Guests can use a shared playlist if sharing is enabled.",
  jamTrack: "Guests can use individual song links if sharing is enabled.",
  jamAccount: "Guests can use their own account on this server.",
  jamDevice: "Guests on your network can stream from this device.",
  jamPlugin: "This plugin determines how guests listen.",
  jamUnknown: "nori checks for share links when a listener needs one.",
  jamHomeOnly: (address: string) => tf("Works only on your home network (%1$s)", address),
  jamKnocking: (name: string) => tf("%1$s wants to join", isolate(name)),
  jamLetIn: "Let in",
  jamCall: (c: JamCall) => (c.kind === "Knock" ? tf("%1$s wants to join", isolate(c.name)) : tf("%1$s asked for “%2$s”", isolate(c.name), isolate(c.title))),
  jamSkippedHere: "Skipped here",
  /** The line under the jam's header, by the core's `JamNote`. */
  jamNote: (n: { kind: string; host?: string; plugin?: string; why?: string }) => {
    switch (n.kind) {
      case "Waiting": return t("Waiting for the host to let you in");
      case "HostGone": return t("The host left. The Jam ends in 5 minutes.");
      case "Paused": return tf("Paused by %1$s", isolate(n.host ?? ""));
      case "NeedsPlugin": return tf("Install %1$s to listen from another network", isolate(n.plugin ?? ""));
      case "RequestsOnly": return t("Guests can request songs, but not listen");
      case "Unreachable":
        switch (n.why) {
          case "HomeOnly": return t("Guests can only listen on your home network");
          case "SharingOff": return t("Turn on sharing in Navidrome so guests can listen");
          case "SameNetworkOnly": return t("Guests can only listen on your network");
          case "NoPlugin": return t("A guest needs this library’s plugin to listen");
          default: return t("Your server didn’t answer a guest");
        }
      default: return "";
    }
  },
  jamFailed,
  jamOwn: "That’s your own Jam",
  jamEnded: "This Jam has ended",
  jamInvite: "Invite",
  jamInviteTitle: "Invite to your Jam",
  jamInviteHint: "Scan with nori or open the link",
  copyLink: "Copy link",
  share: "Share",
  shareLasts: "Link works for",
  shareLastsChoice: { Day: "A day", Week: "A week", Month: "A month", Year: "A year" } as Record<string, string>,
  shareDownloads: "Allow downloads",
  shareFailed: "Couldn’t make the link",
  /** A nori link opened to what the library open here does not hold. */
  sharedElsewhere: (name: string) => tf("“%1$s” isn’t in this library", isolate(name)),
  playInBrowser: "Play in the browser",
  /** Where to get nori, around the site's name, which is a link. */
  getNori: () => t("No nori yet? Get it at %1$s.").split("%1$s"),
  jamRemoteSongs: "Allow remote songs",
  jamRemoteSongsLine: "Guests can request songs from external providers",
  jamAutoAccept: "Auto-accept song requests",
  jamAutoAcceptLine: "New requests go straight to the queue",
  jamMakeAdmin: "Make admin",
  jamMakeGuest: "Make guest",
  jamSendOut: "Remove from the Jam",
  jamNoOne: "No one has joined yet.",
  jamOn: (name: string) => tf("On %1$s", isolate(name)),
  jamListening: (n: number) => (n === 0 ? t("No one yet") : tf("%1$d joined", n)),
  jamCount: (n: number) => tp("jam_people", n, "%1$d person", "%1$d people"),
  jamIn: "In the Jam",
  jamListenHere: "Listen here",
  jamWillDownload: "Downloaded to your server if accepted",
  jamYoursWaiting: "You asked for",
  jamWaitingForHost: "Waiting for the host",
  jamPause: "Pause on this device",
  jamRejoin: "Rejoin live Jam",
  jamHostPaused: "Paused by host",
  jamMute: "Mute Jam on this device",
  jamUnmute: "Unmute Jam on this device",
  accept: "Accept",
  decline: "Decline",
  copied: "Copied",
  copyFailed: "Couldn’t copy to the clipboard",
  roles: { Host: "Host", Admin: "Admin", Guest: "Guest" } as Record<string, string>,
  // Moving the music between devices.
  devices: "Devices",
  playingOn: (device: string) => tf("Playing on %1$s", isolate(device)),
  thisBrowser: "This browser",
  outputTitle: "Playing on",
  audioOutput: "Audio output",
  systemDefault: "System default",
  chooseOutput: "Choose another output…",
  outputSettings: "Change the output in your system sound settings.",
  outputLost: "Audio output disconnected. Choose another output.",
  outputFailed: "Couldn’t switch audio output.",
  manageDevices: "Manage devices",
  devicePlaying: (title: string) => tf("Playing %1$s", isolate(title)),
  deviceOptions: (name: string) => tf("Options for %1$s", isolate(name)),
  moveHere: "Move the music here",
  disconnect: "Disconnect",
  keepsPlaying: "Keeps playing there",
  queueComesBack: "Your own queue comes back",
  controlThere: "Control what plays there",
  throughDevice: (name: string) => tf("Through %1$s", isolate(name)),
  moreDevices: (count: number) => tf("%1$d more", count),
  /** A device's answer to the last thing asked of it, by `Refusal`. */
  refused: {
    stale: "The queue changed there. Try again.",
    notAllowed: "That device doesn’t allow this.",
    unknown: "That is no longer there.",
    tooMany: "Too many songs waiting.",
    otherSource: "That device plays from another source.",
    deviceFiles: "Connect both devices to the same network",
    jamNeedsUpdate: "That device needs a newer nori for the jam.",
    jamStaysHere: "A jam on your own network can’t move to another device.",
    hostsAJam: "That device hosts another jam.",
  } as Record<string, string>,
  kinds: { phone: "phone", desktop: "computer", terminal: "terminal", guest: "guest", tv: "TV", browser: "browser" },
  tapToPlay: "Click to play here",
  queued: (n: number, next: boolean) => (next ? tp("queued_next", n, "%d song plays next", "%d songs play next") : tp("queued_end", n, "%d song added to the queue", "%d songs added to the queue")),
  songsFailed: "The songs could not be fetched.",
  /** The offline index stopped reading the library, and why: the server's problem, or what was said. */
  indexStopped: (error: unknown) => [t("The offline index stopped"), serverProblem(error) ?? failure(error).detail].filter(Boolean).join(". "),
  starFailed: (error: unknown) => `${t("Couldn’t update the favorite.")} ${serverProblem(error) ?? t("Try again.")}`,
  offline: "The server cannot be reached.",
  waitingForServer: "Waiting for the server…",
  restarted: "The player stopped and started again where it was.",
  elsewhere: "nori is open in another tab",
  useHere: "Use here",
  openInNavidrome: "Open in Navidrome",
  openAlbumInNavidrome: "Open album in Navidrome",
  openArtistInNavidrome: "Open artist in Navidrome",
  openPlaylistInNavidrome: "Open playlist in Navidrome",

  // Your devices and pairing (Settings › Devices › Your devices), as Android's sync_*.
  yourDevices: "Your devices",
  /** Settings' line to Your devices: whether this device is paired, and with how many. */
  yourDevicesCount: (paired: boolean, others: number) => (paired ? tp("sync_devices", others + 1, "%d device", "%d devices") : t("Not paired")),
  syncThisDevice: "This device",
  syncNotPaired: "Share profiles and control playback",
  syncMoved: "Pair your devices",
  syncMovedPair: "Your devices now need to be paired once",
  later: "Later",
  syncPair: "Pair a device",
  syncReset: "Unpair this device",
  syncResetTitle: "Unpair this device?",
  syncResetText: "It stops syncing. Nothing is deleted.",
  syncResetConfirm: "Unpair",
  syncRemoveTitle: (name: string) => tf("Unpair %1$s?", isolate(name)),
  syncRemoveNote: "It keeps your sign-ins. If it’s lost, change your passwords.",
  /** With an auth key, which a lost device could still get in with. */
  syncRemoveNoteAuthKey: "It keeps your sign-ins. If it’s lost, change the auth key, then your passwords.",
  syncRemoveFailed: "Couldn’t unpair. Check your connection and update nori.",
  /** Under the field that renames a device. */
  syncRenameNote: "Shown on all your devices. Leave empty to use the device’s own name.",
  syncSeen: (lastMs: number, online: boolean, now: number) => {
    if (online) return t("Online");
    const m = Math.floor(Math.max(0, now - lastMs) / 60000);
    if (m < 1) return t("Seen just now");
    if (m < 60) return tp("sync_seen_minutes", m, "Seen %d minute ago", "Seen %d minutes ago");
    if (m < 24 * 60) return tp("sync_seen_hours", Math.floor(m / 60), "Seen %d hour ago", "Seen %d hours ago");
    if (m < 48 * 60) return t("Seen yesterday");
    return tp("sync_seen_days", Math.floor(m / (24 * 60)), "Seen %d day ago", "Seen %d days ago");
  },
  syncSectionDevices: "Devices",
  syncSectionServer: "Sync server",
  syncOn: "Use a sync server",
  syncServer: "Sync server address",
  syncServerNori: "nori’s server",
  syncServerNoriDetail: "End-to-end encrypted",
  syncServerMine: "Your own server",
  syncServerFixed: "Unpair to use another server",
  syncServerBad: "Not a server address",
  syncOwnServer: "Use your own sync server",
  syncAuthKey: "Auth key",
  syncAuthKeyPlaceholder: "If your server has one",
  syncAuthKeyWrong: "Not a valid auth key",
  syncKeepCopy: "Keep an encrypted copy",
  syncKeepCopyDetail: "Only your devices can read it",
  /** Where sync stands, by the core's `SyncState`; a refusal, by its `Refusal`, says when it tries again. */
  syncState: (v: SyncState) => {
    switch (v.state) {
      case "Connecting": return t("Connecting");
      case "Connected": return t("Connected");
      case "Offline": return t("Offline");
      case "Resting": return t("Paused in the background");
      case "Refused": {
        const at = v.retryMs ? new Date(v.retryMs).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false }) : "";
        return `${W.syncRefused[v.refused] ?? ""} ${tf("Trying again at %1$s.", at)}`;
      }
      case "Stopped": return W.syncRefused[v.refused] ?? "";
      default: return "";
    }
  },
  syncRefused: {
    Limit: "The sync server is busy.",
    DailyWall: "The sync server reached its daily limit.",
    Version: "Update nori to use this sync server.",
    WrongSecret: "Couldn’t save the encrypted copy.",
    Unavailable: "The sync server is down.",
    Invalid: "Sync failed. Restart nori.",
    AuthKey: "Check the sync server’s auth key.",
  } as Record<string, string>,
  /** What happened in the group, by the core's `SyncEvent`. */
  syncEvent: (e: SyncEventSaid) => {
    switch (e.kind) {
      case "NewDevice": return tf("New device paired: %1$s", isolate(e.name));
      case "DeviceLeft": return tf("%1$s stopped syncing with this device.", isolate(e.name));
      case "Unpaired": return tf("%1$s unpaired this device.", isolate(e.name));
      case "UpdateThis": return t("Update nori to keep syncing.");
      case "UpdateOther": return tf("Update nori on %1$s to keep syncing.", isolate(e.name));
      case "Refused": return W.syncRefused[e.refused] ?? "";
      case "Conflict": return tf("“%1$s” was changed on %2$s and %3$s. Kept %3$s’s.", isolate(e.profile), isolate(e.other), isolate(e.kept));
      case "RemovedWhileChanged": return tf("“%1$s” was removed on %2$s while %3$s changed it.", isolate(e.profile), isolate(e.removed), isolate(e.changed));
      case "CertificateDropped": return tf("“%1$s” moved to another server. Choose its certificate again.", isolate(e.profile));
      case "CopyTooLarge": return t("Your profiles are too large for the encrypted copy.");
    }
  },
  syncUseOther: "Use the other",
  syncRestore: "Restore",
  syncPaired: "Paired",
  syncAnotherDevice: "Another device",
  syncScan: "Scan a code",
  syncScanHint: "Point at the code on your other device",
  syncCameraDenied: "No camera access. Type the code.",
  syncLink: "Code or link",
  syncCodeLasts: "Works for 5 minutes",
  syncCodeType: "Scan or type this on your other device",
  syncNewCode: "New code",
  syncStarting: "Reaching the sync server…",
  syncConfirmTitle: (name: string, profiles: number) => tp("sync_confirm_title", profiles, "Give %1$s your sign-ins for %2$d profile?", "Give %1$s your sign-ins for %2$d profiles?").replaceAll("%1$s", isolate(name)).replaceAll("%2$d", String(profiles)),
  syncConfirmWords: "Same words on the other screen?",
  syncMergeGroupsTitle: (name: string) => tf("Merge device groups with %1$s?", isolate(name)),
  syncMergeGroupsDetail: "Every device in both groups, including offline ones, gets access to synced profiles and shared sign-ins. Update older apps to reconnect.",
  syncJoinTitle: (name: string) => tf("Join %1$s’s devices?", isolate(name)),
  syncJoinAction: "Join",
  syncMergingGroups: "Merging device groups…",
  syncWaitingFor: (name: string) => tf("Waiting for %1$s to confirm…", isolate(name)),
  syncConfirmLeaves: (name: string, others: number) => tp("sync_confirm_leaves", others, "%1$s will stop syncing with its %2$d other device.", "%1$s will stop syncing with its %2$d other devices.").replaceAll("%1$s", isolate(name)).replaceAll("%2$d", String(others)),
  syncPairAction: "Pair",
  /** Why pairing stopped or refused a code, by the core's `PairingRefused`; `showing`: on the device whose code ran out; `server`: the server's refusal, or the sync server a typed code found nobody on. */
  pairingRefused: (reason: string, showing: boolean, server?: string) => {
    switch (reason) {
      case "NotACode": return t("This isn’t a nori pairing code.");
      case "Newer": return t("Update nori to pair.");
      case "Older": return t("Update nori on the other device.");
      case "MissingKey": return tf("Update nori on %1$s and reconnect it before merging.", server ?? "");
      case "MergeUnconfirmed": return t("Merge not confirmed. Check your devices before trying again.");
      case "Expired": return showing ? t("This code expired.") : t("This code expired. Make a new one.");
      case "AlreadyPaired": return t("Already paired.");
      case "Gone": return t("This code no longer works.");
      case "Tampered": return t("That didn’t match. Still waiting.");
      case "Spent": return t("This code was already used.");
      case "Server": return W.syncRefused[server ?? ""] ?? "";
      case "SyncOff": return t("To pair, turn on “Use a sync server”.");
      case "NoDevice": return tf("Not found on %1$s. Use the same server on both.", server ?? "");
      case "WrongCode": return t("Wrong code. Try the new one.");
      default: return "";
    }
  },
  syncProfile: "Sync this profile",
  syncProfileOffTitle: (name: string) => tf("Stop syncing %1$s?", isolate(name)),
  syncProfileOffText: "Keep it on your other devices?",
  syncProfileOffRemove: "Remove there",
  syncProfileOffKeep: "Keep there",
  syncAddressTitle: "Use this address on all devices?",
  syncAddressText: "Otherwise they keep their own.",
  syncAddressAll: "All devices",
  syncAddressHere: "This device only",
  syncMergeTitle: "The same account?",
  syncMerge: "Merge",
  syncKeepBoth: "Keep both",
});
