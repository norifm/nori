//! The support card on Home, for a listener who had nori signed again. Each new signing decides once, by what was
//! listened to here in the week before, whether the card is due until the next one. Closed or tapped, it is over. It stands in place of the queue left to
//! continue, and the one never follows right after the other.

use nori_core::history;
use nori_core::settings_store::Settings;
use nori_core::CoreError;
use nori_host::session::Session;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{open, unread, Answer};

/// Where [`Kept`] is, in the app's own key store: neither a backup nor sync reads it, so it stays on this phone.
const KEY: &str = "supportCard";
/// When the queue left was last taken or turned down on Home, in Unix ms; kept there too.
const CONTINUED_KEY: &str = "queueOfferClosed";
/// How long after one of the two cards is closed the other stays away.
const REST_MS: i64 = 3_600_000;
const DAY_S: i64 = 86_400;
const WEEK_MS: i64 = 7 * DAY_S * 1000;
/// Listening enough to be asked: this long, over this many days of the week.
const ENOUGH_MS: i64 = 2 * 3_600_000;
const ENOUGH_DAYS: u32 = 3;

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Kept {
    /// When the signing decided on last runs out, in Unix seconds.
    until: i64,
    /// That signing found enough listening.
    due: bool,
    /// When the card was closed or tapped, in Unix ms: it is over.
    closed: Option<i64>,
}

/// What Home shows at its top.
#[derive(Debug, PartialEq, Serialize)]
struct Top {
    /// The support card.
    shows: bool,
    /// The queue left may be offered.
    offers: bool,
}

/// What holds a due card back for now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Around {
    /// This build has a support page.
    pub offered: bool,
    /// They gave before.
    pub given: bool,
    pub offline_mode: bool,
    pub no_network: bool,
    /// In someone's jam.
    pub guest: bool,
    /// The notice that the signature runs out stands on Home, or a queue to continue already does.
    pub other: bool,
}

/// How things stand around `s`; `ending`: Home shows that the signature runs out.
pub(crate) fn around(s: &Session, ending: bool) -> Around {
    Around {
        offered: nori_core::support::support_offered(),
        given: s.core.session.settings.prefs(|p| p.support.monthly || !p.support.paid.is_empty()),
        offline_mode: s.client.offline_mode(),
        no_network: s.client.offline(),
        guest: s.guest,
        other: ending || crate::offer::stands(),
    }
}

/// What Home shows at its top now, nori being signed `until` (Unix seconds).
pub(super) fn card(until: i64, ending: bool) -> Answer {
    let (settings, around) = open(|s| (s.core.session.clone(), around(s, ending)))?;
    Ok(json!(top(&settings.settings, until, nori_core::db::now_ms(), around).map_err(unread)?))
}

/// The card was closed or tapped: it never comes back.
pub(super) fn closed() -> Answer {
    open(|s| close(&s.core.session.settings, nori_core::db::now_ms()))?;
    Ok(Value::Null)
}

/// The queue left was taken or turned down.
pub(crate) fn continued(settings: &Settings, now_ms: i64) {
    settings.keep_app_value(CONTINUED_KEY, now_ms.to_string());
}

fn top(settings: &Settings, until: i64, now_ms: i64, around: Around) -> Result<Top, CoreError> {
    let rests = |closed: Option<i64>| closed.is_some_and(|at| (0..REST_MS).contains(&(now_ms - at)));
    let was = kept(settings);
    let now = match &was {
        // The first signing seen never counts, on an install from before the card either.
        None => Kept { until, ..Kept::default() },
        Some(k) if k.closed.is_some() => return Ok(Top { shows: false, offers: !rests(k.closed) }),
        Some(k) if until >= k.until + DAY_S => Kept { until, due: listened_enough(settings, now_ms)?, closed: None },
        // Signed for a shorter time than before, as by another account: the next signing counts from this one.
        Some(k) if until < k.until => Kept { until, ..k.clone() },
        Some(k) => k.clone(),
    };
    if was.as_ref() != Some(&now) {
        keep(settings, &now);
    }
    let Around { offered, given, offline_mode, no_network, guest, other } = around;
    let continued = settings.app_value(CONTINUED_KEY).and_then(|at| at.parse().ok());
    let shows = now.due && offered && !given && !offline_mode && !no_network && !guest && !other && !rests(continued);
    Ok(Top { shows, offers: !shows })
}

fn close(settings: &Settings, now_ms: i64) {
    keep(settings, &Kept { closed: Some(now_ms), ..kept(settings).unwrap_or_default() });
}

/// What is remembered; None before the first signing seen. One that doesn't read counts as closed: better no card
/// than one that comes back.
fn kept(settings: &Settings) -> Option<Kept> {
    settings.app_record(KEY).unwrap_or(Some(Kept { closed: Some(0), ..Kept::default() }))
}

fn keep(settings: &Settings, now: &Kept) {
    settings.keep_app_record(KEY, now);
}

fn listened_enough(settings: &Settings, now_ms: i64) -> Result<bool, CoreError> {
    let Some(db) = settings.app_db() else { return Ok(false) };
    let (ms, days) = history::listened(&db.lock(), now_ms - WEEK_MS, now_ms)?;
    Ok(ms >= ENOUGH_MS && days >= ENOUGH_DAYS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_core::settings::{StoredPrefs, Supporter};
    use nori_core::Song;

    const NOW: i64 = 1_788_000_000_000;
    const DAY: i64 = DAY_S * 1000;
    const HOUR: i64 = 3_600_000;
    /// The signing seen first, and the one a week after it.
    const FIRST: i64 = NOW / 1000;
    const NEXT: i64 = FIRST + 7 * DAY_S;
    /// Nothing holds the card back.
    const CLEAR: Around = Around { offered: true, given: false, offline_mode: false, no_network: false, guest: false, other: false };

    struct Phone {
        dir: nori_testdir::TempDir,
        settings: std::sync::Arc<Settings>,
    }

    impl Phone {
        fn new(name: &str) -> Phone {
            let dir = nori_testdir::TempDir::new(name);
            let settings = Settings::new();
            settings.open(&dir.join("nori.db").to_string_lossy()).unwrap();
            let phone = Phone { dir, settings };
            phone.listened("own", &[]);
            phone
        }

        /// One that listened for two hours in all over three days, and saw its first signing.
        fn listener(name: &str) -> Phone {
            let phone = Phone::new(name);
            phone.listened("own", &[(NOW - DAY, HOUR), (NOW - 2 * DAY, HOUR / 2), (NOW - 3 * DAY, HOUR / 2)]);
            assert!(!phone.shows(FIRST, CLEAR), "the first signing seen never counts");
            phone
        }

        /// Listens of `profile`, each by when it started and how long was heard.
        fn listened(&self, profile: &str, listens: &[(i64, i64)]) {
            let mut c = nori_core::db::open(&self.dir.join("nori.db").to_string_lossy(), profile).unwrap();
            let song = Song { id: "s".into(), title: "Song".into(), duration: 7200, ..Song::default() };
            for (at, heard) in listens {
                assert!(history::record(&mut c, &song, *at, *heard, 0, NOW).unwrap());
            }
        }

        fn shows(&self, until: i64, around: Around) -> bool {
            let top = self.top(until, NOW, around);
            assert_eq!(top.offers, !top.shows, "the queue left stands only where the card doesn't");
            top.shows
        }

        fn top(&self, until: i64, now_ms: i64, around: Around) -> Top {
            top(&self.settings, until, now_ms, around).unwrap()
        }
    }

    #[test]
    fn a_new_signing_brings_the_card_and_the_first_never_does() {
        let p = Phone::listener("signed-again");
        assert!(!p.shows(FIRST, CLEAR), "the same signing");
        assert!(!p.shows(FIRST + DAY_S - 1, CLEAR), "less than a day later");
        assert!(p.shows(FIRST + DAY_S, CLEAR), "a day later than the first, whatever was seen between");
        assert!(p.shows(FIRST + DAY_S, CLEAR), "until it is closed");
    }

    #[test]
    fn a_signing_for_less_time_is_what_the_next_counts_from() {
        let p = Phone::listener("signed-shorter");
        let year = FIRST + 365 * DAY_S;
        assert!(p.shows(year, CLEAR));
        let p = Phone::new("signed-shorter-first");
        assert!(!p.shows(year, CLEAR));
        p.listened("own", &[(NOW - DAY, HOUR), (NOW - 2 * DAY, HOUR), (NOW - 3 * DAY, HOUR)]);
        assert!(!p.shows(FIRST, CLEAR));
        assert!(p.shows(NEXT, CLEAR));
    }

    /// Too little listening skips the signing: more of it later waits for the next one.
    #[test]
    fn too_little_listening_waits_for_the_next_signing() {
        let short = [(NOW - DAY, HOUR), (NOW - 2 * DAY, HOUR / 2), (NOW - 3 * DAY, HOUR / 2 - 1)];
        let two_days = [(NOW - DAY, HOUR), (NOW - DAY + HOUR, HOUR), (NOW - 2 * DAY, HOUR)];
        let long_ago = [(NOW - DAY, HOUR), (NOW - 2 * DAY, HOUR), (NOW - WEEK_MS - 1, HOUR)];
        for (i, listens) in [&[][..], &short, &two_days, &long_ago].into_iter().enumerate() {
            let p = Phone::new(&format!("signed-too-little-{i}"));
            assert!(!p.shows(FIRST, CLEAR));
            p.listened("own", listens);
            assert!(!p.shows(NEXT, CLEAR), "{listens:?}");
            p.listened("own", &[(NOW - DAY, HOUR), (NOW - 2 * DAY, HOUR), (NOW - 3 * DAY, HOUR)]);
            assert!(!p.shows(NEXT, CLEAR), "this signing was decided on");
            assert!(p.shows(NEXT + 7 * DAY_S, CLEAR));
        }
    }

    #[test]
    fn every_profile_of_the_phone_counts() {
        let p = Phone::new("signed-profiles");
        assert!(!p.shows(FIRST, CLEAR));
        p.listened("own", &[(NOW - DAY, HOUR)]);
        p.listened("other", &[(NOW - 2 * DAY, HOUR / 2), (NOW - 3 * DAY, HOUR / 2)]);
        assert!(p.shows(NEXT, CLEAR));
    }

    /// Whatever holds the card back, it comes once nothing does.
    #[test]
    fn what_holds_a_due_card_back() {
        let p = Phone::listener("signed-held-back");
        for held in [
            Around { offered: false, ..CLEAR },
            Around { given: true, ..CLEAR },
            Around { offline_mode: true, ..CLEAR },
            Around { no_network: true, ..CLEAR },
            Around { guest: true, ..CLEAR },
            Around { other: true, ..CLEAR },
        ] {
            assert!(!p.shows(NEXT, held), "{held:?}");
            assert!(p.shows(NEXT, CLEAR), "after {held:?}");
        }
    }

    #[test]
    fn a_card_closed_never_comes_back() {
        let p = Phone::listener("signed-closed");
        assert!(p.shows(NEXT, CLEAR));
        close(&p.settings, NOW - REST_MS);
        assert!(!p.shows(NEXT, CLEAR) && !p.shows(NEXT + 7 * DAY_S, CLEAR));
        p.settings.keep_app_value(KEY, r#"{"until":1,"due":true,"closed":123}"#.into());
        p.settings.writer.flush();
        assert!(!p.shows(NEXT, CLEAR));
        assert_eq!(kept(&p.settings).unwrap().closed, Some(123));
        assert!(p.settings.app_blob(KEY).is_some());
        let p = Phone::listener("signed-damaged");
        p.settings.keep_app_value(KEY, "{".into());
        assert!(!p.shows(NEXT, CLEAR), "what doesn't read counts as closed");
        p.settings.keep_app_blob(KEY, vec![0x81]);
        assert!(!p.shows(NEXT, CLEAR) && !p.shows(NEXT + 7 * DAY_S, CLEAR));
        assert_eq!(p.settings.app_blob(KEY).unwrap(), [0x81]);
    }

    /// Either card closed keeps the other away for an hour.
    #[test]
    fn one_card_never_follows_right_after_the_other() {
        let p = Phone::listener("signed-one-card");
        continued(&p.settings, NOW);
        assert_eq!(p.top(NEXT, NOW + REST_MS - 1, CLEAR), Top { shows: false, offers: true });
        assert_eq!(p.top(NEXT, NOW + REST_MS, CLEAR), Top { shows: true, offers: false });
        close(&p.settings, NOW + REST_MS);
        assert_eq!(p.top(NEXT, NOW + 2 * REST_MS - 1, CLEAR), Top { shows: false, offers: false });
        assert_eq!(p.top(NEXT, NOW + 2 * REST_MS, CLEAR), Top { shows: false, offers: true });
    }

    /// A backup restored elsewhere brings the settings, and nothing of the card.
    #[test]
    fn a_backup_leaves_the_card_out() {
        let p = Phone::listener("signed-backed-up");
        close(&p.settings, NOW);
        continued(&p.settings, NOW);
        p.settings.put(StoredPrefs { crossfade_sec: 4, support: Supporter { paid: vec![5], ..Supporter::default() }, ..StoredPrefs::default() });
        let plugins = |p: &Phone| nori_plugins::open(p.dir.join("plugins"), p.settings.clone(), std::sync::Arc::new(nori_plugins::testing::Quiet));
        let file = nori_core::backup::make(&p.settings, &plugins(&p), "pw").unwrap();
        let other = Phone::new("signed-restored");
        nori_core::transport::block_on(nori_core::backup::restore(&other.settings, &plugins(&other), &file, "pw")).unwrap();
        assert_eq!(other.settings.prefs(|p| (p.crossfade_sec, p.support.paid.clone())), (4, vec![5]), "the backup came");
        assert_eq!((kept(&other.settings), other.settings.app_value(CONTINUED_KEY), kept(&p.settings).and_then(|k| k.closed)), (None, None, Some(NOW)));
    }
}
