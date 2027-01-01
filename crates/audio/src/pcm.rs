/// Sample encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Pcm16,
    Float,
}

impl Encoding {
    pub fn width(self) -> usize {
        match self {
            Encoding::Pcm16 => 2,
            Encoding::Float => 4,
        }
    }
}

/// Rate, channel count and encoding of a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: usize,
    pub encoding: Encoding,
}

impl Format {
    pub fn frame_bytes(&self) -> usize {
        self.channels * self.encoding.width()
    }

    /// Duration of `bytes` bytes of this format, µs.
    pub fn us(&self, bytes: usize) -> i64 {
        (bytes / self.frame_bytes().max(1)) as i64 * 1_000_000 / self.rate.max(1) as i64
    }

    /// Bytes in `us` µs of this format, whole frames.
    pub fn bytes(&self, us: i64) -> usize {
        (us.max(0) * self.rate as i64 / 1_000_000) as usize * self.frame_bytes()
    }
}
