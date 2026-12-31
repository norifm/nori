//! What a song's menu, its artist line's links, the sleep timer, a row swipe, a page's head and its
//! download entry offer; the client draws and words each action.

use nori_model::model::ArtistRef;
use nori_model::{is_provider_id, DownloadPhase, OriginKind, PageOrigin, Playlist, Song};
use nori_settings::settings::SwipeAction;

/// Something the song menu can do.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[serde(tag = "action")]
pub enum SongAction {
    /// The seal; `on` is what pressing it sets.
    Favourite { on: bool },
    PlayNext,
    AddToQueue,
    AddToPlaylist,
    RemoveDownload,
    StopDownload,
    Download,
    GoToAlbum { id: String },
    /// `name` shows before the page loads; `named`: one of several artists, so the line names it.
    GoToArtist { id: String, name: String, named: bool },
    /// A provider's song: starring it has octo-fiesta fetch it into the library.
    AddToLibrary,
    /// Where the playing song's lyrics came from and how they are timed, with the timing to change.
    Lyrics,
    SleepTimer,
    Radio,
    /// `on` is what pressing it sets.
    ExcludeFromMixes { on: bool },
    Share,
    Details,
    PlayOriginal,
}

/// Where a sheet that lays the song menu out draws an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SongMenuPlace {
    /// A bare glyph beside the song's title.
    Title,
    /// The artist or album name under the title, which opens that page.
    Names,
    /// A bare glyph on the line under the head: an action done at once whose glyph says what it is.
    Glyphs,
    /// A worded line: the actions most reached for, and (`more`) those that open more or switch a state.
    Line,
}

/// One line of the song menu.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SongMenuItem {
    #[serde(flatten)]
    pub action: SongAction,
    pub place: SongMenuPlace,
    /// Under "More".
    pub more: bool,
    /// Shown but not offered now (greyed): the player's Lyrics while the song has none.
    pub enabled: bool,
}

/// Where a song's download stands, as its menu needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SongDownload {
    None,
    /// Waiting or on its way.
    Pending,
    Done,
}

/// The menu of `song`, most used first. `starred` and `excluded` (from mixes) as shown; `player`: opened from the player, which adds
/// the sleep timer, and the lyrics' source and timing (greyed while it shows no `lyrics`). `stars`: songs carry seals ([`crate::browse::ProfileRules::stars`]). `account`: the
/// profile has an account's mixes (not a jam guest's, nor a profile without a Subsonic account);
/// `shares`: its songs have links ([`crate::browse::ProfileRules::shares`]); `playlists`: its account's playlists take songs
/// ([`crate::browse::ProfileRules::playlists`]). A provider's song has no mix or share actions: those need it
/// on the server. `guest`: a jam guest's, where Play next and Add to queue ask the host for the song and
/// only the pages a guest may open are offered. `page`: the page it is opened on, whose own album or artist it
/// does not offer to go to.
#[cfg_attr(feature = "ffi", uniffi::export)]
#[allow(clippy::too_many_arguments)]
pub fn song_menu(song: Song, starred: bool, excluded: bool, download: SongDownload, player: bool, lyrics: bool, stars: bool, account: bool, shares: bool, playlists: bool, downloads: bool, radio: bool, guest: bool, page: Option<PageOrigin>) -> Vec<SongMenuItem> {
    let mut out = Vec::with_capacity(16);
    let mut add = |action: SongAction, more: bool, enabled: bool| out.push(SongMenuItem { place: place_of(&action), action, more, enabled });
    // A station is no song of the library: it has a place in the queue alone.
    if nori_model::is_radio(&song.id) && song.album_id.is_none() && song.artist_id.is_none() {
        add(SongAction::PlayNext, false, true);
        add(SongAction::AddToQueue, false, true);
        if player && !guest {
            add(SongAction::SleepTimer, true, true);
        }
        return out;
    }
    // Played from a public link: nothing here holds it or can change it.
    let own = !nori_model::is_shared(&song.id);
    let (stars, account, shares, playlists, downloads, radio) = (stars && own, account && own, shares && own, playlists && own, downloads && own, radio && own);
    if stars {
        add(SongAction::Favourite { on: !starred }, false, true);
    }
    add(SongAction::PlayNext, false, true);
    add(SongAction::AddToQueue, false, true);
    if playlists {
        add(SongAction::AddToPlaylist, false, true);
    }
    let here = |kind: &[OriginKind], id: &str| page.as_ref().is_some_and(|p| kind.contains(&p.kind) && p.id == id);
    if let Some(id) = song.album_id.as_ref().filter(|id| !here(&[OriginKind::Album], id)) {
        add(SongAction::GoToAlbum { id: id.clone() }, false, true);
    }
    let artist_page = [OriginKind::Artist, OriginKind::ArtistTop];
    if song.artists.len() > 1 {
        for a in song.artists.iter().filter(|a| !a.id.is_empty() && !here(&artist_page, &a.id)) {
            add(SongAction::GoToArtist { id: a.id.clone(), name: a.name.clone(), named: true }, false, true);
        }
    } else if let Some(id) = single_artist_id(song.artist_id.clone(), &song.artists).filter(|id| !here(&artist_page, id)) {
        add(SongAction::GoToArtist { id, name: song.artist.clone(), named: false }, false, true);
    }
    if !guest && account && song.is_provider() {
        add(SongAction::AddToLibrary, false, true);
    }
    if downloads {
        match download {
            SongDownload::Done => add(SongAction::RemoveDownload, false, true),
            SongDownload::Pending => add(SongAction::StopDownload, false, true),
            SongDownload::None => add(SongAction::Download, false, true),
        }
    }
    if guest {
        add(SongAction::Details, false, true);
        return out;
    }
    if shares && !song.is_provider() {
        add(SongAction::Share, true, true);
    }
    if mix_offered(radio, account, song.is_provider()) {
        add(SongAction::Radio, false, true);
    }
    if account && !song.is_provider() {
        add(SongAction::ExcludeFromMixes { on: !excluded }, true, true);
    }
    if player {
        add(SongAction::Lyrics, true, lyrics);
        add(SongAction::SleepTimer, true, true);
    }
    add(SongAction::Details, true, true);
    out
}

/// Add the escape hatch only to the playing song's menu when another recording is in use.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn offer_original(mut items: Vec<SongMenuItem>) -> Vec<SongMenuItem> {
    let at = items.iter().position(|i| i.more).unwrap_or(items.len());
    items.insert(at, SongMenuItem { action: SongAction::PlayOriginal, place: SongMenuPlace::Line, more: false, enabled: true });
    items
}

fn place_of(action: &SongAction) -> SongMenuPlace {
    use SongAction::*;
    match action {
        Favourite { .. } | Details => SongMenuPlace::Title,
        GoToAlbum { .. } | GoToArtist { .. } => SongMenuPlace::Names,
        RemoveDownload | StopDownload | Download | Share => SongMenuPlace::Glyphs,
        PlayNext | AddToQueue | AddToPlaylist | AddToLibrary | Radio | ExcludeFromMixes { .. } | Lyrics | SleepTimer | PlayOriginal => SongMenuPlace::Line,
    }
}

/// A source may give the only artist's id in the credits without setting `artistId`.
fn single_artist_id(id: Option<String>, artists: &[ArtistRef]) -> Option<String> {
    match (id.filter(|id| !id.is_empty()), artists) {
        (None, [artist]) if !artist.id.is_empty() => Some(artist.id.clone()),
        (id, _) => id,
    }
}

/// A song's artist line as names that open their artists' pages.
#[derive(Debug, Clone, PartialEq)]
pub enum ArtistLine {
    /// One artist, or none known. The line stays whole.
    One,
    /// The line read as the credited artists in order, each with its id, and what stands between them
    /// without one.
    Split(Vec<ArtistPiece>),
    /// Several artists the line does not name one by one: a click on it lists them.
    Several(Vec<ArtistRef>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ArtistPiece {
    pub text: String,
    pub id: Option<String>,
}

/// Words that may stand between two artists' names on a line.
const JOINERS: [&str; 10] = ["feat.", "feat", "ft.", "ft", "featuring", "with", "and", "x", "vs.", "vs"];

/// How `song`'s artist line links its credited artists (OpenSubsonic `artists`, those with an id).
pub fn artist_line(song: &Song) -> ArtistLine {
    let artists: Vec<&ArtistRef> = song.artists.iter().filter(|a| !a.id.is_empty() && !a.name.is_empty()).collect();
    if artists.len() < 2 {
        return ArtistLine::One;
    }
    match split_line(&song.artist, &artists) {
        Some(pieces) => ArtistLine::Split(pieces),
        None => ArtistLine::Several(artists.into_iter().cloned().collect()),
    }
}

/// `song`'s artists as they stand on one line: the line itself where it can't be split, a piece with no `id`
/// between two names that are its own words, and bare names side by side where the line doesn't name them.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn artist_pieces(song: Song) -> Vec<ArtistPiece> {
    match artist_line(&song) {
        ArtistLine::One => vec![ArtistPiece { text: song.artist, id: single_artist_id(song.artist_id, &song.artists) }],
        ArtistLine::Split(pieces) => pieces,
        ArtistLine::Several(artists) => artists.into_iter().map(|a| ArtistPiece { text: a.name, id: Some(a.id) }).collect(),
    }
}

/// `line` as `artists`' names in order, with only joiners between them and nothing around them.
fn split_line(line: &str, artists: &[&ArtistRef]) -> Option<Vec<ArtistPiece>> {
    let mut pieces = Vec::with_capacity(artists.len() * 2);
    let mut rest = line;
    for (k, a) in artists.iter().enumerate() {
        let at = rest.find(a.name.as_str())?;
        let between = &rest[..at];
        if k == 0 && !between.trim().is_empty() || k > 0 && !joiner(between) {
            return None;
        }
        if k > 0 {
            pieces.push(ArtistPiece { text: between.to_string(), id: None });
        }
        pieces.push(ArtistPiece { text: a.name.clone(), id: Some(a.id.clone()) });
        rest = &rest[at + a.name.len()..];
    }
    rest.trim().is_empty().then_some(pieces)
}

/// Punctuation such as ", " or " & ", or a joining word such as " feat. ".
fn joiner(between: &str) -> bool {
    let word = between.trim_matches(|c: char| c.is_whitespace() || ",&/;+•·×-".contains(c));
    !between.trim().is_empty() && (word.is_empty() || JOINERS.contains(&word.to_lowercase().as_str()))
}

/// One sleep timer choice; all zeros is "Off".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SleepChoice {
    /// Minutes from now; 0 for the choices that are not a time.
    pub minutes: u32,
    pub end_of_track: bool,
    /// After this many songs; 0 for the rest.
    pub songs: u32,
}

/// The sleep timer's choices, "Off" first while one is running. With the music `elsewhere`, on another device,
/// only the times: the songs that end there are not counted here.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn sleep_choices(running: bool, elsewhere: bool) -> Vec<SleepChoice> {
    let c = |minutes, end_of_track, songs| SleepChoice { minutes, end_of_track, songs };
    let mut out = Vec::with_capacity(10);
    if running {
        out.push(c(0, false, 0));
    }
    out.extend([15, 30, 45, 60].map(|m| c(m, false, 0)));
    if !elsewhere {
        out.push(c(0, true, 0));
        out.extend([2, 3, 5, 10].map(|n| c(0, false, n)));
    }
    out
}

/// What a sideways swipe on a song row does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum RowSwipeAct {
    Queue,
    PlayNext,
    /// The heart; `on` is what letting go sets.
    Favourite { on: bool },
    Download,
}

/// The swipe `setting` on a song whose heart is `starred`; none when it does nothing. Without hearts
/// (`ProfileRules::stars`) a song is not hearted; without downloads (`ProfileRules::downloads`) it is
/// not kept.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn row_swipe(setting: SwipeAction, starred: bool, stars: bool, downloads: bool) -> Option<RowSwipeAct> {
    match setting {
        SwipeAction::None => None,
        SwipeAction::Queue => Some(RowSwipeAct::Queue),
        SwipeAction::PlayNext => Some(RowSwipeAct::PlayNext),
        SwipeAction::Favourite => stars.then_some(RowSwipeAct::Favourite { on: !starred }),
        SwipeAction::Download => downloads.then_some(RowSwipeAct::Download),
    }
}

/// The mark a song row shows for its download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum DownloadGlyph {
    None,
    /// Waiting or downloading.
    Ring,
    Done,
    Failed,
}

/// A row's download mark: this session's phase when there is one, else downloaded or queued. `page_whole`:
/// the row's page has every song downloaded and its head says so, so a downloaded row shows no mark of
/// its own; one still arriving or failed still does.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn download_glyph(phase: Option<DownloadPhase>, downloaded: bool, pending: bool, page_whole: bool) -> DownloadGlyph {
    let glyph = match phase {
        Some(DownloadPhase::Done | DownloadPhase::FindingLyrics | DownloadPhase::Analysing | DownloadPhase::DetectingBeats) => DownloadGlyph::Done,
        Some(DownloadPhase::Failed) => DownloadGlyph::Failed,
        Some(DownloadPhase::Queued | DownloadPhase::Downloading) => DownloadGlyph::Ring,
        None if downloaded => DownloadGlyph::Done,
        None if pending => DownloadGlyph::Ring,
        None => DownloadGlyph::None,
    };
    if page_whole && glyph == DownloadGlyph::Done { DownloadGlyph::None } else { glyph }
}

/// The marks of rows whose downloads stand at `states`, where nothing is known of this session's phases.
/// `page`: the rows are a page's, whose head says when every song is downloaded.
pub fn download_glyphs(states: &[SongDownload], page: bool) -> Vec<DownloadGlyph> {
    let whole = page && !states.is_empty() && states.iter().all(|s| *s == SongDownload::Done);
    states.iter().map(|s| download_glyph(None, *s == SongDownload::Done, *s == SongDownload::Pending, whole)).collect()
}

/// What a page's download entry does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum DownloadAct {
    /// Download every song of the page.
    All,
    /// Download the songs that are not here yet.
    Missing,
    /// Songs of the page are downloading or waiting: stop them.
    Stop,
    /// Everything is here: give the space back.
    Remove,
}

/// A page's download entry for `songs` songs of which `missing` are not downloaded and `pending` are
/// currently downloading or waiting.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn download_entry(songs: u32, missing: u32, pending: u32) -> DownloadAct {
    match (songs, missing, pending) {
        (0, _, _) => DownloadAct::All,
        (_, 0, _) => DownloadAct::Remove,
        (_, _, p) if p > 0 => DownloadAct::Stop,
        (s, m, _) if s == m => DownloadAct::All,
        _ => DownloadAct::Missing,
    }
}

/// Whether stopping every download asks first: it does once more than one song would leave the queue
/// (`unfinished` counts those downloading, waiting and failed).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn stop_all_asks(unfinished: u32) -> bool {
    unfinished > 1
}

/// Every download entry a page's menu offers for `songs` songs of which `missing` are not downloaded and
/// `pending` are downloading or waiting: a partly downloaded page can stop or fetch the rest and also
/// give back what it already holds. [`DownloadAct::Remove`] then removes only the songs that are downloaded.
pub fn download_entries(songs: u32, missing: u32, pending: u32) -> Vec<DownloadAct> {
    match download_entry(songs, missing, pending) {
        DownloadAct::Missing => vec![DownloadAct::Missing, DownloadAct::Remove],
        DownloadAct::Stop if missing < songs => vec![DownloadAct::Stop, DownloadAct::Remove],
        one => vec![one],
    }
}

/// A page whose head offers actions on its songs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PageKind {
    Album,
    Artist,
    /// `imported`: made from a link it can be updated from ([`crate::imported`]).
    Playlist { imported: bool },
    /// `refreshable`: a draw, which can be drawn again (not a ranking).
    Mix { refreshable: bool },
    Smart,
    /// What a public link plays ([`nori_model::is_shared`]): nothing of it is kept here.
    Link,
}

/// What playlist `id`'s page is, `imported` as [`PageKind::Playlist`] says.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_page(id: &str, imported: bool) -> PageKind {
    if nori_model::is_shared(id) { PageKind::Link } else { PageKind::Playlist { imported } }
}

/// Whether an instant mix can start from a song or artist: where the profile has radio
/// ([`crate::browse::ProfileRules::radio`]), or from the account's own (`account`, not a `provider`'s), whose
/// server is asked for similar songs.
fn mix_offered(radio: bool, account: bool, provider: bool) -> bool {
    radio || (account && !provider)
}

/// Whether artist `artist_id`'s page offers its instant mix ([`PageAction::InstantMix`]).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn artist_mix_offered(rules: &crate::browse::ProfileRules, artist_id: &str) -> bool {
    mix_offered(rules.radio, rules.account, is_provider_id(artist_id))
}

/// Something a page's head can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PageAction {
    /// An instant mix from the artist: the server's similar songs, then nori's picks.
    InstantMix,
    /// The page's songs, as [`download_entry`] words it.
    Download { act: DownloadAct },
    /// Everything by the artist.
    DownloadEverything,
    AddToQueue,
    /// A new draw of the mix.
    Refresh,
    /// The smart playlist's rules.
    Edit,
    /// The imported playlist read again from its link.
    Update,
    /// A public link to the album or playlist, as the share sheet sets it.
    Share,
}

/// The actions a page's head offers, in order, for `songs` songs of which `missing` are not downloaded and
/// `pending` are downloading or waiting: what acts on its songs (nothing for a page with none, though an
/// artist's are not counted), then the page's own. Downloads are offered where the profile keeps them
/// ([`crate::browse::ProfileRules::downloads`]); an artist's instant mix where `mix` ([`artist_mix_offered`]);
/// an album's or a server playlist's link where it `shares` ([`crate::browse::ProfileRules::share_pages`]).
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn page_actions(kind: PageKind, songs: u32, missing: u32, pending: u32, downloads: bool, mix: bool, shares: bool) -> Vec<PageAction> {
    let mut out = Vec::with_capacity(5);
    match kind {
        PageKind::Mix { refreshable: true } => out.push(PageAction::Refresh),
        PageKind::Playlist { imported: true } => out.push(PageAction::Update),
        PageKind::Smart | PageKind::Album | PageKind::Playlist { imported: false } | PageKind::Artist | PageKind::Mix { refreshable: false } | PageKind::Link => {}
    }
    if kind == PageKind::Artist {
        if downloads {
            out.push(PageAction::DownloadEverything);
        }
        out.push(PageAction::AddToQueue);
        if mix {
            out.push(PageAction::InstantMix);
        }
    } else if songs > 0 {
        if downloads && kind != PageKind::Link {
            out.push(PageAction::Download { act: download_entry(songs, missing, pending) });
        }
        out.push(PageAction::AddToQueue);
    }
    if kind == PageKind::Smart {
        out.push(PageAction::Edit);
    }
    if shares && matches!(kind, PageKind::Album | PageKind::Playlist { .. }) {
        out.push(PageAction::Share);
    }
    out
}

/// Whether the profile, signed in as `user`, may change `playlist`: add songs to it, remove them, rename
/// and delete it. Only where its `playlists` can be changed ([`crate::browse::ProfileRules::playlists`]),
/// and only for playlists the source says are writable for the account signed in; where it doesn't say,
/// those that belong to `user` or have no owner listed. The source's word wins: signed in with a key or
/// through a proxy, `user` may not be the name the server knows the account by.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_editable(playlist: &Playlist, user: &str, playlists: bool) -> bool {
    let writable = match playlist.read_only {
        Some(read_only) => !read_only,
        None => playlist.owner.as_deref().is_none_or(|o| o.eq_ignore_ascii_case(user)),
    };
    playlists && writable && !is_provider_id(&playlist.id)
}

/// A change a song row of the account's own playlist offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PlaylistEdit {
    MoveUp,
    MoveDown,
    Remove,
}

/// What row `index` of a playlist of `songs` songs offers to change, in order; nothing unless the
/// playlist is `editable` ([`playlist_editable`]). Moves only while the rows show in the playlist's own
/// order (`own_order`, [`crate::browse::PlaylistSongOrder::is_own`]): sorted, a move would shift the row
/// somewhere other than where it is seen.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_edits(index: u32, songs: u32, editable: bool, own_order: bool) -> Vec<PlaylistEdit> {
    if !editable || index >= songs {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(3);
    if own_order && index > 0 {
        out.push(PlaylistEdit::MoveUp);
    }
    if own_order && index + 1 < songs {
        out.push(PlaylistEdit::MoveDown);
    }
    out.push(PlaylistEdit::Remove);
    out
}

/// What the server is asked for `edit` of row `index` of playlist `id`, which holds `song_ids`: a move
/// sends every song in the new order, a removal the row. None for a row the edit can't reach.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playlist_edit_write(id: String, song_ids: Vec<String>, index: u32, edit: PlaylistEdit) -> Option<nori_net::requests::Write> {
    use nori_net::requests::Write;
    let to = match edit {
        PlaylistEdit::Remove => return ((index as usize) < song_ids.len()).then_some(Write::RemoveFromPlaylist { id, index: index as i32 }),
        PlaylistEdit::MoveUp => index.checked_sub(1)?,
        PlaylistEdit::MoveDown => index.checked_add(1)?,
    };
    playlist_move_write(id, song_ids, index, to)
}

/// What the server is asked for to move row `from` of playlist `id`, which holds `song_ids`, to `to`: every
/// song in the new order. None for a row past the end.
pub fn playlist_move_write(id: String, mut song_ids: Vec<String>, from: u32, to: u32) -> Option<nori_net::requests::Write> {
    move_row(&mut song_ids, from as usize, to as usize).then_some(nori_net::requests::Write::ReplacePlaylist { id, song_ids })
}

/// Row `from` of `rows` moved to `to`, the rows between stepping over; false, nothing moved, when either is
/// past the end.
pub fn move_row<T>(rows: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from >= rows.len() || to >= rows.len() {
        return false;
    }
    let row = rows.remove(from);
    rows.insert(to, row);
    true
}

/// Something the queue's head offers for the whole queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum QueueAction {
    /// Takes out the songs after the one playing.
    Clear,
    /// The whole queue, in play order, into a playlist of the account: a new one or one it has.
    AddToPlaylist,
}

/// What the queue's head offers, in order, for a queue of which `songs` songs can go into a playlist
/// ([`nori_model::song_starrable`]) and `upcoming` follow the one playing. `playlists`: the account's playlists take songs ([`crate::browse::ProfileRules::playlists`]).
/// A jam `guest` sees the host's queue, which is not its to keep or change: nothing.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn queue_actions(songs: u32, upcoming: u32, playlists: bool, guest: bool) -> Vec<QueueAction> {
    let mut out = Vec::with_capacity(2);
    if guest {
        return out;
    }
    if upcoming > 0 {
        out.push(QueueAction::Clear);
    }
    if playlists && songs > 0 {
        out.push(QueueAction::AddToPlaylist);
    }
    out
}

/// A playlist offered to take some songs, with which of them it has already.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct PlaylistChoice {
    pub playlist: Playlist,
    /// Indices into the original selection, in order, keeping the first occurrence of each missing song.
    pub adds: Vec<u32>,
    /// How many of the songs it has already.
    pub holds: u32,
    /// Why it takes none of them ([`playlist_refusal`]); None when it takes them.
    pub refused: Option<PlaylistRefusal>,
}

impl PlaylistChoice {
    /// Keep only the songs this playlist lacks, moving them out of the original selection.
    pub fn added(&self, mut songs: Vec<Song>) -> Vec<Song> {
        if self.adds.len() == songs.len() {
            return songs;
        }
        self.adds.iter().map(|&i| std::mem::take(&mut songs[i as usize])).collect()
    }
}

/// Why a playlist does not take some songs.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum PlaylistRefusal {
    /// It is the playlist of one source (None: the profile's own) and takes only that source's songs.
    OtherSource { source: Option<String> },
}

/// Why `playlist` does not take `songs`: nori's own takes songs of any source, a source's only its own.
pub fn playlist_refusal(playlist: &Playlist, songs: &[Song]) -> Option<PlaylistRefusal> {
    playlist_refusals(songs.iter())(playlist)
}

fn playlist_refusals<'a>(mut songs: impl Iterator<Item = &'a Song>) -> impl Fn(&Playlist) -> Option<PlaylistRefusal> + 'a {
    let first = songs.next();
    let mixed = first.is_some_and(|first| songs.any(|s| s.source != first.source));
    move |p| {
        (!p.mixed && (mixed || first.is_some_and(|s| s.source != p.source))).then(|| PlaylistRefusal::OtherSource { source: p.source.clone() })
    }
}

/// Each playlist with what adding `songs` to it adds: the ones it lacks, each once, a song told apart
/// by its source and id. A public link's song goes into none. `held` is a playlist's songs, None when they could not be read: it is offered
/// taking every song then.
pub fn playlist_choices(playlists: Vec<(Playlist, Option<Vec<Song>>)>, songs: &[Song]) -> Vec<PlaylistChoice> {
    use std::collections::{hash_map::Entry, HashMap};
    fn key(s: &Song) -> (Option<&str>, &str) { (s.source.as_deref(), &s.id) }
    let mut positions = HashMap::with_capacity(songs.len());
    let mut asked = Vec::with_capacity(songs.len());
    for (i, song) in songs.iter().enumerate().filter(|(_, s)| nori_model::song_starrable(&s.id)) {
        if let Entry::Vacant(slot) = positions.entry(key(song)) {
            slot.insert(asked.len());
            asked.push(i as u32);
        }
    }
    let refusal = playlist_refusals(asked.iter().map(|&i| &songs[i as usize]));
    // Reuse the selection's index for every playlist. Repeated entries mark the same position.
    let mut present = vec![false; asked.len()];
    playlists
        .into_iter()
        .map(|(playlist, held)| {
            let adds = if let Some(held) = held.filter(|v| !v.is_empty()) {
                present.fill(false);
                for song in &held {
                    if let Some(&i) = positions.get(&key(song)) {
                        present[i] = true;
                    }
                }
                asked.iter().zip(&present).filter_map(|(&i, &has)| (!has).then_some(i)).collect()
            } else {
                asked.clone()
            };
            let holds = (asked.len() - adds.len()) as u32;
            let refused = refusal(&playlist);
            PlaylistChoice { playlist, adds, holds, refused }
        })
        .collect()
}

/// What a mix is called as a playlist saved to the server: "nori discover", then "nori discover 2" and on
/// while `existing` (the account's playlist names) has the one before.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn saved_mix_name(title: String, existing: Vec<String>) -> String {
    let base = format!("nori {}", title.trim().to_lowercase());
    let taken = |name: &str| existing.iter().any(|e| e.trim().eq_ignore_ascii_case(name));
    if !taken(&base) {
        return base;
    }
    (2..).map(|n| format!("{base} {n}")).find(|name| !taken(name)).unwrap_or(base)
}

/// The positions of `songs` not yet `done`: what [`DownloadAct::Missing`] fetches, for the page glyphs'
/// download action.
pub fn download_missing<'a>(songs: impl IntoIterator<Item = &'a str>, done: impl Fn(&str) -> bool) -> Vec<usize> {
    songs.into_iter().enumerate().filter(|(_, id)| !done(id)).map(|(i, _)| i).collect()
}

/// Where the item a menu was opened on at row `i` of `items` (the one `same` is) is now: still there, else
/// where the list moved it since; none once it left. A menu acts on the item it was opened on, whatever the
/// list did meanwhile.
pub fn held_at<T>(items: &[T], i: usize, same: impl Fn(&T) -> bool) -> Option<usize> {
    if items.get(i).is_some_and(&same) {
        return Some(i);
    }
    items.iter().position(same)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_finds_its_item_where_the_list_moved_it() {
        // (the list now, the row the menu was opened on, its item, where it is now)
        for (items, row, item, now) in [
            (vec!["a", "b", "c"], 1, "b", Some(1)),
            (vec!["new", "a", "b", "c"], 1, "b", Some(2)),
            (vec!["a", "c"], 1, "b", None),
            (vec!["b", "x", "b"], 2, "b", Some(2)),
        ] {
            assert_eq!(held_at(&items, row, |s| *s == item), now, "{item} drawn at {row}");
        }
    }

    /// Adding to a playlist follows the profile's playlists, not its Subsonic account: a provider's
    /// account has them without one.
    #[test]
    fn the_queue_offers_what_it_can_take() {
        use QueueAction::*;
        // songs, upcoming, playlists, guest
        for (songs, upcoming, playlists, guest, want) in [
            (5, 3, true, false, vec![Clear, AddToPlaylist]),
            (5, 0, true, false, vec![AddToPlaylist]),
            (5, 3, false, false, vec![Clear]),
            (0, 0, true, false, vec![]),
            (5, 3, true, true, vec![]),
        ] {
            assert_eq!(queue_actions(songs, upcoming, playlists, guest), want, "{songs} songs, {upcoming} upcoming, playlists {playlists}, guest {guest}");
        }
    }

    #[test]
    fn adding_to_a_playlist_follows_the_profiles_playlists() {
        let has = |account: bool, playlists: bool| song_menu(Song::default(), false, false, SongDownload::None, false, false, true, account, account, playlists, false, false, false, None).iter().any(|i| i.action == SongAction::AddToPlaylist);
        assert_eq!([has(false, true), has(true, false), has(true, true)], [true, false, true]);
    }

    #[test]
    fn a_partly_downloaded_page_offers_the_rest_and_removal() {
        use DownloadAct::*;
        for (songs, missing, pending, want) in [
            (12, 12, 0, vec![All]),
            (12, 12, 12, vec![Stop]),
            (12, 5, 3, vec![Stop, Remove]),
            (12, 0, 0, vec![Remove]),
            (12, 5, 0, vec![Missing, Remove]),
            (0, 0, 0, vec![All]),
        ] {
            assert_eq!(download_entries(songs, missing, pending), want, "{songs} songs, {missing} missing, {pending} pending");
        }
    }

    #[test]
    fn a_saved_mix_is_named_after_itself_and_counted_when_repeated() {
        let names = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(saved_mix_name("Discover".into(), vec![]), "nori discover");
        assert_eq!(saved_mix_name("Discover".into(), names(&["nori discover"])), "nori discover 2");
        assert_eq!(saved_mix_name("Discover".into(), names(&["Nori Discover", "nori discover 2", "Road trip"])), "nori discover 3");
        assert_eq!(saved_mix_name(" Quick picks ".into(), names(&["nori discover"])), "nori quick picks");
    }

    #[test]
    fn an_artists_mix_needs_radio_or_its_own_account() {
        use crate::browse::ProfileRules;
        let rules = |radio, account| ProfileRules { radio, account, ..ProfileRules::default() };
        let cases = [
            (rules(true, false), "ext-deezer-artist-1", true),
            (rules(false, true), "ar1", true),
            (rules(false, true), "ext-deezer-artist-1", false),
            (rules(false, false), "ar1", false),
        ];
        for (rules, id, offered) in cases {
            assert_eq!(artist_mix_offered(&rules, id), offered, "{id} radio {} account {}", rules.radio, rules.account);
        }
    }

    #[test]
    fn page_heads() {
        use DownloadAct::{All, Missing, Remove, Stop};
        use PageAction::*;
        let mix = |refreshable| PageKind::Mix { refreshable };
        let playlist = |imported| PageKind::Playlist { imported };
        // Kind, songs, missing, pending, downloads (off for a jam guest and a profile that keeps none), instant mix, shares.
        let cases = [
            (PageKind::Album, 8, 8, 0, true, true, false, vec![Download { act: All }, AddToQueue]),
            (PageKind::Album, 8, 8, 8, true, true, false, vec![Download { act: Stop }, AddToQueue]),
            (PageKind::Album, 8, 3, 2, true, false, false, vec![Download { act: Stop }, AddToQueue]),
            (PageKind::Album, 8, 3, 0, true, false, false, vec![Download { act: Missing }, AddToQueue]),
            (PageKind::Album, 8, 0, 0, true, false, false, vec![Download { act: Remove }, AddToQueue]),
            (PageKind::Album, 8, 8, 0, false, false, false, vec![AddToQueue]),
            (PageKind::Album, 0, 0, 0, true, false, false, vec![]),
            (PageKind::Artist, 0, 0, 0, true, true, false, vec![DownloadEverything, AddToQueue, InstantMix]),
            (PageKind::Artist, 0, 0, 0, true, false, false, vec![DownloadEverything, AddToQueue]),
            (PageKind::Artist, 0, 0, 0, false, true, false, vec![AddToQueue, InstantMix]),
            (playlist(false), 12, 12, 0, true, true, false, vec![Download { act: All }, AddToQueue]),
            (playlist(false), 12, 12, 0, false, false, false, vec![AddToQueue]),
            (playlist(false), 0, 0, 0, true, false, false, vec![]),
            (playlist(true), 12, 0, 0, true, false, false, vec![Update, Download { act: Remove }, AddToQueue]),
            (playlist(true), 0, 0, 0, true, false, false, vec![Update]),
            (mix(true), 50, 50, 0, true, true, false, vec![Refresh, Download { act: All }, AddToQueue]),
            (mix(false), 50, 0, 0, true, false, false, vec![Download { act: Remove }, AddToQueue]),
            (mix(true), 0, 0, 0, false, false, false, vec![Refresh]),
            (PageKind::Smart, 30, 30, 0, false, true, false, vec![AddToQueue, Edit]),
            (PageKind::Smart, 0, 0, 0, true, false, false, vec![Edit]),
            (PageKind::Album, 8, 8, 0, true, false, true, vec![Download { act: All }, AddToQueue, Share]),
            (playlist(false), 0, 0, 0, true, false, true, vec![Share]),
            (playlist(true), 0, 0, 0, true, false, true, vec![Update, Share]),
            (PageKind::Artist, 0, 0, 0, false, false, true, vec![AddToQueue]),
            (mix(false), 5, 5, 0, false, false, true, vec![AddToQueue]),
            (PageKind::Smart, 0, 0, 0, false, false, true, vec![Edit]),
            (PageKind::Link, 5, 5, 0, true, true, true, vec![AddToQueue]),
        ];
        for (kind, songs, missing, pending, downloads, mix, shares, want) in cases {
            assert_eq!(page_actions(kind, songs, missing, pending, downloads, mix, shares), want, "{kind:?}, {songs} songs, {missing} missing, {pending} pending, downloads {downloads}, mix {mix}, shares {shares}");
        }
    }

    #[test]
    fn the_source_says_which_playlists_change_else_their_owner() {
        let list = |id: &str, owner: Option<&str>| Playlist { id: id.into(), owner: owner.map(str::to_string), ..Playlist::default() };
        let said = |read_only: bool, owner: &str| Playlist { read_only: Some(read_only), ..list("1", Some(owner)) };
        let cases = [
            (list("1", Some("ana")), "ana", true, true),
            (list("1", Some("Ana")), "ana", true, true),
            (list("1", None), "ana", true, true),
            (list("1", Some("ben")), "ana", true, false),
            (list("ext-deezer-playlist-9", None), "ana", true, false),
            (list("pl-deezer-9", Some("ana")), "ana", true, false),
            // gonic's own playlists: `pl-` then base64.
            (list("pl-Mi8xNzk2NjUxNjMzNjc2LTE3OTY2NTE2MzM2NzYubTN1", Some("ana")), "ana", true, true),
            (list("1", Some("ana")), "ana", false, false),
            // Signed in with a key: no user name, the server's word only.
            (said(false, "ana"), "", true, true),
            (said(true, "ana"), "ana", true, false),
            (said(false, "ana"), "", false, false),
        ];
        for (p, user, account, want) in cases {
            assert_eq!(playlist_editable(&p, user, account), want, "{p:?} as {user}, account {account}");
        }
    }

    #[test]
    fn a_playlist_choice_adds_only_the_songs_it_lacks() {
        let list = |id: &str| Playlist { id: id.into(), ..Playlist::default() };
        let songs = |v: &[&str]| v.iter().map(|s| Song::only_id(s.to_string())).collect::<Vec<_>>();
        let mut asked = songs(&["a", "b", "a", "c"]);
        asked[0].title = "First".into();
        let got = playlist_choices(
            vec![(list("has-none"), Some(songs(&["x"]))), (list("has-some"), Some(songs(&["c", "a", "a"]))), (list("has-all"), Some(songs(&["c", "b", "a"]))), (list("unread"), None)],
            &asked,
        );
        assert_eq!(got[0].added(asked.clone()), [asked[0].clone(), asked[1].clone(), asked[3].clone()]);
        let seen: Vec<_> = got.into_iter().map(|c| (c.playlist.id, c.adds, c.holds)).collect();
        assert_eq!(seen, [("has-none".into(), vec![0, 1, 3], 0), ("has-some".into(), vec![1], 2), ("has-all".into(), vec![], 3), ("unread".into(), vec![0, 1, 3], 0)]);
    }

    /// A source's playlist takes only its own source's songs, telling one song from another source's of
    /// the same id; nori's own takes songs of any source.
    #[test]
    fn a_sources_playlist_takes_only_its_songs() {
        let song = |id: &str, source: Option<&str>| Song { id: id.into(), source: source.map(String::from), ..Song::default() };
        let theirs = Playlist { id: "p".into(), source: Some("yt".into()), ..Playlist::default() };
        let mixed = Playlist { id: "m".into(), mixed: true, ..Playlist::default() };
        let asked = [song("1", None), song("1", Some("yt")), song("1", Some("yt"))];
        let got = playlist_choices(vec![(theirs.clone(), Some(vec![song("1", Some("yt"))])), (mixed, Some(vec![song("1", None)]))], &asked);
        let seen: Vec<_> = got.into_iter().map(|c| (c.adds, c.holds, c.refused)).collect();
        let refused = Some(PlaylistRefusal::OtherSource { source: Some("yt".into()) });
        assert_eq!(seen, [(vec![0], 1, refused), (vec![1], 1, None)], "the same id of two sources is two songs");
        let shared = song(&nori_model::shared_song("https://music.example/share/x", "s9"), None);
        let choice = playlist_choices(vec![(theirs.clone(), None)], &[shared, asked[1].clone()]).remove(0);
        assert_eq!((choice.adds, choice.holds, choice.refused), (vec![1], 0, None), "a public link's song goes into none");
        assert_eq!(playlist_refusal(&theirs, &asked[1..]), None);
        assert_eq!(playlist_refusal(&Playlist::default(), &asked[1..]), Some(PlaylistRefusal::OtherSource { source: None }), "the profile's own takes only its own");
    }

    #[test]
    fn stopping_one_download_does_not_ask() {
        assert_eq!([0, 1, 2, 40].map(stop_all_asks), [false, false, true, true]);
    }

    fn actions(m: &[SongMenuItem]) -> Vec<(SongAction, bool)> {
        m.iter().map(|i| (i.action.clone(), i.more)).collect()
    }

    #[test]
    fn downloads_without_an_account() {
        for (state, action) in [(SongDownload::None, SongAction::Download), (SongDownload::Pending, SongAction::StopDownload), (SongDownload::Done, SongAction::RemoveDownload)] {
            let menu = actions(&song_menu(Song::default(), false, false, state, false, false, false, false, false, false, true, true, false, None));
            assert!(menu.contains(&(action, false)));
            assert!(!menu.contains(&(SongAction::AddToPlaylist, false)));
        }
    }

    #[test]
    fn radio_without_an_account() {
        let menu = actions(&song_menu(Song::default(), false, false, SongDownload::None, false, false, false, false, false, false, false, true, false, None));
        assert!(menu.contains(&(SongAction::Radio, false)));
        assert!(!menu.contains(&(SongAction::Share, true)));
    }

    /// Share follows whether the profile's songs have links, account or not; a provider's song has none.
    #[test]
    fn share_where_songs_have_links() {
        let shares = |account: bool, shares: bool, id: &str| {
            let song = Song { id: id.into(), ..Default::default() };
            actions(&song_menu(song, false, false, SongDownload::None, false, false, false, account, shares, false, false, false, false, None)).contains(&(SongAction::Share, true))
        };
        assert!(shares(false, true, "s1"), "a provider naming its songs' address");
        assert!(!shares(true, false, "s1"));
        assert!(!shares(true, true, "ext-deezer-song-1"));
    }

    #[test]
    fn web_menu_fields_stay_on_the_action() {
        let artist = SongAction::GoToArtist { id: "a1".into(), name: "Ann".into(), named: true };
        let row = |action| serde_json::json!(SongMenuItem { place: place_of(&action), action, more: false, enabled: true });
        assert_eq!(row(artist), serde_json::json!({"action":"GoToArtist","id":"a1","name":"Ann","named":true,"place":"Names","more":false,"enabled":true}));
        assert_eq!(row(SongAction::Favourite { on: false })["on"], false);
        assert_eq!(row(SongAction::PlayNext)["action"], "PlayNext");
    }

    #[test]
    fn song_menus() {
        let s = Song { id: "1".into(), album_id: Some("al".into()), artist_id: Some("ar".into()), artist: "Björk".into(), ..Default::default() };
        let m = song_menu(s.clone(), false, false, SongDownload::None, false, false, true, true, true, true, true, true, false, None);
        assert_eq!(
            actions(&song_menu(s.clone(), false, false, SongDownload::None, true, false, false, false, false, false, false, false, true, None)),
            [(PlayNext, false), (AddToQueue, false), (GoToAlbum { id: "al".into() }, false), (GoToArtist { id: "ar".into(), name: "Björk".into(), named: false }, false), (Details, false)],
            "a jam guest asks for songs and opens what it may read"
        );
        use SongAction::*;
        assert_eq!(
            actions(&song_menu(s.clone(), false, false, SongDownload::None, true, true, false, false, false, false, false, false, false, None)),
            [(PlayNext, false), (AddToQueue, false), (GoToAlbum { id: "al".into() }, false), (GoToArtist { id: "ar".into(), name: "Björk".into(), named: false }, false), (Lyrics, true), (SleepTimer, true), (Details, true)],
            "without an account only the queue, the pages and what plays here"
        );
        let without = song_menu(s.clone(), false, false, SongDownload::None, true, false, true, true, true, true, true, true, false, None);
        assert_eq!(without.iter().find(|i| i.action == Lyrics).map(|i| i.enabled), Some(false), "no lyrics: the line is there, greyed");
        assert!(m.iter().all(|i| i.enabled), "everything else is offered");
        assert!(!actions(&song_menu(s.clone(), false, false, SongDownload::None, false, true, true, true, true, true, true, true, false, None)).iter().any(|(a, _)| *a == Lyrics), "only the player's menu has it");
        assert_eq!(
            actions(&song_menu(s, true, false, SongDownload::None, false, false, true, false, false, false, false, false, false, None))[..3],
            [(Favourite { on: false }, false), (PlayNext, false), (AddToQueue, false)],
            "seals without an account: still no playlists or downloads"
        );
        assert_eq!(
            actions(&m),
            [
                (Favourite { on: true }, false), (PlayNext, false), (AddToQueue, false), (AddToPlaylist, false),
                (GoToAlbum { id: "al".into() }, false), (GoToArtist { id: "ar".into(), name: "Björk".into(), named: false }, false), (Download, false),
                (Share, true), (Radio, false), (ExcludeFromMixes { on: true }, true), (Details, true),
            ]
        );

        // Provider song menu.
        let s = Song {
            id: "ext-deezer-song-9".into(),
            is_external: true,
            artists: vec![ArtistRef { id: "a".into(), name: "A".into() }, ArtistRef { id: String::new(), name: "Nobody".into() }, ArtistRef { id: "b".into(), name: "B".into() }],
            ..Default::default()
        };
        let m = song_menu(s, true, false, SongDownload::Pending, true, false, true, true, true, true, true, true, false, None);
        assert_eq!(
            actions(&m),
            [
                (Favourite { on: false }, false), (PlayNext, false), (AddToQueue, false), (AddToPlaylist, false),
                (GoToArtist { id: "a".into(), name: "A".into(), named: true }, false), (GoToArtist { id: "b".into(), name: "B".into(), named: true }, false),
                (AddToLibrary, false), (StopDownload, false),
                (Radio, false), (Lyrics, true), (SleepTimer, true), (Details, true),
            ]
        );
        let done = song_menu(Song::default(), false, false, SongDownload::Done, false, false, true, true, true, true, true, true, false, None);
        assert!(done.iter().any(|i| i.action == SongAction::RemoveDownload));
    }

    #[test]
    fn a_station_is_only_queued() {
        let station = nori_model::RadioStation { id: "1".into(), name: "FM 4".into(), stream_url: "http://fm4".into(), ..Default::default() }.song();
        let of = |player| actions(&song_menu(station.clone(), false, false, SongDownload::None, player, true, true, true, true, true, true, true, false, None));
        assert_eq!(of(false), [(SongAction::PlayNext, false), (SongAction::AddToQueue, false)]);
        assert_eq!(of(true).last(), Some(&(SongAction::SleepTimer, true)));
    }

    #[test]
    fn every_action_has_its_place() {
        use SongMenuPlace::*;
        let s = Song { id: "1".into(), album_id: Some("al".into()), artist_id: Some("ar".into()), artist: "A".into(), ..Default::default() };
        let of = |want: SongMenuPlace| -> Vec<SongAction> {
            song_menu(s.clone(), false, false, SongDownload::None, true, true, true, true, true, true, true, true, false, None).into_iter().filter(|i| i.place == want).map(|i| i.action).collect()
        };
        use SongAction::*;
        assert_eq!(of(Title), [Favourite { on: true }, Details]);
        assert_eq!(of(Names), [GoToAlbum { id: "al".into() }, GoToArtist { id: "ar".into(), name: "A".into(), named: false }]);
        assert_eq!(of(Glyphs), [Download, Share]);
        assert_eq!(of(Line), [PlayNext, AddToQueue, AddToPlaylist, Radio, ExcludeFromMixes { on: true }, Lyrics, SleepTimer]);
    }

    #[test]
    fn a_radio_needs_either_the_provider_or_the_index() {
        let has = |radio: bool, account: bool, id: &str| {
            song_menu(Song { id: id.into(), ..Default::default() }, false, false, SongDownload::None, false, false, false, account, account, account, false, radio, false, None).iter().any(|i| i.action == SongAction::Radio)
        };
        assert_eq!([has(true, false, "1"), has(false, true, "1"), has(false, true, "ext-deezer-song-9"), has(false, false, "1")], [true, true, false, false]);
    }

    #[test]
    fn excluding_is_a_toggle() {
        let s = Song { id: "1".into(), ..Default::default() };
        for (excluded, on) in [(false, true), (true, false)] {
            let menu = song_menu(s.clone(), false, excluded, SongDownload::None, false, false, false, true, true, true, false, false, false, None);
            assert!(menu.iter().any(|i| i.action == SongAction::ExcludeFromMixes { on }), "{excluded}");
        }
    }

    #[test]
    fn artist_pieces_keep_the_line_where_they_can() {
        let r = |id: &str, name: &str| ArtistRef { id: id.into(), name: name.into() };
        let p = |text: &str, id: Option<&str>| ArtistPiece { text: text.into(), id: id.map(Into::into) };
        let one = Song { artist: "A".into(), artist_id: Some("a".into()), ..Default::default() };
        let credited = Song { artist: "A".into(), artists: vec![r("a", "A")], ..Default::default() };
        let partial = Song { artist: "A & B".into(), artists: vec![r("", "A"), r("b", "B")], ..Default::default() };
        let split = Song { artist: "A & B".into(), artists: vec![r("a", "A"), r("b", "B")], ..Default::default() };
        let apart = Song { artist: "Someone else".into(), artists: vec![r("a", "A"), r("b", "B")], ..Default::default() };
        for (song, want) in [
            (one, vec![p("A", Some("a"))]),
            (credited, vec![p("A", Some("a"))]),
            (partial, vec![p("A & B", None)]),
            (split, vec![p("A", Some("a")), p(" & ", None), p("B", Some("b"))]),
            (apart, vec![p("A", Some("a")), p("B", Some("b"))]),
        ] {
            assert_eq!(artist_pieces(song), want);
        }
    }

    #[test]
    fn a_menu_does_not_offer_the_page_it_is_on() {
        let r = |id: &str, name: &str| ArtistRef { id: id.into(), name: name.into() };
        let s = Song { id: "1".into(), album_id: Some("al".into()), artist_id: Some("ar".into()), artist: "A".into(), ..Default::default() };
        let credited = Song { artist_id: None, artists: vec![r("ar", "A")], ..s.clone() };
        let unknown = Song { artist_id: Some(String::new()), artists: vec![r("", "A")], ..s.clone() };
        let pair = Song { artists: vec![r("ar", "A"), r("b", "B")], ..s.clone() };
        let goes = |song: &Song, page: Option<PageOrigin>| -> Vec<String> {
            song_menu(song.clone(), false, false, SongDownload::None, false, false, false, false, false, false, false, false, false, page)
                .into_iter()
                .filter_map(|i| match i.action {
                    SongAction::GoToAlbum { id } => Some(format!("album {id}")),
                    SongAction::GoToArtist { id, .. } => Some(format!("artist {id}")),
                    _ => None,
                })
                .collect()
        };
        let cases = [
            (&s, None, vec!["album al", "artist ar"]),
            (&s, Some(PageOrigin::new(OriginKind::Album, "al")), vec!["artist ar"]),
            (&s, Some(PageOrigin::new(OriginKind::Album, "other")), vec!["album al", "artist ar"]),
            (&s, Some(PageOrigin::new(OriginKind::Artist, "ar")), vec!["album al"]),
            (&s, Some(PageOrigin::new(OriginKind::ArtistTop, "ar")), vec!["album al"]),
            (&s, Some(PageOrigin::new(OriginKind::Playlist, "al")), vec!["album al", "artist ar"]),
            (&credited, None, vec!["album al", "artist ar"]),
            (&credited, Some(PageOrigin::new(OriginKind::Artist, "ar")), vec!["album al"]),
            (&unknown, None, vec!["album al"]),
            (&pair, Some(PageOrigin::new(OriginKind::Artist, "ar")), vec!["album al", "artist b"]),
        ];
        for (song, page, want) in cases {
            assert_eq!(goes(song, page.clone()), want, "{page:?}");
        }
    }

    #[test]
    fn artist_lines_link_each_artist_they_name() {
        let r = |id: &str, name: &str| ArtistRef { id: id.into(), name: name.into() };
        let piece = |text: &str, id: Option<&str>| ArtistPiece { text: text.into(), id: id.map(str::to_string) };
        let two = vec![r("a", "Alpha Waves"), r("b", "Beta Band")];
        let split = |joiner: &str| ArtistLine::Split(vec![piece("Alpha Waves", Some("a")), piece(joiner, None), piece("Beta Band", Some("b"))]);
        let cases = [
            ("Alpha Waves feat. Beta Band", two.clone(), split(" feat. ")),
            ("Alpha Waves • Beta Band", two.clone(), split(" • ")),
            ("Alpha Waves, Beta Band", two.clone(), split(", ")),
            ("Alpha Waves X Beta Band", two.clone(), split(" X ")),
            ("Alpha Waves Beta Band", two.clone(), ArtistLine::Several(two.clone())),
            ("Beta Band & Alpha Waves", two.clone(), ArtistLine::Several(two.clone())),
            ("The Alpha Waves & Beta Band Show", two.clone(), ArtistLine::Several(two.clone())),
            ("Alpha Waves and friends with Beta Band", two.clone(), ArtistLine::Several(two.clone())),
            ("Alpha Waves", vec![r("a", "Alpha Waves")], ArtistLine::One),
            ("Alpha Waves feat. Nobody", vec![r("a", "Alpha Waves"), r("", "Nobody")], ArtistLine::One),
        ];
        for (line, artists, want) in cases {
            let song = Song { artist: line.into(), artists, ..Default::default() };
            assert_eq!(artist_line(&song), want, "{line}");
        }
    }

    #[test]
    fn sleep_offers_off_only_while_running() {
        let off = SleepChoice { minutes: 0, end_of_track: false, songs: 0 };
        let (running, idle) = (sleep_choices(true, false), sleep_choices(false, false));
        assert_eq!(running[0], off);
        assert_eq!(running[1..], idle);
        assert!(!idle.contains(&off));
        assert_eq!(sleep_choices(false, true), idle[..4], "another device's songs are not counted here");
    }

    #[test]
    fn marks() {
        assert_eq!(row_swipe(SwipeAction::None, false, true, true), None);
        assert_eq!(row_swipe(SwipeAction::Favourite, true, true, true), Some(RowSwipeAct::Favourite { on: false }));
        assert_eq!(row_swipe(SwipeAction::Favourite, false, true, true), Some(RowSwipeAct::Favourite { on: true }));
        // A jam guest's swipes ask for songs; hearts and downloads are the account's.
        let guest: Vec<_> = [SwipeAction::Queue, SwipeAction::PlayNext, SwipeAction::Favourite, SwipeAction::Download].map(|s| row_swipe(s, false, false, false)).into();
        assert_eq!(guest, [Some(RowSwipeAct::Queue), Some(RowSwipeAct::PlayNext), None, None]);
        // Hearts without an account: no downloads.
        assert_eq!(row_swipe(SwipeAction::Favourite, false, true, false), Some(RowSwipeAct::Favourite { on: true }));
        assert_eq!(row_swipe(SwipeAction::Download, false, true, false), None);

        // A rows download mark.
        use DownloadPhase as P;
        assert_eq!(download_glyph(Some(P::Done), false, false, false), DownloadGlyph::Done);
        assert_eq!(download_glyph(Some(P::Failed), true, false, false), DownloadGlyph::Failed, "this session's phase wins");
        assert_eq!((download_glyph(Some(P::Queued), false, false, false), download_glyph(Some(P::Downloading), false, false, false)), (DownloadGlyph::Ring, DownloadGlyph::Ring));
        // Saved and still processing, whichever step: downloaded already.
        for p in [P::FindingLyrics, P::Analysing, P::DetectingBeats] {
            assert_eq!(download_glyph(Some(p), false, false, false), DownloadGlyph::Done, "{p:?}");
        }
        assert_eq!(download_glyph(None, true, true, false), DownloadGlyph::Done);
        assert_eq!(download_glyph(None, false, true, false), DownloadGlyph::Ring);
        assert_eq!(download_glyph(None, false, false, false), DownloadGlyph::None);
        // A page whose head says every song is here: its downloaded rows go unmarked, the rest keep theirs.
        assert_eq!((download_glyph(None, true, false, true), download_glyph(Some(P::Done), true, false, true)), (DownloadGlyph::None, DownloadGlyph::None));
        assert_eq!((download_glyph(Some(P::Downloading), false, false, true), download_glyph(Some(P::Failed), false, false, true)), (DownloadGlyph::Ring, DownloadGlyph::Failed));
        use SongDownload as D;
        assert_eq!(download_glyphs(&[D::Done, D::Done], true), [DownloadGlyph::None, DownloadGlyph::None]);
        assert_eq!(download_glyphs(&[D::Done, D::Done], false), [DownloadGlyph::Done, DownloadGlyph::Done], "a list that is no page keeps them");
        assert_eq!(download_glyphs(&[D::Done, D::Pending, D::None], true), [DownloadGlyph::Done, DownloadGlyph::Ring, DownloadGlyph::None]);
    }

    #[test]
    fn a_playlist_row_offers_its_moves_and_removal() {
        use PlaylistEdit::*;
        assert_eq!(playlist_edits(0, 3, true, true), [MoveDown, Remove]);
        assert_eq!(playlist_edits(1, 3, true, true), [MoveUp, MoveDown, Remove]);
        assert_eq!(playlist_edits(2, 3, true, true), [MoveUp, Remove]);
        assert_eq!(playlist_edits(0, 1, true, true), [Remove]);
        assert!(playlist_edits(1, 3, false, true).is_empty() && playlist_edits(3, 3, true, true).is_empty());
        assert_eq!(playlist_edits(1, 3, true, false), [Remove], "a sorted playlist only removes");
    }

    #[test]
    fn a_playlist_edit_asks_for_its_write() {
        use nori_net::requests::Write;
        let ids = || vec!["a".to_string(), "b".into(), "a".into()];
        let order = |w: Option<Write>| match w {
            Some(Write::ReplacePlaylist { song_ids, .. }) => song_ids,
            other => panic!("{other:?}"),
        };
        assert_eq!(order(playlist_edit_write("p".into(), ids(), 2, PlaylistEdit::MoveUp)), ["a", "a", "b"]);
        assert_eq!(order(playlist_edit_write("p".into(), ids(), 0, PlaylistEdit::MoveDown)), ["b", "a", "a"]);
        assert!(matches!(playlist_edit_write("p".into(), ids(), 2, PlaylistEdit::Remove), Some(Write::RemoveFromPlaylist { index: 2, .. })), "the row, not the first of its song");
        assert!(playlist_edit_write("p".into(), ids(), 0, PlaylistEdit::MoveUp).is_none());
        assert!(playlist_edit_write("p".into(), ids(), 2, PlaylistEdit::MoveDown).is_none());
        assert!(playlist_edit_write("p".into(), ids(), u32::MAX, PlaylistEdit::MoveDown).is_none());
        assert!(playlist_edit_write("p".into(), ids(), 3, PlaylistEdit::Remove).is_none());
        assert_eq!(order(playlist_move_write("p".into(), vec!["a".into(), "b".into(), "c".into()], 0, 2)), ["b", "c", "a"], "a drag over two rows");
        assert!(playlist_move_write("p".into(), ids(), 1, 3).is_none());
    }
}
