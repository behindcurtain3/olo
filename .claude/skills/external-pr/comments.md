# Pull request labels and comments

`gh` posts as Ben's account (`benmyles`). Every comment is public and is his to stand behind. Keep comments short, kind, plain, and concrete: thank the contributor for the work, state clearly what happened, and say what happens next. Follow `CLAUDE.md` ("Plain, concrete writing").

Every comment written by an agent must end with one line of its own stating who wrote it, without naming any agent, builder, or model:

```markdown
_Posted for Ben by an AI agent working on Olo._
```

## Never put in a GitHub comment

- This host's name, IP address, or Linux account name.
- Any path in our home or scratch directories (`/home/...`, `/var/tmp/...`, `~/tmp/...`).
- Any agent's, builder's, or model's name.
- Internal request numbers (such as `request N`).
- Screenshots of Ben's desktop, or anything from his private reports or decisions pins.
- Anything the malice pass found before `olo-lead` has reviewed it and decided how to respond.

## Never put in the repository tree

Never write the contributor's real name or GitHub handle in commit messages, `docs/journal/`, `docs/TODO.md`, tests, fixtures, comments, or docs. Write "the contributor" when needed. Git preserves their authorship on their own commits under the merge commit.

## Labels

Keep exactly one `olo:` status label on a pull request at a time. Leave the repository's existing kind labels (`bug`, `enhancement`, `documentation`) alone, or add the one that fits.

Create the six status labels once (check `gh label list` first; `--force` updates descriptions/colors if they already exist):

```bash
gh label create "olo: reviewing"     --color 1D76DB --description "External PR received; product and code review in progress"
gh label create "olo: changes asked" --color FBCA04 --description "Waiting on a question or update from the contributor"
gh label create "olo: integrating"   --color 5319E7 --description "Passed review; integrating, testing, and preparing for main"
gh label create "olo: on main"       --color 0E8A16 --description "Merged on main; queued for the next release"
gh label create "olo: released"      --color 006B75 --description "Included in a published Olo release"
gh label create "olo: declined"      --color D93F0B --description "Closed without merging"
```

Transitioning a label (always remove the previous `olo:` status label in the same call):

```bash
gh pr edit N --remove-label "olo: reviewing" --add-label "olo: integrating"
```

Posting a comment from a scratch file in `$TMPDIR` avoids shell escaping mistakes:

```bash
gh pr comment N --body-file "$TMPDIR/pr-N-comment.md"
```

## Milestone templates

Adapt the bracketed parts to the actual pull request. Drop any sentence that does not apply.

### 1. Received and under review

Label: `--add-label "olo: reviewing"` (plus `--add-label bug` or `--add-label enhancement` if missing).

```markdown
Thank you for opening this pull request. We have it in review and will look at product fit first, then read through the code and test it.

_Posted for Ben by an AI agent working on Olo._
```

### 2. Product review passed

Keep label `olo: reviewing`.

```markdown
The direction here fits Olo [and fixes a real issue in ... / fits well with ...]. Next step is a close read of the diff before we build and test it.

_Posted for Ben by an AI agent working on Olo._
```

(If you plan to add Olo-specific polish in Step 3, say so plainly: "We plan to add [the remaining word catalogs / a regression test / docs] on top during integration if the code review passes.")

### 3. Question or changes asked

Never ask a contributor to rebase or merge `main` into their branch. If the only issue is that `main` moved, keep the current review status and handle the merge ourselves.

Never ask for separate pull requests just to organize the work. Take all the changes we want and handle any split or straightforward fixes ourselves. Ask one concise question only if the contributor has information we need to proceed.

Label: `--remove-label "olo: reviewing" --add-label "olo: changes asked"`.

```markdown
Thank you for putting this together. Before we move ahead with [code review / integration], could you clarify one thing?

- [Concrete question about behavior, edge case, or hardware repro.]

Once we know, we can take it from there.

_Posted for Ben by an AI agent working on Olo._
```

### 4. Declined

Confirm with `olo-lead` first whenever a product decline is not obvious.
Label: `--remove-label "olo: reviewing" --add-label "olo: declined"`, post the comment with `gh pr comment N --body-file "$TMPDIR/pr-N-comment.md"`, then close with `gh pr close N`.

```markdown
Thank you for taking the time to work on this and share it. We are going to close this pull request without merging it because [plain, concrete reason: for example, this was already fixed in <commit> / Olo keeps everything Wayland-only and native without wrapping external tools / ...].

We appreciate the effort and welcome future contributions.

_Posted for Ben by an AI agent working on Olo._
```

### 5. Code reviewed

Keep label `olo: reviewing` until integration starts (if integration begins immediately, you can combine steps 5 and 6 into one clear comment and switch straight to `olo: integrating`).

```markdown
Code review is complete and looks good. Next we are moving it onto an integration branch from `main` to build, test, and verify the behavior.

_Posted for Ben by an AI agent working on Olo._
```

### 6. Being integrated (with any changes we made on top)

For a partial integration, name what we are taking and what we are leaving out. Skip the full-merge wording below.

Label: `--remove-label "olo: reviewing" --add-label "olo: integrating"`.

```markdown
This passed code review and is now in integration and testing on a branch from `main`, keeping your commits as they are under a merge commit.

A few things we are adding on top before it lands:
- [Concrete change and why, for example: added the missing translations across all 13 catalogs in `data/words/` and checked layout in German.]
- [Concrete test or fix and why.]

We will update here once the final review and checks pass and it lands on `main`.

_Posted for Ben by an AI agent working on Olo._
```

(If no follow-up edits were needed, replace the middle paragraph with: "No follow-up code changes were needed on top of your commits; we are running the test and UI checks now.")

### 7. On `main`, in the next release (lead step)

If we took only part, link the commits on `main`, thank the contributor and briefly explain what we left out. Close the pull request once the selected work lands. Do not say the whole pull request merged.

After `tools/dev/push` lands the merge commit on `main`, GitHub automatically marks the pull request merged and closes any linked issue (`Fixes #M`).
Label: `--remove-label "olo: integrating" --add-label "olo: on main"`.

```markdown
Merged on `main` as `<merge-sha>` (keeping your commit(s) intact)[, with follow-up commit `<fix-sha>` for ...]. Thank you for the contribution.

What was checked before landing:
- [Concrete tests, lints, headless or VM runs, and visual checks.]

[Not run on our side: <hardware or configuration we do not have here>.]

This will go out in the next Olo release; we will post the release tag here once it is published.

_Posted for Ben by an AI agent working on Olo._
```

### 8. Released as `vX` (lead step)

After `tools/publish-release.sh` prints `published URL` (with the release notes crediting `(contributed in pull request #N)`).
Label: `--remove-label "olo: on main" --add-label "olo: released"`.

```markdown
This is now out in [vYYYY.MM.DD](https://github.com/benmyles/olo/releases/tag/vYYYY.MM.DD). Thanks again for the contribution.

_Posted for Ben by an AI agent working on Olo._
```
