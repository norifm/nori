//! Analysis store calls on the core's database. AutoMix itself is nori-automix's.

use nori_automix::beats::EndRead;
use nori_automix::analysis::{Analyzer, Features};
use nori_automix::store::{get, get_voice, loudness_missing, measure, missing, neural_missing, put, put_finished, put_loudness, AnalysisStream};

use std::sync::Arc;

use parking_lot::Mutex;
use rusqlite::Connection;

use crate::settings::AutoMixMode;
use crate::{Core, ItemKey, Result, TrackAnalysis};

pub use nori_automix::*;

#[cfg(test)]
mod tests;

/// Retire the copy stored beside the database before small0 shipped with the app.
/// Only the exact weights downloaded by nori belong to this migration.
#[cfg(feature = "neural-beats")]
pub(crate) fn remove_downloaded_weights(db_path: &str) {
    use sha2::{Digest, Sha256};
    let Some(parent) = std::path::Path::new(db_path).parent() else { return };
    let dir = parent.join("models");
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return;
    }
    let path = dir.join("beat-this-small0.weights");
    if !path.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == 4_229_216) {
        return;
    }
    let Ok(weights) = std::fs::read(&path) else { return };
    let sha: String = Sha256::digest(&weights).iter().map(|b| format!("{b:02x}")).collect();
    if sha == "e9349da04b9da4ad41c5e416c71a9471af3a416249e7addef0101b3d569df5a7" {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_dir(dir);
    }
}

/// Why downloaded songs are offered an analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Enum))]
pub enum AnalysisReason {
    /// AutoMix was turned on.
    TurnedOn,
    /// An update changed the analysis ([`ANALYSIS_VERSION`]).
    Changed,
}

/// Downloaded songs to offer an analysis (the classical one and the beat model's), why, and about how many
/// minutes it takes at this device's learned pace ([`felt_minutes`]). Answered yes, the client reads them
/// back (`Core::download_unanalysed`); no, they are measured as they come up to play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "ffi", derive(uniffi::Record))]
pub struct AnalysisOffer {
    pub songs: u32,
    pub reason: AnalysisReason,
    pub minutes: u32,
    /// Whether it uses enough battery to say so ([`HEAVY_MINUTES`]): a few songs do not.
    pub heavy: bool,
}

/// Work this long or longer is best done while charging.
const HEAVY_MINUTES: u32 = 15;

/// A wait of `secs` in the minutes it is felt in: whole minutes, fives past an hour; 0 is under a minute.
pub fn felt_minutes(secs: i64) -> u32 {
    let min = (secs.max(0) + 30) / 60;
    (if min >= 60 { (min + 2) / 5 * 5 } else { min }) as u32
}

/// The analysis version downloads were last offered for, so each version is offered once.
const OFFERED_KEY: &str = "analysis_offered";

/// A whole song as it was measured, from its first sample to its last.
pub struct Measured {
    /// Its analysis, as stored.
    pub track: TrackAnalysis,
    features: Features,
}

#[cfg_attr(feature = "ffi", uniffi::export)]
impl Core {
    pub fn analysis_get(&self, song_id: ItemKey) -> Result<Option<TrackAnalysis>> {
        let Some(db) = self.rows(&song_id.source) else { return Ok(None) };
        let found = get(&db.lock(), &song_id.id)?;
        Ok(found)
    }

    /// AutoMix went from `before` to `after`: the downloads to offer an analysis when it was turned on and
    /// some lack it. Switching between its styles asks nothing: they share one analysis.
    pub fn analysis_offer_on_switch(&self, before: AutoMixMode, after: AutoMixMode) -> Option<AnalysisOffer> {
        if before.on() || !after.on() {
            return None;
        }
        self.analysis_offer(AnalysisReason::TurnedOn)
    }

    /// At startup with AutoMix on, once per analysis version: the downloads to offer an analysis when an
    /// update left some without the current one.
    pub fn analysis_offer_at_start(&self) -> Option<AnalysisOffer> {
        if !self.session.settings.in_effect(|p| p.auto_mix.on()) {
            return None;
        }
        {
            let c = self.db.lock();
            let offered = crate::db::kv_get(&c, OFFERED_KEY).ok().flatten().and_then(|v| v.parse::<i32>().ok());
            if offered.is_some_and(|v| v >= ANALYSIS_VERSION) {
                return None;
            }
            crate::db::kv_put(&c, OFFERED_KEY, &ANALYSIS_VERSION.to_string()).ok()?;
        }
        self.analysis_offer(AnalysisReason::Changed)
    }
}

/// The `ids` marked in `marks`.
fn picked(ids: Vec<ItemKey>, marks: Vec<bool>) -> Vec<ItemKey> {
    ids.into_iter().zip(marks).filter_map(|(id, marked)| marked.then_some(id)).collect()
}

/// A download and what it lacks: a current analysis, or the beat model's read of one.
pub(crate) struct Lacking {
    pub id: ItemKey,
    pub analysis: bool,
    pub beats: bool,
}

impl Core {
    fn analysis_offer(&self, reason: AnalysisReason) -> Option<AnalysisOffer> {
        let lacking = self.download_lacking().ok()?;
        let count = |of: fn(&Lacking) -> bool| lacking.iter().filter(|l| of(l)).count() as u32;
        let (analyses, beats_only) = (count(|l| l.analysis), count(|l| l.beats));
        let secs = self.transfers().with(|t| t.read_back_s(analyses, beats_only, self.download_beats()));
        let minutes = felt_minutes(secs);
        (analyses + beats_only > 0).then_some(AnalysisOffer { songs: analyses + beats_only, reason, minutes, heavy: minutes >= HEAVY_MINUTES })
    }
}

impl Core {
    /// The rows of the profile's `source` (None: its own): where its songs' analyses are kept. None for a
    /// source the profile does not have.
    pub(crate) fn rows(&self, source: &Option<String>) -> Option<Arc<Mutex<Connection>>> {
        match source {
            None => Some(self.db.clone()),
            Some(_) => self.session.db.rows(source),
        }
    }

    /// Which of the analysable `ids` lack a current analysis, in their order.
    pub(crate) fn analyses_missing(&self, ids: &[ItemKey]) -> Result<Vec<bool>> {
        self.in_rows(ids, missing)
    }

    /// Which of the analysable `ids` have a current analysis the beat model has not looked at, in their order.
    pub(crate) fn beats_missing(&self, ids: &[ItemKey]) -> Result<Vec<bool>> {
        self.in_rows(ids, neural_missing)
    }

    /// `ask` answered for each of `ids` from its source's rows; false for a song that is not analysable or whose
    /// source the profile does not have. Asked a piece at a time, so a long list never keeps others from the rows.
    fn in_rows(&self, ids: &[ItemKey], ask: impl Fn(&Connection, &[(&str, i64)]) -> rusqlite::Result<Vec<bool>>) -> Result<Vec<bool>> {
        const PIECE: usize = 512;
        let mut answers = vec![false; ids.len()];
        let mut by_source: std::collections::BTreeMap<&Option<String>, Vec<usize>> = Default::default();
        for (i, k) in ids.iter().enumerate().filter(|(_, k)| crate::queue::analysable(&k.id)) {
            by_source.entry(&k.source).or_default().push(i);
        }
        let mut asked = Vec::with_capacity(PIECE.min(ids.len()));
        for (source, at) in by_source {
            let Some(db) = self.rows(source) else { continue };
            for piece in at.chunks(PIECE) {
                asked.clear();
                self.session.store(|s| asked.extend(piece.iter().map(|&i| {
                    let ms = s.song(&ids[i]).map_or(0, |song| song.duration as i64 * 1000);
                    (ids[i].id.as_str(), ms)
                })));
                let found = ask(&db.lock(), &asked)?;
                piece.iter().zip(found).for_each(|(&i, found)| answers[i] = found);
            }
        }
        Ok(answers)
    }

    /// The analysable songs of `song_ids` lacking a current analysis.
    pub fn analysis_missing(&self, song_ids: Vec<ItemKey>) -> Result<Vec<ItemKey>> {
        let missing = self.analyses_missing(&song_ids)?;
        Ok(picked(song_ids, missing))
    }

    /// The analysable songs of `song_ids` whose loudness is not known.
    pub fn loudness_missing(&self, song_ids: Vec<ItemKey>) -> Result<Vec<ItemKey>> {
        let missing = self.in_rows(&song_ids, loudness_missing)?;
        Ok(picked(song_ids, missing))
    }

    /// Stores what `stream`, which heard only the loudness of one whole song, made of it: whether it did, as
    /// [`Core::analysis_finish_whole`] says.
    pub fn loudness_finish_whole(&self, song_id: &ItemKey, stream: AnalysisStream, expected_ms: i64) -> Result<bool> {
        let a = stream.into_analyzer();
        let heard_ms = (a.samples() as f64 * 1000.0 / a.rate()).round() as i64;
        if !nori_player::transitions::whole_song(heard_ms, expected_ms) || a.samples() < (a.rate() * 30.0) as u64 {
            return Ok(false);
        }
        let Some(db) = self.rows(&song_id.source) else { return Ok(false) };
        let lufs = a.lufs();
        {
            let c = db.lock();
            if self.recording_length(song_id, heard_ms, expected_ms).is_none() {
                return Ok(false);
            }
            put_loudness(&c, &song_id.id, heard_ms, lufs)?;
        }
        self.session.planner.analyses_changed();
        Ok(true)
    }

    /// [`Core::analysis_finish_whole`] for a song decoded again only for the ends the rhythm model reads: with the analysis
    /// stored of it, as long as that one still counts ([`Core::analysis_missing`]), and nothing is worked out or stored twice.
    pub fn analysis_again(&self, song_id: &ItemKey, stream: AnalysisStream, expected_ms: i64) -> Result<Option<Measured>> {
        let stored = match self.analysis_missing(vec![song_id.clone()])?.is_empty() {
            true => self.analysis_get(song_id.clone())?,
            false => None,
        };
        let Some(track) = stored else { return self.analysis_finish_whole(song_id, stream, expected_ms) };
        let mut a = stream.into_analyzer();
        let heard_ms = (a.samples() as f64 * 1000.0 / a.rate()) as i64;
        // Another recording than the row is of.
        if heard_ms.abs_diff(track.duration_ms) > 1000 {
            return self.store_measurement(song_id, a, expected_ms);
        }
        Ok(Some(Measured { track, features: a.take_features() }))
    }

    /// Finishes `stream` (one whole song from its start) into the store; dropped unless its length matches
    /// `expected_ms` (0: unknown).
    pub fn analysis_finish_whole(&self, song_id: &ItemKey, stream: AnalysisStream, expected_ms: i64) -> Result<Option<Measured>> {
        let a = stream.into_analyzer();
        let heard_ms = (a.samples() as f64 * 1000.0 / a.rate()) as i64;
        if !nori_player::transitions::whole_song(heard_ms, expected_ms) {
            return Ok(None);
        }
        self.store_measurement(song_id, a, expected_ms)
    }

    /// Finishes an analyser fed one whole song and stores the result; None under 30 s.
    pub fn analysis_finish(&self, song_id: &ItemKey, a: Analyzer) -> Result<Option<TrackAnalysis>> {
        Ok(self.analysis_measure(song_id, a)?.map(|m| m.track))
    }

    /// [`Core::analysis_finish`], for a song whose ends the rhythm model reads next.
    pub fn analysis_measure(&self, song_id: &ItemKey, a: Analyzer) -> Result<Option<Measured>> {
        self.store_measurement(song_id, a, 0)
    }

    /// Check under the database lock, after any slow analysis or model work. A replacement
    /// measured in the meantime must keep its row and vocal curve.
    fn recording_length(&self, id: &ItemKey, measured_ms: i64, fallback_ms: i64) -> Option<i64> {
        let current = self.session.store(|s| s.song(id).map(|song| song.duration as i64 * 1000));
        let expected = current.filter(|&ms| ms > 0).unwrap_or(fallback_ms);
        plan::matches_duration(measured_ms, expected).then_some(expected)
    }

    fn store_measurement(&self, song_id: &ItemKey, mut a: Analyzer, expected_ms: i64) -> Result<Option<Measured>> {
        if a.samples() < (a.rate() * 30.0) as u64 {
            return Ok(None);
        }
        let Some(db) = self.rows(&song_id.source) else { return Ok(None) };
        let features = a.take_features();
        let (track, curve) = measure(&song_id.id, &features);
        let track = self.session.planner.refined(song_id, track);
        let track = {
            let c = db.lock();
            let Some(ms) = self.recording_length(song_id, track.duration_ms, expected_ms) else { return Ok(None) };
            put_finished(&c, track, &curve, ms)?
        };
        self.session.planner.analyses_changed();
        Ok(Some(Measured { track, features }))
    }

    /// The song's vocal activity curve (checked against synced lyrics).
    pub(crate) fn analysis_voice(&self, song_id: &ItemKey) -> Result<Option<nori_player::automix::vocal::VocalCurve>> {
        let Some(db) = self.rows(&song_id.source) else { return Ok(None) };
        let found = get_voice(&db.lock(), &song_id.id)?;
        Ok(found)
    }

    /// The song's vocal curve once it is measured; None once it will not be while it plays (a profile
    /// that measures nothing, an analysis without a curve, or out of the play window).
    pub(crate) async fn voice_measured(&self, song_id: &ItemKey) -> Option<nori_player::automix::vocal::VocalCurve> {
        let planner = &self.session.planner;
        let mut wanted = None;
        loop {
            let changed = planner.changed.notified();
            if let Some(voice) = self.analysis_voice(song_id).ok().flatten() {
                return Some(voice);
            }
            if !planner.may_measure(song_id) {
                return None;
            }
            if wanted.is_none() {
                wanted = Some(self.session.voice_wanted(song_id));
            }
            changed.await;
        }
    }

    /// The songs of `song_ids` with a current analysis that has an end the beat model has not checked.
    pub fn analysis_neural_missing(&self, song_ids: Vec<ItemKey>) -> Result<Vec<ItemKey>> {
        let missing = self.beats_missing(&song_ids)?;
        Ok(picked(song_ids, missing))
    }

    /// Stores the analysis of a song just measured by what the rhythm model read of its ends, which a plan waits for even
    /// where the model was sure of nothing. None if the database is gone or the recording changed.
    pub fn analysis_read(&self, song_id: &ItemKey, measured: Measured, intro: &EndRead, outro: &EndRead) -> Result<Option<TrackAnalysis>> {
        let Some(db) = self.rows(&song_id.source) else { return Ok(None) };
        let track = nori_automix::finish_read(&song_id.id, measured.features, intro, outro);
        let track = self.session.planner.refined(song_id, track);
        {
            let c = db.lock();
            if self.recording_length(song_id, track.duration_ms, 0).is_none() {
                return Ok(None);
            }
            put(&c, &track)?;
        }
        self.session.planner.analyses_changed();
        Ok(Some(track))
    }
}
