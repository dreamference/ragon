# Issue run scripts

Name a script `<issue>.sh` or `<issue>.ps1` and check it with `coord-run check`.
Put `est_minutes`, `needs` and `platform` in comments before the first command.
Use `scope=shared` when one named platform proves the fix and `kit=none` for source-only checks.
The runner supplies `RUN_ISSUE`, `RUN_PLATFORM`, `RUN_HEAD`, `RUN_REPO`, `RUN_KIT` and `RUN_EVIDENCE`.
For the Bash scripts that use a kit, stage the installed build and its kit manifest together at
`RUN_KIT`. The manifest must match `RUN_HEAD` and `RUN_PLATFORM`.
Read inputs in place and copy any files that need writing to a private fixture.
Leave logs in `RUN_EVIDENCE`, ask nobody and clean up only resources the script created.
Exit 0 for PASS or 1 for FAIL, matching the last line exactly.
`RUN-RESULT issue=<n> result=PASS|FAIL platform=<p> head=<sha> needs=<needs>`

Bash scripts call `finish_run` after the last check. Run the receipt regression cases with
`/bin/bash runs/test-common.bash`, including on macOS with Bash 3.2.

Hosted CI checks use `ci-result.bash` with public GitHub Actions job and step
outcomes. Git checks the CI commit against the release history. The evidence
directory keeps the API responses and output lists the hosted job links.
A check with incomplete or unavailable evidence exits 75 without a
`RUN-RESULT` receipt; `hosted=true` in its header says that this means
"not there yet", so the placer asks again later. A required step that failed
returns a FAIL receipt. Run its regression cases with
`bash runs/test-ci-result.bash` on Linux (needs git and python3, no network).
