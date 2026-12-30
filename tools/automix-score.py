#!/usr/bin/env python3
"""Shortlist rendered DJ transitions for blind listening. Requires NumPy and ffmpeg.

    python3 tools/automix-score.py mixes.tsv > ranked.tsv

Use a tab-separated header with outgoing and incoming song IDs and a local
clip path relative to the manifest. Optional columns are handoff_s (defaults
to the center) and rating (BAD, OK, GOOD, FIRE). Provide at least six seconds
on either side, preferably ten. Use clips up to 90 seconds long.
For long overlaps give exit_s, the last outgoing sound including tails.
Keep at least two seconds after it to hear the incoming deck alone.
For whole-transition listening, also supply entry_s, the incoming deck's
start on the clip clock. The scorer then requires both boundaries and two
seconds of context at each end. Keep negative times for cropped entrances
so a partial render cannot pass as a complete one. span_rise_db and
span_fall_db scan the full overlap and a second beyond each end. Their
_s positions use the clip clock. These diagnostics do not affect rank.

When comparing variants, set sync_s to the clip time of the same point
on the outgoing recording in both versions, with the same playback rate.
Span diagnostics then use the earlier entry and later exit across the pair.
Use an unchanged beat or a shared render origin. The handoff can move.
Include two seconds of context around that entire interval on both clips.

For timing checks, beats_s gives space-separated expected beat times in
seconds on the render clock. To compare the decks, supply out_solo and
in_solo paths to the same render with the other deck muted. Keep the same
start, length, gains and tempo automation. Mark only shared beats. A positive
deck_offset_ms means the incoming deck is late. Timing never affects rank.

Give listeners anonymous clips in random order before revealing the scores.
Keep both songs out of the calibration set when measuring generalization.
FIRE means a standout transition. The rank prioritizes listening, while
risk flags possible audible problems even among the highest scores.
Use --fire-model texture-risk to test the alternative probability estimate.
It changes fire_estimate, audition and --screen samples. It leaves the
listening rank and externally supplied candidate scores alone.

To check how well scores sort alternatives for the same outgoing track,
rate all candidates. Use queue_id for separate draws from the same song.
Within-queue AUC gives each fully rated queue with
both outcomes equal weight. Optional outgoing_genre labels break down
these decisions by the outgoing song's genre without affecting rank.

For selector changes with fixed renders, use replay.tsv --winner-grades grades.tsv.
List every draw in the replay with group, queue, outgoing, shared (prior winner)
and candidate (new winner). Repeat those columns only for changed winners in
grades.tsv, adding before and after (full ratings or B/O/G/F). Optional
preferred_new is 1, 0, tie or - for no paired vote. The new winner's share
includes ties in the denominator. Add outgoing_genre to the replay for
per-genre coverage and changes in FIRE and BAD. No audio is read. For --unseen-from,
add a window column to the replay containing a JSON array of all waiting
song IDs for that decision. The check covers both winners, skipped songs
and unchanged queues. Use consistent recording IDs across manifests.

Use --runs N to compare complete listening runs in a single TSV. For each
group and queue, give step (1 to N), shared_out, shared, candidate_out,
candidate, before and after. Use stable queue entry identifiers and one
grade per branch per step. Both routes start at the same entry. Keep
unchanged steps so the report can count runs with any bad transition.
"""
import argparse
from collections import Counter, defaultdict
import csv
from itertools import groupby
import json
import math
from pathlib import Path
import random
import subprocess
import sys

import numpy as np


RATE = 12000
RATINGS = ("BAD", "OK", "GOOD", "FIRE")


def decode(path):
    if not path.is_file():
        raise ValueError(f"missing clip {path}")
    command = ["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-protocol_whitelist", "file,pipe",
               "-threads", "1", "-i", str(path.resolve()), "-t", "91", "-ac", "1", "-ar", str(RATE),
               "-f", "f32le", "-"]
    result = subprocess.run(command, capture_output=True)
    if result.returncode:
        raise ValueError(result.stderr.decode(errors="replace").strip())
    return np.frombuffer(result.stdout, "<f4")


def db(power):
    return 10 * np.log10(np.maximum(power, 1e-12))


def blocks(x, size=40):
    return x[:len(x) // size * size].reshape(-1, size).mean(axis=1)


def release(bands):
    # For each possible landing within 2.4 s of the handoff, compare the
    # last second with the preceding groove and three seconds afterward.
    # A bass cut with the highs still playing and a sustained return must
    # coincide. A single loud transient or a hard mute earns no bonus.
    low = bands[:, :2].sum(axis=1)
    high = bands[:, 6:].sum(axis=1)
    x = np.stack([blocks(y, 20) for y in (low, high, bands.sum(axis=1))], axis=1)
    best = 0.0
    for i in range(max(20, len(x) // 2 - 12), min(len(x) - 14, len(x) // 2 + 13)):
        before = db(x[i-20:i-10].mean(axis=0))
        gap = x[i-5:i]
        if np.any(db(gap[:, 2]) < before[2] - 30) or before[1] < before[2] - 40:
            continue
        dip = db(gap.mean(axis=0))
        after = db(np.percentile(x[i:i+15], 25, axis=0))
        bass, _, level = np.minimum(before, after) - dip
        lift = dip[1] - before[1]
        best = max(best, min(level / 1.5, bass / 3, (lift + 5) / 3, 2.0))
    return best


def pulse(flux):
    # Compare autocorrelations on a common beat period, including its
    # multiples through a four-beat bar. One frame every 10 ms.
    centered = flux - flux.mean()
    c = np.correlate(centered, centered, "full")[len(flux)-1:]
    lag = np.arange(29, 86)
    return (c[lag] + .65*c[2*lag] + .4*c[3*lag] + .3*c[4*lag]) / max(c[0], 1e-10)


def recurrence(bands, lag):
    """Does the incoming figure return at this lag in 50 ms blocks?"""
    # Subtract each band's steady level so a continuous pad cannot
    # masquerade as a repeating rhythmic figure.
    x = bands[len(bands) // 2:]
    x = x[:len(x) // 5 * 5].reshape(-1, 5, x.shape[1]).mean(axis=1)
    x -= x.mean(axis=0)
    if len(x) < lag + 20 or np.linalg.norm(x) < 1e-8:
        return None

    def similarity(offset):
        a, b = x[:-offset], x[offset:]
        return float((a * b).sum() / max(1e-10, np.linalg.norm(a) * np.linalg.norm(b)))

    return max(similarity(offset) for offset in range(lag - 1, lag + 2))


def groove(bands, clock):
    # Pulse lags are in 10 ms frames. Allow the hats and fills to
    # change while the lows answer every two beats and the midrange
    # repeats over four. An uncertain pulse gives no evidence.
    if clock.max() < .1:
        return 0.0
    beat = 29 + int(np.argmax(clock))
    envelope = bands ** .25
    bass = recurrence(envelope[:, :2], round(2 * beat / 5))
    body = recurrence(envelope[:, 2:6], round(4 * beat / 5))
    low = 0 if bass is None else np.clip((bass - .37) / .34, -2.5, 2.5)
    mid = 0 if body is None else np.clip((body - .28) / .24, -2.5, 2.5)
    return 1.75 * low + mid


def contrast(bands):
    """Sustained lift across the mix and the sharpest loss of treble in dB."""
    power = blocks(bands.sum(axis=1), 20)
    high = blocks(bands[:, 6:].sum(axis=1), 20)

    def smooth(x):
        return db(np.convolve(x, np.ones(3) / 3, mode="valid"))

    def change(x):
        center = len(x) // 2
        return x[center+10:center+24].mean() - x[center-24:center-10].mean()

    # A single kick, or a briefly muted fader, says little about
    # what the next band contributes once it takes over.
    top = smooth(high)
    lift = np.clip(change(smooth(power)), -4, 3) + .4 * np.clip(change(top), -8, 6)
    return lift, np.max(top[:-3] - top[3:])


def attack_times(audio, beats, solo=False):
    """Keep the original beat index so a rest cannot move later pairs."""
    if len(beats) < 4 or not np.isfinite(beats).all() or np.min(np.diff(beats)) < .2 - 1e-9:
        raise ValueError("beats_s needs at least four increasing beat times at least 0.2 s apart")
    if beats[0] < .12 or beats[-1] > len(audio) / RATE - .12:
        raise ValueError("leave at least 120 ms of audio around each expected beat")
    # Positive spectral changes every 5 ms, over 20 ms frames. Keep
    # only a local peak above the neighboring noise and a clip floor.
    hop = RATE // 200
    win = 4 * hop
    frames = np.lib.stride_tricks.sliding_window_view(audio, win)[::hop]
    mag = np.abs(np.fft.rfft(frames * np.hanning(win)))
    flux = np.maximum(0., np.diff(mag, axis=0)).sum(axis=1)
    times = (np.arange(len(flux)) + 2.5) * hop / RATE
    floor = max(1e-8, .03 * flux.max())
    # Give a late deck room to drift, but stay clear of subdivisions at
    # fast tempos. The mixed-clip check retains its original 90 ms window.
    radius = min(.11, .35 * np.min(np.diff(beats))) if solo else .09
    hits = np.full(len(beats), np.nan)
    for j, beat in enumerate(beats):
        left, right = np.searchsorted(times, [beat - radius, beat + radius])
        left, right = max(1, left), min(len(flux) - 1, right)
        local = flux[left:right]
        i = left + int(local.argmax())
        if flux[i] <= max(floor, 3 * np.median(local)) or flux[i] < max(flux[i-1], flux[i+1]):
            continue
        # Two comparable attacks outside the same 20 ms analysis frame
        # could be a ghost note and the main hit in either order.
        if solo and np.any(local[np.abs(np.arange(left, right) - i) >= 4] >= .6 * flux[i]):
            continue
        hits[j] = times[i]
    return hits


def beat_errors(audio, beats):
    """Check audible attacks against expected beat times in the rendered clip.

    A changing tempo needs the actual clock. Do not infer this grid from
    the render itself or snap an intentional offbeat to the nearest beat.
    """
    errors = 1000 * (attack_times(audio, beats) - beats)
    errors = errors[np.isfinite(errors)]
    # A quiet passage with one coincident hit is not a verified lock.
    return dict(attacks=len(errors), expected=len(beats),
                offset_ms=np.median(errors) if len(errors) >= 4 else "",
                p90_ms=np.percentile(np.abs(errors), 90) if len(errors) >= 4 else "")


def deck_errors(outgoing, incoming, beats):
    """Separate steady offset from drift using coincident, unambiguous hits."""
    if len(outgoing) != len(incoming) or not np.isfinite(outgoing).all() or not np.isfinite(incoming).all():
        raise ValueError("isolated decks need equal length and finite audio")
    delta = 1000 * (attack_times(incoming, beats, solo=True) - attack_times(outgoing, beats, solo=True))
    both = np.isfinite(delta)
    t, delta = np.asarray(beats)[both], delta[both]
    result = dict(paired_attacks=len(t), deck_offset_ms="", deck_p90_ms="", deck_drift_ms_s="")
    if len(t) < 4 or 2 * len(t) < len(beats):
        return result
    # Short baselines amplify frame jitter. Use the median slope across
    # distant pairs and check for a coherent trend before reporting it.
    elapsed = t - t[0]
    i, j = np.where(elapsed[:, None] - elapsed >= elapsed[-1] / 3)
    slope = np.median((delta[i] - delta[j]) / (elapsed[i] - elapsed[j]))
    residual = delta - elapsed * slope
    if np.percentile(np.abs(residual - np.median(residual)), 75) > 15:
        return result
    result.update(deck_offset_ms=np.median(delta), deck_p90_ms=np.percentile(np.abs(delta), 90))
    if len(t) >= 6 and elapsed[-1] >= max(2., .6 * (beats[-1] - beats[0])):
        result["deck_drift_ms_s"] = slope
    return result


def solo_timing(base, row, beats, length):
    old, new = row.get("out_solo"), row.get("in_solo")
    if not old and not new:
        return dict(paired_attacks="", deck_offset_ms="", deck_p90_ms="", deck_drift_ms_s="")
    if not (old and new and beats):
        raise ValueError("deck timing needs out_solo, in_solo and beats_s")
    paths = [base / item for item in (old, new, row["clip"])]
    if len({p.resolve() for p in paths}) < 3:
        raise ValueError("use distinct clips for the mix and isolated decks")
    outgoing, incoming = decode(paths[0]), decode(paths[1])
    if len(outgoing) != length or len(incoming) != length:
        raise ValueError("isolated decks must match the mixed clip length")
    return deck_errors(outgoing, incoming, beats)


def exposed_attack(x):
    """Excess 50 ms rise near the handoff above the accents on either side."""
    # The long-term level meter misses a whole DJ cut. Compare five
    # 10 ms frames at a time, with a floor relative to this recording.
    power = blocks(x.astype(float)**2, RATE // 100)
    frames = np.lib.stride_tricks.sliding_window_view(power, 5).mean(axis=1)
    level = db(np.maximum(frames, max(1e-12, np.percentile(frames, 95) * .001)))
    rise = np.maximum(0., level[5:] - level[:-5])
    ms = (np.arange(len(rise)) + 5) * 10 - len(x) * 500 / RATE
    # A rare but regular drum pickup can rise more sharply than a
    # typical frame. Compare against the strongest attack in each
    # half-second, leaving a guard around the transition.
    def reference(flank):
        peaks = flank[:len(flank) // 50 * 50].reshape(-1, 50).max(axis=1)
        return np.percentile(peaks, 95)

    baseline = max(reference(rise[ms < -2000]), reference(rise[ms > 2000]))
    i = int(np.argmax(np.where(abs(ms) <= 1000, rise, -1.)))
    return max(0., rise[i] - baseline), round(ms[i]) if rise[i] > baseline else 0


def seam_spike(x):
    """Strongest isolated edge within three seconds of the handoff.

    Look for one millisecond that sticks out on *both* sides. A drum
    attack normally has a noisy decay, a splice can have quiet samples
    on either side. Use adjacent bins around the peak as a guard for
    resampling. Floor the reference to ignore faint isolated noise.
    """
    half = len(x) // 2
    ms = RATE // 1000
    segment = x[half - 3 * RATE:half + 3 * RATE]
    curvature = np.abs(np.diff(segment, n=2))
    peak = curvature[:len(curvature) // ms * ms].reshape(-1, ms).max(axis=1)
    window = np.lib.stride_tricks.sliding_window_view(peak, 25)
    sides = np.maximum(window[:, :11].max(axis=1), window[:, -11:].max(axis=1))
    ratio = window[:, 12] / np.maximum(sides, .01)
    i = int(np.argmax(ratio))
    # Report time relative to the handoff, even for an off-center clip.
    return 20 * np.log10(max(1., ratio[i])), i + 12 - 3000 if ratio[i] > 1 else 0


def silence_run(audio, at):
    """Longest near-silence in the entire render, including clipped runs at either end."""
    power = blocks(np.square(audio, dtype=float), RATE // 10)
    # A quiet master should not look like a pause. Reference a loud
    # passage rather than the single loudest sample.
    silent = power <= np.percentile(power, 95) * 1e-5
    edges = np.flatnonzero(np.diff(silent, prepend=False, append=False))
    if not len(edges):
        return 0, 0
    lengths = edges[1::2] - edges[::2]
    best = int(np.argmax(lengths))
    return int(lengths[best]) * 100, int(edges[2 * best]) * 100 - round(at * 1000 / RATE)


def sustained_rise(x):
    """Largest sustained level step within three seconds of the handoff."""
    center = len(x) // 2
    rise, ms = level_step(x[center-4*RATE:center+4*RATE])
    return (rise, ms - 4000) if rise else (0., 0)


def level_step(x):
    """Sustained rise and milliseconds from the start of this excerpt."""
    # The first beat can arrive after a nominal fade has finished.
    # Require both following half-seconds to stay up. A median over
    # five 100 ms blocks keeps a lone crash from lifting either side.
    energy = blocks(x ** 2, RATE // 10)
    windows = np.lib.stride_tricks.sliding_window_view(energy, 5)
    level = db(np.median(windows, axis=1))
    # A digital gap has no finite reference. Bound it relative to
    # the surrounding passage, independent of the file's gain.
    level = np.maximum(level, level.max() - 30)
    before = level[5:-10]
    after = np.minimum(level[10:-5], level[15:])
    rises = after - before
    best = int(np.argmax(rises))
    return (float(rises[best]), (best + 10) * 100) if rises[best] > 0 else (0., 0)


def check_span(row, frames):
    """Validate the rendered span before a clipped example reaches a listener."""
    if not row.get("entry_s") or not row.get("exit_s"):
        raise ValueError("whole transitions require entry_s and exit_s")
    start, end = float(row["entry_s"]), float(row["exit_s"])
    if not 2 <= start <= end <= frames / RATE - 2:
        raise ValueError("include the full transition and two seconds on both sides")


def shared_spans(reader):
    # Read only metadata before decoding. The 100 ms analysis grid must
    # start on the same musical instant even when a pickup gets longer.
    spans = {}
    for row in reader:
        if not all(row.get(k) for k in ("outgoing", "incoming", "entry_s", "exit_s", "sync_s")):
            raise ValueError("aligned variants need outgoing, incoming, entry_s, exit_s and sync_s")
        if "queue_id" in row:
            row["queue_id"] = (row["queue_id"] or "").strip()
        key = pair_key(row)
        start, end, sync = (float(row[k]) for k in ("entry_s", "exit_s", "sync_s"))
        if not all(map(math.isfinite, (start, end, sync))) or start > end:
            raise ValueError("invalid aligned transition times")
        left, right = start - sync, end - sync
        old_left, old_right = spans.get(key, (left, right))
        spans[key] = min(left, old_left), max(right, old_right)
    return spans


def aligned_span(row, spans):
    left, right = spans[pair_key(row)]
    sync = float(row["sync_s"])
    # Quantize to samples before the context check at exactly two seconds.
    return dict(entry_s=round((left + sync) * RATE) / RATE, exit_s=round((right + sync) * RATE) / RATE)


def span_steps(audio, row):
    """Catch a late deck cut or early jump far from the bass exchange."""
    check_span(row, len(audio))
    left = round(float(row["entry_s"]) * RATE) - 2 * RATE
    right = round(float(row["exit_s"]) * RATE) + 2 * RATE
    x = audio[left:right].astype(float)
    x /= max(np.max(np.abs(x)), 1e-12)
    rise, forward = level_step(x)
    fall, backward = level_step(x[::-1])
    return dict(span_rise_db=rise, span_rise_s=left / RATE + forward / 1000 if rise else "",
                span_fall_db=fall, span_fall_s=right / RATE - backward / 1000 if fall else "")


def exit_drop(audio, exit_s):
    """Signed level loss at the final exit, even outside the handoff window."""
    if not .8 <= exit_s <= len(audio) / RATE - 2:
        raise ValueError("exit_s needs 0.8 seconds before the exit and two seconds after it")
    end = round(exit_s * RATE)
    size = round(.8 * RATE)
    x = audio[end-size:end+size].astype(float)
    if not np.isfinite(x).all():
        raise ValueError("invalid audio at exit")
    power = (x.reshape(2, size) ** 2).mean(axis=1)
    before, after = db(power / max(1e-20, power.max()))
    return before - after


def phrase_matches(queries, frames, starts):
    """Match each 1.5 s figure elsewhere in the arrival, allowing local tempo changes."""
    cost = 1 - np.einsum("qtb,nb->qtn", queries, frames)
    for row, start in enumerate(starts):
        # Exclude the figure itself and half a second on both sides.
        cost[row, :, max(0, start - 10):start + queries.shape[1] + 10] = np.inf

    def advance(values, count):
        return np.pad(values[:, :-count], ((0, 0), (count, 0)), constant_values=np.inf)

    # Free start and end. Each step matches 1:1, 1:2 or 2:1 frames.
    # Charge for warping so a straight repeat beats a loose match.
    previous = cost[:, 0]
    older = np.full_like(previous, np.inf)
    for t in range(1, queries.shape[1]):
        straight = advance(previous, 1)
        skip = advance(previous, 2) + .1
        hold = advance(older, 1) + cost[:, t - 1] + .1
        older, previous = previous, np.minimum(np.minimum(straight, skip), hold) + cost[:, t]
    return 1 - previous.min(axis=1) / queries.shape[1]


def arrival_recurrence(x):
    """Do the attacks recur in order more often than in reverse? No beat grid required."""
    center = len(x) // 2
    radius = min(center, 8 * RATE)
    frames = np.lib.stride_tricks.sliding_window_view(x[center-radius:center+radius], 1024)[::120]
    power = np.abs(np.fft.rfft(frames * np.hanning(1024))) ** 2
    edges = np.unique(np.searchsorted(np.fft.rfftfreq(1024, 1 / RATE), np.geomspace(40, 5800, 19)))
    bands = np.add.reduceat(power[:, :edges[-1]], edges[:-1], axis=1) ** .25
    attacks = np.maximum(0, np.diff(bands, axis=0))
    # Pool into 50 ms slices and give quiet bands a chance to count.
    pooled = attacks[:len(attacks) // 5 * 5].reshape(-1, 5, attacks.shape[1]).mean(axis=1)
    after = pooled[len(pooled) // 2:]
    after = after / (after.mean(axis=0) + .02 * after.mean() + 1e-8)
    after -= after.mean(axis=0)
    after /= np.maximum(np.linalg.norm(after, axis=1, keepdims=True), 1e-8)
    starts = range(0, len(after) - 30, 8)
    queries = np.stack([after[i:i+30] for i in starts])
    forward = phrase_matches(queries, after, starts)
    reverse = phrase_matches(queries[:, ::-1], after, starts)
    return float(np.mean(forward - reverse))


def texture_score(spectrum, score):
    """Rank renders within a queue using changes in tone and attacks around the handoff."""
    # The same 10 ms frames as the main score, with narrower midrange bands.
    bands = np.add.reduceat(spectrum, [2, 5, 8, 12, 17, 24, 34, 48, 68, 96, 136, 192, 272, 384], axis=1)
    tone = bands ** .25
    attacks = np.maximum(0, np.diff(tone, axis=0, prepend=tone[:1]))

    def unit(x):
        return x / (np.linalg.norm(x, axis=1, keepdims=True) + 1e-8)

    def distance(x, center=False):
        # 200 ms at a time. The squared distance of the two means equals
        # within-side similarity minus cross-side similarity, in linear time.
        pooled = unit(x[:len(x) // 20 * 20].reshape(-1, 20, x.shape[1]).mean(axis=1))
        if center:
            pooled = unit(pooled - pooled.mean(axis=0))
        mid = len(pooled) // 2
        delta = pooled[:mid].mean(axis=0) - pooled[mid:].mean(axis=0)
        return delta @ delta

    def trend(x):
        return x[-8:].mean() - x[:8].mean()

    lead = blocks(np.log(tone[:, 4:8].sum(axis=1) + 1e-6))
    high = blocks(np.log(tone[:, -4:].sum(axis=1) + 1e-6))
    drive = np.log(attacks.sum(axis=1) + 1e-6)
    within = drive[:len(drive) // 40 * 40].reshape(-1, 40).std(axis=1).mean()
    energy = blocks(drive)
    # Frozen on 360 blind grades. Each row gives the value, training
    # mean, standard deviation and blended logistic coefficient for
    # FIRE (60%), GOOD or better (30%) and avoiding BAD (10%).
    terms = (
        (score, -6.1644620043, 6.78591952, .080807097),
        (trend(lead), -.1552489726, .4040170719, .0737903895),
        (distance(attacks, center=True), .3990040384, .323703631, -.113068261),
        (distance(tone), .1067003133, .1054125298, -.0543544572),
        (energy.std() / max(within, 1e-6), .3829629734, .1451872593, -.073832769),
        (np.median(high) - high.min(), .8133187892, .5096864848, -.1200174225),
        (trend(energy), -.2343314244, .6272519391, .0317994886),
    )
    return sum(weight * np.clip((x - mean) / scale, -2.5, 2.5) for x, mean, scale, weight in terms)


def band_holes(bands):
    """Sustained spectral loss around the handoff relative to both sides.

    Use twelve half-second slices centered on the exchange. Compare the
    middle three seconds against the quieter flank in each band. A move
    from a bright song to a darker one alone should not count as a hole.
    """
    step = RATE // 120 // 2
    center = len(bands) // 2
    profile = bands[center - 6 * step:center + 6 * step].reshape(12, step, -1).mean(axis=1)
    total = profile.sum(axis=1)
    level = db(total)
    # Near silence, a spectral ratio describes noise. Leave those slices
    # to the silence and drop checks.
    audible = level >= level.max() - 24
    result = {}
    for name, power in (("bass", profile[:, :2].sum(axis=1)), ("treble", profile[:, 6:].sum(axis=1))):
        relative = db(power) - level
        depth = offset = 0
        if audible[:3].all() and audible[-3:].all():
            reference = min(np.median(relative[:3]), np.median(relative[-3:]))
            if reference > -35:
                for i in range(3, 8):
                    loss = reference - max(relative[i:i + 2])
                    if audible[i:i + 2].all() and loss > depth:
                        depth, offset = float(loss), (i - 6) * 500
        result[name + "_hole_db"] = depth
        result[name + "_hole_ms"] = offset
    return result


def measure(audio, handoff=None, *, texture=False):
    if len(audio) > 90 * RATE:
        raise ValueError("use a clip of at most 90 seconds")
    if handoff is not None and not 0 <= handoff <= len(audio) / RATE:
        raise ValueError("handoff outside clip")
    at = len(audio) // 2 if handoff is None else round(handoff * RATE)
    radius = min(at, len(audio) - at, 10 * RATE)
    if radius < 6 * RATE:
        raise ValueError("need at least six seconds on each side")
    x = audio[at-radius:at+radius].astype(float)
    if not np.isfinite(audio).all() or np.max(np.abs(x)) < 1e-6:
        raise ValueError("silent or invalid audio")
    x /= np.max(np.abs(x))
    frames = np.lib.stride_tricks.sliding_window_view(x, 960)[::120]
    spectrum = np.abs(np.fft.rfft(frames * np.hanning(960))) ** 2
    # Bands starting at 25, 75, 150, 300, 600, 1200, 2400 and 4000 Hz.
    bands = np.add.reduceat(spectrum, [2, 6, 12, 24, 48, 96, 192, 320], axis=1)
    level = db(blocks(bands.sum(axis=1)))
    bass = db(blocks(bands[:, :2].sum(axis=1)))
    high = db(blocks(bands[:, 6:].sum(axis=1))) - level
    mid = db(blocks(bands[:, 4:6].sum(axis=1))) - level
    change = np.maximum(0, np.diff(bands ** .25, axis=0))
    flux = change.sum(axis=1)
    span = len(flux) * 2 // 5
    clock = pulse(flux[-span:])
    common = np.minimum(pulse(flux[:span]), clock).max()
    first, last = slice(0, len(level) // 3), slice(-len(level) // 3, None)
    attacks = np.vstack((np.zeros(bands.shape[1]), change))
    body = attacks[:, 2:6].sum(axis=1)
    snap = np.sqrt(blocks(body**2)) / (blocks(body) + 1e-8)
    ticks = blocks(attacks[:, 6:].sum(axis=1)) / (blocks(bands[:, 6:].sum(axis=1))**.25 + 1e-8)
    # Fixed centers and scales from 177 equally weighted song pairs.
    # The same clip must score identically alone and in a new batch.
    def z(value, center, scale):
        return np.clip((value - center) / scale, -2, 2)

    hold = z(np.percentile(bass[last], 25) - np.median(level), -7.57, 7.58)
    rhythm = z(np.median(ticks[first]), .0416, .0154)
    impact = z(np.median(snap[first]), 1.644, .206)
    drift = (z(high.std(), 3.56, 1.64) + z(mid.std(), 3.13, 1.24)) / 2
    edge = z(abs(np.median(high[last]) - np.median(high[first])), 3.20, 3.29)
    loss = z(np.median(level) - level.min(), 5.95, 3.57)
    jump = z(np.diff(level).max(), 5.46, 2.93)
    imbalance = drift + (edge + loss + jump) / 2 - z(common, .819, .375)
    steady = hold + rhythm + impact - drift
    payoff = release(bands)
    lift, treble_loss = contrast(bands)
    score = steady + 1.5 * payoff + .9 * lift - .45 * imbalance - .35 * max(0, treble_loss - 8)
    pattern = groove(bands, clock)
    score += pattern
    imbalance += .5 * (treble_loss - lift)
    # A weak arrival merits a second listen. Keep this independent of
    # the FIRE estimate, especially for sparse or through-composed music.
    risk = -arrival_recurrence(x)
    # Let listeners inspect the splice independently. A real snare
    # can also be sharp, so don't penalize the rank on this evidence.
    attack_db, attack_ms = exposed_attack(x)
    spike_db, spike_ms = seam_spike(x)
    rise_db, rise_ms = sustained_rise(x)
    # Reverse the same test to require an established level before a drop.
    fall_db, reversed_ms = sustained_rise(x[::-1])
    quiet_ms, quiet_start_ms = silence_run(audio, at)
    result = dict(score=score, groove=pattern, steady=steady, payoff=payoff, lift=lift, treble_loss=treble_loss,
                risk=risk, imbalance=imbalance, spike_db=spike_db, spike_ms=spike_ms,
                excess_attack_db=attack_db, excess_attack_ms=attack_ms,
                rise_db=rise_db, rise_ms=rise_ms, fall_db=fall_db, fall_ms=-reversed_ms,
                quiet_ms=quiet_ms, quiet_start_ms=quiet_start_ms)
    result.update(band_holes(bands))
    if texture:
        result["candidate_score"] = texture_score(spectrum, score)
    return result


# Binary logistic fit on 316 distinct, individually rated transitions
# (54 FIRE). Estimate the yield of a listening batch, not a verdict on
# an individual clip. Keep the ordering independent of the test panel.
FIRE_FLOOR = 0.21


def fire_estimate(score):
    logit = 0.20131102 * (float(score) / 4) - 1.31716262
    return 1 / (1 + math.exp(-max(-700.0, logit)))


def texture_fire_estimate(texture, risk):
    """Experimental probability of FIRE, fitted on 542 blind clip grades."""
    # Match the standardized two-feature fit in automix-fire.py --calibrate.
    # These coefficients are frozen so new grades cannot leak into predictions.
    tone = np.clip((texture - .17837128) / .22168971, -2.5, 2.5)
    danger = np.clip((risk + .08751901) / .08297032, -2.5, 2.5)
    return 1 / (1 + math.exp(1.44180554 - .32704904 * tone + .27224287 * danger))


def screening(rows):
    selected = [r for r in rows if r["fire_estimate"] >= FIRE_FLOOR]
    text = f"FIRE screen kept {len(selected)}/{len(rows)}"
    # Precision and recall need ratings on both sides of the cutoff.
    if all(r.get("rating") for r in rows):
        found = Counter(r["rating"] for r in selected)
        total = sum(r["rating"] == "FIRE" for r in rows)
        text += f", found {found['FIRE']} of {total} FIRE, {found['BAD']} BAD among picks"
        if rows:
            expected = sum(r["fire_estimate"] for r in rows)
            error = sum((r["fire_estimate"] - (r["rating"] == "FIRE")) ** 2 for r in rows)
            text += f", expected {expected:.1f} FIRE overall, Brier {error / len(rows):.4f}"
    return text


def screen_panel(ranked, rng):
    # Balance the two sides *inside* each genre. Otherwise the detector
    # could win by only recognizing the dominant style in the library.
    groups = grouped_by_genre(ranked) if "outgoing_genre" in ranked[0] else [(None, ranked)]
    selection = []
    for _, rows in groups:
        above = [r for r in rows if r["fire_estimate"] >= FIRE_FLOOR]
        below = [r for r in rows if r["fire_estimate"] < FIRE_FLOOR]
        count = min(len(above), len(below), (len(above) + len(below) + 9) // 10)
        selection.extend(("screen", r) for r in rng.sample(above, count))
        selection.extend(("control", r) for r in rng.sample(below, count))
    if not selection:
        raise ValueError("the FIRE screen needs clips on both sides of the cutoff in at least one genre")
    rng.shuffle(selection)
    return selection


def pair_key(row):
    # Two shuffles can offer the same song against different alternatives.
    return row.get("queue_id"), row["outgoing"], row["incoming"]


def shortlist(rows):
    # Variants of one transition get a single place in both the listening
    # queue and the evaluation. Select by sound before consulting labels.
    seen = set()
    for row in sorted(rows, key=lambda r: -r["score"]):
        pair = pair_key(row)
        if pair not in seen:
            seen.add(pair)
            yield row


def auc_value(rows, key, label):
    positive = [r[key] for r in rows if r["rating"] == label]
    negative = [r[key] for r in rows if r["rating"] != label]
    if not positive or not negative:
        return None
    # The number below each positive, plus half the exact ties.
    negative.sort()
    below = np.searchsorted(negative, positive, side="left")
    through = np.searchsorted(negative, positive, side="right")
    return (below + through).mean() / (2 * len(negative))


def auc(rows, key, label):
    value = auc_value(rows, key, label)
    return "n/a" if value is None else f"{value:.3f}"


def queue_auc(groups, key, label, unit="queue", *, lower=False):
    # A large queue can otherwise dominate the comparison.
    # An all-FIRE queue has a guaranteed win but no ranking evidence.
    values = [value for g in groups if (value := auc_value(g, key, label)) is not None]
    if not values:
        return "n/a"
    if lower:
        values = [1 - value for value in values]
    count = f"1 {unit}" if len(values) == 1 else f"{len(values)} {unit}s"
    return f"{np.mean(values):.3f} ({count})"


def choices(ranked):
    """Compare alternatives from the same song. Give each queue one vote."""
    groups = defaultdict(list)
    for row in ranked:
        groups[row.get("queue_id"), row["outgoing"]].append(row)
    return [group for group in groups.values() if len(group) >= 2]


def challenges(groups):
    """Where the top FIRE score and lowest arrival risk disagree, compare both."""
    for group in groups:
        top = group[0]
        alternative = min(group, key=lambda row: row["risk"])
        if alternative["risk"] < top["risk"]:
            yield top, alternative


def challenge_results(groups):
    pairs = list(challenges(groups))
    if not pairs:
        return "no lower-risk alternatives"
    before, after = (Counter(row["rating"] for row in side) for side in zip(*pairs))
    return (f"{len(pairs)} lower-risk alternatives "
            f"(FIRE {before['FIRE']} to {after['FIRE']}, BAD {before['BAD']} to {after['BAD']})")


def disagreements(groups):
    """Compare frozen ranks on the same candidates. Leave tied winners in place."""
    for group in groups:
        other = max(group, key=lambda row: row["candidate_score"])
        if other is not group[0]:
            yield group[0], other


def fire_precision(ranked, key):
    """Average precision across score thresholds, counting all ties at once."""
    found = total = 0
    weighted = 0.
    for _, group in groupby(sorted(ranked, key=lambda r: -r[key]), key=lambda r: r[key]):
        previous = found
        for row in group:
            total += 1
            found += row["rating"] == "FIRE"
        weighted += (found - previous) * found / total
    return f"{weighted / found:.3f}" if found else "n/a"


def half_recall(rows, key):
    """Listening cost at 50% FIRE recall. Include all ties at the cutoff."""
    count = sum(r["rating"] == "FIRE" for r in rows)
    if not count:
        return "n/a"
    ordered = sorted(rows, key=lambda r: -r[key])
    threshold = [r[key] for r in ordered if r["rating"] == "FIRE"][(count - 1) // 2]
    heard = [r for r in ordered if r[key] >= threshold]
    bad = sum(r["rating"] == "BAD" for r in heard)
    return f"{len(heard)}/{len(rows)} clips with {bad} BAD"


def ranking_check(ranked, compare=False):
    """A model that filters out defects can still confuse GOOD and FIRE."""
    if not ranked or not all(row.get("rating") for row in ranked):
        return f"{len(ranked)} pairs, incomplete ratings"
    hard = [row for row in ranked if row["rating"] in ("GOOD", "FIRE")]
    count = (len(ranked) + 9) // 10

    def summary(key):
        # A quantized challenger can assign the top rank to every
        # clip. Input order (usually the old score) must not break ties.
        cutoff = sorted((r[key] for r in ranked), reverse=True)[count - 1]
        top = Counter(r["rating"] for r in ranked if r[key] >= cutoff)
        return (f"FIRE AUC {auc(ranked, key, 'FIRE')}, FIRE vs GOOD {auc(hard, key, 'FIRE')}, "
                f"FIRE average precision {fire_precision(ranked, key)}, "
                f"top {sum(top.values())} found {top['FIRE']} FIRE and {top['BAD']} BAD, "
                f"half of FIRE requires {half_recall(ranked, key)}")

    text = f"{len(ranked)} pairs, {len(hard)} GOOD or FIRE, {summary('score')}"
    if compare:
        text += f" | candidate {summary('candidate_score')}"
    return text


def listener_check(ranked, compare):
    """Count FIRE only when both listeners agree. Keep every BAD warning."""
    paired = [r for r in ranked if r.get("rating") and r.get("second_rating")]
    if len(paired) != len(ranked):
        return f"{len(paired)}/{len(ranked)} rated twice, incomplete ratings"
    grades = [(r["rating"], r["second_rating"]) for r in paired]
    exact = sum(a == b for a, b in grades)
    both = sum(a == b == "FIRE" for a, b in grades)
    split = sum((a == "FIRE") != (b == "FIRE") for a, b in grades)
    bad = sum("BAD" in pair for pair in grades)
    floor = [dict(r, rating=min(pair, key=RATINGS.index)) for r, pair in zip(paired, grades)]
    return (f"{exact}/{len(paired)} exact, {both} shared FIRE, {split} split FIRE, {bad} BAD from either"
            f" | Lower grade — {ranking_check(floor, compare)}")


def queue_quality(ranked, compare=False):
    """Distinguish a poor choice from a queue with no good option."""
    groups = choices(ranked)
    if not groups or not all(r.get("rating") for g in groups for r in g):
        return None
    good = {"GOOD", "FIRE"}
    hard = [[r for r in g if r["rating"] in good] for g in groups]
    playable = [g for g in groups if any(r["rating"] in good for r in g)]
    # Only queues containing a standout and at least one alternative
    # to it can tell us whether the selector recognizes a standout.
    contested = [g for g in groups if 0 < sum(r["rating"] == "FIRE" for r in g) < len(g)]

    def metrics(key):
        def winner(g):
            return max(g, key=lambda r: r[key])["rating"]

        found = sum(winner(g) == "FIRE" for g in contested)
        missed = sum(winner(g) not in good for g in playable)
        bad = sum(winner(g) == "BAD" for g in playable)
        return (f"contested FIRE {found}/{len(contested)}, missed GOOD or better {missed}/{len(playable)} "
                f"({bad} BAD), within-queue FIRE vs GOOD {queue_auc(hard, key, 'FIRE')}")

    report = f"{len(groups) - len(playable)}/{len(groups)} queues lack a GOOD or better option | {metrics('score')}"
    if compare:
        report += f" | candidate {metrics('candidate_score')}"
    return report


def compare_choices(ranked):
    groups = choices(ranked)
    pairs = list(disagreements(groups))
    text = f"Different winners on {len(pairs)}/{len(groups)} queues"
    if not pairs or not all(a.get("rating") and b.get("rating") for a, b in pairs):
        return text
    before, after = (Counter(row["rating"] for row in side) for side in zip(*pairs))
    # Equal totals can hide a new failure on a previously good queue.
    def changes(label):
        kept = sum(a["rating"] == b["rating"] == label for a, b in pairs)
        return after[label] - kept, before[label] - kept

    found, lost = changes("FIRE")
    introduced, avoided = changes("BAD")

    return (f"{text}, FIRE {before['FIRE']} to {after['FIRE']}, "
            f"GOOD or FIRE {before['FIRE'] + before['GOOD']} to {after['FIRE'] + after['GOOD']}, "
            f"BAD {before['BAD']} to {after['BAD']}, "
            f"FIRE gained {found}, lost {lost}, "
            f"BAD introduced {introduced}, avoided {avoided}")


def winner_rows(path, graded=False):
    fields = {"group", "queue", "outgoing", "shared", "candidate"}
    if graded:
        fields.update(("before", "after"))
    labels = {grade[0]: grade for grade in RATINGS}
    result = {}
    with path.open(encoding="utf-8-sig", newline="") as stream:
        reader = csv.DictReader(stream, delimiter="\t", strict=True)
        header = reader.fieldnames or []
        if not fields.issubset(header) or len(set(header)) != len(header):
            raise ValueError(f"{path} needs unique columns including {', '.join(sorted(fields))}")
        for row in reader:
            where = f"{path}:{reader.line_num}"
            if None in row or None in row.values():
                raise ValueError(f"{where} wrong number of columns")
            row = {k: v.strip() for k, v in row.items()}
            if not all(row[k] for k in fields):
                raise ValueError(f"{where} missing winner data")
            key = row["group"], row["queue"]
            if key in result:
                raise ValueError(f"{where} duplicate queue {key}")
            if row["outgoing"] in (row["shared"], row["candidate"]):
                raise ValueError(f"{where} outgoing song cannot be a winner")
            if graded:
                if row["shared"] == row["candidate"]:
                    raise ValueError(f"{where} grade only changed winners")
                for side in ("before", "after"):
                    row[side] = labels.get(row[side], row[side])
                    if row[side] not in RATINGS:
                        raise ValueError(f"{where} unknown {side} rating")
                if row.get("preferred_new", "-") not in ("1", "0", "tie", "-"):
                    raise ValueError(f"{where} expected preferred_new of 1, 0, tie or -")
            result[key] = row
    return result


def paired_rate(values, totals, seed, *, delta=False):
    """Bootstrap outgoing recordings, keeping every draw and both selectors together."""
    songs = sorted(totals)
    if not songs:
        return "n/a"
    numerator = np.array([values[s] for s in songs])
    denominator = np.array([totals[s] for s in songs])
    rate = 100 * numerator.sum() / denominator.sum()
    unit = " pp" if delta else "%"
    point = f"{rate:+.2f}" if delta else f"{rate:.2f}"
    # One song or a constant observed rate gives no bootstrap variation.
    if np.all(numerator * denominator[0] == denominator * numerator[0]):
        return f"{point}{unit} (95% CI n/a)"
    rng = np.random.default_rng(seed)
    samples = []
    for _ in range(100):
        indices = rng.integers(len(songs), size=(100, len(songs)))
        samples.append(100 * numerator[indices].sum(axis=1) / denominator[indices].sum(axis=1))
    low, high = np.percentile(samples, (2.5, 97.5))
    return f"{point}{unit} (95% CI {low:.2f} to {high:.2f}{unit})"


def run_report(path, length, seed):
    """Compare complete runs. Preserve both branches and their common starting track."""
    if length < 2:
        raise ValueError("a run needs at least two transitions")
    runs = defaultdict(dict)
    required = {"group", "queue", "step", "shared_out", "shared", "candidate_out", "candidate", "before", "after"}
    labels = {grade[0]: grade for grade in RATINGS}
    with path.open(encoding="utf-8-sig", newline="") as stream:
        reader = csv.DictReader(stream, delimiter="\t", strict=True)
        header = reader.fieldnames or []
        if not required.issubset(header) or len(set(header)) != len(header):
            raise ValueError(f"{path} needs unique columns including {', '.join(sorted(required))}")
        for row in reader:
            where = f"{path}:{reader.line_num}"
            if None in row or None in row.values() or any(not row[k].strip() for k in required):
                raise ValueError(f"{where} incomplete run data")
            row = {k: v.strip() for k, v in row.items()}
            key = row["group"], row["queue"]
            step = int(row["step"])
            if not 1 <= step <= length or step in runs[key]:
                raise ValueError(f"{where} invalid or duplicate step {step}")
            for side in ("before", "after"):
                row[side] = labels.get(row[side], row[side])
                if row[side] not in RATINGS:
                    raise ValueError(f"{where} unknown {side} rating")
            runs[key][step] = row
    if not runs:
        raise ValueError("empty run replay")
    groups = defaultdict(list)
    for (group, queue), steps in sorted(runs.items()):
        if len(steps) != length:
            raise ValueError(f"{group} queue {queue} needs all {length} steps")
        rows = [steps[i] for i in range(1, length + 1)]
        if rows[0]["shared_out"] != rows[0]["candidate_out"]:
            raise ValueError(f"{group} queue {queue} starts on different songs")
        for side in ("shared", "candidate"):
            if any(a[side] != b[side + "_out"] for a, b in zip(rows, rows[1:])):
                raise ValueError(f"{group} queue {queue} has a broken {side} sequence")
        groups[group].append(rows)
    lines = []
    for group, panel in groups.items():
        starts = Counter(run[0]["shared_out"] for run in panel)
        lines.append(f"{group} — {len(panel)} runs of {length}, {len(starts)} starting songs")
        for label, check in (("All GOOD or FIRE", lambda g: all(x in ("GOOD", "FIRE") for x in g)),
                             ("Any BAD", lambda g: "BAD" in g),
                             ("Any FIRE", lambda g: "FIRE" in g)):
            net = Counter()
            before = after = 0
            for run in panel:
                a, b = (check([r[side] for r in run]) for side in ("before", "after"))
                net[run[0]["shared_out"]] += b - a
                before += a
                after += b
            lines.append(f"  {label} {before} to {after}, {paired_rate(net, starts, seed, delta=True)}")
        for i in range(length):
            counts = [Counter(run[i][side] for run in panel) for side in ("before", "after")]
            grades = ["/".join(str(c[g]) for g in reversed(RATINGS)) for c in counts]
            lines.append(f"  Step {i + 1} FIRE/GOOD/OK/BAD {grades[0]} to {grades[1]}")
    return "\n".join(lines)


def check_window(key, row, excluded):
    # A previous training song can change the shortlist even when it loses.
    try:
        window = json.loads(row.get("window", ""))
    except ValueError as error:
        raise ValueError(f"{key} needs a JSON window of waiting song IDs") from error
    if not isinstance(window, list) or not all(isinstance(s, str) and s.strip() for s in window):
        raise ValueError(f"{key} expected an array of nonempty song IDs")
    songs = {s.strip() for s in window}
    if not {row["shared"], row["candidate"]} <= songs:
        raise ValueError(f"{key} window must contain both winners")
    songs.add(row["outgoing"])
    if songs & excluded:
        raise ValueError(f"{key} reuses a training song")


def genre_results(totals, pairs, genres):
    """Show where a net gain hides regressions, including genres with no changes."""
    draws = Counter()
    changes = defaultdict(list)
    for song, count in totals.items():
        draws[genres[song]] += count
    for pair in pairs:
        changes[genres[pair["outgoing"]]].append(pair)
    for genre, count in sorted(draws.items()):
        panel = changes[genre]
        old, new = (Counter(r[side] for r in panel) for side in ("before", "after"))
        yield (f"  {genre} — {len(panel)}/{count} changed, "
               f"FIRE {old['FIRE']} to {new['FIRE']}, BAD {old['BAD']} to {new['BAD']}")


def winner_report(manifest, grades, seed, excluded=None):
    replay = winner_rows(manifest)
    rated = winner_rows(grades, graded=True)
    if not replay:
        raise ValueError("empty winner replay")
    queues = defaultdict(Counter)
    changed = defaultdict(list)
    genres = {}
    for key, row in replay.items():
        if excluded is not None:
            check_window(key, row, excluded)
        group, _ = key
        if "outgoing_genre" in row:
            genre = row["outgoing_genre"] or "(unlabeled)"
            if genres.setdefault(row["outgoing"], genre) != genre:
                raise ValueError(f"{key} inconsistent outgoing_genre for the same song")
        queues[group][row["outgoing"]] += 1
        if row["shared"] == row["candidate"]:
            continue
        pair = rated.pop(key, None)
        if not pair or any(pair[k] != row[k] for k in ("outgoing", "shared", "candidate")):
            raise ValueError(f"{grades} missing or mismatched winners for queue {key}")
        changed[group].append(pair)
    if rated:
        raise ValueError(f"{grades} unexpected grades for queue {next(iter(rated))}")

    lines = ["95% bootstrap intervals resample outgoing recordings within each group (10,000 draws)."]
    for group, totals in queues.items():
        pairs = changed[group]
        count = sum(totals.values())
        songs = {r["outgoing"] for r in pairs}
        lines.append(f"{group} — queues {count} ({len(totals)} outgoing), {count - len(pairs)} unchanged, "
                     f"{len(pairs)} changed ({len(songs)} outgoing)")
        if genres:
            lines.extend(genre_results(totals, pairs, genres))
        if not pairs:
            continue
        transitions = Counter((r["before"], r["after"]) for r in pairs)
        counts = ["/".join(str(sum(r[side] == g for r in pairs)) for g in reversed(RATINGS))
                  for side in ("before", "after")]
        lines.append(f"  Changed FIRE/GOOD/OK/BAD {counts[0]} to {counts[1]}, "
                     f"FIRE to BAD {transitions['FIRE', 'BAD']}, BAD to FIRE {transitions['BAD', 'FIRE']}")
        # Picking the standout over a good alternative is harder than
        # separating it from a plainly broken transition.
        promoted = transitions["GOOD", "FIRE"]
        demoted = transitions["FIRE", "GOOD"]
        lines.append(f"  FIRE vs GOOD head-to-head, new {promoted}, prior {demoted}")
        for label, gradeset, up, down in (("FIRE", {"FIRE"}, "gained", "lost"),
                                          ("GOOD or FIRE", {"GOOD", "FIRE"}, "gained", "lost"),
                                          ("BAD", {"BAD"}, "introduced", "avoided")):
            gains = losses = 0
            net = Counter()
            for row in pairs:
                delta = (row["after"] in gradeset) - (row["before"] in gradeset)
                gains += delta > 0
                losses += delta < 0
                net[row["outgoing"]] += delta
            lines.append(f"  {label} {up} {gains}, {down} {losses}, "
                         f"all queues {paired_rate(net, totals, seed, delta=True)}")
        votes = [r for r in pairs if r.get("preferred_new", "-") != "-"]
        if not votes:
            lines.append("  No paired preferences")
            continue
        ballots = Counter(r["outgoing"] for r in votes)
        wins = Counter(r["outgoing"] for r in votes if r["preferred_new"] == "1")
        prior = sum(r["preferred_new"] == "0" for r in votes)
        ties = sum(r["preferred_new"] == "tie" for r in votes)
        lines.append(f"  Preferred new {sum(wins.values())}/{len(votes)}, prior {prior}, ties {ties}, "
                     f"unpaired {len(pairs) - len(votes)}, {paired_rate(wins, ballots, seed)}")
    return "\n".join(lines)


def decisions(ranked):
    # Excluding unrated rows would quietly replace the actual winner.
    groups = [g for g in choices(ranked) if all(r.get("rating") for r in g)]
    if not groups:
        return None
    won = Counter(g[0]["rating"] for g in groups)
    available = sum(any(r["rating"] == "FIRE" for r in g) for g in groups)
    random_fire = sum(sum(r["rating"] == "FIRE" for r in g) / len(g) for g in groups)
    count = "1 fully rated queue" if len(groups) == 1 else f"{len(groups)} fully rated queues"
    return (f"{count}, selected {won['FIRE']}/{available} available FIRE "
            f"(random expectation {random_fire:.1f}), {won['GOOD'] + won['FIRE']} GOOD or FIRE, {won['BAD']} BAD, "
            f"within-queue FIRE AUC {queue_auc(groups, 'score', 'FIRE')}, "
            f"BAD risk AUC {queue_auc(groups, 'risk', 'BAD')}, {challenge_results(groups)}")


def grouped_by_genre(ranked):
    by_genre = defaultdict(list)
    for row in ranked:
        by_genre[row["outgoing_genre"]].append(row)
    return sorted(by_genre.items())


def genre_decisions(ranked):
    for genre, rows in grouped_by_genre(ranked):
        yield f"{genre} — {decisions(rows) or 'no fully rated queues'}"


def discoveries(ranked):
    """Cover new songs in either role, staying within the strongest third."""
    count = (len(ranked) + 9) // 10
    selected, used = set(), set()
    for i, row in enumerate(ranked[:(len(ranked) + 2) // 3]):
        if row["outgoing"] in used or row["incoming"] in used:
            continue
        selected.add(i)
        used.update((row["outgoing"], row["incoming"]))
        if len(selected) == count:
            break
    # A queue can share one opening or ending. Fill from the original
    # ranking so both panel sizes stay fixed even in a tiny library.
    for i in range(count):
        if len(selected) == count:
            break
        selected.add(i)
    return [r for i, r in enumerate(ranked) if i in selected], [r for i, r in enumerate(ranked) if i not in selected]


def variant_pairs(rows):
    groups = defaultdict(list)
    for row in rows:
        groups[pair_key(row)].append(row)
    for group in groups.values():
        if len(group) != 2 or group[0]["clip"] == group[1]["clip"]:
            raise ValueError("each song pair needs two distinct clips in manifest order")
        yield group


def edit_accuracy(rated, key="score"):
    # Repeating a single clipped intro against many endings can make a
    # weak detector look universal. Weight each recording equally in
    # turn, keeping ties in the score and ignoring ties in the grades.
    by_exit, by_entry = defaultdict(list), defaultdict(list)
    for a, b in rated:
        if a["rating"] == b["rating"]:
            continue
        if RATINGS.index(a["rating"]) > RATINGS.index(b["rating"]):
            a, b = b, a
        correct = 0.5 if a[key] == b[key] else float(b[key] > a[key])
        by_exit[a["outgoing"]].append(correct)
        by_entry[a["incoming"]].append(correct)
    if not by_exit:
        return "n/a"
    def accuracy(groups):
        return np.mean([np.mean(values) for values in groups.values()])
    return (f"{accuracy(by_exit):.1%} by ending (n={len(by_exit)}), "
            f"{accuracy(by_entry):.1%} by opening (n={len(by_entry)})")


def variant_results(rows):
    pairs = list(variant_pairs(rows))
    rated = [(a, b) for a, b in pairs if a.get("rating") and b.get("rating")]
    text = f"{len(rated)}/{len(pairs)} rated fixed pairs"
    if not rated:
        return text
    # Compare versions in manifest order. Choosing the highest score
    # first would remove precisely the mistakes we need to measure.
    before, after = (Counter(r["rating"] for r in side) for side in zip(*rated))
    up = sum(RATINGS.index(b["rating"]) > RATINGS.index(a["rating"]) for a, b in rated)
    down = sum(RATINGS.index(b["rating"]) < RATINGS.index(a["rating"]) for a, b in rated)
    lost = sum(a["rating"] == "FIRE" and b["rating"] != "FIRE" for a, b in rated)
    new_bad = sum(a["rating"] != "BAD" and b["rating"] == "BAD" for a, b in rated)
    # A model can separate songs well while preferring the wrong edit
    # of the same recording. Only discordant grades test this ability.
    def ranking(key):
        return (f"higher grade ranked first {edit_accuracy(rated, key)}, "
                f"within-pair FIRE AUC {queue_auc(rated, key, 'FIRE', 'pair')}, "
                f"BAD ranked last {queue_auc(rated, key, 'BAD', 'pair', lower=True)}")
    text = (f"{text}, better {up}, worse {down}, unchanged {len(rated) - up - down}, "
            f"FIRE {before['FIRE']} to {after['FIRE']} ({lost} lost), "
            f"BAD {before['BAD']} to {after['BAD']} ({new_bad} introduced), "
            f"{ranking('score')}, BAD risk AUC {queue_auc(rated, 'risk', 'BAD', 'pair')}")
    if "candidate_score" in rows[0]:
        text += f" | candidate {ranking('candidate_score')}"
    return text


def independent_panel(rows, rng, repeats):
    # Draw once per outgoing song per round. Two alternatives in the
    # same block invite a forced choice even without explicit A/B labels.
    groups = defaultdict(list)
    for row in rows:
        groups[row["outgoing"]].append(row)
    if not 0 <= repeats <= len(rows):
        raise ValueError("repeats must be between zero and the number of clips")
    for group in groups.values():
        rng.shuffle(group)
    selection = []
    while groups:
        keys = list(groups)
        rng.shuffle(keys)
        if selection and len(keys) > 1 and keys[0] == selection[-1][1]["outgoing"]:
            keys.reverse()
        selection.extend(("single", groups[key].pop()) for key in keys)
        for key in keys:
            if not groups[key]:
                del groups[key]
    # Keep controls well away from their first presentation. If only
    # one clip is repeated, draw from the first half of the session.
    if repeats:
        limit = len(rows) if repeats > 1 else len(rows) // 2
        slots = sorted(rng.sample(range(limit), repeats))
        selection.extend(("repeat", selection[i][1]) for i in slots)
    return selection


def independent_results(rows, base):
    originals = {}
    controls = {}
    for row in rows:
        key = pair_key(row)
        group = row.get("group")
        if group not in ("single", "repeat"):
            raise ValueError("use the independent panel's key.tsv with its group column")
        dest = controls if group == "repeat" else originals
        if key in dest:
            raise ValueError("each pair needs one original and at most one repeat")
        dest[key] = row
    agreements = []
    for key, repeat in controls.items():
        first = originals.get(key)
        if (first is None or (base / first["clip"]).resolve() != (base / repeat["clip"]).resolve()
                or first.get("handoff_s") != repeat.get("handoff_s")):
            raise ValueError("a repeat must point to the same clip and handoff")
        if first.get("rating") and repeat.get("rating"):
            agreements.append((first["rating"], repeat["rating"]))
    if controls:
        same = sum(a == b for a, b in agreements)
        flips = sum((a == "FIRE") != (b == "FIRE") for a, b in agreements)
        print(f"Repeat checks {len(agreements)}/{len(controls)} rated, {same} exact, {flips} FIRE changes",
              file=sys.stderr)
    return list(originals.values())


def blind_panel(ranked, folder, base, seed, matched=False, variants=False, identical=0, diverse=False, screen=False, challenge=False, compare=False, independent=False):
    """Shuffle the top tenth with equally many random controls. No audio copies."""
    count = (len(ranked) + 9) // 10
    if len(ranked) < 2:
        raise ValueError("need two or more distinct pairs for blind listening")
    rng = random.Random(seed)
    if independent:
        selection = independent_panel(ranked, rng, identical)
    elif screen:
        selection = screen_panel(ranked, rng)
    elif variants or matched or challenge or compare:
        pairs = []
        if variants:
            pairs = [[("first", a), ("second", b)] for a, b in variant_pairs(ranked)]
        elif compare:
            pairs = [[("top", a), ("candidate", b)] for a, b in disagreements(choices(ranked))]
            if not pairs:
                raise ValueError("the two rankings did not choose different winners")
        elif challenge:
            pairs = [[("top", top), ("lower-risk", other)] for top, other in challenges(choices(ranked))]
            if not pairs:
                raise ValueError("no queue has a lower-risk alternative to its top choice")
        else:
            for group in choices(ranked):
                pairs.append([("top", group[0]), ("control", rng.choice(group[1:]))])
            if not pairs:
                raise ValueError("need multiple incoming choices for at least one outgoing song")
        if not 0 <= identical <= len(pairs):
            raise ValueError("identical controls must be between zero and the number of comparisons")
        for pair in rng.sample(pairs, identical):
            row = rng.choice(pair)[1]
            pairs.append([("identical", row), ("identical", row)])
        rng.shuffle(pairs)
        selection = []
        for pair in pairs:
            rng.shuffle(pair)
            selection.extend(pair)
    else:
        picks, rest = discoveries(ranked) if diverse else (ranked[:count], ranked[count:])
        selection = [("discovery" if diverse else "top", row) for row in picks]
        selection.extend(("control", row) for row in rng.sample(rest, count))
        rng.shuffle(selection)
    folder.mkdir()
    with (folder / "key.tsv").open("x", newline="") as key:
        writer = csv.writer(key, delimiter="\t", lineterminator="\n")
        extra = [key for key in ("panel", "queue_id", "outgoing_genre", "entry_s", "exit_s", "sync_s", "transition_kind") if key in ranked[0]]
        if (independent or compare) and "candidate_score" in ranked[0]:
            extra.append("candidate_score")
        writer.writerow(["clip", "group", "outgoing", "incoming", "handoff_s", "rating", "preference", "defect",
                         *extra])
        for i, (group, row) in enumerate(selection, 1):
            source = (base / row["clip"]).resolve()
            name = f"{i:03}{source.suffix}"
            (folder / name).symlink_to(source)
            writer.writerow([name, group, row["outgoing"], row["incoming"], row.get("handoff_s", ""),
                             "", "", "", *(row[k] for k in extra)])


def write_rows(rows):
    writer = csv.DictWriter(sys.stdout, list(rows[0]), delimiter="\t", lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)


def previous_songs(paths):
    """Exclude both roles. Silently dropping a leaked row would change the queue."""
    seen = set()
    for path in paths:
        with path.open(newline="") as stream:
            reader = csv.DictReader(stream, delimiter="\t")
            count = 0
            for row in reader:
                if None in row or not all((row.get(k) or "").strip() for k in ("outgoing", "incoming")):
                    raise ValueError(f"{path}:{reader.line_num} expected outgoing and incoming song IDs")
                seen.update((row["outgoing"].strip(), row["incoming"].strip()))
                count += 1
            if not count:
                raise ValueError(f"{path} has no song pairs")
    return seen


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--unseen-from", type=Path, action="append", default=[], metavar="TSV",
                        help="fail if either song occurs in a prior manifest (repeat for multiple panels)")
    parser.add_argument("--blind", type=Path, metavar="NEW_DIR",
                        help="create numbered symlinks to the top tenth and random controls, plus a private key.tsv")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--independent", action="store_true",
                      help="grade every transition alone or audit a completed independent key.tsv")
    mode.add_argument("--screen", action="store_true",
                      help="sample both sides of the FIRE estimate cutoff within each genre")
    mode.add_argument("--diverse", action="store_true",
                      help="explore high-scoring transitions with different songs in either role")
    mode.add_argument("--variants", action="store_true",
                      help="compare two renders of every song pair, in randomized order")
    parser.add_argument("--identical", type=int, default=0, metavar="N",
                        help="hide N extra controls in paired or independent listening")
    mode.add_argument("--compare", action="store_true",
                      help="evaluate candidate_score and blind only queues whose winners change")
    mode.add_argument("--runs", type=int, metavar="N",
                      help="compare two graded sequences of N transitions from each starting entry")
    mode.add_argument("--winner-grades", type=Path, metavar="TSV",
                      help="compare a full selector replay with grades for its changed winners")
    mode.add_argument("--challenge", action="store_true",
                      help="compare each top pick with the lowest-risk alternative when they disagree")
    mode.add_argument("--matched", action="store_true",
                        help="pair each top choice with another transition from the same outgoing track")
    parser.add_argument("--seed", type=int, default=0, help="reproduce a blind panel or bootstrap (default 0)")
    parser.add_argument("--texture", action="store_true",
                        help="derive candidate_score from the rendered tone and attacks for a blind comparison")
    parser.add_argument("--fire-model", choices=("score", "texture-risk"), default="score",
                        help="estimate FIRE yield from score (default) or texture and risk")
    args = parser.parse_args()
    calibrated = args.fire_model == "texture-risk"
    if calibrated and (args.runs is not None or args.winner_grades):
        parser.error("--fire-model texture-risk needs rendered clips")
    if args.texture and not (args.independent or args.compare or args.variants):
        parser.error("--texture requires --compare, --independent or --variants")
    if (args.matched or args.challenge) and not args.blind:
        parser.error("paired listening requires --blind")
    if args.identical and not (args.blind and (args.matched or args.variants or args.challenge or args.compare or args.independent)):
        parser.error("--identical requires a paired or independent blind panel")
    if args.screen and not args.blind:
        parser.error("--screen requires --blind")
    if args.diverse and not args.blind:
        parser.error("--diverse requires --blind")
    if args.runs is not None:
        if args.blind or args.unseen_from:
            parser.error("--runs cannot be used with --blind or --unseen-from")
        try:
            print(run_report(args.manifest, args.runs, args.seed))
        except (OSError, ValueError, csv.Error) as error:
            parser.error(str(error))
        return
    if args.winner_grades:
        if args.blind:
            parser.error("--winner-grades cannot be used with --blind")
        try:
            excluded = previous_songs(args.unseen_from) if args.unseen_from else None
            print(winner_report(args.manifest, args.winner_grades, args.seed, excluded))
        except (OSError, ValueError, csv.Error) as error:
            parser.error(str(error))
        return
    rows = []
    genres = {}
    queues = {}
    panel_for_song = {}
    seen_pairs = set()
    try:
        excluded = previous_songs(args.unseen_from)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    with args.manifest.open(newline="") as stream:
        reader = csv.DictReader(stream, delimiter="\t")
        spans = None
        if args.variants and "sync_s" in (reader.fieldnames or ()):
            try:
                spans = shared_spans(reader)
            except ValueError as error:
                parser.error(f"{args.manifest}:{reader.line_num} {error}")
            stream.seek(0)
            reader = csv.DictReader(stream, delimiter="\t")
        for row in reader:
            try:
                if None in row:
                    raise ValueError("too many columns")
                if not all(row.get(k) for k in ("outgoing", "incoming", "clip")):
                    raise ValueError("expected outgoing, incoming and clip")
                if args.unseen_from:
                    for role in ("outgoing", "incoming"):
                        song = row[role].strip()
                        if not song or song in excluded:
                            raise ValueError(f"missing or previously seen {role} song ID {song!r}")
                if row.get("rating") and row["rating"] not in RATINGS:
                    raise ValueError("unknown rating")
                if "second_rating" in row:
                    if args.variants:
                        raise ValueError("use second_rating for individual grades only")
                    if row["second_rating"] and row["second_rating"] not in RATINGS:
                        raise ValueError("unknown second_rating")
                if "panel" in row:
                    panel = (row["panel"] or "").strip()
                    for song in (row["outgoing"].strip(), row["incoming"].strip()):
                        if not panel or not song or panel_for_song.setdefault(song, panel) != panel:
                            raise ValueError("use a nonempty panel and keep each song in one panel across both roles")
                    row["panel"] = panel
                if "queue_id" in row:
                    queue = (row["queue_id"] or "").strip()
                    if not queue or queues.setdefault(queue, row["outgoing"]) != row["outgoing"]:
                        raise ValueError("each queue_id needs a nonempty ID and a single outgoing song")
                    row["queue_id"] = queue
                if "outgoing_genre" in row:
                    genre = (row["outgoing_genre"] or "").strip() or "(unlabeled)"
                    if genres.setdefault(row["outgoing"], genre) != genre:
                        raise ValueError("use the same outgoing_genre for every choice from one song")
                    row["outgoing_genre"] = genre
                if "transition_kind" in row:
                    row["transition_kind"] = (row["transition_kind"] or "").strip() or "(unlabeled)"
                if args.texture and "candidate_score" in row:
                    raise ValueError("--texture would overwrite candidate_score")
                # Identical A/B controls test the listener. They are
                # copies of a contestant, not extra model predictions.
                if args.compare and row.get("group") == "identical":
                    continue
                if args.compare and pair_key(row) in seen_pairs:
                    raise ValueError("--compare needs one render per song pair per queue")
                if args.compare:
                    seen_pairs.add(pair_key(row))
                if not args.texture and (args.compare or ((args.independent or args.variants) and "candidate_score" in row)):
                    if not row.get("candidate_score"):
                        raise ValueError("need candidate_score for every clip")
                    row["candidate_score"] = float(row["candidate_score"])
                    if not math.isfinite(row["candidate_score"]):
                        raise ValueError("candidate_score must be finite")
                at = float(row["handoff_s"]) if row.get("handoff_s") else None
                audio = decode(args.manifest.parent / row["clip"])
                if "entry_s" in row:
                    span = aligned_span(row, spans) if spans is not None else row
                    row.update(span_steps(audio, span))
                if "exit_s" in row:
                    if not row["exit_s"]:
                        raise ValueError("missing exit_s")
                    row["exit_drop_db"] = exit_drop(audio, float(row["exit_s"]))
                metrics = measure(audio, at, texture=True) if args.texture or calibrated else measure(audio, at)
                if calibrated:
                    row["fire_estimate"] = texture_fire_estimate(metrics["candidate_score"], metrics["risk"])
                    if not args.texture:
                        del metrics["candidate_score"]
                row.update(metrics)
                beats = [float(t) for t in (row.get("beats_s") or "").split()]
                if "beats_s" in row:
                    row.update(beat_errors(audio, beats) if beats else
                               dict(attacks="", expected="", offset_ms="", p90_ms=""))
                if "out_solo" in row or "in_solo" in row:
                    row.update(solo_timing(args.manifest.parent, row, beats, len(audio)))
                rows.append(row)
            except (OSError, ValueError) as error:
                parser.error(f"{args.manifest}:{reader.line_num} {error}")
    if not rows:
        parser.error("empty manifest")
    for row in rows:
        if not calibrated:
            row["fire_estimate"] = fire_estimate(row["score"])
        row["audition"] = int(row["fire_estimate"] >= FIRE_FLOOR)
    if args.variants:
        try:
            print(variant_results(rows), file=sys.stderr)
            if args.blind:
                blind_panel(rows, args.blind, args.manifest.parent, args.seed, variants=True, identical=args.identical)
        except (OSError, ValueError) as error:
            parser.error(str(error))
        if genres:
            for genre, group in grouped_by_genre(rows):
                print(f"{genre} — {variant_results(group)}", file=sys.stderr)
        write_rows(rows)
        return
    if args.independent:
        if args.blind:
            if len({pair_key(r) for r in rows}) != len(rows):
                parser.error("independent listening requires one render per pair per queue")
        else:
            try:
                rows = independent_results(rows, args.manifest.parent)
            except ValueError as error:
                parser.error(str(error))
    ranked = list(shortlist(rows))
    if args.blind:
        try:
            blind_panel(rows if args.independent else ranked, args.blind, args.manifest.parent, args.seed, matched=args.matched,
                        identical=args.identical, diverse=args.diverse, screen=args.screen,
                        challenge=args.challenge, compare=args.compare, independent=args.independent)
        except (OSError, ValueError) as error:
            parser.error(str(error))
    write_rows(ranked)
    rated = [r for r in ranked if r.get("rating")]
    print(screening(ranked), file=sys.stderr)
    compare = args.compare or (args.independent and "candidate_score" in ranked[0])
    if compare:
        print(ranking_check(ranked, True), file=sys.stderr)
        print(compare_choices(ranked), file=sys.stderr)
    if "second_rating" in ranked[0]:
        print(listener_check(ranked, compare), file=sys.stderr)
    if "panel" in ranked[0]:
        panels = defaultdict(list)
        for row in ranked:
            panels[row["panel"]].append(row)
        for name, group in sorted(panels.items()):
            print(f"Panel {name} — {screening(group)} | {ranking_check(group, compare)}", file=sys.stderr)
    if "transition_kind" in ranked[0]:
        kinds = defaultdict(list)
        for row in ranked:
            kinds[row["transition_kind"]].append(row)
        for kind, group in sorted(kinds.items()):
            print(f"{kind} — {ranking_check(group, compare)}", file=sys.stderr)
    if genres:
        for genre, group in grouped_by_genre(ranked):
            comparison = f" | {compare_choices(group)}" if compare else ""
            quality = queue_quality(group, compare)
            if quality:
                comparison += f" | {quality}"
            print(f"{genre} — {screening(group)}{comparison}", file=sys.stderr)
    if summary := decisions(ranked):
        print(summary, file=sys.stderr)
    if quality := queue_quality(ranked, compare):
        print(quality, file=sys.stderr)
    if rated and genres:
        for summary in genre_decisions(ranked):
            print(summary, file=sys.stderr)
    if args.diverse and len(rated) == len(ranked):
        picks, _ = discoveries(ranked)
        songs = {r[key] for r in picks for key in ("outgoing", "incoming")}
        grades = Counter(r["rating"] for r in picks)
        print(f"Discovery panel: {len(picks)} picks, {len(songs)} songs, "
              f"FIRE {grades['FIRE']}, GOOD {grades['GOOD']}, BAD {grades['BAD']}", file=sys.stderr)
    if rated and len(rated) < len(ranked):
        print(f"{len(rated)}/{len(ranked)} rated pairs, rate all pairs for top tenth and AUC", file=sys.stderr)
    elif rated:
        k = (len(rated) + 9) // 10
        overall = Counter(r["rating"] for r in rated)
        top = Counter(r["rating"] for r in rated[:k])
        print(f"{len(rated)}/{len(ranked)} rated pairs, FIRE {overall['FIRE']}, top {k} found {top['FIRE']}, "
              f"GOOD or FIRE {top['GOOD'] + top['FIRE']}/{k} vs {overall['GOOD'] + overall['FIRE']}/{len(rated)}, "
              f"FIRE AUC {auc(rated, 'score', 'FIRE')}, BAD AUC {auc(rated, 'risk', 'BAD')}", file=sys.stderr)


if __name__ == "__main__":
    main()
