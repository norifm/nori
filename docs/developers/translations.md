# Translations

To fix an existing translation, find the English text in `i18n/<lang>.json`, for example
[the Polish catalog](../../i18n/pl.json). Edit the translated value and keep all placeholders.
Then regenerate the client files and check your changes.

```sh
python3 tools/i18n.py generate
python3 tools/i18n.py check
```

If the English wording changes, edit the Android resource or the client's translation call
first. Run `python3 tools/i18n.py extract` before updating translations. Direct edits to
`i18n/en.json` or the generated client files disappear the next time you run the tools.

Each client formats its own text. The Rust core provides data, enums, the `Language` setting,
locale resolution (`Language::resolve`) and plural categories (`plural_category`).

## Catalog format

`i18n/en.json` is the canonical English source catalog extracted from Android's `strings*.xml` and
every client's translation calls. Each target language (`i18n/es.json`, `i18n/pl.json`,
`i18n/zh-Hans.json`, `i18n/zh-Hant.json`) uses the same JSON structure:

- `strings`: map from canonical English string to its translation. Placeholders (`%s`, `%d`,
  `%1$s`, `{name}`, ...) must match the source string.
- `plurals`: map from plural key (such as `"songs"` or `"albums"`) to CLDR quantity forms
  (`one` and `other`; Polish adds `few` and `many`; Chinese has only `other`).
- `arrays`: map from array key (such as `"stats_weekdays"`) to a list of the same length as `en`.
- `android_overrides` (optional): per-Android-resource-name override when two Android resources
  share the same English string but need different translations in context.

Keep `nori` lowercase, leave proper nouns (`AutoMix`, `AutoEQ`, `OpenSubsonic`, `Navidrome`,
`octo-fiesta`, `ListenBrainz`, `Libre.fm`, `Last.fm`, `ReplayGain`, `FLAC`, `Opus`, `MP3`, `好`)
unchanged, and match nori's short, plain tone.

## Writing a translation

Layouts are sized for the English text. A label much longer than the English wraps, truncates or
pushes its row out of line, so keep each translation close to the English length. Prefer the word
a big music app uses on that platform over a literal rendering, and drop words the screen already
says. Write as the app speaks to its listener: informal imperative in Polish, `tú` in Spanish.

Use the same word for the same thing everywhere:

| English | Polish | Spanish | Simplified Chinese | Traditional Chinese |
|---|---|---|---|---|
| Song | utwór | canción | 歌曲 | 歌曲 |
| Artist | wykonawca | artista | 艺人 | 藝人 |
| Album | album | álbum | 专辑 | 專輯 |
| Playlist | playlista | playlist | 歌单 | 播放清單 |
| Queue | kolejka | cola | 播放队列 | 播放佇列 |
| Library | biblioteka | biblioteca | 音乐库 | 音樂庫 |
| Favorites | Ulubione | Favoritos | 收藏 | 收藏 |
| Profile | profil | perfil | 档案 | 設定檔 |
| Plugin | wtyczka | plugin | 插件 | 外掛 |
| Equalizer | EQ | ecualizador | 均衡器 | 等化器 |
| Filter type (EQ) | typ filtra | tipo de filtro | 滤波器类型 | 濾波器類型 |
| Audio channel | kanał | canal de audio | 声道 | 聲道 |
| Remote control | zdalne sterowanie | control remoto | 遥控 | 遙控 |
| Jam | sesja Jam | Jam | Jam | Jam |

Use each language's own quotation marks (`„…”`, `«…»`, `“…”`, `「…」`) and full-width punctuation in
Chinese, with a space between Chinese and Latin text or numbers.

## Commands

```sh
python3 tools/i18n.py extract    # update i18n/en.json from Android XML and client code
python3 tools/i18n.py generate   # regenerate Android, Desktop, CLI, Web, iPod and iPhone artifacts
python3 tools/i18n.py check      # verify placeholders, plural forms, and generated-file freshness
```

Generated artifacts:

| Client | Generated output | How it loads |
|---|---|---|
| Android | `android/app/src/main/res/values-<lang>/strings*.xml`, `android/core/src/main/res/values-<lang>/strings.xml` (`values-b+zh+Hans` for a tag with a script) | Standard Android resources via `Say.localizedContext` |
| Desktop | `crates/desktop/src/i18n_gen.rs` | Static sorted Rust lookup tables + Slint `L10n.t(...)` |
| Terminal | `crates/cli/src/i18n_gen.rs` | Static sorted Rust lookup tables via `tr(...)` |
| Web | `web/src/i18n/<lang>.json` | Lazy-loaded JSON bundle (`en` loads 0 bytes) |
| iPod | `ios/Resources/<lang>.lproj/Localizable.strings` and `.stringsdict` | Native `Bundle` lookup via `L(...)` / `LF(...)` / `LP(...)` |
| iPhone | `iphone/Resources/<lang>.lproj/` | As the iPod's, with "iPod" turned into "iPhone" in the words both share, and `InfoPlist.strings` and `AppShortcuts.strings` for what the system shows |

## Adding a language

1. Update `Language`, `Language::tag` and `Language::resolve` in
   [settings.rs](../../crates/settings/src/settings.rs). Check whether the language
   needs a new plural rule in `plural_category`.
2. Add the language’s native name to each client’s language picker. On Android,
   update `strings.xml` and `SettingsPages.kt`. For the other clients, use
   `crates/desktop/src/settings.rs`, `crates/cli/src/settings_view.rs` (also its
   `localized_groups`), `web/src/words.ts`, `web/src/ui/Look.svelte` and `ios/Sources/Say.swift`.
3. Include the locale in `androidResources.localeFilters` in `android/app/build.gradle.kts`
   and register the web loader in `web/src/state/i18n.svelte.ts`. Android TV words live in
   hand-written `values-<lang>-television` files in `android/app` and `android/core`; add the
   language there too, or a TV shows the phone's words in it.
4. Add the required plural forms to `REQUIRED_PLURALS` in `tools/i18n.py` and create
   `i18n/<lang>.json`. Run `python3 tools/i18n.py generate` and `python3 tools/i18n.py check`.
5. If adding a language changes the stored format, regenerate the fixture with
   `NORI_BLESS=1 cargo test -p nori-settings --test stored_format`. Review the
   changes to `crates/settings/testdata/stored_format.txt` before committing.
