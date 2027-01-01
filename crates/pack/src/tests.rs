use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Deserialize, Serialize, PartialEq)]
struct Saved {
    id: u64,
    name: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq)]
enum Action {
    Pause,
    Seek(u32),
    Jump(i64, bool),
    Play { song: Saved },
}

#[test]
fn existing_named_and_positional_records_keep_their_bytes() {
    let v = Saved { id: 256, name: "音".into() };
    let named = b"\x82\xa2id\xcd\x01\x00\xa4name\xa3\xe9\x9f\xb3";
    let sequence = b"\x92\xcd\x01\x00\xa3\xe9\x9f\xb3";
    assert_eq!(to_vec_named(&v).unwrap(), named);
    assert_eq!(to_vec(&v).unwrap(), sequence);
    assert_eq!(from_slice::<Saved>(named).unwrap(), v);
    assert_eq!(from_slice::<Saved>(sequence).unwrap(), v);
    let actions = [Action::Pause, Action::Seek(140), Action::Jump(-33, true), Action::Play { song: v }];
    for bytes in [to_vec(&actions).unwrap(), to_vec_named(&actions).unwrap()] {
        assert_eq!(from_slice::<Vec<Action>>(&bytes).unwrap(), actions);
        for end in 0..bytes.len() {
            assert!(from_slice::<Vec<Action>>(&bytes[..end]).is_err());
        }
    }
}

#[test]
fn markers_at_each_integer_width() {
    for v in [0, 127, 128, 255, 256, 65535, 65536, u32::MAX as u64, u32::MAX as u64 + 1, u64::MAX] {
        assert_eq!(from_slice::<u64>(&to_vec(&v).unwrap()).unwrap(), v);
    }
    for v in [i64::MIN, i32::MIN as i64 - 1, i32::MIN as i64, -32769, -32768, -129, -128, -33, -32, -1, 0, i64::MAX] {
        assert_eq!(from_slice::<i64>(&to_vec(&v).unwrap()).unwrap(), v);
    }
    assert!(from_slice::<u8>(&[0xcd, 1, 0]).is_err());
    assert!(from_slice::<u32>(&[0xff]).is_err());
    let tuple = (i128::MIN, u128::MAX, 0.5f32, -2.5f64);
    assert_eq!(from_slice::<(i128, u128, f32, f64)>(&to_vec(&tuple).unwrap()).unwrap(), tuple);
}

#[test]
fn a_concatenated_frame_borrows_its_tail_and_checks_its_end() {
    let raw = b"\xa5Pause\xc4\x03\x00\xc1\xff";
    let mut de = Deserializer::new(raw);
    assert_eq!(Action::deserialize(&mut de).unwrap(), Action::Pause);
    assert!(!de.is_empty());
    let bytes = <&[u8]>::deserialize(&mut de).unwrap();
    assert_eq!(bytes, &raw[8..]);
    assert!(core::ptr::eq(bytes, &raw[8..]));
    assert!(de.is_empty());
    assert!(<&[u8]>::deserialize(&mut de).is_err());
}

#[test]
fn ignore_an_unknown_nested_field_but_reject_bad_lengths_and_depth() {
    let known = b"\xa2id\x01\xa4name\xa1n";
    let complete = [b"\x83\xa1x\x91\x81\x00\xd4\x01\x01".as_slice(), known].concat();
    assert_eq!(from_slice::<Saved>(&complete).unwrap(), Saved { id: 1, name: "n".into() });
    for value in [b"\xdd\xff\xff\xff\xff".as_slice(), b"\xdf\xff\xff\xff\xff", b"\xdb\xff\xff\xff\xff", b"\xc6\xff\xff\xff\xff", b"\xc1", b"\xd4\x01"]
    {
        let row = [b"\x83".as_slice(), known, b"\xa1x", value].concat();
        assert!(from_slice::<Saved>(&row).is_err());
    }
    let mut de = Deserializer::new(&complete);
    de.set_max_depth(3);
    assert!(Saved::deserialize(&mut de).is_err());
    let input = to_vec(&vec![vec![0u8]; 500]).unwrap();
    let mut de = Deserializer::new(&input);
    de.set_max_depth(3);
    assert_eq!(Vec::<Vec<u8>>::deserialize(&mut de).unwrap().len(), 500);
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
struct Blobs {
    #[serde(serialize_with = "binary::map", deserialize_with = "binary::read_map")]
    values: BTreeMap<String, Vec<u8>>,
    #[serde(serialize_with = "binary::pairs", deserialize_with = "binary::read_pairs")]
    files: Vec<(String, Vec<u8>)>,
    #[serde(serialize_with = "binary::optional", deserialize_with = "binary::read_optional")]
    item: Option<Vec<u8>>,
}

#[test]
fn large_binary_values_and_older_byte_arrays_decode_to_the_same_data() {
    for n in [0, 1, 255, 256, 65535, 65536] {
        let row = Blobs {
            values: BTreeMap::from([("id".into(), vec![0xc1; n])]),
            files: vec![("picture".into(), vec![0xff; n])],
            item: Some(vec![0xc0; n]),
        };
        let bytes = to_vec_named(&row).unwrap();
        assert!(bytes.len() <= 3 * n + 60);
        assert_eq!(from_slice::<Blobs>(&bytes).unwrap(), row);
        let arrays = to_vec(&(&row.values, &row.files, &row.item)).unwrap();
        assert_eq!(from_slice::<Blobs>(&arrays).unwrap(), row);
    }
    assert_eq!(from_slice::<Vec<u8>>(&[0x92, 0, 0xcc, 255]).unwrap(), [0, 255]);
    assert_eq!(from_slice::<Vec<u8>>(&[0xc4, 2, 0, 255]).unwrap(), [0, 255]);
    assert!(from_slice::<[u8; 2]>(&[0xc4, 3, 1, 2, 3]).is_err());
    // Text (even malformed UTF-8), out-of-range numbers and truncated blobs are not bytes.
    for value in [b"\xa1x".as_slice(), b"\xa1\xff", b"\x91\xff", b"\x91\xcd\x01\x00", b"\xc4\x02x"] {
        let wire = [b"\x93\x80\x90".as_slice(), value].concat();
        assert!(from_slice::<Blobs>(&wire).is_err());
    }
}

#[test]
fn a_failed_budget_check_consumes_no_space_and_stops_before_the_next_field() {
    struct MustNotSerialize;
    impl Serialize for MustNotSerialize {
        fn serialize<S: serde::Serializer>(&self, _: S) -> std::result::Result<S::Ok, S::Error> {
            panic!("already over budget")
        }
    }
    struct UnknownSize;
    impl Serialize for UnknownSize {
        fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
            use serde::ser::SerializeMap;
            let mut fields = s.serialize_map(None)?;
            fields.serialize_entry("too big", &MustNotSerialize)?;
            fields.end()
        }
    }
    let mut n = 2;
    assert!(!fits_named(&mut n, &UnknownSize));
    assert_eq!(n, 2);
    assert!(!fits_named(&mut n, &("big", MustNotSerialize)));
    assert_eq!(n, 2);
    assert!(fits_named(&mut n, &"x"));
    assert_eq!(n, 0);
}

#[test]
fn nested_collections_without_lengths_match_known_lengths_at_each_header_boundary() {
    struct Unknown(usize);
    impl Serialize for Unknown {
        fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
            use serde::ser::SerializeMap;
            let mut fields = s.serialize_map(None)?;
            for i in 0..self.0 {
                fields.serialize_entry(&i, &i)?;
            }
            fields.end()
        }
    }
    struct List(usize);
    impl Serialize for List {
        fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
            s.collect_seq((0..self.0).filter(|_| true))
        }
    }
    for n in [0, 1, 15, 16, 65_535, 65_536] {
        let map: BTreeMap<_, _> = (0..n).map(|i| (i, i)).collect();
        let list: Vec<_> = (0..n).collect();
        let expected = to_vec_named(&(17, &map, &list, 23)).unwrap();
        let streamed = (17, Unknown(n), List(n), 23);
        assert_eq!(to_vec_named(&streamed).unwrap(), expected);
        let mut budget = expected.len() - 1;
        assert!(!fits_named(&mut budget, &streamed));
        assert_eq!(budget, expected.len() - 1);
        budget += 1;
        assert!(fits_named(&mut budget, &streamed));
        assert_eq!(budget, 0);
    }
}
