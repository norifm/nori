/// The first custom section named `name`, including nested modules and components.
pub fn custom_section(wasm: &[u8], name: &str) -> Option<Vec<u8>> {
    let data = custom_section_bytes(wasm, name)?;
    let mut owned = Vec::new();
    owned.try_reserve_exact(data.len()).ok()?;
    owned.extend_from_slice(data);
    Some(owned)
}

/// A WebAssembly byte vector, prefixed with a possibly padded unsigned LEB128 length.
fn length_prefixed<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let mut len = 0u32;
    for shift in [0, 7, 14, 21, 28] {
        let (&byte, rest) = input.split_first()?;
        *input = rest;
        if shift == 28 && byte > 0x0f {
            return None;
        }
        len |= u32::from(byte & 0x7f) << shift;
        if byte < 0x80 {
            let (body, rest) = input.split_at_checked(len.try_into().ok()?)?;
            *input = rest;
            return Some(body);
        }
    }
    None
}

/// Borrow metadata directly from a package. Only section headers and names are read here.
/// Each host still validates the executable when compiling it.
pub fn custom_section_bytes<'a>(wasm: &'a [u8], name: &str) -> Option<&'a [u8]> {
    // Core binary version 1 and component model version 0x0d.
    const MODULE: &[u8] = b"\0asm\x01\0\0\0";
    const COMPONENT: &[u8] = b"\0asm\x0d\0\x01\0";
    let (header, mut input) = wasm.split_at_checked(8)?;
    let mut component = match header {
        MODULE => false,
        COMPONENT => true,
        _ => return None,
    };
    // Only components contain nested binaries. Save their unread siblings as we descend.
    let mut parents = Vec::new();
    loop {
        let Some((&id, rest)) = input.split_first() else {
            input = parents.pop()?;
            component = true;
            continue;
        };
        input = rest;
        let mut body = length_prefixed(&mut input)?;
        match (component, id) {
            (_, 0) => {
                let key = length_prefixed(&mut body)?;
                // Keep wasmparser's limits on name and embedded binary sizes.
                if key.len() > 100_000 {
                    return None;
                }
                if std::str::from_utf8(key).ok()? == name {
                    return Some(body);
                }
            }
            (true, 1 | 4) => {
                if parents.len() >= 1_000 || body.len() > 1 << 30 {
                    return None;
                }
                parents.push(input);
                component = id == 4;
                input = body.strip_prefix(if component { COMPONENT } else { MODULE })?;
            }
            (false, 1..=13) | (true, 2..=11) => {}
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const M: &[u8] = b"\0asm\x01\0\0\0";
    const C: &[u8] = b"\0asm\x0d\0\x01\0";
    const HIT: &[u8] = b"\0\x03\x01xa";

    #[test]
    fn names_and_payloads_can_be_empty() {
        for (frame, name, data) in [
            (&[0, 1, 0][..], "", &b""[..]),
            (&[0, 2, 1, b'a'], "a", b""),
            (&[0, 2, 0, b'a'], "", b"a"),
        ] {
            assert_eq!(custom_section_bytes(&[M, frame].concat(), name), Some(data));
        }
        for frame in [&[0][..], &[0, 0], &[0, 1, 1], &[0, 2, 1]] {
            assert_eq!(custom_section(&[M, frame].concat(), ""), None);
        }
    }

    #[test]
    fn nested_stream_order_and_resume() {
        let inner = [C, b"\x01\x0d", M, HIT, b"\0\x03\x01xb"].concat();
        let wasm = [C, b"\x04\x1c", &inner, b"\0\x03\x01xc"].concat();
        assert_eq!(custom_section(&wasm, "x"), Some(vec![b'a']));
        assert_eq!(
            custom_section(&[C, b"\0\x03\x01xd", b"\x04\x1c", &inner].concat(), "x"),
            Some(vec![b'd'])
        );
        let resumed = [C, b"\x04\x12", C, b"\x01\x08", M, HIT].concat();
        assert_eq!(custom_section(&resumed, "x"), Some(vec![b'a']));
        assert_eq!(custom_section(&resumed, "y"), None);
    }

    #[test]
    fn padded_lengths_utf8_and_truncation() {
        let wasm = [M, b"\0\x88\x80\x80\x80\0\x82\x80\x80\x80\0", "é".as_bytes(), b"\xff"].concat();
        for end in 0..wasm.len() {
            assert_eq!(custom_section(&wasm[..end], "é"), None);
        }
        let data = custom_section_bytes(&wasm, "é").unwrap();
        assert!(std::ptr::eq(data, &wasm[wasm.len() - 1..]));
        assert_eq!(custom_section(&[M, HIT, b"\xff"].concat(), "x"), Some(vec![b'a']));
    }

    #[test]
    fn malformed_frames_stop_before_later_match() {
        for prefix in [
            &[C, b"\x01\x08", C].concat(),
            &[C, b"\x04\x08", M].concat(),
            &[C, b"\x01\x0a", M, b"\0\x05"].concat(),
            &[M, b"\0\x02\x01\xff"].concat(),
            &[M, b"\0\x01\x02"].concat(),
            &[M, b"\x80\0"].concat(),
            &[C, b"\x0c\0"].concat(),
            &[M, b"\x0e\0"].concat(),
            &[M, b"\0\xff\xff\xff\xff\x0f"].concat(),
            &[M, b"\x01\x80\x80\x80\x80\x10"].concat(),
            &[M, b"\x01\x80\x80\x80\x80\x80\0"].concat(),
            &[M, b"\0\x05\x80\x80\x80\x80\x10"].concat(),
        ] {
            assert_eq!(custom_section(&[prefix.as_slice(), HIT].concat(), "x"), None);
        }
        for index in 0..8 {
            let mut wasm = [M, HIT].concat();
            wasm[index] ^= 0xff;
            assert_eq!(custom_section(&wasm, "x"), None);
        }
    }

    #[test]
    fn skips_code_and_passive_data() {
        let wasm = [
            M,
            b"\x01\x04\x01\x60\0\0\x03\x02\x01\0\x0a\x04\x01\x02\0\x0b",
            b"\x0b\x08\x01\x01\x05",
            HIT,
            b"\0\x03\x01xb",
        ]
        .concat();
        assert_eq!(custom_section(&wasm, "x"), Some(vec![b'b']));
    }

    #[test]
    fn bounded_nesting() {
        let mut wasm = [C, HIT].concat();
        for depth in 1..=1001 {
            let n = wasm.len();
            wasm = [C, &[4, 0x80 | (n as u8 & 127), (n >> 7) as u8], &wasm].concat();
            if depth >= 1000 {
                assert_eq!(custom_section(&wasm, "x"), (depth == 1000).then_some(vec![b'a']));
            }
        }
    }
}
