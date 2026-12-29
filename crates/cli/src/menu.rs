//! The menu of what is selected: a song's as the core lists it (`menus::song_menu`, its less used actions
//! under More), an album's, a playlist's or an artist's, and on a page the page's own actions after the song's.

use nori_core::client::Starrable;
use nori_core::menus::{PageAction, PlaylistEdit, SongAction, SongDownload};
use nori_core::{OriginKind, PageOrigin, Song};

use nori_plugins::{ItemKind, Items};

use crate::app::{App, Cmd, Focus, Item, Load, Overlay, Page, Panel, PluginCmd, Sel, Target, View};
use crate::backend::Fetch;

/// A line of a menu.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuLine {
    /// The name of what the lines under it act on.
    Heading(String),
    Act(MenuAct),
    /// Unfolds the song's less used actions in its place.
    More,
}

/// What a menu line does.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuAct {
    Song(SongAction),
    /// An album's, a playlist's or an artist's.
    Play,
    PlayNext,
    AddToQueue,
    AddAlbumToPlaylist,
    /// The page's.
    PlayPage,
    ShufflePage,
    SaveMix,
    Page(PageAction),
    /// The account's own playlist shown: a change of the song's row, or its name.
    Edit(PlaylistEdit),
    EditPlaylist,
    DeletePlaylist,
    /// The radio station of the row it was opened on, off its server.
    DeleteStation(nori_core::RadioStation),
    CopyM3u,
    /// A plugin's, on the item (second field: current scale step when `e.scale > 0`).
    Plugin(nori_plugins::MenuEntry, u8),
}

/// Song actions this client has no screen or work for: they are not listed.
fn offered(a: &SongAction) -> bool {
    !matches!(a, SongAction::AddToLibrary | SongAction::Details)
}

impl App {
    fn playlist_actions(&self, p: &nori_core::Playlist, lines: &mut Vec<MenuLine>) {
        lines.push(MenuLine::Act(MenuAct::EditPlaylist));
        if self.own_playlist().is_some_and(|d| d.playlist == *p) && nori_core::m3u::local_playlist_id(p.id.clone()) {
            lines.push(MenuLine::Act(MenuAct::CopyM3u));
        }
        lines.push(MenuLine::Act(MenuAct::DeletePlaylist));
    }

    /// Opens the menu of the song playing (from the full player), or of what is selected.
    pub fn open_menu(&mut self) {
        let from_player = self.full && matches!(self.panel, Panel::Playing | Panel::Lyrics);
        let item = if from_player { self.song.clone().map(|s| Item::Song([s].into(), 0)) } else { self.selected() };
        self.item_menu(item, from_player);
    }

    pub(crate) fn playlist_menu(&mut self) {
        if let Some(Page::Playlist { detail: Load::Ready(d), .. }) = self.page() {
            self.item_menu(Some(Item::Playlist(d.playlist.clone())), false);
        }
    }

    fn item_menu(&mut self, item: Option<Item>, from_player: bool) {
        let menu = match item {
            Some(Item::Song(songs, at)) => {
                let song = songs[at].clone();
                let mut lines = self.song_lines(&song, from_player);
                let folded = split_more(&mut lines);
                if !from_player {
                    lines.extend(self.station_at_hand(&song).map(|s| MenuLine::Act(MenuAct::DeleteStation(s))));
                    lines.extend(self.row_edits(&song, at).into_iter().map(|e| MenuLine::Act(MenuAct::Edit(e))));
                }
                let rating = self.ratings.get(&song.id).copied().unwrap_or(song.user_rating);
                lines.extend(self.plugin_lines(ItemKind::Song, &Items::Songs(vec![song.clone()]), rating));
                if !from_player {
                    lines.extend(self.page_lines());
                }
                Some(Overlay::Menu { title: song.title.clone(), item: Box::new(Item::Song(songs, at)), lines, folded, sel: Sel::default() })
            }
            Some(item @ (Item::Album(_) | Item::Playlist(_) | Item::Artist(_) | Item::Mix(_))) => {
                let (title, kind, rating) = match &item {
                    Item::Album(a) => (a.name.clone(), Some(ItemKind::Album), self.ratings.get(&a.id).copied().unwrap_or(a.user_rating)),
                    Item::Playlist(p) => (p.name.clone(), Some(ItemKind::Playlist), 0),
                    Item::Artist(a) => (a.name.clone(), Some(ItemKind::Artist), 0),
                    Item::Mix(m) => (crate::text::mix_name(m.name).to_string(), None, 0),
                    _ => unreachable!("an album, playlist, artist or mix"),
                };
                // A jam guest only asks for songs.
                let play = (!self.guest()).then_some(MenuLine::Act(MenuAct::Play));
                let playlist = (matches!(item, Item::Album(_)) && self.rules.playlists).then_some(MenuLine::Act(MenuAct::AddAlbumToPlaylist));
                let mut lines: Vec<MenuLine> = play.into_iter().chain([MenuLine::Act(MenuAct::PlayNext), MenuLine::Act(MenuAct::AddToQueue)]).chain(playlist).chain(kind.zip(menu_items(item.clone())).into_iter().flat_map(|(k, items)| self.plugin_lines(k, &items, rating))).collect();
                if let Item::Playlist(p) = &item {
                    if self.client.upgrade().is_some_and(|c| c.playlist_editable_in(p, &c.core().user_of(&p.source).unwrap_or_default())) {
                        self.playlist_actions(p, &mut lines);
                    }
                }
                Some(Overlay::Menu { title, item: Box::new(item), lines, folded: Vec::new(), sel: Sel::default() })
            }
            _ => None,
        };
        match menu {
            Some(m) => self.overlay = Some(m),
            None => self.dirty = false,
        }
    }

    /// The core's menu of `song`, without what this client cannot do; off the player it leaves out the page's
    /// own album or artist.
    fn song_lines(&self, song: &Song, player: bool) -> Vec<MenuLine> {
        let page = match self.page().filter(|_| !player) {
            Some(Page::Album { id, .. } | Page::DownloadedAlbum { id, .. }) => Some(PageOrigin::new(OriginKind::Album, id.clone())),
            Some(Page::Artist { id, .. } | Page::DownloadedArtist { id, .. }) => Some(PageOrigin::new(OriginKind::Artist, id.clone())),
            _ => None,
        };
        let starred = self.starred(Starrable::Song, &nori_core::Keyed::key(song), song.starred);
        let download = self.downloaded.get(&nori_core::Keyed::key(song)).copied().unwrap_or(SongDownload::None);
        let lyrics = self.lyrics.found().is_some_and(|l| !l.pick.lyrics.lines.is_empty()) && self.song.as_ref().is_some_and(|s| nori_core::Keyed::key(s) == nori_core::Keyed::key(song));
        let r = &self.rules;
        let items = nori_core::menus::song_menu(song.clone(), starred, self.excluded.contains(&nori_core::Keyed::key(song)), download, player, lyrics, r.stars, r.account, r.shares, r.playlists, r.downloads, r.radio, self.guest(), page);
        let items = if player && self.local_player().is_some_and(|c| c.original_available(nori_core::Keyed::key(song))) {
            nori_core::menus::offer_original(items)
        } else {
            items
        };
        // The lines most used first and the rest under More, each in the core's order.
        let (folded, shown): (Vec<_>, Vec<_>) = items.into_iter().filter(|i| offered(&i.action) && i.enabled).partition(|i| i.more);
        let act = |i: nori_core::menus::SongMenuItem| MenuLine::Act(MenuAct::Song(i.action));
        let more = (!folded.is_empty()).then_some(MenuLine::More);
        shown.into_iter().map(act).chain(more).chain(folded.into_iter().map(act)).collect()
    }

    /// The actions plugins add to the menus of `kind`, shown on `items`.
    fn plugin_lines(&self, kind: ItemKind, items: &Items, rating: u8) -> Vec<MenuLine> {
        self.slots
            .menu_of(kind)
            .filter(|e| nori_plugins::menu_entry_shown(e, items, self.rules.subsonic))
            .cloned()
            .map(|e| {
                let v = if e.scale > 0 { rating.min(e.scale) } else { 0 };
                MenuLine::Act(MenuAct::Plugin(e, v))
            })
            .collect()
    }

    /// The page's own actions, under its name: Play, Shuffle, a mix's Save as playlist, then its head's.
    fn page_lines(&self) -> Vec<MenuLine> {
        let Some(page) = self.page() else { return Vec::new() };
        let title = match page {
            Page::Album { detail: Load::Ready(d), .. } | Page::DownloadedAlbum { detail: Load::Ready(d), .. } => d.album.name.clone(),
            Page::Playlist { detail: Load::Ready(d), .. } | Page::DownloadedPlaylist { detail: Load::Ready(d), .. } => d.playlist.name.clone(),
            Page::Artist { detail: Load::Ready(d), .. } | Page::DownloadedArtist { detail: Load::Ready(d), .. } => d.artist.name.clone(),
            Page::Mix { detail: Load::Ready(m), .. } => crate::text::mix_name(m.name).into(),
            Page::Genre { name, songs: Load::Ready(_), .. } => name.clone(),
            Page::Folder { detail: Load::Ready(d), .. } if !d.songs.is_empty() => crate::text::folder_title(&d.name),
            _ => return Vec::new(),
        };
        let mut lines = vec![MenuLine::Heading(title), MenuLine::Act(MenuAct::PlayPage), MenuLine::Act(MenuAct::ShufflePage)];
        if matches!(page, Page::Mix { .. }) && self.rules.playlists {
            lines.push(MenuLine::Act(MenuAct::SaveMix));
        }
        if let Some(d) = self.own_playlist() {
            self.playlist_actions(&d.playlist, &mut lines);
        }
        lines.extend(self.page_actions().into_iter().filter(|a| *a != PageAction::Edit).map(|a| MenuLine::Act(MenuAct::Page(a))));
        lines
    }

    /// Does what the menu's line does on `item`, and closes the menu.
    pub fn menu_act(&mut self, act: MenuAct, item: Item) {
        self.overlay = None;
        let (song, at) = match &item {
            Item::Song(songs, at) => (songs.get(*at).cloned(), *at),
            _ => (None, 0),
        };
        let fetch = match &item {
            Item::Album(a) => Some(Fetch::Album(a.id.clone(), a.source.clone())),
            Item::Playlist(p) => Some(Fetch::Playlist(p.id.clone(), nori_core::sources::playlist_at(p))),
            Item::Artist(a) => Some(Fetch::Artist(a.id.clone(), a.source.clone())),
            Item::Mix(m) => Some(Fetch::Mix(m.id.clone())),
            _ => None,
        };
        match (act, song) {
            (MenuAct::Play, _) => self.cmds.extend(fetch.map(|f| Cmd::PlayFetch(f, false))),
            (MenuAct::PlayNext, _) => self.cmds.extend(fetch.map(|f| Cmd::EnqueueFetch(f, true))),
            (MenuAct::AddToQueue, _) => self.cmds.extend(fetch.map(|f| Cmd::EnqueueFetch(f, false))),
            (MenuAct::AddAlbumToPlaylist, _) => {
                if let Some(album) = fetch {
                    self.cmds.push(Cmd::Load(crate::backend::Req::PlaylistAlbum(album.clone())));
                    self.overlay = Some(Overlay::Picker { title: crate::text::loading_playlists().into(), options: Vec::new(), sel: Sel::default(), target: Target::PlaylistAlbum(album) });
                }
            }
            (MenuAct::PlayPage, _) => self.play_page(false),
            (MenuAct::ShufflePage, _) => self.play_page(true),
            (MenuAct::CopyM3u, _) => {
                if let Some(text) = self.own_playlist().and_then(|d| nori_core::m3u::export(&d.playlist, &d.songs)) {
                    self.cmds.push(Cmd::CopyM3u(text));
                } else {
                    self.say(crate::i18n_gen::tr("Couldn’t copy to the clipboard"), true);
                }
            }
            (MenuAct::SaveMix, _) => self.save_mix(),
            (MenuAct::Page(a), _) => self.page_act(a),
            (MenuAct::Edit(e), Some(s)) => self.edit_row(e, &s, at),
            (MenuAct::Edit(_), None) => {}
            (MenuAct::DeleteStation(s), _) => {
                let title = crate::i18n_gen::tr("Delete “%1$s”?").replace("%1$s", &s.name);
                self.overlay = Some(Overlay::Confirm { other: None, title, lines: vec![], yes: crate::i18n_gen::tr("Delete").into(), cmd: Box::new(Cmd::StationDelete(s)), link: None, scroll: 0 });
            }
            (a @ (MenuAct::EditPlaylist | MenuAct::DeletePlaylist), _) => {
                let playlist = match item {
                    Item::Playlist(p) => Some(p),
                    _ => self.own_playlist().map(|d| d.playlist.clone()),
                };
                if let Some(p) = playlist {
                    if a == MenuAct::EditPlaylist {
                        let picture = self.client.upgrade().filter(|c| c.clone().playlist_cover_allowed(p.clone())).map(|_| String::new());
                        self.overlay = Some(Overlay::PlaylistEditor { name: p.name.clone(), playlist: p, picture, choosing: false });
                    } else {
                        let title = crate::i18n_gen::tr("Delete “%1$s”?").replace("%1$s", &p.name);
                        let said = crate::i18n_gen::tr("Deleted {name}").replace("{name}", &p.name);
                        let cmd = Cmd::EditPlaylist { playlist: p, change: nori_host::session::PlaylistChange::Delete, said };
                        self.overlay = Some(Overlay::Confirm { other: None, title, lines: vec![], yes: crate::i18n_gen::tr("Delete").into(), cmd: Box::new(cmd), link: None, scroll: 0 });
                    }
                }
            }
            (MenuAct::Plugin(mut e, v), _) => {
                if e.scale > 0 {
                    let next = if v >= e.scale { 0 } else { v + 1 };
                    e.action = format!("{}:{next}", e.action);
                    if let Some(id) = item_id(&item) {
                        self.ratings.insert(id, next);
                    }
                }
                if let Some(items) = menu_items(item) {
                    self.cmds.push(Cmd::Plugin(PluginCmd::Menu(e, items)));
                }
            }
            (MenuAct::Song(_), None) => {}
            (MenuAct::Song(a), Some(s)) => self.song_act(a, s),
        }
    }

    /// The playlist page shown, when the profile may change it (the core's `playlist_editable_in`).
    fn own_playlist(&self) -> Option<&nori_core::PlaylistDetail> {
        let Some(Page::Playlist { detail: Load::Ready(d), editable: true, .. }) = self.page() else { return None };
        Some(d)
    }

    /// The account's own playlist shown, the row of its own list that `song` at row `at` of its songs as
    /// shown stands for, and whether they show in its own order.
    fn own_row(&self, song: &Song, at: usize) -> Option<(&nori_core::PlaylistDetail, usize, bool)> {
        let Some(Page::Playlist { detail: Load::Ready(d), editable: true, order, places, .. }) = self.page() else { return None };
        let own = *places.get(at)? as usize;
        d.songs.get(own).is_some_and(|s| s.id == song.id && s.source == song.source).then_some((&**d, own, order.is_own()))
    }

    /// The station of the stations' list that `song` plays, while that list has the menu.
    fn station_at_hand(&self, song: &Song) -> Option<nori_core::RadioStation> {
        if self.view != View::Radio || self.focus != Focus::Main || self.page().is_some() {
            return None;
        }
        self.library.stations.ready()?.iter().find(|s| nori_core::Keyed::key(&s.song()) == nori_core::Keyed::key(song)).cloned()
    }

    /// What `song`'s row `at` of the account's own playlist shown offers to change.
    fn row_edits(&self, song: &Song, at: usize) -> Vec<PlaylistEdit> {
        let Some((d, own, own_order)) = self.own_row(song, at) else { return Vec::new() };
        nori_core::menus::playlist_edits(own as u32, d.songs.len() as u32, true, own_order)
    }

    fn edit_row(&mut self, e: PlaylistEdit, song: &Song, at: usize) {
        let Some((d, at, _)) = self.own_row(song, at) else { return };
        let (playlist, songs) = (d.playlist.clone(), nori_core::sources::playlist_row_ids(&d.playlist, &d.songs));
        let said = match e {
            PlaylistEdit::Remove => crate::text::removed_from(&d.playlist.name),
            PlaylistEdit::MoveUp | PlaylistEdit::MoveDown => crate::text::moved().into(),
        };
        self.cmds.push(Cmd::EditPlaylist { playlist, change: nori_host::session::PlaylistChange::Edit { songs, index: at as u32, edit: e }, said });
    }

    fn local_player(&self) -> Option<std::sync::Arc<nori_core::client::Client>> {
        if self.guest() || self.devices.active.is_some() || self.devices.cast.is_some() { return None }
        self.client.upgrade()
    }

    fn song_act(&mut self, a: SongAction, s: Song) {
        match a {
            SongAction::Favourite { .. } => self.star_song(s),
            SongAction::PlayNext => self.cmds.push(Cmd::Enqueue(vec![s], true)),
            SongAction::PlayOriginal => {
                if let Some(index) = self.local_player().and_then(|c| c.play_original(nori_core::Keyed::key(&s))) {
                    self.cmds.push(Cmd::Jump(index as usize));
                }
            }
            SongAction::AddToQueue => self.cmds.push(Cmd::Enqueue(vec![s], false)),
            SongAction::AddToPlaylist => self.pick_playlist(vec![s]),
            SongAction::RemoveDownload => self.ask_remove(vec![nori_core::Keyed::key(&s)]),
            SongAction::Download => self.cmds.push(Cmd::Download(vec![s])),
            SongAction::GoToAlbum { id } => self.open_album(id, s.source),
            SongAction::GoToArtist { id, .. } => self.open_artist(id, s.source),
            SongAction::Lyrics => self.set_panel(Panel::Lyrics),
            SongAction::Radio => self.cmds.push(Cmd::PlayFetch(Fetch::Radio(s.id, s.source), false)),
            SongAction::ExcludeFromMixes { on } => self.cmds.push(Cmd::ExcludeFromMixes(nori_core::Keyed::key(&s), on)),
            SongAction::SleepTimer => self.pick_sleep(),
            SongAction::StopDownload => self.cmds.push(Cmd::DownloadStop(vec![nori_core::Keyed::key(&s)])),
            SongAction::Share => {
                let draft = crate::app::ShareDraft::new(nori_core::share::ShareKind::Song, s.source.clone(), s.id.clone(), s.title.clone(), s.artist.clone(), self.prefs.share_in_nori);
                self.overlay = Some(Overlay::Share(Box::new(draft)));
            }
            SongAction::AddToLibrary | SongAction::Details => {}
        }
    }

    /// The account's playlists to add `songs` to, a new one first.
    pub(crate) fn pick_playlist(&mut self, songs: Vec<Song>) {

        self.cmds.push(Cmd::Load(crate::backend::Req::PlaylistChoices(songs.clone())));
        self.overlay = Some(Overlay::Picker { title: crate::text::loading_playlists().into(), options: Vec::new(), sel: Sel::default(), target: Target::Playlist { songs, choices: Vec::new(), query: String::new(), searching: false } });
    }

    /// Asks before downloads `ids` are removed.
    pub(crate) fn ask_remove(&mut self, ids: Vec<nori_core::ItemKey>) {
        let (title, note) = crate::text::remove_downloads(ids.len());
        self.overlay = Some(Overlay::Confirm { scroll: 0, link: None, title, lines: vec![note.into()], yes: crate::text::remove().into(), cmd: Box::new(Cmd::DownloadRemove(ids)), other: None });
    }
}

impl App {
    /// The sleep timer's choices ("Off" first while one runs).
    fn pick_sleep(&mut self) {
        let running = self.shared.sleep() != nori_core::sleep::Sleep::Off;
        let choices = nori_core::menus::sleep_choices(running, self.devices.active.is_some());
        let options = choices.iter().enumerate().map(|(i, c)| (crate::text::sleep_choice(c), i.to_string())).collect();
        self.overlay = Some(Overlay::Picker { title: crate::text::sleep_timer().into(), options, sel: Sel::default(), target: Target::Sleep(choices) });
    }
}

/// Takes the lines after More out of `lines`, to unfold in its place.
fn split_more(lines: &mut Vec<MenuLine>) -> Vec<MenuLine> {
    match lines.iter().position(|l| *l == MenuLine::More) {
        Some(at) => lines.split_off(at + 1),
        None => Vec::new(),
    }
}

pub(crate) fn item_id(item: &Item) -> Option<String> {
    match item {
        Item::Song(songs, at) => songs.get(*at).map(|s| s.id.clone()),
        Item::Album(a) => Some(a.id.clone()),
        Item::Artist(a) => Some(a.id.clone()),
        Item::Playlist(p) => Some(p.id.clone()),
        _ => None,
    }
}

pub(crate) fn menu_items(item: Item) -> Option<Items> {
    match item {
        Item::Song(songs, at) => songs.get(at).map(|s| Items::Songs(vec![s.clone()])),
        Item::Album(a) => Some(Items::Albums(vec![a])),
        Item::Artist(a) => Some(Items::Artists(vec![a])),
        Item::Playlist(p) => Some(Items::Playlists(vec![p])),
        _ => None,
    }
}
