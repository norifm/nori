# Build your first plugin

Build **Balance**, a stereo effect with one slider. Moving the slider to the left should
silence the right channel. You'll install the effect locally, test it with a song and then
add a second setting.

You'll need Rust installed through rustup, the desktop app with a working music profile,
and headphones or stereo speakers. The [plugin overview](plugins.md) explains how nori
runs the effect.

## 1. Make the crate

Start in a directory outside the nori workspace. Install the WebAssembly target and create a library crate.

```sh
rustup target add wasm32-wasip2
cargo new --lib balance
cd balance
```

Replace `Cargo.toml` with the following manifest.

```toml
[package]
name = "balance"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
nori-plugin-sdk = { git = "https://github.com/norifm/nori" }

[profile.release]
lto = true
codegen-units = 1
panic = "abort"
strip = true
```

Keep `Cargo.lock` so future builds use the same SDK revision.

## 2. Write the sound stage

Replace `src/lib.rs` with the following implementation.

```rust
use nori_plugin_sdk::sound_stage::{Format, Inputs};
use nori_plugin_sdk::{Manifest, Row, Slot, SoundStage};

#[derive(Default)]
struct Balance {
    channels: u8,
    /// -1 is all left, 0 the middle, 1 all right.
    balance: f32,
}

impl SoundStage for Balance {
    fn configure(&mut self, format: Format, inputs: Inputs) {
        self.channels = format.channels;
        self.balance = inputs.rows.first().copied().unwrap_or(0.0) as f32;
    }

    fn process(&mut self, mut samples: Vec<f32>) -> Vec<f32> {
        if self.channels != 2 {
            return samples;
        }
        let frames = samples.len() / 2;
        let (left, right) = samples.split_at_mut(frames);
        let (gain_left, gain_right) = ((1.0 - self.balance).min(1.0), (1.0 + self.balance).min(1.0));
        left.iter_mut().for_each(|s| *s *= gain_left);
        right.iter_mut().for_each(|s| *s *= gain_right);
        samples
    }
}

const MANIFEST: Manifest = Manifest {
    stage: Some(Slot::Master),
    rows: &[Row::level("balance", -1.0, 1.0, 0.05, 0.0)],
    ..Manifest::new("com.example.balance")
};

nori_plugin_sdk::plugin!(Balance, MANIFEST, sound_stage);
```

nori calls `configure` when playback starts and when the slider changes.
The first value in `inputs.rows` is the balance, from −1 (left) to 1 (right).

The key detail in `process` is the sample layout. A stereo block contains all the left
samples followed by all the right samples. Splitting the block in half gives you one
slice per channel. At −1, the right channel’s gain is zero. At 0, both gains are one.
Other channel layouts pass through unchanged.

`Slot::Master` places Balance after the equalizer. The effect needs no history between
blocks, so you can omit `save` and `restore`. Use your own reverse DNS identifier when
publishing a plugin.

<a id="3-add-its-words"></a>

## 3. Label the slider

Create a `strings` directory next to `Cargo.toml`. Save these labels in `strings/en.toml`.

```toml
name = "Balance"
about = "Moves the music to the left or the right."
balance = "Balance"
```

nori displays `name` and `about` in the plugin list. The `balance` key matches the slider's
row ID and supplies its label.

## 4. Build it

```sh
cargo build --release --target wasm32-wasip2
```

The first build fetches the SDK from GitHub. Look for
`target/wasm32-wasip2/release/balance.wasm` when Cargo finishes. If you see linker
errors about export names, check that you included `--target wasm32-wasip2`.

## 5. Put the plugin in a folder

Rename the compiled module to `plugin.wasm` when you copy it into the package.

```sh
mkdir -p package/strings
cp target/wasm32-wasip2/release/balance.wasm package/plugin.wasm
cp strings/en.toml package/strings/
```

Run `ls -R package` to check for `plugin.wasm` and `strings/en.toml`.
Run `pwd` in the crate root and append `/package` to get the full path.

## 6. Install it in the desktop app

1. Open **Settings › Plugins › Get plugins › Install from file**.
2. Enter the full path to the `package` folder.
3. Check that the installer identifies **Balance 0.1.0** as an unsigned sound effect.
4. Click **Install**. Balance should appear in **Plugins** with its switch on.

| Installer message | What to check |
|---|---|
| `no plugin.wasm` | Select the folder containing `plugin.wasm`. Check the filename after copying. |
| `no nori:plugin section` | Check for the `plugin!` invocation at the end of `src/lib.rs`. Rebuild and copy the new module. |

<a id="7-hear-it"></a>

## 7. Test both channels

1. Play a stereo song and open **Settings › Plugins › Balance**.
2. Move the slider from 0 all the way left. Only the left channel should play.
3. Move it all the way right. Only the right channel should play.
4. Set it back to 0 to hear both channels. Before updating, leave the slider slightly
   off center so you can check that the update preserves your setting.

If the slider has no effect, check the track’s channel count. If the plugin fails,
nori bypasses the stage for that song. Search `logs/nori.log` in the app’s data
folder for `plugin com.example.balance:`.

## 8. Add a setting and update the plugin

Add a switch that swaps the two sides.

1. In `src/lib.rs`, replace the manifest’s `rows` field with the following line.

   ```rust
   rows: &[Row::level("balance", -1.0, 1.0, 0.05, 0.0), Row::switch("swap", false)],
   ```

2. Add a field `swap: bool` to `Balance`. In `configure`, read the second row as a Boolean.

   ```rust
   self.swap = inputs.rows.get(1).copied().unwrap_or(0.0) != 0.0;
   ```

3. In `process`, insert this block immediately after `split_at_mut`.

   ```rust
   if self.swap {
       left.swap_with_slice(right);
   }
   ```

4. Append the new label to `strings/en.toml`.

   ```toml
   swap = "Swap sides"
   ```

5. In `Cargo.toml`, set `version = "0.2.0"`. nori reads the plugin's version from there.
6. Repeat steps 4 and 5 above to rebuild the module and copy **both** the module and
   the updated translations into `package`.
7. Install the same folder again. Check the version in the prompt before accepting.

Open **Balance**. The slider should retain its earlier position and **Swap sides**
should appear below it. Center the slider, play a stereo track with a distinct sound
on one side, then toggle **Swap sides**. The sound should move to the opposite ear.
Turn the switch off to restore the original channels.

## Next steps

- Ready to share your plugin? Fork [nori-plugins](https://github.com/norifm/nori-plugins#submit-a-plugin)
  and open a pull request to list it in nori's built-in catalog, or see
  [How plugins reach listeners](plugins.md#how-plugins-reach-listeners) to host your own repo.
- Check the [plugin reference](plugin-reference.md) for manifest options, limits
  and installation on other platforms.
- [Choose another extension point](plugins.md#what-a-plugin-can-add) to add a service
  or respond to playback events.
- See `orbit` in [nori-dev-plugins](https://github.com/norifm/nori-dev-plugins) for
  an effect that uses `save` and `restore` between blocks. Use that repository’s
  `tools/pack.py` to build a distributable `.noriplugin` file.
