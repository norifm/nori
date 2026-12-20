//! Devices that pair and sync through the in-memory hub, for this crate's tests.

use std::sync::Arc;
use std::time::Duration;

use nori_settings::settings::SavedServer;
use nori_settings::settings_store::Settings;

use crate::hub::{Hub, HubLink};
use crate::pairing::{AdmitStep, Admitting, Confirmation, JoinStep, Joining};
use crate::profile::Here;
use crate::session::{Session, SyncEvent};

pub(crate) const SERVER: &str = "https://sync.example";

/// One device: its connection, its profiles and, once paired, its session.
pub(crate) struct Device {
    pub name: &'static str,
    pub link: HubLink,
    pub here: Here,
    pub servers: Vec<SavedServer>,
    pub session: Option<Session>,
    pub events: Vec<SyncEvent>,
    pub store: Arc<Settings>,
}

impl Device {
    pub(crate) fn new(hub: &Hub, name: &'static str, here: Here, servers: Vec<SavedServer>) -> Device {
        Device { name, link: hub.link(), here, servers, session: None, events: Vec::new(), store: Settings::new() }
    }

    pub(crate) fn session(&self) -> &Session {
        self.session.as_ref().expect("paired")
    }

    /// `f` over the session and this device's connection.
    pub(crate) fn act<R>(&mut self, f: impl FnOnce(&mut Session, &HubLink) -> R) -> R {
        f(self.session.as_mut().expect("paired"), &self.link)
    }

    /// Hands the session what this device heard; true when it heard anything.
    pub(crate) fn run(&mut self, now_ms: i64) -> bool {
        let heard = self.link.heard();
        let any = !heard.is_empty();
        for h in heard {
            let Some(session) = self.session.as_mut() else { continue };
            let out = session.heard(&self.link, h, &self.servers, &self.here, now_ms);
            if let Some(servers) = out.servers {
                self.servers = servers;
            }
            self.events.extend(out.events);
        }
        any
    }

    /// The user edited the profiles here.
    pub(crate) fn edit(&mut self, now_ms: i64, f: impl FnOnce(&mut Vec<SavedServer>)) {
        f(&mut self.servers);
        let (link, servers, here) = (&self.link, &self.servers, &self.here);
        let events = self.session.as_mut().expect("paired").changed(link, servers, here, now_ms);
        self.events.extend(events);
    }

    pub(crate) fn names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self.servers.iter().map(|s| s.name.as_str()).collect();
        names.sort_unstable();
        names
    }

    pub(crate) fn take_events(&mut self) -> Vec<SyncEvent> {
        std::mem::take(&mut self.events)
    }
}

/// Runs every device until none hears anything more.
pub(crate) fn settle(devices: &mut [&mut Device], now_ms: i64) {
    for _ in 0..100 {
        let mut any = false;
        for d in devices.iter_mut() {
            any |= d.run(now_ms);
        }
        if !any {
            return;
        }
    }
    panic!("the devices never went quiet");
}

/// The two sides of one pairing through the hub, each with its own connection.
pub(crate) struct Meeting<'a> {
    pub joining: Joining,
    pub new: &'a HubLink,
    pub admitting: Admitting,
    pub old: &'a HubLink,
}

impl Meeting<'_> {
    /// Hands each side what it heard until neither hears more: what the new device and the device with
    /// the profiles came to, in order.
    pub(crate) fn run(&mut self, own: Option<&Session>, servers: &[SavedServer]) -> (Vec<JoinStep>, Vec<AdmitStep>) {
        let (mut joins, mut admits) = (Vec::new(), Vec::new());
        loop {
            let (new, old) = (self.new.heard(), self.old.heard());
            if new.is_empty() && old.is_empty() {
                return (joins, admits);
            }
            joins.extend(new.into_iter().filter_map(|h| self.joining.heard(self.new, h, Duration::ZERO)));
            admits.extend(old.into_iter().filter_map(|h| self.admitting.heard(self.old, h, own, servers)));
        }
    }
}

/// The new device's code, as it shows it.
pub(crate) fn shown(link: &HubLink, joining: &mut Joining) -> String {
    link.heard().into_iter().find_map(|h| match joining.heard(link, h, Duration::ZERO) {
        Some(JoinStep::Code { link, .. }) => Some(link),
        _ => None,
    }).expect("a code")
}

/// Pairs `new` into `old`'s group (making it, keeping a copy, if `old` has none), both users saying yes,
/// and connects both; what `old` was asked to confirm.
pub(crate) fn pair(old: &mut Device, new: &mut Device, now_ms: i64) -> Confirmation {
    // Dispatch pending group events before the meeting consumes this link's inbox.
    old.run(now_ms);
    new.run(now_ms);
    let mut joining = Joining::start(Some(&new.link), SERVER.into(), new.name.into(), new.here.plays, new.session.as_ref(), Duration::ZERO, now_ms);
    let link = shown(&new.link, &mut joining);
    let admitting = Admitting::read(&link, old.name.into(), old.session.as_ref()).expect("a code to take");
    admitting.check(&old.link);
    let mut meeting = Meeting { joining, new: &new.link, admitting, old: &old.link };
    let (joins, admits) = meeting.run(old.session.as_ref(), &old.servers);
    let confirm = admits.into_iter().find_map(|s| match s {
        AdmitStep::Confirm(c) => Some(c),
        _ => None,
    });
    let confirm = confirm.expect("something to confirm");
    assert!(joins.iter().any(|s| matches!(s, JoinStep::Confirm { words, .. } if *words == confirm.words)), "the same words on both screens");
    assert!(meeting.joining.accept(&new.link));
    let (_, admits) = meeting.run(old.session.as_ref(), &old.servers);
    assert_eq!(admits, [AdmitStep::Accepted]);
    match old.session.as_mut() {
        Some(own) => assert_eq!(meeting.admitting.admit(&old.link, own, &old.servers, &old.here, now_ms), Some(AdmitStep::Sent)),
        None => {
            let (session, changed) = meeting.admitting.admit_first(&old.link, true, old.store.clone(), &old.servers, &old.here, now_ms).expect("the new device waits");
            if let Some(servers) = changed {
                old.servers = servers;
            }
            session.connect(&old.link);
            old.session = Some(session);
        }
    }
    let welcomed = new.link.heard().into_iter().find_map(|h| match meeting.joining.heard(&new.link, h, Duration::ZERO) {
        Some(JoinStep::Paired(w)) => Some(w),
        _ => None,
    });
    let previous = new.session.take().map(|s| (s, &new.link as &dyn crate::room::Relay));
    let (session, servers) = welcomed.expect("the key").join(previous, new.store.clone(), &new.servers, &new.here, now_ms);
    new.session = Some(session);
    if let Some(servers) = servers {
        new.servers = servers;
    }
    new.session.as_ref().unwrap().connect(&new.link);
    confirm
}
