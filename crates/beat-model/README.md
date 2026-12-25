# AutoMix analysis models

## Check the first pass

The [first pass](../player/src/automix/detection.rs) reuses the analyzer's spectrum to
estimate voice activity, beats, bar starts and section changes. The
[runner](../player/src/automix/detection/network.rs) reads the 240,856-byte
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
echo '69887335c7db293cf1444b77ad002c465fd81680dd78dcc951efec2fca85ea5d  crates/beat-model/nori.weights' | shasum -a 256 -c -
```

## Check the second pass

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

`tracker.weights` holds 9.3 million signed bytes, with a scale for each output of a matrix.
They stay packed in the executable. Each layer expands its own weights while it runs, so
reading a song needs about 21 MB for a few seconds.

Run the packed model checks to compare the file with the exporter's scores for a full window
and a short song.

```sh
cargo test -j4 -p nori-player --features neural-beats --lib automix::neural
```

## The singer told from the band in a mix

While the outgoing song still sings, a DJ's mix plays the incoming one without its singer. The
[runner](../player/src/automix/solo.rs) does it live, on the spectrum the mixer reads ahead. The network hears
two seconds of 41 bands at a time, middle and sides, and a quarter of a second of what is to come. Its layers go
along time and across the bands in turns, and say for every bin what of it is the singer's.

`solo.weights` holds its 4.8 million signed bytes, with a scale for each output of a matrix. The web fetches
the file for the first mix that would go by it. Every other client has it in the program. Until it has come, and
on an Android phone whose processor cannot multiply bytes, mixes do without.

The mix needs 3.3 seconds of the incoming song before its first sample. The engine reads them as
the song arrives and mixes a fifth of a second at a time, so that a slow browser keeps playing. With the singer
held the engine takes 5 percent of a fast core of a Galaxy S21 FE, and 22 percent of a slow one.

The file and the shape, size and share taken out in the runner belong together. To check a new one, put the exporter's
`solo.input.f32` and `solo.output.f32` of 18 seconds of a song in a folder and compare:

```sh
NORI_SOLO=<folder> cargo test --release -j4 -p nori-player --features voice-mute --lib \
  automix::solo::tests::files -- --ignored --nocapture
```

Where somebody sings, the difference should be more than 40 dB under the voice.
