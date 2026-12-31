//! Remote control and jam messages travel through a group room ([`GroupSaid`]), a jam room
//! ([`JamSaid`]) or a device's LAN door. Polling a door returns the members of the caller's
//! rooms, their last published states and events addressed to the caller. A send publishes
//! the sender's state or posts an event.

use alloc::{boxed::Box, string::String, vec::Vec};
use nori_model::{PageOrigin, PreviousQueue, QueueMarks, QueueModes, Song};
use serde::{Deserialize, Serialize};

/// How long the door holds a poll with nothing new. Under the 60 s read timeout of common
/// reverse proxies.
pub const HOLD_MS: u32 = 50_000;

/// What a device is, for its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    #[default]
    Phone,
    Desktop,
    Terminal,
    /// A jam guest without an account.
    Guest,
    /// A TV. Older versions read it as a phone.
    Tv,
    /// A web browser's page. Older versions read it as a phone.
    Browser,
}

/// One member of a room as the relay lists it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Member {
    pub id: String,
    pub name: String,
    #[serde(deserialize_with = "lenient")]
    pub kind: DeviceKind,
    /// The state it last published; None for a controller or a jam guest.
    #[serde(deserialize_with = "lenient")]
    pub state: Option<DeviceState>,
}

/// A value another version of nori wrote differently reads as its default rather than failing the
/// whole answer.
pub fn lenient<'de, D: serde::Deserializer<'de>, T: Deserialize<'de> + Default>(d: D) -> Result<T, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(T::deserialize(v).unwrap_or_default())
}

/// A room: the caller's account (its devices) or a jam.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Room {
    pub room: String,
    /// Whether this is a jam rather than the account's own room.
    pub jam: bool,
    pub members: Vec<Member>,
}

/// An event addressed to the caller (or to everyone in its room). `from` is stamped by the relay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub seq: u64,
    pub room: String,
    pub from: String,
    pub body: Body,
}

/// A poll's answer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Answer {
    /// The newest sequence; the next poll asks for what comes after it.
    pub seq: u64,
    /// When the door received and answered this poll, on its own clock. A held poll can take seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timing_us: Option<(i64, i64)>,
    /// The caller's member id, as events from it are stamped.
    pub you: String,
    pub rooms: Vec<Room>,
    #[serde(deserialize_with = "readable")]
    pub events: Vec<Event>,
    /// The relay lets a jam's members stream the songs of its host's queue: they may listen along.
    pub along: bool,
    /// The relay tells its time ([`crate::clock`], `nori/time`): a jam's members can share its clock.
    pub time: bool,
}

/// The events this version reads; one from a newer client (an op it does not know) is passed over
/// rather than failing the whole answer.
fn readable<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Event>, D::Error> {
    let all = Vec::<serde_json::Value>::deserialize(d)?;
    Ok(all.into_iter().filter_map(|e| Event::deserialize(e).ok()).collect())
}

/// What a send carries: the sender's state, an event, or both.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Outgoing {
    /// None: the account's room.
    pub room: Option<String>,
    /// None: everyone in the room.
    pub to: Option<String>,
    pub state: Option<DeviceState>,
    pub body: Option<Body>,
}

/// What a device's remote says in its group's room on the sync server (crates/sync seals and carries
/// it), to the group's devices with the same profile open. Nothing goes on a timer: a state when it
/// changes, a command, its answer. `instance` is the remote's [`DeviceState::instance`]: a remote made
/// again for the device may be heard before the last word of the one before, which is then old.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum GroupSaid {
    /// Who the device is, with its state while it serves (none: it only controls); `ask`: the others
    /// that serve say theirs back.
    Here {
        member: Box<Member>,
        ask: bool,
        instance: Option<u64>,
        /// Local catalogs served here. None is the standalone local profile.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        catalogs: Vec<Option<String>>,
    },
    /// A directed read on a paired profile. Audio has no representation here.
    CatalogRead {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member: Option<String>,
        read: HostRead,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        select: Option<CatalogSelection>,
    },
    /// A directed change on a paired profile. A stale row gets [`HostPage::PlaylistChanged`],
    /// a successful edit gets [`HostPage::Written`] and other refusals get None.
    CatalogWrite {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member: Option<String>,
        write: HostWrite,
    },
    CatalogPage { id: u64, page: Option<Box<HostPage>> },
    /// Device `id`, with another profile open, holds these libraries of this one (as in `Here`), and takes
    /// reads of them at `doors` on its network. None of either: it no longer does.
    Library { id: String, instance: Option<u64>, catalogs: Vec<Option<String>>, doors: Vec<String> },
    /// Its remote stopped.
    Gone { id: String, instance: Option<u64> },
    /// An event from device `from` for device `to`. `at`: when a command was said, Unix ms by its
    /// sayer's clock.
    Event {
        from: String,
        to: String,
        body: Body,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
}

impl GroupSaid {
    /// Prepare the value that sync packs and seals. Omit only fields equal to
    /// the defaults the library models supply on read. For example, an explicit
    /// zero album count must survive because its default is unknown.
    pub fn message(&self) -> Result<serde_json::Value, serde_json::Error> {
        use serde_json::Value;
        fn records<T: Serialize + Default>(value: &mut Value) -> Result<(), serde_json::Error> {
            if value.as_array().is_some_and(Vec::is_empty) { return Ok(()) }
            let defaults = serde_json::to_value(T::default())?;
            let rows = match value {
                Value::Array(rows) => rows.as_mut_slice(),
                other => core::slice::from_mut(other),
            };
            for row in rows {
                if let Value::Object(fields) = row {
                    fields.retain(|name, field| defaults.get(name) != Some(field));
                }
            }
            Ok(())
        }

        let mut message = serde_json::to_value(self)?;
        if let Self::CatalogPage { page: Some(_), .. } = self {
            let page = message.get_mut("page").and_then(Value::as_object_mut).and_then(|v| v.values_mut().next());
            if let Some(Value::Object(fields)) = page {
                for (name, value) in fields {
                    match name.as_str() {
                        "songs" | "top_songs" | "song" => records::<Song>(value)?,
                        "albums" | "album" => records::<nori_model::Album>(value)?,
                        "artists" | "artist" => records::<nori_model::Artist>(value)?,
                        "playlists" | "playlist" => records::<nori_model::Playlist>(value)?,
                        "genres" => records::<nori_model::Genre>(value)?,
                        _ => {}
                    }
                }
            }
        }
        Ok(message)
    }
}

/// An event's content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum Body {
    /// `id` is the sender's own sequence, echoed by the ack.
    Command {
        id: u64,
        op: Box<Op>,
        /// The jam a paired controller acted on. Absent for older peers and non-jam commands.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        jam: Option<String>,
    },
    /// None: done.
    Ack { id: u64, refusal: Option<Refusal> },
    /// The answer to [`Op::Page`]: the queue at revision `rev`, in play order from turn `from`.
    /// `waits` (known here alone): the asker takes an empty one for a wait ([`Op::Page`]).
    Page {
        id: u64,
        rev: u64,
        from: u32,
        entries: Vec<Entry>,
        /// The digest of the whole queue at `rev` ([`crate::digest`]), with `edit` or if that is the
        /// revision asked about.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        digest: Option<u64>,
        /// What changed since the revision asked about; the rows it leaves out are as they were.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edit: Option<Edited>,
        #[serde(skip)]
        waits: bool,
    },
    /// The answer to [`Op::Clock`]: the device received it at `t2` and answered at `t3`, on its clock
    /// ([`crate::clock`]). A door answers its time endpoint with it too.
    Clock { t1: i64, t2: i64, t3: i64 },
}

/// What an edit changed in a queue, in place of its pages: the list indexes of the songs that went, in the
/// queue before, and the rows that came, in play order. A song moved goes and comes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Edited {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gone: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub came: Vec<Entry>,
}

/// A favorite changed by another device of the account.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct LibraryMark {
    pub kind: nori_model::Starrable,
    pub id: String,
    pub on: bool,
    /// The source of a profile of several it is kept in; None for the profile's own, and from an older
    /// device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// What a controller asks of a device. Index-based edits carry the queue revision they were made
/// against (`DeviceState::rev`); a device whose queue changed since refuses them as [`Refusal::Stale`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[serde(tag = "op", rename_all = "camelCase")]
#[allow(clippy::large_enum_variant, reason = "uniffi cannot pass a boxed field; ops are few and short-lived")]
pub enum Op {
    LibraryMarks { marks: Vec<LibraryMark> },
    Play,
    Pause,
    Seek { ms: i64 },
    Next,
    Previous,
    /// Plays list index `index`.
    Jump { index: u32, rev: u64 },
    Remove { index: u32, rev: u64 },
    Move { from: u32, to: u32, rev: u64 },
    /// Removes every song after the current one in play order.
    Clear,
    /// Undoes the last [`Op::Clear`]: the songs it took out go back where they were in the device's
    /// queue, if it still offers their undo.
    RestoreCleared,
    /// Takes back the queue the device played before this one, while it still offers that
    /// [`DeviceState::previous`]. Sent only to a device that does, so never to an older one.
    RestoreQueue { id: i64 },
    /// Lets go of that offer, or (`back`) offers it again just after.
    DismissQueue { id: i64, back: bool },
    /// Undoes a [`Op::Remove`]: `song` goes back where it was in the device's queue (its turn under
    /// shuffle too), or at list index `index` if the device no longer has it as taken out.
    Restore { song: Song, index: u32 },
    /// After the current song (`next`) or at the end.
    Add { songs: Vec<Song>, next: bool },
    /// A new queue, from list index `index` at `position_ms`, playing or paused. Under `shuffle` it plays
    /// in `order` (list indexes), or in an order of the device's own when that is None.
    Replace {
        songs: Vec<Song>,
        index: u32,
        position_ms: i64,
        play: bool,
        #[serde(default)]
        order: Option<Vec<u32>>,
        #[serde(default)]
        shuffle: bool,
        /// Media3 numbering, as [`Op::Repeat`].
        #[serde(default)]
        repeat: u8,
        /// The pull request this queue answers; None for a new queue or an older peer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transfer: Option<u64>,
        /// Listening accumulated on the device handing over playback.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        listen: Option<nori_model::Listen>,
        /// A handover in the middle of a mix: the transition out of song `index` (heard at `position_ms`)
        /// as it was planned there, so it plays on here as it was.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mix: Option<Mix>,
        /// The page the queue was started from and how its songs came into it; None from an older peer.
        #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
        marks: Option<QueueMarks>,
        /// The jam the sender hosts goes with its queue: what its next host needs, sealed so that only
        /// that device of the group reads it (nori-sync's `HandoffKey`). None without a jam.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        jam: Option<String>,
    },
    /// The device's media volume, 0 to 100.
    Volume { percent: u8 },
    /// Casts what plays here to `output`, one of those this device publishes.
    CastTo { output: CastOutput },
    Shuffle { on: bool },
    /// Media3 numbering: off 0, one 1, all 2.
    Repeat { mode: u8 },
    /// Sets one of the device's [`QueueModes`]: the setting `autoMix` or `autoFill`, to one of its options.
    QueueMode { name: String, value: String },
    /// Hands the queue and position to device `to`, which plays on; this one pauses.
    Transfer {
        to: String,
        /// The pulling device can be a controller that publishes no state.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sources: Vec<String>,
        /// The pulling device can continue the same listen.
        #[serde(default)]
        listen_handoff: bool,
        /// The pulling device can host the jam that plays there on.
        #[serde(default, skip_serializing_if = "unset")]
        takes_jam: bool,
    },
    /// Favourites song `id` of `source` (or not) where the device shows it. An older device names no
    /// source: the device stars the song of its queue with that id.
    Star {
        id: String,
        on: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
    },
    /// Asks for `count` songs of the queue from turn `from` of its play order; answered with [`Body::Page`].
    /// `waits`: an empty answer has the asker wait (1.4 on); an older one would ask again at once.
    /// `since`: the asker has the queue as it was at that revision and asks what changed; an older device
    /// says nothing to that.
    Page {
        from: u32,
        count: u32,
        #[serde(default, skip_serializing_if = "core::ops::Not::not")]
        waits: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<u64>,
    },
    /// A time exchange sent at `t1` on the sender's clock; answered with [`Body::Clock`].
    Clock { t1: i64 },
    /// A jam member asks for a song.
    Request { song: Song },
    /// The host or an admin accepts or declines request `request`.
    Decide { request: u64, accept: bool },
    /// The host makes `member` an admin or a guest again.
    Promote { member: String, admin: bool },
    /// The lyrics shown for song `song` a step sooner (`dir` > 0) or later (< 0), or back to the check's
    /// timing (0), on the device playing it and so on every device showing them.
    LyricsTiming { song: String, dir: i32 },
    /// The host sends `member` out of the jam.
    Kick { member: String },
    /// The host or an admin lets `member`, who waits under "Ask me first", into the jam, or turns it away.
    Admit { member: String, accept: bool },
    /// Another of the host's own devices changes the jam's settings.
    JamSet { change: JamChange },
    /// Another of the host's own devices ends the jam.
    JamEnd,
}

/// A jam setting changed from another of the host's own devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum JamChange {
    Along { on: bool },
    RemoteSongs { on: bool },
    Nearby { on: bool },
    AskFirst { on: bool },
    AutoAccept { on: bool },
}

impl Op {
    /// Whether it changes what plays, and so is worth nothing late. A favourite, a song asked for or an
    /// answer to a guest still counts.
    pub fn plays(&self) -> bool {
        !matches!(self, Op::LibraryMarks { .. } | Op::Star { .. } | Op::LyricsTiming { .. } | Op::Page { .. } | Op::Clock { .. } | Op::Request { .. } | Op::Decide { .. } | Op::Promote { .. } | Op::Kick { .. } | Op::Admit { .. } | Op::JamSet { .. } | Op::JamEnd)
    }
}

/// Why a device did not do a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[serde(rename_all = "camelCase")]
pub enum Refusal {
    /// The queue changed since the controller read it.
    Stale,
    /// The sender's role does not allow it.
    NotAllowed,
    /// No such request, member or list index.
    Unknown,
    /// The sender already has as many requests waiting as a jam allows.
    TooMany,
    /// The songs are another source's than the device plays from (a Subsonic server's to a YouTube
    /// Music profile): they would not play there.
    OtherSource,
    /// The songs are files on one device, which play only there: one of the two plays local files.
    DeviceFiles,
    /// The jam there cannot go on, or be changed, on a device with an older nori: it needs an update.
    JamNeedsUpdate,
    /// The jam runs on its host's own network, without the sync server: it stays on that device.
    JamStaysHere,
    /// The device hosts another jam.
    HostsAJam,
}

/// A field left at its default, which a state leaves out: its reader (`serde(default)`) fills it back
/// in, and a state goes out on every song change to each device that shows it.
fn unset<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// A song as a controller lists it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default, rename_all = "camelCase")]
pub struct Entry {
    /// This occurrence in the player's queue, stable across edits. Absent on older players.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u64>,
    /// The list index commands name it by.
    #[serde(skip_serializing_if = "unset")]
    pub index: u32,
    /// Its place in the play order.
    #[serde(skip_serializing_if = "unset")]
    pub turn: u32,
    pub id: String,
    #[serde(skip_serializing_if = "unset")]
    pub title: String,
    #[serde(skip_serializing_if = "unset")]
    pub artist: String,
    #[serde(skip_serializing_if = "unset")]
    pub album: String,
    #[serde(skip_serializing_if = "unset")]
    pub album_id: Option<String>,
    #[serde(skip_serializing_if = "unset")]
    pub artist_id: Option<String>,
    /// Its credited artists where there are several, so each opens its own page; empty for one, and from
    /// an older device.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub artists: Vec<nori_model::ArtistRef>,
    #[serde(skip_serializing_if = "unset")]
    pub cover_art: Option<String>,
    /// Seconds.
    #[serde(skip_serializing_if = "unset")]
    pub duration: u32,
    #[serde(skip_serializing_if = "unset")]
    pub starred: bool,
    /// A provider's song, not in the library yet.
    #[serde(skip_serializing_if = "unset")]
    pub external: bool,
    /// The jam member who asked for it.
    #[serde(skip_serializing_if = "unset")]
    pub by: Option<String>,
    /// The source of a profile of several it comes from; None for the profile's own, and from an older
    /// device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl Entry {
    pub fn of(index: u32, turn: u32, song: &Song, by: Option<String>) -> Entry {
        Entry {
            sequence: None,
            index,
            turn,
            id: song.id.clone(),
            title: song.title.clone(),
            artist: song.artist.clone(),
            album: song.album.clone(),
            album_id: song.album_id.clone(),
            artist_id: song.artist_id.clone(),
            artists: if song.artists.len() > 1 { song.artists.clone() } else { Vec::new() },
            cover_art: song.cover_art.clone(),
            duration: song.duration,
            starred: song.starred,
            external: song.is_external,
            by,
            source: song.source.clone(),
        }
    }

    /// The song as a controller's player shows it.
    pub fn song(&self) -> Song {
        Song {
            id: self.id.clone(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            album: self.album.clone(),
            album_id: self.album_id.clone(),
            artist_id: self.artist_id.clone(),
            artists: self.artists.clone(),
            cover_art: self.cover_art.clone(),
            duration: self.duration,
            starred: self.starred,
            is_external: self.external,
            source: self.source.clone(),
            ..Default::default()
        }
        .dressed()
    }
}

/// The final transition out of the current queue entry, in that song's time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct MixRange {
    pub start_ms: i64,
    pub length_ms: i64,
}

/// A group member as named in this device's published queue and on its paired devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ProfileSource {
    pub source: Option<String>,
    pub shared: String,
}

/// Whether this device and `id`, another of the user's, leave each other's playback alone, as this one last
/// chose or heard. Of two choices the one with the higher `n` counts, on both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Apart {
    pub id: String,
    pub n: u64,
    pub on: bool,
}

// A pause is a short ramp plus any output delay. Ignore a corrupt duration rather
// than keeping a paused guest playing for minutes if the final state is lost.
fn pause_tail<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let us = u32::deserialize(d)?;
    Ok(if us <= 5_000_000 { us } else { 0 })
}

/// What a device publishes whenever its playback or queue changes (not as time passes: a reader
/// carries the position on from `at_us`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default, rename_all = "camelCase")]
pub struct DeviceState {
    /// The publishing process; sequences start over when this changes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<u64>,
    /// Bumped by every publish.
    pub seq: u64,
    /// This device accepts accumulated listening time with a handed queue.
    #[serde(skip_serializing_if = "unset")]
    pub listen_handoff: bool,
    /// This device can host on a jam handed to it with its queue, and take its own devices' changes to
    /// the jam it hosts.
    #[serde(skip_serializing_if = "unset")]
    pub takes_jam: bool,
    #[serde(skip_serializing_if = "unset")]
    pub playing: bool,
    /// Waiting for the song's bytes while it should play.
    #[serde(skip_serializing_if = "unset")]
    pub buffering: bool,

    /// A transition is audible at the host.
    #[serde(skip_serializing_if = "unset")]
    pub mixing: bool,
    /// Where the mix into this play of the song ends. Absent on older devices.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mix_in_ms: Option<i64>,
    /// Shown on the seek bar before the mix is audible. Absent on older devices.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mix_out: Option<MixRange>,
    /// How long a paused output can still be heard from `at_us`, in microseconds.
    /// Older players omit this and report a stationary pause.
    #[serde(deserialize_with = "pause_tail", skip_serializing_if = "unset")]
    pub fade_us: u32,
    /// Where the song was at `at_us`, or as this was published.
    #[serde(skip_serializing_if = "unset")]
    pub position_ms: i64,
    /// When the listener heard `position_ms`, on the device's clock ([`crate::clock::now_us`]); None from
    /// an older device, whose reader takes the position as of when the state arrived.
    #[serde(skip_serializing_if = "unset")]
    pub at_us: Option<i64>,
    /// The relay's clock less the device's, µs, as the device learned it: a jam's guest who knows the
    /// relay's clock too reads `at_us` on its own without learning the host's.
    #[serde(skip_serializing_if = "unset")]
    pub server_us: Option<i64>,
    /// The sync server's clock less the device's, µs, as the device learned it: another device of its
    /// group that knows the sync server's clock too reads `at_us` on its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_us: Option<i64>,
    /// Song ms per real ms at `at_us`: the speed times a mix's tempo; None from an older device (1).
    #[serde(skip_serializing_if = "unset")]
    pub rate: Option<f32>,
    /// The current list index.
    #[serde(skip_serializing_if = "unset")]
    pub index: Option<u32>,
    /// The queue's revision; index-based commands name it.
    #[serde(skip_serializing_if = "unset")]
    pub rev: u64,
    /// Songs in the queue.
    #[serde(skip_serializing_if = "unset")]
    pub len: u32,
    /// The songs around the current one, in play order; the rest by [`Op::Page`].
    #[serde(skip_serializing_if = "unset")]
    pub entries: Vec<Entry>,
    /// The device's media volume, 0 to 100, when it can be set.
    #[serde(skip_serializing_if = "unset")]
    pub volume: Option<u8>,
    #[serde(skip_serializing_if = "unset")]
    pub shuffle: bool,
    #[serde(skip_serializing_if = "unset")]
    pub repeat: u8,
    /// How its queue plays on, for the user's own devices; None in a jam or from an older device.
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub modes: Option<QueueModes>,
    /// The queue it played before this one, which [`Op::RestoreQueue`] takes back, for the user's own
    /// devices; None in a jam or from an older device.
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub previous: Option<PreviousQueue>,
    /// The jam this device hosts.
    #[serde(skip_serializing_if = "unset")]
    pub jam: Option<JamState>,
    /// The device this one last handed its playback to, until it plays again or a queue is sent to it: its
    /// controllers follow it there.
    #[serde(skip_serializing_if = "unset")]
    pub handed_to: Option<String>,
    /// The replacement queue installed by this player. Other commands can be acknowledged
    /// before the player takes it, so a cast cannot rely on the latest command alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received_queue: Option<Obeyed>,
    /// The last command this device carried out from each controller: a controller's foresight of it
    /// holds until a state says it was carried out.
    #[serde(skip_serializing_if = "unset")]
    pub obeyed: Vec<Obeyed>,
    /// Where its songs come from: its profile's kind (`ServerKind::id`); None from an older device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Only paired devices receive the mapping. Pages and commands use the shared names directly.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<ProfileSource>,
    /// Native local library readers, reachable directly by paired devices on this network.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub library: Vec<String>,
    /// Group sources served at this LAN door. The group room carries these separately in Here.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub library_sources: Vec<String>,
    /// The speakers and such a plugin here can cast to; picked elsewhere, the music goes through here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<CastOutput>,
    /// The lyrics shown here for the current song, which every device showing its playback shows.
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub lyrics: Option<SongLyrics>,
    /// The page the queue was started from, for the paired devices' own pages; None if unknown, in a jam
    /// or from an older device.
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub page: Option<PageOrigin>,
    /// The devices disconnected from this one, for the user's own devices.
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Vec::is_empty")]
    pub apart: Vec<Apart>,
}

/// A song's lyrics as the device playing it shows them: the words it picked and their timing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct SongLyrics {
    pub song: String,
    /// Where the words came from, by its stored name (nori-settings `LyricsOrigin::name`).
    pub origin: String,
    pub lyrics: nori_model::Lyrics,
    pub timing: nori_model::LyricsTiming,
}

/// What a device a plugin casts to is, for its icon.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[serde(rename_all = "camelCase")]
pub enum OutputLook {
    #[default]
    Speaker,
    Headphones,
    Phone,
    Tv,
}

/// A device a plugin on the publishing device can cast to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct CastOutput {
    pub plugin: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub look: OutputLook,
}

/// Command `id` of controller `from`, carried out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct Obeyed {
    pub from: String,
    pub id: u64,
}

/// A jam member's role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[serde(rename_all = "camelCase")]
pub enum Role {
    /// The playing device; one per jam.
    Host,
    /// Its requests go straight in; it accepts and declines others'.
    Admin,
    /// Only requests songs.
    Guest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct JamMember {
    pub id: String,
    pub name: String,
    pub role: Role,
}

/// A song asked for and not yet accepted or declined. A provider song stays an id here: nothing streams,
/// prefetches or looks it up until it is accepted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub request: u64,
    pub from: String,
    pub from_name: String,
    pub song: Entry,
    /// A provider song: accepting it makes the server download it.
    pub provider: bool,
}

/// A hosted jam as its members see it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default, rename_all = "camelCase")]
pub struct JamState {
    /// Members may request songs from external providers.
    #[serde(skip_serializing_if = "unset")]
    pub remote_songs: bool,
    #[serde(skip_serializing_if = "unset")]
    pub members: Vec<JamMember>,
    #[serde(skip_serializing_if = "unset")]
    pub pending: Vec<Pending>,
    /// What guests play along by, while the host lets them.
    #[serde(deserialize_with = "lenient", skip_serializing_if = "unset")]
    pub along: Option<Along>,
    /// The lyrics service the host chose for the song playing, which its members ask too.
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub lyrics: Option<JamLyrics>,
    /// Who joins waits until the host or an admin lets them in.
    #[serde(skip_serializing_if = "unset")]
    pub ask_first: bool,
    /// Who waits to be let in.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub knocking: Vec<JamMember>,
    /// Where guests get the songs, while the host lets them listen along.
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub music: Option<JamMusic>,
    /// For the host's own devices, which act as the host too. Guests are not told.
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub desk: Option<JamDesk>,
    /// The music is on its way to another of the host's devices: guests play on until that one says where.
    #[serde(skip_serializing_if = "unset")]
    pub moves: bool,
}

/// What a jam's host sees that its guests do not. The invite is not in it: a state crosses the network
/// unsealed at a device's door. The group's devices have it from the sync (`Syncing::nearby_jams`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default, rename_all = "camelCase")]
pub struct JamDesk {
    /// Identifies this jam across hosts without exposing the invite.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "unset")]
    pub nearby: bool,
    #[serde(skip_serializing_if = "unset")]
    pub auto_accept: bool,
    #[serde(skip_serializing_if = "unset")]
    pub remote_songs_offered: bool,
    /// Nothing of the host's profile plays on another device.
    #[serde(skip_serializing_if = "unset")]
    pub requests_only: bool,
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub unreachable: Option<Unreachable>,
    /// The jam cannot move to another device ([`Refusal::JamStaysHere`]).
    #[serde(skip_serializing_if = "unset")]
    pub stays: bool,
    /// Proves to the device that handed the jam over that this one took it (nori-sync's
    /// `HandoffKey::receipt`): a state at a device's door is not authenticated. None for a jam begun here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub taken: Option<String>,
}

/// Where a jam's guests get its songs, each from the first way that works for it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default, rename_all = "camelCase")]
pub struct JamMusic {
    /// A separate guest login is available on request. Its access never travels in state.
    #[serde(default, skip_serializing_if = "unset")]
    pub account: bool,
    /// A guest may ask this host for P2P. Neither side starts ICE until both agree.
    #[serde(skip_serializing_if = "unset")]
    pub ask_peer: bool,
    /// The host's private sync server accepts encrypted ranges.
    #[serde(skip_serializing_if = "unset")]
    pub relay: bool,
    /// Public lock of a host accepting private WebRTC offers from listening guests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    /// Jellyfin accounts are matched separately from Subsonic accounts, even on the same origin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jellyfin: Option<String>,
    /// The host's server, where a guest with an account of its own on it plays the songs itself; None
    /// for a profile without one.
    #[serde(skip_serializing_if = "unset")]
    pub server: Option<String>,
    /// A second configured base for the same server and its public share paths.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alternate: Option<String>,
    /// The songs of the queue's window shared publicly (a Navidrome share), by list index.
    #[serde(skip_serializing_if = "unset")]
    pub shared: Vec<SharedSong>,
    /// A shared song is fetched whole from its start: its server answers a part as the whole file.
    #[serde(skip_serializing_if = "unset")]
    pub whole_from_start: bool,
    /// Why the host could not offer a public share. A listener's own failure is local.
    #[serde(skip_serializing_if = "unset")]
    pub unreachable: Option<Unreachable>,
    /// The host's door on its network: a guest there streams every song through the host's device first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub door: Option<JamDoor>,
    /// The plugin whose songs the host plays, and how its guests get them; None for a server's profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<JamPlugin>,
}

/// The host's door on its network, as a jam's guest there joins it to stream through the host.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(default, rename_all = "camelCase")]
pub struct JamDoor {
    /// Its addresses (`http://ip:port`), one per network of the host's. Each guest joins it with the key
    /// the host tells it alone ([`JamSaid::Door`]).
    pub addresses: Vec<String>,
}

/// The plugin a jam's host plays from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct JamPlugin {
    pub id: String,
    pub streams: GuestStreams,
    /// Its name, in English, for a guest that doesn't have it.
    #[serde(default)]
    pub name: String,
}

/// How a jam's guest gets a plugin provider's songs, as the plugin's manifest declares. A plugin that
/// says nothing, or one this device doesn't have, is [`GuestStreams::SameNetwork`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[serde(rename_all = "camelCase")]
pub enum GuestStreams {
    /// Only through the host's device, on its network.
    SameNetwork,
    /// The address the host resolves works on any device for hours, though the service could stop
    /// that without warning (YouTube Music's names the device that asked).
    HostAddress,
    /// The address works only for the device that asked, or only for minutes (SoundCloud's); the
    /// song's id works anywhere, signed out.
    GuestLookup,
}

/// A queue entry of the jam's share.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct SharedSong {
    pub index: u32,
    pub state: Shared,
}

/// Where a song of the jam's share stands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum Shared {
    /// The server fetches it from a provider.
    Preparing,
    /// Its public address, and its cover's where the server gives one; how it is asked for in parts
    /// (a plugin's song whose address the host resolved).
    Ready {
        url: String,
        cover: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parts: Option<SourceParts>,
    },
    /// Guests skip it.
    Skipped,
}

/// Why a jam's guests cannot get its songs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
#[serde(rename_all = "camelCase")]
pub enum Unreachable {
    /// The host's server address works only on its home network.
    HomeOnly,
    /// The server does not share songs publicly (Navidrome's sharing off), or is not Navidrome.
    SharingOff,
    /// The server did not answer the guest.
    NoAnswer,
    /// The host's plugin streams only on the host's network.
    SameNetworkOnly,
    /// The guest's device doesn't run the host's plugin, which looks the songs up there.
    NoPlugin,
}

/// What a jam's members say in its room on the sync server (crates/sync seals it with the jam's key; the
/// host's words are signed with its key, which the invite pins). A guest says who it is, asks and
/// reads; the host answers and says the jam's state when it changes: sealed with the key it told the
/// guests let in, and to each one waiting only that it waits. Nothing goes on a timer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "camelCase")]
pub enum JamSaid {
    /// A guest is here, as `member`, whose id is the key it signs its words with; it says so each time
    /// the host says it is here. What the host tells it alone is sealed to `lock` (nori-sync's
    /// `GuestLock`).
    Hello { member: Box<Member>, lock: String, #[serde(default)] requests_share: bool },
    /// The listener has no usable account. Only now does the host need to publish music.
    NeedShare,
    NeedAccount,
    NeedAudio { id: u64, seq: u64, start: u64, stale: Option<u64>, #[serde(default)] direct: bool },
    /// A sealed read ticket and, for host uploads, a range key for one listener.
    Audio { to: String, id: u64 },
    NeedPeer { on: bool },
    /// The private tail contains access for this listener or is empty if unavailable.
    Account { to: String },
    /// A guest's command, said at `at` (Unix ms by its clock), or a guest's request of the host's
    /// provider; `id` is the guest's own sequence.
    Command {
        id: u64,
        op: Box<Op>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<i64>,
    },
    Read { id: u64, read: HostRead },
    /// A guest could not get the songs from the host's server.
    Unreachable { why: Unreachable },
    /// A signed offer, with the candidate addresses sealed to the host in the tail.
    PeerOffer { id: u64 },
    /// Sent only under the requesting guest's lock.
    PeerAnswer { to: String, id: u64, sdp: String },
    /// A guest leaves the jam.
    Bye,
    /// A guest heard nothing when it should have: the host acknowledges `id` if it is there.
    There { id: u64 },
    /// A guest let in heard the state sealed with a key it was not told: the host tells it again.
    NoKey,
    /// The host is here, in the session its signature names: to everyone when it enters the room, to
    /// each one that enters after it.
    Here,
    /// The host's playback and the jam, to everyone: the state follows this word as bytes, sealed with
    /// the key of `epoch` (nori-sync's `JamEpoch`) and packed (its `pack_state`).
    Members { epoch: u64 },
    /// What a guest waiting to be let in sees of the jam, to it alone.
    State { state: Box<DeviceState> },
    /// The key the jam's state is sealed with from `epoch` on, to guest `to` alone, once let in.
    Key { to: String, epoch: u64, key: String },
    /// The host's answers, to guest `to`.
    Ack { to: String, id: u64, refusal: Option<Refusal> },
    Page { to: String, id: u64, page: Option<Box<HostPage>> },
    /// A large page's named MessagePack follows in fragments. Offsets are bytes from the start of this reply.
    PagePart { to: String, id: u64, offset: u32, last: bool },
    /// What guest `to` joins the host's LAN door with (`lan::door_key`), said to it alone.
    Door { to: String, key: String },
    /// The host sent `member` out.
    Out { member: String },
    /// The host ended the jam.
    End,
}

impl JamSaid {
    /// Whether only the jam's host says this.
    pub fn hosts(&self) -> bool {
        matches!(self, JamSaid::Audio { .. } | JamSaid::Account { .. } | JamSaid::PeerAnswer { .. } | JamSaid::Here | JamSaid::Members { .. } | JamSaid::State { .. } | JamSaid::Key { .. } | JamSaid::Ack { .. } | JamSaid::Page { .. } | JamSaid::PagePart { .. } | JamSaid::Door { .. } | JamSaid::Out { .. } | JamSaid::End)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct JamLyrics {
    pub song: String,
    /// The service's stored name.
    pub service: String,
}

/// What a jam's guests need beyond the host's place to play what it plays: its speed and pitch, and the
/// transition out of the song playing (a mix's tempo is in it).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct Along {
    pub speed: f32,
    pub pitch: f32,
    /// None: gapless, or not planned yet.
    #[serde(default)]
    pub mix: Option<Mix>,
}

/// The transition out of list index `from` into the song `into`, as the host planned it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
#[serde(rename_all = "camelCase")]
pub struct Mix {
    pub from: u32,
    pub into: String,
    /// A `TransitionPlan` as MessagePack with named fields: it leaves some out. Only the playback core needs the mixer types.
    pub plan: Vec<u8>,
    /// The outgoing side's position at the host state's timestamp, during an active mix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<f32>,
}

/// What a jam's guest reads through its host's provider (a door's `noriRemote.read`, as its body, or
/// [`JamSaid::Read`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostRead {
    Cover { id: String },
    Albums {
        order: String,
        size: u32,
        offset: u32,
        genre: Option<String>,
        /// Home's new releases, by original release date. An older host ignores it and answers in `order`.
        #[serde(default, skip_serializing_if = "core::ops::Not::not")]
        released: bool,
    },
    ByYear { from: i32, to: i32, size: u32, offset: u32 },
    Artists,
    Genres,
    Songs { offset: u32, count: u32 },
    Random { size: u32, genre: Option<String> },
    ByGenre { genre: String, offset: u32, count: u32 },
    Similar { id: String, count: u32, artist: bool },
    About { id: String, similar: bool },
    Top { name: String, id: Option<String> },
    Lyrics { id: String },
    Search { query: String, songs: u32, albums: u32, artists: u32 },
    Album { id: String },
    Artist { id: String },
    Playlist { id: String },
    Song { id: String },
    /// A paired library's favorites. Without a selection the first page includes all albums and artists.
    Favorites { offset: u32, count: u32 },
    /// A paired library's playlists, never a jam guest's.
    Playlists,
}

/// An optional restriction on a paired catalog read. Older owners answer the original read, so
/// the same request works over a direct connection and the relay without a capability exchange.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CatalogSelection {
    /// Up to one page of favorites across all three kinds. The song offset is in the read.
    Favorites {
        albums: u32,
        artists: u32,
        /// On the first page, the version of a complete list still held by the reader.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        known: Option<u64>,
    },
    /// Favorites visible on the All page.
    Overview(OverviewOrder),
    /// Favorite albums for the grid, or just enough to fill a shelf.
    Albums {
        offset: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        count: Option<u32>,
    },
    /// A playlist in order, repeated entries included.
    Playlist { after: Option<CatalogCursor> },
    /// One part of a library index, album or artist. In a playlist picker
    /// `rows` are row numbers in the owner's index, in selection order.
    Entries {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<CatalogCursor>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        rows: Vec<i64>,
        /// Only the first shelf in this order, for the All page.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        order: Option<OverviewOrder>,
    },
}

/// An order the owner can apply without the reader's listening history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverviewOrder {
    pub sort: String,
    pub reversed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
}

/// Continue in the same order. A different revision requires a fresh first page.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CatalogCursor {
    pub offset: u32,
    pub revision: u64,
}

/// Move one row to `to`, or remove it when absent. Check the visible order inside the
/// write transaction so a stale position cannot select another song.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PlaylistRow {
    pub from: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<u32>,
    pub order: u64,
}

impl PlaylistRow {
    /// A stable version of the ordered IDs across architectures and Rust releases.
    pub fn order<'a>(ids: impl Iterator<Item = &'a str>) -> u64 {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        for id in ids {
            h.update((id.len() as u64).to_le_bytes());
            h.update(id.as_bytes());
        }
        u64::from_le_bytes(h.finalize()[..8].try_into().expect("eight bytes"))
    }
}

/// A change a paired device makes in a library another of the group's devices holds (its local files):
/// that device keeps it, as it keeps the files. Ids are those its pages gave.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostWrite {
    Star { kind: nori_model::Starrable, id: String, on: bool },
    Create { name: String, songs: Vec<String> },
    Add { id: String, songs: Vec<String> },
    Remove { id: String, index: i32 },
    Row { id: String, row: PlaylistRow },
    Rename { id: String, name: String },
    Replace { id: String, songs: Vec<String> },
    Delete { id: String },
}

impl HostWrite {
    /// Whether taking it twice changes nothing more: only those are asked again after no answer.
    pub fn repeatable(&self) -> bool {
        !matches!(self, HostWrite::Create { .. } | HostWrite::Add { .. } | HostWrite::Remove { .. } | HostWrite::Row { .. })
    }
}

/// A small replacement in each list, in song, album, artist order. A checked reader
/// accepts this only for the complete version it named and the original row counts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FavoritesEdit {
    pub before: [u32; 3],
    pub at: [u32; 3],
    pub remove: [u32; 3],
}

impl FavoritesEdit {
    /// The range to replace in one list. Never interpret an overflowing or stale range
    /// as permission to remove a different record.
    pub fn replace<T>(&self, kind: usize, list: &mut Vec<T>, with: Vec<T>) -> bool {
        if self.before.get(kind).copied().map(|n| n as usize) != Some(list.len()) { return false }
        let from = self.at[kind] as usize;
        let Some(end) = from.checked_add(self.remove[kind] as usize) else { return false };
        if end > list.len() { return false }
        list.splice(from..end, with);
        true
    }
}

/// The host's answer to a [`HostRead`], as its provider gave it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostPage {
    Cover { data: String },
    Albums { albums: Vec<nori_model::Album> },
    Artists {
        artists: Vec<nori_model::Artist>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<CatalogCursor>,
    },
    Genres {
        genres: Vec<nori_model::Genre>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<CatalogCursor>,
    },
    Songs { songs: Vec<Song> },
    About { info: nori_model::ArtistInfo },
    Lyrics { lyrics: nori_model::Lyrics },
    Found { songs: Vec<Song>, albums: Vec<nori_model::Album>, artists: Vec<nori_model::Artist>, playlists: Vec<nori_model::Playlist> },
    Album {
        album: Box<nori_model::Album>,
        songs: Vec<Song>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<CatalogCursor>,
    },
    Artist {
        artist: nori_model::Artist,
        albums: Vec<nori_model::Album>,
        top_songs: Vec<Song>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<CatalogCursor>,
    },
    Playlist {
        playlist: nori_model::Playlist,
        songs: Vec<Song>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<CatalogCursor>,
    },
    Song { song: Option<Box<Song>> },
    Favorites {
        songs: Vec<Song>, albums: Vec<nori_model::Album>, artists: Vec<nori_model::Artist>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        more: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edit: Option<FavoritesEdit>,
    },
    /// A selected page would exceed the connection's allowance. Ask for the same
    /// page after this delay. Never returned for a write or a legacy request.
    Wait { ms: u32 },
    /// A conditional read matched the complete list the reader already has.
    Unchanged,
    Playlists {
        playlists: Vec<nori_model::Playlist>,
        /// When asked, one bit per selection per playlist, in selection order.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        held: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next: Option<CatalogCursor>,
    },
    /// The page behind an index cursor was replaced. Restart this read once.
    CatalogChanged,
    /// The answer to a [`HostWrite`] the library's device took.
    Written,
    /// The requested row no longer refers to the order the user saw.
    PlaylistChanged,
}

/// Where a song of a LAN jam streams from, as its host's provider resolved it (a door's
/// `noriRemote.source`): the guest fetches it itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSource {
    pub url: String,
    /// How it is asked for in parts; None when one request may ask for the rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<SourceParts>,
}

/// A stream asked for in parts: its length in bytes, and the most one request asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct SourceParts {
    pub len: u64,
    pub most: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Older devices neither say nor know how far a handed queue's order is settled.
    #[test]
    fn a_handoff_reads_across_versions() {
        let read = |marks: &str| {
            let text = format!(r#"{{"op":"replace","songs":[],"index":0,"position_ms":0,"play":true,"marks":{marks}}}"#);
            let Op::Replace { marks, .. } = serde_json::from_str(&text).unwrap() else { panic!() };
            marks.unwrap()
        };
        let old = QueueMarks { queued: vec![2], auto: vec![3], ..Default::default() };
        assert_eq!(serde_json::to_string(&old).unwrap(), r#"{"queued":[2],"auto":[3]}"#, "nothing new to say");
        assert_eq!(read(r#"{"queued":[2],"auto":[3]}"#), old);
        for odd in ["null", "-1", "1.5", r#""4""#, "[4]", "{}", "4294967296"] {
            assert_eq!(read(&format!(r#"{{"queued":[2],"auto":[3],"arranged":{odd}}}"#)), old, "{odd}");
        }
        let new = QueueMarks { arranged: Some(4), ..old.clone() };
        let sent = serde_json::to_string(&new).unwrap();
        assert_eq!(read(&sent), new);

        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Older {
            queued: Vec<u32>,
            auto: Vec<u32>,
        }
        let older: Older = serde_json::from_str(&sent).unwrap();
        assert_eq!((older.queued, older.auto), (old.queued, old.auto));
    }

    #[test]
    fn catalog_messages_omit_only_fields_the_reader_reconstructs() {
        let song = Song {
            id: "local-5".into(), title: "Five".into(), starred: true, starred_at: Some(0),
            cover_art: Some("picture-2-local-5".into()), ..Default::default()
        };
        let empty = nori_model::Artist { name: "None".into(), album_count: Some(0), ..Default::default() };
        let page = HostPage::Favorites {
            songs: vec![song], albums: vec![], artists: vec![empty, nori_model::Artist::default()],
            more: Some(false), version: Some(0), edit: None,
        };
        let old = GroupSaid::CatalogPage { id: 8, page: Some(Box::new(page)) };
        let sent = old.message().unwrap();
        let body = &sent["page"]["favorites"];
        assert_eq!(body["songs"][0].as_object().unwrap().len(), 5);
        assert_eq!(body["artists"][0]["albumCount"], 0);
        assert!(body["artists"][1].get("albumCount").is_none());
        assert_eq!(body["version"], 0);
        assert_eq!(body["more"], false);
        assert_eq!(serde_json::from_value::<GroupSaid>(sent).unwrap(), old);

        let list = nori_model::Playlist {
            id: "local-pl-4".into(), name: "Tour".into(), song_count: Some(0), read_only: Some(false),
            starred: Some(false), ..Default::default()
        };
        let empty = HostPage::Playlist { playlist: list, songs: vec![], next: None };
        let page = GroupSaid::CatalogPage { id: 9, page: Some(Box::new(empty)) };
        let sent = page.message().unwrap();
        let fields = &sent["page"]["playlist"]["playlist"];
        assert_eq!(fields["readonly"], false);
        assert!(fields.get("owner").is_none());
        assert_eq!(serde_json::from_value::<GroupSaid>(sent).unwrap(), page);
    }

    #[test]
    fn selections_are_optional_for_older_paired_devices() {
        let read = r#"{"t":"catalogRead","id":9,"read":"playlists"}"#;
        let mut frame: GroupSaid = serde_json::from_str(read).unwrap();
        assert_eq!(serde_json::to_string(&frame).unwrap(), read);
        let GroupSaid::CatalogRead { select, .. } = &mut frame else { panic!() };
        *select = Some(CatalogSelection::Entries { after: None, rows: vec![2], order: None });
        #[derive(Deserialize)]
        #[serde(tag = "t", rename_all = "camelCase")]
        enum Legacy { CatalogRead { id: u64, read: HostRead } }
        let Legacy::CatalogRead { id, read } = serde_json::from_value(serde_json::to_value(frame).unwrap()).unwrap();
        assert_eq!((id, read), (9, HostRead::Playlists));
        let page: HostPage = serde_json::from_str(r#"{"playlists":{"playlists":[]}}"#).unwrap();
        assert_eq!(page, HostPage::Playlists { playlists: Vec::new(), held: None, next: None });
    }

    #[test]
    fn frames_read_back() {
        let song = Song { id: "ext-deezer-song-9".into(), title: "Wish".into(), is_external: true, ..Default::default() };
        let out = Outgoing {
            room: Some("j1".into()),
            to: Some("phone".into()),
            state: None,
            body: Some(Body::Command { id: 3, jam: None, op: Box::new(Op::Request { song: song.clone() }) }),
        };
        let json = serde_json::to_string(&out).unwrap();
        assert!(json.contains(r#""t":"command""#) && json.contains(r#""op":"request""#), "{json}");
        assert_eq!(serde_json::from_str::<Outgoing>(&json).unwrap(), out);

        // A member published by a newer client still reads.
        let answer: Answer = serde_json::from_str(r#"{"seq":4,"rooms":[{"room":"u","members":[{"id":"a","kind":"tablet","name":"A","state":{"rev":"x"}}]}]}"#).unwrap();
        let a = &answer.rooms[0].members[0];
        assert_eq!((a.id.as_str(), a.kind, a.state.is_none()), ("a", DeviceKind::Phone, true));
        let tv: Member = serde_json::from_str(r#"{"id":"t","kind":"tv"}"#).unwrap();
        assert_eq!(tv.kind, DeviceKind::Tv);
        let answer: Answer = serde_json::from_str(r#"{"seq":5,"events":[{"seq":4,"room":"u","from":"a","body":{"t":"command","id":1,"op":{"op":"dance"}}},{"seq":5,"room":"u","from":"a","body":{"t":"command","id":2,"op":{"op":"pause"}}}]}"#).unwrap();
        assert_eq!(answer.events.iter().map(|e| e.seq).collect::<Vec<_>>(), [5], "an op this version does not know is passed over");

        // An older client's transfer and state read with the newer fields at their defaults.
        let old: Op = serde_json::from_str(r#"{"op":"replace","songs":[{"id":"s1"}],"index":0,"position_ms":5,"play":true}"#).unwrap();
        assert!(matches!(old, Op::Replace { order: None, shuffle: false, repeat: 0, transfer: None, .. }), "{old:?}");
        let st: DeviceState = serde_json::from_str(r#"{"playing":true,"index":1,"entries":[{"index":1,"id":"s2","title":"Two"}],"later":7}"#).unwrap();
        assert_eq!((st.seq, st.len, st.entries[0].turn, st.entries[0].starred), (0, 0, 0, false));
        assert!(st.instance.is_none());
        assert_eq!(st.mix_out, None);
        assert!(!st.listen_handoff, "older devices keep their existing accounting");
        let old: Op = serde_json::from_str(r#"{"op":"transfer","to":"phone"}"#).unwrap();
        assert!(matches!(old, Op::Transfer { listen_handoff: false, .. }));
        let running = DeviceState { instance: Some(7), seq: 8, mix_in_ms: Some(9_000), mix_out: Some(MixRange { start_ms: 73_000, length_ms: 7_000 }), ..st };
        let json = serde_json::to_string(&running).unwrap();
        assert_eq!(serde_json::from_str::<DeviceState>(&json).unwrap(), running);

        // A state carrying its song's lyrics reads back with their timing; one carrying lyrics an older
        // version wrote differently reads without them.
        let words = nori_model::Lyrics { synced: true, lines: vec![nori_model::LyricLine { start_ms: 1200, text: "Hi".into(), ..Default::default() }], ..Default::default() };
        let timing = nori_model::LyricsTiming::Yours { ms: 350, automatic: Some(320) };
        let sung = DeviceState { lyrics: Some(SongLyrics { song: "s2".into(), origin: "lrclib".into(), lyrics: words, timing }), ..running };
        let json = serde_json::to_string(&sung).unwrap();
        assert_eq!(serde_json::from_str::<DeviceState>(&json).unwrap(), sung);
        let odd: DeviceState = serde_json::from_str(r#"{"seq":2,"lyrics":{"song":"s2","timing":"soon"}}"#).unwrap();
        assert_eq!((odd.seq, odd.lyrics), (2, None));

        let said = JamSaid::Command { id: 2, op: Box::new(Op::Admit { member: "ann".into(), accept: true }), at: None };
        assert_eq!(serde_json::from_str::<JamSaid>(&serde_json::to_string(&said).unwrap()).unwrap(), said);
        assert!(!said.hosts() && JamSaid::End.hosts());
        let old = r#"{"t":"needAudio","id":9,"seq":1,"start":0}"#;
        assert!(matches!(serde_json::from_str::<JamSaid>(old).unwrap(), JamSaid::NeedAudio { direct: false, .. }));
        let shared = JamState { music: Some(JamMusic { shared: vec![SharedSong { index: 3, state: Shared::Ready { url: "https://m/share/x".into(), cover: None, parts: Some(SourceParts { len: 9, most: 4 }) } }], door: Some(JamDoor { addresses: vec!["http://10.0.0.2:5".into()] }), plugin: Some(JamPlugin { id: "p".into(), streams: GuestStreams::GuestLookup, name: "P".into() }), ..Default::default() }), ..Default::default() };
        assert_eq!(serde_json::from_str::<JamState>(&serde_json::to_string(&shared).unwrap()).unwrap(), shared);
        let old: JamState = serde_json::from_str(r#"{"members":[],"music":{"shared":"later"}}"#).unwrap();
        assert_eq!(old.music, None, "music a newer host wrote differently reads as none");

        let said = GroupSaid::Event { from: "desk".into(), to: "phone".into(), body: Body::Command { id: 4, jam: None, op: Box::new(Op::Pause) }, at: None };
        let json = serde_json::to_string(&said).unwrap();
        assert!(json.contains(r#""t":"event""#), "{json}");
        assert_eq!(serde_json::from_str::<GroupSaid>(&json).unwrap(), said);

        let page = Body::Page { id: 2, rev: 9, from: 40, entries: vec![Entry::of(3, 40, &song, None)], digest: Some(u64::MAX), edit: Some(Edited { gone: vec![7], came: vec![Entry::of(0, 1, &song, None)] }), waits: false };
        let json = serde_json::to_string(&page).unwrap();
        assert_eq!(serde_json::from_str::<Body>(&json).unwrap(), page);
        assert!(Entry::of(3, 40, &song, None).song().is_external, "the provider flag goes both ways");

        // A song of another source says so both ways; an older device's says nothing, and reads as the
        // profile's own.
        let theirs = Song { id: "s1".into(), source: Some("acct2".into()), ..Default::default() };
        assert_eq!(Entry::of(0, 0, &theirs, None).song().source.as_deref(), Some("acct2"));
        // Several artists each keep their page; one goes in its name and id alone.
        let credit = |id: &str| nori_model::ArtistRef { id: id.into(), name: id.to_uppercase() };
        let duet = Song { id: "s3".into(), artists: vec![credit("a"), credit("b")], ..Default::default() };
        let sent = serde_json::to_string(&Entry::of(0, 0, &duet, None)).unwrap();
        assert_eq!(serde_json::from_str::<Entry>(&sent).unwrap().song().artists, duet.artists, "{sent}");
        let solo = serde_json::to_string(&Entry::of(0, 0, &Song { artists: vec![credit("a")], ..duet }, None)).unwrap();
        assert!(!solo.contains("artists"), "{solo}");
        let star = Op::Star { id: "s1".into(), on: true, source: Some("acct2".into()) };
        assert_eq!(serde_json::from_str::<Op>(&serde_json::to_string(&star).unwrap()).unwrap(), star);
        let old: Op = serde_json::from_str(r#"{"op":"star","id":"s1","on":true}"#).unwrap();
        assert_eq!(old, Op::Star { id: "s1".into(), on: true, source: None });
        let own = serde_json::to_string(&Op::Star { id: "s1".into(), on: true, source: None }).unwrap();
        assert!(!own.contains("source"), "the profile's own song's reads as before: {own}");
        let old: Entry = serde_json::from_str(r#"{"index":1,"id":"s2"}"#).unwrap();
        assert_eq!(old.source, None);
    }
}
