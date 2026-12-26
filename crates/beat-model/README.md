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

`tracker.weights` holds 9.3 million signed bytes, with a scale for each output of a matrix.
They stay packed in the executable. Each layer expands its own weights while it runs, so
reading a song needs about 21 MB for a few seconds.

Run the packed model checks to compare the file with the exporter's scores for a full window
and a short song.

```sh
cargo test -j4 -p nori-player --features neural-beats --lib automix::neural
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

`solo.weights` holds signed bytes, with a scale for each output of a matrix. The web fetches the file for the first
mix that would go by it. Every other client has it in the program. The [runner](../player/src/automix/solo.rs) takes
a network of any size: a file begins with the bytes `SOLO` and eight 32-bit little-endian numbers, which are the
width, hidden values, inner values, layers, mask values, parts of the song with masks (the voice first), steps of a
block and steps heard behind it. The width, hidden and mask values are multiples of eight. A file without them has
the shape of the first one.

To check a new file, put the exporter's `solo.input.f32` and `solo.output.f32` of 18 seconds of a song in a folder
and compare:

```sh
NORI_SOLO=<folder> cargo test --release -j4 -p nori-player --features voice-mute --lib \
  automix::solo::tests::files -- --ignored --nocapture
```

Where somebody sings, the difference should be more than 40 dB under the voice.

## The words of a song's lyrics

Most lyrics come with a time for each line, or with none. A third network hears where each word is sung. The
[runner](../player/src/automix/neural/letters.rs) reads the spectrum in 64 bands and says, 86 times a second, which
letter is sung, and half as often whether someone sings and whether a syllable starts. It doesn't have to understand the
song: [the lyrics are known](../lyrics/src/place.rs), and what is looked for is the best way of all their
letters through what was heard. Lyrics that fit no better than with their halves swapped are another song's, and are left
alone. Letters other than a to z are taken for the ones they come from, so languages written in other scripts keep
the times they came with.

`letters.weights` holds its 3.2 million signed bytes, with a scale for each output of a matrix. A song is heard only
while its lyrics are shown, or right before it plays with them open, and only once for each version of its lyrics.

To check a new file, put the exporter's `letters.weights` and `letters.test.f32` in a folder and compare:

```sh
NORI_LETTERS=<folder> cargo test --release -j4 -p nori-player --features neural-beats --lib \
  automix::neural::letters::tests::files -- --ignored --nocapture
```
