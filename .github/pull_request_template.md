<!--
The title names the work as a whole: `<type>: <what is different now>`, lowercase, no full stop, under
72 characters. The pull request lands by rebase merge, so its commits reach master as they are: each one
a logical step, written as docs/developers/contributing.md says.
-->

## What changes

<!-- What is different now, and why. For a fix: the cause, and the test that fails without it. -->

## Issues

<!-- One per line: Closes #12, Fixes #34, or Refs #56 for one this only helps. -->

## Clients

<!-- Every client gets the change. Tick the ones it reaches; for one left out, say why. -->

- [ ] Android
- [ ] Desktop
- [ ] Web
- [ ] Terminal
- [ ] iPod
- [ ] Only the core, no client sees it

## Screenshots

<!-- For a change people see: before and after, and Android's screen as the reference. Delete if none. -->

## Checks

<!-- Tick what you ran. contributing.md's table says which a change needs. -->

- [ ] `tools/check.sh changed`
- [ ] `tools/check.sh rust --workspace` and `tools/check.sh clippy --workspace`
- [ ] `tools/check.sh web` and `tools/check.sh ipod` (core, host, engine or remote changed)
- [ ] `tools/check.sh android`, `tools/smoke.sh` and the e2e sections it touches (Android changed)
- [ ] Developer docs updated in this change
