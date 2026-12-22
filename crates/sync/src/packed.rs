//! Named MessagePack for jam state and direct requests between paired devices.

use serde::{de::DeserializeOwned, Serialize};

/// The most a packed jam state may grow to when unpacked.
const STATE_UNPACKED_MOST: usize = 1 << 20;

/// A jam's state as the guests that read it packed are sent it: MessagePack with its fields named (a
/// field left out reads as its default), compressed. Every guest let in reads the whole state, so
/// compressing it tells none of them more.
pub fn pack_state<T: Serialize>(state: &T) -> Option<Vec<u8>> {
    let plain = rmp_serde::to_vec_named(state).ok()?;
    (plain.len() <= STATE_UNPACKED_MOST).then(|| miniz_oxide::deflate::compress_to_vec_zlib(&plain, 1))
}

pub fn unpack_state<T: DeserializeOwned>(packed: &[u8]) -> Option<T> {
    let plain = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(packed, STATE_UNPACKED_MOST).ok()?;
    decode(&plain)
}

fn decode<T: DeserializeOwned>(plain: &[u8]) -> Option<T> {
    let mut reader = rmp_serde::Deserializer::new(std::io::Cursor::new(plain));
    reader.set_max_depth(64);
    let state = T::deserialize(&mut reader).ok()?;
    (reader.position() == plain.len() as u64).then_some(state)
}

/// The original door speaks JSON. New doors accept named MessagePack and answer
/// in kind. Keep small reads, audio range requests and acknowledgments out of zlib.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LibraryFormat { Original, Packed }

impl LibraryFormat {
    pub fn encode(self, value: &impl Serialize, limit: usize) -> Option<Vec<u8>> {
        if self == Self::Original {
            let bytes = serde_json::to_vec(value).ok()?;
            return (bytes.len() <= limit).then_some(bytes);
        }
        // Zero marks a plain payload. Compressed pages keep their existing zlib header.
        let mut bytes = vec![0];
        value.serialize(&mut rmp_serde::Serializer::new(&mut bytes).with_struct_map()).ok()?;
        let plain = &bytes[1..];
        if plain.len() > limit { return None }
        if plain.len() >= 512 {
            let compressed = miniz_oxide::deflate::compress_to_vec_zlib(plain, 1);
            if compressed.len() < bytes.len() { return Some(compressed) }
        }
        Some(bytes)
    }

    pub fn read<T: DeserializeOwned>(bytes: &[u8], limit: usize) -> Option<(Self, T)> {
        let value = match bytes {
            [0, plain @ ..] if plain.len() <= limit => decode(plain)?,
            [0x78, ..] => decode(&miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(bytes, limit).ok()?)?,
            _ if bytes.len() <= limit => return Some((Self::Original, serde_json::from_slice(bytes).ok()?)),
            _ => return None,
        };
        Some((Self::Packed, value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_formats_use_the_original_limits_and_skip_compressing_short_messages() {
        for value in ["local-12".to_string(), "local-12".repeat(4096)] {
            let size = rmp_serde::to_vec_named(&value).unwrap().len();
            let bytes = LibraryFormat::Packed.encode(&value, size).unwrap();
            assert_eq!(bytes[0], if size < 512 { 0 } else { 0x78 });
            assert_eq!(LibraryFormat::read::<String>(&bytes, size), Some((LibraryFormat::Packed, value.clone())));
            assert!(LibraryFormat::read::<String>(&bytes, size - 1).is_none());
            assert!(LibraryFormat::read::<String>(&bytes[..bytes.len() / 2], size).is_none());
            assert!(LibraryFormat::Packed.encode(&value, size - 1).is_none());
            let legacy = LibraryFormat::Original.encode(&value, value.len() + 2).unwrap();
            assert_eq!(serde_json::to_vec(&value).unwrap(), legacy);
            assert!(LibraryFormat::read::<String>(&legacy, legacy.len() - 1).is_none());
            assert_eq!(LibraryFormat::read::<String>(&pack_state(&value).unwrap(), size), Some((LibraryFormat::Packed, value)));
        }
        assert!(LibraryFormat::read::<u32>(&[0, 7, 8], 2).is_none());
    }
}
