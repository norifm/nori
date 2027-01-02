// What the core's pages and the player read as (crates/web: pages.rs, play.rs).

export type Song = {
  id: string;
  /** What tells it apart from another source's song of the same id, in the queue and the player. */
  key: string;
  title: string;
  artist: string;
  album: string;
  albumId?: string;
  artistId?: string;
  duration: number;
  track?: number;
  cover?: string;
  suffix?: string;
  starred?: boolean;
  /** Its record's seal, beside the one the core gave it (`starred`): asked with when the marks move (`sealed`). */
  record?: boolean;
  /** Its second line, as the core words it (the explicit mark and the artist). */
  line?: string;
  artists?: { id: string; name: string }[];
  discNumber?: number;
  year?: number;
  genre?: string;
  explicitStatus?: "" | "clean" | "explicit";
  replayGain?: { trackGain?: number; albumGain?: number; trackPeak?: number; albumPeak?: number };
  bpm?: number;
  userRating?: number;
  /** When the server first saw the file (ISO 8601), and when it was starred (ms since the epoch), where the source says. */
  created?: string | null;
  starredAt?: number;
  /** A provider's, not in the library yet. */
  isExternal?: boolean;
  /** An internet radio station: it runs on without an end, and has no page, seal or lyrics. */
  station?: boolean;
  /** It takes no seal: a station, or a song played from a public link. */
  unsealed?: boolean;
  /** Which merged source of the profile it comes from; omitted for the profile's own. Required here, so
   * nothing made of a song can leave it out. */
  source: string | null | undefined;
};
/** `subtitle`: a card's line under its name, as the core words it. */
export type Album = { id: string; name: string; artist: string; artistId?: string; year: number; cover?: string; songCount: number; duration: number; genre?: string; starred?: boolean; record?: boolean; subtitle?: string; /** A provider's, not in the library yet. */ isExternal?: boolean; /** A provider's, by its flag or its id (the core's `is_provider`). */ remote?: boolean; source: string | null | undefined };
/** An internet radio station, and what plays it. */
export type Station = { id: string; name: string; song: Song; source: string | null | undefined };
/** What a card plays whole. */
export type Whole = "album" | "playlist" | "artist" | "mix";
/** A mix on Home's "For you" (the core's `mix_cards`): `name` the core's `MixName`, up to four covers, and
 * its card's paper, ink and accent (`mix_card_colours`). */
export type MixTile = { id: string; name: string; favourites: boolean; covers: string[]; page: string; ink: string; accent: string };
/** A mix's page (the core's `mix_page`): the songs as they play. */
export type MixPage = { id: string; name: string; favourites: boolean; /** A draw, which can be drawn again. */ refreshable: boolean; seconds: number; covers: string[]; songs: Song[] };
export type Artist = { id: string; name: string; cover?: string; albumCount?: number | null; starred?: boolean; record?: boolean; isExternal?: boolean; /** A provider's, by its flag or its id (the core's `is_provider`). */ remote?: boolean; source: string | null | undefined };
export type Playlist = { id: string; name: string; /** Unknown where its source does not count it. */ songCount?: number | null; duration: number; /** Sealed: saved to the account's library, or sealed in this browser where the account can't keep it; unset where it shows no seal. */ starred?: boolean; cover?: string; comment?: string; headerNote?: string; owner?: string; /** The account may change it (the core's `playlist_editable`). */ editable?: boolean; /** Owned by another account (the core's `playlist_is_shared`). */ shared?: boolean; /** A provider's, not in the library yet. */ remote?: boolean; source: string | null | undefined; mixed?: boolean };
/** Items of each kind, as a shelf or a search holds them. */
export type Found = { artists: Artist[]; albums: Album[]; playlists: Playlist[]; songs: Song[] };
/** A playlist songs can go into: `adds`, the ones it lacks; `holds`, how many it has already. */
export type PlaylistChoice = { playlist: Playlist; adds: number[]; holds: number };
/** Where an album, artist or playlist is kept: a merged source, or nori's own (`mixed`); neither for the profile's own.
 * `source` is required, so an item's address or menu can't be made without saying where it is kept. */
export type Kept = { source: string | null | undefined; mixed?: boolean };
/** A song by its id and the merged source it comes from (null for the profile's own). */
export type SongAt = { id: string; source: string | null };
/** A playlist by its id and where it is kept. */
export type PlaylistAt = Kept & { id: string };
/** How a genre's or a decade's page shows its songs (the core's `SongsView`, by name). */
export type SongsView = "albums" | "artists" | "songs";
/** A genre's or a decade's page as read (crates/web pages.rs `scope_page`): its songs, the filter it locks on
 * the Library's lists (`scope`), and what it holds in the offline index (null without one): how many albums,
 * artists and songs, and its picture. */
export type ScopeRead = { songs: Song[]; scope: LibraryFilter; summary: { albums: number; artists: number; songs: number; seconds: number; covers: string[] } | null };
/** As the server names it: the name is `value`. */
/** A genre with songs, as the core lists them (`genres_listed`): a cover of its songs where it has one. */
export type Genre = { name: string; songCount: number; cover?: string };
/** A decade with songs in the index: its first year. */
export type Decade = { start: number; songCount: number };
/** A music folder entry (`Read::FolderIndex` or a subfolder of `Directory`); `holdsFolders` and `items`
 * are null where only reading it tells (`Artist::holds_folders`, `Artist::folder_items`). */
export type Folder = { id: string; name: string; source: string | null | undefined; holdsFolders?: boolean | null; items?: number | null };
/** One level of a folder tree (`Directory`); `items` counts its folders and songs (`Directory::item_count`). */
export type Directory = { id: string; name: string; items: number; folders: Folder[]; songs: Song[] };
/** Metadata filter over the Albums grid or Songs list (`browse::LibraryFilter`). */
export type LibraryFilter = {
  genre?: string | null;
  yearFrom?: number;
  yearTo?: number;
  grouping?: string | null;
  mood?: string | null;
  compilation?: boolean | null;
  releaseType?: string | null;
  find?: string;
};
/** One picker in the core's display order. Any is supplied by the page. */
export type FilterField = "genre" | "year" | "grouping" | "mood" | "releaseType" | "compilation";
export type FilterFacet = { field: FilterField; values: string[]; searchable: boolean };

/** The queue played before this one, and the addresses of its first covers. */
export type PreviousQueue = { id: number; songs: number; covers: string[] };

/** A song of the queue the player shows, in play order: its list `index`, who asked for it in a jam. */
export type QueueSong = Partial<Song> & { index: number; by?: string };

export type Now = {
  state: "Idle" | "Playing" | "Paused" | "Ended";
  /** The play button shows playing. */
  playing: boolean;
  index: number | null;
  id: string | null;
  /** The page this browser's queue was started from (the core's `PageOrigin`): another page's Play may stand
   * differently though the song stays (pagePlay.svelte.ts). */
  page: { kind: string; id: string; source?: string } | null;
  positionMs: number;
  /** Paused while the fade is still heard: how much longer the place runs on, ms. */
  fadingMs: number;
  pace: number;
  mixing: boolean;
  /** The mixes on the seek bar, 0 to 1 along it: into the song until the first (0: none), out of it from the
   * second (1: none). */
  mixMarks: [number, number];
  buffering: boolean;
  song: Song | null;
  queue: QueueSong[];
  /** The place in `queue` of the song heard; -1 for none. */
  current: number;
  /** Where what plays next comes from: the album every song after the one heard shares, if they do. */
  from: string | null;
  /** How many songs play after the one heard, and how long they take, seconds (`QueueRows::next_songs`). */
  nextSongs: number;
  nextSeconds: number;
  reorderable: boolean;
  shuffle: boolean;
  repeat: number;
  /** The volume of the device playing, 0 to 1. */
  volume: number;
  /** The device playing elsewhere, while it is another one. */
  device: string | null;
  /** That device's kind (`Phone`, `Desktop`, `Terminal`, `Guest`). */
  deviceKind: string | null;
  /** That device's AutoMix and autofill, if it tells them. */
  modes: string | null;
  /** The queue played before this one on the same device, while it can be restored. */
  previousQueue: PreviousQueue | null;
  jam: boolean;
  /** The browser's media session shows it: not while another device plays. */
  system: boolean;
  /** A jam guest's picks are asked of the host; its lyric taps reach nothing. */
  asks: boolean;
  underruns: number;
  transition?: { kind: string; into: string; reason: string } | null;
  /** The AutoMix transition heard here (`live`) or planned out of this song, between two queue entries. */
  mix?: { live: boolean; from: number; to: number; startMs: number; durationMs: number; speed: number } | null;
  /** Where the transition heard is, on its outgoing song's clock. */
  mixMs: number;
};

/** One song's half of a transition (the core's `MixLane`). The curves are 0 to 255, evenly spaced over the mix. */
export type MixLane = {
  song: { title: string };
  bpm: number;
  analysis: { key: MixKey | null; shifted_key: MixKey | null } | null;
  readings: { song_ms: number | null; gain_db: number | null }[];
  source: number[];
  wave: number[];
  upper: number[];
  volume: number[];
  bass: number[];
  /** 0 where no filter is on. */
  filter: number[];
  /** The part playing alone before or after the mix. */
  solo: number[];
};
type MixKey = { note: string; camelot: string; tentative: boolean };
export type MixMove = "Blend" | "Roll" | "Filter" | "RollFilter" | "BassSwap" | "Handoff" | "Echo" | "Reverb" | "Brake" | "Loop";
export type MixCue = { at_ms: number; action: MixMove; end_ms: number; from_hz: number | null; to_hz: number | null };
/** The plan the player holds for two queue entries, drawn (the core's `MixView`). */
export type MixView = { outgoing: MixLane; incoming: MixLane; from_seq: number; to_seq: number; start_ms: number; duration_ms: number; cues: MixCue[]; beats_ms: number[] };

// Field names as nori-model's serde has them.
export type LyricLine = { start_ms: number; end_ms: number; text: string; translation?: string | null; background?: boolean; backing?: string; voice?: number };
export type Lyrics = { synced: boolean; word_timed: boolean; lines: LyricLine[] };
export type Timing = { kind: "NotChecked" | "DoesNotFit" | "Unsure" | "Automatic" | "Yours"; ms: number; automatic?: number | null };
/** The lyrics shown for a song, where they came from and how they are timed. */
export type Shown = { song: string; lyrics: Lyrics; readingMs: number; origin: string; timing: Timing };
/** What the session's lyrics view shows for the song heard (`LyricsNow`): looked up, failed, found. */
export type LyricsNow = { song: string | null; state: "looking" | "failed" | "none" } | ({ state: "shown" } & Shown);

/** Who waits for this browser to decide in its jam (the core's `JamCall`): someone at the door, or a song
 * asked for (`request`, one of the jam's `pending`). */
export type JamCall = { kind: "Knock"; member: string; name: string } | { kind: "Song"; name: string; title: string; request: number };

export type Jam = {
  peerPrompt: boolean;
  route: "Dedicated" | "Playlist" | "Track" | "Account" | "Device" | "Plugin" | "Unknown" | null;
  start: "Offered" | "Hosting" | "Unsupported" | "Unavailable";
  guest: boolean;
  hosting: boolean;
  device: string | null;
  link: string | null;
  host: string | null;
  you: string | null;
  members: { id: string; name: string; role: string }[];
  pending: { request: number; from: string; fromId: string; provider: boolean; song: Song }[];
  along: boolean;
  remoteSongsOffered: boolean;
  remoteSongs: boolean;
  autoAccept: boolean;
  listening: string | null;
  audio: "Muted" | "Listening" | "Paused" | "HostPaused" | null;
  /** The network does not bring the Jam's song here: tried again until it does. */
  musicWaits: boolean;
  asks: boolean;
  /** What this guest can do now, as decided by the core. No controls until the host answers. */
  controls: { playPause: boolean; skip: boolean; seek: boolean; reorder: boolean; volume: boolean } | null;
  askFirst: boolean;
  /** Who knocks under Ask me first, for the host and its admins. */
  knocking: { id: string; name: string }[];
  /** Who waits for this browser to decide, the first of them. */
  call: JamCall | null;
  /** Those of them not listed on the page yet: asked about over it. */
  asked: JamCall[];
  /** This guest waits to be let in. */
  waiting: boolean;
  /** Who joined is known: a guest hears it once it is in. */
  listsPeople: boolean;
  /** The line under the jam's header (the core's `JamNote`). */
  note: { kind: "Waiting" | "HostGone" | "Paused" | "NeedsPlugin" | "RequestsOnly" | "Unreachable"; host?: string; plugin?: string; why?: "HomeOnly" | "SharingOff" | "NoAnswer" | "SameNetworkOnly" | "NoPlugin" } | null;
  /** The host's songs this guest can't get, by id: skipped here. */
  unplayable: string[];
  /** The server's address, when it works only on a home network. */
  homeOnly: string | null;
};

export type Devices = {
  places?: { order: string[]; more: number; pair: boolean; rows: { key: string; kind: "Here" | "Device" | "Reached"; index: number; active: boolean; detail: string }[] };
  outputs?: { via: string; name: string; plugin: string; id: string; look: string }[];
  on: boolean; /** Why the library can't be read yet (the core's `LibraryWait`). */ libraryWaits?: "Owner" | "Host" | "Profile" | null; me?: string; here: boolean; active: string | null; list: { id: string; name: string; kind: string; title?: string; playing: boolean; nearby: boolean; refused: string | null; /** What its page offers; null: it has none. */ page: "Disconnect" | "Connect" | null; artist?: string | null; cover?: string | null }[] };

export type SettingRow = {
  item:
    | { kind: "setting"; name: string; type: "Switch"; value: boolean }
    | { kind: "setting"; name: string; type: "Choice"; value: string; options: string[]; chips: boolean }
    | { kind: "setting"; name: string; type: "Level"; value: number; min: number; max: number }
    | { kind: "note"; note: string }
    | { kind: "link"; to: string; eqStatus?: "On" | "Off" | "NoProcessing" }
    /** A Home row: `row` the core's `HomeRow`, `name` what `homeRow:<name>` and `homeMove` take. */
    | { kind: "homeRow"; row: string; name: string; on: boolean }
    /** What this browser keeps: the total, then each part's share of the bar and its size. */
    | { kind: "stored"; total: string; parts: { part: string; share: number; size: string }[] }
    | { kind: "unsent"; waiting: number; dropped: number }
    /** A chore, `size` what it clears. */
    | { kind: "action"; action: "ClearLyrics"; size: string };
  shown: boolean;
  enabled: boolean;
  depth: number;
};
export type SettingsSection = { id: string; rows: SettingRow[] };

/** A line of a song's menu (`menus::song_menu`); `place` where it is drawn (`SongMenuPlace`). */
export type MenuAction = { place: "Title" | "Names" | "Glyphs" | "Line"; more: boolean; enabled: boolean } & (
  | { action: "Favourite" | "ExcludeFromMixes"; on: boolean }
  | { action: "GoToAlbum"; id: string }
  | { action: "GoToArtist"; id: string; name: string; named: boolean }
  | { action: "PlayNext" | "AddToQueue" | "AddToPlaylist" | "AddToLibrary" | "Lyrics" | "SleepTimer" | "Radio" | "PlayOriginal" | "Share" | "Details" }
);

/** A band as the equalizer page draws it (crates/web/src/eq.rs): `x` across the curve (0..1), `db` its
 * point's height, the rest its editor's. */
export type EqBand = { x: number; db: number; gain: number; label: string; value: string; usesGain: boolean; kind: number; channel: number; q: number; freq: string; shape: string };
export type Equalizer = {
  on: boolean;
  graphic: boolean;
  count: number;
  layouts: number[];
  reach: number;
  curve: number[];
  each: number[][];
  bands: EqBand[];
  preset: number | null;
  presets: string[];
  preamp: number;
  auto: boolean;
  balance: number;
  mono: boolean;
  limiter: boolean;
  ceiling: number;
  ranges: { gain: [number, number]; preamp: [number, number]; balance: [number, number]; limiter: [number, number]; q: [number, number] };
  bypass: string | null;
};

/** What a profile's circle shows (the core's `ProfileIcon`): its letter, its provider's mark, a face, or
 * the picture picked for it. */
export type ProfileIcon = "Letter" | "Provider" | "Sing" | "Surprise" | "Talking" | "LookUp" | "Satisfied" | "Think" | "Picture";
/** A saved profile (the worker's `profiles`): `label` its name or its address's host, `letter` the one
 * `Letter` shows, `picture` the picture its circle shows (null: none): the name of the one picked
 * for it, or the address of its account's (`account`) in the letter's place, `own` the one picked for it,
 * shown or not, `on` the one open; `unavailable` a plugin's profile, synced here, which a browser cannot play;
 * `syncOff` when Sync this profile is off for it, `elsewhere` for files held by another device. */
export type Profile = { id: string; kind: string; label: string; user: string; host: string; /** What its server is called where the server is meant. */ server: string; icon: ProfileIcon; letter: string; picture: string | null; own: string | null; account: string | null; on: boolean; unavailable: boolean; syncOff: boolean; elsewhere?: boolean; /** Of a jam joined here. */ guest?: boolean; /** Of a shared link, opened where no profile was in use. */ visitor?: boolean; /** A group's items show no member's mark (the core's `hides_sources`). */ hidesSources: boolean; /** The members a group's line names, each by what it is called among them (empty: by its kind); null when they are its name. */ members: { label: string; kind: string }[] | null };
/** The groups and the profiles in no group in their order, the icons a circle can show in the picker's
 * order, whether they may be changed here (a jam guest's are its host's), and every saved profile, a
 * group's members too. */
/** `marks`: covers show the mark of the member each item comes from (the core's `source_marks_shown`). */
export type Profiles = { picks: boolean; playlists: boolean; icons: ProfileIcon[]; list: ProfileRow[]; saved: Profile[]; marks: boolean };
/** A row of the profiles page (`profile_rows`): a profile or a group's folder, `moves` when it has a place to
 * move to; a member's `group` the group it is under, `called` what it is called there (the core's
 * `member_label`; "" its provider's name), `under` the line under that, `noUser` when that line is its
 * provider's words for no account (the core's `member_under`). */
export type ProfileRow = Profile & { listed: boolean; moves: boolean; group?: string; called?: string; under?: string; noUser?: boolean };
/** Where a profile is put: among group `group`'s members, or the listed (null), before `before` (null: last). */
export type Place = { group: string | null; before: string | null };
/** A place the Move to group dialog offers (`profile_places`): a group, its row, or no group (null). */
export type ProfilePlace = Place & { profile: Profile | null };
/** One of the active server's music libraries (`music_folders`): whether it is shown, and the
 * `musicFolders` value switching it stores. */
export type MusicFolderSwitch = { id: string; name: string; on: boolean; tapped: string };
/** Where a profile's plays go (`scrobblers`): its own server (null where it takes none), then its accounts. */
export type Scrobbling = { itself: { on: boolean } | null; list: Scrobbler[] };
export type ScrobblerKind = "listenbrainz" | "librefm" | "lastfm";
/** What adding an account asks (`scrobbler_kinds`), in order. */
export type ScrobblerField = "token" | "apiKey" | "secret" | "user" | "password" | "address";
export type ScrobblerKindForm = {
  kind: ScrobblerKind;
  /** Signing in with what the form asks, or on the service's page. */
  signIn: "form" | "browser";
  /** Where the form's fields come from, if anywhere. */
  help: string | null;
  fields: { id: ScrobblerField; required: boolean; advanced: boolean }[];
};
/** A scrobbling account of a profile: `host` is empty for the kind's own service. */
export type Scrobbler = { id: string; kind: ScrobblerKind; user: string; host: string; on: boolean };

/** A song of a list to import, as the list names it (the core's `M3uEntry`). */
export type ImportEntry = { durationS: number | null; artist: string; title: string; path: string };
/** A list to import: `name` null for a Spotify export's liked songs (the core's `ImportList`). */
export type ImportList = { name: string | null; songs: ImportEntry[] };
/** What a link names, read (the worker's `playlist_link_read`). */
export type LinkRead = { kind: "notAList" } | { kind: "unreadable" } | { kind: "list"; list: ImportList; cut: boolean };
