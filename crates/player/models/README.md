# AutoMix analysis models

## Check the first pass

The [first pass](../src/automix/detection.rs) reuses the analyzer's spectrum to
estimate voice activity, beats, bar starts and section changes. The
[runner](../src/automix/detection/network.rs) reads the 240,856-byte
`nori.weights` directly. It needs no network access. Unsupported sample rates,
very short clips and recordings that reach the frame limit keep the acoustic
estimates.

The model was trained on 3,968 rhythm examples, 5,956 excerpts with estimated
vocal activity and 567 practice examples. Beat This! final0 provided additional
rhythm targets on the vocal excerpts. The compact model can lose the bar
position on syncopated music. The second pass below checks the ends
of the recording.

Run this check from the repository root to verify the packed baseline.

```sh
echo '69887335c7db293cf1444b77ad002c465fd81680dd78dcc951efec2fca85ea5d  crates/player/models/nori.weights' | shasum -a 256 -c -
```

## Check the second pass

Every client reads a song's ends with it. The weights are checked in, so it works offline, including
the first time someone turns on AutoMix. The web keeps it out of the player: [nori-web-rhythm](../../web-rhythm)
is a module of its own that a worker of its own fetches with the first song AutoMix wants read.

The [end reader](../src/automix/neural/rhythm.rs) follows the beats and bars of up to
58 seconds at each end of a song with Nori's own rhythm model. The
[runner](../src/automix/neural/network.rs) reads 30 seconds at a time, in two overlapping
windows. The reader keeps individual beat times through tempo changes and fits a steady
grid only for the part nearest the transition. The model also says how surely a new part
of the song begins at each bar, and 25 times a second how surely someone sings. The end of
the intro, the drop and the phrases that a mix lands on follow the first. Where the singing
starts and ends follows the second.

`tracker.weights` holds 9.3 million signed bytes, with a scale for each output of a matrix.
They stay packed in the executable. Each layer expands its own weights while it runs, so
reading a song needs about 21 MB for a few seconds.

Run the packed model checks to compare the file with the exporter's scores for a full window
and a short song.

```sh
cargo test -j4 -p nori-player --features neural-beats --lib automix::neural
```

## The singer held back in a mix

While the outgoing song still sings, a DJ's mix plays the incoming one without its singer. The
[voice hold](../src/automix/voice.rs) does it live, on the spectrum the mixer reads ahead: a small recurrent
network says for 64 bands, 43 times a second, how much of each is music.

`mute.weights` holds its 355,000 signed bytes, with a scale for each output of a matrix. It was trained on
the 100 training songs of MUSDB18 and 2,533 more songs that a large separation model had split. On the 50
test songs it takes the voice down by 12 dB and the music by 3 (its gains to the power of three; the mixer
uses four). On 45 test mixes the rhythm model hears someone sing in 57 percent of that part of the songs,
and in 5 percent once they went through it. Where a verse is little more than its voice, little is left.

The same network turned round leaves only the singer: over the next song's band as the outgoing one
ends, or over the outgoing band before the next song's own comes in. On 12 of the test songs it takes the
music down by 8 dB for 1 dB of the voice.

It takes under 1 percent of a core of a Galaxy S21 FE, only while a song is taken apart. Measure it here:

```sh
cargo test --release -j4 -p nori-player --features voice-mute --lib automix::voice -- --ignored --nocapture
```
