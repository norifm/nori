//! The Pair a device sheet: which of a device's two roles this computer takes (showing its code, or
//! taking another device's), and what the core's pairing (`PairingView`) shows for it. The core pairs;
//! this only words and draws it.

use nori_core::sync::{PairingView, ServerInUse, ServerTyped, Syncing};
use nori_words::tr;
use slint::{ComponentHandle, Image, ModelRc, VecModel};

use crate::session::Msg;
use crate::{words, AppWindow, PairSheet, WaitingDevice};

/// What the sheet draws, as app.slint numbers its stages.
const WAITING: i32 = 0;
const CODE: i32 = 1;
const TAKING: i32 = 2;
const CONFIRM: i32 = 3;
const DONE: i32 = 4;
const STOPPED: i32 = 5;
const JOIN: i32 = 6;
/// This side said yes, the other has yet to.
const AGREED: i32 = 7;
const MERGING: i32 = 8;

/// What sync tells the desktop, as the window's messages.
pub struct Told {
    pub root: std::sync::Arc<nori_host::desktop::Root>,
    pub tx: crate::session::Tx,
}

impl nori_core::sync::SyncClient for Told {
    fn here(&self) -> nori_core::sync::Here {
        self.root.plugins().kinds.sync_here(nori_core::remote::wire::DeviceKind::Desktop)
    }

    fn profiles(&self, synced: nori_core::sync::ProfilesSynced) {
        nori_host::sync::profiles_synced(self.root.data(), &self.root.app.settings, &synced);
        self.tx.send(Msg::ProfilesSynced(synced));
    }

    fn event(&self, event: nori_core::sync::SyncEvent) {
        self.tx.send(Msg::SyncEvent(event));
    }

    fn changed(&self) {
        self.tx.send(Msg::SyncChanged);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Role {
    /// The new device: it shows its code.
    #[default]
    Show,
    /// The device with the profiles: it takes the other's code.
    Take,
}

/// What the sheet shows of a pairing.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Shown {
    pub stage: i32,
    pub line: String,
    pub error: String,
    pub link: String,
    /// The code to type beside the QR code.
    pub short: String,
    pub code_words: String,
    pub question: String,
    pub leaves: String,
    pub asks_keep: bool,
    pub again: String,
}

#[derive(Default)]
pub struct Sheet {
    pub role: Role,
    /// The devices waiting nearby, listed while taking a code.
    pub nearby: Vec<nori_core::sync::NearbyDevice>,
    /// The link the QR code was drawn for, and the code.
    qr: (String, Image),
    stage: i32,
}

impl Sheet {
    pub fn new(role: Role) -> Sheet {
        Sheet { role, ..Sheet::default() }
    }

    /// What `view` shows in this role.
    pub fn shown(&mut self, view: &PairingView) -> Shown {
        let waiting = |line: &str| Shown { stage: WAITING, line: line.into(), ..Shown::default() };
        match (self.role, view) {
            (_, PairingView::Merge { name, words: said, .. }) => Shown {
                stage: JOIN,
                question: words::merge_groups(name),
                leaves: words::merge_groups_detail().into(),
                code_words: said.join(" "),
                ..Shown::default()
            },
            (_, PairingView::Confirm { confirmation: c }) => {
                Shown {
                    stage: CONFIRM,
                    question: words::give_sign_ins(&c.name, c.profiles),
                    leaves: c.leaves.map(|n| words::leaves_group(&c.name, n)).unwrap_or_default(),
                    code_words: c.words.join(" "),
                    asks_keep: c.asks_keep_copy,
                    ..Shown::default()
                }
            }
            // The sheet closes: the core's notice says the new device was paired, and this one says Paired.
            (_, PairingView::Sent | PairingView::Paired) => Shown { stage: DONE, ..Shown::default() },
            (_, PairingView::Join { name, words: said }) => Shown { stage: JOIN, question: words::join_devices(name), code_words: said.join(" "), ..Shown::default() },
            (_, PairingView::Merging { .. }) => Shown { stage: MERGING, line: tr("Merging device groups…").into(), ..Shown::default() },
            (_, PairingView::Waiting { name, .. }) => Shown { stage: AGREED, line: words::waiting_for(name), ..Shown::default() },
            (Role::Show, PairingView::Code { link, short }) => Shown { stage: CODE, link: link.clone(), short: short.clone().unwrap_or_default(), ..Shown::default() },
            (Role::Show, PairingView::Idle | PairingView::Starting) => waiting(words::pair_reaching_server()),
            (Role::Show, PairingView::Refused { reason }) => Shown { stage: STOPPED, line: words::pairing_refused(reason, true), again: words::new_code().into(), ..Shown::default() },
            (Role::Take, PairingView::Starting) => waiting(words::pair_reaching_server()),
            (Role::Take, PairingView::Refused { reason }) => Shown { stage: TAKING, error: words::pairing_refused(reason, false), ..Shown::default() },
            (Role::Take, PairingView::Idle | PairingView::Code { .. }) => Shown { stage: TAKING, ..Shown::default() },
        }
    }

    /// Draws `view` on the sheet. Keeping an encrypted copy is chosen again each time a confirmation comes, from
    /// what this computer `keeps`.
    pub fn fill(&mut self, ui: &AppWindow, view: &PairingView, keeps: bool) {
        let shown = self.shown(view);
        let g = ui.global::<PairSheet>();
        if shown.stage == CONFIRM && self.stage != CONFIRM {
            g.set_keep(keeps);
        }
        self.stage = shown.stage;
        if self.qr.0 != shown.link {
            self.qr = (shown.link.clone(), if shown.link.is_empty() { Image::default() } else { crate::jam::qr(&shown.link) });
        }
        g.set_role(match self.role {
            Role::Show => 0,
            Role::Take => 1,
        });
        g.set_merge_action(if matches!(view, PairingView::Merge { .. }) { words::merge().into() } else { Default::default() });
        g.set_stage(shown.stage);
        g.set_qr(self.qr.1.clone());
        g.set_link(shown.link.into());
        g.set_short(shown.short.into());
        g.set_code_words(shown.code_words.into());
        g.set_line(shown.line.into());
        g.set_error(shown.error.into());
        g.set_question(shown.question.into());
        g.set_leaves(shown.leaves.into());
        g.set_asks_keep(shown.asks_keep);
        g.set_again(shown.again.into());
        let nearby: Vec<WaitingDevice> = self.nearby.iter().map(|n| WaitingDevice { name: n.name.as_str().into(), kind: words::device_glyph(n.kind) }).collect();
        g.set_nearby(ModelRc::new(VecModel::from(nearby)));
    }
}

/// The sync server as its rows edit it: which is picked, and the address and auth key typed for the user's own.
/// Nothing counts until [`ServerDraft::keep`] takes it, so a server picked with no address yet is nobody's.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServerDraft {
    pub own: bool,
    pub address: String,
    pub key: String,
    /// What was typed reads as no address, or as no whole auth key.
    pub no_address: bool,
    pub no_key: bool,
    /// Other devices of the group meet on the server in use: it stays.
    pub fixed: bool,
    /// The user's own server and the key in use when last followed.
    pub used: (Option<String>, String),
}

impl ServerDraft {
    /// Takes up the server now in use and its auth key once they change. A key being typed stays, as one that
    /// doesn't read does when the server typed with it was taken.
    pub fn follow(&mut self, server: ServerInUse, key: String) {
        self.fixed = server.fixed;
        let used = (server.own, key);
        if used == self.used {
            return;
        }
        self.own = used.0.is_some();
        // An address typed before stays, to go back to.
        if let Some(address) = &used.0 {
            self.address = address.clone();
        }
        if self.key.trim() == self.used.1 {
            self.key = used.1.clone();
        }
        self.used = used;
    }

    /// Picks the user's own server or nori's. Their own counts once its address is in.
    pub fn pick(&mut self, own: bool, sync: &Syncing) {
        self.own = own;
        (self.no_address, self.no_key) = (false, false);
        if !own || !self.address.trim().is_empty() {
            self.keep(sync);
        }
    }

    /// Whether it says anything else than what is in use.
    fn changed(&self) -> bool {
        self.own != self.used.0.is_some() || self.own && (self.used.0.as_deref() != Some(self.address.trim()) || self.key.trim() != self.used.1)
    }

    /// Uses what it says from now on; false when that is no server, which its rows then say.
    pub fn keep(&mut self, sync: &Syncing) -> bool {
        if !self.changed() {
            return true;
        }
        let typed = if self.own { sync.use_own_server(self.address.clone(), self.key.clone(), nori_host::device_name()) } else { ServerTyped { address: sync.use_server(String::new()), key: true } };
        (self.no_address, self.no_key) = (!typed.address, !typed.key);
        let taken = typed.address && typed.key;
        if taken {
            // It shows as it is written, however it was typed.
            self.key = sync.auth_key();
        }
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_keeps_what_does_not_read_and_follows_the_rest() {
        let own = |address: &str| ServerInUse { own: Some(address.into()), fixed: false };
        let mut d = ServerDraft { own: true, address: "sync.example".into(), key: "34567".into(), no_key: true, ..Default::default() };
        // The address was taken, the key with it was not whole.
        d.follow(own("https://sync.example"), String::new());
        assert_eq!((d.address.as_str(), d.key.as_str(), d.no_key), ("https://sync.example", "34567", true), "the key stays to be corrected");
        d.key = "34567-89ABC".into();
        d.follow(own("https://sync.example"), "34567-89ABC".into());
        d.follow(ServerInUse { own: None, fixed: false }, String::new());
        assert_eq!((d.own, d.address.as_str(), d.key.as_str()), (false, "https://sync.example", ""), "back on nori's, the address stays to go back to");
        assert!(!d.changed());
        d.own = true;
        d.address.clear();
        d.follow(ServerInUse { own: None, fixed: false }, String::new());
        assert!(d.own && d.changed(), "a server picked stays picked while its address is typed");
    }
    use nori_core::sync::{Confirmation, PairingRefused};

    fn confirmation(leaves: Option<u32>, asks_keep_copy: bool) -> PairingView {
        let words = ["acorn", "bison", "cedar"].map(String::from).to_vec();
        PairingView::Confirm { confirmation: Confirmation { name: "Pixel 8".into(), profiles: 3, leaves, words, asks_keep_copy } }
    }

    #[test]
    fn the_confirmation_says_the_cores_data() {
        let mut sheet = Sheet::new(Role::Take);
        let asked = sheet.shown(&confirmation(Some(1), true));
        assert_eq!(asked.stage, CONFIRM);
        assert_eq!(asked.question, "Give Pixel 8 your sign-ins for 3 profiles?");
        assert_eq!(asked.code_words, "acorn bison cedar");
        assert_eq!(asked.leaves, "Pixel 8 will stop syncing with its 1 other device.");
        assert!(asked.asks_keep);
        let alone = sheet.shown(&confirmation(None, false));
        assert_eq!((alone.leaves.as_str(), alone.asks_keep), ("", false), "a device in no group leaves none");
    }

    #[test]
    fn each_role_shows_its_side_of_the_pairing() {
        let mut show = Sheet::default();
        let code = PairingView::Code { link: "nori://pair#v=1".into(), short: Some("K7M-2QX-9HD".into()) };
        assert_eq!((show.shown(&PairingView::Starting).stage, show.shown(&code).stage, show.shown(&code).short.as_str()), (WAITING, CODE, "K7M-2QX-9HD"));
        let join = show.shown(&PairingView::Join { name: "MacBook".into(), words: ["acorn", "bison", "cedar"].map(String::from).to_vec() });
        assert_eq!((join.stage, join.question.as_str(), join.code_words.as_str()), (JOIN, "Join MacBook’s devices?", "acorn bison cedar"));
        let waiting = show.shown(&PairingView::Waiting { name: "MacBook".into(), side: nori_core::sync::PairSide::Show });
        assert_eq!((waiting.stage, waiting.line.as_str()), (AGREED, "Waiting for MacBook to confirm…"));
        let ran_out = show.shown(&PairingView::Refused { reason: PairingRefused::Expired });
        assert_eq!((ran_out.stage, ran_out.line.as_str(), ran_out.again.as_str()), (STOPPED, "This code expired.", "New code"));
        let mut take = Sheet::new(Role::Take);
        assert_eq!(take.shown(&PairingView::Idle).stage, TAKING);
        let refused = take.shown(&PairingView::Refused { reason: PairingRefused::NotACode });
        assert_eq!((refused.stage, refused.error.as_str()), (TAKING, "This isn’t a nori pairing code."), "the link stays to fix, under its refusal");
        assert_eq!(take.shown(&PairingView::Refused { reason: PairingRefused::Expired }).error, "This code expired. Make a new one.");
    }
}
