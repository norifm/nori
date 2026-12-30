#!/usr/bin/env python3
"""Exercise the listening shortlist on synthetic signals. No recordings needed."""
from pathlib import Path
import csv
import io
import random
import runpy
import tempfile
import unittest
from unittest.mock import patch
import wave

import numpy as np


score = runpy.run_path(str(Path(__file__).with_name("automix-score.py")))
RATE = score["RATE"]


class WholeTransition(unittest.TestCase):
    def test_require_the_whole_mix_even_when_the_handoff_is_centered(self):
        check = score["check_span"]
        check(dict(entry_s="2", exit_s="21"), 23 * RATE)
        for start, end in [("-3", "20"), ("2", "28"), ("12", "11"), ("", "21"), ("nan", "21"), ("3", "inf")]:
            with self.subTest(start=start, end=end), self.assertRaises(ValueError):
                check(dict(entry_s=start, exit_s=end), 23 * RATE)
        with self.assertRaisesRegex(ValueError, "exit_s"):
            check(dict(entry_s="3"), 23 * RATE)

    def test_compare_from_the_same_outgoing_instant_even_when_the_handoff_moves(self):
        # The same hit appears a second later in the second file. An
        # independent scan would miss it entirely with the shorter fade.
        x = np.full(20 * RATE, .2)
        x[5 * RATE:] *= 4
        clips = {"a": x, "b": np.pad(x, (RATE, 0), mode="edge")}
        with tempfile.TemporaryDirectory() as folder:
            manifest = Path(folder) / "aligned.tsv"
            manifest.write_text("outgoing\tincoming\tclip\tentry_s\texit_s\tsync_s\thandoff_s\n"
                                "1\t2\ta\t7\t12\t8\t10\n1\t2\tb\t5\t12\t9\t9\n")
            with (patch("sys.argv", ["score", str(manifest), "--variants"]),
                  patch.dict(score["main"].__globals__, decode=lambda p: clips[p.name],
                             measure=lambda *_: {"score": 1, "risk": 1}),
                  patch("sys.stderr", new_callable=io.StringIO),
                  patch("sys.stdout", new_callable=io.StringIO) as output):
                score["main"]()
            a, b = csv.DictReader(io.StringIO(output.getvalue()), delimiter="\t")
            self.assertEqual((a["entry_s"], b["exit_s"]), ("7", "12"))
            self.assertAlmostEqual(float(a["span_rise_db"]), 12.0412, places=4)
            self.assertEqual(a["span_rise_db"], b["span_rise_db"])
            self.assertAlmostEqual(float(b["span_rise_s"]) - float(a["span_rise_s"]), 1)

    def test_aligned_comparisons_reject_missing_context_and_bad_times(self):
        a = dict(outgoing="1", incoming="2", entry_s="3", exit_s="8", sync_s="3")
        b = dict(a, sync_s="5")
        span = score["aligned_span"](a, score["shared_spans"]([a, b]))
        with self.assertRaisesRegex(ValueError, "two seconds"):
            score["check_span"](span, 15 * RATE)
        for invalid in [dict(sync_s="nan"), dict(sync_s=""), dict(exit_s="2"), dict(entry_s="inf")]:
            with self.assertRaises(ValueError):
                score["shared_spans"]([a, dict(b, **invalid)])

    def test_find_off_center_steps_on_the_clip_clock(self):
        audio = np.full(49 * RATE, .2)
        audio[:3 * RATE] = .005  # unrelated change before the overlap
        audio[8 * RATE:37 * RATE] *= 4
        span = dict(entry_s="7.5", exit_s="40.3")
        for gain in (1, .001):
            steps = score["span_steps"](audio * gain, span)
            for direction, at in (("rise", 8), ("fall", 37)):
                self.assertAlmostEqual(steps[f"span_{direction}_db"], 12.0412, places=4)
                self.assertLessEqual(abs(steps[f"span_{direction}_s"] - at), .21)
        audio[8 * RATE:37 * RATE] = .2
        audio[9 * RATE:9 * RATE + RATE // 5] = .9
        self.assertEqual(score["span_steps"](audio, span),
                         dict(span_rise_db=0, span_rise_s="", span_fall_db=0, span_fall_s=""))


class SequenceReplay(unittest.TestCase):
    def report(self, *rows):
        header = "group queue step shared_out shared candidate_out candidate before after"
        with tempfile.TemporaryDirectory() as folder:
            panel = Path(folder) / "runs.tsv"
            panel.write_text("".join(line.replace(" ", "\t") + "\n" for line in (header, *rows)))
            return score["run_report"](panel, 2, 0)

    def test_following_transition_can_erase_a_gain_on_the_first(self):
        report = self.report("rock 1 2 b c d c G B", "rock 1 1 a b a d G F",
                             "rock 2 1 a d a d G G", "rock 2 2 d c d c G G")
        self.assertIn("2 runs of 2, 1 starting songs", report)
        self.assertIn("All GOOD or FIRE 2 to 1, -50.00 pp", report)
        self.assertIn("Any BAD 0 to 1, +50.00 pp", report)
        self.assertIn("Step 1 FIRE/GOOD/OK/BAD 0/2/0/0 to 1/1/0/0", report)
        self.assertIn("Step 2 FIRE/GOOD/OK/BAD 0/2/0/0 to 0/1/0/1", report)

    def test_broken_and_incomplete_sequences_never_enter_the_denominator(self):
        first = "rock 1 1 a b a d G F"
        for rows in [(first,), (first, first), (first, "rock 1 2 b c x c G B"),
                     ("rock 1 1 a b x d G F", "rock 1 2 b c d c G B"),
                     (first, "rock 1 2 b c d c BAD missing")]:
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                self.report(*rows)


class WinnerReplay(unittest.TestCase):
    header = "group\tqueue\toutgoing\tshared\tcandidate"
    grades = header + "\tbefore\tafter\tpreferred_new\n"

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.replay = Path(folder.name) / "replay.tsv"
        self.panel = Path(folder.name) / "grades.tsv"

    def run_report(self, error=False):
        with (patch("sys.argv", ["score", str(self.replay), "--winner-grades", str(self.panel)]),
              patch("sys.stdout", new_callable=io.StringIO) as out,
              patch("sys.stderr", new_callable=io.StringIO) as err):
            if error:
                with self.assertRaises(SystemExit):
                    score["main"]()
                self.assertEqual(out.getvalue(), "")
                return err.getvalue()
            score["main"]()
            return out.getvalue()

    def test_genre_report_exposes_opposite_results_and_counts_unchanged_draws(self):
        manifest = (self.header + "\toutgoing_genre\n"
                    "all\t1\ta\tb\tc\tRock\nall\t2\ta\tb\tb\tRock\n"
                    "all\t3\td\te\tf\tClub\nall\t4\tg\th\th\tJazz\n")
        self.replay.write_text(manifest)
        self.panel.write_text(self.grades + "all\t1\ta\tb\tc\tF\tB\t0\nall\t3\td\te\tf\tB\tF\t1\n")
        result = self.run_report()
        self.assertIn("Rock — 1/2 changed, FIRE 1 to 0, BAD 0 to 1", result)
        self.assertIn("Club — 1/1 changed, FIRE 0 to 1, BAD 1 to 0", result)
        self.assertIn("Jazz — 0/1 changed", result)
        self.replay.write_text(manifest.replace("Rock", "Pop", 1))
        self.assertIn("inconsistent outgoing_genre", self.run_report(error=True))

    def test_unseen_replay_checks_every_waiting_song_even_when_the_winner_is_unchanged(self):
        training = self.panel.with_name("training.tsv")
        training.write_text("outgoing\tincoming\nx\ty\n")
        self.panel.write_text(self.grades + "rock\t1\ta\tb\tc\tG\tF\t1\n")
        manifest = self.header + '\twindow\nrock\t1\ta\tb\tc\t["b","c"]\n'
        self.replay.write_text(manifest)
        args = ["score", str(self.replay), "--winner-grades", str(self.panel), "--unseen-from", str(training)]
        with patch("sys.argv", args), patch("sys.stdout", new_callable=io.StringIO) as out:
            score["main"]()
            self.assertIn("FIRE vs GOOD head-to-head, new 1, prior 0", out.getvalue())
        for row in ['x\tb\tb\t["b"]', 'a\tb\tb\t["b","y"]', 'a\tb\tb\t["x","b"]']:
            self.replay.write_text(manifest + "rock\t2\t" + row + "\n")
            with self.subTest(row=row), self.assertRaisesRegex(ValueError, "reuses a training song"):
                score["winner_report"](self.replay, self.panel, 0, {"x", "y"})

    def test_unseen_replay_requires_a_complete_window(self):
        row = dict(outgoing="a", shared="b", candidate="c")
        for window in ["", "[]", "1", '["b"]', '["b","c",1]', '["b","c",""]']:
            with self.subTest(window=window), self.assertRaises(ValueError):
                score["check_window"]("1", dict(row, window=window), {"x"})

    def test_grade_only_changes_but_measure_deltas_across_all_queues(self):
        self.replay.write_text(self.header + "\n"
                               "dev\t0\ta\tb\tc\ndev\t1\ta\tb\td\ndev\t2\tb\tc\td\n"
                               "dev\t3\tb\td\te\ndev\t4\tc\td\te\ndev\t5\td\ta\ta\n"
                               "test\t0\ta\tb\tb\n")
        self.panel.write_text(self.grades +
                              "dev\t1\ta\tb\td\tFIRE\tOK\t0\ndev\t0\ta\tb\tc\tF\tB\t0\n"
                              "dev\t2\tb\tc\td\tB\tF\t1\ndev\t3\tb\td\te\tG\tG\ttie\n"
                              "dev\t4\tc\td\te\tO\tG\t-\n")
        report = self.run_report()
        self.assertIn("dev — queues 6 (4 outgoing), 1 unchanged, 5 changed (3 outgoing)", report)
        self.assertIn("2/1/1/1 to 1/2/1/1, FIRE to BAD 1, BAD to FIRE 1", report)
        self.assertIn("FIRE gained 1, lost 2, all queues -16.67 pp", report)
        self.assertIn("GOOD or FIRE gained 2, lost 2, all queues +0.00 pp", report)
        self.assertIn("BAD introduced 1, avoided 1, all queues +0.00 pp", report)
        self.assertIn("Preferred new 1/4, prior 2, ties 1, unpaired 1, 25.00%", report)
        self.assertTrue(report.rstrip().endswith("test — queues 1 (1 outgoing), 1 unchanged, 0 changed (0 outgoing)"))

    def test_grade_difference_does_not_infer_a_vote_or_an_interval_from_one_song(self):
        row = "set\t0\ta\tb\tc"
        self.replay.write_text(self.header + "\n" + row + "\n")
        self.panel.write_text(self.header + "\tbefore\tafter\n" + row + "\tB\tF\n")
        report = self.run_report()
        self.assertIn("all queues +100.00 pp (95% CI n/a)", report)
        self.assertIn("No paired preferences", report)

    def test_resample_recordings_with_all_their_draws_and_preserve_queue_weights(self):
        # Twenty wins from one ending and one loss from another. A resample
        # can draw the losing song twice, regardless of the number of wins.
        wins = [f"set\t{i}\ta\tx\ty" for i in range(20)]
        loss = "set\t20\tb\tx\ty"
        self.replay.write_text(self.header + "\n" + "\n".join(wins + [loss]) + "\n")
        self.panel.write_text(self.grades + "".join(row + "\tG\tF\t1\n" for row in wins) + loss + "\tF\tG\t0\n")
        report = self.run_report()
        self.assertEqual(report, self.run_report())
        self.assertIn("+90.48 pp (95% CI -100.00 to 100.00 pp)", report)
        self.assertIn("95.24% (95% CI 0.00 to 100.00%)", report)
        self.assertIn("BAD introduced 0, avoided 0, all queues +0.00 pp (95% CI n/a)", report)

    def test_reject_stale_or_incomplete_panels_before_reporting(self):
        row = "set\t0\ta\tb\tc"
        rated = row + "\tF\tG\t1\n"
        for replay, panel, reason in [
            (row, "", "missing or mismatched"),
            (row, rated.replace("b\tc", "c\tb"), "mismatched"),
            (row, rated.replace("\ta\t", "\td\t"), "mismatched"),
            (row + "\n" + row, rated, "duplicate queue"),
            (row, rated * 2, "duplicate queue"),
            (row, rated.replace("\tF\t", "\t?\t"), "unknown before"),
            (row, rated.replace("\tG\t", "\t \t"), "missing"),
            (row, rated.replace("\t1\n", "\t2\n"), "preferred_new"),
            (row, rated + rated.replace("set", "other"), "unexpected grades"),
            (row, rated.replace("b\tc", "b\tb"), "only changed"),
            (row + "\t", rated, "columns"),
            (row.replace("b\tc", "b\ta"), rated, "outgoing"),
        ]:
            with self.subTest(reason=reason):
                self.replay.write_text(self.header + "\n" + replay + "\n")
                self.panel.write_text(self.grades + panel)
                self.assertIn(reason, self.run_report(error=True))


class ListeningQueue(unittest.TestCase):
    def test_band_holes_require_a_sustained_loss_below_both_sides(self):
        measure = score["band_holes"]
        profile = np.ones((12, 8))
        def report():
            return measure(np.repeat(profile, RATE // 240, axis=0))
        profile[6:, 6:] *= .1
        self.assertEqual(report()["treble_hole_db"], 0)
        profile[6, 6:] *= .01
        self.assertEqual(report()["treble_hole_db"], 0)
        profile[7, 6:] *= .01
        result = report()
        self.assertGreater(result["treble_hole_db"], 19)
        self.assertEqual(result["treble_hole_ms"], 0)
        self.assertEqual(result["bass_hole_db"], 0)
        profile *= .04
        self.assertAlmostEqual(report()["treble_hole_db"], result["treble_hole_db"])
        profile[6:8] = 0
        self.assertEqual(report()["treble_hole_db"], 0)
        profile[:] = 1
        profile[4:6, :2] = .01
        self.assertEqual(report()["bass_hole_ms"], -1000)
        self.assertGreater(report()["bass_hole_db"], 18)
        profile[0] = 0
        self.assertEqual(report()["bass_hole_db"], 0)

    def test_short_attack_is_relative_to_the_surrounding_accents(self):
        audio = np.full(12 * RATE, 0.1)
        i = 6 * RATE + RATE // 4
        audio[i:i + RATE // 20] = 0.8
        rise, at = score["exposed_attack"](audio)
        self.assertAlmostEqual(rise, 20 * np.log10(8))
        self.assertEqual(at, 250)
        self.assertAlmostEqual(score["exposed_attack"](audio * 0.2)[0], rise)
        for t in range(RATE // 4, len(audio), RATE // 2):
            audio[t:t + RATE // 20] = 0.8
        self.assertEqual(score["exposed_attack"](audio), (0., 0))

    def test_texture_rank_is_finite_gain_invariant_and_optional(self):
        t = np.arange(16 * RATE) / RATE
        samples = np.sin(2 * np.pi * 330 * t) * (1 + np.cos(2 * np.pi * 2 * t))
        samples[8 * RATE:] += np.sin(2 * np.pi * 800 * t[8 * RATE:])
        base = score["measure"](samples, 8)
        measured = score["measure"](samples, 8, texture=True)
        rank = measured.pop("candidate_score")
        self.assertEqual(measured, base)
        self.assertTrue(np.isfinite(rank))
        self.assertAlmostEqual(rank, score["measure"](samples * .2, 8, texture=True)["candidate_score"], places=5)
        samples[:6 * RATE] = 0
        self.assertTrue(np.isfinite(score["measure"](samples, 6, texture=True)["candidate_score"]))

    def test_texture_probability_does_not_replace_an_external_ranking(self):
        estimate = score["texture_fire_estimate"]
        self.assertAlmostEqual(estimate(.17837128, -.08751901), .1913, places=3)
        self.assertLess(estimate(.2, .1), estimate(.2, -.1))
        self.assertLess(estimate(.1, -.1), estimate(.2, -.1))
        self.assertEqual(estimate(1e6, 1e6), estimate(10, 10))
        with tempfile.TemporaryDirectory() as d:
            manifest = Path(d) / "panel.tsv"
            manifest.write_text("outgoing\tincoming\tclip\tcandidate_score\na\tb\tb.wav\t42\na\tc\tc.wav\t2\n")
            samples = np.random.default_rng(42).normal(size=14 * RATE)
            with (patch("sys.argv", ["score", str(manifest), "--compare", "--fire-model", "texture-risk"]),
                  patch.dict(score["main"].__globals__, decode=lambda _: samples),
                  patch("sys.stdout", new_callable=io.StringIO) as out,
                  patch("sys.stderr", new_callable=io.StringIO)):
                score["main"]()
            rows = list(csv.DictReader(io.StringIO(out.getvalue()), delimiter="\t"))
            self.assertEqual({float(r["candidate_score"]) for r in rows}, {2., 42.})
            metrics = score["measure"](samples, texture=True)
            for row in rows:
                self.assertEqual(float(row["score"]), metrics["score"])
                self.assertAlmostEqual(float(row["fire_estimate"]),
                                       estimate(metrics["candidate_score"], metrics["risk"]))

    def test_texture_comparison_keeps_both_ranks_and_refuses_to_replace_predictions(self):
        with tempfile.TemporaryDirectory() as d:
            manifest = Path(d) / "panel.tsv"
            manifest.write_text("outgoing\tincoming\tclip\na\tb\tb.wav\na\tc\tc.wav\n")
            samples = np.random.default_rng(42).normal(size=14 * RATE)
            with (patch("sys.argv", ["score", str(manifest), "--texture", "--compare"]),
                  patch.dict(score["main"].__globals__, decode=lambda _: samples),
                  patch("sys.stdout", new_callable=io.StringIO) as out,
                  patch("sys.stderr", new_callable=io.StringIO) as err):
                score["main"]()
                rows = list(csv.DictReader(io.StringIO(out.getvalue()), delimiter="\t"))
                self.assertEqual(len(rows), 2)
                self.assertEqual(rows[0]["candidate_score"], rows[1]["candidate_score"])
                self.assertNotEqual(rows[0]["score"], rows[0]["candidate_score"])
                manifest.write_text(out.getvalue())
                with self.assertRaises(SystemExit):
                    score["main"]()
                self.assertIn("overwrite candidate_score", err.getvalue())

    def test_only_a_sustained_return_after_a_bass_cut_earns_a_payoff(self):
        # Eight bands per 10 ms frame. A one-second cut before the handoff.
        power = np.ones((2000, 8))
        power[:, :2] = 10
        release = score["release"]
        self.assertEqual(release(power), 0)
        power[900:1000, :2] = 0.1
        self.assertGreater(release(power), 1)
        muted = power.copy()
        muted[900:1000, :] = 0
        self.assertEqual(release(muted), 0)
        power[1020:, :2] = 0.1
        self.assertEqual(release(power), 0)

    def test_sustained_lift_and_loss_of_highs_are_measured_separately(self):
        power = np.ones((2000, 8))
        power[1000] = 100
        self.assertAlmostEqual(score["contrast"](power)[0], 0)
        power[1000:] = 2
        lift, fall = score["contrast"](power)
        self.assertGreater(lift, 4)
        self.assertAlmostEqual(fall, 0)
        power[1000:, 6:] = .01
        lift, fall = score["contrast"](power)
        self.assertLess(lift, 0)
        self.assertAlmostEqual(fall, 20)

    def test_matched_panel_compares_choices_from_the_same_song(self):
        with tempfile.TemporaryDirectory() as folder:
            base = Path(folder)
            ranked = []
            for i, outgoing in enumerate("abacbb"):
                name = f"{i}.wav"
                (base / name).touch()
                ranked.append(dict(outgoing=outgoing, incoming=str(i), clip=name, outgoing_genre="rock"))
            score["blind_panel"](ranked, base / "pairs", base, 42, matched=True)
            with (base / "pairs/key.tsv").open() as key:
                rows = list(csv.DictReader(key, delimiter="\t"))
            self.assertEqual(len(rows), 4)
            self.assertTrue(all(r["outgoing_genre"] == "rock" for r in rows))
            self.assertEqual({r["incoming"] for r in rows if r["group"] == "top"}, {"0", "1"})
            for left, right in zip(rows[::2], rows[1::2]):
                self.assertEqual(left["outgoing"], right["outgoing"])
                self.assertNotEqual(left["incoming"], right["incoming"])
                self.assertNotEqual(left["group"], right["group"])

    def test_challenges_ignore_grades_and_skip_tied_or_incomplete_evidence(self):
        with tempfile.TemporaryDirectory() as folder:
            base = Path(folder)
            ranked = []
            for i, (queue, risk, grade) in enumerate([(1, 0, "FIRE"), (1, -.1, "GOOD"), (1, -.2, "BAD"),
                                                       (2, 0, "OK"), (2, 0, "FIRE"), (3, .1, ""), (3, 0, "GOOD")]):
                name = f"{i}.wav"
                (base / name).touch()
                ranked.append(dict(queue_id=queue, outgoing="a", incoming=str(i), clip=name,
                                   score=10-i, risk=risk, rating=grade))
            # The panel may include unrated clips. Outcome counts must not.
            score["blind_panel"](ranked, base / "pairs", base, 42, challenge=True)
            with (base / "pairs/key.tsv").open() as key:
                rows = list(csv.DictReader(key, delimiter="\t"))
            self.assertCountEqual([row["incoming"] for row in rows], ["0", "2", "5", "6"])
            self.assertIn("FIRE 1 to 0, BAD 0 to 1", score["decisions"](ranked))
            with self.assertRaisesRegex(ValueError, "no queue"):
                score["blind_panel"](ranked[3:5], base / "ties", base, 42, challenge=True)

    def test_candidate_panel_compares_winners_and_keeps_the_old_pick_on_a_tie(self):
        with tempfile.TemporaryDirectory() as folder:
            base = Path(folder)
            ranked = []
            for i, (q, grade, value) in enumerate([(1, "GOOD", 1), (1, "FIRE", 3), (1, "BAD", 0),
                                                    (2, "BAD", 2), (2, "FIRE", 2)]):
                name = f"{i}.wav"
                (base / name).touch()
                ranked.append(dict(outgoing="a", incoming=str(i), clip=name, queue_id=q, rating=grade,
                                   score=10-i, candidate_score=value, transition_kind="BeatMatched"))
            self.assertIn("Different winners on 1/2 queues, FIRE 0 to 1", score["compare_choices"](ranked))
            result = score["ranking_check"](ranked, True)
            self.assertIn("FIRE vs GOOD 0.000", result)
            self.assertIn("FIRE vs GOOD 1.000", result)
            ranked[1]["rating"] = ""
            self.assertIn("incomplete ratings", score["ranking_check"](ranked, True))
            self.assertNotIn("FIRE", score["compare_choices"](ranked))
            score["blind_panel"](ranked, base / "pairs", base, 42, compare=True, identical=1)
            with (base / "pairs/key.tsv").open() as key:
                rows = list(csv.DictReader(key, delimiter="\t"))
            self.assertEqual(len(rows), 4)
            self.assertEqual({row["queue_id"] for row in rows}, {"1"})
            self.assertEqual({row["transition_kind"] for row in rows}, {"BeatMatched"})
            self.assertEqual([r["incoming"] for r in rows if r["group"] == "candidate"], ["1"])

            key = base / "pairs/key.tsv"
            with key.open("w") as stream:
                writer = csv.DictWriter(stream, fieldnames=rows[0], delimiter="\t")
                writer.writeheader()
                for row in rows:
                    row["rating"] = "FIRE" if row["group"] == "candidate" else "GOOD"
                    writer.writerow(row)
            with (patch("sys.argv", ["score", str(key), "--compare"]),
                  patch.dict(score["main"].__globals__, decode=lambda p: p.resolve().stem,
                             measure=lambda name, _: {"score": 10 - int(name), "risk": 1}),
                  patch("sys.stderr", new_callable=io.StringIO) as errors,
                  patch("sys.stdout", new_callable=io.StringIO)):
                score["main"]()
            self.assertIn("Different winners on 1/1 queues, FIRE 0 to 1", errors.getvalue())

    def test_contested_fire_and_missing_options_are_different_failures(self):
        rows = [dict(queue_id=i, outgoing="a", rating=grade, score=2-j, candidate_score=j)
                for i, grades in enumerate([("BAD", "OK"), ("FIRE", "FIRE"), ("GOOD", "FIRE"), ("BAD", "GOOD")])
                for j, grade in enumerate(grades)]
        result = score["queue_quality"](rows, True)
        self.assertIn("1/4 queues lack a GOOD or better option", result)
        self.assertIn("contested FIRE 0/1, missed GOOD or better 1/3 (1 BAD), within-queue FIRE vs GOOD 0.000", result)
        self.assertIn("candidate contested FIRE 1/1, missed GOOD or better 0/3 (0 BAD), within-queue FIRE vs GOOD 1.000", result)
        rows[0]["rating"] = ""
        self.assertIsNone(score["queue_quality"](rows))
        self.assertIsNone(score["queue_quality"](rows[1:2]))

    def test_tied_top_scores_cannot_borrow_the_prior_order(self):
        rows = [dict(rating=r, score=1, candidate_score=0) for r in ("FIRE", "BAD", "GOOD")]
        report = score["ranking_check"](rows, True)
        self.assertEqual(report.count("top 3 found 1 FIRE and 1 BAD"), 2)
        self.assertEqual(report, score["ranking_check"](rows[::-1], True))

    def test_equal_totals_can_hide_a_lost_standout_and_a_new_bad_pick(self):
        ranked = []
        for i, grades in enumerate([("FIRE", "BAD"), ("BAD", "FIRE"), ("FIRE", "FIRE"), ("BAD", "BAD")]):
            for side, grade in enumerate(grades):
                ranked.append(dict(outgoing="a", queue_id=i, rating=grade, candidate_score=side))
        result = score["compare_choices"](ranked)
        self.assertIn("FIRE 2 to 2", result)
        self.assertIn("FIRE gained 1, lost 1, BAD introduced 1, avoided 1", result)

    def test_candidate_requires_finite_scores_and_identical_candidate_sets(self):
        for values, error in [([""], "candidate_score"), (["nan"], "finite"), (["1", "2"], "one render")]:
            with self.subTest(values=values), tempfile.TemporaryDirectory() as folder:
                manifest = Path(folder) / "list.tsv"
                manifest.write_text("outgoing\tincoming\tclip\tcandidate_score\n" +
                                    "".join(f"a\tb\t{i}.wav\t{x}\n" for i, x in enumerate(values)))
                with (patch("sys.argv", ["score", str(manifest), "--compare"]),
                      patch.dict(score["main"].__globals__, decode=lambda _: None, measure=lambda *_: {}),
                      patch("sys.stderr", new_callable=io.StringIO) as errors,
                      self.assertRaises(SystemExit)):
                    score["main"]()
                self.assertIn(error, errors.getvalue())

    def test_independent_draws_from_one_song_keep_their_own_alternatives(self):
        with tempfile.TemporaryDirectory() as folder:
            base = Path(folder)
            rows = []
            for queue, song, points in [("1", "x", 4), ("2", "y", 3), ("1", "y", 3), ("2", "z", 2)]:
                (base / song).touch()
                rows.append(dict(queue_id=queue, outgoing="a", incoming=song, clip=song,
                                 score=points, rating="FIRE" if song == "y" else "OK", risk=0))
            ranked = list(score["shortlist"](rows + rows))
            self.assertEqual(len(ranked), 4)
            self.assertIn("selected 1/2 available FIRE", score["decisions"](ranked))
            score["blind_panel"](ranked, base / "pairs", base, 42, matched=True)
            with (base / "pairs/key.tsv").open() as key:
                panel = list(csv.DictReader(key, delimiter="\t"))
            self.assertCountEqual([(r["queue_id"], r["incoming"]) for r in panel if r["group"] == "top"],
                                  [("1", "x"), ("2", "y")])
            for left, right in zip(panel[::2], panel[1::2]):
                self.assertEqual(left["queue_id"], right["queue_id"])

    def test_same_song_trials_keep_both_versions_and_hide_repeated_controls(self):
        with tempfile.TemporaryDirectory() as folder:
            base = Path(folder)
            rows = []
            for name in ("before", "after"):
                clip = f"{name}.wav"
                (base / clip).touch()
                rows.append(dict(outgoing="a", incoming="b", clip=clip, score=1))
            self.assertEqual(len(list(score["shortlist"](rows))), 1)
            score["blind_panel"](rows, base / "pairs", base, 12, variants=True, identical=1)
            with (base / "pairs/key.tsv").open() as key:
                panel = list(csv.DictReader(key, delimiter="\t"))
            self.assertEqual(len(panel), 4)
            self.assertCountEqual([row["group"] for row in panel], ["first", "second", "identical", "identical"])
            for left, right in zip(panel[::2], panel[1::2]):
                files = [(base / "pairs" / item["clip"]).resolve() for item in (left, right)]
                self.assertEqual(files[0] == files[1], left["group"] == "identical")
            with self.assertRaises(ValueError):
                score["blind_panel"](rows * 2, base / "invalid", base, 12, variants=True)
            self.assertFalse((base / "invalid").exists())

    def test_a_repeated_pickup_only_counts_once_for_opening_accuracy(self):
        def pair(a, b, grade, value):
            return (dict(outgoing=a, incoming=b, rating="OK", score=1),
                    dict(outgoing=a, incoming=b, rating=grade, score=value))
        cases = [pair("a", "x", "GOOD", 2), pair("b", "x", "GOOD", 2),
                 pair("a", "y", "BAD", 2), pair("c", "z", "OK", 3)]
        self.assertEqual(score["edit_accuracy"](cases), "75.0% by ending (n=2), 50.0% by opening (n=2)")
        self.assertEqual(score["edit_accuracy"]([cases[-1]]), "n/a")
        self.assertEqual(score["edit_accuracy"]([pair("a", "b", "GOOD", 1)]),
                         "50.0% by ending (n=1), 50.0% by opening (n=1)")

    def test_independent_listening_separates_alternatives_and_hides_scores(self):
        rows = [dict(outgoing=a, incoming=b, clip=a+b+".wav", score=i)
                for i, (a, b) in enumerate([("a", "x"), ("a", "y"), ("b", "z"), ("b", "w")])]
        with tempfile.TemporaryDirectory() as d:
            base = Path(d)
            for row in rows:
                (base / row["clip"]).touch()
            def panel(name):
                folder = base / name
                score["blind_panel"](rows, folder, base, 47, independent=True, identical=2)
                with (folder / "key.tsv").open() as key:
                    return list(csv.DictReader(key, delimiter="\t"))
            key = panel("one")
            self.assertEqual(len(key), 6)
            self.assertNotIn("score", key[0])
            self.assertNotIn("first", {r["group"] for r in key})
            for row in rows:
                row["score"] *= -1
            self.assertEqual(key, panel("two"))
            main = [r for r in key if r["group"] == "single"]
            self.assertEqual(len(main), 4)
            self.assertNotEqual(main[0]["outgoing"], main[1]["outgoing"])
            for r in key:
                r["rating"] = "GOOD"
            repeat = next(r for r in key if r["group"] == "repeat")
            repeat["rating"] = "FIRE"
            with patch("sys.stderr", new_callable=io.StringIO) as errors:
                kept = score["independent_results"](key, base / "one")
            self.assertEqual(kept, main)
            self.assertIn("2/2 rated, 1 exact, 1 FIRE changes", errors.getvalue())
            repeat["handoff_s"] = "20"
            with self.assertRaisesRegex(ValueError, "same clip"):
                score["independent_results"](key, base / "one")

    def test_fire_precision_uses_every_threshold_and_keeps_ties_together(self):
        rows = [dict(score=value, rating=rating) for value, rating in
                [(9, "FIRE"), (8, "GOOD"), (8, "FIRE"), (7, "BAD")]]
        precision = score["fire_precision"]
        self.assertEqual(precision(rows, "score"), "0.833")
        self.assertEqual(precision(rows[::-1], "score"), "0.833")
        self.assertEqual(precision(rows[1::2], "score"), "n/a")
        self.assertIn("FIRE average precision 0.833", score["ranking_check"](rows))
        self.assertEqual(precision([dict(row, score=1) for row in rows], "score"), "0.500")

    def test_unseen_panel_rejects_reuse_across_roles_and_manifests(self):
        with tempfile.TemporaryDirectory() as d:
            base = Path(d)
            first, second, test = [base / name for name in ("first", "second", "test")]
            header = "outgoing\tincoming\tclip\n"
            first.write_text(header + "a\tb\tone.wav\n")
            second.write_text(header + "c\td\ttwo.wav\n")
            self.assertEqual(score["previous_songs"]([first, second]), set("abcd"))
            for pair in (" b \te", "e\tc", "a\te", "e\td"):
                test.write_text(header + pair + "\tthree.wav\n")
                with (patch("sys.argv", ["score", str(test), "--unseen-from", str(first),
                                         "--unseen-from", str(second)]),
                      patch("sys.stderr", new_callable=io.StringIO) as errors,
                      patch.dict(score["main"].__globals__, decode=lambda p: self.fail("leaked song")),
                      self.assertRaises(SystemExit)):
                    score["main"]()
                self.assertIn("previously seen", errors.getvalue())
            for invalid in ("", header, header + "a\t\tbad.wav\n", "track\na\n"):
                first.write_text(invalid)
                with self.assertRaises(ValueError):
                    score["previous_songs"]([first])

    def test_independent_grading_compares_frozen_predictions_only_once_per_clip(self):
        with tempfile.TemporaryDirectory() as d:
            base = Path(d)
            manifest = base / "clips.tsv"
            manifest.write_text("outgoing\tincoming\tclip\tcandidate_score\tpanel\n"
                                "a\tb\tb.wav\t1\tx\na\tc\tc.wav\t2\tx\n")
            for name in ("b.wav", "c.wav"):
                (base / name).touch()

            def run(path, *args):
                with (patch("sys.argv", ["score", str(path), "--independent", *args]),
                      patch.dict(score["main"].__globals__, decode=lambda p: p.resolve().name,
                                 measure=lambda name, _: {"score": int(name == "b.wav"), "risk": 1}),
                      patch("sys.stderr", new_callable=io.StringIO) as errors,
                      patch("sys.stdout", new_callable=io.StringIO)):
                    score["main"]()
                return errors.getvalue()

            run(manifest, "--blind", str(base / "panel"), "--identical", "1")
            key = base / "panel/key.tsv"
            with key.open() as stream:
                rows = list(csv.DictReader(stream, delimiter="\t"))
            with key.open("w") as stream:
                writer = csv.DictWriter(stream, fieldnames=rows[0], delimiter="\t")
                writer.writeheader()
                for r in rows:
                    r["rating"] = "FIRE" if r["incoming"] == "c" else "GOOD"
                    writer.writerow(r)
            result = run(key)
            self.assertIn("Repeat checks 1/1 rated, 1 exact", result)
            self.assertIn("2/2 rated pairs", result)
            self.assertIn("Different winners on 1/1 queues, FIRE 0 to 1", result)
            self.assertIn("Panel x", result)
            self.assertIn("half of FIRE requires 1/2 clips", result)

    def test_panel_rejects_reuse_across_roles_in_one_manifest(self):
        with tempfile.TemporaryDirectory() as d:
            manifest = Path(d) / "clips.tsv"
            for second in ("c\t b \ty", "b\tc\ty", "c\td\t "):
                manifest.write_text("outgoing\tincoming\tpanel\tclip\na\tb\tx\t1.wav\n"
                                    + second + "\t2.wav\n")
                with (patch("sys.argv", ["score", str(manifest)]),
                      patch.dict(score["main"].__globals__, decode=lambda _: None, measure=lambda *_: {}),
                      patch("sys.stderr", new_callable=io.StringIO) as errors,
                      self.assertRaises(SystemExit)):
                    score["main"]()
                self.assertIn("one panel across both roles", errors.getvalue())

    def test_second_listener_catches_a_false_alarm_without_relabeling_the_first(self):
        rows = [dict(score=i, candidate_score=-i, rating=a, second_rating=b)
                for i, (a, b) in enumerate([("FIRE", "FIRE"), ("GOOD", "FIRE"), ("FIRE", "BAD")])]
        report = score["listener_check"](rows, True)
        self.assertIn("1/3 exact, 1 shared FIRE, 2 split FIRE, 1 BAD from either", report)
        self.assertIn("top 1 found 0 FIRE and 1 BAD", report)
        self.assertIn("top 1 found 1 FIRE and 0 BAD", report)
        self.assertEqual(rows[-1]["rating"], "FIRE")
        rows[-1]["second_rating"] = ""
        self.assertEqual(score["listener_check"](rows, True), "2/3 rated twice, incomplete ratings")

    def test_independent_repeats_are_not_adjacent_or_extra_votes(self):
        for size in range(2, 10):
            rows = [dict(outgoing=str(i), incoming="b") for i in range(size)]
            for count in range(size + 1):
                chosen = score["independent_panel"](rows, random.Random(count), count)
                self.assertEqual(len(chosen), size + count)
                self.assertTrue(all(a != b for (_, a), (_, b) in zip(chosen, chosen[1:])))
        with self.assertRaises(ValueError):
            score["independent_panel"](rows, random.Random(1), -1)

    def test_variant_report_keeps_both_renders_even_when_the_score_picks_the_worse_one(self):
        rows = [dict(outgoing="a", incoming="b", queue_id=i//2, rating=rating, clip=str(i),
                     score=i, risk=1) for i, rating in enumerate(["FIRE", "BAD", "OK", "GOOD", "FIRE", ""])]
        result = score["variant_results"](rows)
        self.assertIn("2/3 rated fixed pairs, better 1, worse 1", result)
        self.assertIn("FIRE 1 to 0 (1 lost), BAD 0 to 1 (1 introduced)", result)
        self.assertIn("within-pair FIRE AUC 0.000 (1 pair)", result)
        self.assertIn("BAD risk AUC 0.500", result)
        self.assertIn("BAD ranked last 0.000 (1 pair)", result)
        self.assertNotIn("candidate", result)
        for row, value in zip(rows, [10, 2, 4, 4, 3, 5]):
            row["candidate_score"] = value
        with tempfile.TemporaryDirectory() as folder:
            manifest = Path(folder) / "trials.tsv"
            with manifest.open("w") as stream:
                writer = csv.DictWriter(stream, fieldnames=rows[0], delimiter="\t")
                writer.writeheader()
                writer.writerows(rows)
            with (patch("sys.argv", ["score", str(manifest), "--variants"]),
                  patch.dict(score["main"].__globals__, decode=lambda _: None, measure=lambda *_: {"score": 1, "risk": 1}),
                  patch("sys.stderr", new_callable=io.StringIO) as errors,
                  patch("sys.stdout", new_callable=io.StringIO) as output):
                score["main"]()
            self.assertIn("2/3 rated fixed pairs", errors.getvalue())
            self.assertIn("candidate higher grade ranked first 75.0% by ending", errors.getvalue())
            self.assertIn("within-pair FIRE AUC 1.000 (1 pair), BAD ranked last 1.000 (1 pair)", errors.getvalue())
            self.assertEqual([r["clip"] for r in csv.DictReader(io.StringIO(output.getvalue()), delimiter="\t")],
                             [r["clip"] for r in rows])

    def test_half_recall_counts_every_tie_and_does_not_claim_coverage_without_fire(self):
        rows = [dict(score=s, rating=r) for s, r in [(4, "FIRE"), (3, "FIRE"), (3, "BAD"), (1, "FIRE")]]
        self.assertEqual(score["half_recall"](rows[::-1], "score"), "3/4 clips with 1 BAD")
        self.assertEqual(score["half_recall"](rows[:2], "score"), "1/2 clips with 0 BAD")
        self.assertEqual(score["half_recall"](rows[2:3], "score"), "n/a")
        rows[-1]["rating"] = ""
        self.assertIn("incomplete", score["ranking_check"](rows))

    def test_screen_counts_misses_and_withholds_partial_results(self):
        estimate = score["fire_estimate"]
        self.assertAlmostEqual(estimate(0), .21129, places=4)
        self.assertLess(estimate(-.16), score["FIRE_FLOOR"])
        self.assertGreater(estimate(-.15), score["FIRE_FLOOR"])
        rows = [dict(fire_estimate=estimate(points), rating=grade)
                for points, grade in [(3, "BAD"), (2, "FIRE"), (-1, "FIRE")]]
        self.assertIn("kept 2/3, found 1 of 2 FIRE, 1 BAD", score["screening"](rows))
        rows[-1]["rating"] = ""
        self.assertEqual(score["screening"](rows), "FIRE screen kept 2/3")

    def test_calibration_counts_missed_fire_and_false_alarms(self):
        rows = [dict(fire_estimate=.2, rating="FIRE"), dict(fire_estimate=.6, rating="GOOD")]
        self.assertIn("expected 0.8 FIRE overall, Brier 0.5000", score["screening"](rows))

    def test_screen_controls_come_from_the_same_genre_and_ignore_ratings(self):
        rows = [dict(outgoing_genre=g, fire_estimate=x, rating="BAD")
                for g, x in [("beat", .21), ("beat", .2), ("rock", .1), ("jazz", .7), ("jazz", .1)]]
        panel = score["screen_panel"](rows, random.Random(3))
        self.assertCountEqual([(tag, r["outgoing_genre"]) for tag, r in panel],
                              [(tag, genre) for tag in ("control", "screen") for genre in ("beat", "jazz")])
        for r in rows:
            r["rating"] = "FIRE"
        self.assertEqual(panel, score["screen_panel"](rows, random.Random(3)))
        with self.assertRaisesRegex(ValueError, "both sides"):
            score["screen_panel"](rows[2:4], random.Random(3))

    def test_unrated_winner_excludes_the_whole_queue(self):
        ranked = [dict(outgoing=a, rating=r, score=1, risk=0) for a, r in
                  [("a", ""), ("a", "FIRE"), ("a", "OK"), ("b", "GOOD"), ("b", "FIRE")]]
        self.assertIsNone(score["decisions"](ranked[:3]))
        self.assertIn("selected 0/1 available FIRE", score["decisions"](ranked))

    def test_genre_checks_count_informative_queues_once_and_leave_ties_neutral(self):
        def row(genre, song, rating, points):
            return dict(outgoing_genre=genre, outgoing=song, rating=rating, score=points, risk=-points)

        rows = [row("rock", "a", "FIRE", 3), row("rock", "a", "OK", 2),
                row("rock", "a", "BAD", 1), row("rock", "b", "GOOD", 1),
                row("rock", "b", "FIRE", 1), row("rock", "c", "FIRE", 1),
                row("rock", "c", "FIRE", 0), row("soul", "d", "", 4),
                row("soul", "d", "FIRE", 1)]
        rock, soul = score["genre_decisions"](rows)
        self.assertIn("3 fully rated queues", rock)
        self.assertIn("FIRE AUC 0.750 (2 queues)", rock)
        self.assertIn("BAD risk AUC 1.000 (1 queue)", rock)
        self.assertIn("no fully rated queues", soul)

    def test_a_draw_cannot_mix_outgoing_songs_or_genre_labels(self):
        for column, rows, error in [
            ("outgoing_genre", "a\tb\ta.wav\trock\na\tc\tb.wav\tsoul", "same outgoing_genre"),
            ("queue_id", "a\tb\ta.wav\t1\nb\tc\tb.wav\t1", "single outgoing song"),
            ("queue_id", "a\tb\ta.wav\t ", "nonempty ID"),
        ]:
            with self.subTest(rows=rows), tempfile.TemporaryDirectory() as folder:
                manifest = Path(folder) / "list.tsv"
                manifest.write_text(f"outgoing\tincoming\tclip\t{column}\n{rows}\n")
                with (patch("sys.argv", ["score", str(manifest)]),
                      patch.dict(score["main"].__globals__, decode=lambda _: None, measure=lambda *_: {}),
                      patch("sys.stderr", new_callable=io.StringIO) as errors,
                      self.assertRaises(SystemExit)):
                    score["main"]()
                self.assertIn(error, errors.getvalue())

    def test_unrated_top_pick_cannot_be_replaced_by_a_rated_standout(self):
        with tempfile.TemporaryDirectory() as folder:
            manifest = Path(folder) / "list.tsv"
            manifest.write_text("outgoing\tincoming\tclip\trating\n"
                                "a\tb\ta.wav\t\na\tc\tb.wav\tFIRE\n")
            with (patch("sys.argv", ["score", str(manifest)]),
                  patch.dict(score["main"].__globals__, decode=lambda p: p.stem,
                             measure=lambda x, _: dict(score=2 if x == "a" else 1)),
                  patch("sys.stdout", new_callable=io.StringIO),
                  patch("sys.stderr", new_callable=io.StringIO) as errors):
                score["main"]()
            self.assertIn("1/2 rated pairs", errors.getvalue())
            self.assertNotIn("top 1 found", errors.getvalue())

    def test_recurrence_requires_rhythm_on_the_new_deck(self):
        clock = np.zeros(57)
        clock[50 - 29] = 1.0
        bands = np.ones((2000, 8))
        self.assertEqual(score["groove"](bands, clock), 0)
        # 120 BPM. A low accent every two beats and a four-beat riff.
        bands[::100, 0] = 100
        bands[::200, 3] = 60
        bands[40::200, 4] = 40
        self.assertGreater(score["groove"](bands, clock), 4)
        self.assertEqual(score["groove"](bands, clock * 0), 0)
        bands[1000:] = 1
        self.assertEqual(score["groove"](bands, clock), 0)

    def test_recurrence_allows_a_small_timing_difference_but_rejects_a_wrong_period(self):
        pulses = np.zeros((1200, 2))
        pulses[::105, 0] = 1
        self.assertGreater(score["recurrence"](pulses, 20), .99)
        self.assertLess(score["recurrence"](pulses, 15), .1)
        self.assertIsNone(score["recurrence"](pulses[:100], 20))

    def test_level_loss_before_and_after_a_handoff_uses_the_render_clock(self):
        for offset in (-2, 1):
            audio = np.full(15 * RATE, .2)
            audio[(7 + offset) * RATE:] *= .25
            for gain in (1, .02):
                row = score["measure"](audio * gain, 7)
                self.assertAlmostEqual(row["fall_db"], 12.0412, places=4)
                self.assertLessEqual(abs(row["fall_ms"] - 1000 * offset), 200)
                self.assertEqual(row["rise_db"], 0)
        audio[:] = .1
        audio[7 * RATE:7 * RATE + RATE // 5] = .001
        self.assertEqual(score["measure"](audio, 7)["fall_db"], 0)

    def test_arrival_after_silence_in_a_fade_is_measured_on_the_render_clock(self):
        audio = np.full(15 * RATE, .1)
        audio[8 * RATE:] *= 4
        for gain in (1, .02):
            row = score["measure"](audio * gain, 7)
            self.assertAlmostEqual(row["rise_db"], 12.0412, places=4)
            self.assertLessEqual(abs(row["rise_ms"] - 1000), 200)
        audio[8 * RATE:] = .1
        audio[8 * RATE:8 * RATE + RATE // 5] = .9
        self.assertEqual(score["sustained_rise"](audio), (0., 0))
        audio[12 * RATE:] = .9
        self.assertEqual(score["sustained_rise"](audio), (0., 0))

    def test_hidden_track_pause_can_end_before_the_scoring_window(self):
        audio = np.ones(40 * RATE)
        audio[2 * RATE:14 * RATE] = 0.0001
        audio[20 * RATE:22 * RATE] = 0.01
        for gain in (0.001, 1.0):
            row = score["measure"](audio * gain, 26)
            self.assertEqual((row["quiet_ms"], row["quiet_start_ms"]), (12000, -24000))
        audio[:14 * RATE] = 1.
        self.assertEqual(score["silence_run"](audio, 26 * RATE), (0, 0))
        audio[:3 * RATE] = 0.
        audio[35 * RATE:] = 0.
        self.assertEqual(score["silence_run"](audio, 26 * RATE), (5000, 9000))
        audio[0] = np.nan
        with self.assertRaisesRegex(ValueError, "invalid"):
            score["measure"](audio, 26)

    def test_late_exit_goes_past_the_score_window_and_needs_the_solo_deck(self):
        audio = np.ones(42 * RATE)
        audio[40 * RATE:] *= .5
        self.assertAlmostEqual(score["exit_drop"](audio, 40), 6.0206, places=4)
        self.assertAlmostEqual(score["exit_drop"](audio * .01, 40), 6.0206, places=4)
        for t in (40.1, 42, .2, float("nan")):
            with self.assertRaisesRegex(ValueError, "exit_s"):
                score["exit_drop"](audio, t)

    def test_elastic_alignment_excludes_the_query_and_tolerates_a_missed_attack(self):
        frames = np.eye(100)
        queries = frames[None, :30].copy()
        match = score["phrase_matches"]
        self.assertAlmostEqual(match(queries, frames, [0])[0], 0)
        frames[50:65] = frames[:15]
        frames[66:81] = frames[15:30]
        self.assertAlmostEqual(match(queries, frames, [0])[0], 1 - .1 / 30)
        self.assertLess(match(queries[:, ::-1], frames, [0])[0], .1)

    def test_risk_uses_the_arrival_and_does_not_reward_silence(self):
        rng = np.random.default_rng(42)
        before = rng.normal(size=8 * RATE)
        pattern = rng.normal(size=2 * RATE)
        repeated = np.tile(pattern, 4)
        shuffled = rng.permutation(repeated.reshape(-1, RATE // 5)).ravel()
        measure = score["measure"]
        good = measure(np.r_[before, repeated])
        loose = measure(np.r_[before, shuffled])
        quiet = measure(np.r_[before, before * 0])
        self.assertLess(good["risk"], loose["risk"])
        self.assertAlmostEqual(quiet["risk"], 0, places=5)
        self.assertLess(good["risk"], quiet["risk"])
        self.assertTrue(np.isfinite(measure(before.repeat(3)[:12 * RATE])["risk"]))

    def test_position_and_playback_volume_do_not_change_the_rank(self):
        t = np.arange(20 * RATE) / RATE
        x = np.sin(2 * np.pi * 73 * t) * (t % .5 < .12) + .1 * np.sin(2 * np.pi * 3000 * t)
        measure = score["measure"]
        expected = measure(x)
        actual = measure(np.pad(x * .01, (RATE * 2, 0)), 12)
        self.assertEqual((actual["quiet_ms"], actual["quiet_start_ms"]), (2000, -12000))
        self.assertEqual((expected["quiet_ms"], expected["quiet_start_ms"]), (0, 0))
        for key in expected.keys() - {"quiet_ms", "quiet_start_ms"}:
            self.assertAlmostEqual(actual[key], expected[key], places=5)

    def test_attack_timing_uses_the_render_clock_and_reports_missing_evidence(self):
        beats = np.cumsum(np.linspace(.5, .42, 16))
        audio = np.zeros(9 * RATE)
        for t in beats:
            audio[round((t + .035) * RATE)] = 1.
        timing = score["beat_errors"](audio, beats)
        self.assertEqual((timing["attacks"], timing["expected"]), (16, 16))
        self.assertAlmostEqual(timing["offset_ms"], 35, delta=6)
        self.assertAlmostEqual(timing["p90_ms"], 35, delta=6)
        offbeat = score["beat_errors"](audio, beats + .17)
        self.assertEqual((offbeat["attacks"], offbeat["offset_ms"], offbeat["p90_ms"]), (0, "", ""))
        audio[2 * RATE:] = 0
        self.assertEqual(score["beat_errors"](audio, beats)["offset_ms"], "")
        for invalid in ([0., .2, .4, .6], [1., 2., 2., 4.], [1., 2., 3., float("nan")]):
            with self.assertRaises(ValueError):
                score["beat_errors"](audio, invalid)

    def test_isolated_decks_expose_a_quiet_drifting_attack(self):
        beats = np.cumsum(np.linspace(.5, .42, 16))
        rng = np.random.default_rng(44)
        old, new = rng.normal(0., .0002, (2, 9 * RATE))
        old[np.rint(beats * RATE).astype(int)] += 1.
        delay = .04 + .008 * (beats - beats[0])
        new[np.rint((beats + delay) * RATE).astype(int)] += .05
        # A combined render sees the dominant deck almost exactly on time.
        self.assertLess(score["beat_errors"](old + new, beats)["p90_ms"], 10)
        for a, b, sign in ((old, new, 1), (new, old, -1)):
            timing = score["deck_errors"](a, b, beats)
            self.assertEqual(timing["paired_attacks"], len(beats))
            self.assertAlmostEqual(timing["deck_offset_ms"], sign * np.median(delay) * 1000, delta=5)
            self.assertAlmostEqual(timing["deck_p90_ms"], np.percentile(delay, 90) * 1000, delta=5)
            self.assertAlmostEqual(timing["deck_drift_ms_s"], sign * 8, delta=1)

    def test_sparse_attacks_keep_their_beat_index_and_need_coverage(self):
        beats = np.arange(.5, 8.5, .5)
        old, new = np.zeros((2, 9 * RATE))
        old[np.rint(beats * RATE).astype(int)] = 1.
        new[np.rint((beats[::2] + .065) * RATE).astype(int)] = .8
        timing = score["deck_errors"](old, new, beats)
        self.assertEqual(timing["paired_attacks"], 8)
        self.assertAlmostEqual(timing["deck_offset_ms"], 65, delta=5)
        self.assertAlmostEqual(timing["deck_drift_ms_s"], 0, delta=.01)
        early = old.copy()
        early[round(4.25 * RATE):] = 0
        short = score["deck_errors"](old, early, beats)
        self.assertEqual(short["deck_offset_ms"], 0)
        self.assertEqual(short["deck_drift_ms_s"], "")
        new[0:RATE] = 0
        sparse = score["deck_errors"](old, new, beats)
        self.assertEqual(sparse, dict(paired_attacks=7, deck_offset_ms="", deck_p90_ms="", deck_drift_ms_s=""))
        for invalid in [old[:-1], np.full_like(old, np.nan)]:
            with self.assertRaises(ValueError):
                score["deck_errors"](old, invalid, beats)

    def test_swing_noise_and_double_hits_cannot_confirm_timing(self):
        beats = np.arange(.5, 8.5, .5)
        old = np.zeros(9 * RATE)
        old[np.rint(beats * RATE).astype(int)] = 1.
        swing = old.copy()
        swing[np.rint(beats[::2] * RATE).astype(int)] = 0.
        swing[np.rint((beats[::2] + .075) * RATE).astype(int)] = 1.
        double = old + .8 * np.roll(old, round(.05 * RATE))
        for incoming in [double, swing, np.random.default_rng(2).normal(size=len(old)), np.zeros_like(old)]:
            timing = score["deck_errors"](old, incoming, beats)
            for key in ("deck_offset_ms", "deck_p90_ms", "deck_drift_ms_s"):
                self.assertEqual(timing[key], "")

    def test_fast_grid_excludes_the_offbeat(self):
        beats = np.linspace(.2, 1.8, 9)
        old = np.zeros(2 * RATE)
        old[np.rint(beats * RATE).astype(int)] = 1.
        offbeat = np.roll(old, RATE // 10)
        self.assertEqual(score["deck_errors"](old, offbeat, beats)["paired_attacks"], 0)
        self.assertEqual(score["deck_errors"](old, old, beats)["paired_attacks"], len(beats))

    def test_optional_solo_renders_share_the_manifest_clock(self):
        with tempfile.TemporaryDirectory() as folder:
            manifest = Path(folder) / "panel.tsv"
            beats = np.arange(1, 13, .5)
            old = np.zeros(14 * RATE, dtype="<i2")
            old[np.rint(beats * RATE).astype(int)] = 10000
            new = np.roll(old, round(.06 * RATE))
            for name, audio in [("old", old), ("new", new), ("mix", old + new)]:
                with wave.open(str(manifest.with_name(name + ".wav")), "wb") as stream:
                    stream.setparams((1, 2, RATE, 0, "NONE", ""))
                    stream.writeframes(audio.tobytes())
            times = " ".join(map(str, beats))
            header = "outgoing\tincoming\tclip\tbeats_s\tout_solo\tin_solo\n"
            trial = f"A\tB\tmix.wav\t{times}\told.wav\tnew.wav\n"
            manifest.write_text(header + "C\tD\tmix.wav\t\t\t\n" + trial)
            with (patch("sys.argv", ["score", str(manifest)]), patch("sys.stdout", new_callable=io.StringIO) as out,
                  patch("sys.stderr", new_callable=io.StringIO)):
                score["main"]()
            rows = {r["outgoing"]: r for r in csv.DictReader(io.StringIO(out.getvalue()), delimiter="\t")}
            self.assertEqual(rows["C"]["paired_attacks"], "")
            self.assertEqual(int(rows["A"]["paired_attacks"]), len(beats))
            self.assertEqual(rows["A"]["score"], rows["C"]["score"])
            self.assertAlmostEqual(float(rows["A"]["deck_offset_ms"]), 60, delta=5)
            manifest.write_text(header + trial.replace("new.wav", ""))
            with patch("sys.argv", ["score", str(manifest)]), patch("sys.stderr", new_callable=io.StringIO) as err:
                with self.assertRaises(SystemExit):
                    score["main"]()
            self.assertIn("out_solo, in_solo and beats_s", err.getvalue())

    def test_a_short_dry_restart_is_located_even_in_a_good_average(self):
        t = np.arange(14 * RATE) / RATE
        bed = .4 * np.sin(2 * np.pi * 83 * t)
        # One dry beat comes back for a 20 ms fade during a steady groove.
        at = 7 * RATE + round(.017 * RATE)
        restart = bed.copy()
        restart[at:at + RATE // 50] += .35 * np.linspace(1., 0., RATE // 50)
        self.assertLess(score["measure"](bed)["spike_db"], 1.)
        detected = score["measure"](restart)
        self.assertGreater(detected["spike_db"], 15.)
        self.assertLessEqual(abs(detected["spike_ms"] - 17), 1)
        # A continuing high-frequency layer has no isolated edge.
        sustained = bed + .06 * np.sin(2 * np.pi * 3000 * t)
        self.assertLess(score["measure"](sustained)["spike_db"], 1.)

    def test_unknown_audio_cannot_earn_a_score(self):
        measure = score["measure"]
        for audio, at in [(np.ones(11 * RATE), None), (np.zeros(12 * RATE), None),
                          (np.full(12 * RATE, np.nan), None), (np.ones(20 * RATE), 4),
                          (np.ones(20 * RATE), float("nan"))]:
            with self.assertRaises(ValueError):
                measure(audio, at)

    def test_local_clip_with_spaces_and_a_corrupt_clip(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "a mix.wav"
            with wave.open(str(path), "wb") as stream:
                stream.setparams((1, 2, RATE, 0, "NONE", ""))
                stream.writeframes(np.zeros(RATE, dtype="<i2").tobytes())
            self.assertEqual(len(score["decode"](path)), RATE)
            path.write_bytes(b"not audio")
            with self.assertRaises(ValueError):
                score["decode"](path)

    def test_blind_panel_is_reproducible_without_copying_or_replacing_clips(self):
        with tempfile.TemporaryDirectory() as folder:
            base = Path(folder)
            ranked = []
            for i in range(20):
                clip = f"clip {i}.wav"
                (base / clip).touch()
                ranked.append(dict(outgoing=str(i), incoming="b", clip=clip))
            for name in ("one", "two"):
                score["blind_panel"](ranked, base / name, base, 42)
            with self.assertRaises(FileExistsError):
                score["blind_panel"](ranked, base / "one", base, 0)
            key = base / "one" / "key.tsv"
            self.assertEqual(key.read_bytes(), (base / "two" / "key.tsv").read_bytes())
            with key.open() as stream:
                rows = list(csv.DictReader(stream, delimiter="\t"))
            self.assertEqual(len(rows), 4)
            self.assertEqual({r["outgoing"] for r in rows if r["group"] == "top"}, {"0", "1"})
            self.assertEqual(len({r["outgoing"] for r in rows}), 4)
            for row in rows:
                link = key.parent / row["clip"]
                self.assertTrue(link.is_symlink() and link.is_file())
                self.assertTrue(link.samefile(base / f"clip {row['outgoing']}.wav"))
                self.assertEqual(row["rating"], "")

    def test_discovery_avoids_reusing_a_song_in_either_role(self):
        rows = [dict(outgoing=a, incoming=b, clip=f"{a}-{b}.wav")
                for a, b in [("a", "b"), ("b", "c"), ("d", "a"), ("c", "d")]]
        rows += [dict(outgoing="a", incoming=str(i), clip=f"{i}.wav") for i in range(16)]
        with tempfile.TemporaryDirectory() as folder:
            base = Path(folder)
            score["blind_panel"](rows, base / "panel", base, 1, diverse=True)
            with (base / "panel" / "key.tsv").open() as key:
                panel = list(csv.DictReader(key, delimiter="\t"))
            self.assertEqual(len(panel), 4)
            self.assertEqual({r["outgoing"] for r in panel if r["group"] == "discovery"}, {"a", "c"})
            self.assertEqual(len({(r["outgoing"], r["incoming"]) for r in panel}), 4)

    def test_discovery_keeps_the_budget_when_the_only_new_song_scores_poorly(self):
        rows = [dict(outgoing="a", incoming=str(i), rating="OK") for i in range(20)]
        rows[7] = dict(outgoing="b", incoming="c", rating="FIRE")
        picks, rest = score["discoveries"](rows)
        self.assertEqual(picks, rows[:2])
        self.assertEqual(rest, rows[2:])

    def test_variants_get_one_vote_and_labels_cannot_choose_the_winner(self):
        def row(a, b, points, label):
            return dict(outgoing=a, incoming=b, score=points, rating=label)

        rows = [row("a", "b", 1, "FIRE"), row("a", "b", 2, "OK"),
                row("b", "a", 2, "FIRE"), row("a", "c", 1, "BAD")]
        queue = list(score["shortlist"](rows))
        self.assertEqual(queue, rows[1:])
        self.assertEqual(score["auc"](queue, "score", "FIRE"), "0.750")
        self.assertEqual(score["auc"](queue, "score", "GOOD"), "n/a")


if __name__ == "__main__":
    unittest.main()
