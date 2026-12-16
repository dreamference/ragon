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
  signing as the release, every asset built, nothing made public.
- The notes in all 20 languages are committed on main before the dispatch: the English text from
  `specs/DREAMFERENCE_RELEASE_<version>.md` and one `docs/releases/<version>/<lang>.md` per other language
  ([release-notes.md](release-notes.md)). The release-note job fails without them.
- The engine pins (`.github/release-engine-macos.json`, `.github/release-engine-windows.json`) name the
  version being drafted.
- `scripts/release_asset_check.py` passes on the draft: every asset of the previous release has its
  counterpart, every node engine is there and `SHA256SUMS` covers every file.
- A node setup on a fresh Linux account passes on the draft: a new user on a GB10 node (no `~/.cache`,
  no earlier Ragon), the draft's own `install.sh` and assets with the node role, no `chown` or any other
  hand fix, and it ends with the node serving (`/v1/models` answers through the model gate). A step done
  by hand is a failure. 0.9.10 shipped without this row and every new node user's first `server start`
  failed: Docker had created `~/.cache/dreamference` as root for a bind mount.

## The order, counted back from the planned tag

1. **Every change that goes into the release is on main** before the steps below start. A change that lands
   later either waits for the next release or starts the rehearsal again.
2. **The English notes are final**, then the 19 translations: Ragon rows first (one `ragon exec` row per
   language, the same prompt as the release-note job), the small model only for a row that Ragon cannot
   do. Each file passes `scripts/release_notes.py --check-row`, the folder passes `--check-bundle`, and a
   script check confirms that each file is in its own language: the row check compares structure only and
   passes a file written in the wrong language. Plan three hours for this step.
3. **T minus 24 h:** the full draft is dispatched on that main. Its asset check and the fresh-account node
   setup are green, or the cause is fixed on main and the draft runs again.
4. **The tag** is dispatched on the same main as the green draft. If main moved in between, only changes
   under `docs/`, `specs/`, `tests/` and `website/` may have landed; anything else means a new draft first.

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
