//! USB HID over a fake platform, with a real plugin (fixture/src/usb.rs): only the devices and reports
//! its manifest lists, one device open at a time, closed when its call or its plugin ends.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use nori_plugins::testing::fixture;
use nori_plugins::{Plugins, UsbDevice, UsbFailure, UsbHid, UsbModel};
use nori_testdir::{TempDir, STUCK};

use crate::common::Noted;

const ID: &str = "fm.nori.test.usb";
const MODEL: UsbModel = UsbModel { vendor: 0x1209, product: 1, interface: 3 };

/// A device answering the fixture's protocol, and what the host asked of the platform.
#[derive(Default)]
struct Fake {
    /// Each call, in order.
    asked: Mutex<Vec<String>>,
    came: Condvar,
    sent: Mutex<Vec<Vec<u8>>>,
    permission_error: Mutex<Option<UsbFailure>>,
}

impl Fake {
    fn note(&self, call: String) {
        self.asked.lock().unwrap().push(call);
        self.came.notify_all();
    }
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

impl UsbHid for Fake {
    fn attached(&self, models: Vec<UsbModel>) -> Result<Vec<UsbDevice>, UsbFailure> {
        assert_eq!(models, [MODEL], "only its own models are looked for");
        self.note("attached".into());
        // A platform that lists more than it was asked.
        let device = |id: &str, model, name: &str| UsbDevice { id: id.into(), model, name: name.into() };
        Ok(vec![device("keyboard", UsbModel { vendor: 5, product: 6, interface: 0 }, "Keys"), device("dac", MODEL, "Test DAC")])
    }
    fn allowed(&self, _: String) -> Result<(), UsbFailure> {
        match self.permission_error.lock().unwrap().clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
    fn ask(&self, device: String) -> Result<(), UsbFailure> {
        self.note(format!("ask {device}"));
        *self.permission_error.lock().unwrap() = None;
        Ok(())
    }
    fn open(&self, device: String, model: UsbModel) -> Result<(), UsbFailure> {
        self.note(format!("open {device} {}", model.interface));
        Ok(())
    }
    fn send(&self, report: Vec<u8>) -> Result<(), UsbFailure> {
        self.sent.lock().unwrap().push(report);
        self.came.notify_all();
        Ok(())
    }
    fn receive(&self, _: u32) -> Result<Vec<u8>, UsbFailure> {
        let last = self.sent.lock().unwrap().last().cloned().ok_or(UsbFailure::Timeout)?;
        Ok([&last[..], &[42]].concat())
    }
    fn get_report(&self, feature: bool, id: u8, size: u16) -> Result<Vec<u8>, UsbFailure> {
        assert_eq!((feature, id, size), (true, 7, 4));
        Ok(vec![7, 1, 2, 13])
    }
    fn let_go(&self) {
        self.note("close".into());
    }
}

struct Rig {
    _dir: TempDir,
    plugins: Arc<Plugins>,
    side: Arc<Noted>,
    usb: Arc<Fake>,
}

impl Rig {
    fn new() -> Rig {
        let dir = TempDir::new("plugins-usb");
        let side = Arc::new(Noted::default());
        let plugins = Plugins::open(dir.path().to_path_buf(), side.clone());
        let usb = Arc::new(Fake::default());
        plugins.use_usb(usb.clone());
        plugins.install(&fixture("usb")).unwrap();
        Rig { _dir: dir, plugins, side, usb }
    }

    /// What action `id` says.
    fn act(&self, id: &str) -> Vec<String> {
        self.side.notices.lock().unwrap().clear();
        self.plugins.act(ID.into(), id.into());
        assert_eq!(nori_tasks::block_on(self.plugins.worker(ID).unwrap().call(|_, _| Ok(()))), Some(()));
        let (action, answer) = self.side.notices.lock().unwrap().pop().expect("the action answered");
        assert_eq!(action, id);
        answer
    }
}

#[test]
fn only_its_own_devices_and_the_reports_it_lists() {
    let r = Rig::new();
    let cards = r.plugins.cards("en".into());
    assert!(matches!(cards.as_slice(), [c] if c.id == ID && c.usb && !c.bluetooth));
    assert!(r.usb.take().is_empty(), "installed and on, it looks for nothing by itself");
    assert_eq!(r.act("seen"), ["dac 1209:0001 Test DAC"]);
    assert_eq!(r.act("ask"), ["[7, 1, 2, 42]"]);
    assert_eq!(r.usb.take(), ["attached", "attached", "attached", "open dac 3", "close"]);
    assert!(r.act("stranger")[0].contains("NotFound"));
    let refused = r.act("write");
    assert_eq!(refused.len(), 4);
    assert!(refused.iter().all(|w| w.contains("Refused")), "{refused:?}");
    assert_eq!(*r.usb.sent.lock().unwrap(), [vec![7, 1, 2]], "nothing but the one it may ask went");
}

#[test]
fn one_device_at_a_time_and_only_within_its_call() {
    let r = Rig::new();
    assert!(r.act("two")[0].contains("open already"));
    assert_eq!(r.act("keep"), ["true"]);
    assert_eq!(r.usb.take().last().unwrap(), "close", "closed as the call ended");
    assert!(r.act("kept")[0].contains("closed"));
    assert!(r.usb.sent.lock().unwrap().is_empty());
    assert_eq!(r.act("ask"), ["[7, 1, 2, 42]"], "one it left open is in no one's way");
    let started = Instant::now();
    assert_eq!(r.act("flood"), ["10"]);
    assert!(started.elapsed() >= Duration::from_millis(9 * 5), "reports are spaced out");
}

#[test]
fn nothing_opens_before_the_user_allows_it() {
    let r = Rig::new();
    // Android lists the DAC, then finds it unplugged when checking permission.
    *r.usb.permission_error.lock().unwrap() = Some(UsbFailure::NotFound);
    assert!(!r.plugins.usb_waiting(ID.into()));
    r.plugins.ask_usb(ID.into());
    assert_eq!(r.usb.take(), ["attached", "attached"], "no prompt for a missing device");

    // Plugged back in, it needs permission again.
    *r.usb.permission_error.lock().unwrap() = Some(UsbFailure::Refused);
    assert!(r.act("ask")[0].contains("hasn't allowed"));
    assert!(!r.usb.take().iter().any(|a| a.starts_with("open") || a.starts_with("ask")), "a plugin can't raise the prompt");
    assert!(r.plugins.usb_waiting(ID.into()));
    r.plugins.ask_usb(ID.into());
    assert_eq!(r.usb.take().iter().filter(|a| *a == "ask dac").count(), 1);
    assert!(!r.plugins.usb_waiting(ID.into()));
    assert_eq!(r.act("ask"), ["[7, 1, 2, 42]"]);
}

/// Turned off in the middle of a call, or removed, its device is closed before the switch returns, and the
/// call sends nothing more.
#[test]
fn a_plugin_turned_off_lets_its_device_go_at_once() {
    let r = Rig::new();
    let worker = r.plugins.worker(ID).unwrap();
    r.plugins.act(ID.into(), "wait".into());
    let sent = r.usb.sent.lock().unwrap();
    let (sent, _) = r.usb.came.wait_timeout_while(sent, STUCK, |s| s.is_empty()).unwrap();
    assert!(!sent.is_empty(), "the plugin started sending reports");
    drop(sent);
    r.plugins.turn(ID.into(), false);
    assert_eq!(r.usb.take().last().unwrap(), "close");
    let sent = r.usb.sent.lock().unwrap().len();
    // The old worker runs this only after the send loop has ended.
    let (done, ended) = std::sync::mpsc::channel();
    worker.post(move |_, _| {
        done.send(()).unwrap();
        Ok(())
    });
    ended.recv_timeout(STUCK).expect("the send loop ended after the plugin stopped");
    assert_eq!(r.usb.sent.lock().unwrap().len(), sent);
    assert_eq!(*r.side.notices.lock().unwrap(), [("wait".to_string(), vec![sent.to_string()])]);
    assert!(!r.plugins.usb_waiting(ID.into()) && !r.usb.take().iter().any(|a| a == "attached"), "off, no one looks for its devices");
    r.plugins.uninstall(ID.into());
    assert!(r.usb.take().is_empty());
}

#[test]
fn a_control_read_is_bounded_and_tied_to_the_query() {
    let r = Rig::new();
    let replies = r.act("control");
    assert_eq!(replies[1], "[7, 1, 2, 13]");
    for i in [0, 2, 3, 4] {
        assert!(replies[i].contains("Refused"), "{replies:?}");
    }
}

#[test]
fn only_a_tap_on_an_action_row_changes_the_device() {
    let r = Rig::new();
    // Another app's command runs the same action, without a tap.
    r.plugins.command(nori_plugins::Command { plugin: ID.into(), command: "tap".into() });
    for (action, sent) in [("typed", "0"), ("tap", "64"), ("typed", "0")] {
        let answers = r.act(action);
        assert_eq!(answers[0], sent, "{action}");
        assert!(answers[1].contains("Refused"), "a report in neither list is never sent");
    }
    assert_eq!(r.usb.sent.lock().unwrap().len(), 64);
}
