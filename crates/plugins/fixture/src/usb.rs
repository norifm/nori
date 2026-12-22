//! A made-up USB device, for the HID tests (`--features usb`): a report `07 01 <n>` asks for value `n`,
//! answered `07 01 <n> <value>`. Each action says what came of it.

use nori_plugin_sdk::notices::{show, Tone};
use nori_plugin_sdk::types::Error;
use nori_plugin_sdk::usb_hid::{connected, Connection};
use nori_plugin_sdk::{Lifecycle, Manifest, UsbFilter};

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

pub const MANIFEST: Manifest = Manifest { usb: &[UsbFilter { vendor: 0x1209, product: 0x0001, interface: 3, reads: &["07 01"] }], ..Manifest::new("fm.nori.test.usb") };
