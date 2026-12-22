# Performance

To investigate playback, start with the [engine benchmark](#measure-the-engine-on-the-host).
For the interface, see [Desktop profiling](desktop-performance.md). For battery use on an
iPod, see [iPod internals](ipod-internals.md#testing-and-measuring).

## The method

1. Choose a symptom and a metric. For example, low CPU use during playback can still mean
   high battery use if the phone wakes frequently or keeps the radio active.
2. Estimate the workload. At 44.1 kHz, stereo audio uses 44,100 × 2 × 4 bytes per second
   as `f32` samples. A ten-second buffer holds about 3.5 MB.
3. Record a baseline with a benchmark or profiler. Run it on an idle machine so builds and
   other benchmarks don't compete for resources.
4. Start with the widest stack in the profile. Find out which work you can avoid before
   adding a cache or another setting. If the work is necessary, move to the next stack.
5. For a pure speedup, compare the output bit for bit. If the output should change, explain
   why and compare it with a reference.
6. Repeat the same measurement with the change. Keep the benchmark so others can reproduce it.

## Measure the engine on the host

`tools/perf-host.sh` compares the engine of this checkout with another revision, on this machine:

```sh
tools/perf-host.sh                # against the latest release tag, two runs each
tools/perf-host.sh v0.9.4 3       # against that revision, three runs each
```

It plays minutes of music through the engine on the test clock, with no phone or emulator. The other
revision builds in a scratch worktree, and the two sides run one after the other. The bench is the
ignored test `crates/engine/tests/perf_bench.rs`. Each case prints one line per run:

```text
perf: plain      music  4.00 min | wakes/min     ... | cpu ms/min ... | allocs/min ... | alloc KB/min ... | peak MB ... (growth across all threads) | sound <digest>
```

The rates are per minute of music.

- **wakes/min** counts the engine thread's wakes. While music plays, it should sleep for seconds
  between bursts.
- **cpu ms/min** is the CPU time of every thread except the test thread.
- **allocs/min** and **alloc KB/min** exclude the test thread and stack sampling.
- **peak MB** measures the largest increase in live heap since warmup. It counts every
  thread, including the test harness, because one thread can free another thread's buffer.
- **sound** is a digest of what the test card heard. Under `== sound`, the script says whether the two
  revisions sound "the same" or the output "differs".

Only a comparison made on one machine means anything.

### Run the bench directly

```sh
cargo test --release -p nori-engine --test engine perf_report -- --ignored --nocapture --test-threads=1
```

The cases are `plain`, `equalizer`, `eq10`, `compressor`, `mp3`, `flac`, `opus`, `vorbis`, `aac`,
`alac`, `speed`, `silence`, `gain`, `gaineq`, `change`, `crossfade`, `automix` and `automix-dj`. The
codec cases need FFmpeg. These variables change a run:

| Variable | Effect |
| --- | --- |
| `NORI_PERF=plain,automix` | Runs only these cases |
| `NORI_PERF_MINUTES=10` | Plays each case this long, for a profiler |
| `NORI_WAKES=1` | Prints each sleep's length and the runs of short sleeps |
| `NORI_HEAP_STACKS=<dir>` | Writes where each case allocated to `<dir>/<case>.folded` |

## Profile the CPU and the heap

`tools/flame.py` records any command with samply. It needs samply, and inferno for the SVG
(`cargo install inferno`). Build what it runs with `--profile profiling`, which is release code with line
tables.

```sh
python3 tools/flame.py -o build/flame/x -- <command>                # a command that ends
python3 tools/flame.py -o build/flame/x --for 60 -- <command>       # an app that runs until quit
python3 tools/flame.py --profile build/flame/x/profile.json.gz --since 15 --until 55 --thread <name>
python3 tools/flame.py --profile build/flame/x/profile.json.gz --per-second
python3 tools/flame.py --folded stacks.folded --unit bytes          # the table from heap stacks
```

It writes `flame.svg`, `stacks.folded` and `profile.json.gz` to the output folder. It prints the
functions that take the most CPU, by self time and by total time. `samply load profile.json.gz` opens
the profile in the Firefox profiler.

Inlined helpers show as their caller's self time. To split them, mark them `#[inline(never)]` for one
run, then remove the marks.

`tools/flame-engine.sh` runs flame.py over the engine's bench cases:

```sh
tools/flame-engine.sh automix,mp3 [minutes] [out]       # CPU of the engine's threads
tools/flame-engine.sh --heap automix [minutes] [out]    # where the engine allocates, by bytes
```

It also takes the case `stage`, a plugin's sound stage through wasmtime. The output goes to
`build/flame/<case>` by default.

### Profile the shipping build

`release` is not what ships. `dist` adds fat LTO, builds most code for size and the hot crates at
opt-level 3. Check a change that depends on inlining or the optimization level with `--profile dist`,
and with `CARGO_PROFILE_DIST_LTO=thin` for the desktop and terminal apps, which ship with thin LTO.
Release builds have no LTO, so a non-generic `pub fn` that a hot loop calls in another crate needs
`#[inline]`.

## Benches

Each bench is an ignored test. Run it with `--release`, `--ignored` and `--nocapture`:

| What it measures | Command |
| --- | --- |
| A plugin's sound stage | `cargo test --release -p nori-engine --test engine perf_stage -- --ignored --nocapture` |
| Library index, sync, search, prune | `cargo test --release -p nori-db --test db perf:: -- --ignored --nocapture` |
| Cover decoding and colors | `cargo test --release -p nori-covers --test covers perf:: -- --ignored --nocapture` |
| AutoMix analysis of a minute | `cargo test --release -p nori-player --test pipeline analysis_perf:: -- --ignored --nocapture` |
| Time stretch, the port against the C++ | `cargo test --release -p nori-stretch --test stretch perf:: -- --ignored --nocapture` |
| A plugin decider, one call and a shuffle of 1000 songs | `cargo test --release -p nori-plugins --test plugins decider_calls_cost -- --ignored --nocapture` |
| A plugin's audio stream | `cargo test --release -p nori-plugins --lib sink::tests::a_minute_sent -- --ignored --nocapture` |
| Every call of the core that grows with the library | `NORI_SCALE=1000,10000 cargo test --release -p nori-core --lib scale:: -- --ignored --nocapture` |
| Long lists on the desktop | `cargo test --release -p nori-desktop -- long_lists --ignored --nocapture` |
| Long lists on the web | `node web/check/scale.mjs 10000`, over a [built web client](building.md#build-and-serve-it) |

These tests print a digest of their output, to compare before and after a change:

| Output | Command |
| --- | --- |
| The time stretch | `cargo test --release -p nori-stretch --test stretch compare::digest -- --ignored --nocapture` |
| FLAC, MP3, ALAC, Vorbis and AAC decoding | `cargo test --release -p nori-engine --test engine decoders::digest -- --ignored --nocapture` |
| Opus decoding, by mode, rate and frame length | `cargo test --release -p nori-engine --test engine decoders::opus_digest -- --ignored --nocapture` |

## Measure on a phone with the perf build

[The perf build](building.md#the-perf-build) records what the app costs on a real phone in real use,
with no computer attached. Its page is **Settings › Performance**.

### Run a fair battery test

1. Press **Start fresh** before a series of runs.
2. Unplug the phone for the whole run.
3. Keep the same playlist, volume, output, network and download state for every run.
4. Turn the screen off, and leave the phone untouched for 1 to 2 hours per stretch.
5. Make sure the normal nori app is not playing at the same time.
6. After each run, press **Share report**.
7. Do three runs of each variant. Compare the mAh/h of "Screen off, playing".

### How the recorder splits time

The recorder starts a new interval when charging, screen visibility, playback or
processing settings change. It tracks equalizer, AutoMix, crossfade, offload, hi-res
and bit-perfect playback separately so you can compare runs with the same settings.

| State | How to interpret it |
|---|---|
| Screen off, playing | Use this for playback battery comparisons. |
| Screen off, paused | Check for unexpected background work. |
| Screen on, playing | Compare runs with the same foreground view. The recorder separates the player, other nori pages and other apps. |
| Screen on, paused | Includes display and UI costs. |
| Charging | Excluded from battery calculations. |

The recorder discards intervals under three seconds and keeps completed intervals for
14 days. The current interval (**Now**) is lost if the process exits unexpectedly.

### What each figure means

| Figure | Source |
| --- | --- |
| time | Elapsed realtime, deep sleep included |
| CPU % | The process's utime and stime (`/proc/self/stat`), in % of one core |
| wakeups/s | Voluntary context switches of the app's threads (`/proc/self/task/*/status`) |
| KB/min, GCs | Java heap allocated (`art.gc.bytes-allocated`) and collections run |
| PSS MB | Proportional memory at the end (`Debug.MemoryInfo`) |
| mAh, mAh/h | The whole phone's charge counter (`BATTERY_PROPERTY_CHARGE_COUNTER`) |
| gauge mA | The fuel gauge's current at both ends, as a cross-check only |
| °C | Battery temperature at both ends |
| frames, janky | Frames drawn on screen, those that missed their deadline, and the slowest |
| network | Bytes received and sent (`TrafficStats`) |

Battery drain includes the entire phone. On devices without a charge counter, the report
shows the change in battery percentage. CPU, context switches, allocations and PSS cover
only nori. **wakeups/s** counts voluntary context switches, so it cannot tell you how many
times the phone woke from deep sleep.

Expand an interval to compare the requested and actual AudioTrack configuration, identify
busy threads such as `nori-engine` and inspect up to 150 events. For offload, check the
engine wake lock duration and the chip’s data requests per second.

Android reads counters in `android/app/src/perf`. `crates/perf` groups the intervals,
computes the metrics and writes the report.

### Invariant breaks

Check the start of the report for playback problems detected by
[invariants.rs](../../crates/perf/src/invariants.rs).

| Symptom | Check |
|---|---|
| `stalled` or `offload-starved` | The output has buffered audio but playback stopped advancing. |
| `starved` | The output ran out of audio. |
| `silent` | No output is open, the position is stationary and no download is running. |
| Wrong track or position | A single skip moved by something other than one entry, the displayed song or lyrics differ from the audio, or the seek bar drifted. |
| Missing playback data | An AutoMix queue entry lacks a duration, or the engine still has an old setting after one second. |
| Panic | A Rust thread panicked. |

For the latest three failures, the recorder saves the preceding ten minutes of Kotlin
and Rust logs tagged `nori`.

### Report, benchmarks and self test

Use **Share report** to export device and build details, metrics, benchmark results,
the app log, the crash buffer and the last 400 lines of logcat. Review logs before sharing.

Run diagnostics separately from battery measurements. Their cost counts toward the
active interval.

- **Run call benchmark** compares core calls with equivalent Kotlin operations.
- **Run cover benchmark** measures core image decoding. Browse a few albums first to
  populate the cache. Both benchmarks reuse `android/app/src/bench`.
- **Run self test** exercises playback, controls, offload, live settings changes, lyrics
  and covers for about six minutes. It restores the settings, queue and position afterward.

### The recorder adds no wakeups

The recorder samples on existing events such as track changes, power changes and
foreground transitions. It collects frame timings only while visible and reads logcat
when generating the report or displaying logs.

## Measure Android over adb

These tools read a connected device. They all honor `ANDROID_SERIAL`.

| Tool | Measures |
| --- | --- |
| `tools/cost.sh LABEL [SECONDS]` | CPU, wakeups, frames/s, GCs/min and the busiest threads, from a debug build |
| `tools/meminfo.sh LABEL [package]` | One line of `dumpsys meminfo`, with `libnorimusic.so`'s PSS and the thread count |
| `tools/wakers.py [seconds]` | Which threads wake each of the app's threads, from a scheduler trace |
| `tools/net-check.py [seconds] [play]` | Bytes received against each song the player opened |
| `tools/open-bench.sh <package> "<label>" [times] [flings]` | Frames and janky frames of opening a page and flinging it |
| `tools/scroll.sh <package> [flings]` | Scroll jank of the list on screen |
| `tools/perf-suite.sh <serial> <server-url> [user] [password]` | The whole suite on one device, into `build/perf-results.md` |

- Before `tools/wakers.py`, turn the screen off with `adb shell input keyevent 223` to see what runs
  with it off.
- `tools/net-check.py` shows a song fetched twice. Only this app should use the network meanwhile.
- `tools/open-bench.sh` needs a perf or release build. A debug build composes several times slower and
  is janky anyway. Start it on a list that shows the label first, such as the seeded "Nori Bench 1000"
  playlist in **Library › Playlists**.
- `tools/perf-suite.sh` builds and installs a release build first, and needs the phone past its lock screen. It
  expects a "Bench / Long Play" album, which `tools/dev-server.sh` does not seed.

### Profile the perf build on a phone

The perf build is profileable from adb. For its CPU, run the NDK's simpleperf:

```sh
$ANDROID_NDK_HOME/simpleperf/app_profiler.py -p dev.nori.music.perf \
  -r "-e cpu-clock -f 4000 --call-graph dwarf --duration 30" -lib target/aarch64-linux-android/dist
```

For its heap, start Perfetto's heapprofd on `dev.nori.music.perf` before you launch the app. It counts
only what is allocated after it attaches.

## What to look for

| Symptom | First check |
|---|---|
| High CPU | Inspect the hottest loop for per-sample branches or division, repeated setup and unused generic cases. |
| Heap growth | Compare peak memory and allocations per minute. Use the heap flame graph to find the allocating caller. |
| Excess disk I/O | Check for unchanged rows rewritten during sync, SQLite callbacks into Rust and reads that could use the memory map. |
| Repeated downloads | Compare request URLs and cache keys. Batch related requests while the network radio is awake. |
| Idle redraws | Count frames with a static screen. Trace which control requests the next frame. |
| Frequent wakeups | Inspect short sleeps with `NORI_WAKES=1`. Look for an early timer or a plugin still receiving events after unsubscribing. |
| A slow plugin | Count host calls per buffer. Move work out of the sample loop. |
| Binary growth | Run `cargo tree -d` and check whether a single function pulls in an entire library. |

If you change a dependency's hot loop, vendor the dependency under `vendor/` and document
the patch in its `NORI.md`. Compare output digests before and after the patch.

## Rules for fast code

- Store data in access order. Use a flat `Vec` for positional access, parallel arrays to
  scan one field across many records and a `Vec<u64>` bitset for packed flags.
- Keep audio buffers allocation-free. Reuse slices or inline arrays. Branch on the mode
  once per buffer and walk contiguous runs in a ring so the compiler can vectorize the
  loop without per-sample division or remainder operations.
- Share decoded audio across consumers and analyze each song once.
- Expect libraries, playlists and queues of ten thousand songs. A list makes only the rows
  near sight. A change of one song, such as the next one playing, must not copy, compare or
  send the whole list: pass places in it, share the songs (`Arc`) and send what changed.
  The benches above show how a call or a page grows.
- Store queryable data in SQLite columns. Reserve JSON for API responses. For natural
  sorting, persist `nori_db::natural_key` so SQLite can compare bytes directly.
  Keep migrations in `crates/db/src/upgrade.rs`.

## Further reading

- Brendan Gregg: [the USE method](https://www.brendangregg.com/usemethod.html) and
  [flame graphs](https://www.brendangregg.com/flamegraphs.html)
- [The Rust Performance Book](https://nnethercote.github.io/perf-book/)
- Ross Bencina:
  [real-time audio programming](http://www.rossbencina.com/code/real-time-audio-programming-101-time-waits-for-nothing)
- SQLite: [WAL](https://www.sqlite.org/wal.html), [FTS5](https://www.sqlite.org/fts5.html) and
  [memory-mapped I/O](https://www.sqlite.org/mmap.html)
- Android: [power](https://developer.android.com/topic/performance/power),
  [Baseline Profiles](https://developer.android.com/topic/performance/baselineprofiles/overview),
  [Perfetto](https://perfetto.dev/docs/) and
  [simpleperf](https://developer.android.com/ndk/guides/simpleperf)
