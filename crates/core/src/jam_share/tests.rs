//! The jam's share against an in-memory Navidrome, alone or behind octo-fiesta, on a simulated clock.

use std::collections::{HashSet, VecDeque};

use super::*;
use crate::client::NetProfile;
use crate::transport::{Exchange, Transport, TransportError, TransportResponse};
use crate::{Core, ServerConfig};

/// The address the host's profile reaches the server at; the server names itself by another.
const PROFILE: &str = "http://music.example";
const INTERNAL: &str = "http://internal:4533";

/// Navidrome as the share calls see it; behind octo-fiesta when `parts_as_whole`.
struct Navi {
    kind: &'static str,
    version: &'static str,
    sharing: bool,
    refuse_playlist: bool,
    /// Answers a request for part of a song with that part labeled as the whole file (octo-fiesta).
    parts_as_whole: bool,
    /// What each try to add a provider's song answers, in order: the library song it became, or an
    /// error code.
    provider: Mutex<VecDeque<Result<&'static str, i32>>>,
    /// Albums with no cover.
    bare: HashSet<&'static str>,
    /// The share lists its songs in the reverse of the playlist's order.
    listed_backwards: bool,
    state: Mutex<NaviState>,
    /// Each request: what it asked for and the time it was allowed.
    asked: Mutex<Vec<(String, u32)>>,
    /// Out of reach for the next so many requests; the first of them is carried out, its answer lost.
    away: Mutex<u32>,
}

#[derive(Default)]
struct NaviState {
    /// Playlists: id, name, song ids.
    playlists: Vec<(String, String, Vec<String>)>,
    /// Shares: id, playlist, expiry, and how often it was extended (its songs' tokens hold the expiry).
    shares: Vec<(String, String, i64, u32)>,
    made: u32,
    refuse_delete: Option<String>,
    refuse_extension: bool,
    reissue: bool,
    broken_list: Option<u16>,
    player_stream: Option<String>,
    /// Provider songs fetched: the `ext-` id and the library song.
    fetched: Vec<(String, String)>,
}

impl Default for Navi {
    fn default() -> Self {
        Navi {
            kind: "navidrome",
            version: "0.64.2 (8a8c0c0)",
            sharing: true,
            refuse_playlist: false,
            parts_as_whole: false,
            provider: Default::default(),
            bare: HashSet::new(),
            listed_backwards: false,
            state: Default::default(),
            asked: Default::default(),
            away: Default::default(),
        }
    }
}

fn ok(fields: &str, kind: &str, version: &str) -> String {
    let comma = if fields.is_empty() { "" } else { "," };
    format!(r#"{{"subsonic-response":{{"status":"ok","version":"1.16.1","type":"{kind}","serverVersion":"{version}"{comma}{fields}}}}}"#)
}

/// A song's address in share `share` extended `extended` times, as Navidrome's names it: a token whose
/// claims hold the song's id.
fn token(song: &str, share: &str, extended: u32) -> String {
    use base64::Engine;
    format!("h.{}.{share}-{extended}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!(r#"{{"id":"{song}"}}"#)))
}

fn failed(code: i32) -> String {
    format!(r#"{{"subsonic-response":{{"status":"failed","version":"1.16.1","error":{{"code":{code},"message":"no"}}}}}}"#)
}

fn song_json(id: &str) -> String {
    format!(r#"{{"id":"{id}","title":"{id}","albumId":"al-{id}","isDir":false}}"#)
}

impl Navi {
    fn answer(&self, url: &str) -> (u16, String) {
        let path = url.strip_prefix(INTERNAL).or_else(|| url.strip_prefix(PROFILE)).expect("one of the server's addresses");
        if let Some(rest) = path.strip_prefix("/share/") {
            let id = rest.strip_suffix("/m3u").expect("a share's list");
            let st = self.state.lock();
            let Some((_, playlist, _, extended)) = st.shares.iter().find(|s| s.0 == id) else { return (404, "Share not found".into()) };
            if let Some(status) = st.broken_list {
                return (status, "#EXTM3U\n".into());
            }
            let songs = st.playlists.iter().find(|p| &p.0 == playlist).map_or_else(|| std::slice::from_ref(playlist), |p| p.2.as_slice());
            let lines: Vec<String> = songs.iter().map(|s| format!("#EXTINF:60,A - {s}\n{INTERNAL}/share/s/{}\n", token(s, id, *extended))).collect();
            // Navidrome may list a share's songs in another order than its playlist's.
            let lines: String = if self.listed_backwards { lines.into_iter().rev().collect() } else { lines.concat() };
            return (200, format!("#EXTM3U\n{lines}"));
        }
        let (endpoint, query) = path.strip_prefix("/rest/").expect("a Subsonic call").split_once('?').expect("signed");
        let params: Vec<(&str, &str)> = query.split('&').filter_map(|p| p.split_once('=')).collect();
        let param = |k: &str| params.iter().find(|p| p.0 == k).map(|p| p.1.to_string()).unwrap_or_default();
        let ok = |fields: &str| (200, ok(fields, self.kind, self.version));
        let mut st = self.state.lock();
        match endpoint {
            "ping" => ok(""),
            "createPlaylist" if self.refuse_playlist => (200, failed(50)),
            "createPlaylist" => {
                st.made += 1;
                let id = format!("pl{}", st.made);
                st.playlists.push((id.clone(), param("name"), Vec::new()));
                ok(&format!(r#""playlist":{{"id":"{id}","name":"{}","songCount":0}}"#, param("name")))
            }
            "updatePlaylist" => {
                let playlist = param("playlistId");
                let added = param("songIdToAdd");
                let song = if added.starts_with("ext-") {
                    match self.provider.lock().pop_front().expect("an answer for the provider's song") {
                        Ok(library) => {
                            st.fetched.push((added.clone(), library.to_string()));
                            Some(library.to_string())
                        }
                        Err(code) => return (200, failed(code)),
                    }
                } else {
                    Some(added).filter(|a| !a.is_empty())
                };
                let Some(list) = st.playlists.iter_mut().find(|p| p.0 == playlist) else { return (200, failed(70)) };
                match song {
                    Some(s) => list.2.push(s),
                    None => {
                        list.2.remove(param("songIndexToRemove").parse().expect("an index"));
                    }
                }
                ok("")
            }
            "getPlaylist" => match st.playlists.iter().find(|p| p.0 == param("id")) {
                Some((id, name, songs)) => {
                    let entry: Vec<String> = songs.iter().map(|s| song_json(s)).collect();
                    ok(&format!(r#""playlist":{{"id":"{id}","name":"{name}","entry":[{}]}}"#, entry.join(",")))
                }
                None => (200, failed(70)),
            },
            "deletePlaylist" => {
                let before = st.playlists.len();
                st.playlists.retain(|p| p.0 != param("id"));
                if st.playlists.len() == before { (200, failed(70)) } else { ok("") }
            }
            "createShare" | "updateShare" | "deleteShare" if !self.sharing => (501, "This endpoint is not implemented".into()),
            "createShare" => {
                let expires = param("expires").parse().expect("an expiry");
                let reused = st.reissue.then(|| st.shares.iter().position(|s| s.1 == param("id"))).flatten();
                let id = if let Some(i) = reused {
                    st.shares[i].2 = expires;
                    st.shares[i].3 += 1;
                    st.shares[i].0.clone()
                } else {
                    st.made += 1;
                    let id = format!("sh{}", st.made);
                    st.shares.push((id.clone(), param("id"), expires, 0));
                    id
                };
                let address = if self.kind == "navidrome" { format!("{INTERNAL}/share/{id}") } else { format!("{PROFILE}/ext/share/{id}?jwt=a.b.c") };
                ok(&format!(r#""shares":{{"share":[{{"id":"{id}","url":"{address}","description":"{}"}}]}}"#, param("description")))
            }
            "updateShare" => {
                if st.refuse_extension {
                    return (200, failed(50));
                }
                let share = st.shares.iter_mut().find(|s| s.0 == param("id")).expect("the share");
                share.2 = param("expires").parse().expect("an expiry");
                share.3 += 1;
                ok("")
            }
            "deleteShare" => {
                if st.refuse_delete.as_ref() == Some(&param("id")) {
                    return (200, failed(50));
                }
                let before = st.shares.len();
                st.shares.retain(|s| s.0 != param("id"));
                if st.shares.len() == before { (200, failed(70)) } else { ok("") }
            }
            "getSong" => {
                let id = param("id");
                let library = st.fetched.iter().find(|f| f.0 == id).map_or(id, |f| f.1.clone());
                ok(&format!(r#""song":{}"#, song_json(&library)))
            }
            "getAlbumInfo2" => {
                let id = param("id");
                if self.bare.contains(id.as_str()) {
                    return ok(r#""albumInfo":{}"#);
                }
                ok(&format!(r#""albumInfo":{{"largeImageUrl":"{INTERNAL}/share/img/{id}?size=1200","smallImageUrl":"{INTERNAL}/share/img/{id}?size=300"}}"#))
            }
            other => panic!("not asked of a jam's server: {other}"),
        }
    }
}

#[async_trait::async_trait]
impl Transport for Navi {
    async fn get(&self, url: String, timeout_ms: u32) -> Result<TransportResponse, TransportError> {
        self.asked.lock().push((url.clone(), timeout_ms));
        let away = std::mem::replace(&mut *self.away.lock(), 0);
        if away > 0 {
            *self.away.lock() = away - 1;
            if self.asked.lock().iter().filter(|a| a.0.contains("songIdToAdd")).count() == 1 {
                self.answer(&url);
            }
            return Err(TransportError::Failed { kind: crate::transport::FailureKind::Timeout, detail: None });
        }
        let (status, body) = self.answer(&url);
        Ok(TransportResponse { status, body: body.into_bytes(), headers: Vec::new() })
    }

    /// A song's address asked for its first byte.
    async fn send(&self, r: Exchange) -> Result<TransportResponse, TransportError> {
        self.asked.lock().push((r.url.clone(), r.timeout_ms));
        if r.url == format!("{PROFILE}/login") || r.url.starts_with(&format!("{PROFILE}/ext/share/")) {
            assert!(r.same_origin_only && r.most.is_some() && r.headers.is_empty());
            let body = if r.url.ends_with("/login") {
                "<title>Airsonic</title>".into()
            } else {
                let st = self.state.lock();
                let stream = st.player_stream.as_deref().expect("public stream");
                format!(r#"<script>var song = {{ "src": "{stream}", "name": "title" }};</script>"#)
            };
            return Ok(TransportResponse { status: 200, body: body.into_bytes(), headers: Vec::new() });
        }
        assert!(r.url.starts_with(&format!("{PROFILE}/share/s/")) && r.headers.get("Range").map(String::as_str) == Some("bytes=0-0"), "{r:?}");
        Ok(TransportResponse { status: if self.parts_as_whole { 200 } else { 206 }, body: vec![0], headers: Vec::new() })
    }

    fn address_changed(&self) {}

    fn network(&self) -> crate::transport::Network {
        crate::transport::Network::Unmetered
    }
}

#[derive(Default)]
struct Heard(Mutex<Vec<JamShareEvent>>);

impl JamShareHeard for Heard {
    fn heard(&self, event: JamShareEvent) {
        self.0.lock().push(event);
    }
}

impl Heard {
    fn take(&self) -> Vec<JamShareEvent> {
        std::mem::take(&mut self.0.lock())
    }
}

struct Rig {
    navi: Arc<Navi>,
    client: Arc<Client>,
    tasks: Arc<nori_tasks::Native>,
    heard: Arc<Heard>,
}

impl Rig {
    fn new(navi: Navi) -> Rig {
        let core = Core::new(String::new(), "t".into(), Arc::default()).unwrap();
        core.configure(ServerConfig { url: PROFILE.into(), user: "u".into(), password: "p".into(), ..Default::default() }).unwrap();
        let navi = Arc::new(navi);
        let client = Client::new(core, navi.clone(), Default::default());
        client.set_profile(NetProfile { url: PROFILE.into(), ..Default::default() });
        Rig { navi, client, tasks: Arc::new(nori_tasks::Native::simulated("jam-share", 0).unwrap()), heard: Arc::default() }
    }

    fn start(&self) -> Result<JamShare, ShareError> {
        let share = self.tasks.run("the share", self.client.start_jam_share("here", self.tasks.clone(), self.heard.clone()));
        self.tasks.settle();
        share
    }

    /// The calls asked since the last look, each as its endpoint (or public path) and its parameters
    /// other than the signature's.
    fn asked(&self) -> Vec<String> {
        let signed = ["u", "t", "s", "v", "c", "f"];
        std::mem::take(&mut *self.navi.asked.lock())
            .into_iter()
            .map(|(url, _)| {
                let path = url.strip_prefix(PROFILE).unwrap_or(&url).to_string();
                let Some((endpoint, query)) = path.strip_prefix("/rest/").and_then(|p| p.split_once('?')) else { return path };
                let params: Vec<&str> = query.split('&').filter(|p| p.split_once('=').is_none_or(|(k, _)| !signed.contains(&k))).collect();
                format!("{endpoint} {}", params.join(" "))
            })
            .collect()
    }

    fn timeouts(&self) -> Vec<u32> {
        self.navi.asked.lock().iter().map(|a| a.1).collect()
    }

    fn playlists(&self) -> Vec<(String, Vec<String>)> {
        self.navi.state.lock().playlists.iter().map(|p| (p.1.clone(), p.2.clone())).collect()
    }

    fn expiry(&self) -> i64 {
        self.navi.state.lock().shares[0].2
    }
}

fn song(id: &str) -> Song {
    Song { id: id.into(), album_id: Some(format!("al-{id}")), ..Default::default() }
}

fn provider_song(id: &str) -> Song {
    Song { id: id.into(), is_external: true, ..Default::default() }
}

fn ready(address: &str, cover: Option<&str>) -> SharedSong {
    SharedSong::Ready { address: format!("{PROFILE}{address}"), cover: cover.map(|c| format!("{PROFILE}{c}")) }
}

/// The expiry a share made or extended now gets, give or take the test's own time.
fn about_now_plus(lasts: Duration, expires: i64) -> bool {
    (expires - crate::db::now_ms() - lasts.as_millis() as i64).abs() < 60_000
}

#[test]
fn a_jam_starts_a_hidden_playlist_and_one_share_of_it() {
    let rig = Rig::new(Navi::default());
    let _share = rig.start().unwrap();
    let asked = rig.asked();
    assert_eq!(asked[0], "ping ");
    let name = asked[1].strip_prefix("createPlaylist name=").expect("a playlist made");
    assert!(is_jam_playlist(name) && name.len() == "nori-jam-".len() + 8, "{name}");
    assert!(asked[2].starts_with(&format!("createShare id=pl1 description={name} expires=")), "{asked:?}");
    assert_eq!(asked.len(), 3);
    assert!(about_now_plus(LASTS, rig.expiry()), "lasts half an hour");
    assert!(rig.tasks.waits().is_empty(), "no timer extends it");
    assert!(rig.heard.take().is_empty());
}

#[test]
fn a_song_is_told_at_the_profiles_address_with_its_cover() {
    let rig = Rig::new(Navi { bare: ["al-b"].into(), ..Navi::default() });
    let share = rig.start().unwrap();
    rig.asked();
    share.add(7, song("a"));
    rig.tasks.settle();
    assert_eq!(
        rig.heard.take(),
        [
            JamShareEvent::Fetch { how: GuestFetch::FromAnyByte },
            JamShareEvent::Song { entry: 7, state: ready("/share/s/h.eyJpZCI6ImEifQ.sh2-0", Some("/share/img/al-a?size=1200")) },
        ]
    );
    assert_eq!(rig.asked(), ["updatePlaylist playlistId=pl1 songIdToAdd=a", "/share/sh2/m3u", "/share/s/h.eyJpZCI6ImEifQ.sh2-0", "getAlbumInfo2 id=al-a"]);

    // A song whose album has no public cover is told so; the same album is asked once.
    share.add(8, song("b"));
    share.add(9, song("a"));
    rig.tasks.settle();
    let mut heard = rig.heard.take();
    heard.sort_by_key(|e| format!("{e:?}"));
    assert_eq!(
        heard,
        [
            JamShareEvent::Song { entry: 8, state: ready("/share/s/h.eyJpZCI6ImIifQ.sh2-0", None) },
            JamShareEvent::Song { entry: 9, state: ready("/share/s/h.eyJpZCI6ImEifQ.sh2-0", Some("/share/img/al-a?size=1200")) },
        ]
    );
    assert_eq!(rig.asked().iter().filter(|a| a.starts_with("getAlbumInfo2")).count(), 1, "al-b only");
}

#[test]
fn behind_octo_fiesta_guests_fetch_whole_songs() {
    for (parts_as_whole, how) in [(false, GuestFetch::FromAnyByte), (true, GuestFetch::WholeFromStart)] {
        let rig = Rig::new(Navi { parts_as_whole, ..Navi::default() });
        let share = rig.start().unwrap();
        share.add(1, song("a"));
        share.add(2, song("b"));
        rig.tasks.settle();
        let fetch: Vec<JamShareEvent> = rig.heard.take().into_iter().filter(|e| matches!(e, JamShareEvent::Fetch { .. })).collect();
        assert_eq!(fetch, [JamShareEvent::Fetch { how }], "learned once");
    }
}

#[test]
fn a_provider_song_is_prepared_then_shared_as_its_library_song() {
    let rig = Rig::new(Navi { provider: Mutex::new([Ok("lib-x")].into()), ..Navi::default() });
    let share = rig.start().unwrap();
    rig.asked();
    share.add(3, provider_song("ext-ytm-song-x"));
    rig.tasks.settle();
    let heard: Vec<JamShareEvent> = rig.heard.take().into_iter().filter(|e| matches!(e, JamShareEvent::Song { .. })).collect();
    assert_eq!(
        heard,
        [
            JamShareEvent::Song { entry: 3, state: SharedSong::Preparing },
            JamShareEvent::Song { entry: 3, state: ready("/share/s/h.eyJpZCI6ImxpYi14In0.sh2-0", Some("/share/img/al-lib-x?size=1200")) },
        ]
    );
    assert_eq!(rig.timeouts()[0], PREPARE_MS, "the server fetches it first");
    assert_eq!(rig.asked()[..2], ["updatePlaylist playlistId=pl1 songIdToAdd=ext-ytm-song-x", "getSong id=ext-ytm-song-x"]);
}

/// A phone changing networks as a song is shared: guests hear it once the server is back, and it is in the
/// share once.
#[test]
fn a_song_added_while_the_server_is_away_is_shared_once_it_is_back() {
    for (at, song) in [(1, song("a")), (2, song("b"))] {
        let rig = Rig::new(Navi::default());
        let share = rig.start().unwrap();
        rig.asked();
        *rig.navi.away.lock() = 3;
        share.add(at, song.clone());
        rig.tasks.settle();
        assert!(rig.heard.take().is_empty(), "neither ready nor skipped yet");
        for wait in &AWAY_S[..3] {
            rig.tasks.pass(Duration::from_secs(*wait));
        }
        let heard = rig.heard.take();
        assert!(heard.iter().any(|e| matches!(e, JamShareEvent::Song { entry, state: SharedSong::Ready { .. } } if *entry == at)), "{heard:?}");
        assert_eq!(rig.playlists()[0].1, [song.id], "once");
    }
}

#[test]
fn a_provider_song_whose_scan_was_missed_is_added_once_more() {
    // Missed once, then there; missed twice; the provider failed.
    for (answers, end) in [
        (vec![Err(70), Ok("lib-x")], None),
        (vec![Err(70), Err(70)], Some(Skip::NotInLibrary)),
        (vec![Err(10)], Some(Skip::ProviderFailed)),
    ] {
        let tries = answers.len();
        let rig = Rig::new(Navi { provider: Mutex::new(answers.into()), ..Navi::default() });
        let share = rig.start().unwrap();
        rig.asked();
        share.add(1, provider_song("ext-ytm-song-x"));
        rig.tasks.settle();
        let mut heard = rig.heard.take();
        assert_eq!(heard[0], JamShareEvent::Song { entry: 1, state: SharedSong::Preparing });
        if tries == 2 {
            assert_eq!(heard.len(), 1, "waits for the scan");
            assert_eq!(rig.tasks.waits(), [SCAN_MISSED_WAIT], "octo-fiesta's next scan");
            rig.tasks.pass(SCAN_MISSED_WAIT);
            heard.extend(rig.heard.take());
        }
        let adds = rig.asked().iter().filter(|a| a.starts_with("updatePlaylist")).count();
        assert_eq!(adds, tries, "{end:?}");
        let last = heard.into_iter().rfind(|e| matches!(e, JamShareEvent::Song { .. }));
        match end {
            Some(why) => assert_eq!(last, Some(JamShareEvent::Song { entry: 1, state: SharedSong::Skipped { why } })),
            None => assert!(matches!(last, Some(JamShareEvent::Song { state: SharedSong::Ready { .. }, .. })), "{last:?}"),
        }
        assert!(rig.tasks.waits().is_empty(), "nothing waits: {:?}", rig.tasks.waits());
    }
}

#[test]
fn audio_wakes_extend_the_share_and_addresses_follow() {
    let rig = Rig::new(Navi::default());
    let share = rig.start().unwrap();
    share.add(1, song("a"));
    rig.tasks.settle();
    let first = rig.expiry();
    rig.heard.take();
    rig.asked();
    share.woke();
    rig.tasks.settle();
    assert!(rig.asked().is_empty(), "a wake soon after the last extension asks nothing");
    rig.tasks.pass(EXTEND_AFTER);
    assert!(rig.asked().is_empty(), "nothing extends it without a wake");
    share.woke();
    share.woke();
    rig.tasks.settle();
    let asked = rig.asked();
    assert!(asked[0].starts_with("updateShare id=sh2 description=nori-jam-") && asked[0].contains(" expires="), "{asked:?}");
    assert_eq!(asked.iter().filter(|a| a.starts_with("updateShare")).count(), 1, "once for wakes together");
    let now = rig.expiry();
    assert!(now >= first && about_now_plus(LASTS, now));
    // An address carries the share's expiry as it was: the new one is told.
    assert_eq!(rig.heard.take(), [JamShareEvent::Song { entry: 1, state: ready("/share/s/h.eyJpZCI6ImEifQ.sh2-1", Some("/share/img/al-a?size=1200")) }]);
    share.woke();
    rig.tasks.settle();
    assert!(rig.asked().is_empty(), "extended a moment ago");
}

#[test]
fn a_refused_extension_does_not_retry_on_every_audio_wake() {
    let rig = Rig::new(Navi::default());
    let share = rig.start().unwrap();
    share.add(1, song("a"));
    rig.tasks.settle();
    rig.asked();
    rig.heard.take();
    rig.navi.state.lock().refuse_extension = true;
    rig.tasks.pass(EXTEND_AFTER);
    for _ in 0..50 {
        share.woke();
        rig.tasks.settle();
        rig.tasks.pass(Duration::from_millis(20));
    }
    assert_eq!(rig.asked().len(), 1, "one request for fifty audio wakes in a second");
    assert!(rig.heard.take().is_empty(), "the previous address stays valid");
    rig.navi.state.lock().refuse_extension = false;
    rig.tasks.pass(Duration::from_secs(60));
    assert!(rig.asked().is_empty(), "a pause needs no timer");
    share.woke();
    rig.tasks.settle();
    assert_eq!(rig.asked().iter().filter(|a| a.starts_with("updateShare")).count(), 1);
    assert!(matches!(rig.heard.take().as_slice(), [JamShareEvent::Song { entry: 1, state: SharedSong::Ready { .. } }]));
}

#[test]
fn each_address_is_told_for_the_song_it_names_whatever_the_lists_order() {
    let rig = Rig::new(Navi { listed_backwards: true, ..Navi::default() });
    let share = rig.start().unwrap();
    share.add(1, song("a"));
    share.add(2, song("b"));
    rig.tasks.settle();
    let told: Vec<(u64, String)> = rig.heard.take().into_iter().filter_map(|e| match e {
        JamShareEvent::Song { entry, state: SharedSong::Ready { address, .. } } => Some((entry, address)),
        _ => None,
    }).collect();
    let last = |entry: u64| told.iter().rev().find(|(e, _)| *e == entry).map(|(_, a)| a.clone());
    assert_eq!(last(1), Some(format!("{PROFILE}/share/s/{}", token("a", "sh2", 0))));
    assert_eq!(last(2), Some(format!("{PROFILE}/share/s/{}", token("b", "sh2", 0))));
}

#[test]
fn a_song_leaving_the_queue_leaves_the_share() {
    let rig = Rig::new(Navi { provider: Mutex::new([Ok("lib-x")].into()), ..Navi::default() });
    let share = rig.start().unwrap();
    share.add(1, song("a"));
    share.add(2, song("b"));
    share.add(3, song("a"));
    rig.tasks.settle();
    share.remove(3);
    share.remove(2);
    rig.tasks.settle();
    assert_eq!(rig.playlists()[0].1, ["a"], "one copy of a stays for entry 1");

    // Taken out while it was prepared: it leaves once in the playlist.
    rig.heard.take();
    // The server's answer waits on what it will be.
    let answer = rig.navi.provider.lock();
    share.add(4, provider_song("ext-ytm-song-x"));
    let started = std::time::Instant::now();
    while rig.heard.0.lock().is_empty() {
        assert!(started.elapsed() < nori_testdir::STUCK, "never prepared");
        std::thread::yield_now();
    }
    assert_eq!(rig.heard.take(), [JamShareEvent::Song { entry: 4, state: SharedSong::Preparing }]);
    share.remove(4);
    drop(answer);
    rig.tasks.settle();
    assert_eq!(rig.playlists()[0].1, ["a"]);
    assert_eq!(rig.heard.take(), [], "nothing told of an entry gone");
}

#[test]
fn the_end_deletes_the_share_and_the_playlist() {
    let rig = Rig::new(Navi::default());
    let share = rig.start().unwrap();
    share.add(1, song("a"));
    rig.tasks.settle();
    rig.asked();
    rig.tasks.run("the end", share.end()).unwrap();
    assert_eq!(rig.asked(), ["deleteShare id=sh2", "deletePlaylist id=pl1"]);
    assert!(rig.playlists().is_empty() && rig.navi.state.lock().shares.is_empty());
    rig.tasks.settle();
    assert!(rig.tasks.waits().is_empty(), "nothing extends it");

    // Nothing left to clean up.
    rig.tasks.run("the clean-up", rig.client.clean_jam_leftovers("here")).unwrap();
    assert!(rig.asked().is_empty());
}

#[test]
fn one_refused_deletion_does_not_block_the_other_jams() {
    for refused in ["sh2", "sh4"] {
        let rig = Rig::new(Navi::default());
        drop(rig.start().unwrap());
        drop(rig.start().unwrap());
        rig.navi.state.lock().refuse_delete = Some(refused.into());
        assert!(rig.tasks.run("partial cleanup", rig.client.clean_jam_leftovers("here")).is_err());
        assert_eq!(rig.playlists().len(), 1);
        assert_eq!(rig.navi.state.lock().shares[0].0, refused);
        rig.navi.state.lock().refuse_delete = None;
        rig.tasks.run("next opening", rig.client.clean_jam_leftovers("here")).unwrap();
        assert!(rig.playlists().is_empty() && rig.navi.state.lock().shares.is_empty());
    }
}

#[test]
fn cleanup_skips_other_devices_and_jams_started_since_opening() {
    let rig = Rig::new(Navi::default());
    drop(rig.start().unwrap());
    let other = rig.tasks.run("another device", rig.client.start_jam_share("other", rig.tasks.clone(), rig.heard.clone())).unwrap();
    let cleanup = rig.client.clean_jam_leftovers("here");
    let next = rig.start().unwrap();
    rig.asked();
    rig.tasks.run("the clean-up", cleanup).unwrap();
    assert_eq!(rig.asked(), ["deleteShare id=sh2", "deletePlaylist id=pl1"]);
    assert_eq!(rig.navi.state.lock().shares.len(), 2);
    rig.tasks.run("the other end", other.end()).unwrap();
    rig.tasks.run("the next end", next.end()).unwrap();
    assert!(rig.playlists().is_empty());
}

#[test]
fn ending_an_earlier_jam_keeps_the_next_shares_cleanup_record() {
    let rig = Rig::new(Navi::default());
    let first = rig.start().unwrap();
    let next = rig.start().unwrap();
    rig.tasks.run("the first end", first.end()).unwrap();
    drop(next);
    rig.asked();
    rig.tasks.run("the clean-up", rig.client.clean_jam_leftovers("here")).unwrap();
    assert_eq!(rig.asked(), ["deleteShare id=sh4", "deletePlaylist id=pl3"]);
}

#[test]
fn a_jam_the_app_never_ended_is_cleaned_up_when_the_profile_opens() {
    let rig = Rig::new(Navi::default());
    drop(rig.start().unwrap());
    rig.tasks.settle();
    assert!(rig.tasks.waits().is_empty(), "nothing runs on");
    rig.asked();
    rig.tasks.run("the clean-up", rig.client.clean_jam_leftovers("here")).unwrap();
    assert_eq!(rig.asked(), ["deleteShare id=sh2", "deletePlaylist id=pl1"]);
    assert!(rig.playlists().is_empty());
    rig.tasks.run("the clean-up", rig.client.clean_jam_leftovers("here")).unwrap();
    assert!(rig.asked().is_empty(), "once");

    // Gone already (deleted elsewhere): forgotten all the same.
    let share = rig.start().unwrap();
    drop(share);
    rig.navi.state.lock().playlists.clear();
    rig.tasks.run("the clean-up", rig.client.clean_jam_leftovers("here")).unwrap();
    rig.asked();
    rig.tasks.run("the clean-up", rig.client.clean_jam_leftovers("here")).unwrap();
    assert!(rig.asked().is_empty());
}

#[test]
fn a_server_that_does_not_share_says_why() {
    for (kind, version, sharing, why) in [
        ("navidrome", "0.58.5", false, "Off { off_by_default: true }"),
        ("navidrome", "0.64.2 (8a8c0c0)", false, "Off { off_by_default: false }"),
        ("gonic", "0.16.4", true, "NotNavidrome"),
    ] {
        let rig = Rig::new(Navi { kind, version, sharing, ..Navi::default() });
        let Err(e) = rig.start() else { panic!("{kind} {version} shared") };
        assert_eq!(format!("{e:?}"), why);
        assert!(rig.playlists().is_empty(), "no playlist left behind");
        rig.asked();
        rig.tasks.run("the clean-up", rig.client.clean_jam_leftovers("here")).unwrap();
        assert!(rig.asked().is_empty(), "nothing to clean up");
    }
}

#[test]
fn an_unreadable_or_incomplete_list_releases_the_guest_to_try_another_route() {
    for status in [403, 200] {
        let rig = Rig::new(Navi::default());
        let share = rig.start().unwrap();
        rig.navi.state.lock().broken_list = Some(status);
        share.add(7, song("a"));
        rig.tasks.settle();
        assert_eq!(rig.heard.take(), [JamShareEvent::Song { entry: 7, state: SharedSong::Skipped { why: Skip::Failed } }]);
        rig.navi.state.lock().broken_list = None;
        rig.tasks.pass(EXTEND_AFTER);
        share.woke();
        rig.tasks.settle();
        assert!(rig.heard.take().contains(&JamShareEvent::Song { entry: 7, state: ready("/share/s/h.eyJpZCI6ImEifQ.sh2-1", Some("/share/img/al-a?size=1200")) }));
    }
}

#[test]
fn refused_playlists_fall_back_to_expiring_song_shares_and_revoke_each_occurrence() {
    let rig = Rig::new(Navi { refuse_playlist: true, ..Navi::default() });
    let share = rig.start().unwrap();
    assert!(rig.playlists().is_empty() && rig.navi.state.lock().shares.is_empty());
    share.add(1, song("a"));
    rig.tasks.settle();
    assert_eq!(rig.heard.take(), [JamShareEvent::Song { entry: 1, state: ready("/share/s/h.eyJpZCI6ImEifQ.sh1-0", None) }]);
    assert!(about_now_plus(LASTS, rig.expiry()));
    share.add(2, song("a"));
    rig.tasks.settle();
    assert_eq!(rig.heard.take(), [JamShareEvent::Song { entry: 2, state: ready("/share/s/h.eyJpZCI6ImEifQ.sh2-0", None) }]);
    share.remove(1);
    rig.tasks.settle();
    assert_eq!(rig.navi.state.lock().shares.len(), 1);
    rig.tasks.pass(EXTEND_AFTER);
    share.woke();
    share.woke();
    rig.tasks.settle();
    assert_eq!(rig.heard.take(), [JamShareEvent::Song { entry: 2, state: ready("/share/s/h.eyJpZCI6ImEifQ.sh3-0", None) }]);
    assert_eq!(rig.navi.state.lock().shares.len(), 1);
    drop(share);
    rig.tasks.run("the clean-up", rig.client.clean_jam_leftovers("here")).unwrap();
    assert!(rig.navi.state.lock().shares.is_empty());
}

#[test]
fn a_failed_song_renewal_keeps_its_live_link_until_replaced_or_expired() {
    for reissue in [false, true] {
        let rig = Rig::new(Navi { refuse_playlist: true, ..Navi::default() });
        let share = rig.start().unwrap();
        rig.navi.state.lock().reissue = reissue;
        share.add(1, song("a"));
        rig.tasks.settle();
        assert_eq!(rig.heard.take(), [JamShareEvent::Song { entry: 1, state: ready("/share/s/h.eyJpZCI6ImEifQ.sh1-0", None) }]);
        let wake = |after| {
            rig.tasks.pass(after);
            share.woke();
            rig.tasks.settle();
        };
        rig.navi.state.lock().broken_list = Some(503);
        wake(EXTEND_AFTER);
        assert!(rig.heard.take().is_empty(), "the previous link still works");
        assert_eq!(rig.navi.state.lock().shares.iter().map(|s| s.0.clone()).collect::<Vec<_>>(), ["sh1"]);
        rig.asked();
        wake(Duration::from_secs(1));
        assert!(rig.asked().is_empty(), "no retry on every audio wake");
        rig.navi.state.lock().broken_list = None;
        wake(RETRY_EXTENSION_AFTER);
        let token = if reissue { "sh1-2" } else { "sh3-0" };
        assert_eq!(rig.heard.take(), [JamShareEvent::Song { entry: 1, state: ready(&format!("/share/s/h.eyJpZCI6ImEifQ.{token}"), None) }]);
        assert_eq!(rig.navi.state.lock().shares.len(), 1);
        rig.navi.state.lock().broken_list = Some(503);
        wake(LASTS - Duration::from_secs(1));
        assert!(rig.heard.take().is_empty(), "the replacement is still valid");
        wake(Duration::from_secs(1));
        assert_eq!(rig.heard.take(), [JamShareEvent::Song { entry: 1, state: SharedSong::Skipped { why: Skip::Failed } }]);
        assert!(rig.navi.state.lock().shares.is_empty());
        assert!(rig.client.left("here").unwrap().is_empty());
    }
}

#[test]
fn removing_a_duplicate_does_not_revoke_a_reissued_share_still_in_use() {
    let rig = Rig::new(Navi { refuse_playlist: true, ..Navi::default() });
    let share = rig.start().unwrap();
    rig.navi.state.lock().reissue = true;
    share.add(1, song("a"));
    share.add(2, song("a"));
    rig.tasks.settle();
    share.remove(1);
    rig.tasks.settle();
    assert_eq!(rig.navi.state.lock().shares.len(), 1);
    rig.tasks.run("the end", share.end()).unwrap();
    assert!(rig.navi.state.lock().shares.is_empty());
    assert!(rig.client.left("here").unwrap().is_empty());
}

#[test]
fn airsonic_only_publishes_the_signed_guest_stream_for_the_song_we_shared() {
    let good = format!("{PROFILE}/ext/stream?id=17&player=1&format=raw&jwt=a.b.c");
    for url in [
        good.clone(),
        good.replace(PROFILE, INTERNAL),
        good.replace("id=17", "id=18"),
        good.replace("id=17", "id=18&id=17"),
        good.replace("a.b.c", ""),
        good.replace("a.b.c", "unsigned"),
        format!("{good}&apiKey=secret"),
        format!("{good}#secret"),
    ] {
        let rig = Rig::new(Navi { kind: "", ..Navi::default() });
        rig.navi.state.lock().player_stream = Some(url.clone());
        let share = rig.start().unwrap();
        assert_eq!(rig.asked(), ["ping ", "/login"]);
        share.add(9, song("17"));
        rig.tasks.settle();
        let state = if url == good {
            assert!(about_now_plus(LASTS, rig.expiry()));
            SharedSong::Ready { address: good.clone(), cover: None }
        } else {
            assert!(rig.navi.state.lock().shares.is_empty(), "revoke an unusable share at once: {url}");
            SharedSong::Skipped { why: Skip::Failed }
        };
        assert_eq!(rig.heard.take(), [JamShareEvent::Song { entry: 9, state }]);
        rig.tasks.run("the end", share.end()).unwrap();
        assert!(rig.navi.state.lock().shares.is_empty());
        assert!(rig.client.left("here").unwrap().is_empty());
    }
}
