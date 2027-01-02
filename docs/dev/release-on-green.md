# Release on green

Owner's decision: a release goes out whenever main is green and holds something users
would notice. Releases were already automatic once started (built, signed and published by
`release.yml` with no approval); this adds the start.

A planned tag (a minor release or a named patch) is rehearsed as a full draft a day before it:
[release-runbook.md](release-runbook.md).

## Where it runs

`.github/workflows/release-on-green.yml`, one job, on `workflow_run` completion of **Release dry
run** or **Release** on main (plus a hand `workflow_dispatch`). It runs `scripts/release_on_green.py`,
which reads the repository state afresh each time (what triggered it does not matter) and either
prints `skip: <reason>` (a green run) or dispatches `release.yml` on `main` with the repository's
`GITHUB_TOKEN` (`actions: write`; a `workflow_dispatch` made with that token does start the
workflow). The job never tags, signs or publishes; `release.yml` does, as for a manual dispatch.
It has no `pull_request` trigger. GitHub's `schedule` trigger never fires in this repository, so
none is used: a skipped start is picked up by the next completion of either workflow.

## What "green" means

This repository has no per-push test workflow: the suite runs in the pre-push hook before a merge,
and the full build and test pass on main is the nightly **Release dry run** (02:07 UTC, started by
a node's `ragon-release-dry-run.timer`). Green is therefore: no run on main's head commit failed, was cancelled or is still
going (Release and Release on green runs excluded), **and** a Release dry run succeeded on that same
commit. Consequence: a merge reaches a release after the next dry run (nightly), or sooner after a
hand-dispatched dry run on main. `release.yml` still runs the tests itself (`run_tests`).

## The rules, in order

1. `RELEASE_ON_GREEN` (repository variable) must be exactly `true`; unset, `false` or anything else
   is off, and nothing else is read.
2. No Release run queued, waiting or running (serialization). The next completion of the Release or
   the dry run re-evaluates and takes the latest green main.
3. The newest Release run, any outcome and a manual one too, started at least 3 hours ago. A failed
   release therefore retries at most every 3 h, and only on a new evaluation.
4. Green, as above, for main's head. Main is re-read just before the dispatch; if it moved, skip.
5. A path changed between the newest stable tag (`vX.Y.Z`, pre-releases ignored) and the head
   outside `docs/`, `specs/`, `tests/`, `website/`, `images/`, `.github/`, `codex-tests/`,
   `scripts/qa/`, `mkdocs.yml` and root-level `*.md`. Otherwise skip.
6. Version: that tag's patch plus one. Minor and major releases stay manual dispatches. The tag
   must be free.

Notes: if `specs/DREAMFERENCE_RELEASE_<version>.md` is on main the release uses it, else it is
dispatched with `generated_notes=true` (new input of `release.yml`: publish with GitHub's generated
notes instead of failing on the missing spec). Dispatches use the defaults for everything else
(tests on, desktop, ragon, Windows, desk, Mac dmgs on), except `build_clients=true` (the workflow's default is false, and a release without the Intel/AMD Linux and Mac clients fails the asset check against the previous release), `prerelease=false`,
`draft=false`.

The qualification rules are unchanged and live outside this trigger: an engine pin changes on main
only after a qualifying night, so releasing main never ships an unqualified pin; the release
benchmark entry (`docs/releases/<version>.json`) stays optional and, being under `docs/`, never
starts a release by itself.

Residual race: `workflow_dispatch` takes a branch, not a commit, so a merge landing between the last
check and the release's checkout is released although not yet checked; the check-then-dispatch gap
is seconds. The release's own test gate is the second check.

## Switching it on and off

```bash
gh variable set RELEASE_ON_GREEN --body true     # on
gh variable set RELEASE_ON_GREEN --body false    # off (a release already running finishes)
gh workflow run release-on-green.yml --ref main  # evaluate now (prints skip: or starts one)
```

To see what it would do without the switch: run `GITHUB_REPOSITORY=<owner/repo> RELEASE_ON_GREEN=true
python3 scripts/release_on_green.py --dry` in a clone with `gh` signed in.

Tests: `tests/test_release_on_green.py` (every `gh` and `git` call faked).

## What a release waits for, and what it only reports

Owner rulings of 2026-12-01:

- **The own-model share is reported, not a gate.** The weekly share of work done by Ragon's own model
  goes into the weekly report; a release no longer waits for it. The measured gates decide the date.
- **Release candidates run three nights**, counted from the night after the gates are met (it was five
  to seven). A candidate that fails a gate does not count that night.

## Promoting a release candidate

The steps below are written for 0.9.12, the default of both workflows. For another version, give
it in the `version` input of both. The engine pins of the commit must name that version. Its
proven values go into `RELEASE_PROVEN_HEAD` and `RELEASE_PROVEN_SUMS`.

Promotions take turns, whatever their versions. GitHub keeps one waiting run: a third dispatch
cancels the one that waits, so dispatch that one again. Promotion makes a version Latest only when
no newer version holds that place. A candidate is compared with the newest stable release below it.

Dispatch **Build a release candidate** at the commit intended for release. Its applications
show `0.9.12+g<short commit>`. Package names and update channels keep the release number.
The Mac engine, Spark advisor program and Windows engine zip come from their engine lane's
staged files. Put the pinned Windows zip in the draft `engine-stage-windows-0.9.12`.
The engine registry keeps the two manifests under their engine commit's short name.

The candidate run checks the asset inventory, writes SHA256SUMS, creates a draft named
`candidate-0.9.12-<short commit>` and downloads it again. Keep its full commit and SHA256SUMS
digest with the platform proof receipts. Run installation and packaging checks on the files
downloaded from that draft. Check About and CLI version on each platform. Compare the engine
and model digests against the measured trial before carrying its results forward. Run the
short installed-build spot check on each platform and repeat proofs affected by later changes.
A failed platform holds the entire promotion.

If staging fails after creating the draft, first confirm that the candidate is incomplete
and unproven, and that no platform proof or promotion is in progress. Delete only that
draft release, leave its tag in place, and rerun the candidate build at the same commit.
Keep a proven or published candidate intact.

For a rehearsal, use a private rehearsal repository. Set its `RELEASE_0912_PROVEN_HEAD` and
`RELEASE_0912_PROVEN_SUMS` to the independently recorded values, then dispatch **Promote the
0.9.12 candidate** at that commit with the rehearsal input enabled. The hosted verifier reads
the draft back. Keep the run URL, candidate SHA and checksum digest in the release receipt.

Once all final proofs pass, record their head and manifest digest in the production repository's
variables of the same names. The regular Release dispatch for 0.9.12 calls promotion, which
checks both values and the draft on a hosted runner in the protected release environment. The
existing Ed25519 key signs the manifest in a separate file. Attestation covers each file, the
manifest and its signature. Publication changes the draft tag to v0.9.12. The workflow compares
the published downloads and assigns the version tag to the two pinned registry manifests.
If a run stops, rerun it on the approved commit. It verifies an attached signature before
continuing and checks the published downloads again before retrying registry aliases. An
attestation reservation in the draft notes prevents a second public log entry. If a reserved
attestation cannot be verified, inspect the hosted run before recovery. Never clear a
reservation unless the attestation step provably never started.

The 0.9.12 promotion publishes GitHub release assets and the two registry aliases. Homebrew,
Scoop, Open VSX, Visual Studio Marketplace and JetBrains publication are separate channel
operations. WinGet can use the Release workflow's existing refresh input after publication.
Use the approved downloads for channel updates. Marketplace operations that require a
new signed package need a separately approved artifact.

For a newer stable candidate with JetBrains publication configured, approve the final,
already signed ZIP before staging. Record `VERSION FULL_COMMIT RELEASE_ASSET_ID SHA256`
as one space-separated repository variable, `JETBRAINS_SIGNED_APPROVAL`. The ID names
a release asset in this repository and can point to a private draft. This approval
authorizes including those bytes in the public release and submitting them to the
marketplace. The candidate adds the verified ZIP to the sealed inventory. Trials and
0.9.12 skip this collection. Leave the variable empty when omitting the plugin.
A release may omit it even when the release before it carried the plugin.

Keep the approval through promotion. After stable publication, the channel reads back
the release ZIP, checks the approval again, runs the plugin smoke check on Linux, macOS
and Windows, and verifies the signature against the configured certificate before upload.
A configured marketplace with a missing or mismatched approval fails at the channel step.
