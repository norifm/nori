//! How a picture meets the page. Input is straight RGBA. No theme color is baked into the result.

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn valid(rgba: &[u8], w: usize, h: usize) -> bool {
    w > 0 && h > 0 && w.checked_mul(h).and_then(|n| n.checked_mul(4)) == Some(rgba.len())
}

/// How much to spread a sleeve's fade. Keep detail on a busy sleeve, but start a
/// smooth field of color fading earlier. Transparent pixels carry no hidden color.
pub fn softness(rgba: &[u8], w: usize, h: usize) -> f32 {
    if !valid(rgba, w, h) {
        return 0.0;
    }
    sample(rgba, w, h, w * 4, false)
}

/// Sample a locked Android bitmap before its hardware copy, ignoring row padding.
pub fn premultiplied_softness(rgba: &[u8], w: usize, h: usize, stride: usize) -> f32 {
    if w == 0 || h == 0 || stride / 4 < w || rgba.len() / stride < h {
        return 0.0;
    }
    sample(rgba, w, h, stride, true)
}

fn sample(rgba: &[u8], w: usize, h: usize, stride: usize, premultiplied: bool) -> f32 {
    let mut lo = [255; 4];
    let mut hi = [0; 4];
    let mut changes = 0;
    let mut above = [[0; 4]; 9];
    for y in 0..9 {
        let mut last = [0; 4];
        for (x, prev) in above.iter_mut().enumerate() {
            let at = y * (h - 1) / 8 * stride + x * (w - 1) / 8 * 4;
            let a = rgba[at + 3] as i32;
            for k in 0..4 {
                let v = rgba[at + k] as i32;
                let v = if k == 3 || premultiplied {
                    v
                } else {
                    v * a / 255
                };
                lo[k] = lo[k].min(v);
                hi[k] = hi[k].max(v);
                if x != 0 {
                    changes += (v - last[k]).abs();
                }
                if y != 0 {
                    changes += (v - prev[k]).abs();
                }
                prev[k] = v;
                last[k] = v;
            }
        }
    }
    let range = (0..4).map(|k| hi[k] - lo[k]).max().unwrap_or_default();
    1.0 - ease((range as f32 / 260.0 + changes as f32 / (144.0 * 140.0) - 0.06) / 1.12)
}

/// Detect a studio backdrop from both margins and the top, excluding the subject in
/// the middle. Opposite sides must agree before the paper shows through the backdrop.
fn backdrop(rgba: &[u8], w: usize, h: usize) -> Option<([u8; 3], f32)> {
    let mut samples = [[0; 3]; 24];
    for (i, sample) in samples.iter_mut().enumerate() {
        let (x, y) = match i / 8 {
            0 => (w / 24, i * (h - 1) / 12),
            1 => (w - 1 - w / 24, (i - 8) * (h - 1) / 12),
            _ => ((i - 16) * (w - 1) / 7, h / 32),
        };
        let p = &rgba[(y * w + x) * 4..];
        if p[3] < 240 {
            return None;
        }
        *sample = [p[0], p[1], p[2]];
    }
    // A regular pattern can land between all the samples. Count sharp
    // transitions on the two margin scanlines before trusting a flat field.
    let rows = h * 2 / 3;
    if rows >= 12 {
        let mut edges = 0;
        for x in [w / 24, w - 1 - w / 24] {
            for y in 1..rows {
                let i = (w * y + x) * 4;
                let prev = &rgba[i - 4 * w..];
                if distance(&rgba[i..], [prev[0], prev[1], prev[2]]) > 22 {
                    edges += 1;
                }
            }
        }
        if edges * 5 > rows {
            return None;
        }
    }
    let center = std::array::from_fn(|k| {
        let mut channel = samples.map(|p| p[k]);
        channel.sort_unstable();
        channel[12]
    });
    let matching = |p: &&[u8; 3]| distance(*p, center) <= 44;
    let left = samples[..8].iter().filter(matching).count();
    let right = samples[8..16].iter().filter(matching).count();
    let top = samples[16..].iter().filter(matching).count();
    // A dim interior can have the same median as a black studio. Check how
    // smoothly the margins vary, ignoring isolated objects crossing the frame.
    let mut jumps = [0; 21];
    for (out, edge) in jumps
        .as_chunks_mut::<7>()
        .0
        .iter_mut()
        .zip(samples.as_chunks::<8>().0)
    {
        for (d, pair) in out.iter_mut().zip(edge.windows(2)) {
            *d = distance(&pair[0], pair[1]);
        }
    }
    jumps.sort_unstable();
    let smooth = 1.0 - ease((jumps[15] as f32 - 13.0) / 12.0);
    let confidence = smooth
        * ease(((left + right + top) as f32 - 13.0) / 8.0)
        * ease(left.min(right) as f32 / 5.0);
    (confidence > 0.0).then_some((center, confidence))
}

fn distance(p: &[u8], bg: [u8; 3]) -> u8 {
    p[0].abs_diff(bg[0])
        .max(p[1].abs_diff(bg[1]))
        .max(p[2].abs_diff(bg[2]))
}

// Rate the *visible* composition. Gradients and color changes are useful even
// on monochrome photos and illustrations. Cap each contribution so one bright
// rim or a line of type cannot pull the whole photograph out of the frame.
fn framing(rgba: &[u8], w: usize, h: usize) -> (usize, usize) {
    let studio = backdrop(rgba, w, h);
    let at = |x: usize, y: usize| {
        let i = (y * w + x) * 4;
        [rgba[i], rgba[i + 1], rgba[i + 2]]
    };
    let mut interest = [0f32; 32];
    let mut total = 0.0;
    for (row, sum) in interest.iter_mut().enumerate() {
        let y = (2 * row + 1) * h / 64;
        for col in 0..32 {
            let x = (2 * col + 1) * w / 64;
            let p = at(x, y);
            let across = at((x + (w / 64).max(1)).min(w - 1), y);
            let down = at(x, (y + (h / 64).max(1)).min(h - 1));
            let detail = distance(&p, across).max(distance(&p, down));
            let distinct = studio.map_or(0.0, |(bg, confidence)| {
                confidence * ease((distance(&p, bg) as f32 - 24.0) / 56.0)
            });
            let center = 1.0 - 0.65 * ((col as f32 - 15.5) / 16.0).powi(2);
            let visible = rgba[(y * w + x) * 4 + 3] as f32 / 255.0;
            *sum += center * visible * (ease((detail as f32 - 5.0) / 44.0) + 0.16 * distinct);
        }
        // Favor the upper part of a portrait without assuming the subject is centered.
        *sum *= 1.0 - ease((row as f32 - 9.0) / 15.0);
        total += *sum;
    }
    // A group can have only one small head in the top row. A sum of all
    // detail would happily trade it away for a closer crop of everyone else.
    let first = interest
        .windows(2)
        .position(|p| p[0] + p[1] > 3.0)
        .unwrap_or(32);
    let plain = studio.is_some_and(|(_, confidence)| confidence > 0.5);
    let mut best = (f32::NEG_INFINITY, h, 0);
    // Compare 63 framings. Penalize detail behind chrome, in the fade, or
    // lost at the foot. Prefer a closer photo when both preserve the subject.
    for scale in [112, 119, 126, 133, 140, 147, 154] {
        let height = (w * 100 / scale).clamp(1, h);
        for pad in 0..=8 {
            let extra = height * pad / 32;
            let head = (first as f32 * h as f32 / 32.0 + extra as f32) / height as f32;
            if (plain && head < 0.18) || (!plain && pad > 3) {
                continue;
            }
            let mut score = total * (0.30 * scale as f32 / 100.0 - 0.035 * pad as f32);
            for (row, weight) in interest.iter().enumerate() {
                let v = ((row as f32 + 0.5) * h as f32 / 32.0 + extra as f32) / height as f32;
                let top = ease((v - 0.13) / 0.13);
                let bottom = 1.0 - ease((v - 0.64) / 0.31);
                score += weight * (top * bottom - 0.85 * (1.0 - top));
            }
            if score > best.0 {
                best = (score, height, extra);
            }
        }
    }
    (best.1, best.2)
}

/// Representative light beside the subject. Favor the upper half, before
/// the floor or stage. Transparent margins let the season show through.
pub fn artist_edge(rgba: &[u8], w: usize, h: usize) -> Option<u32> {
    if !valid(rgba, w, h) {
        return None;
    }
    let mut samples = [[0u8; 3]; 9];
    for (i, sample) in samples.iter_mut().enumerate() {
        let p = &rgba[(i * (h - 1) / 16 * w) * 4..];
        if p[3] < 220 {
            return None;
        }
        sample.copy_from_slice(&p[..3]);
    }
    samples.sort_unstable_by_key(|&[r, g, b]| 3 * r as u16 + 6 * g as u16 + b as u16);
    let [r, g, b] = samples[4];
    Some(u32::from_be_bytes([255, r, g, b]))
}

// A shaded studio floor can be much darker than the wall. A single
// threshold on a row leaves a wedge there. Grow the wall in two dimensions:
// follow changes in lighting, but stop at silhouettes and changes in hue.
// Bound the selection grid even when the source is a high-resolution photo.
fn level_backdrop(rows: &mut [u8], stride: usize, paper: [u8; 3], light: &[[u8; 4]; 3]) {
    let w = stride / 8;
    let h = rows.len() / stride;
    let step = (w / 2).div_ceil(128).max(h.div_ceil(256));
    let cols = (w / 2).div_ceil(step);
    let lines = h.div_ceil(step);
    let mut mask = vec![0u8; cols * lines];
    let mut seeds = Vec::new();
    let pixel = |i: usize| {
        let start = (i / cols * step) * stride + stride / 2 + i % cols * step * 4;
        &rows[start..start + 4]
    };
    let matches = |p: &[u8]| {
        let delta: [i16; 3] = std::array::from_fn(|k| p[k] as i16 - paper[k] as i16);
        p[3] >= 250
            && distance(p, paper) <= 94
            && delta.iter().max().unwrap() - delta.iter().min().unwrap() <= 22
    };
    for y in 0..lines.div_ceil(2) {
        let i = y * cols;
        if matches(pixel(i)) && distance(pixel(i), paper) < 40 {
            mask[i] = 1;
            seeds.push(i);
        }
    }
    while let Some(i) = seeds.pop() {
        let p = pixel(i);
        let len = mask.len();
        let mut visit = |j: usize| {
            if mask[j] == 0 && distance(pixel(j), [p[0], p[1], p[2]]) <= 12 && matches(pixel(j)) {
                mask[j] = 1;
                seeds.push(j);
            }
        };
        if i >= cols {
            visit(i - cols);
        }
        if i + cols < len {
            visit(i + cols);
        }
        if i % cols > 0 {
            visit(i - 1);
        }
        if i % cols + 1 < cols {
            visit(i + 1);
        }
    }

    // Distance inside the selection gives a soft transition on the background
    // side only. Never blur the color of a jacket into the lighting estimate.
    // Two raster passes give the distance to the nearest rejected cell.
    for i in 0..mask.len() {
        if mask[i] == 0 {
            continue;
        }
        let up = if i >= cols { mask[i - cols] } else { 7 };
        let left = if i % cols > 0 { mask[i - 1] } else { 7 };
        mask[i] = 1 + up.min(left).min(6);
    }
    for i in (0..mask.len()).rev() {
        if i + cols < mask.len() {
            mask[i] = mask[i].min(1 + mask[i + cols]);
        }
        if i % cols + 1 < cols {
            mask[i] = mask[i].min(1 + mask[i + 1]);
        }
    }
    for (y, row) in rows.chunks_exact_mut(stride).enumerate() {
        let tint = lighting(light, y as f32 / h as f32);
        let index = y / step * cols;
        let below = (index + cols).min(mask.len() - cols);
        let v = (y % step) as f32 / step as f32;
        let depth = |col: usize| mask[index + col] as f32 * (1. - v) + mask[below + col] as f32 * v;
        for (x, p) in row[stride / 2..]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .take(w / 2)
            .enumerate()
        {
            let col = x / step;
            let u = (x % step) as f32 / step as f32;
            let interior = depth(col) * (1. - u) + depth((col + 1).min(cols - 1)) * u;
            if interior <= 2. || !matches(p) {
                continue;
            }
            let strength =
                ease((interior - 2.) / 5.) * (1. - ease((x as f32 / w as f32 - 0.1) / 0.4));
            for k in 0..3 {
                p[k] = (p[k] as f32 + strength * (tint[k] as f32 - p[k] as f32)).round() as u8;
            }
        }
    }
}

fn lighting(light: &[[u8; 4]; 3], t: f32) -> [u8; 4] {
    std::array::from_fn(|k| {
        let [a, b, c] = light.map(|p| p[k] as f32);
        (a * (1. - t).powi(2) + 2. * b * t * (1. - t) + c * t * t).round() as u8
    })
}

// Trace uninterrupted backdrop from the outside in. On studio portraits
// the edge is usually shaded by the lens. Extend from just before the
// subject instead. Stop at local edges even on clothing close to the paper.
fn studio_margin(rows: &[u8], stride: usize, paper: [u8; 3]) -> Option<(Vec<usize>, [[u8; 4]; 3])> {
    let w = stride / 8;
    if w < 32 {
        return None;
    }
    let h = rows.len() / stride;
    let mut reach = Vec::with_capacity(h);
    let mut anchors = Vec::new();
    for (y, row) in rows.chunks_exact(stride).enumerate() {
        let photo = &row[stride / 2..];
        let mut end = 0;
        for (x, p) in photo.as_chunks::<4>().0.iter().take(w * 2 / 5).enumerate() {
            let near = &photo[x.saturating_sub((w / 128).max(1)) * 4..];
            if p[3] < 250
                || distance(p, paper) > 84
                || distance(p, [near[0], near[1], near[2]]) > 12
            {
                break;
            }
            end = x + 1;
        }
        let safe = end.saturating_sub(w / 48);
        reach.push(safe);
        if safe >= w / 8 && y < h * 2 / 3 {
            let p = &photo[4 * (safe - 1)..];
            anchors.push([p[0], p[1], p[2]]);
        }
    }
    if anchors.len() < (h / 3).max(1) {
        return None;
    }
    let center: [u8; 3] = std::array::from_fn(|k| {
        anchors.sort_unstable_by_key(|s| s[k]);
        anchors[anchors.len() / 2][k]
    });
    // Limit the slope of the boundary in both directions. A single gap
    // between people should never pull a tongue of light into the group.
    let slope = (w / h).max(1);
    for y in 1..h {
        reach[y] = reach[y].min(reach[y - 1] + slope);
    }
    for y in (1..h).rev() {
        reach[y - 1] = reach[y - 1].min(reach[y] + slope);
    }
    let mut light = [[0; 4]; 3];
    for (i, color) in light.iter_mut().enumerate() {
        let mut sum = [0.; 3];
        let mut total = 0.;
        for (y, (&end, row)) in reach.iter().zip(rows.chunks_exact(stride)).enumerate() {
            if end < w / 10 {
                continue;
            }
            let dy = 2. * y as f32 / h as f32 - i as f32;
            let a = (1. - dy * dy).max(0.).powi(2);
            let strip = &row[stride / 2 + 4 * (end - w / 24)..stride / 2 + 4 * end];
            for p in strip.as_chunks::<4>().0 {
                let weight = a
                    * (1. - (distance(p, center) as f32 / 36.).powi(2))
                        .max(0.)
                        .powi(2);
                for k in 0..3 {
                    sum[k] += weight * p[k] as f32;
                }
                total += weight;
            }
        }
        for k in 0..3 {
            color[k] = ((sum[k] + center[k] as f32) / (total + 1.)).round() as u8;
        }
        color[3] = 255;
    }
    Some((reach, light))
}

// A clean gradient (sky, colored paper) carries structure along its full
// height. Preserve that profile only when the entire strip agrees with it.
// Any hard edge or object sends the image back to the robust lighting fit.
fn smooth_profile(rows: &[u8], stride: usize, band: usize) -> Option<Vec<[u8; 4]>> {
    let h = rows.len() / stride;
    if h < 32 || band < 4 {
        return None;
    }
    let mut profile = Vec::with_capacity(h);
    for row in rows.chunks_exact(stride) {
        let strip = &row[stride / 2..][..band * 4];
        let mut sum = [0usize; 3];
        for p in strip.as_chunks::<4>().0 {
            if p[3] != 255 {
                return None;
            }
            for k in 0..3 {
                sum[k] += p[k] as usize;
            }
        }
        let mean = sum.map(|s| ((s + band / 2) / band) as u8);
        if strip
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| distance(p, mean) > 18)
        {
            return None;
        }
        profile.push(mean);
    }
    let radius = (h / 24).max(1);
    let mut light = Vec::with_capacity(h);
    for (y, &p) in profile.iter().enumerate() {
        let window = &profile[y.saturating_sub(radius)..(y + radius + 1).min(h)];
        if window.iter().any(|q| distance(q, p) > 16) {
            return None;
        }
        let [r, g, b] = std::array::from_fn(|k| {
            ((window.iter().map(|q| q[k] as usize).sum::<usize>() + window.len() / 2)
                / window.len()) as u8
        });
        light.push([r, g, b, 255]);
    }
    Some(light)
}

// Fit the light in the background, not the colors of the subject. Start
// with an actual pixel near the median of the upper margin. A flash or a
// sleeve lower down must not shift the reference for the whole picture.
fn margin_light(rows: &[u8], stride: usize, band: usize) -> [[u8; 4]; 3] {
    let h = rows.len() / stride;
    let margin = |y: usize| {
        rows[y * stride + stride / 2..][..band * 4]
            .as_chunks::<4>()
            .0
            .iter()
    };
    let mut samples = Vec::with_capacity(128);
    for j in 0..16 {
        let y = j * (h - 1) / 32;
        for p in margin(y).step_by((band / 8).max(1)) {
            if p[3] > 0 {
                samples.push([p[0], p[1], p[2]]);
            }
        }
    }
    let median = std::array::from_fn(|k| {
        samples.sort_unstable_by_key(|p| p[k]);
        samples.get(samples.len() / 2).map_or(0, |p| p[k])
    });
    let base = samples
        .iter()
        .min_by_key(|p| distance(&p[..], median))
        .copied()
        .unwrap_or(median);

    // Three broad overlapping windows describe continuous light falloff.
    // Reject changes in hue more strongly than changes in illumination.
    // If the entire lower edge is occupied, inherit the upper light.
    let mut sums = [[0f64; 6]; 3];
    for y in 0..h {
        let t = y as f64 / h as f64;
        let mut row = [0f64; 6];
        for p in margin(y) {
            let [r, g, b] = std::array::from_fn(|k| p[k] as f64 - base[k] as f64);
            let chroma = r.max(g).max(b) - r.min(g).min(b);
            let delta = (r.abs().max(g.abs()).max(b.abs()) / 72.).max(chroma / 38.);
            let weight = (1.0 - delta * delta).max(0.).powi(2) * p[3] as f64;
            for k in 0..3 {
                row[k] += weight * p[k] as f64;
            }
            row[3] += weight;
            row[4] += p[3] as f64;
            row[5] += 1.;
        }
        for (i, sum) in sums.iter_mut().enumerate() {
            let a = (1. - ((t - i as f64 * 0.5) / 0.55).powi(2)).max(0.).powi(3);
            for k in 0..6 {
                sum[k] += a * row[k];
            }
        }
    }
    sums.map(|s| {
        let prior = 0.08 * s[4];
        let mut color = [0; 4];
        if s[4] > 0. {
            for k in 0..3 {
                color[k] = ((s[k] + prior * base[k] as f64) / (s[3] + prior)).round() as u8;
            }
            color[3] = (s[4] / s[5] + 1e-6) as u8;
        }
        color
    })
}

/// Compose the artist header once on the cover worker. The right half is the
/// original photograph, the left continues the light falling on its margin.
/// Return straight RGBA at twice the input width and the chosen crop height.
pub fn artist_banner(rgba: &[u8], w: usize, h: usize) -> Option<(Box<[u8]>, usize)> {
    if !valid(rgba, w, h) {
        return None;
    }
    let (height, extra) = framing(rgba, w, h);
    let stride = w.checked_mul(8)?;
    let mut out = vec![0; stride.checked_mul(height)?];
    let (top, body) = out.split_at_mut(extra * stride);
    for (row, src) in body.chunks_exact_mut(stride).zip(rgba.chunks_exact(w * 4)) {
        row[w * 4..].copy_from_slice(src);
    }

    // Diffuse outward from the top instead of stretching the first row.
    // Repeated box filters widen the support smoothly. A star or stray
    // hair at the edge should dissipate, never turn into a vertical line.
    let mut above = rgba[..4 * w].to_vec();
    let mut sums = vec![[0u64; 4]; w + 1];
    for (y, row) in top.chunks_exact_mut(stride).rev().enumerate() {
        let radius = 1 + (y as f32).sqrt() as usize;
        for (i, p) in above.as_chunks::<4>().0.iter().enumerate() {
            let a = p[3] as u64;
            sums[i + 1] =
                std::array::from_fn(|k| sums[i][k] + if k == 3 { a } else { a * p[k] as u64 });
        }
        for (x, p) in row[w * 4..].as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let left = x.saturating_sub(radius);
            let right = (x + radius + 1).min(w);
            let a = sums[right][3] - sums[left][3];
            if let Some(alpha) = std::num::NonZeroU64::new(a) {
                for k in 0..3 {
                    p[k] = ((sums[right][k] - sums[left][k] + a / 2) / alpha) as u8;
                }
                p[3] = ((a + ((right - left) / 2) as u64) / (right - left) as u64) as u8;
            }
        }
        above.copy_from_slice(&row[w * 4..]);
    }

    // A broad curve across the header carries only the studio lighting.
    // Fine detail meets it over a shorter distance, inside the photograph.
    let band = (w / 6).max(1);
    let (reach, colors) = if let Some(profile) = smooth_profile(&out, stride, (w / 4).max(1)) {
        (vec![band; height], profile)
    } else {
        let studio = backdrop(rgba, w, h)
            .filter(|(_, confidence)| *confidence > 0.5)
            .and_then(|(paper, _)| {
                let (reach, light) = studio_margin(&out, stride, paper)?;
                level_backdrop(&mut out, stride, paper, &light);
                Some((reach, light))
            });
        let (reach, light) =
            studio.unwrap_or_else(|| (vec![band; height], margin_light(&out, stride, band)));
        let colors = (0..height)
            .map(|y| lighting(&light, y as f32 / height as f32))
            .collect();
        (reach, colors)
    };
    for (y, (row, tint)) in out.chunks_exact_mut(stride).zip(colors).enumerate() {
        let (wing, photo) = row.split_at_mut(w * 4);
        for pixel in wing.as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&tint);
        }
        let end = reach[y].max((band / 2).max(1));
        for (x, p) in photo
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .take(end)
            .enumerate()
        {
            let weight = (255. * ease((x as f32 / end as f32 - 0.48) / 0.52)).round() as u32;
            let l = (255 - weight) * tint[3] as u32;
            let r = weight * p[3] as u32;
            if let Some(alpha) = std::num::NonZeroU32::new(l + r) {
                for k in 0..3 {
                    p[k] = ((l * tint[k] as u32 + r * p[k] as u32) / alpha) as u8;
                }
            }
            p[3] = ((l + r + 127) / 255) as u8;
        }
    }
    Some((out.into_boxed_slice(), height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_paper_is_continuous_and_the_subject_stays_untouched() {
        for paper in [0, 245] {
            let mut original = [paper, paper, paper, 255].repeat(128 * 128);
            for y in 4..22 {
                for x in 44..90 {
                    let i = (y * 128 + x) * 4;
                    original[i..i + 4].copy_from_slice(&[132, 31, 174, 255]);
                }
            }
            let (height, pad) = framing(&original, 128, 128);
            assert!(pad + 4 >= height * 16 / 100);
            let (banner, _) = artist_banner(&original, 128, 128).unwrap();
            assert_eq!(
                artist_edge(&banner, 256, height),
                Some(u32::from_be_bytes([255, paper, paper, paper]))
            );
            let row = &banner[(pad + 12) * 256 * 4..];
            assert_eq!(&row[..4], &[paper, paper, paper, 255]);
            assert_eq!(&row[128 * 4..129 * 4], &row[..4]);
            assert_eq!(&row[192 * 4..193 * 4], &[132, 31, 174, 255]);
        }
    }

    #[test]
    fn a_small_subject_above_the_rest_of_a_group_keeps_headroom() {
        let mut group = [234, 232, 230, 255].repeat(256 * 256);
        for y in 4..168 {
            let columns = if y < 44 { 88..110 } else { 72..204 };
            for x in columns {
                let v = if (x + y) % 4 < 2 { 148 } else { 52 };
                let i = (256 * y + x) * 4;
                group[i..i + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let (height, pad) = framing(&group, 256, 256);
        assert!(pad + 4 >= height * 18 / 100);
        assert!(pad + 122 < height * 82 / 100);
    }

    #[test]
    fn a_bright_sleeve_at_the_edge_does_not_streak_across_the_stage() {
        let stage = [22, 21, 24, 255];
        let mut photo = stage.repeat(192 * 192);
        for row in photo
            .as_chunks_mut::<{ 192 * 4 }>()
            .0
            .iter_mut()
            .skip(84)
            .take(52)
        {
            for p in row.as_chunks_mut::<4>().0.iter_mut().take(84) {
                p.copy_from_slice(&[50, 201, 168, 255]);
            }
        }
        let (banner, height) = artist_banner(&photo, 192, 192).unwrap();
        for row in banner.as_chunks::<{ 384 * 4 }>().0 {
            assert_eq!(row[0..4], stage);
            assert_eq!(row[192 * 4..193 * 4], stage);
        }
        assert_eq!(artist_edge(&banner, 384, height), Some(0xff161518));
        assert!(banner.as_chunks::<4>().0.contains(&[50, 201, 168, 255]));
    }

    #[test]
    fn studio_floor_follows_the_wall_around_a_silhouette_without_repainting_it() {
        let wall = [224, 220, 216, 255];
        let mut rows = wall.repeat(256 * 128);
        for (y, row) in rows.as_chunks_mut::<1024>().0.iter_mut().enumerate() {
            for (x, pixel) in row[512..].as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let shade = (y.saturating_sub(48) * 2 / 3) as u8;
                if (52..62).contains(&y) && x < 36 {
                    *pixel = [21, 28, 34, 255];
                } else if (30..59).contains(&x) && (79..110).contains(&y) {
                    // Similar hue to the floor, separated by a hard edge.
                    *pixel = [156, 152, 148, 255];
                } else {
                    for channel in &mut pixel[..3] {
                        *channel -= shade;
                    }
                }
            }
        }
        level_backdrop(&mut rows, 1024, [224, 220, 216], &[wall; 3]);
        let at = |x: usize, y: usize| &rows[y * 1024 + 512 + x * 4..][..4];
        assert_eq!(at(9, 112), wall);
        assert_eq!(at(14, 58), [21, 28, 34, 255]);
        assert_eq!(at(42, 94), [156, 152, 148, 255]);
    }

    #[test]
    fn studio_light_comes_from_beside_the_group_not_the_shaded_corner() {
        let mut photo = [225, 222, 217, 255].repeat(256 * 256);
        for (y, row) in photo
            .as_chunks_mut::<{ 256 * 4 }>()
            .0
            .iter_mut()
            .enumerate()
        {
            for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let shade = 50usize.saturating_sub(x) as u8;
                for c in &mut p[..3] {
                    *c -= shade;
                }
                if y >= 48 && (72..176).contains(&x) {
                    p[..3].fill(42);
                }
            }
        }
        let (banner, height) = artist_banner(&photo, 256, 256).unwrap();
        let edge = artist_edge(&banner, 512, height).unwrap().to_be_bytes();
        assert!(distance(&edge[1..], [225, 222, 217]) < 4);
        let row = &banner[512 * 4 * 100..];
        assert_eq!(&row[(256 + 72) * 4..(256 + 73) * 4], &[42, 42, 42, 255]);
    }

    #[test]
    fn a_gradient_keeps_its_position_but_a_foreground_edge_blocks_extension() {
        let mut photo = [0, 100, 170, 255].repeat(128 * 128);
        for (y, row) in photo
            .as_chunks_mut::<{ 128 * 4 }>()
            .0
            .iter_mut()
            .enumerate()
        {
            for p in row.as_chunks_mut::<4>().0 {
                p[0] = y as u8;
            }
        }
        let (banner, height) = artist_banner(&photo, 128, 128).unwrap();
        assert!(smooth_profile(&banner, 256 * 4, 20).is_some());
        for y in 10..height - 10 {
            let row = &banner[y * 256 * 4..];
            assert_eq!(row[0], row[(128 + 32) * 4]);
        }
        let mut noisy = banner;
        noisy[(42 * 256 + 131) * 4] = 250;
        assert!(smooth_profile(&noisy, 256 * 4, 20).is_none());
    }

    #[test]
    fn transparent_pixels_cannot_color_the_extended_margin() {
        let mut photo = [255, 0, 0, 0].repeat(64 * 64);
        for pixel in photo.as_chunks_mut::<8>().0 {
            pixel[..4].copy_from_slice(&[0, 91, 128, 255]);
        }
        let (out, _) = artist_banner(&photo, 64, 64).unwrap();
        assert_eq!(artist_edge(&out, 128, out.len() / (128 * 4)), None);
        for row in out.as_chunks::<{ 128 * 4 }>().0 {
            assert_eq!(row[0], 0);
            assert_eq!(&row[..4], &row[256..260]);
            assert_eq!(row[3], 127);
        }
    }

    #[test]
    fn dark_textured_edges_are_not_a_black_backdrop() {
        let mut photo = [8, 8, 9, 255].repeat(48 * 48);
        for row in photo.as_chunks_mut::<{ 48 * 4 }>().0.iter_mut().step_by(8) {
            for p in row.as_chunks_mut::<4>().0 {
                p[..3].fill(40);
            }
        }
        assert!(backdrop(&photo, 48, 48).is_none());
    }

    #[test]
    fn row_padding_and_orientation_do_not_change_the_fade() {
        let mut rows = vec![];
        let mut columns = vec![];
        let mut padded = vec![];
        for y in 0..9 {
            for x in 0..9 {
                rows.extend_from_slice(&[15, 20 * y, 135, 255]);
                columns.extend_from_slice(&[15, 20 * x, 135, 255]);
            }
            padded.extend_from_slice(&rows[36 * y as usize..]);
            padded.extend_from_slice(&[255, 0, 0, 0]);
        }
        let spread = softness(&rows, 9, 9);
        assert_eq!(spread, softness(&columns, 9, 9));
        assert_eq!(spread, premultiplied_softness(&padded, 9, 9, 40));
        assert_eq!(premultiplied_softness(&padded, 9, 9, 0), 0.0);
    }

    #[test]
    fn solid_graphic_and_transparent_edges() {
        let mut pixels = [21, 166, 207, 255].repeat(9 * 9);
        assert_eq!(softness(&pixels, 9, 9), 1.0);
        for p in pixels.as_chunks_mut::<8>().0 {
            p[..4].copy_from_slice(&[255, 0, 0, 0]);
        }
        assert_eq!(softness(&pixels, 9, 9), 0.0);
        let (out, _) = artist_banner(&pixels, 9, 9).unwrap();
        assert_eq!(out.len() % (18 * 4), 0);
        assert!(artist_banner(&[], 0, 0).is_none());
        assert!(artist_banner(&pixels, usize::MAX, 1).is_none());
        assert_eq!(artist_banner(&pixels[..4], 1, 1).unwrap().1, 1);
    }
}
