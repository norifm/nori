//! Navidrome's smart playlist rules, typed (its `model/criteria` package):
//!
//! ```json
//! { "all": [ { "is": { "loved": true } },
//!            { "any": [ { "gt": { "rating": 3 } }, { "inTheRange": { "year": [1981, 1990] } } ] } ],
//!   "sort": "-year,title", "limit": 25, "refreshDelay": "1d" }
//! ```
//!
//! A condition is read only when nori knows its operator and field and the value fits them; any other
//! node is [`Node::Kept`] and written back as it came. Field and operator names are read without regard
//! to case; fields are written in lowercase.

use nori_model::{CoreError, Result, SmartBuiltin, SmartProblem};
use serde_json::{json, Map, Number, Value};

/// The editor's flat form of the rules.
pub mod draft;

/// The most days "in the last" counts back.
const MAX_DAYS: u64 = 100_000;

/// What a field holds, which decides its operators and values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Number,
    /// A day, "YYYY-MM-DD".
    Date,
    Flag,
    /// Membership of another playlist.
    Playlist,
}

macro_rules! fields {
    ($($variant:ident $name:literal $kind:ident $missable:literal,)+) => {
        /// What a condition looks at: Navidrome's fixed fields (`model/criteria/fields.go`), the artist roles
        /// and tags of its default mappings, another playlist, or any other tag by name.
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum Field {
            $($variant,)+
            Playlist,
            /// A tag the server's own mappings add, in lowercase. Taken as text.
            Tag(String),
        }

        /// Every field with a name of its own, in the order the editors list them.
        pub const FIELDS: &[Field] = &[$(Field::$variant,)+ Field::Playlist];

        impl Field {
            /// (name in the JSON, type, whether `isMissing` and `isPresent` work on it)
            fn def(&self) -> (&str, Kind, bool) {
                match self {
                    $(Field::$variant => ($name, Kind::$kind, $missable),)+
                    Field::Playlist => ("playlist", Kind::Playlist, false),
                    Field::Tag(name) => (name, Kind::Text, true),
                }
            }

            /// The field called `name`, in any case. [`Field::Playlist`] has no name in the JSON, so it is
            /// never the answer.
            pub fn from_name(name: &str) -> Field {
                let name = name.to_lowercase();
                match name.as_str() {
                    $($name => Field::$variant,)+
                    _ => Field::Tag(name),
                }
            }
        }
    };
}

fields! {
    Title "title" Text false,
    Album "album" Text true,
    Artist "artist" Text true,
    AlbumArtist "albumartist" Text true,
    Genre "genre" Text true,
    Year "year" Number false,
    TrackNumber "tracknumber" Number false,
    DiscNumber "discnumber" Number false,
    Duration "duration" Number false,
    Loved "loved" Flag false,
    Rating "rating" Number false,
    AverageRating "averagerating" Number false,
    PlayCount "playcount" Number false,
    LastPlayed "lastplayed" Date false,
    DateLoved "dateloved" Date false,
    DateRated "daterated" Date false,
    DateAdded "dateadded" Date false,
    DateModified "datemodified" Date false,
    Date "date" Date false,
    OriginalDate "originaldate" Date false,
    ReleaseDate "releasedate" Date false,
    OriginalYear "originalyear" Number false,
    ReleaseYear "releaseyear" Number false,
    Composer "composer" Text true,
    Conductor "conductor" Text true,
    Lyricist "lyricist" Text true,
    Arranger "arranger" Text true,
    Producer "producer" Text true,
    Director "director" Text true,
    Engineer "engineer" Text true,
    Mixer "mixer" Text true,
    Remixer "remixer" Text true,
    DjMixer "djmixer" Text true,
    Performer "performer" Text true,
    MainCredit "maincredit" Text true,
    Mood "mood" Text true,
    Grouping "grouping" Text true,
    ReleaseType "releasetype" Text true,
    RecordLabel "recordlabel" Text true,
    ReleaseCountry "releasecountry" Text true,
    ReleaseStatus "releasestatus" Text true,
    AlbumVersion "albumversion" Text true,
    Media "media" Text true,
    Key "key" Text true,
    Language "language" Text true,
    Script "script" Text true,
    Subtitle "subtitle" Text true,
    Work "work" Text true,
    Movement "movement" Text true,
    MovementName "movementname" Text true,
    MovementTotal "movementtotal" Text true,
    TrackTotal "tracktotal" Text true,
    DiscTotal "disctotal" Text true,
    Isrc "isrc" Text true,
    Barcode "barcode" Text true,
    Asin "asin" Text true,
    Copyright "copyright" Text true,
    License "license" Text true,
    Website "website" Text true,
    EncodedBy "encodedby" Text true,
    EncoderSettings "encodersettings" Text true,
    Comment "comment" Text true,
    Lyrics "lyrics" Text true,
    DiscSubtitle "discsubtitle" Text true,
    AlbumComment "albumcomment" Text true,
    CatalogNumber "catalognumber" Text true,
    ExplicitStatus "explicitstatus" Text true,
    SortTitle "sorttitle" Text true,
    SortAlbum "sortalbum" Text true,
    SortArtist "sortartist" Text true,
    SortAlbumArtist "sortalbumartist" Text true,
    Compilation "compilation" Flag false,
    HasCoverArt "hascoverart" Flag false,
    Missing "missing" Flag false,
    Bpm "bpm" Number true,
    Channels "channels" Number false,
    BitRate "bitrate" Number false,
    BitDepth "bitdepth" Number true,
    SampleRate "samplerate" Number false,
    Size "size" Number false,
    FilePath "filepath" Text false,
    FileType "filetype" Text false,
    Codec "codec" Text false,
    LibraryId "library_id" Number false,
    RgTrackGain "rgtrackgain" Number true,
    RgTrackPeak "rgtrackpeak" Number true,
    RgAlbumGain "rgalbumgain" Number true,
    RgAlbumPeak "rgalbumpeak" Number true,
    AlbumRating "albumrating" Number false,
    AlbumLoved "albumloved" Flag false,
    AlbumPlayCount "albumplaycount" Number false,
    AlbumLastPlayed "albumlastplayed" Date false,
    AlbumDateLoved "albumdateloved" Date false,
    AlbumDateRated "albumdaterated" Date false,
    AlbumDateAdded "albumdateadded" Date false,
    AlbumDateModified "albumdatemodified" Date false,
    AlbumDuration "albumduration" Number false,
    AlbumSongCount "albumsongcount" Number false,
    AlbumSize "albumsize" Number false,
    ArtistRating "artistrating" Number false,
    ArtistLoved "artistloved" Flag false,
    ArtistPlayCount "artistplaycount" Number false,
    ArtistLastPlayed "artistlastplayed" Date false,
    ArtistDateLoved "artistdateloved" Date false,
    ArtistDateRated "artistdaterated" Date false,
    MbzRecordingId "mbz_recording_id" Text true,
    MbzReleaseTrackId "mbz_release_track_id" Text true,
    MbzAlbumId "mbz_album_id" Text true,
    MbzReleaseGroupId "mbz_release_group_id" Text true,
    MbzArtistId "mbz_artist_id" Text true,
    MbzAlbumArtistId "mbz_album_artist_id" Text true,
}

impl Field {
    /// The field's name in the JSON; [`Field::Playlist`]'s conditions name the playlist's id or path instead.
    pub fn name(&self) -> &str {
        self.def().0
    }

    pub fn kind(&self) -> Kind {
        self.def().1
    }

    /// The operators the field takes; the first is what a new choice of the field starts with.
    pub fn ops(&self) -> Vec<Op> {
        let presence: &[Op] = if self.def().2 { &[Op::IsMissing, Op::IsPresent] } else { &[] };
        [ops_for(self.kind()), presence].concat()
    }
}

macro_rules! ops {
    ($($variant:ident $name:literal,)+) => {
        /// How a condition compares.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Op {
            $($variant,)+
        }

        impl Op {
            pub fn name(self) -> &'static str {
                match self {
                    $(Op::$variant => $name,)+
                }
            }

            /// The operator called `name`, in any case.
            fn from_name(name: &str) -> Option<Op> {
                [$(Op::$variant,)+].into_iter().find(|op| op.name().eq_ignore_ascii_case(name))
            }
        }
    };
}

ops! {
    Is "is",
    IsNot "isNot",
    Gt "gt",
    Lt "lt",
    Contains "contains",
    NotContains "notContains",
    StartsWith "startsWith",
    EndsWith "endsWith",
    InTheRange "inTheRange",
    Before "before",
    After "after",
    InTheLast "inTheLast",
    NotInTheLast "notInTheLast",
    InPlaylist "inPlaylist",
    NotInPlaylist "notInPlaylist",
    IsMissing "isMissing",
    IsPresent "isPresent",
}

/// The operators a type takes. A field that can be absent takes `isMissing` and `isPresent` too
/// ([`Field::ops`]).
pub fn ops_for(kind: Kind) -> &'static [Op] {
    use Op::*;
    match kind {
        Kind::Text => &[Contains, Is, IsNot, NotContains, StartsWith, EndsWith],
        Kind::Number => &[Is, IsNot, Gt, Lt, InTheRange],
        Kind::Date => &[InTheLast, NotInTheLast, Before, After, InTheRange, Is, IsNot],
        Kind::Flag => &[Is, IsNot],
        Kind::Playlist => &[InPlaylist, NotInPlaylist],
    }
}

/// The playlist `inPlaylist` and `notInPlaylist` ask about. A path is relative to the `.nsp` file or
/// absolute.
#[derive(Debug, Clone, PartialEq)]
pub enum PlaylistRef {
    Id(String),
    Path(String),
}

/// What a condition compares with.
#[derive(Debug, Clone, PartialEq)]
pub enum Operand {
    Text(String),
    Number(Number),
    /// `inTheRange` on numbers, both ends included.
    Numbers(Number, Number),
    Date(String),
    /// `inTheRange` on dates, both ends included.
    Dates(String, String),
    /// `inTheLast` and `notInTheLast`.
    Days(u32),
    /// A flag field's value, or whether `isMissing` / `isPresent` asks for it.
    Flag(bool),
    Playlist(PlaylistRef),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Condition {
    pub field: Field,
    pub op: Op,
    pub value: Operand,
}

/// A flag as the server reads one: a bool, a string Go's `ParseBool` takes, or the number 0 or 1.
fn flag(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.as_str() {
            "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
            "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
            _ => None,
        },
        Value::Number(n) => match n.as_f64() {
            Some(1.0) => Some(true),
            Some(0.0) => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn date(v: &Value) -> std::result::Result<String, SmartProblem> {
    let day = v.as_str().filter(|s| {
        let b = s.as_bytes();
        let digits = |r: std::ops::Range<usize>| s.get(r).filter(|p| p.bytes().all(|c| c.is_ascii_digit())).and_then(|p| p.parse::<u32>().ok());
        b.len() == 10 && b[4] == b'-' && b[7] == b'-' && digits(0..4).is_some() && digits(5..7).is_some_and(|m| (1..=12).contains(&m)) && digits(8..10).is_some_and(|d| (1..=31).contains(&d))
    });
    day.map(String::from).ok_or(SmartProblem::NotDate)
}

fn number(v: &Value) -> std::result::Result<Number, SmartProblem> {
    match v {
        Value::Number(n) => Ok(n.clone()),
        _ => Err(SmartProblem::NotNumber),
    }
}

/// A playlist's id or path.
fn playlist(v: &Value) -> std::result::Result<String, SmartProblem> {
    v.as_str().filter(|s| !s.is_empty()).map(String::from).ok_or(SmartProblem::NoValue)
}

fn pair(v: &Value) -> std::result::Result<(&Value, &Value), SmartProblem> {
    match v.as_array().map(Vec::as_slice) {
        Some([low, high]) => Ok((low, high)),
        _ => Err(SmartProblem::NoValue),
    }
}

impl Condition {
    /// The condition `{op: {key: v}}`, when nori reads it as one.
    fn read(op: Op, key: &str, v: &Value) -> Option<Condition> {
        if !matches!(op, Op::InPlaylist | Op::NotInPlaylist) {
            return Condition::new(Field::from_name(key), op, v).ok();
        }
        match key {
            "id" => Condition::new(Field::Playlist, op, v).ok(),
            "path" => Some(Condition { field: Field::Playlist, op, value: Operand::Playlist(PlaylistRef::Path(playlist(v).ok()?)) }),
            _ => None,
        }
    }

    /// `field` compared with `v`, checked against what the field and operator take. A playlist's `v` is its
    /// id.
    fn new(field: Field, op: Op, v: &Value) -> std::result::Result<Condition, SmartProblem> {
        // A tag typed by name may be a field of its own.
        let field = match field {
            Field::Tag(name) => Field::from_name(name.trim()),
            field => field,
        };
        match field.name() {
            "" => return Err(SmartProblem::NoField),
            // The pseudo-field only sorts.
            "random" => return Err(SmartProblem::UnknownField),
            _ => {}
        }
        if !field.ops().contains(&op) {
            return Err(SmartProblem::WrongOperator);
        }
        let value = match (op, field.kind()) {
            (Op::IsMissing | Op::IsPresent, _) | (_, Kind::Flag) => Operand::Flag(flag(v).ok_or(SmartProblem::NotFlag)?),
            (Op::InTheLast | Op::NotInTheLast, _) => match v.as_u64() {
                Some(days) if days <= MAX_DAYS => Operand::Days(days as u32),
                Some(_) => return Err(SmartProblem::DaysOutOfRange),
                None if v.as_i64().is_some() => return Err(SmartProblem::DaysOutOfRange),
                None => return Err(SmartProblem::NotNumber),
            },
            (Op::InTheRange, Kind::Number) => {
                let (low, high) = pair(v)?;
                let (low, high) = (number(low)?, number(high)?);
                if low.as_f64() > high.as_f64() {
                    return Err(SmartProblem::Backwards);
                }
                Operand::Numbers(low, high)
            }
            (Op::InTheRange, _) => {
                let (low, high) = pair(v)?;
                let (low, high) = (date(low)?, date(high)?);
                if low > high {
                    return Err(SmartProblem::Backwards);
                }
                Operand::Dates(low, high)
            }
            (_, Kind::Number) => Operand::Number(number(v)?),
            (_, Kind::Date) => Operand::Date(date(v)?),
            (_, Kind::Playlist) => Operand::Playlist(PlaylistRef::Id(playlist(v)?)),
            (_, Kind::Text) => Operand::Text(v.as_str().ok_or(SmartProblem::NotText)?.to_string()),
        };
        Ok(Condition { field, op, value })
    }

    fn to_value(&self) -> Value {
        let (key, value) = match &self.value {
            Operand::Playlist(PlaylistRef::Id(id)) => ("id", json!(id)),
            Operand::Playlist(PlaylistRef::Path(path)) => ("path", json!(path)),
            other => (
                self.field.name(),
                match other {
                    Operand::Text(s) | Operand::Date(s) => json!(s),
                    Operand::Number(n) => json!(n),
                    Operand::Numbers(low, high) => json!([low, high]),
                    Operand::Dates(low, high) => json!([low, high]),
                    Operand::Days(days) => json!(days),
                    Operand::Flag(b) => json!(b),
                    Operand::Playlist(_) => unreachable!("matched above"),
                },
            ),
        };
        object(self.op.name(), object(key, value))
    }
}

fn object(key: &str, value: Value) -> Value {
    Value::Object(Map::from_iter([(key.to_string(), value)]))
}

/// The only entry of `v`, when it is an object with one.
fn entry(v: &Value) -> Option<(&String, &Value)> {
    v.as_object().filter(|o| o.len() == 1)?.iter().next()
}

/// Whether `key` names a group, and which: true for `all`.
fn group_key(key: &str) -> Option<bool> {
    [("all", true), ("any", false)].into_iter().find(|(name, _)| key.eq_ignore_ascii_case(name)).map(|(_, all)| all)
}

/// A group of nodes: all of them must match, or any one.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub all: bool,
    pub nodes: Vec<Node>,
}

impl Group {
    /// The group's key in the JSON.
    fn key(all: bool) -> &'static str {
        if all { "all" } else { "any" }
    }

    fn read(all: bool, nodes: &[Value]) -> Group {
        Group { all, nodes: nodes.iter().map(Node::read).collect() }
    }

    fn nodes_value(&self) -> Value {
        Value::Array(self.nodes.iter().map(Node::to_value).collect())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Condition(Condition),
    Group(Group),
    /// A node nori does not read: shown read-only and written back as it came.
    Kept(Value),
}

impl Node {
    fn read(v: &Value) -> Node {
        let known = || {
            let (key, inner) = entry(v)?;
            if let Some(all) = group_key(key) {
                return Some(Node::Group(Group::read(all, inner.as_array()?)));
            }
            let (field, value) = entry(inner)?;
            Condition::read(Op::from_name(key)?, field, value).map(Node::Condition)
        };
        known().unwrap_or_else(|| Node::Kept(v.clone()))
    }

    pub fn to_value(&self) -> Value {
        match self {
            Node::Condition(c) => c.to_value(),
            Node::Group(g) => object(Group::key(g.all), g.nodes_value()),
            Node::Kept(v) => v.clone(),
        }
    }
}

/// What the songs are sorted by.
#[derive(Debug, Clone, PartialEq)]
pub enum SortBy {
    Field(Field),
    Random,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SortKey {
    pub by: SortBy,
    pub descending: bool,
}

impl SortKey {
    /// One part of the `sort` string: a name, after `+` (ascending, the default) or `-`.
    fn read(part: &str) -> Option<SortKey> {
        let part = part.trim();
        let (descending, name) = match part.strip_prefix('-') {
            Some(name) => (true, name),
            None => (false, part.strip_prefix('+').unwrap_or(part)),
        };
        let name = name.trim();
        let by = match name {
            "" => return None,
            n if n.eq_ignore_ascii_case("random") => SortBy::Random,
            n => SortBy::Field(Field::from_name(n)),
        };
        Some(SortKey { by, descending })
    }

    fn text(&self) -> String {
        let name = match &self.by {
            SortBy::Field(f) => f.name(),
            SortBy::Random => "random",
        };
        format!("{}{name}", if self.descending { "-" } else { "" })
    }
}

/// The top-level `order`: `desc` reverses every sort key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Asc,
    Desc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Count(u32),
    /// 1 to 100: a share of the matches, at least one song.
    Percent(u8),
}

/// A playlist's rules.
#[derive(Debug, Clone, PartialEq)]
pub struct Rules {
    pub group: Group,
    pub sort: Vec<SortKey>,
    pub order: Option<Order>,
    pub limit: Option<Limit>,
    /// `refreshDelay` as written: "12h", "1d12h".
    pub refresh: Option<String>,
    /// Top-level keys nori does not edit, such as `offset`, written back as they came.
    pub other: Map<String, Value>,
}

/// Whether Navidrome reads `s` as a refresh delay: Go's durations ("1h30m", "1.5h"), with days and weeks.
fn is_duration(s: &str) -> bool {
    // "ms" before "m".
    const UNITS: [&str; 10] = ["ns", "us", "µs", "μs", "ms", "s", "m", "h", "d", "w"];
    let mut rest = s;
    while !rest.is_empty() {
        let after = rest.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
        if rest[..rest.len() - after.len()].parse::<f64>().is_err() {
            return false;
        }
        let Some(next) = UNITS.iter().find_map(|unit| after.strip_prefix(unit)) else { return false };
        rest = next;
    }
    !s.is_empty()
}

fn bad<T>(path: &str, problem: SmartProblem) -> Result<T> {
    Err(CoreError::Smart { path: path.to_string(), problem })
}

/// Takes `name`, in any case, out of `o`.
fn take(o: &mut Map<String, Value>, name: &str) -> Option<Value> {
    let key = o.keys().find(|k| k.eq_ignore_ascii_case(name))?.clone();
    o.remove(&key)
}

/// A string setting; absent, null and empty are none.
fn text(o: &mut Map<String, Value>, name: &str) -> Result<Option<String>> {
    match take(o, name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s).filter(|s| !s.is_empty())),
        Some(_) => bad(name, SmartProblem::NotText),
    }
}

/// A whole number setting; absent and null are 0.
fn whole(o: &mut Map<String, Value>, name: &str) -> Result<i64> {
    match take(o, name) {
        None | Some(Value::Null) => Ok(0),
        Some(v) => match v.as_i64() {
            Some(n) => Ok(n),
            None => bad(name, SmartProblem::NotNumber),
        },
    }
}

impl Rules {
    /// Rules as Navidrome writes them. Only what has no place in [`Rules`] is an error: a node nori does
    /// not read is kept.
    pub fn from_value(v: &Value) -> Result<Rules> {
        let Some(mut o) = v.as_object().cloned() else { return bad("", SmartProblem::NotObject) };
        let group = match (take(&mut o, "all"), take(&mut o, "any")) {
            (Some(nodes), None) => (true, nodes),
            (None, Some(nodes)) => (false, nodes),
            _ => return bad("", SmartProblem::NotRuleOrGroup),
        };
        let Value::Array(nodes) = group.1 else { return bad(Group::key(group.0), SmartProblem::NotList) };
        let group = Group::read(group.0, &nodes);
        let sort = text(&mut o, "sort")?.map_or_else(Vec::new, |s| s.split(',').filter_map(SortKey::read).collect());
        // The server ignores an order it does not know; it stays in `other`.
        let order = o.iter().find(|(k, _)| k.eq_ignore_ascii_case("order")).and_then(|(_, v)| match v.as_str()?.trim().to_lowercase().as_str() {
            "asc" => Some(Order::Asc),
            "desc" => Some(Order::Desc),
            _ => None,
        });
        if order.is_some() {
            take(&mut o, "order");
        }
        let (count, percent) = (whole(&mut o, "limit")?, whole(&mut o, "limitPercent")?);
        // As on the server: a count wins over a percent, and a percent over 100 is 100.
        let limit = if count > 0 {
            Some(Limit::Count(count.min(u32::MAX.into()) as u32))
        } else {
            (percent > 0).then(|| Limit::Percent(percent.min(100) as u8))
        };
        let refresh = text(&mut o, "refreshDelay")?;
        Ok(Rules { group, sort, order, limit, refresh, other: o })
    }

    /// Whether the server takes these rules: it refuses a group with no rules in it and a refresh delay it
    /// can't read, and answers either with the same 422.
    pub fn check(&self) -> Result<()> {
        if self.group.nodes.is_empty() {
            return bad(Group::key(self.group.all), SmartProblem::NotRuleOrGroup);
        }
        match &self.refresh {
            Some(r) if r != "0" && !is_duration(r) => bad("refreshDelay", SmartProblem::NotDuration),
            _ => Ok(()),
        }
    }

    pub fn from_json(text: &str) -> Result<Rules> {
        match serde_json::from_str(text) {
            Ok(v) => Rules::from_value(&v),
            Err(_) => bad("", SmartProblem::NotJson),
        }
    }

    pub fn to_value(&self) -> Value {
        let mut o = self.other.clone();
        o.insert(Group::key(self.group.all).into(), self.group.nodes_value());
        if !self.sort.is_empty() {
            o.insert("sort".into(), json!(self.sort.iter().map(SortKey::text).collect::<Vec<_>>().join(",")));
        }
        if let Some(order) = self.order {
            o.insert("order".into(), json!(match order { Order::Asc => "asc", Order::Desc => "desc" }));
        }
        match self.limit {
            Some(Limit::Count(n)) => o.insert("limit".into(), json!(n)),
            Some(Limit::Percent(n)) => o.insert("limitPercent".into(), json!(n)),
            None => None,
        };
        if let Some(refresh) = &self.refresh {
            o.insert("refreshDelay".into(), json!(refresh));
        }
        Value::Object(o)
    }

    pub fn to_json(&self) -> String {
        self.to_value().to_string()
    }
}

/// The built-in rules the editors offer as starting points; the server stores one only once it is saved.
pub fn smart_defaults() -> Vec<(SmartBuiltin, Rules)> {
    use Field::*;
    use Op::*;
    let is = |field, op, value| Node::Condition(Condition { field, op, value });
    let num = |n: u32| Operand::Number(n.into());
    let rules = |nodes, by: SortBy, descending, limit| Rules {
        group: Group { all: true, nodes },
        sort: vec![SortKey { by, descending }],
        order: None,
        limit: Some(Limit::Count(limit)),
        refresh: None,
        other: Map::new(),
    };
    let by = SortBy::Field;
    vec![
        (SmartBuiltin::MostPlayed, rules(vec![is(PlayCount, Gt, num(0))], by(PlayCount), true, 100)),
        (SmartBuiltin::RecentlyPlayed, rules(vec![is(LastPlayed, InTheLast, Operand::Days(30))], by(LastPlayed), true, 100)),
        (SmartBuiltin::RecentlyAdded, rules(vec![is(DateAdded, InTheLast, Operand::Days(90))], by(DateAdded), true, 200)),
        (SmartBuiltin::NeverPlayed, rules(vec![is(PlayCount, Is, num(0))], SortBy::Random, false, 100)),
        (SmartBuiltin::TopRated, rules(vec![is(Rating, Gt, num(3))], by(Rating), true, 200)),
        (
            SmartBuiltin::ForgottenFavourites,
            rules(vec![is(Loved, Is, Operand::Flag(true)), is(LastPlayed, NotInTheLast, Operand::Days(180))], by(LastPlayed), false, 100),
        ),
        (SmartBuiltin::LongTracks, rules(vec![is(Duration, Gt, num(600))], by(Duration), true, 100)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many nodes anywhere under `g` nori only keeps.
    fn kept(g: &Group) -> usize {
        g.nodes
            .iter()
            .map(|n| match n {
                Node::Condition(_) => 0,
                Node::Group(g) => kept(g),
                Node::Kept(_) => 1,
            })
            .sum()
    }

    #[test]
    fn refresh_delays_are_read_as_navidrome_reads_them() {
        let cases = [("12h", true), ("1d", true), ("1w", true), ("1d12h", true), ("1h30m0s", true), ("1.5h", true), ("500ms", true), ("", false), ("12", false), ("d", false), ("-1h", false), ("1h 30m", false), ("1y", false)];
        for (text, read) in cases {
            assert_eq!(is_duration(text), read, "{text:?}");
        }
    }

    #[test]
    fn rules_the_server_would_refuse_are_found_before_sending() {
        let rules = |text: &str| Rules::from_json(text).unwrap();
        let refused = |text: &str| rules(text).check().unwrap_err().to_string();
        assert!(rules(r#"{"all":[{"is":{"loved":true}}],"refreshDelay":"1d12h"}"#).check().is_ok());
        assert!(rules(r#"{"any":[{"is":{"loved":true}}],"refreshDelay":"0"}"#).check().is_ok());
        assert_eq!(refused(r#"{"all":[]}"#), "smart playlist all: expected a rule or a rule group");
        assert_eq!(refused(r#"{"any":[{"is":{"loved":true}}],"refreshDelay":"daily"}"#), "smart playlist refreshDelay: expected a duration");
    }

    /// Every example of Navidrome's smart playlist docs, its criteria tests and the answers recorded from
    /// Navidrome 0.65.0. The second text is what is written where that differs: fields in lowercase, the
    /// sort without spaces.
    #[test]
    fn navidromes_examples_read_and_write_back() {
        let examples: &[(&str, Option<&str>)] = &[
            (
                r#"{"name":"Recently Played","comment":"Recently played tracks","all":[{"inTheLast":{"lastPlayed":30}}],"sort":"lastPlayed","order":"desc","limit":100}"#,
                Some(r#"{"name":"Recently Played","comment":"Recently played tracks","all":[{"inTheLast":{"lastplayed":30}}],"sort":"lastplayed","order":"desc","limit":100}"#),
            ),
            (r#"{"all":[{"any":[{"is":{"loved":true}},{"gt":{"rating":3}}]},{"inTheRange":{"year":[1981,1990]}}],"sort":"year","order":"desc","limit":25}"#, None),
            (
                r#"{"all":[{"is":{"loved":true}}],"sort":"dateLoved","order":"desc","limit":500}"#,
                Some(r#"{"all":[{"is":{"loved":true}}],"sort":"dateloved","order":"desc","limit":500}"#),
            ),
            (r#"{"all":[{"gt":{"playCount":-1}}],"sort":"random"}"#, Some(r#"{"all":[{"gt":{"playcount":-1}}],"sort":"random"}"#)),
            (r#"{"name":"2000s Hits by Year and Rating","all":[{"inTheRange":{"year":[2000,2009]}}],"sort":"-year,-rating,title","limit":200}"#, None),
            (r#"{"name":"High-Rated Songs from Library 2","all":[{"is":{"library_id":2}},{"gt":{"rating":4}}],"sort":"-rating,title","limit":100}"#, None),
            (r#"{"all":[{"is":{"loved":true}}],"sort":"random","limitPercent":10}"#, None),
            (r#"{"name":"Recently Added Albums","all":[{"inTheLast":{"albumdateadded":30}}],"sort":"-albumdateadded,album,discnumber,tracknumber"}"#, None),
            (
                r#"{"name":"Daily Mix","all":[{"inTheLast":{"lastPlayed":30}}],"sort":"random","limit":20,"refreshDelay":"1d"}"#,
                Some(r#"{"name":"Daily Mix","all":[{"inTheLast":{"lastplayed":30}}],"sort":"random","limit":20,"refreshDelay":"1d"}"#),
            ),
            (
                r#"{"name":"Weekly Discoveries","all":[{"notInTheLast":{"lastPlayed":90}}],"sort":"random","limit":50,"refreshDelay":"1w"}"#,
                Some(r#"{"name":"Weekly Discoveries","all":[{"notInTheLast":{"lastplayed":90}}],"sort":"random","limit":50,"refreshDelay":"1w"}"#),
            ),
            (r#"{"all":[{"isMissing":{"genre":true}}]}"#, None),
            (r#"{"all":[{"isMissing":{"genre":false}},{"isPresent":{"genre":true}}]}"#, None),
            (r#"{"all":[{"inPlaylist":{"id":"dVX0hgcj4JJFjTs66xpEqI"}}],"sort":"random","limit":50}"#, None),
            (r#"{"all":[{"inPlaylist":{"path":"../other_playlist.nsp"}}]}"#, None),
            (
                r#"{"name":"Overplayed Favorites","comment":"Most Played Favorites Played Within Last 4yr","public":true,"all":[{"inPlaylist":{"path":"most-played-favorites.nsp"}},{"notInPlaylist":{"path":"favorites-not-played-in-4-yrs.nsp"}}],"sort":"playCount, lastPlayed"}"#,
                Some(r#"{"name":"Overplayed Favorites","comment":"Most Played Favorites Played Within Last 4yr","public":true,"all":[{"inPlaylist":{"path":"most-played-favorites.nsp"}},{"notInPlaylist":{"path":"favorites-not-played-in-4-yrs.nsp"}}],"sort":"playcount,lastplayed"}"#),
            ),
            // model/criteria/criteria_test.go
            (
                r#"{"all":[{"contains":{"title":"love"}},{"notContains":{"title":"hate"}},{"any":[{"isNot":{"artist":"u2"}},{"is":{"album":"best of"}}]},{"all":[{"startsWith":{"comment":"this"}},{"inTheRange":{"year":[1980,1990]}},{"isNot":{"genre":"Rock"}},{"gt":{"albumrating":3}}]}],"sort":"title","order":"asc","limit":20,"offset":10}"#,
                None,
            ),
            // model/criteria/operators_test.go
            (r#"{"any":[{"lt":{"playcount":10}},{"endsWith":{"title":"Low Rider"}},{"is":{"title":"true"}},{"before":{"lastplayed":"2021-10-01"}},{"after":{"lastplayed":"2021-10-01"}},{"inTheRange":{"lastplayed":["2021-10-01","2021-11-01"]}},{"notInPlaylist":{"id":"deadbeef-dead-beef"}}]}"#, None),
            // recorded from the native API
            (r#"{"all":[{"is":{"genre":"Test"}},{"any":[{"is":{"loved":false}},{"gt":{"rating":3}}]},{"before":{"dateadded":"2100-01-01"}}],"sort":"-duration,title","limit":5,"refreshDelay":"1d12h"}"#, None),
            (r#"{"any":[{"contains":{"title":"Song"}}],"sort":"random","limitPercent":50}"#, None),
        ];
        for (read, written) in examples {
            let rules = Rules::from_json(read).unwrap();
            assert_eq!(kept(&rules.group), 0, "{read}");
            let expected: Value = serde_json::from_str(written.unwrap_or(read)).unwrap();
            assert_eq!(rules.to_value(), expected, "{read}");
            assert_eq!(Rules::from_json(&rules.to_json()).unwrap(), rules, "{read}");
        }
    }

    #[test]
    fn names_are_read_in_any_case_and_flags_as_the_server_reads_them() {
        let rules = Rules::from_json(r#"{"ANY":[{"INTHELAST":{"LastPlayed":7}},{"is":{"Loved":"true"}},{"isnot":{"compilation":0}},{"ismissing":{"MyTag":"false"}},{"All":[]}],"Sort":"+Title,-RANDOM","Order":" DESC ","LimitPercent":150}"#).unwrap();
        assert_eq!(
            rules.to_value(),
            json!({"any": [{"inTheLast": {"lastplayed": 7}}, {"is": {"loved": true}}, {"isNot": {"compilation": false}}, {"isMissing": {"mytag": false}}, {"all": []}],
                   "sort": "title,-random", "order": "desc", "limitPercent": 100})
        );
        assert_eq!(kept(&rules.group), 0);
    }

    #[test]
    fn nodes_nori_does_not_read_come_back_unchanged() {
        let nodes = [
            r#"{"sounds":{"title":"Song"}}"#,
            // A tag no list names, used in a way text can't be.
            r#"{"gt":{"MyRate":3}}"#,
            r#"{"contains":{"year":"19"}}"#,
            r#"{"is":{"year":"1999"}}"#,
            r#"{"isMissing":{"title":true}}"#,
            r#"{"inTheRange":{"genre":["a","b"]}}"#,
            r#"{"before":{"releasedate":"1999"}}"#,
            r#"{"is":{"random":1}}"#,
            r#"{"inPlaylist":{"name":"Mine"}}"#,
            r#"{"is":{"genre":"a","title":"b"}}"#,
            r#"{"is":{"genre":"a"},"isNot":{"genre":"b"}}"#,
            r#"{"all":null}"#,
            r#""loved""#,
        ];
        for node in nodes {
            let text = format!(r#"{{"all":[{node}]}}"#);
            let rules = Rules::from_json(&text).unwrap();
            let value: Value = serde_json::from_str(node).unwrap();
            assert_eq!(rules.group.nodes, [Node::Kept(value)], "{node}");
            assert_eq!(rules.to_value(), serde_json::from_str::<Value>(&text).unwrap(), "{node}");
        }
    }

    #[test]
    fn what_has_no_place_in_rules_is_an_error() {
        use SmartProblem::*;
        let cases = [
            ("{", "", NotJson),
            ("[]", "", NotObject),
            (r#"{"sort":"title"}"#, "", NotRuleOrGroup),
            (r#"{"all":[],"any":[]}"#, "", NotRuleOrGroup),
            (r#"{"any":{}}"#, "any", NotList),
            (r#"{"all":[],"sort":1}"#, "sort", NotText),
            (r#"{"all":[],"limit":"5"}"#, "limit", NotNumber),
            (r#"{"all":[],"limitPercent":1.5}"#, "limitPercent", NotNumber),
            (r#"{"all":[],"refreshDelay":60}"#, "refreshDelay", NotText),
        ];
        for (text, path, problem) in cases {
            match Rules::from_json(text) {
                Err(CoreError::Smart { path: at, problem: found }) => assert_eq!((at.as_str(), found), (path, problem), "{text}"),
                other => panic!("{text}: {other:?}"),
            }
        }
    }

    #[test]
    fn every_field_is_found_by_its_name() {
        for field in FIELDS.iter().filter(|f| **f != Field::Playlist) {
            assert_eq!(Field::from_name(&field.name().to_uppercase()), *field);
        }
        assert_eq!(Field::from_name("Playlist"), Field::Tag("playlist".into()));
    }

    /// The templates as the plan's table gives them.
    #[test]
    fn templates_are_the_plans() {
        use SmartBuiltin::*;
        let written: Vec<(SmartBuiltin, Value)> = smart_defaults().into_iter().map(|(b, r)| (b, r.to_value())).collect();
        assert_eq!(
            written,
            [
                (MostPlayed, json!({"all": [{"gt": {"playcount": 0}}], "sort": "-playcount", "limit": 100})),
                (RecentlyPlayed, json!({"all": [{"inTheLast": {"lastplayed": 30}}], "sort": "-lastplayed", "limit": 100})),
                (RecentlyAdded, json!({"all": [{"inTheLast": {"dateadded": 90}}], "sort": "-dateadded", "limit": 200})),
                (NeverPlayed, json!({"all": [{"is": {"playcount": 0}}], "sort": "random", "limit": 100})),
                (TopRated, json!({"all": [{"gt": {"rating": 3}}], "sort": "-rating", "limit": 200})),
                (ForgottenFavourites, json!({"all": [{"is": {"loved": true}}, {"notInTheLast": {"lastplayed": 180}}], "sort": "lastplayed", "limit": 100})),
                (LongTracks, json!({"all": [{"gt": {"duration": 600}}], "sort": "-duration", "limit": 100})),
            ]
        );
        for (builtin, rules) in smart_defaults() {
            assert_eq!(Rules::from_value(&rules.to_value()).unwrap(), rules, "{builtin:?}");
        }
    }
}
