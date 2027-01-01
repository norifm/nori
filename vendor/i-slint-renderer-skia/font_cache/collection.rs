// NORI: Extract one face without building a general-purpose font writer.
// OpenType table records and checkSumAdjustment follow
// https://learn.microsoft.com/en-us/typography/opentype/spec/otff
use read_fonts::{
    FontRef,
    tables::compute_checksum,
    types::{CFF_SFNT_VERSION, TT_SFNT_VERSION},
};

/// Extract a selected collection face for Skia's single-font loader.
pub(super) fn extract_face(font: FontRef<'_>) -> Option<Vec<u8>> {
    let source = font.data().as_bytes();
    let records = font.table_directory().table_records();
    let count = u16::try_from(records.len()).ok()?;
    // The SFNT search fields must fit in 16 bits.
    let directory_bytes = count.checked_mul(16)?;
    let header = 12 + usize::from(directory_bytes);
    let mut size = header;
    let mut head = false;
    let mut cff = false;
    let mut cff2 = false;
    for record in records {
        let start = record.offset() as usize;
        let len = record.length() as usize;
        if start == 0 || !start.is_multiple_of(4) || start.checked_add(len)? > source.len() {
            return None;
        }
        match &record.tag().into_bytes() {
            b"head" if len < 12 => return None,
            b"head" => head = true,
            b"CFF " => cff = true,
            b"CFF2" => cff2 = true,
            _ => {}
        }
        size = size.checked_add(len.checked_next_multiple_of(4)?)?;
    }
    if !head || size > source.len() || size > u32::MAX as usize {
        return None;
    }

    // Sharing across faces is normal. Within this face reject overlapping payloads.
    let mut tables: Vec<_> = records.iter().enumerate().collect();
    tables.sort_unstable_by_key(|(_, r)| r.offset());
    let mut end = 0;
    for (_, record) in &tables {
        if record.length() != 0 {
            if record.offset() < end {
                return None;
            }
            end = record.offset().checked_add(record.length())?;
        }
    }
    tables.sort_unstable_by_key(|(_, r)| r.tag());
    // The directory is always sorted by tag, independently of the payload order.
    let mut previous = None;
    for (index, (slot, record)) in tables.iter_mut().enumerate() {
        if previous == Some(record.tag()) {
            return None;
        }
        previous = Some(record.tag());
        *slot = 12 + 16 * index;
    }

    // OpenType optimized ordering. FontBuilder 0.50 uses the TTF order for CFF2.
    let order: &[&[u8; 4]] = if cff {
        &[b"head", b"hhea", b"maxp", b"OS/2", b"name", b"cmap", b"post", b"CFF "]
    } else {
        &[
            b"head", b"hhea", b"maxp", b"OS/2", b"hmtx", b"LTSH", b"VDMX", b"hdmx", b"cmap", b"fpgm",
            b"prep", b"cvt ", b"loca", b"glyf", b"kern", b"name", b"post", b"gasp", b"PCLT",
        ]
    };
    tables.sort_unstable_by_key(|(_, record)| {
        let tag = record.tag().into_bytes();
        let rank = order.iter().position(|&t| *t == tag).unwrap_or(order.len());
        (tag == *b"DSIG", rank, tag)
    });

    let mut out = Vec::new();
    out.try_reserve_exact(size).ok()?;
    let version = if cff || cff2 { CFF_SFNT_VERSION } else { TT_SFNT_VERSION };
    out.extend(version.to_be_bytes());
    let selector = count.ilog2() as u16;
    let range = 16 << selector;
    for field in [count, range, selector, directory_bytes - range] {
        out.extend(field.to_be_bytes());
    }
    out.resize(header, 0);
    let mut sum = 0u32;
    for (slot, record) in tables {
        let start = record.offset() as usize;
        let offset = out.len();
        out.extend_from_slice(&source[start..start + record.length() as usize]);
        out.resize(out.len().next_multiple_of(4), 0);
        if record.tag().into_bytes() == *b"head" {
            out[offset + 8..offset + 12].fill(0);
        }
        let checksum = compute_checksum(&out[offset..]);
        sum = sum.wrapping_add(checksum);
        out[slot..slot + 4].copy_from_slice(&record.tag().into_bytes());
        out[slot + 4..slot + 8].copy_from_slice(&checksum.to_be_bytes());
        out[slot + 8..slot + 12].copy_from_slice(&(offset as u32).to_be_bytes());
        out[slot + 12..slot + 16].copy_from_slice(&record.length().to_be_bytes());
    }
    // head is first in both storage orders.
    let total = sum.wrapping_add(compute_checksum(&out[..header]));
    out[header + 8..header + 12].copy_from_slice(&0xB1B0_AFBAu32.wrapping_sub(total).to_be_bytes());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Vec<u8> {
        let mut bytes = vec![0; 128];
        bytes[..6].copy_from_slice(&[0, 1, 0, 0, 0, 3]);
        for (i, (tag, offset, length)) in
            [(b"DSIG", 60u32, 3u32), (b"head", 64, 12), (b"CFF2", 76, 5)].into_iter().enumerate()
        {
            let pos = 12 + i * 16;
            bytes[pos..pos + 4].copy_from_slice(tag);
            bytes[pos + 8..pos + 12].copy_from_slice(&offset.to_be_bytes());
            bytes[pos + 12..pos + 16].copy_from_slice(&length.to_be_bytes());
        }
        bytes[60..81].fill(42);
        bytes
    }

    #[test]
    fn unsorted_cff2_with_signature() {
        let output = extract_face(FontRef::new(&fixture()).unwrap()).unwrap();
        let font = FontRef::new(&output).unwrap();
        assert_eq!(compute_checksum(&output), 0xB1B0_AFBA);
        assert_eq!(&output[..4], b"OTTO");
        let records = font.table_directory().table_records();
        let directory: Vec<_> = records.iter().map(|r| (r.tag().into_bytes(), r.offset())).collect();
        assert_eq!(directory, [(*b"CFF2", 72), (*b"DSIG", 80), (*b"head", 60)]);
        for entry in records {
            let table = font.table_data(entry.tag()).unwrap();
            let mut bytes = table.as_bytes().to_vec();
            if entry.tag().into_bytes() == *b"head" {
                bytes[8..12].fill(0);
            }
            assert_eq!(entry.checksum(), compute_checksum(&bytes));
        }
    }

    #[test]
    fn malformed() {
        for (pos, value) in [
            (20, 0u32),
            (20, 61),
            (20, 68),
            (20, 128),
            (24, u32::MAX),
            (40, 11),
            (28, 0),
            (12, u32::from_be_bytes(*b"head")),
            (52, 64),
        ] {
            let mut bytes = fixture();
            bytes[pos..pos + 4].copy_from_slice(&value.to_be_bytes());
            assert!(extract_face(FontRef::new(&bytes).unwrap()).is_none(), "{pos} {value}");
        }
    }
}
