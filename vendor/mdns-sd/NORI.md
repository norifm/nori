Based on mdns-sd 0.21.7 from crates.io, without its tests and examples. Its licenses are in LICENSE-APACHE and
LICENSE-MIT.

Changes marked NORI:

- `packet_filter.rs`: on Linux the sockets carry a filter that passes only the packets naming a service or
  host the daemon announces or looks for (`Zeroconf::names`). It ignored the others already, but each one
  woke the app, about once a second in a home full of speakers and TVs. The filter is off where a name is too
  short to tell by, and for `FILTER_RESTS` after the daemon has a new name to look for: the kernel takes
  milliseconds over each filter. Before Linux 6.9 it takes only short ones, so a long packet may pass unread.

The crate stays out of the workspace (`exclude` in the root Cargo.toml) and replaces the crates.io one
through `[patch.crates-io]`. `mdns_sleeps_through_other_devices_packets` in `crates/host/src/remote.rs`
checks the filter in the kernel, on Linux.
