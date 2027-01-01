//! MessagePack for the large wire types. Keep the concrete encoders and decoders here so clients
//! can reuse them without compiling a new visitor for each field of every message and page.

use super::{GroupSaid, HostPage, JamSaid};
use serde::Deserialize;

/// Named fields let a message omit defaults. Only state, page fragments, peer offers and grants have a binary tail.
pub fn write_message(said: &JamSaid, tail: &[u8]) -> Option<Vec<u8>> {
    let mut plain = Vec::with_capacity(128 + tail.len());
    nori_pack::write_named(&mut plain, said).ok()?;
    if !tail.is_empty() {
        serde::Serializer::serialize_bytes(&mut nori_pack::Serializer::new(&mut plain), tail).ok()?;
    }
    Some(plain)
}

pub fn jam_message(plain: &[u8]) -> Option<(JamSaid, &[u8])> {
    let mut reader = nori_pack::Deserializer::new(plain);
    reader.set_max_depth(64);
    let said = JamSaid::deserialize(&mut reader).ok()?;
    let tail: &[u8] = match said {
        JamSaid::Members { .. } | JamSaid::PagePart { .. } | JamSaid::PeerOffer { .. } => <&[u8]>::deserialize(&mut reader).ok().filter(|b| !b.is_empty())?,
        // Without bytes, the host refused.
        JamSaid::Audio { .. } | JamSaid::Account { .. } if !reader.is_empty() => <&[u8]>::deserialize(&mut reader).ok()?,
        _ => &[],
    };
    reader.is_empty().then_some((said, tail))
}

/// The same named page travels through the LAN door and in a multipart Jam reply.
pub fn write_page(page: &HostPage) -> Result<Vec<u8>, nori_pack::Error> {
    nori_pack::to_vec_named(page)
}

/// A reassembled page must contain exactly one value.
pub fn read_page(bytes: &[u8]) -> Result<HostPage, String> {
    let mut reader = nori_pack::Deserializer::new(bytes);
    reader.set_max_depth(64);
    let page = HostPage::deserialize(&mut reader).map_err(|e| e.to_string())?;
    if !reader.is_empty() {
        return Err("trailing bytes in jam page".into());
    }
    Ok(page)
}

/// A remote message stays packed while sync checks the sender and profile. The
/// first byte tells sync how to route and compress it without parsing a private
/// state, command or library under the session lock.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupMessage(Vec<u8>);

const HERE: u8 = 0;
const EVENT: u8 = 1;
const READ: u8 = 2;
const WRITE: u8 = 3;
const REPLY: u8 = 4;
const LIBRARY: u8 = 5;
const GONE: u8 = 6;
const PLAYBACK: u8 = 0x80;
const REPLY_LIMIT: usize = 512 << 10;

impl GroupSaid {
    // Compressed playback must never include a jam's share addresses.
    fn playback_flag(&self) -> u8 {
        match self {
            Self::Here { member, .. } if member.state.as_ref().is_none_or(|s| s.jam.is_none()) => PLAYBACK,
            Self::Event { body: super::Body::Page { .. }, .. } => PLAYBACK,
            _ => 0,
        }
    }
}

// One definition for both directions. Each field is a complete binary value.
// New field layouts require new tags. Nested records can still omit named fields.
macro_rules! messages {
    ($($tag:ident => $variant:ident { $($field:ident),+ }),+ $(,)?) => {
        impl GroupSaid {
            /// Prepare a message once, before taking the sync lock. A page that
            /// exceeds the allowance is retried with fewer rows by the library.
            pub fn message(&self) -> Result<GroupMessage, nori_pack::Error> {
                let mut bytes = Vec::with_capacity(128);
                match self {
                    $(Self::$variant { $($field),+ } => {
                        bytes.push($tag | self.playback_flag());
                        $(nori_pack::write_named(&mut bytes, $field)?;)+
                    })+
                }
                if bytes[0] == REPLY && bytes.len() > REPLY_LIMIT {
                    return Err(serde::ser::Error::custom("catalog reply too large"));
                }
                Ok(GroupMessage(bytes))
            }
        }

        impl GroupMessage {
            /// Verify the classification against the contents before dispatch.
            pub fn read(&self) -> Option<GroupSaid> {
                let mut reader = nori_pack::Deserializer::new(&self.0[1..]);
                reader.set_max_depth(64);
                let said = match self.0[0] & !PLAYBACK {
                    $($tag => GroupSaid::$variant {
                        $($field: Deserialize::deserialize(&mut reader).ok()?,)+
                    },)+
                    _ => return None,
                };
                (reader.is_empty() && said.playback_flag() == (self.0[0] & PLAYBACK)).then_some(said)
            }
        }
    };
}

messages! {
    HERE => Here { member, ask, instance, catalogs },
    EVENT => Event { from, to, body, at },
    READ => CatalogRead { id, member, read, select },
    WRITE => CatalogWrite { id, member, write },
    REPLY => CatalogPage { id, page },
    LIBRARY => Library { id, instance, catalogs, doors },
    GONE => Gone { id, instance },
}

impl GroupMessage {
    pub fn catalog(id: u64, page: HostPage) -> Option<Self> {
        GroupSaid::CatalogPage { id, page: Some(Box::new(page)) }.message().ok()
    }

    pub fn is_request(&self) -> bool {
        matches!(self.0[0], READ | WRITE)
    }

    pub fn is_reply(&self) -> bool {
        self.0[0] == REPLY
    }

    pub fn is_library_data(&self) -> bool {
        matches!(self.0[0], WRITE | REPLY)
    }

    pub fn is_playback(&self) -> bool {
        self.0[0] & PLAYBACK != 0
    }
}

impl serde::Serialize for GroupMessage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            return Err(serde::ser::Error::custom("a remote message requires a binary frame"));
        }
        serializer.serialize_bytes(&self.0)
    }
}

impl<'de> Deserialize<'de> for GroupMessage {
    fn deserialize<D: serde::Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        let bytes = <&[u8]>::deserialize(reader)?;
        let valid = match bytes.first().copied() {
            Some(REPLY) => bytes.len() <= REPLY_LIMIT,
            Some(HERE | EVENT | READ | WRITE | LIBRARY | GONE) => true,
            Some(tag) => tag == (HERE | PLAYBACK) || tag == (EVENT | PLAYBACK),
            None => false,
        };
        if !valid || bytes.len() < 2 {
            return Err(serde::de::Error::custom("invalid remote message"));
        }
        Ok(Self(bytes.to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nori_model::Song;

    #[test]
    fn charge_the_binary_reply_including_its_header() {
        let page = HostPage::Songs { songs: vec![Song {
            id: "s".into(), title: "x".repeat(2020), duration: 300, track: 12, ..Default::default()
        }.dressed(); 256] };
        let sent = GroupMessage::catalog(5, page.clone()).unwrap();
        assert_eq!(sent.read(), Some(GroupSaid::CatalogPage { id: 5, page: Some(Box::new(page)) }));
        let oversized = HostPage::Songs { songs: vec![Song { title: "x".repeat(REPLY_LIMIT), ..Default::default() }] };
        assert!(GroupMessage::catalog(5, oversized).is_none());
    }

    #[test]
    fn reject_misdirected_or_concatenated_messages() {
        let said = GroupSaid::Gone { id: "d".into(), instance: None };
        let mut msg = said.message().unwrap();
        assert_eq!(msg.read(), Some(said));
        for kind in [PLAYBACK, READ, WRITE, REPLY] {
            msg.0[0] = kind;
            assert_eq!(msg.read(), None);
        }
        msg.0[0] = GONE;
        msg.0.push(0xc0);
        assert_eq!(msg.read(), None);
    }
}
