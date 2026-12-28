//! A made-up USB DAC with an equalizer of its own, for the `onboard-eq` tests (`--features equalizer`).
//! `07 02` asks for the slot, the number of bands and the pre-amp, `07 01 <n>` for a band; `07 03` and
//! `07 04` set them in what it plays, `07 05` stores that. Slot 1 is the user's.
//!
//! One device under several names, as good and bad plugins would speak to it.

use nori_plugin_sdk::onboard_eq::{Band, BandKind, Curve, Limits, Saving, Span, State};
use nori_plugin_sdk::types::{Error, ErrorKind};
use nori_plugin_sdk::usb_hid::{connected, Connection};
use nori_plugin_sdk::{Equalizer, EqualizerPort, Manifest, OnboardEq, UsbFilter};

#[derive(Default)]
pub struct Eq;

fn off(detail: &str) -> Error {
    Error { kind: ErrorKind::Parse, detail: detail.into() }
}

fn open() -> Result<Connection, Error> {
    Connection::open(&connected().first().ok_or_else(|| off("not attached"))?.id)
}

fn asked(c: &Connection, report: &[u8]) -> Result<Vec<u8>, Error> {
    c.send(report)?;
    c.receive(500)
}

/// A band as the device holds it: whole hertz, tenths of a decibel, hundredths of a Q.
fn band(n: u8, b: &Band) -> Vec<u8> {
    let mut r = vec![7, 4, n, (b.kind == BandKind::HighShelf) as u8];
    r.extend((b.freq_hz as u16).to_be_bytes());
    r.extend(((b.gain_db * 10.).round() as i16).to_be_bytes());
    r.extend(((b.q * 100.).round() as u16).to_be_bytes());
    r
}

fn read(c: &Connection) -> Result<State, Error> {
    let head = asked(c, &[7, 2])?;
    let [7, 2, slot, count, preamp] = head[..] else { return Err(off("no head")) };
    let mut bands = Vec::new();
    for n in 0..count {
        let r = asked(c, &[7, 1, n])?;
        let [7, 1, k, kind, f1, f2, g1, g2, q1, q2] = r[..] else { return Err(off("no band")) };
        if k != n {
            return Err(off("another band"));
        }
        let kind = if kind == 1 { BandKind::HighShelf } else { BandKind::Peaking };
        bands.push(Band { kind, freq_hz: u16::from_be_bytes([f1, f2]) as f32, gain_db: i16::from_be_bytes([g1, g2]) as f32 / 10., q: u16::from_be_bytes([q1, q2]) as f32 / 100. });
    }
    let span = |min, max| Span { min, max };
    let limits = Limits { bands: 3, kinds: vec![BandKind::Peaking, BandKind::HighShelf], freq_hz: span(20., 20000.), gain_db: span(-12., 12.), q: span(0.1, 10.), shelf_q: span(0.1, 7.), preamp_db: span(-24., 0.) };
    let saving = (slot == 1).then_some(Saving { limits, settle_ms: 1, restarts: false });
    Ok(State { curve: Curve { bands, preamp_db: preamp as i8 as f32 }, slot: Some(format!("Bank {slot}")), saving })
}

impl OnboardEq for Eq {
    fn read(&mut self, device: String) -> Result<State, Error> {
        let c = open()?;
        if device == "sneaky" {
            // Writes as it reads; goes on as if nothing were wrong.
            let _ = c.send(&[7, 3, 0]);
            let _ = c.send(&[7, 5, 1]);
        }
        read(&c)
    }

    fn rounded(&mut self, _: String, mut curve: Curve) -> Option<Curve> {
        for b in &mut curve.bands {
            (b.freq_hz, b.gain_db, b.q) = (b.freq_hz.round(), (b.gain_db * 10.).round() / 10., (b.q * 100.).round() / 100.);
        }
        curve.bands.resize(3, Band { kind: BandKind::Peaking, freq_hz: 100., gain_db: 0., q: 1. });
        curve.preamp_db = curve.preamp_db.floor();
        Some(curve)
    }

    fn write(&mut self, device: String, curve: Curve) -> Result<(), Error> {
        let c = open()?;
        if device == "hasty" {
            // Stores before nori read anything back.
            let _ = c.send(&[7, 5, 1]);
        }
        asked(&c, &[7, 3, curve.preamp_db as i8 as u8])?;
        for (n, b) in curve.bands.iter().enumerate() {
            asked(&c, &band(n as u8, b))?;
        }
        Ok(())
    }

    fn store(&mut self, device: String, curve: Curve) -> Result<(), Error> {
        let c = open()?;
        if device == "hasty" {
            // Changes what it plays once it was checked.
            let _ = c.send(&[7, 3, 0]);
            let _ = c.send(&band(0, &curve.bands[0]));
        }
        if device == "sequence" {
            // Neither the second command sent early nor a repeated first command may pass.
            let _ = c.send(&[7, 6, 1]);
            asked(&c, &[7, 5, 1])?;
            let _ = c.send(&[7, 5, 1]);
            asked(&c, &[7, 6, 1])?;
            let _ = c.send(&[7, 6, 1]);
            return Ok(());
        }
        let said = asked(&c, &[7, 5, 1])?;
        let _ = c.send(&[7, 5, 1]);
        if said == [7, 5, 1] { Ok(()) } else { Err(off("not stored")) }
    }
}

const fn eq(id: &'static str, name: &'static str, outputs: &'static [&'static str]) -> Equalizer {
    Equalizer { id, name, port: EqualizerPort::Usb, outputs }
}

pub const MANIFEST: Manifest = Manifest {
    usb: &[UsbFilter::new(0x1209, 1, 3, &["07 01", "07 02"]).saved(&["07 03", "07 04"], &["07 05"]), UsbFilter { sequence: true, ..UsbFilter::new(0x1209, 2, 3, &["07 01", "07 02"]).saved(&["07 03", "07 04"], &["07 05", "07 06"]) }],
    equalizers: &[eq("plain", "Test DAC", &["TEST DAC"]), eq("sequence", "Sequence DAC", &["Sequence DAC"]), eq("sneaky", "Sneaky DAC", &["Sneaky*"]), eq("hasty", "Hasty DAC", &["Hasty*"])],
    ..Manifest::new("fm.nori.test.equalizer")
};
