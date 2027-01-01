//! Library client calls: cached screen reads, starring, favourites for mixes, mix draws and offering
//! the queue left on the server. Decisions are nori-library's.

use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult, Starrable, Write};
use crate::mixes::board::{MixDraw, MixLookup, FAVOURITES_MIX};
use crate::Song;
use crate::order::Arrange;
use futures_channel::oneshot;
use futures_util::future::Either;
use futures_util::StreamExt;
use nori_queue::follow::Listed;
use std::sync::Arc;

pub use nori_library::library::*;

/// The read of `artist`'s top songs for its page, unless the page lists the artist's songs already
/// (`songs_listed`: a provider's page, whose songs are its top songs). A server reads them by the artist's
/// name, a provider by its id.
#[cfg_attr(feature = "ffi", uniffi::export)]
pub fn artist_top_songs(artist: crate::Artist, songs_listed: bool) -> Option<Read> {
    (!songs_listed).then(|| Read::TopSongs { id: Some(artist.id).filter(|i| !i.is_empty()), name: artist.name })
}

/// How long the playlists to add a song to wait for what each holds.
const PICKER_WAIT: nori_time::Duration = nori_time::Duration::from_millis(1_500);

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {
    /// A screen read: shows the cached page, then (unless fresh) the server's if it differs. Failure is an
    /// error only when nothing was cached. While a star is on its way, the kept favourites stand: a client
    /// that reads through here reads them again once [`StarWrite::send`] is done, as Android does. The
    /// clients on [`Client::read_each`] read only as the marks move, so theirs asks the server then.
    pub async fn read_cached(&self, read: Read, shown: Arc<dyn PageShown>) -> NetResult<()> {
        self.read_cached_each(read, |p| shown.show(p)).await
    }

    /// Change a favorite in this client's own source. Notify `marked` whenever its marks move.
    pub async fn star(&self, kind: Starrable, id: String, on: bool, marked: Arc<dyn StarsShown>) -> NetResult<()> {
        let key = crate::ItemKey::own(id);
        let press = OnItsWay::new(&self.core, self, kind, &key, on, marked);
        self.star_marked(kind, &key.id, on, press).await
    }

    /// Show a press and reserve its place at its source before dispatching work to
    /// another thread. Call [`StarWrite::send`] once, or drop it to cancel the press.
    pub fn prepare_star(self: Arc<Self>, source: Option<String>, kind: Starrable, id: String, on: bool, marked: Arc<dyn StarsShown>) -> NetResult<Arc<StarWrite>> {
        let client = self.in_source(&source)?;
        let key = crate::ItemKey { source, id };
        let press = OnItsWay::new(&client.core, &self, kind, &key, on, marked);
        Ok(Arc::new(StarWrite { client, kind, id: key.id, on, press: parking_lot::Mutex::new(Some(press)) }))
    }

    /// Asks each of the profile's sources for its favourites and corrects each queued song they have
    /// otherwise than its record ([`Core::correct_queued`]): a queue restored at start holds its songs as
    /// they were when queued, sealed or unsealed elsewhere since, which a list kept by the session before
    /// may not show yet. A source whose list is not known to be whole
    /// ([`crate::providers::Provider::lists_all_favorites`]) only seals. `marked` is told once a source
    /// answered: the seals read again. A source that can't be reached leaves its songs as queued, until
    /// [`Client::queue_favourites_missed`] asks it again.
    pub async fn queue_favourites(self: Arc<Self>, marked: Arc<dyn StarsShown>) {
        let own = (!self.core.is_group()).then(|| (None, self.clone()));
        let sources = own.into_iter().chain(self.core.others().into_iter().map(|(id, c)| (Some(id), c)));
        let queued: std::collections::HashSet<Option<String>> = self.core.session.store(|s| s.songs.keys().map(|k| k.source.clone()).collect());
        // A paired device's library is asked only when shown: its songs carry their marks already.
        self.favourites_asked(sources.filter(|(id, c)| queued.contains(id) && c.core.rules().stars && !c.core.provider.read().hosted).collect(), marked).await
    }

    /// [`Client::queue_favourites`] of the sources it could not reach, asked as the network comes back:
    /// each is asked once more, and nothing is asked when all had answered.
    pub async fn queue_favourites_missed(self: Arc<Self>, marked: Arc<dyn StarsShown>) {
        let missed = std::mem::take(&mut *self.favourites_missed.lock());
        let sources = missed.into_iter().filter_map(|source| Some((source.clone(), self.in_source(&source).ok()?))).collect();
        self.favourites_asked(sources, marked).await
    }
}

impl Client {
    /// Asks each of `sources` for its favourites and corrects its queued songs by them; one that can't be
    /// reached is kept for [`Client::queue_favourites_missed`]. `marked` is told once one answered.
    async fn favourites_asked(&self, sources: Vec<(Option<String>, Arc<Client>)>, marked: Arc<dyn StarsShown>) {
        let mut listed = false;
        let asks = sources.into_iter().map(|(source, c)| async move {
            // Nobody waits for it: what a page or a song asks goes first.
            let answer = nori_tasks::background(c.refresh(Read::StarredItems, None, None, false)).await;
            (source, c, answer)
        });
        for (source, c, answer) in futures_util::future::join_all(asks).await {
            match answer {
                Ok(_) => {
                    self.core.correct_queued(&source, &c.core, c.core.provider().lists_all_favorites());
                    listed = true;
                }
                Err(e) => {
                    crate::alog::info(&format!("queue favourites of {}: {e}", source.as_deref().unwrap_or("the profile")));
                    self.favourites_missed.lock().push(source);
                }
            }
        }
        if listed {
            marked.moved();
        }
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {

    /// Hands the cached starred songs (with session marks) to the mixes; the cached half of the read. A
    /// group's are its members', each one's kept page merged. They count as fresh while a star is on its
    /// way, for a client that hands them again after it ([`Client::read_cached`]).
    pub fn mix_favourites_stored(&self) -> NetResult<FavouritesHanded> {
        let handed = self.mix_favourites_kept()?;
        Ok(FavouritesHanded { fresh: handed.fresh || handed.handed && self.star_on_its_way(&Read::StarredItems)?, ..handed })
    }

    /// Hands the server's starred songs to the mixes if they differ from `stored_digest`; true if so. A
    /// group's members are each asked where their kept page is not fresh.
    pub async fn mix_favourites_refresh(&self, stored_digest: Option<u64>) -> NetResult<bool> {
        let read = Read::StarredItems;
        let page = match self.others_for(&read).is_empty() {
            true => self.read_refresh(read, stored_digest).await?,
            false => self.cached_or_fetched_merged(read).await?,
        };
        Ok(match page {
            Some(Page::StarredPage { v }) => {
                self.core.mix_favourites(v.songs);
                true
            }
            _ => false,
        })
    }

    /// What playing the artist plays ([`Client::artist_page_songs`]), from the cached artist page if any.
    pub async fn artist_songs_of(&self, artist_id: String) -> NetResult<Vec<Song>> {
        let read = Read::ArtistById { id: artist_id };
        let page = match self.cached_or_fetched(read.clone()).await {
            Err(e) if e.unserved() => self.indexed_page(&read)?.ok_or(e)?,
            page => match page? {
                Some(page) => page,
                None => return Ok(Vec::new()),
            },
        };
        let Page::ArtistPage { v } = page else { return Ok(Vec::new()) };
        Ok(self.artist_page_songs(v).await)
    }

    /// What playing album `id` plays: its page read a moment ago, or all of it the offline index holds, else
    /// asked of the server now.
    pub async fn album_songs_of(&self, id: String) -> NetResult<Vec<Song>> {
        let page = Read::AlbumById { id: id.clone() };
        if let Some(Page::AlbumPage { v }) = self.read_lately(page.clone())? {
            return Ok(v.songs);
        }
        if let Some(Page::AlbumPage { v }) = self.page_ahead(&page)? {
            return Ok(v.songs);
        }
        Ok(match self.read_now(Read::AlbumSongs { id }).await? {
            Page::Songs { v } => v,
            Page::AlbumPage { v } => v.songs,
            _ => Vec::new(),
        })
    }

    /// The playlists `songs` may be added to, each with the ones it lacks ([`crate::menus::playlist_choices`]):
    /// newest edit first across sources. Playlists that cannot take the songs come last.
    pub async fn playlist_choices(self: Arc<Self>, songs: Vec<Song>) -> NetResult<Vec<crate::menus::PlaylistChoice>> {
        self.playlist_choices_for(&songs).await
    }
}

impl Client {
    /// Borrow the selection while the native picker keeps it for the user's choice.
    pub async fn playlist_choices_for(self: &Arc<Self>, songs: &[Song]) -> NetResult<Vec<crate::menus::PlaylistChoice>> {
        let mut held = Vec::new();
        let others = self.core.others();
        if !others.is_empty() {
            let mine = self.core.mixed_playlists()?;
            held.extend(mine.into_iter().map(|p| {
                let songs = self.core.mixed_playlist(p.id.clone()).ok().flatten().map(|d| d.songs);
                (p, songs)
            }));
        }
        let sources = std::iter::once((None, self.clone())).chain(others.into_iter().map(|(id, c)| (Some(id), c)));
        let mut refused = Vec::new();
        let asked = sources.map(|(source, c)| async move {
            let takes = songs.iter().all(|s| s.source == source || !nori_model::song_starrable(&s.id));
            let listed = c.own_playlists_held(takes.then_some(songs)).await;
            (source, takes, listed)
        });
        for (source, takes, listed) in futures_util::future::join_all(asked).await {
            // Those that can't take the songs show only to say so: one that can't be read is left out.
            let listed = match listed {
                Err(_) if !takes => Vec::new(),
                listed => listed?,
            };
            let theirs = listed.into_iter().map(|(mut p, held)| {
                if let Some(source) = &source {
                    crate::Keyed::of_source(&mut p, source);
                }
                (p, held.map(|v| crate::sources::songs_of_source(v, &source)))
            });
            if takes { held.extend(theirs) } else { refused.extend(theirs) }
        }
        // Stable for equal or unknown edit times.
        held.arrange_by_key(|(p, _)| std::cmp::Reverse(p.changed_ms));
        held.extend(refused);
        Ok(crate::menus::playlist_choices(held, songs))
    }

    /// [`Client::mix_favourites_stored`], fresh by the page's age alone.
    pub fn mix_favourites_kept(&self) -> NetResult<FavouritesHanded> {
        let stored = match self.others_for(&Read::StarredItems).is_empty() {
            true => self.read_stored(Read::StarredItems)?,
            false => crate::cache_policy::Stored { page: self.read_kept(Read::StarredItems)?, digest: None, fresh: false },
        };
        let handed = match stored.page {
            Some(Page::StarredPage { v }) => {
                self.core.mix_favourites(v.songs);
                true
            }
            _ => false,
        };
        Ok(FavouritesHanded { handed, digest: stored.digest, fresh: stored.fresh })
    }

    /// Send the press once earlier writes of this item finish. The client queues server writes
    /// offline and keeps favorites the account can't store on this device (favorites.rs).
    /// Remove a local favorite from the account too only when the account lists it.
    /// A refusal restores the previous mark and returns the error.
    async fn star_marked(&self, kind: Starrable, id: &str, on: bool, mut press: OnItsWay) -> NetResult<()> {
        if !press.turn().await? { return Ok(()) }
        let write = || self.write_change(Write::Star { kind, id: id.to_owned(), on }, press.ticket.clone());
        let provider = self.core.provider();
        let nowhere = || provider.favorites_here() && !provider.keeps_favorites(kind);
        // A playlist the account can save to its library is the account's; its own, and nori's, are sealed here.
        let here = if kind == Starrable::Playlist { self.seals_playlist_here(id) } else { self.core.rules().stars_here || nowhere() };
        let sent = if here {
            self.star_here(kind, id, on).await
        } else if !on && self.core.here.lock().has(kind, id) {
            let listed = self.core.listed.lock().has(kind, id);
            match self.star_here(kind, id, false).await {
                Ok(()) if listed => write().await,
                done => done,
            }
        } else {
            match write().await {
                Err(e) => match press.current() {
                    Ok(false) => return Ok(()),
                    // The account said only now that it has nowhere for one of this kind.
                    Ok(true) if nowhere() => self.star_here(kind, id, on).await,
                    _ => Err(e),
                },
                sent => sent,
            }
        };
        // What the observer is told from here on is to be read from the source.
        press.finish(if sent.is_ok() { StarReply::Accepted } else { StarReply::Refused });
        if sent.is_err() {
            press.marked.moved();
        } else if on && self.learn_starred(kind, id).await {
            // The lists read again, with the record now known.
            press.marked.moved();
        }
        #[cfg(feature = "plugins")]
        if sent.is_ok() {
            let plugins = self.core.kinds.read().plugins().cloned();
            if let Some(p) = plugins { p.favorite_changed(id.to_owned(), on); }
        }
        sent
    }

    /// The playlists of this client's own source that the signed-in account may change, each with its
    /// matching songs, or None when not asked or unreadable.
    async fn own_playlists_held(&self, selected: Option<&[Song]>) -> NetResult<Vec<(crate::Playlist, Option<Vec<Song>>)>> {
        let playlists = self.core.rules().playlists;
        if !playlists {
            return Ok(Vec::new());
        }
        // A provider without a Subsonic account names no user: its own playlists name no owner.
        let user = self.core.account.read().as_ref().map(|a| a.user.clone()).unwrap_or_default();
        let edited = |mut p: crate::Playlist, songs| {
            if p.changed_ms.is_none() {
                let key = self.playlist_key(&p.id)?;
                p.changed_ms = self.core.kv_get(&format!("edited:{key}")).and_then(|at| at.parse().ok());
            }
            Some((p, songs))
        };
        if let Some(songs) = selected.filter(|s| !s.is_empty() && self.core.paired_files()) {
            if let Some(lists) = crate::providers::hosted::playlist_matches(self, songs).await? {
                return Ok(lists.into_iter().filter(|(p, _)| crate::menus::playlist_editable(p, &user, playlists))
                    .filter_map(|(p, songs)| edited(p, Some(songs))).collect());
            }
        }
        // Those that take none of the songs are not worth a wait.
        let stored = self.screen_stored(&Read::PlaylistList)?;
        let listed = match stored.page {
            Some(kept) if selected.is_none() || stored.fresh => Some(kept),
            _ => self.cached_or_fetched(Read::PlaylistList).await?,
        };
        let Some(Page::Playlists { v }) = listed else { return Ok(Vec::new()) };
        let mine: Vec<_> = v.into_iter().filter(|p| crate::menus::playlist_editable(p, &user, playlists)).collect();
        if selected.is_none() {
            return Ok(mine.into_iter().map(|p| (p, None)).collect());
        }
        // Fetching every full playlist in a plugin's single worker delays the picker and
        // queues work ahead of the actual edit. Check only the chosen destination on add.
        if self.plugin_edits() {
            let mut out = Vec::new();
            for p in mine {
                let mut kept = self.read_stored(Read::PlaylistById { id: p.id.clone() })?;
                // Stale membership could disable the destination or omit a song
                // removed on another device. Check the full selection on add.
                if !kept.fresh {
                    self.core.unread_lists.lock().insert(p.id.clone());
                    out.extend(edited(p, None));
                    continue;
                }
                if let Some(page) = &mut kept.page { self.preview_edits(page); }
                let songs = match kept.page {
                    Some(Page::PlaylistPage { v }) if !v.filling && crate::menus::playlist_editable(&v.playlist, &user, playlists) => Some(v.songs),
                    Some(Page::PlaylistPage { v }) if !v.filling => continue,
                    _ => None,
                };
                if songs.is_none() { self.core.unread_lists.lock().insert(p.id.clone()); }
                out.extend(edited(p, songs));
            }
            return Ok(out);
        }
        // Give other providers a bounded wait. The destination is checked again on add.
        use futures_util::{future::{select, Either}, FutureExt};
        let limit = crate::sources::after(PICKER_WAIT).shared();
        let pages = futures_util::future::join_all(mine.iter().map(|p| {
            let limit = limit.clone();
            async move {
                match select(std::pin::pin!(self.picker_page(p)), limit).await {
                    Either::Left((page, _)) => {
                        self.core.unread_lists.lock().remove(&p.id);
                        page
                    }
                    Either::Right(_) => {
                        self.core.unread_lists.lock().insert(p.id.clone());
                        Ok(self.read_stored(Read::PlaylistById { id: p.id.clone() })?.page)
                    }
                }
            }
        })).await;
        Ok(mine.into_iter().zip(pages).filter_map(|(p, page)| {
            let songs = if let Ok(Some(Page::PlaylistPage { v })) = page {
                if !crate::menus::playlist_editable(&v.playlist, &user, playlists) {
                    return None;
                }
                Some(v.songs)
            } else {
                None
            };
            edited(p, songs)
        }).collect())
    }

    /// Takes out of `songs` those playlist `id` of this source has, where the picker offered it before it
    /// could be read. One that can't be read now either takes them all.
    pub(crate) async fn without_held(&self, id: &str, songs: &mut Vec<Song>) {
        let unread = self.core.unread_lists.lock().remove(id);
        let read = Read::PlaylistById { id: id.into() };
        let page = if unread {
            self.cached_or_fetched(read).await.ok().flatten()
        } else if self.plugin_edits() {
            // Another add may have been confirmed since the picker opened.
            self.read_stored(read).ok().and_then(|s| s.page)
        } else {
            None
        };
        if let Some(Page::PlaylistPage { v }) = page {
            let held: std::collections::HashSet<&str> = v.songs.iter().map(|s| s.id.as_str()).collect();
            songs.retain(|s| !held.contains(s.id.as_str()));
        }
    }

    /// The queue the server holds, as it answers now; the one kept when it says nothing new.
    /// Asked again when this device handed it another queue meanwhile: the answer may be from before.
    async fn queue_pulled(&self) -> NetResult<Option<Page>> {
        loop {
            let pushed = self.queue_place(QUEUE_PUSHED);
            let stored = self.read_stored(Read::PullQueue)?;
            let page = self.read_refresh(Read::PullQueue, stored.digest).await?.or(stored.page);
            if self.queue_place(QUEUE_PUSHED) == pushed {
                return Ok(page);
            }
            self.queue_replaced()?;
        }
    }

    /// Replacing playlist rows and releasing downloads both need a complete, identified answer.
    pub(crate) fn complete_playlist(&self, id: &str, v: &crate::PlaylistDetail) -> bool {
        // Subsonic returns the whole list. Other providers may count unavailable tracks.
        !id.is_empty() && v.playlist.id == id && !v.filling && !v.downloaded
            && (!self.core.provider().subsonic_api() || v.songs.len() >= v.total as usize)
            && v.songs.iter().all(|song| !song.id.is_empty())
    }

    /// Only a fresh answer naming this playlist can release its downloads. A songs-only read
    /// loses the id and can turn a missing playlist into an empty one.
    pub(crate) async fn playlist_songs_answered(&self, id: &str, save_page: bool) -> NetResult<Vec<Song>> {
        let read = Read::PlaylistById { id: id.into() };
        let incomplete = || crate::transport::NetError::Parse { reason: "the source did not return the complete playlist".into() };
        let check = |page: &Page| match page {
            Page::PlaylistPage { v } if self.complete_playlist(id, v) => Ok(()),
            _ => Err(incomplete()),
        };
        let page = if save_page {
            self.fetch_page_checked(read, None, None, check).await?
        } else {
            Some(self.read_now_checked(read, None, check).await?)
        };
        match page {
            Some(Page::PlaylistPage { v }) => Ok(v.songs),
            _ => Err(incomplete()),
        }
    }
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Client {

    /// What playing playlist `id` plays: its page read a moment ago, else asked of the server now.
    pub async fn playlist_songs_of(&self, id: String) -> NetResult<Vec<Song>> {
        if let Some(Page::PlaylistPage { v }) = self.read_lately(Read::PlaylistById { id: id.clone() })? {
            return Ok(v.songs);
        }
        Ok(playlist_songs(self.read_now(Read::PlaylistSongs { id }).await?))
    }

    /// Updates Top songs or draws mix `id` if missing for this period (`again`: redraw), falling back to
    /// random server songs without history. True when the mix changed.
    pub async fn mix_ensure(&self, id: String, again: bool) -> bool {
        let day = local_epoch_day();
        match self.core.mix_draw(id.clone(), day, again, None) {
            MixDraw::Drawn => true,
            MixDraw::NeedsFallback => self.mix_fallback(id, day, again).await,
            MixDraw::Kept | MixDraw::Unknown => false,
        }
    }

    /// Draws missing or outdated mixes; true when any changed.
    pub async fn mix_warm_all(&self) -> bool {
        let day = local_epoch_day();
        let warm = self.core.mix_warm(day);
        let mut changed = warm.changed;
        for id in warm.needs_fallback {
            changed |= self.mix_fallback(id, day, false).await;
        }
        changed
    }

    /// The queue another device or app left on the server, when it is worth offering to this device while
    /// it is `playing` or not (`queue_offer`). Its song is the one the player `shown` (another device's
    /// while it controls one), else the queue's, or the one saved for the next start when the player has
    /// not taken that up yet. Never asked with the offer switched off, nor for a profile without an
    /// account's things (a jam guest's, whose Home is the host's).
    /// A group's is the first of its members' that is worth offering, its songs that member's; a member
    /// that can't be reached offers nothing.
    pub async fn queue_offer(&self, playing: bool, shown: Option<crate::ItemKey>) -> NetResult<Option<QueueOffer>> {
        if !self.offers(playing) {
            return Ok(None);
        }
        if !self.core.is_group() {
            return Ok(self.offer_of(self.queue_pulled().await?, playing, shown, None));
        }
        // The first member's that has one, as soon as those before it said they have none; a member that does
        // not answer is not waited for.
        let others = self.core.others();
        let mut asks: futures_util::stream::FuturesUnordered<_> = others.iter().enumerate().map(|(at, (_, c))| async move { (at, c.queue_pulled().await) }).collect();
        let mut waited = std::pin::pin!(crate::sources::after(crate::sources::LATE));
        let mut came: Vec<Option<Option<Page>>> = vec![None; others.len()];
        loop {
            let answer = match futures_util::future::select(asks.next(), waited.as_mut()).await {
                Either::Left((answer, _)) => answer,
                Either::Right(_) => None,
            };
            let last = answer.is_none();
            if let Some((at, page)) = answer {
                came[at] = Some(page.unwrap_or_default());
            }
            for ((id, c), page) in others.iter().zip(&mut came) {
                match page {
                    None if !last => break,
                    None => {}
                    Some(page) => {
                        if let Some(offer) = c.offers(playing).then(|| self.offer_of(page.take(), playing, shown.clone(), Some((id, c)))).flatten() {
                            return Ok(Some(offer));
                        }
                    }
                }
            }
            if last {
                return Ok(None);
            }
        }
    }

    /// [`Client::queue_offer`] as the servers last answered, without asking them: at once.
    pub fn queue_offer_kept(&self, playing: bool, shown: Option<crate::ItemKey>) -> NetResult<Option<QueueOffer>> {
        if !self.offers(playing) {
            return Ok(None);
        }
        if !self.core.is_group() {
            return Ok(self.offer_of(self.read_stored(Read::PullQueue)?.page, playing, shown, None));
        }
        for (id, c) in self.core.others() {
            let page = c.read_stored(Read::PullQueue)?.page;
            if let Some(offer) = c.offers(playing).then(|| self.offer_of(page, playing, shown.clone(), Some((&id, &c)))).flatten() {
                return Ok(Some(offer));
            }
        }
        Ok(None)
    }

    /// `offer` was taken or turned down: that queue is not offered again.
    pub fn queue_offer_done(&self, offer: QueueOffer) {
        let key = offer.songs.get(offer.index as usize).and_then(|song| song.source.as_deref()).map(member_queue_seen);
        self.remember_queue_place(key.as_deref().unwrap_or(QUEUE_SEEN), offer.place());
    }
}

/// One entry per write, in press order. Even a superseded request keeps the source's
/// cached favorites in use until the request finishes.
pub(crate) struct PendingStar {
    kind: Starrable,
    key: crate::ItemKey,
    profile: std::sync::Weak<crate::Core>,
    ticket: Arc<()>,
    // Only the first write for an item can run. Canceling a waiter leaves
    // the others in the list, still behind the same running write.
    waiting: Option<oneshot::Sender<()>>,
    on: bool,
    fallback: Fallback,
    deferred: Option<(bool, MarkOrigin)>,
    // A caller whose request finished while another still determined the visible mark.
    observers: Vec<Arc<dyn StarsShown>>,
}

#[derive(Clone, Copy)]
enum Fallback {
    Before(Option<bool>),
    Accepted(bool),
    Superseded,
}

impl PendingStar {
    fn active(&self, kind: Starrable, id: &str) -> bool {
        self.kind == kind && self.key.id == id && !matches!(self.fallback, Fallback::Superseded)
    }

    /// Reapply presses in order after following the paired owner's records.
    pub(crate) fn keep_visible(&self, marks: &mut crate::stars::Marks) {
        if !matches!(self.fallback, Fallback::Superseded) && marks.get(self.kind, &self.key.id) != Some(self.on) {
            marks.insert(self.kind, self.key.id.clone(), self.on);
        }
    }

    // A paired write goes straight to the member. A group press or a deferred
    // peer mark tells us where to publish the member's final value.
    fn remember_group(&mut self, profile: &Client, key: &crate::ItemKey) {
        if self.key.source.is_none() && key.source.is_some() {
            self.profile = Arc::downgrade(&profile.core);
            self.key = key.clone();
        }
    }

    fn reveal_on_rollback(&self, reply: StarReply, started: bool) -> Option<bool> {
        let (latest, origin) = self.deferred?;
        if matches!(origin, MarkOrigin::Mirror) {
            // A poll can predate an accepted change. When no write left, restore the
            // original mark regardless of which reservation was canceled last.
            if reply == StarReply::Canceled && !started { return None }
            if matches!(self.fallback, Fallback::Accepted(on) if latest != on) { return None }
        }
        if reply == StarReply::Canceled || latest != self.on { return Some(latest) }
        // Only an explicit peer change can confirm the refused press, and even that
        // can predate an accepted write in the same run of presses.
        match (origin, self.fallback) {
            (MarkOrigin::Peer, Fallback::Before(_)) => Some(latest),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum MarkOrigin {
    /// A snapshot of the playing device's queue can predate our last successful write.
    Mirror,
    /// An explicit library change sent by a nearby device.
    Peer,
    /// A press here sent to the device playing supersedes an earlier write here.
    LocalPress,
}

impl crate::Core {
    /// Discard the old account's presses together with its marks.
    pub(crate) fn clear_stars(&self) {
        drop(self.take_stars());
    }

    /// Dropping the senders wakes waiting tasks. Release any provider locks first.
    pub(crate) fn take_stars(&self) -> (Vec<PendingStar>, Vec<crate::sources::Pending>) {
        // A pending library download also belongs to the account being retired.
        self.account_revision.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut pending = self.starring.lock();
        // Removing a false mark must not expose the old account's last list.
        *self.listed.lock() = Default::default();
        *self.stars.lock() = Default::default();
        (std::mem::take(&mut *pending), std::mem::take(&mut *self.playlist_edits.lock()))
    }

    /// A later press forwarded to the player replaces a queued write without
    /// failing it. A retired account no longer owns the ticket at all.
    pub(crate) fn star_ticket_current(&self, ticket: &Arc<()>) -> NetResult<bool> {
        self.starring.lock().iter().find(|p| Arc::ptr_eq(&p.ticket, ticket))
            .map(|p| !matches!(p.fallback, Fallback::Superseded))
            .ok_or_else(|| crate::providers::nowhere("pending favorite change"))
    }

    /// True if the mark can be shown now. A deferred mark is reported when it is revealed.
    pub(crate) fn mark_from_device(&self, profile: &Client, kind: Starrable, key: crate::ItemKey, on: bool, origin: MarkOrigin) -> bool {
        let mut pending = self.starring.lock();
        let mut deferred = false;
        for press in pending.iter_mut().filter(|p| p.active(kind, &key.id)) {
            match origin {
                MarkOrigin::LocalPress => press.fallback = Fallback::Superseded,
                MarkOrigin::Mirror | MarkOrigin::Peer => {
                    press.remember_group(profile, &key);
                    // A matching queue snapshot does not make an explicit peer change stale.
                    let confirms_peer = matches!((origin, press.deferred), (MarkOrigin::Mirror, Some((value, MarkOrigin::Peer))) if value == on);
                    if !confirms_peer { press.deferred = Some((on, origin)); }
                    deferred = true;
                }
            }
        }
        if !deferred { self.stars.lock().insert(kind, key.id, on); }
        !deferred
    }
}

#[derive(Clone, Copy, PartialEq)]
enum StarReply { Accepted, Refused, Canceled }

/// A press admitted by [`Client::prepare_star`]. The task takes ownership on
/// first poll so canceling it releases the next write even if the caller keeps the handle.
#[cfg_attr(feature = "ffi", derive(uniffi::Object))]
pub struct StarWrite {
    client: Arc<Client>,
    kind: Starrable,
    id: String,
    on: bool,
    press: parking_lot::Mutex<Option<OnItsWay>>,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl StarWrite {
    pub async fn send(&self) -> NetResult<()> {
        let press = self.press.lock().take().ok_or_else(|| crate::providers::nowhere("pending favorite change"))?;
        self.client.star_marked(self.kind, &self.id, self.on, press).await
    }
}

struct OnItsWay {
    core: Arc<crate::Core>,
    ticket: Option<Arc<()>>,
    ready: Option<oneshot::Receiver<()>>,
    started: bool,
    marked: Arc<dyn StarsShown>,
}

impl OnItsWay {
    fn new(core: &Arc<crate::Core>, profile: &Client, kind: Starrable, key: &crate::ItemKey, on: bool, marked: Arc<dyn StarsShown>) -> Self {
        let mut pending = core.starring.lock();
        let previous = core.stars.lock().insert(kind, key.id.clone(), on);
        // A second press sees the first one's optimistic value. Both need the same
        // fallback in case neither is accepted.
        let active = pending.iter().rev().find(|p| p.active(kind, &key.id));
        let fallback = active.map_or(Fallback::Before(previous), |p| p.fallback);
        let deferred = active.and_then(|p| p.deferred);
        let route = active.filter(|p| key.source.is_none() && p.key.source.is_some()).map(|p| (p.profile.clone(), p.key.clone()));
        if key.source.is_some() {
            for p in pending.iter_mut().filter(|p| p.active(kind, &key.id)) {
                p.remember_group(profile, key);
            }
        }
        let (profile, key) = route.unwrap_or_else(|| (Arc::downgrade(&profile.core), key.clone()));
        let ticket = Arc::new(());
        // Even a write superseded on screen can still reach the server.
        let (waiting, ready) = pending.iter().any(|p| p.kind == kind && p.key.id == key.id).then(oneshot::channel).unzip();
        pending.push(PendingStar { kind, key, profile, ticket: ticket.clone(), waiting, on, fallback, deferred, observers: Vec::new() });
        drop(pending);
        let press = Self { core: core.clone(), ticket: Some(ticket), ready, started: false, marked };
        press.marked.moved();
        press
    }

    fn current(&self) -> NetResult<bool> {
        self.core.star_ticket_current(self.ticket.as_ref().expect("unsettled press"))
    }

    async fn turn(&mut self) -> NetResult<bool> {
        if let Some(ready) = self.ready.take() {
            let _ = ready.await;
        }
        // Check even after the predecessor released us. The account or the
        // device handling this favorite could have changed before this poll.
        self.started = self.current()?;
        Ok(self.started)
    }

    fn finish(&mut self, reply: StarReply) {
        let Some(ticket) = self.ticket.take() else { return };
        let mut pending = self.core.starring.lock();
        let Some(at) = pending.iter().position(|p| Arc::ptr_eq(&p.ticket, &ticket)) else { return };
        let press = pending.remove(at);
        let next = if press.waiting.is_none() {
            pending[at..].iter_mut().find(|p| p.kind == press.kind && p.key.id == press.key.id).and_then(|p| p.waiting.take())
        } else {
            None
        };
        self.settle(press, reply, at, pending);
        if let Some(next) = next { let _ = next.send(()); }
    }

    fn settle(&self, mut press: PendingStar, reply: StarReply, at: usize, mut pending: parking_lot::MutexGuard<'_, Vec<PendingStar>>) {
        let PendingStar { kind, on, fallback, .. } = press;
        let id = &press.key.id;
        if matches!(fallback, Fallback::Superseded) { return }

        // Only cancellation can leave an earlier press outstanding. A success
        // becomes the fallback for later presses without changing their visible mark.
        let (earlier, later) = pending.split_at_mut(at);
        if reply == StarReply::Accepted {
            for p in later.iter_mut().filter(|p| p.active(kind, id)) {
                p.fallback = Fallback::Accepted(on);
                p.deferred = None;
            }
        }
        if let Some(newer) = later.iter_mut().rev().find(|p| p.active(kind, id)) {
            newer.observers.append(&mut press.observers);
            newer.observers.push(self.marked.clone());
            return;
        }

        let mut announce = Some(on);
        if reply != StarReply::Accepted {
            let restore = if let Some(waiting) = earlier.iter_mut().rev().find(|p| p.active(kind, id)) {
                // Show the earlier press again, but don't announce it before its reply.
                waiting.observers.extend(press.observers.iter().cloned());
                waiting.observers.push(self.marked.clone());
                announce = None;
                Some(waiting.on)
            } else if let Some(value) = press.reveal_on_rollback(reply, self.started) {
                // Other nearby devices still need to hear about a matching accepted write.
                let confirmed = matches!(fallback, Fallback::Accepted(accepted) if accepted == value);
                announce = (reply == StarReply::Refused || confirmed).then_some(value);
                Some(value)
            } else {
                let restore = match fallback {
                    // Only a write that started can have an unknown outcome.
                    Fallback::Before(_) if reply == StarReply::Canceled && self.started => return,
                    Fallback::Before(value) => value,
                    Fallback::Accepted(value) => Some(value),
                    Fallback::Superseded => return,
                };
                announce = if reply == StarReply::Canceled && matches!(fallback, Fallback::Before(_)) { None } else { restore };
                restore
            };
            self.core.stars.lock().restore(kind, id.clone(), on, restore);
        }
        drop(pending);
        let remote = press.profile.upgrade().and_then(|core| core.remote.lock().upgrade());
        if let Some(remote) = remote {
            remote.sync_mark(kind, press.key, announce);
            // A plugin can write without a UI callback. Deliver the deferred notification
            // even if this write or an earlier accepted press settled the same mark.
            if press.deferred.is_some() || matches!(fallback, Fallback::Accepted(_)) {
                remote.peer_mark_shown();
            }
        }
        for observer in press.observers { observer.moved(); }
        if reply == StarReply::Canceled { self.marked.moved(); }
    }
}

impl Drop for OnItsWay {
    fn drop(&mut self) {
        self.finish(StarReply::Canceled);
    }
}

/// Receives each page of [`Client::read_cached`].
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait PageShown: Send + Sync {
    fn show(&self, page: Page);
}

/// Marks `page` as one whose rest is still coming; false for a page never shown in part.
fn fills_in(page: &mut Page) -> bool {
    match page {
        Page::PlaylistPage { v } => v.filling = true,
        Page::ArtistPage { v } => v.filling = true,
        _ => return false,
    }
    true
}

/// Told whenever this session's star marks move ([`Client::star`], [`Client::star_in`]), and once
/// [`Client::queue_favourites`] corrected the queue: the client asks its seals again.
#[cfg_attr(feature = "ffi", uniffi::export(with_foreign))]
pub trait StarsShown: Send + Sync {
    fn moved(&self);
}

impl Client {
    /// [`Client::read_fetch`] where failing to reach the server is not an error when something was cached
    /// (`stored_digest`); the server's own refusal is.
    pub(crate) async fn read_refresh(&self, read: Read, stored_digest: Option<u64>) -> NetResult<Option<Page>> {
        self.refresh(read, stored_digest, None, false).await
    }

    /// [`Client::read_refresh`] by a reader that just looked and found no fresh page kept: one kept since
    /// is another read's answer, and is not asked for again.
    pub(crate) async fn read_stale(&self, read: Read, stored_digest: Option<u64>) -> NetResult<Option<Page>> {
        self.refresh(read, stored_digest, None, true).await
    }

    /// [`Client::read_refresh`], `parts` getting what the source shows of its answer before the whole, or
    /// [`Client::read_stale`], `stale`.
    async fn refresh(&self, read: Read, stored_digest: Option<u64>, parts: Option<crate::cache_policy::Parts>, stale: bool) -> NetResult<Option<Page>> {
        // Asked while another read of the page is on its way (Home and a widget at a profile's opening), it
        // waits for that answer: a plugin answers one call at a time, so asking again would wait twice.
        use crate::cache_policy::Asked;
        let mut turn = self.turn(&read).await;
        if let Some(t) = turn.as_ref().filter(|t| t.waited) {
            let now = self.read_stored(read.clone())?;
            // A page with a provider's items is never fresh, but it came this moment.
            let came = matches!(t.heard(), Asked::Came(at) if *at == self.core.cache_revision.load(std::sync::atomic::Ordering::Relaxed));
            // A shifted album page may still have its old offline copy after the request finishes.
            let paged = matches!(read, Read::AlbumList { offset, .. } | Read::AlbumsByYear { offset, .. } if offset > 0);
            if now.fresh || came && now.page.is_some() && (!paged || self.kept_lately(&read)?) {
                return Ok(now.page.filter(|_| now.digest != stored_digest));
            }
        }
        // Another read can end between the reader's look and its turn, leaving none to wait for.
        if stale && turn.as_ref().is_some_and(|t| !t.waited) && self.kept_lately(&read)? {
            let now = self.read_stored(read.clone())?;
            if now.fresh {
                return Ok(now.page.filter(|_| now.digest != stored_digest));
            }
        }
        // Nor does each in the row wait out the same unreachable server.
        let failed = turn.as_ref().and_then(|t| if let Asked::Failed(e) = t.heard() { Some(e.clone()) } else { None });
        let answer = match failed {
            Some(e) => Err(e),
            None => {
                let answer = self.read_fetch(read, stored_digest, parts).await;
                if let Some(t) = &mut turn {
                    t.tell(match &answer {
                        Ok(_) => Asked::Came(self.core.cache_revision.load(std::sync::atomic::Ordering::Relaxed)),
                        Err(e) if e.outcome() == nori_net::transport::Outcome::Offline => Asked::Failed(e.clone()),
                        Err(_) => Asked::Nothing,
                    });
                }
                answer
            }
        };
        match answer {
            Err(e) if stored_digest.is_some() && !matches!(e, crate::transport::NetError::Api { .. }) => Ok(None),
            other => other,
        }
    }

    /// `read`'s whole page, once any read of it on its way has ended: the kept one while fresh, else the
    /// source's.
    pub(crate) async fn read_whole(&self, read: Read) -> NetResult<Page> {
        let _turn = self.turn(&read).await;
        let stored = self.read_stored(read.clone())?;
        if let (true, Some(page)) = (stored.fresh, stored.page) {
            return Ok(page);
        }
        // Asked with nothing kept, the source's answer always comes back.
        self.read_fetch(read, None, None).await?.ok_or_else(|| crate::transport::NetError::Parse { reason: "The music source did not return the requested page".into() })
    }

    /// [`Client::read_cached`] with a closure.
    pub(crate) async fn read_cached_each(&self, read: Read, mut each: impl FnMut(Page)) -> NetResult<()> {
        if self.star_on_its_way(&read)? {
            if let Some(page) = self.read_kept(read.clone())? {
                each(page);
                return Ok(());
            }
        }
        self.read_each(read, each).await
    }

    /// Read each answer, refreshing even while a star is on its way.
    pub async fn read_each(&self, read: Read, each: impl FnMut(Page)) -> NetResult<()> {
        self.read_each_for(read, &self.core.session, None, each).await
    }

    /// The pages a queue started from `read`'s songs can come from, while they may still be coming.
    fn listed_origins<'a>(&self, read: &'a Read, source: Option<&'a str>) -> impl Iterator<Item = crate::PageOrigin> + 'a {
        use crate::OriginKind::{Artist, ArtistTop, Playlist};
        let (kinds, id): (&[crate::OriginKind], &str) = match read {
            Read::PlaylistById { id } => (&[Playlist], id),
            // Elsewhere an artist's queue is its albums' songs, not the page's.
            Read::ArtistById { id } if self.core.provider().artist_pages_list_top_songs() => (&[Artist, ArtistTop], id),
            _ => (&[], ""),
        };
        kinds.iter().map(move |kind| crate::PageOrigin::of(*kind, id, source.map(String::from)))
    }

    /// [`Client::read_each`] of a page queues of `plays` start from: what of it came so far is told to
    /// that queue, the page named as `source`'s (a group's member's).
    pub(crate) async fn read_each_for(&self, read: Read, plays: &nori_queue::Session, source: Option<&str>, mut each: impl FnMut(Page)) -> NetResult<()> {
        let others = self.others_for(&read);
        if !others.is_empty() {
            return self.read_each_merged(read, others, each).await;
        }
        let stored = self.screen_stored(&read)?;
        let digest = stored.digest;
        let shown = stored.page.is_some();
        let old_albums = match (&read, &stored.page) {
            (Read::AlbumList { offset, size, .. } | Read::AlbumsByYear { offset, size, .. }, Some(Page::Albums { v }))
                if !stored.fresh && self.core.provider().subsonic_api() => {
                Some((offset.saturating_add(*size) as u32, v.iter().map(|a| a.id.clone()).collect::<Vec<_>>()))
            }
            _ => None,
        };
        if let Some(p) = stored.page {
            each(p);
        }
        if stored.fresh {
            return Ok(());
        }
        // A page never opened before: what the offline index holds of it, while the server answers.
        if let Some(p) = if shown { None } else { self.page_ahead(&read)? } {
            each(p);
        }
        // With nothing shown yet, what the source shows of its answer before the whole comes is shown,
        // marked as such, and the queue learns how far the page has come (`nori_queue::follow`).
        let (parts, mut came) = futures_channel::mpsc::unbounded();
        let mut refresh = std::pin::pin!(self.refresh(read.clone(), digest, (!shown).then_some(parts), true));
        let mut parted = false;
        let answer = loop {
            match futures_util::future::select(refresh.as_mut(), came.next()).await {
                Either::Left((answer, _)) => break answer,
                Either::Right((Some(mut part), _)) => {
                    if fills_in(&mut part) {
                        self.listed_origins(&read, source).for_each(|o| plays.page_listed(o, Listed::Partly));
                        parted = true;
                    }
                    each(self.overlaid(&read, part))
                }
                Either::Right((None, _)) => break refresh.await,
            }
        };
        if let (true, Ok(Some(Page::PlaylistPage { v: crate::PlaylistDetail { songs, .. } } | Page::ArtistPage { v: crate::ArtistDetail { songs, .. } }))) = (parted, &answer) {
            self.listed_origins(&read, source).for_each(|o| plays.page_listed(o, Listed::Whole(songs.len())));
        }
        let answer = match answer {
            // No answer came, and nothing kept was shown: all the offline index holds of it.
            Err(e) if !shown && e.unserved() => match self.indexed_page(&read)? {
                Some(page) => Ok(Some(page)),
                None => Err(e),
            },
            answer => answer,
        };
        if let Some(mut p) = answer? {
            if let (Some((next, old)), Page::Albums { v }) = (old_albums, &p) {
                if old.iter().ne(v.iter().map(|a| &a.id)) {
                    self.stale_album_page(&read, next)?;
                }
            }
            self.preview_edits(&mut p);
            each(p);
        }
        Ok(())
    }

    /// What the offline index holds of the page `read` asks its server for, to show until the answer
    /// comes (an artist's takes octo-fiesta several seconds, which searches its provider for more): an
    /// artist's releases, and an album the index holds whole. None where the page would come and go or
    /// play too little: an album with songs missing, or one the server may add a provider's songs to.
    pub(crate) fn page_ahead(&self, read: &Read) -> NetResult<Option<Page>> {
        if self.core.owns_local_files() {
            return Ok(None);
        }
        // The library's artists and genres, which each client puts in order itself.
        if matches!(read, Read::ArtistIndex | Read::GenreList) {
            return if self.index_current() { self.indexed_page(read) } else { Ok(None) };
        }
        let page = match read {
            // The server lists no songs on others' albums.
            Read::ArtistById { id } if self.core.rules().indexed => {
                crate::providers::local::reads::artist_releases(&self.core, id)?.map(|v| self.overlaid(read, Page::ArtistPage { v }))
            }
            Read::AlbumById { .. } => self.indexed_page(read)?,
            _ => None,
        };
        Ok(match page {
            Some(Page::ArtistPage { mut v }) if !v.albums.is_empty() => {
                v.filling = !self.index_current() || self.core.adds_provider_items();
                Some(Page::ArtistPage { v })
            }
            Some(Page::AlbumPage { v }) if !v.songs.is_empty() && v.album.song_count as usize == v.songs.len() && !self.core.adds_provider_items() => Some(Page::AlbumPage { v }),
            _ => None,
        })
    }

    /// A page of the albums in an order the offline index knows as well as the server, whose library it was
    /// synced from: no request a page, and the same order as turned around. None for the orders the server
    /// keeps (what was added or played last), and until the index was filled whole, with the albums' dates for
    /// those by year.
    pub(crate) fn listed_by_index(&self, read: &Read) -> NetResult<Option<Page>> {
        use crate::browse::AlbumSort;
        let Read::AlbumList { kind: AlbumSort::ByName | AlbumSort::ByArtist | AlbumSort::ArtistRows | AlbumSort::ByYear | AlbumSort::NewReleases, genre: None, .. } = read else { return Ok(None) };
        let undated = matches!(read, Read::AlbumList { kind: AlbumSort::ByYear | AlbumSort::NewReleases, .. }) && !self.core.index_dated();
        if undated || !self.core.rules().indexed || self.core.owns_local_files() || !self.index_lists_albums() {
            return Ok(None);
        }
        Ok(crate::providers::local::reads::page(&self.core, read.clone(), &[])?)
    }

    /// An item's page, an album's, an artist's, a song's or a playlist's, or the first page of a list of
    /// albums, the artists or the genres, as this profile's offline index holds it, for a source that can't
    /// be reached; None for another read, a profile without the index, or an item it doesn't hold. Never kept: the source's own page takes its place once it answers.
    pub(crate) fn indexed_page(&self, read: &Read) -> NetResult<Option<Page>> {
        if !self.core.rules().indexed {
            return Ok(None);
        }
        let page = match read {
            Read::AlbumById { .. } | Read::AlbumSongs { .. } | Read::ArtistById { .. } | Read::SongById { .. } | Read::AlbumList { offset: 0, .. } | Read::GenreList => {
                crate::providers::local::reads::page(&self.core, read.clone(), &[])?
            }
            // As a server lists them: those with an album of their own, not each guest on a song.
            Read::ArtistIndex => self.core.read_index(|c| Ok(Some(Page::Artists { v: crate::providers::local::reads::artists(c, "AND id IN (SELECT artist_id FROM items WHERE server=sid() AND kind=1) ORDER BY name_key", [])? })))?,
            Read::PlaylistById { id } => self.indexed_playlist(id)?,
            Read::PlaylistSongs { id } => self.indexed_playlist(id)?.map(|p| match p {
                Page::PlaylistPage { v } => Page::Songs { v: v.songs },
                p => p,
            }),
            _ => None,
        };
        // An empty list says nothing of the server's.
        let page = page.filter(|p| !matches!(p, Page::Albums { v } if v.is_empty()) && !matches!(p, Page::Artists { v } if v.is_empty()) && !matches!(p, Page::Genres { v } if v.is_empty()));
        Ok(page.map(|p| self.overlaid(read, p)))
    }

    /// Hands the starred songs to the favourites mix: the server's, or the stored ones when it is slow to
    /// answer ([`Client::read_soon`]).
    pub async fn mix_hand_favourites(&self) -> NetResult<()> {
        if let Some(Page::StarredPage { v }) = self.read_soon(Read::StarredItems).await? {
            self.core.mix_favourites(v.songs);
        }
        Ok(())
    }

    /// Makes mix `id` ready for its page (`Core::mix_page`): `shown` once it can be, the favourites as they are
    /// stored, and again when the server's are others.
    pub async fn mix_each(&self, id: String, mut shown: impl FnMut()) -> NetResult<()> {
        if id != FAVOURITES_MIX {
            self.mix_ensure(id, false).await;
            shown();
            return Ok(());
        }
        let stored = self.mix_favourites_kept()?;
        let had = stored.fresh || matches!(self.core.mix_page(id), MixLookup::Ready { sheet } if stored.handed && !sheet.songs.is_empty());
        if had {
            shown();
        }
        if stored.fresh {
            return Ok(());
        }
        match self.mix_favourites_refresh(stored.digest).await {
            Err(e) if !had => return Err(e),
            Ok(changed) if changed || !had => shown(),
            _ => {}
        }
        Ok(())
    }

    /// Mix `id`'s songs, prepared as for its page. Empty for an id no mix has.
    pub async fn mix_songs(&self, id: String) -> NetResult<Vec<Song>> {
        if id == FAVOURITES_MIX {
            self.mix_hand_favourites().await?;
        } else {
            self.mix_ensure(id.clone(), false).await;
        }
        Ok(match self.core.mix_page(id) {
            MixLookup::Ready { sheet } => sheet.songs,
            MixLookup::NotDrawn | MixLookup::Unknown => Vec::new(),
        })
    }

    /// True when random server songs supplied a new draw. Keep the last draw if the songs or
    /// the exclusions could not be read.
    async fn mix_fallback(&self, id: String, day: i64, again: bool) -> bool {
        let Ok(random) = self.songs(Read::RandomSongs { size: MIX_FALLBACK_SONGS, genre: None }).await else { return false };
        self.core.mix_draw(id, day, again, Some(random)) == MixDraw::Drawn
    }
}

/// Where the queue this device last handed the server stood, and the server's queue last offered here
/// ([`Client::queue_offer`]): stored, so neither comes back as an offer after a restart.
pub(crate) const QUEUE_PUSHED: &str = "queue_pushed";
pub(crate) const QUEUE_SEEN: &str = "queue_seen";

/// Closing one member's offer must leave the other members' dismissals intact.
fn member_queue_seen(id: &str) -> String {
    format!("{QUEUE_SEEN}:{id}")
}

impl Client {
    /// Whether a queue is offered at all: not while playing, nor with the offer off or no account's things,
    /// nor in offline mode, which asks the server nothing and whose queue would stream.
    fn offers(&self, playing: bool) -> bool {
        let rules = self.core.rules();
        !playing && rules.account && rules.subsonic && self.settings().in_effect(|p| p.queue_offer && !p.offline_mode)
    }

    /// The offer the server's queue `page` makes against the song shown here (else the queue's, else the one
    /// saved for the next start); the server is `member`'s (its id and client) in a group.
    fn offer_of(&self, page: Option<Page>, playing: bool, shown: Option<crate::ItemKey>, member: Option<(&str, &Client)>) -> Option<QueueOffer> {
        let Some(Page::Queue { mut v, by }) = page else { return None };
        let pushed = match member {
            None => self.queue_place(QUEUE_PUSHED),
            Some((id, c)) => {
                v.songs.iter_mut().for_each(|s| crate::Keyed::of_source(s, id));
                c.queue_place(QUEUE_PUSHED).map(|p| QueuePlace { song: crate::ItemKey { source: Some(id.into()), id: p.song }.text().into_owned(), ..p })
            }
        };
        let here = shown.or_else(|| self.core.session.snapshot().0).or_else(|| {
            let saved = self.core.load_queue().ok()?;
            saved.songs.get(saved.index as usize).map(crate::Keyed::key)
        });
        // Older versions kept one source-qualified song for the entire group.
        let seen = member.and_then(|(id, _)| self.queue_place(&member_queue_seen(id))).or_else(|| self.queue_place(QUEUE_SEEN));
        queue_offer(v, &by, here.as_ref(), playing, pushed.as_ref(), seen.as_ref())
    }

    fn queue_place(&self, key: &str) -> Option<QueuePlace> {
        nori_db::kv_read(&self.core.db.lock(), key).ok().flatten()
    }

    pub(crate) fn remember_queue_place(&self, key: &str, place: Option<QueuePlace>) {
        if let Some(place) = place {
            let _ = nori_db::kv_store(&self.core.db.lock(), key, &place);
        }
    }
}

fn playlist_songs(page: Page) -> Vec<Song> {
    match page {
        Page::Songs { v } => v,
        Page::PlaylistPage { v } => v.songs,
        _ => Vec::new(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ItemKey;
    use crate::client::tests::{block, client};
    use crate::client::NetProfile;

    /// An artist page asks for top songs by the artist's name and id, unless it lists the artist's songs.
    #[test]
    fn an_artist_pages_top_songs_name_the_artist_and_its_id() {
        let artist = crate::Artist { id: "ar1".into(), name: "Daft Punk".into(), ..Default::default() };
        assert!(matches!(artist_top_songs(artist.clone(), false), Some(Read::TopSongs { name, id: Some(id) }) if name == "Daft Punk" && id == "ar1"));
        assert!(artist_top_songs(artist, true).is_none(), "a provider's page lists them");
    }

    /// A server that can't be reached opens an album, an artist and a song its offline index holds, from
    /// the index; one the index doesn't hold fails as before, and a server that answers is the page.
    #[test]
    fn an_unreachable_servers_items_open_from_the_offline_index() {
        use crate::transport::FailureKind;
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let album = crate::Album { id: "al1".into(), name: "Arca".into(), artist: "Arca".into(), artist_id: Some("ar1".into()), ..Default::default() };
        let artist = crate::Artist { id: "ar1".into(), name: "Arca".into(), ..Default::default() };
        let song = |id: &str, track| crate::Song { id: id.into(), title: id.into(), album_id: Some("al1".into()), artist_id: Some("ar1".into()), track, ..Default::default() };
        // A guest on another's album, beside one whose id only starts the same.
        let guest = |id: &str, artist: &str| crate::Song {
            id: id.into(),
            album_id: Some("al2".into()),
            artist_id: Some("ar2".into()),
            artists: vec![crate::ArtistRef { id: "ar2".into(), name: "Björk".into() }, crate::ArtistRef { id: artist.into(), name: artist.into() }],
            ..Default::default()
        };
        let artists = [artist, crate::Artist { id: "ar10".into(), name: "Arca 10".into(), ..Default::default() }];
        crate::db::index(&mut c.core.db.lock(), &artists, &[album], &[song("piel", 1), song("anoche", 2), guest("guest", "ar1"), guest("other", "ar10")]).unwrap();
        let read = |read: Read| {
            let mut pages = Vec::new();
            block(c.read_each(read, |p| pages.push(p))).map(|()| pages)
        };
        wire.fail(FailureKind::Connect);
        let pages = read(Read::AlbumById { id: "al1".into() }).unwrap();
        let [Page::AlbumPage { v }] = &pages[..] else { panic!("one album page: {pages:?}") };
        assert_eq!((v.album.name.as_str(), v.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>()), ("Arca", vec!["piel", "anoche"]));
        wire.fail(FailureKind::Connect);
        let pages = read(Read::ArtistById { id: "ar1".into() }).unwrap();
        let [Page::ArtistPage { v: ahead }, Page::ArtistPage { v }] = &pages[..] else { panic!("its releases, then all the index holds: {pages:?}") };
        assert_eq!((ahead.albums.len(), ahead.songs.len(), v.filling), (1, 0, false));
        assert_eq!((v.albums.len(), v.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>()), (1, vec!["guest"]), "its guest song, not ar10's");
        wire.fail(FailureKind::Connect);
        assert!(matches!(&read(Read::SongById { id: "piel".into() }).unwrap()[..], [Page::OneSong { v: Some(s) }] if s.id == "piel"));
        wire.fail(FailureKind::Connect);
        assert!(read(Read::AlbumById { id: "other".into() }).is_err(), "an album the index doesn't hold");
        wire.answer(r#"{"subsonic-response":{"status":"ok","album":{"id":"al1","name":"Arca (server)","song":[]}}}"#);
        let pages = read(Read::AlbumById { id: "al1".into() }).unwrap();
        assert!(matches!(&pages[..], [Page::AlbumPage { v }] if v.album.name == "Arca (server)"), "the server's own page, the index's never kept: {pages:?}");
    }

    /// An album can be the only page read before going offline. Its credits still open from the song menu.
    #[test]
    fn an_artists_page_opens_offline_from_album_and_song_credits() {
        use crate::transport::FailureKind;
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        wire.answer(r#"{"subsonic-response":{"status":"ok","album":{"id":"a","name":"Duets","artistId":"lead","artist":"Lead","songCount":2,"song":[
            {"id":"one","title":"One","albumId":"a","track":1,"artistId":"lead","artist":"Lead & Guest","artists":[{"id":"lead","name":"Lead"},{"id":"g1","name":"Guest"}]},
            {"id":"two","title":"Two","albumId":"a","track":2,"artistId":"lead","artist":"Lead & Other","artists":[{"id":"lead","name":"Lead"},{"id":"g10","name":"Other"}]}
        ]}}}"#);
        block(c.read_now(Read::AlbumById { id: "a".into() })).unwrap();

        wire.fail(FailureKind::Connect);
        let mut pages = Vec::new();
        block(c.clone().read_each_artist(None, "g1".into(), |p| pages.push(p))).unwrap();
        let [Page::ArtistPage { v }] = &pages[..] else { panic!("the guest's page: {pages:?}") };
        assert_eq!((v.artist.id.as_str(), v.artist.name.as_str()), ("g1", "Guest"));
        assert!(v.albums.is_empty() && !v.filling);
        assert_eq!(v.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["one"]);

        wire.fail(FailureKind::Connect);
        assert_eq!(block(c.artist_songs_of("g1".into())).unwrap().into_iter().map(|s| s.id).collect::<Vec<_>>(), ["one"]);
        wire.fail(FailureKind::Connect);
        let Page::ArtistPage { v } = block(c.read_now(Read::ArtistById { id: "lead".into() })).unwrap() else { panic!() };
        assert_eq!(v.artist.name, "Lead");
        assert_eq!(v.albums.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["a"]);
        assert!(v.songs.is_empty(), "the release already holds both songs");
        wire.fail(FailureKind::Connect);
        assert!(block(c.read_now(Read::ArtistById { id: "g".into() })).is_err(), "no such credit");
        assert!(c.core.indexed_artist("g1").is_none(), "opening a credit leaves the index alone");
    }

    /// A page never opened before shows what the offline index holds while the server answers (#479: an
    /// artist stayed grey for the 5 s octo-fiesta took), then the server's: an artist's releases, their
    /// count not said while more may come, and an album the index holds whole.
    #[test]
    fn a_page_shows_from_the_offline_index_until_the_server_answers() {
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let album = |id: &str, artist: &str, songs: u32| crate::Album { id: id.into(), name: id.into(), artist_id: Some(artist.into()), song_count: songs, ..Default::default() };
        let song = |id: &str, album: &str| Song { id: id.into(), title: id.into(), album_id: Some(album.into()), artist_id: Some("ar1".into()), ..Default::default() };
        let artists = [crate::Artist { id: "ar1".into(), name: "Arca".into(), ..Default::default() }];
        let index = |albums: &[crate::Album], songs: &[Song]| crate::db::index(&mut c.core.db.lock(), &artists, albums, songs).unwrap();
        index(&[album("whole", "ar1", 1), album("part", "ar1", 2)], &[song("one", "whole"), song("two", "part")]);
        // What the read shows before the server's answer, then all it showed.
        let read = |read: Read, answer: &str| {
            let pages = std::cell::RefCell::new(Vec::new());
            let mut asked = std::pin::pin!(c.read_each(read, |p| pages.borrow_mut().push(p)));
            *wire.held.lock() = true;
            wire.answer(answer);
            assert!(futures_util::FutureExt::now_or_never(asked.as_mut()).is_none(), "the server has not answered");
            let before = pages.borrow().len();
            wire.release();
            block(asked.as_mut()).unwrap();
            (before, pages.take())
        };
        let artist = |albums: &str| format!(r#"{{"subsonic-response":{{"status":"ok","artist":{{"id":"ar1","name":"Arca","album":[{albums}]}}}}}}"#);
        let album_answer = |id: &str| format!(r#"{{"subsonic-response":{{"status":"ok","album":{{"id":"{id}","name":"{id}","songCount":1,"song":[{{"id":"one","title":"one","isDir":false}}]}}}}}}"#);

        // A song on another's album is no part of the page the server answers, only of the one offline.
        index(&[album("others", "ar9", 1)], &[song("guest", "others")]);
        let Some(Page::ArtistPage { v: ahead }) = c.page_ahead(&Read::ArtistById { id: "ar1".into() }).unwrap() else { panic!() };
        let Some(Page::ArtistPage { v: offline }) = c.indexed_page(&Read::ArtistById { id: "ar1".into() }).unwrap() else { panic!() };
        assert_eq!((ahead.albums.len(), ahead.release_songs, ahead.songs.len()), (2, Some(3), 0));
        assert_eq!((offline.albums.len(), offline.release_songs, offline.songs.len()), (2, Some(3), 1));

        let (before, pages) = read(Read::ArtistById { id: "ar1".into() }, &artist(r#"{"id":"whole","name":"whole","songCount":1},{"id":"part","name":"part","songCount":2},{"id":"new","name":"new","songCount":3}"#));
        let [Page::ArtistPage { v: ahead }, Page::ArtistPage { v }] = &pages[..] else { panic!("the index's page, then the server's: {pages:?}") };
        assert_eq!((before, ahead.albums.len(), ahead.filling), (1, 2, true), "shown at once; the index was never synced whole");
        assert_eq!((v.albums.len(), v.release_songs, v.filling), (3, Some(6), false));

        assert_eq!(read(Read::AlbumById { id: "whole".into() }, &album_answer("whole")).0, 1, "an album the index holds whole");
        assert_eq!(read(Read::AlbumById { id: "part".into() }, &album_answer("part")).0, 0, "one with a song missing would play too little");
        // Opened again it shows what was kept, once.
        assert_eq!(block(async { let mut n = 0; c.read_each(Read::AlbumById { id: "whole".into() }, |_| n += 1).await.map(|()| n) }).unwrap(), 1);

        // Synced whole, an artist's page is the server's already, unless it adds a provider's releases.
        c.core.kv_put("index.synced_state", "1");
        crate::db::index(&mut c.core.db.lock(), &[crate::Artist { id: "ar2".into(), name: "Björk".into(), ..Default::default() }], &[album("homogenic", "ar2", 1)], &[]).unwrap();
        let (_, pages) = read(Read::ArtistById { id: "ar2".into() }, &artist(r#"{"id":"homogenic","name":"h","songCount":1},{"id":"ext-deezer-album-1","name":"Post","songCount":11}"#));
        assert!(matches!(&pages[0], Page::ArtistPage { v } if !v.filling), "{pages:?}");
        index(&[album("other", "ar3", 1)], &[song("three", "other")]);
        crate::db::index(&mut c.core.db.lock(), &[crate::Artist { id: "ar3".into(), name: "Sega".into(), ..Default::default() }], &[], &[]).unwrap();
        let (before, pages) = read(Read::ArtistById { id: "ar3".into() }, &artist(""));
        assert!(before == 1 && matches!(&pages[0], Page::ArtistPage { v } if v.filling), "it listed a provider's album: {pages:?}");
        assert_eq!(read(Read::AlbumById { id: "other".into() }, &album_answer("other")).0, 0, "whose songs it may add to an album too");
    }

    /// Once the index was filled whole, the albums come from it in the orders it has, no request a page,
    /// and the artists and genres show from it while the server answers; what the server alone orders is
    /// asked of it.
    #[test]
    fn a_synced_library_lists_without_waiting() {
        use crate::browse::AlbumSort;
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let album = |id: &str, artist: &str, year| crate::Album { id: id.into(), name: id.into(), artist: artist.into(), artist_id: Some(artist.into()), year, song_count: 1, ..Default::default() };
        let artists = ["ann", "bob", "guest"].map(|id| crate::Artist { id: id.into(), name: id.into(), ..Default::default() });
        let song = Song { id: "s".into(), title: "s".into(), album_id: Some("b".into()), genre: Some("Rock".into()), ..Default::default() };
        crate::db::index(&mut c.core.db.lock(), &artists, &[album("b", "ann", 1990), album("a", "bob", 1980), album("c", "ann", 2000)], &[song]).unwrap();
        let list = |kind, offset| Read::AlbumList { kind, size: 2, offset, genre: None };
        let names = |read: Read| {
            let mut pages = Vec::new();
            block(c.read_each(read, |p| {
                pages.push(match p {
                    Page::Artists { v } => v.into_iter().map(|a| a.name).collect::<Vec<_>>(),
                    Page::Genres { v } => v.into_iter().map(|g| g.name).collect(),
                    p => p.albums().into_iter().map(|a| a.id).collect(),
                });
            }))
            .map(|()| pages)
        };
        wire.fail(crate::transport::FailureKind::Connect);
        assert_eq!(names(list(AlbumSort::ByName, 0)).unwrap(), [["a", "b"]], "out of reach, never synced: what the index has");
        assert_eq!(wire.asked().len(), 1, "after asking");

        c.core.kv_put("index.synced_state", "1");
        c.core.kv_put("index.synced_dates", "1");
        let asked = wire.asked().len();
        assert_eq!(names(list(AlbumSort::ByName, 0)).unwrap(), [["a", "b"]]);
        assert_eq!(names(list(AlbumSort::ByName, 2)).unwrap(), [["c"]]);
        assert_eq!(names(list(AlbumSort::ByYear, 0)).unwrap(), [["c", "b"]]);
        assert_eq!(names(list(AlbumSort::ByArtist, 0)).unwrap(), [["b", "c"]]);
        assert_eq!(wire.asked().len(), asked, "no request");
        wire.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"new","name":"new"}]}}}"#);
        assert_eq!(names(list(AlbumSort::Newest, 0)).unwrap(), [["new"]], "the server's own order");
        wire.answer(r#"{"subsonic-response":{"status":"ok","artists":{"index":[{"name":"A","artist":[{"id":"ann","name":"ann"},{"id":"bob","name":"bob"},{"id":"cat","name":"cat"}]}]}}}"#);
        assert_eq!(names(Read::ArtistIndex).unwrap(), [vec!["ann", "bob"], vec!["ann", "bob", "cat"]], "the index's at once, then the server's");
        wire.answer(r#"{"subsonic-response":{"status":"ok","genres":{"genre":[{"value":"Rock","songCount":1}]}}}"#);
        assert_eq!(names(Read::GenreList).unwrap().first().unwrap(), &["Rock"]);
    }

    /// A server that lists nothing of its library to the sync leaves an index of what was browsed alone,
    /// which says nothing of its albums: it is asked for each page of them. So it is where an older nori
    /// synced and far fewer songs are here than the server counted.
    #[test]
    fn an_index_of_what_was_browsed_lists_no_albums_for_the_server() {
        use crate::browse::AlbumSort;
        for older in [false, true] {
            let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
            c.core.kv_put("index.synced_state", if older { "300 a" } else { "0 a" });
            if !older {
                c.core.kv_put("index.synced_albums", "0");
            }
            for offset in [0, 2] {
                let mut ids = Vec::new();
                wire.answer(r#"{"subsonic-response":{"status":"ok","albumList2":{"album":[{"id":"a","name":"a"}]}}}"#);
                block(c.read_each(Read::AlbumList { kind: AlbumSort::ByName, size: 2, offset, genre: None }, |p| ids = p.albums().into_iter().map(|a| a.id).collect())).unwrap();
                assert_eq!(ids, ["a"], "from {offset}, synced by an older nori: {older}");
            }
        }
    }

    /// A sync asks whether the server's own list ends where the index does: one that finds a single album to
    /// a search and lists many more is asked for its pages.
    #[test]
    fn a_sync_tells_whether_the_server_lists_the_albums_it_gave() {
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let same = |listed: &str| {
            wire.answer(&format!(r#"{{"subsonic-response":{{"status":"ok","albumList2":{{"album":[{listed}]}}}}}}"#));
            block(c.lists_as_indexed()).unwrap()
        };
        assert!(!block(c.lists_as_indexed()).unwrap(), "nothing indexed");
        assert!(wire.asked().is_empty(), "nothing to ask of");
        let album = |id: &str| crate::Album { id: id.into(), name: id.into(), ..Default::default() };
        crate::db::index(&mut c.core.db.lock(), &[], &[album("a"), album("b")], &[]).unwrap();
        assert!(same(r#"{"id":"b","name":"b"}"#), "the last of both");
        assert!(wire.asked().last().unwrap().contains("offset=1"));
        assert!(!same(""), "the server lists fewer");
        assert!(!same(r#"{"id":"b","name":"b"},{"id":"c","name":"c"}"#), "or more");
    }

    /// Playing an artist asks a server for none of the albums the index holds whole, and with the server
    /// out of reach plays what the index has, asking it once, not once an album.
    #[test]
    fn an_artist_plays_from_the_offline_index() {
        use crate::transport::FailureKind;
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let album = |id: &str, songs: u32| crate::Album { id: id.into(), name: id.into(), artist_id: Some("ar1".into()), song_count: songs, ..Default::default() };
        let song = |id: &str, album: &str| Song { id: id.into(), title: id.into(), album_id: Some(album.into()), artist_id: Some("ar1".into()), ..Default::default() };
        let artist = crate::Artist { id: "ar1".into(), name: "Arca".into(), ..Default::default() };
        crate::db::index(&mut c.core.db.lock(), &[artist], &[album("one", 1), album("two", 1), album("part", 3), album("rest", 3)], &[song("a", "one"), song("b", "two"), song("c", "part"), song("d", "rest")]).unwrap();
        let listed = r#"{"id":"one","name":"one","songCount":1},{"id":"two","name":"two","songCount":1},{"id":"part","name":"part","songCount":3}"#;
        wire.route("getArtist", &format!(r#"{{"subsonic-response":{{"status":"ok","artist":{{"id":"ar1","name":"Arca","album":[{listed}]}}}}}}"#));
        wire.route("getAlbum", r#"{"subsonic-response":{"status":"ok","album":{"id":"part","name":"part","song":[{"id":"c","title":"c","isDir":false},{"id":"c2","title":"c2","isDir":false}]}}}"#);
        let plays = || block(c.artist_songs_of("ar1".into())).unwrap().into_iter().map(|s| s.id).collect::<Vec<_>>();
        let asked = |part: &str| wire.asked().iter().filter(|u| u.contains(part)).count();
        assert_eq!(plays(), ["a", "b", "c", "c2"]);
        assert_eq!(asked("getAlbum"), 1, "only the album the index has a part of");

        let (c2, wire2) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        crate::db::index(&mut c2.core.db.lock(), &[crate::Artist { id: "ar1".into(), name: "Arca".into(), ..Default::default() }], &[album("part", 3), album("rest", 3)], &[song("c", "part"), song("d", "rest")]).unwrap();
        wire2.fail(FailureKind::Timeout);
        wire2.fail(FailureKind::Timeout);
        let mut away = block(c2.artist_songs_of("ar1".into())).unwrap().into_iter().map(|s| s.id).collect::<Vec<_>>();
        away.sort();
        assert_eq!(away, ["c", "d"]);
        assert!(wire2.asked().len() <= 3, "{:?}", wire2.asked());
    }

    /// Reads waiting in a row for one page end with the read they waited for: its answer, though a page with
    /// a provider's items is never fresh, or its failure, not each waiting out the same dead server.
    #[test]
    fn readers_in_a_row_share_an_answer_and_a_failure() {
        use crate::transport::{FailureKind, NetError};
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        *wire.pends.lock() = true;
        let read = || c.cached_or_fetched(Read::AlbumById { id: "al".into() });
        wire.answer(r#"{"subsonic-response":{"status":"ok","album":{"id":"al","name":"al","song":[{"id":"ext-deezer-song-1","title":"x","isDir":false}]}}}"#);
        let (a, b) = block(futures_util::future::join(read(), read()));
        for answer in [a, b] {
            let Some(Page::AlbumPage { v }) = answer.unwrap() else { panic!("expected an album") };
            assert_eq!(v.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["ext-deezer-song-1"]);
        }
        assert_eq!(wire.asked().len(), 1, "one request for both");

        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        *wire.pends.lock() = true;
        let read = || c.cached_or_fetched(Read::AlbumById { id: "al".into() });
        wire.fail(FailureKind::Timeout);
        let (a, b, d) = block(futures_util::future::join3(read(), read(), read()));
        for answer in [a, b, d] {
            assert!(matches!(answer, Err(NetError::Transport { kind: FailureKind::Timeout, .. })), "{answer:?}");
        }
        assert_eq!(wire.asked().len(), 1, "one wait for all");
        wire.fail(FailureKind::Connect);
        assert!(matches!(block(read()), Err(NetError::Transport { kind: FailureKind::Connect, .. })));
        assert_eq!(wire.asked().len(), 2, "a later reader asks anew");
    }

    /// Another read can answer after a reader looked and before its turn. It takes that answer; a refresh
    /// asked for as such still asks.
    #[test]
    fn a_page_that_came_since_the_look_is_not_asked_again() {
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let read = || Read::AlbumById { id: "al".into() };
        let album = r#"{"subsonic-response":{"status":"ok","album":{"id":"al","name":"al","song":[{"id":"one","title":"one","isDir":false}]}}}"#;
        let looked = c.read_stored(read()).unwrap();
        assert!(looked.page.is_none());
        wire.answer(album);
        block(c.cached_or_fetched(read())).unwrap().unwrap();
        let late = block(c.read_stale(read(), looked.digest)).unwrap();
        assert!(matches!(late, Some(Page::AlbumPage { v }) if v.songs.len() == 1));
        assert_eq!(wire.asked().len(), 1, "the other read's answer");

        let kept = c.read_stored(read()).unwrap().digest;
        assert!(block(c.read_stale(read(), kept)).unwrap().is_none(), "the page the reader has");
        wire.answer(album);
        assert!(block(c.read_refresh(read(), kept)).unwrap().is_none());
        assert_eq!(wire.asked().len(), 2, "a refresh asks");
    }

    /// Behind a proxy a stopped server answers 502: a page the index holds opens as when nothing answers.
    #[test]
    fn a_server_down_behind_its_proxy_opens_pages_from_the_index() {
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let song = Song { id: "one".into(), title: "one".into(), album_id: Some("al".into()), ..Default::default() };
        crate::db::index(&mut c.core.db.lock(), &[], &[crate::Album { id: "al".into(), name: "Arca".into(), song_count: 2, ..Default::default() }], &[song]).unwrap();
        wire.answers.lock().push_back(Ok((502, b"<html>Bad Gateway</html>".to_vec())));
        let mut last = None;
        block(c.read_each(Read::AlbumById { id: "al".into() }, |p| last = Some(p))).unwrap();
        assert!(matches!(last, Some(Page::AlbumPage { v }) if v.songs.len() == 1));
    }

    /// A refresh of Home that finds no server leaves what was kept on the page, and for the next start.
    #[test]
    fn a_refresh_that_fails_keeps_the_pages() {
        use crate::transport::FailureKind;
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let read = || Read::AlbumList { kind: crate::browse::AlbumSort::Random, size: 2, offset: 0, genre: None };
        let albums = |id: &str| format!(r#"{{"subsonic-response":{{"status":"ok","albumList2":{{"album":[{{"id":"{id}","name":"{id}"}}]}}}}}}"#);
        let shown = || {
            let mut pages = Vec::new();
            block(c.read_each(read(), |p| pages.push(p.albums().into_iter().map(|a| a.id).collect::<String>()))).map(|()| pages)
        };
        wire.answer(&albums("one"));
        assert_eq!(shown().unwrap(), ["one"]);
        c.drop_cached(crate::browse::home_refresh_drops()).unwrap();
        wire.fail(FailureKind::Connect);
        assert_eq!(shown().unwrap(), ["one"], "asked, and kept");
        wire.answer(&albums("two"));
        assert_eq!(shown().unwrap(), ["one", "two"], "a new draw once it answers");
    }

    /// A server's sync keeps its playlists for the offline index: offline, a playlist opens and plays from
    /// what was kept. The next sync reads again only those changed since, and drops those gone.
    #[test]
    fn a_servers_playlists_are_kept_for_the_offline_index() {
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let listed = |lists: &[(&str, &str)]| {
            let lists: Vec<String> = lists.iter().map(|(id, changed)| format!(r#"{{"id":"{id}","name":"{id}","songCount":1,"changed":"{changed}"}}"#)).collect();
            format!(r#"{{"subsonic-response":{{"status":"ok","playlists":{{"playlist":[{}]}}}}}}"#, lists.join(","))
        };
        let playlist = |id: &str, song: &str| format!(r#"{{"subsonic-response":{{"status":"ok","playlist":{{"id":"{id}","name":"{id}","entry":[{{"id":"{song}","title":"{song}","isDir":false}}]}}}}}}"#);
        let asked = |part: &str| wire.asked().iter().filter(|u| u.contains(part)).count();
        let offline_songs = |id: &str| {
            let mut pages = Vec::new();
            block(c.read_each(Read::PlaylistById { id: id.into() }, |p| pages.push(p))).ok()?;
            match pages.pop() {
                Some(Page::PlaylistPage { v }) => Some(v.songs.into_iter().map(|s| s.id).collect::<Vec<_>>()),
                _ => None,
            }
        };
        wire.route("getPlaylists", &listed(&[("p1", "2026-12-01T00:00:00Z"), ("p2", "2026-12-01T00:00:00Z")]));
        wire.route("id=p1", &playlist("p1", "one"));
        wire.route("id=p2", &playlist("p2", "two"));
        block(c.index_playlists()).unwrap();
        for part in ["getPlaylists", "id=p1", "id=p2"] {
            wire.unroute(part);
        }
        assert_eq!(offline_songs("p1"), Some(vec!["one".to_string()]), "opened offline from what the sync kept");
        assert_eq!(block(c.playlist_songs_of("p2".into())).unwrap().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["two"], "and played");

        wire.route("getPlaylists", &listed(&[("p1", "2026-12-01T00:00:00Z")]));
        wire.route("id=p1", &playlist("p1", "one"));
        let before = asked("id=p1");
        block(c.index_playlists()).unwrap();
        assert_eq!(asked("id=p1"), before, "unchanged: not read again");
        wire.unroute("getPlaylists");
        assert_eq!(offline_songs("p2"), None, "no longer listed: dropped");

        // Opened, then changed: opening it offline and playing it offline give what the sync read.
        wire.unroute("id=p1");
        wire.route("id=p1", &playlist("p1", "opened"));
        let opened = block(c.read_now(Read::PlaylistById { id: "p1".into() })).unwrap();
        assert!(matches!(opened, Page::PlaylistPage { v } if v.songs[0].id == "opened"));
        wire.route("getPlaylists", &listed(&[("p1", "2026-12-12T00:00:00Z")]));
        wire.unroute("id=p1");
        wire.route("id=p1", &playlist("p1", "new"));
        block(c.index_playlists()).unwrap();
        assert_eq!(asked("id=p1"), before + 2, "changed: read again");
        for part in ["getPlaylists", "id=p1"] {
            wire.unroute(part);
        }
        assert_eq!(offline_songs("p1"), Some(vec!["new".to_string()]));
        assert_eq!(block(c.playlist_songs_of("p1".into())).unwrap().iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["new"], "the same played");

        // A sync keeps them before its songs, which may take long or fail.
        wire.route("getPlaylists", &listed(&[("p3", "2026-12-13T00:00:00Z")]));
        wire.route("id=p3", &playlist("p3", "three"));
        assert!(block(c.sync_library()).is_err(), "its songs could not be read");
        for part in ["getPlaylists", "id=p3"] {
            wire.unroute(part);
        }
        assert_eq!(offline_songs("p3"), Some(vec!["three".to_string()]));
    }

    /// The playlists kept for offline are gone through once a day while the library stays as it is, and one
    /// the server fills by its rules is read again then, changed or not.
    #[test]
    fn kept_playlists_are_looked_at_daily() {
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let listed = |id: &str, read_only: bool| format!(r#"{{"id":"{id}","name":"{id}","changed":"2026-12-01T00:00:00Z","readonly":{read_only}}}"#);
        wire.route("getPlaylists", &format!(r#"{{"subsonic-response":{{"status":"ok","playlists":{{"playlist":[{},{}]}}}}}}"#, listed("own", false), listed("rules", true)));
        for id in ["own", "rules"] {
            wire.route(&format!("id={id}"), &format!(r#"{{"subsonic-response":{{"status":"ok","playlist":{{"id":"{id}","name":"{id}","entry":[]}}}}}}"#));
        }
        let asked = |part: &str| wire.asked().iter().filter(|u| u.contains(part)).count();
        block(c.index_playlists_daily());
        assert_eq!(asked("getPlaylists"), 0, "the first sync brings them");
        c.core.kv_put("index.synced_state", "1");
        block(c.index_playlists_daily());
        block(c.index_playlists_daily());
        assert_eq!((asked("getPlaylists"), asked("id=own"), asked("id=rules")), (1, 1, 1), "once");
        c.core.kv_put("indexed_playlists_at", "1");
        c.core.kept.lock().clear();
        c.core.db.lock().execute("UPDATE cache SET ts=1", []).unwrap();
        block(c.index_playlists_daily());
        assert_eq!((asked("getPlaylists"), asked("id=own"), asked("id=rules")), (2, 1, 2));
    }

    /// Keeping a playlist downloaded follows only what the server answers: one that can't be read now
    /// leaves its downloads as they are, never following the copy kept for the offline index, which can
    /// be older than them.
    #[test]
    fn a_kept_playlist_never_follows_its_offline_copy() {
        use crate::transport::FailureKind;
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let song = |id: &str| Song { id: id.into(), title: id.into(), ..Default::default() };
        wire.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"p1","name":"p1","changed":"2026-12-01T00:00:00Z"}]}}}"#);
        wire.route("id=p1", r#"{"subsonic-response":{"status":"ok","playlist":{"id":"p1","name":"p1","entry":[{"id":"one","title":"one","isDir":false}]}}}"#);
        block(c.index_playlists()).unwrap();
        wire.unroute("id=p1");
        // Kept downloaded once "two" was added to it.
        c.core.download_playlist("p1".into(), vec![song("one"), song("two")]).unwrap();
        wire.fail(FailureKind::Connect);
        let change = block(c.kept_playlists_sync(crate::transfers::KeptCheck::Opened)).unwrap();
        assert!(change.gone.is_empty(), "\"two\" is still kept: {change:?}");
        assert_eq!(nori_transfers::kept::kept(&mut c.core.db.lock()).unwrap(), ["p1"]);
    }

    fn loved(wire: &crate::client::tests::Fake, songs: &[&str]) {
        let song: Vec<_> = songs.iter().map(|id| serde_json::json!({"id": id, "title": id})).collect();
        wire.unroute("getStarred2");
        wire.route("getStarred2", &serde_json::json!({"subsonic-response": {"status": "ok", "starred2": {"song": song}}}).to_string());
    }

    /// Favorites kept downloaded follow the hearts, pressed here or elsewhere: a new one is downloaded, and
    /// one unstarred goes unless it was downloaded by itself.
    #[test]
    fn favorites_kept_downloaded_follow_the_hearts() {
        use crate::transfers::{favorites_kept_id, KeptCheck::Opened};
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let song = |id: &str| Song { id: id.into(), title: id.into(), ..Default::default() };
        let own = |ids: &[&str]| ids.iter().map(|id| ItemKey::own(*id)).collect::<Vec<_>>();
        loved(&wire, &["a", "b"]);
        assert_eq!(block(c.kept_favorites_written(None)).unwrap(), Default::default(), "not kept: nothing is downloaded or asked");
        assert!(wire.asked().is_empty());

        c.core.download_queue(vec![song("mine")]).unwrap();
        let first = c.core.download_playlist(favorites_kept_id(), vec![song("a"), song("mine")]).unwrap();
        assert_eq!(first.queued.fresh, own(&["a"]));
        loved(&wire, &["b", "a", "mine"]);
        assert_eq!(block(c.kept_favorites_written(None)).unwrap().queued.fresh, own(&["b"]), "starred here");
        loved(&wire, &["c", "b", "a", "mine"]);
        assert_eq!(block(c.kept_playlists_sync(Opened)).unwrap().queued.fresh, own(&["c"]), "starred on another device");
        loved(&wire, &["c", "b"]);
        assert_eq!(block(c.kept_favorites_written(None)).unwrap().gone, own(&["a"]), "a song downloaded by itself stays");

        wire.unroute("getStarred2");
        wire.fail(crate::transport::FailureKind::Connect);
        assert!(block(c.kept_favorites_written(None)).is_err());
        loved(&wire, &[]);
        assert_eq!(block(c.kept_playlists_sync(Opened)).unwrap().gone, own(&["b", "c"]), "an unreachable server removed nothing");

        loved(&wire, &["d"]);
        assert_eq!(block(c.kept_playlists_sync(Opened)).unwrap().queued.fresh, own(&["d"]), "emptied, they stay kept");
        c.core.download_remove(ItemKey::own("d")).unwrap();
        loved(&wire, &["d", "e"]);
        assert_eq!(block(c.kept_favorites_written(None)).unwrap(), Default::default(), "their downloads removed, they are let go");
        assert_eq!(block(c.kept_playlists_sync(Opened)).unwrap(), Default::default());
    }

    const KEPT_PAIR: &str = r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"p","name":"p"},{"id":"q","name":"q"}]}}}"#;

    fn playlist_holds(wire: &crate::client::tests::Fake, id: &str, songs: &[&str]) {
        let entry: Vec<_> = songs.iter().map(|song| serde_json::json!({"id": song, "title": song})).collect();
        let reply = serde_json::json!({"subsonic-response": {"status": "ok", "playlist": {"id": id, "name": id, "entry": entry}}});
        let route = format!("id={id}");
        wire.unroute(&route);
        wire.route(&route, &reply.to_string());
    }

    fn kept_pair() -> (Arc<Client>, Arc<crate::client::tests::Fake>) {
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        wire.route("getPlaylists", KEPT_PAIR);
        for id in ["p", "q"] {
            c.core.download_playlist(id.into(), vec![Song::only_id(id.into())]).unwrap();
            playlist_holds(&wire, id, &[id]);
        }
        c.core.download_settle(vec![ItemKey::own("p"), ItemKey::own("q")], vec![true; 2]).unwrap();
        (c, wire)
    }

    #[test]
    fn a_kept_playlist_edit_survives_sync_waiting_for_another_playlist() {
        use crate::sources::{PlaylistChange, PlaylistChanged};
        use futures_util::FutureExt;
        let (c, wire) = kept_pair();
        *wire.held_route.lock() = Some("id=q".into());
        let mut sync = std::pin::pin!(c.kept_playlists_sync(crate::transfers::KeptCheck::Opened));
        assert!(sync.as_mut().now_or_never().is_none());
        assert!(wire.asked().last().unwrap().contains("id=q"));

        wire.route("updatePlaylist", crate::client::tests::OK);
        playlist_holds(&wire, "p", &["p", "new"]);
        let playlist = crate::Playlist { id: "p".into(), name: "p".into(), owner: Some("u".into()), ..Default::default() };
        let add = PlaylistChange::Add { songs: vec![Song::only_id("new".into())] };
        let PlaylistChanged::Done { kept } = block(c.clone().playlist_change(playlist, add)).unwrap() else { panic!("refused") };
        assert_eq!(kept.queued.fresh, [ItemKey::own("new")]);
        c.core.download_settle(kept.queued.fresh, vec![true]).unwrap();
        wire.release();
        assert_eq!(block(sync).unwrap(), Default::default());
        let offline = c.core.downloaded_playlist("p".into(), None, false).unwrap().unwrap();
        assert_eq!(offline.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["p", "new"]);
    }

    /// The server has dropped x from p. Stop a sync before q answers or fails to save.
    fn pair_losing_x() -> (Arc<Client>, Arc<crate::client::tests::Fake>) {
        let (c, wire) = kept_pair();
        c.core.download_playlist("p".into(), vec![Song::only_id("p".into()), Song::only_id("x".into())]).unwrap();
        c.core.download_settle(vec![ItemKey::own("x")], vec![true]).unwrap();
        (c, wire)
    }

    fn canceled_kept_sync() -> (Arc<Client>, Arc<crate::client::tests::Fake>) {
        use futures_util::FutureExt;
        let (c, wire) = pair_losing_x();
        *wire.held_route.lock() = Some("id=q".into());
        assert!(c.kept_playlists_sync(crate::transfers::KeptCheck::Opened).now_or_never().is_none());
        assert!(wire.asked().last().unwrap().contains("id=q"));
        wire.release();
        (c, wire)
    }

    #[test]
    fn a_kept_playlist_needs_its_own_answer_before_removing_downloads() {
        let (c, wire) = pair_losing_x();
        let sync = || block(c.kept_playlists_sync(crate::transfers::KeptCheck::Opened)).unwrap();
        wire.unroute("id=q");
        for bad in [
            r#"{"subsonic-response":{"status":"ok","playlist":{}}}"#,
            r#"{"subsonic-response":{"status":"ok","playlist":{"id":"p","entry":[{"id":"other","title":"Other"}]}}}"#,
            r#"{"subsonic-response":{"status":"ok","playlist":{"id":"q","songCount":2}}}"#,
            r#"{"subsonic-response":{"status":"ok","playlist":{"id":"q","songCount":2,"entry":[{"id":"q","title":"q"}]}}}"#,
            r#"{"subsonic-response":{"status":"ok","playlist":{"id":"q","entry":[{}]}}}"#,
        ] {
            wire.answer(bad);
            assert_eq!(sync(), Default::default(), "{bad}");
            let offline = c.core.downloaded_playlist("q".into(), None, false).unwrap().unwrap();
            assert_eq!(offline.songs[0].id, "q");
        }
        playlist_holds(&wire, "q", &["x"]);
        assert_eq!(sync().gone, [ItemKey::own("q")], "x moved to q");
        playlist_holds(&wire, "q", &[]);
        assert_eq!(sync().gone, [ItemKey::own("x")], "q is now empty");
    }

    #[test]
    fn a_failed_kept_playlist_retry_waits_for_the_destination_before_removing_downloads() {
        for destination in [Some(&["q", "x"][..]), Some(&["q"][..]), None] {
            let (c, wire) = canceled_kept_sync();
            let sync = || block(c.kept_playlists_sync(crate::transfers::KeptCheck::Opened)).unwrap();
            wire.unroute("id=q");
            wire.fail(crate::transport::FailureKind::Connect);
            assert_eq!(sync(), Default::default());

            if let Some(songs) = destination {
                playlist_holds(&wire, "q", songs);
                if songs.contains(&"x") {
                    assert_eq!(sync(), Default::default(), "x moved to q");
                    let offline = c.core.downloaded_playlist("q".into(), None, false).unwrap().unwrap();
                    assert_eq!(offline.songs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["q", "x"]);
                    playlist_holds(&wire, "q", &["q"]);
                }
                assert_eq!(sync().gone, [ItemKey::own("x")]);
            } else {
                wire.unroute("getPlaylists");
                wire.route("getPlaylists", r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"p","name":"p"}]}}}"#);
                assert_eq!(sync().gone, [ItemKey::own("q"), ItemKey::own("x")]);
            }
            assert_eq!(sync(), Default::default());
        }
    }

    #[test]
    fn another_sources_list_cannot_finish_an_interrupted_kept_playlist_sync() {
        let (c, wire) = canceled_kept_sync();
        c.core.source_added("yt".into(), crate::providers::fake::source(String::new(), "yt")).unwrap();
        wire.unroute("getPlaylists");
        wire.fail(crate::transport::FailureKind::Connect);
        let retry = block(c.kept_playlists_sync(crate::transfers::KeptCheck::Opened));
        assert!(retry.is_err(), "{retry:?}");
        assert_eq!(nori_transfers::kept::kept(&mut c.core.db.lock()).unwrap(), ["p", "q"]);
    }

    #[test]
    fn an_unreadable_kept_playlist_delays_only_its_members_removals() {
        let (_dir, group, a, b) = crate::sources::tests::saved_group();
        for (id, wire) in [("a", &a), ("b", &b)] {
            let member = group.core.source(id).unwrap();
            member.core.download_playlist("p".into(), vec![]).unwrap();
            member.core.download_playlist("q".into(), vec![Song::only_id("x".into())]).unwrap();
            wire.route("getPlaylists", KEPT_PAIR);
        }
        a.fail(crate::transport::FailureKind::Connect);
        playlist_holds(&a, "q", &["new"]);
        playlist_holds(&b, "p", &[]);
        playlist_holds(&b, "q", &[]);
        let change = block(group.kept_playlists_sync(crate::transfers::KeptCheck::Opened)).unwrap();
        assert_eq!(change.queued.fresh, [ItemKey { source: Some("a".into()), id: "new".into() }]);
        assert_eq!(change.gone, [ItemKey { source: Some("b".into()), id: "x".into() }]);
    }

    #[test]
    fn an_older_kept_playlist_sync_cannot_finish_a_newer_move() {
        use crate::transfers::KeptCheck::Opened;
        use futures_util::FutureExt;
        let (dir, group, wire, _) = crate::sources::tests::saved_group();
        let first = group.core.source("a").unwrap();
        first.core.download_playlist("p".into(), vec![Song::only_id("x".into())]).unwrap();
        first.core.download_settle(vec![ItemKey::own("x")], vec![true]).unwrap();
        first.core.download_playlist("q".into(), vec![]).unwrap();
        wire.route("getPlaylists", KEPT_PAIR);
        playlist_holds(&wire, "p", &["x"]);
        playlist_holds(&wire, "q", &[]);
        *wire.held_route.lock() = Some("id=q".into());
        let mut old = std::pin::pin!(first.kept_playlists_sync(Opened));
        assert!(old.as_mut().now_or_never().is_none());
        assert!(wire.asked().last().unwrap().contains("id=q"));

        // The same profile can open again on a different connection to the same rows.
        let saved = crate::settings::SavedServer { id: "a".into(), url: "http://a".into(), user: "u".into(), password: "p".into(), ..Default::default() };
        let second = group.core.clone().open_source(dir.join("nori.db").display().to_string(), saved, wire.clone(), crate::covers::CoverNet::new()).unwrap();
        playlist_holds(&wire, "p", &[]);
        let mut new = std::pin::pin!(second.kept_playlists_sync(Opened));
        assert!(new.as_mut().now_or_never().is_none());
        wire.release();
        assert_eq!(block(old).unwrap(), Default::default());
        playlist_holds(&wire, "q", &["x"]);
        assert_eq!(block(new).unwrap(), Default::default());
        playlist_holds(&wire, "q", &[]);
        assert_eq!(block(second.kept_playlists_sync(Opened)).unwrap().gone, [ItemKey::own("x")]);
    }

    #[test]
    fn a_canceled_kept_playlist_sync_cannot_claim_a_new_standalone_download() {
        let (c, _wire) = canceled_kept_sync();
        let x = ItemKey::own("x");
        c.core.download_settle(vec![x.clone()], vec![false]).unwrap();
        let queued = c.core.download_queue(vec![Song::only_id("x".into())]).unwrap();
        assert_eq!(queued.fresh, std::slice::from_ref(&x));
        c.core.download_settle(queued.fresh, vec![true]).unwrap();
        c.core.download_playlist("q".into(), vec![Song::only_id("q".into()), Song::only_id("x".into())]).unwrap();
        assert_eq!(block(c.kept_playlists_sync(crate::transfers::KeptCheck::Opened)).unwrap(), Default::default());
        assert!(c.core.download_finished(&x).unwrap());
    }

    #[test]
    fn a_kept_playlist_sync_retries_removal_after_a_database_error() {
        let (c, _wire) = pair_losing_x();
        let sync = || block(c.kept_playlists_sync(crate::transfers::KeptCheck::Opened));
        c.core.db.lock().execute_batch(
            "CREATE TEMP TRIGGER fail_q BEFORE UPDATE ON kept_songs WHEN new.playlist='q'
             BEGIN SELECT RAISE(ABORT, 'q failed'); END;",
        ).unwrap();
        assert!(sync().is_err());
        c.core.db.lock().execute_batch("DROP TRIGGER fail_q").unwrap();
        assert_eq!(sync().unwrap().gone, [ItemKey::own("x")]);
        assert_eq!(sync().unwrap(), Default::default());
    }

    /// Keeping up a playlist edited here reads it once: its open page and the "Add to playlist" picker
    /// show that answer. One that fails, or holds no playlist, lets no download go.
    #[test]
    fn a_kept_playlist_edited_here_is_read_once_and_loses_nothing_to_a_bad_answer() {
        use crate::sources::{PlaylistChange, PlaylistChanged};
        use crate::transport::FailureKind;
        let (c, wire) = client(NetProfile { url: "http://nd".into(), ..Default::default() });
        let listed = r#"{"id":"p1","name":"p1","owner":"u","readonly":false,"changed":"2026-12-01T00:00:00Z"}"#;
        wire.route("getPlaylists", &format!(r#"{{"subsonic-response":{{"status":"ok","playlists":{{"playlist":[{listed}]}}}}}}"#));
        wire.route("updatePlaylist", crate::client::tests::OK);
        // `changed` stays: only the read after the edit makes the kept page right.
        let holds = |ids: &[&str]| {
            let entry: Vec<String> = ids.iter().map(|s| format!(r#"{{"id":"{s}","title":"{s}","isDir":false}}"#)).collect();
            wire.unroute("id=p1");
            wire.route("id=p1", &format!(r#"{{"subsonic-response":{{"status":"ok","playlist":{}"entry":[{}]}}}}}}"#, listed.replace('}', ","), entry.join(",")));
        };
        let page = Read::PlaylistById { id: "p1".into() };
        let shown = || {
            let mut last = Vec::new();
            block(c.read_each(page.clone(), |p| last = p.songs().into_iter().map(|s| s.id).collect())).unwrap();
            last
        };
        let read = || wire.asked().iter().filter(|u| u.contains("getPlaylist?") || u.contains("getPlaylist.view?")).count();
        holds(&["one", "two"]);
        assert_eq!(shown(), ["one", "two"]);
        let songs = ["one", "two"].map(|id| Song { id: id.into(), title: id.into(), ..Default::default() });
        c.core.download_playlist("p1".into(), songs.to_vec()).unwrap();

        let playlist = crate::Playlist { id: "p1".into(), name: "p1".into(), owner: Some("u".into()), ..Default::default() };
        let before = read();
        assert_eq!(before, 1);
        holds(&["one", "two", "three"]);
        let add = PlaylistChange::Add { songs: vec![Song::only_id("three".into())] };
        let PlaylistChanged::Done { kept } = block(c.clone().playlist_change(playlist, add)).unwrap() else { panic!("refused") };
        assert_eq!((kept.queued.fresh, kept.gone), (vec![ItemKey::own("three")], vec![]));
        assert_eq!(shown(), ["one", "two", "three"]);
        let choices = block(c.clone().playlist_choices(vec![Song::only_id("three".into())])).unwrap();
        assert_eq!(choices.iter().map(|p| p.holds).collect::<Vec<_>>(), [1], "the picker knows it is there");
        assert_eq!(read() - before, 1, "for the downloads, the page and the picker");

        let written = Write::AddToPlaylist { id: "p1".into(), song_ids: vec!["four".into()] };
        for bad in [r#"{"subsonic-response":{"status":"ok"}}"#, r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"gone"}}}"#, r#"{"subsonic-response":{"status":"ok","playlist":{}}}"#] {
            wire.unroute("id=p1");
            wire.answer(bad);
            assert!(block(c.kept_playlist_written(written.clone())).is_err(), "{bad}");
        }
        holds(&["one"]);
        assert_eq!(shown(), ["one"], "a fresh copy stands by");
        wire.unroute("id=p1");
        wire.answer(r#"{"subsonic-response":{"status":"ok","playlist":{}}}"#);
        assert!(block(c.kept_playlist_written(written.clone())).is_err());
        assert_eq!(shown(), ["one"], "the empty answer is not kept");
        for bad in [
            r#"{"subsonic-response":{"status":"ok","playlist":{"id":"other","entry":[{"id":"wrong","title":"Wrong"}]}}}"#,
            r#"{"subsonic-response":{"status":"ok","playlist":{"id":"p1","songCount":2,"entry":[{"id":"two","title":"Two"}]}}}"#,
        ] {
            wire.answer(bad);
            assert!(block(c.kept_playlist_written(written.clone())).is_err(), "{bad}");
            assert_eq!(shown(), ["one"], "a mismatched or incomplete playlist must not replace the saved page");
        }
        // A change still waiting to be sent: the answer does not have it, and is not the page's.
        holds(&["one", "two", "three"]);
        c.core.pending_add("updatePlaylist", &[("playlistId".into(), "p1".into()), ("songIdToAdd".into(), "four".into())]).unwrap();
        block(c.kept_playlist_written(written.clone())).unwrap();
        assert_eq!(shown(), ["one"]);
        // Applying a queued removal locally recalculates the count and can hide a short reply.
        let edit = nori_model::RowEdit::new(&["one", "two", "three"], 1, None, |s| s).unwrap();
        c.core.pending_row("p1", &edit).unwrap();
        wire.unroute("id=p1");
        wire.answer(r#"{"subsonic-response":{"status":"ok","playlist":{"id":"p1","songCount":3,"entry":[{"id":"two","title":"Two"}]}}}"#);
        assert!(block(c.kept_playlist_written(written.clone())).is_err(), "check the count before applying the removal");
        c.core.db.lock().execute("DELETE FROM pending", []).unwrap();
        wire.unroute("id=p1");
        wire.fail(FailureKind::Connect);
        assert!(block(c.kept_playlist_written(written)).is_err(), "never from the copy");
        let held: i64 = c.core.db.lock().query_row("SELECT count(*) FROM kept_songs WHERE playlist='p1'", [], |r| r.get(0)).unwrap();
        assert_eq!(held, 3);

        // A plugin's account may not list the change yet: its answer is not the page's either.
        let c = crate::providers::fake::source(String::new(), "fake");
        c.core.download_playlist("f-own".into(), songs.to_vec()).unwrap();
        block(c.kept_playlist_written(Write::RemoveFromPlaylist { id: "f-own".into(), index: 0 })).unwrap();
        assert!(c.read_stored(Read::PlaylistById { id: "f-own".into() }).unwrap().page.is_none());

        // A source that has nothing for the playlist says nothing of its songs.
        let c = crate::providers::fake::source(String::new(), "fake");
        c.core.download_playlist("f-gone".into(), songs.to_vec()).unwrap();
        assert!(block(c.kept_playlist_written(Write::RemoveFromPlaylist { id: "f-gone".into(), index: 0 })).is_err());
    }

    /// The seal the core answers for the song each time its marks move; None where the marks were not
    /// free to read then.
    struct Marks(parking_lot::Mutex<Vec<Option<bool>>>, Arc<crate::Core>);

    impl StarsShown for Marks {
        fn moved(&self) {
            let free = self.1.starring.try_lock().is_some() && self.1.stars.try_lock().is_some();
            self.0.lock().push(free.then(|| self.1.starred(Starrable::Song, "lib-refused", false)));
        }
    }

    /// A group offers the queue a member's server holds, its songs that member's, the first member's that
    /// stands; a member's song of the same id as the one here is another song.
    #[test]
    fn a_group_offers_its_members_server_queue() {
        let queue = |current: &str| format!(r#"{{"subsonic-response":{{"status":"ok","playQueue":{{"current":"{current}","position":1200,"changedBy":"NavidromeUI","entry":[{{"id":"x","title":"X","isDir":false}},{{"id":"y","title":"Y","isDir":false}}]}}}}}}"#);
        let none = r#"{"subsonic-response":{"status":"ok"}}"#;
        let (_dir, g, a, b) = crate::sources::tests::saved_group();
        a.answer(none);
        b.answer(&queue("y"));
        let offer = block(g.queue_offer(false, None)).unwrap().expect("b's queue");
        let keys: Vec<ItemKey> = offer.songs.iter().map(crate::Keyed::key).collect();
        let of_b = |id: &str| ItemKey { source: Some("b".into()), id: id.into() };
        assert_eq!((keys, offer.index), (vec![of_b("x"), of_b("y")], 1));
        a.answer(&queue("y"));
        let offer = block(g.queue_offer(false, Some(of_b("y")))).unwrap().expect("a's queue: b's y is here, not a's");
        assert_eq!(crate::Keyed::key(&offer.songs[1]), ItemKey { source: Some("a".into()), id: "y".into() }, "a's");
        g.queue_offer_done(offer);
        a.answer(&queue("y"));
        b.answer(&queue("y"));
        assert_eq!(block(g.queue_offer(false, Some(of_b("y")))).unwrap(), None, "a's was offered, b's song is the one here");

        let offer = g.queue_offer_kept(false, None).unwrap().expect("b's queue is still available");
        assert_eq!(crate::Keyed::key(&offer.songs[offer.index as usize]), of_b("y"));
        g.queue_offer_done(offer);
        assert_eq!(g.queue_offer_kept(false, None).unwrap(), None, "closing b's offer must not bring back a's");
        a.answer(&queue("y"));
        b.answer(&queue("y"));
        assert_eq!(block(g.queue_offer(false, None)).unwrap(), None, "both stay dismissed on refresh");
        a.answer(&queue("x"));
        let offer = block(g.queue_offer(false, None)).unwrap().expect("a moved on to another song");
        assert_eq!(crate::Keyed::key(&offer.songs[offer.index as usize]), ItemKey { source: Some("a".into()), id: "x".into() });
    }

    #[test]
    fn the_server_queue_is_offered_until_taken_or_pushed_from_here() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let saved = |by: &str, current: &str, position: u64| {
            let songs = r#"[{"id":"a","title":"A","isDir":false},{"id":"b","title":"B","isDir":false}]"#;
            fake.answer(&format!(r#"{{"subsonic-response":{{"status":"ok","playQueue":{{"current":"{current}","position":{position},"changedBy":"{by}","entry":{songs}}}}}}}"#));
        };
        c.core.set_rules(crate::browse::ProfileRules { account: false, ..c.core.rules() });
        assert_eq!(block(c.queue_offer(false, None)).unwrap(), None, "no account, nothing asked");
        c.core.set_rules(crate::browse::ProfileRules { account: true, ..c.core.rules() });
        saved("NavidromeUI", "b", 1200);
        let offer = block(c.queue_offer(false, None)).unwrap().unwrap();
        assert_eq!((offer.by.clone(), offer.index, offer.position_ms), (QueueBy::App { name: "NavidromeUI".into() }, 1, 1200));
        c.queue_offer_done(offer);
        saved("NavidromeUI", "b", 1200);
        assert_eq!(block(c.queue_offer(false, None)).unwrap(), None, "taken or turned down");
        saved("NavidromeUI", "b", 5000);
        assert_eq!(block(c.queue_offer(false, None)).unwrap(), None, "its song was offered, played on since");

        // What this device handed the server comes back as its own.
        c.core.session.set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(1), false, None);
        fake.answer(r#"{"subsonic-response":{"status":"ok"}}"#);
        block(c.playlist_push(Some(ItemKey::own("a")), 3000)).unwrap();
        saved("nori", "a", 3000);
        assert_eq!(block(c.queue_offer(false, None)).unwrap(), None, "pushed from here");
        saved("nori", "a", 9000);
        assert_eq!(block(c.queue_offer(false, None)).unwrap().map(|o| o.by), Some(QueueBy::Nori), "moved on elsewhere");
        c.core.session.set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(0), false, None);
        saved("nori", "a", 9000);
        assert_eq!(block(c.queue_offer(false, None)).unwrap(), None, "its song is the one here");
        // The player shows another device it controls, paused on the saved queue's song: that song is here too.
        c.core.session.set(vec![ItemKey::own("a"), ItemKey::own("b")], Some(1), false, None);
        saved("nori", "a", 9000);
        assert_eq!(block(c.queue_offer(false, Some(ItemKey::own("a")))).unwrap(), None, "the device shown here holds its song");

        // Before the player has taken up the queue saved for this start, that queue is what is here.
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let songs: Vec<Song> = ["a", "b"].iter().map(|id| Song { id: id.to_string(), ..Default::default() }).collect();
        c.core.save_queue(crate::PlayQueue { songs, index: 1, position_ms: 0, ..Default::default() }).unwrap();
        fake.answer(r#"{"subsonic-response":{"status":"ok","playQueue":{"current":"b","position":5,"changedBy":"web","entry":[{"id":"a","isDir":false},{"id":"b","isDir":false}]}}}"#);
        assert_eq!(block(c.queue_offer(false, None)).unwrap(), None, "saved here for the next start");

        // Switched off, the server is not asked.
        let dir = nori_testdir::TempDir::new("queue-offer");
        c.session().settings.open(&dir.join("app.db").to_string_lossy()).unwrap();
        c.session().settings.edit_by_name("queueOffer", "false").unwrap();
        let asked = fake.asked().len();
        assert_eq!(block(c.queue_offer(false, None)).unwrap(), None);
        assert_eq!(fake.asked().len(), asked);
    }

    /// A start offers the kept answer before the server is asked: not one from before this device's last push.
    #[test]
    fn a_queue_kept_from_before_a_push_is_not_offered() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let holds = |by: &str, current: &str| {
            fake.answer(&format!(r#"{{"subsonic-response":{{"status":"ok","playQueue":{{"current":"{current}","position":3000,"changedBy":"{by}","entry":[{{"id":"a","isDir":false}},{{"id":"b","isDir":false}},{{"id":"c","isDir":false}}]}}}}}}"#));
        };
        let push = |id: &str| {
            c.core.session.set(vec![ItemKey::own("a"), ItemKey::own("b"), ItemKey::own("c")], Some(2), false, None);
            fake.answer(crate::client::tests::OK);
            block(c.playlist_push(Some(ItemKey::own(id)), 3000)).unwrap();
        };
        push("a");
        holds("nori", "a");
        assert_eq!(block(c.queue_offer(false, None)).unwrap(), None, "pushed from here");
        push("b");
        assert_eq!(c.queue_offer_kept(false, None).unwrap(), None, "its own, from before");

        holds("NavidromeUI", "a");
        assert!(block(c.queue_offer(false, None)).unwrap().is_some());
        assert!(c.queue_offer_kept(false, None).unwrap().is_some(), "still the server's");
        push("b");
        assert_eq!(c.queue_offer_kept(false, None).unwrap(), None, "the server holds this device's now");

        // A push the server refused leaves its queue as it was.
        holds("NavidromeUI", "a");
        assert!(block(c.queue_offer(false, None)).unwrap().is_some());
        fake.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"no"}}}"#);
        assert!(block(c.playlist_push(Some(ItemKey::own("c")), 3000)).is_err());
        assert!(c.queue_offer_kept(false, None).unwrap().is_some());

        // Pushed while the server was being asked: its answer from before is neither offered nor kept.
        *fake.held_route.lock() = Some("getPlayQueue".into());
        let asks = c.queue_offer(false, None);
        let pushes = async {
            c.core.session.set(vec![ItemKey::own("a"), ItemKey::own("b"), ItemKey::own("c")], Some(2), false, None);
            fake.answer(crate::client::tests::OK);
            c.playlist_push(Some(ItemKey::own("c")), 3000).await.unwrap();
            holds("NavidromeUI", "b");
            holds("nori", "c");
            fake.release();
        };
        assert_eq!(block(futures_util::future::join(asks, pushes)).0.unwrap(), None);
        assert_eq!(c.queue_offer_kept(false, None).unwrap(), None);
    }

    #[test]
    fn a_mix_unread_offline_is_drawn_again() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.fail(crate::transport::FailureKind::Connect);
        assert!(!block(c.mix_ensure("top".into(), false)));
        fake.answer(r#"{"subsonic-response":{"status":"ok","randomSongs":{"song":[{"id":"x","title":"x","isDir":false}]}}}"#);
        assert!(block(c.mix_ensure("top".into(), false)));
        assert!(fake.asked()[1].contains("getRandomSongs"));
    }

    #[test]
    fn the_first_listen_replaces_random_top_songs_without_another_request() {
        use crate::history::tests::{listen, song, NOW};
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answer(r#"{"subsonic-response":{"status":"ok","randomSongs":{"song":[{"id":"x","title":"x","isDir":false}]}}}"#);
        let top = || block(c.mix_songs("top".into())).unwrap();
        assert_eq!(top()[0].id, "x");
        assert!(!block(c.mix_ensure("top".into(), false)), "keep the fallback while there are no listens");
        let played = song("y", "Listen", "A", "B", "", 0);
        listen(&c.core, &played, NOW);
        let mut page = None;
        block(c.mix_each("top".into(), || page = Some(c.core.mix_page("top".into())))).unwrap();
        assert!(matches!(page, Some(MixLookup::Ready { sheet }) if sheet.songs == std::slice::from_ref(&played)));
        assert_eq!(top(), [played]);
        c.core.history_clear().unwrap();
        assert!(top().is_empty());
        assert_eq!(fake.asked().len(), 1);
    }

    #[test]
    fn refusing_a_repeated_favorite_updates_the_first_presses_observer() {
        use futures_util::FutureExt;
        struct Silent;
        impl StarsShown for Silent { fn moved(&self) {} }
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let refused = r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"no"}}}"#;
        for ui_first in [true, false] {
            let seen = Arc::new(Marks(Default::default(), c.core.clone()));
            c.core.stars.lock().insert(Starrable::Song, "lib-refused".into(), true);
            *fake.held.lock() = true;
            let mut ui = std::pin::pin!(c.star(Starrable::Song, "lib-refused".into(), false, seen.clone()));
            let mut plugin = std::pin::pin!(c.star(Starrable::Song, "lib-refused".into(), false, Arc::new(Silent)));
            let mut presses = [ui.as_mut(), plugin.as_mut()];
            if !ui_first { presses.reverse(); }
            for press in &mut presses {
                assert!(press.as_mut().now_or_never().is_none());
            }
            fake.release();
            for press in presses {
                fake.answer(refused);
                assert!(block(press).is_err());
            }
            assert_eq!(seen.0.lock().last(), Some(&Some(true)));
        }
    }

    #[test]
    fn refused_star_restores_mark() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answer(crate::client::tests::OK);
        let seen = Arc::new(Marks(Default::default(), c.core.clone()));
        assert!(block(c.star(Starrable::Song, "lib-refused".into(), true, seen.clone())).is_ok());
        fake.answer(r#"{"subsonic-response":{"status":"failed","error":{"code":70,"message":"no"}}}"#);
        assert!(block(c.star(Starrable::Song, "lib-refused".into(), false, seen.clone())).is_err());
        assert_eq!(*seen.0.lock(), [Some(true), Some(false), Some(true)]);
        assert_eq!(c.core.stars.lock().get(Starrable::Song, "lib-refused"), Some(true));
    }

    #[test]
    fn playlist_choices_mark_held_songs_and_show_one_just_made() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let list = |names: &str| format!(r#"{{"subsonic-response":{{"status":"ok","playlists":{{"playlist":[{names}]}}}}}}"#);
        let road = r#"{"id":"1","name":"Road","owner":"u"}"#;
        let theirs = r#"{"id":"2","name":"Theirs","owner":"someone","public":true}"#;
        let rain = r#"{"id":"3","name":"Rain","owner":"u","readonly":false,"changed":"2026-12-13T10:00:00Z"}"#;
        let smart = r#"{"id":"4","name":"Smart","owner":"u","readonly":true}"#;
        let songs = |id: &str, ids: &[&str]| {
            let entry: Vec<String> = ids.iter().map(|s| format!(r#"{{"id":"{s}","title":"{s}","isDir":false}}"#)).collect();
            let changed = match id {
                "3" => "2026-12-13T10:00:00Z",
                _ => "2026-12-13T11:00:00Z",
            };
            format!(r#"{{"subsonic-response":{{"status":"ok","playlist":{{"id":"{id}","name":"p","changed":"{changed}","entry":[{}]}}}}}}"#, entry.join(","))
        };
        let seen = |c: &Arc<Client>| -> Vec<(String, Vec<u32>, u32)> {
            block(c.clone().playlist_choices(vec![Song::only_id("s1".into()), Song::only_id("s2".into())])).unwrap().into_iter().map(|p| (p.playlist.name, p.adds, p.holds)).collect()
        };
        fake.answer(&list(&format!("{road},{theirs},{smart}")));
        fake.answer(&songs("1", &["s1"]));
        assert_eq!(seen(&c), [("Road".to_string(), vec![1], 1)]);
        assert_eq!(fake.asked().len(), 2, "only the editable playlist needs its tracks read");
        fake.answer(crate::client::tests::OK);
        block(c.write(Write::CreatePlaylist { name: "Rain".into(), song_ids: vec!["s1".into(), "s2".into()] })).unwrap();
        fake.answer(&list(&format!("{road},{theirs},{smart},{rain}")));
        fake.answer(&songs("3", &["s1", "s2"]));
        let asked = fake.asked().len();
        assert_eq!(seen(&c), [("Rain".to_string(), vec![], 2), ("Road".to_string(), vec![1], 1)]);
        assert_eq!(fake.asked().len(), asked + 2, "the list again and the new playlist; Road's songs are still fresh");
        fake.answer(crate::client::tests::OK);
        block(c.write(Write::AddToPlaylist { id: "1".into(), song_ids: vec!["s2".into()] })).unwrap();
        let road = r#"{"id":"1","name":"Road","owner":"u","changed":"2026-12-13T11:00:00Z"}"#;
        fake.answer(&list(&format!("{rain},{road}")));
        fake.answer(&songs("1", &["s1", "s2"]));
        let asked = fake.asked().len();
        assert_eq!(seen(&c), [("Road".to_string(), vec![], 2), ("Rain".to_string(), vec![], 2)]);
        assert_eq!(fake.asked().len(), asked + 2, "only the list and the edited playlist");
        assert_eq!(seen(&c)[0].2, 2);
        assert_eq!(fake.asked().len(), asked + 2, "reopening the picker reads from cache");
        let shared = Song::only_id(nori_model::shared_song("https://music.example/share/x", "s9"));
        let radio = Song { source: Some("other".into()), ..Song::only_id("radio:1".into()) };
        let selection = vec![shared, radio, Song::only_id("s3".into()), Song::only_id("s3".into())];
        let choices = block(c.clone().playlist_choices(selection.clone())).unwrap();
        assert!(!choices.is_empty() && choices.iter().all(|p| p.refused.is_none() && p.adds == [2]));
        assert_eq!(choices[0].added(selection)[0].id, "s3", "indices refer to the unfiltered selection");

        // After the browse window, only the list and playlists changed elsewhere need a request.
        c.core.db.lock().execute("UPDATE cache SET ts=ts-300000 WHERE server=sid()", []).unwrap();
        c.core.kept.lock().clear();
        let newer = rain.replace("10:00", "12:00");
        fake.answer(&list(&format!("{road},{newer}")));
        fake.answer(&songs("3", &["s2"]).replace("10:00", "12:00"));
        let choices = [("Rain".to_string(), vec![0], 1), ("Road".to_string(), vec![], 2)];
        assert_eq!(seen(&c), choices);
        assert_eq!(fake.asked().len(), asked + 4);

        // A heart changes no playlist's songs. Rain is said to be the account's own to edit, so its `changed`
        // tells whether they are the same; Road's server doesn't say, and may fill it by rules.
        fake.route("getPlaylists", &list(&format!("{road},{newer}")));
        fake.route("id=1", &songs("1", &["s1", "s2"]));
        fake.route("id=3", &songs("3", &["s2"]).replace("10:00", "12:00"));
        fake.route("star", crate::client::tests::OK);
        fake.route("updatePlaylist", crate::client::tests::OK);
        let read = |id: &str| fake.asked().iter().filter(|u| u.contains("getPlaylist") && u.contains(&format!("id={id}"))).count();
        let heart = || block(c.write(Write::Star { kind: Starrable::Song, id: "s1".into(), on: true })).unwrap();
        let (road_read, rain_read) = (read("1"), read("3"));
        heart();
        assert!(!c.read_stored(Read::PlaylistById { id: "3".into() }).unwrap().fresh, "opened, it is asked for its hearts");
        assert_eq!(seen(&c), choices);
        assert_eq!((read("1") - road_read, read("3") - rain_read), (1, 0), "after a heart");
        c.core.db.lock().execute("UPDATE cache SET ts=ts-?1 WHERE ts > 0", [25 * 3_600_000]).unwrap();
        assert_eq!(seen(&c), choices);
        assert_eq!((read("1") - road_read, read("3") - rain_read), (2, 0), "a day later");
        // An edit made here is read again even where `changed` stayed, whatever is hearted before that.
        block(c.write(Write::AddToPlaylist { id: "3".into(), song_ids: vec!["s1".into()] })).unwrap();
        heart();
        fake.unroute("id=3");
        fake.route("id=3", &songs("3", &["s1", "s2"]).replace("10:00", "12:00"));
        assert_eq!(seen(&c).into_iter().find(|p| p.0 == "Rain").unwrap().2, 2);
        assert_eq!(read("3") - rain_read, 1, "after an edit and a heart");
    }

    #[test]
    fn signed_in_with_a_key_the_servers_word_picks_the_playlists() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        c.core.configure(crate::ServerConfig { url: "h".into(), api_key: Some("k".into()), ..Default::default() }).unwrap();
        let mine = r#"{"id":"1","name":"Road","owner":"ana","readonly":false}"#;
        let theirs = r#"{"id":"2","name":"Theirs","owner":"ben","readonly":true}"#;
        fake.answer(&format!(r#"{{"subsonic-response":{{"status":"ok","playlists":{{"playlist":[{mine},{theirs}]}}}}}}"#));
        fake.answer(r#"{"subsonic-response":{"status":"ok","playlist":{"id":"1","name":"Road","owner":"ana","readonly":false,"entry":[]}}}"#);
        let choices = block(c.clone().playlist_choices(vec![Song::only_id("s1".into())])).unwrap();
        assert_eq!(choices.iter().map(|p| p.playlist.name.as_str()).collect::<Vec<_>>(), ["Road"]);
    }

    #[test]
    fn a_read_only_playlist_is_still_browsable() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        fake.answer(r#"{"subsonic-response":{"status":"ok","playlist":{"id":"1","owner":"u","public":true,"readonly":true,"entry":[{"id":"s1","title":"One","isDir":false}]}}}"#);
        let read = Read::PlaylistById { id: "1".into() };
        for _ in 0..2 {
            let Some(Page::PlaylistPage { v }) = block(c.cached_or_fetched(read.clone())).unwrap() else { panic!("missing playlist") };
            assert_eq!(v.songs[0].id, "s1");
            assert!(v.playlist.public);
            assert_eq!(v.playlist.owner.as_deref(), Some("u"));
            assert!(!c.playlist_editable_in(&v.playlist, "u"));
            let change = crate::sources::PlaylistChange::Add { songs: v.songs };
            assert!(matches!(block(c.clone().playlist_change(v.playlist, change)), Err(crate::transport::NetError::PlaylistReadOnly)));
        }
        assert_eq!(fake.asked().len(), 1, "the cached answer retains the playlist's permissions");
        fake.answer(r#"{"subsonic-response":{"status":"ok","playlists":{"playlist":[{"id":"1","owner":"u"}]}}}"#);
        assert!(block(c.playlist_choices(vec![Song::only_id("s2".into())])).unwrap().is_empty(), "the playlist detail marked it read-only");
    }

    const GENRES: &str = r#"{"subsonic-response":{"status":"ok","genres":{"genre":[{"value":"Rock","songCount":1,"albumCount":1}]}}}"#;
    const GENRES2: &str = r#"{"subsonic-response":{"status":"ok","genres":{"genre":[{"value":"Jazz","songCount":1,"albumCount":1}]}}}"#;

    #[test]
    fn read_each_shows_cached_then_changed() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let check = |expected: &[&str]| {
            let mut shown = Vec::new();
            let result = block(c.read_each(Read::GenreList, |page| {
                let Page::Genres { v } = page else { panic!("expected genres") };
                assert_eq!(v.len(), 1);
                shown.push(v[0].name.clone());
            }));
            assert_eq!(shown, expected);
            result
        };
        fake.fail(crate::transport::FailureKind::Connect);
        assert!(check(&[]).is_err(), "nothing cached");
        fake.answer(GENRES);
        check(&["Rock"]).unwrap();
        check(&["Rock"]).unwrap();
        assert_eq!(fake.asked().len(), 2, "fresh: not asked");
        c.core.db.lock().execute("UPDATE cache SET ts = 0", []).unwrap();
        fake.answer(GENRES);
        check(&["Rock"]).unwrap();
        c.core.db.lock().execute("UPDATE cache SET ts = 0", []).unwrap();
        fake.answer(GENRES2);
        check(&["Rock", "Jazz"]).unwrap();
        c.core.db.lock().execute("UPDATE cache SET ts = 0", []).unwrap();
        fake.fail(crate::transport::FailureKind::Connect);
        check(&["Jazz"]).unwrap();
        assert_eq!(fake.asked().len(), 5, "each stale page asked once, including offline");
    }
}
