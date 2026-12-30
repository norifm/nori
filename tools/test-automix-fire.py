"""Regression tests for the paired offline risk benchmark."""
import csv
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

import numpy as np


fire = runpy.run_path(str(Path(__file__).with_name("automix-fire.py")))


class FirePairs(unittest.TestCase):
    def test_unique_draws_preserve_independent_ratings_and_partial_repeats(self):
        def draw(source, group, songs, who="one", take="first"):
            return [dict(source=source, id=group, outgoing="a", incoming=song,
                         rating="G", listener=who, take=take) for song in songs]
        first = draw("full", "1", "bc")
        copied = draw("subset", "2", "cb")
        distinct = (draw("subset", "3", "bcd") + draw("full", "4", "bc", who="two")
                    + draw("full", "5", "bc", take="second"))
        changed = draw("full", "6", "bc")
        changed[1]["rating"] = "F"
        with patch("sys.stderr"):
            self.assertEqual(fire["unique_draws"](first + copied + distinct + changed),
                             first + distinct + changed)

    def test_ordinal_export_matches_validation_and_needs_no_panel_at_inference(self):
        grades = np.tile([0, 3, 1, 2], 12)
        draws = np.arange(len(grades)).reshape(-1, 2)
        x = np.random.default_rng(42).normal(size=(len(grades), 14))
        x[:, 2] = grades
        rows = [dict(outgoing=i // 4, incoming=i % 4, source=i % 3, genre=str(i % 5)) for i in range(len(x))]
        models = fire["export_models"](x[:, 2:], grades, draws, ordinal_rows=rows)
        default = fire["export_models"](x[:, 2:], grades, draws)
        self.assertEqual(models["preference"], default["preference"])
        target = fire["predictions"](x, grades, draws, x, playback=True, outcomes=True, ordinal_rows=rows)
        for label, index in (("fire", 6), ("bad", 7)):
            model = models[label]
            self.assertEqual(model["columns"], fire["PERFORMANCE"] + fire["PLAYBACK"])
            z = np.clip((x[:, 2:] - model["center"]) / model["scale"], -2.5, 2.5)
            np.testing.assert_allclose(1 / (1 + np.exp(-z @ model["weights"] - model["bias"])), target[index])
        self.assertGreater(target[6, grades == 3].mean(), target[6, grades == 0].mean())
        self.assertLess(target[7, grades == 3].mean(), target[7, grades == 0].mean())
        with self.assertRaisesRegex(ValueError, "both BAD and FIRE"):
            fire["fit_ordinal"](x, np.maximum(grades, 1), rows)

    def test_playback_distinguishes_abstention_from_zero(self):
        check = fire["check_playback"]
        check(np.array([[.9, 0, 0, 0], [.2, 0, 1, 54], [.7, -1., 1, 3]]))
        for row in ([.8, 2., 0], [.4, .5, 2], [-.3, .1, 1], [1.01, .1, 1]):
            with self.assertRaises(ValueError):
                check(np.array([[*row, 0]]))
        for cost in [-1, 55, .4]:
            with self.assertRaises(ValueError):
                check(np.array([[.9, 0, 0, cost]]))

    def test_raw_fit_can_change_risk_but_cannot_feed_back_into_preference(self):
        grades = np.tile([0, 3], 40)
        train = np.zeros((len(grades), len(fire["PERFORMANCE"]) + 6))
        train[:, -4:] = np.column_stack((grades / 4, grades, grades > 0, grades))
        pair = train[:2].copy()
        pair[:, -4] = .5
        pred = fire["predictions"](train, grades, np.arange(len(grades)).reshape(-1, 2),
                                   pair, playback=True, outcomes=True)
        self.assertEqual(pred[1, 0], pred[1, 1])
        self.assertGreater(pred[6, 1], pred[6, 0])
        self.assertLess(pred[7, 1], pred[7, 0])
        pair[:, -3:] = [0, 0, 0]
        pair[1, -4] = .9
        pred = fire["predictions"](train, grades, np.arange(len(grades)).reshape(-1, 2),
                                   pair, playback=True, outcomes=True)
        self.assertGreater(pred[1, 1], pred[1, 0])

    def test_export_replays_the_same_fits_without_rendered_inputs(self):
        grades = np.tile([0, 3, 1, 2], 8)
        draws = np.arange(len(grades)).reshape(-1, 2)
        x = np.random.default_rng(42).normal(size=(len(grades), 14))
        x[:, -4:] = np.column_stack((grades / 4, grades, grades > 0, grades))
        models = fire["export_models"](x[:, 2:], grades, draws)
        target = fire["predictions"](x, grades, draws, x, playback=True, outcomes=True)
        for label, index in (("preference", 1), ("fire", 6), ("bad", 7)):
            model = models[label]
            cols = model["columns"]
            rows = x[:, 2:2 + len(cols)]
            z = np.clip((rows - model["center"]) / model["scale"], -2.5, 2.5)
            pred = z @ model["weights"] + model["bias"]
            if label != "preference":
                pred = 1 / (1 + np.exp(-pred))
            np.testing.assert_allclose(pred, target[index])
        with self.assertRaisesRegex(ValueError, "examples of bad"):
            fire["export_models"](x[:, 2:], np.maximum(grades, 1), draws)

    def test_strong_risk_can_overrule_texture(self):
        pair = np.array([[0., 1.], [1., 0.]])
        train = np.tile(pair, (100, 1))
        bad = train[:, 1] > 0
        pick = fire["safer_pick"]
        self.assertEqual(pick(train, bad, pair), 1)
        self.assertEqual(pick(train, bad, pair[::-1]), 0)
        self.assertEqual(pick(train[:2], bad[:2], pair), 0)
        self.assertEqual(pick(train, np.zeros(len(train), bool), pair), 0)

    def test_two_fires_do_not_count_as_a_contested_win(self):
        results = [("set", grades, [0, 0, 1]) for grades in ("FF", "GF", "OB")]
        report = list(fire["report"](results))
        self.assertEqual(report[0], "FIRE available in 2/3 draws, both FIRE in 1")
        self.assertIn("contested FIRE 1/1, FIRE vs GOOD 1/1, BAD 1/3", report[-1])

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.credits = Path(folder.name) / "credits.tsv"
        self.pairs = Path(folder.name) / "pairs.tsv"
        self.credits.write_text("track\tartist_group\n" + "".join(f"{k}\t{k.lower()}\n" for k in "abcdefghijkB"))

    def write(self, groups):
        with self.pairs.open("w") as stream:
            writer = csv.writer(stream, delimiter="\t")
            writer.writerow(["source", "id", "genre", "outgoing", "incoming", "rating", *fire["AUDIO"]])
            for i, (source, genre, old, candidates) in enumerate(groups):
                for new in candidates:
                    writer.writerow([source, i, genre, old, new, "G", *([i] * len(fire["AUDIO"]))])

    def test_exclude_source_and_all_credits_in_either_role(self):
        self.write([("one", "rock", "a", "bc"), ("one", "jazz", "e", "fg"),
                    ("two", "folk", "B", "de"), ("two", "rock", "h", "ij"),
                    ("two", "dance", "d", "ak"), ("two", "jazz", "f", "gh")])
        replay = fire["replay"]
        for strict, expected in [(False, [3, 3, 5, 5]), (True, [5, 5])]:
            with patch.dict(replay.__globals__, safer_pick=lambda x, y, z: x[:, 0].tolist()):
                _, _, picks = next(replay(self.pairs, self.credits, strict))
                self.assertEqual(picks[-1], expected)

    def test_fire_estimates_use_training_statistics_and_are_order_independent(self):
        pair = np.zeros((2, len(fire["AUDIO"])))
        pair[1, 1] = 4
        train = np.tile(pair, (30, 1))
        labels = train[:, 1] > 0
        predict = fire["fire_predictions"]
        result = predict(train, labels, pair)
        np.testing.assert_allclose(result[:2], .5)
        self.assertLess(result[2, 0], result[2, 1])
        np.testing.assert_allclose(result[:, ::-1], predict(train, labels, pair[::-1]))
        np.testing.assert_allclose(predict(train, ~labels, pair), 1 - result)
        for value in (True, False):
            np.testing.assert_allclose(predict(train, np.full(len(train), value), pair), float(value))

    def test_calibration_counts_every_clip_even_when_the_grades_tie(self):
        self.write([("one", "rock", "a", "bc"), ("two", "jazz", "e", "fg")])
        rows = list(fire["replay"](self.pairs, self.credits, calibrate=True))
        result = list(fire["calibration"](rows))
        self.assertEqual(result[0], "FIRE in 0/4 clips")
        self.assertIn("Brier 0.0000", result[-1])
        actual = np.array([True, False])
        p = np.array([[.5, .5], [1., 0.], [0., 1.]])
        result = list(fire["calibration"]([("one", actual, p)]))
        for line, expected in zip(result[1:], ("0.2500", "0.0000", "1.0000")):
            self.assertIn("Brier " + expected, line)

    def test_compare_every_alternative_and_hold_out_the_entire_draw(self):
        self.write([("one", "rock", "a", "bcd"), ("two", "jazz", "e", "fg"),
                    ("three", "folk", "h", "id")])
        replay = fire["replay"]
        with self.assertRaisesRegex(ValueError, "planned_"):
            next(replay(self.pairs, self.credits, rank=True))
        lines = self.pairs.read_text().splitlines()
        lines[0] += "".join("\tplanned_" + key for key in fire["PERFORMANCE"])
        for i in range(1, len(lines)):
            lines[i] += ("\t" + str(i)) * len(fire["PERFORMANCE"])
        self.pairs.write_text("\n".join(lines))
        with patch.dict(replay.__globals__, rank_draw=lambda x, g, pairs, test: np.full(len(test), len(pairs))):
            first, second = list(replay(self.pairs, self.credits, rank=True))[:2]
        # Third draw shares d with the first. Second trains on all three
        # combinations from the first draw plus one from the third.
        np.testing.assert_array_equal(first[2][1], [1, 1, 1])
        np.testing.assert_array_equal(second[2][1], [4, 4])
        results = list(replay(self.pairs, self.credits, rank=True))
        self.assertIn("AP n/a", list(fire["ranking"](results))[-1])
        pending = self.pairs.with_name("pending.tsv")
        def candidates(fields, *, outcomes=False):
            pending.write_text("\n".join("\t".join(row.split("\t")[i] for i in fields) for row in lines[:3]))
            return list(replay(self.pairs, self.credits, predict=pending, outcomes=outcomes))
        # Unrated releases need neither a panel nor a grade.
        fields = [3, 4, *range(6, len(lines[0].split("\t")))]
        result = candidates(fields)
        self.assertEqual([row[:2] for row in result], [("a", "b"), ("a", "c")])
        self.assertTrue(all(row[-1] == 0 for row in result))
        extended = candidates(fields, outcomes=True)
        self.assertEqual([row[:5] for row in extended], result)
        self.assertEqual([row[5:] for row in extended], [(0., 0., 0., 0.)] * 2)
        with self.assertRaisesRegex(ValueError, "planned_"):
            candidates(fields[:-1])
        lines[3] = lines[2]
        self.pairs.write_text("\n".join(lines))
        with self.assertRaisesRegex(ValueError, "repeats"):
            next(replay(self.pairs, self.credits, rank=True))

    def test_outcomes_exclude_panel_shared_draws_and_optional_genre(self):
        self.write([("one", "rock", "a", "bc"), ("one", "jazz", "e", "fg"),
                    ("two", "folk", "e", "dB"), ("two", "rock", "h", "ij"),
                    ("two", "jazz", "f", "gh")])
        lines = self.pairs.read_text().splitlines()
        lines[0] += "".join("\tplanned_" + key for key in fire["PERFORMANCE"])
        # All eligible inputs are constant, so each fit returns the fold prevalence.
        for i, rating in enumerate("FFFFBBBGFG", 1):
            fields = lines[i].split("\t")[:5] + [rating]
            lines[i] = "\t".join(fields + ["0"] * (len(fire["AUDIO"]) + len(fire["PERFORMANCE"])))
        self.pairs.write_text("\n".join(lines))
        for strict, expected in [(False, (.25, .25)), (True, (.5, 0.))]:
            _, _, scores = next(fire["replay"](self.pairs, self.credits, strict, rank=True, outcomes=True))
            for name, row in zip(fire["PREDICTIONS"] + fire["OUTCOMES"] + fire["DIAGNOSTICS"], scores, strict=True):
                if name.endswith(("_fire", "_bad")):
                    np.testing.assert_allclose(row, expected[name.endswith("_bad")])

    def test_planned_outcomes_learn_independent_signals_without_rendered_features(self):
        # GOOD shares neither the FIRE signal nor the BAD signal.
        examples = np.array([[0., 0., 1., 0.], [0., 0., 0., 1.], [0., 0., 0., 0.]])
        train = np.tile(examples, (50, 1))
        grades = np.tile([3, 0, 2], 50)
        test = np.vstack([examples, [10., -10., 0., 0.]])
        scores = fire["predictions"](train, grades, np.array([[0, 1]]), test, outcomes=True)
        f, b = scores[6:8]
        self.assertGreater(f[0], f[2])
        self.assertGreater(b[1], b[2])
        self.assertLess(f[2] + b[2], .6)
        np.testing.assert_array_equal(scores[6:8, 2], scores[6:8, 3])

    def test_outcome_report_scores_each_draw_and_pools_tied_top_candidates(self):
        grades = np.array([3, 2, 0, 3, 1])
        f = np.array([.6, .3, .7, .5, .2])
        b = np.array([.1, .2, .3, .0, .1])
        scores = np.array([f, f, f, f, b, b, f, b, f, b, f])
        draws = [("one", grades[:2], scores[:, :2]), ("two", grades[2:], scores[:, 2:])]
        lines = list(fire["outcome_report"](draws))
        self.assertIn("Planned by FIRE selected 1 FIRE, 1 BAD, top 1 of 5 contained 0 FIRE, 1 BAD", lines)
        self.assertIn("Planned by FIRE minus BAD selected 2 FIRE, 0 BAD, top 1 of 5 contained 1 FIRE, 0 BAD", lines)
        for order in (slice(None), slice(None, None, -1)):
            self.assertEqual(fire["top_counts"](grades[order], np.array([2, 0, 2, 3, 0])[order], 2), (1.5, .5))

    def test_comparisons_use_fold_clipping_and_require_both_outcomes(self):
        train = np.array([[0., 0., -1.], [0., 0., 1.]])
        test = np.array([[0., 0., x] for x in (2., 2.4, 20.)])
        scores = fire["predictions"](train, np.array([0, 3]), np.array([[0, 1]]), test, outcomes=True)
        np.testing.assert_array_equal(scores[-1], [2., 2.4, 2.5])
        # Only the first opening has a qualifying challenger after clipping.
        draws = [("one", np.array([0, 2, 3]), scores)]
        scores[1] = [0., .5, .22]
        scores[6] = [.20, .25, .26]
        scores[7] = [.10, .09, .07]
        np.testing.assert_allclose(list(fire["comparisons"](draws)), [[0, 3, .22, .34]])
        self.assertIn("introduced 0 BAD, avoided 1 BAD", list(fire["outcome_report"](draws))[-1])
        for upside, risk in [(.20, .01), (.90, .10), (.90, .12)]:
            scores[6, 2], scores[7, 2] = upside, risk
            np.testing.assert_allclose(list(fire["comparisons"](draws)), [[0, 3, .22, .22]])
        scores[6, 2], scores[7, 2] = .90, .01
        np.testing.assert_allclose(list(fire["comparisons"](draws)), [[0, 3, .22, .42]])

    def test_genre_report_counts_each_draw_once_and_resamples_artists(self):
        def draw(artist, grades):
            scores = np.zeros((11, len(grades)))
            scores[1, -1] = .25
            scores[6, -1] = .2
            scores[7, :-1] = .1
            scores[-1, -1] = 1
            return ("panel", "rock", artist), np.array(grades), scores
        draws = [draw("a", [0, 0, 3]), draw("a", [3, 0]), draw("b", [2, 2])]
        report = list(fire["draw_report"](draws))
        self.assertIn("rock (3 draws) +0.00 +0.00 +0.00", report)
        self.assertIn("2 outgoing artist groups", report[-1])
        self.assertNotIn("+100.00", report[-1])
        draws[0][2][-1] = 0
        self.assertIsNone(fire["draw_change"](draws[0]))
        self.assertIn("No eligible draws", list(fire["draw_report"](draws[:1])))

    def test_precision_groups_ties_and_ranker_learns_relative_grades(self):
        scores = np.array([3., 1., 3., 0.])
        fire_grades = np.array([True, True, False, False])
        for order in (slice(None), slice(None, None, -1)):
            self.assertEqual(fire["average_precision"](fire_grades[order], scores[order]), "0.5833")
        train = np.array([[1., 2.], [1., 1.], [1., 0.]])
        pred = fire["rank_draw"](train, np.array([0, 1, 3]), np.array([[0, 1], [1, 2], [0, 2]]), train)
        self.assertTrue(np.all(np.diff(pred) > 0))

    def test_reject_incomplete_or_leaking_panels(self):
        for incoming, reason in [("b", "two alternatives"), ("bc", "no independent"), ("bz", "missing recording")]:
            self.write([("one", "rock", "a", incoming)])
            with self.subTest(incoming=incoming), self.assertRaisesRegex(ValueError, reason):
                list(fire["replay"](self.pairs, self.credits))


if __name__ == "__main__":
    unittest.main()
