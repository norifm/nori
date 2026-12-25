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

/// A direct request between paired devices, or its answer; None past `limit` bytes. Small reads, audio range
/// requests and acknowledgments stay out of zlib.
pub fn pack_message(value: &impl Serialize, limit: usize) -> Option<Vec<u8>> {
    // Zero marks a plain payload. A compressed one starts with its zlib header.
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

pub fn unpack_message<T: DeserializeOwned>(bytes: &[u8], limit: usize) -> Option<T> {
    match bytes {
        [0, plain @ ..] if plain.len() <= limit => decode(plain),
        [0x78, ..] => decode(&miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(bytes, limit).ok()?),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_keep_to_their_limit_and_short_ones_are_not_compressed() {
        for value in ["local-12".to_string(), "local-12".repeat(4096)] {
            let size = rmp_serde::to_vec_named(&value).unwrap().len();
            let bytes = pack_message(&value, size).unwrap();
            assert_eq!(bytes[0], if size < 512 { 0 } else { 0x78 });
            assert_eq!(unpack_message(&bytes, size), Some(value.clone()));
            assert!(unpack_message::<String>(&bytes, size - 1).is_none());
            assert!(unpack_message::<String>(&bytes[..bytes.len() / 2], size).is_none());
            assert!(pack_message(&value, size - 1).is_none());
        }
        assert!(unpack_message::<u32>(&[0, 7, 8], 2).is_none());
    }
}
