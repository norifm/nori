# Nori's networks

## The beats, bars, parts and singing at a song's ends

Every client reads a song's ends with it. The weights are checked in, so it works offline, including
the first time someone turns on AutoMix. The web keeps it out of the player: [nori-web-rhythm](../web-rhythm)
is a module of its own that a worker of its own fetches with the first song AutoMix wants read.

The [end reader](../player/src/automix/neural/rhythm.rs) follows the beats and bars of up to
58 seconds at each end of a song with Nori's own rhythm model. The
[runner](../player/src/automix/neural/network.rs) reads 30 seconds at a time, in two overlapping
windows. The reader keeps individual beat times through tempo changes and fits a steady
grid only for the part nearest the transition. The model also says how surely a new part
of the song begins at each bar, and 25 times a second how surely someone sings. The end of
the intro, the drop and the phrases that a mix lands on follow the first. Where the singing
starts and ends follows the second.

The song is then measured again by what the model heard. One beat grid through both ends gives the tempo and the
bars of [all of it](../player/src/automix/lead.rs), so nothing has to listen to the middle: the sound alone can take a
syncopated song at 3/4 of its beat, or its bars a beat late.

`tracker.weights` holds 9.37 million matrix entries in 7.60 MB including the scales and biases.
The six layers that follow the beat use [six-bit indices](../player/src/automix/neural/weights.rs)
for their large projections. The table comes from the distribution of signed weights. Calibration
on the inputs to each layer keeps more of the precision where the music uses it. The layers that
pick out the instruments, timing and loudness keep all eight bits.

Run the packed model checks to compare the file with the exporter's scores for a full window
and a short song.

```sh
tools/with-resource.py build cargo test -j4 -p nori-player --features neural-beats --lib automix::neural
tools/with-resource.py build cargo test -j4 -p nori-player --features neural-beats --test neural_memory -- --nocapture
```

## The singer told from the band in a mix

While the outgoing song still sings, a DJ's mix plays the incoming one without its singer. The network hears
seconds of 41 bands at a time, middle and sides, and a little of what is to come. Its layers go along time and
across the bands in turns, and say for every bin what of it is the singer's.

It is far too much work for the thread that mixes, and with it a good network could not be used on a phone. So the
[passage](../player/src/apart.rs) the mix needs is worked out before: from two minutes ahead of the mix, from the
song's bytes already at hand, on a thread of the lowest priority. The web, without threads, does it in short slices
between the audio's turns. A mix whose passage is not ready in time turns the singer down instead, as it does any
second voice, and so do processors that cannot multiply bytes.

The same is done to the end of the outgoing song: from a rest around the change on it plays without its singer, and the
incoming one sings. Its mix is another one then, so the player tells the planner whether that ending is
[at hand](../player/src/transitions.rs) (`Parting`), half a minute before the mix at the latest. If it is not, the mix is
the one planned without it. Until then neither is shown on the seek bar or sent to a jam's guests. How far the network
is relied on, in planning and in playing, is set in [one place](../player/src/automix/trust.rs).

`solo.weights` holds 4.06 MB of signed weights, scales and biases. The network learned to separate drums too.
The player keeps only the voice output. Each band now uses 64 of the original 96 mask features. The last
projection was fitted to the original voice estimates after rounding the retained features to signed bytes.
The web fetches the file at the first mix that needs it. During updates it can still use the wider voice model.
The [runner](../player/src/automix/solo.rs) reads the `SOLO` header and eight little-endian 32-bit counts
for width, hidden values, inner values, layers, mask values, sources, steps per block and steps of lookahead.

To check a new file, put the exporter's `solo.input.f32` and `solo.output.f32` in a folder. The test compares
the first source on complete blocks with enough music for the lookahead.

```sh
NORI_SOLO=path/to/export tools/with-resource.py build cargo test -j4 -p nori-player --features voice-mute --lib \
  automix::solo::tests::files -- --ignored --nocapture
```

Both paths should report a difference more than 20 dB below the exported voice. This checks agreement with
the exporter. To judge isolation, listen for a returning word or a missing instrument in the backing.

## The words of a song's lyrics

Most lyrics come with a time for each line, or with none. A third network hears where each word is sung. The
[runner](../player/src/automix/neural/letters.rs) reads the spectrum in 64 bands and says, 86 times a second, which
letter is sung, and half as often whether someone sings and whether a syllable starts. It doesn't have to understand the
song: [the lyrics are known](../lyrics/src/place.rs), and what is looked for is the best way of all their
letters through what was heard. Lyrics that fit no better than with their halves swapped are another song's, and are left
alone. Letters other than a to z are taken for the ones they come from, so languages written in other scripts keep
the times they came with.

`letters.weights` uses 2.47 MB. Its large matrices have six-bit signed weights with a scale fitted to each
output. The first layers and the letter and syllable scores keep eight bits. A song is heard only while its
lyrics are shown, or right before it plays with them open, and only once for each version of its lyrics.

For plain lyrics, [the word aligner](../lyrics/src/place/word_starts.rs) reuses the
letter model's features. It scores alternative starts for each supplied word in context
and keeps them in order. The three files for starts, releases and syllable cuts total
238,016 bytes. [Syllable placement](../lyrics/src/place/syllables.rs) also uses a
60,538-byte pronunciation table and scoring network. The table stores aggregate
counts for common spellings and letter groups. It records no song IDs or word
sequences. All models run locally. When the song matches the supplied text,
the aligner estimates missing word times from the letter path and nearby
attacks. A mismatched recording keeps the original lyrics.

To check a new file, put the exporter's `letters.weights` and `letters.test.f32` in a folder and compare:

```sh
NORI_LETTERS=path/to/export tools/with-resource.py build cargo test -j4 -p nori-player --features neural-beats --lib \
  automix::neural::letters::tests::files -- --ignored --nocapture
```

## Replacing the rhythm or letter file

The [reader](../player/src/automix/neural/weights.rs) accepts the training export with signed bytes
or a packed file starting with `NQ06` and a table of 64 signed bytes. Keep the network's layer order and
little-endian float vectors. In a packed file, each matrix has a flag before its per-output float scales.
`0` keeps the original input-major signed bytes. `1` stores eight outputs at a time, then groups of four
inputs for each of those outputs. Every 64 indices occupy 48 bytes. The first 48 indices use the low
six bits. The next 16 use the top two bits of each group of 16 bytes, least significant pair first.
The [Arm kernel](../player/src/automix/narrow.rs) expands these directly into dot product order.

Check both the training export and the bytes to be shipped. The rhythm test pins the file digest and
scores. For lyrics, place the packed file next to a copy of the same `letters.test.f32` and run the test
again. Compare placed words, beats and mix cues on held-out songs before accepting a new export.
