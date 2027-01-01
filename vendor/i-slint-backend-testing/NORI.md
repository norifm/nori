# Match the desktop renderer in tests

This is i-slint-backend-testing 1.19.1 from crates.io. The upstream licenses
are in LICENSES. This copy omits the upstream integration tests and their
manifest entries. Its manifest also omits the native dependency override
that enables Slint's image files and SVG support. The desktop supplies
decoded pixels, and its tests use the same path. Enabling those features
only in tests rebuilt Slint core and the entire generated interface.

The in-process tests need the headless renderer, mock clock and element
queries. This copy omits the remote test servers and their protobuf
generation. They are separate from the desktop's test-control feature.
