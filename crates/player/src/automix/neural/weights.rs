//! Read a single matrix at a time. The larger projections use six-bit
//! indices into a shared table of signed bytes. Each output still has its
//! own floating-point scale. All other matrices are ordinary signed bytes.

#[cfg(target_arch = "aarch64")]
use crate::automix::narrow;

pub(super) struct Weights {
    bytes: &'static [u8],
    table: Option<&'static [u8; 64]>,
}

impl Weights {
    pub(super) fn new(bytes: &'static [u8]) -> Self {
        // Training exports for the comparison tools are still plain bytes.
        match bytes.strip_prefix(b"NQ06") {
            Some(data) => {
                let (table, bytes) = data.split_first_chunk().expect("missing weight table");
                Self { bytes, table: Some(table) }
            }
            None => Self { bytes, table: None },
        }
    }

    fn take(&mut self, n: usize) -> &'static [u8] {
        let (values, rest) = self.bytes.split_at(n);
        self.bytes = rest;
        values
    }

    pub(super) fn finish(self) {
        assert!(self.bytes.is_empty(), "the weights are of another shape");
    }

    pub(super) fn floats(&mut self, n: usize) -> Vec<f32> {
        self.take(4 * n).as_chunks::<4>().0.iter().map(|&v| f32::from_le_bytes(v)).collect()
    }

    pub(super) fn matrix(&mut self, inputs: usize, outputs: usize) -> Matrix {
        let table = self.table.and_then(|table| match self.take(1)[0] {
            0 => None,
            1 => Some(table),
            _ => panic!("unknown matrix encoding"),
        });
        let len = if table.is_some() {
            assert!(inputs.is_multiple_of(16) && outputs.is_multiple_of(8));
            inputs * outputs / 4 * 3
        } else {
            inputs * outputs
        };
        let scale = self.floats(outputs);
        Matrix { inputs, scale, table, values: self.take(len) }
    }
}

pub(super) struct Matrix {
    inputs: usize,
    scale: Vec<f32>,
    table: Option<&'static [u8; 64]>,
    values: &'static [u8],
}

impl Matrix {
    pub(super) fn inputs(&self) -> usize {
        self.inputs
    }

    pub(super) fn expand(&self) -> Vec<f32> {
        let width = self.scale.len();
        let Some(table) = self.table else {
            let mut out = Vec::with_capacity(self.values.len());
            for row in self.values.chunks_exact(width) {
                out.extend(row.iter().zip(&self.scale).map(|(&v, s)| f32::from(v as i8) * s));
            }
            return out;
        };
        // Each 48-byte tile covers eight inputs and eight outputs. The
        // packed order groups four inputs per output for a dot product.
        let mut out = vec![0.; self.inputs * width];
        for (block, bytes) in self.values.chunks_exact(6 * self.inputs).enumerate() {
            let first = block * 8;
            let scales = &self.scale[first..first + 8];
            for (tile, rows) in bytes.as_chunks::<48>().0.iter().zip(out.chunks_exact_mut(8 * width)) {
                let values = decode(tile, table);
                for (input, row) in rows.chunks_exact_mut(width).enumerate() {
                    let start = (input / 4) * 32 + input % 4;
                    for (col, y) in row[first..first + 8].iter_mut().enumerate() {
                        *y = f32::from(values[start + 4 * col]) * scales[col];
                    }
                }
            }
        }
        out
    }

    pub(super) fn unpack(&self) -> Factor {
        #[cfg(target_arch = "aarch64")]
        if narrow::available() {
            let matrix = match self.table {
                None => narrow::Packed::weights(self.values, &self.scale),
                Some(table) => narrow::Packed::six(self.values, &self.scale, table),
            };
            let scratch = vec![0; matrix.room()];
            return Factor::Bytes(matrix, scratch);
        }
        Factor::Floats(self.expand(), self.inputs)
    }
}

/// Four rows of 16 indices fit in three rows of bytes. Two high bits
/// from each of the three rows make up the fourth index in each lane.
fn decode(bytes: &[u8; 48], table: &[u8; 64]) -> [i8; 64] {
    let mut values = [0; 64];
    for i in 0..16 {
        let (a, b, c) = (bytes[i], bytes[i + 16], bytes[i + 32]);
        let d = a >> 6 | (b >> 6) << 2 | (c >> 6) << 4;
        for (row, index) in [a, b, c, d].into_iter().enumerate() {
            values[row * 16 + i] = table[usize::from(index & 63)] as i8;
        }
    }
    values
}

/// The right side of a product, in the form this processor multiplies fastest.
pub(super) enum Factor {
    Floats(Vec<f32>, usize),
    #[cfg(target_arch = "aarch64")]
    Bytes(narrow::Packed, Vec<i8>),
}

#[test]
fn six_bit_tiles_restore_both_axes_and_the_signed_scale() {
    // Two tiles on each axis. Index every lane differently, including
    // the fourth group that lives in the high bits of the other three.
    static TABLE: [u8; 64] = {
        let mut table = [0; 64];
        let mut i = 0;
        while i < 64 {
            table[i] = (i as i8 - 32) as u8;
            i += 1;
        }
        table
    };
    static PACKED: [u8; 192] = {
        let mut packed = [0; 192];
        let mut i = 0;
        while i < 256 {
            let code = (i * 13 + i / 32) as u8 & 63;
            let offset = i / 64 * 48 + i % 16;
            match i / 16 % 4 {
                3 => {
                    packed[offset] |= code << 6;
                    packed[offset + 16] |= (code >> 2) << 6;
                    packed[offset + 32] |= (code >> 4) << 6;
                }
                row => packed[offset + 16 * row] = code,
            }
            i += 1;
        }
        packed
    };
    let m = Matrix { inputs: 16, scale: (1..=16).map(|x| x as f32).collect(), values: &PACKED, table: Some(&TABLE) };
    let value = |x: usize, y: usize| {
        let i = (((y / 8 * 4 + x / 4) * 8 + y % 8) * 4) + x % 4;
        ((i * 13 + i / 32) % 64) as i8 - 32
    };
    for (x, row) in m.expand().as_chunks::<16>().0.iter().enumerate() {
        for (y, &got) in row.iter().enumerate() {
            assert_eq!(got, f32::from(value(x, y)) * m.scale[y]);
        }
    }
    #[cfg(target_arch = "aarch64")]
    if let Factor::Bytes(packed, _) = m.unpack() {
        let raw = narrow::Packed::new(16, &m.scale, value);
        let x: [f32; 16 * 3] = std::array::from_fn(|i| (i * 37 % 13) as f32 - 6.);
        let (mut a, mut b) = ([0.; 16 * 3], [0.; 16 * 3]);
        packed.multiply(&x, &mut a);
        raw.multiply(&x, &mut b);
        assert_eq!(a, b);
    }
}
