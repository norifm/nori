//! Send blobs as a single binary value. Explicit adapters keep lists of numeric
//! data and fixed-size arrays unambiguous. Both forms decode to Vec<u8>.

use serde::{
    de::{MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer, Serialize, Serializer,
};
use std::collections::BTreeMap;

struct Blob<'a>(&'a [u8]);

impl Serialize for Blob<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0.is_empty() || serializer.is_human_readable() {
            self.0.serialize(serializer)
        } else {
            serializer.serialize_bytes(self.0)
        }
    }
}

pub fn map<S: Serializer>(values: &BTreeMap<String, Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
    s.collect_map(values.iter().map(|(key, value)| (key, Blob(value))))
}

pub fn pairs<S: Serializer>(values: &[(String, Vec<u8>)], s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq(values.iter().map(|(key, value)| (key, Blob(value))))
}

pub fn optional<S: Serializer>(value: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
    value.as_deref().map(Blob).serialize(s)
}

struct OwnedBlob(Vec<u8>);

impl<'de> Deserialize<'de> for OwnedBlob {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            return Vec::deserialize(d).map(Self);
        }

        struct Bytes;
        impl<'de> Visitor<'de> for Bytes {
            type Value = OwnedBlob;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("binary data or an array of bytes")
            }

            fn visit_bytes<E>(self, bytes: &[u8]) -> Result<OwnedBlob, E> {
                Ok(OwnedBlob(bytes.to_vec()))
            }

            fn visit_byte_buf<E>(self, bytes: Vec<u8>) -> Result<OwnedBlob, E> {
                Ok(OwnedBlob(bytes))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<OwnedBlob, A::Error> {
                Vec::deserialize(serde::de::value::SeqAccessDeserializer::new(seq)).map(OwnedBlob)
            }
        }
        d.deserialize_byte_buf(Bytes)
    }
}

pub fn read_map<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, Vec<u8>>, D::Error> {
    struct Values;
    impl<'de> Visitor<'de> for Values {
        type Value = BTreeMap<String, Vec<u8>>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map of byte buffers")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Self::Value, A::Error> {
            let mut values = BTreeMap::new();
            while let Some((key, OwnedBlob(bytes))) = entries.next_entry()? {
                values.insert(key, bytes);
            }
            Ok(values)
        }
    }
    d.deserialize_map(Values)
}

pub fn read_pairs<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<(String, Vec<u8>)>, D::Error> {
    let pairs = Vec::<(String, OwnedBlob)>::deserialize(d)?;
    Ok(pairs.into_iter().map(|(key, blob)| (key, blob.0)).collect())
}

pub fn read_optional<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
    Ok(Option::<OwnedBlob>::deserialize(d)?.map(|blob| blob.0))
}
