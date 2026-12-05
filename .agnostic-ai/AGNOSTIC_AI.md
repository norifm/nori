# Project Instructions for AI Agents

This file provides instructions and context for AI coding agents working on this project.

<!-- BEGIN BEADS INTEGRATION v:1 profile:minimal hash:1105d646 -->
## Beads Issue Tracker

This project uses **bd (beads)** for issue tracking. Run `bd prime` to see full workflow context and commands.

### Quick Reference

```bash
bd ready              # Find available work
bd show <id>          # View issue details
bd update <id> --claim  # Claim work
bd close <id>         # Complete work
```

### Rules

- Use `bd` for ALL task tracking — do NOT use TodoWrite, TaskCreate, or markdown TODO lists
- Run `bd prime` for detailed command reference and session close protocol
- Use `bd remember` for persistent knowledge — do NOT use MEMORY.md files

**Architecture in one line:** issues live in a local Dolt DB; sync uses `refs/dolt/data` on your git remote; `.beads/issues.jsonl` is a passive export. See https://github.com/gastownhall/beads/blob/main/docs/core-concepts/sync-concepts.md for details and anti-patterns.

## Agent Context Profiles

The managed Beads block is task-tracking guidance, not permission to override repository, user, or orchestrator instructions.

- **Conservative (default)**: Use `bd` for task tracking. Do not run git commits, git pushes, or Dolt remote sync unless explicitly asked. At handoff, report changed files, validation, and suggested next commands.
- **Minimal**: Keep tool instruction files as pointers to `bd prime`; use the same conservative git policy unless active instructions say otherwise.
- **Team-maintainer**: Only when the repository explicitly opts in, agents may close beads, run quality gates, commit, and push as part of session close. A current "do not commit" or "do not push" instruction still wins.

## Session Completion

This protocol applies when ending a Beads implementation workflow. It is subordinate to explicit user, repository, and orchestrator instructions.

1. **File issues for remaining work** - Create beads for anything that needs follow-up
2. **Run quality gates** (if code changed) - Tests, linters, builds
3. **Update issue status** - Close finished work, update in-progress items
4. **Handle git/sync by active profile**:
   ```bash
   # Conservative/minimal/default: report status and proposed commands; wait for approval.
   git status

   # Team-maintainer opt-in only, unless current instructions forbid it:
   git pull --rebase
   git push
   git status
   ```
5. **Hand off** - Summarize changes, validation, issue status, and any blocked sync/commit/push step

**Critical rules:**
- Explicit user or orchestrator instructions override this Beads block.
- Do not commit or push without clear authority from the active profile or the current user request.
- If a required sync or push is blocked, stop and report the exact command and error.
<!-- END BEADS INTEGRATION -->


## Build & Test

_Add your build and test commands here_

```bash
# Example:
# npm install
# npm test
```

## Architecture Overview

_Add a brief overview of your project architecture_

## Conventions & Patterns

_Add your project-specific conventions here_

# nori music

Android client for Navidrome / octo-fiesta (Subsonic API): a Kotlin UI over a Rust core. Battery and
performance come first; the UI speaks nori's own design language, Nori Seasons (below), cheaply.

## Commands

```sh
cargo test -j4 -p <crate>                           # one crate while iterating; never -j above 4 (the machine runs out of memory)
tools/check.sh changed                              # tests and clippy of the crates the change reaches; each commit
tools/check.sh rust --workspace                     # every Rust test (nextest), queued across worktrees; once per batch
tools/check.sh clippy --workspace                   # none; CI fails on any; once per batch
tools/check.sh rust-doc --workspace                 # doctests
tools/check.sh web                                  # CI's wasm clippy of both web modules
tools/check.sh ipod                                 # the iPod crate alone: its host without the desktop parts
tools/check.sh android                              # queued debug APK with incremental optimized Rust
tools/device-check.sh smoke                         # lease one device from NORI_E2E_DEVICES
python3 tools/rust.py test --workspace               # optional Bazel native tests; shared worktree cache
python3 tools/rust.py test -p nori-player            # Bazel tests for one crate, with workspace features
python3 tools/rust.py build -p nori-desktop          # optional Bazel native desktop build
python3 tools/rust.py run -p nori-cli                # optional Bazel terminal client
cargo test -p nori-player --test pipeline    # player end to end on a virtual clock
cargo +nightly check -p nori-player -p nori-model -p nori-remote -p nori-sink-protocol --no-default-features --target riscv32imafc-unknown-none-elf  # still no_std
./gradlew :app:compileDebugKotlin -PrustTargets=arm64-v8a    # Kotlin compiles (this Mac's emulator is arm64)
./gradlew :app:assembleDebug -PrustTargets=arm64-v8a         # debug APK for the emulator
tools/dev-server.sh                                 # local Navidrome, admin/admin, http://10.0.2.2:4533 from the emulator
NORI_E2E_SERVER=local tools/smoke.sh                # device smoke check, ~2 min
tools/audio-e2e.sh --only <sections>                # device checks for the touched area (--list names them)
tools/feature-e2e.sh --only <sections>
tools/perf-host.sh [rev]                            # engine wakes/CPU/allocs per minute vs another revision, on the host
cargo run --release -p nori-cli                     # terminal client
cargo run --release -p nori-desktop                 # desktop client
(cd tools/diagrams && npm ci && npm run draw)       # docs/developers/diagrams/*.d2 to SVG; npm run check after
tools/ipod.sh [build install run]                   # the iPod app's .ipa, built in Docker; installs and runs it if an iPod is on USB (docs/developers/ipod-internals.md)
tools/ipod-bench.sh nori|music                      # iPod battery/CPU for 30 min, unplugged, SSH over Wi-Fi (NORI_IPOD_HOST)
```

Each commit: `tools/check.sh changed` (the tests and clippy of the crates it reaches), and for Kotlin
`tools/with-resource.py build ./gradlew :app:compileDebugKotlin`. Once per batch, before it goes to
master or a PR is marked ready: `tools/check.sh rust --workspace` and `tools/check.sh clippy --workspace`;
`tools/check.sh web` and `tools/check.sh ipod` when the batch touches a crate those clients use (core,
host, engine, remote): natively nori-web is empty, and a workspace build gives the host the desktop
parts the iPod leaves out; if it reaches Android, `tools/check.sh android`, `tools/smoke.sh` and the
`--only` sections it touches. The full e2e suites run once per batch. Heavy commands (a workspace cargo
run, Gradle, a wasm build) go through `tools/check.sh` or `tools/with-resource.py build <command>`,
never straight to cargo: two at once make the machine swap.
Device scripts lease their emulator; `tools/device-check.sh` allocates from `NORI_E2E_DEVICES`.
Multiple emulators are supported, with isolated fixture accounts and ports. See docs/developers/building.md.

The optional Bazel wrapper generates BUILD files from Cargo manifests and Cargo.lock and queues heavy
work automatically. Use it for cached native checks across worktrees; Cargo remains useful for local
edits. Passing Bazel tests may be cached; execute them again with
`tools/check.sh bazel test //crates/... --nocache_test_results`.
Cargo handles doctests, and Cargo/Gradle handle mobile
builds and releases. After manifest changes, run `python3 tools/bazel/generate.py`; generated BUILD
files are not edited by hand. See the native Rust Bazel section in docs/developers/building.md.

## Layout

Rust crates (all platform-free unless noted; each keeps uniffi exports behind an `ffi` feature, on only
via nori-core):

| crate | what |
|---|---|
| player | decoding, sound chain (EQ, compressor, speed, silence skip, plugins' stages in `stage.rs`), AutoMix analysis/planning/mixing, transition engine, queue list and order, audio policy. No I/O. `pipeline.rs` + `sim.rs` run it on a simulated output |
| engine | the whole player on its own thread: sources, demux, offload, output ring, stream cache, the core's queue (`core` feature). Android and desktop both play through it |
| core | `Core` per server profile and the Subsonic `Client`; one file per domain with its `impl Core` blocks; the providers a profile plays from (`Kinds`: Subsonic and plugins'); re-exports every domain crate |
| model | shared records, `CoreError`, the log (alog.rs) |
| db | the SQLite/FTS5 database, background writer |
| net | request signing, `Transport` trait, stream cache keys |
| library | history, mixes, smart playlists, browse/search, page layouts, menus, car tree |
| automix | analysis store, transition planner, beat model location |
| local | local files: finding the music on the device, its tags, pictures and fingerprint, a song's identity across moves, albums and artists |
| stretch | time stretch and pitch shift, a pure Rust port of Signalsmith Stretch (checked against the C++ in its tests) |
| cert | a profile's client certificate: its PKCS#12 file read, checked and kept, for every client but the web |
| backup | a backup of the settings, sound profiles and plugins (their stores, order, being on), one file sealed with a password (Argon2id, XChaCha20-Poly1305); restoring reinstalls the plugins from their repos |
| settings / settings-derive | every setting is one `StoredPrefs` field with a `#[setting(...)]` line; codecs, store, settings model |
| lyrics | services, formats, scoring, sync against the vocal curve, the lyrics clock |
| queue | the played queue, controls, autofill, offline bridge, scrobbling |
| transfers | downloads, stream cache order |
| devices | outputs, per-device sound profiles, AutoEQ |
| covers | fetch, disk/memory cache, decode (JPEG/PNG/WebP/GIF) for every client |
| look | colours from covers (AndroidX Palette port), themes, seek bar and lyric pacing |
| perf | perf recorder bookkeeping and report (tooling, English) |
| plugins | the plugin host: installing, compiling (wasmtime, Cranelift) and running plugins, their stores, overrides laid over the settings, sound stages, and the page a client draws (docs/developers/plugins.md) |
| sink-protocol | the frames between nori and a deep cast sink (a speaker taking bursts on credit), both directions, `no_std` for its firmware |
| plugin-index | a plugin repo's `index.json`, what stops a plugin running in a browser (`web_blocks`) and whether a package may install (its sha256, signature and pinned key), pure, for every client |
| plugin-sdk | for plugin authors: `wit/` as Rust, a trait per extension point (build.rs writes them), the manifest kept in the wasm, `plugin!` |
| android | Android only: the `norimusic` cdylib, uniffi scaffolding, JNI doors, AudioTrack writer (track.rs), playback path (player.rs) |
| http, output-cpal, mpris | desktop: ureq transport, cpal output, Linux media controls |
| cli, desktop | terminal (ratatui) and desktop (Slint) clients |
| sign-in-window | desktop: a provider's sign-in page in the system web view, the client's own binary run as a second process |
| web | the web client's core in a browser's Dedicated Worker (`core.wasm`, `player.wasm`), over fetch, played through an AudioWorklet |
| desktop-ui | the desktop client's Slint interface (`ui/app.slint`), its own crate so Rust edits don't recompile it |
| ios | the iPod touch client's static library over nori-host behind a C ABI (docs/developers/ipod-internals.md) |
| remote | remote control and jams: one protocol (wire.rs) over octo-fiesta's relay or the LAN door (lan.rs); what a controlled device admits (device.rs), a jam's members and requests (jam.rs) |
| tasks, time | where async work runs (one thread per executor natively, the event loop in a browser); the one clock every crate reads |
| host | the session every client shares (terminal, desktop and iPod today; Android is moving onto it): engine, queue saving, remote and jams, config, index sync, media controls |
| uniffi-jni-runtime, uniffi-bindgen | upstream uniffi JNI runtime with changes marked `NORI`; Kotlin binding generator |
| testdir | `TempDir` for tests; every test that writes files uses it |

The other languages:

- Android, Kotlin: `android/core/src/main/kotlin/dev/nori/music/` is the library with no UI (media3 service,
  `playback/RustPlayer.kt`, downloads, the `Nori.kt` object graph). `android/app/src/main/kotlin/dev/nori/music/app/`
  is UI only: `vm/` ViewModels, `ui/` Compose (`ui/Design.kt` shapes, `ui/Say.kt` words).
- iPod, Swift: `ios/Sources/`, `Bridge.swift` and `nori_ios.h` over crates/ios, `Say.swift` words.
- Web, Svelte: `web/src/` (`pages/` screens, `ui/` parts, `state/`, `words.ts`, `rpc.ts` to the worker in
  crates/web); browser checks in `web/check/`.
- Tooling: `tools/` (device scripts, release, perf, Bazel).
- Support service, TypeScript: `support/worker` (the Cloudflare Worker over Stripe the Support page pays through); docs/developers/support.md.

## Docs

The developer docs live here, in `docs/developers/` (`README.md` is their index), and change with the
code in the same commit: `architecture.md` the whole system, `testing.md` test tiers and the local server,
`writing-a-client.md` what is core vs client, `building.md` builds and the perf build, `perf.md` measuring
and the benches, `plugins.md` and `plugin-*.md` plugins, `ipod-internals.md` the iPod client. The user
docs live in the website's repository, `norifm/norifm.com` (private), under `src/content/docs/docs/`,
published at norifm.com/docs: when a change alters what users see, update the page there if it's
wanted, as a commit in that repository. Write and review every doc with the `writing-docs` skill
in `norifm/norifm.com` (`.claude/skills/writing-docs/`).

Besides the developer docs, this repository keeps what development needs, never published: decisions
the owner asked to save, research and plans (`docs/research/plugins.md` is the plugin plan).

## Boundaries

- Every decision lives once, in Rust, tested there; the clients (Kotlin, Swift, Slint, ratatui) are
  shells over it. How music plays or sounds goes in `crates/player`/`crates/engine`; what a session
  does (queue saving, skip after an error, autofill, remote control and jam rules, what a guest may
  do) goes in the core or `crates/host`. A client keeps only what its platform forces on it: drawing,
  words, and the OS hooks (media3 service and `Player`, AudioTrack/MediaCodec, OkHttp, NSD, routes,
  permissions, AURemoteIO, cpal). Kotlin only decodes, outputs and asks.
- A feature is built in Rust first, then wired into every client that has the screen for it. Before
  writing logic in a client, look for it in `crates/host`/the core; if it is there, call it; if another
  client would need it too, it belongs in Rust. A rule written in two languages is a bug. A feature
  only one platform can have (Android Auto, widgets, launcher shortcuts, the iPod's lock screen) may
  live wholly in that client; what it shows still comes from the core where the core already has it.
- Clients keep parity: every client (Android, the desktop, the web, the terminal) has every feature,
  works the same way and speaks the same design language; only layout and sizes fit the platform (the
  terminal draws in characters, a QR code included). Every change and fix (a screen, a control, a
  behavior, a flow such as the first run) is made in all of them in the same change, even when the
  request names only one, unless the request says otherwise. A missing screen is built, never a reason
  to leave a client out, and never a question for the owner. Only the iPod may lack a feature, when
  its hardware or OS can't do it (no plugins); the report names it and says why.
- The core returns data and enums, never user-facing text. Words live in each client: Android string
  resources (`strings.xml`, `strings_ui.xml`, read via `ui/Say.kt`), `crates/cli/src/text.rs`,
  the desktop's `words.rs`. Logs, perf report and self test are English.
- `ui/` reads ViewModel state and calls ViewModel functions only; it may call the core's pure
  functions. It never touches `Nori`, media3, OkHttp or core state. `android/core/` never knows a UI exists.
- FFI calls are coarse (one response or page per call). Per-buffer work uses raw JNI on direct buffers.
- JNI doors are registered with `RegisterNatives` in `crates/android/src/lib.rs`, not exported by
  `Java_` names. Primitive-only signatures are `@CriticalNative` (no env/class params), short
  array/buffer ones `@FastNative`; the Kotlin `external fun` and the Rust function must agree. Doors
  only convert; logic belongs in the core.
- A new crate gets its row in Layout (`crates/testdir/tests/agents_map.rs` checks the map). A new core crate
  also goes into `crates/android/build.rs`'s list, nori-android's dependencies and
  nori-core's `ffi` feature, and `android/core/build.gradle.kts`'s binding inputs if it exports an interface.
- A new setting: one `StoredPrefs` field with its `#[setting(...)]` line (crates/settings), then its row
  in the app's `vm/SettingsPages.kt` + `strings.xml` (+ `INDEX` entry if searchable) and, if it makes
  sense, `crates/cli/src/settings_view.rs`. `tests/stored_format.rs` guards the stored format
  (`NORI_BLESS=1` only for an intended change).
- Every optional feature sits behind a `StoredPrefs` switch; off, it costs nothing (no init, listener,
  socket or audio processor).

## Design: Nori Seasons

Android is the reference; the Mac, web, terminal and iPod clients follow it, not another app. They make
Android's choices: what a screen holds, its pages and sub-pages, sheets and back steps, flows and words.
They don't flatten, merge or restructure them. Only the layout fits the platform: a wide window gets a
layout made for it, not a phone screen scaled up, and a structure changes only where it plainly works
better on a big screen (say why in the report). The full system (tokens, components) is
https://claude.ai/artifact/S5e9BykKpPQpgW2udkVLBw.

- Paper, not white: every page is its season's paper (Spring, Summer, Autumn, Winter, marked 春 夏 秋 冬),
  Day, Night or Midnight. Five roles carry it: page, surface, ink, accent, on; every other grey is a fixed
  share of ink. No shadows on chrome: a step of paper and a hairline set surfaces apart.
- Appearance: four modes, System / Day / Night / Midnight (`ThemeMode`). Midnight is true black and
  turns cover colors off; cover colors are otherwise always on. There is no separate pure-black or
  cover-colors setting.
- One accent, only for "you, now": the current tab, the song playing, a lit shuffle or repeat, a liked
  seal, a focused field. A selected row is raised, never filled with the accent. Stopping something you
  pay for (Stop monthly support) is Spring's rose in every season: its words, glyph and a faint plate.
- The players: the transport is ink; secondary words and controls that are off are the quiet ink; a glyph
  takes the ink of the row it sits in (the seal is ink beside the full player's title, quiet in the mini
  player and the bar). Another device playing is ink, not the accent. The seek bar is a 22 % ink track,
  an ink fill and an accent playhead; the mix out of the song, once planned, is 45 % ink on the track.
- A favorite is the seal 好, never a heart. Inter for everything; Literata only for what a page is called.
- Shapes: covers, cards and grouped rows, sheets and popovers, pills each have their radius; nested
  corners are concentric (outer = inner + inset). Navigation and the player are one outlined pill each,
  the page blurred inside; content scrolls under them. Panels float as sheets over the page; opening one
  moves nothing else. A shelf that scrolls sideways shows whole cards only on a wide window, as many as fit
  between the gutters.
- A column narrower than the page is centered in it, on a wide window in the top bar's and the player's
  column where it fits; nothing sits at the left beside an empty band.
- Words are short and plain: a title names the thing, a control says what it does. Settings say only
  what is not obvious from their name (a state, a cost), never what the setting does. A page's title
  stands alone: no line of explanation or reassurance under it.
- Nothing animates unless the user touched it, except a page's newer answer replacing what it showed (its
  saved copy, a refresh): its items move to their places, come and go (`itemMotion`); and a page still
  reading past the core's quick-load time: its placeholders (`sketch`, in quiet ink, shaped as its items)
  shimmer while they show, with Motion Full only, and its answer fades in over them. nori's Motion setting
  (not the system's) turns flourishes into direct changes.

## Code

- Use American English in all new or edited prose, comments, documentation, and user-facing text.
  Preserve existing code identifiers, protocol values, and quoted strings.

- Comments are short and factual: what a thing is, or why a non-obvious choice was made. No history, no
  restating the code, no describing what the code doesn't do. Prefer a clear name over a comment.
- Names are plain and descriptive; test names are short and state the behaviour.
- "None" or "special" is an `Option` or an enum, not a magic value; kinds are enums, not strings or
  codes. A value crossing to Kotlin or storage may keep a sentinel, converted at that boundary.
- State lives in the struct that owns it and is passed in. A global holding state only where nothing can
  carry a handle (JNI entry points, the allocator, the logger), with a one-line reason; keep the logic
  in a struct even then.
- Fix the cause of a bug, not its symptom: find the root cause first (reproduce it, read the code
  path, prove it with a failing test), then fix it there. No band-aids that cost code quality: no flags
  steering other code, no retry loops or sleeps, no special cases, no safeguards for states that
  shouldn't arise. If the cause can't be found, say so instead of patching around it.
- Once the cause is found, look for it everywhere else: every other use of the same API, pattern or
  assumption, in every client. Fix those in the same change, or list the ones left and why.
- Entries and streams are identified by index or sequence, not by content ids.
- No abstraction with one implementation or caller, no dead code, no unused `pub`, no copied blocks.
- Touch only what the task needs; prefer the change that removes code while keeping the behaviour.

## Tests

- Behaviour Rust owns is tested in Rust, on the virtual clock where time matters. A device check is only
  for Android glue (AudioTrack, MediaCodec, media3, session, focus, routing, JNI, the service); a new
  one needs a line in docs/developers/testing.md saying why it can't be Rust.
- A bug fix starts with a test that fails on the bug.
- Every test can fail on a real bug. No asserting constants or defaults, no asserts an `if` can skip,
  no ignored tests that only print. Near-duplicates become one table test.
- Engine tests (crates/engine/tests, `tests/common`) run on a clock the test moves: wait with the rig's
  `wait_for`/`wait`/`run`, never `thread::sleep`; read what the card heard, not the status. Something
  that wakes the engine outside a command goes through `Virtual::woke_engine`.
- Device scripts wait with `wait_for`/`wait_until` (tools/e2e-lib.sh), never fixed sleeps.
- CLI screens: ratatui TestBackend (`cargo test -p nori-cli`; `NORI_TUI_DUMP=dir` dumps screens).
- Desktop checks on the SSH PC run in Xvfb. Scope launches, clicks and screenshots to that display;
  keep the owner's desktop and audio output free by using a private audio sink.

## Performance

- Nothing polls or ticks while music plays with the screen off; the seek bar timer runs only while the
  player screen is resumed.
- CPU playback runs in bursts into a 10 s AudioTrack buffer; nothing on the audio path wakes between
  them. No allocation on the audio path (the `no_alloc` tests check it).
- Anything that touches samples disables offload (nori_player::policy). Offload never reaches USB
  outputs. Only the equalizer screen may trade the deep buffer for latency.
- The UI thread never waits for the core: no FFI or OkHttp in constructors or composition.
- One OkHttp pool for API, covers and audio; URLs are stable so caches hit.
- Measure cost on the host (`tools/perf-host.sh`) or reason about it (wakeups, threads, syscalls).

## Never

- Run `tools/bench.sh` (the owner's real-phone comparison) unless the owner asks.
- Post anything on GitHub (an issue or PR comment, a review, a new issue, closing or labeling one) unless
  the owner asked for that post or approved its text. "Do it all" is not approval; show the draft and ask.
- Queue or prefetch provider (`ext-`) tracks the user didn't ask to play: a stream request makes the
  server download them. The next song in the queue plays anyway, so the engine fetches it ahead whatever
  it is; songs further ahead are never a provider's. Provider items are never indexed.
- Use raw Material widgets (`Button`, `FilterChip`, `OutlinedTextField`, `Divider`) in screens; use the
  shapes in the app's `ui/Design.kt`. No liquid-glass imitation on Android; nothing animates unless the
  user touched it, a newer answer moves a page's items or a loading page's placeholders shimmer; measure
  before adding blur or per-frame effects.

## Builds and releases

- `tools/apk.sh [x86_64] [--install]`: release APK into `build/`. `./gradlew :app:assemblePerf
  -PrustTargets=arm64-v8a`: perf build ("nori dev"), see docs/developers/building.md.
- `./gradlew :app:assembleNightly -PrustTargets=arm64-v8a`: a release build named "nori nightly" (id
  `dev.nori.music.nightly`) that installs beside the real app; CI publishes one each night (nightly.yml).
- `./gradlew :app:assembleFdroid -PrustTargets=arm64-v8a,armeabi-v7a,x86_64`: F-Droid's build, the release
  (same id) without Stripe or the updater (docs/developers/building.md).
- `tools/app.sh` drives a debug build over adb (`open`, `play`, `do`, `set`, `state`).
- `tools/release.sh` is the whole release, step by step. The changelog comes from `feat`/`fix`/`perf`
  commit subjects, so write those for users. Signing key `nori-release.jks` +
  `keystore.properties` (gitignored); losing it breaks updates.

## Commits

One line, conventional: `<type>: <what is different now>`, type in `feat fix perf refactor docs build
test chore`, lowercase, no full stop, under 72 chars. No body and no `Co-Authored-By`, even if your tool
asks for one; a commit that settles an issue may end its subject with `(fixes #34)` or carry a `Closes #34`
/ `Fixes #34` trailer so GitHub auto-closes it. One commit per piece of work. Fixing your own unpushed work:
amend it into the commit it fixes; never stack "fix the fix" commits. Small finished work (a fix, docs) goes
straight to master as one commit; a big feature, or work that takes many commits, goes through a PR,
squash-merged only after the owner approves the merge. Work that is one commit never gets a PR.

A branch of many small commits (fixes, tests, follow-ups to one piece of work) lands on master as one
squashed commit, through its PR when it has one: never fast-forward or rebase the pile onto master.

Squash-merging a PR: the subject is the PR's title with its number, `feat: <what> (#81)`. The PR's
description names every issue it settles, one per line (`Closes #12`, `Fixes #34`; `Refs #56` for one it
only helps), and the squash commit's body is those lines alone, so GitHub links and closes them. A commit
straight to master that settles an issue ends its subject with `(fixes #34)`. Remove the branch once
merged.

Every PR lands through GitHub's own squash merge of that PR (`gh pr merge <n> --squash`), a
contributor's too: GitHub then shows it merged and keeps the contributor as its author. Fixes, a rebase
or conflict resolution go onto the PR's own branch first (a fork's PR takes pushes from maintainers);
never rebuild a PR's commit by hand, push it to master yourself, and close the PR afterwards.

<!-- BEGIN BEADS INTEGRATION v:1 profile:minimal hash:46cd31e7 -->

## Session Completion

This protocol applies when ending a Beads implementation workflow. It is subordinate to explicit user, repository, and orchestrator instructions.

1. **File issues for remaining work** - Create beads for anything that needs follow-up
2. **Run quality gates** (if code changed) - Tests, linters, builds
3. **Update issue status** - Close finished work, update in-progress items
4. **Handle git/sync by active profile**:
   ```bash
   # Conservative/minimal/default: report status and proposed commands; wait for approval.
   git status

   # Team-maintainer opt-in only, unless current instructions forbid it:
   git pull --rebase
   bd dolt push
   git push
   git status
   ```
5. **Hand off** - Summarize changes, validation, issue status, and any blocked sync/commit/push step

**Critical rules:**
- Explicit user or orchestrator instructions override this Beads block.
- Do not commit or push without clear authority from the active profile or the current user request.
- If a required sync or push is blocked, stop and report the exact command and error.
<!-- END BEADS INTEGRATION -->

<!-- BEGIN BEADS CODEX SETUP: generated by bd setup codex -->

## Beads Issue Tracker

Use Beads (`bd`) for durable task tracking in repositories that include it. Use the `beads` skill at `.agents/skills/beads/SKILL.md` (project install) or `~/.agents/skills/beads/SKILL.md` (global install) for Beads workflow guidance, then use the `bd` CLI for issue operations.

### Quick Reference

```bash
bd ready                # Find available work
bd show <id>            # View issue details
bd update <id> --claim  # Claim work
bd close <id>           # Complete work
bd prime                # Refresh Beads context
```

### Rules

- Use `bd` for all task tracking; do not create markdown TODO lists.
- Run `bd prime` when Beads context is missing or stale. Codex 0.129.0+ can load Beads context automatically through native hooks; use `/hooks` to inspect or toggle them.
- Keep persistent project memory in Beads via `bd remember`; do not create ad hoc memory files.

**Architecture in one line:** issues live in a local Dolt DB; sync uses `refs/dolt/data` on your git remote; `.beads/issues.jsonl` is a passive export. See https://github.com/gastownhall/beads/blob/main/docs/core-concepts/sync-concepts.md for details and anti-patterns.
<!-- END BEADS CODEX SETUP -->
