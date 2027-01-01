//! Streaming MessagePack encoding for Nori's wire and storage formats.
use crate::{Error, Result};
use serde::ser::{self, Serialize, Serializer as _};

/// Append a record to an existing frame.
pub fn write_named<T: Serialize + ?Sized>(out: &mut Vec<u8>, value: &T) -> Result {
    value.serialize(&mut Serializer::new(out).with_struct_map())
}

/// Charge a named record to the remaining byte budget. Stop on the first write
/// past the limit. A rejected record does not consume any of the budget.
pub fn fits_named<T: Serialize + ?Sized>(budget: &mut usize, value: &T) -> bool {
    let mut left = *budget;
    if value.serialize(&mut Serializer { out: Output::Budget(&mut left), named: true }).is_err() {
        return false;
    }
    *budget = left;
    true
}

pub fn to_vec<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(128);
    value.serialize(&mut Serializer::new(&mut out))?;
    Ok(out)
}

pub fn to_vec_named<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(128);
    value.serialize(&mut Serializer::new(&mut out).with_struct_map())?;
    Ok(out)
}

// Keep a single Serde implementation for both the counting writer and Vec.
enum Output<'a> {
    Vec(&'a mut Vec<u8>),
    Budget(&'a mut usize),
}

pub struct Serializer<'a> {
    out: Output<'a>,
    named: bool,
}

#[derive(Clone, Copy)]
enum Kind {
    Array,
    Map,
    String,
    Binary,
}

impl<'a> Serializer<'a> {
    pub fn new(out: &'a mut Vec<u8>) -> Self {
        Self { out: Output::Vec(out), named: false }
    }
    pub fn with_struct_map(mut self) -> Self {
        self.named = true;
        self
    }

    fn put(&mut self, data: &[u8]) -> Result {
        match &mut self.out {
            Output::Vec(v) => {
                v.extend_from_slice(data);
                Ok(())
            }
            Output::Budget(left) => {
                **left = left.checked_sub(data.len()).ok_or_else(too_long)?;
                Ok(())
            }
        }
    }

    fn tagged(&mut self, tag: u8, data: &[u8]) -> Result {
        self.put(&[tag])?;
        self.put(data)
    }

    fn header(&mut self, kind: Kind, len: usize) -> Result {
        let n = u32::try_from(len).map_err(|_| <Error as ser::Error>::custom("MessagePack length exceeds u32"))?;
        let tag16 = match kind {
            Kind::Array if n < 16 => return self.put(&[0x90 | n as u8]),
            Kind::Map if n < 16 => return self.put(&[0x80 | n as u8]),
            Kind::String if n < 32 => return self.put(&[0xa0 | n as u8]),
            Kind::String if n < 256 => return self.put(&[0xd9, n as u8]),
            Kind::Binary if n < 256 => return self.put(&[0xc4, n as u8]),
            Kind::Array => 0xdc,
            Kind::Map => 0xde,
            Kind::String => 0xda,
            Kind::Binary => 0xc5,
        };
        if n <= u16::MAX as u32 {
            self.tagged(tag16, &(n as u16).to_be_bytes())
        } else {
            self.tagged(tag16 + 1, &n.to_be_bytes())
        }
    }

    fn variant(&mut self, name: &str) -> Result {
        self.put(&[0x81])?;
        self.serialize_str(name)
    }

    fn collection(&mut self, kind: Kind, len: Option<usize>) -> Result<Collection<'_, 'a>> {
        self.header(kind, len.unwrap_or(0))?;
        let header = len.is_none().then(|| match &self.out {
            Output::Vec(bytes) => bytes.len() - 1,
            Output::Budget(_) => 0,
        });
        Ok(Collection { parent: self, header, count: 0 })
    }
}

impl<'s, 'a> ser::Serializer for &'s mut Serializer<'a> {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Collection<'s, 'a>;
    type SerializeMap = Collection<'s, 'a>;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    fn is_human_readable(&self) -> bool {
        false
    }
    fn serialize_bool(self, v: bool) -> Result {
        self.put(&[if v { 0xc3 } else { 0xc2 }])
    }
    fn serialize_i8(self, v: i8) -> Result {
        self.serialize_i64(v.into())
    }
    fn serialize_i16(self, v: i16) -> Result {
        self.serialize_i64(v.into())
    }
    fn serialize_i32(self, v: i32) -> Result {
        self.serialize_i64(v.into())
    }
    fn serialize_i64(self, v: i64) -> Result {
        match v {
            0.. => self.serialize_u64(v as u64),
            -32..=-1 => self.put(&[v as u8]),
            -128..=-33 => self.put(&[0xd0, v as u8]),
            -32768..=-129 => self.tagged(0xd1, &(v as i16).to_be_bytes()),
            -2147483648..=-32769 => self.tagged(0xd2, &(v as i32).to_be_bytes()),
            _ => self.tagged(0xd3, &v.to_be_bytes()),
        }
    }
    fn serialize_i128(self, v: i128) -> Result {
        self.serialize_bytes(&v.to_be_bytes())
    }
    fn serialize_u8(self, v: u8) -> Result {
        self.serialize_u64(v.into())
    }
    fn serialize_u16(self, v: u16) -> Result {
        self.serialize_u64(v.into())
    }
    fn serialize_u32(self, v: u32) -> Result {
        self.serialize_u64(v.into())
    }
    fn serialize_u64(self, v: u64) -> Result {
        match v {
            ..=127 => self.put(&[v as u8]),
            128..=255 => self.put(&[0xcc, v as u8]),
            256..=65535 => self.tagged(0xcd, &(v as u16).to_be_bytes()),
            65536..=4294967295 => self.tagged(0xce, &(v as u32).to_be_bytes()),
            _ => self.tagged(0xcf, &v.to_be_bytes()),
        }
    }
    fn serialize_u128(self, v: u128) -> Result {
        self.serialize_bytes(&v.to_be_bytes())
    }
    fn serialize_f32(self, v: f32) -> Result {
        self.tagged(0xca, &v.to_be_bytes())
    }
    fn serialize_f64(self, v: f64) -> Result {
        self.tagged(0xcb, &v.to_be_bytes())
    }
    fn serialize_char(self, v: char) -> Result {
        self.serialize_str(v.encode_utf8(&mut [0; 4]))
    }
    fn serialize_str(self, v: &str) -> Result {
        self.header(Kind::String, v.len())?;
        self.put(v.as_bytes())
    }
    fn serialize_bytes(self, v: &[u8]) -> Result {
        self.header(Kind::Binary, v.len())?;
        self.put(v)
    }
    fn serialize_none(self) -> Result {
        self.serialize_unit()
    }
    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result {
        v.serialize(self)
    }
    fn serialize_unit(self) -> Result {
        self.put(&[0xc0])
    }
    fn serialize_unit_struct(self, _: &'static str) -> Result {
        self.put(&[0x90])
    }
    fn serialize_unit_variant(self, _: &'static str, _: u32, name: &'static str) -> Result {
        self.serialize_str(name)
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &'static str, v: &T) -> Result {
        v.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(self, _: &'static str, _: u32, name: &'static str, v: &T) -> Result {
        self.variant(name)?;
        v.serialize(self)
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Self::SerializeSeq> {
        self.collection(Kind::Array, len)
    }
    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap> {
        self.collection(Kind::Map, len)
    }
    fn serialize_tuple(self, len: usize) -> Result<Self> {
        self.header(Kind::Array, len)?;
        Ok(self)
    }
    fn serialize_tuple_struct(self, _: &'static str, len: usize) -> Result<Self> {
        self.serialize_tuple(len)
    }
    fn serialize_tuple_variant(self, _: &'static str, _: u32, name: &'static str, len: usize) -> Result<Self> {
        self.variant(name)?;
        self.serialize_tuple(len)
    }
    fn serialize_struct(self, _: &'static str, len: usize) -> Result<Self> {
        self.header(if self.named { Kind::Map } else { Kind::Array }, len)?;
        Ok(self)
    }
    fn serialize_struct_variant(self, ty: &'static str, _: u32, name: &'static str, len: usize) -> Result<Self> {
        self.variant(name)?;
        self.serialize_struct(ty, len)
    }

    fn collect_seq<I: IntoIterator>(self, iter: I) -> Result
    where
        I::Item: Serialize,
    {
        let mut iter = iter.into_iter();
        let (lo, hi) = iter.size_hint();
        if hi != Some(lo) {
            let mut seq = self.serialize_seq(None)?;
            for item in iter {
                seq.item(&item)?;
            }
            return seq.finish();
        }
        self.header(Kind::Array, lo)?;
        iter.try_for_each(|item| item.serialize(&mut *self))
    }
}

#[cold]
fn too_long() -> Error {
    Error("record exceeds the byte limit".into())
}

// A flattened record or a filtered iterator doesn't know its length yet.
// Reserve one byte and write straight to the parent, including for a byte budget.
pub struct Collection<'s, 'a> {
    parent: &'s mut Serializer<'a>,
    header: Option<usize>,
    count: usize,
}

impl Collection<'_, '_> {
    fn item<T: Serialize + ?Sized>(&mut self, v: &T) -> Result {
        if let Some(at) = self.header {
            self.count = self.count.checked_add(1).ok_or_else(too_long)?;
            // Each larger count needs two more bytes. Charge them before the
            // next item, so a size check never buffers or visits the remainder.
            if matches!(self.count, 16 | 65_536) {
                self.parent.put(&[0, 0])?;
                if let Output::Vec(bytes) = &mut self.parent.out {
                    bytes[at + 1..].rotate_right(2);
                }
            }
        }
        v.serialize(&mut *self.parent)
    }

    fn finish(self) -> Result {
        let Some(at) = self.header else { return Ok(()) };
        let n = u32::try_from(self.count).map_err(|_| too_long())?;
        if let Output::Vec(bytes) = &mut self.parent.out {
            let map = bytes[at] == 0x80;
            match n {
                0..=15 => bytes[at] |= n as u8,
                16..=65_535 => {
                    bytes[at] = if map { 0xde } else { 0xdc };
                    bytes[at + 1..at + 3].copy_from_slice(&(n as u16).to_be_bytes());
                }
                _ => {
                    bytes[at] = if map { 0xdf } else { 0xdd };
                    bytes[at + 1..at + 5].copy_from_slice(&n.to_be_bytes());
                }
            }
        }
        Ok(())
    }
}

impl ser::SerializeSeq for Collection<'_, '_> {
    type Ok = ();
    type Error = Error;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, v: &T) -> Result {
        self.item(v)
    }
    fn end(self) -> Result {
        self.finish()
    }
}

impl ser::SerializeMap for Collection<'_, '_> {
    type Ok = ();
    type Error = Error;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, v: &T) -> Result {
        self.item(v)
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, v: &T) -> Result {
        v.serialize(&mut *self.parent)
    }
    fn end(self) -> Result {
        self.finish()
    }
}

macro_rules! compound {
    ($trait:ident, $method:ident $(, $key:ident)?) => {
        impl ser::$trait for &mut Serializer<'_> {
            type Ok = ();
            type Error = Error;
            fn $method<T: Serialize + ?Sized>(&mut self, $($key: &'static str,)? v: &T) -> Result {
                $(if self.named { self.serialize_str($key)?; })?
                v.serialize(&mut **self)
            }
            fn end(self) -> Result { Ok(()) }
        }
    };
}
compound!(SerializeTuple, serialize_element);
compound!(SerializeTupleStruct, serialize_field);
compound!(SerializeTupleVariant, serialize_field);
compound!(SerializeStruct, serialize_field, key);
compound!(SerializeStructVariant, serialize_field, key);
