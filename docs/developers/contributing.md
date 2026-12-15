# Contributing

Use a branch and a [pull request](https://github.com/norifm/nori/pulls) for every change to
`master`, including small docs fixes. Keep each PR focused on one problem.
Include the code, tests and docs that solve it. If an edit would still be useful without this
change, consider whether it belongs in a separate PR.

## Plan the change

Search existing issues and pull requests for the same problem. Read the original report and any
examples in the discussion. For a bug, reproduce the failure before changing the code.
If a previous fix covered this behavior, check its assumptions and verify both cases.
See [Which regression tests to keep](testing.md#which-regression-tests-to-keep).

Put shared behavior in Rust and keep it consistent across clients. A change to one shared rule
can require edits in several clients. A tray menu fix may affect only the desktop app.
See [Architecture](architecture.md), the [crate map](../../crates/README.md) and
[Nori Seasons](design.md) for UI changes.

### When to update the docs

Correct any [developer instructions](README.md) the change makes inaccurate. If listeners need
different steps, mention the affected `norifm/norifm.com` page in the PR description.

“The queue supports duplicate songs” leaves a client author guessing how to remove one.
Give them the rule they need to implement the action.

> A song can appear twice in the queue. Use the selected entry's queue index to remove the
> right copy.

For listeners, use the label on the screen. If a button has only an icon, describe it and
say what changes when you use it.

> Tap **好** next to the song title to add the song to **Favorites**. The square fills in.
> Tap it again to remove the song from Favorites.

Check the instructions in the client you describe. Try the reverse action too. Update any
screenshot that shows a different control and keep links to existing sections working.

## Write commits for review

One commit is fine for a small change. Split larger changes into logical steps when that helps
review. For example, import an upstream library in one commit and patch it in the next.

Use a lowercase conventional subject under 72 characters without a final period. Use the same
format for the PR title.

```text
fix: keep touchpad scrolling smooth after a pause in rendering
```

Choose `feat`, `fix`, `perf`, `refactor`, `docs`, `build`, `test` or `chore`. The changelog uses
`feat`, `fix`, `perf` and `refactor` subjects from `master`. Describe the effect for the person
who uses nori. For internal work, describe the change for the developer.

Explain decisions and trade-offs in the PR description. Agents write single-line commits
without tool signatures. Leave existing contributor messages intact.

## Show that it works

Run focused checks locally and use [Testing](testing.md#which-tests-to-run) to identify gaps
in CI coverage. Check the combined change before merge. Intermediate commits need no separate
full run.

Review the full diff against the target branch. Use the
[PR template](../../.github/pull_request_template.md) to explain the result in your own words.

- Describe the problem, its cause and how the change solves it. For a feature, describe the task
  it makes possible.
- Name the shared code that changed and the clients where people see a difference. Explain
  compatibility edits and any limits on client support.
- Name the tested revision and environment. Give the steps and observed results. Distinguish
  a build, a simulation and a run in the app. List failed and skipped checks. If you lack the
  affected device or server, share the evidence you have and say what still needs verification.
- Use `Closes #12` or `Fixes #34` only when the final revision resolves the reported case.
  Give evidence for the conditions that matter, such as the server's playlist ID format or the
  window system that delivered a gesture. Use `Refs #56` if the fix is partial or unverified.
  Put each issue reference on a separate line.

For example, a replay can check how far a list glides. To check event delivery, send a swipe
through the window system. Check that the page glides after a quick release and stops if you
pause before lifting your fingers.

### Screenshots and recordings

Include before and after screenshots for each client with a visible change. Use Android as the
reference when it applies. For motion or timing, add a short recording. Identify test fixtures
and say which clients you could not run.

Check the captures for private details, then drag them into the PR description on GitHub.
With [GitHub CLI](https://docs.github.com/en/github-cli/github-cli/attaching-files-with-github-cli),
use `--attach` once per file. If you reference the same paths in your Markdown, GitHub CLI
replaces them with the uploaded URLs. Never commit media made for PR review on any branch.

After upload, use the attachment URLs in a table so both states fit on screen together.
Capture the same viewport and data when possible. Keep the originals at full resolution
and set the display width to about 240 px for phones or 350 px for landscape shots.
Put extra states and recordings in a labeled `<details>` section below the comparison.

```markdown
| Before | After |
| :---: | :---: |
| <img width="240" alt="Totals overlap the chart" src="BEFORE_URL"> | <img width="240" alt="Totals above the chart" src="AFTER_URL"> |
```

## Review and merge

Check whether the change solves the reported problem and preserves existing behavior. Trace
regressions into unchanged code when the PR makes a broken path reachable. If a failure predates
the PR and the change leaves it unaffected, keep it out of the review findings and fixes.

Revise the original PR or open a replacement if the approach changes substantially. Explain
what changed during review and why. In the replacement PR description, link the original PR,
credit the contributor by name and describe which parts you used.

Run the contributor's tests on the revised code. Confirm the original use case still works and
show how the revision handles the case raised in review. If a test assumed the wrong behavior,
explain why and preserve coverage for the original problem.

Keep the PR description current. Repeat checks affected by later changes. Label results and
screenshots from earlier revisions with their commit IDs. If a revision changes what a screenshot
shows, capture it again.

Wait for the required CI checks to pass and resolve any merge conflicts. The branch can be
behind `master`. If changes since the last CI run could affect the same behavior, test the
combined result before merging, even when Git reports no conflict.

Squash into one commit on `master`. Keep the contributor as author when merging their PR.
Use only the PR title and number for the commit message, such as
`fix: keep touchpad scrolling smooth (#81)`.

## License and security

nori uses [AGPL-3.0-or-later](../../LICENSE). Report vulnerabilities privately as described in
[Security](../../SECURITY.md).
