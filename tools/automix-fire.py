#!/usr/bin/env python3
"""Compare alternative DJ transitions on separate listening panels.

    python3 tools/automix-fire.py pairs.tsv credits.tsv [--hold-genre] [--calibrate | --rank | --predict new.tsv] [--outcomes]

The pairs TSV needs source (panel), id (draw within panel), outgoing and
incoming recording IDs, genre (outgoing), rating (B/O/G/F), score and
candidate_score from automix-score.py --texture. Include the same numeric
model features in every row. Additional features must start with planned_
or be listed in AUDIO below. Never include a label or identifier as a feature.
Credits maps each track to an artist_group shared by its recordings.

Fit risk only on other panels, excluding every artist in either alternative.
Report FIRE availability separately from the ability to select it. This is
an offline listening experiment. Risk estimates are relative, not calibrated
failure probabilities.

--calibrate compares out-of-sample FIRE estimates from the rendered score
alone and from texture plus risk. Each fold fits both probabilities from
scratch on the same recordings. Brier is mean squared probability error
(lower is better). Report the training prevalence as a baseline. Draws
with no FIRE or two FIREs still count when checking probabilities.

--rank accepts two or more distinct next songs per draw. Supply planned_
columns named in PERFORMANCE. Compare the old texture ranking to a model
of grade differences within each draw. Separately test FIRE detection from
rendered audio alone and with the planned exchange. AP is average precision.
The two models answer different questions. A clear winner can still be BAD.

--predict takes an unrated TSV with outgoing, incoming, candidate_score,
risk and the same planned_ columns as --rank. Fit on all labeled draws,
then write the input IDs, relative preference and FIRE estimates to stdout
in input order. Compare preferences only for the same outgoing track. Use
--rank for validation. Predictions on training artists can be optimistic.

Add --playback to --rank or --predict for the current player fit. Supply
planned_stability (incoming intro stability), planned_fit (the unadjusted
musical fit from Assessment, zero if absent), planned_known (one if present,
otherwise zero), and planned_competition from plan/performance.rs. Only
the outcome models see the latter three. In 16 one-second blocks around
takeover, count vocals above -18 dB relative to the track with the opposite
band less than 4 dB below them. Add outgoing seconds beyond five, incoming
seconds beyond three, and twice the seconds of simultaneous singing beyond one.
The preference model ranks the performance independently of the beat score.
Omit --playback to replay the prior eight-feature models on older panels.

--export fits the three player models on the full playback panel and writes
the coefficients to stdout as JSON. Apply each model's centering and scale,
clip to ±2.5, then take the dot product. The outcome fits add a bias and
apply a sigmoid. Use held-out predictions, never this export, for evaluation.

Use --unique-draws when panels contain exact copies of earlier comparisons.
Put the original panel first. Include a listener column for independent ratings
and a take column for independent performances. Only whole draws identical
apart from source, id and row order collapse. The first draw keeps its panel.

--ordinal tests a challenger on planned outcomes only. It learns the ordered
grades together, balancing genres and downweighting repeated song pairs.
Panel and genre are training metadata. The player still needs only the
original features. Keep the preference fit fixed when comparing models.

Add --outcomes to --rank or --predict for independent FIRE and BAD fits.
Planned uses only the inputs available to shuffle. Rendered uses
candidate_score and risk. Combined uses both. Rank by FIRE alone or by
FIRE minus BAD, giving equal weight to finding a FIRE and avoiding a BAD.
The top tenth pools held-out candidates across draws, counting repeated
judgments separately. Different training prevalences across folds can
affect this ordering. Within a draw, the first tied candidate wins.

The comparison replay isolates shuffle's final preference test. Give each
candidate a turn as the current pick and compare it with the best opening
in the draw if texture improves by at least 0.25. These comparisons can
share a draw. The TSV lacks queue order and the planner's safety checks,
so the counts describe the decision rule alone. The genre breakdown gives
each eligible draw one vote, averaging over qualifying starting choices.
It groups repeated outgoing artists in the overall bootstrap. This shows
sampling uncertainty given these predictions, not uncertainty from training
or from reusing an incoming song across draws.
"""
import argparse
from collections import Counter, defaultdict
import csv
from itertools import combinations
import json
import math
from pathlib import Path
import sys

import numpy as np


AUDIO = "score candidate_score groove steady payoff lift treble_loss risk imbalance spike_db rise_db fall_db".split()


PERFORMANCE = "base mismatchvoice mismatchhigh aftermotiondrum yvoice time chordstep drumspread".split()
PLAYBACK = ["stability", "fit", "known", "competition"]
PREDICTIONS = ("texture", "preference", "audio_fire", "combined_fire")
OUTCOMES = ("audio_bad", "combined_bad", "planned_fire", "planned_bad")
DIAGNOSTICS = ("prior_fire", "prior_bad", "opening")


def fit_preference(train, grades, pairs):
    center, scale = train.mean(axis=0), train.std(axis=0).clip(.01)
    x = np.clip((train - center) / scale, -2.5, 2.5)
    a, b = pairs.T
    gap = grades[a] - grades[b]
    target = np.sign(gap) * np.abs(gap) ** .65
    delta = x[a] - x[b]
    weights = np.linalg.solve(delta.T @ delta + 200 * np.eye(x.shape[1]), delta.T @ target)
    return center, scale, weights


def rank_draw(train, grades, pairs, test):
    center, scale, weights = fit_preference(train, grades, pairs)
    return np.clip((test - center) / scale, -2.5, 2.5) @ weights


def probability(train, labels, test, *, penalty_strength=80):
    if labels.all() or not labels.any():
        return np.full(len(test), labels.mean())
    odds = logits(train, labels, test, penalty_strength=penalty_strength, bound=2.5)
    return 1 / (1 + np.exp(-np.clip(odds, -40, 40)))


def check_playback(x):
    stability, fit, known, competition = x[:, -len(PLAYBACK):].T
    if np.any((competition < 0) | (competition > 54) | (competition != np.floor(competition))):
        raise ValueError("expected an integral competition cost in [0, 54]")
    if np.any((stability < 0) | (stability > 1)):
        raise ValueError("expected intro stability in [0, 1]")
    if not np.all(np.isin(known, (0, 1))) or np.any((known == 0) & (fit != 0)):
        raise ValueError("use planned_known=0 and planned_fit=0 for an abstention")


def predictions(train, grades, pairs, test, *, outcomes=False, playback=False, ordinal_rows=None):
    fire, bad = grades == 3, grades == 0
    preference = slice(2, 1 - len(PLAYBACK) if playback else None)
    scores = {
        "texture": test[:, 2],
        "preference": rank_draw(train[:, preference], grades, pairs, test[:, preference]),
        "audio_fire": probability(train[:, :2], fire, test[:, :2]),
        "combined_fire": probability(train, fire, test),
    }
    if outcomes:
        # texture::alternative clips both openings at the preference fit's
        # training limits. Keep raw texture separate for the baseline rank.
        center = train[:, 2].mean()
        limit = 2.5 * train[:, 2].std().clip(.01)
        if ordinal_rows is None:
            planned_fire = probability(train[:, 2:], fire, test[:, 2:])
            planned_bad = probability(train[:, 2:], bad, test[:, 2:])
        else:
            fits = fit_ordinal(train[:, 2:], grades, ordinal_rows)
            planned_fire, planned_bad = (apply_outcome(fit, test[:, 2:]) for fit in fits)
        scores.update(
            audio_bad=probability(train[:, :2], bad, test[:, :2]),
            combined_bad=probability(train, bad, test),
            planned_fire=planned_fire,
            planned_bad=planned_bad,
            prior_fire=np.full(len(test), fire.mean()),
            prior_bad=np.full(len(test), bad.mean()),
            opening=test[:, 2].clip(center - limit, center + limit),
        )
    fields = PREDICTIONS + OUTCOMES + DIAGNOSTICS if outcomes else PREDICTIONS
    return np.array([scores[key] for key in fields])


def average_precision(actual, scores):
    """Count all clips at a tied threshold together, regardless of TSV order."""
    if not actual.any():
        return "n/a"
    order = np.argsort(-scores)
    ends = np.flatnonzero(np.r_[np.diff(scores[order]) != 0, True])
    hits = np.cumsum(actual[order])[ends]
    value = np.dot(np.diff(hits, prepend=0), hits / (ends + 1)) / hits[-1]
    return f"{value:.4f}"


def ranking(results):
    grades = np.concatenate([g for _, g, _ in results])
    scores = np.hstack([s for _, _, s in results])
    fire = grades == 3
    yield f"{len(results)} draws, {len(grades)} candidates, {fire.sum()} FIRE"
    for i, label in enumerate(("Texture", "Performance", "Rendered", "Rendered and planned")):
        chosen = np.array([g[np.argmax(s[i])] for _, g, s in results])
        line = f"{label} selected {(chosen == 3).sum()} FIRE, {(chosen >= 2).sum()} GOOD or FIRE, {(chosen == 0).sum()} BAD"
        if i >= 2:
            p = scores[i]
            line += f", AP {average_precision(fire, p)}, Brier {np.mean((p - fire) ** 2):.4f}"
        yield line


def top_counts(grades, scores, count):
    """Split the remaining places evenly among ties at the cutoff."""
    cutoff = np.partition(scores, -count)[-count]
    above, tied = scores > cutoff, scores == cutoff
    weights = above + tied * ((count - above.sum()) / tied.sum())
    return weights[grades == 3].sum(), weights[grades == 0].sum()


def comparisons(results):
    """Replay texture::alternative and Performance::preferred on held-out draws."""
    for _, grades, scores in results:
        s = dict(zip(PREDICTIONS + OUTCOMES + DIAGNOSTICS, scores, strict=True))
        opening, preference = s["opening"], s["preference"]
        fire, bad = s["planned_fire"], s["planned_bad"]
        trial = np.argmax(opening)
        for old in np.flatnonzero(opening[trial] - opening >= .25):
            gap = preference[trial] - preference[old]
            upside = fire[trial] - fire[old]
            safer = bad[old] - bad[trial]
            bonus = min(.20, upside + 2 * safer) if upside > 0 and safer > 0 else 0
            yield grades[old], grades[trial], gap, gap + bonus


def draw_change(result, threshold=.32):
    """Expected change in FIRE, GOOD-or-better and BAD, conditional on a contest."""
    trials = list(comparisons([result]))
    if not trials:
        return None
    def rates(grade):
        return np.array([grade == 3, grade >= 2, grade == 0], dtype=float)
    return sum((rates(new) - rates(old)) * (before < threshold <= after)
               for old, new, before, after in trials) / len(trials)


def draw_report(results, threshold=.32):
    groups = defaultdict(list)
    by_artist = defaultdict(list)
    for result in results:
        _, genre, artist = result[0]
        change = draw_change(result, threshold)
        if change is not None:
            groups[genre].append(change)
            by_artist[artist].append(change)
    def line(label, rows):
        values = np.mean(rows, axis=0) * 100
        return f"{label} ({len(rows)} draws) " + " ".join(f"{v:+.2f}" for v in values)
    yield "Paired change in percentage points, FIRE / GOOD or FIRE / BAD"
    if not groups:
        yield "No eligible draws"
        return
    for genre, rows in sorted(groups.items()):
        yield line(genre, rows)
    yield line("All", [row for rows in groups.values() for row in rows])
    # Resample whole artist groups with their own numbers of draws.
    n = len(by_artist)
    if n < 2:
        return
    totals = np.array([np.sum(rows, axis=0) for rows in by_artist.values()])
    counts = np.array([len(rows) for rows in by_artist.values()])
    rng = np.random.default_rng(591)
    samples = []
    for _ in range(40):
        ids = rng.integers(n, size=(100, n))
        samples.extend(totals[ids].sum(axis=1) / counts[ids].sum(axis=1, keepdims=True))
    bounds = np.percentile(samples, [2.5, 97.5], axis=0).T * 100
    yield f"95% intervals ({n} outgoing artist groups) " + " ".join(f"[{x:+.2f}, {y:+.2f}]" for x, y in bounds)


def outcome_report(results, threshold=.32):
    grades = np.concatenate([g for _, g, _ in results])
    fire, bad = grades == 3, grades == 0
    count = max(1, len(grades) // 10)
    names = PREDICTIONS + OUTCOMES + DIAGNOSTICS
    scores = dict(zip(names, np.hstack([s for _, _, s in results]), strict=True))
    boundaries = np.cumsum([len(g) for _, g, _ in results[:-1]])
    yield f"{bad.sum()} BAD, FIRE available in {sum((g == 3).any() for _, g, _ in results)} draws"
    for key, label in (("prior", "Prevalence"), ("audio", "Rendered"), ("planned", "Planned"),
                       ("combined", "Combined")):
        f, b = scores[key + "_fire"], scores[key + "_bad"]
        yield (f"{label} FIRE AP {average_precision(fire, f)}, Brier {np.mean((f - fire) ** 2):.4f}, "
               f"BAD AP {average_precision(bad, b)}, Brier {np.mean((b - bad) ** 2):.4f}")
        if key == "prior":
            continue
        for rule, values in (("FIRE", f), ("FIRE minus BAD", f - b)):
            by_draw = np.split(values, boundaries)
            chosen = [g[np.argmax(v)] for (_, g, _), v in zip(results, by_draw)]
            hits, failures = top_counts(grades, values, count)
            yield (f"{label} by {rule} selected {chosen.count(3)} FIRE, {chosen.count(0)} BAD, "
                   f"top {count} of {len(grades)} contained {hits:g} FIRE, {failures:g} BAD")
    trials = list(comparisons(results))
    yield f"{len(trials)} texture comparisons before queue and safety checks"
    for index, name in ((2, "Preference"), (3, "Preference and outcomes")):
        picks = [row[1] if row[index] >= threshold else row[0] for row in trials]
        yield (f"{name} switched {sum(row[index] >= threshold for row in trials)} times, selected {picks.count(3)} FIRE, "
               f"{sum(g >= 2 for g in picks)} GOOD or FIRE, {picks.count(0)} BAD")
    changes = [(old, new) for old, new, before, after in trials if before < threshold <= after]
    yield (f"Additional switches introduced {sum(new == 0 and old != 0 for old, new in changes)} BAD, "
           f"avoided {sum(new != 0 and old == 0 for old, new in changes)} BAD")


def read(path, required):
    with path.open(encoding="utf-8-sig", newline="") as stream:
        reader = csv.DictReader(stream, delimiter="\t", strict=True)
        fields = reader.fieldnames or []
        if not required.issubset(fields) or len(fields) != len(set(fields)):
            raise ValueError(f"{path} needs unique columns including {', '.join(sorted(required))}")
        for row in reader:
            if None in row or any(v is None or not v.strip() for v in row.values()):
                raise ValueError(f"{path}:{reader.line_num} missing value or extra field")
            yield {k: v.strip() for k, v in row.items()}


def safer_pick(train, bad, pair):
    """Prefer texture unless a fitted logistic model finds doubled odds of BAD."""
    favorite = int(pair[1, 1] > pair[0, 1])
    if not bad.any() or bad.all():
        return favorite
    odds = logits(train, bad, pair, penalty_strength=100, bound=3)
    return int(odds.argmin()) if abs(odds[1] - odds[0]) > math.log(2) else favorite


def fit_outcome(train, labels, *, penalty_strength, bound):
    # Fit a strongly regularized model. Standardize on the training rows
    # alone and leave the intercept unpenalized.
    center, scale = train.mean(axis=0), train.std(axis=0).clip(1e-5)

    def design(rows):
        return np.column_stack((np.ones(len(rows)), np.clip((rows - center) / scale, -bound, bound)))

    x = design(train)
    penalty = np.full(x.shape[1], penalty_strength, dtype=float)
    penalty[0] = 0
    return center, scale, logistic_fit(x, labels, penalty)


def logistic_fit(x, labels, penalty, importance=1.):
    weights = np.zeros(x.shape[1])
    for _ in range(25):
        prob = 1 / (1 + np.exp(-np.clip(x @ weights, -40, 40)))
        gradient = x.T @ (importance * (prob - labels)) + penalty * weights
        hessian = (x.T * (importance * prob * (1 - prob))) @ x + np.diag(penalty)
        update = np.linalg.solve(hessian, gradient)
        weights -= update
        if np.max(np.abs(update)) < 1e-7:
            return weights
    raise ValueError("logistic fit did not converge")


def fit_ordinal(train, grades, rows):
    """Fit P(grade > k) with a shared slope and a correction per threshold."""
    if len(rows) != len(grades) or not (np.any(grades == 0) and np.any(grades == 3)):
        raise ValueError("ordinal training needs metadata and both BAD and FIRE examples in every fold")
    center, scale = train.mean(0), train.std(0).clip(1e-5)
    x = np.clip((train - center) / scale, -2.5, 2.5)
    n, width = x.shape
    pairs = [(r["outgoing"], r["incoming"]) for r in rows]
    copies = Counter(pairs)
    genres = Counter(r["genre"] for r in rows)
    importance = np.array([1 / (copies[p] * math.sqrt(genres[r["genre"]])) for p, r in zip(pairs, rows)])
    panels = sorted({r["source"] for r in rows})
    # Estimate grading differences on training panels only. At inference
    # their deviations from the common intercept are zero.
    offsets = np.array([[r["source"] == p for p in panels] for r in rows])
    blocks = []
    for k in range(3):
        cut = np.zeros((n, 3))
        cut[:, k] = 1
        correction = np.zeros((n, 3 * width))
        correction[:, k * width:(k + 1) * width] = x
        blocks.append(np.column_stack((cut, x, correction, offsets)))
    target = np.concatenate([grades > k for k in range(3)])
    penalty = np.r_[np.zeros(3), np.full(width, 80.), np.full(3 * width, 160.), np.full(len(panels), 5.)]
    fit = logistic_fit(np.vstack(blocks), target, penalty, np.tile(importance / importance.mean(), 3))
    shared = fit[3:3 + width]
    delta = fit[3 + width:3 + 4 * width].reshape(3, width)
    # BAD is the complement of the lowest threshold. Negate the logit.
    return [(center, scale, sign * np.r_[fit[k], shared + delta[k]]) for k, sign in ((2, 1), (0, -1))]


def apply_outcome(fit, test):
    center, scale, weights = fit
    score = weights[0] + np.clip((test - center) / scale, -2.5, 2.5) @ weights[1:]
    return 1 / (1 + np.exp(-np.clip(score, -40, 40)))


def unique_draws(rows):
    groups = defaultdict(list)
    for row in rows:
        groups[row["source"], row["id"]].append(row)
    seen, keep = set(), set()
    for key, draw in groups.items():
        identity = tuple(sorted(tuple(sorted((k, v) for k, v in row.items() if k not in ("source", "id")))
                                for row in draw))
        if identity not in seen:
            seen.add(identity)
            keep.add(key)
    if len(keep) < len(groups):
        print(f"Excluded {len(groups) - len(keep)} copied draws, kept {len(keep)}", file=sys.stderr)
    return [r for r in rows if (r["source"], r["id"]) in keep]


def logits(train, labels, pair, *, penalty_strength, bound):
    center, scale, weights = fit_outcome(train, labels, penalty_strength=penalty_strength, bound=bound)
    return weights[0] + np.clip((pair - center) / scale, -bound, bound) @ weights[1:]


def export_models(train, grades, comparisons, *, ordinal_rows=None):
    """Only export inputs that are available before the audio plays."""
    def model(columns, fit, *, bias=False):
        center, scale, weights = fit
        return dict(columns=columns, center=center.tolist(), scale=scale.tolist(),
                    weights=weights[int(bias):].tolist(), bias=float(weights[0]) if bias else 0.)

    columns = PERFORMANCE + PLAYBACK
    n = len(PERFORMANCE) + 1
    result = {"preference": model(columns[:n], fit_preference(train[:, :n], grades, comparisons))}
    if ordinal_rows is not None:
        for name, fit in zip(("fire", "bad"), fit_ordinal(train, grades, ordinal_rows), strict=True):
            result[name] = model(columns, fit, bias=True)
        return result
    for name, grade in (("fire", 3), ("bad", 0)):
        labels = grades == grade
        if not labels.any() or labels.all():
            raise ValueError(f"need both positive and negative examples of {name}")
        result[name] = model(columns, fit_outcome(train, labels, penalty_strength=80, bound=2.5), bias=True)
    return result


def fire_predictions(train, labels, pair):
    prior = np.full(len(pair), labels.mean())
    result = [prior]
    for names in (["score"], ["candidate_score", "risk"]):
        indices = [AUDIO.index(name) for name in names]
        result.append(probability(train[:, indices], labels, pair[:, indices], penalty_strength=20))
    return np.array(result)


def replay(pairs, credits, hold_genre=False, *, calibrate=False, rank=False, predict=None, outcomes=False, identify=False, playback=False, export=False, unique=False, ordinal=False):
    rank = rank or predict is not None or export
    playback = playback or export
    if ordinal and not (export or (rank and playback and outcomes)):
        raise ValueError("--ordinal needs --export or --playback --outcomes with --rank or --predict")
    artists = {}
    for r in read(credits, {"track", "artist_group"}):
        if r["track"] in artists:
            raise ValueError("duplicate recording in credits")
        artists[r["track"]] = r["artist_group"]
    rows = list(read(pairs, {"source", "id", "genre", "outgoing", "incoming", "rating", *AUDIO}))
    if not rows:
        raise ValueError("empty listening panel")
    if unique:
        rows = unique_draws(rows)
    features = AUDIO + sorted(k for k in rows[0] if k.startswith("planned_"))
    if rank:
        features = ["candidate_score", "risk"] + ["planned_" + key for key in PERFORMANCE]
        if playback:
            features.extend("planned_" + key for key in PLAYBACK)
        if not set(features).issubset(rows[0]):
            raise ValueError(f"--rank needs {', '.join(features)}")
    x = np.array([[float(r[k]) for k in features] for r in rows])
    if not np.isfinite(x).all():
        raise ValueError("nonfinite model feature")
    if playback:
        check_playback(x)
    groups = defaultdict(list)
    acts = []
    for i, row in enumerate(rows):
        if row["rating"] not in ("B", "O", "G", "F"):
            raise ValueError("expected B, O, G or F")
        if any(row[key] not in artists for key in ("outgoing", "incoming")):
            raise ValueError("missing recording in credits")
        acts.append({artists[row["outgoing"]], artists[row["incoming"]]})
        groups[row["source"], row["id"]].append(i)
    bad = np.array([r["rating"] == "B" for r in rows])
    fire = np.array([r["rating"] == "F" for r in rows])
    comparisons = []
    grades = np.array(["BOGF".index(r["rating"]) for r in rows])
    for (source, draw), ids in groups.items():
        if len(ids) < 2 or (not rank and len(ids) != 2) or len({(rows[i]["outgoing"], rows[i]["genre"]) for i in ids}) != 1:
            count = "at least two" if rank else "two"
            raise ValueError(f"{source} {draw} needs {count} alternatives from one starter")
        if rank:
            if len({rows[i]["incoming"] for i in ids}) != len(ids):
                raise ValueError(f"{source} {draw} repeats a next song")
            comparisons.extend(combinations(ids, 2))
        # Hold out the entire draw even if only one artist was heard again.
        shared = set().union(*(acts[i] for i in ids))
        for i in ids:
            acts[i] = shared
    pairs_in_panel = np.array(comparisons, dtype=int)
    if export:
        yield export_models(x[:, 2:], grades, pairs_in_panel, ordinal_rows=rows if ordinal else None)
        return
    if predict is not None:
        candidates = list(read(predict, {"outgoing", "incoming", *features}))
        if not candidates:
            raise ValueError("empty candidate list")
        test = np.array([[float(r[k]) for k in features] for r in candidates])
        if not np.isfinite(test).all():
            raise ValueError("nonfinite candidate feature")
        if playback:
            check_playback(test)
        estimates = predictions(x, grades, pairs_in_panel, test, outcomes=outcomes, playback=playback,
                                ordinal_rows=rows if ordinal else None)
        width = len(PREDICTIONS) + (len(OUTCOMES) if outcomes else 0)
        for row, estimates_row in zip(candidates, estimates.T):
            yield row["outgoing"], row["incoming"], *estimates_row[1:width]
        return
    for (source, draw), ids in groups.items():
        a = ids[0]
        excluded = acts[a]
        keep = np.array([r["source"] != source and acts[i].isdisjoint(excluded)
                         and (not hold_genre or r["genre"] != rows[a]["genre"]) for i, r in enumerate(rows)])
        if not keep.any():
            raise ValueError(f"{source} {draw} has no independent training data")
        if rank:
            # Convert global pair indices to positions in this training fold.
            pairs = pairs_in_panel[keep[pairs_in_panel].all(axis=1)]
            local = (np.cumsum(keep) - 1)[pairs]
            key = (source, rows[a]["genre"], artists[rows[a]["outgoing"]]) if identify else source
            metadata = [rows[i] for i in np.flatnonzero(keep)] if ordinal else None
            yield key, grades[ids], predictions(x[keep], grades[keep], local, x[ids], outcomes=outcomes,
                                               playback=playback, ordinal_rows=metadata)
            continue
        if calibrate:
            yield source, fire[ids], fire_predictions(x[keep], fire[keep], x[ids])
            continue
        b = ids[1]
        yield (source, [rows[i]["rating"] for i in ids],
               [int(x[b, 0] > x[a, 0]), int(x[b, 1] > x[a, 1]), safer_pick(x[keep], bad[keep], x[ids])])


def report(results):
    available = sum("F" in grades for _, grades, _ in results)
    contested = sum(grades.count("F") == 1 for _, grades, _ in results)
    hard = sum(set(grades) == {"F", "G"} for _, grades, _ in results)
    yield f"FIRE available in {available}/{len(results)} draws, both FIRE in {available - contested}"
    for i, label in enumerate(("Current", "Texture", "Risk screen")):
        choices = [(grades[picks[i]], grades[1 - picks[i]]) for _, grades, picks in results]
        found = sum(a == "F" and b != "F" for a, b in choices)
        bad = sum(a == "B" for a, _ in choices)
        yield (f"{label} contested FIRE {found}/{contested}, FIRE vs GOOD {choices.count(('F', 'G'))}/{hard}, "
               f"BAD {bad}/{len(choices)}")


def calibration(results):
    actual = np.concatenate([labels for _, labels, _ in results])
    estimates = np.hstack([predictions for _, _, predictions in results])
    yield f"FIRE in {actual.sum()}/{len(actual)} clips"
    for label, p in zip(("Prevalence", "Score", "Texture and risk"), estimates):
        brier = np.mean((actual - p) ** 2)
        yield f"{label} Brier {brier:.4f}, expected FIRE {p.sum():.1f}"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("pairs", type=Path)
    parser.add_argument("credits", type=Path)
    parser.add_argument("--hold-genre", action="store_true", help="also omit the outgoing genre during fitting")
    parser.add_argument("--playback", action="store_true", help="use intro stability and unadjusted musical fit")
    parser.add_argument("--outcomes", action="store_true", help="include independent FIRE and BAD predictors")
    parser.add_argument("--unique-draws", action="store_true", help="keep the first copy of each full comparison")
    parser.add_argument("--ordinal", action="store_true", help="fit planned outcomes jointly from all four grades")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--export", action="store_true", help="write the full playback fits as JSON")
    mode.add_argument("--predict", type=Path, help="fit on all draws and score new candidates")
    mode.add_argument("--rank", action="store_true", help="compare within-draw preferences and FIRE detection")
    mode.add_argument("--calibrate", action="store_true", help="check FIRE probabilities on both sides of every draw")
    args = parser.parse_args()
    if (args.predict or args.export) and args.hold_genre:
        parser.error("--hold-genre applies only to validation")
    if args.playback and not (args.rank or args.predict):
        parser.error("--playback needs --rank or --predict")
    if args.outcomes and not (args.rank or args.predict):
        parser.error("--outcomes needs --rank or --predict")
    summary = ranking if args.rank else calibration if args.calibrate else report
    try:
        results = list(replay(args.pairs, args.credits, args.hold_genre,
                              calibrate=args.calibrate, rank=args.rank, predict=args.predict, outcomes=args.outcomes,
                              identify=args.outcomes, playback=args.playback, export=args.export,
                              unique=args.unique_draws, ordinal=args.ordinal))
    except (ValueError, OSError, csv.Error, np.linalg.LinAlgError) as error:
        parser.error(str(error))
    if args.export:
        print(json.dumps(results[0], indent=2, allow_nan=False))
        return
    if args.predict:
        writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
        fields = PREDICTIONS[1:] + (OUTCOMES if args.outcomes else ())
        writer.writerow(["outgoing", "incoming", *fields])
        writer.writerows(results)
        return
    if args.outcomes:
        threshold = .25 if args.playback else .32
        changes = list(draw_report(results, threshold))
        results = [(key[0], grades, scores) for key, grades, scores in results]
    for source in sorted({s for s, _, _ in results}):
        print(source, *summary([r for r in results if r[0] == source]), sep="\n  ")
    print("All panels", *summary(results), sep="\n  ")
    if args.outcomes:
        print("All panels, held-out outcomes", *outcome_report(results, threshold), *changes, sep="\n  ")


if __name__ == "__main__":
    main()
