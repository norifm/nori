//! Music files for tests: WAV and FLAC files of samples given.

/// A 16-bit stereo WAV file of interleaved `samples`.
pub fn wav(rate: u32, samples: &[i16]) -> Vec<u8> {
    let mut w = header(rate, 16, samples.len());
    for v in samples {
        w.extend_from_slice(&v.to_le_bytes());
    }
    w
}

/// A stereo PCM WAV file with `bits` (16 or 24) per sample.
pub fn wav_bits(rate: u32, bits: u16, samples: &[i32]) -> Vec<u8> {
    let mut w = header(rate, bits, samples.len());
    for v in samples {
        match bits {
            16 => w.extend_from_slice(&v.to_le_bytes()[..2]),
            _ => w.extend_from_slice(&v.to_le_bytes()[..3]),
        }
    }
    w
}

/// The header of a stereo PCM WAV file of `samples` samples of `bits` each, with room for them.
fn header(rate: u32, bits: u16, samples: usize) -> Vec<u8> {
    let width = bits as u32 / 8;
    let data = samples as u32 * width;
    let mut w = Vec::with_capacity(44 + data as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&rate.to_le_bytes());
    w.extend_from_slice(&(rate * 2 * width).to_le_bytes());
    w.extend_from_slice(&(2 * width as u16).to_le_bytes());
    w.extend_from_slice(&bits.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data.to_le_bytes());
    w
}

/// Interleaved stereo 16-bit samples of a sine at `hz`, `secs` long, peaking at `peak`.
pub fn sine(rate: u32, hz: f64, secs: f64, peak: f64) -> Vec<i16> {
    let frames = (rate as f64 * secs) as usize;
    (0..frames).flat_map(|i| {
        let v = ((std::f64::consts::TAU * hz * i as f64 / rate as f64).sin() * peak) as i16;
        [v, v]
    }).collect()
}

/// A stereo 16-bit FLAC file of interleaved `samples` in fixed blocks of 4096: a block whose channel
/// holds one value is stored as that value, others verbatim, so silence makes small frames. With
/// `points`, a seek table with a point every that many seconds.
pub fn flac(rate: u32, samples: &[i16], points: Option<u64>) -> Vec<u8> {
    const BLOCK: usize = 4096;
    let frames = samples.len() / 2;
    let mut body = Vec::new();
    let mut starts = Vec::new();
    for (k, block) in samples.chunks(BLOCK * 2).enumerate() {
        starts.push(body.len() as u64);
        let n = block.len() / 2;
        let mut f = vec![0xff, 0xf8, 0x70, 0x18];
        f.extend(utf8_number(k as u64));
        f.extend(((n - 1) as u16).to_be_bytes());
        f.push(crc8(&f));
        for ch in 0..2 {
            let side: Vec<i16> = block.iter().skip(ch).step_by(2).copied().collect();
            if side.iter().all(|&v| v == side[0]) {
                f.push(0);
                f.extend(side[0].to_be_bytes());
            } else {
                f.push(2);
                f.extend(side.iter().flat_map(|v| v.to_be_bytes()));
            }
        }
        f.extend(crc16(&f).to_be_bytes());
        body.extend(f);
    }
    let mut out = b"fLaC".to_vec();
    let mut info = Vec::new();
    info.extend((BLOCK as u16).to_be_bytes());
    info.extend((BLOCK as u16).to_be_bytes());
    info.extend([0u8; 6]);
    let packed = (rate as u64) << 44 | 1 << 41 | 15 << 36 | frames as u64;
    info.extend(packed.to_be_bytes());
    info.extend([0u8; 16]);
    out.push(if points.is_some() { 0 } else { 0x80 });
    out.extend(&(info.len() as u32).to_be_bytes()[1..]);
    out.extend(info);
    if let Some(every) = points {
        let table: Vec<u8> = (0..frames as u64).step_by((every * rate as u64) as usize).flat_map(|s| {
            let k = s as usize / BLOCK;
            let mut p = (k as u64 * BLOCK as u64).to_be_bytes().to_vec();
            p.extend(starts[k].to_be_bytes());
            p.extend((BLOCK as u16).to_be_bytes());
            p
        }).collect();
        out.push(0x83);
        out.extend(&(table.len() as u32).to_be_bytes()[1..]);
        out.extend(table);
    }
    out.extend(body);
    out
}

fn utf8_number(n: u64) -> Vec<u8> {
    if n < 0x80 {
        return vec![n as u8];
    }
    let mut tail = Vec::new();
    let mut n = n;
    let mut room = 0x3f;
    while n > room {
        tail.push(0x80 | (n & 0x3f) as u8);
        n >>= 6;
        room >>= 1;
    }
    let lead = !(0xffu8 >> (tail.len() + 1)) | n as u8;
    tail.push(lead);
    tail.reverse();
    tail
}

fn crc8(b: &[u8]) -> u8 {
    b.iter().fold(0u8, |mut c, &x| {
        c ^= x;
        for _ in 0..8 {
            c = if c & 0x80 != 0 { c << 1 ^ 0x07 } else { c << 1 };
        }
        c
    })
}

fn crc16(b: &[u8]) -> u16 {
    b.iter().fold(0u16, |mut c, &x| {
        c ^= (x as u16) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 { c << 1 ^ 0x8005 } else { c << 1 };
        }
        c
    })
}

/// MPEG-1 layer III frames of a file, skipping ID3 and the Xing/Info frame.
pub fn mp3_frames(file: &[u8]) -> Vec<&[u8]> {
    let mut i = 0;
    if file.starts_with(b"ID3") {
        let size = file[6..10].iter().fold(0usize, |a, &b| (a << 7) | (b & 0x7F) as usize);
        i = 10 + size;
    }
    let mut frames = Vec::new();
    while i + 4 <= file.len() {
        let h = u32::from_be_bytes([file[i], file[i + 1], file[i + 2], file[i + 3]]);
        if h >> 21 != 0x7FF {
            i += 1;
            continue;
        }
        let bitrate = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320][((h >> 12) & 0xF) as usize] * 1000;
        let rate = [44_100, 48_000, 32_000][((h >> 10) & 3) as usize];
        let len = 144 * bitrate / rate + ((h >> 9) & 1) as usize;
        if len == 0 || i + len > file.len() {
            break;
        }
        let frame = &file[i..i + len];
        let info = frame.windows(4).take(64).any(|w| w == b"Xing" || w == b"Info");
        if !info {
            frames.push(frame);
        }
        i += len;
    }
    frames
}

/// Opus packets of an Ogg file and media3's setup (OpusHead, pre-skip ns, 80 ms pre-roll ns).
pub fn ogg_opus(file: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
    let mut packets = Vec::new();
    let mut cur = Vec::new();
    let mut i = 0;
    while i + 27 <= file.len() && &file[i..i + 4] == b"OggS" {
        let segs = file[i + 26] as usize;
        let table = &file[i + 27..i + 27 + segs];
        let mut at = i + 27 + segs;
        for &l in table {
            cur.extend_from_slice(&file[at..at + l as usize]);
            at += l as usize;
            if l < 255 {
                packets.push(std::mem::take(&mut cur));
            }
        }
        i = at;
    }
    let head = packets.remove(0);
    packets.remove(0); // OpusTags
    let pre_skip = u16::from_le_bytes([head[10], head[11]]) as i64;
    let mut setup = head.clone();
    setup.extend_from_slice(&(pre_skip * 1_000_000_000 / 48_000).to_ne_bytes());
    setup.extend_from_slice(&80_000_000i64.to_ne_bytes());
    (setup, packets)
}
