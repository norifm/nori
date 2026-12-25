# Desktop profiling

Use a repeatable sequence of clicks to compare CPU profiles on [Linux](#profile-the-cpu-on-linux)
or [macOS](#profile-the-cpu-on-macos). Measure frame timing on a physical display.
For playback and Android, see [Performance](perf.md).

## Before you measure

- Measure an optimized build with symbols. Debug builds do not represent a real display, and neither do
  presentation timings on Xvfb.
- Run automated clicks on Xvfb with a private audio sink, as [Testing](testing.md) describes.
- On a physical display, check that `xset q` says `Monitor is On` before you time anything. With the
  monitors off, NVIDIA's presentation waits about a second per frame.
- To profile a real library, use a private copy of the database and of the cover and music caches. Keep
  the copy private, because the database holds credentials.
- A test process must not request provider (`ext-`) songs that nobody asked to play.

## Profile the CPU on Linux

Build with frame pointers and symbols, record the running app with `perf`, and make a flame graph:

```sh
cargo rustc --release -p nori-desktop -- \
  -C debuginfo=1 -C strip=none -C force-frame-pointers=yes
perf record -e cycles:u -F 99 -g --call-graph dwarf,16384 -p "$NORI_PID" \
  -o build/desktop-cpu.data -- sleep 60
perf report -i build/desktop-cpu.data --stdio --no-children --sort comm,dso,symbol
perf script -i build/desktop-cpu.data | stackcollapse-perf.pl | flamegraph.pl \
  > build/desktop-cpu.svg
```

- `NORI_PID` is the process id of the running `nori-desktop`.
- The last command needs Brendan Gregg's FlameGraph scripts.
- The `cargo rustc` flags add frame pointers to the desktop crate only. For the dependencies, build
  again with the flags in `RUSTFLAGS`.
- NVIDIA's proprietary libraries have incomplete symbols and unwinding. Read the flat samples beside the
  call graph.

## Profile the CPU on macOS

Set `DATA` to a private test profile directory. To measure playback during the tour, set
`ALBUM_ID` to a local album in that profile. Leave it empty for a tour without playback.

`tools/flame.py` uses samply to record the process. The tour connects to the test build
through a short Unix socket path. Wait for the recording to finish before reading it.

```sh
cargo build --profile profiling -p nori-desktop --features test-control
python3 tools/flame.py -o build/flame/desktop --for 60 -- \
  target/profiling/nori-desktop --data "$DATA" --control-socket /tmp/nori-desk.sock &
recorder=$!
python3 tools/desktop-tour.py /tmp/nori-desk.sock 1 0.5 "${ALBUM_ID:-}"
wait "$recorder"
python3 tools/flame.py --profile build/flame/desktop/profile.json.gz --per-second
python3 tools/flame.py --profile build/flame/desktop/profile.json.gz --since 15 --until 55 --thread nori-desktop
```

`tools/desktop-tour.py SOCKET [rounds] [pause] [album id]` walks every page, panel and the full player.
It does that `rounds` times (default 3), with `pause` seconds on each (default 0.5). With an album id, it
plays that album first, so you profile while music plays. [Performance](perf.md) describes the other
`tools/flame.py` options.

### What a normal profile looks like

- The seek bar advances half a logical pixel at a time, at least a pixel of the screen, in even steps of
  each second (`nori_look::motion::wait_ms`).
  On a 2x display, a four-minute song takes about 9 steps a second.
  Each step repaints the bar and its playhead, about 2 % of the player.
- The bars on the playing song step every 34 ms (`BARS_STEP`), as Android's, while the row is visible and
  playback advances.
  The lyrics move and change color together over the duration from `LyricClock`.
- An idle window used less than 1 ms of CPU time per second in the reference profile.
- Expect `mdns-sd` to check network interfaces once a minute.

## Measure memory

- **RSS.** Read `/proc/$NORI_PID/smaps_rollup`, and `smaps` grouped by mapping. RSS includes code, shared
  libraries, driver mappings and allocator slack, so it is not the live Rust heap. Anonymous resident
  memory compares more steadily between builds.
- **Live heap.** Run a separate process with jemalloc through `LD_PRELOAD`, and
  `MALLOC_CONF=prof:true,prof_active:true,lg_prof_sample:17`. Dump the heap with `mallctl("prof.dump")`
  while it runs, because a dump at exit misses what shutdown frees.
- `jeprof --collapsed --inuse_space BINARY DUMP` makes stacks for `flamegraph.pl`. Sampling at 128 KiB
  gives estimates, and the branches overlap, so do not add them up.

## Measure the GPU

- RenderDoc's Vulkan capture and its `EventGPUDuration` counters time each draw and copy. Their sum
  leaves out presentation and some synchronization.
- For frame delays, time image acquisition, painting, encoding, submission and presentation apart.

## Rules the desktop app keeps

Use these constraints when tracing a regression. The tests in `crates/desktop` cover
many of them.

### Cover memory

- Request covers only for visible shelves, Top Picks and grid rows. Release queue covers
  when the queue closes (`crates/desktop-ui/ui/app.slint`). Offscreen requests can evict
  visible covers and force a second download.
- Keep decoded covers within `SMALL_BYTES` (32 MiB) and `LARGE_BYTES` (24 MiB) in
  `crates/desktop/src/app.rs`. Each Skia context also has a 16 MiB resource cache.
- On Linux with glibc, `crates/desktop/src/main.rs` sets the mmap threshold to 256 KiB
  and the trim threshold to 128 KiB so freed memory can return to the OS.

### Renderer selection

Linux uses one Skia OpenGL context for all layers and their cover textures. Borrowing
Vulkan images caused GPU faults on NVIDIA hardware. macOS and Windows use wgpu with
the `MemoryUsage` hint (`compositor/wgpu_draw.rs`).

On Windows, wgpu rejects Direct3D 12 resource binding tier 1, which includes fourth-
and fifth-generation Intel GPUs. If only the software adapter (WARP) remains, try
hardware OpenGL 4.3 (`compositor/either.rs`). On WARP or llvmpipe, disable background
blur. In a WARP profile, blur alone took 55 ms of a 140 ms frame.

### Redraws and frame pacing

- Skip hidden pages, including pages behind the opaque full player. Disable an animation
  with `enabled`. A duration of zero still schedules another frame.
- Retain each layer’s texture and repaint only damaged regions. Match Skia’s whole-pixel
  bounds when selecting items to redraw or thin edges such as the playhead tip can
  disappear. See `SkiaWGPU30Renderer::retained` and the OpenGL layer implementation.
- Composite in one pass and update uniforms only when their values change.
- Coalesce changes at the display refresh rate. Stop the frame timer when idle.
  Wayland and composited X11 already pace presentation. Use OpenGL swap interval 0 or
  wgpu `Immediate` there. Waiting for vsync twice halved the frame rate on NVIDIA under
  Wayland. Use vsync elsewhere.
- On wgpu, wait for the previous frame on a worker thread. Wake the event loop when the
  GPU finishes so the main thread can handle input throughout.
- Apply resize changes immediately. Animate panel transitions, large seeks, incoming
  volume changes and mouse-wheel deceleration. Advance the seek bar in small steps
  during playback without starting a layer animation.
