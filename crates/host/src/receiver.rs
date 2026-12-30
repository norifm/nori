//! An active provider can supply a queue and timestamped audio. The component
//! speaks the protocol, but never sees PCM or holds a socket. Only the selected
//! profile can create a receiver, and moving playback to a target closes both
//! connections so the server doesn't keep streaming to an unheard device.

mod transport;

use std::sync::{Arc, Weak};
use std::time::Duration;

use nori_core::remote::Press;
use nori_core::settings::{new_server_id, SavedServer, ServerKind};
use nori_core::{Core, Keyed};
use nori_engine::receiver::{Control as Button, Input};
use nori_engine::{music_us, Engine, State};
use nori_plugins::wit::receiver::{Action, Connection, Control, Event, Framing, Position, Queue};
use nori_remote::wire::Op;
use tokio::sync::{mpsc, watch};
use tokio::time::{sleep, Instant};
use transport::{Frame, Transport};

struct Profile {
    saved: SavedServer,
    casting: bool,
    metered: bool,
}

impl Profile {
    fn blocked(&self) -> bool {
        self.metered && self.saved.wifi_only
    }
}

/// Owned by a session. The engine's control callback never waits for the network.
pub struct Receiver {
    profile: watch::Sender<Option<Profile>>,
    input: Weak<Input>,
    commands: mpsc::Sender<Control>,
}

impl Receiver {
    pub fn open(plugins: &nori_plugins::Plugins, profile: &SavedServer, name: &str, core: &Arc<Core>, engine: &Engine) -> Option<Self> {
        // Android already gates the player on the active network.
        Self::open_on(plugins, profile, name, core, engine, false)
    }

    pub(crate) fn open_on(
        plugins: &nori_plugins::Plugins,
        profile: &SavedServer,
        name: &str,
        core: &Arc<Core>,
        engine: &Engine,
        metered: bool,
    ) -> Option<Self> {
        let ServerKind::Plugin { id } = &profile.kind else { return None };
        let (profile_tx, profiles) = watch::channel(Some(Profile { saved: profile.clone(), casting: false, metered }));
        let cancel = profile_tx.clone();
        let plugin = plugins.receiver(id, move || {
            cancel.send_replace(None);
        })?;
        let (commands, requests) = mpsc::channel(32);
        let tx = commands.clone();
        let input = Arc::new(engine.attach_receiver(move |button| {
            let _ = tx.try_send(command(button));
        }));
        let attached = Arc::downgrade(&input);
        let name = format!("nori · {name}");
        let core = core.clone();
        core.session.handed(Vec::new(), 0, None, false, 0, None);
        std::thread::Builder::new()
            .name("nori-receiver".into())
            .spawn(move || {
                let mut session = Session { plugin, input, core, profiles, requests, name };
                match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(rt) => {
                        if let Err(message) = rt.block_on(session.run()) {
                            session.input.error(message);
                        }
                        rt.shutdown_background();
                    }
                    Err(e) => session.input.error(e.to_string()),
                }
            })
            .ok()?;
        Some(Self { profile: profile_tx, input: attached, commands })
    }

    pub fn close(&self) {
        if self.profile.send_replace(None).is_some() {
            if let Some(input) = self.input.upgrade() {
                input.detach();
            }
        }
    }

    pub fn reconfigure(&self, saved: &SavedServer) {
        self.profile.send_if_modified(|profile| {
            let Some(current) = profile else { return false };
            if current.saved.id != saved.id || current.saved.kind != saved.kind {
                *profile = None;
            } else if current.saved.url == saved.url
                && current.saved.api_key == saved.api_key
                && current.saved.user == saved.user
                && current.saved.proxy == saved.proxy
                && current.saved.headers == saved.headers
                && current.saved.allow_self_signed == saved.allow_self_signed
                && current.saved.client_cert == saved.client_cert
                && current.saved.client_cert_password == saved.client_cert_password
                && current.saved.wifi_only == saved.wifi_only
            {
                return false;
            } else {
                current.saved = saved.clone();
            }
            true
        });
    }

    pub(crate) fn metered(&self, metered: bool) {
        self.profile.send_if_modified(|profile| {
            let Some(p) = profile else { return false };
            let blocked = p.blocked();
            p.metered = metered;
            blocked != p.blocked()
        });
    }

    pub fn casting(&self, on: bool) {
        self.profile.send_if_modified(|profile| {
            let Some(p) = profile else { return false };
            std::mem::replace(&mut p.casting, on) != on
        });
    }

    pub fn local(&self) -> bool {
        !self.commands.is_closed() && self.profile.borrow().as_ref().is_some_and(|p| !p.casting)
    }

    pub fn play(&self, ids: Vec<String>, start: usize, shuffle: bool) {
        if start < ids.len() {
            let _ = self.commands.try_send(Control::Replace((ids, start as u32, shuffle)));
        }
    }

    pub fn enqueue(&self, ids: Vec<String>, next: bool) {
        let _ = self.commands.try_send(Control::Enqueue((ids, next)));
    }

    /// Remote edits must go to the server too. A receiver has no local
    /// undo stack, and a paused handoff must never start playback.
    pub(crate) fn remote_edit(&self, op: &Op) -> bool {
        match op {
            Op::Remove { index, .. } => self.press(Press::Remove { index: *index }),
            Op::Clear => self.press(Press::Clear),
            Op::Move { from, to, .. } => self.press(Press::Move { from: *from, to: *to }),
            Op::Shuffle { on } => self.press(Press::Shuffle { on: *on }),
            Op::Repeat { mode } => self.press(Press::Repeat { mode: *mode }),
            Op::Replace { songs, index, play, shuffle, .. } => {
                if *play && songs.iter().all(|song| song.source.is_none()) {
                    self.play(songs.iter().map(|song| song.id.clone()).collect(), *index as usize, *shuffle);
                }
                true
            }
            Op::RestoreCleared | Op::RestoreQueue { .. } | Op::DismissQueue { .. } | Op::Restore { .. } => true,
            _ => false,
        }
    }

    /// The engine routes transport buttons (including focus and media keys).
    /// Only edits that would otherwise change the local playlist come here.
    pub fn press(&self, press: Press) -> bool {
        let edit = match press {
            Press::Shuffle { on } => Control::Shuffle(on),
            Press::Repeat { mode } => Control::Repeat(mode),
            Press::Remove { index } => Control::Remove(index),
            Press::Move { from, to } => Control::Move((from, to)),
            Press::Clear => Control::Clear,
            _ => return false,
        };
        let _ = self.commands.try_send(edit);
        true
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.close();
    }
}

fn command(button: Button) -> Control {
    match button {
        Button::Play => Control::Play,
        Button::Pause => Control::Pause,
        Button::Toggle => Control::Toggle,
        Button::Next => Control::Next,
        Button::Previous => Control::Previous,
        Button::Seek(ms) => Control::Seek(ms.max(0) as u64),
        Button::PlayAt(index, ms) => Control::PlayAt((index as u32, ms.max(0) as u64)),
        Button::Stop => Control::Stop,
    }
}

// As in AnnikenYT's Music Assistant prototype, keep a separate player identity
// on each installation. A synced profile must never take another device's slot.
fn connection(core: &Core, profile: &SavedServer, name: &str) -> Connection {
    let fresh = format!("nori-{}{}", new_server_id(), new_server_id());
    let key = format!("receiver.{}.{}.{}", profile.kind.id(), profile.id, profile.user);
    let stored = core.session.settings.app_db().and_then(|db| {
        let db = db.lock();
        db.execute("INSERT OR IGNORE INTO app_kv(key,value) VALUES (?1,?2)", [&key, &fresh]).ok()?;
        db.query_row("SELECT value FROM app_kv WHERE key=?1", [&key], |r| r.get::<_, String>(0)).ok()
    });
    let device_id =
        stored.filter(|s| s.len() == fresh.len() && s.strip_prefix("nori-").is_some_and(|v| v.bytes().all(|c| c.is_ascii_hexdigit()))).unwrap_or(fresh);
    Connection {
        device_id,
        device_name: name.into(),
        profile_id: profile.id.clone(),
        address: profile.url.clone(),
        user: profile.user.clone(),
        api_key: profile.api_key.clone(),
        account_id: String::new(),
    }
}

struct Session {
    plugin: nori_plugins::Receiver,
    input: Arc<Input>,
    core: Arc<Core>,
    profiles: watch::Receiver<Option<Profile>>,
    requests: mpsc::Receiver<Control>,
    name: String,
}

fn transport_for(profile: &SavedServer) -> Result<Transport, String> {
    if profile.proxy.is_some() {
        return Err("The receiver cannot connect through a profile proxy.".into());
    }
    if !profile.client_cert.is_empty() || !profile.headers.is_empty() {
        return Err("The receiver cannot use a client certificate or custom profile headers.".into());
    }
    Transport::new(&profile.url)
}

impl Session {
    async fn run(&mut self) -> Result<(), String> {
        loop {
            let saved = {
                let profile = self.profiles.borrow_and_update();
                let Some(p) = profile.as_ref() else { return Ok(()) };
                (!p.casting && !p.blocked()).then(|| p.saved.clone())
            };
            if let Some(profile) = saved {
                let transport = match transport_for(&profile) {
                    Ok(transport) => transport,
                    Err(message) => {
                        // A corrected profile can reuse this session. Discard commands
                        // while blocked so an old Play cannot start on the new server.
                        self.input.error(message);
                        if !self.wait_for_profile().await {
                            return Ok(());
                        }
                        continue;
                    }
                };
                self.connected(profile, transport).await?;
                self.input.end();
                self.input.state(State::Idle, None, 0, true);
                if !self.plugin.active() || self.profiles.borrow().is_none() {
                    return Ok(());
                }
            } else if !self.wait_for_profile().await {
                return Ok(());
            }
        }
    }

    async fn wait_for_profile(&mut self) -> bool {
        loop {
            tokio::select! {
                // The first Play after returning here belongs to the new connection.
                biased;
                result = self.profiles.changed() => return result.is_ok(),
                command = self.requests.recv() => {
                    if command.is_none() {
                        return false;
                    }
                }
            }
        }
    }

    async fn connected(&mut self, profile: SavedServer, mut transport: Transport) -> Result<(), String> {
        let config = connection(&self.core, &profile, &self.name);
        self.drive(&mut transport, config).await?;
        // Closing can release a server-side player. A revoked plugin cannot
        // run again, and a metered transition must stop traffic immediately.
        if let Some(actions) = self.plugin.receive(Event::Close, music_us()).await {
            if !self.profiles.borrow().as_ref().is_some_and(Profile::blocked) {
                if let Some(Action::Send((channel, text))) = actions.into_iter().next() {
                    transport.finish(channel, text).await;
                }
            }
        }
        Ok(())
    }

    async fn drive(&mut self, transport: &mut Transport, config: Connection) -> Result<(), String> {
        let mut event = Event::Open(config);
        let mut framing = None;
        let mut armed = false;
        let timer = sleep(Duration::ZERO);
        tokio::pin!(timer);
        loop {
            let Some(actions) = self.plugin.receive(event, music_us()).await else {
                if self.plugin.active() {
                    return Err("The provider's receiver stopped.".into());
                }
                return Ok(());
            };
            // Serialize the short queue update with close and profile changes.
            // Never hold the watch guard during plugin execution or socket I/O.
            let active = self.profiles.borrow();
            if active.is_none() || self.profiles.has_changed().unwrap_or(true) {
                return Ok(());
            }
            let mut replaced = false;
            let mut closed = None;
            for action in actions {
                match action {
                    Action::Connect((channel, path)) => transport.connect(channel, path)?,
                    Action::Send((channel, text)) => {
                        // A peer may have closed while its last message was in
                        // the worker. Let the guest run its reconnect policy.
                        if transport.send(channel, text).is_err() {
                            transport.disconnect();
                            framing = None;
                            closed = Some(channel);
                            break;
                        }
                    }
                    Action::Disconnect => {
                        transport.disconnect();
                        framing = None;
                        armed = false;
                    }
                    Action::WakeAfter(ms) => {
                        timer.as_mut().reset(Instant::now() + Duration::from_millis(ms.max(20).into()));
                        armed = true;
                    }
                    Action::Audio(format) => framing = format,
                    Action::Clear => self.input.clear(),
                    Action::End => self.input.end(),
                    Action::Replace(queue) => {
                        self.replace(queue);
                        replaced = true;
                    }
                    Action::State(mut position) => {
                        position.changed |= replaced;
                        self.publish(position);
                    }
                    Action::Failure(message) => self.input.error(message),
                }
            }
            drop(active);
            if let Some(channel) = closed {
                event = Event::Closed(channel);
                continue;
            }
            event = loop {
                tokio::select! {
                    _ = self.profiles.changed() => return Ok(()),
                    command = self.requests.recv() => {
                        let Some(command) = command else { return Ok(()) };
                        break Event::Command(command);
                    }
                    _ = &mut timer, if armed => {
                        armed = false;
                        break Event::Wake;
                    }
                    frame = transport.next() => match frame {
                        Frame::Opened(ch) => break Event::Opened(ch),
                        Frame::Text(ch, text) => break Event::Text((ch, text)),
                        Frame::Closed(ch) => break Event::Closed(ch),
                        Frame::Binary(ch, data) => {
                            if let Some(at) = timestamp(framing.as_ref(), ch, &data) {
                                self.input.pcm(at, data, 9);
                            }
                        }
                    }
                }
            };
        }
    }

    fn replace(&self, queue: Queue) {
        let songs: Vec<_> = queue.songs.into_iter().map(nori_plugins::convert::song_in).collect();
        let ids = songs.iter().map(Keyed::key).collect();
        let order = queue.shuffle.then(|| (0..songs.len() as u32).collect());
        let index = queue.index.filter(|&i| (i as usize) < songs.len()).unwrap_or_default();
        self.core.session.register(songs);
        self.core.session.handed(ids, index, order, queue.shuffle, queue.repeat.min(2), None);
    }

    fn publish(&self, position: Position) {
        let queue = &self.core.session;
        let entry = position.index.and_then(|index| {
            queue.playlist(|p| {
                let i = index as usize;
                Some((i, p.ids().get(i)?.clone(), *p.seqs().get(i)?))
            })
        });
        if let Some((i, _, _)) = &entry {
            queue.moved_to(*i as i32);
        }
        let state = if position.playing {
            State::Playing
        } else if entry.is_some() {
            State::Paused
        } else {
            State::Idle
        };
        self.input.state(state, entry, position.position_ms.min(i64::MAX as u64) as i64, position.changed);
    }
}

fn timestamp(framing: Option<&Framing>, channel: u8, data: &[u8]) -> Option<i64> {
    let f = framing?;
    if f.channel != channel || data.first()? != &f.tag {
        return None;
    }
    i64::from_be_bytes(data.get(1..9)?.try_into().ok()?).checked_add(f.offset_us)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_edits_leave_the_local_queue_alone() {
        let (commands, mut rx) = mpsc::channel(8);
        let (profile, _watch) = watch::channel(None);
        let receiver = Receiver { profile, input: Weak::new(), commands };
        assert!(receiver.remote_edit(&Op::Move { from: 4, to: 1, rev: 9 }));
        assert!(matches!(rx.try_recv(), Ok(Control::Move((4, 1)))));
        assert!(receiver.remote_edit(&Op::Clear));
        assert!(matches!(rx.try_recv(), Ok(Control::Clear)));
        assert!(receiver.remote_edit(&Op::RestoreCleared));
        assert!(!receiver.remote_edit(&Op::Next));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn fixing_socket_options_wakes_the_same_receiver() {
        let mut saved = SavedServer { url: "https://music.example".into(), ..Default::default() };
        saved.headers.insert("X-Profile".into(), "test".into());
        assert!(transport_for(&saved).is_err());
        let (profile, mut updates) = watch::channel(Some(Profile { saved: saved.clone(), casting: false, metered: false }));
        let (commands, _requests) = mpsc::channel(1);
        let receiver = Receiver { profile, input: Weak::new(), commands };
        saved.headers.clear();
        receiver.reconfigure(&saved);
        assert!(updates.has_changed().unwrap());
        assert!(transport_for(&updates.borrow_and_update().as_ref().unwrap().saved).is_ok());
    }

    #[test]
    fn only_the_selected_channel_and_tag_supply_checked_timestamps() {
        let f = Framing { channel: 1, tag: 4, offset_us: -5 };
        let mut data = [4; 13];
        data[1..9].copy_from_slice(&12_i64.to_be_bytes());
        assert_eq!(timestamp(Some(&f), 1, &data), Some(7));
        assert_eq!(timestamp(None, 1, &data), None);
        assert_eq!(timestamp(Some(&f), 0, &data), None);
        assert_eq!(timestamp(Some(&f), 1, &data[..8]), None);
        data[1..9].copy_from_slice(&i64::MIN.to_be_bytes());
        assert_eq!(timestamp(Some(&f), 1, &data), None);
        data[0] = 3;
        data[1..9].fill(0);
        assert_eq!(timestamp(Some(&f), 1, &data), None);
    }
}
