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
position on syncopated music. The optional second pass below checks the ends
of the recording.

Run this check from the repository root to verify the packed baseline.

```sh
echo '69887335c7db293cf1444b77ad002c465fd81680dd78dcc951efec2fca85ea5d  crates/player/models/nori.weights' | shasum -a 256 -c -
```

## Check the second pass

Android includes the second pass by default. To include it in the terminal client, build
with `cargo build -p nori-cli --features neural-beats`. Both use the checked-in
weights. They work offline, including the first time someone turns on AutoMix.

The [end reader](../src/automix/neural/rhythm.rs) computes one spectrogram
per cut. A 96-channel Nori model follows up to a minute of music. It was
trained on the same 3,968 annotated rhythm examples as the first pass.
Beat This! small0 also reads the 30 seconds closest to the handoff. Its time
attention keeps nearby keys at full resolution and samples more distant
keys. The two models vote on each beat and bar start where their windows
overlap. The reader keeps individual beat times through tempo changes and
fits a steady grid only for the part nearest the transition.

Run the [packed model checks](../src/automix/detection/network.rs) to verify
both Nori files against the exporter's scores, including chunk boundaries.

```sh
cargo test -j4 -p nori-player --features neural-beats --lib automix::detection::network
```

## Beat This! small0

The [Rust runner](../src/automix/neural/network.rs) reads one fixed network. The exporter folds
batch normalization into the convolutions and stores matrices in the order the runner reads
them. The large matrices use 16-bit floats on disk. Workers share a 32-bit copy during analysis
and release it when the last worker finishes.

### Reproduce the weights

Run these commands from the repository root to verify the file against the
[authors' checkpoint](https://github.com/CPJKU/beat_this). Only this step needs Python,
PyTorch and NumPy.

```sh
work=$(mktemp -d)
curl -fL https://cloud.cp.jku.at/public.php/dav/files/7ik4RrBKTS273gp/small0.ckpt -o "$work/small0.ckpt"
python3.13 -m venv "$work/env"
"$work/env/bin/python" -m pip install torch==2.8.0 numpy==2.5.5
"$work/env/bin/python" tools/beat-this/export.py "$work/small0.ckpt" "$work/small0.weights"
cmp "$work/small0.weights" crates/player/models/beat-this-small0.weights
```

The [exporter](../../../tools/beat-this/export.py) checks the source SHA-256 before loading
the checkpoint and the output SHA-256 before writing it. A successful `cmp` prints nothing.

The [MIT license](LICENSE) covers the model published by the Institute of Computational
Perception, JKU Linz. See the [upstream license notes](https://github.com/CPJKU/beat_this#license)
for the authors' statement about training data.
