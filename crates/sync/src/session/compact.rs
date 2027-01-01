//! After the introduction, live messages carry a fixed header so replay checks precede decoding.

use super::{Live, Member, Peer, Said, Session, PARTS_MOST};

/// Distinct from the MessagePack map that starts a versioned envelope.
pub(super) const TAG: u8 = 0xd2;
const DIRECTED: u8 = 1;
const DEFLATED: u8 = 2;
const REMOTE: u8 = 4;
const MAX_INFLATED: usize = 1 << 20;

impl Session {
    pub(super) fn unpack(&self, from: Member, bytes: &[u8]) -> Option<(Live, Said)> {
        let (live, flags, body) = header(bytes)?;
        // Reject replays and misdirected frames before inflating or parsing any fields.
        let Peer::Ready { sender, last } = self.peers.get(&from)? else { return None };
        if *sender != live.sender || live.sequence <= *last || live.target.is_some_and(|t| t != self.connection) {
            return None;
        }
        let said = decode(flags, body)?;
        if said.introduces() {
            return None;
        }
        Some((live, said))
    }
}

fn catalog(said: &Said) -> bool {
    matches!(said, Said::Remote { message, .. } if message.is_library_data())
}

fn playback(said: &Said) -> bool {
    matches!(said, Said::Remote { message, .. } if message.is_playback())
}

fn reply(said: &Said) -> bool {
    matches!(said, Said::Remote { message, .. } if message.is_reply())
}

pub(super) fn encode(said: &Said, live: &Live) -> Option<Vec<u8>> {
    if live.target.is_none() && reply(said) { return None }
    let flags = if live.target.is_some() { DIRECTED } else { 0 };
    let mut frame = Vec::with_capacity(128);
    frame.extend_from_slice(&[TAG, flags]);
    frame.extend_from_slice(&live.sequence.to_be_bytes());
    frame.extend_from_slice(&live.sender);
    if let Some(target) = live.target {
        frame.extend_from_slice(&target);
    }
    let head = frame.len();
    if let Said::Remote { profile, playing, message } = said {
        frame[1] |= REMOTE;
        nori_pack::write_named(&mut frame, &(profile, playing, message)).ok()?;
    } else {
        nori_pack::write_named(&mut frame, said).ok()?;
    }
    let body = &frame[head..];
    // Never mix profile credentials, keys or tokens into the compression context.
    // A shelf of a dozen short titles fits below 512 bytes once empty tags are gone.
    let library = body.len() >= 256 && catalog(said);
    if body.len() <= MAX_INFLATED && (library || (body.len() >= 512 && playback(said))) {
        let mut compressed = miniz_oxide::deflate::compress_to_vec_zlib(body, 1);
        // Above 32 KiB a minute's 4 MiB allowance fits fewer than 128 pages.
        // Try harder only on those catalog messages. Short and repetitive
        // pages can grow at higher levels, and playback must stay cheap.
        if library && compressed.len() > 32 * 1024 {
            let smaller = miniz_oxide::deflate::compress_to_vec_zlib(body, 3);
            if smaller.len() < compressed.len() { compressed = smaller }
        }
        if compressed.len() < body.len() {
            frame[1] |= DEFLATED;
            frame.truncate(head);
            frame.extend_from_slice(&compressed);
        }
    }
    Some(frame)
}

fn header(bytes: &[u8]) -> Option<(Live, u8, &[u8])> {
    let &[TAG, flags, ..] = bytes else { return None };
    if flags & !(DIRECTED | DEFLATED | REMOTE) != 0 || bytes.len() > PARTS_MOST {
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
    let said = if flags & REMOTE != 0 {
        let (profile, playing, message) = crate::packed::decode(body)?;
        Said::Remote { profile, playing, message }
    } else {
        crate::packed::decode(body)?
    };
    if flags & DIRECTED == 0 && reply(&said) { return None }
    (flags & DEFLATED == 0 || catalog(&said) || playback(&said)).then_some(said)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_remote::wire::{packed::GroupMessage, GroupSaid, HostPage};

    #[test]
    fn rejects_truncated_headers_trailing_data_and_oversized_inflation() {
        let live = Live { sender: [1; 16], target: Some([2; 16]), sequence: 17 };
        let mut frame = encode(&Said::Bye, &live).unwrap();
        for end in 0..frame.len() {
            assert!(header(&frame[..end]).and_then(|(_, flags, bytes)| decode(flags, bytes)).is_none());
        }
        frame.push(0);
        let (_, flags, body) = header(&frame).unwrap();
        assert!(decode(flags, body).is_none());
        frame[1] |= 0x80;
        assert!(header(&frame).is_none());
        let oversized = Said::Remote { playing: None, profile: "x".into(), message: GroupSaid::Gone { id: "x".repeat(MAX_INFLATED), instance: None }.message().unwrap() };
        let frame = encode(&oversized, &live).unwrap();
        let (_, flags, body) = header(&frame).unwrap();
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(body, 1);
        assert!(decode(flags | DEFLATED, &compressed).is_none());
    }

    #[test]
    fn catalog_pages_are_directed_and_bounded_before_and_after_compression() {
        const LIMIT: usize = 512 << 10;
        let reply = |size| GroupMessage::catalog(7, HostPage::Songs {
            songs: vec![nori_model::Song { title: "x".repeat(size), ..Default::default() }],
        });
        assert!(reply(LIMIT).is_none());
        let said = Said::Remote { profile: "a".into(), playing: None, message: reply(1024).unwrap() };
        let live = Live { sender: [1; 16], target: None, sequence: 1 };
        assert!(encode(&said, &live).is_none());
        let frame = encode(&said, &Live { target: Some([2; 16]), ..live }).unwrap();
        let (_, flags, body) = header(&frame).unwrap();
        assert!(decode(flags & !DIRECTED, body).is_none());
        assert!(decode(flags & !REMOTE, body).is_none());
        assert_eq!(decode(flags, body), Some(said));

        #[derive(serde::Serialize)]
        struct Blob<'a>(#[serde(serialize_with = "crate::pairing::binary")] &'a [u8]);
        let mut bytes = vec![0; LIMIT + 1];
        bytes[0] = 4; // Catalog reply.
        for size in [0, LIMIT, LIMIT + 1] {
            let frame = ("a", None::<bool>, Blob(&bytes[..size]));
            let body = nori_pack::to_vec_named(&frame).unwrap();
            let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&body, 1);
            let flags = DIRECTED | REMOTE;
            for got in [decode(flags, &body), decode(flags | DEFLATED, &compressed)] {
                assert_eq!(got.is_some(), size == LIMIT);
                if let Some(Said::Remote { message, .. }) = got {
                    assert!(message.read().is_none(), "the outer frame never interprets the inner bytes");
                }
            }
        }
    }

    /// A playback state is compressed, but never with a jam's share addresses in it; anything else compressed
    /// is refused.
    #[test]
    fn compresses_a_playback_state_and_never_a_jam() {
        let live = Live { sender: [1; 16], target: None, sequence: 3 };
        use nori_remote::wire::{DeviceState, Entry, Member};
        let here = |jam| {
            let entries = (0..50).map(|n| Entry::of(n, 0, &nori_model::Song {
                id: format!("tr-{n}"), title: "a song".into(), album: "an album".into(), ..Default::default()
            }, None)).collect();
            let state = DeviceState { seq: 1, entries, jam, ..Default::default() };
            let member = Box::new(Member { id: "m".into(), state: Some(state), ..Default::default() });
            let message = GroupSaid::Here { member, ask: false, instance: None, catalogs: vec![] }.message().unwrap();
            Said::Remote { playing: None, profile: "p".into(), message }
        };
        let deflated = |frame: &[u8]| header(frame).unwrap().1 & DEFLATED != 0;
        let state = here(None);
        let frame = encode(&state, &live).unwrap();
        assert!(deflated(&frame));
        let (_, flags, body) = header(&frame).unwrap();
        assert_eq!(decode(flags, body), Some(state.clone()));
        let jam = here(Some(serde_json::from_str(r#"{"music":{"shared":[{"index":0,"state":{"t":"ready","url":"https://music.example/share/secret"}}]}}"#).unwrap()));
        assert!(!deflated(&encode(&jam, &live).unwrap()), "a jam's share addresses stay out");
        let other = Said::Remote { playing: None, profile: "p".into(), message: GroupSaid::Gone { id: "m".into(), instance: None }.message().unwrap() };
        let frame = encode(&other, &live).unwrap();
        let (_, flags, body) = header(&frame).unwrap();
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(body, 1);
        assert!(decode(flags | DEFLATED, &compressed).is_none());
    }
}
