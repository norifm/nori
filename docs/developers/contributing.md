# Contributing

You contribute to nori with a pull request on [GitHub](https://github.com/norifm/nori). nori is
licensed AGPL-3.0-or-later ([LICENSE](../../LICENSE)).

## Before you start

- Read [AGENTS.md](../../AGENTS.md). It is the working agreement for people and agents alike: the
  commands, what belongs in the core and what in a client, and the rules for code and tests.
- Read [Architecture](architecture.md) for the layers and the rules that hold.
- Set up your machine with [Building](building.md), and learn the test tiers in [Testing](testing.md).
- Run Cargo with at most four jobs (`-j4`). More jobs can run the machine out of memory.

Two rules shape most changes:

- **A bug fix starts with a test that fails on the bug.** Find the cause first, then fix it there.
- **A feature is built in Rust first.** Then it is wired into every client that has the screen for it:
  Android, the desktop app, the terminal app, the iPod app and the web client. If you leave a client
  out, say which one and why in the pull request.

## Before you commit

Before each commit, run the tests and clippy of the crates that your change reaches:

```sh
tools/check.sh changed
```

A change that reaches no desktop crate builds only the crates it reaches, so it needs no desktop
libraries. A change that reaches one builds the whole workspace.

Before a batch of commits goes to master, or before you mark a pull request ready, run the checks that
the batch reaches:

| The batch changes | Run |
|---|---|
| Anything | `tools/check.sh rust --workspace` and `tools/check.sh clippy --workspace` |
| A crate the web or iPod clients use (core, host, engine, remote) | `tools/check.sh web` and `tools/check.sh ipod` |
| Code that reaches Android | `tools/check.sh android`, `tools/smoke.sh`, and the `--only` sections of `tools/audio-e2e.sh` and `tools/feature-e2e.sh` that it touches |

`tools/check.sh` runs one heavy build at a time across worktrees. Two at once make the machine swap.

CI fails on any clippy warning. `tools/audio-e2e.sh --list` and `tools/feature-e2e.sh --list` name the
sections. [Testing](testing.md) explains the device checks and the emulator they need.

## Commits

A commit message is a one-line subject in the conventional form, lowercase, with no full stop and
under 72 characters, then a blank line and a body:

```text
<type>: <what is different now>

Why the change is made: the problem or the need, and the constraint
that shaped it. How it goes about it, where the diff doesn't show that:
the approach chosen over another, what was tried and dropped, a risk
left open.
```

The type is one of `feat`, `fix`, `perf`, `refactor`, `docs`, `build`, `test` or `chore`. The changelog
is made from the `feat`, `fix` and `perf` subjects, so write those for the people who use nori:
`fix: bluetooth device retries no longer overlap`.

Write the body in plain sentences wrapped at 72 columns, for someone reading the history who wasn't
there: it answers what they would otherwise have to ask you. Don't list the files or restate the diff.
Only a change whose subject says everything, such as a typo or a version bump, may leave the body out.
Leave out tool trailers such as "Co-Authored-By". Write `BREAKING CHANGE` in a body only for a change
that breaks something, because the changelog lists those commits under Breaking.

A commit is one logical step, not a whole feature: a change that makes sense on its own and leaves the
tree building with its tests passing, together with its tests and docs. A feature is usually several
steps, for instance the refactor that makes room for it, the new piece in Rust, each client wiring it
up, and a test script. Don't mix unrelated changes in one commit. The history should read as the story
of how the code got where it is, one step at a time.

Only a step that people who use nori notice is `feat`, `fix` or `perf`, since each becomes a line in the
changelog. The steps under it are `refactor`, `test`, `docs`, `build` or `chore`.

If you fix your own work before it reaches `master`, fold the fix into the commit it fixes (amend it, or
`git commit --fixup` and an autosquash rebase) instead of adding a new commit.

## Pull requests

A pull request lands on `master` through a rebase merge, after the owner approves the merge. Its
commits go onto `master` as they are and keep their authors, so before the merge, rebase the branch onto
`master` and make sure every commit on it follows the rules above. Write the title in the commit form
too, naming the work as a whole.

The description names every issue the pull request settles, one per line: `Closes #12` or `Fixes #34`,
and `Refs #56` for an issue it only helps. GitHub then links and closes them.

A new pull request starts from the template in `.github/pull_request_template.md`: what changes, the
issues, the clients it reaches, screenshots and the checks you ran. Write the description for a person:
plain sentences on what changes for the people who use nori and why. Leave out tool lines such as
"Generated with" or "Co-Authored-By".

A change people can see needs screenshots: before and after, on each client it reaches, with Android's
screen as the reference. Put them on an orphan branch named `<branch>-screenshots` and link each by its
commit SHA (`https://raw.githubusercontent.com/norifm/nori/<sha>/<file>.png`), not by the branch name:
GitHub caches images by URL, so a picture pushed again to the same URL shows the old one. Delete the
branch once the pull request is merged. Leave out a client you couldn't run, rather than showing
another client's screen in its place.

## Docs

The docs for a change go in one of two places:

| Docs | Where | When they change |
|---|---|---|
| Developer docs | `docs/developers/` in this repository | With the code, in the same commit |
| User docs | `src/content/docs/docs/` in `norifm/norifm.com` (private) | When a change alters what users see |

The writing rules and lint (`docs-lint.py`) live in `norifm/norifm.com` under
`.claude/skills/writing-docs/`.

## Security

Report a vulnerability privately, as [SECURITY.md](../../SECURITY.md) says. Do not open a public issue
for it.
