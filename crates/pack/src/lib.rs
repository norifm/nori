//! Nori's MessagePack vocabulary for stored records and wire messages.
//!
//! The same types implement Serde for JSON. This format is binary, and supports
//! named records with omitted fields as well as fixed positional tuples.
//! Typed extensions and streaming I/O are outside Nori's format.

#![forbid(unsafe_code)]

pub mod binary;
mod decode;
mod encode;

pub use decode::{from_slice, Deserializer};
pub use encode::{fits_named, to_vec, to_vec_named, write_named, Serializer};

use std::fmt;

#[derive(Debug)]
pub struct Error(Box<str>);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl serde::de::Error for Error {
    #[cold]
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Error(msg.to_string().into_boxed_str())
    }
}

impl serde::ser::Error for Error {
    #[cold]
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Error(msg.to_string().into_boxed_str())
    }
}

type Result<T = ()> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests;
