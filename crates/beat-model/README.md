# Beat This! small0

Android includes the model by default. To include it in the terminal client, build
with `cargo build -p nori-cli --features neural-beats`. Both use the checked-in
weights. They work offline, including the first time someone turns on AutoMix.

The [Rust runner](../player/src/automix/neural/network.rs) reads one fixed network. The exporter folds
batch normalization into the convolutions and stores matrices in the order the runner reads
them. The large matrices use 16-bit floats on disk. Workers share a 32-bit copy during analysis
and release it when the last worker finishes.

## Reproduce the weights

Run these commands from the repository root to verify the file against the
[authors' checkpoint](https://github.com/CPJKU/beat_this). Only this step needs Python,
PyTorch and NumPy.

```sh
work=$(mktemp -d)
curl -fL https://cloud.cp.jku.at/public.php/dav/files/7ik4RrBKTS273gp/small0.ckpt -o "$work/small0.ckpt"
python3.13 -m venv "$work/env"
"$work/env/bin/python" -m pip install torch==2.8.0 numpy==2.5.5
"$work/env/bin/python" tools/beat-this/export.py "$work/small0.ckpt" "$work/small0.weights"
cmp "$work/small0.weights" crates/beat-model/beat-this-small0.weights
```

The [exporter](../../tools/beat-this/export.py) checks the source SHA-256 before loading
the checkpoint and the output SHA-256 before writing it. A successful `cmp` prints nothing.

The [MIT license](LICENSE) covers the model published by the Institute of Computational
Perception, JKU Linz. See the [upstream license notes](https://github.com/CPJKU/beat_this#license)
for the authors' statement about training data.
