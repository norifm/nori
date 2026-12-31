//! `nori-cli --sync`: pairing, profile sync and remote control with no screen, for scripts
//! (tools/sync-check.sh). It reads one command per line on stdin and answers each with one line on
//! stdout; what sync tells on its own (events, changed profiles) comes as lines starting with `told`.
//! `open` opens the profile in use as the terminal client does, with remote control on and silent by default, so
//! the device plays, serves and controls the group's other devices. `jam` hosts a jam on the sync server or
//! joins one as a guest named `--name`, and acts in it as a screen would.
//!
//! ```text
//! nori-cli --sync --data DIR [--name NAME] [--phone] [--fifo PATH]
//! ```

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nori_core::settings::{servers_activated, ServerList, StoredPrefs};
use nori_core::settings_store::Settings;
use nori_core::sync::{Came, Here, PairingView, ProfilesSynced, Reach, SyncClient, SyncEvent};
use nori_core::transport::{Exchange, FailureKind, Network, Transport, TransportError, TransportResponse};
use nori_host::desktop::{Output, Root};
use nori_host::session::Session;

const HELP: &str = "state, code, take <link>, confirm [keep], join, merge-groups <three words>, cancel, devices, device-ids, rename <device id> [<name>], unpair <id>, reset, keep-copy on|off, profiles, \
add <name> <url> <user> <password>, files <name> <folder>, set <setting> <value>, rename <name> <new name>, address <name> [<url> all|here], merge, remove <name>, sync on|off, server <url>|-, auth-key <key>|-, \
foreground on|off, playing on|off, woke, look on|off, nearby, take-nearby <name>, jam-look on|off, jams, open, play <query>, \
enqueue <query>, like <query>, playlist <name> <query>, remove-row <name> <index>, favorites, playlists, now, output [at], pause, resume, seek <ms>, next, remote watch on|off, remote devices, remote send <name>|* play|pause|next, remote pick <name>|*|here, remote connect <name>|*, remote disconnect, \
jam host, jam join <link> [share-server], jam listen on|off, jam peer yes|no, jam view, jam songs, jam search <query>, jam ask <id> <title>, jam accept, jam admins on|off, jam along on|off, jam end, \
local <name>, quit";

/// Prints a line at once, whichever thread says it.
fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

struct Told {
    root: Arc<Root>,
    data: PathBuf,
}

impl SyncClient for Told {
    fn here(&self) -> Here {
        self.root.plugins().kinds.sync_here(nori_core::remote::wire::DeviceKind::Terminal)
    }

    fn profiles(&self, synced: ProfilesSynced) {
        nori_host::sync::profiles_synced(&self.data, &self.root.app.settings, &synced);
        say(&format!("told profiles {:?} removed {:?}", synced.active, synced.removed));
    }

    fn event(&self, event: SyncEvent) {
        say(&format!("told event {event:?}"));
    }

    fn changed(&self) {}
}

fn usage() -> ! {
    eprintln!("usage: nori-cli --sync [--data DIR] [--name NAME] [--phone] [--fifo PATH]\ncommands on stdin: {HELP}");
    std::process::exit(2);
}

pub fn main(args: Vec<String>) {
    let (mut data, mut name, mut reach) = (None, nori_host::device_name(), Reach::Computer);
    let mut fifo: Option<PathBuf> = None;
    let mut it = args.into_iter().filter(|a| a != "--sync");
    while let Some(k) = it.next() {
        let mut v = || it.next().unwrap_or_else(|| usage());
        match k.as_str() {
            "--data" => data = Some(v().into()),
            "--name" => name = v(),
            "--fifo" if fifo.is_none() => fifo = Some(v().into()),
            "--phone" => reach = Reach::Phone,
            _ => usage(),
        }
    }
    let held = crate::held_or_said(nori_host::desktop::folder::terminal(data));
    if let Err(e) = run(&held.data, name, reach, fifo) {
        eprintln!("nori: {e}");
        std::process::exit(1);
    }
}

fn run(data: &Path, name: String, reach: Reach, fifo: Option<PathBuf>) -> Result<(), String> {
    let output = match fifo {
        None => Output::Silent,
        #[cfg(unix)]
        Some(path) => Output::Fifo(nori_host::desktop::Fifo::open(&path).map_err(|e| format!("{}: {e}", path.display()))?),
        #[cfg(not(unix))]
        Some(_) => return Err("--fifo requires Unix".into()),
    };
    std::fs::create_dir_all(data).map_err(|e| format!("{}: {e}", data.display()))?;
    nori_host::keep_log(data);
    let root = Arc::new(Root::new(data));
    let settings = root.app.settings.clone();
    settings.open(&nori_host::db_path(data)).map_err(|e| format!("the settings: {e}"))?;
    let told = Arc::new(Told { root: root.clone(), data: data.into() });
    let syncing = nori_host::sync::computer(settings.clone(), told, reach);
    let mut session: Option<Session> = None;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let words: Vec<&str> = line.split_whitespace().collect();
        let on = |w: Option<&&str>| matches!(w, Some(&"on"));
        let answer = match words.as_slice() {
            [] => continue,
            ["quit"] => break,
            ["state"] => format!("state {:?}", syncing.state()),
            ["pairing"] => pairing(&syncing.pairing()),
            ["code"] => {
                syncing.pair_show(name.clone());
                pairing(&syncing.pairing())
            }
            // A link, or a short code as a person types it, spaces and all.
            ["take", typed @ ..] if !typed.is_empty() => format!("take {:?}", syncing.pair_take(typed.join(" "), Came::Link, name.clone())),
            ["confirm", rest @ ..] => {
                syncing.pair_confirm(rest.first() == Some(&"keep"));
                pairing(&syncing.pairing())
            }
            ["merge-groups", a, b, c] => {
                syncing.pair_merge(format!("{a} {b} {c}"));
                pairing(&syncing.pairing())
            }
            ["join"] => {
                syncing.pair_join();
                pairing(&syncing.pairing())
            }
            ["cancel"] => {
                syncing.pair_cancel();
                "cancelled".into()
            }
            ["devices"] => {
                let devices: Vec<String> = syncing.devices().iter().map(|d| format!("{}:{}", d.name, if d.online { "online" } else { "offline" })).collect();
                format!("devices {}", devices.join(","))
            }
            ["device-ids"] => syncing.devices().iter().map(|d| format!("{} {:?}", d.device, d.name)).collect::<Vec<_>>().join(","),
            // Before a profile's `rename`: a name after a device's id is the device's, and none gives it back its own.
            ["rename", id, name @ ..] if syncing.devices().into_iter().chain(syncing.this_device()).any(|d| d.device == *id) => {
                format!("rename {}", syncing.rename_device((*id).into(), name.join(" ")))
            }
            ["unpair", id] => format!("unpair {}", syncing.remove_device((*id).into())),
            ["reset"] => {
                syncing.reset();
                "reset".into()
            }
            ["keep-copy", w] => {
                syncing.keep_copy(on(Some(w)));
                format!("keep-copy {}", syncing.keeps_copy())
            }
            ["profiles"] => profiles(&settings),
            ["add", name, url, user, password] => {
                let profile = nori_core::settings::SavedServer { id: nori_core::settings::new_server_id(), name: name.to_string(), url: url.to_string(), user: user.to_string(), password: password.to_string(), ..Default::default() };
                edit(&settings, |list| servers_activated(list, profile));
                profiles(&settings)
            }
            // A local files profile of one folder, in use.
            ["files", name, folder] => {
                let profile = nori_core::settings::SavedServer { id: nori_core::settings::new_server_id(), name: name.to_string(), kind: nori_core::settings::ServerKind::Local, folders: vec![folder.to_string()], ..Default::default() };
                edit(&settings, |list| servers_activated(list, profile));
                profiles(&settings)
            }
            ["rename", from, to] => {
                edit(&settings, |mut list| {
                    list.servers.iter_mut().filter(|s| s.name == *from).for_each(|s| s.name = to.to_string());
                    list
                });
                profiles(&settings)
            }
            // Where a profile is reached, once given another address for every device or this one only.
            ["address", which, to @ ..] => {
                let found = || settings.with_prefs(|p| p.servers.iter().find(|s| s.name == *which).cloned()).flatten();
                let mut asks = false;
                if let ([url, who], Some(saved)) = (to, found()) {
                    let edited = nori_core::settings::SavedServer { url: url.to_string(), own_address: *who == "here", ..saved };
                    asks = syncing.asks_address(edited.clone());
                    edit(&settings, |list| nori_core::settings::servers_updated(list, edited));
                }
                found().map_or("address none".into(), |s| format!("address {} {} asks={asks}", s.url, if s.alt_url.is_empty() { "-" } else { &s.alt_url }))
            }
            // The first two profiles that may be one, merged.
            ["merge"] => match syncing.offers().into_iter().next() {
                Some(offer) => {
                    syncing.merge(offer);
                    profiles(&settings)
                }
                None => "profiles none to merge".into(),
            },
            ["remove", which] => {
                let id = settings.with_prefs(|p| p.servers.iter().find(|s| s.name == *which).map(|s| s.id.clone())).flatten();
                if let Some(id) = id {
                    edit(&settings, |list| nori_core::settings::servers_removed(list, id));
                }
                profiles(&settings)
            }
            // A setting by its stored name, as a screen sets it.
            ["set", key, value] => match settings.edit_by_name(key, value) {
                Some(_) => format!("set {key}"),
                None => format!("set unknown {key}"),
            },
            ["sync", w] => {
                settings.change(|p| StoredPrefs { sync: on(Some(w)), ..p.clone() });
                syncing.settings_changed();
                format!("state {:?}", syncing.state())
            }
            ["server", url] => {
                settings.change(|p| StoredPrefs { sync_server: Some(url.to_string()).filter(|u| u != "-"), ..p.clone() });
                syncing.settings_changed();
                format!("server {}", settings.with_prefs(|p| p.sync_server.clone()).flatten().unwrap_or_default())
            }
            // As typed, spaces and all; says whether it was a whole key.
            ["auth-key", typed @ ..] if !typed.is_empty() => {
                let typed = typed.join(" ");
                format!("auth-key {}", syncing.set_auth_key(if typed == "-" { String::new() } else { typed }, name.clone()))
            }
            ["foreground", w] => {
                syncing.foreground(on(Some(w)));
                format!("state {:?}", syncing.state())
            }
            ["playing", w] => {
                syncing.playing(on(Some(w)));
                format!("state {:?}", syncing.state())
            }
            ["woke"] => {
                syncing.woke();
                "woke".into()
            }
            ["local", which] => {
                let id = settings.with_prefs(|p| p.servers.iter().find(|s| s.name == *which).map(|s| s.id.clone())).flatten();
                if let Some(id) = id {
                    syncing.sync_off(id.clone(), false);
                    edit(&settings, |mut list| {
                        list.servers.iter_mut().filter(|s| s.id == id).for_each(|s| s.sync_off = true);
                        list
                    });
                }
                profiles(&settings)
            }
            ["look", w] => {
                syncing.pair_look(on(Some(w)));
                "look".into()
            }
            ["nearby"] => format!("nearby {}", syncing.nearby().iter().map(|d| d.name.clone()).collect::<Vec<_>>().join(",")),
            ["take-nearby", waiting] => match syncing.nearby().into_iter().find(|d| d.name == *waiting) {
                Some(d) => format!("take {:?}", syncing.pair_take(d.link, Came::Nearby, name.clone())),
                None => "take none".into(),
            },
            ["jam-look", w] => {
                syncing.jam_look(on(Some(w)));
                "jam-look".into()
            }
            ["jams"] => format!("jams {}", syncing.nearby_jams().iter().map(|j| format!("{}={}", j.host, j.link)).collect::<Vec<_>>().join(",")),
            ["open"] => {
                session = None;
                match open_session(&root, &syncing, &name, &output, None) {
                    Ok(s) => {
                        session = Some(s);
                        format!("open {}", settings.with_prefs(|p| p.active_server().map(|s| s.name.clone())).flatten().unwrap_or_default())
                    }
                    Err(e) => format!("open failed: {e}"),
                }
            }
            // As a search typed and answered by the server.
            ["play", query @ ..] => match session.as_ref().map(|s| (s, found(s, query))) {
                Some((s, songs)) if !songs.is_empty() => {
                    s.play(songs.clone(), 0, false, None);
                    format!("play {}", songs.len())
                }
                _ => "play nothing".into(),
            },
            // The first song found, at the end of the queue.
            ["enqueue", query @ ..] => match session.as_ref().map(|s| (s, found(s, query))) {
                Some((s, songs)) if !songs.is_empty() => {
                    s.enqueue(songs[..1].to_vec(), false);
                    format!("enqueue {}", songs[0].title)
                }
                _ => "enqueue nothing".into(),
            },
            // The first song found, liked.
            ["like", query @ ..] => match session.as_ref().map(|s| (s, found(s, query))) {
                Some((s, songs)) if !songs.is_empty() => {
                    s.star(None, nori_core::client::Starrable::Song, songs[0].id.clone(), true);
                    format!("like {}", songs[0].title)
                }
                _ => "like nothing".into(),
            },
            // A playlist of the songs found.
            ["playlist", name, query @ ..] => match session.as_ref().map(|s| (s, found(s, query))) {
                Some((s, songs)) if !songs.is_empty() => {
                    let made = crate::backend::block_on(s.client.write(nori_core::client::Write::CreatePlaylist { name: name.to_string(), song_ids: songs.iter().map(|s| s.id.clone()).collect() }));
                    match made {
                        Ok(()) => format!("playlist {name} {}", songs.len()),
                        Err(e) => format!("playlist failed: {e}"),
                    }
                }
                _ => "playlist nothing".into(),
            },
            ["remove-row", name, index] => match (session.as_ref(), index.parse::<u32>()) {
                (Some(s), Ok(index)) if remove_row(s, name, index) => format!("removed {name} {index}"),
                _ => "remove-row failed".into(),
            },
            ["favorites"] => match session.as_ref().map(|s| crate::backend::block_on(s.client.read_now(nori_core::cache_policy::Read::StarredItems))) {
                Some(Ok(nori_core::cache_policy::Page::StarredPage { v })) => format!("favorites {}", v.songs.iter().map(|s| s.title.as_str()).collect::<Vec<_>>().join("|")),
                Some(Err(e)) => format!("favorites failed: {e}"),
                _ => "favorites closed".into(),
            },
            ["playlists"] => match session.as_ref().map(|s| crate::backend::block_on(s.client.read_now(nori_core::cache_policy::Read::PlaylistList))) {
                Some(Ok(nori_core::cache_policy::Page::Playlists { v })) => format!("playlists {}", v.iter().map(|p| format!("{}:{}", p.name, p.song_count.unwrap_or(0))).collect::<Vec<_>>().join("|")),
                Some(Err(e)) => format!("playlists failed: {e}"),
                _ => "playlists closed".into(),
            },
            ["now"] => session.as_ref().map_or("now closed".into(), |s| now(&s.now())),
            // A guest's 'now' mirrors the host. Read the local output for the next sample.
            ["output"] | ["output", "at"] => session.as_ref().map_or("output closed".into(), |s| {
                s.engine.look();
                let st = s.engine.status();
                let id = st.id.as_ref().map_or("-", |k| k.id.as_str());
                if words.len() == 2 {
                    // Both test players share this machine's clock. Sample here, so time spent
                    // waiting for either process or its pipe cannot skew the comparison.
                    let at = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_micros();
                    return format!("output {:?} {} {id} heard={} at_us={at}", st.state, st.position_now(), st.on_cpu());
                }
                let size = st.file_quality.as_ref().map_or(0, |f| f.size);
                let shown = s.now().position_now();
                format!("output {:?} {} {id} heard={} shown={shown} fading={} bytes={size}", st.state, st.position_now(), st.on_cpu(), st.fading_until.is_some())
            }),
            ["pause"] => session.as_ref().map_or("closed".into(), |s| {
                s.halt();
                "pause".into()
            }),
            ["resume"] => session.as_ref().map_or("closed".into(), |s| {
                s.resume();
                "resume".into()
            }),
            ["seek", ms] => match (session.as_ref(), ms.parse()) {
                (Some(s), Ok(ms)) => {
                    s.seek(ms);
                    "seek".into()
                }
                _ => "no seek".into(),
            },
            ["next"] => session.as_ref().map_or("closed".into(), |s| {
                s.next();
                "next".into()
            }),
            ["remote", rest @ ..] => match session.as_ref().and_then(|s| s.remote()) {
                Some(r) => remote(&r, rest),
                None => "remote off".into(),
            },
            // Joined, the guest's profile opens as a screen opens it.
            ["jam", "join", link, server @ ..] if server.len() <= 1 => match nori_host::jam_join(root.http(), &settings, link.to_string(), &name, session.as_ref().and_then(|s| s.remote())) {
                Ok(pass) => {
                    nori_host::jam_joined(&settings, pass, "Jam");
                    session = None;
                    match open_session(&root, &syncing, &name, &output, server.first().copied()) {
                        Ok(s) => {
                            session = Some(s);
                            "jam joined".into()
                        }
                        Err(e) => format!("jam failed: {e}"),
                    }
                }
                Err(e) => format!("jam failed: {e:?}"),
            },
            ["jam", "songs"] => match session.as_ref() {
                Some(s) if s.core.rules().asks => {
                    let page = crate::backend::block_on(s.client.read_now(nori_core::cache_policy::Read::SongPage { offset: 0, count: 100 }));
                    match page {
                        Ok(nori_core::cache_policy::Page::Found { v }) => format!("songs {}", v.songs.len()),
                        _ => "songs unavailable".into(),
                    }
                }
                _ => "jam off".into(),
            },
            ["jam", "search", query @ ..] => match session.as_ref() {
                Some(s) if s.core.rules().asks => format!("found {}", found(s, query).iter().map(|song| song.title.as_str()).collect::<Vec<_>>().join("|")),
                _ => "jam off".into(),
            },
            ["jam", rest @ ..] => match session.as_ref().and_then(|s| s.remote()) {
                Some(r) => jam(&r, rest),
                None => "jam off".into(),
            },
            _ => format!("unknown: {HELP}"),
        };
        say(&answer);
    }
    if let Some(s) = session.take() {
        s.close();
    }
    syncing.shutdown();
    settings.writer.flush();
    Ok(())
}

/// Edit the same row a terminal user would see, with its current order.
fn remove_row(s: &Session, name: &str, index: u32) -> bool {
    use nori_core::cache_policy::{Page, Read};
    use nori_core::menus::PlaylistEdit;
    use nori_core::sources::{PlaylistChange, PlaylistChanged};
    crate::backend::block_on(async {
        let Ok(Page::Playlists { v }) = s.client.read_now(Read::PlaylistList).await else { return false };
        let Some(list) = v.into_iter().find(|p| p.name == name) else { return false };
        let Ok(Page::PlaylistPage { v }) = s.client.read_now(Read::PlaylistById { id: list.id.clone() }).await else { return false };
        if index as usize >= v.songs.len() { return false }
        let songs = nori_core::sources::playlist_row_ids(&list, &v.songs);
        let change = PlaylistChange::Edit { songs, index, edit: PlaylistEdit::Remove };
        matches!(s.client.clone().playlist_change(list, change).await, Ok(PlaylistChanged::Done { .. }))
    })
}

/// The songs the server finds for `query`, in a search's order. No plugin is asked, or waited for.
fn found(s: &Session, query: &[&str]) -> Vec<nori_core::Song> {
    let query = query.join(" ");
    if s.offline || query.trim().is_empty() {
        return Vec::new();
    }
    let read = nori_core::cache_policy::Read::Search { query: query.clone(), songs: nori_core::browse::library_sizes().search_songs, albums: 0, artists: 0 };
    match crate::backend::block_on(s.client.read_now(read)) {
        Ok(nori_core::cache_policy::Page::Found { v }) => nori_core::search::search_ranked(v, &query).songs,
        _ => Vec::new(),
    }
}

/// The profile in use opened as the terminal client opens it, as device `name`, remote control on.
fn open_session(root: &Root, syncing: &Arc<nori_core::sync::Syncing>, name: &str, output: &Output, share_server: Option<&str>) -> Result<Session, String> {
    let settings = &root.app.settings;
    settings.change(|p| StoredPrefs { remote_control: true, ..p.clone() });
    let profile = settings.with_prefs(|p| p.active_server().cloned()).flatten().ok_or("no profile")?;
    let device = nori_core::remote::RemoteMe { name: name.into(), kind: nori_core::remote::wire::DeviceKind::Terminal };
    let sync = Some(syncing.clone());
    let out: nori_host::session::Out = Arc::new(|_| {});
    let volume = if *output == Output::Silent { 0.0 } else { 1.0 };
    let s = match share_server {
        Some(server) => {
            let level = nori_output_cpal::Volume::default();
            let card = nori_host::desktop::card(output, level.clone());
            let set = (*output != Output::Silent).then(|| Box::new(move |v| level.set(v)) as _);
            Session::open(nori_host::session::Open {
                queue: root.app.clone(), data: root.data(), profile, device, sync, out,
                http: Arc::new(ShareOnly { http: root.http(), prefix: format!("{server}/share/") }),
                member_net: Arc::new(|_| None), retake: Arc::new(|_, _| {}),
                output: card, volume: nori_host::Level::new(volume, set),
                memory_mb: 256, covers: None, offline: false, mpris: None, discovery: None,
                tasks: nori_host::tasks(), keeps_music: true, decoders: Default::default(), kinds: root.plugins().kinds.clone(),
            })?
        }
        None => nori_host::desktop::open(nori_host::desktop::DesktopOpen {
            root, profile, device, sync, out, output: output.clone(), volume,
            covers: None, offline: false, mpris: None,
        })?,
    };
    s.in_sight(true);
    Ok(s)
}

/// A guest away from the host's network. Only the fixture's public share can supply audio.
struct ShareOnly {
    http: Arc<nori_http::Http>,
    prefix: String,
}

#[async_trait::async_trait]
impl Transport for ShareOnly {
    async fn get(&self, url: String, timeout_ms: u32) -> Result<TransportResponse, TransportError> {
        self.send(Exchange { url, timeout_ms, ..Default::default() }).await
    }

    async fn send(&self, request: Exchange) -> Result<TransportResponse, TransportError> {
        if !request.url.starts_with(&self.prefix) {
            return Err(TransportError::Failed { kind: FailureKind::NoRoute, detail: None });
        }
        self.http.send(request).await
    }

    fn address_changed(&self) {}

    fn network(&self) -> Network {
        self.http.network()
    }
}

impl nori_engine::ByteSource for ShareOnly {
    fn open(&self, url: &str, from: u64) -> Result<nori_engine::Body, nori_engine::OpenError> {
        if !url.starts_with(&self.prefix) {
            return Err(nori_engine::OpenError::Refused("outside the public share".into()));
        }
        self.http.open(url, from)
    }
}

/// What the player shows: where it plays, playing or paused, and the song.
fn now(now: &nori_host::player::Now) -> String {
    let title = now.song.as_ref().map_or("-", |s| s.title.as_str());
    format!("now {} {} {title}", now.device.as_deref().unwrap_or("here"), if now.playing { "playing" } else { "paused" })
}

/// A remote control command's answer.
fn remote(r: &Arc<nori_core::remote::Remote>, words: &[&str]) -> String {
    use nori_core::remote::wire::Op;
    // `*`: the first device listed, as two terminals on one computer share its name.
    let id_of = |name: &str| r.devices().into_iter().find(|d| name == "*" || d.name == name).map(|d| d.id);
    match words {
        ["watch", w] => {
            r.clone().watch(*w == "on");
            "remote watch".into()
        }
        ["devices"] => {
            let listed: Vec<String> = r.devices().iter().map(|d| {
                let st = d.state.as_ref().map_or("none".to_string(), |s| format!("{} {}", if s.playing { "playing" } else { "paused" }, d.now.as_ref().map_or("-", |e| e.title.as_str())));
                format!("{}{}:{st}", d.name, if d.nearby { " (nearby)" } else { "" })
            }).collect();
            format!("remote devices {}", listed.join("|"))
        }
        ["send", name, op] => {
            let op = match *op {
                "play" => Op::Play,
                "pause" => Op::Pause,
                "next" => Op::Next,
                _ => return format!("unknown: {HELP}"),
            };
            match id_of(name) {
                Some(id) => {
                    r.clone().send(id, op);
                    "remote sent".into()
                }
                None => "remote no such device".into(),
            }
        }
        ["pick", "here"] => {
            r.clone().pick(None);
            "remote picked here".into()
        }
        ["pick", name] => match id_of(name) {
            Some(id) => {
                r.clone().pick(Some(id));
                "remote picked".into()
            }
            None => "remote no such device".into(),
        },
        ["connect", name] => match id_of(name) {
            Some(id) => {
                r.clone().connect(id);
                "remote connected".into()
            }
            None => "remote no such device".into(),
        },
        ["disconnect"] => {
            let Some(d) = r.devices().into_iter().find(|d| d.page == Some(nori_core::remote::DevicePage::Disconnect)) else {
                return "remote nothing to disconnect".into();
            };
            r.clone().disconnect(d.id);
            "remote disconnected".into()
        }
        _ => format!("unknown: {HELP}"),
    }
}

/// A jam command's answer: the host's (host, accept, admins, along, end) or a guest's (listen, ask, view, end).
fn jam(r: &Arc<nori_core::remote::Remote>, words: &[&str]) -> String {
    use nori_core::remote::wire::{Op, Role};
    let guests = || r.jam_view().map(|v| v.members.into_iter().filter(|m| m.role != Role::Host).collect::<Vec<_>>()).unwrap_or_default();
    match words {
        ["host"] => match crate::backend::block_on(r.clone().jam_open_with(true, false)) {
            Ok(Some(link)) => format!("jam link {link}"),
            Ok(None) => "jam none".into(),
            Err(e) => format!("jam failed: {e:?}"),
        },
        ["peer", answer @ ("yes" | "no")] => {
            if !r.jam_view().is_some_and(|v| v.peer_prompt) { return "jam no P2P question".into() }
            r.clone().jam_peer_answer(*answer == "yes");
            "jam answered".into()
        }
        ["view"] => r.jam_view().map_or("jam none".into(), |v| jam_line(&v)),
        ["ask", id, title @ ..] => {
            r.clone().jam_act(Op::Request { song: nori_core::Song { id: id.to_string(), title: title.join(" "), ..Default::default() } });
            "jam asked".into()
        }
        ["accept"] => {
            let pending = r.jam_view().map(|v| v.pending).unwrap_or_default();
            for p in &pending {
                r.clone().jam_act(Op::Decide { request: p.request, accept: true });
            }
            format!("jam accepted {}", pending.len())
        }
        ["admins", w] => {
            let members = guests();
            for m in &members {
                r.clone().jam_act(Op::Promote { member: m.id.clone(), admin: *w == "on" });
            }
            format!("jam admins {}", members.len())
        }
        ["listen", w] => {
            r.clone().listen(*w == "on");
            "jam listen".into()
        }
        ["along", w] => {
            r.clone().jam_along(*w == "on");
            "jam along".into()
        }
        ["end"] => {
            match r.jam_view().is_some_and(|v| v.hosting) {
                true => r.clone().jam_close(),
                false => r.clone().jam_leave(),
            }
            "jam ended".into()
        }
        _ => format!("unknown: {HELP}"),
    }
}

/// A jam as a line: its host, members with their roles, requests waiting, and the host's queue with who
/// added each song; `waiting` while this guest waits to be let in.
fn jam_line(v: &nori_core::remote::JamView) -> String {
    let host = v.members.iter().find(|m| m.role == nori_core::remote::wire::Role::Host).map_or("-", |m| m.name.as_str());
    let members: Vec<String> = v.members.iter().map(|m| format!("{}:{:?}", m.name, m.role)).collect();
    let pending: Vec<String> = v.pending.iter().map(|p| format!("{} from {}", p.song.title, p.from_name)).collect();
    let queue = v.queue.as_ref().map(|q| q.entries.iter().map(|e| match &e.by {
        Some(by) => format!("{} by {by}", e.title),
        None => e.title.clone(),
    }).collect::<Vec<_>>().join("|")).unwrap_or_default();
    let playing = v.queue.as_ref().and_then(|q| q.index.and_then(|i| q.entries.iter().find(|e| e.index == i)).map(|e| format!("{} {}", if q.playing { "playing" } else { "paused" }, e.title))).unwrap_or_else(|| "-".into());
    format!("jam host={host} members={} pending={} queue={queue} now={playing}{}", members.join(","), pending.join("|"), if v.waiting { " waiting" } else if v.peer_prompt { " P2P shares IP addresses and uses host upload per listener. jam peer yes|no" } else { "" })
}

/// The pairing as a line: a code shows its link and the code to type, a question its words.
fn pairing(view: &PairingView) -> String {
    match view {
        PairingView::Code { link, short: Some(short) } => format!("pairing Code {link} {short}"),
        PairingView::Code { link, short: None } => format!("pairing Code {link}"),
        PairingView::Merge { name, words, .. } => format!("pairing Merge {} {name}", words.join(" ")),
        PairingView::Join { name, words } => format!("pairing Join {} {name}", words.join(" ")),
        other => format!("pairing {other:?}"),
    }
}

fn profiles(settings: &Settings) -> String {
    let names: Vec<String> = settings.with_prefs(|p| p.servers.iter().map(|s| s.name.clone()).collect()).unwrap_or_default();
    format!("profiles {}", names.join(","))
}

/// The saved profiles changed by `change`, kept as a form keeps them.
fn edit(settings: &Settings, change: impl FnOnce(ServerList) -> ServerList) {
    settings.change(|p| {
        let list = change(ServerList { servers: p.servers.clone(), active_server_id: p.active_server_id.clone() });
        StoredPrefs { servers: list.servers, active_server_id: list.active_server_id, ..p.clone() }
    });
}
