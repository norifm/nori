//! What a radio and autofill play: the sources' artists and songs like the seeds, drawn from the index
//! around them (nori-library's `mixes::radio`). The profile's source says what is like a seed, and
//! with the `similarListenBrainz` switch ListenBrainz does too, from what people listen to together.

mod up_next;

use std::collections::{HashMap, HashSet};

use futures_util::future::{join, join_all};
use nori_library::mixes::radio::{songs_of, Draw, LibraryArtists, Neighborhood, Recording};
use serde::de::DeserializeOwned;
use serde::Deserialize;

use crate::autofill::seed_now;
use crate::cache_policy::{Page, Read};
use crate::client::{Client, NetResult};
use crate::transport::{Exchange, NetError};
use crate::{db, ItemKey, Keyed, Song};

/// Songs a source is asked for as like one seed.
const ASKED: i32 = 50;
/// ListenBrainz's experimental API, which needs no account.
const LABS: &str = "https://labs.api.listenbrainz.org";
/// The similarity ListenBrainz draws from listening sessions; Navidrome asks for the same.
const ALGORITHM: &str = "session_based_days_9000_session_300_contribution_5_threshold_15_limit_50_skip_30";
/// How long a ListenBrainz answer is kept: what is alike changes slowly.
const LABS_KEPT_MS: i64 = 28 * 86_400_000;
/// How long one Labs request may take: it answers in a fraction of a second, and a radio waits for it.
const LABS_TIMEOUT_MS: u32 = 3_000;
/// How long Labs is left alone after failing (down, or its answers changed).
const LABS_REST_MS: i64 = 3_600_000;

/// What a radio follows on from.
pub(crate) enum Seed {
    /// The song a radio is of.
    Song(Box<Song>),
    /// A song of the queue, which autofill follows on from.
    Queued(Box<Song>),
    /// An artist of this client's source, by its id.
    Artist(String),
}

/// Discover learns artists. Radio and autofill also draw from similar songs.
#[derive(Clone, Copy)]
enum Similarity<'a> {
    ArtistsOnly,
    ArtistsAndSongs,
    UpNext { count: usize, left_out: &'a HashSet<ItemKey>, allowed: &'a (dyn Fn(&Song) -> bool + Sync) },
}

/// What the sources said is like one seed.
#[derive(Default)]
struct Said {
    /// The source's artists, by library id, with a score.
    artists: Vec<(String, f64)>,
    songs: Vec<Song>,
    /// The first failure asking the source, if any.
    failed: Option<NetError>,
    /// ListenBrainz's artists, by name, with its score.
    heard_artists: Vec<(String, f64)>,
    heard_songs: Vec<HeardRecording>,
}

/// A match `acr-lookup` found for an artist and title.
#[derive(Deserialize)]
struct Found {
    recording_mbid: Option<String>,
    #[serde(default)]
    artist_mbids: Vec<String>,
}

#[derive(Deserialize)]
struct HeardArtist {
    name: String,
    score: f64,
}

#[derive(Deserialize)]
struct HeardRecording {
    recording_mbid: String,
    recording_name: String,
    artist_credit_name: String,
    score: Option<f64>,
}

impl Client {
    /// Up to `count` songs near `seeds`, none of `left_out`, the artists of `tail` (the queue's last
    /// songs, the latest last) not so soon again; only songs `allowed`. A source's failure
    /// only when nothing could be drawn.
    pub(crate) async fn near(&self, seeds: &[Seed], count: usize, left_out: &HashSet<ItemKey>, tail: &[Song], allowed: impl Fn(&Song) -> bool + Sync) -> NetResult<Vec<Song>> {
        let (listenbrainz, taste) = self.settings().in_effect(|p| (p.similar_listenbrainz && p.third_party_lookups, p.taste_model));
        // Artist radio and mixed sources still need the library's artist neighborhood.
        let ordered = !seeds.is_empty() && seeds.iter().all(|seed| {
            let (Seed::Song(song) | Seed::Queued(song)) = seed else { return false };
            let source = self.other_source(&song.key()).ok().flatten();
            source.as_deref().unwrap_or(self).core.kind().id() == "fm.nori.youtube-music"
        });
        let scope = if ordered { Similarity::UpNext { count, left_out, allowed: &allowed } } else { Similarity::ArtistsAndSongs };
        let mut said = join_all(seeds.iter().map(|s| self.like(s, scope, listenbrainz))).await;
        let mut n = Neighborhood::default();
        for seed in seeds {
            match seed {
                Seed::Song(s) => n.seed_song(s),
                Seed::Queued(s) => n.seed(s),
                Seed::Artist(id) => {
                    n.seed_artist(id);
                    if let Some(s) = self.core.most_played_of_artist(id) {
                        n.fill_from(&s.id);
                    }
                }
            }
        }
        let mut failed = None;
        let c = self.core.db.lock();
        let now = db::now_ms();
        let mut ranked = Vec::new();
        if ordered {
            ranked = up_next::rank(&c, &mut said, count, tail, taste, now)?;
            if ranked.len() == count { return Ok(ranked); }
        }
        // Only a short Up Next queue needs the index. Other providers use the usual draw.
        let library = match said.iter().any(|s| !s.heard_artists.is_empty()) {
            true => Some(LibraryArtists::read(&c)?),
            false => None,
        };
        let lists: Vec<Vec<_>> = said.iter_mut().map(|s| std::mem::take(&mut s.heard_songs).into_iter().map(|r| Recording {
            music_brainz_id: r.recording_mbid, artist: r.artist_credit_name, title: r.recording_name,
        }).collect()).collect();
        let heard = songs_of(&c, &lists.iter().map(Vec::as_slice).collect::<Vec<_>>())?;
        for (said, heard) in said.into_iter().zip(heard) {
            n.similar_artists(said.artists);
            n.similar_songs(said.songs.into_iter().filter(|s| allowed(s)).collect());
            if let Some(library) = &library {
                n.similar_artists(said.heard_artists.iter().filter_map(|(name, score)| Some((library.named(name)?.to_string(), *score))).collect());
            }
            n.similar_songs(heard);
            failed = failed.or(said.failed);
        }
        let drawn = n.draw(&c, Draw { count, left_out, allowed: &allowed, tail, seed: seed_now(), now_ms: now })?;
        if !ranked.is_empty() {
            let mut seen: HashSet<_> = ranked.iter().map(Keyed::key).collect();
            ranked.extend(drawn.into_iter().filter(|s| seen.insert(s.key())).take(count - ranked.len()));
            return Ok(ranked);
        }
        match failed {
            Some(e) if drawn.is_empty() => Err(e),
            _ => Ok(drawn),
        }
    }

    /// The library's artists like those of `favorites`, by id, the nearest 1: as the source and, where it
    /// may be asked, ListenBrainz have them. An error when nobody could say.
    pub(crate) async fn near_artists(&self, favorites: &[Song]) -> NetResult<HashMap<String, f64>> {
        let listenbrainz = self.settings().in_effect(|p| p.similar_listenbrainz && p.third_party_lookups);
        let mut near: HashMap<String, f64> = HashMap::new();
        let mut failed = None;
        for s in favorites {
            // One after another: nobody waits for this.
            let said = self.like(&Seed::Queued(Box::new(s.clone())), Similarity::ArtistsOnly, listenbrainz).await;
            let library = match said.heard_artists.is_empty() {
                true => None,
                false => Some(LibraryArtists::read(&self.core.db.lock())?),
            };
            let heard = said.heard_artists.iter().filter_map(|(name, score)| Some((library.as_ref()?.named(name)?.to_string(), *score))).collect();
            for ranked in [said.artists, heard] {
                let top = ranked.iter().map(|(_, s)| *s).fold(f64::MIN_POSITIVE, f64::max);
                for (id, score) in ranked {
                    *near.entry(id).or_default() += score.max(0.0) / top;
                }
            }
            failed = failed.or(said.failed);
        }
        match failed {
            Some(e) if near.is_empty() => return Err(e),
            _ => {}
        }
        let top = near.values().copied().fold(f64::MIN_POSITIVE, f64::max);
        near.values_mut().for_each(|v| *v /= top);
        Ok(near)
    }

    /// What the seed's source, and with `listenbrainz` ListenBrainz, say is like it.
    async fn like(&self, seed: &Seed, scope: Similarity<'_>, listenbrainz: bool) -> Said {
        let heard = async {
            if !listenbrainz {
                return Said::default();
            }
            let song = match seed {
                Seed::Song(s) | Seed::Queued(s) => Some((**s).clone()),
                Seed::Artist(id) => self.core.most_played_of_artist(id),
            };
            match song {
                Some(s) => self.heard_like(&s, scope).await.unwrap_or_else(|e| {
                    crate::alog::info(&format!("listenbrainz: {e}"));
                    Said::default()
                }),
                None => Said::default(),
            }
        };
        let (said, heard) = join(self.source_like(seed, scope), heard).await;
        Said { heard_artists: heard.heard_artists, heard_songs: heard.heard_songs, ..said }
    }

    /// What the seed's source says is like it.
    async fn source_like(&self, seed: &Seed, scope: Similarity<'_>) -> Said {
        let (key, artist) = match seed {
            Seed::Song(s) | Seed::Queued(s) => (s.key(), s.artist_id.clone().filter(|a| !a.is_empty())),
            Seed::Artist(id) => (ItemKey::own(id), Some(id.clone())),
        };
        let source = self.other_source(&key).ok().flatten();
        let client: &Client = source.as_deref().unwrap_or(self);
        let artists = async {
            if matches!(scope, Similarity::UpNext { .. }) { return Ok(None) }
            match artist {
                Some(id) => client.cached_or_fetched(Read::SimilarArtists { id }).await,
                None => Ok(None),
            }
        };
        let songs = async {
            if matches!(scope, Similarity::ArtistsOnly) { return Ok(Vec::new()) }
            let mut asked = ASKED;
            let mut rows = Vec::new();
            loop {
                let read = match seed {
                    Seed::Song(s) | Seed::Queued(s) => Read::SimilarSongs { id: s.id.clone(), count: asked },
                    Seed::Artist(id) => Read::SimilarToArtist { id: id.clone(), count: asked },
                };
                match self.first_in_source(&key, read).await {
                    Ok(page) => rows = page.songs(),
                    Err(e) if asked > ASKED && (e.unserved() || matches!(e, NetError::Transport { .. })) => break,
                    Err(e) => return Err(e),
                }
                let Similarity::UpNext { count, left_out, allowed } = scope else { break };
                // The raw length tells us whether there may be more. Only distinct songs
                // that can enter the queue count toward the refill.
                let full = rows.len() >= asked as usize;
                let mut seen = HashSet::new();
                rows.retain(|s| {
                    let key = s.key();
                    !left_out.contains(&key) && allowed(s) && seen.insert(key)
                });
                if !full || asked >= 250 || rows.len() >= count { break }
                asked = (asked * 2).min(250);
            }
            Ok(rows)
        };
        let (artists, songs) = join(artists, songs).await;
        let mut failed = None;
        let artists = match artists {
            Ok(Some(Page::About { v })) => {
                let library: Vec<String> = v.similar.into_iter().filter(|a| !a.is_provider()).map(|a| a.id).collect();
                let n = library.len();
                library.into_iter().enumerate().map(|(i, id)| (id, (n - i) as f64)).collect()
            }
            Ok(_) => Vec::new(),
            Err(e) => {
                crate::alog::info(&format!("similar artists: {e}"));
                failed = Some(e);
                Vec::new()
            }
        };
        let songs = match songs {
            Ok(songs) => songs,
            Err(e) => {
                crate::alog::info(&format!("similar songs: {e}"));
                failed = failed.or(Some(e));
                Vec::new()
            }
        };
        Said { artists, songs, failed, ..Said::default() }
    }

    /// What ListenBrainz says is like `seed`, found by its artist and title (and its own MusicBrainz id
    /// where it has one): the artists like its artist and, when requested, the recordings like it.
    async fn heard_like(&self, seed: &Song, scope: Similarity<'_>) -> NetResult<Said> {
        let mut found: Vec<Found> = self.labs("acr-lookup", &[("artist_credit_name", &seed.artist), ("recording_name", &seed.title)]).await?;
        // YouTube often appends a featured credit or remaster year to the title.
        // Retry only an empty lookup, preserving live, remix and other version labels.
        if found.is_empty() && matches!(scope, Similarity::UpNext { .. }) {
            if let Some(title) = up_next::base_title(&seed.title) {
                found = self.labs("acr-lookup", &[("artist_credit_name", &seed.artist), ("recording_name", title)]).await?;
            }
        }
        let Some(found) = found.into_iter().next() else { return Ok(Said::default()) };
        let artists = async {
            match found.artist_mbids.first() {
                Some(m) => self.labs::<Vec<HeardArtist>>("similar-artists", &[("artist_mbids", m), ("algorithm", ALGORITHM)]).await,
                None => Ok(Vec::new()),
            }
        };
        let recordings = async {
            if matches!(scope, Similarity::ArtistsOnly) {
                return Ok(Vec::new());
            }
            match seed.music_brainz_id.as_deref().filter(|m| !m.is_empty()).or(found.recording_mbid.as_deref()) {
                Some(m) => self.labs::<Vec<HeardRecording>>("similar-recordings", &[("recording_mbids", m), ("algorithm", ALGORITHM)]).await,
                None => Ok(Vec::new()),
            }
        };
        let (artists, recordings) = join(artists, recordings).await;
        // The two Labs endpoints can fail independently. Keep a usable answer from either one.
        let (artists, recordings) = match (artists, recordings) {
            (Ok(a), Ok(r)) => (a, r),
            (Ok(a), Err(_)) if matches!(scope, Similarity::UpNext { .. }) && !a.is_empty() => (a, Vec::new()),
            (Err(_), Ok(r)) if matches!(scope, Similarity::UpNext { .. }) && !r.is_empty() => (Vec::new(), r),
            (Err(e), _) | (_, Err(e)) => return Err(e),
        };
        Ok(Said {
            heard_artists: artists.into_iter().map(|a| (a.name, a.score)).collect(),
            heard_songs: recordings,
            ..Said::default()
        })
    }

    /// ListenBrainz Labs' answer at `path` to `query`, kept for [`LABS_KEPT_MS`]. While Labs rests after
    /// failing ([`LABS_REST_MS`]), or when it fails now, the answer kept last however old, else none.
    async fn labs<T: DeserializeOwned + Default>(&self, path: &str, query: &[(&str, &str)]) -> NetResult<T> {
        let query = nori_net::api::form(&query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>());
        let key = format!("listenbrainz:{path}?{query}");
        let parsed = |body: &[u8]| serde_json::from_slice::<T>(body).map_err(|e| NetError::Parse { reason: e.to_string() });
        let kept = self.core.cache_get(key.clone())?.and_then(|b| parsed(&b).ok());
        let now = db::now_ms();
        let resting = self.labs_failed_ms.lock().is_some_and(|t| now >= t && now - t < LABS_REST_MS);
        let fresh = kept.is_some() && self.core.cache_fresh(key.clone(), LABS_KEPT_MS)?;
        if resting || fresh {
            return Ok(kept.unwrap_or_default());
        }
        let asked = async {
            let r = self.transport.send(Exchange { url: format!("{LABS}/{path}/json?{query}"), timeout_ms: LABS_TIMEOUT_MS, ..Default::default() }).await?;
            if !(200..300).contains(&r.status) {
                return Err(NetError::Http { status: r.status });
            }
            Ok((parsed(&r.body)?, r.body))
        };
        match asked.await {
            Ok((answer, body)) => {
                self.core.cache_put(key, body)?;
                Ok(answer)
            }
            Err(e) => {
                *self.labs_failed_ms.lock() = Some(now);
                kept.ok_or(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::{block, client, Fake};
    use crate::client::NetProfile;
    use crate::settings::{AutoFillBasis, AutoFillKind};

    const EMPTY: &str = r#"{"subsonic-response":{"status":"ok","similarSongs":{"song":[]}}}"#;

    /// A library of Boards of Canada's "Roygbiv" (the seed), Aphex Twin's "Xtal" and "Flim", Four Tet's
    /// "Angel Echoes" and Nickelback's "Photograph"; a server that finds nothing alike; and ListenBrainz,
    /// which finds Aphex Twin and Four Tet like Boards of Canada, and Xtal like Roygbiv.
    fn heard_library() -> (std::sync::Arc<Client>, std::sync::Arc<Fake>) {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let song = |id: &str, title: &str, artist: &str, mbid: &str| Song {
            id: id.into(),
            title: title.into(),
            artist: artist.into(),
            artist_id: Some(format!("ar-{id}")),
            music_brainz_id: Some(mbid.into()).filter(|m: &String| !m.is_empty()),
            ..Default::default()
        };
        let mut aphex = [song("xtal", "Xtal", "Aphex Twin", "mb-xtal"), song("flim", "Flim", "Aphex Twin", "")];
        aphex[1].artist_id = aphex[0].artist_id.clone();
        let seed = song("roygbiv", "Roygbiv", "Boards of Canada", "");
        let songs = [seed.clone(), aphex[0].clone(), aphex[1].clone(), song("angel", "Angel Echoes", "Four Tet", ""), song("photo", "Photograph", "Nickelback", "")];
        db::index(&mut c.core.db.lock(), &[], &[], &songs).unwrap();
        c.core.session.register(vec![seed]);
        c.core.session.set(vec![ItemKey::own("roygbiv")], Some(0), false, None);
        fake.route("getArtistInfo2", r#"{"subsonic-response":{"status":"ok","artistInfo2":{}}}"#);
        fake.route("getSimilarSongs?", EMPTY);
        fake.route("acr-lookup", r#"[{"recording_mbid":"mb-roygbiv","artist_mbids":["mb-boc"]}]"#);
        fake.route("similar-artists", r#"[{"name":"Aphex Twin","score":484},{"name":"four tet","score":200},{"name":"Not In The Library","score":100}]"#);
        fake.route("similar-recordings", r#"[{"recording_mbid":"mb-xtal","recording_name":"Xtal","artist_credit_name":"Aphex Twin"}]"#);
        (c, fake)
    }

    /// Sets setting `name` to `value` for `c`, its settings kept in `dir`.
    fn set(c: &Client, dir: &nori_testdir::TempDir, name: &str, value: &str) {
        c.settings().open(&dir.join("settings.db").to_string_lossy()).unwrap();
        c.settings().edit_by_name(name, value);
    }

    fn labs_asked(fake: &Fake) -> Vec<String> {
        fake.asked().into_iter().filter(|u| u.starts_with(LABS)).collect()
    }

    fn autofill(c: &Client) -> Vec<String> {
        block(c.autofill_as(Some(AutoFillKind::Songs), AutoFillBasis::Similar, false)).songs.into_iter().map(|s| s.id).collect()
    }

    #[test]
    fn youtube_autofill_ranks_unindexed_up_next_songs_without_inserting_local_picks() {
        let (c, fake) = heard_library();
        c.core.install(crate::settings::ServerKind::Plugin { id: "fm.nori.youtube-music".into() }, c.core.provider());
        fake.unroute("getSimilarSongs?");
        fake.unroute("similar-recordings");
        fake.route("similar-recordings", r#"[{"recording_mbid":"new","recording_name":"Jóga","artist_credit_name":"Björk"}]"#);
        let mut songs: Vec<_> = (0..20).map(|i| serde_json::json!({"id":format!("s{i}"),"title":format!("Track {i}")})).collect();
        songs[2] = serde_json::json!({"id":"artist","title":"A new song","artist":"Aphex Twin"});
        songs[5] = serde_json::json!({"id":"wrong","title":"Joga","artist":"Someone Else"});
        songs[6] = serde_json::json!({"id":"recording","title":"Joga","artist":"Bjork"});
        fake.route("getSimilarSongs?", &serde_json::json!({"subsonic-response":{"status":"ok","similarSongs":{"song":songs}}}).to_string());
        assert!(c.core.indexed_song("recording").is_none());
        let got = autofill(&c);
        assert_eq!(&got[..4], ["recording", "artist", "s0", "s1"]);
        assert_eq!(&got[4..7], ["s3", "s4", "wrong"]);
        assert!(got.iter().all(|id| !matches!(id.as_str(), "xtal" | "flim" | "angel")));
        assert!(!labs_asked(&fake).is_empty());
        assert!(!fake.asked().iter().any(|u| u.contains("getArtistInfo2")));
    }

    #[test]
    fn youtube_keeps_artist_evidence_when_the_recording_service_fails() {
        let (c, fake) = heard_library();
        c.core.install(crate::settings::ServerKind::Plugin { id: "fm.nori.youtube-music".into() }, c.core.provider());
        fake.unroute("getSimilarSongs?");
        fake.unroute("similar-recordings");
        fake.route("similar-recordings", "unavailable");
        let mut songs: Vec<_> = (0..16).map(|i| serde_json::json!({"id":format!("s{i}"),"title":format!("Track {i}")})).collect();
        songs[2]["artist"] = serde_json::json!("Aphex Twin");
        fake.route("getSimilarSongs?", &serde_json::json!({"subsonic-response":{"status":"ok","similarSongs":{"song":songs}}}).to_string());
        assert_eq!(&autofill(&c)[..4], ["s2", "s0", "s1", "s3"]);
        assert_eq!(labs_asked(&fake).len(), 3, "no lookup per candidate");
    }

    #[test]
    fn youtube_retries_an_empty_lookup_without_the_remaster_year() {
        let (c, fake) = heard_library();
        c.core.install(crate::settings::ServerKind::Plugin { id: "fm.nori.youtube-music".into() }, c.core.provider());
        fake.unroute("acr-lookup");
        fake.route("2004", "[]");
        fake.route("acr-lookup", r#"[{"recording_mbid":"mb-roygbiv","artist_mbids":["mb-boc"]}]"#);
        let mut song = c.core.indexed_song("roygbiv").unwrap();
        song.title = "Roygbiv (2004 Remaster)".into();
        let excluded = HashSet::new();
        let got = block(c.heard_like(&song, Similarity::UpNext { count: 15, left_out: &excluded, allowed: &|_| true })).unwrap();
        assert_eq!(got.heard_songs.len(), 1);
        let asked = labs_asked(&fake);
        assert!(asked[0].contains("2004"));
        assert!(asked[1].ends_with("recording_name=Roygbiv"));
    }

    #[test]
    fn youtube_radio_keeps_up_next_order_and_pages_past_the_queue() {
        let (c, fake) = heard_library();
        c.core.install(crate::settings::ServerKind::Plugin { id: "fm.nori.youtube-music".into() }, c.core.provider());
        let dir = nori_testdir::TempDir::new("yt-radio");
        set(&c, &dir, "similarListenBrainz", "false");
        let rows = |count| {
            let mut songs: Vec<_> = (0..count).map(|i| serde_json::json!({"id":format!("s{i}"),"title":format!("Track {i}"),"artistId":"same","artist":"Same"})).collect();
            songs[46]["id"] = serde_json::json!("s45");
            songs[49]["title"] = serde_json::json!("Track 49 (Live)");
            serde_json::json!({"subsonic-response":{"status":"ok","similarSongs":{"song":songs}}}).to_string()
        };
        fake.unroute("getSimilarSongs?");
        fake.route("count=50", &rows(50));
        let seed = Seed::Queued(Box::new(c.core.indexed_song("roygbiv").unwrap()));
        // Six unqueued rows, but only four distinct studio tracks.
        let excluded = (0..44).map(|i| ItemKey::own(format!("s{i}"))).collect();
        // If the longer request fails, keep the usable prefix.
        let refill = || block(c.near(std::slice::from_ref(&seed), 5, &excluded, &[], |s| !s.is_live())).unwrap();
        let partial = refill();
        assert_eq!(partial.iter().take(4).map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s44", "s45", "s47", "s48"]);
        assert!(fake.asked().iter().any(|url| url.contains("count=100")));

        fake.route("count=100", "malformed response");
        assert_eq!(refill().iter().take(4).map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s44", "s45", "s47", "s48"]);
        fake.unroute("count=100");
        fake.route("count=100", &rows(100));
        let got = refill();
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s44", "s45", "s47", "s48", "s50"]);

        let excluded = (0..48).map(|i| ItemKey::own(format!("s{i}"))).collect();
        let got = block(c.near(&[seed], 5, &excluded, &[], |s| s.id != "s49")).unwrap();
        assert_eq!(got.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["s48", "s50", "s51", "s52", "s53"]);
        assert!(labs_asked(&fake).is_empty());
    }

    #[test]
    fn listenbrainz_is_asked_unless_switched_off() {
        let (c, fake) = heard_library();
        autofill(&c);
        let asked = labs_asked(&fake);
        assert!(asked[0].contains("acr-lookup") && asked[0].contains("artist_credit_name=Boards%20of%20Canada") && asked[0].contains("recording_name=Roygbiv"), "{asked:?}");
        assert!(asked.iter().any(|u| u.contains("similar-artists") && u.contains("artist_mbids=mb-boc")), "{asked:?}");
        assert!(asked.iter().any(|u| u.contains("similar-recordings") && u.contains("recording_mbids=mb-roygbiv")), "{asked:?}");
        assert!(fake.asked.lock().iter().filter(|(u, _)| u.starts_with(LABS)).all(|(_, timeout)| *timeout > 0), "a Labs that hangs can't hold up a radio");
        autofill(&c);
        assert_eq!(labs_asked(&fake).len(), asked.len(), "kept: asked once");

        for switch in ["similarListenBrainz", "thirdPartyLookups"] {
            let (c, fake) = heard_library();
            let dir = nori_testdir::TempDir::new("similar-off");
            set(&c, &dir, switch, "false");
            autofill(&c);
            block(c.near_artists(&[c.core.indexed_song("roygbiv").unwrap()])).unwrap();
            assert!(labs_asked(&fake).is_empty(), "{switch} off");
        }
    }

    #[test]
    fn a_failing_labs_rests_and_its_old_answers_stand_in() {
        let (c, fake) = heard_library();
        autofill(&c);
        let asked = labs_asked(&fake).len();
        c.core.db.lock().execute("UPDATE cache SET ts=0 WHERE key LIKE 'listenbrainz:%'", []).unwrap();
        for part in ["acr-lookup", "similar-artists", "similar-recordings"] {
            fake.unroute(part);
        }

        let got = autofill(&c);
        assert!(got.iter().any(|id| id == "xtal") && got.iter().any(|id| id == "angel"), "the answers kept, however old: {got:?}");
        assert_eq!(labs_asked(&fake).len(), asked + 1, "the first failure rests Labs");
        autofill(&c);
        assert_eq!(labs_asked(&fake).len(), asked + 1, "resting: not asked");

        *c.labs_failed_ms.lock() = Some(db::now_ms() - LABS_REST_MS - 1);
        autofill(&c);
        assert_eq!(labs_asked(&fake).len(), asked + 2, "asked again an hour later");
    }

    #[test]
    fn what_listenbrainz_finds_is_drawn_from_the_library() {
        let (c, _) = heard_library();
        let got = autofill(&c);
        assert!(got.iter().any(|id| id == "xtal"), "the recording found by its MusicBrainz id: {got:?}");
        assert!(got.iter().any(|id| id == "angel"), "the artist found by its name: {got:?}");
        assert!(!got.iter().any(|id| id == "photo"), "never an artist no one found alike: {got:?}");
    }

    #[test]
    fn a_failing_listenbrainz_leaves_the_servers_answer() {
        let (c, fake) = client(NetProfile { url: "h".into(), ..Default::default() });
        let seed = Song { id: "s".into(), title: "T".into(), artist: "A".into(), ..Default::default() };
        c.core.session.register(vec![seed]);
        c.core.session.set(vec![ItemKey::own("s")], Some(0), false, None);
        fake.route("getSimilarSongs?", r#"{"subsonic-response":{"status":"ok","similarSongs":{"song":[{"id":"n","title":"n"}]}}}"#);
        fake.route("acr-lookup", "<html>Verifying your browser</html>");
        assert_eq!(autofill(&c), ["n"]);
    }
}
