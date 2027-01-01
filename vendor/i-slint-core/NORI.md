# Slint scrolling

This is i-slint-core 1.19.1 from crates.io. The upstream licenses are in LICENSES.
The root manifest patches crates.io and excludes this copy from the workspace.

When fingers rest on a touchpad, each list under the pointer waits for a swipe.
A page that takes the release leaves its nested shelf waiting. The shelf then
swallows the next hover and click. In `items/flickable.rs`, the page passes the
release or cancellation to the shelf. Slint 1.20 will have the release half, merged in
[Slint #15481](https://github.com/slint-ui/slint/pull/15481), but not the cancellation.

On Linux, wheel events carry the Wayland sample time. The display clock can
put several samples on the same frame. The touchpad tracker in
`items/flickable/velocity_tracker/gtk.rs` averages motion over the last 150 ms
through lift-off, as GTK does in `scroll_history_finish`. Without usable times,
the list follows the fingers and stops on release.

The glide in `animations/simulations/gtk.rs` uses GTK's exponential decay and
momentum rule for successive swipes. It stops at the list edge or settles at
the endpoint when less than a quarter of a physical pixel remains. Pointer
drags and other platforms keep Slint's physics. See [Slint #15482](https://github.com/slint-ui/slint/issues/15482).

A touchscreen press can be cancelled while a Flickable is still deciding
between a tap and a drag. In `input.rs`, an exit discards that delayed touch
so the row cannot become pressed after the finger is gone.

A ListView guesses the height of rows it has not made from those it has. Taken
to the top in one step, a list with a taller row up there, such as the queue's
with its captions, stopped short of it by the difference. In
`model/repeater.rs`, such a step places the first row at the top edge.

A repaint region holds three rectangles. In `partial_renderer.rs`, one more joins the two
that grow least, whether or not it is one of them. Slint joined the new one alone, so the
playing bars of a row and of the queue repainted all the page between them.

A tooltip opened 8 px under the pointer's tip, where the cursor itself covered it. In
`window/popup.rs`, it opens under its item, centered and clear of the cursor, or over the
item at the window's end.

The desktop draws the lyric line being sung word by word, each word its whole row with ink on that word only. `place_text` in
`textlayout/sharedparley.rs` tells it where the whole line's own shaping puts each word, so nothing moves
when the line changes between the two.

`generated_code.rs` is the runtime of the Rust that nori's copy of the Slint compiler
writes (`vendor/i-slint-compiler/NORI.md`). Its start says what keeps it sound: app code can
name all of it, so whatever trusts an address, an offset, a type or a pin has to be `unsafe`.
`model.rs`, `model/repeater.rs`, `item_tree.rs` and `properties.rs` only open up what it calls.

When upgrading Slint, run `cargo test -p nori-desktop compositor::` on
Linux and macOS, and `cargo test -p nori-desktop playing_bars_step hovering_an_icon`. Remove each patch when upstream passes its tests.

On macOS, the system tray's PNG encoder uses the optional `image` dependency.
It now follows the `system-tray` feature. The desktop supplies its own tray.
