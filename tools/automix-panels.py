#!/usr/bin/env python3
"""Draw disjoint listening queues from local song_id, artist, title, genre TSVs.

Write a TSV to stdout. Add clip paths after rendering for automix-score.py.
Repeat --exclude for earlier catalogs. IDs are opaque. Artist and title
comparisons ignore case, punctuation and spacing. Keep the seed and the
original input files in order to reproduce a draw.
"""
import argparse
from collections import Counter, defaultdict, namedtuple
import csv
from pathlib import Path
import random
import secrets
import sys
import unicodedata


Song = namedtuple("Song", "song_id artist title genre")


def key(value):
    return "".join(c for c in unicodedata.normalize("NFKC", value).casefold() if c.isalnum())


def catalog(path):
    songs = {}
    duplicates = 0
    with path.open(encoding="utf-8-sig", newline="") as stream:
        reader = csv.DictReader(stream, delimiter="\t", strict=True)
        header = reader.fieldnames or []
        if not set(Song._fields).issubset(header) or len(set(header)) != len(header):
            raise ValueError(f"{path} needs unique columns including song_id, artist, title and genre")
        for row in reader:
            if None in row or None in row.values():
                raise ValueError(f"{path}:{reader.line_num} wrong number of columns")
            song_id, artist, title, genre = (row[k].strip() for k in Song._fields)
            song = Song(song_id, key(artist), key(title), genre)
            if not all(song):
                raise ValueError(f"{path}:{reader.line_num} missing song ID, artist, title or genre")
            if song_id in songs:
                if songs[song_id] != song:
                    raise ValueError(f"{path}:{reader.line_num} conflicting song_id {song_id}")
                duplicates += 1
            songs[song_id] = song
    if not songs:
        raise ValueError(f"{path} has no songs")
    print(f"{path}: {len(songs)} songs, {duplicates} duplicate rows", file=sys.stderr)
    return list(songs.values())


def independent(songs, rng):
    # Match artists to titles. If two artists share a title, try another
    # track by the first artist before losing the second artist entirely.
    rng.shuffle(songs)
    by_artist = defaultdict(list)
    for song in songs:
        by_artist[song.artist].append(song)
    chosen = {}

    def assign(artist, seen):
        for song in by_artist[artist]:
            if song.title in seen:
                continue
            seen.add(song.title)
            old = chosen.get(song.title)
            if old is None or assign(old.artist, seen):
                chosen[song.title] = song
                return True
        return False

    for artist in by_artist:
        assign(artist, set())
    pool = list(chosen.values())
    rng.shuffle(pool)
    return pool


def draw(pool, count, choices, sampling, rng):
    if sampling == "random":
        return [[pool.pop() for _ in range(choices + 1)] for _ in range(count)]
    groups = defaultdict(list)
    for song in pool:
        groups[song.genre.casefold()].append(song)
    if sampling == "broad":
        # Spread outgoing songs across genres before drawing alternatives.
        outgoing = []
        while len(outgoing) < count:
            genres = [g for g in groups if groups[g]]
            rng.shuffle(genres)
            outgoing.extend(groups[g].pop() for g in genres[:count - len(outgoing)])
        rest = [song for group in groups.values() for song in group]
        rng.shuffle(rest)
        return [[song] + [rest.pop() for _ in range(choices)] for song in outgoing]

    # Reserve one same-genre pair per queue. Each remaining track can
    # only fill a cross-genre slot in a queue of a different genre.
    cross = choices - 1
    slots = Counter()
    pairs = []

    def cost(g):
        # Minimize lost cross-genre options, then spread the outgoing genres.
        tracks = len(groups[g])
        room = count * cross - slots[g]
        return min(tracks, room) - min(tracks - 2, room - cross), slots[g]

    for _ in range(count):
        available = [g for g in groups if len(groups[g]) >= 2]
        if not available:
            raise ValueError(f"only {len(pairs)} of {count} same-genre pairs available")
        rng.shuffle(available)
        genre = min(available, key=cost)
        pairs.append((genre, groups[genre].pop(), groups[genre].pop()))
        slots[genre] += cross
    queues = []
    for genre, out, same in pairs:
        incoming = [same]
        for _ in range(cross):
            # Use the genre with the most tracks relative to its remaining
            # slots. Other queues of this genre cannot take those tracks.
            other = max((g for g in groups if g != genre and groups[g]),
                        key=lambda g: len(groups[g]) + slots[g], default=None)
            if other is None:
                raise ValueError(f"too few cross-genre tracks for {count} stress queues")
            incoming.append(groups[other].pop())
            slots[genre] -= 1
        rng.shuffle(incoming)
        queues.append([out] + incoming)
    rng.shuffle(queues)
    return queues


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("catalog", type=Path)
    parser.add_argument("--exclude", action="append", type=Path, default=[], metavar="CATALOG")
    parser.add_argument("--panels", type=int, default=2)
    parser.add_argument("--queues", type=int, required=True, help="queues per panel")
    parser.add_argument("--choices", type=int, default=3, help="alternatives per queue (default 3)")
    parser.add_argument("--sampling", choices=("random", "broad", "stress"), default="random",
                        help="random, spread outgoing genres, or one same-genre choice and the rest cross-genre")
    parser.add_argument("--seed", type=int)
    args = parser.parse_args()
    if min(args.panels, args.queues, args.choices) <= 0 or (args.sampling == "stress" and args.choices < 2):
        parser.error("use positive counts and at least two choices for stress sampling")
    seed = args.seed if args.seed is not None else secrets.randbits(64)
    print(f"seed={seed}", file=sys.stderr)
    rng = random.Random(seed)
    count = args.panels * args.queues
    needed = count * (args.choices + 1)
    try:
        prior = [song for path in args.exclude for song in catalog(path)]
        ids, artists, titles = ({getattr(song, field) for song in prior} for field in ("song_id", "artist", "title"))
        songs = catalog(args.catalog)
        eligible = [s for s in songs if s.song_id not in ids and s.artist not in artists and s.title not in titles]
        pool = independent(eligible, rng)
        print(f"{len(songs) - len(eligible)} excluded by prior catalogs, "
              f"{len(eligible) - len(pool)} repeated artists or titles, {len(pool)} independent songs", file=sys.stderr)
        if len(pool) < needed:
            raise ValueError(f"need {needed} songs for {count} queues, short by {needed - len(pool)}")
        unused = len(pool) - needed
        queues = draw(pool, count, args.choices, args.sampling, rng)
    except (OSError, ValueError, csv.Error) as error:
        parser.error(str(error))

    writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    writer.writerow(["panel", "queue_id", "outgoing", "incoming", "outgoing_genre", "incoming_genre", "sampling"])
    for i, (out, *incoming) in enumerate(queues):
        panel, number = divmod(i, args.queues)
        for song in incoming:
            writer.writerow([panel + 1, f"{panel + 1}-{number + 1}", out.song_id, song.song_id,
                             out.genre, song.genre, args.sampling])
    print(f"{args.panels} panels, {count} queues, {count * args.choices} pairs, {needed} songs, {unused} unused", file=sys.stderr)


if __name__ == "__main__":
    main()
