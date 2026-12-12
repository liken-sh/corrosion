# Working in the liken fork of Corrosion

This is liken's fork of superfly/corrosion. `liken/README.md` explains
the branches, the stack, and the release. Read it before you change
anything, and keep its stack table current.

`main` mirrors upstream and takes no commits. The `liken` branch has the
fork's own work, so treat `liken` as this repository's main branch in any
process that names one.

## What the fork is for

The fork exists to control the image build and to carry the changes
that `liken`'s clusters need. A change does not have to be one that
upstream would accept: it can add a feature, a setting, or a new crate
when `liken` needs one.

Stay current with upstream. The fork rebases onto each new upstream
`main` to keep upstream's fixes and improvements, so do not move,
rename, or restructure upstream's code in a way that makes the next
rebase hard. Put new code in new files or new crates where you can,
and keep each change to upstream's files as small as the change
allows.

Land each change as a commit that a reader can follow on its own, and
do not mix a cleanup into it. A change that helps anyone who runs
Corrosion can go upstream as a pull request, but the stack does not
wait for upstream to merge it.

## The rules

- `main` mirrors upstream. Never commit to it.
- A change meant for upstream starts as a branch from `main`, so a
  pull request to superfly/corrosion can come from that branch. It
  joins the `liken` stack by cherry-pick, and its row in the README's
  stack table records whether it has a pull request. Any other change
  is a commit on `liken`.
- The bottom commits of the stack are the only commits that change
  the fork's own description and rules, and they touch none of
  upstream's files. Do not edit upstream's README, workflows, or Cargo
  profiles there.
- Do not merge `main` into `liken`. Rebase.
- Do not tag from any branch except `liken`.
- Run the workspace's tests before a change joins the stack. The
  `liken` branch's CI runs them on each push and before each release.

## Prose

Follow the [`liken` writing guide](https://github.com/liken-sh/liken/blob/main/brand/voice.md)
in the fork's own files and commit messages. Write for someone who
understands Corrosion but may be new to the way `liken` deploys it.
Explain why a change matters to those clusters.

Use comments to explain how the code works now and why. Put the
history in the commit message. Summarize the change in the subject,
leave a blank line, then explain the reason in a short paragraph.
Link to the upstream pull request when there is one.

Follow upstream conventions in code intended for upstream.
