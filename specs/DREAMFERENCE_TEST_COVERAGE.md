# Test coverage: what is measured, where it is kept, the ratchet and the gates

**Status:** Coverage is warn-only throughout 0.9.12. Blocking starts in 0.9.13 under §6.6 and §10. Implementation is tracked in [#63](https://github.com/dreamference/ragon-tracker/issues/63), including [#227](https://github.com/dreamference/ragon-tracker/issues/227) for Rust. The owner's rulings of 2026-12-20 and 2026-12-22 are stated below; every other choice is listed in §11 with its default, which stands unless the owner asks.
**Goal:** from 0.9.12, every component of the product has its test coverage measured, stored with its history, held by a ratchet and reported, in a form that cannot call a test that never fails "coverage".
**Scope:** every component in §2: the Python package, the Rust crates, the desktop app, the website builder, the installers, the patches to Codex, and the engine (its own repository, which sends its numbers in the format of §5). The registry excludes the `codex/` and `ragon-engine/` gitlinks and `scratch/` (§2.5). The patches count in this repository (§3.3). The engine reports from its own checkout.

---

## Owner rulings (2026-12-20, updated 2026-12-22)

These answers are the owner's. The rest of the spec follows them.

- **Two numbers per component (Q1 and the main number).** Each component has a line and branch coverage number and a can-it-fail (mutation) score. Floors are set from the measured baseline, per kind of component, and raised each release. 90 % stays the long-term aim for security and product code; it is reached by raising floors, not by a gate in 0.9.12. A component under its floor gets one tracker issue.
- **Where history lives (Q2).** In a new private repository, `dreamference/coverage-history`, written by the quality team's bot. The coordinator creates it when the first measuring job is ready and tells the owner.
- **Cost (Q3).** A pull request gets at most 5 minutes added, and only for the code it changes. The full measurement runs every night on the build hosts.
- **Can-it-fail blocks (Q6).** For security code (class S) it blocks from phase 3 (0.9.13). For product code (class P) it warns until 1.0 and blocks from 1.0. For tooling (class T) it never blocks.
- **When blocking starts (Q7).** Coverage only warns in 0.9.12 and blocks nothing ([2026-12-22 ruling](https://github.com/dreamference/ragon-tracker/issues/227#issuecomment-7958885993)). A pull request that lowers a component's number is blocked from 0.9.13, once phase 3 starts. An exception needs a written reason and a tracker issue.
- **Who approves exceptions (Q9).** The release lead approves an exception for a single drop, with a tracker issue and an expiry. Only the owner lowers a floor.

---

## 1. Why three numbers and not one

The fake-tests audit of 0.9.11 found, in 164 rows, 121 fake or unfailable tests and 43 live faults behind them (its split: 80 unfailable for 0.9.11, 41 for 0.9.12). Every one of those tests executed the code it claimed to test. **Line coverage would have reported all of them as covered.** The shapes the audit found, in words:

- **A stand-in that answers anything.** The proxy's tests used a server that answered every request with success, so the request the page really sent was never judged.
- **A hand-written request.** The test built its own request, carrying the one field the real client left out.
- **A text check in place of a run.** The test read a source file and checked that a path string was in it; the form was never submitted.
- **Halves tested apart.** The page, the proxy and the accounts service each had green tests; no test crossed the seam between them.
- **A suite that is switched off.** Env-gated conformance suites skip unless armed; a skipped suite reports as green. 22 Rust crates (the web server's 1,045 tests among them) ran in no workflow at all.

A small sample makes the same point in numbers. Four config test files (134 tests) under `coverage.py` with branch measurement on 2026-12-20: 11,787 of the package's 55,401 statements ran (21 %), but only 306 of 15,832 branches (2 %). The likely cause, not checked line by line, is that importing a module runs its imports, constants and class bodies whether or not any test checks them. The sample is four files, not the suite; it shows the shape, not a number for the product.

So each component carries **three measures**, and no one of them is a quality claim alone:

| Measure | What it proves | What it does not prove |
|---|---|---|
| **Code coverage** (line and branch, §3.1) | Which lines and branches ran during the tests. A line not run is certainly untested. | That anything was checked. A test without a meaningful assert, or against a stand-in that answers anything, covers code without testing it. |
| **Mutation score** (§3.2) | That the tests notice when the code is changed: a mutant (a flipped comparison, a removed call, a constant changed) that no test fails on marks code no test really checks. | That the tests check the *right* behaviour. A test against the wrong contract kills mutants and still passes on a real fault (the hand-written request above). |
| **Behaviour coverage** (§4) | That a named release-path behaviour is proven by a test that runs the real parts together, on the platforms it ships on, and has been seen to fail when the behaviour is broken. | Anything about code the list does not name. |

Code coverage finds what nobody tests. Mutation finds tests that cannot fail. Behaviour coverage finds seams nobody crosses. The audit's faults were of the last two kinds, so the first measure alone is never a gate on its own (§6).

---

## 2. The components

This reference inventory starts with the 2026-12-20 snapshot of `next/0.9.11` and includes the watchdog and update rollback crates from `next/0.9.12`. Team lists the applicable owners from `.github/apps/CODEOWNERS` (`scripts/as_team.py owners`). File-specific rules apply within a component. C1 verifies the registry against the tree where it ships. Size is lines of source; tests are test functions (`def test_` for Python, `#[test]`/`#[tokio::test]` for Rust, test files for TypeScript). "In a workflow" says whether a GitHub workflow runs the tests today (`release-build.yml` on `next/0.9.11` runs every crate but `ragon-code-rs`, §2.2; before 0.9.11 the release path tested six).

The registry of components is a file in the tree, `tests/coverage/components.toml` (§5.1), written by the first build job from this table; each tracked path must map to a component or to an explicit exclusion with a reason. The registry test fails on an unclassified path.

### 2.1 Python (one suite, `tests/`, 10,583 test functions; a component is a package)

Test command for all: `.venv/bin/python -m pytest tests/ -q -n auto --dist worksteal`; in a workflow: yes (`release-build.yml`, `windows-qa.yml`, `amd-linux-platform.yml` for its files).

| Component | Team | Lines | Test files importing it | Class (§6.2) |
|---|---|---|---|---|
| `dreamference/accounts` | nodes, security | 17,244 | 107 | S |
| `dreamference/admin` | nodes, security, web, desktop | 20,254 | 51 | P |
| `dreamference/advisor` | nodes | 623 | 2 | P |
| `dreamference/audit` (egress audit) | security | 5,385 | 35 | S |
| `dreamference/chat` (sidecars, desktop build) | web | 11,003 | 70 | P |
| `dreamference/cli` | agent | 8,955 | 85 | P |
| `dreamference/config` | agent | 3,175 | 70 | P |
| `dreamference/context_engine` | code-index | 907 | 23 | P |
| `dreamference/forge` | nodes, security | 6,445 | 31 | S |
| `dreamference/hardware` | models | 9,437 | 91 | P |
| `dreamference/mcp_server` | code-index | 1,042 | 16 | P |
| `dreamference/night_shift` | night-shift | 10,411 | 58 | P |
| `dreamference/node` | nodes | 17,562 | 152 | P |
| `dreamference/remote` | nodes, security | 11,807 | 45 | S |
| `dreamference/runner` | agent | 5,571 | 52 | P |
| `dreamference/swe_bench` | benchmarks | 14,496 | 45 | T |
| `dreamference/vllm_server` (host safety inside) | models | 22,993 | 152 | P, host-safety files S |
| `dreamference/*.py` (release signature, web canvas) | release, security; web | 479 | | S (`release_signature.py`), P |
| `website/src` (the website builder) | docs | 1,510 | 18 (`test_site_*`) | T |
| `scripts/` (release, QA and team tooling) | quality | 43,159 | many | T |

AGENTS.md says "fourteen packages"; the tree has seventeen (`accounts`, `admin` and `advisor` came later). The registry, not that sentence, is the list.

### 2.2 Rust

Test commands: the launcher and the crates built into `ragon` run in the export directory (`cargo test --release -p <crate>`, never in `codex/`); the crates with their own lockfile in their own directory (`cargo test --locked`); the seven standalone leaf crates with `--manifest-path` as `release-build.yml` does. In a workflow on `next/0.9.11`: every `ragon-rs` crate, `ragon-web-rs` and `ragon-docs-rs` in `release-build.yml` (the launcher also in `launcher-macos.yml`, `windows.yml`, `windows-qa.yml`; `ragon-desk` and `ragon-safegit` in `desk-macos.yml`). **`ragon-code-rs`'s tests run only in `windows.yml`**, which runs on pushes to `windows/**` branches; on the release path it is linted (`rust-lint.yml`) and built, not tested.

| Component | Team | Lines | Tests | Class |
|---|---|---|---|---|
| `ragon-rs` (`ragon-launcher`, incl. update and auth) | agent | 72,966 | 1,433 | P, update and auth modules S |
| `ragon-rs/web` (`ragon-web-server`) | web | 89,323 | 1,086 | S (accounts, admin, policy) |
| `ragon-rs/chat` | messengers | 30,286 | 471 | P |
| `ragon-rs/browser` | agent | 26,038 | 149 | P |
| `ragon-rs/supervisor` | nodes | 20,495 | 291 | P |
| `ragon-rs/signal` | messengers | 16,358 | 245 | P |
| `ragon-rs/node-monitor` | nodes | 13,980 | 212 | P |
| `ragon-rs/search-service` | web | 13,466 | 235 | P |
| `ragon-rs/desk` | agent | 12,146 | 174 | P |
| `ragon-rs/remote-node` | nodes, security | 9,317 | 165 | S |
| `ragon-rs/delegate` | agent | 8,148 | 109 | P |
| `ragon-rs/skills` | agent | 5,444 | 96 | P |
| `ragon-rs/automations`, `-cli`, `-runner`, `-sched` | agent | 4,462 / 4,181 / 2,327 / 3,546 | 7 / 18 / 41 / 52 | P |
| `ragon-rs/sync` | agent | 4,229 | 78 | P |
| `ragon-rs/monitor` | agent | 4,145 | 75 | P |
| `ragon-rs/bridge-wait` | messengers | 445 | 16 | P |
| `ragon-rs/profile` | agent | 4,025 | 25 | P |
| `ragon-rs/image-search` | web | 3,373 | 64 | P |
| `ragon-rs/airgapped` | security | 3,155 | 61 | S |
| `ragon-rs/digest` | agent | 3,088 | 46 | P |
| `ragon-rs/advise` | agent | 2,528 | 55 | P |
| `ragon-rs/node-locator` (byte-identical copy in `ragon-web-rs`) | nodes | 2,377 | 48 | S |
| `ragon-rs/primary-store` | security | 1,082 | 14 | S |
| `ragon-rs/names` | web | 2,294 | 40 | P |
| `ragon-rs/log` | agent | 2,106 | 20 | P |
| `ragon-rs/node-package` | release | 2,059 | 50 | P |
| `ragon-rs/model-transfer` | nodes | 1,874 | 32 | P |
| `ragon-rs/masking` | agent | 1,811 | 35 | S |
| `ragon-rs/watchdog` (`ragon-primary-watchdog`) | nodes | 5,802 | 78 | P |
| `ragon-rs/update-rollback` (`ragon-update-rollback`) | release | 2,420 | 52 | S |
| `ragon-rs/apps` | agent | 1,682 | 36 | P |
| `ragon-rs/tools` | agent | 896 | 21 | P |
| `ragon-rs/loop-guard` | agent | 791 | 21 | P |
| `ragon-rs/safegit` | agent | 575 | 11 | S |
| `ragon-rs/test-home-macros` | agent | 35 | 0 | T (a test helper; excluded from measurement) |
| `ragon-web-rs` (`ragon-search`, `ragon-fetch`) | web | 8,864 | 230 | P |
| `ragon-code-rs` (`ragon-code`) | code-index | 19,550 | 273 | P (tests not on the release path, above) |
| `ragon-docs-rs/eval/rustpdf` | local-index | | | T (an evaluation tool; excluded) |
| `ragon-docs-rs` (`ragon-docs`) | local-index | 20,729 | 188 | P |

For example, the admin package's entry point is owned by security and web, its job units by nodes, and its action manifest by security, web and desktop. Apply the per-file rules when routing a gap. `ragon-rs/prompts`, `vectors`, `desk-env` and `tests` are data and fixtures, measured through the crates that use them.

### 2.3 TypeScript

| Component | Team | Source | Unit tests | Browser and app tests | In a workflow |
|---|---|---|---|---|---|
| `desktop/electron` | desktop | 12,403 lines | 75 vitest files (`npm test`) | 72 Playwright specs (`npm run e2e`, needs a display and `npm run package`) | unit: yes; e2e: yes on `next/0.9.11` (`release-build.yml` under xvfb, the Admin entry suite in `release-check-suites.yml`); the audit, on an older commit, found most specs drive a stand-in `ragon` |
| `desktop/ui` | desktop | 49,818 lines, plus 873 generated protocol files (excluded) | 234 vitest files (`npm test`) | through `desktop/electron`'s e2e | unit: yes |
| `ragon-rs/web/static` (the pages `ragon web` serves) | web | | none of its own | `ragon-web-server --test browser_e2e -- --ignored` | yes, since 0.9.11 |

### 2.4 Scripts, patches, engine

| Component | Team | What tests it today | In a workflow |
|---|---|---|---|
| `install.sh` (1,659 lines) | release | `tests/test_release_install.py` runs a copy for real against a stand-in release API on loopback; the Linux and Mac QA install real releases | the Python suite: yes |
| `install.ps1` (1,498 lines) | release | on Linux, **text checks only** (`tests/test_install_ps1.py`, `test_install_node_ps1.py` read the file; nothing runs PowerShell); a real install only in `windows-qa.yml` | text checks: yes; a run: daily QA only |
| Shell scripts under `scripts/` (49) | quality | some through Python tests | partly |
| `codex-patches/` (44 patches) | agent | the launcher's tests in the export; Codex's own tests on the patched tree (`ragon-admin codex test`) | the launcher: yes; `codex test`: no |
| The engine (`dreamference/ragon-engine`, C++ and CUDA, CMake) | engine | CTest targets (`kernels`, `paged`, `kvq8`, `prefill`, `spec`, ...) and host-only tests such as `floor_tests.cpp` | **no**: the engine repository's only workflow is the CLA check; its tests run on GPU machines by hand or in lane windows |

**Components with no tests today:** none of the product components above has zero tests. Two have tests that cannot fail as a run would: `install.ps1` on Linux (text checks only) and the Codex patches as a set (no per-patch test, and `codex test` runs in no workflow). `ragon-rs/test-home-macros` has none and needs none. `dreamference/advisor` has two test files for 623 lines. The engine's tests exist but nothing runs them on a schedule.

### 2.5 The other directories

| Path | What | In this spec |
|---|---|---|
| `contracts/` | the automations contract crate (`ragon-rs-automations/v1`, with its own test) and the admin API's call maps | a Rust component, class P |
| `forge/` | the native forge builds (Rust, shell, PowerShell, patches) | a component, class P; Rust measured like the crates, scripts as §3.1's shell row |
| `sidecars/` | native sidecar code (C++ and Rust) | a component, class P; C++ host code as the engine's |
| `matrix/windows/` | the Windows homeserver build and its descriptor test | a component, class T |
| `ide/` | the JetBrains plugin (Kotlin) and the editor extension (TypeScript) | the TypeScript as §3.1; Kotlin not measured in 0.9.12 (Q19) |
| `conformance/`, `codex-tests/` | test suites and Codex test overlays | test code, excluded |
| `.github/`, `.claude-plugin/`, `docker/`, `claude-plugin/`, `release/`, `backlog/`, `site-quality/`, `docs/`, `images/`, `specs/` | workflows, manifests, data and documents | excluded from measured source |
| `tests/`, `scratch/` | test code and working notes | excluded |
| `codex/` gitlink | upstream source | excluded; track patch additions in `codex-patches/` |
| `ragon-engine/` gitlink | pointer to the engine checkout | excluded in this tree; import the engine's measurements under its own repository |
| Root project metadata | configuration, manifests and documents outside component paths | explicit exclusions by path; root executable sources such as the installers retain their own component entries |

### 2.6 Platforms

| Platform | Measured there | Measured once (on the reference run) |
|---|---|---|
| **Spark** (arm64 Linux, the reference) | everything: the Python suite, every crate, the TypeScript units, the shell scripts | |
| **AMD Linux** (x86-64) | the files and `cfg` blocks that only build or run on x86-64 Linux; the Python files `amd-linux-platform.yml` selects | the rest: Python is the same code on both Linux architectures |
| **Mac** | the launcher and the crates under `#[cfg(target_os = "macos")]`; the Mac scripts; `desk` and `safegit` (`desk-macos.yml`); the desktop units | the shared Rust and Python code |
| **Windows** | `install.ps1` (Pester, §3.1), the launcher under `cfg(windows)`, the Windows-only Python branches, the desktop units | the shared code |

A platform run counts only the code that differs on that platform; its numbers are a separate column, not merged into the reference (§3.4). The reference run of the Rust crates and the TypeScript is on an arm64 build host, because Spark is the product's first platform. The Python reference run may run on the x86 build host, which has the capacity for it: the Python code is the same on both Linux architectures, and the few files that differ are platform files in the registry (Q15).

---

## 3. What is measured, and how

### 3.1 Code coverage, per language

| Language | Tool | Command (from the component's test directory) | Line | Branch | Notes |
|---|---|---|---|---|---|
| Python | `coverage.py` 7.17 with `pytest-cov` 7.1 (both already in the dev venv; pinned in the `dev` extra by job C2) | `.venv/bin/python -m pytest tests/ -q -n auto --dist worksteal --cov --cov-branch --cov-report=json:<out>/py.json --cov-context=test` | yes | yes | `[tool.coverage]` in `pyproject.toml`: `source = ["dreamference", "website/src", "scripts"]`, `patch = ["subprocess"]` so the many tests that run `ragon-admin` or a script as a child process are counted, `relative_files = true`. Python 3.12's `sys.monitoring` core is not expected to measure branches, so the C tracer is used (to be confirmed by job C2). Per-test contexts let §4 and §8 ask "which tests run this line". |
| Rust | `cargo-llvm-cov` (pinned version; source-based coverage of rustc) | `cargo llvm-cov --release -p <crate> --json --output-path <out>/<crate>.json` (export crates: in the export, with `--ignore-filename-regex` excluding everything outside `codex-rs/ragon/`); own-lockfile crates: `cargo llvm-cov --locked --json ...` | yes | **regions** on stable; true branch coverage needs a nightly compiler (`-Z coverage-options=branch`) | Region coverage counts each side of `&&`, `?` and `match` arms as regions, which is the stable analogue of branches. Branch coverage on nightly is open question Q4. |
| TypeScript | vitest's own coverage with `@vitest/coverage-v8` (one dev dependency per package, the version matching vitest 5.0.3) | `npm test -- --coverage --coverage.reporter=json-summary --coverage.reporter=json` | yes | yes (V8) | The generated protocol files under `desktop/ui/src/protocol/` are excluded. Playwright specs are not code coverage: they count in §4. |
| C++ (engine, host code) | clang source-based coverage (`-fprofile-instr-generate -fcoverage-mapping`, `llvm-cov export`) or gcc `--coverage` with `gcovr --json`, whichever the engine's toolchain already builds with | a CMake preset `coverage` and `ctest --preset coverage` | yes | yes (gcov) / regions (clang) | |
| CUDA (engine kernels) | **none that works for device code**: neither gcov nor llvm-cov instruments code running on the GPU | | no | no | Device code is covered by behaviour only: each kernel test compares against a reference implementation, and §3.2's seeded-fault check proves the comparison can fail. Host-side launch code is C++ and measured. |
| Bash (`install.sh`, scripts) | `kcov` (traces bash through `PS4`/`BASH_XTRACEFD`) | `kcov --include-path=<repo>/install.sh <out>/kcov bash install.sh ...` inside the Python test that already runs it (`RAGON_KCOV=1`) | yes, approximately | **no** | Honest limits: kcov's bash support is line-level and sometimes misses lines of multi-line commands and heredocs; it is a guide, not a ratchet input, until Q5 says otherwise. |
| PowerShell (`install.ps1`) | Pester 5 code coverage (`New-PesterConfiguration`, `CodeCoverage.Enabled`) on the Windows runner | `Invoke-Pester -Configuration $c` over a Pester suite that runs the script's functions | commands | no | Needs a Pester suite that runs the script, which does not exist (§2.4). Until then `install.ps1` reports "not measured", not 0 %. |

Every number is recorded per **file**, with the uncovered line ranges and the uncovered branches (or regions), so the ratchet of §6 can compare lines, not percentages.

**Excluded from measurement**, by a list in the registry with a reason per entry: generated code (the protocol bindings), test helpers (`test-home-macros`, `tests/` itself), the `codex/` submodule, fixtures and vendored files. A `# pragma: no cover` (Python), `#[coverage(off)]` (Rust, nightly) or `/* v8 ignore */` (TypeScript) needs a reason on the line, as a `# noqa` does (spec PYTHON_QUALITY §4); their count per file is ratcheted like a finding and may not rise.

### 3.2 Can the tests fail: mutation score

A mutation tool changes one small thing in the code (a comparison, a constant, a removed call, a returned default), runs the tests that cover that line, and records whether any test failed ("killed") or none did ("survived"). **Survivors are the measure the audit needed**: a stand-in that answers anything lets every mutant in the proxy survive.

| Language | Tool | Scope per run | Notes |
|---|---|---|---|
| Python | `mutmut` 3 (pinned) | the functions a change touches; a sample of a component's functions at night | should run only the tests that cover the mutated function, from §3.1's per-test contexts or mutmut's own test selection, which keeps a mutant to seconds (to be confirmed by job C6) |
| Rust | `cargo-mutants` (pinned) | `--in-diff <diff>` for a change (it mutates only the changed lines); `--shard k/n` over a crate at night | `--timeout` per mutant; a timeout counts as killed (the mutant hung the tests) |
| TypeScript | StrykerJS with its vitest runner | `--mutate 'src/file.ts:10-40'` ranges from the diff; `--incremental` keeps results between runs | |
| C++ (engine host code) | Mull (LLVM based), or, if it does not build with the engine's toolchain, the seeded-fault list below | nightly sample | |
| CUDA and shell | no mutation tool | | **Seeded faults** instead: a short list per component of deliberate breaks (a kernel built with one index off by one under a compile-time define; an installer that reports success after a synthetic staging failure), each run in the weekly job; a seeded fault no test catches is a survivor |

**Not tried here:** none of the four mutation tools was run for this spec; their times per mutant on this code base are unknown. The budgets below are limits; job C6 (§10) measures the real times on one component each and the results set the split of the shared five-minute budget before anything blocks.

**Score** = killed / (killed + survived). A mutant marked **equivalent** (it cannot change behaviour, e.g. a changed log message) leaves the count only with a reason in the exceptions file (§6.5). Timeouts count as killed; mutants that do not compile are discarded and not counted.

**Budget per run:** a change: at most 60 mutants within the time remaining in the shared five-minute check (§7), on changed lines; a component at night: at most 300 mutants, rotating so that every component is sampled at least once a week; the weekly run: whatever the rotation has not reached, up to 4 hours.

### 3.3 The Codex patches

The patches change upstream files, and upstream code is not ours to measure. What is counted is **the lines each patch adds**: the weekly run applies the patches in an export, builds the launcher and Codex's patched crates with coverage on, runs the launcher's tests and `ragon-admin codex test`, and maps the coverage of the patched files back to the hunks of each `codex-patches/NNNN-*.patch`. The result is one row per patch: added lines, added lines covered, and survivors when `cargo-mutants --in-diff` is given the patch itself as its diff. A patch whose added lines no test runs is a test gap like any other (§8).

### 3.4 Platform runs

A platform run measures the whole suite on that platform and **keeps only the files and blocks that differ there** (the registry lists them: `cfg`-gated Rust modules, `sys.platform` branches marked `# coverage: windows` or `# coverage: macos`, the platform scripts). Shared code counts once, from the reference run. The platform column of the table is these files only. The ratchet applies to platform runs per platform, at the weekly cadence (§7).

### 3.5 Skipped tests

A skipped test ran nothing and proves nothing. Every run records passed, failed and **skipped** per component (JUnit XML from pytest and vitest, `cargo test`'s summary, CTest's), and §4 counts an env-gated suite only in the runs where it actually ran. A release check that skips a suite it was supposed to arm fails (the audit's last finding).

### 3.6 Flaky lines

Under `pytest-xdist` and with timing-dependent code, a line may run in one run and not the next. The baseline (§10, phase 2) is the **intersection of three runs** on the same commit: a line counts as covered only if all three covered it; lines covered in some runs are recorded as `unstable` and are neither a loss nor a gain for the ratchet. A file with more than 2 % unstable lines is listed in the weekly table so its tests can be made deterministic.

---

## 4. Behaviour coverage

### 4.1 The list

The release-path behaviours are a file in the tree, `tests/coverage/behaviours.toml`, one entry per behaviour. Each entry names the behaviour, the platforms it ships on, and the tests that prove it, each test with its **evidence kind**:

| Kind | Meaning |
|---|---|
| `real-machine` | the shipped binaries and services on a real node or client (the release check, the daily QA, the egress audit) |
| `browser` | a real browser or the packaged Electron app driving the shipped page against real servers |
| `real-seam` | the real parts on both sides of every seam, on loopback in a test process (the real `ragon web` binary and the real accounts service, no stand-in) |
| `mocked` | a stand-in on at least one side, or a text check on a file |

A behaviour counts as **proven** on a platform when a test of kind `real-machine`, `browser` or `real-seam` passed on that platform in the last release check, **and** that test has a recorded **failure proof**: a seeded fault or a mutant of the behaviour's code that made it fail, with the clean commit, test command, platform, fault identifier and failing assertion or observable outcome. Run the same case on the clean commit, introduce the single fault in a disposable fixture or checkout, and restore the clean state. A setup error or a skipped test does not qualify. A test never seen to fail does not prove a behaviour, whatever its kind. `mocked` tests are listed and counted separately; they never make a behaviour proven.

The initial list (the first build job writes it; the test cells are filled by job C7 from the audit's rows and the release check, and stay "to be filled" until a test with a failure proof is named):

| # | Behaviour | Platforms | Known today (from the 0.9.11 audit) |
|---|---|---|---|
| B1 | Sign-in on the web `/signin` page and the `/account` page, against the real accounts service | all | `ragon-web-server --test browser_e2e` (since 0.9.11); the audit found the `/account` form never submitted before it |
| B2 | Sign-in in the desktop app (Admin mode, first account, password that must change, company SSO) | Spark, Mac, Windows | no `browser` test against the real web server and accounts service |
| B3 | Device approval and session attach from a browser; Forgejo sign-in through `ragon web` | all | none end to end |
| B4 | Fresh install, client and node: `install.sh` (Linux, Mac), `install.ps1` client and `-Role node` | each | `install.sh`: `real-seam` (stand-in release API); `install.ps1`: `mocked` (text checks) and the daily Windows QA |
| B5 | Update N-1 to N, signature check, rollback (`ragon update`) | each | Linux node upgrade and rollback, Mac node update: none end to end |
| B6 | Safety floors: the settings no configuration may lower (`/airgapped on` never with Full Access, the strictest of the repository's and the user's config wins, every app message vetted against `policy.json`) | all | to be filled; the term is read here as this list (Q10) |
| B7 | Air gap: at `/airgapped on` a sandboxed command has no network and no plugin loads | Spark, AMD Linux | to be filled |
| B8 | Egress: a real `ragon exec` makes only allowlisted loopback connections and no DNS query (`ragon-admin audit egress`) | Spark | `real-machine` (the audit itself); `tests/test_egress_audit.py` is `mocked` (strace stand-ins) |
| B9 | Host safety: the pre-flight refuses an unsafe host, the PSI watchdog kills a load under pressure | Spark, AMD Linux | to be filled; the suite's tests are `mocked` by rule (tests never touch the machine) |
| B10 | Node pairing: `ragon node pair` from a client, LAN enrolment, the Mac node pairing and its jobs | all | none end to end (audit) |
| B11 | Bridges: Signal, Telegram, Matrix, Discord, WeChat and KakaoTalk, each against the real `ragon-web-server` and accounts (no live vendor) | Spark | Signal and Telegram partly; WeChat and KakaoTalk never (audit) |
| B12 | Remote sessions: `ragon --remote` and remote control against the real app-server and relay | all | none end to end |
| B13 | The model server starts the default model with its registry recipe and answers (`server start` on a node) | Spark, AMD Linux, Mac, Windows | the release check and the QA boxes; to be mapped |

New behaviours enter the list by a change to the file reviewed by the owning team; a behaviour leaves only by the owner's word.

### 4.2 What the table shows

Per behaviour and platform: proven / tested only by `mocked` tests / not tested, the newest failure proof's date, and the last run that executed the proving test. The release gates (§6.6) read this table, not the code coverage.

---

## 5. Where the numbers live

### 5.1 In the main tree (small, changes rarely)

- `tests/coverage/components.toml`: the registry of §2 (id, paths, language, team, class, test command, platform files, exclusions with reasons).
- `tests/coverage/behaviours.toml`: §4's list with tests, kinds and failure proofs.
- `tests/coverage/floors.toml`: the floor per class (§6.2), written once from the baseline.
- `tests/coverage/exceptions.toml`: §6.5.
- `scripts/coverage.py`: runs a measurement, writes the run file, compares with a baseline, prints the table, files the tracker issues (§8).
- The tool settings: `[tool.coverage]` in `pyproject.toml`, the vitest coverage block in each `vitest.config`, the engine's CMake preset.

No numbers, baselines or run files go into the main tree.

### 5.2 One run file per run

Each run writes one JSON file, `coverage-run` schema version 1, gzip-compressed (a full reference run is estimated at 1 to 3 MB before compression; the first runs measure it):

```json
{
  "schema": "coverage-run/1",
  "run_id": "2026-12-28T21:10Z-nightly-3f2a9c1d0",
  "kind": "pr | land | nightly | weekly | release",
  "repository": "dreamference/ragon",
  "commit": "<full sha>", "base": "<full sha or null>",
  "platform": "spark | amd-linux | mac | windows", "arch": "arm64 | x86_64",
  "host_class": "build-arm64 | build-x86 | qa-windows | qa-mac | gpu",
  "started": "<UTC>", "wall_s": 0,
  "tools": {"coverage.py": "7.17.0", "cargo-llvm-cov": "<v>", "vitest": "5.0.3", "mutmut": "<v>"},
  "components": [{
    "id": "py:accounts", "class": "S", "measured": true,
    "tests": {"passed": 0, "failed": 0, "skipped": 0},
    "totals": {"lines": 0, "lines_covered": 0, "branches": 0, "branches_covered": 0},
    "files": [{"path": "dreamference/accounts/accounts_oauth.py",
               "lines": 0, "lines_covered": 0, "branches": 0, "branches_covered": 0,
               "uncovered_lines": "12-14,88", "uncovered_branches": "88>90,101>exit",
               "unstable_lines": "", "pragmas": 0}],
    "mutation": {"tool": "mutmut", "scope": "diff | sample | full", "mutants": 0,
                 "killed": 0, "survived": 0, "timeout": 0, "equivalent": 0, "budget_s": 300,
                 "survivors": [{"path": "...", "line": 0, "operator": "..."}]}
  }],
  "behaviours": [{"id": "B1", "platform": "spark", "test": "<node id>", "kind": "browser",
                  "result": "passed | failed | skipped | not-run"}],
  "patches": [{"patch": "0019-...", "added": 0, "added_covered": 0, "survivors": 0}]
}
```

No host name, user name, path under a home directory or address appears in a run file; `host_class` is the only machine field. The engine writes the same schema with `"repository": "dreamference/ragon-engine"`.

### 5.3 History in its own repository

Run files are kept in a private repository of their own, **`dreamference/coverage-history`** (the owner ruled this name and a private repository; the coordinator creates it when the first measuring job is ready), for the reason the owner gave RBRB's data a repository of its own: the main tree's history stays free of daily data commits.

- `runs/YYYY/MM/<run_id>.json.gz`: every `land`, `nightly`, `weekly` and `release` run, one commit per run, made by the coverage tool as the quality team's bot. A pull request's runs are not kept there; they live as the run's artefact for 14 days.
- `baseline/<repository>/<commit>.json.gz`: the merged three-run baseline (§3.6) of a commit, and `baseline/<repository>/LATEST` naming the newest.
- `table/weekly-YYYY-Www.md`: the weekly table (§8).
- Size: an assumed worst case of 60 landings a day at 2 MB compressed per run is about 44 GB a year; the tool therefore thins `land` runs older than 90 days to one a day. At that rate the retained files for the latest year take about 11.35 GB for land runs alone (90 × 60 × 2 MB plus 275 × 2 MB). Nightly, weekly and release files take additional space. Thinning reduces the retained file set. Git history can still hold old blobs. The first month measures actual file and repository sizes (§10).

### 5.4 The one command

```bash
.venv/bin/python scripts/coverage.py table                    # newest run of main: one row per component
.venv/bin/python scripts/coverage.py table --run <run file>   # a given run
.venv/bin/python scripts/coverage.py table --class S --platform windows
.venv/bin/python scripts/coverage.py table --behaviours       # §4.2's table
```

One row per component: line %, branch (or region) %, uncovered lines and branches, the change since the last weekly run, mutation score and sample size, skipped tests, the floor and whether the component is under it, and the open `test-gap` issue if there is one. It reads the history repository through a local clone (`--history <dir>`, default the clone's path in the coordinator's configuration) and works offline once that clone is fetched.

---

## 6. The rule

### 6.1 The ratchet: lines, not percentages

A percentage falls when covered code is deleted and rises when uncovered code is deleted; neither says anything about the tests. The ratchet compares **lines and branches**, per file, between a change's base and its head, as the ruff ratchet compares findings (spec PYTHON_QUALITY §4):

- **R1, no loss.** A line or branch that was covered at the base, and is unchanged by the change (mapped through the diff), must still be covered at the head. Losing coverage on code you did not touch means a test was removed, weakened, skipped or stopped reaching it. Unstable lines (§3.6) are exempt.
- **R2, new code is tested.** The lines and branches a change adds or modifies must be covered at or above the **new-code floor** of the component's class (§6.2).
- **R3, new code can fail its tests.** On the lines a change adds or modifies, every mutant the run reaches within its budget (§3.2) must be killed, or marked equivalent with a reason.
- **R4, no new silencing.** The count of coverage pragmas per file and of `skip` markers per test file does not rise without an exception (§6.5).
- **A new file starts measured**: it has no base, so R1 does not apply and the whole file is new code under R2 and R3. A new component (a new crate or package) needs its registry entry in the same change, or the registry test fails.

Report component totals alongside the per-file findings. From phase 3, R1 also blocks a drop in comparable component line or branch coverage. Compare the same platform, measurement mode and component scope. For a changed-code run, only carry forward evidence for unchanged inputs verified under §6.4. R3 also checks for a mutation-score drop on comparable samples using the same scope and operator set. Apply the class-specific enforcement in §6.3. Insufficient evidence is inconclusive and cannot pass a blocking check.

### 6.2 Floors per class, from the baseline

| Class | What | Floors apply |
|---|---|---|
| **S** safety | code whose fault exposes a user's data, a machine or the network: accounts and sign-in, the egress audit, the air gap, masking, safegit, remote access, the forge's auth, release signature and update, the node locator, host safety | the highest floors |
| **P** product | everything else that ships | floors |
| **T** tooling | benchmarks, scripts, the website builder, test helpers | measured and ratcheted (R1, R4), no floor, R2 and R3 warn only |

The floors are **not guessed in this spec**. After the baseline (§10, phase 2), job C8 computes, per class and for line coverage, branch coverage and mutation score: the median and the 25th percentile of the class's components. The rule is: **component floor** = the class's 25th percentile rounded down to a multiple of 5; **new-code floor** = the class's median rounded down to a multiple of 5. The owner sets the numbers in `floors.toml` from the measured baseline, and only the owner lowers one (ruling Q1, Q9); 90 % line coverage is the long-term aim for class S and P. Raise floors each release from measured evidence. Each change to `floors.toml` names its source run.

A component already below its floor at the baseline is not blocked for that: R1 still holds it from falling, and it gets one `test-gap` issue (§8).

### 6.3 What blocks and what warns

| Check | Where it runs | Shadow (phase 1) | Warn (phase 2) | Block (phase 3) |
|---|---|---|---|---|
| R1 no loss, Python and Rust | the land queue's test step | recorded | printed on the PR and in the land result | **blocks the landing** |
| R1 TypeScript | the land queue, when `desktop/` changed | recorded | printed | blocks |
| R2 new-code floor, class S and P | the land queue | recorded | printed | **blocks** |
| R2, class T | | recorded | printed | printed |
| R3 surviving mutants on changed lines or a comparable score drop, class S | the land queue, within the shared §7 budget | recorded | printed | **blocks** |
| R3, class P and T | same | recorded | printed | printed until 1.0, then blocks for P (owner ruling) |
| R4 pragmas and skips | inside the Python suite (a plain test like the ruff ratchet; it needs no coverage run) | | | blocks from phase 3 |
| Registry complete (every path in a component) | inside the Python suite | | | blocks from phase 3 |
| A component under its floor | nightly | recorded | `test-gap` issue | `test-gap` issue; at release time §6.6 |
| A platform run's R1 | weekly | recorded | printed | printed until 1.0 |

The land queue is the place, not a GitHub workflow on every push: the land queue already runs the whole suite before each landing, and the integrator's run is the one that decides. A pull request's own CI may run the same checks for an early answer; that is a convenience, the land queue is the gate.

### 6.4 When the base has no run

Resolve a base run separately per component and platform. Prefer the run for the exact base commit. Otherwise use the newest ancestor run that measured that component if its registered source, tests, fixtures, relevant dependencies, build configuration, toolchain and measurement mode are unchanged between that run and the base. Record the comparison run ID and input identity. A changed input, missing component or mismatched platform makes a cached run ineligible.

If no eligible run exists, measure the needed base inputs within the shared §7 budget. If the check cannot finish, record it as inconclusive. Before enforcement this warns. For a blocking check, keep the change pending until a scheduled build-host run supplies the missing evidence, or use a written exception under §6.5. A scheduled run has its own budget and does not extend the synchronous check. A new component has no R1 base and follows the new-code rules.

A `land` run is one run, not three, so R1 reads it against the newest baseline's unstable set (§3.6): a line listed unstable there is never a loss. A loss on any other line is checked once more by re-running only the tests that covered it at the base (from the per-test contexts); a line the re-run covers is added to the unstable set, not reported as a loss. A confirmed loss blocks from phase 3. If the budget expires before confirmation, handle it as inconclusive.

### 6.5 Exceptions

An exception is an entry in `tests/coverage/exceptions.toml`, reviewed like code:

```toml
[[exception]]
component = "rs:ragon-web-server"
file = "ragon-rs/web/src/admin/surfaces.rs"     # optional: a whole component otherwise
rule = "R2"                                     # R1, R2, R3, R4, floor, equivalent-mutant
reason = "the Windows-only branch is covered by the weekly Windows run, not the land queue"
approved = "release-lead"                       # release-lead for R1-R4; owner for floor
issue = 1234                                    # the tracker issue that removes it
expires = "0.9.13"                              # a milestone; an expired entry fails the check
```

The check refuses an exception lacking a written `reason`, tracker `issue`, approval or `expires`, and refuses expired entries. The same mechanism as the quality ratchet's `--allow-raise`, with an end date.

### 6.6 Release gates

**0.9.12 — warn only.** Run the coverage checks and publish their findings. Coverage failures, missing coverage evidence and inconclusive results cannot block a pull request, landing or release in 0.9.12. The separate release requirement for real tests of core user paths still applies.

**0.9.13 — blocking coverage.** Once phase 3 begins (§10):

1. A `release` run of the release commit exists in the history repository, with every component of the registry measured (or marked "not measured" with a reason in the registry: today `install.ps1` and the engine's device code).
2. No unresolved R1 or R2 failure or class S R3 failure on the release branch, except under an unexpired exception.
3. Every behaviour of §4.1 has a row and at least one test named for each platform it ships on. The release check lists behaviours proven only by `mocked` tests or without any proof.
4. Every env-gated suite the release check arms ran and did not skip (§3.5).

**1.0**:

1. All of the 0.9.13 criteria.
2. Every class S and P component at or above its floor, or under an owner-approved exception.
3. Every behaviour of §4.1 **proven** (§4.1) on every platform it ships on.
4. The mutation score of every class S component at or above its mutation floor.
5. Every Codex patch has its added lines covered at the class P new-code floor.

---

## 7. Cost

| Run | When | Where | What | Budget (a limit; the rollout measures actual cost) |
|---|---|---|---|---|
| **land** | every landing | the land queue's test step on its build host | reuse existing tests where possible and instrument changed code in affected components for R1 and R2, including components affected by test or shared-input changes | share **one five-minute wall-clock budget** for all added coverage work on the change, including base measurements, reruns and R3 |
| **mutation on a change** | within the land check | the same build-host budget as the land check | §3.2's changed lines, R3 | at most 60 mutants and only the time left in the shared budget; incomplete blocking results follow §6.4 |
| **nightly** | once a night, on main | the x86 build host for Python and the x86 Rust; an arm64 build host for the reference Rust run, under its build lock, outside GPU windows | the whole reference run, three times on the nights that make a baseline; the night's mutation sample (300 mutants a component, rotating) | 2 hours of build-host wall time, `nice 10`, CPU weight 20 |
| **weekly** | one night a week | the build hosts; the Windows and Mac QA machines in their QA windows; the engine's coverage on a GPU machine in a lane window (08:00 to 20:00 UTC, its GPU lock) | platform runs; the Codex patches; the mutation rotation's rest; seeded faults; the weekly table | 4 hours per build host; the QA machines' runs fit inside their existing daily QA slot plus 30 minutes |
| **release** | the release candidate | the release check | everything, all platforms, behaviour table | part of the release check |

Nothing here runs on the coordinator's machine except `scripts/coverage.py table` and the issue filing, which only read files. The existing four-file sample is too narrow to estimate coverage overhead for the entire Python suite. The baseline work measures overhead before enforcement. Every per-change run stops at five added minutes even when evidence is incomplete.

---

## 8. Reporting

### 8.1 The evening digest

One line, from the newest nightly run against the newest weekly run:

```
coverage (main 3f2a9c1): py 71.2 % lines, 58.0 % branches (+0.3) · rs 64.1 % regions (-0.1) · ts 55.0 % · mutation 62 % of 1,840 · behaviours 6/13 proven, 4 mocked only · under floor: 3 (#1234 #1240 #1251) · R1 blocks today: 1
```

(The figures in the example are made up; the digest prints only measured ones.)

### 8.2 The weekly table

`scripts/coverage.py table --weekly` writes `table/weekly-YYYY-Www.md` in the history repository and the coordinator's weekly report links it: one row per component (line, branch or region, mutation score, skipped tests, change over the week, floor, issue), the platform columns, the Codex patch rows, the behaviour table, the files with the most unstable lines, and the five files that lost the most covered lines over the week with the landing that lost them.

### 8.3 Test-gap issues in the tracker

When a nightly run finds a class S or P component under its floor, or a behaviour not proven on a platform it ships on, the coverage tool files through the coordinator's issue tool (`coord-issue`, tracker spec §10), so search, the cap and the job label are enforced:

- **One issue per component**, not per file: title `coverage: <component> under its floor (branches 48 % < 55 %)`, or `coverage: <behaviour> not proven on <platform>` for a behaviour.
- Labels from the tracker's fixed set only (tracker spec §5): `test-gap`; one of its `area:` labels, which the registry maps to each component (`dreamference/advisor` to `area:advisor`, `ragon-rs/web` to `area:web`, and so on); a `plat:` label when the gap is one platform's. No new label.
- Milestone: the next release.
- Body, in the template's test-gap fields: **test**: the component's suite and test command, plus the three files with the most uncovered branches and the surviving mutants with file and line (the template's "test's name and file", read per component, Q8); **why it is not covered**: the numbers against the floor; **the real behaviour it should prove**: from the registry's description of the component, or the behaviour's row.
- An open issue for the same component gets a comment with the new numbers, never a second issue. When the component reaches its floor, the tool comments with the run and closes it.
- The tracker's cap of five new issues per job run applies: on the first run after the baseline, more than five components under floor become one issue with a checklist, split by the triage job (tracker spec §8).
- `gate` is never set by the tool; the release lead sets it under §6.6.

---

## 9. What this does not do

- **It does not set a target percentage.** Floors come from measurement (§6.2). 90 % is the long-term aim. Enforce the floors the owner approves from measured evidence.
- **It does not count a test as good because it covers code.** §1.
- **It does not measure upstream Codex**, only the patches (§3.3).
- **It does not replace review.** A reviewer still reads whether a test checks the contract or only runs the code; R3 makes the obvious cases visible.
- **It does not put the coverage run inside the Python suite.** The suite stays offline and fast; the ratchets that need no coverage run (R4, the registry) are plain tests in it.

---

## 10. Roll-out

Each implementation job has its own tracker slice and owning team. The phases describe readiness for coverage enforcement.

| Phase | When | What | Jobs |
|---|---|---|---|
| **0, build and qualify** | before warn mode | the registry, the run file, the table command, the history repository, the measurement tooling and the mutation trial | **C1** registry and its test (`tests/coverage/components.toml`, a component's team taken from CODEOWNERS; quality). **C2** Python measurement: `[tool.coverage]`, pins in the `dev` extra, `scripts/coverage.py run --lang py` writing the run file (quality). **C3** Rust measurement with `cargo-llvm-cov` on the build hosts, the export crates and the own-lockfile crates (agent). **C4** TypeScript: `@vitest/coverage-v8` in both packages (desktop). **C5** the history repository, the table command and the digest line (quality). **C6** mutation trial: `mutmut` on `dreamference/config`, `cargo-mutants` on `ragon-airgapped`, StrykerJS on one `desktop/ui` directory; minutes per mutant into §7 (quality). **C7** the behaviour list with tests and kinds from the audit's rows and the release check (release). |
| **1, shadow** | until warn mode is ready | record land, nightly and weekly runs to verify collection | **C9** the land queue's coverage step behind a switch, off (coordinator tooling). |
| **2, warn** | throughout 0.9.12, with at least two weeks to measure the baseline | coverage ratchets warn only; take three runs on the same baseline commit and publish the floors and nightly gaps | **C8** floors proposal from the baseline, for the owner (quality). **C10** issue filing (§8.3) (quality). **C11** platform runs: Windows (Pester suite for `install.ps1` first), Mac, AMD Linux (release). **C12** the Codex patch rows (agent). **C13** the engine's CMake coverage preset and its run file, in the engine repository (engine). |
| **3, block** | from 0.9.13, after warn mode and owner approval of the measured floors | §6.3's block column and §6.6's release criteria | **C14** switch to blocking, after the owner has set the floors (quality) |

Keep the [#231](https://github.com/dreamference/ragon-tracker/issues/231) blocking switch off throughout 0.9.12, even if the baseline is ready before release. Candidates run the applicable checks every 12 hours from day one. Under the 2026-12-22 scope ruling, 0.9.12 ships when its agreed scope is ready, with the fixed two-week schedule set aside for this release. Move to blocking in 0.9.13 after at least two warn-only weeks and owner approval of the measured floors.

---

## 11. Open questions for the owner

The owner has ruled on Q1, Q2, Q3, Q6, Q7 and Q9 (see Owner rulings above). For all the others the default stands unless the owner asks.

4. **Rust branch coverage.** True branch coverage needs a nightly compiler. *Default:* region coverage on the stable compiler the builds use; no nightly toolchain on the build hosts.
5. **Shell and PowerShell.** *Default:* `kcov` numbers for `install.sh` and the scripts are reported but not ratcheted; `install.ps1` is "not measured" until a Pester suite runs it (job C11), then ratcheted on the weekly Windows run only.
8. **One tracker issue per component.** The tracker's test-gap template asks for a test's name and file; one issue per component names the suite and its worst files instead. *Default:* one issue per component as the brief says, with the template's fields read per component (§8.3), and no change to the tracker spec.
10. **"Safety floors" in the behaviour list.** No spec defines the term. *Default:* read as B6, the settings no configuration may lower (`/airgapped on` never with Full Access, strictest config wins, app messages vetted against `policy.json`); host safety's memory floor is B9.
11. **Class S membership.** *Default:* the list in §6.2 and §2 (accounts, audit, forge, remote, `ragon-web-server`, `ragon-airgapped`, `ragon-masking`, `ragon-safegit`, `ragon-node-locator`, `ragon-remote-node`, release signature and update, host safety files).
12. **The engine's numbers.** *Default:* the engine's weekly coverage runs on a GPU machine in a lane window and pushes its run file to the history repository; its device code counts by behaviour and seeded faults only; the engine has no blocking ratchet in 0.9.12, and R1 for its host code from 0.9.13.
13. **What the release gates require.** *Default:* §6.6 as written: publish coverage findings in 0.9.12, apply the blocking coverage criteria from 0.9.13, and require the stronger floors and behaviour proof in 1.0.
14. **Budgets.** *Default:* the limits of §3.2 and §7: up to 60 mutants within the shared five-minute check, 300 mutants per component a night, 2 hours of build-host time a night, 4 hours per build host a week, QA machines' slot plus 30 minutes; tuned after job C6 within the five-minute limit.
15. **The reference platform.** *Default:* Rust and TypeScript reference runs on an arm64 build host (Spark); the Python reference run on the x86 build host; platform runs for AMD Linux, Mac and Windows count only their platform files.
16. **Retention.** *Default:* a pull request's runs 14 days as run artefacts; `land` runs kept whole for 90 days, then one a day; nightly, weekly and release runs kept for good.
17. **Baseline method.** *Default:* the intersection of three runs on one commit; a line covered in only some runs is unstable and never a loss; a file over 2 % unstable lines is listed in the weekly table.
18. **Class T.** *Default:* tooling (benchmarks, scripts, the website builder, test helpers) is measured and held by R1 and R4, has no floor, and R2 and R3 only warn for it.
19. **Directories outside the main components.** *Default:* `contracts/`, `forge/` and `sidecars/` are measured as class P components and `matrix/windows/` as class T (§2.5); the JetBrains plugin's Kotlin is not measured in 0.9.12 (a Kotlin coverage tool would be a new build dependency); test, data and document directories are excluded.

---

## Sources

- The 0.9.11 fake-tests audit (the coordinator's report, 2026-12-20) and its coverage follow-ups; figures in §1 are quoted from it.
- `specs/DREAMFERENCE_PYTHON_QUALITY.md` (§4, the ratchet's form), `tests/test_code_quality.py`, `tests/test_typing.py`.
- The tracker's specification (labels, milestones, the test-gap template, the cap per job).
- [coverage.py](https://coverage.readthedocs.io/) (branch measurement, `patch = subprocess`, contexts); [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov); [cargo-mutants](https://mutants.rs/) (`--in-diff`, `--shard`); [mutmut](https://github.com/boxed/mutmut); [StrykerJS](https://stryker-mutator.io/) (vitest runner, mutate ranges); [vitest coverage](https://vitest.dev/guide/coverage); [kcov](https://github.com/SimonKagstrom/kcov); [Pester code coverage](https://pester.dev/docs/usage/code-coverage); [Mull](https://github.com/mull-project/mull).
