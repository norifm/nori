//! Binary live messages between peers that advertised support in their proofs.
//! The relay, legacy devices and the stored copy need no knowledge of this codec.

use std::io::Cursor;

use serde::Deserialize;

use super::{Live, Member, Peer, Said, Session, To, PARTS_MOST};

/// Distinct from a JSON object. The first byte also identifies this layout.
pub(super) const TAG: u8 = 0xd2;
const DIRECTED: u8 = 1;
const DEFLATED: u8 = 2;
const MAX_INFLATED: usize = 1 << 20;

impl Session {
    pub(super) fn compact(&self, to: To, said: &Said, live: &Live) -> Option<Vec<u8>> {
        // Proofs must be understood before either side knows the other's capabilities.
        if matches!(said, Said::Challenge { .. } | Said::Proof { .. } | Said::Hello { .. }) {
            return None;
        }
        let all = |can: fn(&super::Card) -> bool| match to {
            To::Member(m) => self.members.get(&m).is_some_and(can),
            To::Everyone => !self.members.is_empty() && self.members.values().all(can),
        };
        all(|c| c.compact).then(|| encode(said, live, all(|c| c.deflate))).flatten()
    }

    pub(super) fn unpack(&self, from: Member, bytes: &[u8]) -> Option<(Live, Said)> {
        let (live, flags, body) = header(bytes)?;
        // Reject replays and misdirected frames before inflating or parsing any fields.
        let Peer::Ready { sender, last } = self.peers.get(&from)? else { return None };
        if *sender != live.sender || live.sequence <= *last || live.target.is_some_and(|t| t != self.connection) {
            return None;
        }
        let said = decode(flags, body)?;
        if matches!(said, Said::Challenge { .. } | Said::Proof { .. } | Said::Hello { .. }) {
            return None;
        }
        Some((live, said))
    }
}

/// A catalog page, or a change in a paired library (a playlist's songs): library data, never a key or a
/// sign-in.
fn catalog(said: &Said) -> bool {
    matches!(said, Said::Remote { message, .. } if matches!(message.get("t").and_then(|v| v.as_str()), Some("catalogPage" | "catalogWrite")))
}

/// A device's playback state outside a jam, or a page of its queue: songs and where they play, never a
/// key, a sign-in or a jam's public share addresses. One goes to every device showing it on each song
/// change, with the 50 songs around the current one.
fn playback(said: &Said) -> bool {
    let Said::Remote { message, .. } = said else { return false };
    match message.get("t").and_then(|v| v.as_str()) {
        Some("here") => message.pointer("/member/state/jam").is_none_or(|jam| jam.is_null()),
        Some("event") => message.pointer("/body/t").and_then(|v| v.as_str()) == Some("page"),
        _ => false,
    }
}

/// `states`: every receiver inflates [`playback`] messages too.
pub(super) fn encode(said: &Said, live: &Live, states: bool) -> Option<Vec<u8>> {
    let mut body = rmp_serde::to_vec_named(said).ok()?;
    let mut flags = if live.target.is_some() { DIRECTED } else { 0 };
    // Never mix profile credentials, keys or tokens into the compression context.
    // A shelf of a dozen short titles fits below 512 bytes once empty tags are gone.
    let library = body.len() >= 256 && catalog(said);
    if body.len() <= MAX_INFLATED && (library || (body.len() >= 512 && states && playback(said))) {
        let mut compressed = miniz_oxide::deflate::compress_to_vec_zlib(&body, 1);
        // Above 32 KiB a minute's 4 MiB allowance fits fewer than 128 pages.
        // Try harder only on those catalog messages. Short and repetitive
        // pages can grow at higher levels, and playback must stay cheap.
        if library && compressed.len() > 32 * 1024 {
            let smaller = miniz_oxide::deflate::compress_to_vec_zlib(&body, 3);
            if smaller.len() < compressed.len() { compressed = smaller }
        }
        if compressed.len() < body.len() {
            flags |= DEFLATED;
            body = compressed;
        }
    }
    let mut frame = Vec::with_capacity(42 + body.len());
    frame.extend_from_slice(&[TAG, flags]);
    frame.extend_from_slice(&live.sequence.to_be_bytes());
    frame.extend_from_slice(&live.sender);
    if let Some(target) = live.target {
        frame.extend_from_slice(&target);
    }
    frame.extend_from_slice(&body);
    Some(frame)
}

fn header(bytes: &[u8]) -> Option<(Live, u8, &[u8])> {
    let &[TAG, flags, ..] = bytes else { return None };
    if flags & !(DIRECTED | DEFLATED) != 0 || bytes.len() > PARTS_MOST {
        return None;
    }
    let sequence = u64::from_be_bytes(bytes.get(2..10)?.try_into().ok()?);
    let sender = bytes.get(10..26)?.try_into().ok()?;
    let target = if flags & DIRECTED != 0 { Some(bytes.get(26..42)?.try_into().ok()?) } else { None };
    Some((Live { sender, target, sequence }, flags, &bytes[if target.is_some() { 42 } else { 26 }..]))
}

fn decode(flags: u8, bytes: &[u8]) -> Option<Said> {
    let unpacked;
    let body = if flags & DEFLATED == 0 {
        bytes
    } else {
        unpacked = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(bytes, MAX_INFLATED).ok()?;
        &unpacked
    };
    let mut reader = rmp_serde::Deserializer::new(Cursor::new(body));
    reader.set_max_depth(64);
    let said = Said::deserialize(&mut reader).ok()?;
    (reader.position() == body.len() as u64 && (flags & DEFLATED == 0 || catalog(&said) || playback(&said))).then_some(said)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_truncated_headers_trailing_data_and_oversized_inflation() {
        let live = Live { sender: [1; 16], target: Some([2; 16]), sequence: 17 };
        let mut frame = encode(&Said::Bye, &live, true).unwrap();
        for end in 0..frame.len() {
            assert!(header(&frame[..end]).and_then(|(_, flags, bytes)| decode(flags, bytes)).is_none());
        }
        frame.push(0);
        let (_, flags, body) = header(&frame).unwrap();
        assert!(decode(flags, body).is_none());
        frame[1] |= 0x80;
        assert!(header(&frame).is_none());
        let oversized = Said::Remote { playing: None, profile: "x".into(), message: serde_json::json!({"t":"catalogPage","data":"x".repeat(MAX_INFLATED)}) };
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&rmp_serde::to_vec_named(&oversized).unwrap(), 1);
        assert!(decode(DEFLATED, &compressed).is_none());
    }

    /// A playback state is compressed only for devices that said they inflate it, and never with a jam's
    /// share addresses in it; anything else compressed is refused.
    #[test]
    fn compresses_a_playback_state_only_for_who_inflates_it_and_never_a_jam() {
        let live = Live { sender: [1; 16], target: None, sequence: 3 };
        let entries: Vec<_> = (0..50).map(|n| serde_json::json!({"id": format!("tr-{n}"), "title": "a song", "album": "an album"})).collect();
        let here = |jam: serde_json::Value| Said::Remote {
            playing: None,
            profile: "p".into(),
            message: serde_json::json!({"t": "here", "member": {"id": "m", "state": {"seq": 1, "entries": entries, "jam": jam}}}),
        };
        let deflated = |frame: &[u8]| header(frame).unwrap().1 & DEFLATED != 0;
        let state = here(serde_json::Value::Null);
        let frame = encode(&state, &live, true).unwrap();
        assert!(deflated(&frame));
        let (_, flags, body) = header(&frame).unwrap();
        assert_eq!(decode(flags, body), Some(state.clone()));
        assert!(!deflated(&encode(&state, &live, false).unwrap()), "an older device gets it whole");
        let jam = here(serde_json::json!({"music": {"shared": [{"index": 0, "state": {"t": "ready", "url": "https://music.example/share/secret"}}]}}));
        assert!(!deflated(&encode(&jam, &live, true).unwrap()), "a jam's share addresses stay out");
        let other = Said::Remote { playing: None, profile: "p".into(), message: serde_json::json!({"t": "event", "body": {"t": "command"}}) };
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&rmp_serde::to_vec_named(&other).unwrap(), 1);
        assert!(decode(DEFLATED, &compressed).is_none());
    }
}
