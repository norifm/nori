# Where to change songs in AutoMix

A singer can start before the first downbeat. Starting the next song on that beat
can cut the first syllable. Starting it a bar earlier can put two singers in front
at once. Test the cue, the pitch and the levels together.

## What DJs do

[Kim and colleagues](https://arxiv.org/abs/2008.10267) aligned 20,765 transitions
to the original recordings. In their dance music sample, transitions often lasted
32, 64 or 128 beats. This supports looking for whole phrases. A pickup still needs
room before the first beat of the phrase.

[Apple Music](https://www.apple.com/newsroom/2025/06/apple-elevates-the-iphone-experience-with-ios-26/)
uses time stretching and beat matching. The
[djay manual](https://help.algoriddim.com/user-manual/djay-pro-mac/settings/automix)
also distinguishes a marker near a section from the way the two tempos meet.
In nori the cue can move earlier while both songs still reach the downbeat
together.

A clean beat match can still be a bad transition. In
[Bittner and colleagues' listening test](https://archives.ismir.net/ismir2017/paper/000086.pdf),
listeners flagged beats out of time in 15.22% of pairs. They flagged transitions
in the middle of vocals in 6.52% (table 3). In a [study of drum and bass](https://doi.org/10.1186/s13636-018-0134-8),
checking the bars that would play together caught 69.3% of vocal clashes. It also
ruled out 16.5% of clean transitions. A guitar can look like a voice. AutoMix uses
the voice estimate to rank the options and checks the level of each bar.

In the [DJustify preprint](https://arxiv.org/abs/2610.33434), 103 listeners rated
transitions across 12 pop pairs. Changing the cue selector alone took the mean score
from 5.6 to 4.8 out of 10. The human DJ scored 6.7 (figure 2). The small sample
limits how far the result travels. It gives a reason to compare cues with the
same songs in the same order and to check what the mixer plays.

[Kim, Yang and Nam](https://mac.kaist.ac.kr/pubs/KimYangNam-dafx2022.pdf) found
that real mixes held their energy through the transition better than the synthetic
ones they tested. A fader alone missed changes in the middle and high bands.
[Spotify's playlist editor](https://support.spotify.com/us/article/mixed-playlists/)
lets the DJ change volume and EQ separately. In nori a bass swap can wait for
the first kick while the other bands come in earlier.

[MoSaikBox](https://repositum.tuwien.at/handle/20.500.12708/212628) uses separate
voice and instrument tracks. That gives a DJ control over a singer even when
another instrument plays the same notes. The mobile player has a stereo mix.
Turning down the voice band also turns down instruments in that band. Leave
space between the lines first. Measuring the battery cost of separating the
tracks on a phone would be a separate experiment.

## Check a set of recordings

Use the [JamendoLyrics MultiLang annotations](https://huggingface.co/datasets/jamendolyrics/jamendolyrics)
by [Durand, Stoller and Ewert](https://arxiv.org/abs/2306.07744). The test below
uses revision `de188c963fd4539bc769b3feb83582e5a9595e36`. Read the license of
each recording before using it. Keep the recordings outside the repository.

1. For each recording, decode the whole song to 22,050 Hz stereo PCM.
   Use `ffmpeg -i song.mp3 -ac 2 -ar 22050 -f s16le song.s16`.
2. Make a text file with one song per line. Put its PCM path first, then one
   `start-end` pair per word in milliseconds. Separate fields with spaces.
   A line can look like `/tmp/song.s16 1040-1200 1280-1450 2300-2810`.
3. Run both passes from the repository root.

```sh
cargo run -j2 -p nori-player --example automix_words < songs.txt > measured.tsv
cargo run -j2 -p nori-player --example automix_words -- --lyrics < songs.txt > timed.tsv
```

The example plans every ordered pair in both styles at each style's tempo and
length limits. It uses the classical beat tracker. The first pass keeps every word
time out of the planner. The second gives it the first and last times, as
nori does for lyrics that fit the recording. Both passes score against the same
word times.

| Column | Meaning |
| --- | --- |
| `out`, `in` | Song numbers in the input file, starting at zero |
| `late_ms` | How far the incoming cue falls past the first word |
| `early_ms` | How far the outgoing audio ends before the last word ends |
| `shift_ms` | How far the return to recorded pitch extends past the first word |
| `competing_ms` | Time when the two singers could compete |

The first three measurements use each deck's clock. A cue can include a word
that the fade makes too quiet to hear. The last measurement probes the mixer
with tones at 500, 1,000 and 2,000 Hz every 50 ms, as in the synthetic tests.
It counts a clash when both singers have a word in progress and both decks pass
the voice band above −20 dB. Their levels must be within 10 dB of each other.

## Results on 22 songs

For this run, take the rows of `metadata.jsonl` in file order and skip those
with `NC` in `license_type`. The 22 songs give 462 ordered pairs. Each pass
covers 924 transitions across the DJ and Smooth styles. The baseline uses
the planner from [#152](https://github.com/norifm/nori/pull/152) after bringing
it up to date with master, before the changes to cues, pitch and vocal overlap.

| Measure | Audio before | Audio after | With lyrics before | With lyrics after |
| --- | ---: | ---: | ---: | ---: |
| Time with competing vocals | 109.25 s | 56.30 s | 132.55 s | 16.75 s |
| Transitions with competing vocals | 84 | 52 | 121 | 23 |
| Starts over 250 ms past the first word | 2 | 0 | 9 | 0 |
| Ends over 250 ms before the last word ends | 99 | 85 | 28 | 24 |
| Pitch still changing at the first word | 18 | 0 | 19 | 0 |
| Beat matches, including layered mixes | 140 | 129 | 146 | 142 |

With audio alone, competing time fell in 59 transitions, rose in 14 and
held steady in 851. With lyric times it fell in 102, rose in one and held
steady in 821. The totals improved even when we took out all pairs involving
any one song.

The planner chose fewer beat matches. It left the incoming key alone on
these songs. Some quiet closing lines still ended early. The time from a
cut to the end of the last word can include rests between words.

We used these songs to tune the planner. The lyrics pass gives it precise
endpoints that a listener's timed lyrics may lack. A listening test on
other songs would tell us more about which mixes people prefer.
