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

## Where the singer comes in

[Durand, Stoller and Ewert](https://arxiv.org/abs/2306.07744) trained a model to
align text with recorded singing in several languages. In nori the service
already supplies times. An offset can correct a late start across a song. If
two verses need different shifts, one offset would leave a verse out of time.

A repeating guitar riff can give a strong but misleading match. The player
checks pitch movement against the loudness of the center voice band. It can
leave the words alone when the two disagree. For a large shift, agreement
between the two halves of the song can support a correction even when a few
lines have no clear attack.

Some services mark both ends of a line. The release gives a second cue.
Ordinary LRC files give only starts. A line can stay on screen through a long
instrumental break. In that case the planner estimates the phrase length from
the text. It can keep a pickup or a sustained ending that the audio reveals.
A manual timing adjustment takes precedence.

For a separate check on the rendered audio, we used the
[Open-Unmix](https://github.com/sigsep/open-unmix-pytorch) vocal model
([UMX-HQ weights](https://zenodo.org/records/3370489)) to estimate vocal energy.
It uses a bidirectional recurrent network to estimate the vocal spectrum.
This ran offline. The player uses its own voice curve.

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
3. Run the comparisons from the repository root.

```sh
cargo run -j2 -p nori-player --example automix_words < songs.txt > measured.tsv
cargo run -j2 -p nori-player --example automix_words -- --lyrics < songs.txt > timed.tsv
cargo run -j2 -p nori-player --example automix_words -- --crossfade < songs.txt > crossfade.tsv
```

The first two runs plan every ordered pair in both styles at each style's tempo and
length limits using the classical beat tracker. The first pass keeps every word
time out of the planner. The second gives it every word interval directly.
Both passes score against the same word times. The second pass bypasses the
timing check and shows what the planner can do with precise annotations.

The last run gives the planner only the durations. It plays an eight-second
equal-power crossfade at the file boundaries. This fallback is the same in
both styles, so compare its results with one style at a time.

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

## Check the lyrics clock

Beside each `song.s16`, put a `song.lines` file. Group the words through each
`line_end` marker. On each row put the first start, last end, sum of the lengths
of the word texts and each word's `start-end` pair. Round seconds to milliseconds.
For example, `1040 2810 12 1040-1200 1280-1450 2300-2810` describes a line of
three words with 12 characters in all. The check uses lengths in place of text.

```sh
cargo run -j2 -p nori-lyrics --example lyric_sync -- /tmp/music/*.s16 > sync.tsv
```

The example checks line starts alone, lines with ends and individual words.
It tests the supplied timing and shifts of 450, 1,200, 2,350 and 4,100 ms
in both directions. The error includes cases where the app kept the supplied
timing. A correct decision to leave a song alone counts as zero error.

## Results on 22 songs

For this run, take the rows of `metadata.jsonl` in file order and skip those
with `NC` in `license_type`. We used all 22 songs during development. A riff
in the last eight led to the check against voice band loudness, so those eight
also count as development data.

### Lyrics

The comparison starts at `eb1ce09e5`, after the first changes to the planner.
Each row covers 176 shifted examples. The last two columns count corrections
that put the words within 150 ms of the reference.

| Timing supplied | Median error before | Median error after | Within 150 ms before | Within 150 ms after |
| --- | ---: | ---: | ---: | ---: |
| Line starts | 289.5 ms | 230 ms | 45 | 48 |
| Lines with ends | 192 ms | 44.5 ms | 52 | 134 |
| Words | 93.5 ms | 87.5 ms | 125 | 139 |
| All 528 | 185 ms | 122 ms | 222 | 321 |

Of 132 shifts of 4.1 seconds, 91 came within 250 ms, up from 47. The earlier
version moved one of the 66 examples that were already on time. The new
version left all 66 alone. Line starts alone were the hardest to place.
The test shifts all the words together. It cannot measure a different edit
of a song or a provider that times each line differently.

We also checked 128 saved service responses for a different set of 22 songs
in `crates/lyrics/testdata/sync`. Two responses were outside the six-second
search range. Of the remaining 126, 98 came within 150 ms, up from 96.
Median error moved from 16 to 15.5 ms. On three responses for *Teardrop*,
the corrected time still differed by more than 300 ms from the reference.
The test flags that reference as uncertain. The larger gains on deliberately
shifted lyrics do not predict the size of the change for a music library.

### Transitions

The 22 songs give 462 ordered pairs. Each pass covers 924 transitions across
the DJ and Smooth styles, with the word timings held back for scoring.
The first two runs used the original rebase of
[#152](https://github.com/norifm/nori/pull/152) and `eb1ce09e5`. The quiet
reply planner at `ec27dfe64` left extra time around a drum exit. The current
planner also adjusts the faders and filters on the two playback clocks.

| Measure | Original rebase | First pass | Quiet replies | Current |
| --- | ---: | ---: | ---: | ---: |
| Time with competing vocals | 109.25 s | 56.30 s | 3.75 s | 0 s |
| Transitions with competing vocals | 84 | 52 | 10 | 0 |
| Starts over 250 ms past the first word | 2 | 0 | 0 | 0 |
| Ends over 250 ms before the last word ends | 99 | 85 | 8 | 0 |
| Pitch still changing at the first word | 18 | 0 | 0 | 0 |
| Beat matches, including layered mixes | 140 | 129 | 136 | 122 |

The eight-second crossfade had 7.80 seconds of competing vocals over
11 of the 462 pairs. DJ and Smooth each had zero on the same pairs.
This compares vocal timing with a simple baseline. It cannot establish
a preference for either sound or rank AutoMix against other DJ systems.

The change trades some beat matches for a cleaner handoff. For example,
when a short pickup would overlap a sung stop, DJ can bring up the next
song's instrumental intro or let the last hit ring under the new voice.
With the reference words supplied directly, both recent versions kept
the voices apart by this measure. Beat matches went from 133 to 141.

A separate check sent tones through each deck alone with echo and reverb
off. It measured the last 200 ms leading up to the annotated vocal ending
and the first 200 ms after the opening word began. At `ec27dfe64`, 66
endings and nine openings were more than 12 dB below the input. None
crossed that threshold in the new run. These levels describe what the
mixer does to the voice band. They cannot tell whether the accompaniment
masks a singer.

We repeated the audio-only pass with the bundled Beat This! tracker.
We read both ends of each recording through `beats::window`, `beats::read`
and `beats::merge`, then gave the same grids to both planners. The model
supplied 32 of 44 grids. The planner used the classical grid on the other
ends. Competing time fell from 16.90 s to 0 s, and endings over 250 ms
early fell from 12 to zero. Beat matches fell from 140 to 101. This set
includes songs used to adjust the planner, so a zero here says little
about the chance of a clash in another library.

### When a riff looks like a singer

A pulse alone can look like a syllable. Play a four-note melody first
with vibrato, then with the pitch held still, then with the same bends
on a bass sound. All three move the voice level enough to trigger the
word detector. Only the first should reserve time for a singer. Run
`cargo test -j4 -p nori-player --lib a_pulsing_lead` to check.

The analyzer looks for several harmonics bending together, with some
energy in the upper harmonics. Continuous vibrato on a held note is weak
evidence of syllables. Conversely, a tuned voice can change vowels on
a single pitch. When one harmonic series dominates, compare its strongest
peak with the one about a syllable earlier. A new dominant harmonic on
the same note can preserve a vocal estimate even without bends. In mixes
with little stationary accompaniment, fewer bends suffice. A short cluster
of bends with strong upper harmonics can establish a sung phrase. Isolated
bright attacks across a bass solo carry less weight. Pauses between lines
no longer count against a quiet singer.

A string or brass section can produce many bright bends in unison.
When those bends dominate over several phrases, look for a centered
slide through intermediate pitches over about 90 ms. Vibrato usually
turns back sooner. A jump between two notes skips the intermediate
pitches. Evidence of changing vowels can still protect a voice with
little pitch movement. The lyrics check gets the original activity
curve. Checked words take precedence over the estimate.

The bar profiles keep the lead in either case. When an instrumental hook
competes with a singer, the mixer can lower the hook around 1 kHz during
their longest overlap. A key change also needs room to return to the
recorded pitch without bending an exposed hook.

All 22 full recordings above retained their vocal estimates. We also
tested the 20 seconds with the most annotated singing in each recording,
starting on a whole second. We estimated the vocal stem with Open-Unmix
HQ, rounded voiced pitches to semitones, held the median of those pitches
over each 160 ms block and resynthesized the voice with WORLD. We matched
the stem level and added it back to the remaining accompaniment. This
processing was only for the test.

| Passages with a detected voice | Before (`98554aa4f`) | After |
| --- | ---: | ---: |
| Original mix | 21/22 | 22/22 |
| Mix with pitch correction | 19/22 | 22/22 |
| Isolated voice forced to 220 Hz on voiced frames | 15/22 | 21/22 |

These development checks count whether a passage got a vocal span.
They do not measure word timing or generalization to other music.
One isolated voice still went undetected. A brass section or a distorted
solo can still sound enough like a singer to shorten an overlap.

### What changes when the app checks the lyrics

For each recording we also passed the timestamps through `timing_against`,
`sung_phrases` and `apply_vocals` before planning the same 924 transitions.
We scored against the original words throughout. Each cell gives the total
time with competing vocals. A song whose timing the app could not confirm
kept its audio estimate.

| Supplied timing | Original at `ec27dfe64` | Original now | 1.2 s late at `ec27dfe64` | 1.2 s late now |
| --- | ---: | ---: | ---: | ---: |
| Line starts | 10.00 s | 0.05 s | 12.75 s | 0.35 s |
| Lines with ends | 1.80 s | 0 s | 12.35 s | 9.60 s |
| Words | 2.45 s | 0 s | 9.00 s | 8.75 s |

An uncertain offset can leave two singers together even with word times.
These are estimates of overlap at the mixer. Listening tests on other songs
are needed to establish which transitions people prefer.
