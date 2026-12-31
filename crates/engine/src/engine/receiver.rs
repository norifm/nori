//! A server owns the queue and timeline. It supplies timestamped PCM instead of opening
//! songs through the local decoder, planner, offload path or prefetcher.

use super::*;
use bytes::{Buf, Bytes};
use nori_player::burst::BUFFER_US;
use nori_player::focus::{Hold, Step as FocusStep};
use nori_player::pcm::Format;
use nori_player::sink::Track;
use std::sync::Weak;

const FORMAT: Format = Format { rate: 48_000, channels: 2, encoding: Encoding::Pcm16 };
const MAX_PENDING: usize = 1 << 20;
const MAX_PACKETS: usize = 256;
const MAX_PACKET: usize = 48_000 * 4;
const REFILL_US: i64 = 100_000;

struct Packet {
    at_us: i64,
    data: Bytes,
}

// The socket owns each packet until it moves here. The worker takes one at a
// time and never holds the queue lock across an output call. A clear advances
// the epoch before any new packets arrive, even during a slow device open.
struct Pending {
    packets: VecDeque<Packet>,
    bytes: usize,
    epoch: u64,
    ended: bool,
    // These follow the socket immediately, even when the worker is opening
    // the device. Focus and cast suspension belong to the worker instead.
    playing: bool,
    local: bool,
    suspended: bool,
    waiting: bool,
    batch: bool,
}

impl Pending {
    fn new() -> Self {
        Self {
            packets: VecDeque::with_capacity(MAX_PACKETS),
            bytes: 0,
            epoch: 0,
            ended: false,
            playing: false,
            local: true,
            suspended: false,
            waiting: false,
            batch: false,
        }
    }

    fn suspend(&mut self, suspended: bool) {
        if suspended {
            self.discard();
        }
        self.suspended = suspended;
    }

    fn end(&mut self) {
        self.discard();
        self.ended = true;
    }

    fn discard(&mut self) {
        self.packets.clear();
        self.bytes = 0;
        self.waiting = false;
        self.batch = false;
    }

    // A deep output ring can outlast the entire staging queue. Leave room
    // for the next burst while the worker is waking up.
    fn ready_batch(&self) -> bool {
        self.packets.len() >= MAX_PACKETS / 2 || self.bytes >= MAX_PENDING / 2
    }

    fn advance(&mut self) {
        self.discard();
        self.epoch = self.epoch.wrapping_add(1);
    }

    fn next(&mut self, epoch: u64) -> Option<Packet> {
        if self.epoch != epoch {
            return None;
        }
        let packet = self.packets.pop_front()?;
        self.bytes -= packet.data.len();
        Some(packet)
    }
}

/// A request for the server controlling this player. Positions are milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Seek(i64),
    PlayAt(usize, i64),
    Stop,
}

/// Send in stream order. Dropping this handle detaches the receiver. A new attachment
/// invalidates all prior handles, including their queued commands and late drops.
pub struct Input {
    tx: Sender<Command>,
    wake: Arc<dyn Fn() + Send + Sync>,
    session: Weak<Mutex<Pending>>,
}

struct Snapshot {
    state: State,
    entry: Option<(usize, ItemKey, u64)>,
    ms: i64,
    changed: bool,
}

enum Update {
    Attach(Box<Listening>),
    Detach,
    Clear,
    End,
    Local(bool),
    State(Box<Snapshot>),
    Error(String),
}

pub(super) struct Message {
    session: Weak<Mutex<Pending>>,
    epoch: u64,
    update: Update,
}

pub(super) struct Listening {
    // A weak handle to this queue also identifies the session for controls.
    pending: Arc<Mutex<Pending>>,
    epoch: u64,
    control: Box<dyn FnMut(Control) + Send>,
    audio: Playout,
    local: bool,
    accepting: bool,
    snapshot: Snapshot,
    return_to: Option<Parked>,
}

impl Listening {
    fn wait_for_clear(&mut self, track: &mut RingTrack) {
        self.accepting = false;
        // The socket may already have queued the acknowledgment and new PCM
        // while the engine was handling the command. Only stop the old epoch.
        let mut pending = self.pending.lock();
        if pending.epoch == self.epoch {
            pending.end();
        }
        drop(pending);
        self.audio.clear(track);
    }
}

impl Engine {
    /// Switch to server-controlled playback. The callback runs on the engine thread
    /// and must only hand the request on, without blocking.
    pub fn attach_receiver(&self, control: impl FnMut(Control) + Send + 'static) -> Input {
        let pending = Arc::new(Mutex::new(Pending::new()));
        let input = Input { tx: self.tx.clone(), wake: self.wake.clone(), session: Arc::downgrade(&pending) };
        let listening = Listening {
            pending,
            epoch: 0,
            control: Box::new(control),
            audio: Playout::default(),
            local: true,
            accepting: true,
            snapshot: Snapshot { state: State::Idle, entry: None, ms: 0, changed: false },
            return_to: None,
        };
        input.send(Update::Attach(Box::new(listening)));
        input
    }
}

impl Input {
    fn send(&self, update: Update) {
        let Some(session) = self.session.upgrade() else { return };
        // Apply stream boundaries in socket order. By the time the worker
        // handles a pause it may already have the first packets after resume.
        let mut pending = session.lock();
        match &update {
            Update::Clear => {
                pending.advance();
                pending.ended = false;
            }
            Update::End | Update::Detach => pending.end(),
            Update::Local(local) => {
                if pending.local == *local {
                    return;
                }
                pending.local = *local;
                if !local {
                    pending.advance();
                }
            }
            Update::State(snapshot) => {
                let playing = snapshot.state == State::Playing;
                if pending.playing && !playing {
                    pending.advance();
                }
                pending.playing = playing;
            }
            _ => {}
        }
        let message = Message { session: self.session.clone(), epoch: pending.epoch, update };
        drop(pending);
        if self.tx.send(Command::Receiver(message)).is_ok() {
            (self.wake)();
        }
    }

    /// Enqueue up to one second of stereo 48 kHz signed 16-bit little-endian PCM,
    /// starting at byte `offset` in the received packet. `at_us` is the presentation
    /// time of its first frame on [`crate::music_us`]. Late or overlapping frames may
    /// be trimmed at playout. False means invalid input, backpressure or detachment.
    pub fn pcm(&self, at_us: i64, mut packet: Bytes, offset: usize) -> bool {
        let Some(len) = packet.len().checked_sub(offset) else { return false };
        if len == 0 || !len.is_multiple_of(FORMAT.frame_bytes()) || len > MAX_PACKET || offset > 1024 {
            return false;
        }
        let Some(session) = self.session.upgrade() else { return false };
        let mut pending = session.lock();
        if pending.ended || !pending.local || pending.suspended || pending.bytes + len > MAX_PENDING || pending.packets.len() == MAX_PACKETS {
            return false;
        }
        packet.advance(offset);
        pending.packets.push_back(Packet { at_us, data: packet });
        pending.bytes += len;
        let wake = std::mem::take(&mut pending.waiting) || pending.ready_batch() && std::mem::take(&mut pending.batch);
        drop(pending);
        if wake {
            (self.wake)();
        }
        true
    }

    /// Discard the old timeline and accept new PCM (stream start or a seek acknowledged).
    pub fn clear(&self) {
        self.send(Update::Clear);
    }

    /// Release the device and ignore PCM until [`Self::clear`].
    pub fn end(&self) {
        self.send(Update::End);
    }

    /// Whether this device should play the stream, including as a group member.
    pub fn local(&self, local: bool) {
        self.send(Update::Local(local));
    }

    /// Publish the server's state and queue entry (index, id, sequence). Set
    /// `changed` to refresh the current entry even if its identity did not change.
    pub fn state(&self, state: State, entry: Option<(usize, ItemKey, u64)>, ms: i64, changed: bool) {
        self.send(Update::State(Box::new(Snapshot { state, entry, ms: ms.clamp(0, i64::MAX / 2), changed })));
    }

    pub fn error(&self, message: String) {
        self.send(Update::Error(message));
    }

    /// Enqueue detachment before sending another profile's controls, even if a
    /// socket task still owns this handle. A later drop cannot detach its replacement.
    pub fn detach(&self) {
        self.send(Update::Detach);
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.detach();
    }
}

#[derive(Default)]
struct Playout {
    origin_us: Option<i64>,
    frames: i64,
    started_at: Option<u64>,
    first_pull: bool,
}

impl Playout {
    fn clear(&mut self, track: &mut RingTrack) {
        track.pause();
        track.flush();
        track.tell_flush();
        *self = Self::default();
    }

    fn check_drain(&mut self, track: &mut RingTrack) {
        if self.started_at.is_some() && track.is_empty() {
            self.clear(track);
        }
    }

    fn latency(track: &RingTrack) -> i64 {
        (track.start_latency_us() as i64).max(track.latency_us()).max(0)
    }

    fn write(&mut self, track: &mut RingTrack, clock: &impl Clock, at_us: i64, pcm: &[u8]) -> Result<(), String> {
        if at_us.abs_diff(clock.music_us()) > BUFFER_US as u64 {
            return Ok(());
        }
        if !track.opened() {
            track.pause();
            track.source_bits(16);
            // The server decides how far ahead its packets come.
            track.open_ahead(FORMAT, BUFFER_US);
            if let Some(message) = track.take_failure() {
                return Err(message);
            }
        }
        // A packet can wake the worker before it observes the last pull.
        self.check_drain(track);
        let origin = self.origin_us.unwrap_or_else(|| at_us.max(clock.music_us() + Self::latency(track)));
        // Round against a common epoch. Rounding each packet's duration drifts.
        let offset = ((at_us - origin) * FORMAT.rate as i64 + 500_000).div_euclid(1_000_000);
        let frame = FORMAT.frame_bytes();
        let count = (pcm.len() / frame) as i64;
        let mut delta = offset - self.frames;
        // A new clock estimate can shift the next packet by a fraction of a
        // millisecond. Keep contiguous samples together instead of clicking.
        if self.frames > 0 && delta.abs() <= FORMAT.rate as i64 / 1000 && delta > -count {
            delta = 0;
        }
        let added = delta + count;
        if added <= 0 || added > (BUFFER_US - track.filled_us()) * FORMAT.rate as i64 / 1_000_000 {
            return Ok(());
        }
        // Keep holes in the timeline and trim overlaps, including a late first packet.
        const SILENCE: [u8; 8192] = [0; 8192];
        let mut gap = delta.max(0) as usize * frame;
        while gap > 0 {
            let bytes = gap.min(SILENCE.len());
            track.write(&SILENCE[..bytes], FORMAT.encoding, (bytes / frame) as f64);
            gap -= bytes;
        }
        let skip = (-delta).max(0) as usize;
        track.write(&pcm[skip * frame..], FORMAT.encoding, (count as usize - skip) as f64);
        self.origin_us = Some(origin);
        self.frames += added;
        Ok(())
    }

    fn until_start(&self, track: &RingTrack, now_us: i64) -> Option<i64> {
        self.origin_us.filter(|_| self.started_at.is_none()).map(|at| at - now_us - Self::latency(track).max(track.start_lead_us()))
    }

    fn start(&mut self, track: &mut RingTrack, now_us: i64) {
        let until = self.origin_us.expect("primed") - now_us;
        let late = Self::latency(track) - until;
        if late > 0 && !track.trim_start(late) {
            self.clear(track);
            return;
        }
        self.started_at = Some(track.played());
        self.first_pull = true;
        track.prepare_guest_start(until.max(0));
        track.play();
    }

    fn progress(&mut self, track: &mut RingTrack) -> (bool, Option<i64>) {
        let Some(start) = self.started_at else { return (false, None) };
        // Arm for the first pull just once, then for a refill or the final
        // drain. A device with latency may make many pulls before it is heard.
        let heard = track.played() > start;
        let filled = track.filled_us();
        // Once empty, every silent pull would satisfy even a zero low mark.
        // Leave the device's remaining latency to the timer below.
        if filled > 0 {
            let low = if std::mem::take(&mut self.first_pull) && !heard {
                filled
            } else if filled > REFILL_US {
                REFILL_US
            } else {
                0
            };
            track.wake_at(low);
        }
        self.check_drain(track);
        if self.started_at.is_none() {
            return (false, None);
        }
        // The device can still hold the tail after the ring's last wake.
        let wake = (!heard || track.filled_us() == 0).then(|| (track.latency_us() / 1000).max(START_HEARD_MS));
        (heard, wake)
    }
}

impl<L: Library, A: App, Q: Queue, E: FnMut(Event), C: Clock> Worker<L, A, Q, E, C> {
    pub(super) fn receiver_command(&mut self, command: Command, now: i64) {
        let listening = self.receiver.as_mut().expect("attached");
        let playing = listening.snapshot.state == State::Playing;
        let control = match command {
            Command::Focus(change) => {
                let wants = listening.local && playing && listening.accepting;
                let step = self.focus.state.changed(change, wants, |f, act| self.p.app.audio_focus(f, act));
                match step {
                    FocusStep::Pause => {
                        (listening.control)(Control::Pause);
                        self.stop_receiving();
                    }
                    FocusStep::Resume => {
                        listening.pending.lock().suspend(false);
                        (listening.control)(Control::Play);
                    }
                    FocusStep::Stay => {}
                }
                return self.say_hold();
            }
            Command::AskFocus(request) => return self.ask_focus_of(request),
            Command::OnWake(woken) => return self.woken = woken,
            Command::SelectOutput(device) => {
                if matches!(self.card, Card::Own) && self.p.sink.track.select_output(device.as_deref()) {
                    listening.audio.clear(&mut self.p.sink.track);
                    self.p.sink.track.release();
                    self.apply(self.settings.clone());
                }
                self.selected_output = Some(device);
                return;
            }
            Command::Card(..) => {
                listening.audio.clear(&mut self.p.sink.track);
                return self.obey(command, now);
            }
            Command::Device(..) | Command::Settings(_) | Command::DeviceSettings(_) | Command::Output(_) |
            Command::Volume(_) | Command::Shallow(_) | Command::Positions(_) => return self.obey(command, now),
            Command::Elsewhere(..) => {
                // A cast target handles its own transport until Back. Keep the receiver's
                // latest state separately, without reading any songs from its queue.
                listening.pending.lock().suspend(true);
                listening.audio.clear(&mut self.p.sink.track);
                self.p.sink.track.release();
                self.focus_paused();
                let s = self.status.lock();
                self.parked = s.index.zip(s.id.clone()).map(|(i, id)| Parked::chosen(i, s.position_now(), id));
                drop(s);
                self.p.queue_changed();
                self.seqs = self.p.queue.read(|q| q.seqs().clone());
                self.away = Some(Away { playing, since: now });
                self.obey_away(command, now);
                return;
            }
            Command::Play => Control::Play,
            Command::Pause(_) | Command::Release => Control::Pause,
            Command::Toggle => Control::Toggle,
            Command::Next | Command::Previous => {
                self.jumps += 1;
                if matches!(command, Command::Next) { Control::Next } else { Control::Previous }
            }
            Command::Seek(ms) => {
                self.told.seek_landed = true;
                Control::Seek(ms.max(0))
            }
            Command::PlayAt(index, ms) | Command::GoTo(index, ms, _) => {
                self.jumps += 1;
                Control::PlayAt(index, ms.max(0))
            }
            Command::ParkAt(..) => {
                self.jumps += 1;
                Control::Pause
            }
            _ => return,
        };
        (listening.control)(control);
        let pause = control == Control::Pause || control == Control::Toggle && playing;
        if pause {
            self.stop_receiving();
            self.focus_paused();
        } else if matches!(control, Control::Seek(_) | Control::Next | Control::Previous | Control::PlayAt(..)) {
            // Keep the output open for the seek, but never play buffered pre-seek
            // music while waiting for the server to clear.
            listening.wait_for_clear(&mut self.p.sink.track);
        }
    }

    pub(super) fn stop_receiving(&mut self) {
        self.receiver.as_mut().expect("attached").wait_for_clear(&mut self.p.sink.track);
        self.p.sink.track.release();
    }

    fn receiver_idle(&mut self) {
        let output = self.told.output_playing;
        self.told = Told { positions: self.told.positions, asleep: self.told.asleep, ..Told::default() };
        let idle = Status { awake: !self.told.asleep, releases: self.releases, offload_wanted: self.blocked.is_none(), ..Status::default() };
        let old = std::mem::replace(&mut *self.status.lock(), idle);
        if output {
            (self.events)(Event::OutputPlaying { playing: false, jumps: self.jumps, credit_ms: 0 });
        }
        if old.buffering {
            (self.events)(Event::Buffering(false));
        }
        if old.state != State::Idle {
            (self.events)(Event::State(State::Idle));
        }
    }

    pub(super) fn received(&mut self, Message { session, epoch, update }: Message) {
        if let Update::Attach(mut receiver) = update {
            if self.away.is_none() {
                self.p.pause();
                self.p.unprime();
                let parked = self.parked.take();
                let released = self.let_go_of_everything();
                // Reopen local music only on a later Play. Replacing a receiver
                // keeps the original place, never an index from the remote queue.
                receiver.return_to = match &mut self.receiver {
                    Some(previous) => previous.return_to.take(),
                    None => parked.or_else(|| released.map(Parked::let_go)),
                };
                self.p.tracks.keep_queued(None, None);
                self.playback = Playback::Idle;
                self.idle_at = None;
                self.sleep_after = None;
                if self.following.is_some() {
                    self.follow(None);
                    self.say_followed();
                }
                self.focus_paused();
                self.receiver_idle();
            }
            receiver.pending.lock().suspend(self.away.is_some());
            self.receiver = Some(receiver);
            return;
        }
        let Some(l) = self.receiver.as_mut().filter(|l| std::ptr::eq(session.as_ptr(), Arc::as_ptr(&l.pending))) else { return };
        l.epoch = epoch;
        match update {
            Update::Attach(_) => unreachable!(),
            Update::Detach => {
                // A cast parks a server entry to show its position. It is
                // never a local decoder source when the target disconnects.
                self.parked = l.return_to.take();
                if let Some(away) = &mut self.away {
                    away.playing = false;
                } else {
                    self.stop_receiving();
                    self.focus_paused();
                }
                self.receiver_idle();
                self.receiver = None;
            }
            Update::Clear => {
                l.accepting = true;
                l.audio.clear(&mut self.p.sink.track);
            }
            Update::End => {
                self.stop_receiving();
                if self.focus.state.hold != Hold::Held {
                    self.focus_paused();
                }
            }
            Update::Local(local) => {
                l.local = local;
                if !local {
                    l.audio.clear(&mut self.p.sink.track);
                    self.p.sink.track.release();
                    self.focus_paused();
                }
                if self.away.is_none() {
                    let state = self.status.lock().state;
                    (self.events)(Event::State(state));
                }
            }
            Update::State(snapshot) => {
                let changed = snapshot.changed || l.snapshot.entry != snapshot.entry;
                let state_changed = snapshot.changed || snapshot.state != l.snapshot.state;
                l.snapshot = *snapshot;
                if self.away.is_none() {
                    if state_changed && l.snapshot.state != State::Playing {
                        l.audio.clear(&mut self.p.sink.track);
                        self.p.sink.track.release();
                        if self.focus.state.hold != Hold::Held {
                            self.focus_paused();
                        }
                    }
                    self.publish_receiver(changed, state_changed);
                }
            }
            Update::Error(message) => (self.events)(Event::Error { id: None, kind: PlaybackError::Source, message }),
        }
    }

    pub(super) fn resume_receiver(&mut self) {
        self.away = None;
        self.receiver.as_ref().expect("attached").pending.lock().suspend(false);
        self.parked = None;
        self.focus_paused();
        self.publish_receiver(true, true);
    }

    fn publish_receiver(&mut self, changed: bool, state_changed: bool) {
        let l = self.receiver.as_ref().expect("attached");
        let Snapshot { state, entry, ms, .. } = &l.snapshot;
        let mut s = self.status.lock();
        let state_changed = state_changed || s.state != *state;
        s.index = entry.as_ref().map(|(i, _, _)| *i);
        s.seq = entry.as_ref().map(|(_, _, seq)| *seq);
        if changed {
            s.id = entry.as_ref().map(|(_, id, _)| id.clone());
        }
        s.state = *state;
        s.position_ms = *ms;
        s.pace = 1.0;
        s.at = Moment::now();
        s.buffering = *state == State::Playing && l.local && !self.told.audible;
        drop(s);
        if let Some((index, id, seq)) = entry {
            if changed {
                (self.events)(Event::Song { index: *index, id: id.clone(), seq: Some(*seq), jumps: self.jumps });
            }
            if changed || state_changed || l.accepting && self.told.landing(self.jumps) {
                self.told.seek_landed = false;
                self.told.landed_jumps = self.jumps;
                (self.events)(Event::Position { index: *index, ms: *ms, jumps: self.jumps, seek: false });
            }
        }
        if state_changed {
            (self.events)(Event::State(*state));
        }
    }

    fn receiver_output_failed(&mut self, message: String) {
        self.stop_receiving();
        self.focus_paused();
        (self.receiver.as_mut().expect("attached").control)(Control::Stop);
        (self.events)(Event::Error { id: None, kind: PlaybackError::Output, message });
    }

    pub(super) fn listen(&mut self) -> Option<i64> {
        if self.away.is_some() {
            self.say_awake(false);
            return None;
        }
        let mut wake = None;
        let l = self.receiver.as_ref()?;
        let active = l.local && l.accepting && l.snapshot.state == State::Playing && self.focus.state.hold != Hold::Held;
        if active {
            let l = self.receiver.as_mut()?;
            // Bound each turn so a busy producer cannot starve the controls.
            for _ in 0..MAX_PACKETS {
                let Some(packet) = l.pending.lock().next(l.epoch) else { break };
                if let Err(message) = l.audio.write(&mut self.p.sink.track, &self.clock, packet.at_us, &packet.data) {
                    self.receiver_output_failed(message);
                    break;
                }
            }
        }
        let track = &mut self.p.sink.track;
        track.tell_flush();
        track.turned();
        if let Some(message) = track.take_warning() {
            self.p.app.log(&message);
        }
        if let Some(message) = track.take_failure() {
            self.receiver_output_failed(message);
        }
        let l = self.receiver.as_ref()?;
        if l.snapshot.state == State::Playing {
            if let Some(until) = l.audio.until_start(&self.p.sink.track, self.clock.music_us()) {
                if until > 0 {
                    wake = Some((until + 999) / 1000);
                } else if self.focus_play() {
                    self.receiver.as_mut()?.audio.start(&mut self.p.sink.track, self.clock.music_us());
                } else {
                    self.stop_receiving();
                    (self.receiver.as_mut()?.control)(Control::Pause);
                }
            }
        }
        let track = &mut self.p.sink.track;
        let l = self.receiver.as_mut()?;
        let (heard, progress) = l.audio.progress(track);
        // A deep ring wakes us at its low mark. Otherwise the first packet
        // wakes us. Check for arrivals under the same lock that arms the wake.
        let mut pending = l.pending.lock();
        // An explicit pause can cancel a transient hold without a focus gain.
        pending.suspend(self.focus.state.hold == Hold::Held);
        let accepting = active && l.accepting && pending.epoch == l.epoch;
        pending.waiting = accepting && track.filled_us() <= REFILL_US;
        pending.batch = accepting && !pending.waiting;
        if pending.waiting && !pending.packets.is_empty() || pending.batch && pending.ready_batch() {
            wake = Some(0);
        }
        drop(pending);
        self.told.audible = heard;
        let mut s = self.status.lock();
        let playing = s.state == State::Playing;
        s.path = if track.opened() { Path::Cpu { chain: false, heard } } else { Path::Idle };
        s.underruns = track.underruns();
        let buffering = playing && l.local && !heard;
        if s.buffering != buffering {
            s.position_ms = s.position_now();
            s.at = Moment::now();
            s.buffering = buffering;
        }
        s.output_playing = heard;
        let position = s.index.filter(|_| playing && !buffering && self.told.positions.is_some()).map(|i| (i, s.position_now()));
        drop(s);
        if std::mem::replace(&mut self.told.stalled, buffering) != buffering {
            (self.events)(Event::Buffering(buffering));
        }
        if std::mem::replace(&mut self.told.output_playing, heard) != heard || heard && self.told.output_playing_jumps != self.jumps {
            self.told.output_playing_jumps = self.jumps;
            (self.events)(Event::OutputPlaying { playing: heard, jumps: self.jumps, credit_ms: 0 });
        }
        // An unacknowledged seek or a drained stream may never send another
        // packet. Keep the device warm for a short restart, then release it.
        let idle = track.opened() && l.audio.origin_us.is_none();
        let now = self.now();
        let release = if idle {
            let at = *self.idle_at.get_or_insert(now + self.idle_release_ms);
            if now >= at {
                self.p.sink.track.release();
                self.releases += 1;
                let mut status = self.status.lock();
                status.path = Path::Idle;
                status.releases = self.releases;
                drop(status);
                self.focus_paused();
                self.idle_at = None;
                None
            } else {
                Some(at - now)
            }
        } else {
            self.idle_at = None;
            None
        };
        self.say_awake(self.receiver.as_ref()?.audio.origin_us.is_some());
        let timer = self.told.positions.zip(position).map(|(every, (index, ms))| {
            if now >= self.told.next_position {
                self.told.next_position = now + every;
                (self.events)(Event::Position { index, ms, jumps: self.jumps, seek: false });
            }
            self.told.next_position - now
        });
        [wake, progress, timer, release].into_iter().flatten().min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_pcm_owns_the_original_bytes_and_is_bounded_even_for_tiny_frames() {
        let (tx, _rx) = channel();
        let pending = Arc::new(Mutex::new(Pending::new()));
        let wakes = Arc::new(AtomicUsize::new(0));
        let count = wakes.clone();
        let wake = Arc::new(move || { count.fetch_add(1, Ordering::Relaxed); });
        let input = Input { tx, session: Arc::downgrade(&pending), wake };
        let packet = Bytes::from(vec![0; 9 + 4]);
        let payload = packet[9..].as_ptr();
        assert!(!input.pcm(0, packet.clone(), 8));
        assert!(!input.pcm(0, packet.clone(), usize::MAX));
        assert!(!input.pcm(0, Bytes::new(), 0));
        assert!(!input.pcm(0, Bytes::from(vec![0; MAX_PACKET + 4]), 0));
        pending.lock().waiting = true;
        let allocations = crate::no_alloc::allocations(|| {
            for _ in 0..MAX_PACKETS {
                assert!(input.pcm(0, packet.clone(), 9));
            }
        });
        assert_eq!(allocations, 0);
        assert!(!input.pcm(0, packet.clone(), 9));
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert_eq!(pending.lock().next(0).unwrap().data.as_ptr(), payload);
        input.end();
        assert!(!input.pcm(0, packet, 9));
        input.clear();
        let large = Bytes::from(vec![0; MAX_PACKET]);
        for _ in 0..MAX_PENDING / MAX_PACKET {
            assert!(input.pcm(0, large.clone(), 0));
        }
        assert!(!input.pcm(0, large, 0));
        assert!(pending.lock().next(0).is_none());
        assert_eq!(pending.lock().next(1).unwrap().data.len(), MAX_PACKET);
    }
}
