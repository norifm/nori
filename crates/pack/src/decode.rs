//! Borrowing MessagePack reader for Nori's wire messages and stored records.
//!
//! Parse each header once in non-generic code. A derived struct can have dozens of
//! field visitors. Giving each visitor a copy of the marker parser is expensive.
use crate::{Error, Result};
use serde::{
    de::{self, DeserializeSeed, Visitor},
    Deserialize,
};
use std::str;

#[cold]
fn invalid() -> Error {
    Error("invalid MessagePack value".into())
}
#[cold]
fn short() -> Error {
    Error("truncated MessagePack data".into())
}

/// Read the first value. Protocols requiring an entire frame use [Deserializer::is_empty].
pub fn from_slice<'de, T: Deserialize<'de>>(bytes: &'de [u8]) -> Result<T> {
    T::deserialize(&mut Deserializer::new(bytes))
}

pub struct Deserializer<'de> {
    input: &'de [u8],
    depth: usize,
    raw_bytes: bool,
}

enum Token<'de> {
    Nil,
    Bool(bool),
    Unsigned(u64),
    Signed(i64),
    Float(f32),
    Double(f64),
    Text(&'de [u8]),
    Binary(&'de [u8]),
    Array(usize),
    Map(usize),
    Extension,
}

impl<'de> Deserializer<'de> {
    pub fn new(input: &'de [u8]) -> Self {
        Self { input, depth: 128, raw_bytes: false }
    }
    pub fn is_empty(&self) -> bool {
        self.input.is_empty()
    }
    pub fn set_max_depth(&mut self, depth: usize) {
        self.depth = depth.min(128)
    }

    fn take(&mut self, len: usize) -> Result<&'de [u8]> {
        let (body, rest) = self.input.split_at_checked(len).ok_or_else(short)?;
        self.input = rest;
        Ok(body)
    }

    fn read<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?.try_into().map_err(|_| short())
    }

    fn byte(&mut self) -> Result<u8> {
        let (&first, rest) = self.input.split_first().ok_or_else(short)?;
        self.input = rest;
        Ok(first)
    }

    fn uint(&mut self, m: u8) -> Result<u64> {
        Ok(match m {
            0xcc => self.byte()?.into(),
            0xcd => u16::from_be_bytes(self.read()?).into(),
            0xce => u32::from_be_bytes(self.read()?).into(),
            0xcf => u64::from_be_bytes(self.read()?),
            _ => return Err(invalid()),
        })
    }

    fn token(&mut self) -> Result<Token<'de>> {
        use Token::*;
        let m = self.byte()?;
        if self.raw_bytes {
            return Ok(Unsigned(m.into()));
        }
        Ok(match m {
            0..=0x7f => Unsigned(m.into()),
            0x80..=0x8f => Map(usize::from(m & 15)),
            0x90..=0x9f => Array(usize::from(m & 15)),
            0xa0..=0xbf => Text(self.take(usize::from(m & 31))?),
            0xc0 => Nil,
            0xc1 => return Err(invalid()),
            0xc2 | 0xc3 => Bool(m == 0xc3),
            0xc4..=0xc9 | 0xd4..=0xdf => {
                let n = match m {
                    0xc4 | 0xc7 | 0xd9 => self.byte()? as usize,
                    0xc5 | 0xc8 | 0xda | 0xdc | 0xde => u16::from_be_bytes(self.read()?) as usize,
                    0xd4..=0xd8 => 1 << (m - 0xd4),
                    _ => usize::try_from(u32::from_be_bytes(self.read()?)).map_err(|_| invalid())?,
                };
                match m {
                    0xc4..=0xc6 => Binary(self.take(n)?),
                    0xd9..=0xdb => Text(self.take(n)?),
                    0xdc | 0xdd => Array(n),
                    0xde | 0xdf => Map(n),
                    _ => {
                        // Opaque extensions may occur in fields this Nori version ignores.
                        self.byte()?;
                        self.take(n)?;
                        Extension
                    }
                }
            }
            0xca => Float(f32::from_be_bytes(self.read()?)),
            0xcb => Double(f64::from_be_bytes(self.read()?)),
            0xcc..=0xcf => Unsigned(self.uint(m)?),
            0xd0 => Signed((self.byte()? as i8).into()),
            0xd1 => Signed(i16::from_be_bytes(self.read()?).into()),
            0xd2 => Signed(i32::from_be_bytes(self.read()?).into()),
            0xd3 => Signed(i64::from_be_bytes(self.read()?)),
            0xe0..=0xff => Signed((m as i8).into()),
        })
    }

    fn enter(&mut self, count: usize) -> Result<()> {
        // Each element needs at least one marker. Reject impossible size hints
        // before passing them to a client that might preallocate a large Vec.
        if self.depth <= 1 || count > self.input.len() {
            return Err(invalid());
        }
        self.depth -= 1;
        Ok(())
    }

    fn skip(&mut self) -> Result<()> {
        let n = match self.token()? {
            Token::Array(n) => n,
            Token::Map(n) => n.checked_mul(2).ok_or_else(invalid)?,
            _ => return Ok(()),
        };
        self.enter(n)?;
        for _ in 0..n {
            self.skip()?;
        }
        self.depth += 1;
        Ok(())
    }

    fn integer128(&mut self) -> Result<i128> {
        match self.token()? {
            Token::Signed(v) => Ok(v.into()),
            Token::Unsigned(v) => Ok(v.into()),
            Token::Binary(b) => Ok(i128::from_be_bytes(b.try_into().map_err(|_| invalid())?)),
            _ => Err(invalid()),
        }
    }

    fn container<V: Visitor<'de>>(&mut self, v: V, n: usize, map: bool) -> Result<V::Value> {
        self.enter(if map { n.checked_mul(2).ok_or_else(invalid)? } else { n })?;
        let mut items = Items { de: self, left: n };
        let result = if map { v.visit_map(&mut items) } else { v.visit_seq(&mut items) };
        let left = items.left;
        self.depth += 1;
        let output = result?;
        if left != 0 {
            return Err(invalid());
        }
        Ok(output)
    }

    // Serde's Vec<u8> asks for a sequence, while a borrowed &[u8] asks for bytes.
    fn list<V: Visitor<'de>>(&mut self, v: V, token: Token<'de>) -> Result<V::Value> {
        match token {
            Token::Array(n) => self.container(v, n, false),
            Token::Map(n) => self.container(v, n, true),
            Token::Binary(b) => {
                // Reuse the same Serde access type for binary values and arrays.
                let mut bytes = Deserializer { input: b, depth: self.depth, raw_bytes: true };
                bytes.container(v, b.len(), false)
            }
            Token::Text(b) => v.visit_borrowed_str(str::from_utf8(b).map_err(|_| invalid())?),
            _ => Err(invalid()),
        }
    }
}

struct Items<'a, 'de> {
    de: &'a mut Deserializer<'de>,
    left: usize,
}

impl<'de> de::SeqAccess<'de> for Items<'_, 'de> {
    type Error = Error;
    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        seed.deserialize(&mut *self.de).map(Some)
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.left)
    }
}

impl<'de> de::MapAccess<'de> for Items<'_, 'de> {
    type Error = Error;
    fn next_key_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        de::SeqAccess::next_element_seed(self, seed)
    }
    fn next_value_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<T::Value> {
        seed.deserialize(&mut *self.de)
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.left)
    }
}

struct Variant<'a, 'de> {
    de: &'a mut Deserializer<'de>,
    payload: bool,
}

impl<'de> de::EnumAccess<'de> for Variant<'_, 'de> {
    type Error = Error;
    type Variant = Self;
    fn variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<(T::Value, Self)> {
        Ok((seed.deserialize(&mut *self.de)?, self))
    }
}

impl<'de> de::VariantAccess<'de> for Variant<'_, 'de> {
    type Error = Error;
    fn unit_variant(self) -> Result<()> {
        if self.payload {
            <()>::deserialize(self.de)
        } else {
            Ok(())
        }
    }
    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value> {
        if !self.payload {
            return Err(invalid());
        }
        seed.deserialize(self.de)
    }
    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value> {
        if !self.payload {
            return Err(invalid());
        }
        de::Deserializer::deserialize_tuple(self.de, len, visitor)
    }
    fn struct_variant<V: Visitor<'de>>(self, fields: &'static [&'static str], visitor: V) -> Result<V::Value> {
        if !self.payload {
            return Err(invalid());
        }
        de::Deserializer::deserialize_struct(self.de, "", fields, visitor)
    }
}

impl<'de> de::Deserializer<'de> for &mut Deserializer<'de> {
    type Error = Error;
    fn is_human_readable(&self) -> bool {
        false
    }

    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        match self.token()? {
            Token::Nil => v.visit_unit(),
            Token::Bool(x) => v.visit_bool(x),
            Token::Unsigned(x) => v.visit_u64(x),
            Token::Signed(x) => v.visit_i64(x),
            Token::Float(x) => v.visit_f32(x),
            Token::Double(x) => v.visit_f64(x),
            Token::Text(b) => match str::from_utf8(b) {
                Ok(s) => v.visit_borrowed_str(s),
                Err(_) => v.visit_borrowed_bytes(b),
            },
            Token::Binary(b) => v.visit_borrowed_bytes(b),
            Token::Array(n) => self.container(v, n, false),
            Token::Map(n) => self.container(v, n, true),
            Token::Extension => Err(invalid()),
        }
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        match self.token()? {
            Token::Text(b) | Token::Binary(b) => v.visit_borrowed_bytes(b),
            Token::Unsigned(x) => v.visit_u64(x),
            _ => Err(invalid()),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        if !self.raw_bytes && self.input.first() == Some(&0xc0) {
            self.input = &self.input[1..];
            v.visit_none()
        } else {
            v.visit_some(self)
        }
    }
    fn deserialize_byte_buf<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        // Keep list's strict text validation. deserialize_any treats malformed
        // UTF-8 strings as bytes, which would silently accept a corrupt blob.
        match self.token()? {
            Token::Binary(b) if self.depth > 1 => v.visit_borrowed_bytes(b),
            token => self.list(v, token),
        }
    }
    fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        let token = self.token()?;
        self.list(v, token)
    }
    fn deserialize_struct<V: Visitor<'de>>(self, _: &'static str, _: &'static [&'static str], v: V) -> Result<V::Value> {
        self.deserialize_seq(v)
    }
    fn deserialize_tuple<V: Visitor<'de>>(self, _: usize, v: V) -> Result<V::Value> {
        self.deserialize_seq(v)
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(self, _: &'static str, _: usize, v: V) -> Result<V::Value> {
        self.deserialize_seq(v)
    }
    fn deserialize_enum<V: Visitor<'de>>(self, _: &'static str, _: &'static [&'static str], v: V) -> Result<V::Value> {
        let payload = !self.raw_bytes && matches!(self.input.first(), Some(0x80..=0x8f | 0xde | 0xdf));
        if payload {
            if !matches!(self.token()?, Token::Map(1)) {
                return Err(invalid());
            }
            self.enter(2)?;
        }
        let result = v.visit_enum(Variant { de: self, payload });
        if payload {
            self.depth += 1;
        }
        result
    }
    fn deserialize_unit_struct<V: Visitor<'de>>(self, _: &'static str, v: V) -> Result<V::Value> {
        match self.token()? {
            Token::Nil | Token::Array(0) => v.visit_unit(),
            _ => Err(invalid()),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _: &'static str, v: V) -> Result<V::Value> {
        v.visit_newtype_struct(self)
    }
    // A ticket, play position or sequence number can go straight to its
    // integer visitor. Older records may also contain signed markers.
    fn deserialize_u64<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        let (&m, rest) = self.input.split_first().ok_or_else(short)?;
        if self.raw_bytes || m < 128 {
            self.input = rest;
            return v.visit_u64(m.into());
        }
        if !(0xcc..=0xcf).contains(&m) {
            return self.deserialize_any(v);
        }
        self.input = rest;
        v.visit_u64(self.uint(m)?)
    }
    fn deserialize_i128<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        v.visit_i128(self.integer128()?)
    }
    fn deserialize_u128<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        v.visit_u128(self.integer128()? as u128)
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.skip()?;
        v.visit_unit()
    }
    serde::forward_to_deserialize_any! { bool i8 i16 i32 i64 u8 u16 u32 f32 f64 char str string bytes unit map }
}
