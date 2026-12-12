# Second benchmarks: Terminal-Bench 2.1 and DeepSWE

Developer notes beside [swe-bench.md](swe-bench.md). Owner decision 2026-12-07: track both in 0.9.11, Terminal-Bench 2.1 first, DeepSWE once its task images exist for arm64. As with SWE-bench, the number compares configurations on this machine; it is not a leaderboard score.

The tool is `scripts/swe_bench_extra_bench.py` (stdlib only, run where Docker is). It builds each task's image for arm64 and runs the validation pair **inside containers only** (third-party task code never runs on the host): the *reference* attempt (the task's own solution) must pass the task's verifier and the *empty* attempt must fail it. Only a task for which both hold is *validated*, the same rule as SWE-bench. Results are one JSON line per task and an interrupted sweep resumes.

```bash
swe_bench_extra_bench.py tb21 validate --tasks-dir <terminal-bench-2-1>/tasks --jobs 3 --prune --results tb21.jsonl
swe_bench_extra_bench.py deepswe base --context <dir with the reconstructed mars-base Dockerfile>
swe_bench_extra_bench.py deepswe validate --tasks-dir <deep-swe>/tasks --jobs 3 --results deepswe.jsonl
swe_bench_extra_bench.py <bench> list --results <file>      # the validated names
```

## The model attempt

`--attempts ragon` swaps the reference's `solve.sh` for `ragon exec`, wired as in [swe-bench.md](swe-bench.md): the patchelf'd runtime (`SweBenchRuntime`) mounted read-only at `/opt/ragon`, `CODEX_HOME` and `HOME` in a per-task scratch directory, the container as the sandbox (`--dangerously-bypass-approvals-and-sandbox`, memories off, the run's compaction limit), the agent as root because the tasks assume it, and the only route out the harness's internal network (`ragon-swe-bench`), which reaches the model server's port through the gateway address. The prompt is the task's `instruction.md` as written (DeepSWE gets one added line: commit the work, since only committed work is graded). It must be run with the node's own Python (`~/.local/share/dreamference/venv/bin/python`), which has `dreamference`; the reference and empty attempts need no package.

```bash
swe_bench_extra_bench.py tb21 validate --tasks-dir <tasks> --attempts ragon --cap 1800 --jobs 3 --scratch <dir> --results night.jsonl --task ... 
swe_bench_extra_bench.py deepswe validate --tasks-dir <tasks> --attempts ragon --cap 1800 --jobs 3 --scratch <dir> --results night.jsonl --task ...
```

The cap is the lesser of `--cap` and the task's own agent timeout. When the agent ends or is cut off, every process in its container but the init is killed, so nothing runs while the task is graded. The result row carries `agent_outcome` (`ok`, `timeout`, `exit N`), `agent_seconds`, the verifier's reward under `rewards.ragon` and, for DeepSWE, the size of the collected patch. The agent's `--json` log is `<scratch>/<task>.log`.

- **Terminal-Bench grading** happens in the agent's own container after the agent is stopped: it is moved from the internal network to the default bridge first, because the verifier downloads uv, apt and PyPI packages. The agent never had that route, so a task that expects to install packages during the attempt (every `task.toml` allows internet) is harder here than on the leaderboard: a policy that is to be kept in mind when comparing, and relaxed by the owner if wanted.
- **DeepSWE grading** is offline throughout: the collected `model.patch` goes into a fresh verifier container with no network.
- **Proof, 2026-12-07** (seventh-puffin, its production model server on the default port, a 600 s cap for Terminal-Bench and 900 s for DeepSWE, no exclusive GPU time taken): two tasks of each benchmark ran end to end through the model attempt, the agent worked the whole cap (about 50 to 170 commands per Terminal-Bench task), the container was cut off, graded and removed, and the verifier wrote a reward every time. All four rewards were 0: the caps are far below a real run's. This proves the wiring, not a score.

## Terminal-Bench 2.1

- **Licence**: Apache-2.0 for the repository (tasks, tests, solutions). Every task carries the benchmark canary string: keep it, and never put the task files in a training corpus.
- **Images**: none are published for arm64 and none are needed: all 89 Dockerfiles start from multi-architecture bases (`ubuntu:24.04`, `python:3.x-slim`, `debian`), so `docker build` on the arm64 host works. The prebuilt `docker_image` in `task.toml` is not used.
- **Offline**: the *agent* phase can be offline, the *verifier* cannot. Every `tests/test.sh` (82 of 89 fetch it) installs `curl` with apt, then `uv 0.9.5` from astral.sh and runs `uvx pytest`; every `task.toml` has `allow_internet = true`. So a nightly needs the verifier container to reach the internet (or a pre-warmed mirror); the agent container goes on the model gate's network as in SWE-bench. Pre-baking the verifier's downloads would change the task files, so it is not done.
- **Validated on arm64**: 77 of 89 (`swe-bench/terminal-bench-21-validated.txt`). Not validated: `build-cython-ext`, `break-filter-js-from-html`, `build-pov-ray`, `make-doom-for-mips`, `make-mips-interpreter`, `protein-assembly`, `portfolio-optimization` and the two tasks on a probabilistic-modelling language (the MCMC sampling one and the R-to-Python port) (the reference fails the task's own tests on arm64, or the verifier's tool download fails there; not investigated further), and `fix-git`, `qemu-alpine-ssh`, `qemu-startup` (the image does not build: `setup.sh` fails, and the Ubuntu arm64 mirror returns 404 for `qemu-system-x86`).
- **Fixed subset for nightly tracking**: `terminal-bench-21-nightly-30.txt`, 30 of the 77 drawn with a fixed seed (20261207). Run cap per task: `--cap 1800` or the task's own `agent.timeout_sec` if shorter (900 s for most, up to 3600 s).
- **Hours per run, one DGX Spark**: unmeasured until the first baseline night. With the per-task cap at 1800 s the 30 tasks' caps add up to 9.8 h one after the other (the proof's agents used their whole cap, so expect the bound, divided by the parallelism that the model server sustains); the verifier adds one to three minutes per task. One night.
- **Regression rule**: a night is compared with the baseline by the paired rule of the SWE-bench verdict (`scripts/swe_bench_verdict.py`, release scope D1): with 30 tasks a drop of 3 or more resolved is the threshold to report to the owner; smaller moves are noise. Never an automatic hold (owner Q126).

## DeepSWE (113 tasks, Apache-2.0 repository, upstream licences permissive)

- **Licence**: Apache-2.0; the upstream projects keep their own permissive licences (PROVENANCE.md in the repository). Do not redistribute the task repositories without their notices.
- **Images**: the prebuilt task images and the shared base `mars-base` are amd64 only. The base is rebuilt from its own image history (`docker history` of the published amd64 image gives every layer): `python:3.12-slim-bookworm`, then the same apt packages, Python 3.11, node 24, Go 1.26.10 (the original Dockerfile already has the arm64 checksum), Rust 1.93.1, uv 0.13.4, bun 1.4.4, pnpm and yarn, poetry and pdm. Each task's `environment/Dockerfile` is built with its `FROM` swapped for `ragon-bench/mars-base:arm64`; the verifier image (`tests/Dockerfile`, the task image plus the hidden tests) is built on top of that task image. Four edits to a Dockerfile copy (never to the task files): the Deno download and the nextest download get their arm64 names, a `pnpm install` task builds on a base with `pnpm@10` (the `pnpm@latest` of today refuses unreviewed build scripts), and `python-dateutil` is pinned to 2.9.0.post0. Images are local Docker images tagged `ragon-bench/deepswe-<task>:arm64` and `…-verifier:arm64`, about 0.5 GB each beyond the 2.5 GB base.
- **Network**: only at build time. Agent and verifier containers run with `--network none`, as the tasks require (`network_mode = "no-network"`).
- **Grading**: the collect command writes `model.patch` from the agent container, the verifier container receives it under `/logs/artifacts` and runs `tests/test.sh`; reward is binary. Strict: any regression test failing is a 0.
- **Validated on arm64**: 99 of 113 (`swe-bench/deepswe-validated.txt`).
  - Do not build (3): `eicrud-keyset-pagination-cursor` (MongoDB 7.0 has no Debian 12 package in its repository), `drizzle-orm-window-function-builders` (a pre-release npm package the lockfile names has been removed from the registry), `pest-character-class-coalescing` (the test targets fail to compile on the pinned Rust with today's resolved dependencies). The last two are drift since the images were built, not arm64.
  - Built, reference does not pass (11): `fastapi-deprecation-response-headers`, `fastapi-implicit-head-options`, `ipython-session-bundle-replay`, `numba-stencil-boundary-modes`, `narwhals-rolling-window-suite`, `psd-tools-blend-range-api`, `scriggo-method-declarations`, `skrub-duration-encoding`, `sqlfmt-create-table-ddl-formatting`, `sqlite-utils-safe-import-checkpoints`, `dateutil-rfc5545-timezone-interop`. Most pass every target test and fail a few existing ones (a regression-test failure scores 0), `numba` fails inside LLVM on arm64, `ipython` and `skrub` fail to import under the base's newer Python tooling, `dateutil` still fails with the pin. Whether any of them also fail on amd64 was not checked; Epoch AI's review lists false negatives in at least 23 tasks, so some of these may be the benchmark's own.
- **Fixed subset for nightly tracking**: `deepswe-nightly-20.txt`: four tasks from each of the five languages (Go, Python, TypeScript, Rust, JavaScript; seed 20261207) from the validated set. Per-task run cap 1800 s (the task file says 10800 s; we cap it so a night fits).
- **Hours per run, one DGX Spark**: unmeasured. Bound: 20 tasks at a 30 minute cap is 10 h, inside the 20:00 to 08:00 night; the full 99 would be up to 50 h, so it is a weekend run, not a nightly.
- **Regression rule**: as for Terminal-Bench, paired against the baseline over the same 20 tasks, a drop of 2 or more resolved is reported to the owner; the first three nights set the baseline and its spread.

## Disk and housekeeping

A full DeepSWE image set is about 60 GB on the build host; `--prune` removes a task's images once its result is written (Terminal-Bench does this, as it rebuilds in minutes). A node that runs the benchmark builds the images once with the commands above (needs network once).
