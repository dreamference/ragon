# Release runbook: the full draft comes a day before the tag

Owner's ruling of 2026-12-16, in force from the 0.9.10.1 release on: every planned tag is rehearsed as a
**full draft of the real release workflow at least 24 hours before it**. The tag then only repeats a run that
was already green on the same main. The automatic patch releases of [release-on-green](release-on-green.md)
are not planned tags and keep their own rules. For 0.9.10.1 itself the owner set the full draft for the
same day as the tag, as soon as its last change is on main.

## Why

The 0.9.10 tag came about three hours later than planned because two things were found only by the first
draft run on tag day: the release-note job needs the notes committed in all 20 languages, and the hosted
macOS runner could not build the Mac engine. A draft run a day earlier finds both while there is still time.

## What a full draft is

- `release.yml`, dispatched on main with the exact version and `draft: true`: the same jobs, runners and
  signing as the release, every asset built, nothing made public. It makes no release, not even a draft:
  what it would have published stays with the run, as its artifact `release-candidate`, for 14 days.
- The notes in all 20 languages are committed on main before the dispatch: the English text from
  `specs/DREAMFERENCE_RELEASE_<version>.md` and one `docs/releases/<version>/<lang>.md` per other language
  ([release-notes.md](release-notes.md)). The release-note job fails without them.
- The engine pins (`.github/release-engine-macos.json`, `.github/release-engine-windows.json`) name the
  version being drafted.
- The Windows release runner holds the checkpoint the Windows pin's `check_model_dir` names (the default
  model, readable by the runner's account), with its GPU free: the engine job serves one completion from
  the packed zip (`scripts/ci/windows_engine_zip_check.py`) and fails without it.
- The Windows pin moves at the cut: the release stages the engine built from its frozen engine line and changes
  the pin's version, commit, `input_dir` and hashes together. That engine must contain ragon-engine `b0b78b91`:
  the engine of 0.9.11 (`7014eb5d`) counts host memory instead of the GPU's own under the runner's service
  account and refuses the model, so the completion fails and nothing is uploaded, in a dry run too.
- The commit's `.github/workflows` equals the default branch's: GitHub refuses the run's token a release on
  any other commit (HTTP 403, the last job). The first job compares them
  (`scripts/release_workflow_files.py`); the repository variable `RELEASE_WORKFLOW_CHECK` is `off`,
  `shadow` (a warning; also when unset) or `live` (a difference stops the run).
- The jobs build every file the release must carry. The first job reads the names from the build workflows
  and runs the release job's asset check over them (`scripts/release_asset_plan.py`), before any build; the
  repository variable `RELEASE_ASSET_PLAN` is `off`, `shadow` (a warning; also when unset) or `live`.
- `scripts/release_asset_check.py` passes on the candidate: every asset of the previous release has its
  counterpart, every node engine is there and `SHA256SUMS` covers every file, a program
  through its target's list. `SHA256SUMS` stays at or below 8192 bytes: the Windows installers of 0.9.12 and before hang above it.
- The Windows pin lists `ragon-advisor-packed.exe` and every DLL it loads beside `ragon-serve.exe`, all from
  one build of the pinned engine commit and staged in the pin's `input_dir`. Without that program no Windows
  node can set the Advisor up, so the job `engine` fails. Only a dry run (a `-dev.` version) that still
  packages the engine of a release before 0.9.12 gets a warning instead.
- `.github/release-advisor-spark.json` pins the DGX Spark advisor's program, built from the pinned engine
  commit ([below](#the-dgx-spark-advisors-program)). A full release whose engine commit has no staged
  program stops in the job `advisor-program`, before any build. A pre-release goes out without it, with a
  warning.
- A node setup on a fresh Linux account passes on the draft: a new user on a GB10 node (no `~/.cache`,
  no earlier Ragon), the candidate's own `install.sh` and assets with the node role, no `chown` or any other
  hand fix, and it ends with the node serving (`/v1/models` answers through the model gate). A step done
  by hand is a failure. 0.9.10 shipped without this row and every new node user's first `server start`
  failed: Docker had created `~/.cache/dreamference` as root for a bind mount.

## The DGX Spark advisor's program

`ragon-glm53-pair` needs a CUDA toolkit to build, so it is built on a DGX Spark of ours and staged, like the
Mac engine. It is made again only when the engine commit changes.

1. On a DGX Spark whose GPU nobody needs to give up (the build uses the CPU only), from a checkout of this
   repository: `scripts/build_ragon_serve_image.sh --advisor-program <engine commit>`. The CUDA runtime, ICU
   and PCRE2 are linked into the program; the script fails when it still needs a library that a node may
   lack. It prints both SHA-256 sums.
2. Two builds of one commit are not byte for byte the same (the CUDA compiler names symbols anew), so the
   pin names one file: write the commit, the two sums, the staged release's name
   (`engine-stage-spark-<version>`) and the machine's kind into `.github/release-advisor-spark.json`.
3. `python3 scripts/advisor_spark_stage.py check <file>` must pass. Then the file goes into a **draft** release
   with that name, together with the other staged files of the release.

The job `advisor-program` fetches the file from the draft and checks both sums. The release job checks the
merged file against the pin again, stops a full release that lacks it, and adds it to
`ragon-aarch64-unknown-linux-gnu.sha256sums`, which the installer and `ragon update` read. A draft, a file or a
sum that is not as pinned stops the release with one line.

## The order, counted back from the planned tag

1. **Every change that goes into the release is on main** before the steps below start. A change that lands
   later either waits for the next release or starts the rehearsal again.
   The engine pins land in this step. For 0.9.12, PR 2004 (the Windows engine job's check that the packed
   engine answers) lands together with the 0.9.12 Windows engine pin or after it, never before: with the
   engine of 0.9.11 still pinned, every release dry run fails at that check.
2. **The English notes are final**, then the 19 translations: Ragon rows first (one `ragon exec` row per
   language, the same prompt as the release-note job), the small model only for a row that Ragon cannot
   do. Each file passes `scripts/release_notes.py --check-row`, the folder passes `--check-bundle`, and a
   script check confirms that each file is in its own language: the row check compares structure only and
   passes a file written in the wrong language. Plan three hours for this step.
3. **T minus 24 h:** the full draft is dispatched on that main. Its asset check and the fresh-account node
   setup are green, or the cause is fixed on main and the draft runs again.
4. **The desktop Ask proof** runs on that draft's package, and its receipt is set
   ([below](#the-desktop-ask-proof)).
5. **The tag** is dispatched on the commit of the green draft. If main moved in between, whatever landed, a new
   draft and a new proof come first: the receipt names one commit and the run refuses any other.

## The desktop Ask proof

The desktop app's Ask, signed in and without accounts, is tested with the real model, which no hosted runner
has. So `release.yml` publishes only with a receipt in the repository variable `DESKTOP_ASK_RELEASE_RECEIPT`
(`scripts/desktop_ask_release_gate.py`). This holds for every version, weekly pre-releases and the automatic
patch releases included; a draft and a dry run need none.

1. Download the draft run's candidate, `gh run download <run> --name release-candidate`, and take the desktop
   package for the box's architecture from it: the file `ragon_<version>_<arch>.deb` below `artifacts`. Only a
   draft run has this artifact, and the release takes its packages from there too.
2. On a box with the resident engine, in a checkout of the draft's commit with its built kit, set the
   variables `runs/6896.sh` names (`RUN_HEAD` is the full commit) and run `python3
   scripts/desktop_ask_release_gate.py record --version <version> --run <run> --deb <file> --out <receipt> --
   bash runs/6896.sh`. The receipt is written only after the proof has passed, and names the version, the commit,
   the draft's run and the package's SHA-256.
3. A release lead sets the variable to that line.

The release then takes both Linux desktop packages from the draft's `release-candidate` instead of its own build,
because two builds of one commit are not the same file, and compares the proven one with the receipt again right
before it publishes. A run without that artifact is refused, so the release is dispatched before it expires.

## Before the tag: `ragon update` on a spare node with bridges

A release that changes how the accounts service accepts a bridge's binding key is tried on a spare node
before the tag, never on a node anyone uses. The node runs the previous release with a Signal bridge and a
Telegram bridge bound to a TEST account (a throwaway user made for this, never a real person's account, and a
bot and a number made for the test).

1. On the previous release, bind both bridges to the test account and send one message through each; both answer.
2. `ragon update` on the node, from that release to the release candidate. The installer runs
   `ragon-admin node user rekey-bridges`; its output has one `re-issued the key of ...` line per bridge and no
   `❌`.
3. `ragon-admin node user rekey-bridges --dry-run` lists nothing, and a second run says that no binding holds a
   key from 0.9.9.2.
4. `ragon signal status` shows the bridge running and connected; a message through each bridge gets an answer,
   and its thread continues the one from step 1.
5. The old key is refused (a request with it, kept from step 1 by the tester, gets 401 on the accounts
   service); the journal and the installer output show no key.
6. Failure path: stop the Signal unit's sudo access (or point a binding at a number no bridge serves), run
   `ragon update` again; the line starts with `❌`, the old key still works, and the installer says how to retry.

The step is done when all six hold; the report names the node, the two releases and the test account.

## When the rule cannot be met

A planned tag whose full draft is not green 24 hours before it moves by the time that is missing. Only the
owner can ship a tag without the rehearsal.

## PROPOSAL FOR THE OWNER: the Mac clients and Mac dmgs from the project's own Mac

Mac clients and Mac dmgs are staged from the project's own Mac (built, checked: checksums, a start, the client's own
tests; pinned like the Mac engine), and the hosted macOS jobs run only as the cross-check: from 0.9.11 on, a
release does not depend on GitHub's hosted Mac runners. Why: on 12-15 and 12-16 the hosted Apple silicon
runner was not acquired twice and the Intel client took 2-3 hours, so the Mac files decided when the
release could go out. How: on the Mac, build each client with the steps of `build-clients.yml` and
`scripts/package_ragon.sh` and each dmg with those of `mac-preview.yml`, upload the files to a draft
release named `clients-stage-macos-<version>`, then
`scripts/mac_clients_stage.py pin --version <version> --dir <files> --staged-release clients-stage-macos-<version> --minos aarch64-apple-darwin=<minos> --minos x86_64-apple-darwin=<minos>`
writes `.github/release-clients-macos.json` (the SHA-256 of every file) and `fetch` run against the draft
proves it. A release of the pinned version then builds on the hosted runners only what the pin does not
stage (release.yml's `mac-clients` job uploads the staged files as the run's own artifacts, refused on any
mismatch); `mac_clients: build` builds every Mac file on the hosted runners again, the cross-check.
