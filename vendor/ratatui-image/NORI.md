Based on ratatui-image 12.0.0 from crates.io. Its license is in LICENSE. The scaling in `pixels.rs` is ported
from image 0.25.10 under its MIT license (LICENSE-image).

nori-cli was the only user of the image crate, for four operations on a decoded RGBA cover: a triangle
scale, a transparent margin, a blend and a PNG. Every build of the terminal client compiled image and its
color management for them. This copy has its own (`Pixels`) and writes the PNG with the png crate, which
nori-covers uses anyway.

Kept as upstream draws and asks:

- The four protocols, tmux passthrough, the query and the reading of its reply, and the guesses from the
  environment. Sixels still go through icy_sixel: its palette and dithering are the picture's quality.
- The bytes sent. `cover_pixels_as_upstream` in `crates/cli/src/art.rs` checks them against upstream's.

Changed:

- Only what nori-cli uses is left: the widget that scales to its area. Fixed-size, cropped and sliced
  images, the background thread, chafa, and kitty's compression and shared memory (off by default) are gone.
- base64, rustix 1, thiserror 2 and windows-sys 0.61 are the versions the rest of nori builds. The standard
  library makes kitty's random image id.
- A sent kitty picture's text is freed. Upstream kept it, several megabytes for a large cover.
- The terminal's mode is restored when the query fails, and Windows opens the console once, not for each byte.
- A window too small to have a pixel per cell falls back to the usual cell size.

The crate stays out of the workspace (`exclude` in the root Cargo.toml) and replaces the crates.io one
through `[patch.crates-io]`. Its public API is smaller than upstream's. To update, compare upstream's
`picker.rs`, `picker/cap_parser.rs` and `protocol/` with these.
