//! A made-up USB device, for the HID tests (`--features usb`): a report `07 01 <n>` asks for value `n`,
//! answered `07 01 <n> <value>`. Each action says what came of it.

use nori_plugin_sdk::notices::{show, Tone};
use nori_plugin_sdk::types::Error;
use nori_plugin_sdk::usb_hid::{connected, Connection};
use nori_plugin_sdk::{usb_reports, Lifecycle, Manifest, Row, RowKind, UsbFilter};

#[derive(Default)]
pub struct Usb {
    kept: Option<Connection>,
}

fn said(words: &str, args: &[String]) {
    show(Tone::Info, words, args);
}

fn why(e: Error) -> String {
    format!("{:?}: {}", e.kind, e.detail)
}

fn told<T: std::fmt::Debug>(r: Result<T, Error>) -> String {
    r.map_or_else(why, |v| format!("{v:?}"))
}

fn open() -> Result<Connection, Error> {
    Connection::open(&connected().first().map(|d| d.id.clone()).unwrap_or_default())
}

impl Lifecycle for Usb {
    fn action(&mut self, id: String) {
        match id.as_str() {
            "seen" => said("seen", &connected().into_iter().map(|d| format!("{} {:04x}:{:04x} {}", d.id, d.vendor, d.product, d.name)).collect::<Vec<_>>()),
            "ask" => {
                let answer = open().and_then(|c| c.send(&[7, 1, 2]).and_then(|()| c.receive(500)));
                said("ask", &[told(answer)]);
            }
            "control" => {
                let r = open().map(|c| {
                    let before = told(usb_reports::get_report(&c, true, 7, 4));
                    c.send(&[7, 1, 2]).unwrap();
                    usb_reports::wait(&c, 5).unwrap();
                    [before, told(usb_reports::get_report(&c, true, 7, 4)), told(usb_reports::get_report(&c, false, 8, 4)), told(usb_reports::get_report(&c, false, 7, 1025)), told(usb_reports::wait(&c, 1001))]
                });
                said("control", &r.unwrap());
            }
            "usb_apply" | "other" => {
                let c = open().unwrap();
                let count = (0..5).filter(|n| c.send(&[7, 9, *n]).is_ok()).count();
                said(&id, &[count.to_string(), told(c.send(&[7, 2, 1]))]);
            }
            // A device its manifest doesn't name, by the id the platform has for it.
            "stranger" => said("stranger", &[told(Connection::open("keyboard").map(|_| ()))]),
            "write" => {
                let sent = open().map(|c| [&[7u8, 2, 9][..], &[7], &[8, 1, 1], &[]].map(|r| told(c.send(r))));
                said("write", &sent.map_or_else(|e| vec![why(e)], |s| s.to_vec()));
            }
            "two" => {
                let first = open();
                said("two", &[told(open().map(|_| ()))]);
                drop(first);
            }
            "keep" => {
                self.kept = open().ok();
                said("keep", &[self.kept.is_some().to_string()]);
            }
            "kept" => said("kept", &[self.kept.as_ref().map_or_else(String::new, |c| told(c.send(&[7, 1, 2])))]),
            "flood" => {
                let sent = open().map(|c| (0..10).filter(|n| c.send(&[7, 1, *n]).is_ok()).count());
                said("flood", &[told(sent)]);
            }
            "wait" => {
                let sent = open().map(|c| (0..).take_while(|_| c.send(&[7, 1, 2]).is_ok()).count());
                said("wait", &[told(sent)]);
            }
            _ => {}
        }
    }
}

pub const MANIFEST: Manifest = Manifest {
    usb: &[UsbFilter { controls: &["07 09"], ..UsbFilter::new(0x1209, 1, 3, &["07 01"]) }],
    commands: &["usb_apply"],
    rows: &[Row::new("usb_apply", RowKind::Action), Row::new("other", RowKind::Action)],
    ..Manifest::new("fm.nori.test.usb")
};
