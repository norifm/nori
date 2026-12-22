# Submitting nori to F-Droid and Flathub

Do this once per store, after 1.4.0 is released. It is the first release whose F-Droid build has the app ID
`com.norifm.nori`; F-Droid can't change an ID after accepting it. Start with F-Droid, which has less to prepare.

Before you start, get two answers from filipton: why nori was written, and which parts of the code, docs and
packaging AI wrote and roughly how much. Both stores want the first. Flathub requires the second.

## F-Droid

Merge requests get closed for removing the template, for being under six months old without asking for the
exception, and for unanswered questions.

1. On GitLab, fork [fdroiddata](https://gitlab.com/fdroid/fdroiddata). Keep the fork public.
2. Write the recipe. This fills in the version and commit:

   ```sh
   git clone https://github.com/norifm/nori && cd nori
   python3 tools/fdroid.py --recipe v1.4.0 > com.norifm.nori.yml
   ```

3. In the fork, create the branch `com.norifm.nori` and add the file as `metadata/com.norifm.nori.yml`.
   Commit it as `New app: nori`.
4. Wait for the fork's pipeline to pass. If GitLab asks for a phone number or a card, don't give one. Say in
   the merge request that the pipeline needs starting.
5. Open a merge request titled `New app: nori`. Keep the whole template. Write the two introductions, add
   screenshots with English text, and cover these below them:
   - **Six-month rule:** public since September 2026. Ask for the exception for apps with users, with the
     current downloads and stars and a link to [#232](https://github.com/norifm/nori/issues/232).
   - **App ID:** the GitHub APK is `dev.nori.music`. The keys differ, so the two install side by side.
   - **Reproducible builds:** off. The GitHub APK has Stripe and an updater; this build has neither.
   - **NonFreeNet:** the YouTube Music and SoundCloud plugins, and online lyrics.
6. Tick what is true and remove the `Closes rfp#` line.
7. Answer reviewers within a few days. If nori releases again meanwhile, run step 2 with the new tag and
   replace the file.

| A reviewer may ask | Answer |
|---|---|
| Why does the recipe set `output`? | The F-Droid build is a build type, not a flavor, so F-Droid can't find the APK by itself |
| Does it download code? | Plugins, when the user installs one. Their updates wait for the user in this build |
| Is there tracking or an update check? | No. A crash report opens a GitHub issue that the user sends |

After F-Droid publishes nori, add its signing certificate for `com.norifm.nori` to
`web/cloudflare/.well-known/assetlinks.json` and to the sync server. Until then, jam and share links don't open
the F-Droid app by themselves.

## Flathub

A person has to do all of this. [Flathub's rules](https://docs.flathub.org/docs/for-app-authors/requirements#generative-ai-policy)
ban AI from the manifest, the pull request and the replies, and repeated violations can get you banned. AI may
explain a build error. `packaging/flatpak/com.norifm.nori.yml` is partly AI-written, so don't submit it or copy
from it.

1. Write `com.norifm.nori.yml` from Flathub's docs and
   [Neovide's manifest](https://github.com/flathub/dev.neovide.neovide), which also compiles Skia for a Rust app.
   Make nori the last module and its Git repository that module's first source: Flathub's bot reads the
   project's history from there.
2. Generate `cargo-sources.json` from the release's `Cargo.lock` with
   [flatpak-cargo-generator](https://github.com/flatpak/flatpak-builder-tools/tree/master/cargo). Add a
   `flathub.json` that limits the build to `x86_64` and `aarch64`.
3. [Build, run and lint it](https://docs.flathub.org/docs/for-app-authors/submission#build-and-install).
4. Record a short video of that Flatpak on Linux: open nori, play a song, show the queue and lyrics.
5. Fork [flathub/flathub](https://github.com/flathub/flathub/fork) with **Copy the master branch only** off.
   Branch from `new-pr` and add the three files.
6. Open a pull request against `new-pr`, titled `Add com.norifm.nori`. Fill in the form without changing its
   wording, with the video attached. A bot closes incomplete requests within a minute. If it does, fix the
   description and comment there. Don't open another one.
7. Once reviewers are happy, comment `bot, build`.
8. After approval, accept the repository invitation within a week, with 2FA on. Then verify `norifm.com` in
   Flathub's developer portal.

| The form asks for | Facts |
|---|---|
| History and real use | Public since 21 September 2026, a stable release most weeks, several contributors, current downloads |
| AI-generated material | What filipton told you. State the amount honestly; hiding it can get the app refused |
| Permissions | Network: servers, plugins, lyrics. Wayland, X11, IPC and DRI: the window. PulseAudio: sound. `xdg-music:ro`: local files. `org.bluez`: headphone plugins. `org.kde.StatusNotifierWatcher`: the tray icon |

Reviewers of other music players objected to permissions copied from another app, whole-home access, old
runtimes and LLVM versions, prebuilt binaries, comments that explain the obvious, and missing ARM builds.

## How accepted apps wrote theirs

Read these for length and tone, then write your own.

- F-Droid: [Reprise](https://gitlab.com/fdroid/fdroiddata/-/merge_requests/61119) and
  [MPx Player](https://gitlab.com/fdroid/fdroiddata/-/merge_requests/57521) for the introductions,
  [Plektra](https://gitlab.com/fdroid/fdroiddata/-/merge_requests/62025) for showing real use.
- Flathub: [Subsound](https://github.com/flathub/flathub/pull/8348) and
  [Nocturne](https://github.com/flathub/flathub/pull/8199) for the description,
  [2ksbox](https://github.com/flathub/flathub/pull/11586) and
  [klia-transcribe](https://github.com/flathub/flathub/pull/11601) for disclosing a lot of AI-written code.
