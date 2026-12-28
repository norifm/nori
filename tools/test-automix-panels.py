#!/usr/bin/env python3
"""Check queue generation using only temporary, synthetic catalog data."""
from collections import defaultdict
import csv
import io
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("automix-panels.py")
HEADER = "song_id\tartist\ttitle\tgenre\n"


def tracks(genres):
    return "".join(f"{i}\tArtist {i}\tSong {i}\t{g}\n" for i, g in enumerate(genres))


class Panels(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def call(self, body, *args, error=False):
        catalog = self.root / "songs.tsv"
        catalog.write_text(HEADER + body)
        result = subprocess.run([sys.executable, SCRIPT, catalog, *args], capture_output=True, text=True)
        if error:
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, "")
            self.assertNotIn("Traceback", result.stderr)
            return result.stderr
        self.assertEqual(result.returncode, 0, result.stderr)
        rows = list(csv.DictReader(io.StringIO(result.stdout), delimiter="\t"))
        queues = defaultdict(list)
        for row in rows:
            queues[row["queue_id"]].append(row)
        ids = []
        for group in queues.values():
            self.assertEqual(len({(r["panel"], r["outgoing"]) for r in group}), 1)
            ids.append(group[0]["outgoing"])
            ids.extend(r["incoming"] for r in group)
        self.assertEqual(len(ids), len(set(ids)))
        return rows, result.stderr

    def test_seed_replays_two_disjoint_panels(self):
        body = tracks(["rock", "rap", "pop"] * 80)
        args = ["--queues", "30", "--panels", "2"]
        rows, log = self.call(body, *args)
        seed = log.splitlines()[0].removeprefix("seed=")
        self.assertEqual(rows, self.call(body, *args, "--seed", seed)[0])
        self.assertNotEqual(rows, self.call(body, *args, "--seed", str(int(seed) + 1))[0])
        self.assertEqual({r["panel"] for r in rows}, {"1", "2"})
        self.assertEqual(len(rows), 180)
        for i in range(0, len(rows), 3):
            self.assertEqual(len({r["queue_id"] for r in rows[i:i + 3]}), 1)
            self.assertEqual(rows[i]["sampling"], "random")

    def test_prior_catalogs_exclude_ids_artists_and_normalized_titles(self):
        first, second = self.root / "prior.tsv", self.root / "older.tsv"
        first.write_text(HEADER + "a\tＢand-A\tX\tRock\n")
        second.write_text(HEADER + "z\tOther\tDon’t Stop!\tPop\n")
        body = ("a\tNew\tOther title\tJazz\nb\tband a\tDifferent\tPop\n"
                "c\tAnother\tDON'T STOP\tRock\n" + tracks(["pop"] * 4))
        rows, log = self.call(body, "--exclude", first, "--exclude", second, "--queues", "1", "--panels", "1")
        self.assertTrue(all(r[k].isdigit() for r in rows for k in ("outgoing", "incoming")))
        self.assertIn("3 excluded", log)

    def test_artist_with_a_shared_title_can_contribute_a_different_song(self):
        body = ("a\tBand A\tShared\tJazz\nb\tBand A\tB-side\tJazz\n"
                "c\tBand B\tSHARED!\tPop\n" + tracks(["rap", "pop"]) + tracks(["rap"]))
        rows, log = self.call(body, "--queues", "1", "--panels", "1", "--seed", "1")
        self.assertEqual({r[k] for r in rows for k in ("outgoing", "incoming")}, {"0", "1", "b", "c"})
        self.assertIn("1 duplicate", log)
        self.assertIn("1 repeated", log)

    def test_broad_uses_rare_genres_before_repeating(self):
        rows, _ = self.call(tracks(["pop"] * 7 + ["jazz", "rap"]), "--queues", "3", "--panels", "1",
                            "--choices", "2", "--sampling", "broad")
        self.assertEqual([r["outgoing_genre"] for r in rows].count("jazz"), 2)
        self.assertEqual({r["outgoing_genre"] for r in rows}, {"pop", "jazz", "rap"})
        self.assertEqual(len(rows), 6)

    def test_stress_preserves_one_match_and_two_cross_genre_choices(self):
        rows, _ = self.call(tracks(["pop"] * 8 + ["jazz"] * 5 + ["rap", "folk", "rock"]),
                            "--queues", "2", "--sampling", "stress", "--seed", "42")
        self.assertEqual(len(rows), 12)
        for i in range(0, len(rows), 3):
            self.assertEqual(sum(r["outgoing_genre"] == r["incoming_genre"] for r in rows[i:i + 3]), 1)

    def test_no_partial_output_or_substitutes(self):
        for body, reason in [
            ("", "no songs"),
            ("1\tartist\ttitle\n", "columns"),
            ("1\t\tsong\trap\n", "missing"),
            (tracks(["a"]) + tracks(["b"]), "conflicting"),
            (tracks(["rock"] * 7), "short by 1"),
            (tracks(["rock"] * 8), "too few cross-genre"),
            (tracks("abcdefgh"), "same-genre pairs"),
        ]:
            with self.subTest(reason=reason):
                log = self.call(body, "--queues", "1", "--sampling", "stress", error=True)
                self.assertIn(reason, log)


if __name__ == "__main__":
    unittest.main()
