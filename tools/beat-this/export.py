#!/usr/bin/env python3
"""Pack the published Beat This! small0 checkpoint for nori's fixed-size Rust runner.

Only maintainers changing the model need PyTorch and NumPy. Normal builds use the packed
weights in crates/player/models. See that directory's README for provenance and reproduction.
"""

import argparse
import hashlib
import io
from pathlib import Path

import numpy as np
import torch

CHECKPOINT = "6074be2c4d490c5f6101fcc374a1ec72ae93456e23bb6019783b849f5dc7d47b"
PACKED = "b14bddb7381df3d18eb15246034173b5cd12ec9be7a8d8ecdc530b979b8238e8"


def pack(state):
    """Write layers in evaluation order. Only the large matrices use half precision."""
    data = bytearray()

    def put(values, half=False):
        data.extend(values.astype("<f2" if half else "<f4", copy=False).tobytes())

    def convolution(layer, norm, half):
        # Fold batch normalization into the kernel. Each input patch is time, bin, channel.
        bn = f"{layer}.{norm}"
        scale = state[bn + ".weight"] / np.sqrt(state[bn + ".running_var"] + np.float32(1e-5))
        kernel = state[layer + ".conv2d.weight"] * scale[:, None, None, None]
        put(kernel.transpose(3, 2, 1, 0), half)
        put(state[bn + ".bias"] - state[bn + ".running_mean"] * scale)

    def linear(name, half=True):
        put(state[name + ".weight"].T, half)
        put(state[name + ".bias"])

    def block(attention, ff):
        if not np.array_equal(state[attention + ".rotary_embed.freqs"], frequencies):
            raise ValueError(f"{attention} has its own rotary frequencies")
        put(state[attention + ".norm.gamma"])
        put(state[attention + ".to_qkv.weight"].T, True)
        linear(attention + ".to_gates", False)
        put(state[attention + ".to_out.0.weight"].T, True)
        put(state[ff + ".net.0.gamma"])
        linear(ff + ".net.1")
        linear(ff + ".net.4")

    frequencies = state["frontend.blocks.0.partial.attnF.rotary_embed.freqs"]
    put(frequencies)
    for name in ("weight", "bias", "running_mean", "running_var"):
        put(state["frontend.stem.bn1d." + name])
    convolution("frontend.stem", "bn2d", False)
    for index in range(3):
        layer = f"frontend.blocks.{index}"
        for axis in ("F", "T"):
            block(f"{layer}.partial.attn{axis}", f"{layer}.partial.ff{axis}")
        convolution(layer, "norm", True)
    # The last convolution leaves four bins of 256 channels. Permute the input axis of
    # the projection here so inference never needs to transpose a song's activations.
    projection = state["frontend.linear.weight"].T.reshape(256, 4, 128)
    put(projection.transpose(1, 0, 2), True)
    put(state["frontend.linear.bias"])
    for index in range(6):
        layer = f"transformer_blocks.layers.{index}"
        block(layer + ".0", layer + ".1")
    put(state["transformer_blocks.norm.gamma"])
    linear("task_heads.beat_downbeat_lin", False)
    return data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("checkpoint", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    source = args.checkpoint.read_bytes()
    if hashlib.sha256(source).hexdigest() != CHECKPOINT:
        parser.error("checkpoint differs from the published small0")
    checkpoint = torch.load(io.BytesIO(source), map_location="cpu", weights_only=True)
    state = {key.removeprefix("model."): value.numpy() for key, value in checkpoint["state_dict"].items()}
    output = pack(state)
    digest = hashlib.sha256(output).hexdigest()
    if digest != PACKED:
        parser.error(f"unexpected packed SHA-256 {digest}")
    args.output.write_bytes(output)
    print(f"{digest}  {args.output}")


if __name__ == "__main__":
    main()
