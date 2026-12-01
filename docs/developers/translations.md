# Translations

nori keeps every translation in one place under `i18n/<lang>.json` and generates the native files
each client reads. The Rust core still returns enums and data, never user-facing prose; the core
owns only the `Language` setting (`crates/settings/src/settings.rs`), locale resolution
(`Language::resolve`), and CLDR cardinal plural categories (`plural_category`).

## Catalog format

`i18n/en.json` is the canonical English source catalog extracted from Android's `strings*.xml` and
every client's translation calls. Each target language (`i18n/es.json`, `i18n/pl.json`, ...) uses
the same JSON structure:

- `strings`: map from canonical English string to its translation. Placeholders (`%s`, `%d`,
  `%1$s`, `{name}`, ...) must match the source string.
- `plurals`: map from plural key (such as `"songs"` or `"albums"`) to CLDR quantity forms
  (`one`, `other`, and for Polish also `few` and `many`).
- `arrays`: map from array key (such as `"stats_weekdays"`) to a list of the same length as `en`.
- `android_overrides` (optional): per-Android-resource-name override when two Android resources
  share the same English string but need different translations in context.

Keep `nori` lowercase, leave proper nouns (`AutoMix`, `AutoEQ`, `OpenSubsonic`, `Navidrome`,
`octo-fiesta`, `ListenBrainz`, `Libre.fm`, `Last.fm`, `ReplayGain`, `FLAC`, `Opus`, `MP3`, `好`)
unchanged, and match nori's short, plain tone.

## Commands

```sh
python3 tools/i18n.py extract    # update i18n/en.json from Android XML and client code
python3 tools/i18n.py generate   # regenerate Android, Desktop, CLI, Web, and iPod artifacts
python3 tools/i18n.py check      # verify placeholders, plural forms, and generated-file freshness
```

Generated artifacts:

| Client | Generated output | How it loads |
|---|---|---|
| Android | `android/app/src/main/res/values-<lang>/strings*.xml`, `android/core/src/main/res/values-<lang>/strings.xml` | Standard Android resources via `Say.localizedContext` |
| Desktop | `crates/desktop/src/i18n_gen.rs` | Static sorted Rust lookup tables + Slint `L10n.t(...)` |
| Terminal | `crates/cli/src/i18n_gen.rs` | Static sorted Rust lookup tables via `tr(...)` |
| Web | `web/src/i18n/<lang>.json` | Lazy-loaded JSON bundle (`en` loads 0 bytes) |
| iPod | `ios/Resources/<lang>.lproj/Localizable.strings` and `.stringsdict` | Native `Bundle` lookup via `L(...)` / `LF(...)` / `LP(...)` |

## Adding a language

1. Add the variant to `Language` in `crates/settings/src/settings.rs`, update `Language::tag` and
   `Language::resolve`, and add its CLDR plural rule in `plural_category` if needed.
2. Add the native-name choice label in each client's settings map (`strings.xml`, `SettingsPages.kt`,
   `crates/desktop/src/settings.rs`, `crates/cli/src/settings_view.rs`, `web/src/words.ts`,
   `ios/Sources/Say.swift`), add the locale tag to `androidResources.localeFilters` in
   `android/app/build.gradle.kts`, and add the locale loader entry in `web/src/state/i18n.svelte.ts`.
3. Add `REQUIRED_PLURALS` for the language in `tools/i18n.py`, create `i18n/<lang>.json`, and run:
   ```sh
   python3 tools/i18n.py generate
   python3 tools/i18n.py check
   ```
4. Update `crates/settings/testdata/stored_format.txt` if the stored format changes
   (`NORI_BLESS=1 cargo test -j4 -p nori-settings --test stored_format`).
