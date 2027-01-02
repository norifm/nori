# Testing

Run commands from the repository root after installing the [build tools](building.md).
Start with [which tests to run](#which-tests-to-run) for your change.

Test shared behavior in Rust. Use the virtual clock for timing. Run a device check when the
result depends on the platform, such as audio output, Media3, the media session, JNI or
the layout of a screen. When you add a device check, document what it covers here and why
the Rust test alone can't catch the failure.

## Which tests to run

Run a focused test as you work. Before merging, check the combined change against the reported
case and any earlier regression it could bring back. Repeat the checks affected by later edits.
Intermediate commits need no separate full run.

Use CI results for the checks that ran on the revision under review. Check the job list and the
paths it covered. Run missing checks locally or report the gap. A skipped job or a build alone
cannot confirm the behavior of a running app.

For documentation alone, check the instructions and links you changed. If you edit `AGENTS.md`
or the [crate map](../../crates/README.md), run `tools/check.sh rust -p nori-testdir --test checkout agents_map`.

Use the [shared build queue](building.md#share-the-machine-with-other-worktrees) for heavy commands.
Choose the checks that exercise the change.

| Change | Focused check | Additional coverage |
| --- | --- | --- |
| Rust | `tools/check.sh rust -p <crate>` | `tools/check.sh changed` tests affected crates and runs Clippy |
| [Nori's networks](../../crates/beat-model/README.md) | `cargo test -p nori-mix --features neural-beats --lib -- automix::lead automix::neural automix::beats` checks scores, downbeats and what the ends tell of the whole song | `cargo test -p nori-player --features neural-beats --test neural_memory -- --nocapture` measures peak heap and checks that the worker releases its buffers |
| Shared code used by web or iPhone | `tools/check.sh web` or `tools/check.sh iphone` | Check both builds if both use the change |
| Web client | `tools/check.sh web` | [Browser checks](#test-the-web-client) for the affected flow |
| Desktop input or window behavior | [Desktop tests](#test-the-desktop-app) | `tools/desktop-window-check.sh` for X11 and Wayland |
| Android | [Kotlin unit tests](#run-the-kotlin-unit-tests) or `tools/check.sh android` | `tools/smoke.sh` and relevant [device checks](#run-the-device-checks) |

Use `tools/audio-e2e.sh --list` and `tools/feature-e2e.sh --list` to find device checks.
Select the relevant sections with `--only`. For a feature release, run both full suites, check
an upgrade from the previous release and run each client.

Use `tools/check.sh rust --workspace` and `tools/check.sh clippy --workspace` for broad changes
when CI leaves gaps. A PR with equivalent coverage needs no duplicate local run.

`tools/check.sh changed` builds just the affected packages and the repository checks for a
terminal-only or desktop-only edit. On a nightly toolchain they get
[the workspace's features](building.md#share-the-machine-with-other-worktrees). On stable, changes that
reach both clients build the whole workspace, and for an integration test edit the script asks Cargo which
features the workspace enables on the test's crate. This keeps tests behind features such as
`nori-engine/core` in the run.
Passing tests are reused when their crate, its workspace dependencies, and the shared build inputs
match the last check, in a later shell or agent session too. If you then
edit a developer guide, the repository checks run again and other passing tests stay cached.
For the crates that do need a check, `tools/tested.py` compares the built test programs with those that passed
before, in any worktree on this machine. The linker leaves out what a program never calls, so an edit in
`nori-core` rebuilds dozens of programs but changes only a few, and only those run. Files that tests read, such as
`testdata`, count as part of a program. Files outside a crate must be listed in `READ_BY` in
`tools/affected.py`, or CI and this check miss edits to them. Environment variables that tests read belong in
`READ_BY_TESTS` in `tools/check-changed.py`.

A failed test doesn't stop the run, so you see every failure at once, and the next check repeats only the programs
that failed or changed.
Clippy still runs, beside the tests, and prints its report after theirs. To run the selected tests again, use
`NORI_RETEST=1 tools/check.sh changed`.

### Which regression tests to keep

Every fix needs evidence in the PR. Show what failed before and what happens after the fix.
For a visual change or a device-specific problem, a recording, trace or temporary test can
show the result. Include the steps so someone else can repeat the check.

Keep a test when it catches a realistic failure that existing checks miss and the failure
would disrupt normal use or put data at risk. Give shared logic, playback, persistence,
synchronization and recurring bugs focused coverage. For example, a test that saves a profile
and reopens it can catch the loss of settings absent from the edit form.

Extend an existing test or table at the lowest layer that reproduces the failure. If only a
real client can reproduce it, check that client. For a small visual adjustment, before and
after screenshots usually suffice. Remove temporary tests before committing.

When requesting a test in review, name the regression and explain why existing checks miss it.
Preserve earlier coverage. If a test makes an incorrect assumption, explain the change and
show how the original case remains covered.

### Check a queue drop

For a drag, check the first frame after the order changes as well as the final order. Advance
the test clock without drawing a frame between the drop and the update. A 16 ms timer can
expire before a busy window paints.

For a device check, record one move between two distinct titles with the queue at rest before
and after. Run the following with the left, top, width and height of the area containing both
titles in pixels. Keep playback controls and the clock outside that area.

```sh
python3 tools/check-queue-drop.py drop.mp4 136 460 240 192
```

The check uses FFmpeg and reports the frame where the titles reached their new order and
whether they jumped back. Run it separately with shuffle on and off. A clip that includes the
reverse gesture will look like a jump back.

### What CI runs

The [Checks workflow](../../.github/workflows/checks.yml) tests the proposed merge for every
PR into `master`, including PRs from forks. It compares that merge with its first parent.
A later docs edit keeps the checks for code changed earlier in the PR.

On `master`, one run finishes while the newest pending push replaces earlier pending pushes.
CI compares against the most recent successful first-parent commit it can find. If none is
available, all checks run. Candidate pushes compare the previous and current tips. To run all jobs,
use **Actions › Checks › Run workflow**. CI also runs all jobs if it cannot read the previous tip.

The `changes` job checks translations, issue forms, Nix source pins, release scripts and job
selection. On PRs it also checks changed lines for whitespace errors. A docs or template edit can
check the crate map and paths in `AGENTS.md` without building the workspace. The final `CI`
check requires every selected job to pass. A skipped job counts only when the change did not require it.

Editing a client job in `checks.yml` runs that job alongside the checks for the rest of the PR.
Changing the final `CI` job or shared workflow settings runs all jobs. Adding a test
after job selection or editing a release workflow alone keeps the run to `changes` and `CI`.
The reusable Android and Nix workflows each select their own job.

For iPhone source changes, CI compiles the app and widgets with the release Swift compiler
and checks the Objective-C audio bridge. The manual Checks run also builds Rust and packages
the IPA. Rust-only edits skip the Swift build.

For Rust, `tools/affected.py` selects changed crates and their dependents. Shared build inputs
and edits to the selection scripts run all client checks. A rename counts at both paths.
Editing a Rust integration test selects its crate and the repository checks. Fixtures and helpers
under `tests/common/` can also affect other crates. For example, the host uses the engine's
virtual sound card. Changes under `tests/` alone skip the Android and iPhone builds.
When only `nori-testdir` needs Rust checks, the `changes` job runs its tests and Clippy.
For example, editing `web/compress.sh` runs those checks and the web job. Editing
`crates/testdir/src/lib.rs` still checks the clients that use the library.

Focused runs use the library and integration caches in parallel. They keep workspace doctests,
skip the engine integration target and limit binary and integration builds to selected targets.

For a full run or a change that reaches `nori-engine`, one runner takes the engine's integration tests,
another the binaries and the other integration tests, and a third the library tests. On full runs,
the engine runner also takes the player pipeline and AutoMix library tests (`nori-mix`).
Check all three results for the total.
The second runner also runs the doctests and builds the examples. When the change selects
specific crates, it only links their binary and integration tests. Each runner caches the targets
it builds. Only the engine runner keeps incremental compiler data for the engine library and
its integration tests. This lets small edits reuse parts of those targets without saving
incremental data for the whole workspace.

Master can skip identical test programs that passed on master. PRs can also reuse
their own results. Manual runs start without test results. Linux jobs share Cargo downloads.
For desktop-only changes, the Rust job runs nextest on `nori-testdir` and keeps the workspace doctests. Desktop tests and workspace Clippy run separately.

Changes to the flake or Nix packaging evaluate the flake and check each Linux package separately.
When pushes are batched, master looks for each derivation on the PRs merged since its last
successful check.
It reuses a result only when GitHub confirms the same repository, PR head, successful Checks
run and matching package. A cache miss with no matching result builds the package from source.
A manual run builds every package. The checks skip release optimization for both clients.
Master keeps Skia in the Actions cache and uploads each client's compiled Cargo dependencies
as a separate artifact. A third artifact holds the desktop interface compiled from the real
Slint sources and fonts. Changes to other workspace code can reuse it. Only Checks pushes
to master can seed these artifacts. The package check still builds the clients from source
and tests the installed commands.
The Rust jobs run Cargo integration tests, so changes under `crates/*/tests/` leave the two Nix
packages unchanged. To build both packages locally, run `nix flake check`.

- Desktop checks run the window and playback tests on X11 and Wayland, including touchpad
  scrolling on Wayland.
- Web checks sign in to a local Navidrome server and browse the library in headless Chrome.
- Android checks run Kotlin unit tests, start the debug APK on an API 36 emulator and
  exercise search, playback controls and queue edits.

The Full release workflow runs the search check against the selected commit. It also opens the
signed x86_64 APK on API 26, 32, and 36 emulators before it assembles a release.
`tools/android-startup.sh` checks the Activity, its first frame, and the Android crash and ANR logs.
These checks run after Android loads the APK, where Rust tests cannot reach.

## Run the Rust tests

```sh
tools/check.sh rust -p nori-engine                   # one crate
tools/check.sh rust -p nori-player --test pipeline   # the player end to end on a virtual clock
tools/check.sh rust --workspace                      # everything but the doctests
tools/check.sh rust-doc --workspace                  # the doctests, which nextest skips
```

The tests need two things that are easy to miss:

- FFmpeg 8 or newer on the `PATH`, to encode the engine's fixtures. Without FFmpeg, those tests print
  "ffmpeg is not installed: skipped" and pass. FFmpeg 4 cannot make the gapless fixtures.
- The `wasm32-wasip2` target, for the plugin host's tests: `rustup target add wasm32-wasip2`. Without
  it, a test fails with "the fixture builds (rustup target add wasm32-wasip2)".

### Test Subsonic servers

Start Docker and make sure Rust stable and FFmpeg are on the `PATH`. From the repository root,
run the full set or name the servers you want to check.

```sh
python3 tools/subsonic/run.py                  # all servers
python3 tools/subsonic/run.py gonic airsonic   # just these two
```

The [runner](../../tools/subsonic/run.py) builds the HTTP test once and starts each server
with a disposable account and generated tracks. The [Rust test](../../crates/http/tests/subsonic.rs)
checks sign-in, library sync, search, album tracks, the audio stream, favorites and playlist edits.
Navidrome also checks switching between two libraries. Ampache uses the generated API key as the
password for token authentication. Supysonic uses legacy authentication. Subtidal only checks
sign-in errors for a missing Tidal session and a wrong password, so it needs no Tidal account.

Ordinary Rust test runs skip it. The [Subsonic servers workflow](../../.github/workflows/subsonic.yml)
runs it on relevant PRs, weekly and on request. CI uses `--parallel` to check two servers at a time.

### Where the harnesses are

- `crates/player/tests/pipeline` runs the whole player on a simulated output.
- `crates/engine/tests` runs the player on its own thread, on the virtual clock in `tests/common`.
- `crates/core/tests/scenario.rs` runs whole flows against an in-memory server. `tests/remote.rs` runs
  remote control between paired devices and jams through an in-memory sync server (`nori_sync::hub`).
  A jam's host there reaches the server late, in order, as over a slow mobile network
  (`HubSockets::lag`), so a message that depends on arriving before another shows its bug.
- `crates/android/src/track.rs` tests the AudioTrack writer on simulated tracks, `track/air.rs` two of them
  mixed as AudioFlinger does, and `track/whole.rs` the whole engine over that, against the songs' own
  samples. `lib.rs` checks every JNI method against its Kotlin `external fun`.
- nori-cli and nori-desktop test their screens with ratatui's `TestBackend` and Slint's testing backend.
- nori-testdir checks that every test file is in a test binary, that the crate map matches the
  workspace and that paths in `AGENTS.md` exist.

These files in `crates/engine/tests` cover the engine's harder cases:

| File | What it checks |
| --- | --- |
| `paths.rs` | Offload on a simulated audio chip |
| `stretch.rs` | Stretched mixes |
| `estimated.rs`, `transcode.rs` | Estimated transcode lengths and their 416 answers |
| `hung.rs` | Streams that hang |
| `silent.rs` | The engine never plays silence instead of music |
| `one_fetch.rs` | One fetch per song |
| `replan.rs` | Settings changed while a song plays |
| `album.rs` | Albums stay gapless |
| `along.rs` | Jam guests listening along |
| `pushed.rs`, `driven.rs`, `later.rs` | Pushed and late-decoded songs, for the web client |
| `decoders.rs` | FLAC, ALAC and Opus decoding, with a digest to compare a change against |
| `core.rs` | The core's queue |

### Kotlin twins

For code ported from Kotlin, run `tools/twins.sh` after editing either implementation.
It runs the Kotlin fixtures in `crates/*/testdata/twins/*.kt` on the JVM and writes
the expected outputs next to them. `crates/core/tests/twins.rs` compares the Rust results
with those files. Review any fixture changes before committing.

## Write a Rust test

Check an observable result. A test must fail when the behavior it protects breaks.
Use table tests for related cases and keep assertions outside optional branches.

### Register a new test file

- `crates/engine`, `crates/core`, `crates/host`, `crates/plugins`, `crates/http`, `crates/covers`,
  `crates/db`, `crates/stretch`, and `crates/testdir` set `autotests = false` to merge integration tests
  into one binary per crate. A new test file needs a `[[test]]` entry in
  `Cargo.toml`, or a `#[path]` module in `tests/main.rs`.
- A new file in `crates/player/tests/pipeline` needs a `mod` line in its `main.rs`.
- If you forget, nori-testdir's `every_test_file_is_registered` test fails and names the file.
- A test finds files in the checkout through `std::env::var("CARGO_MANIFEST_DIR")`, read at run time;
  Cargo, nextest and the Bazel rules set it. `env!("CARGO_MANIFEST_DIR")` compiles one checkout's path
  into the test.

### Keep time on the virtual clock

Advance time with the rig's `run`, `wait_for` or `until`. Signal external wakes through
`Virtual::woke_engine`. Assert on the frames the simulated audio device received.

The clock pauses for the loader and pending reads. Register waits from fixture threads
so scheduling differences don't change playback timing.

| Fixture needs to wait for | Use |
| --- | --- |
| A virtual timestamp | `Virtual::wait_until` |
| A timestamp or a condition | `hold_until` |
| A condition while time advances | `hang_while` or `Gate::hold` |

Use `nori_testdir::STUCK` to detect hangs. Don't use wall-clock time or `thread::sleep`
to assert playback timing.

### Keep the suite fast

- Make each test song once per binary, cached by length and seed, as `music()` in `engine.rs` does.
- Give a table of slow cases a thread per case (`each` in `automix/tests.rs`), or make one test per row.
- Tests use the [development profile](../../Cargo.toml). Audio processing, decoding and AutoMix
  are optimized. Keep test data small for unoptimized code such as nori-core.
- Default settings ask ListenBrainz and lyrics services, and a slow answer holds up a test. Open sessions
  on `Patient` (`crates/host/tests/common`), which reaches only `IP:port` addresses, or turn
  `third_party_lookups` off.
- Process-wide state (the core's queue, the active client, the AutoEQ fetch, the watch hook) needs its
  own test binary. Otherwise, the test must filter to what it made itself.

### Change the stored settings format

`crates/settings/tests/stored_format.rs` fails when a stored key or encoding changes. If you meant the
change, run the test with `NORI_BLESS=1` to write a new golden copy.

### Read a failure

Compare expected and actual song IDs and positions. Check the last entries in `rig.events`
or the planner log for `Error`, `Stopped` or `Bridge`, then trace back to the first divergence.

- **“The engine did not go to sleep”** means the engine failed to settle within 120 real
  seconds. Check for a blocked thread or busy loop.
- **Only fails under load** often points to a fixture thread waiting outside the virtual
  clock. Rerun the same case with `--exact NAME` and compare the event order. Replace
  timing assumptions with an explicit condition.

### Compare against a reference render

For changes during playback, `crates/engine/tests/common/reference.rs` renders expected
audio offline, switching at the frame logged by the engine. The `*_changes_seamlessly*`
tests compare that render sample by sample with the simulated output. Where no exact
reference exists, use `reference::clicks` to detect discontinuities.

For Android, `crates/android/src/track/air.rs` simulates mixer timing, including late and
irregular Bluetooth timestamps. Check that each frame plays once without gaps or clicks.

### Find standout AutoMix transitions

To test unfamiliar music, run
`python3 tools/automix-panels.py catalog.tsv --panels 2 --queues 30 --seed 37165 > panels.tsv`.
The tab-separated catalog needs `song_id`, `artist`, `title` and `genre`. This example
needs 240 distinct artists and titles. Each queue pairs one outgoing song with
three alternatives. Use `--exclude prior.tsv` for each earlier catalog.
Keep one panel untouched until the changes and selection criteria are fixed.
Use the default random draw for the main result. Report `--sampling broad`
(more varied outgoing genres) and `--sampling stress` (same and different
genre options per queue) separately. Check aliases and collaborations by hand.
Keep the `panel` column on the renders. The scorer rejects a song that appears
in two panels, even in opposite roles. For fully rated panels it reports how
many clips you would need to hear in rank order to find half of the FIRE mixes.
It counts everyone tied at that point and reports how many BAD mixes slip in.

After rendering, run `python3 tools/automix-score.py mixes.tsv > ranked.tsv` with NumPy and ffmpeg.
Give each local render at least six seconds on each side of the bass change. The tab-separated
header needs `outgoing`, `incoming` (song IDs) and `clip` (relative to the manifest).
Add `handoff_s` when the change is off center. For long blends include
`exit_s`, the time of the last outgoing sound, including any tail. Leave at
least two seconds afterward. The tool checks the clip length and reports
the drop between the 800 ms windows on either side as `exit_drop_db`.
A positive value means the music got quieter. Listen through the exit
even when the score around the bass change looks good.

The `groove` column measures whether a low pattern returns every two beats
and a midrange figure every four beats after the handoff. It contributes
to the offline score. The live DJ picker uses the song's stored bar analysis
and the planned faders because it runs before the mix plays.

Sort `risk` highest first to check suspect arrivals, including highly ranked
ones. It compares 1.5-second attack patterns with other passages in the
first eight seconds after the handoff, allowing small changes of speed.
A strong match in forward order compared with reverse lowers the risk.
Zero means no advantage over reverse. A quiet solo can also score near
zero. This is a listening cue, independent of the FIRE estimate.
The earlier measure of level and tonal changes is now called `imbalance`.

Check `rise_db` for a sudden entrance even when the fade looks long.
Within three seconds of the handoff, the tool finds the largest increase
that lasts through two half-second windows. It uses median power in
100 ms blocks and caps the range at 30 dB. `rise_ms` locates that change
relative to the handoff. Positive times are later. `fall_db` and `fall_ms`
measure the reverse, a drop from two established half-second windows
into a quieter half second. Intentional changes also register, so neither
measurement lowers the FIRE score.

Include the full ending before a suspected pause. `quiet_ms` measures
the longest near-silence anywhere in the render, even before the scoring
window. `quiet_start_ms` locates it relative to the handoff. The tool uses
100 ms blocks at least 50 dB below the 95th percentile of block power.
Check the original recording for intentional rests and leading silence.

For a timing check, add `beats_s` with space-separated times in seconds from
the start of the clip. Use at least four expected attacks on the planned
playback clock, including tempo changes and delays. Keep 120 ms clear at each
clip edge. Compare `attacks` with `expected` before reading the median signed
`offset_ms` and absolute `p90_ms`. Positive offsets are late. The detector
looks within 90 ms of each beat. It leaves timing blank below four clear
attacks. Low coverage, syncopation or two active drummers require listening.
An attack in the rendered mix can come from either deck. To check for two
distinct hits, supply `out_solo` and `in_solo` paths to isolated renders of
the same plan. Silence the other deck without moving the clocks. Keep all
three clips the same length and mark only beats both decks should play.
Check `paired_attacks` first. The scorer reports median incoming lateness
in `deck_offset_ms`, absolute separation in `deck_p90_ms`, and the change in
lateness per second in `deck_drift_ms_s`. Blank values mean too few clear
pairs or inconsistent timing. These measurements do not affect the rank.

Add `--blind panel --seed 42` to create numbered links to the top tenth and an equal
number of random controls. Give listeners only the numbered clips. Keep the key
private until they finish, then fill in `panel/key.tsv`. Rate the transition itself
`BAD`, `OK`, `GOOD` or `FIRE` for an exceptional mix. Compare the two groups in the key.

For a broader search, add `--diverse` to the blind command. The discovery
panel favors new songs in either role among the top third, then fills the
remaining slots in score order. This can surface more artists at the cost of
missing several great transitions from one song. It leaves the score, normal
ranking and playback unchanged. Use a fully rated manifest to compare the
discovery panel with the original top tenth.

To check how often the shortlist misses exceptional mixes, use a fully
rated manifest. `fire_estimate` estimates the fraction of FIRE ratings at
a given score from 316 individually rated pairs. `audition` marks estimates
of at least 21%. This cutoff prioritizes listening and can miss good blends
on unfamiliar material. Keep both artists out of training when testing it.
Use `--unseen-from training.tsv --unseen-from development.tsv` to reject a
panel if a song ID occurs in either role in a previous manifest. Use stable
IDs across the files. Check artist overlap and alternate releases separately.
The report counts missed FIRE and selected BAD clips only for fully rated
groups. Compare the expected FIRE count against the actual total. The Brier
score averages squared probability errors over every clip, including those
below the cutoff. Lower is better on the same panel.
Add `--screen` to the blind command to sample equal numbers above
and below the cutoff within each outgoing genre. Genres with no comparison
remain in the report. The balanced panel alone cannot measure recall.

To test which song to play next, add `--matched` to the blind command. Each adjacent
pair starts on the same song. One clip is the top pick and the other is a random
alternative. If several shuffles start on the same song, give each draw a
distinct `queue_id` and use it for all alternatives in that draw. Otherwise
the tool pools them and can compare songs that never competed for a slot.
Ask for a preference or tie as well as a grade for each clip.
The report counts a queue only when every candidate has a rating. It shows
how often the winner was exceptional when at least one such choice existed.
Within-queue AUC compares candidates for the same outgoing song, giving each
queue equal weight. Only queues with both outcomes count toward that metric.
Add an optional `outgoing_genre` column to break down results by genre. Use
the same label for every appearance of an outgoing song. Check the sample
counts before drawing conclusions about a genre.

Use `--blind panel --challenge` to hear cases where those two judgments
disagree. It pairs the highest score with the lowest risk in the same
queue, skipping queues where the winner already has the lowest risk.
A tie among alternatives goes to the higher score. The report shows
the change in FIRE and BAD counts on fully rated disagreements. This
deliberately selects difficult comparisons. Keep a random control panel
for measuring the overall success rate.

To compare a proposed FIRE detector, freeze its predictions before listening.
Add a finite `candidate_score` to every row, with higher values meaning
better. Use one render per pair per queue. Run with `--compare` to compare
both rankings on the same clips. Include `transition_kind` from the plan
to see where the score works. Check FIRE against GOOD alone as well as
against all other ratings. A detector can learn to avoid bad choices
without recognizing exceptional ones. When FIRE is rare, compare average
precision with the fraction of FIRE clips in the panel. This gives credit
for finding exceptional mixes early across all score thresholds, grouping
equal scores together. The top tenth includes all ties at its boundary.

On fully graded queues, check how often the selector misses a GOOD or
better option and how often the mixer provided none. Contested FIRE
counts exclude queues where every choice or no choice earned FIRE.
The within-queue FIRE versus GOOD comparison gives each qualifying
queue equal weight. It tests whether the selector can recognize the
better transition from the same outgoing song.

To try the frozen audio model, use
`python3 tools/automix-score.py mixes.tsv --texture --compare` on a
manifest without `candidate_score`. It measures changes in tone and attacks
on either side of the handoff. The output keeps the original score and
adds a relative rank for comparing alternatives. It also works with
`--independent` and `--variants`. When grading a saved key, omit `--texture`
so the stored predictions stay fixed. A high rank can still hide an
audible defect. Check BAD selections separately on a fresh panel.

For a transition that holds a singer back, check the engine log for
whether the singer was removed or turned down. A virtual clock can
outrun separation. Record the path for each clip and compare both
paths when testing the same plan.

Add `--blind panel --compare` to hear only draws where the two winners
differ. A tie keeps the higher original score. Rate both winners in each
comparison to see counts of FIRE, GOOD or better, and BAD for changed
picks. Check how often a new BAD replaces a better mix even when the
total stays flat. Include `outgoing_genre` to see these swaps by genre.
Use the complete rated set for overall AUC and top-tenth yield.
A panel selected for disagreements cannot estimate those figures.

To compare two shuffle selectors on the same renders, run
`python3 tools/automix-score.py replay.tsv --winner-grades grades.tsv`.
Include every draw in the replay with columns `group`, `queue`, `outgoing`,
`shared` (previous winner) and `candidate` (new winner). Copy just the changed
rows to the grades file and add `before` and `after` ratings. Optionally add
`preferred_new` with `1`, `0`, `tie` or `-` for no vote. The preference share
includes ties and excludes missing votes.

Keep development and held-out draws in different groups. The report counts
gains and losses across all draws in each group. Its bootstrap intervals
keep repeated draws from one outgoing recording together. Incoming songs
and listeners can still recur. When the mixer itself changes, compare
renders even where the same song wins.

For a full evaluation, put labels in a `rating` column of the original manifest and rerun
to see how many standouts made the top tenth. Keep both songs out of the
development set when testing on new music. The shortlist gives each ordered pair one slot per queue.

For standalone FIRE labels, run with `--independent --blind panel --identical 6 --seed 42`
on a manifest with at least six transitions and one version per ordered pair
per queue. Listen to the numbered clips individually in order. Keep
`panel/key.tsv` private until grading is complete. Give each clip a grade
on its own merits, even when several deserve the same grade. Put the grades
in that key's `rating` column and run the tool on `panel/key.tsv` with
`--independent` alone. It checks repeat agreement and changes across the
FIRE threshold. Only first presentations count toward quality metrics. If the manifest
includes a frozen `candidate_score`, the key preserves it for a comparison
against the audio score on the same standalone grades.

To check whether two listeners hear the same standouts, have them grade
the same clips separately. Add the other listener's grades in a
`second_rating` column. The extra report counts agreement and reruns the
ranking with the lower grade for each clip. Both listeners must give FIRE
for a hit and either can flag BAD. Missing grades suppress this comparison.
The original results still use the first listener's grades.

The independent panel includes every clip, takes one alternative per
outgoing song in each round and adds six hidden repeats in this example.
Use separate listeners for alternatives when possible. Keep these grades
separate from side-by-side preferences. A winner can still be a weak mix.

To test changes to the mixer itself, give each song pair exactly two rows in
the same version order. Run with `--blind panel --variants --identical 2 --seed 42`
for two or more comparisons. This keeps both renders in the listening panel
before ranking can discard one, randomizes the order and hides two additional
pairs of identical clips. Mark the preferred side or a tie and any audible
defect separately from the grade. Report the identical controls separately.
A preference on a control is a reason to double-check small differences.

Copy grades back to the original manifest and rerun with `--variants`
alone. This mode keeps both versions in manifest order. It reports grade
changes and tests whether the scores can tell a better edit of the same
two songs from a worse one. Only pairs with two grades contribute. For
FIRE or BAD discrimination, exactly one clip must have that grade.
The report also measures how often the higher grade ranks first.
It averages accuracy by outgoing song and again by incoming song so one
repeated intro or ending cannot dominate both figures. Equal scores earn
half credit. Equal grades give no ranking evidence.

To test a new detector, add a finite `candidate_score` for every render
before collecting grades. Higher means better. The report compares both
rankings on the same edits, including how often each places FIRE first
and BAD last. The separate risk measure uses higher values for more risk.

A steady pulse or a strong bass return can score well even when two leads fight.
Check that the last word, the pickup and the following bars all work together.
The separate risk score helps pick cases to inspect alongside the playback tests.
Check high `spike_db` values even on highly ranked mixes. Listen at `spike_ms`
milliseconds relative to the handoff for a click or a beat that briefly returns.
This measures an isolated edge in the mono render. A drum can produce one too.
Keep testing both channels at the mixer’s native rate for sample-level defects.

## Run the Kotlin unit tests

```sh
tools/with-resource.py build ./gradlew :core:testDebugUnitTest :app:testDebugUnitTest
```

They need no device, and cover what the Kotlin keeps: queue edits, the player's cover, the stream
bridge, formatting and the screens' state. `InitOrderTest` checks that no field a constructor's thread
reads comes after the thread starts.

## Run the device checks

[Install a debug build](building.md#build-the-debug-apk-and-install-it-on-the-emulator)
on an isolated device. In the shell where you'll run the tests, select the device and
**set the server explicitly**. The scripts default to the [real server](#use-the-real-server)
if `NORI_E2E_SERVER` is unset.

```sh
export ANDROID_SERIAL=emulator-5554
export NORI_E2E_SERVER=local
tools/smoke.sh
```

The script starts the local server and its proxy when they are not running. It prints a PASS or FAIL
line per check and exits non-zero on a failure. A failed check saves the accessibility tree and a
screenshot under `build/e2e/<serial>/failures/`.

### Choose the sections

`tools/smoke.sh`, `tools/audio-e2e.sh` and `tools/feature-e2e.sh` take the same options:

```sh
tools/audio-e2e.sh --list                       # the sections
NORI_E2E_SERVER=local tools/audio-e2e.sh --only tuning,restart
NORI_E2E_SERVER=local tools/feature-e2e.sh --only lyrics-services  # opt-in
```

### Use the real server

Without `NORI_E2E_SERVER=local`, the checks use the server in `~/.music.pass`. Its lines are the URL, a
blank line, the user name and the password. Never play or stream a provider (`ext-`) song on the real
server: the request makes the server download it.

### Run checks on several emulators

`tools/device-check.sh` leases the first free device in `NORI_E2E_DEVICES` for the install, the checks
and the cleanup. A job waits when every device is taken. Start the emulators first, as
[Building](building.md) shows.

```sh
export NORI_E2E_SERVER=local
export NORI_E2E_DEVICES=emulator-5554,emulator-5556
tools/device-check.sh --install android/app/build/outputs/apk/debug/app-debug.apk smoke
tools/device-check.sh audio --only tuning,restart
```

- `smoke.sh`, `audio-e2e.sh` and `feature-e2e.sh`, run directly, lease their `ANDROID_SERIAL`.
- Do not drive a leased device with `tools/app.sh` or adb from elsewhere.
- Each emulator gets its own Navidrome account (`nori-e2e-<serial>`), proxy port, terminal peer and logs.
  The music library is shared.
- `emulator-5554` uses proxy port 4534 and `emulator-5556` uses 4536. For other serials,
  `NORI_E2E_PROXY_PORT` sets the port.
- A check stops when something other than the proxy answers on its port, such as an SSH tunnel to
  another computer's server. That server has other song ids, which mix with the stored ones. Free the
  port, or set `NORI_E2E_PROXY_PORT` to a free port.

### Helpers for device checks

Use `tools/app.sh state` to inspect the debug app. `open`, `play`, `set` and `do` need
an active screen. If a command fails on startup, check whether the profile opened.

- `do "group <name>|<user>|<user>"` creates and opens a group from two saved accounts.
  Use `song:<id>@<user>` or `album:<id>@<user>` to target one member.
- `do "signin <url>|<user>|<password>|<Name>: <value>"` adds a request header at sign-in.
- `forget <name, user or kind>` removes **every** matching profile. Use test data only.

For synchronization use [`tools/e2e-lib.sh`](../../tools/e2e-lib.sh). Reserve fixed durations
for behavior that specifically depends on elapsed time, such as a 20-second pause.

| Task | Helper |
| --- | --- |
| Wait for a state field | `wait_for <field> <value> <timeout>`. Use `!v` for inequality or `>n` and `<n` for numbers. |
| Wait for a successful command | `wait_until <timeout> <command>` |
| Detect audio output | `sounds` or `silent` checks AudioTrack. |
| Test media keys with the screen off | Use `screen_off` and `media_key`. A window key event can be dropped without focus. |
| Type into a field | Wait for `field_focused`, then call `fill_field`. Sending several key events together can lose characters. |
| Inspect a list | Call `scrolled_to` before `tools/ui-dump.sh`. Rows behind the player are absent from the accessibility tree. |

For a time-limited action like Undo, act before dumping the tree. A dump can take a second.
`feature-e2e.sh` keeps one accessibility connection open on Android 14 and later, where a dump of a screen
at rest takes 0.1 to 0.3 seconds. One that moves is read after a second at most. No other accessibility client, such as `uiautomator`, can connect while it runs.
`NORI_UI_SESSION=0` goes back to a connection for each dump.
A device disconnect lasting over 30 seconds stops the run. A normal adbd restart should
finish within that limit.

The `remote` and `youtube-music` checks use `host_peer` to run the terminal app in tmux
with `--silent-output`. Jam checks require an octo-fiesta relay on `localhost:5274`.
`tools/jam-server.sh` uses the adjacent checkout or `NORI_OCTO_ROOT`.

## The local server

`tools/dev-server.sh` starts Navidrome with Docker or Podman. Check port 4533 first.
The script reuses a Navidrome instance already listening there. For a fresh fixture,
sign in as `admin` with password `admin`. Use `http://localhost:4533` from the host or
`http://10.0.2.2:4533` from an Android emulator.

The first run generates music with FFmpeg under the main checkout's `.dev/` directory.
All worktrees share it unless you set `NORI_DEV_ROOT`. If generation stops midway,
rerun the script. It moves only completed tracks out of `.dev/parts/`.

For the full fixture list, see [the generation script](../../tools/dev-server.sh).
Use these tracks when reproducing a failure by hand.

| Behavior | Fixture |
| --- | --- |
| Timed lyrics | **Long Album**, tracks 05 and 06 |
| Transcoding and cross-album transitions | **Far Side**, especially “Far Song One” |
| ALAC decoding and M4A seeks | **Nori Codecs / Lossless** |
| Status bar contrast and favorites | **Pale Ink / Paper Sleeve** |
| Long playlist scrolling and filtering | **Nori Bench 1000** |
| Web playback and transitions | Alpha Waves and Beta Band, **First Light** and **Second Wind** |
| Animated covers | **Midnights (Deluxe)** |

### The lying proxy

Each emulator signs in as `nori-e2e-<serial>` through `tools/lying-proxy.py`.
For `emulator-5554` the proxy listens on port 4534. It overstates transcoded lengths
by 25%, closes the response early and returns HTTP 416 for ranges past the real end.
Other tracks transfer at about 4 MB/s so concurrent downloads overlap.

To simulate a stalled request, set `NORI_HANG=id1,id2` at startup and choose `headers`
or `body` for `NORI_HANG_MODE`. To change the affected tracks during a run, use the local
control endpoint.

```sh
curl 'localhost:4534/_hang?ids=id1,id2&mode=body'   # these songs hang from now on
curl localhost:4534/_hang                           # how many requests hang now, and how many the app closed
```

## What each device check covers

Every device check needs a reason why Rust cannot test it. When you add a section, add its row here
with that reason.

### `tools/smoke.sh`

| Section | Checks | Why it needs a device |
| --- | --- | --- |
| `launch` | Launch and sign in | The activity, the service |
| `play` | Playback starts | A real AudioTrack |
| `controls` | Pause, play, seek, next | media3's session over the real track |
| `queue` | A queue edit reaches the player | media3's timeline |
| `automix` | One AutoMix transition plays, and the next song plays out of it | The mix on a real track |
| `eq` | The equalizer on and off, each time handed over to another track | Two AudioTracks in step |
| `offload` | Offload on and off while playing | The platform's offload path |
| `notification` | Play and pause from the notification. | Media notification |
| `offline` | A downloaded song plays with the network off | media3's downloads and cache |
| `crashes` | No crash or ANR during the run | The platform's crash and ANR reports |

### `tools/audio-e2e.sh`

| Section | Checks | Why it needs a device |
| --- | --- | --- |
| `play` | Playback starts | A real AudioTrack |
| `transport` | Media keys pause and resume, also in the background and with the screen off | Media key routing, background limits |
| `empty` | Remote Play with an empty queue, playback after replacement and clearing while playing | Android's CPU wake lock |
| `coldkey` | A play key with no process resumes a saved queue | The system's media-button routing |
| `processing` | Offload and the equalizer switched while playing | The platform's output |
| `crossfade` | The next song continues after the crossfade | The real track |
| `eq` | Leaving the equalizer does not stop the track | The real track |
| `tuning` | The buffer is shallow only while a sound page is open and tuned | The app's lifecycle |
| `automix` | With AutoMix on, the app has an analysis for the next song | media3's cache read through JNI |
| `restart` | Restore the queue order and position after a force stop | A new service restoring the queue |
| `container-seek` | An M4A seek while paused resumes (local server) | Android's source after Rust's seek |
| `transcode` | Playback advances at the actual end of an overestimated transcode (local server) | media3 and OkHttp on real HTTP |
| `errors` | No playback errors during the run | The run's whole log |

### `tools/feature-e2e.sh`

| Section | Checks | Why it needs a device |
| --- | --- | --- |
| `plugins` | Install from a repository and check the audio stage and settings slots. | Plugin runtime on the device's ABI |
| `lyrics` | Check lyrics before and after skipping offline. | JNI and network changes |
| `status-bar` | The status bar's icons after a theme change (local server) | Only the system reports the window state |
| `notification` | Tap Favorite and Shuffle. Both buttons should update immediately. | Media session and cover provider |
| `media-card` | Check for one media card after stopping, unlocking and process death. Play on the resume card should resume at the saved position in the background. | Media3 notification and SystemUI resume browsing |
| `long-pause` | Pause in the background past the engine timeout (5 min) and Media3 timeout (10 min). Check for one card and a foreground service, then resume from the card. | Android can stop a background service. |
| `paused-card` | Check the position of Favorite on pause, the Close action and service shutdown after removing the app from Recents. | SystemUI action placement and Android service lifetime |
| `album-page` | The Play and Shuffle pills, holding a song for its menu, and a slow swipe back | Compose taps and gestures |
| `artist-shuffle` | Pause 40 seconds into a song, then shuffle an artist. The new song should play from the start without getting stuck loading. | Media3 index conversion in `PlayerConnection.play` |
| `bridge` | Play the downloaded copy while the server is unreachable. | Network loss and recovery |
| `download-notification` | Tapping the download notification opens the queue | The notification's intent |
| `background-download` | A download asked for with nori off the screen runs without its notification, and has it once nori is back | Android's refusal to put the service in the foreground |
| `downloads` | Several downloads at once, resumed after a force stop | media3's DownloadManager |
| `mobile-data` | Mobile downloads wait for permission. After switching to Wi-Fi, the next download starts as soon as the current one finishes. Also test losing mobile data. | ConnectivityManager and pooled OkHttp connections |
| `no-internet` | Download over Wi-Fi that reaches only the server. | Media3 download requirements on an unvalidated network |
| `car-art` | Four-cover mosaics through the content provider | Content-provider pipes, Bitmap, Canvas |
| `foryou` | Open Favorites and mixes, favorite a song and play it. | Navigation and playback controls |
| `restored-seals` | Change favorites on the local server, force stop and restore the queue. Check one account and a two-account group. Favorite a song and check its list row. | The service refreshes favorites on startup. The player, notification and list read them through JNI. |
| `group-headers` | Require a proxy header for one group member. Check search, albums, covers, playback, favorites, now playing and downloads. The other member must never send the header. | OkHttp and Media3 must use the client chosen by `MemberHosts`. |
| `dac` | With a faked USB DAC, the track opens bit-perfect, without offload | The platform's output devices |
| `device-sound` | An output's sound profile applies on connect | The platform's output events |
| `turn` | Rotate to landscape and back. Check the layout both ways. | The activity handles `configChanges` and passes the configuration to Compose. |
| `sheets` | Open a sheet over the landscape player. The status bar should stay hidden. | Android window insets and status bar visibility |
| `queue-panel` | Autoplay and AutoMix pickers, the line its buttons end on, scroll position across Shuffle, Clear and Undo | Compose, the panel, media3's list |
| `search` | The keyboard's Search key, the kind chips and Back on the search page (local server) | The keyboard's action, Compose taps, the activity's Back |
| `unopened` | A profile whose database can't be read shows Try Again and the app stays up; the profile opens on the tap and when the app comes back to the front. Under it the saved profiles: another opens on a tap; Remove asks, then removes it and the app goes on with the other, or with none left starts at its welcome (local server only; the fixture's profile signs in again after, its rows forgotten). A debug build fails the open while `files/fail-open` exists, only the profile of the user it names when it names one | The crash was Android glue around the core's throwing constructor: the start thread, the downloads' executor, the service's main-thread callbacks. The open failing and opening again is tested in Rust |
| `switch-queue` | Each of two profiles gets its own queue back, same songs and place, after a switch to the other, a restart, and Try Again after a failed open; a profile with no queue stays empty and is never given another's; quick switches back and forth settle on the last one's queue; a queue played from the app or the car the moment a profile is switched to is that profile's, the other's left as it was; a switch mid-song stops the song and keeps its place; the profile playing removed hands over to the next one's own queue; a group opened again for a member change plays on (local server) | The queue and its saving are Rust's (`crates/queue`); here the playback service's media3 items and the queue session, saved on the core of the profile they were played on, let go of together on a switch, restored as each profile opens, and kept when the same profile opens again |
| `first-sign-in` | With the app's data cleared, signing in on screen starts the playback service with no restart, and the phone, paired with nothing, announces no door; the first song played then gets autofill's songs after it (local server; runs last, signing the fixture in afresh) | Binding the service from the activity, and the service owning its first queue as media3 reports the song |
| `offline-launch` (opt-in) | Thirty cold starts with no network: none stops answering or crashes (`NORI_OFFLINE_LAUNCHES` sets how many) | What the main thread waits for at start, and the first frame against the threads opening the profile, are the platform's scheduling, not anything Rust runs |
| `sync` | Pairing from the welcome, Your devices and Pair a device both ways round, a used code, Sync this profile, removing, Reset pairing, the server going, unpairing with the other device and the server away and the app killed | The screens, OkHttp's WebSockets through `adb reverse` |
| `remote` | The terminal app as the other device, through every system surface | NsdManager, the remote media session, MediaRouter2 |
| `remote-closed` | Control the terminal from the phone. Start local audio in AOSP Music, then dismiss nori. The terminal keeps playing. When nori plays locally, dismissing it also leaves music playing. | Check audio focus, service shutdown, media session and mDNS cleanup in remote mode. |
| `jam` | Hosting a jam with two guests, then joining one as a guest; an invite opened in the browser goes to the nori already open | The service, the invite intent, Android's tasks, media3 |
| `scrobble` (opt-in, local) | A qualifying listen counts once, and an early skip does not | media3's track callbacks |
| `download-albums` (opt-in, local) | Downloaded albums on the phone and in Android Auto's browser | media3's browser callbacks |
| `youtube-music` (opt-in) | The YouTube Music plugin's profile, end to end | media3, OkHttp, the WebView |
| `local-files` (opt-in) | A local files profile plays a song MediaStore lists, from its file, with the folder picture and the `.m3u` playlist MediaStore gives | MediaStore, the music permission, the device's storage |
| `lyrics-services` (opt-in) | Whether each lyrics service answers | The services' health, not the app's |

Three local server tests need extra setup or checks.

- `unopened` uses the debug build's `files/fail-open` marker. Put a username in the file to
  limit the failure to that profile. Removing a profile clears its rows. The fixture signs in again.
- `switch-queue` also switches mid-song, removes the active profile and changes group members.
  A switch must stop playback and save the position. Removing a profile restores the next
  profile's own queue. Reopening the same group should keep playing.
- `remote-closed` verifies that nori holds no audio focus while controlling another device.
  Dismissing it should stop the phone's service, session and mDNS advertisement. The
  [Rust tests](../../crates/core/tests/remote.rs) cover when to stop following the peer.

Some sections need more than the emulator:

- `plugins` serves a plugin repo from this computer. It takes orbit and the showcase from
  `nori-dev-plugins/dist` beside this checkout (or `NORI_DEV_PLUGINS_DIST`), and the official plugins
  from `nori-plugins/dist` (or `NORI_PLUGINS_DIST`).
- `sync` runs the self-hosted sync server from the `nori-sync` checkout beside this one (or
  `NORI_SYNC_ROOT`), and `nori-cli --sync` as the other device. It starts the phone in no group by
  removing the group from the stopped app's database.
- `remote` first pairs the terminal app's data folder with the phone through a sync server on this
  computer (`tools/pair-peer.py`). It needs the sync server that `tools/sync-check.sh` builds. The phone
  then opens the terminal's profile through `adb reverse`. The section resolves the terminal's live mDNS
  announcement. It uses `dns-sd` on macOS and Python's zeroconf on Linux. `python3 tools/test-mdns.py`
  checks that a stale announcement is rejected.
- `group-headers` starts two `tools/header-proxy.py` in front of the local Navidrome, on free ports. One
  lets through only requests with the header `X-Nori-Verify: secret`; the other refuses any request with it.
  Their logs are `build/e2e/<serial>/group-headers-h.log` and `group-headers-p.log`.
- `jam` starts that sync server. Its guests and the host of the jam the phone joins are `nori-cli --sync`
  peers on this computer (`jam_peer_start`), driven line by line through their `jam` commands
  (`crates/cli/src/sync_control.rs`); their answers are in `build/e2e/<serial>/jam/<name>.log`. The host
  plays from the fixture Navidrome as `localhost:4533`, which the phone reaches through `adb reverse`.
- `youtube-music` is opt-in because YouTube can refuse on any day.

`NORI_E2E_SERVER=local tools/library-sync-e2e.sh` checks that a favorite changed over the LAN reaches the
visible Favorite button and the media session's buttons through JNI. It uses Python's `msgpack` package
to read the paired terminal's group and send the command. It briefly roots the emulator to find the
app's listener, then restores adb's previous state.

### The sync server check

Install Python's `msgpack` package for `tools/sync-check.py` and `tools/pair-peer.py` to read saved queues.
`tools/sync-check.sh` checks pairing and profile sync against a real sync server. It builds and starts the
self-hosted program of the neighbouring `nori-sync` checkout (`NORI_SYNC_ROOT` names another) on a free
local port, with two members to a group room. It then drives headless `nori-cli --sync` instances:

- Two devices pair, see each other online, and sync a profile both ways.
- The server stops. Both wait quietly, then come back by themselves when it starts again.
- A third device pairs and shows the full group room as a refusal (`Refused { refused: Limit, .. }`).
- Two more devices pair both ways round: each shows its code once and takes the other's once.
- On a server with an auth key, a device joins by the key alone, also while the others are off. The key is
  then changed on the server and on the devices that stay, and the one left out is unpaired. A jam's guest
  still joins without a key.
- Two paired terminals open a profile of the fixture Navidrome (`tools/dev-server.sh`). One plays, and
  the other sees it, pauses it, mirrors it and moves the music to itself. The server then stops: they
  control each other and sync a profile through their LAN doors. A profile that stops syncing offers no
  device.
- Hosting alone creates no public share. An unpaired guest joins without a music account and starts
  listening, which creates a Navidrome share. The check reads the guest's own output as the host changes songs and
  pauses. It checks the guest's displayed position after the host fades out and compares both
  outputs after a seek and after a relay restart. Each comparison starts when both outputs report
  the new audio. All 12 consecutive samples must be within 15 ms, accounting for the time between
  reads. These silent devices measure playback position on one machine. Use separate hardware to
  measure acoustic delay. The share must disappear when the jam ends.
  The check also kills a test host during a second jam. Reopening the profile must remove both
  the share and the playlist.

For a USB phone or emulator, start the Navidrome fixture, unlock the device and use its serial
from `adb devices`. The app will play test music at the device’s current volume.

```sh
NORI_SYNC_ROOT=../nori-sync tools/sync-check.sh --android SERIAL
```

Use a checkout of the matching v3 relay. Add `--fixture-port 5274` to test through a local
octo-fiesta pointing at the fixture. The script builds a separate debug app called **nori sync test**
(`-PsyncTest`, package `dev.nori.music.synctest`) and removes it afterward. It stops if the test
package is already installed or a required port is taken. Use test profiles only.

The phone pairs with a terminal, receives a profile and plays from it. The terminal pauses, resumes
and takes playback. After the relay stops, the phone takes playback back over a direct connection.
The runner forwards the music server and relay with `adb reverse`. It supplies the announced address
through the emulator’s host alias or a separate USB forward on a phone. It checks the direct protocol
without depending on phone multicast. It does not measure speaker latency or Wi-Fi discovery.

`tools/sync-check.sh --web URL [--shots DIR]` also runs `web/check/sync.mjs` against the web client served
at `URL` (`python3 web/serve.py --port 8082 --server http://localhost:4533`). A new browser pairs from the
welcome with a terminal and opens the profile that came. A new terminal then pairs into the browser's
group by its pasted link. The browser's Sync this profile and Reset pairing go through their questions.
`--shots` keeps the pairing sheet and Your devices in Day and Night.

### Checked by hand

- **Updates.** The core decides which release to offer (`update.rs`), and Android downloads and installs
  it. In a debug build, `tools/app.sh do "update 0.3.0"` pretends to be 0.3.0 and shows the banner. To
  install in place, build an older release with
  `./gradlew :app:assembleRelease -PpretendVersion=0.3.9 -PrustTargets=x86_64` and install it. Then tap
  **Check for updates** and **Update**.
- **Android Auto.** Run `tools/app.sh do "car root"` and inspect the `noricar` log.
  Try `car tree <id>`, `car search <words>`, `car play <id>` and
  `car voice <words>[|artist|album|playlist|genre|song]`. Use `car legacy <id>` to
  check row counts and serialized size through the platform browser. Media3 limits
  the response to 256 KiB. Check the car interface with a phone and Desktop Head Unit.
- **Language.** Choose an app language different from the system language. Check screens,
  playback and download notifications, action labels, car errors and rows, widgets and
  the route picker's **This phone** label.
- **Activity recreation.** Enable **Don't keep activities** in Developer options.
  Open the certificate picker from sign-in and return. Check that the input and open
  dialogs survive, the certificate password is empty and import leaves the UI responsive.
  Grant music permission during local setup and verify that setup continues.
- **External launch after a failed open.** Trigger a debug failure with `files/fail-open`,
  then remove the marker. Try a headset play key, the car browser and system resume.
  Each must reopen the profile without requiring a tap on **Try Again**.

- **No network watch while idle.** With the screen off and nothing playing or downloading,
  `adb shell dumpsys connectivity | grep -A3 dev.nori` lists no network request for the app. While a
  song plays, or a download waits, it lists one. That the watch registers only while something follows
  it is `NetworkWatchTest`'s.
- **Android TV.** On a 1080p TV emulator, use keycodes 19–23 for up, down, left, right
  and select. For example, `adb shell input keyevent 19` moves up. Text input treats
  these events differently from a remote. To exercise the TV keyboard on a headless
  emulator, register a D-pad with `uinput`. The Linux codes are 103, 108, 105, 106,
  353 and 158 for up, down, left, right, select and back.

  ```sh
  echo '{"id":1,"command":"register","name":"Test Remote","vid":6353,"pid":4660,"bus":"usb","configuration":[{"type":100,"data":[1]},{"type":101,"data":[103,108,105,106,353,158]}]}' > remote.in
  tail -f remote.in | adb shell uinput - &
  echo '{"id":1,"command":"inject","events":[1,108,1,0,0,0,1,108,0,0,0,0]}' >> remote.in   # down
  ```

  Use Gboard (`adb shell ime set com.google.android.inputmethod.latin/com.android.inputmethod.latin.LatinIME`).
  Check that focus starts on the top bar and on Play in the player. Left and right on the
  focused seek bar should move 15 seconds. Include an older image such as API 31 Google TV
  to catch unguarded platform calls during remote playback.

## Test the desktop app

The desktop UI tests run on Slint's testing backend, with virtual time:

```sh
tools/check.sh rust -p nori-desktop
```

The compositor tests cover clicks on nested shelves, mouse wheels and touchpad
gestures. On Linux they also replay `crates/desktop/src/compositor/swipes.txt`
and check the distance and speed after lift-off. The Wayland tests deliver
several pointer frames at once to check that a slow redraw preserves their timing.

The rendering tests need a GPU:

```sh
tools/check.sh rust -p nori-desktop compositor                                       # macOS, Metal
DISPLAY=:0 cargo test -p nori-desktop layers_resize_without_losing_pixels_or_blur -- --ignored  # Linux
DISPLAY=:0 cargo test -p nori-desktop a_queue_glide_redraws_every_frame -- --ignored          # Linux
```

On Linux, run each by name, because winit allows one event loop per process. Run them on the
native driver, because VirtualGL can leave enlarged regions empty.

Run the desktop window checks on Linux with Xvfb, xdotool, Sway, swaymsg, swaybar with tray
support, busctl, dbus-run-session and Python 3 installed. On Ubuntu, install
`libxkbcommon-x11-0` for the keyboard library winit loads when the X11 window opens.

```sh
tools/with-resource.py build cargo build -p nori-desktop --features test-control
tools/desktop-window-check.sh                # or pass x11 or wayland
```

Each check starts its own display, session bus and local music server. It plays a test track through
the silent output and checks that the playback position advances while the window is hidden. It also
pauses and resumes from the tray, then reopens the window by launching nori again and by calling
MPRIS Raise.

On Wayland, the check closes a window on an inactive workspace and restarts its own tray watcher.
It also verifies that a launch with an activation token moves focus back to the original window.

On Wayland, `tools/touchpad-swipe.py` also swipes the Albums page as a touchpad does, through Sway's
virtual pointer, with finger-source scroll frames and their stop. The check confirms that the page follows
the fingers, glides on after a swipe lifts, and stays still when the fingers stop before they lift. It
covers the path the compositor tests can't: the frames as winit and nori's own Wayland queue read them.

### Drive the running desktop app

To drive a running desktop app from a script, build it with the `test-control` feature (Linux and macOS):

```sh
cargo build -p nori-desktop --features test-control
export NORI_DESKTOP_SOCKET=<private test folder>/control.sock
target/debug/nori-desktop --data <test data folder> --control-socket "$NORI_DESKTOP_SOCKET"
python3 tools/desktop-app.py state
python3 tools/desktop-app.py open fullscreen
python3 tools/desktop-app.py panel queue
python3 tools/desktop-app.py do pause
```

`tools/desktop-app.py` takes these commands:

| Command | Takes |
| --- | --- |
| `open` | `home`, `search`, `albums`, `artists`, `playlists`, `songs`, `settings`, `equalizer`, `fullscreen` |
| `panel` | `none`, `queue`, `lyrics`, `devices` |
| `do` | `play`, `pause`, `toggle`, `next`, `previous`, `close_fullscreen` |
| `play_album` | An album's id |
| `tab` | A Settings tab's index |
| `shot` | A path to save the window to, as a PNG |
| `profiles` | No argument. Open the profiles menu. |
| `welcome_pick` | The index of a row on the welcome page shown, and picks that source or opens its sign-in |
| `welcome_continue` | No argument. Select Continue. |
| `login` | A server URL, user and password, and optionally a proxy, its user and its password |
| `setup_answer` | The index of an answer to the first-run question shown, and picks it |
| `setup_back` | No argument. Return to the previous setup question. |
| `appearance` | 0 System, 1 Day, 2 Night or 3 Midnight |
| `language` | 0 System, 1 English, 2 Spanish or 3 Polish |
| `click` | Left-click at (x, y) in logical window pixels |
| `state` | No argument. Print the UI state. |
| `sync` | `state`, `code`, `take <link>`, `confirm [keep]`, `cancel` or `reset`, and prints sync's state, the pairing and the devices |

- `login` fills the sign-in form shown and sends it.
- Each instance needs its own socket and data folder. The app never replaces an existing socket.
- Playback requests finish after the reply, so wait for the state to change before you assert.
- Run unattended checks in Xvfb, with `--silent-output`, to keep the desktop and sound card
  free. The app then plays into nothing, at real time, as the terminal app does with the same flag.

To measure the desktop app's CPU, heap and GPU, see [Desktop profiling](desktop-performance.md).

## Test the web client

Run `node --experimental-strip-types --test web/check/*.test.mjs` with Node 22.13 or later.
These tests check how the page reuses queue rows, which rows of a long list it draws, how one
is dragged, and what the worklet plays with sample measurements on and off. Automated browsers
enable the measurements when the sound card opens.
The optimizer test uses Python 3 and `wasm-opt` to rebuild a small module after a source
edit or a damaged output.

The engine tests cover playback. For browser-specific behavior, [build the web client](building.md#build-and-serve-it),
then start the test server and serve the app. Leave the last command running.

```sh
npm --prefix web/check install
tools/dev-server.sh
python3 web/serve.py
```

In a second terminal, run the phases you need. Omit the final argument to run all phases.
See [`check.mjs`](../../web/check/check.mjs) for the current phase names.

```sh
node web/check/check.mjs http://localhost:8080/ play,seekbar
```

Set `CHROME` to override automatic browser discovery. The checks use headless Chrome
and [look up fixtures](../../web/check/fixtures.mjs) by name and artist on the
[local server](#the-local-server). A missing fixture stops the run and identifies the track.

Three phases exercise state that can change while a page is open.

- `stale` uses two group members with the same album and playlist IDs. While the second
  member's request is pending, the first member's data must disappear. Edits must go to
  the member on screen.
- `switch` changes profiles during a search. The new profile must run the same query.
  The test also renames a playlist from its page menu and checks that the change sticks.
- `seals` marks a song as a favorite on the server while its album is open. When the player
  worker restarts and restores the queue, the row must update through `seals` without
  another `read` of the album.

Two variables add phases on a slow network:

- `THROTTLED_URL=http://localhost:8082/`, with `python3 web/serve.py --port 8082 --kbps 400` running,
  times a song's first sound at 400 kbit/s (`slowstart`).
- `SLOW_URL` adds a Play during a slow load.

Headless Chrome is muted. The checks measure AudioWorklet output and can miss timing
targets on a busy machine. Use the shared build queue for timing-sensitive runs.
Check lock-screen behavior, real output latency and other browsers separately.

The checks time sound to tens of milliseconds. On a computer where other work builds, run them under
`python3 tools/with-resource.py build node web/check/check.mjs ...`: under load, the first sound, a lyric
line's tap and a crossfade miss their times or run dry.

More scripts need a sync server (`tools/sync-check.sh --web <url>` starts one and runs `jam.mjs` and `jam-sync.mjs`):

```sh
python3 web/serve.py --port 8081 --server http://localhost:4533
node web/check/jam.mjs http://localhost:8081/ <sync server>            # Play On and a jam between two browser profiles
node web/check/shots.mjs http://localhost:8081/ <folder> <sync server> # screenshots of both layouts in Day, Night, Midnight and two seasons
```

`jam-sync.mjs` needs the page on its sync server's address:

```sh
python3 web/serve.py --port 8081 --server http://localhost:4533 --sync <sync server>
node web/check/jam-sync.mjs mix http://localhost:8081/                # what a jam's guest hears beside its host
```

It records what the host's and the guest's sound cards play and compares the recordings: how soon
the guest hears the jam, how many ms it is off, and each silence. `mix` goes through a mix, a seek and a skip,
`move` moves the jam to the host's other browser and back. The guest has no account and hears the jam's share.
It reads the sound card's own clock, so it does not see what a wireless headset adds after it. Try a slow music
server with `web/serve.py --octo --delay 60 --kbps 20000` and `--start-within 5`.

In a second terminal, choose a script.

```sh
node web/check/jam.mjs http://localhost:8081/             # two browser profiles
node web/check/shots.mjs http://localhost:8081/ build/web-shots
```

- `node web/check/plugins.mjs <url>` checks which plugins can install and reports
  skipped plugins with the reason. The default URL is `http://localhost:8099/`.
- `node web/check/local.mjs <url> [folder]` checks local playback without a music server.
  It generates FLAC files in browser storage, then checks covers, search, playback and
  reopening the folder on the next visit. Pass a folder to save screenshots.

## Test the iPhone app

`cargo test -p nori-ios` tests `IosOutput` on a simulated sink, the session behind the C ABI on
`WavOutput`, and the phone bridge. Build and run on a simulator with `tools/iphone.sh sim`; see
[The iPhone client](iphone.md) for what needs a real phone (AltStore re-signed widgets, call
interruptions, AirPods/CarPlay controls, screen-off downloads and battery use).

## Test the tooling

| Command | Checks |
| --- | --- |
| `python3 tools/test-resources.py` | The shared queue: exclusion, nesting, device pools and cancellation |
| `python3 tools/test-app.py` | `tools/app.sh`'s reply matching and shell quoting |
| `python3 tools/test-mdns.py` | The remote check takes a live peer, not a cached announcement |
| `python3 tools/test-release.py` | The bot sends only release files. Publishing pins Flatpak to that commit without pushing a branch. Corrupt artifacts stop publication |
| `python3 tools/test-altstore.py` | The AltStore source names what the iPhone app asks for, and nothing a free Apple ID can't sign |
| `python3 tools/test-check-changed.py` | Local checks build the affected clients and rerun tests when inputs change |
| `python3 tools/test-ui-dump.py` | The feature checks' shared connection: slow replies, `adb root` and what is left behind |
| `python3 tools/test-emulator-idle.py` | An unused emulator is stopped, one in use or leased by a check is not |
| `python3 tools/test-incremental.py` | Incremental cleanup drops stale sessions and preserves object reuse |
| `python3 tools/test-warm-target.py` | A new worktree reuses another's build for the same sources, and only for those |
| `python3 -m unittest discover -s tools/bazel -p 'test_*.py'` | The Bazel BUILD generator |
| `actionlint .github/workflows/*.yml` | The workflow files |
| `python3 tools/host-release/check.py <output>` | On macOS, the signatures of Mac packages built on Linux, and that they run |

`tools/host-release/check.py --checksums-only` checks the files without running them.
