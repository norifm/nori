//! The transition planner the audio path asks: the play window and output state are handed in when they change;
//! the engine asks for plans, whether a song wants measuring, and hands over finished measurements.
//! The engine re-asks every couple of seconds while nothing is planned, so a repeated "no" is a cached lookup.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};

use nori_model::{alog, ItemKey};
use nori_mix::automix::analysis::Analyzer;
use nori_mix::automix::beats::{needs_end, MixEnd};
use nori_mix::automix::flow;
use nori_mix::automix::plan::{matches_duration, sung_opening, tempo_limit};
#[cfg(test)]
use nori_mix::automix::ANALYSIS_VERSION;
use nori_mix::transitions::{Plan, Planning};
use nori_mix::played::{differing, Answer, Change, Changed, Offers, Record, Step, Trace};
use nori_mix::transitions::{engine_plan, pick, plans, plans_telling, whole_song, Parting, Skip, TransitionPrefs, WindowSong};
pub use nori_audio::types::TransitionKind;
use nori_audio::types::{AutoMixSettings, MixStyle, TrackAnalysis, TransitionPlan};
use parking_lot::Mutex;

use super::mixing::{adopt, refined, Mixing};
use super::store::{get, get_with_lyrics, missing};

/// Told by the planner's thread when it begins (true) and ends (false) working out a plan asked for ([`Planner::ask`]).
pub type AtWork = Arc<dyn Fn(bool) + Send + Sync>;

/// What a plan is asked for by, and what it holds for: it is another question once anything a plan depends on changed.
#[derive(Clone, PartialEq)]
struct Question {
    song: ItemKey,
    entry: u64,
    generation: u64,
    parting: Parting,
}

/// How many answers are kept: the song heard, the one read ahead of it, and each once more with another parting.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const ANSWERS_KEPT: usize = 4;

/// How many recent plans are kept for screens.
const NOTES_KEPT: usize = 4;

/// Reads the user's transition settings; None before they are open.
pub type ReadSettings = Box<dyn Fn() -> Option<TransitionPrefs> + Send + Sync>;

/// Current length in milliseconds, including songs that have left the play window. Zero if unknown.
pub type ReadDuration = Box<dyn Fn(&ItemKey) -> i64 + Send + Sync>;

struct Made {
    /// A transition handed over by another device has no local queue entries yet.
    pair: Option<(u64, u64)>,
    note: TransitionNote,
    plan: Option<Plan>,
    /// An alternative for this exact plan and window if its incoming voice is still present.
    sung: Option<Box<(u64, TransitionPlan)>>,
}

/// The sending device's sequence numbers don't apply here. Bind the
/// received plan to the first local copy that asks for it.
struct Handed {
    song: ItemKey,
    entry: Option<u64>,
    plan: Plan,
}

/// A pair's plans, and all they were worked out from.
struct Worked {
    songs: (Option<TrackAnalysis>, Option<TrackAnalysis>),
    lengths_ms: (i64, i64),
    settings: AutoMixSettings,
    parting: Parting,
    plans: Plans,
}

type Plans = (TransitionPlan, Option<Box<TransitionPlan>>);

/// How many pairs' plans are kept: the song heard and the one read ahead of it are asked about in turn.
const WORKED_KEPT: usize = 2;

/// The planner's memory between questions.
struct State {
    /// The settings last read.
    prefs: Option<TransitionPrefs>,
    transitions_off: bool,
    window: Vec<WindowSong>,
    /// The window's queue entries' sequence numbers.
    seqs: Vec<u64>,
    shuffling: bool,
    /// Bumped whenever anything a plan depends on changes: the window, the settings, a stored analysis.
    generation: u64,
    /// What the player last said of the endings of two queue entries ([`Planner::parting`]), the newer first: the next song's
    /// is settled while the mix out of the one heard is still to come.
    partings: [(u64, Parting); 2],
    /// Questions the planner's thread has yet to answer ([`Planner::ask`]), and its last answers.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    asked: Vec<Question>,
    /// That thread is at them.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    answering: bool,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    answers: Vec<(Question, Option<Plan>)>,
    /// The last "no transition" answer: queue entry, generation, and why (`None`: the planner chose gapless).
    none: Option<(u64, u64, Option<Skip>)>,
    /// The last few plans made, newest last, each told and as made (None: gapless): a jam's guests still
    /// learn the plan out of the song heard once the host's decoder has planned the next one.
    made: Vec<Made>,
    handed: Option<Handed>,
    /// What became of each mix, while [`Planner::trace_mixes`] is on.
    trace: Option<Trace>,
}

impl State {
    const fn new() -> Self {
        State { prefs: None, transitions_off: false, window: Vec::new(), seqs: Vec::new(), shuffling: false, generation: 0, partings: [(0, Parting::Open); 2], asked: Vec::new(), answering: false, answers: Vec::new(), none: None, made: Vec::new(), handed: None, trace: None }
    }

    fn take_prefs(&mut self, prefs: TransitionPrefs) {
        if self.prefs != Some(prefs) {
            self.prefs = Some(prefs);
            self.generation += 1;
        }
    }

    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    fn question(&self, song: &ItemKey, entry: u64) -> Question {
        let parting = self.partings.iter().find(|(s, _)| *s == entry).map_or(Parting::Open, |x| x.1);
        Question { song: song.clone(), entry, generation: self.generation, parting }
    }

    fn duration_of(&self, song_id: &ItemKey) -> i64 {
        self.window.iter().find(|s| s.id == *song_id).map_or(0, |s| s.duration_ms)
    }

    fn previous(&self, out: usize) -> Option<TransitionKind> {
        let pair = (*self.seqs.get(out.checked_sub(1)?)?, *self.seqs.get(out)?);
        self.made.iter().rev().find(|m| m.pair == Some(pair)).map(|m| m.note.kind)
    }

    fn out_of(&self, seq: u64) -> Option<&Made> {
        self.made.iter().rev().find(|m| m.pair.is_some_and(|(from, _)| from == seq))
    }

    fn mix_between(&self, from: u64, to: u64) -> Option<&Plan> {
        self.out_of(from).filter(|m| m.pair == Some((from, to)))?.plan.as_ref()
    }

    fn handed_for(&mut self, id: &ItemKey, seq: u64) -> Option<Plan> {
        let mut h = self.handed.take()?;
        if h.song != *id || h.entry.is_some_and(|s| s != seq) {
            return None;
        }
        // The player can ask before its queue arrives. Once we know
        // the next entry, an edit to it ends the handoff.
        if let Some(i) = self.seqs.iter().position(|&s| s == seq) {
            if self.window.get(i + 1)?.id != h.plan.incoming_id {
                return None;
            }
            let pair = Some((seq, *self.seqs.get(i + 1)?));
            if let Some(at) = self.made.iter().position(|m| m.pair.is_none()) {
                let m = self.made.remove(at);
                self.keep(pair, m.note, m.plan);
            } else if !self.made.iter().any(|m| m.pair == pair) {
                return None;
            }
        }
        h.entry = Some(seq);
        let plan = h.plan.clone();
        self.handed = Some(h);
        Some(plan)
    }

    fn forget(&mut self, seq: Option<u64>) {
        self.made.retain(|m| m.pair.map(|p| p.0) != seq);
    }

    fn keep(&mut self, pair: Option<(u64, u64)>, note: TransitionNote, plan: Option<Plan>) {
        self.remember(Made { pair, note, plan, sung: None });
    }

    fn remember(&mut self, made: Made) {
        self.forget(made.pair.map(|p| p.0));
        if self.made.len() >= NOTES_KEPT {
            self.made.remove(0);
        }
        self.made.push(made);
    }
}

/// One app's planner: the window and output state handed in, the plans made, over the analyses in each
/// song's source's rows and the settings `read_settings` gives.
pub struct Planner {
    state: Mutex<State>,
    db: Arc<nori_db::Profile>,
    read_settings: ReadSettings,
    read_duration: ReadDuration,
    /// The thread measurements are finished and stored on, never the audio thread. Started on first use.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    worker: OnceLock<Mutex<Sender<Finished>>>,
    /// The thread plans are worked out on: analyses are read from the database and plugins asked, which can take longer
    /// than the output has music. Started on first use, and ended with the planner.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    planning: OnceLock<Mutex<Sender<AtWork>>>,
    /// Told after each plan made.
    planned: Mutex<Option<Planned>>,
    /// The profile's songs are measured (`ProfileRules::measures`), whether AutoMix is on or not.
    measures: AtomicBool,
    /// The beat model reads songs' ends: the build has it and it loads.
    beats_read: AtomicBool,
    /// Told when an analysis is stored or forgotten, or the window moves: what [`Planner::may_measure`] reads.
    pub changed: nori_tasks::Notify,
    /// Whether `state` holds a trace, so that the player's steps lock nothing while it does not.
    tracing: AtomicBool,
    /// Where plugins answer for AutoMix; None with none that does.
    mixing: Mutex<Option<Arc<dyn Mixing>>>,
    /// The last plans worked out, newest last: the player asks up to three times in a row, and again on news of any song.
    worked: Mutex<Vec<Worked>>,
}

/// An analysed song, for arranging a shuffled queue.
pub struct Heard {
    track: TrackAnalysis,
    pub ends: flow::Ends,
}

/// What is told of each plan made (a jam host's guests play its transitions).
pub type Planned = Box<dyn Fn() + Send + Sync>;

impl Planner {
    pub fn new(db: Arc<nori_db::Profile>, read_settings: ReadSettings) -> Arc<Planner> {
        Self::with_durations(db, read_settings, Box::new(|_| 0))
    }

    pub fn with_durations(db: Arc<nori_db::Profile>, read_settings: ReadSettings, read_duration: ReadDuration) -> Arc<Planner> {
        Arc::new(Planner { state: Mutex::new(State::new()), db, read_settings, read_duration, worker: OnceLock::new(), planning: OnceLock::new(), planned: Mutex::new(None), measures: AtomicBool::new(true), beats_read: AtomicBool::new(nori_mix::automix::beats::AVAILABLE), changed: Default::default(), tracing: AtomicBool::new(false), mixing: Mutex::new(None), worked: Mutex::new(Vec::new()) })
    }

    /// Where plugins answer for AutoMix from now on.
    pub fn set_mixing(&self, mixing: Option<Arc<dyn Mixing>>) {
        *self.mixing.lock() = mixing;
        self.analyses_changed();
    }

    /// Keeps what becomes of each mix from now on ([`Planner::mixes`]), for tests and tools: in memory, the last few only.
    pub fn trace_mixes(&self, on: bool) {
        self.state.lock().trace = on.then(Trace::default);
        self.tracing.store(on, Ordering::Relaxed);
    }

    /// What became of the last mixes, oldest first.
    pub fn mixes(&self) -> Vec<Record> {
        self.state.lock().trace.iter().flat_map(Trace::records).cloned().collect()
    }

    /// The player took a step of the ending of stream `from`. One line is logged of an ending that is over.
    pub fn mix_step(&self, from: u64, step: Step) {
        if !self.tracing.load(Ordering::Relaxed) {
            return;
        }
        let line = self.state.lock().trace.as_mut().and_then(|t| t.step(from, step)).map(Record::to_string);
        if let Some(line) = line {
            alog::info(&line);
        }
    }

    /// The host stays connected even when every plugin is off.
    pub fn plugins_decide_mixes(&self) -> bool {
        self.mixing.lock().as_ref().is_some_and(|m| m.decides_mixes())
    }

    pub fn plugins_refine_analysis(&self) -> bool {
        self.mixing.lock().as_ref().is_some_and(|m| m.refines_analysis())
    }

    /// Song `song`'s `track` as plugins refine nori's analysis of it; as it is when none does, or what
    /// one gives doesn't hold.
    pub fn refined(&self, song: &ItemKey, track: nori_audio::types::TrackAnalysis) -> nori_audio::types::TrackAnalysis {
        let Some(m) = self.mixing.lock().clone() else { return track };
        match m.refine(song, &track).and_then(|r| refined(&track, &r)) {
            Some(t) => {
                alog::info(&format!("analysed {}: refined by a plugin", t.song_id));
                t
            }
            None => track,
        }
    }

    /// Whether the output forbids touching samples (`AudioPolicy::untouched`); set whenever the
    /// policy changes.
    pub fn transition_setup(&self, transitions_off: bool) {
        let mut p = self.state.lock();
        p.transitions_off = transitions_off;
        p.generation += 1;
    }

    /// Whether the profile's songs are measured as they play and ahead (`ProfileRules::measures`).
    pub fn set_measures(&self, measures: bool) {
        self.measures.store(measures, Ordering::Relaxed);
        self.changed.notify();
    }

    pub fn measures(&self) -> bool {
        self.measures.load(Ordering::Relaxed)
    }

    /// Whether the beat model reads songs' ends: false once it can't be had, and a plan stops waiting for it.
    pub fn set_beats_read(&self, on: bool) {
        if self.beats_read.swap(on, Ordering::Relaxed) != on {
            self.analyses_changed();
        }
    }

    pub fn transitions_off(&self) -> bool {
        self.state.lock().transitions_off
    }

    /// An analysis was stored or forgotten: a cached "no transition" may no longer hold.
    pub fn analyses_changed(&self) {
        self.state.lock().generation += 1;
        self.changed.notify();
    }

    /// The songs in play order: the one before the current one, the current one, and those after it; and
    /// their queue entries' sequence numbers.
    pub fn transition_window(&self, window: Vec<WindowSong>, seqs: Vec<u64>, shuffling: bool) {
        let mut p = self.state.lock();
        if p.window == window && p.seqs == seqs && p.shuffling == shuffling {
            return;
        }
        p.window = window;
        p.seqs = seqs;
        p.shuffling = shuffling;
        p.generation += 1;
        drop(p);
        self.changed.notify();
    }

    /// [`Planner::plan_for`] for a caller that can't wait: worked out on the planner's own thread, `at_work` told before and
    /// after, and there when asked for again. The same answer is given until something it was made from changes.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn ask(self: &Arc<Self>, outgoing_id: &ItemKey, seq: u64, at_work: &AtWork) -> Planning {
        {
            let mut p = self.state.lock();
            let q = p.question(outgoing_id, seq);
            if let Some((_, plan)) = p.answers.iter().find(|(a, _)| *a == q) {
                return Planning::Made(plan.clone());
            }
            if !p.asked.contains(&q) {
                p.asked.retain(|a| a.entry != seq);
                p.asked.push(q);
            }
            if std::mem::replace(&mut p.answering, true) {
                return Planning::Working;
            }
        }
        at_work(true);
        let thread = self.planning.get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel::<AtWork>();
            let me = Arc::downgrade(self);
            std::thread::Builder::new()
                .name("nori-planner".into())
                .spawn(move || {
                    for at_work in rx {
                        while me.upgrade().is_some_and(|p| p.answer_next()) {
                            // The next one is begun before the last is told of, so the thread is at work throughout.
                            at_work(true);
                            at_work(false);
                        }
                        at_work(false);
                    }
                })
                .expect("the planner's thread starts");
            Mutex::new(tx)
        });
        let _ = thread.lock().send(at_work.clone());
        Planning::Working
    }

    /// The web has no threads: there the plan is worked out at once.
    #[cfg(target_arch = "wasm32")]
    pub fn ask(&self, outgoing_id: &ItemKey, seq: u64, _at_work: &AtWork) -> Planning {
        Planning::Made(self.plan_for(outgoing_id, seq))
    }

    /// Answers the question asked first; whether another waits.
    #[cfg(not(target_arch = "wasm32"))]
    fn answer_next(&self) -> bool {
        let q = self.state.lock().asked.first().cloned();
        if let Some(q) = q {
            self.answer(q);
        }
        let mut p = self.state.lock();
        p.answering = !p.asked.is_empty();
        p.answering
    }

    /// Works out the plan `q` asks for.
    #[cfg(not(target_arch = "wasm32"))]
    fn answer(&self, q: Question) {
        let kept = (self.read_settings)();
        let mut p = self.state.lock();
        if let Some(kept) = kept {
            p.take_prefs(kept);
        }
        // What the plan is made from is read from here on: what changes later makes it another question.
        let now = p.question(&q.song, q.entry);
        drop(p);
        let plan = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.plan_for(&now.song, now.entry))).unwrap_or_else(|_| {
            alog::info(&format!("the plan out of {} could not be worked out: gapless", now.song));
            None
        });
        let mut p = self.state.lock();
        p.asked.retain(|a| *a != q);
        p.answers.retain(|(a, _)| *a != now);
        if p.answers.len() >= ANSWERS_KEPT {
            p.answers.remove(0);
        }
        p.answers.push((now, plan));
    }

    /// Plans are worked out anew from now on: something they are made from changed that the planner is not told of.
    pub fn ask_anew(&self) {
        self.state.lock().generation += 1;
    }

    /// The engine's question: how to mix out of song `outgoing_id` as queue entry `seq`, if at all.
    pub fn plan_for(&self, outgoing_id: &ItemKey, seq: u64) -> Option<Plan> {
        // Read without the planner locked: the settings may call into the planner under their own lock.
        let kept = (self.read_settings)();
        let mut p = self.state.lock();
        if let Some(plan) = p.handed_for(outgoing_id, seq) {
            return Some(plan);
        }
        if let Some(kept) = kept {
            p.take_prefs(kept);
        }
        let prefs = p.prefs?;
        let generation = p.generation;
        if p.none.is_some_and(|(s, g, _)| g == generation && s == seq) {
            return None;
        }
        if prefs.auto_mix && p.window.iter().any(|s| s.duration_ms <= 0) {
            drop(p);
            self.measured_lengths();
            p = self.state.lock();
        }
        let mut chosen = match pick(&prefs, p.transitions_off, &p.window, &p.seqs, seq, p.shuffling) {
            Ok(chosen) => chosen,
            Err(skip) => {
                if !p.none.is_some_and(|(s, _, k)| k == Some(skip) && s == seq) {
                    alog::info(&format!("planFor: {}", skip.describe(outgoing_id)));
                }
                // An older mix can still be audible after it leaves the
                // planning window. Only an explicit cancellation retires it.
                if skip != Skip::NotInWindow {
                    p.forget(Some(seq));
                }
                p.none = Some((seq, generation, Some(skip)));
                return None;
            }
        };
        let (o, n) = (p.window[chosen.out].clone(), p.window[chosen.next].clone());
        let pair = Some((seq, p.seqs[chosen.next]));
        let parting = p.partings.iter().find(|(s, _)| *s == seq).map_or(Parting::Open, |x| x.1);
        chosen.settings.previous = p.previous(chosen.out);
        drop(p);
        let mixing = self.mixing.lock().clone();
        // Database reads happen without the planner locked.
        let (a, b) = if prefs.auto_mix { (self.analysis(&o.id), self.analysis(&n.id)) } else { (None, None) };
        let gapless = chosen.gapless(a.as_ref(), b.as_ref(), o.duration_ms, n.duration_ms);
        chosen.settings.gapless = mixing.as_ref().and_then(|m| m.mixes(&o.id, &n.id, !gapless)).map_or(gapless, |mixes| !mixes);
        let lengths = (o.duration_ms, n.duration_ms);
        let mut offers = self.tracing.load(Ordering::Relaxed).then(Offers::default);
        // What it was chosen from is only told where it is worked out.
        let (mut t, mut parted) = match &mut offers {
            Some(offers) => plans_telling(a.as_ref(), b.as_ref(), lengths.0, lengths.1, &chosen.settings, parting, Some(offers)),
            None => self.plans((&a, &b), lengths, &chosen.settings, parting),
        };
        let mut answer = offers.map(|offers| Answer { seq, offers: Some(offers), chosen: t.clone(), changes: Vec::new(), plugin_refused: false, given: None });
        let theirs = mixing.as_ref().and_then(|m| m.plan(&o.id, &n.id, a.as_ref(), b.as_ref(), &t));
        let own = theirs.is_none();
        if let Some(p) = theirs {
            let max_tempo_pct = (tempo_limit(&chosen.settings) * 100.0) as f32;
            match adopt(&t, p, o.duration_ms, n.duration_ms, max_tempo_pct) {
                Some(mut adopted) => {
                    // A plugin can change tempo even when nori only planned a fade.
                    adopted.keep_pitch = chosen.settings.keep_pitch;
                    if let Some(answer) = &mut answer {
                        let squeezed = adopted.kind != TransitionKind::Gapless && t.duration_ms > 0 && adopted.duration_ms != t.duration_ms;
                        answer.changes.push(Changed { why: Change::Plugin { squeezed }, fields: differing(&t, &adopted), plan: adopted.clone() });
                    }
                    (t, parted) = (adopted, None);
                }
                None => {
                    alog::info(&format!("planFor: a plugin's plan out of {} does not hold: nori's plays", o.title));
                    if let Some(answer) = &mut answer {
                        answer.plugin_refused = true;
                    }
                }
            }
        }
        let plan = engine_plan(&t, &n.id).map(|p| Plan { awaits_analysis: prefs.auto_mix && (self.unread(&a, &o.id, MixEnd::Outro) || self.unread(&b, &n.id, MixEnd::Intro)), parted, ..p });
        // The extra ride assumes leveled decks. Keep the original plan for
        // unscaled audio, plugin proposals and unsettled endings.
        let sung = if own && prefs.auto_mix && prefs.style == MixStyle::Dj && prefs.replay_gain
            && plan.as_ref().is_some_and(|p| !p.awaits_analysis && p.parted.is_none()) {
            a.as_ref().zip(b.as_ref()).and_then(|(a, b)| sung_opening(&t, a, b)).map(|m| Box::new((generation, m)))
        } else { None };
        let note = TransitionNote::of(&o.id, &n.id, &t, plan.is_some());
        let planned_before = {
            let mut p = self.state.lock();
            p.none = plan.is_none().then_some((seq, generation, None));
            let before = p.made.iter().any(|m| m.pair == pair && m.note == note);
            p.remember(Made { pair, note, plan: plan.clone(), sung });
            if let (Some(trace), Some(answer)) = (&mut p.trace, answer) {
                trace.answered(Answer { given: plan.clone(), ..answer });
            }
            before
        };
        if let Some(told) = &*self.planned.lock() {
            told();
        }
        match &plan {
            // A plan made again unchanged is said once.
            _ if planned_before => {}
            None => alog::info(&format!("planFor: gapless ({})", t.reason)),
            Some(_) => alog::info(&format!(
                "transition {} -> {}: {} {} ms at {}, tempo x{:.3} ({})",
                o.title,
                n.title,
                screaming_snake(&format!("{:?}", t.kind)),
                t.duration_ms,
                t.out_start_ms,
                t.tempo_ratio,
                t.reason
            )),
        }
        plan
    }

    /// Commit only the alternative made alongside this exact pair, while the
    /// queue and analyses are still current. Never ask for a new plan here.
    pub fn sung_opening(&self, pair: (u64, u64), plan: &Plan) -> Option<TransitionPlan> {
        // A busy planner is another reason to keep the ordinary duck.
        let mut state = self.state.try_lock()?;
        if state.handed.is_some() || plan.awaits_analysis || plan.parted.is_some() { return None; }
        let generation = state.generation;
        let made = state.made.iter_mut().find(|m| m.pair == Some(pair))?;
        if made.sung.as_ref()?.0 != generation { return None; }
        let current = made.plan.as_mut()?;
        if current != plan { return None; }
        let planned = self.planned.try_lock()?;
        let (_, sung) = *made.sung.take()?;
        current.mixer = sung.clone();
        made.note.reason.clone_from(&sung.reason);
        drop(state);
        if let Some(told) = &*planned { told(); }
        Some(sung)
    }

    /// [`plans`], worked out again only from other input. Compared whole, so nobody has to say what changed; an
    /// analysis with a NaN in it equals nothing and is planned each time.
    fn plans(&self, songs: (&Option<TrackAnalysis>, &Option<TrackAnalysis>), lengths_ms: (i64, i64), settings: &AutoMixSettings, parting: Parting) -> Plans {
        let known = |w: &Worked| (&w.songs.0, &w.songs.1) == songs && w.lengths_ms == lengths_ms && w.settings == *settings && w.parting == parting;
        let mut worked = self.worked.lock();
        if let Some(i) = worked.iter().position(known) {
            let w = worked.remove(i);
            let plans = w.plans.clone();
            worked.push(w);
            return plans;
        }
        drop(worked);
        let plans = plans(songs.0.as_ref(), songs.1.as_ref(), lengths_ms.0, lengths_ms.1, settings, parting);
        let mut worked = self.worked.lock();
        worked.retain(|w| !known(w));
        if worked.len() >= WORKED_KEPT {
            worked.remove(0);
        }
        worked.push(Worked { songs: (songs.0.clone(), songs.1.clone()), lengths_ms, settings: settings.clone(), parting, plans: plans.clone() });
        plans
    }

    /// The player's word on the ending of queue entry `seq`: plans out of it are made with it from now on.
    pub fn parting(&self, seq: u64, parting: Parting) {
        let p = &mut self.state.lock().partings;
        if p[0].0 != seq {
            p.swap(0, 1);
        }
        p[0] = (seq, parting);
    }

    /// The player ends queue entry `seq` by `plan` (None: gapless), the one made last having come too late for it.
    pub fn ends_by(&self, outgoing_id: &ItemKey, seq: u64, plan: Option<&Plan>) {
        let mut p = self.state.lock();
        let Some(last) = p.made.iter_mut().rev().find(|m| m.pair.is_some_and(|(from, _)| from == seq)) else { return };
        if last.plan.as_ref() == plan || plan.is_some_and(|p| p.incoming_id != last.note.incoming_id) {
            return;
        }
        last.note = match plan {
            Some(plan) => TransitionNote::of(outgoing_id, &plan.incoming_id, &plan.mixer, true),
            None => TransitionNote { kind: TransitionKind::Gapless, duration_ms: 0, ..last.note.clone() },
        };
        last.sung = None;
        last.plan = plan.cloned();
        drop(p);
        if let Some(told) = &*self.planned.lock() {
            told();
        }
    }

    /// Whether `end` of song `id` (its analysis `song`) is still to be measured or read by the beat model.
    fn unread(&self, song: &Option<TrackAnalysis>, id: &ItemKey, end: MixEnd) -> bool {
        let beats = self.beats_read.load(Ordering::Relaxed) && self.measures() && nori_model::analysable(&id.id);
        self.wants_analysis(id).is_some() || (beats && song.as_ref().is_some_and(|r| r.analysis_version >= crate::store::COMPATIBLE_FROM && needs_end(r, end)))
    }

    /// Song `id`'s analysis with its lyrics' timings, from its source's rows.
    pub fn analysis(&self, id: &ItemKey) -> Option<nori_audio::types::TrackAnalysis> {
        let expected_ms = self.state.lock().duration_of(id);
        let db = self.db.rows(&id.source)?;
        let c = db.lock();
        get_with_lyrics(&c, &id.id).ok().flatten().filter(|a| matches_duration(a.duration_ms, expected_ms))
    }

    /// The settings a shuffled queue is arranged by ([`flow`]); None while songs are not mixed on the beat.
    pub fn flows(&self) -> Option<AutoMixSettings> {
        let prefs = (self.read_settings)()?;
        (prefs.auto_mix && prefs.beat_match && !self.transitions_off()).then(|| prefs.mix())
    }

    /// Seed shuffle with the same preceding mix as playback. The
    /// queue can change between draws, including repeated song IDs.
    pub fn previous_move(&self, seq: u64) -> Option<TransitionKind> {
        let state = self.state.lock();
        state.previous(state.seqs.iter().position(|&id| id == seq)?)
    }

    /// Song `id` as [`Planner::flows_into`] takes it; None while it is not analysed.
    pub fn heard(&self, id: &ItemKey) -> Option<Heard> {
        let track = self.analysis(id)?;
        Some(Heard { ends: flow::Ends::of(&track), track })
    }

    /// Recheck the proposed texture match at the playback cue.
    pub fn clear_pickup(&self, s: &AutoMixSettings, song: (&WindowSong, &Heard), next: (&WindowSong, &Heard)) -> bool {
        let s = AutoMixSettings { out_tag_bpm: song.0.tag_bpm, in_tag_bpm: next.0.tag_bpm, ..s.clone() };
        nori_mix::automix::plan::clear_pickup(&song.1.track, &next.1.track, song.0.duration_ms, next.0.duration_ms, &s)
    }

    /// Reuse the playback clocks, including any last correction that
    /// the cheaper shortlist did not attempt.
    pub fn performance(&self, s: &AutoMixSettings, song: (&WindowSong, &Heard), next: (&WindowSong, &Heard)) -> Option<nori_mix::automix::plan::Performance> {
        if song.0.radio || next.0.radio { return None; }
        let s = AutoMixSettings { out_tag_bpm: song.0.tag_bpm, in_tag_bpm: next.0.tag_bpm, ..s.clone() };
        nori_mix::automix::plan::Performance::of(&song.1.track, &next.1.track, song.0.duration_ms, next.0.duration_ms, &s)
    }

    /// What the mix of `next` in over the end of `song` is worth (`plan::worth`); None without a reliable score.
    pub fn flows_into(&self, s: &AutoMixSettings, song: (&WindowSong, &Heard), next: (&WindowSong, &Heard)) -> Option<f64> {
        self.assess(s, song, next).score()
    }

    pub fn assess(&self, s: &AutoMixSettings, song: (&WindowSong, &Heard), next: (&WindowSong, &Heard)) -> nori_mix::automix::plan::Assessment {
        if song.0.radio || next.0.radio { return Default::default(); }
        let s = AutoMixSettings { out_tag_bpm: song.0.tag_bpm, in_tag_bpm: next.0.tag_bpm, ..s.clone() };
        nori_mix::automix::plan::assess(&song.1.track, &next.1.track, song.0.duration_ms, next.0.duration_ms, &s)
    }

    /// Window songs the queue knows no length of (a YouTube feed's) take the length their analysis
    /// measured, read without the planner locked.
    fn measured_lengths(&self) {
        let unknown: Vec<ItemKey> = self.state.lock().window.iter().filter(|s| s.duration_ms <= 0).map(|s| s.id.clone()).collect();
        let measured: Vec<(ItemKey, i64)> = unknown.into_iter().filter_map(|id| {
            let db = self.db.rows(&id.source)?;
            let a = get(&db.lock(), &id.id).ok().flatten()?;
            Some((id, a.duration_ms))
        }).collect();
        let mut p = self.state.lock();
        for s in p.window.iter_mut().filter(|s| s.duration_ms <= 0) {
            if let Some((_, ms)) = measured.iter().find(|(id, _)| *id == s.id) {
                s.duration_ms = *ms;
            }
        }
    }

    /// The transition out of `outgoing_id` into `incoming_id` that another device was in the middle of
    /// when it handed its queue here: the engine mixes on by it, from wherever in it the song starts.
    pub fn handed(&self, outgoing_id: &ItemKey, incoming_id: &ItemKey, t: &TransitionPlan) {
        let plan = engine_plan(t, incoming_id);
        let mut p = self.state.lock();
        p.keep(None, TransitionNote::of(outgoing_id, incoming_id, t, plan.is_some()), plan.clone());
        p.handed = plan.map(|plan| Handed { song: outgoing_id.clone(), entry: None, plan });
        p.generation += 1;
    }

    /// The plan out of this queue entry. None while unplanned, Some(None) for gapless.
    pub fn made(&self, seq: u64) -> Option<Option<Plan>> {
        self.state.lock().out_of(seq).map(|m| m.plan.clone())
    }

    /// A screen needs the exact pair, even when both songs occur again later in the queue.
    pub fn mix_between(&self, from: u64, to: u64) -> Option<Plan> {
        self.state.lock().mix_between(from, to).cloned()
    }

    /// A player badge needs the plan's times without copying its curves on each status update.
    pub fn mix_times(&self, from: u64, to: u64) -> Option<(i64, i64)> {
        let state = self.state.lock();
        let mix = &state.mix_between(from, to)?.mixer;
        (mix.duration_ms > 0).then_some((mix.out_start_ms, mix.duration_ms))
    }

    /// Tells `told` after each plan made, from the thread that asked for it; None stops.
    pub fn on_plan(&self, told: Option<Planned>) {
        *self.planned.lock() = told;
    }

    /// The last plan out of `outgoing_id`.
    pub fn transition_note(&self, outgoing_id: &ItemKey) -> Option<TransitionNote> {
        self.state.lock().made.iter().rev().find(|m| m.note.outgoing_id == *outgoing_id).map(|m| m.note.clone())
    }

    /// What to show for this queue entry. A decoder can already have
    /// planned the same recording again later in the queue.
    pub fn notes_for(&self, seq: u64, mixing: bool) -> (Option<TransitionNote>, Option<TransitionNote>) {
        let p = self.state.lock();
        let out = p.out_of(seq).map(|m| m.note.clone());
        let into = if mixing {
            p.made.iter().rev().find(|m| m.pair.is_some_and(|(_, to)| to == seq)).map(|m| m.note.clone())
        } else {
            None
        };
        (out, into)
    }

    /// Whether `song_id` should be measured as it plays, and its length in ms (0 unknown) to size the measurement.
    pub fn wants_analysis(&self, song_id: &ItemKey) -> Option<u64> {
        let duration = self.state.lock().duration_of(song_id).max(0);
        if !self.measures() || !nori_model::analysable(&song_id.id) {
            return None;
        }
        let db = self.db.rows(&song_id.source)?;
        let wanted = missing(&db.lock(), &[(&song_id.id, duration)]).is_ok_and(|m| m == [true]);
        wanted.then_some(duration as u64)
    }

    /// Whether `song_id` may yet be measured as it plays: it is in the window and wants measuring.
    pub fn may_measure(&self, song_id: &ItemKey) -> bool {
        let in_window = self.state.lock().window.iter().any(|s| s.id == *song_id);
        in_window && self.wants_analysis(song_id).is_some()
    }

    /// The engine heard `song_id` from its first sample to its last. Finished on the planner's thread,
    /// which ends with the planner.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn analysed(self: &Arc<Self>, song_id: &ItemKey, analyzer: Analyzer, frames: u64, rate: u32) {
        let worker = self.worker.get_or_init(|| {
            let (tx, rx) = std::sync::mpsc::channel::<Finished>();
            let me: std::sync::Weak<Planner> = Arc::downgrade(self);
            std::thread::Builder::new()
                .name("nori-analysis".into())
                .spawn(move || {
                    for f in rx {
                        let Some(p) = me.upgrade() else { continue };
                        // One song that can't be finished takes none after it along.
                        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.finish(f))).is_err() {
                            nori_model::alog::info("a song's analysis could not be finished");
                        }
                    }
                })
                .expect("the analysis thread starts");
            Mutex::new(tx)
        });
        let _ = worker.lock().send(Finished { song_id: song_id.clone(), analyzer, frames, rate });
    }

    /// The web has no threads: there the measurement is finished at once, between the engine's turns.
    #[cfg(target_arch = "wasm32")]
    pub fn analysed(self: &Arc<Self>, song_id: &ItemKey, analyzer: Analyzer, frames: u64, rate: u32) {
        self.finish(Finished { song_id: song_id.clone(), analyzer, frames, rate });
    }

    fn finish(&self, mut f: Finished) {
        let expected_ms = self.state.lock().duration_of(&f.song_id);
        let heard_ms = (f.frames * 1000 / f.rate.max(1) as u64) as i64;
        // Only a song heard whole, and at least 30 s long, is stored.
        if !whole_song(heard_ms, expected_ms) || f.analyzer.samples() < (f.analyzer.rate() * 30.0) as u64 {
            alog::info(&format!("analysed {}: not stored: heard {heard_ms} ms of {expected_ms} ms", f.song_id));
            return;
        }
        let features = f.analyzer.take_features();
        let Some(db) = self.db.rows(&f.song_id.source) else {
            alog::info(&format!("analysed {}: not stored: no database", f.song_id));
            return;
        };
        let (track, curve) = super::store::measure(&f.song_id.id, &features);
        let track = self.refined(&f.song_id, track);
        let stored = {
            let c = db.lock();
            // The queue may have replaced this recording while the measurement was finishing.
            // The song may have left the play window before the worker got to it.
            let registered_ms = (self.read_duration)(&f.song_id);
            let current_ms = if registered_ms > 0 { registered_ms } else { self.state.lock().duration_of(&f.song_id) };
            if !matches_duration(track.duration_ms, current_ms) {
                return;
            }
            super::store::put_finished(&c, track, &curve, if current_ms > 0 { current_ms } else { expected_ms })
        };
        let a = match stored {
            Ok(a) => a,
            Err(e) => {
                alog::info(&format!("analysed {}: not stored: {e}", f.song_id));
                return;
            }
        };
        self.analyses_changed();
        alog::info(&format!(
            "analysed {}: {:.2} bpm (conf {:.2}, stab {:.2}), key {}, heard {} ms of {} ms, {} frames at {} Hz",
            f.song_id,
            a.bpm,
            a.bpm_confidence,
            a.stability,
            nori_mix::automix::structure::camelot_name(a.key),
            a.duration_ms,
            expected_ms,
            f.frames,
            f.rate,
        ));
    }
}

/// A transition as planned, for screens: its kind, where in the outgoing song it starts, its length (0 for
/// gapless), the incoming speed, and the reason.
#[derive(Debug, Clone, PartialEq)]
pub struct TransitionNote {
    pub outgoing_id: ItemKey,
    pub incoming_id: ItemKey,
    pub kind: TransitionKind,
    pub start_ms: i64,
    pub duration_ms: i64,
    pub tempo_ratio: f32,
    pub reason: String,
}

impl TransitionNote {
    /// What is told of transition `t` out of `outgoing_id` into `incoming_id`; gapless without an engine plan.
    fn of(outgoing_id: &ItemKey, incoming_id: &ItemKey, t: &TransitionPlan, mixed: bool) -> TransitionNote {
        TransitionNote {
            outgoing_id: outgoing_id.clone(),
            incoming_id: incoming_id.clone(),
            kind: if mixed { t.kind } else { TransitionKind::Gapless },
            start_ms: t.out_start_ms,
            duration_ms: if mixed { t.duration_ms } else { 0 },
            tempo_ratio: t.tempo_ratio as f32,
            reason: t.reason.clone(),
        }
    }
}

/// `BeatMatched` -> `BEAT_MATCHED`, as the logs name kinds.
fn screaming_snake(camel: &str) -> String {
    let mut s = String::with_capacity(camel.len() + 4);
    for (i, c) in camel.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            s.push('_');
        }
        s.push(c.to_ascii_uppercase());
    }
    s
}

struct Finished {
    song_id: ItemKey,
    analyzer: Analyzer,
    frames: u64,
    rate: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(id: &str) -> ItemKey {
        ItemKey::own(id)
    }

    fn n(out: &str, inc: &str) -> TransitionNote {
        TransitionNote { outgoing_id: k(out), incoming_id: k(inc), kind: TransitionKind::BeatMatched, start_ms: 1, duration_ms: 8000, tempo_ratio: 1.0, reason: String::new() }
    }

    #[test]
    fn heard_measure_keeps_model_grid() {
        use nori_mix::automix::beats::GRID_NEURAL;
        use nori_mix::automix::synth::Synth;
        let db = std::sync::Arc::new(Mutex::new(nori_db::open("", "t").unwrap()));
        let profile = Arc::new(nori_db::Profile::default());
        profile.set(&db);
        let planner = Planner::new(profile, Box::new(|| None));
        let s = Synth::new(120.0);
        let modelled = nori_model::TrackAnalysis { song_id: "s".into(), analysis_version: crate::ANALYSIS_VERSION, duration_ms: (s.secs * 1000.0) as i64, intro_bpm: 90.0, intro_grid_source: GRID_NEURAL, outro_grid_source: GRID_NEURAL, ..Default::default() };
        super::super::store::put(&db.lock(), &modelled).unwrap();
        let mut analyzer = Analyzer::new(s.rate, 60_000);
        let pcm = s.render();
        analyzer.feed(&pcm);
        planner.finish(Finished { song_id: k("s"), analyzer, frames: pcm.len() as u64, rate: s.rate });
        let kept = get(&db.lock(), "s").unwrap().unwrap();
        assert_eq!((kept.intro_grid_source, kept.intro_bpm), (GRID_NEURAL, 90.0));
        assert!(super::super::store::get_voice(&db.lock(), "s").unwrap().is_some());
    }

    #[test]
    fn a_late_playback_measurement_cannot_replace_a_song_outside_the_window() {
        use nori_mix::automix::synth::Synth;
        let db = Arc::new(Mutex::new(nori_db::open("", "t").unwrap()));
        let profile = Arc::new(nori_db::Profile::default());
        profile.set(&db);
        let planner = Planner::with_durations(profile, Box::new(|| None), Box::new(|id| if *id == k("s") { 32_000 } else { 0 }));
        let s = Synth { secs: 60.0, ..Synth::new(120.0) };
        let pcm = s.render();
        let finished = |secs: u32| {
            let frames = secs * s.rate;
            let mut analyzer = Analyzer::new(s.rate, u64::from(secs) * 1000);
            analyzer.feed(&pcm[..frames as usize]);
            Finished { song_id: k("s"), analyzer, frames: frames as u64, rate: s.rate }
        };
        let late = finished(60);
        planner.finish(finished(32));
        planner.finish(late);
        let c = db.lock();
        assert!(get(&c, "s").unwrap().unwrap().duration_ms.abs_diff(32_000) < 100);
        assert!((super::super::store::get_voice(&c, "s").unwrap().unwrap().seconds() - 32.0).abs() < 0.5);
    }

    #[test]
    fn songs_analysed_as_they_play() {
        let db = std::sync::Arc::new(Mutex::new(nori_db::open("", "t").unwrap()));
        let profile = Arc::new(nori_db::Profile::default());
        profile.set(&db);
        let planner = Planner::new(profile, Box::new(|| Some(TransitionPrefs { auto_mix: true, ..nori_player::sim::prefs_off() })));
        assert_eq!(planner.wants_analysis(&k("s")), Some(0), "a library song, its length unknown");
        assert_eq!(planner.wants_analysis(&k("ext-2")), Some(0), "a provider's song, from the bytes it plays");
        assert_eq!(planner.wants_analysis(&k("radio:1")), None, "a station's stream never ends");
    }

    /// Asked without waiting, a plan is there on the next ask after the planner's thread is done; the same one until
    /// something it was made from changes, or the player says otherwise of the ending.
    #[test]
    fn asked_for_plans_are_worked_out_apart() {
        let planner = Planner::new(Arc::new(nori_db::Profile::default()), Box::new(|| Some(TransitionPrefs { crossfade_s: 6, ..nori_player::sim::prefs_off() })));
        let song = |id: &str| WindowSong { id: k(id), title: id.into(), duration_ms: 200_000, ..Default::default() };
        planner.transition_window(vec![song("a"), song("b")], vec![1, 2], false);
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let at_work: AtWork = Arc::new(move |on| tx.lock().send(on).unwrap());
        let ask = || planner.ask(&k("a"), 1, &at_work);
        let done = || assert_eq!((rx.recv(), rx.recv()), (Ok(true), Ok(false)));
        assert_eq!(ask(), Planning::Working);
        done();
        let Planning::Made(Some(plan)) = ask() else { panic!("a crossfade") };
        assert_eq!(plan.incoming_id, k("b"));
        assert_eq!(ask(), Planning::Made(Some(plan.clone())));
        assert!(rx.try_recv().is_err(), "answered from memory");
        planner.parting(1, Parting::Refused);
        assert_eq!(ask(), Planning::Working);
        done();
        planner.transition_window(vec![song("a"), song("c")], vec![1, 3], false);
        assert_eq!(ask(), Planning::Working);
        done();
        assert!(matches!(ask(), Planning::Made(Some(p)) if p.incoming_id == k("c")));
        planner.ask_anew();
        assert_eq!(ask(), Planning::Working);
        done();
    }

    /// One id in two sources is two songs: each is read and stored in its own source's rows.
    #[test]
    fn analyses_stay_in_their_sources_rows() {
        use nori_mix::automix::synth::Synth;
        let (own, other) = (Arc::new(Mutex::new(nori_db::open("", "home").unwrap())), Arc::new(Mutex::new(nori_db::open("", "nd2").unwrap())));
        let (profile, source) = (Arc::new(nori_db::Profile::default()), nori_db::Profile::default());
        profile.set(&own);
        source.set(&other);
        profile.source_opened("nd2".into(), &source);
        let planner = Planner::new(profile, Box::new(|| None));
        let theirs = |id: &str| ItemKey { source: Some("nd2".into()), id: id.into() };
        let s = Synth { secs: 60.0, ..Synth::new(120.0) };
        let mut analyzer = Analyzer::new(s.rate, 60_000);
        let pcm = s.render();
        analyzer.feed(&pcm);
        planner.finish(Finished { song_id: theirs("s"), analyzer, frames: pcm.len() as u64, rate: s.rate });
        assert!(get(&other.lock(), "s").unwrap().is_some() && get(&own.lock(), "s").unwrap().is_none());
        assert_eq!((planner.wants_analysis(&k("s")), planner.wants_analysis(&theirs("s"))), (Some(0), None));
    }

    fn song(id: &str, duration_ms: i64) -> WindowSong {
        WindowSong { id: k(id), duration_ms, ..WindowSong::default() }
    }

    #[test]
    fn a_plugin_beat_match_obeys_the_pitch_setting_and_tempo_limit() {
        use crate::mixing::{Proposal, Proposed, Refined};

        struct BeatMatch(f64);
        impl Mixing for BeatMatch {
            fn mixes(&self, _: &ItemKey, _: &ItemKey, _: bool) -> Option<bool> { None }
            fn refine(&self, _: &ItemKey, _: &TrackAnalysis) -> Option<Refined> { None }
            fn plan(&self, _: &ItemKey, _: &ItemKey, _: Option<&TrackAnalysis>, _: Option<&TrackAnalysis>, _: &TransitionPlan) -> Option<Proposal> {
                Some(Proposal { kind: Proposed::BeatMatched, out_start_ms: 192_000, duration_ms: 8_000, in_start_ms: 0, tempo_ratio: self.0, bass_swap: false, filter: false })
            }
        }

        // Without analyses nori offers a fade. Only the plugin asks to change tempo.
        let plan = |keep_pitch, max_tempo_change_pct, ratio| {
            let prefs = TransitionPrefs { auto_mix: true, keep_pitch, max_tempo_change_pct, ..nori_player::sim::prefs_off() };
            let planner = Planner::new(Arc::default(), Box::new(move || Some(prefs)));
            planner.transition_window(vec![song("a", 200_000), song("b", 200_000)], vec![1, 2], false);
            planner.set_mixing(Some(Arc::new(BeatMatch(ratio))));
            planner.plan_for(&k("a"), 1).unwrap().mixer
        };
        let over = plan(false, 6.0, 1.04);
        assert_eq!((over.kind, over.tempo_ratio), (TransitionKind::EqualPowerFade, 1.0));
        assert_eq!(plan(false, 1.0, 0.98).kind, TransitionKind::EqualPowerFade, "a tighter setting wins");
        let at_limit = plan(false, 6.0, 0.98);
        assert_eq!((at_limit.tempo_ratio, at_limit.keep_pitch), (0.98, false));
        let stretched = plan(true, 6.0, 1.04);
        assert_eq!((stretched.tempo_ratio, stretched.keep_pitch), (1.04, true));
    }

    /// The same song twice, a plugin planning the ending of the first one shorter and of the second one past its end. Traced,
    /// each entry has its own reason; not traced, nothing is kept and the plans are the same.
    #[test]
    fn a_trace_tells_what_a_plugin_made_of_each_plan() {
        use crate::mixing::{Proposal, Proposed, Refined};
        use nori_audio::heard::StreamId;

        struct Shorter(AtomicBool);
        impl Mixing for Shorter {
            fn mixes(&self, _: &ItemKey, _: &ItemKey, _: bool) -> Option<bool> { None }
            fn refine(&self, _: &ItemKey, _: &TrackAnalysis) -> Option<Refined> { None }
            fn plan(&self, _: &ItemKey, _: &ItemKey, _: Option<&TrackAnalysis>, _: Option<&TrackAnalysis>, _: &TransitionPlan) -> Option<Proposal> {
                let out_start_ms = if self.0.swap(false, Ordering::Relaxed) { 190_000 } else { 199_000 };
                Some(Proposal { kind: Proposed::Crossfade, out_start_ms, duration_ms: 3_000, in_start_ms: 0, tempo_ratio: 1.0, bass_swap: false, filter: false })
            }
        }
        let run = |traced| {
            let (planner, ..) = crossfading();
            planner.trace_mixes(traced);
            planner.set_mixing(Some(Arc::new(Shorter(true.into()))));
            planner.transition_window(["a", "b", "a", "b"].map(|id| song(id, 200_000)).into(), vec![1, 2, 3, 4], false);
            let plans = [1, 3].map(|seq| {
                let plan = planner.plan_for(&k("a"), seq);
                let from = StreamId { song: k("a"), seq, serial: 10 * seq };
                planner.mix_step(from.serial, Step::Planned { from: &from, plan: plan.as_ref() });
                plan.unwrap()
            });
            (plans, planner.mixes())
        };
        let (plans, mixes) = run(true);
        let [first, second] = &mixes[..] else { panic!("{mixes:?}") };
        for (r, (seq, plan)) in mixes.iter().zip([1, 3].into_iter().zip(&plans)) {
            assert_eq!((r.from.seq, r.from.serial, r.plans.len(), &r.plans[0].plan), (seq, 10 * seq, 1, &Some(plan.clone())), "{r}");
        }
        let answers = [first, second].map(|r| r.plans[0].answer.as_ref().unwrap());
        let [change] = &answers[0].changes[..] else { panic!("{first}") };
        assert_eq!((change.why, answers[0].plugin_refused), (Change::Plugin { squeezed: true }, false), "{first}");
        assert!(change.fields.contains(&"duration_ms") && change.plan == plans[0].mixer && answers[0].chosen.duration_ms == 6_000, "{first}");
        assert_eq!((answers[1].changes.len(), answers[1].plugin_refused, &answers[1].chosen), (0, true, &plans[1].mixer), "{second}");
        let (plain, none) = run(false);
        assert!(none.is_empty() && plain == plans);
        // Off, a step waits for nobody: this would hang.
        let (planner, ..) = crossfading();
        let state = planner.state.lock();
        planner.mix_step(1, Step::Heard);
        drop(state);
    }

    /// A planner over an empty database whose crossfade length the test sets (0: off).
    fn crossfading() -> (Arc<Planner>, Arc<Mutex<i32>>, Arc<Mutex<rusqlite::Connection>>) {
        let db = Arc::new(Mutex::new(nori_db::open("", "t").unwrap()));
        let profile = Arc::new(nori_db::Profile::default());
        profile.set(&db);
        let crossfade = Arc::new(Mutex::new(6));
        let read = crossfade.clone();
        let planner = Planner::new(profile, Box::new(move || Some(TransitionPrefs { crossfade_s: *read.lock(), ..nori_player::sim::prefs_off() })));
        (planner, crossfade, db)
    }

    #[test]
    fn a_cached_no_follows_what_it_depends_on() {
        let (planner, crossfade, _db) = crossfading();
        assert!(planner.plan_for(&k("a"), 1).is_none(), "an empty window");
        planner.transition_window(vec![song("a", 200_000), song("b", 200_000)], vec![1, 2], false);
        assert!(planner.plan_for(&k("a"), 1).is_some(), "a new window");
        let note = planner.transition_note(&k("a")).unwrap();
        assert_eq!((note.incoming_id.id.as_str(), note.kind, note.duration_ms), ("b", TransitionKind::EqualPowerFade, 6000));
        assert_eq!(planner.notes_for(2, true), (None, Some(note.clone())));
        assert_eq!(planner.notes_for(1, true), (Some(note), None));

        planner.transition_setup(true);
        assert!(planner.transitions_off());
        assert!(planner.plan_for(&k("a"), 1).is_none(), "the output forbids it");
        assert_eq!(planner.made(1), None, "a guest must not play the canceled plan");
        planner.transition_setup(false);
        assert!(!planner.transitions_off());
        assert!(planner.plan_for(&k("a"), 1).is_some(), "the output allows it again");

        *crossfade.lock() = 0;
        assert!(planner.plan_for(&k("a"), 1).is_none(), "crossfade off");
        *crossfade.lock() = 4;
        assert!(planner.plan_for(&k("a"), 1).is_some(), "crossfade on again");
        assert_eq!(planner.transition_note(&k("a")).unwrap().duration_ms, 4000);
    }

    #[test]
    fn the_same_window_again_keeps_a_cached_no() {
        let db = Arc::new(Mutex::new(nori_db::open("", "t").unwrap()));
        let profile = Arc::new(nori_db::Profile::default());
        profile.set(&db);
        let planner = Planner::new(profile, Box::new(|| Some(TransitionPrefs { auto_mix: true, ..nori_player::sim::prefs_off() })));
        let made = Arc::new(Mutex::new(0));
        let count = made.clone();
        planner.on_plan(Some(Box::new(move || *count.lock() += 1)));
        let track = |id: &str, track| WindowSong { album_id: Some(k("x")), track, ..song(id, 200_000) };
        let window = || vec![track("a", 1), track("b", 2)];
        planner.transition_window(window(), vec![1, 2], false);
        assert!(planner.plan_for(&k("a"), 1).is_none(), "same album in order: gapless");
        planner.transition_window(window(), vec![1, 2], false);
        assert!(planner.plan_for(&k("a"), 1).is_none());
        assert_eq!(*made.lock(), 1, "planned once");
        planner.transition_window(vec![track("a", 1), track("c", 2)], vec![1, 2], false);
        assert!(planner.plan_for(&k("a"), 1).is_none());
        assert_eq!(*made.lock(), 2, "another window is planned again");
    }

    /// The same song queued twice is two entries, each planned into what follows it: the first's gapless
    /// answer (one album, in order) is not the second's.
    #[test]
    fn the_same_song_twice_is_planned_per_entry() {
        let (planner, _, _db) = crossfading();
        let a = WindowSong { album_id: Some(k("x")), track: 1, ..song("a", 200_000) };
        planner.transition_window(vec![a.clone(), a, song("b", 200_000)], vec![1, 2, 3], false);
        assert!(planner.plan_for(&k("a"), 1).is_none(), "into itself, on its album: gapless");
        let second = planner.plan_for(&k("a"), 2).expect("the second time mixes into b");
        assert_eq!(second.incoming_id, k("b"));
        assert_eq!(planner.made(1), Some(None));
        assert_eq!(planner.made(2), Some(Some(second)));
        assert_eq!(planner.notes_for(1, true).0.unwrap().kind, TransitionKind::Gapless);
        assert_eq!(planner.notes_for(2, false).0.unwrap().incoming_id, k("b"));
        assert!(planner.plan_for(&k("a"), 4).is_none(), "an entry the window doesn't hold");
    }

    #[test]
    fn a_handed_mix_only_applies_to_the_copy_that_was_playing() {
        let (planner, _, _db) = crossfading();
        let mix = nori_mix::automix::plan::plan(None, None, 200_000, 200_000, &Default::default());
        planner.handed(&k("a"), &k("a"), &mix);
        planner.transition_window(vec![song("a", 200_000), song("a", 200_000), song("b", 200_000)], vec![7, 8, 9], false);
        let first = planner.plan_for(&k("a"), 7).unwrap();
        assert_eq!(first.mixer, mix);
        assert_eq!(planner.plan_for(&k("a"), 7), Some(first), "replanning keeps the handed mix");
        assert_eq!(planner.state.lock().previous(1), Some(mix.kind));
        assert_eq!(planner.plan_for(&k("a"), 8).unwrap().incoming_id, k("b"));
        assert_eq!(planner.made(7).flatten().unwrap().incoming_id, k("a"));
    }

    #[test]
    fn replacing_the_next_song_retires_its_handed_mix() {
        let (planner, _, _db) = crossfading();
        // The sending device fades for three seconds. Here a new pair gets six.
        let remote = AutoMixSettings { max_transition_s: 3.0, ..Default::default() };
        let mix = nori_mix::automix::plan::plan(None, None, 200_000, 200_000, &remote);
        assert_eq!(mix.duration_ms, 3_000);
        planner.handed(&k("a"), &k("b"), &mix);
        planner.transition_window(vec![song("a", 200_000), song("b", 200_000)], vec![7, 8], false);
        assert_eq!(planner.plan_for(&k("a"), 7).unwrap().mixer, mix);
        planner.transition_window(vec![song("a", 200_000), song("c", 200_000)], vec![7, 9], false);
        assert_eq!(planner.plan_for(&k("a"), 7).unwrap().incoming_id, k("c"));
        planner.transition_window(vec![song("a", 200_000)], vec![7], false);
        assert_eq!(planner.plan_for(&k("a"), 7), None);
        assert_eq!(planner.notes_for(7, true), (None, None));

        // Removing the target and queueing the same recording again
        // gives it a new entry. Its transition belongs to that entry.
        planner.handed(&k("a"), &k("b"), &mix);
        planner.transition_window(vec![song("a", 200_000), song("b", 200_000)], vec![7, 10], false);
        assert_eq!(planner.plan_for(&k("a"), 7).unwrap().mixer, mix);
        planner.transition_window(vec![song("a", 200_000), song("b", 200_000)], vec![7, 11], false);
        let local = planner.plan_for(&k("a"), 7).expect("a new plan for the requeued song");
        assert_eq!((local.mixer.out_start_ms, local.mixer.duration_ms), (194_000, 6_000));
        assert_eq!(planner.mix_between(7, 10), None);
        assert_eq!(planner.mix_between(7, 11), Some(local));
        assert_eq!(planner.notes_for(10, true).1, None);
        assert_eq!(planner.notes_for(11, true).1.unwrap().outgoing_id, k("a"));
    }

    /// The engine's decoder asks for the plan out of the next song while the song heard still plays to its
    /// own mix (seconds ahead with a deep buffer): the plan out of the song heard stays known, for a jam's
    /// guests to play it.
    #[test]
    fn the_plan_out_of_the_song_heard_outlives_the_next_ones() {
        let (planner, _, _db) = crossfading();
        planner.transition_window(vec![song("a", 200_000), song("b", 200_000), song("c", 200_000)], vec![1, 2, 3], false);
        let a = planner.plan_for(&k("a"), 1).expect("a plan out of a");
        planner.transition_window(vec![song("a", 200_000), song("b", 200_000), song("c", 200_000)], vec![1, 2, 3], false);
        assert!(planner.plan_for(&k("b"), 2).is_some());
        assert_eq!(planner.made(1), Some(Some(a)), "still known");
        assert!(planner.made(2).is_some_and(|p| p.is_some_and(|p| p.incoming_id.id == "c")));
        assert_eq!(planner.made(3), None, "not planned");
    }

    #[test]
    fn measures_with_automix_off_unless_the_profile_does_not() {
        let (planner, crossfade, _db) = crossfading();
        *crossfade.lock() = 0;
        planner.transition_window(vec![song("a", 200_000), song("b", 180_000)], vec![1, 2], false);
        assert!(planner.plan_for(&k("a"), 1).is_none(), "no transition with AutoMix and crossfade off");
        assert_eq!(planner.wants_analysis(&k("b")), Some(180_000), "sized by the window");
        assert!(planner.may_measure(&k("b")));
        planner.set_measures(false);
        assert_eq!(planner.wants_analysis(&k("b")), None, "a profile that measures nothing");
        assert!(!planner.may_measure(&k("b")));
    }

    /// Only a song heard whole, and at least 30 s of it, is stored.
    #[test]
    fn stores_only_whole_songs() {
        use nori_mix::automix::synth::Synth;
        for (secs, window_ms, stored) in [(60.0, 60_000, true), (60.0, 0, true), (60.0, 200_000, false), (20.0, 20_000, false)] {
            let (planner, _, db) = crossfading();
            planner.transition_window(vec![song("s", window_ms)], vec![1], false);
            let s = Synth { secs, ..Synth::new(120.0) };
            let mut analyzer = Analyzer::new(s.rate, 60_000);
            let pcm = s.render();
            analyzer.feed(&pcm);
            planner.finish(Finished { song_id: k("s"), analyzer, frames: pcm.len() as u64, rate: s.rate });
            assert_eq!(get(&db.lock(), "s").unwrap().is_some(), stored, "{secs} s heard of {window_ms} ms");
        }
    }

    /// Songs the queue knows no length of (a YouTube feed's) mix at the length their analysis measured.
    #[test]
    fn unknown_lengths_mix_at_the_measured_ones() {
        use nori_mix::automix::synth::Synth;
        let db = Arc::new(Mutex::new(nori_db::open("", "t").unwrap()));
        let profile = Arc::new(nori_db::Profile::default());
        profile.set(&db);
        let planner = Planner::new(profile, Box::new(|| Some(TransitionPrefs { auto_mix: true, ..nori_player::sim::prefs_off() })));
        planner.transition_window(vec![song("a", 0), song("b", 0)], vec![1, 2], false);
        assert!(planner.plan_for(&k("a"), 1).is_none(), "nothing measured yet");
        for id in ["a", "b"] {
            let s = Synth { secs: 60.0, ..Synth::new(120.0) };
            let mut analyzer = Analyzer::new(s.rate, 60_000);
            let pcm = s.render();
            analyzer.feed(&pcm);
            planner.finish(Finished { song_id: k(id), analyzer, frames: pcm.len() as u64, rate: s.rate });
        }
        let plan = planner.plan_for(&k("a"), 1).expect("a mix from the measured lengths");
        assert_eq!(plan.incoming_id, k("b"));
        let note = planner.transition_note(&k("a")).unwrap();
        assert!((40_000..60_000).contains(&note.start_ms), "{note:?}");
    }

    /// A plan waits while an end it mixes is still to be measured or read by the beat model, and not for a
    /// model that can't be had.
    #[test]
    fn a_plan_awaits_what_is_still_to_be_read() {
        use nori_mix::automix::beats::GRID_CHECKED;
        use nori_mix::automix::synth::Synth;
        let db = Arc::new(Mutex::new(nori_db::open("", "t").unwrap()));
        let profile = Arc::new(nori_db::Profile::default());
        profile.set(&db);
        let planner = Planner::new(profile, Box::new(|| Some(TransitionPrefs { auto_mix: true, ..nori_player::sim::prefs_off() })));
        planner.transition_window(vec![song("a", 60_000), song("b", 60_000)], vec![1, 2], false);
        let awaits = || planner.plan_for(&k("a"), 1).expect("a mix").awaits_analysis;
        assert!(awaits(), "neither song measured");
        for id in ["a", "b"] {
            let s = Synth { secs: 60.0, ..Synth::new(120.0) };
            let mut analyzer = Analyzer::new(s.rate, 60_000);
            let pcm = s.render();
            analyzer.feed(&pcm);
            planner.finish(Finished { song_id: k(id), analyzer, frames: pcm.len() as u64, rate: s.rate });
        }
        planner.set_beats_read(false);
        assert!(!awaits(), "measured, and no model to wait for");
        planner.set_beats_read(true);
        assert!(awaits(), "measured, their ends still for the beat model");
        let check = |id: &str, f: fn(&mut nori_model::TrackAnalysis)| {
            let mut row = get(&db.lock(), id).unwrap().unwrap();
            f(&mut row);
            super::super::store::put(&db.lock(), &row).unwrap();
        };
        check("a", |r| r.outro_grid_source = GRID_CHECKED);
        assert!(awaits(), "the next song's intro is still to be read");
        check("b", |r| r.intro_grid_source = GRID_CHECKED);
        assert!(!awaits(), "the ends mixed are read; the others don't count");
    }

    /// What the player says of an ending holds for its queue entry alone, until it says otherwise.
    #[test]
    fn an_ending_without_its_singer_is_planned_by_the_players_word() {
        use nori_audio::types::{Edge, MixStyle};
        let db = Arc::new(Mutex::new(nori_db::open("", "t").unwrap()));
        let profile = Arc::new(nori_db::Profile::default());
        profile.set(&db);
        let prefs = TransitionPrefs { auto_mix: true, beat_match: true, filter_effects: true, bass_swap: true, auto_mix_max_s: MixStyle::Dj.longest_s(), max_tempo_change_pct: MixStyle::Dj.tempo_pct(), style: MixStyle::Dj, ..nori_player::sim::prefs_off() };
        let planner = Planner::new(profile, Box::new(move || Some(prefs)));
        // Two songs of four minutes on one beat, sung through but for two seconds of the old one.
        let sung = |id: &str, rest: std::ops::Range<usize>| {
            let parts: Vec<u8> = (0..4 * Edge::LEVELS).map(|i| if i >= 3 * Edge::LEVELS && rest.contains(&(i - 3 * Edge::LEVELS)) { 200 } else { 30 }).collect();
            let level = || vec![22; Edge::LEVELS];
            let edge = || Some(Edge { db: -11.0, bands: vec![-14.0; 8], chroma: vec![0.29; 12], levels: level(), waveform: vec![], bass_percent: vec![30; Edge::LEVELS], harmony: vec![0.29; 12], tuning: 0.0, mids: level(), highs: level(), parts: parts.clone() });
            let row = nori_model::TrackAnalysis {
                song_id: id.into(), analysis_version: ANALYSIS_VERSION, duration_ms: 240_000, lufs: -9.0, silence_start_ms: 100, silence_end_ms: 238_500,
                mixramp_start_ms: 400, mixramp_end_ms: 236_000, intro_end_ms: 15_120, outro_start_ms: 206_120,
                bpm: 128.0, bpm_confidence: 0.9, beat_offset_ms: 120.0, stability: 0.9, downbeat_confidence: 0.8, beats_per_bar: 4,
                intro_bpm: 128.0, intro_bpm_confidence: 0.9, intro_beat_offset_ms: 120.0, intro_stability: 0.9,
                outro_bpm: 128.0, outro_bpm_confidence: 0.9, outro_beat_offset_ms: 120.0, outro_stability: 0.9,
                head: edge(), tail: edge(), ..Default::default()
            };
            super::super::store::put(&db.lock(), &row).unwrap();
        };
        sung("b", 0..0);
        planner.transition_window(vec![song("a", 240_000), song("b", 240_000)], vec![1, 2], false);
        let plan = || planner.plan_for(&k("a"), 1).expect("a mix");
        let open = (60..280).step_by(10).find_map(|rest| {
            sung("a", rest..rest + 10);
            Some(plan()).filter(|p| p.parted.is_some())
        }).expect("a rest where the singers change places");
        assert_eq!(open.mixer.out_unsung_from_ms, None);
        // Two plans that sound the same are equal, whatever is offered beside them.
        let says = |seq: u64, parting: Parting| {
            planner.parting(seq, parting);
            let p = plan();
            (p.mixer.out_unsung_from_ms.is_some(), p.parted.is_some())
        };
        assert_eq!(says(1, Parting::Ready), (true, false));
        assert_eq!(says(1, Parting::Refused), (false, false));
        assert_eq!(says(2, Parting::Ready), (false, false), "the next song's is another's");
        assert_eq!(says(1, Parting::Open), (false, true));
        // News of another song works nothing out again: the plan marked here is given.
        planner.worked.lock().last_mut().unwrap().plans.0.reason = "kept".into();
        planner.analyses_changed();
        assert_eq!(plan().mixer.reason, "kept");
        // The song's own row does, told of or not.
        sung("a", 0..0);
        assert_ne!(plan().mixer.reason, "kept");
    }

    #[test]
    fn a_wash_keeps_the_fraction_missing_from_the_queue() {
        use nori_audio::types::{Edge, MixStyle};
        let db = Arc::new(Mutex::new(nori_db::open("", "t").unwrap()));
        let profile = Arc::new(nori_db::Profile::default());
        profile.set(&db);
        let prefs = TransitionPrefs { auto_mix: true, beat_match: true, filter_effects: true, bass_swap: true,
            auto_mix_max_s: MixStyle::Dj.longest_s(), max_tempo_change_pct: MixStyle::Dj.tempo_pct(), style: MixStyle::Dj, ..nori_player::sim::prefs_off() };
        let planner = Planner::new(profile, Box::new(move || Some(prefs)));
        let edge = || Some(Edge { db: -11.0, bands: vec![-14.0; 8], chroma: vec![0.0; 12], levels: vec![22; Edge::LEVELS], ..Default::default() });
        let mut row = nori_model::TrackAnalysis {
            song_id: "a".into(), analysis_version: ANALYSIS_VERSION, duration_ms: 200_339, lufs: -11.0,
            silence_end_ms: 200_339, stop_ms: 200_300, mixramp_end_ms: 200_200, bpm: 120.0, outro_bpm: 120.0,
            vocal_start_ms: 20_000, vocal_end_ms: 180_000, ..Default::default()
        };
        // The same song twice. Without the level curves, trust the queue.
        planner.transition_window(vec![song("a", 200_000), song("a", 200_000)], vec![1, 2], false);
        let mix = || planner.plan_for(&k("a"), 1).unwrap();
        super::super::store::put(&db.lock(), &row).unwrap();
        let before = mix().mixer;
        assert_eq!(before.out_start_ms + before.out_heard_until_ms() as i64, 200_000);
        (row.head, row.tail) = (edge(), edge());
        super::super::store::put(&db.lock(), &row).unwrap();
        let p = mix();
        assert_eq!(p.mixer.kind, TransitionKind::ReverbWash);
        assert_eq!(p.mixer.out_start_ms + p.mixer.out_heard_until_ms() as i64, 200_339);
        assert!(p.parted.is_none());
        for (seq, state) in [(1, Parting::Ready), (1, Parting::Refused), (2, Parting::Ready), (1, Parting::Open)] {
            planner.parting(seq, state);
            assert_eq!(mix().mixer, p.mixer);
        }
    }

    #[test]
    fn previous_move_follows_the_queue_entries() {
        let mut p = State::new();
        p.seqs = vec![1, 2, 3, 4];
        p.keep(Some((1, 2)), n("a", "b"), None);
        p.keep(Some((3, 4)), TransitionNote { kind: TransitionKind::EchoOut, ..n("a", "b") }, None);
        assert_eq!(p.previous(1), Some(TransitionKind::BeatMatched));
        assert_eq!(p.previous(3), Some(TransitionKind::EchoOut));
        p.seqs.swap(0, 2);
        assert_eq!(p.previous(1), None, "a different entry now leads into b");
    }

    #[test]
    fn only_the_same_current_plan_can_take_its_opening_once() {
        let (planner, _, _db) = crossfading();
        planner.transition_window(vec![song("a", 200_000), song("b", 200_000)], vec![1, 2], false);
        let plan = planner.plan_for(&k("a"), 1).unwrap();
        let mut delayed = plan.mixer.clone();
        delayed.in_delay_ms = 1_000;
        delayed.reason = "waiting for the last line".into();
        let prepare = || {
            let mut state = planner.state.lock();
            let generation = state.generation;
            state.made.last_mut().unwrap().sung = Some(Box::new((generation, delayed.clone())));
        };
        prepare();
        let mut other = plan.clone();
        other.mixer.in_start_ms += 1;
        assert!(planner.sung_opening((1, 3), &plan).is_none());
        assert!(planner.sung_opening((1, 2), &other).is_none());
        planner.analyses_changed();
        assert!(planner.sung_opening((1, 2), &plan).is_none());
        prepare();
        let busy = planner.state.lock();
        assert!(planner.sung_opening((1, 2), &plan).is_none());
        drop(busy);
        assert_eq!(planner.sung_opening((1, 2), &plan).unwrap(), delayed);
        assert_eq!(planner.made(1).flatten().unwrap().mixer, delayed);
        assert_eq!(planner.notes_for(1, false).0.unwrap().reason, delayed.reason);
        assert!(planner.sung_opening((1, 2), &plan).is_none());
    }

    /// A plan too late for the player: the one it keeps to is what everyone asking gets, note and all.
    #[test]
    fn the_plan_the_player_ends_by_is_the_one_told() {
        let (planner, _, _db) = crossfading();
        planner.transition_window(vec![song("a", 200_000), song("b", 200_000)], vec![1, 2], false);
        let late = planner.plan_for(&k("a"), 1).expect("a plan out of a");
        let mut kept = late.clone();
        kept.mixer.out_start_ms += 2_000;
        planner.ends_by(&k("a"), 1, Some(&kept));
        assert_eq!(planner.made(1), Some(Some(kept.clone())));
        assert_eq!(planner.notes_for(1, false).0.unwrap().start_ms, kept.mixer.out_start_ms);
        planner.ends_by(&k("a"), 1, None);
        assert_eq!((planner.made(1), planner.notes_for(1, false).0.unwrap().kind), (Some(None), TransitionKind::Gapless));
        assert_eq!(planner.plan_for(&k("a"), 1), Some(late), "asked again, it plans as it would");
    }

    #[test]
    fn notes() {
        let mut p = State::new();
        p.keep(Some((1, 2)), n("a", "b"), None);
        p.keep(Some((1, 2)), TransitionNote { kind: TransitionKind::EchoOut, ..n("a", "b") }, None);
        assert_eq!(p.made.iter().map(|m| m.note.kind).collect::<Vec<_>>(), [TransitionKind::EchoOut], "a replan replaces the note");
        for i in 0..8 {
            p.keep(Some((i + 2, i + 3)), n(&format!("x{i}"), "y"), None);
        }
        assert_eq!(p.made.len(), NOTES_KEPT);
        assert_eq!(p.made.last().unwrap().note.outgoing_id.id, "x7");

        // Kind names log as screaming snake.
        assert_eq!(screaming_snake("BeatMatched"), "BEAT_MATCHED");
        assert_eq!(screaming_snake("Gapless"), "GAPLESS");
    }

}
