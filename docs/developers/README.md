# nori developer guides

For installation and playback help, use the [listener guides](https://norifm.com/docs/).
These pages describe the code on `master`.

<a id="where-to-start"></a>

## Make your first change

1. [Build the client you're working on](building.md#prerequisites). Each platform has its own instructions.
2. Find the code in the [crate map](../../crates/README.md) or
   [trace a song from a click to the audio output](architecture.md#how-playing-a-song-moves-through-it).
3. [Choose a focused test](testing.md#which-tests-to-run) and check the behavior on the affected client.
4. Read [Contributing](contributing.md) before opening a pull request.

<a id="the-pages"></a>

## Find the right guide

| I want to… | Start here |
|---|---|
| Pair devices, sync profiles or host a jam | [Sync](sync.md) and [Jam shares](jam-share.md) |
| Change playback, the queue or storage | [Architecture](architecture.md) |
| Connect a client to the Rust session or add a setting | [Writing a client](writing-a-client.md) |
| Change a screen or interaction | [Nori Seasons](design.md) |
| Translate the app | [Translations](translations.md) |
| Add a music source or fix search and favorites | [Providers](providers.md) |
| Control the desktop app from a launcher or script | [Local API](local-api.md) |
| Work on the iPod touch port | [iPod internals](ipod-internals.md) |
| Work on the iPhone app, or install it with AltStore | [The iPhone client](iphone.md) |
| Diagnose CPU use or audio wakeups | [Performance](perf.md) and [Desktop profiling](desktop-performance.md) |
| Work on payments | [Support nori](support.md) |

## Write a plugin

Start with [what plugins can do](plugins.md) or [build a working effect](plugin-tutorial.md).
Use the [API reference](plugin-reference.md) for permissions, interfaces and limits.
If you're changing how nori loads or runs plugins, read [The plugin host](plugin-host.md).

## Update documentation

Edit developer guides here. The user guides live in `src/content/docs/` in
[norifm/norifm.com](https://github.com/norifm/norifm.com). Explain the behavior a contributor
needs to preserve and link to the code that implements it. When you change a diagram, edit its
`.d2` source in `diagrams/` and regenerate both color schemes.

```sh
cd tools/diagrams
npm ci
npm run draw
npm run check
```

[AGENTS.md](../../AGENTS.md) describes the repository's rules for coding agents.
