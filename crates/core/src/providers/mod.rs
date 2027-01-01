//! Where a profile's music comes from, as a plug-in: a [`Provider`] answers the core's reads and writes,
//! says where songs and covers are, the rules of its profiles, and how one is added and signed in. The
//! rest of the core and every client go through it and never name one (docs/developers/providers.md).
//! Not octo-fiesta's provider items (`ext-` ids), which are a Subsonic server's.

pub(crate) mod subsonic;
pub(crate) mod jellyfin;
#[cfg(feature = "plugins")]
mod plugin;
#[cfg(feature = "plugins")]
mod plugged;
pub(crate) mod hosted;
pub use hosted::FAVORITES_PAGE;
mod group;
pub mod local;
pub mod flow;
pub mod code;
mod pasted;
#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
pub(crate) mod harness;

use std::sync::Arc;

pub use subsonic::lockout::Login;
pub use subsonic::login_check;

use crate::browse::ProfileRules;
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult, Write};
use crate::settings::{ProfilePlace, ProfileRow, SavedServer, ServerKind, ServerList};
use crate::order::Arrange;
pub use nori_sync::SignInCopy;
pub use nori_remote::wire::GuestStreams;
use crate::stream::{Stream, StreamQuality};
use crate::transport::{NetError, Transport};
use crate::Core;
use nori_model::companions::Companions;

/// A kind of music source, and the state of the profile in use of it. One is made per profile opened
/// ([`Core::configure_profile`]); its methods get the client they work through.
#[async_trait::async_trait]
pub trait Provider: Send + Sync {
    /// What adding a profile asks for, and how its account signs in.
    fn info(&self) -> ProviderInfo;

    /// Whether the add form `profile` can be sent.
    fn ready(&self, profile: &SavedServer) -> bool;

    /// Checks `profile` before it is kept; the profile to keep.
    async fn check(&self, transport: Arc<dyn Transport>, profile: SavedServer) -> NetResult<SavedServer>;

    /// What the app offers over saved `profile`; `guest` when it is a jam guest's.
    fn rules(&self, profile: &SavedServer, guest: bool) -> ProfileRules;

    /// Points `core` at `profile`: what its library is kept under, its rules and its account.
    fn configure(&self, core: &Core, profile: &SavedServer) -> nori_model::Result<()>;

    /// Waits for the rules of a provider that gave none in time as it was configured, and gives them to
    /// the core; whether the core's rules changed.
    async fn rules_settled(&self, _client: &Client) -> bool {
        false
    }

    /// Whether the profile has a Subsonic server for the core's account work (scrobbles, playlists,
    /// queue pushes, remote control). Without one, those requests fail at once.
    fn subsonic_api(&self) -> bool {
        false
    }

    /// Whether an artist page's songs are the artist's top songs, which playing the artist plays at once.
    /// Elsewhere they are songs beyond its albums (local files'), and playing it plays its albums.
    fn artist_pages_list_top_songs(&self) -> bool {
        false
    }

    /// Whether favorites its account can't keep are kept on this device (`ProfileRules::stars_here`).
    fn favorites_here(&self) -> bool {
        false
    }

    /// Whether its favorites read lists every favorite of the account, so an item it leaves out is none.
    /// A plugin's is not known to be: the plugin API says nothing of a list cut short.
    fn lists_all_favorites(&self) -> bool {
        false
    }

    /// Whether the account open keeps favorites of `kind`. One it has nowhere for is kept on this
    /// device, where the provider keeps any ([`Provider::favorites_here`]); a saved playlist only where
    /// the provider says so, a plugin's.
    fn keeps_favorites(&self, kind: crate::client::Starrable) -> bool {
        kind != crate::client::Starrable::Playlist
    }

    /// `read` asked of the source now; None when it has nothing for such a read (the empty page). How
    /// its answer is kept, how long it is fresh and what the session lays over it are the core's
    /// (cache_policy.rs).
    async fn read(&self, client: &Client, read: Read) -> NetResult<Option<Answer>>;

    /// A playback lookup needs a catalog answer. A partial offline index cannot prove a miss.
    async fn recording_search(&self, client: &Client, read: Read) -> NetResult<Option<Answer>> {
        self.read(client, read).await
    }

    /// Recent account history, newest first, for services without precise play timestamps.
    /// None when the provider does not offer it.
    async fn recent_plays(&self, _client: &Client) -> NetResult<Option<Vec<crate::Song>>> {
        Ok(None)
    }

    /// The regular feed and its optional (id, label) choices, or a single filtered feed.
    async fn home(&self, client: &Client, filter: Option<String>) -> NetResult<(Page, Vec<(String, String)>)> {
        if filter.is_some() {
            return Err(nowhere("Home filter"));
        }
        Ok((client.read_now(Read::HomeFeed).await?, Vec::new()))
    }

    /// [`Provider::read`], sending `parts` what the source shows of its answer before the whole comes
    /// (a long playlist's first page). The whole answer follows them.
    async fn read_in_parts(&self, client: &Client, read: Read, _parts: crate::cache_policy::Parts) -> NetResult<Option<Answer>> {
        self.read(client, read).await
    }

    /// A raw answer of `read` ([`Answer::Raw`]) as its page.
    fn parse(&self, _client: &Client, read: &Read, _raw: &[u8]) -> NetResult<Page> {
        Err(NetError::Parse { reason: format!("no raw answer to {read:?}") })
    }

    /// What `read`'s answer depends on beyond the read (a server's music folders), part of its key.
    fn scope(&self, _client: &Client, _read: &Read) -> String {
        String::new()
    }

    /// Whether `e` says the item read is gone, so its kept page goes too.
    fn gone(&self, _e: &NetError) -> bool {
        false
    }

    /// Sends one change.
    async fn write(&self, client: &Client, w: Write) -> NetResult<()>;

    /// True if the provider applied this occurrence edit itself. Older providers use ordinary writes.
    async fn edit_playlist_row(&self, _client: &Client, _id: &str, _order: &[String], _from: u32, _to: Option<u32>) -> NetResult<bool> {
        Ok(false)
    }

    /// Whether this source uses the server queue for offline writes and edits of playlist rows.
    fn queues_writes(&self) -> bool {
        self.subsonic_api()
    }

    /// Sends a queued change in this provider's format. Subsonic handles its own native requests.
    async fn send_pending(&self, _client: &Client, _endpoint: &str, _params: &mut subsonic::server::PendingParams) -> NetResult<()> {
        Err(nowhere("queued write"))
    }

    fn takes_playlist_covers(&self, _client: &Client) -> bool {
        false
    }

    async fn upload_playlist_cover(&self, _client: &Client, _id: &str, _png: &[u8]) -> NetResult<()> {
        Err(NetError::PlaylistReadOnly)
    }

    /// A provider that keeps its own listening positions, independently of scrobbling.
    fn saves_progress(&self) -> bool { false }

    fn resume_position(&self, _client: &Client, _id: &str, _answer: nori_audio::progress::Resume) {}

    fn save_progress(&self, _client: &Client, _id: &str, _ms: u64, _state: crate::scrobblers::ProgressState) {}

    /// Some servers need to end every announced playback session, even on a short listen.
    fn reports_skips(&self) -> bool {
        false
    }

    async fn playback_started(&self, client: &Client, id: &str, _sequence: u64) -> NetResult<()> {
        client.read_now(Read::NowPlaying { id: id.into() }).await.map(drop)
    }

    async fn playback_stopped(&self, client: &Client, id: &str, _sequence: u64, _heard_ms: u64, counted_at: Option<i64>) -> NetResult<()> {
        if let Some(at) = counted_at {
            client.write(Write::Scrobble { id: id.into(), submission: true, time_ms: Some(at) }).await?;
        }
        Ok(())
    }

    /// A reserved favorite. A provider with its own worker can check the ticket
    /// again when the write reaches the account.
    async fn write_star(&self, client: &Client, w: Write, _ticket: Arc<()>) -> NetResult<()> {
        self.write(client, w).await
    }

    /// Where song `id` streams from at quality `q`.
    fn stream(&self, client: &Client, id: String, q: StreamQuality) -> Stream;

    /// How many songs past the next one may be fetched ahead; None: as many as the settings say.
    fn ahead(&self) -> Option<usize> {
        None
    }

    /// What it holds: the listener's own files win over a service's catalog where a profile's sources
    /// have the same song ([`nori_library::merged`]).
    fn holds(&self) -> nori_library::merged::SourceKind {
        nori_library::merged::SourceKind::Service
    }

    /// The URL of cover `cover` at `size` px.
    fn cover_address(&self, core: &Core, cover: &str, size: u32) -> String;

    /// The sizes, px square, at which the image server of its covers that are addresses already keeps
    /// pictures ready ([`crate::covers::ready_size`]); empty when it makes any size.
    fn cover_sizes(&self) -> &[u32] {
        &[]
    }

    /// What every cover address starts with, the cover's id and size appended ([`crate::covers::cover_url_into`]);
    /// None when each is the provider's own.
    fn cover_prefix(&self, _core: &Core) -> Option<String> {
        None
    }

    /// The file on this device song `id` plays from, whatever the stream says; None for a song that streams.
    fn file(&self, _client: &Client, _id: &str) -> Option<local::SongFile> {
        None
    }

    /// Only a complete snapshot may write this index. Ordinary reads can include
    /// a public catalog, and the snapshot commits its own state with the rows.
    fn snapshot_index(&self) -> bool {
        false
    }

    /// The server and account that own this snapshot, once the plugin has identified them.
    fn snapshot_account(&self) -> Option<(String, String)> {
        None
    }

    /// Fills the offline index from the source: everything it lists, what it no longer lists dropped.
    /// What the index holds after.
    async fn sync(&self, _client: &Client) -> NetResult<crate::IngestStats> {
        Err(nowhere("library to sync"))
    }

    /// A successful sync walked the same complete list the album grid uses.
    fn sync_lists_all_albums(&self) -> bool {
        false
    }

    /// Brings the index up to a library that now `holds` this ([`LibraryState::At`]) by what changed alone,
    /// where its source can tell. False on any doubt: [`Provider::sync`] reads it all then.
    async fn sync_changed(&self, _client: &Client, _holds: &str) -> NetResult<bool> {
        Ok(false)
    }

    /// How far a [`Provider::sync`] running is; None when none is, or when it cannot say.
    fn sync_progress(&self) -> Option<local::SyncProgress> {
        None
    }

    /// What its library is now, read cheaply, to tell whether the offline index is behind it; None when
    /// it cannot say.
    async fn library_state(&self, _client: &Client) -> NetResult<Option<LibraryState>> {
        Ok(None)
    }

    /// What turns its stream addresses into the URLs they open at; None when they are URLs already.
    fn resolver(&self, _client: &Arc<Client>) -> Option<Arc<dyn ResolveStream>> {
        None
    }

    /// Whether a [`SignIn::WebPage`] showing `address`, holding `cookies` for it, is done.
    fn sign_in_done(&self, _address: &str, _cookies: &str) -> bool {
        false
    }

    /// Signs the profile's account in with `answer` (a sign-in page's cookies, or what was pasted).
    async fn sign_in(&self, _client: &Client, _answer: String) -> SignInResult {
        SignInResult::Refused
    }

    /// A code to sign in with elsewhere ([`SignIn::Code`]).
    async fn start_code(&self, _client: &Client) -> NetResult<code::StartedCode> {
        Err(nowhere("sign-in code"))
    }

    /// How `code` stands; allowed, the account is signed in with it as [`Provider::sign_in`] would.
    async fn check_code(&self, _client: &Client, _code: &code::StartedCode) -> code::CodeCheck {
        code::CodeCheck::Expired
    }

    /// Signs the account out here.
    fn sign_out(&self, _client: &Client) {}

    /// Where the profile's account stands.
    fn account(&self, _client: &Client) -> AccountState {
        AccountState::SignedOut
    }

    /// The account's session ended and the client reminds to sign in again at start.
    fn reminds_to_sign_in(&self, _client: &Client) -> bool {
        false
    }

    /// No reminder until the account is signed in, and its session ends, again.
    fn stop_reminding(&self, _client: &Client) {}

    /// It refused to play a song for want of an account: while none is signed in, the profile's rules say
    /// that it needs one ([`crate::browse::ProfileRules::needs_account`]).
    async fn song_refused(&self, _client: &Client) {}

    /// The signed-in account's picture as it acts now, a cover as the profile's covers are.
    async fn account_picture(&self, _client: &Client) -> Option<String> {
        None
    }

    /// The signed-in account's stable identifier, the same on every device; None while signed out, or
    /// when the source names none.
    async fn account_id(&self, _client: &Client) -> Option<String> {
        None
    }

    /// The same of saved `profile`, one of this kind that need not be open, asked over `transport`.
    async fn account_id_of(&self, _profile: &SavedServer, _transport: Arc<dyn Transport>) -> Option<String> {
        None
    }

    /// Those the signed-in account may act as ([`ProviderInfo::identities`]), the account's own first.
    async fn identities(&self, _client: &Client) -> NetResult<Vec<Identity>> {
        Ok(Vec::new())
    }

    /// Acts as [`Provider::identities`]' entry `index` from now on.
    async fn choose_identity(&self, _client: &Client, _index: u32) -> NetResult<()> {
        Err(nowhere("identity"))
    }
}

/// What a source says of its library now ([`Provider::library_state`]).
#[derive(Debug, PartialEq)]
pub enum LibraryState {
    /// Still reading its files: what it lists may change before it is done.
    Scanning,
    /// A summary that changes when songs come, go or move.
    At {
        /// What it holds: its songs counted, and the newest album.
        holds: String,
        /// When its server last looked through its files, which it may do every hour and find nothing new.
        scanned: String,
    },
}

impl LibraryState {
    /// As kept of the index's last sync: [`SYNCED_STATE`].
    fn text(&self) -> Option<String> {
        match self {
            LibraryState::Scanning => None,
            LibraryState::At { holds, scanned } => Some(format!("{holds}\n{scanned}")),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scan {
    All,
    Files,
    Changed,
    /// The sources found changed ([`Client::library_changed`]), and those whose index was never filled.
    Due,
    /// On mobile data: files, and the servers never synced that are small enough ([`FIRST_ON_MOBILE`]).
    Metered,
}

/// How long an index stays as it is when only its server's scan moved: retagged files change neither the
/// count nor the newest album, and a server that scans every hour would have its whole library read each time.
const RESCANNED_KEPT_MS: i64 = 24 * 3_600_000;
/// When the index was last filled whole, in Unix ms. Cleared while a new walk writes its pages.
const SYNCED_AT: &str = "index.synced_at";

/// The [`LibraryState`] read before the index's last sync. One that read only what changed
/// ([`Provider::sync_changed`]) leaves the scan as the last full sync found it: what that scan may have found
/// in single songs (a new title, a rating) is still to be read.
const SYNCED_STATE: &str = "index.synced_state";
pub(crate) const PLUGIN_SCOPE: &str = "index.plugin_scope";
/// The music folders the index's last full sync read, as the profile names them; none for all of them.
const SYNCED_FOLDERS: &str = "index.synced_folders";
/// Whether the source lists the albums the index held after its last full sync ([`Client::lists_as_indexed`]):
/// not every server gives its whole library to one.
const SYNCED_ALBUMS: &str = "index.synced_albums";
/// Whether the index holds the albums' release dates: one filled before it kept them does not.
const SYNCED_DATES: &str = "index.synced_dates";
/// The most songs a first sync reads on mobile data: about 2 MB, compressed.
const FIRST_ON_MOBILE: u32 = 20_000;
/// When a source's [`LibraryState`] was last read for [`Client::sync_due`], in Unix ms.
const STATE_CHECKED: &str = "index.state_checked_ms";
/// How often a source is asked whether its library changed, unless a song failed from it.
const STATE_CHECK_EVERY_MS: i64 = 60 * 60 * 1000;

/// A source's answer to a read.
pub enum Answer {
    /// Its page, kept in memory for the session.
    Page(Box<Page>),
    /// A complete page the provider can validate on the next visit.
    Versioned(Box<Page>, u64),
    /// Its answer as it came, kept on disk and parsed again on every read ([`Provider::parse`]), so a
    /// page reads as the current parser makes it.
    Raw(Vec<u8>),
}

/// Turns a provider's stream addresses into the URLs they open at, on the opening thread (a loader's,
/// never the engine's).
pub trait ResolveStream: Send + Sync {
    /// Whether a loader must read this address from byte zero. Asked before resolving, without I/O.
    fn whole(&self, _address: &str) -> bool {
        false
    }

    /// The URL to open `address` at; None when `address` is a URL already.
    fn resolve(&self, address: &str) -> Option<NetResult<String>>;

    /// Playback at a byte offset. Keep each range limit with the URL that supplied it.
    fn resolve_at(&self, address: &str, _from: u64) -> Option<NetResult<ResolvedRange>> {
        self.resolve(address).map(|answer| answer.map(|url| ResolvedRange { url, parts: self.parts(address), wait: std::time::Duration::ZERO }))
    }

    /// The URL `address` resolved to was refused: the next open resolves it anew. True when another way
    /// to the song is left to resolve at once (a jam guest's next source), so the refusal is not the
    /// song's.
    fn refused(&self, address: &str) -> bool;

    /// A temporary connection failure. Switch only if a different route is ready.
    fn unavailable(&self, _address: &str) -> bool {
        false
    }

    /// Live stream `address` as one endless body, read on the reading thread; None when `address` is no
    /// live stream of the provider's.
    fn live(&self, _address: &str) -> Option<Box<dyn std::io::Read + Send>> {
        None
    }

    /// The URL to fetch `address` at from byte `from` to its end in one request, for a platform's download
    /// worker; None when `address` is a URL already.
    fn resolve_rest(&self, address: &str, _from: u64) -> Option<NetResult<String>> {
        self.resolve(address)
    }

    /// How `address` is asked for when its server sends a long range no faster than it plays: in parts,
    /// each a request of its own. None when one request may ask for the rest. Asked after
    /// [`ResolveStream::resolve`], on the same thread.
    fn parts(&self, _address: &str) -> Option<StreamParts> {
        None
    }
}

/// One playback request. A later part can use a different URL once it opens.
pub struct ResolvedRange {
    pub url: String,
    pub parts: Option<StreamParts>,
    pub wait: std::time::Duration,
}

/// A stream asked for in parts ([`ResolveStream::parts`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamParts {
    /// The stream's length in bytes.
    pub len: u64,
    /// The most bytes one request asks for.
    pub most: u64,
}

/// What adding a profile of a kind asks for, and how its account signs in.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ProviderInfo {
    pub kind: ServerKind,
    /// The add form's fields, in order.
    pub fields: Vec<FieldSpec>,
    /// How the account signs in once the profile is added, the first offered right away; empty when
    /// the form is the sign-in.
    pub sign_in: Vec<SignIn>,
    /// What the signed-in account may act as besides itself ([`Client::identities`]); None when it is
    /// only itself.
    pub identities: Option<IdentityKind>,
    /// Whether the account's sign-in may go to the group's other devices (profile sync).
    pub sign_in_copy: SignInCopy,
}

/// What a signed-in account may act as besides itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum IdentityKind {
    /// A Google account's YouTube channels.
    Channel,
}

/// One the account may act as.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct Identity {
    pub name: String,
    /// What tells it apart from one of the same name ("@handle").
    pub detail: Option<String>,
    /// Its picture, a cover as the profile's covers are.
    pub picture: Option<String>,
    /// The one the account acts as now.
    pub chosen: bool,
}

impl ProviderInfo {
    fn asks(&self, what: FormField) -> bool {
        self.fields.iter().any(|f| f.what == what)
    }

    /// The account signs in elsewhere (a page, or a code allowed in a browser), the first way offered.
    fn signs_in_elsewhere(&self) -> bool {
        matches!(self.sign_in.first(), Some(SignIn::WebPage { .. } | SignIn::Code))
    }

    /// Where its sign-in page starts, when it offers one.
    pub fn page(&self) -> Option<&str> {
        self.sign_in.iter().find_map(|s| match s {
            SignIn::WebPage { start_url } => Some(start_url.as_str()),
            SignIn::Paste | SignIn::Code => None,
        })
    }

    /// What opens the first way offered, when it is a page or a code.
    pub(crate) fn opens(&self) -> Option<flow::SignInEvent> {
        match self.sign_in.first()? {
            SignIn::WebPage { .. } => Some(flow::SignInEvent::Open { start: None }),
            SignIn::Code => Some(flow::SignInEvent::Code),
            SignIn::Paste => None,
        }
    }

    /// What choosing this kind on the first screen leads to. A name alone is nothing to ask, nor is what
    /// only a saved profile's form shows.
    pub fn first_step(&self) -> FirstStep {
        let asks = self.fields.iter().any(|f| !f.advanced && f.what != FormField::Name && f.what.asked_adding());
        match (asks, self.signs_in_elsewhere()) {
            (true, _) => FirstStep::Form,
            (false, true) => FirstStep::Account,
            (false, false) => FirstStep::AddNow,
        }
    }

    /// What a profile of this kind just added goes on to about its account.
    pub(crate) fn after_adding(&self, after: AfterAdding) -> Option<SignInStep> {
        if !self.signs_in_elsewhere() {
            return None;
        }
        Some(match after {
            AfterAdding::Remind => SignInStep::Offer,
            AfterAdding::SignIn => SignInStep::Open,
            AfterAdding::Guest => SignInStep::StopReminding,
        })
    }
}

/// What choosing a kind of profile on the first screen leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum FirstStep {
    /// Its form, which has fields to fill.
    Form,
    /// No fields but a sign-in page or code: its page, to sign in or go on as a guest.
    Account,
    /// Nothing to ask: added at once; its page shows only if that fails.
    AddNow,
}

/// How a new profile was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum AfterAdding {
    /// From its form: the sign-in is offered.
    #[default]
    Remind,
    /// With the page's sign-in button.
    SignIn,
    /// With the page's guest button.
    Guest,
}

/// What follows about the account of a profile just added ([`flow::SignInEvent`] says it to the client).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SignInStep {
    /// Offers signing in, which can be skipped.
    Offer,
    /// Opens the first way to sign in ([`ProviderInfo::opens`]).
    Open,
    /// `Client::stop_reminding`.
    StopReminding,
}

/// One field of an add form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct FieldSpec {
    pub what: FormField,
    /// Folded under the form's advanced part.
    pub advanced: bool,
}

/// What a form field fills in of a [`SavedServer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum FormField {
    Name,
    /// `url`; a profile with one is told apart from others of its kind by it and its `user`.
    Address,
    User,
    Password,
    /// `alt_url`
    SecondAddress,
    ApiKey,
    Headers,
    LegacyAuth,
    JamUser,
    JamPassword,
    SelfSigned,
    WifiOnly,
    ClientCert,
    /// `proxy`: its address, user and password, asked together in a sheet of their own that the form's
    /// entry opens (`nori_settings::proxy::proxy_from_form`). Every kind's ([`PROXY_FIELD`]), as all of
    /// a profile's connections are nori's.
    Proxy,
    /// `folders`: where a local profile's music is.
    Folders,
}

/// The part of a form a field sits in, in the order a form shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum FieldGroup {
    Profile,
    Server,
    Account,
    Security,
    Network,
}

/// One part of a form: its fields of one group, in the form's order.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct FormSection {
    pub group: FieldGroup,
    /// Folded under the form's advanced part.
    pub advanced: bool,
    pub fields: Vec<FormField>,
}

impl FormField {
    fn group(self) -> FieldGroup {
        match self {
            FormField::Name => FieldGroup::Profile,
            FormField::Address | FormField::SecondAddress | FormField::Folders => FieldGroup::Server,
            FormField::User | FormField::Password | FormField::ApiKey | FormField::LegacyAuth | FormField::JamUser | FormField::JamPassword => FieldGroup::Account,
            FormField::SelfSigned | FormField::ClientCert => FieldGroup::Security,
            FormField::WifiOnly | FormField::Headers | FormField::Proxy => FieldGroup::Network,
        }
    }

    /// Whether a form adding a profile shows it: a local profile starts from the platform's own folders,
    /// and its saved form changes them.
    fn asked_adding(self) -> bool {
        !matches!(self, FormField::Folders | FormField::JamUser | FormField::JamPassword)
    }
}

/// The proxy's entry, under every kind's advanced part.
pub(crate) const PROXY_FIELD: FieldSpec = FieldSpec { what: FormField::Proxy, advanced: true };

/// Whether `profile` has a value in form field `what`: the form opens its advanced part on a saved profile
/// with one there.
fn field_set(what: FormField, profile: &SavedServer) -> bool {
    match what {
        FormField::Name => !profile.name.trim().is_empty(),
        FormField::Address => !profile.url.trim().is_empty(),
        FormField::User => !profile.user.trim().is_empty(),
        FormField::Password => !profile.password.is_empty(),
        FormField::SecondAddress => !profile.alt_url.trim().is_empty(),
        FormField::ApiKey => !profile.api_key.trim().is_empty(),
        FormField::Headers => !profile.headers.is_empty(),
        FormField::LegacyAuth => profile.legacy_auth,
        FormField::JamUser => !profile.jam_user.trim().is_empty(),
        FormField::JamPassword => !profile.jam_password.is_empty(),
        FormField::SelfSigned => profile.allow_self_signed,
        FormField::WifiOnly => profile.wifi_only,
        FormField::ClientCert => !profile.client_cert.is_empty(),
        FormField::Proxy => profile.proxy.is_some(),
        FormField::Folders => !profile.folders.is_empty(),
    }
}

/// What a client runs on, as far as which of a form's fields it can honor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum Platform {
    /// Android and iPhone: they tell a metered network from others.
    Phone,
    /// The desktop and terminal clients: every network is the same to them (their transport's
    /// `network` is always unmetered).
    Computer,
}

impl Platform {
    /// Whether a value in `what` does anything here: Wi-Fi only needs a metered network to keep off.
    fn honors(self, what: FormField) -> bool {
        what != FormField::WifiOnly || self == Platform::Phone
    }
}

/// The page showing how to copy a signed-in browser's request, for pasting into [`Client::sign_in`].
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn paste_guide() -> String {
    "https://nori.fm/paste".into()
}

/// The fields of `info`'s form on `platform`, in its order, as they show for `profile` as typed: those the
/// platform honors. A saved profile always has its name first, even if its provider
/// asks for no other fields. A user and password step aside while a key is given.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn form_fields(info: &ProviderInfo, platform: Platform, profile: &SavedServer, adding: bool) -> Vec<FieldSpec> {
    let keyed = field_set(FormField::ApiKey, profile) && info.asks(FormField::ApiKey);
    let shown = |what: FormField| match what {
        FormField::User | FormField::Password => !keyed,
        FormField::Name => adding,
        what => what.asked_adding() || !adding,
    };
    let name = (!adding).then_some(FieldSpec { what: FormField::Name, advanced: false });
    name.into_iter().chain(info.fields.iter().copied().filter(|f| platform.honors(f.what) && shown(f.what))).collect()
}

/// `fields` ([`form_fields`]) in their parts: the main ones, then the advanced; each by group, its fields in
/// the form's order.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn form_sections(fields: &[FieldSpec]) -> Vec<FormSection> {
    let mut sections: Vec<FormSection> = Vec::new();
    for f in fields {
        let (group, advanced) = (f.what.group(), f.advanced);
        match sections.iter_mut().find(|s| s.group == group && s.advanced == advanced) {
            Some(s) => s.fields.push(f.what),
            None => sections.push(FormSection { group, advanced, fields: vec![f.what] }),
        }
    }
    sections.arrange_by_key(|s| (s.advanced, s.group));
    sections
}

/// What a form of `fields` saves over `base` (the profile it edits, or a new one): each field's value as
/// `typed`; what the form doesn't show stays as `base` has it.
pub fn form_taken(base: SavedServer, typed: &SavedServer, fields: &[FieldSpec]) -> SavedServer {
    let mut p = base;
    for f in fields {
        match f.what {
            FormField::Name => p.name = typed.name.clone(),
            FormField::Address => p.url = typed.url.clone(),
            FormField::User => p.user = typed.user.clone(),
            FormField::Password => p.password = typed.password.clone(),
            FormField::SecondAddress => p.alt_url = typed.alt_url.clone(),
            FormField::ApiKey => p.api_key = typed.api_key.clone(),
            FormField::Headers => p.headers = typed.headers.clone(),
            FormField::LegacyAuth => p.legacy_auth = typed.legacy_auth,
            FormField::JamUser => p.jam_user = typed.jam_user.trim().into(),
            FormField::JamPassword => p.jam_password = typed.jam_password.clone(),
            FormField::SelfSigned => p.allow_self_signed = typed.allow_self_signed,
            FormField::WifiOnly => p.wifi_only = typed.wifi_only,
            FormField::ClientCert => (p.client_cert, p.client_cert_password) = (typed.client_cert.clone(), typed.client_cert_password.clone()),
            FormField::Proxy => p.proxy = typed.proxy.clone(),
            FormField::Folders => p.folders = typed.folders.clone(),
        }
    }
    p
}

/// Whether a form of `fields` ([`form_fields`]) opens with its advanced part shown: one of them has a value
/// in `profile`.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn advanced_shown(fields: &[FieldSpec], profile: &SavedServer) -> bool {
    fields.iter().any(|f| f.advanced && field_set(f.what, profile))
}

/// A way to sign a profile's account in.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SignIn {
    /// A web page of the app's own opened at `start_url`; once [`sign_in_done`] says so, its cookies go
    /// to [`Client::sign_in`].
    WebPage { start_url: String },
    /// Text the user copies from elsewhere (a browser session's cookies), for [`Client::sign_in`].
    Paste,
    /// A code the user allows in a browser of their own, where they are signed in already
    /// ([`code::CodeSignIn`]).
    Code,
}

/// Where a profile's account stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum AccountState {
    SignedOut,
    SignedIn,
    /// The source ended the session: the account's library and likes wait until it is signed in again.
    Ended,
}

/// How a sign-in went.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum SignInResult {
    /// Signed in to the account the source calls `name`.
    SignedIn { name: String },
    /// The answer holds no signed-in session.
    NoSession,
    /// The source does not take it: the session has ended, or it is another browser's.
    Refused,
    /// The source could not be asked; nothing changed.
    Unreachable { reason: String },
}

/// What a saved profile of a plugin's kind waits for before it opens here ([`Kinds::waits`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ProfileWait {
    /// Its plugin installed.
    Install,
    /// Its plugin, built for another nori's plugin API, updated to a version this one runs (looked for
    /// at once: [`nori_plugins::Plugins::updates_due`]).
    Update,
    /// The same, in a build where the user updates it ([`nori_plugins::Plugins::asks_before_updates`]).
    UpdateByUser,
    /// Its plugin, installed, turned on.
    TurnOn,
    /// The switch over every plugin turned back on.
    PluginsOn,
    /// A client that runs no plugins: it never opens here.
    NoPlugins,
}

/// The kinds of profile this app opens: a Subsonic server's, and the providers of its enabled plugins.
/// A client makes one ([`Kinds::builtin`] where it has no plugins) and asks it about profiles to add;
/// each [`Core`] it opens uses it.
#[derive(Default)]
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct Kinds {
    #[cfg(feature = "plugins")]
    plugins: Option<Arc<nori_plugins::Plugins>>,
    /// What adds to Home and Search: the plugins, on a client that runs any.
    companions: Option<Arc<dyn Companions>>,
    /// The system's language ([`Kinds::set_system_locale`]).
    locale: parking_lot::RwLock<Option<String>>,
    /// The device's music files; without them no local profile is offered or opens.
    files: parking_lot::RwLock<Option<Arc<dyn local::Files>>>,
}

#[cfg(feature = "plugins")]
#[cfg_attr(feature = "ffi", uniffi::export)]
impl Kinds {
    /// nori's own kinds and those of `plugins`' enabled providers.
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn with_plugins(plugins: Arc<nori_plugins::Plugins>) -> Arc<Kinds> {
        Arc::new(Kinds { companions: Some(plugins.clone()), plugins: Some(plugins), ..Default::default() })
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Kinds {
    /// The system's language is `locale` (`en-US`, `zh-Hant-TW`), for what the core shows in a plugin's words
    /// (a shelf's title on Home, a group's in Search) where the settings follow the system. A client says so
    /// as it starts and when the system's language changes; one whose system names it in the environment
    /// (`LANG`: desktop and terminal) need not.
    pub fn set_system_locale(&self, locale: String) {
        *self.locale.write() = Some(locale);
    }
}

/// Plays told to the plugins' scrobblers.
#[cfg(feature = "plugins")]
struct PluginScrobbles(Arc<nori_plugins::Plugins>);

#[cfg(feature = "plugins")]
impl nori_queue::scrobble::Scrobbles for PluginScrobbles {
    fn now_playing(&self, song: &nori_model::Song) {
        self.0.scrobblers_now_playing(song);
    }
    fn scrobble(&self, song: &nori_model::Song, at_ms: i64) {
        self.0.scrobblers_scrobble(song, at_ms);
    }
}

impl Kinds {
    /// nori's own kinds, `companions` adding to Home and Search: for a client that runs plugins some other
    /// way than nori_plugins (the web).
    pub fn with_companions(companions: Arc<dyn Companions>) -> Arc<Kinds> {
        Arc::new(Kinds { companions: Some(companions), ..Default::default() })
    }

    pub(crate) fn companions(&self) -> Option<Arc<dyn Companions>> {
        self.companions.clone()
    }

    /// [`Kinds::waits`] for a profile already held by the client.
    pub fn profile_wait(&self, profile: &SavedServer) -> Option<ProfileWait> {
        let ServerKind::Plugin { id } = &profile.kind else { return None };
        if nori_remote::lan::guest_secret(&profile.api_key).is_some() {
            return None;
        }
        #[cfg(feature = "plugins")]
        if let Some(p) = &self.plugins {
            return match p.installed().into_iter().find(|i| i.manifest.id == *id) {
                None => Some(ProfileWait::Install),
                Some(i) if !i.runs_here() => Some(if p.asks_before_updates() { ProfileWait::UpdateByUser } else { ProfileWait::Update }),
                Some(_) if p.runs(id) => None,
                Some(_) if p.all_off() => Some(ProfileWait::PluginsOn),
                Some(_) => Some(ProfileWait::TurnOn),
            };
        }
        let _ = id;
        Some(ProfileWait::NoPlugins)
    }

    /// The system's language, as a tag.
    pub(crate) fn system_locale(&self) -> String {
        self.locale.read().clone().unwrap_or_else(crate::settings::system_locale_from_env)
    }

    /// The device's music files, which local profiles read: local profiles are offered from now on.
    pub fn set_files(&self, files: Arc<dyn local::Files>) {
        *self.files.write() = Some(files);
    }

    /// How a jam's guest gets the songs of plugin `id`'s provider, as its manifest declares;
    /// [`GuestStreams::SameNetwork`] for a plugin not installed here.
    pub fn guest_streams(&self, id: &str) -> GuestStreams {
        #[cfg(feature = "plugins")]
        if let Some(i) = self.plugins.iter().flat_map(|p| p.installed()).find(|i| i.manifest.id == id) {
            return match i.manifest.guest_streams {
                nori_plugins::GuestStreams::SameNetwork => GuestStreams::SameNetwork,
                nori_plugins::GuestStreams::HostAddress => GuestStreams::HostAddress,
                nori_plugins::GuestStreams::GuestLookup => GuestStreams::GuestLookup,
            };
        }
        let _ = id;
        GuestStreams::SameNetwork
    }

    /// The enabled plugins' lyrics services; none without plugins.
    pub(crate) fn lyrics_services(&self) -> Vec<Arc<dyn nori_lyrics::race::PluginLyrics>> {
        #[cfg(feature = "plugins")]
        if let Some(p) = &self.plugins {
            return p.lyrics_services();
        }
        Vec::new()
    }

    /// Where plays go besides the profile's server: the plugins' scrobblers; None without plugins.
    pub(crate) fn scrobbles(&self) -> Option<Arc<dyn nori_queue::scrobble::Scrobbles>> {
        #[cfg(feature = "plugins")]
        if let Some(p) = &self.plugins {
            return Some(Arc::new(PluginScrobbles(p.clone())));
        }
        None
    }

    /// A provider for `kind`; None for a plugin not installed and enabled here.
    pub(crate) fn provider(&self, kind: &ServerKind) -> Option<Arc<dyn Provider>> {
        match kind {
            ServerKind::Subsonic => Some(Arc::new(subsonic::Subsonic::default())),
            ServerKind::Jellyfin => Some(Arc::new(jellyfin::Jellyfin::default())),
            #[cfg(feature = "plugins")]
            ServerKind::Plugin { id } => Some(Arc::new(plugin::PluginProvider::new(id, self.plugins.clone()?)?)),
            #[cfg(not(feature = "plugins"))]
            ServerKind::Plugin { .. } => None,
            ServerKind::Local => Some(Arc::new(local::Local::new(self.files.read().clone()?))),
            ServerKind::Group => Some(Arc::new(group::Group)),
        }
    }

    /// Where its enabled plugins decide in place of nori; None without plugins.
    pub(crate) fn deciders(&self) -> Option<Arc<dyn nori_model::deciders::Deciders>> {
        #[cfg(feature = "plugins")]
        return self.plugins.clone().map(|p| p as Arc<dyn nori_model::deciders::Deciders>);
        #[cfg(not(feature = "plugins"))]
        None
    }

    /// `kind`'s provider; a kind missing here reads as a Subsonic server.
    fn or_subsonic(&self, kind: &ServerKind) -> Arc<dyn Provider> {
        self.provider(kind).unwrap_or_else(|| Arc::new(subsonic::Subsonic::default()))
    }

    /// The kinds a profile can be of here, a Subsonic server's first.
    fn kinds(&self) -> Vec<ServerKind> {
        #[cfg(feature = "plugins")]
        let plugins: Vec<ServerKind> = self.plugins.iter().flat_map(|p| p.running()).filter(|i| i.manifest.extends("provider")).map(|i| ServerKind::Plugin { id: i.manifest.id.clone() }).collect();
        #[cfg(not(feature = "plugins"))]
        let plugins = Vec::new();
        let local = self.files.read().is_some().then_some(ServerKind::Local);
        [ServerKind::Subsonic, ServerKind::Jellyfin].into_iter().chain(local).chain(plugins).collect()
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Kinds {
    /// nori's own kinds alone: for a client without plugins.
    #[cfg_attr(feature = "ffi", uniffi::constructor)]
    pub fn builtin() -> Arc<Kinds> {
        Arc::default()
    }

    /// The open profile's transport, which plugins' HTTP goes through.
    pub fn set_transport(&self, transport: Arc<dyn Transport>) {
        #[cfg(feature = "plugins")]
        if let Some(p) = &self.plugins {
            p.set_transport(Some(transport));
        }
        #[cfg(not(feature = "plugins"))]
        let _ = transport;
    }

    /// The device's media library, which local profiles read (Android's): local profiles are offered from
    /// now on.
    pub fn set_device_music(&self, music: Arc<dyn local::DeviceMusic>) {
        self.set_files(Arc::new(local::Listed(music)));
    }

    /// The kinds of profile that can be added, in the order they are offered.
    pub fn providers(&self) -> Vec<ProviderInfo> {
        self.kinds().iter().filter_map(|k| self.provider(k)).map(|p| p.info()).collect()
    }

    /// What the app offers over saved `profile`; `guest` when it is a jam guest's.
    pub fn rules_of(&self, profile: SavedServer, guest: bool) -> ProfileRules {
        self.or_subsonic(&profile.kind).rules(&profile, guest)
    }

    /// Installs `needed` (`nori_sync::Syncing::needed_plugins`), each from the repo it came from on the
    /// other device, that repo added here first when missing, and only a version signed by the same key
    /// once one was; the ids installed. One installed from a file there, or in no repo here, is passed
    /// over.
    pub async fn install_needed(&self, needed: Vec<nori_sync::NeededPlugin>) -> Vec<String> {
        #[cfg(feature = "plugins")]
        if let Some(p) = &self.plugins {
            let repos: Vec<String> = p.repos().into_iter().map(|r| r.url).collect();
            for repo in needed.iter().filter_map(|n| n.repo.as_ref()).filter(|r| !repos.contains(r)) {
                p.add_repo(repo.clone()).await;
            }
            let offers = p.offers().await.offers;
            let mut installed = Vec::new();
            for n in &needed {
                let Some(version) = needed_version(&offers, n) else {
                    crate::alog::info(&format!("sync: plugin {} is in no repo here", n.id));
                    continue;
                };
                match p.install_version(version.clone()).await {
                    Ok(id) => installed.push(id),
                    Err(e) => crate::alog::info(&format!("sync: plugin {}: {e}", n.id)),
                }
            }
            return installed;
        }
        let _ = needed;
        Vec::new()
    }

    /// What this device, a `kind`, brings to profile sync: the profiles it plays, the kinds whose sign-in
    /// its provider lets go to another device, and the plugins installed here.
    pub fn sync_here(&self, kind: nori_remote::wire::DeviceKind) -> nori_sync::Here {
        let copied = self.kinds().iter().filter_map(|k| self.provider(k)).map(|p| p.info()).filter(|i| i.sign_in_copy == SignInCopy::Copied).map(|i| i.kind.id().to_string()).collect();
        #[cfg(feature = "plugins")]
        if let Some(p) = &self.plugins {
            let plugins = p
                .installed()
                .into_iter()
                .map(|i| nori_sync::NeededPlugin { id: i.manifest.id.clone(), name: p.word(i.manifest.id.clone(), "name".into(), "en".into()), repo: i.repo, key: i.key })
                .collect();
            return nori_sync::Here { kind, plays: nori_sync::Plays::ServersAndPlugins, copied, plugins };
        }
        nori_sync::Here { kind, plays: nori_sync::Plays::Servers, copied, plugins: Vec::new() }
    }

    /// What saved `profile` waits for before it opens here; None for one that opens. A LAN jam's guest
    /// profile opens through its host, whatever its kind.
    pub fn waits(&self, profile: SavedServer) -> Option<ProfileWait> {
        self.profile_wait(&profile)
    }

    /// Whether the add form can be sent.
    pub fn server_ready(&self, profile: SavedServer) -> bool {
        self.provider(&profile.kind).is_some_and(|p| p.ready(&profile))
    }

    /// Whether a `kind` sign-in page showing `address`, holding `cookies` for it, is done.
    pub fn sign_in_done(&self, kind: ServerKind, address: String, cookies: String) -> bool {
        self.provider(&kind).is_some_and(|p| p.sign_in_done(&address, &cookies))
    }

    /// A plugin kind's name in `lang`, from the plugin's words; None for a plugin that isn't installed
    /// ([`crate::settings::plugin_called`] says what its profile is called) and for nori's own kinds, which
    /// each client words itself.
    pub fn plugin_name(&self, kind: ServerKind, lang: String) -> Option<String> {
        #[cfg(feature = "plugins")]
        if let (ServerKind::Plugin { id }, Some(p)) = (&kind, &self.plugins) {
            return p.word(id.clone(), "name".into(), lang);
        }
        let _ = (kind, lang);
        None
    }

    /// Playback plugins that implement the provider interface supply audio for
    /// another library. Read installed manifests too, for older saved profiles.
    pub fn profile_roles(&self, servers: Vec<SavedServer>) -> Vec<SavedServer> {
        #[cfg(feature = "plugins")]
        let mut servers = servers;
        #[cfg(feature = "plugins")]
        if let Some(plugins) = &self.plugins {
            nori_plugins::Installed::apply_profile_roles(&plugins.installed(), &mut servers);
        }
        servers
    }

    /// Checks `profile` before it is kept (a server is asked, through its second address too); the
    /// profile to keep.
    pub async fn check_profile(&self, transport: Arc<dyn Transport>, profile: SavedServer) -> NetResult<SavedServer> {
        match self.provider(&profile.kind) {
            Some(p) => {
                let profile = p.check(transport, profile).await?;
                #[cfg(feature = "plugins")]
                if let (ServerKind::Plugin { .. }, Some(plugins)) = (&profile.kind, &self.plugins) {
                    let mut profile = profile;
                    nori_plugins::Installed::apply_profile_roles(&plugins.installed(), std::slice::from_mut(&mut profile));
                    return Ok(profile);
                }
                Ok(profile)
            }
            None => Err(nowhere("provider for this kind")),
        }
    }

    /// Also validate the returned identity before a client saves a login to a synced profile.
    pub async fn check_login(&self, transport: Arc<dyn Transport>, settings: Arc<crate::settings_store::Settings>, draft: SavedServer) -> NetResult<SavedServer> {
        let profile = self.check_profile(transport, draft).await?;
        if profile.kind == ServerKind::Jellyfin {
            jellyfin::check_account(&settings, &profile)?;
        }
        Ok(profile)
    }

    /// The profile a login saves ([`server_for_login`]).
    pub fn login_profile(&self, list: ServerList, profile: SavedServer) -> SavedServer {
        server_for_login(&self.or_subsonic(&profile.kind).info(), &list.servers, profile)
    }

    /// Logging in with `profile` adds one to `list`, rather than logging in to one saved.
    pub fn adds_profile(&self, list: ServerList, profile: SavedServer) -> bool {
        saved_for_login(&self.or_subsonic(&profile.kind).info(), &list.servers, &profile).is_none()
    }
}

/// An edit matches by id first. A new login can take over an account only on a provider
/// whose form asks for its address.
fn saved_for_login<'a>(info: &ProviderInfo, servers: &'a [SavedServer], form: &SavedServer) -> Option<&'a SavedServer> {
    let saved = servers.iter().find(|s| s.id == form.id);
    // A Quick Connect code has no username until approval. Several synced
    // profiles at this address may be waiting for different accounts.
    let unnamed = form.kind == ServerKind::Jellyfin && form.user.trim().is_empty();
    if saved.is_some() || unnamed || !info.asks(FormField::Address) {
        return saved;
    }
    servers.iter().find(|s| s.kind == form.kind && same_address(&s.url, &form.url) && s.user.trim().eq_ignore_ascii_case(form.user.trim()))
}

/// Key on a member's media requests, used to select its network policy when two
/// accounts share an address. Jellyfin stores a whole session in the private field.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_media_key(profile: &SavedServer) -> String {
    if profile.kind == ServerKind::Jellyfin {
        jellyfin::media_key(profile)
    } else {
        profile.api_key.clone()
    }
}

/// An address as two forms may write it.
fn same_address(a: &str, b: &str) -> bool {
    a.trim().trim_end_matches('/').eq_ignore_ascii_case(b.trim().trim_end_matches('/'))
}

/// Keep the profile's id and settings changed elsewhere while the form was open.
/// A new login to the same account also keeps its name when the form leaves it blank.
fn server_for_login(info: &ProviderInfo, servers: &[SavedServer], mut form: SavedServer) -> SavedServer {
    let Some(saved) = saved_for_login(info, servers, &form) else { return form };
    let editing = form.id == saved.id;
    if !editing && form.name.trim().is_empty() {
        form.name.clone_from(&saved.name);
    }
    let moved = !same_address(&form.url, &saved.url) || !same_address(&form.alt_url, &saved.alt_url);
    // A changed server must not silently receive the previous server's guest credentials.
    if moved && form.jam_password == saved.jam_password {
        form.jam_user.clear();
        form.jam_password.clear();
    }
    if !moved && form.kind == ServerKind::Jellyfin && form.api_key.is_empty() && form.password.is_empty() && form.user == saved.user {
        form.api_key.clone_from(&saved.api_key);
    }
    SavedServer {
        id: saved.id.clone(),
        sync_off: saved.sync_off,
        own_address: if editing && moved { form.own_address } else { saved.own_address },
        user: if info.asks(FormField::User) { form.user } else { saved.user.clone() },
        music_folder_ids: saved.music_folder_ids.clone(),
        alt_max_bit_rate: saved.alt_max_bit_rate,
        icon: saved.icon,
        own_picture: saved.own_picture.clone(),
        picture: saved.picture.clone(),
        provider_name: saved.provider_name.clone(),
        scrobble_off: saved.scrobble_off,
        scrobblers: saved.scrobblers.clone(),
        ..form
    }
}

/// Logs `form` in and keeps it in `settings`, in use as `how` says ([`crate::settings::servers_signed_in`]):
/// the profile saved already for it takes it in ([`server_for_login`]), and its provider checks it
/// ([`Kinds::check_login`]). The profile kept.
pub async fn log_in(kinds: &Kinds, transport: Arc<dyn Transport>, settings: &Arc<crate::settings_store::Settings>, form: SavedServer, how: crate::settings::SignIn) -> NetResult<SavedServer> {
    let draft = settings.prefs(|p| server_for_login(&kinds.or_subsonic(&form.kind).info(), &p.servers, form));
    let profile = kinds.check_login(transport, settings.clone(), draft).await?;
    let kept = settings.update(|prefs| {
        let checked = crate::settings::checked_profile_looks(prefs.servers.clone(), profile.clone());
        save_login(prefs, checked.clone(), how);
        checked
    });
    Ok(kept.unwrap_or(profile))
}

/// `prefs` with `profile` the active profile, in place of the saved one with its id or added
/// ([`crate::settings::servers_activated`]). A jam guest's profile and a visitor's last only while they are the one open.
pub fn profile_activated(mut prefs: crate::settings::StoredPrefs, profile: SavedServer) -> crate::settings::StoredPrefs {
    save_login(&mut prefs, profile, crate::settings::SignIn::Added);
    prefs
}

fn save_login(prefs: &mut crate::settings::StoredPrefs, profile: SavedServer, how: crate::settings::SignIn) {
    if how == crate::settings::SignIn::Added && !profile.playback_provider {
        prefs.servers.retain(|s| s.id == profile.id || !nori_remote::is_passing_key(&s.api_key));
    }
    let list = ServerList { servers: std::mem::take(&mut prefs.servers), active_server_id: std::mem::take(&mut prefs.active_server_id) };
    let list = crate::settings::servers_signed_in(list, profile, how);
    (prefs.servers, prefs.active_server_id) = (list.servers, list.active_server_id);
}

/// Whether saved profile `id` can join a group: it is a profile, not a group nor a jam's guest.
fn groupable(servers: &[SavedServer], id: &str) -> bool {
    servers.iter().any(|s| s.id == id && !s.is_group() && !nori_remote::is_guest_key(&s.api_key))
}

/// Only unattached, permanent profiles may be added from inside a group.
/// Moving a profile out of another group requires the separate confirmation flow.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn group_candidates(servers: Vec<SavedServer>, group: String) -> Vec<SavedServer> {
    if !servers.iter().any(|g| g.id == group && g.is_group() && !nori_remote::is_passing_key(&g.api_key)) {
        return Vec::new();
    }
    crate::settings::profiles_listed(servers).into_iter().filter(|s| !s.is_group() && !nori_remote::is_passing_key(&s.api_key)).collect()
}

/// Where an unused playback provider can supply audio. Keep the current library
/// first and the user's order after it. Don't offer a jam or a second audio-only source.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn playback_targets(servers: Vec<SavedServer>, id: String, active: String) -> Vec<SavedServer> {
    let unattached = servers.iter().any(|s| s.id == id && s.playback_provider && !s.is_group() && !nori_remote::is_passing_key(&s.api_key))
        && !servers.iter().any(|g| g.is_group() && g.members.contains(&id));
    if !unattached {
        return Vec::new();
    }
    let mut targets = crate::settings::library_profiles(servers);
    targets.retain(|p| !nori_remote::is_passing_key(&p.api_key));
    targets.arrange_by_key(|p| p.id != active);
    targets
}

/// Recheck both choices at the time of the write. A target that was moved
/// while the sheet was open must not be pulled out of its new group.
fn servers_paired(list: ServerList, id: String, target: String, name: String) -> Option<ServerList> {
    let library = playback_targets(list.servers.clone(), id.clone(), list.active_server_id.clone()).into_iter().find(|p| p.id == target)?;
    if library.is_group() {
        return crate::settings::servers_profile_placed(list, id, ProfilePlace::Group { group: target, before: None }, Vec::new());
    }
    let active = list.active_server_id == target;
    let at = list.servers.iter().position(|p| p.id == target)?;
    let mut paired = crate::settings::servers_grouped(list, target, id, name.trim().to_string());
    if active {
        paired.active_server_id.clone_from(&paired.servers[at].id);
    }
    Some(paired)
}

/// Attach an unused playback provider to a library, creating a group when needed.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn pair_playback(settings: &crate::settings_store::Settings, id: String, target: String, name: String) -> crate::Result<Option<crate::settings_store::ProfilesChanged>> {
    settings.profiles_change(|list| servers_paired(list, id, target, name))
}

/// What dropping one saved profile on another in a profile list does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum ProfileDrop {
    /// It joins the group it is dropped on.
    Into,
    /// It and the profile it is dropped on, in no group, make a new group, named as a new group is.
    NewGroup,
}

/// What dropping saved profile `id` on `onto` does ([`ProfileDrop`]); None where that drop isn't offered:
/// a group or a jam's guest dropped, or dropped on itself, on the group it is in, on a profile in a group,
/// on a guest, or, itself in a group, on a profile.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_drop(servers: Vec<SavedServer>, id: String, onto: String) -> Option<ProfileDrop> {
    profile_drop_in(&servers, &id, &onto)
}

/// [`profile_drop`] for clients checking several targets against the same list.
pub fn profile_drop_in(servers: &[SavedServer], id: &str, onto: &str) -> Option<ProfileDrop> {
    let target = servers.iter().find(|s| s.id == onto)?;
    if id == onto || !groupable(servers, id) {
        return None;
    }
    if target.is_group() {
        return (!target.members.iter().any(|m| m == id)).then_some(ProfileDrop::Into);
    }
    let lone = |p| crate::settings::groups_of(servers, p).next().is_none();
    (groupable(servers, onto) && lone(onto) && lone(id)).then_some(ProfileDrop::NewGroup)
}

/// Where saved profile `id`'s Move to group offers to put it: each group it is not in, after its
/// members, then on its own, right after the group it leaves, when it is in one. None for a group or a
/// jam's guest: a group never goes into a group.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_places(servers: Vec<SavedServer>, id: String) -> Vec<ProfilePlace> {
    profile_places_in(&servers, &id)
}

/// [`profile_places`] for clients that already hold the profile list.
pub fn profile_places_in(servers: &[SavedServer], id: &str) -> Vec<ProfilePlace> {
    if !groupable(servers, id) {
        return Vec::new();
    }
    let groups = servers.iter().filter(|g| g.is_group() && !g.members.iter().any(|m| m == id)).map(|g| ProfilePlace::Group { group: g.id.clone(), before: None });
    let alone = crate::settings::groups_of(servers, id).next().map(|left| {
        let next = crate::settings::listed(servers).skip_while(|s| s.id != left.id).nth(1);
        ProfilePlace::Alone { before: next.map(|s| s.id.clone()) }
    });
    groups.chain(alone).collect()
}

/// Where a row held on a profiles page would be let go.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct ProfileSlot {
    /// The place it takes ([`crate::settings::servers_profile_placed`]): among a group's members it is
    /// drawn one step in.
    pub to: ProfilePlace,
    /// How many of the page's other rows are over it there.
    pub at: u32,
}

/// Where saved profile or group `id`, held on a profiles page whose folders `folded` are shut
/// ([`crate::settings::profile_rows`]), is let go: with `above` of the page's other rows over it (a held
/// group's members move with it, and count as none), `under` once it is held under the whole list. A
/// profile between a group's header and the row after its last member joins the group there, and leaves
/// a last group by going under the list; one held where it is stays as it is. A group, or a jam's guest,
/// goes only among the listed, past the members of a group it is held over. None for one not saved.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn profile_slot(servers: Vec<SavedServer>, folded: Vec<String>, id: String, above: u32, under: bool) -> Option<ProfileSlot> {
    profile_slot_in(&servers, &folded, &id, above, under)
}

/// [`profile_slot`] while dragging a row over the same list of saved profiles.
pub fn profile_slot_in(servers: &[SavedServer], folded: &[String], id: &str, above: u32, under: bool) -> Option<ProfileSlot> {
    servers.iter().find(|s| s.id == id)?;
    let all = crate::settings::profile_rows(servers, folded);
    Some(slot_in(servers, folded, &all, id, above as usize, under))
}

fn slot_in(servers: &[SavedServer], folded: &[String], all: &[ProfileRow], id: &str, above: usize, under: bool) -> ProfileSlot {
    let moves = |r: &&ProfileRow| r.id != id && r.group.as_deref() != Some(id);
    let rows: Vec<&ProfileRow> = all.iter().filter(moves).collect();
    let above = above.min(rows.len());
    let (over, below) = (above.checked_sub(1).map(|at| rows[at]), rows.get(above).copied());
    let out = under && below.is_none();
    let slot = |to, at: usize| ProfileSlot { to, at: at as u32 };
    // Where it is: its group's row, or its own among the listed, whatever the rows around it would say.
    let home = all.iter().take_while(|r| r.id != id).filter(moves).count();
    let here = all.iter().find(|r| r.id == id).filter(|_| above == home && !out);
    // The folder a row is in or opens: a member's group, or an open group's own row.
    let folder = |r: &ProfileRow| r.group.clone().or_else(|| servers.iter().any(|g| g.id == r.id && g.is_group() && !folded.contains(&g.id)).then(|| r.id.clone()));
    let inside = match here {
        Some(row) => row.group.clone(),
        None if !groupable(servers, id) || out => None,
        None => below.and_then(|b| b.group.clone()).or_else(|| over.and_then(folder)),
    };
    if let Some(group) = inside {
        return slot(ProfilePlace::Group { before: below.filter(|b| b.group.as_ref() == Some(&group)).map(|b| b.id.clone()), group }, above);
    }
    let at = above + rows[above..].iter().take_while(|r| r.group.is_some()).count();
    slot(ProfilePlace::Alone { before: rows.get(at).map(|r| r.id.clone()) }, at)
}

/// Where saved profile `id`, dragged `by` rows (down +) on the profiles page with the folders `folded` shut,
/// or moved `by` rows with keys, goes ([`profile_slot`]): past the last row, out of the last folder. None
/// where that is where it stands.
pub fn profile_moved_by(servers: &[SavedServer], folded: &[String], id: &str, by: i32) -> Option<ProfilePlace> {
    let rows = crate::settings::profile_rows(servers, folded);
    let home = rows.iter().position(|r| r.id == id)?;
    let to = (home as i32 + by).clamp(0, rows.len() as i32 - 1) as usize;
    // The rows over it there, which a group held carries its members past.
    let others = |rows: &[ProfileRow]| rows.iter().filter(|r| r.id != id && r.group.as_deref() != Some(id)).count();
    let above = if by > 0 { others(&rows[..=to]) } else { others(&rows[..to]) };
    // Only a move past the last row goes under the list, out of the last folder.
    let under = by > 0 && home as i32 + by >= rows.len() as i32;
    let slot = |above, under| slot_in(servers, folded, &rows, id, above, under).to;
    let to = slot(above, under);
    (to != slot(others(&rows[..home]), false)).then_some(to)
}

/// Every request a profile's provider has nowhere to send: not an I/O failure, so a write is dropped,
/// not queued.
pub fn nowhere(what: &str) -> NetError {
    NetError::Api { code: 0, reason: format!("this profile has no {what}") }
}

/// A cover's URL at `size` px (`{size}` in it filled in).
pub(crate) fn sized(cover: &str, size: u32) -> String {
    crate::covers::own_address(cover, size).unwrap_or_else(|| cover.to_string())
}

/// Where song `id` of a provider whose songs resolve where they open streams from at quality `q`: an
/// address of `scheme`, its bit rate and the song; the bytes are kept by song and bit rate.
pub(crate) fn resolved_stream(scheme: &str, id: &str, q: &StreamQuality) -> Stream {
    Stream { url: format!("{scheme}{}/{id}", q.bit_rate), quality: q.bit_rate.to_string() }
}

/// The bit rate (0: as it is) and song of a [`resolved_stream`] address of `scheme`.
pub(crate) fn resolved_song(scheme: &str, address: &str) -> Option<(u32, String)> {
    let (kbps, id) = address.strip_prefix(scheme)?.split_once('/')?;
    Some((kbps.parse().ok()?, id.to_string()))
}

/// The provider a core has, and the kind it was made for.
pub(crate) struct Installed {
    pub(crate) kind: ServerKind,
    pub(crate) provider: Arc<dyn Provider>,
    /// A jam guest's: its host's provider, not `kind`'s.
    pub(crate) hosted: bool,
}

impl Default for Installed {
    fn default() -> Self {
        Installed { kind: ServerKind::Subsonic, provider: Arc::new(subsonic::Subsonic::default()), hosted: false }
    }
}

impl Core {
    /// Another client may have reopened the same profile. Check the owner and
    /// read the rows in one SQLite snapshot, even for a multi-step FTS search.
    pub(crate) fn read_index<T: Default>(&self, read: impl FnOnce(&rusqlite::Connection) -> crate::Result<T>) -> crate::Result<T> {
        let (mut read, mut found) = (Some(read), None);
        self.read_snapshot(&mut |c| {
            if let Some(read) = read.take() {
                found = Some(read(c)?);
            }
            Ok(())
        })?;
        Ok(found.unwrap_or_default())
    }

    /// Share the snapshot and owner check across result types. Skip the read for another account's index.
    fn read_snapshot(&self, read: &mut dyn FnMut(&rusqlite::Connection) -> crate::Result<()>) -> crate::Result<()> {
        let provider = self.provider();
        if !provider.snapshot_index() {
            return read(&self.db.lock());
        }
        let Some((server, scope)) = provider.snapshot_account().filter(|_| self.rules.read().indexed) else { return Ok(()) };
        let mut c = self.db.lock();
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
        if crate::db::kv_get(&tx, "server")? != Some(server) || crate::db::kv_get(&tx, PLUGIN_SCOPE)? != Some(scope) {
            return Ok(());
        }
        read(&tx)
    }

    /// Whether the offline index was filled whole from a source that says what state its library is in.
    pub(crate) fn index_synced(&self) -> bool {
        self.read_index(|c| Ok(crate::db::kv_get(c, SYNCED_STATE)?.is_some())).unwrap_or(false)
    }

    /// Whether the offline index holds the whole library: every source's, filled once at least.
    pub(crate) fn index_whole(&self) -> bool {
        let filled = |c: &Core| c.rules().indexed && c.index_synced();
        let others = self.others();
        (self.is_group() || filled(self)) && others.iter().all(|(_, c)| filled(&c.core)) && !(self.is_group() && others.is_empty())
    }

    /// Whether the offline index holds the albums' release dates.
    pub(crate) fn index_dated(&self) -> bool {
        self.kv_get(SYNCED_DATES).is_some()
    }

    /// What every cover address of this core's source starts with, the cover's id and size appended
    /// ([`crate::covers::cover_rules`]); None when the core makes each one ([`Core::cover_address`]).
    pub(crate) fn cover_prefix(&self) -> Option<String> {
        self.provider().cover_prefix(self)
    }

    /// Remote control and jams go over the LAN alone, never a server's relay: the profile has no
    /// Subsonic server ([`Provider::subsonic_api`]), or it plays from several sources, which no one
    /// server has.
    pub(crate) fn lan_only(&self) -> bool {
        !self.provider().subsonic_api() || !self.sources.read().is_empty()
    }

    /// The provider of the profile in use.
    pub(crate) fn provider(&self) -> Arc<dyn Provider> {
        self.provider.read().provider.clone()
    }

    /// Makes `provider` the profile's, for `kind`.
    pub(crate) fn install(&self, kind: ServerKind, provider: Arc<dyn Provider>) {
        *self.provider.write() = Installed { kind, provider, hosted: false };
    }

    pub(crate) fn owns_local_files(&self) -> bool {
        let provider = self.provider.read();
        provider.kind == ServerKind::Local && !provider.hosted
    }

    pub(crate) fn paired_files(&self) -> bool {
        let provider = self.provider.read();
        provider.kind == ServerKind::Local && provider.hosted && !self.rules.read().asks
    }

    /// Makes `kind`'s provider the profile's, unless it is already: its state (a session, streams
    /// resolved) lasts as long as the profile. A jam host's answering for `kind` is not it.
    pub(crate) fn install_kind(&self, kind: ServerKind) -> nori_model::Result<Arc<dyn Provider>> {
        {
            let installed = self.provider.read();
            if installed.kind == kind && !installed.hosted {
                return Ok(installed.provider.clone());
            }
        }
        let provider = self.kinds.read().provider(&kind).ok_or_else(|| crate::CoreError::NoProvider { kind: kind.id().to_string() })?;
        self.install(kind, provider.clone());
        Ok(provider)
    }
}

/// What a profile's library waits for ([`Core::library_waits`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum LibraryWait {
    /// The device whose files it reads, which offers them no more.
    Owner,
    /// The jam's host, or an admin, to let this guest in.
    Host,
    /// A profile to be added: a visitor has none, and plays what a shared link carries.
    Profile,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    /// Points the core at saved `profile` through its kind's provider; a jam's guest profile, of
    /// whatever kind, through its host ([`hosted::HostedProvider`]). Clears the library when the profile
    /// now names another server, user or kind.
    pub fn configure_profile(&self, profile: SavedServer) -> nori_model::Result<()> {
        let lan = nori_remote::lan::guest_secret(&profile.api_key).map(str::to_string);
        let room = nori_remote::is_guest_key(&profile.api_key) && matches!(nori_remote::parse_invite(&profile.url), Some(nori_remote::Invite::Sync { .. }));
        let files = profile.kind == ServerKind::Local && nori_sync::imported_files(&self.session.settings, &profile.id);
        let provider = if lan.is_some() || room || files {
            *self.lan_jam.write() = lan.map(|secret| (profile.url.clone(), secret));
            let provider: Arc<dyn Provider> = Arc::new(hosted::HostedProvider { kind: profile.kind.clone(), files, cover_scope: nori_remote::new_id(), likes: Default::default() });
            *self.provider.write() = Installed { kind: profile.kind.clone(), provider: provider.clone(), hosted: true };
            provider
        } else {
            let provider = self.install_kind(profile.kind.clone())?;
            *self.lan_jam.write() = None;
            provider
        };
        self.visitor.store(nori_remote::is_visitor_key(&profile.api_key), std::sync::atomic::Ordering::Release);
        provider.configure(self, &profile)?;
        self.session.report_skips(provider.reports_skips());
        self.load_favorites_here()
    }

    /// What the open profile's library waits for, if anything. Its pages say so and read nothing until then.
    pub fn library_waits(&self) -> Option<LibraryWait> {
        if self.visitor.load(std::sync::atomic::Ordering::Acquire) {
            return Some(LibraryWait::Profile);
        }
        let remote = self.remote.lock().upgrade();
        if self.paired_files() {
            // The same announcements as a read goes by, without a network probe.
            return (!remote.is_some_and(|r| r.library_available(&None))).then_some(LibraryWait::Owner);
        }
        remote.is_some_and(|r| r.outside()).then_some(LibraryWait::Host)
    }

    /// What the profile plays from.
    pub fn kind(&self) -> ServerKind {
        self.provider.read().kind.clone()
    }

    /// The kinds of profile it opens: [`Kinds::builtin`] until a client with plugins gives it its own.
    pub fn use_kinds(&self, kinds: Arc<Kinds>) {
        #[cfg(feature = "plugins")]
        if let Some(p) = &kinds.plugins {
            // What plugins are handed of a song is the profile's record of it.
            let session = Arc::downgrade(&self.session);
            p.set_songs(Arc::new(move |id: &nori_model::ItemKey| session.upgrade()?.song(id)));
            self.session.planner.set_mixing(Some(p.mixing()));
        }
        self.session.use_deciders(kinds.deciders());
        self.session.scrobble_to(kinds.scrobbles());
        *self.kinds.write() = kinds;
    }

}

impl Client {
    /// Asks the providers of `profiles` ([`nori_sync::Syncing::unnamed_accounts`]) whose accounts they are
    /// signed in to and tells `sync`, which makes one of the profiles two devices each had of an account.
    /// One that is not open and has connections of its own (a proxy, Wi-Fi only) is asked once it is open.
    pub(crate) async fn name_accounts(&self, sync: &nori_sync::Syncing, profiles: Vec<SavedServer>) {
        for p in profiles {
            let account = if p.kind == ServerKind::Jellyfin {
                // A password login may have replaced the saved session before the client reopens.
                // Reading its identity locally works for Wi-Fi only and proxied profiles too.
                jellyfin::profile_account(&p)
            } else if p.id == self.core.id {
                self.account_id().await
            } else if let Some(source) = self.core.source(&p.id) {
                source.account_id().await
            } else if p.proxy.is_some() || p.wifi_only {
                None
            } else {
                let kinds = self.core.kinds.read().clone();
                match kinds.provider(&p.kind) {
                    Some(provider) => provider.account_id_of(&p, self.transport.clone()).await,
                    None => None,
                }
            };
            if let Some(account) = account {
                sync.account_named(p.id, account, Some(p.user).filter(|u| !u.is_empty()));
            }
        }
    }

    /// The file on this device song `id` plays from, its source's or its local copy's
    /// ([`crate::copies`]); None for a song that streams.
    pub fn file_of(&self, id: &crate::ItemKey) -> Option<local::SongFile> {
        // A paired library offers a file opener for every id. Public links stream directly.
        if nori_model::is_shared(&id.id) {
            return None;
        }
        self.source_file(id).or_else(|| self.copy_file(id))
    }

    /// The file song `id`'s source plays it from.
    pub(crate) fn source_file(&self, id: &crate::ItemKey) -> Option<local::SongFile> {
        self.in_song_source(id, |c| c.core.provider().file(c, &id.id)).flatten()
    }

    /// What opens the profile's stream addresses at the URLs they are served at; None when they are
    /// URLs already.
    pub fn stream_resolver(self: &Arc<Self>) -> Option<Arc<dyn ResolveStream>> {
        self.resolvers()
    }

    /// Whether the offline index is being filled ([`Client::sync_library`], [`Client::sync_automatic`]).
    pub fn syncing(&self) -> bool {
        self.syncing.load(std::sync::atomic::Ordering::Acquire)
    }

    async fn sync_due_now(&self, asked: bool) -> bool {
        if self.syncing() {
            return false;
        }
        let rescans = self.core.any_rescans();
        if rescans && !asked {
            return true;
        }
        let network = self.transport.network();
        if !asked && network == crate::transport::Network::Offline {
            return false;
        }
        let metered = !asked && network == crate::transport::Network::Metered;
        let now = self.core.session.index_doubted() || asked;
        let others = self.core.scan_sources();
        let own = std::iter::once(self).filter(|_| !self.core.is_group());
        let mut indexed = Vec::new();
        for c in own.chain(others.iter().map(|(_, c)| &**c)) {
            // A cold open or a canceled identity switch may still need fresh rules.
            let provider = c.core.provider();
            if provider.snapshot_index() {
                provider.rules_settled(c).await;
            }
            if c.core.rules().indexed {
                indexed.push(c);
            }
        }
        // On mobile data only a first sync, of no more songs than [`FIRST_ON_MOBILE`]: until it ran, every
        // page waits for the server.
        let asks = indexed.iter().filter(|c| !metered || !c.core.index_synced()).map(|c| async move {
            // Pull-to-refresh can still read Jellyfin pages if the newest-song probe fails.
            let changed = if asked && c.core.kind() == ServerKind::Jellyfin {
                c.sync_wanted.store(true, std::sync::atomic::Ordering::Relaxed);
                c.sync_whole.store(true, std::sync::atomic::Ordering::Relaxed);
                true
            } else {
                c.library_changed(now).await
            };
            (changed, !changed || !metered || c.first_sync_is_small().await)
        });
        let answers = futures_util::future::join_all(asks).await;
        let changed = answers.iter().any(|(changed, _)| *changed) && answers.iter().all(|(_, small)| *small);
        if !changed && !metered {
            for c in &indexed {
                c.index_playlists_daily().await;
                c.index_release_dates().await;
                c.learn_for_discover().await;
            }
        }
        self.sync_asked.store(asked, std::sync::atomic::Ordering::Relaxed);
        changed || rescans
    }

    async fn sync_sources(&self, scan: Scan) -> NetResult<crate::IngestStats> {
        struct Syncing<'a>(&'a Client);
        impl Drop for Syncing<'_> {
            fn drop(&mut self) {
                self.0.syncing.store(false, std::sync::atomic::Ordering::Release);
                // What a plugin's shelf names that was not here may be now.
                self.0.core.shelves_answered.lock().clear();
            }
        }
        self.syncing.store(true, std::sync::atomic::Ordering::Release);
        let _syncing = Syncing(self);
        let others = self.core.scan_sources();
        if others.is_empty() {
            return self.sync_source(scan == Scan::All).await;
        }
        let visible = self.core.others();
        let _import = if self.core.is_group() { crate::copies::capture(&visible) } else { None };
        let mut total = crate::IngestStats::default();
        let mut synced = false;
        let mut err = None;
        let add = |total: &mut crate::IngestStats, s: crate::IngestStats| {
            total.artists += s.artists;
            total.albums += s.albums;
            total.songs += s.songs;
            total.skipped_files += s.skipped_files;
            total.pictures_failed += s.pictures_failed;
        };
        let doubted = scan == Scan::Changed && self.core.session.index_doubted();
        let own = std::iter::once(self).filter(|c| !c.core.is_group());
        for c in own.chain(others.iter().map(|(_, c)| &**c)) {
            let r = c.core.rules();
            if !r.indexed && !r.rescans {
                continue;
            }
            if !r.rescans {
                match scan {
                    Scan::Files => continue,
                    Scan::Due if c.index_current() && c.core.has_indexed_song()? && !c.sync_wanted.load(std::sync::atomic::Ordering::Relaxed) => continue,
                    Scan::Changed if c.index_current() && c.core.has_indexed_song()? && !c.library_changed(doubted).await => {
                        c.index_playlists_daily().await;
                        c.index_release_dates().await;
                        c.learn_for_discover().await;
                        continue;
                    }
                    Scan::Metered if c.core.index_synced() || !c.library_changed(false).await || !c.first_sync_is_small().await => continue,
                    _ => {}
                }
            }
            match c.sync_source(scan == Scan::All).await {
                Ok(s) => {
                    add(&mut total, s);
                    synced = true;
                    // A server's is learned with the next daily look, which makes nobody wait; files have none.
                    if r.rescans {
                        c.learn_for_discover().await;
                    }
                }
                Err(e) => {
                    err.get_or_insert(e);
                }
            }
        }
        if synced {
            self.match_copies_again();
            if self.core.is_group() {
                let size = self.core.index_size()?;
                total = crate::IngestStats { skipped_files: total.skipped_files, pictures_failed: total.pictures_failed, ..size };
            }
        }
        match (synced, err) {
            (true, _) => Ok(total),
            (false, Some(e)) => Err(e),
            (false, None) if scan == Scan::Metered => Ok(self.core.index_size()?),
            (false, None) => self.sync_source(scan == Scan::All).await,
        }
    }

    /// [`Provider::sync`] of this client's own source; the library's state read before it is kept once it
    /// succeeds, for [`Client::sync_due`] to compare with. Reads only what changed where the source can
    /// tell, unless `whole`.
    async fn sync_source(&self, mut whole: bool) -> NetResult<crate::IngestStats> {
        // sync_due skips a running sync. If the selection changed meanwhile, finish the job
        // here, even if the user switched back to the original folders between pages.
        loop {
            let revision = self.folder_revision.load(std::sync::atomic::Ordering::Acquire);
            let result = self.sync_selection(whole, revision).await;
            if revision == self.folder_revision.load(std::sync::atomic::Ordering::Acquire) {
                return result;
            }
            // Pages already written may belong to another selection. If the retry is
            // interrupted, even a return to the original folders needs a fresh walk.
            crate::db::kv_delete(&self.core.db.lock(), SYNCED_STATE)?;
            whole = true;
        }
    }

    async fn sync_selection(&self, whole: bool, revision: u32) -> NetResult<crate::IngestStats> {
        let provider = self.core.provider();
        let before = if provider.snapshot_index() { None } else { provider.library_state(self).await.ok().flatten() };
        let folders = self.folders_named();
        // Its pages go into the index as they come: one of other folders is of neither until it is whole.
        if !provider.snapshot_index() && self.core.index_synced() && !self.index_current() {
            crate::db::kv_delete(&self.core.db.lock(), SYNCED_STATE)?;
        }
        // First: a few requests, where the songs may take minutes.
        if let Err(e) = self.index_playlists().await {
            crate::alog::info(&format!("offline index: a playlist could not be kept: {e}"));
        }
        if !whole && self.sync_changed(before.as_ref()).await {
            self.sync_wanted.store(false, std::sync::atomic::Ordering::Relaxed);
            return Ok(self.core.index_size()?);
        }
        // A change during the playlist or incremental read already calls for a restart.
        if revision != self.folder_revision.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(self.core.index_size()?);
        }
        let synced = match provider.sync(self).await {
            Ok(stats) => stats,
            Err(error) => {
                // A failed refresh can leave a partial index. Retry the state check
                // on the next resume even if we just asked the server.
                let _ = crate::db::kv_delete(&self.core.db.lock(), STATE_CHECKED);
                return Err(error);
            }
        };
        if revision != self.folder_revision.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(synced);
        }
        if let Some(state) = before.as_ref().and_then(LibraryState::text) {
            self.core.kv_put(SYNCED_STATE, &state);
            self.core.kv_put(SYNCED_FOLDERS, &folders);
            match self.lists_as_indexed().await {
                Ok(same) => self.core.kv_put(SYNCED_ALBUMS, if same { "1" } else { "0" }),
                Err(_) => crate::db::kv_delete(&self.core.db.lock(), SYNCED_ALBUMS)?,
            }
            self.core.kv_put(SYNCED_DATES, "1");
            self.core.kv_put(SYNCED_AT, &crate::db::now_ms().to_string());
        }
        self.sync_wanted.store(false, std::sync::atomic::Ordering::Relaxed);
        self.sync_whole.store(false, std::sync::atomic::Ordering::Relaxed);
        Ok(synced)
    }

    /// Whether the index now holds the library as it is `now` by reading what changed since its last sync alone
    /// ([`Provider::sync_changed`]). Not once a full sync is due ([`RESCANNED_KEPT_MS`]), nor where the
    /// source's scan did not move, as nothing would tell later that one is.
    async fn sync_changed(&self, now: Option<&LibraryState>) -> bool {
        let Some(LibraryState::At { holds, scanned }) = now else { return false };
        let Some(synced) = self.core.kv_get(SYNCED_STATE).filter(|_| self.index_current()) else { return false };
        let Some((_, read)) = synced.split_once('\n') else { return false };
        let kept = self.core.kv_get(SYNCED_AT).and_then(|t| t.parse::<i64>().ok()).map(|t| crate::db::now_ms() - t);
        if read == scanned || !kept.is_some_and(|ms| (0..RESCANNED_KEPT_MS).contains(&ms)) || self.sync_whole.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        match self.core.provider().sync_changed(self, holds).await {
            Ok(changed) => {
                if changed {
                    self.core.kv_put(SYNCED_STATE, &format!("{holds}\n{read}"));
                }
                changed
            }
            Err(e) => {
                crate::alog::info(&format!("offline index: what changed could not be read alone: {e}"));
                false
            }
        }
    }

    /// Fills in the release dates of an index synced before it kept them, once, where nothing else has the
    /// library read again: from the source's list of albums, 500 a request, and none of the songs.
    async fn index_release_dates(&self) {
        if self.core.index_dated() || !self.index_current() {
            return;
        }
        let mut seen = std::collections::HashSet::new();
        loop {
            let read = Read::AlbumList { kind: crate::browse::AlbumSort::ByName, size: 500, offset: seen.len() as i32, genre: None };
            // Reading a page indexes it.
            let albums = match self.read_now_parts(read, None).await {
                Ok(page) => page.albums(),
                Err(e) => return crate::alog::info(&format!("offline index: the release dates wait for the next check: {e}")),
            };
            let before = seen.len();
            seen.extend(albums.into_iter().map(|a| a.id));
            // The end, or a server that ignores the offset. A short page may be all a server gives at once.
            if seen.len() == before {
                break;
            }
        }
        self.core.kv_put(SYNCED_DATES, "1");
    }

    /// Whether the source lists as many albums as the index now holds: a server's search, which a sync reads,
    /// need not find all of what its album pages show. One small request: the last of them, and none after it.
    pub(crate) async fn lists_as_indexed(&self) -> NetResult<bool> {
        let albums = self.core.index_size()?.albums as i32;
        if albums == 0 || !self.core.rules().indexed {
            return Ok(false);
        }
        if self.core.provider().sync_lists_all_albums() {
            return Ok(true);
        }
        let last = Read::AlbumList { kind: crate::browse::AlbumSort::ByName, size: 2, offset: albums - 1, genre: None };
        Ok(self.read_now_parts(last, None).await?.albums().len() == 1)
    }

    /// The music folders the profile reads, the same for the same ones in any order.
    fn folders_named(&self) -> String {
        let profile = self.profile.read();
        let mut ids: Vec<_> = profile.music_folder_ids.iter().map(String::as_str).collect();
        ids.sort_unstable();
        ids.join("\n")
    }

    /// Whether the offline index was filled whole ([`Core::index_synced`]) from the music folders the
    /// profile reads now.
    pub(crate) fn index_current(&self) -> bool {
        self.core.index_synced() && self.core.kv_get(SYNCED_FOLDERS).unwrap_or_default() == self.folders_named()
    }

    /// Whether the index holds the library's albums as the server lists them. A sync by a version before
    /// [`SYNCED_ALBUMS`] says nothing of it: it does where about as many songs as the server counted are here.
    pub(crate) fn index_lists_albums(&self) -> bool {
        if !self.index_current() {
            return false;
        }
        match self.core.kv_get(SYNCED_ALBUMS) {
            Some(any) => any == "1",
            None => {
                let counted = self.core.kv_get(SYNCED_STATE).and_then(|s| s.split(' ').next()?.parse::<u64>().ok()).unwrap_or(0);
                self.core.index_size().is_ok_and(|size| size.albums > 0 && u64::from(size.songs) * 10 >= counted * 9)
            }
        }
    }

    /// Whether the source holds few enough songs to read them all on mobile data; false where it doesn't say.
    async fn first_sync_is_small(&self) -> bool {
        let Ok(Some(LibraryState::At { holds, .. })) = self.core.provider().library_state(self).await else { return false };
        holds.split(' ').next().and_then(|n| n.parse::<u32>().ok()).is_some_and(|songs| songs <= FIRST_ON_MOBILE)
    }

    /// Whether this client's own source says its library is not what the index last synced. Asked at
    /// most once per [`STATE_CHECK_EVERY_MS`] unless `now`, or while the index was never filled whole (a
    /// first sync the app was closed in).
    async fn library_changed(&self, now: bool) -> bool {
        let at = |key: &str| self.core.kv_get(key).and_then(|t| t.parse::<i64>().ok());
        // A summary from other folders or from before an interrupted walk cannot rule out changes.
        let synced = self.core.kv_get(SYNCED_STATE).filter(|_| self.index_current()).zip(at(SYNCED_AT));
        if !now && synced.is_some() && at(STATE_CHECKED).is_some_and(|t| crate::db::now_ms() - t < STATE_CHECK_EVERY_MS) {
            return false;
        }
        let Ok(Some(state @ LibraryState::At { .. })) = self.core.provider().library_state(self).await else { return false };
        self.core.kv_put(STATE_CHECKED, &crate::db::now_ms().to_string());
        let (Some(text), LibraryState::At { holds, scanned }) = (state.text(), &state) else { return false };
        let changed = match synced {
            // gonic can change song IDs on a same-disk move without changing either
            // the count or newest album. Recheck an old index on a refresh or playback
            // failure without turning every background check into a daily walk.
            Some((synced, at)) if now && synced == text && scanned.is_empty() && self.core.kind() == ServerKind::Subsonic => {
                self.transport.network() != crate::transport::Network::Metered && crate::db::now_ms() - at >= RESCANNED_KEPT_MS
            }
            // Jellyfin has no scan revision. Even an identical count and newest song can
            // hide edits to older tracks. Use the daily or explicitly requested walk below.
            Some((synced, _)) if synced == text && self.core.kind() != ServerKind::Jellyfin => false,
            // Only its scan moved: read again once a day, or when a song would not play.
            Some((synced, at)) if !now && synced.split('\n').next() == Some(holds.as_str()) => crate::db::now_ms() - at >= RESCANNED_KEPT_MS,
            _ => true,
        };
        if changed {
            self.sync_wanted.store(true, std::sync::atomic::Ordering::Relaxed);
            self.sync_whole.fetch_or(now, std::sync::atomic::Ordering::Relaxed);
        }
        changed
    }
}

impl Client {
    fn signed_in(&self, result: SignInResult) -> SignInResult {
        if matches!(result, SignInResult::SignedIn { .. }) {
            if let Err(e) = self.core.saved_drop() {
                crate::alog::info(&format!("sign in: the saved pages could not be dropped: {e}"));
            }
        }
        result
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// Resolves a provider address for a platform's download worker. May block on the provider.
    pub fn resolve_stream_url(self: Arc<Self>, address: String, from: u64) -> NetResult<String> {
        match self.stream_resolver().and_then(|r| r.resolve_rest(&address, from)) {
            Some(url) => url,
            None => Ok(address),
        }
    }

    /// Fills the offline index from the profile's source (and any other indexed sources it merges); what it holds after.
    pub async fn sync_library(&self) -> NetResult<crate::IngestStats> {
        nori_tasks::background(self.sync_sources(Scan::All)).await
    }

    /// An automatic scan of device files must not force a full sync of every server in the group.
    /// Without files, or once the user asked, the caller has already checked the servers with sync_due: those
    /// that changed are read.
    pub async fn sync_automatic(&self, offline: bool) -> NetResult<crate::IngestStats> {
        let asked = self.sync_asked.swap(false, std::sync::atomic::Ordering::Relaxed);
        let network = self.transport.network();
        let scan = if asked && !offline {
            Scan::Due
        } else if !offline && network == crate::transport::Network::Metered {
            Scan::Metered
        } else if !self.core.any_rescans() {
            Scan::Due
        } else if offline || network == crate::transport::Network::Offline {
            Scan::Files
        } else {
            Scan::Changed
        };
        nori_tasks::background(self.sync_sources(scan)).await
    }

    /// Whether the offline index should be synced now: a library of files to read again, or a source
    /// whose library changed since the index's last sync (a song added, removed or moved). A source is
    /// asked at most once an hour, at once after a song would not play from its source; one still
    /// scanning is asked again next time. On a metered network a changed library waits; one of a size for it
    /// that was never synced does not.
    pub async fn sync_due(&self) -> bool {
        self.sync_due_now(false).await
    }

    /// [`Client::sync_due`] as the user asks for what is new (a pull on Home): every source is asked now,
    /// on any network.
    pub async fn sync_asked(&self) -> bool {
        self.sync_due_now(true).await
    }

    /// How far the library's sync running is ([`Client::sync_library`]); None when none runs, or it
    /// cannot say.
    pub fn sync_progress(&self) -> Option<local::SyncProgress> {
        self.core.provider().sync_progress().or_else(|| self.core.all_sources().into_iter().find_map(|(_, c)| c.sync_progress()))
    }

    /// Signs the profile's account in with `answer` (a sign-in page's cookies, or what was pasted, a whole
    /// copied request included). Anything but success leaves the account as it was.
    pub async fn sign_in(&self, answer: String) -> SignInResult {
        self.signed_in(self.core.provider().sign_in(self, pasted::sign_in_answer(&answer)).await)
    }

    /// Signs the profile's account out here (a browser's session is not ended); the account's pages saved
    /// on disk go.
    pub fn sign_out(&self) {
        self.core.provider().sign_out(self);
        if let Err(e) = self.core.saved_drop() {
            crate::alog::info(&format!("sign out: the saved pages could not be dropped: {e}"));
        }
    }

    /// Where the profile's account stands.
    pub fn account(&self) -> AccountState {
        self.core.provider().account(self)
    }

    /// The account's session ended and the client reminds to sign in again at start.
    pub fn reminds_to_sign_in(&self) -> bool {
        self.core.provider().reminds_to_sign_in(self)
    }

    /// No reminder until the account is signed in, and its session ends, again.
    pub fn stop_reminding(&self) {
        self.core.provider().stop_reminding(self)
    }

    /// The signed-in account's picture as it acts now (its chosen identity's), for the profile to keep
    /// ([`crate::settings::SavedServer::picture`]); None while signed out or when it has none.
    pub async fn account_picture(&self) -> Option<String> {
        self.core.provider().account_picture(self).await
    }

    /// The signed-in account's stable identifier, for profile sync to check a sign-in here against
    /// the account the profile syncs with (`nori_sync::Session::signed_in`); None while signed out,
    /// or when the source names none.
    pub async fn account_id(&self) -> Option<String> {
        self.core.provider().account_id(self).await
    }

    /// Identify sessions from before pairing, even when remote control is off. Each newly opened
    /// profile replaces the previous client's provider connections.
    pub fn identify_synced_accounts(self: Arc<Self>, sync: Arc<nori_sync::Syncing>) {
        let client = Arc::downgrade(&self);
        sync.on_accounts(move |sync| {
            let client = client.clone();
            Box::pin(async move {
                if let Some(client) = client.upgrade() {
                    client.name_accounts(&sync, sync.unnamed_accounts()).await;
                }
            })
        });
    }

    /// Profile sync's word on a sign-in here, as `name`, to saved profile `profile`: it is accepted only
    /// for the account the profile syncs with, and another account is signed out again at once, its
    /// refusal naming the account to sign in to.
    pub async fn synced_sign_in(&self, sync: Arc<nori_sync::Syncing>, profile: String, name: String) -> nori_sync::SignInCheck {
        let check = sync.signed_in(profile, self.account_id().await, Some(name));
        if matches!(check, nori_sync::SignInCheck::OtherAccount { .. }) {
            self.sign_out();
        }
        check
    }

    /// Waits for the rules of the profile and its other sources whose providers gave none in time as they
    /// opened ([`Provider::rules_settled`]); whether the profile's rules changed.
    pub async fn rules_settled(&self) -> bool {
        let before = self.core.rules();
        self.core.provider().rules_settled(self).await;
        let members = self.core.all_sources();
        for (_, source) in &members {
            source.core.provider().rules_settled(source).await;
        }
        // A member's own account call can already have changed its rules before we get here.
        if !members.is_empty() {
            // The profile's temporary source table also decides whose songs Home mixes can draw.
            // An account or even the member client itself can have changed during the wait.
            for (id, source) in self.core.others() {
                if let Err(e) = crate::db::source_read(&self.core.db.lock(), &id, source.core.rules().mixes) {
                    crate::alog::info(&format!("updating the group's mix sources: {e}"));
                }
            }
            self.core.members_ruled();
        }
        self.core.rules() != before
    }

    /// Those the signed-in account may act as, the account's own first, the one it acts as chosen.
    pub async fn identities(&self) -> NetResult<Vec<Identity>> {
        self.core.provider().identities(self).await
    }

    /// Acts as [`Client::identities`]' entry `index` from now on. What was kept of the library and the
    /// session's hearts were another's, so they go; the rules are asked anew.
    pub async fn choose_identity(&self, index: u32) -> NetResult<()> {
        self.core.provider().choose_identity(self, index).await?;
        self.core.evict_with_home("")?;
        Ok(())
    }
}

/// The version of `needed` to install from `offers`: the newest its repo offers, signed by its key when it
/// was signed; none for a plugin installed from a file.
#[cfg(feature = "plugins")]
fn needed_version<'a>(offers: &'a [nori_plugins::Offer], needed: &nori_sync::NeededPlugin) -> Option<&'a nori_plugins::Version> {
    let offer = offers.iter().find(|o| o.id == needed.id && Some(&o.repo.url) == needed.repo.as_ref())?;
    offer.versions.iter().find(|v| needed.key.is_none() || v.key == needed.key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "plugins")]
    #[test]
    fn a_needed_plugin_installs_from_its_own_repo_signed_as_it_was() {
        let version = |repo: &str, v: &str, key: Option<&str>| nori_plugins::Version { repo: repo.into(), version: v.into(), released: None, url: String::new(), sha256: String::new(), key: key.map(str::to_string), signature: None };
        let offer = |repo: &str, versions| nori_plugins::Offer {
            repo: nori_plugins::Repo { url: repo.into(), official: false, name: None }, id: "yt".into(), name: "YT".into(), about: None, source: None, readme: None, icon: None,
            points: vec![], category: nori_plugins::Category::Service, versions, installed: None, state: nori_plugins::OfferState::New,
        };
        let offers = [
            offer("https://fork.example", vec![version("https://fork.example", "9.0.0", Some("theirs"))]),
            offer("https://repo.example", vec![version("https://repo.example", "2.0.0", Some("new key")), version("https://repo.example", "1.0.0", Some("k"))]),
        ];
        let needed = |repo: Option<&str>, key: Option<&str>| nori_sync::NeededPlugin { id: "yt".into(), repo: repo.map(str::to_string), key: key.map(str::to_string), name: None };
        let picked = |n| needed_version(&offers, &n).map(|v| (v.repo.as_str(), v.version.as_str()));
        assert_eq!(picked(needed(Some("https://repo.example"), Some("k"))), Some(("https://repo.example", "1.0.0")), "its repo, its key: not the fork, not another key");
        assert_eq!(picked(needed(Some("https://repo.example"), None)), Some(("https://repo.example", "2.0.0")), "unsigned there: the newest");
        assert_eq!(picked(needed(None, None)), None, "installed from a file");
        assert_eq!(picked(needed(Some("https://elsewhere.example"), None)), None);
    }

    fn info(fields: Vec<FieldSpec>, sign_in: Vec<SignIn>) -> ProviderInfo {
        ProviderInfo { kind: ServerKind::Subsonic, fields, sign_in, identities: None, sign_in_copy: SignInCopy::Copied }
    }

    fn web() -> SignIn {
        SignIn::WebPage { start_url: "https://a.example".into() }
    }

    #[test]
    fn a_device_without_plugins_plays_servers_and_copies_their_sign_ins() {
        let here = Kinds::builtin().sync_here(Default::default());
        assert_eq!((here.plays, here.copied, here.plugins), (nori_sync::Plays::Servers, vec!["subsonic".to_string()], vec![]));
    }

    #[test]
    fn the_first_step_follows_the_fields_and_the_sign_in() {
        let field = |what, advanced| FieldSpec { what, advanced };
        let (address, name) = (FormField::Address, FormField::Name);
        for (fields, sign_in, step, why) in [
            (vec![field(address, false)], vec![web()], FirstStep::Form, "fields to fill"),
            (vec![field(address, true)], vec![web()], FirstStep::Account, "advanced fields don't make a form"),
            (vec![field(name, false)], vec![web()], FirstStep::Account, "a name alone is nothing to ask"),
            (vec![field(name, false)], Vec::new(), FirstStep::AddNow, "a name alone, and no account"),
            (Vec::new(), vec![SignIn::Paste], FirstStep::AddNow, "no page to go to"),
            (Vec::new(), vec![SignIn::Paste, web()], FirstStep::AddNow, "the page isn't offered first"),
            (vec![field(name, false)], vec![SignIn::Code, web()], FirstStep::Account, "a code is signed in with elsewhere too"),
            (vec![field(address, true)], Vec::new(), FirstStep::AddNow, "only advanced fields"),
        ] {
            assert_eq!(info(fields, sign_in).first_step(), step, "{why}");
        }
    }

    /// Each field reads its own part of the profile: set there, it is set, and no other field is.
    #[test]
    fn a_field_is_set_by_its_own_value() {
        use FormField::*;
        let proxy = crate::proxy::proxy_from_form("proxy.lan".into(), String::new(), String::new()).unwrap();
        let headers = std::collections::HashMap::from([("X-A".to_string(), "b".to_string())]);
        let cases = [
            (Name, SavedServer { name: "Home".into(), ..Default::default() }),
            (Address, SavedServer { url: "https://music.example".into(), ..Default::default() }),
            (User, SavedServer { user: "ann".into(), ..Default::default() }),
            (Password, SavedServer { password: " ".into(), ..Default::default() }),
            (SecondAddress, SavedServer { alt_url: "http://10.0.0.2".into(), ..Default::default() }),
            (ApiKey, SavedServer { api_key: "k".into(), ..Default::default() }),
            (Headers, SavedServer { headers, ..Default::default() }),
            (LegacyAuth, SavedServer { legacy_auth: true, ..Default::default() }),
            (SelfSigned, SavedServer { allow_self_signed: true, ..Default::default() }),
            (WifiOnly, SavedServer { wifi_only: true, ..Default::default() }),
            (ClientCert, SavedServer { client_cert: "c.p12".into(), ..Default::default() }),
            (Proxy, SavedServer { proxy, ..Default::default() }),
            (Folders, SavedServer { folders: vec!["/music".into()], ..Default::default() }),
        ];
        for (what, profile) in &cases {
            for (other, _) in &cases {
                assert_eq!(field_set(*other, profile), other == what, "{other:?} of a profile with {what:?}");
            }
        }
        assert!(!field_set(Name, &SavedServer { name: "  ".into(), ..Default::default() }), "blank is not set");
    }

    /// A server's form in its parts: the main ones first, each part by group in the form's order.
    #[test]
    fn a_form_comes_in_parts() {
        use FieldGroup::*;
        use FormField::*;
        let info = subsonic::Subsonic::default().info();
        let fields = form_fields(&info, Platform::Phone, &SavedServer::default(), true);
        let parts: Vec<(FieldGroup, bool, Vec<FormField>)> = form_sections(&fields).into_iter().map(|s| (s.group, s.advanced, s.fields)).collect();
        assert_eq!(parts, vec![
            (Server, false, vec![Address]),
            (Account, false, vec![User, Password]),
            (Profile, true, vec![Name]),
            (Server, true, vec![SecondAddress]),
            (Account, true, vec![ApiKey, LegacyAuth]),
            (Security, true, vec![SelfSigned, ClientCert]),
            (Network, true, vec![WifiOnly, Headers, Proxy]),
        ]);
    }

    /// A server's form on each platform: Wi-Fi only only where a metered network can be kept off, a user
    /// and password only without an API key, a name up front when editing.
    #[test]
    fn a_form_shows_what_its_platform_honors() {
        use FormField::*;
        let server = subsonic::Subsonic::default().info();
        let keyed = SavedServer { api_key: "k".into(), ..Default::default() };
        let all = [Address, User, Password, Name, SecondAddress, ApiKey, LegacyAuth, SelfSigned, ClientCert, WifiOnly, Headers, Proxy];
        let without = |gone: &[FormField]| all.iter().copied().filter(|f| !gone.contains(f)).collect::<Vec<_>>();
        for (platform, profile, adding, want) in [
            (Platform::Phone, SavedServer::default(), true, without(&[])),
            (Platform::Computer, SavedServer::default(), true, without(&[WifiOnly])),
            (Platform::Phone, keyed.clone(), true, without(&[User, Password])),
            (Platform::Computer, keyed, false, without(&[User, Password, Name, WifiOnly])),
            (Platform::Phone, SavedServer::default(), false, without(&[Name])),
        ] {
            let mut shown: Vec<FormField> = form_fields(&server, platform, &profile, adding).iter().map(|f| f.what).collect();
            if !adding {
                assert_eq!(shown.remove(0), Name);
                assert!(shown.windows(2).any(|w| w == [JamUser, JamPassword]));
                shown.retain(|f| !matches!(f, JamUser | JamPassword));
            }
            assert_eq!(shown, want, "{platform:?}, adding {adding}");
        }
        let unasked = info(vec![FieldSpec { what: User, advanced: false }], Vec::new());
        assert_eq!(form_fields(&unasked, Platform::Phone, &SavedServer { api_key: "k".into(), ..Default::default() }, true).len(), 1, "a key the form doesn't ask hides nothing");
    }

    /// Each field shown takes its value as typed, in place of the saved one; one not shown keeps it.
    #[test]
    fn a_form_saves_only_what_it_shows() {
        let proxy = crate::proxy::proxy_from_form("proxy.lan".into(), String::new(), String::new()).unwrap();
        let saved = SavedServer { id: "p1".into(), name: "Home".into(), user: "ann".into(), password: "saved".into(), wifi_only: true, alt_max_bit_rate: 128, ..Default::default() };
        let typed = SavedServer {
            name: "Away".into(),
            url: "https://m".into(),
            alt_url: "http://lan".into(),
            api_key: "k".into(),
            headers: std::collections::HashMap::from([("X-A".to_string(), "b".to_string())]),
            legacy_auth: true,
            allow_self_signed: true,
            client_cert: "p1.p12".into(),
            client_cert_password: "pw".into(),
            proxy: proxy.clone(),
            ..Default::default()
        };
        let fields = form_fields(&subsonic::Subsonic::default().info(), Platform::Computer, &typed, false);
        let kept = form_taken(saved.clone(), &typed, &fields);
        let want = SavedServer { wifi_only: true, user: saved.user.clone(), password: saved.password.clone(), id: "p1".into(), alt_max_bit_rate: 128, ..typed.clone() };
        assert_eq!(kept, want, "Wi-Fi only, user and password aren't on this form");
        assert_eq!(form_taken(saved.clone(), &typed, &[]), saved);
    }

    /// The advanced part opens on a value of its own; one the platform doesn't show doesn't open it.
    #[test]
    fn the_advanced_part_opens_on_a_value_it_shows() {
        let server = subsonic::Subsonic::default().info();
        let shown = |p: &SavedServer, platform| advanced_shown(&form_fields(&server, platform, p, false), p);
        assert!(!shown(&SavedServer { url: "https://m".into(), user: "a".into(), ..Default::default() }, Platform::Computer), "only plain fields set");
        assert!(shown(&SavedServer { allow_self_signed: true, ..Default::default() }, Platform::Computer));
        assert!(shown(&SavedServer { wifi_only: true, ..Default::default() }, Platform::Phone));
        assert!(!shown(&SavedServer { wifi_only: true, ..Default::default() }, Platform::Computer), "Wi-Fi only isn't shown there");
        assert!(!shown(&SavedServer { name: "Home".into(), ..Default::default() }, Platform::Phone), "the name is in the main form");
    }

    #[test]
    fn only_a_sign_in_elsewhere_goes_on_after_adding() {
        for way in [web(), SignIn::Code] {
            let elsewhere = info(Vec::new(), vec![way, SignIn::Paste]);
            for (after, step) in [(AfterAdding::Remind, SignInStep::Offer), (AfterAdding::SignIn, SignInStep::Open), (AfterAdding::Guest, SignInStep::StopReminding)] {
                assert_eq!(elsewhere.after_adding(after), Some(step));
                assert_eq!(info(Vec::new(), vec![SignIn::Paste]).after_adding(after), None);
                assert_eq!(info(Vec::new(), Vec::new()).after_adding(after), None);
            }
        }
    }

    #[test]
    fn the_first_way_offered_is_the_one_opened() {
        use flow::SignInEvent;
        for (ways, opens) in [
            (vec![SignIn::Code, web(), SignIn::Paste], Some(SignInEvent::Code)),
            (vec![web(), SignIn::Code], Some(SignInEvent::Open { start: None })),
            (vec![SignIn::Paste, SignIn::Code], None),
            (Vec::new(), None),
        ] {
            assert_eq!(info(Vec::new(), ways.clone()).opens(), opens, "{ways:?}");
        }
    }

    #[test]
    fn a_resolved_stream_address_keeps_bit_rate_and_song() {
        for (kbps, id) in [(0, "abc"), (320, "a/b:c")] {
            let q = StreamQuality { bit_rate: kbps, format: String::new() };
            assert_eq!(resolved_song("x-song:", &resolved_stream("x-song:", id, &q).url), Some((kbps, id.to_string())));
        }
        assert_eq!(resolved_song("x-song:", "https://example.com/a"), None);
        assert_eq!(resolved_song("x-song:", "y-song:0/a"), None);
    }

    fn saved(id: &str, kind: ServerKind, url: &str, user: &str) -> SavedServer {
        SavedServer { id: id.into(), kind, url: url.into(), user: user.into(), ..Default::default() }
    }

    #[test]
    fn a_new_quick_connect_code_does_not_take_over_a_synced_profile() {
        let saved = saved("from-sync", ServerKind::Jellyfin, "https://music.example", "");
        let list = ServerList { servers: vec![saved.clone()], active_server_id: saved.id.clone() };
        let draft = SavedServer { id: "new".into(), ..saved.clone() };
        let kinds = Kinds::builtin();
        assert!(kinds.adds_profile(list.clone(), draft));
        assert!(!kinds.adds_profile(list, saved));
    }

    /// A login for a saved address and user takes over the saved profile; another address, user or a
    /// saved profile edited stays as it is.
    #[test]
    fn a_login_finds_the_saved_server() {
        let icon = crate::settings::ProfileIcon::Think;
        let scrobblers = vec![crate::settings::SavedScrobbler { id: "c".into(), on: true, key: "k".into(), ..Default::default() }];
        let kept = SavedServer { name: "Home".into(), music_folder_ids: vec!["3".into()], alt_max_bit_rate: 96, icon, scrobblers: scrobblers.clone(), ..saved("a1", ServerKind::Subsonic, "https://music.example.com", "ann") };
        let list = ServerList { servers: vec![kept.clone()], active_server_id: "a1".into() };
        let form = saved("new", ServerKind::Subsonic, "HTTPS://music.example.com/ ", "Ann");
        let k = Kinds::builtin();
        assert!(!k.adds_profile(list.clone(), form.clone()));
        let login = k.login_profile(list.clone(), form.clone());
        assert_eq!((login.id.as_str(), login.name.as_str(), login.music_folder_ids.as_slice(), login.alt_max_bit_rate, login.user.as_str(), login.icon), ("a1", "Home", &["3".to_string()][..], 96, "Ann", icon));
        assert_eq!(login.scrobblers, scrobblers);
        let stranger = saved("s", ServerKind::Subsonic, "https://music.example.com", "bob");
        assert!(k.adds_profile(list.clone(), stranger.clone()));
        assert_eq!(k.login_profile(list.clone(), stranger.clone()), stranger);
        let elsewhere = saved("e", ServerKind::Subsonic, "https://other.example.com", "ann");
        assert_eq!(k.login_profile(list.clone(), elsewhere.clone()), elsewhere);
        let edited = SavedServer { url: "https://moved.example.com".into(), ..kept };
        assert_eq!(k.login_profile(list, edited.clone()), edited);
    }

    /// A login saves what its form holds. What the profile keeps besides stays as saved now, whether its
    /// Edit form, opened before the page changed it, is saved, or its account is signed in to again.
    #[test]
    fn a_login_keeps_what_its_form_does_not_hold() {
        let scrobblers = vec![crate::settings::SavedScrobbler { id: "c".into(), on: true, ..Default::default() }];
        let now = SavedServer {
            music_folder_ids: vec!["3".into()],
            alt_max_bit_rate: 96,
            icon: crate::settings::ProfileIcon::Picture,
            own_picture: Some("a1-1.png".into()),
            picture: Some("https://pictures.example.com/ann".into()),
            scrobble_off: true,
            scrobblers,
            sync_off: true,
            own_address: true,
            ..saved("a1", ServerKind::Subsonic, "https://music.example.com", "ann")
        };
        let list = ServerList { servers: vec![now.clone()], active_server_id: "a1".into() };
        let edited = SavedServer { password: "new".into(), ..saved("a1", ServerKind::Subsonic, "https://music.example.com", "ann") };
        let again = SavedServer { password: "new".into(), ..saved("x", ServerKind::Subsonic, "https://music.example.com", "ann") };
        for form in [edited, again] {
            assert_eq!(Kinds::builtin().login_profile(list.clone(), form), SavedServer { password: "new".into(), ..now.clone() });
        }
        for own_address in [false, true] {
            let moved = SavedServer { own_address, ..saved("a1", ServerKind::Subsonic, "https://new.example.com", "ann") };
            assert_eq!(Kinds::builtin().login_profile(list.clone(), moved).own_address, own_address, "another address is for whom the form says");
        }
        let signs_in = ProviderInfo { kind: ServerKind::Plugin { id: "x".into() }, fields: vec![FieldSpec { what: FormField::Name, advanced: false }], sign_in: vec![SignIn::Paste], identities: None, sign_in_copy: SignInCopy::EachDevice };
        let signed_in = saved("p1", signs_in.kind.clone(), "", "ann");
        let list = ServerList { servers: vec![signed_in], active_server_id: "p1".into() };
        let opened_signed_out = SavedServer { name: "Mine".into(), ..saved("p1", signs_in.kind.clone(), "", "") };
        assert_eq!(server_for_login(&signs_in, &list.servers, opened_signed_out).user, "ann");
    }

    /// A kind that asks no address (a service's account) takes a profile per login.
    #[test]
    fn a_login_without_an_address_adds_a_profile() {
        let info = ProviderInfo { kind: ServerKind::Plugin { id: "x".into() }, fields: vec![FieldSpec { what: FormField::Name, advanced: false }], sign_in: Vec::new(), identities: None, sign_in_copy: SignInCopy::EachDevice };
        let first = saved("a1", info.kind.clone(), "", "");
        let list = ServerList { servers: vec![first.clone()], active_server_id: "a1".into() };
        let second = saved("a2", info.kind.clone(), "", "");
        assert_eq!(server_for_login(&info, &list.servers, second.clone()), second);
        assert_eq!(server_for_login(&info, &list.servers, first.clone()), first);
    }

    /// A login to a saved server keeps that profile's library, music folder, bitrate cap and place in the
    /// list, and makes it the active one.
    #[test]
    fn a_login_keeps_the_saved_profile_and_makes_it_active() {
        let settings = crate::settings_store::Settings::new();
        let mut prefs = settings.open("").unwrap();
        let kept = SavedServer { music_folder_ids: vec!["3".into()], alt_max_bit_rate: 96, ..saved("a1", ServerKind::Subsonic, "https://music.example.com", "ann") };
        prefs.servers = vec![kept, saved("b2", ServerKind::Subsonic, "https://other.example.com", "bob")];
        prefs.active_server_id = "b2".into();
        settings.put(prefs);
        let fake = Arc::new(crate::client::tests::Fake::default());
        for _ in 0..8 {
            fake.answer(r#"{"subsonic-response":{"status":"ok","version":"1.16.1","type":"navidrome"}}"#);
        }
        let form = SavedServer { password: "pw".into(), ..saved("new", ServerKind::Subsonic, "https://music.example.com", "ann") };
        let p = crate::client::tests::block(log_in(&Kinds::builtin(), fake.clone(), &settings, form, crate::settings::SignIn::Added)).unwrap();
        assert_eq!((p.id.as_str(), p.music_folder_ids.as_slice(), p.alt_max_bit_rate, p.password.as_str()), ("a1", &["3".to_string()][..], 96, "pw"));
        let prefs = settings.current().unwrap();
        let ids: Vec<&str> = prefs.servers.iter().map(|s| s.id.as_str()).collect();
        assert_eq!((ids, prefs.active_server().map(|s| s.id.as_str())), (vec!["a1", "b2"], Some("a1")));
        // Another saved profile's form saved: it changes, and the one in use stays in use.
        let form = SavedServer { password: "new".into(), ..saved("b2", ServerKind::Subsonic, "https://other.example.com", "bob") };
        let p = crate::client::tests::block(log_in(&Kinds::builtin(), fake, &settings, form, crate::settings::SignIn::Edited)).unwrap();
        let prefs = settings.current().unwrap();
        assert_eq!((p.id.as_str(), prefs.servers[1].password.as_str(), prefs.active_server_id.as_str()), ("b2", "new", "a1"));
    }

    /// A server's form needs an address, and a user or an API key.
    #[test]
    fn a_server_form_is_ready_with_an_address_and_a_user_or_key() {
        let (k, p) = (Kinds::builtin(), saved("p", ServerKind::Subsonic, "https://x", ""));
        assert!(!k.server_ready(p.clone()), "a user or a key");
        assert!(k.server_ready(SavedServer { user: "u".into(), ..p.clone() }));
        assert!(k.server_ready(SavedServer { api_key: "k".into(), ..p.clone() }));
        assert!(!k.server_ready(SavedServer { url: "  ".into(), user: "u".into(), ..p }));
    }

    fn grouping() -> Vec<SavedServer> {
        let profile = |id: &str| SavedServer { id: id.into(), ..Default::default() };
        let group = |id: &str, members: &[&str]| SavedServer { id: id.into(), kind: ServerKind::Group, members: members.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        let guest = SavedServer { api_key: nori_remote::guest_key("k"), ..profile("guest") };
        vec![group("g", &["a"]), profile("a"), profile("b"), group("h", &["c"]), profile("c"), profile("d"), guest]
    }

    #[test]
    fn playback_pairing_offers_only_free_profiles_and_never_steals_a_member() {
        let audio = SavedServer { id: "audio".into(), playback_provider: true, ..Default::default() };
        let mut servers = grouping();
        servers.push(audio);
        servers.push(SavedServer { id: "missing".into(), kind: ServerKind::Group, ..Default::default() });
        let ids = |rows: Vec<SavedServer>| rows.into_iter().map(|p| p.id).collect::<Vec<_>>();
        assert_eq!(ids(playback_targets(servers.clone(), "audio".into(), "d".into())), ["d", "g", "b", "h"]);
        assert_eq!(ids(group_candidates(servers.clone(), "g".into())), ["b", "d", "audio"]);
        assert!(group_candidates(servers.clone(), "a".into()).is_empty());
        let list = ServerList { servers, active_server_id: "g".into() };
        let pair = |list, target: &str| servers_paired(list, "audio".into(), target.into(), "New".into());
        assert!(pair(list.clone(), "a").is_none());
        let elsewhere = pair(list.clone(), "d").unwrap();
        assert_eq!(elsewhere.active_server_id, "g");
        assert!(pair(elsewhere, "b").is_none());
        let active = pair(list.clone(), "g").unwrap();
        assert_eq!(active.servers[0].members, ["a", "audio"]);
        assert_eq!(crate::settings::in_use_after(list, active, "audio".into(), vec![]), crate::settings::InUseAfter::Joined);
    }

    #[test]
    fn playback_pairing_keeps_the_library_queue_and_position_in_both_profiles() {
        let dir = nori_testdir::TempDir::new("pair-library");
        let path = dir.path().join("nori.db").to_string_lossy().into_owned();
        let settings = crate::settings_store::Settings::new();
        settings.open(&path).unwrap();
        settings.update(|p| {
            p.servers = vec![SavedServer { id: "music".into(), ..Default::default() },
                SavedServer { id: "audio".into(), playback_provider: true, ..Default::default() }];
            p.active_server_id = "music".into();
        });
        let library = Core::new(path.clone(), "music".into(), Default::default()).unwrap();
        let song = crate::Song { id: "song".into(), cover_art: Some("art".into()), ..Default::default() };
        library.save_queue(crate::PlayQueue { songs: vec![song.clone(), song.clone()], index: 1, position_ms: 12345,
            queued: vec![1], order: Some(vec![1, 0]), ..Default::default() }).unwrap();
        let change = pair_playback(&settings, "audio".into(), "music".into(), "Music".into()).unwrap().unwrap();
        let group = change.change.prefs.active_server().unwrap().clone();
        assert_eq!(group.members, ["music", "audio"]);
        let session = Arc::new(nori_queue::Session::new(settings));
        let new = Core::new(path, group.id.clone(), session).unwrap();
        new.configure_profile(group).unwrap();
        let q = new.load_queue().unwrap();
        assert_eq!((q.index, q.position_ms, q.queued, q.order), (1, 12345, vec![1], Some(vec![1, 0])));
        assert_eq!(q.songs.len(), 2);
        let art = crate::ItemKey { source: Some("music".into()), id: "art".into() }.text().into_owned();
        assert!(q.songs.iter().all(|s| s.source.as_deref() == Some("music") && s.cover_art.as_ref() == Some(&art)));
        assert_eq!(library.load_queue().unwrap().songs, [song.clone(), song]);
    }

    /// A profile dropped on a group joins it; on a profile in no group, itself in none, the two make a
    /// group. A group never goes into a group, and no drop is offered on itself, its own group, a member,
    /// or with a guest.
    #[test]
    fn drops_are_offered_by_what_meets() {
        let servers = grouping();
        let drop = |id: &str, onto: &str| profile_drop(servers.clone(), id.into(), onto.into());
        for (id, onto, want) in [
            ("b", "g", Some(ProfileDrop::Into)),
            ("a", "h", Some(ProfileDrop::Into)),
            ("b", "d", Some(ProfileDrop::NewGroup)),
            ("a", "b", None),
            ("h", "g", None),
            ("g", "b", None),
            ("b", "b", None),
            ("a", "g", None),
            ("b", "c", None),
            ("guest", "g", None),
            ("b", "guest", None),
            ("b", "gone", None),
        ] {
            assert_eq!(drop(id, onto), want, "{id} on {onto}");
        }
    }

    /// Move to group offers each group a profile is not in, then on its own, right after the group it
    /// leaves, when it is in one; a group and a guest go nowhere.
    #[test]
    fn a_profile_is_offered_the_groups_it_is_not_in() {
        let servers = grouping();
        let places = |id: &str| profile_places(servers.clone(), id.into());
        let group = |g: &str| ProfilePlace::Group { group: g.into(), before: None };
        let alone = |before: &str| ProfilePlace::Alone { before: Some(before.into()) };
        assert_eq!(places("a"), [group("h"), alone("b")]);
        assert_eq!(places("c"), [group("g"), alone("d")]);
        assert_eq!(places("b"), [group("g"), group("h")]);
        assert!(places("g").is_empty() && places("guest").is_empty());
    }

    /// A row held on the profiles page a, g [b, c], d, h [], e, guest goes where the rows around it say: a
    /// profile between a folder's header and the row after its last member joins it there, a group or a
    /// guest only among the listed, and what is held where it is stays as it is.
    #[test]
    fn a_held_row_is_let_go_in_a_folder_or_the_list() {
        let profile = |id: &str| SavedServer { id: id.into(), ..Default::default() };
        let group = |id: &str, members: &[&str]| SavedServer { id: id.into(), kind: ServerKind::Group, members: members.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        let guest = SavedServer { api_key: nori_remote::guest_key("k"), ..profile("guest") };
        let servers = vec![profile("a"), group("g", &["b", "c"]), profile("b"), profile("c"), profile("d"), group("h", &[]), profile("e"), guest];
        let into = |g: &str, before: Option<&str>| ProfilePlace::Group { group: g.into(), before: before.map(String::from) };
        let alone = |before: Option<&str>| ProfilePlace::Alone { before: before.map(String::from) };
        // (held, folded, rows over its middle, under the list) -> its place, the rows over it there
        let cases = [
            ("d", vec![], 4, false, alone(Some("h")), 4),
            ("d", vec![], 3, false, into("g", Some("c")), 3),
            ("d", vec![], 2, false, into("g", Some("b")), 2),
            ("d", vec![], 1, false, alone(Some("g")), 1),
            ("d", vec![], 5, false, into("h", None), 5),
            ("d", vec![], 6, false, alone(Some("guest")), 6),
            ("d", vec![], 9, true, alone(None), 7),
            ("d", vec!["g"], 2, false, alone(Some("h")), 2),
            ("d", vec!["g"], 1, false, alone(Some("g")), 1),
            ("d", vec!["h"], 5, false, alone(Some("e")), 5),
            ("a", vec![], 3, false, into("g", None), 3),
            ("c", vec![], 3, false, into("g", None), 3),
            ("c", vec![], 2, false, into("g", Some("b")), 2),
            ("c", vec![], 4, false, alone(Some("h")), 4),
            ("b", vec![], 2, false, into("g", Some("c")), 2),
            ("b", vec![], 1, false, alone(Some("g")), 1),
            ("g", vec![], 1, false, alone(Some("d")), 1),
            ("g", vec![], 3, false, alone(Some("e")), 3),
            ("h", vec![], 2, false, alone(Some("d")), 4),
            ("h", vec![], 3, false, alone(Some("d")), 4),
            ("guest", vec![], 3, false, alone(Some("d")), 4),
            ("guest", vec![], 6, false, alone(Some("e")), 6),
        ];
        for (id, folded, above, under, to, at) in cases {
            let folded: Vec<String> = folded.into_iter().map(String::from).collect();
            assert_eq!(profile_slot(servers.clone(), folded.clone(), id.into(), above, under), Some(ProfileSlot { to, at }), "{id} with {above} over it, {folded:?} folded");
        }
        assert_eq!(profile_slot(servers, Vec::new(), "gone".into(), 0, false), None);
        // The last member of the last group leaves it by going under the list.
        let last = vec![group("g", &["a", "b"]), profile("a"), profile("b")];
        let slot = |under| profile_slot(last.clone(), Vec::new(), "b".into(), 2, under).map(|s| s.to);
        assert_eq!((slot(false), slot(true)), (Some(into("g", None)), Some(alone(None))));
    }

    /// A profile dragged on the profiles page goes where the rows it is let go between say: into a folder
    /// among its members, out of one, or among the listed, or nowhere where it stands; a group carries its
    /// members past the rows.
    #[test]
    fn a_dragged_profile_lands_in_a_folder_or_the_list() {
        let saved = |id: &str| SavedServer { id: id.into(), ..Default::default() };
        let group = SavedServer { kind: ServerKind::Group, members: vec!["a".into(), "b".into()], ..saved("g") };
        let servers = vec![saved("x"), group, saved("a"), saved("b"), saved("y")];
        let into = |before: Option<&str>| Some(crate::settings::ProfilePlace::Group { group: "g".into(), before: before.map(String::from) });
        let alone = |before: Option<&str>| Some(crate::settings::ProfilePlace::Alone { before: before.map(String::from) });
        // x g [a b] y, as drawn: (held, rows moved, shut folders) -> where it goes
        for (id, by, folded, to) in [
            ("x", 2, vec![], into(Some("b"))),
            ("y", -1, vec![], into(Some("b"))),
            ("b", 1, vec![], alone(None)),
            ("a", -2, vec![], alone(Some("x"))),
            ("y", -1, vec!["g"], alone(Some("g"))),
            ("g", 3, vec![], alone(None)),
            ("x", -1, vec![], None),
            ("y", 1, vec![], None),
            ("y", 3, vec!["g"], None),
        ] {
            let folded: Vec<String> = folded.into_iter().map(String::from).collect();
            assert_eq!(profile_moved_by(&servers, &folded, id, by), to, "{id} by {by}, {folded:?} shut");
        }
        // x g [a b], the folder last: a member moved onto the last row stays in it; only past it, out.
        let servers = &servers[..4];
        for (id, by, to) in [("a", 1, into(None)), ("b", 1, alone(None)), ("b", -1, into(Some("a")))] {
            assert_eq!(profile_moved_by(servers, &[], id, by), to, "{id} by {by}, the folder last");
        }
    }

    /// A jam's guest profile lasts only while it is the one open.
    #[test]
    fn activating_another_profile_drops_a_jam_guest() {
        let own = saved("own", ServerKind::Subsonic, "http://own", "ann");
        let guest = SavedServer { api_key: nori_remote::guest_key("k"), ..saved("g", ServerKind::Subsonic, "http://friend", "") };
        let prefs = crate::settings::StoredPrefs { servers: vec![own.clone(), guest.clone()], active_server_id: "g".into(), ..Default::default() };
        let ids = |p: &crate::settings::StoredPrefs| p.servers.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&profile_activated(prefs.clone(), guest)), ["own", "g"], "opened again, it stays");
        let after = profile_activated(prefs, own);
        assert_eq!((ids(&after), after.active_server_id.as_str()), (vec!["own".to_string()], "own"));
    }

    /// A plugin's kind without the plugin has no provider: it is not offered, its form is never
    /// ready, and a profile saved with it does not open (a LAN jam guest's opens through its host).
    #[test]
    fn a_kind_without_its_plugin_has_no_provider() {
        let k = Kinds::builtin();
        assert_eq!(k.providers().into_iter().map(|p| p.kind).collect::<Vec<_>>(), vec![ServerKind::Subsonic, ServerKind::Jellyfin]);
        let missing = ServerKind::Plugin { id: "fm.nori.youtube-music".into() };
        let guest = SavedServer { api_key: nori_remote::guest_key("lan-secret"), ..saved("g", missing.clone(), "http://10.0.0.2:4000", "") };
        assert_eq!([k.waits(saved("p", missing.clone(), "", "")), k.waits(saved("s", ServerKind::Subsonic, "", "")), k.waits(guest)], [Some(ProfileWait::NoPlugins), None, None]);
        assert!(!k.server_ready(saved("p", missing.clone(), "", "")));
        let core = Core::new(String::new(), "k".into(), Default::default()).unwrap();
        assert!(core.configure_profile(saved("p", missing, "https://x", "u")).is_err());
        assert!(core.configure_profile(saved("p", ServerKind::Subsonic, "https://x", "u")).is_ok());
    }

    /// A LAN jam's guest profile plays through its host, keeping the host's kind, even one not here; the
    /// next profile of that kind has its own provider again.
    #[test]
    fn a_lan_guest_plays_through_its_host_whatever_its_kind() {
        let core = Core::new(String::new(), "k".into(), Default::default()).unwrap();
        for kind in [ServerKind::Plugin { id: "fm.nori.youtube-music".into() }, ServerKind::Subsonic] {
            let guest = SavedServer { api_key: nori_remote::guest_key("lan-secret"), ..saved("g", kind.clone(), "http://10.0.0.2:4000", "") };
            core.configure_profile(guest).unwrap();
            assert_eq!(core.kind(), kind);
            assert!(core.lan_only() && core.lan_jam.read().is_some(), "{kind:?} through the host");
        }
        core.configure_profile(saved("p", ServerKind::Subsonic, "https://x", "u")).unwrap();
        assert!(!core.lan_only() && core.lan_jam.read().is_none(), "a server's own provider");
    }

    /// A profile of several sources has no one server to relay remote control and jams: they go over
    /// the LAN, as for a profile with no server.
    #[test]
    fn a_profile_of_several_sources_is_reached_over_the_lan() {
        let core = Core::new(String::new(), "k".into(), Default::default()).unwrap();
        core.configure_profile(saved("p", ServerKind::Subsonic, "https://x", "u")).unwrap();
        assert!(!core.lan_only(), "a server of its own");
        core.source_added("yt".into(), crate::providers::fake::source(String::new(), "yt")).unwrap();
        assert!(core.lan_only());
    }
}
