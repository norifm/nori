// Every word the web client shows, as the Android app words it (android/app/src/main/res/values). The core says
// what happened; the words are the client's.

import { failure } from "./errors";
import { i18n, localized, t, ta, tf, tp } from "./state/i18n.svelte";

const plural = (n: number, one: string, many: string) => (n === 1 ? `1 ${one}` : `${n} ${many}`);
/** A length: "3:07", or "1:02:03" from an hour. */
const clock = (ms: number) => {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const ss = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${ss}` : `${m}:${ss}`;
};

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
        case 404: return signingIn ? t("The server’s Subsonic API wasn’t found (HTTP 404). Check the server address.") : t("The requested resource wasn’t found (HTTP 404).");
        case 429: return t("The server is receiving too many requests (HTTP 429). Try again in a moment.");
        default:
          return e.status && e.status >= 500 ? tf("The server returned an error (HTTP %1$d). Try again later.", e.status) : tf("The server refused the request (HTTP %1$d).", e.status ?? 0);
      }
    case "api":
      switch (e.apiCode) {
        case 40: return t("Check your username and password.");
        case 50: return t("This account doesn’t have access.");
        case 70: return t("The requested item wasn’t found on the server.");
        default: return e.detail || t("The Subsonic server rejected the request.");
      }
    case "playlistReadOnly": return t("This playlist is read-only for your account.");
    case "parse": return t("The server didn’t return a valid Subsonic response. Check the server address.");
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
    case "browserLan": return "Local network jams need the installed nori app.";
    case "invalidInvite": return "This jam invite link is invalid. Check that you copied the whole link.";
    case "unsupportedRelay": return "This server doesn’t support the nori jam relay.";
    case "invalidRelayReply": return "The jam relay sent an invalid response.";
    case "remoteOff": return "Turn on remote control and jams in Settings.";
    default: return serverProblem(e) || (joining ? "Couldn’t join the jam." : "Couldn’t update the jam.");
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
  signInFailed: (error: unknown) => `Couldn’t sign in. ${serverProblem(error, true) ?? "Try again."}`,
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
  pageFailed: (error: unknown) => `Couldn’t load this page. ${serverProblem(error) ?? "Try again."}`,
  playbackFailed,
  signOut: "Sign out",
  // The first run: the welcome, where the music is, then the questions once it signs in (the core's `setup`).
  welcomeTitle: "Welcome to nori",
  welcomeWhere: "Where's your music?",
  subsonic: "OpenSubsonic",
  subsonicAbout: "Navidrome and other servers",
  local: "Local files",
  /** Under a profile no one signs in to (the desktop's `no_user`). */
  noUser: (kind: string) => (kind === "local" ? t("On this computer") : t("API key")),
  localAbout: "Music in a folder on this computer",
  welcomeSignIn: "Sign in",
  welcomeConnect: "Connect",
  providerChoose: "Choose a provider",
  chooseFolder: "Choose folder",
  readingFolder: "Reading the folder…",
  /** A local profile's folder this visit hasn't been allowed to read yet: what its row asks. */
  folderAgain: (name: string) => (name ? `Allow nori to read ${name} again` : "Choose your music folder again"),
  continueOn: "Continue",
  setupSkip: "Skip",
  setupStart: "Start listening",
  /** A question's title, by the core's `SetupStep`. */
  setupSteps: { Listening: "Between songs", Look: "Make it yours" } as Record<string, string>,
  /** An answer's name and line, by the core's `SetupAnswer`. */
  setupAnswers: {
    NoMixing: ["No mixing", "Songs play whole, one after another"],
    AutoMix: ["AutoMix", "Blends each song into the next, on the beat"],
    AutoMixDj: ["DJ", "Loops, tempo bends and drops, like a DJ"],
  } as Record<string, [string, string]>,
  home: "Home",
  library: "Library",
  search: "Search",
  settings: "Settings",
  listenNow: "Listen now",
  continueLabel: "Continue",
  resume: "Resume",
  /** Where an offered queue stands: "Nori Sessions · 3 of 16". */
  offerPlace: (artist: string, at: number, of: number) => `${artist} · ${at} of ${of}`,
  artists: "Artists",
  albums: "Albums",
  songs: "Songs",
  favorites: "Favorites",
  playlists: "Playlists",
  myPlaylists: "My playlists",
  sharedPlaylists: "Shared playlists",
  favorite: "Favorite",
  autoMix: "AutoMix",
  empty: "Nothing here yet",
  forYou: "For you",
  /** The mixes on "For you", by the core's `MixName`. */
  mixNames: { Favourites: "Favorites", QuickPicks: "Quick picks", Discover: "Discover", Rewind: "Rewind", ListenAgain: "Listen again", Top: "Top songs" } as Record<string, string>,
  /** Under a mix's name: what it is made from. */
  /** Home's rows, by the core's `HomeRow`. */
  homeRows: {
    Pinned: "Favorite playlists",
    Playlists: "Playlists",
    Recent: "Recently played",
    Newest: "Recently added",
    Frequent: "Most played albums",
    TopSongs: "Most played songs",
    Random: "Random",
    Starred: "Favorite albums",
  } as Record<string, string>,
  /** The Library's sections, by the core's `LibrarySection`. */
  librarySections: { Albums: "Albums", Artists: "Artists", Songs: "Songs", Playlists: "Playlists", Genres: "Genres", Decades: "Decades", Favourites: "Favorites", History: "History" } as Record<string, string>,
  /** No decades: the offline index is empty. */
  noIndex: "No songs on this device yet. Settings, then Library and lists, then Update.",
  /** A decade by its first year: "1990s". */
  decade: (start: number) => `${start}s`,
  /** The songs list's orders, by the core's names (`song_sorts`). */
  songSorts: { TITLE: "Title", ARTIST: "Artist", ALBUM: "Album", YEAR: "Year", ADDED: "Added", PLAYS: "Most played", LONGEST: "Longest" } as Record<string, string>,
  noLibrarySongs: "Your library has no songs yet",
  nothingPlayed: "Nothing played yet, or listening history is off in Settings, under Library",
  clearHistory: "Clear history",
  listeningStats: "Listening stats",
  listening: "Listening",
  /** The listening stats' choices, by the core's names (`StatsPeriod`, `StatsSource`). */
  statsPeriods: { Week: "Week", Month: "Month", Year: "Year", AllTime: "All time" } as Record<string, string>,
  statsSources: { Device: "This device", ServerAccount: "All devices" } as Record<string, string>,
  /** Under the play count: the time listened; the server knows none. */
  statsHeadline: (server: boolean, listenedMs: number) => (server ? "plays on your server account" : `plays · ${clock(listenedMs)} listened`),
  /** What the server account's figures are, or why they are missing or old (the core's `ServerHistory`). */
  statsServerNote: (h: string | null) =>
    h === "Unreached"
      ? "Your server didn’t answer. Showing the plays fetched before."
      : h === "Unavailable"
        ? "Your server doesn’t share listening history. It needs Navidrome 0.59 or later and a password login."
        : "Navidrome counts plays from when it was updated to 0.59, without skips or time listened.",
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
  nothingMatches: (q: string) => `Nothing here has “${q}” in its name`,
  /** The album grid's orders, by the server's names (`album_sorts`). */
  albumSorts: {
    alphabeticalByName: "Title",
    artistRows: "Artist",
    byYear: "Year",
    newest: "Added",
    frequent: "Most played",
    random: "Random",
    recent: "Played",
  } as Record<string, string>,
  sortBy: "Sort by",
  filterArtists: "Filter artists",
  filterAlbums: "Filter albums",
  /** An artist's shelf, by the core's `ReleaseKind`; a shelf the server tagged by its tag. */
  shelf: (kind: string, tag: string) =>
    ({ Album: "Albums", Ep: "EPs", Single: "Singles", Live: "Live", Compilation: "Compilations", Soundtrack: "Soundtracks", Remix: "Remixes", Other: "Others" })[kind] ??
    (tag.endsWith("s") ? tag : `${tag}s`),
  releases: (n: number) => plural(n, "release", "releases"),
  disc: (n: number) => `Disc ${n}`,
  discTitled: (n: number, title: string) => `Disc ${n} · ${title}`,
  showAll: "Show all",
  back: "Back",
  play: "Play",
  pause: "Pause",
  shuffle: "Shuffle",
  next: "Next",
  previous: "Previous",
  repeat: "Repeat",
  repeatOne: "Repeat one",
  seek: "Position",
  playNext: "Play next",
  addToQueue: "Add to queue",
  remove: "Remove",
  removed: (title: string) => `Removed “${title}”`,
  clear: "Clear",
  cleared: (n: number) => (n === 1 ? "Cleared 1 song" : `Cleared ${n} songs`),
  undo: "Undo",
  more: "More",
  less: "Less",
  similarArtists: "Similar artists",
  lastFm: "last.fm",
  musicBrainz: "MusicBrainz",
  cancel: "Cancel",
  done: "Done",
  close: "Close",
  addToFavorites: "Add to favorites",
  removeFromFavorites: "Remove from favorites",
  addToPlaylist: "Add to playlist",
  playlistChangeFailed: (e: unknown) => serverProblem(e) || "Could not change the playlist.",
  newPlaylist: "New playlist",
  newPlaylistNamed: (name: string) => `New playlist "${name}"`,
  findOrName: "Find a playlist or name a new one",
  addedTo: (name: string) => `Added to ${name}`,
  delete: "Delete",
  playlistName: "Playlist name",
  /** What a playlist offered for `asked` songs has of them: its size when none. */
  playlistHolds: (holds: number, asked: number, songs: number) => (holds === 0 ? plural(songs, "song", "songs") : holds === asked ? (asked === 1 ? "Has it" : `Has all ${asked}`) : `Has ${holds} of ${asked}`),
  rename: "Rename",
  deletePlaylist: "Delete playlist",
  deleteConfirm: (name: string) => `Delete “${name}”?`,
  deleteLine: "This can’t be undone.",
  reorder: "Drag to reorder",
  moveUp: "Move up",
  moveDown: "Move down",
  removeFromPlaylist: "Remove from playlist",
  goToAlbum: "Go to album",
  goToArtist: (name: string, named: boolean) => (named ? `Go to ${name}` : "Go to artist"),
  radio: "Instant mix",
  startJam: "Start a Jam here",
  sleepTimer: "Sleep timer",
  lyricsTimingMenu: "Lyrics timing",
  /** One of the sleep timer's choices: "30 minutes", "End of track", "After 3 songs", or "Off" (all zeros). */
  sleepChoice: (minutes: number, end: boolean, songs: number) => (end ? "End of track" : songs > 0 ? `After ${songs} songs` : minutes > 0 ? `${minutes} minutes` : "Off"),
  mixEmpty: "The server has nothing like it.",
  nothingToPlay: "Nothing to play.",
  lyrics: "Lyrics",
  queue: "Queue",
  playingNext: "Playing next",
  history: "History",
  queueFrom: (album: string) => `From ${album}`,
  noLyrics: "No lyrics",
  lyricsFailed: "Couldn’t check lyrics. Reopen Lyrics to try again.",
  lyricsLoading: "Looking for lyrics",
  lyricsInfo: "Lyrics",
  lyricsFrom: "Source",
  lyricsTiming: "Timing",
  lyricsSooner: "Earlier",
  lyricsLater: "Later",
  lyricsReset: "Reset",
  timing: (t: { kind: string; ms: number; automatic?: number | null }) => {
    const ms = (v: number) => `${v > 0 ? "+" : ""}${(v / 1000).toFixed(2)} s`;
    if (t.kind === "Yours") return `${ms(t.ms)}, set by you${t.automatic != null ? ` (checked: ${ms(t.automatic)})` : ""}`;
    if (t.kind === "DoesNotFit") return "Checked against the song: does not fit";
    if (t.kind === "Unsure") return "Checked against the song: can't tell";
    if (t.kind === "Automatic") return t.ms === 0 ? "On time, checked against the song" : `${ms(t.ms)}, checked against the song`;
    return "As the source has them";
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
  searchScope: { everything: "Everything", library: "In library", providers: "Not in library yet" } as Record<string, string>,
  notInLibraryYet: "Not in library yet",
  searchFallback: (reason: string) => (reason ? `Server search failed: ${reason} — showing offline results` : "Server search failed — showing offline results"),
  recentSearches: "Recent searches",
  clearSearches: "Clear",
  noAlbums: "No albums yet",
  noPlaylists: "No playlists yet",
  noSongs: "No songs yet",
  noFavoriteSongs: "No favorite songs yet. Tap the seal on a song and it will be here.",
  noFavoriteAlbums: "No favorite albums yet. Tap the seal on an album and it will be here.",
  loading: "Loading",
  failed: (why: string) => `Something went wrong: ${why}`,
  songCount: (n: number) => tp("songs", n, "%d song", "%d songs"),
  albumCount: (n: number) => tp("albums", n, "%d album", "%d albums"),
  /** A list's head: "8 songs · 36:28". */
  listCaption: (n: number, seconds: number) => `${plural(n, "song", "songs")} · ${clock(seconds * 1000)}`,
  time: clock,
  /** The heads over a list of songs in columns. */
  songHeads: { song: "Song", artist: "Artist", album: "Album", time: "Time" },
  servers: "Servers",
  profiles: "Profiles",
  thisProfile: "This profile",
  addProfile: "Add profile",
  manageProfiles: "Manage profiles",
  inUse: "In use",
  edit: "Edit",
  save: "Save",
  connecting: "Connecting…",
  removeProfileTitle: (name: string) => `Remove ${name}?`,
  removeProfileLine: "What nori keeps for it on this device goes with it.",
  scrobbling: "Scrobbling",
  newGroup: "New group",
  addMember: "Add profile",
  removeFromGroup: "Remove from group",
  groupEmpty: "No profiles yet",
  /** The members a group's line names (the core's `group_line`; null: none), each by what it is called among them (`member_label`), else by its kind. */
  membersLine: (members: { label: string; kind: string }[] | null) =>
    !members ? "" : members.length ? members.map((m) => m.label || (m.kind === "local" ? t("Local files") : t("OpenSubsonic"))).join(", ") : t("No profiles yet"),
  sourceSignIn: "Sign in to a new one",
  scrobblingNote: "Plays go to each one that's on, whatever this profile plays from",
  scrobbler: (kind: string) => ({ listenbrainz: "ListenBrainz", librefm: "Libre.fm", lastfm: "Last.fm" })[kind] ?? kind,
  addScrobbler: (kind: string) => `Add ${W.scrobbler(kind)}`,
  addScrobblerAccount: "Add scrobbler",
  /** The profile's own server, first among where its plays go. */
  scrobblerServer: "OpenSubsonic",
  scrobblerBuiltIn: "Built in",
  advanced: "Advanced",
  addScrobblerTitle: "Add a scrobbler",
  /** What an account costs, where it does. */
  scrobblerCost: (kind: string) => (kind === "lastfm" ? "Needs Last.fm Pro" : ""),
  scrobblerHelp: (kind: string) => (kind === "lastfm" ? "Get an API key" : "Get your token"),
  scrobblerContinue: (kind: string) => `Continue on ${W.scrobbler(kind)}`,
  openInBrowser: "Open in browser",
  signInBrowserFailed: "Couldn’t open the browser. Copy the link to open it yourself.",
  copyLinkFailed: "Couldn’t copy the link",
  linkCopied: "Link copied",
  scrobblerAllow: (kind: string) => `Allow nori on ${W.scrobbler(kind)}, then come back and press Done.`,
  scrobblerPasswordNote: "The password signs in once; only the session is kept.",
  scrobblerAddressNote: (kind: string) =>
    kind === "librefm" ? "Empty for Libre.fm. Another GNU FM server: its API address." : "Empty for ListenBrainz. Maloja, Koito: their ListenBrainz API address.",
  /** What a field adding a scrobbling account asks. */
  scrobblerField: { token: "User token", apiKey: "API key", secret: "Shared secret", user: "User", password: "Password", address: "Address" },
  add: "Add",
  profileIcon: "Icon",
  /** What an icon is called on the picker; a server's own mark is named after its kind of server. */
  profileIcons: { Letter: "Letter", Provider: "OpenSubsonic", Sing: "Singing", Surprise: "Surprised", Talking: "Talking", LookUp: "Looking up", Satisfied: "Smiling", Think: "Thinking" } as Record<string, string>,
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
  pluginCategory: (c: string) => ({ service: "Services", device: "Devices", playback: "Playback" })[c] ?? "More",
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
  pluginVersion: (v: string) => `Version ${v}`,
  pluginUpdate: "Update",
  pluginUpdateTo: (v: string) => `Update to ${v}`,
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
  pluginRemoveTitle: (name: string) => `Remove ${name}?`,
  pluginRemoveText: "Its own settings go with it.",
  pluginLevel: (label: string, value: string) => `${label} · ${value}`,
  pluginMayTitle: "What it may do",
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
    return [...points.flatMap((p) => kinds[p] ?? []), ...(overrides ? ["Changes playback values"] : [])].join(" · ");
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
      ...(p.net.length > 0 ? [`Reach ${p.net.join(", ")}`] : []),
      ...(p.points.includes("provider") ? ["Play music as a music source"] : []),
      ...(p.points.includes("sound-stage") ? ["Change the sound"] : []),
      ...(p.overrides.length > 0 ? [`Change settings: ${p.overrides.join(", ")}`] : []),
      ...(p.permissions ?? []).flatMap((x) => permissions[x] ?? []),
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
    DeviceControl: "Needs to control your headphones",
    Wake: "Needs to start while nori is closed",
    SignIn: "Needs a sign-in page browsers don't allow",
    OtherSites: "Needs sites that block web pages",
    Provider: "Needs streams browsers don't allow",
    NotYet: "Not available in a browser yet",
  } as Record<string, string>,
  // Settings, by the core's pages (their title and what they hold), sections and setting names.
  settingsPages: {
    Playing: ["Playback", "Crossfade, AutoMix, queue"],
    Sound: ["Sound", "Equalizer, volume, output"],
    Look: ["Appearance", "Theme, colors, size"],
    Lyrics: ["Lyrics", "Display and sources"],
    Library: ["Library", "Lists, search, history"],
    Data: ["Downloads and storage", "Quality, space"],
    About: ["About", "Version, licenses"],
  } as Record<string, [string, string]>,
  // About, as Android's: what this is and what it is built out of; a click on the first row copies it all.
  aboutTitle: (version: string) => `nori ${version}`,
  aboutBuild: (browser: string) => `Web · ${browser}`,
  copyIt: "Copy",
  underTheHood: "Under the hood",
  playback: "Playback",
  libraryAndSearch: "Library and search",
  automix: "AutoMix",
  interfaceTitle: "Interface",
  aboutPlayback: "Decoded by the browser's WebCodecs, played through an AudioWorklet · equalizer, crossfeed and limiter in the Rust core",
  aboutLibrary: "SQLite with full-text search, kept in this browser · the Rust core in a worker, compiled to WebAssembly",
  aboutAutomix: "Beat and key analysis with RustFFT · tempo changes by Signalsmith Stretch, ported to Rust",
  aboutUi: "Svelte 5 · covers fetched and kept by the browser",
  aboutReport: (title: string, build: string, lines: [string, string][]) => [`${title} (${build})`, ...lines.map(([what, line]) => `${what}: ${line}`)].join("\n"),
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
    Queue: "Queue",
    Effects: "Effects",
    Volume: "Volume",
    Display: "Display",
    Sources: "Sources",
    History: "Listening history",
    Online: "Online",
    Devices: "Other devices",
    Theme: "Theme",
    Motion: "Motion",
    Streaming: "Streaming",
    Storage: "Storage",
  } as Record<string, string>,
  /** What this browser keeps, by part, and what clears it. */
  storedHere: "Stored in this browser",
  storedParts: { lyrics: "Lyrics", index: "Library index" } as Record<string, string>,
  clearLyrics: "Lyrics",
  clearLyricsLine: (size: string) => `${size} found online. Looked up again when needed.`,
  clearedLyrics: "Cleared the lyrics found online",
  unsent: "Changes not sent",
  unsentLine: (waiting: number, dropped: number) =>
    [waiting ? `${waiting} waiting for the server` : "", dropped ? `${dropped} the server would not take` : ""].filter(Boolean).join(" · "),
  settingNames: {
    wifi: "Streaming quality",
    crossfadeSec: "Crossfade",
    autoMix: "AutoMix",
    crossfadeKeepAlbums: "Keep albums gapless",
    skipExplicit: "Skip explicit songs",
    autoFill: "When the queue ends",
    autoFillBasis: "Chosen by",
    autoFillRemote: "Include remote songs",
    compressor: "Compressor",
    replayGain: "Volume leveling",
    loudnessLevel: "Level",
    volumeBoostDb: "Volume boost",
    headphoneSound: "Headphone sound",
    lyricsSweep: "Fill in words as they're sung",
    lyricsTranslation: "Show translations",
    lyricsOnline: "Find missing lyrics online",
    lyricsPreferWords: "Prefer word-by-word lyrics",
    tasteModel: "Keep listening history",
    thirdPartyLookups: "Look things up online",
    remoteControl: "Remote control and jams",
    theme: "Appearance",
    language: "Language",
    motion: "Motion",
  } as Record<string, string>,
  /** A setting's value in words, by setting and value. */
  choices: {
    autoFill: { OFF: "Stop", SONGS: "Add songs", ALBUMS: "Add albums" },
    autoMix: { OFF: "Off", SMOOTH: "Smooth", DJ: "DJ" },
    autoFillBasis: { SIMILAR: "Similar music", ARTIST: "The same artist", GENRE: "The same genre", ERA: "The same era" },
    compressor: { OFF: "Off", LIGHT: "Light", CAR: "Car", NIGHT: "Night" },
    replayGain: { OFF: "Off", TRACK: "Song", ALBUM: "Album", AUTO: "Auto" },
    loudnessLevel: { QUIET: "Quiet", NORMAL: "Normal", LOUD: "Loud" },
    headphoneSound: { OFF: "Off", NATURAL: "Natural", WIDE: "Wide" },
    theme: { SYSTEM: "System", LIGHT: "Day", DARK: "Night", MIDNIGHT: "Midnight" },
    language: { SYSTEM: "System", ENGLISH: "English", SPANISH: "Español", POLISH: "Polski" },
    motion: { FULL: "Full", REDUCED: "Reduced", EINK: "E-ink" },
  } as Record<string, Record<string, string>>,
  choice: (name: string, v: string) => {
    if (name === "crossfadeSec") return v === "0" ? "Off" : `${v} s`;
    if (name === "wifi") {
      // A bit rate and format ("320:mp3"), none for the original.
      const [rate, format = ""] = v.split(":");
      return !format ? "Original" : format === "mp3" ? `MP3 ${rate}` : format === "opus" ? `Opus ${rate}` : `${rate} ${format}`;
    }
    return W.choices[name]?.[v.toUpperCase()] ?? v;
  },
  level: (name: string, v: number) => (name === "volumeBoostDb" ? (v === 0 ? "Off" : `+${v.toFixed(1)} dB`) : String(v)),
  notes: {
    HeldByDac: "Off in bit-perfect mode.",
  } as Record<string, string>,
  // The equalizer.
  equalizer: "Equalizer",
  supportTitle: "Support nori",
  supportLine: "nori is and always will be free.",
  supportAmount: "Amount",
  supportOther: "Other",
  supportEveryMonth: "Every month",
  supportCurrency: "Currency",
  supportChoose: "Choose an amount",
  /** The Give button: "Give €10", "Give 40 zł a month". */
  supportGive: (amount: string, monthly: boolean) => (monthly ? `Give ${amount} a month` : `Give ${amount}`),
  supportLeast: (amount: string) => `At least ${amount}`,
  supportMost: (amount: string) => `At most ${amount}`,
  supportPay: (amount: string) => `Pay ${amount}`,
  supportMonthly: "Monthly support",
  supportMonthlyOn: "On",
  supportEnds: (date: string) => `Ends ${date}`,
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
    bands: (n: number) => `${n} bands`,
    reset: "Reset",
    presets: "Presets",
    headphones: "Headphones",
    autoeqAbout: "AutoEQ measures headphones and publishes a correction curve for each. The list is one download of about 850 kB; after that, searching happens in this browser.",
    autoeqDownload: "Download the list",
    autoeqDownloading: "Downloading…",
    autoeqSearch: (n: number) => `Search ${n} headphones`,
    autoeqCaption: (e: { source: string; form: string; target: string }) => [e.source, e.form, e.target].filter(Boolean).join(" · "),
    autoeqApplied: (name: string) => `The equalizer is now ${name}’s AutoEQ curve.`,
    autoeqNoCurve: "AutoEQ has no curve for these headphones.",
    autoeqCredit: "Curves from AutoEQ (autoeq.app), measured by the reviewers named under each.",
    profiles: "Profiles",
    profileUse: (outputs: string[]) => (outputs.length ? `Used on ${outputs.join(", ")}` : ""),
    saveAs: "Save the sound as…",
    saveFailed: (detail?: string | null) => `Couldn’t save the sound profile.${detail ? ` ${detail}` : ""}`,
    profilesRefreshFailed: "Saved the sound profile. Couldn’t refresh the list.",
    autoeqFailed: (error: unknown) => `Couldn’t load AutoEQ data. ${serverProblem(error) ?? "Try again."}`,
    save: "Save",
    removeProfile: "Remove",
    preamp: "Pre-amp",
    preampAuto: "Auto pre-amp",
    output: "Output",
    balance: "Balance",
    mono: "Mono",
    limiter: "Limiter",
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
    db: (v: string) => `${v.replace("-", "−")} dB`,
    balanceAt: (v: number) => (Math.abs(v) < 0.005 ? "Center" : `${Math.round(Math.abs(v) * 100)}% ${v < 0 ? "left" : "right"}`),
    hintGraphic: "Drag a point, or click it to set it exactly.",
    hintEmpty: "Click the curve to add a band.",
    hintParametric: "Drag a band to move it, click it to edit it, or click the curve to add one.",
    channels: ["Both sides", "Left", "Right"],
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
      Output: "No processing on this output, so nothing here changes the sound.",
    } as Record<string, string>,
  },
  // The season.
  season: "Season",
  seasonFollow: "Follow the calendar",
  /** Following the calendar: "Winter comes in on November 7". */
  seasonNext: (next: string, month: number, day: number) =>
    tf("%1$s comes in on %2$s", next, new Date(2001, month - 1, day).toLocaleDateString(i18n.lang === "en" ? "en-US" : i18n.lang, { month: "long", day: "numeric" })),
  seasons: { SPRING: "Spring", SUMMER: "Summer", AUTUMN: "Autumn", WINTER: "Winter" } as Record<string, string>,
  volume: "Volume",
  moreResults: "All results",
  // Jams.
  jam: "Jam",
  jamStart: "Start a Jam",
  jamJoin: "Join a Jam…",
  jamJoinTitle: "Join a jam",
  jamJoinLead: "Paste the invite link someone sent you. You can ask for songs, and see what plays and who added it.",
  jamJoinField: "https://…/nori/jam#…",
  join: "Join",
  joining: "Joining…",
  jamYours: "Your Jam",
  jamOf: (host: string) => `${host}'s Jam`,
  jamLink: "Invite link",
  jamGuestName: "Guest",
  jamAlong: "Guests can listen along",
  jamHostOff: "The host isn’t letting guests listen along right now. You can still ask for songs.",
  jamRequests: "Requests",
  jamAskedBy: (who: string) => `asked by ${who}`,
  jamAddedBy: (who: string) => `Added by ${who}`,
  jamPeople: "People",
  jamEnd: "End Jam",
  jamLeave: "Leave Jam",
  jamStarting: "Starting",
  jamUnavailable: "Jams need the relay on your server (octo-fiesta in front of it).",
  jamFailed,
  jamOwn: "That is your own Jam.",
  jamEnded: "That Jam has ended.",
  jamInvite: "Invite",
  jamInviteTitle: "Invite to your Jam",
  jamInviteHint: "Others join by scanning this code with nori, or by opening the link.",
  copyLink: "Copy link",
  jamRemoteSongs: "Allow remote songs",
  jamRemoteSongsLine: "Guests can request songs from external providers.",
  jamMakeAdmin: "Make admin",
  jamMakeGuest: "Make guest",
  jamSendOut: "Remove from the Jam",
  jamNoOne: "No one has joined yet.",
  jamListening: (n: number) => (n === 0 ? "no one yet" : `${n} listening`),
  jamWillDownload: "Downloaded to your server if accepted",
  jamYoursWaiting: "You asked for",
  jamWaitingForHost: "Waiting for the host",
  jamListenHere: "Listen here",
  jamPlayingHere: "Playing here",
  jamWatching: "Watching the Jam · Tap Listen here to hear the music",
  accept: "Accept",
  decline: "Decline",
  copied: "Copied",
  roles: { Host: "Host", Admin: "Admin", Guest: "Guest" } as Record<string, string>,
  // Moving the music between devices.
  devices: "Devices",
  playingOn: (device: string) => `Playing on ${device}`,
  thisBrowser: "This browser",
  devicePlaying: "Playing",
  deviceIdle: "Idle",
  /** A device's answer to the last thing asked of it, by `Refusal`. */
  refused: {
    stale: "The queue changed there. Try again.",
    notAllowed: "That device said no.",
    unknown: "That is no longer there.",
    tooMany: "Too many songs waiting.",
    otherSource: "That device plays from another source.",
    deviceFiles: "Its songs are files on one device and play only there.",
  } as Record<string, string>,
  devicesNone: "No other device of yours is on.",
  devicesOff: "Remote control is off in Settings.",
  kinds: { phone: "phone", desktop: "computer", terminal: "terminal", guest: "guest" },
  tapToPlay: "Click to play here",
  queued: (n: number, next: boolean) => (next ? tp("queued_next", n, "%d song plays next", "%d songs play next") : tp("queued_end", n, "%d song added to the queue", "%d songs added to the queue")),
  songsFailed: "The songs could not be fetched.",
  starFailed: (error: unknown) => `${t("Couldn’t update the favorite.")} ${serverProblem(error) ?? t("Try again.")}`,
  offline: "The server cannot be reached.",
  restarted: "The player stopped and started again where it was.",
  elsewhere: "nori is open in another tab",
  useHere: "Use here",
  openInNavidrome: "Open in Navidrome",
  openAlbumInNavidrome: "Open album in Navidrome",
  openArtistInNavidrome: "Open artist in Navidrome",
  openPlaylistInNavidrome: "Open playlist in Navidrome",
});
