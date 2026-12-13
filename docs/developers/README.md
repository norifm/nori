# nori developer docs

These pages explain how nori is built, for people who change its code or write plugins for it. They
describe the code on `master`. The user docs, for listeners, are at
[norifm.com/docs](https://norifm.com/docs/), from `src/content/docs/docs/` in the website's repository,
`norifm/norifm.com`.

The [crate map](../../crates/README.md) lists the Rust crates and their responsibilities.
[AGENTS.md](../../AGENTS.md) gives instructions for coding agents.
[Contributing](contributing.md) explains how to prepare and review a pull request.

## Where to start

- **Fix a bug or add a feature.** Read [Architecture](architecture.md), then [Building](building.md)
  and [Testing](testing.md).
- **Write or port a client.** Read [Architecture](architecture.md), then
  [Writing a client](writing-a-client.md) and [Providers](providers.md).
- **Change what users see.** Read [Nori Seasons](design.md) first, and check your screens against it.
- **Control the desktop app from a launcher or script.** See the [local API](local-api.md).
- **Write a plugin.** Start with [Plugins](plugins.md), build one with the
  [plugin tutorial](plugin-tutorial.md), and look things up in the [plugin reference](plugin-reference.md).
- **Change the plugin host.** Read [The plugin host](plugin-host.md).
- **Make nori faster or lighter.** Read [Performance](perf.md). For the desktop app, also read
  [Desktop profiling](desktop-performance.md).

## The pages

| Page | For | What it holds |
|---|---|---|
| [Architecture](architecture.md) | Every contributor | The layers, the crates, one song traced end to end, the rules that hold |
| [Building](building.md) | Every contributor | Setup, builds for each platform, the perf build, releases |
| [Testing](testing.md) | Every contributor | The test tiers, the local server, device checks |
| [Contributing](contributing.md) | Every contributor | Scope, verification, commits and review |
| [Nori Seasons](design.md) | Anyone changing a screen | The design language: tokens, edges, motion, words, how UI work is shown |
| [Writing a client](writing-a-client.md) | Client authors | What the core does, what a client builds, how to call the core |
| [Translations](translations.md) | Every contributor | The `i18n/` catalog, generator, and adding a language |
| [Providers](providers.md) | Client and core authors | Where a profile's music comes from, and how to add a source |
| [Plugins](plugins.md) | Plugin authors | What a plugin can do, and how it runs |
| [Plugin tutorial](plugin-tutorial.md) | Plugin authors | A first plugin, built step by step |
| [Plugin reference](plugin-reference.md) | Plugin authors | The manifest, the API, the extension points |
| [The plugin host](plugin-host.md) | Core authors | How nori installs, compiles and runs plugins |
| [Performance](perf.md) | Performance work | How nori is measured, and the benches |
| [Desktop profiling](desktop-performance.md) | Performance work | Profiling the desktop app on Linux and macOS |
| [iPod internals](ipod-internals.md) | iPod work | The iPod app: its build, its audio, its limits |
| [Supporting nori](support.md) | Support page work | The Support page and its payment service |
