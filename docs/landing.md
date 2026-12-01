# Landing pull requests

GitHub lands PRs on its own servers. Nobody runs a merge queue on a Mac, keeps a hold list, or polls GitHub to see
whether a PR can go in. The design and the settings it needs are in #5613.

## How a PR lands

1. Open the PR (it closes an issue, as always). Once it's truly done (CI green, threads resolved, its review round and
   any real-input check finished, no owner decision pending), run `scripts/agent/land <pr>`. It adds the `land`
   label, the author's opt-in to the merge queue, then queues GitHub's auto-merge with a squash (two GraphQL calls). It never merges on the spot: when GitHub would merge at once (before the
   Land gate is required), it says so, merges nothing and exits 3.
2. The **Land gate** check (`.github/workflows/land.yml`, `.github/land/gate.cjs`) is green only when all of these hold:
   - the latest run of every other check and status on the head passed or was skipped, and none is running;
   - `Conventions` ran on the head (it runs on every PR, so its run proves the PR's workflows started);
   - only the newest run of each workflow counts, and every workflow run on the head has finished;
   - `Linked issue` checked the head, and Vouch labelled the author `vouch:trusted`;
   - Greptile's `Greptile Review` check passed on the head (or the PR has `greptile-waived`);
   - the PR carries `land`, has no `hold` label and isn't a draft;
   - its author isn't unvouched or denounced. An unvouched author's PR lands only by a maintainer's hand, even after
     `run-ci`.
   - When several open PRs share a head, they share the strictest verdict.
3. The ruleset "land on green" requires the Land gate and resolved conversations. GitHub merges the moment both hold.
4. `scripts/agent/land --watch <pr> --deadline 3600`, run with `run_in_background`, reads the PR board and exits:
   - 0 when the PR landed;
   - 3 when it needs you, printing why (a failed check, a conflict, an open thread, a base that isn't `main`);
   - 4 when it was closed without landing;
   - 124 at the deadline.

   It costs no API quota until the PR leaves the board.

## Opt-in, holds and waivers

- `land`: the author's opt-in. Without it the Land gate fails and the shepherd leaves the PR alone (no stall note,
  no JSON merge, no flake re-run). `scripts/agent/land <pr>` adds it.
- `hold`: overrides `land`. The Land gate fails while it's on. Take it off and the PR lands as soon as it's green.
- `greptile-waived`: land without a passing Greptile review of the head. Use it only when Greptile skipped, failed to
  run or is down.
- A draft never lands. Mark it ready for review.

## The PR shepherd

`.github/workflows/pr-shepherd.yml` runs every 5 minutes on the Actions token, from the default branch:

- **Landed bases.** A PR whose base branch already landed in `main` is retargeted to `main`.
- **Known flakes.** A failed run is re-run once when every failed job's log matches an entry in
  `.github/land/flaky.json`. An entry names the issue that tracks the flake, its workflow and job, a pattern, and an
  `expires` date at most 14 days after `added`. A flake is a bug: the entry buys time to fix it, not a way around it.

  ```json
  [{ "issue": 5384, "workflow": "GPUI", "job": "GPUI crates", "pattern": "FSEvents watcher timed out",
     "added": "2026-11-30", "expires": "2026-12-14" }]
  ```
- **JSON-only conflicts.** A trusted, same-repository branch whose only conflicts are in
  `crates/ardia-ui/src/settings/whats_sent.json` or `apps/browser/src/boundaries.json` gets `main` merged in by `.github/land/json-merge.cjs`. That three-way merge
  takes keys and list items both sides added, and stops on a key both sides changed. The push uses the ardia-agents
  App token so CI runs on it, and leaves a note: pull before your next push (`git pull --no-rebase`).
- **Stalled PRs.** A team PR that has been quiet for 30 minutes and isn't landing gets the `stalled` label and one
  note naming every reason. Both go away once nothing holds it.
- **The PR board.** It writes `board.json` to the `pr-board` branch: each PR updated in the last 3 days, with its
  head, Land gate verdict and reasons, open threads, conflicts, auto-merge and stalled reasons.
  `scripts/agent/land --board` lists what's stuck. Run the workflow with `dry_run` to see what it would do.

## API budget

The gate and the shepherd run on the repository's Actions token, not the owner's (`docs/ci-api-budget.md`). Agents
read the board with `git fetch`, which counts against no API limit. `scripts/agent/gh-app-token` gives agents the
ardia-agents App's own token once the owner has created the App (#5613), so they stop sharing the owner's 5,000 calls
an hour.

## Migration

Until the owner turns on auto-merge and the "land on green" ruleset (#5613), the Land gate, the stalled notes and the
board only report: they block nothing. After that:

- delete the local merge-queue and stalled-PR scripts;
- replace hold lists with the `hold` label;
- agents use `scripts/agent/land` instead of `gh pr merge` or a merge loop.
