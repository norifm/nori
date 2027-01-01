//! What became of each planned transition, for judging the planner by what was heard: what it was chosen from, every change
//! after that and why, and how much of it reached the output. `nori_player::engine::Host::mix_step` brings the
//! engine's side; whoever plans adds an [`Answer`]. Nothing is collected unless a host keeps a [`Trace`].
//!
//! Queue entries are told apart by sequence number and their streams by serial, so a song queued twice makes two records.
//! No song is named.

use std::cell::Cell;
use std::collections::VecDeque;
use std::fmt;

use crate::transitions::Plan;
use nori_audio::heard::StreamId;
use crate::types::{TransitionKind, TransitionPlan};

/// Why a plan is no longer the one it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// A plugin's plan was taken over nori's; `squeezed` where nori's was scaled to its length.
    Plugin { squeezed: bool },
    /// Come into after its start (a seek, a remake, a late plan): loops and the bend are for one played whole.
    Joined,
    /// The old song's file ended this far into the mix, before the mix stops hearing it: the mix was drawn in.
    FileShort { ended_ms: i64, heard_ms: i64 },
    /// The same, where only the end of the old song's fade had to come sooner.
    FadeShort { ended_ms: i64, heard_ms: i64 },
    /// No stretcher was made for the old song: both keep one speed.
    Unstretched,
    /// A singer is still present. Turn them down or use the prepared opening that gives them room.
    SingerDown,
    /// The new song comes in without its singer, who needs no holding back then.
    SingerOut,
}

/// Why a song's ending is not mixed, or no further.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unmixed {
    /// The leader's plan came after its mix had begun there.
    LeaderLate,
    /// The plan came when its mix no longer hears the song.
    PlanLate,
    /// The next song came with nothing held: the file ended before its mix starts, or playback landed past it.
    NothingHeld,
    /// Too little sound was left as the hold began.
    NoRunway,
    /// The next song did not come before the sound ran out.
    Starved,
    /// The output changes its format, or the next song can't be converted to it.
    Format,
    /// The queue ended.
    SourceEnded,
}

/// What stopped the reader from supplying a complete loop seam in this turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickupFallback {
    ReaderPending,
    ReaderEnded,
    TurnLimit,
    OutputFull,
}

/// What the loop renderer supplied to the mixer, before lookahead, output writes or a flush.
/// The last pass always uses the original and does not count as a protected wrap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickupRender {
    /// Neither a borrowed ending nor a short-read release reached the mixer.
    NotReached,
    /// Complete borrowed endings, plus any frames of the next one before interruption.
    Borrowed { wraps: u8, partial_frames: usize },
    /// The first held block was released unchanged. Capture includes any partial seam,
    /// in output frames from the beginning of the incoming slice.
    Original { why: PickupFallback, captured_frames: usize },
}

/// One step of the ending of a stream, as the engine takes it.
#[derive(Debug, Clone, Copy)]
pub enum Step<'a> {
    /// It is to end by `plan` (none: gapless).
    Planned { from: &'a StreamId, plan: Option<&'a Plan> },
    /// The plan just told came too late: it ends by `plan`, the one before.
    Kept(&'a Plan),
    /// What it ends by became `plan`.
    Changed { why: Change, plan: &'a TransitionPlan },
    /// The mixer runs `plan`, `late_ms` into it from the first sample.
    /// A trace opts into pickup accounting here. The result rides the existing terminal
    /// step so the renderer never calls into the host for individual wraps or blocks.
    Mixing { plan: &'a TransitionPlan, late_ms: i64, pickup: &'a Cell<Option<PickupRender>> },
    /// The stream mixed in.
    Into(&'a StreamId),
    Unmixed(Unmixed, Option<PickupRender>),
    /// The mix is audible, and was heard to its end.
    Heard,
    HeardOut(Option<PickupRender>),
    /// A seek or jump dropped it.
    Flushed(Option<PickupRender>),
}

/// Where a mix that was offered comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The window search's own.
    First,
    /// A repair of its faults, which takes its place.
    Repair,
    /// One of those with other parts of the songs up.
    Voicing,
    /// One that lets the old singer finish.
    LastLine,
    /// Laid out by the phrases of both songs.
    Phrases,
    /// Another arrangement the window search had finished.
    Second,
}

/// Why an offered mix could not be chosen: all that the first check to refuse it had against it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Veto {
    /// Sounds the same as one before it.
    Same,
    /// Bends the songs where the first one does not.
    Bends,
    /// Loses what the first one keeps: the old song's ending, the new one's opening, the last drop.
    Ending,
    Opening,
    Drop,
    /// The songs' measurements don't tell how it sounds.
    Unmeasured,
    /// Worse than the first one, or than the winner a second arrangement has to beat: a broken phrase, a line cut, two leads at once, a hole, a dip, a peak.
    Story,
    Cut,
    Overlap,
    Holes,
    Dip,
    Peak,
    /// A second arrangement as safe by those, but not better by enough, worse in what only another cue changes, or once
    /// finished no other arrangement.
    NoBetter,
}

/// A finished mix the planner chose from. Neither chosen nor vetoed, it was allowed and ranked lower, or lost to a second
/// arrangement, which has to win by its whole score and not by this rank.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub source: Source,
    pub kind: TransitionKind,
    pub out_start_ms: i64,
    pub in_start_ms: i64,
    pub duration_ms: i64,
    /// What it was ranked by, lowest first; none where that was not reached.
    pub rank: Option<(f64, f64)>,
    pub vetoes: Vec<Veto>,
    pub chosen: bool,
}

/// All that a plan was chosen from. The windows the search passed over before that are not here.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Offers {
    pub list: Vec<Offer>,
    /// The best of the allowed ones not chosen, whole.
    pub runner_up: Option<Box<TransitionPlan>>,
}

impl Offers {
    /// The best of those allowed but not chosen. They must have been ranked.
    pub(crate) fn second(&self) -> Option<usize> {
        let allowed = self.list.iter().enumerate().filter(|(_, o)| !o.chosen && o.vetoes.is_empty());
        allowed.filter_map(|(i, o)| Some((i, o.rank?))).min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal)).map(|x| x.0)
    }
}

/// The planner's word on the ending of one queue entry.
#[derive(Debug, Clone)]
pub struct Answer {
    pub seq: u64,
    /// None where it was not planned here (handed over by another device).
    pub offers: Option<Offers>,
    /// What was chosen, and what was made of it before the engine got it.
    pub chosen: TransitionPlan,
    pub changes: Vec<Changed>,
    /// A plugin's plan did not hold.
    pub plugin_refused: bool,
    /// What the engine was given (none: gapless).
    pub given: Option<Plan>,
}

/// A change and the plan after it.
#[derive(Debug, Clone, PartialEq)]
pub struct Changed {
    pub why: Change,
    /// The fields of the plan that differ.
    pub fields: Vec<&'static str>,
    pub plan: TransitionPlan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub seq: u64,
    pub serial: u64,
}

impl From<&StreamId> for Entry {
    fn from(id: &StreamId) -> Self {
        Entry { seq: id.seq, serial: id.serial }
    }
}

/// How far a mix came.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reached {
    /// Nothing of it was made.
    #[default]
    Nothing,
    /// Made, and maybe written to the output, but not audible yet.
    Made,
    Heard,
    HeardOut,
}

/// One ending of a stream: another begins where the song is sought back into after this one was over.
#[derive(Debug, Clone)]
pub struct Record {
    pub from: Entry,
    pub into: Option<Entry>,
    /// The plans the engine took, oldest first; the last is the one it kept.
    pub plans: Vec<Taken>,
    /// Those left out after the first one, there being more than [`Record::PLANS`].
    pub left_out: usize,
    /// Changes the engine made to the last one, in order.
    pub changes: Vec<Changed>,
    /// What the mixer ran, and how far into it it began, ms.
    pub played: Option<(TransitionPlan, i64)>,
    /// Reported when the mix ends or is discarded. None while in progress or when
    /// the running plan did not ask for protection (including a late join).
    pub pickup: Option<PickupRender>,
    pub reached: Reached,
    /// Why it was not mixed, or stopped there.
    pub unmixed: Option<Unmixed>,
    pub flushed: bool,
}

/// A plan as the engine took it.
#[derive(Debug, Clone)]
pub struct Taken {
    /// None: gapless.
    pub plan: Option<Plan>,
    /// How it was chosen, where that was told.
    pub answer: Option<Answer>,
    /// It is an earlier one, the one told before it having come too late.
    pub kept: bool,
}

impl Record {
    /// Plans kept of one ending: the first and the newest. A long pause can bring any number of them.
    pub const PLANS: usize = 16;

    fn take(&mut self, taken: Taken) {
        if self.plans.len() >= Self::PLANS {
            self.plans.remove(1);
            self.left_out += 1;
        }
        self.plans.push(taken);
        self.changes.clear();
    }

    /// What the mixer ran, less every change told: fields still different have no reason.
    pub fn unexplained(&self) -> Vec<&'static str> {
        let Some((played, _)) = &self.played else { return Vec::new() };
        self.current().map_or_else(Vec::new, |p| differing(p, played))
    }

    /// The plan after the last change told.
    fn current(&self) -> Option<&TransitionPlan> {
        self.changes.last().map(|c| &c.plan).or_else(|| Some(&self.plans.last()?.plan.as_ref()?.mixer))
    }

    /// Whether nothing more can happen to it.
    pub fn over(&self) -> bool {
        self.flushed || self.unmixed.is_some() || self.reached == Reached::HeardOut
    }
}

/// The endings of the last streams, oldest first.
#[derive(Debug, Default)]
pub struct Trace {
    records: VecDeque<Record>,
    /// Told before the engine takes them, and those it never takes.
    answers: VecDeque<Answer>,
}

impl Trace {
    /// Endings kept, and answers waiting for the engine.
    pub const KEPT: usize = 64;
    const WAITING: usize = 8;

    pub fn records(&self) -> impl DoubleEndedIterator<Item = &Record> {
        self.records.iter()
    }

    /// Before the plan is handed to the engine.
    pub fn answered(&mut self, answer: Answer) {
        if self.answers.len() >= Self::WAITING {
            self.answers.pop_front();
        }
        self.answers.push_back(answer);
    }

    /// Takes a step of the ending of stream `serial`; the record once that was its last.
    pub fn step(&mut self, serial: u64, step: Step) -> Option<&Record> {
        if let Step::Planned { from, plan } = step {
            self.planned(from, plan);
            return None;
        }
        let r = self.records.iter_mut().rev().find(|r| r.from.serial == serial)?;
        let was_over = r.over();
        match step {
            Step::Planned { .. } => {}
            Step::Kept(plan) => {
                let answer = r.plans.iter().rev().find(|t| t.plan.as_ref() == Some(plan)).and_then(|t| t.answer.clone());
                r.take(Taken { plan: Some(plan.clone()), answer, kept: true });
            }
            Step::Changed { why, plan } => {
                let fields = r.current().map_or_else(Vec::new, |p| differing(p, plan));
                if !fields.is_empty() {
                    r.changes.push(Changed { why, fields, plan: plan.clone() });
                }
            }
            Step::Mixing { plan, late_ms, pickup } => {
                (r.played, r.reached, r.pickup) = (Some((plan.clone(), late_ms)), Reached::Made, None);
                if plan.loop_pickup.is_some() {
                    pickup.set(Some(PickupRender::NotReached));
                }
            }
            Step::Into(id) => r.into = Some(id.into()),
            Step::Unmixed(why, pickup) => (r.unmixed, r.pickup) = (r.unmixed.or(Some(why)), r.pickup.or(pickup)),
            Step::Heard => r.reached = Reached::Heard,
            Step::HeardOut(pickup) => (r.reached, r.pickup) = (Reached::HeardOut, r.pickup.or(pickup)),
            Step::Flushed(pickup) => (r.flushed, r.pickup) = (true, r.pickup.or(pickup)),
        }
        (r.over() && !was_over).then_some(r)
    }

    fn planned(&mut self, from: &StreamId, plan: Option<&Plan>) {
        // A plan that stays the same, and a song ending gapless, are asked for again and again.
        let answer = self.answers.iter().rposition(|a| a.seq == from.seq && a.given.as_ref() == plan).and_then(|i| self.answers.remove(i));
        // A song sought back into keeps its stream: its ending is a new one.
        if let Some(r) = self.records.iter_mut().rev().find(|r| r.from.serial == from.serial).filter(|r| !r.over()) {
            // Taken afresh, even the same one is without the changes made to it before.
            r.changes.clear();
            match r.plans.last_mut().filter(|t| same(t.plan.as_ref(), plan)) {
                // What it was chosen from now, though it came out the same.
                Some(last) => last.answer = answer.or(last.answer.take()),
                None => r.take(Taken { plan: plan.cloned(), answer, kept: false }),
            }
            return;
        }
        if self.records.len() >= Self::KEPT {
            self.records.pop_front();
        }
        self.records.push_back(Record {
            from: from.into(),
            into: None,
            plans: vec![Taken { plan: plan.cloned(), answer, kept: false }],
            left_out: 0,
            changes: Vec::new(),
            played: None,
            pickup: None,
            reached: Reached::Nothing,
            unmixed: None,
            flushed: false,
        });
    }
}

/// Whether two plans sound the same (what [`Plan`]s are compared by) and leave the same alternate open.
fn same(a: Option<&Plan>, b: Option<&Plan>) -> bool {
    let [x, y] = [a, b].map(|p| p.and_then(|p| p.parted.as_deref()));
    a == b && match (x, y) {
        (Some(x), Some(y)) => x.sounds_same(y),
        _ => x.is_none() && y.is_none(),
    }
}

/// The fields two plans differ in, but for those of the log and the display.
pub fn differing(a: &TransitionPlan, b: &TransitionPlan) -> Vec<&'static str> {
    macro_rules! fields {
        ($($f:ident),*) => {{
            // A field added to the plan has to be named here.
            let TransitionPlan { reason: _, tempo_ramp_beats: _, takeover_ms: _, $($f),* } = a;
            [$((*$f != b.$f).then_some(stringify!($f))),*].into_iter().flatten().collect()
        }};
    }
    fields!(
        kind, out_start_ms, in_start_ms, duration_ms, tempo_ratio, tempo_ramp_ms, keep_pitch, fade_curve, out_fade_start_ms, out_fade_end_ms,
        in_fade_start_ms, in_fade_end_ms, opening, out_tail, out_gain_db, in_gain_db, fader_ride, room_tail_ms, bass_swap, highs_in, held_back,
        low_pass, high_pass, echo, out_loop, vocal_duck, in_loop, loop_pickup, bend, in_low_pass, in_high_pass, mid_dip, out_eq, in_eq, noise, reverb,
        in_delay_ms, out_glide, brake, roll, in_key, in_rates, out_rates, out_unsung_from_ms
    )
}

fn shape(f: &mut fmt::Formatter, p: &TransitionPlan) -> fmt::Result {
    write!(f, "{:?} {} ms at {} cue {}", p.kind, p.duration_ms, p.out_start_ms, p.in_start_ms)?;
    if let Some(l) = p.in_loop.filter(|_| p.loop_pickup.is_some()) {
        write!(f, ", protect pickup for {} wraps", l.repeats)?;
    }
    Ok(())
}

fn changes(f: &mut fmt::Formatter, all: &[Changed]) -> fmt::Result {
    for c in all {
        write!(f, "; {:?} [{}]", c.why, c.fields.join(" "))?;
    }
    Ok(())
}

impl fmt::Display for Offers {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let vetoed: Vec<&Offer> = self.list.iter().filter(|o| !o.vetoes.is_empty()).collect();
        write!(f, "offered {}, vetoed {}", self.list.len(), vetoed.len())?;
        for (i, o) in vetoed.iter().enumerate() {
            write!(f, "{}{:?} {:?} {:?}", if i == 0 { " (" } else { ", " }, o.source, o.kind, o.vetoes)?;
        }
        if !vetoed.is_empty() {
            f.write_str(")")?;
        }
        if let Some(p) = &self.runner_up {
            f.write_str(", runner-up ")?;
            shape(f, p)?;
        }
        Ok(())
    }
}

/// One line: `7/3 -> 8/4` are queue sequence and stream serial.
impl fmt::Display for Record {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "mix {}/{} -> ", self.from.seq, self.from.serial)?;
        match self.into {
            Some(e) => write!(f, "{}/{}", e.seq, e.serial)?,
            None => f.write_str("?")?,
        }
        for (i, t) in self.plans.iter().enumerate() {
            if i == 1 && self.left_out > 0 {
                write!(f, "; {} plans left out", self.left_out)?;
            }
            f.write_str(if t.kept { "; kept " } else { "; planned " })?;
            match &t.plan {
                Some(p) => shape(f, &p.mixer)?,
                None => f.write_str("gapless")?,
            }
            // Not taken yet: it becomes a plan of its own once that ending is at hand.
            if let Some(alternate) = t.plan.as_ref().and_then(|p| p.parted.as_deref()) {
                f.write_str(", or without its singer ")?;
                shape(f, alternate)?;
            }
            let Some(a) = t.answer.as_ref().filter(|_| !t.kept) else { continue };
            if let Some(o) = &a.offers {
                write!(f, " ({o})")?;
            }
            if a.plugin_refused {
                f.write_str("; a plugin's plan refused")?;
            }
            changes(f, &a.changes)?;
        }
        changes(f, &self.changes)?;
        if let Some((p, late)) = &self.played {
            f.write_str("; played ")?;
            shape(f, p)?;
            if *late > 0 {
                write!(f, " from {late} ms in")?;
            }
            let odd = self.unexplained();
            if !odd.is_empty() {
                write!(f, "; UNEXPLAINED [{}]", odd.join(" "))?;
            }
        }
        match self.pickup {
            Some(PickupRender::NotReached) => f.write_str("; pickup not reached")?,
            Some(PickupRender::Borrowed { wraps, partial_frames }) => {
                write!(f, "; pickup rendered with donor for {wraps} full wraps")?;
                if partial_frames > 0 {
                    write!(f, " and {partial_frames} frames of the next pickup")?;
                }
            }
            Some(PickupRender::Original { why, captured_frames }) => {
                write!(f, "; original pickup released ({why:?} after {captured_frames} frames)")?;
            }
            None => {}
        }
        write!(f, "; reached {:?}", self.reached)?;
        if let Some(why) = self.unmixed {
            write!(f, ", not mixed on: {why:?}")?;
        }
        if self.flushed {
            f.write_str(", flushed")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automix::plan;
    use nori_audio::key::ItemKey;
    use crate::types::{AutoMixSettings, InLoop};

    fn from() -> StreamId {
        StreamId { song: ItemKey::own("private-id"), seq: 7, serial: 3 }
    }

    fn planned(duration_ms: i64) -> Plan {
        let s = AutoMixSettings { max_transition_s: 4.0, beat_match: false, bass_swap: false, filter_effects: false, ..Default::default() };
        let mixer = TransitionPlan { duration_ms, in_loop: Some(InLoop { ms: 500, repeats: 1 }), ..plan::plan(None, None, 20_000, 20_000, &s) };
        Plan { incoming_id: ItemKey::own("private-next"), mixer, awaits_analysis: false, parted: None }
    }

    /// However often an ending is planned, and however many endings and unasked answers there are, only so many are kept.
    #[test]
    fn a_trace_stays_small() {
        let mut t = Trace::default();
        for ms in 1..=200 {
            let plan = planned(ms);
            t.answered(Answer { seq: 7, offers: None, chosen: plan.mixer.clone(), changes: Vec::new(), plugin_refused: false, given: Some(plan.clone()) });
            t.step(3, Step::Planned { from: &from(), plan: Some(&plan) });
            t.step(3, Step::Kept(&planned(1)));
        }
        let r = t.records().next().unwrap();
        let length = |t: &Taken| t.plan.as_ref().unwrap().mixer.duration_ms;
        assert_eq!((r.plans.len(), r.left_out, length(&r.plans[0])), (Record::PLANS, 400 - Record::PLANS, 1));
        assert_eq!((length(&r.plans[Record::PLANS - 2]), r.plans.last().unwrap().kept), (200, true));
        assert!(r.to_string().contains("plans left out"), "{r}");
        for i in 0..200 {
            t.step(100 + i, Step::Planned { from: &StreamId { serial: 100 + i, ..from() }, plan: None });
            t.answered(Answer { seq: i, offers: None, chosen: planned(1).mixer, changes: Vec::new(), plugin_refused: false, given: None });
        }
        assert_eq!((t.records.len(), t.answers.len()), (Trace::KEPT, Trace::WAITING));
    }

    /// Joined late, then left before anything was held: planned the same again, it is played whole and nothing changed it.
    #[test]
    fn a_plan_taken_afresh_has_no_changes() {
        let mut t = Trace::default();
        let plan = planned(4_000);
        let joined = TransitionPlan { in_loop: None, ..plan.mixer.clone() };
        t.step(3, Step::Planned { from: &from(), plan: Some(&plan) });
        t.step(3, Step::Changed { why: Change::Joined, plan: &joined });
        assert_eq!(t.records().next().unwrap().changes.len(), 1);
        t.step(3, Step::Planned { from: &from(), plan: Some(&plan) });
        t.step(3, Step::Mixing { plan: &plan.mixer, late_ms: 0, pickup: &Cell::default() });
        let r = t.records().next().unwrap();
        assert_eq!((r.plans.len(), r.changes.len(), r.unexplained()), (1, 0, vec![]), "{r}");
        // The alternate given up, the plan sounds the same and is another one still.
        let open = Plan { parted: Some(Box::new(joined.clone())), ..plan.clone() };
        for p in [&open, &open, &plan, &plan] {
            t.step(4, Step::Planned { from: &StreamId { serial: 4, ..from() }, plan: Some(p) });
        }
        let alternates: Vec<_> = t.records().last().unwrap().plans.iter().map(|t| t.plan.as_ref().unwrap().parted.is_some()).collect();
        assert_eq!(alternates, [true, false]);
        // A change nobody told of is not hidden.
        t.step(3, Step::Mixing { plan: &joined, late_ms: 0, pickup: &Cell::default() });
        let r = t.records().next().unwrap();
        assert_eq!(r.unexplained(), ["in_loop"]);
        assert!(r.to_string().contains("UNEXPLAINED [in_loop]") && !r.to_string().contains("private"), "{r}");
    }
}
