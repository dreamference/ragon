# Dependency audit

**Status:** audit of `main`, fixes merged into `main`.
Every lockfile and dependency declaration in the repository was checked against the public
advisory databases. What could be fixed without a breaking change was fixed here; the rest is
listed with the reason it was left. The `ragon-engine` submodule is out of scope.

## 1. Tools

| Ecosystem | Tool | Version | Database |
| --- | --- | --- | --- |
| Rust | `cargo audit` | 0.22.2 (the upstream aarch64 release binary) | RustSec advisory-db, fetched |
| Python | `pip-audit` | 2.10.1, in a throwaway virtualenv | PyPI / OSV; severities from the GitHub advisory of each alias |
| npm | `npm audit` | npm 11.17.0, Node 24.19.0 | npm registry (GitHub advisories) |
| GitHub Actions | read by hand | | |

For 0.9.13 onward, one-off manual runs are supplemented by the scheduled weekly release-notes and
security-advisory review specified in §9 (`#5563`; open-source round answer 27).

## 2. What was audited

**Rust.**

- Standalone crates with their own lockfile, built `--locked`: `ragon-web-rs/`, `ragon-code-rs/`,
  `ragon-docs-rs/`, and `ragon-docs-rs/eval/rustpdf/` (a measurement harness, not shipped).
- The Codex workspace, two ways, never inside `codex/`: (a) the submodule's `codex-rs/Cargo.lock`
  at the pinned commit `064c6b8`, taken as a file; (b) the lockfile `ragon` is actually built with:
  the pinned `codex-rs` exported to a scratch directory, `ragon-rs/` copied in as `codex-rs/ragon`,
  the 23 patches applied, and the lockfile completed by `cargo metadata` (no `--locked`, as the
  builder does). Beyond the `ragon-*` crates themselves, (b) adds 12 third-party packages to (a)
  (`mdns-sd` and its socket helpers; `ferrisetw`, `junction` and the `windows` 0.57 crates, all
  Windows only; `zerocopy` 0.7) and moves `libc` and `fastrand` up a patch release. Both report
  the same findings.

**Python.**

- `setup.py`'s `install_requires` and `dev` extra, three ways: each declared minimum taken
  literally (`pkg==floor`), a fresh resolution of the declarations (what `install.sh` gets on a new
  machine; 90 packages, resolved with `pip install --dry-run --report`, nothing installed), and the
  development virtualenv `.venv/` as it stands.
- `ragon-docs-rs/eval/requirements.txt` (the Phase 0 measurement environment).

**npm.** `desktop/electron/`, `desktop/ui/` and `ragon-code-rs/indexers/` (
`dreamference/cli/code_index_pins/`), the three folders with a `package-lock.json`.

**GitHub Actions.** Every `uses:` in `.github/workflows/`.

## 3. Summary

| Where | Critical | High | Moderate | Low | Fixed here |
| --- | --- | --- | --- | --- | --- |
| Rust, standalone crates | 0 | 0 | 0 | 0 | nothing to fix |
| Rust, Codex workspace | 0 | 3 | 1 | 0 | no (report only, §4.2) |
| Python, declared minimums | 2 | 14 | 9 | 0 | **all 25**, by raising five floors |
| Python, fresh resolution | 0 | 0 | 0 | 0 | |
| npm, `desktop/electron` | 1 | 12 | 4 | 1 | no (§6) |
| npm, `desktop/ui`, `ragon-code-rs/indexers` | 0 | 0 | 0 | 0 | |
| GitHub Actions on a mutable tag | | | | | none found |

Counts are distinct advisories per package. `npm audit` itself reports `desktop/electron` as
34 vulnerable packages (1 critical, 26 high, 4 moderate, 3 low), because it counts every package on
the path to a vulnerable one; the 18 advisories behind them are in §6.

Critical or high and not fixed: the three high Rust advisories in the Codex workspace (none
reachable as built, §4.2) and the electron build tooling's `tar`, `extract-zip`, `tmp` and `braces`
(development and release machines only, never shipped in the app, §6).

## 4. Rust

### 4.1 Standalone crates

No vulnerabilities in `ragon-web-rs`, `ragon-code-rs`, `ragon-docs-rs` or `rustpdf`. Two warnings, with
no patched release to move to:

| Package | Advisory | Kind | Where | Status |
| --- | --- | --- | --- | --- |
| `paste` 1.0.15 | RUSTSEC-2024-0436 | unmaintained | `ragon-docs-rs`, through `tokenizers` | not fixed: no successor release; a compile-time macro |
| `ttf-parser` 0.25.1 | RUSTSEC-2026-0192 | unmaintained | `ragon-docs-rs/eval/rustpdf` | not fixed: measurement harness only |

No lockfile was changed, so there was nothing to re-test.

### 4.2 Codex workspace (report only)

Changing these needs the submodule's lockfile, which is never modified, and verifying a bump needs
the full Codex build, so each is recorded for the next Codex bump.

| Package | Advisory | Severity | Where | Status |
| --- | --- | --- | --- | --- |
| `hickory-proto` 0.25.2 | RUSTSEC-2026-0118, GHSA-3v94-mw7p-v465: NSEC3 proof validation loops forever | High | the network proxy's DNS resolver (`rama-dns` → `hickory-resolver`) | Not fixed: no patched 0.25.x (unaffected from 0.26.0-beta.1). Not reachable as built: the loop is in DNSSEC validation, and `rama-dns` enables only `tokio` and `system-config`, never a `dnssec-*` feature |
| `hickory-proto` 0.25.2 | RUSTSEC-2026-0119, GHSA-q2qq-hmj6-3wpp: quadratic name compression when encoding | Medium | same | Not fixed: needs 0.26.1, and upstream pins every `rama-*` crate to `=0.3.0-alpha.4`, which requires `hickory-resolver` 0.25. Waits on a Codex bump. The resolver encodes only its own small queries |
| `quick-xml` 0.39.4 | RUSTSEC-2026-0194: quadratic duplicate-attribute check | High (CVSS 7.5) | `plist` 1.9.0 ← `syntect` (the TUI's syntax themes) and `wayland-scanner` 0.31.10 (the TUI's clipboard, a build-time code generator) | Not fixed. Both inputs are files compiled into the binary, not data from outside. The workspace's own `quick-xml` is already 0.41.0. A semver-compatible fix exists for the next bump: `plist` 1.10.1 and `wayland-scanner` 0.31.11 move to `quick-xml` ≥ 0.41 |
| `quick-xml` 0.39.4 | RUSTSEC-2026-0195: unbounded namespace declarations in `NsReader` | High (CVSS 7.5) | same | Same as above |

Warnings (not vulnerabilities), all in the Codex workspace:

| Package | Advisory | Kind | Patched | Note |
| --- | --- | --- | --- | --- |
| `event-listener` 5.4.1 | RUSTSEC-2026-0221 | unsound | 5.4.2 | semver-compatible, next bump |
| `faster-hex` 0.10.0 | RUSTSEC-2026-0306 | unsound | 0.10.1 | through `gix`; semver-compatible, next bump |
| `memmap2` 0.9.10 | RUSTSEC-2026-0186 | unsound | 0.9.11 | through `gix`; semver-compatible, next bump |
| `scc` 2.4.0 | RUSTSEC-2026-0205 | unsound | 3.8.4 | through `serial_test`, tests only |
| `spin` 0.9.8 | | yanked | | through `flume` (required by `mdns-sd`, `rama-net` and `sqlx-sqlite`) and `heapless` 0.7 |
| `atomic-polyfill` 1.0.3 | RUSTSEC-2023-0089 | unmaintained | | through `heapless` 0.7 |
| `bincode` 1.3.3 | RUSTSEC-2025-0141 | unmaintained | | through `syntect` |
| `derivative` 2.2.0 | RUSTSEC-2024-0388 | unmaintained | | through `starlark` (exec policy) |
| `fxhash` 0.2.1 | RUSTSEC-2025-0057 | unmaintained | | through `starlark_map`, `bm25` |
| `paste` 1.0.15 | RUSTSEC-2024-0436 | unmaintained | | through `starlark`, `v8` |
| `proc-macro-error2` 2.0.1 | RUSTSEC-2026-0173 | unmaintained | | through `age` (secrets) |

The launcher's own `mdns-sd` also reaches `spin` through `flume`, but Codex's crates reach it too,
so dropping `mdns-sd` would not clear it; every item in this table waits on the Codex workspace.

## 5. Python

### 5.1 Declared minimums (fixed)

A fresh install was already clean, because `install.sh` resolves to current releases. The floors in
`setup.py` still allowed vulnerable releases, so a machine with older packages, or a resolver
constrained by something else, could keep one. Five floors were raised to the first release
without a published advisory. The development virtualenv already has a newer release of each
(requests 2.34.2, sentence-transformers 5.7.0, sqlite-vec 0.1.9, fonttools 4.63.0, Pillow 12.3.0),
so the change only records what the code already runs on; the test suite
(`pytest tests/ -q -k "not codex_branded_builder"`: 930 passed, 89 skipped) passes against it, and
`pip-audit` finds nothing in the new floors.

| Package | Advisory | Severity | Old floor | Status |
| --- | --- | --- | --- | --- |
| `sentence-transformers` | CVE-2026-68770 (GHSA-jhr6-gm9c-rqjv), security-control bypass to code execution | Critical | 3.0.0 | Fixed: `>=5.6.0` |
| `Pillow` | CVE-2023-50447 (GHSA-3f63-hfp8-52jq), `ImageMath.eval` code execution | Critical | 10.0.0 | Fixed: `>=12.3.0` |
| `Pillow` | CVE-2023-4863 / CVE-2023-5129 (GHSA-j7hp-h8jx-5ppr) and PYSEC-2023-175, the bundled libwebp heap overflow (two entries, counted as two) | High | 10.0.0 | Fixed |
| `Pillow` | CVE-2024-28219 (GHSA-44wm-f244-xhp3), `_imagingcms` buffer overflow | High | 10.0.0 | Fixed |
| `Pillow` | CVE-2026-54058, -54059, -54060, -55379, -55380, -59197, -59199, -59200, -59204, -59205 (ten out-of-bounds reads and writes, decompression bombs and native crashes in font, image and PDF decoders; GHSA-62p4-gmf7-7g93, -8v84-f9pq-wr9x, -5x94-69rx-g8h2, -45hq-cxwh-f6vc, -phj9-mv4w-65pm, -xj96-63gp-2gmr, -6r8x-57c9-28j4, -jjj6-mw9f-p565, -vjc4-5qp5-m44j, -9hw9-ch79-4vh6) | High | 10.0.0 | Fixed |
| `Pillow` | CVE-2026-42308, CVE-2026-42310, CVE-2026-55798, CVE-2026-59198 (font advance overflow, PDF hang, Windows viewer command, TGA encoder over-read) | Moderate | 10.0.0 | Fixed |
| `sqlite-vec` | CVE-2024-46488 (GHSA-vrcx-gx3g-j3h8), heap overflow in `npy_token_next` | High | 0.1.0 | Fixed: `>=0.1.3` |
| `requests` | CVE-2023-32681, CVE-2024-35195, CVE-2024-47081, CVE-2026-25645 (proxy header leak, `verify=False` reuse, `.netrc` leak, predictable temp file) | Moderate | 2.28.0 | Fixed: `>=2.33.0` |
| `fonttools` | CVE-2025-66034 (GHSA-768j-98cg-p3fv), `varLib` arbitrary file write | Moderate | 4.50.0 | Fixed: `fonttools[woff]>=4.60.2` |

`pyyaml`, `toml`, `rich`, `tensorizer`, `einops`, `beautifulsoup4` and the pinned `ruff` and `mypy`
have no advisory at their floors.

For 0.9.13 onward, `ragon-admin`'s Python dependencies move from floor inequalities alone to
per-platform hashed lockfiles with a downward-only package-count ratchet (§10, `#5564`).

### 5.2 Fresh resolution and the measurement environment

No known vulnerabilities in the 90 packages a new install resolves to (including `torch`,
`transformers`, `huggingface_hub`, `urllib3`, `idna` and `soupsieve`), nor in
`ragon-docs-rs/eval/requirements.txt`.

### 5.3 The development virtualenv

`.venv/` holds 17 vulnerable packages (175 advisories), among them `litellm`, `gitpython`,
`aiohttp`, `django`, `starlette` and `pyjwt`. None is declared by `setup.py` and nothing under
`dreamference/` or `tests/` imports any of them: they are leftovers of other tools installed into the
same environment and do not reach a user. Recreating `.venv/` from `pip install -e .[dev]` would drop
them; it was not done here.

## 6. npm

`desktop/ui/` and `ragon-code-rs/indexers/`: no vulnerabilities.

`desktop/electron/`: every finding at the time of this audit was in `devDependencies`, behind `@electron-forge/*` 7.11.2, the
packaging tool (`desktop/electron/package.json` has since moved to `@electron-forge/*` `8.0.1`). Forge runs on a developer machine and in the release workflow; Vite bundles the
app, and none of these packages is in the shipped application. `npm audit fix` without `--force`
changes nothing (checked on a copy of the lockfile): the only fix npm offers is Forge 8.0.1, a
major version, and `braces` has no fixed release at all.

| Package | Advisory | Severity | Path | Status |
| --- | --- | --- | --- | --- |
| `tar` 6.2.1 | GHSA-23hp-3jrh-7fpw, unbounded decompression | Critical | `@electron/rebuild`, `@electron/node-gyp`, `cacache` | Not fixed: needs `tar` 7.5.21+, a major version under Forge 7; Forge 8 is a breaking upgrade |
| `tar` 6.2.1 | GHSA-34x7-hfp2-rc4v, -8qq5-rm4j-mr97, -83g3-92jg-28cx, -qffp-2rhf-9h96, -9ppj-qmqm-q256, -r6q2-hw4h-h46w, -8x88-c5mf-7j5w, -r292-9mhp-454m (path traversal and overwrite through links, a macOS race, loops and recursion) | High | same | Same. It extracts headers and prebuilt binaries from the npm registry and Electron's release host while native modules are rebuilt |
| `tar` 6.2.1 | GHSA-vmf3-w455-68vh, -w8wr-v893-vjvp, -gvwx-54wh-qm9j | Moderate | same | Same |
| `extract-zip` 2.0.1 | GHSA-jmr9-qjv8-65gv, GHSA-7pqw-9j4j-h8q3, symlink traversal and file write | High | `@electron/packager` | Not fixed: no fixed 2.x; Forge 8 |
| `tmp` 0.0.33 | GHSA-ph9p-34f9-6g65, path traversal through prefix | High | `external-editor` ← Forge's prompts | Not fixed: Forge 8 |
| `tmp` 0.0.33 | GHSA-52f5-9888-hmc6, symlinked `dir` | Low | same | Same |
| `braces` 3.0.3 | GHSA-vfj7-8cjw-p6xm, stack exhaustion | High | `micromatch` ← `fast-glob` ← Forge | Not fixed: no fixed release exists |
| `sprintf-js` 1.1.3 | GHSA-hp3w-g68c-fv3c, unbounded precision | Moderate | `roarr` ← `global-agent` ← `@electron/get` 3 | Not fixed: Forge 8 |

The way to clear these is moving `desktop/electron` to Electron Forge 8 as its own change, with the
`.deb` and the Mac preview rebuilt and checked; it is a toolchain upgrade, not a security patch (since done: `desktop/electron/package.json` is now on `@electron-forge/*` `8.0.1`).

For 0.9.13 onward, every JavaScript lockfile enforces `integrity` hashes, runs with lifecycle
install scripts disabled (`--ignore-scripts`), and is held to a downward-only package-count
ratchet (§10, `#5564`).

## 7. GitHub Actions

Every third-party action in `.github/workflows/` is pinned to a full commit SHA with the tag as a
comment, `dtolnay/rust-toolchain` included. The remaining `uses:` are this repository's reusable
workflows and `./codex/.github/actions/setup-msvc-env`, a local composite action fixed by the
submodule commit that runs a script and calls no other action. None found on a mutable tag.

## 8. Re-running

- Rust: `cargo audit -f <Cargo.lock>` on each standalone lockfile; for Codex, audit a copy of the
  pinned `codex-rs/Cargo.lock` and of an export completed as in §2, never inside `codex/`.
- Python: `pip-audit -r <file> --no-deps --disable-pip` on the floors written as `==` pins and on a
  `pip install --dry-run --report` resolution of `setup.py`'s requirements.
- npm: `npm audit` in each folder with a `package-lock.json`; `npm audit fix --package-lock-only` on
  a copy first to see what it would change.

For ongoing 0.9.13 operations, automated daily audit runs are explicitly not used; instead, a
weekly job reads upstream release notes and security advisories across all ecosystems (§9, `#5563`).

---

## 9. Weekly release-notes and security-advisory review (#5563)

**Status:** specification for 0.9.13 (open-source round 2026-12-29, answer 27; [DREAMFERENCE_RAGON_OPEN_SOURCE.md](./DREAMFERENCE_RAGON_OPEN_SOURCE.md) §1.2, §2.2), nothing built yet.

### 9.1 What exists today

- §§1–8 above document a manual, point-in-time run of `cargo audit`, `pip-audit`, and `npm audit` (with `ragon-engine` and native sidecar pins out of scope at the time).
- Among `.github/workflows/*.yml`, only `.github/workflows/docs.yml` (lines 26–27) carries a `schedule:` trigger, and `.github/workflows/release-dry-run.yml` (line 13) is dispatched by a node systemd timer (`ragon-release-dry-run.timer`). Neither a weekly advisory reader nor any daily automated vulnerability check exists in `scripts/` or `.github/workflows/`.

### 9.2 What is built

1. **Weekly schedule — never a daily automated gate (answer 27).**
   - `scripts/weekly_advisory_review.py` runs **once per week** (default: Mondays at `06:15 UTC`, triggered by a scheduled workflow / node timer with manual `workflow_dispatch` and offline `--fixtures-dir` support), replacing any daily automated `cargo audit` / `pip-audit` / `npm audit` check.
2. **Complete dependency inventory covered.**
   - **Rust:** standalone lockfiles (`ragon-web-rs/Cargo.lock`, `ragon-code-rs/Cargo.lock`, `ragon-docs-rs/Cargo.lock`, standalone `ragon-rs/*` lockfiles) and the completed Codex+`ragon-rs` export lockfile generated in a temporary directory outside `codex/` (§2).
   - **Python:** the hashed `ragon-admin` lockfiles (`requirements/ragon-admin-*.txt`, §10) and `.github/ci-requirements/*.txt`.
   - **JavaScript:** all tracked `package-lock.json` files (§10.1 table).
   - **Engine (`ragon-engine`):** the pinned engine commit's C++/CUDA dependency manifest (extracted from the engine repository pin / container label `ai.dreamference.ragon-engine.commit` in `dreamference/hardware/model_matrix_registry.py` lines 496, 612, 618).
   - **Sidecars and bundled programs:** `forge/windows/forgejo/forge.pin` lines 5–25 (Forgejo, Go, Zig, MinGit), `ragon-rs/node-package` sidecar manifest (`ragon-sidecars.json`, `ragon-rs/node-package/src/lib.rs` line 6), `dreamference/runner/docs_index_setup.py` pins (PDFium, ONNX Runtime), NetBird pins (`dreamference/remote/`), and container image digests in `dreamference/chat/*_sidecar.py` and `dreamference/forge/forge_settings.py` (including SearXNG until its 0.9.14 removal under `#5473`).
3. **Reading upstream release notes and security advisories.**
   - Queries RustSec advisory-db, OSV / PyPI advisories, GitHub Security Advisories (for npm, Go, C++, and sidecars), and upstream release notes for newer patch/minor releases of pinned dependencies.
   - Writes `advisory-report-<YYYY-MM-DD>.json` and `advisory-report-<YYYY-MM-DD>.md` containing four sections:
     1. **Actionable security fixes needed:** package, ecosystem, pinned version, fixed version, published timestamp, advisory ID (`CVE-*` / `GHSA-*` / `RUSTSEC-*` / `PYSEC-*`), severity, summary of upstream release notes, and `under_14_days: bool`. Any entry here is eligible for the security-fix exception to the 14-day minimum release-age rule ([DREAMFERENCE_RAGON_OPEN_SOURCE.md](./DREAMFERENCE_RAGON_OPEN_SOURCE.md) §§1.2, 2.2, 7 OQ4; `#5468`, `#5470`) once a lead verifies the diff and records the advisory ID in `release/security-exceptions.json`.
     2. **Known deferred / unreachable advisories:** findings matching documented exclusions (such as `codex/` lockfile items awaiting the next upstream Codex bump, §4.2), confirming whether an upstream fix has since appeared.
     3. **Unmaintained / yanked notices:** packages newly marked `unmaintained` or `yanked`, starting the one-release replacement-plan clock ([DREAMFERENCE_RAGON_OPEN_SOURCE.md](./DREAMFERENCE_RAGON_OPEN_SOURCE.md) §1.2, answer 28).
     4. **Feed health:** status of every queried advisory source and upstream release feed.
   - **Read-only rule:** the weekly job never auto-edits lockfiles and never opens automated bump pull requests ([DREAMFERENCE_RAGON_OPEN_SOURCE.md](./DREAMFERENCE_RAGON_OPEN_SOURCE.md) §1.2, answers 4, 32).

### 9.3 What a user and a maintainer see

- End users see nothing: no dependency scanner ships in Ragon or phones home from user machines.
- Maintainers receive one concise weekly Markdown + JSON digest naming only actionable fixes, newly available upstream fixes for previously deferred items, and unmaintained notices, ready to cite in `release/security-exceptions.json` when landing an urgent `< 14-day` security fix.

### 9.4 Defaults and limits

| Parameter | Default / Limit |
| --- | --- |
| Cadence | Weekly (`0 15 6 * * 1` / Monday `06:15 UTC`); `0` daily runs |
| Ecosystems required in every run | `5` (`rust`, `python`, `javascript`, `engine`, `sidecars`) |
| Execution timeout | `10 minutes` total; `30 seconds` per HTTP request with bounded retry (`2` retries) |
| Repository mutations by the job | `0` (writes report artifacts only; never edits lockfiles or `codex/`) |

### 9.5 What happens when a part fails

- If any advisory database or upstream release-notes query times out, hits an HTTP error, or fails schema parsing, `weekly_advisory_review.py` marks that source `INCOMPLETE` in the report header and exits non-zero (`exit 2`) so a silent feed outage is never mistaken for "zero advisories found".
- Actionable advisories themselves still produce the complete report artifact and exit `0` from the reader (converting findings into reviewed human/lead tasks rather than breaking unrelated PR merges).

### 9.6 Numbered tests to write first

1. **DA9.1 (`tests/test_weekly_advisory_review.py::test_schedule_is_weekly_and_no_daily_advisory_workflow_exists`):** parses the scheduled workflow / timer definition and all `.github/workflows/*.yml` files, asserting a 7-day cadence (single weekly day-of-week cron) and zero daily audit schedules.
2. **DA9.2 (`tests/test_weekly_advisory_review.py::test_inventory_collects_rust_python_js_engine_and_sidecar_pins_without_touching_codex`):** runs the inventory collector on the repository (or fixture tree) and asserts all five ecosystems are populated and `git status --porcelain codex/` stays empty.
3. **DA9.3 (`tests/test_weekly_advisory_review.py::test_report_flags_actionable_fix_and_marks_under_14_day_exception_eligibility`):** runs the reviewer offline against a synthetic package set and fixture advisory/release-notes payloads (one `8`-day-old `GHSA-*` fix, one `30`-day-old `CVE-*` fix, one unaffected version), asserting both vulnerable packages appear under *Actionable security fixes needed* with accurate `under_14_days` flags and advisory IDs while the clean package is omitted.
4. **DA9.4 (`tests/test_weekly_advisory_review.py::test_report_surfaces_newly_unmaintained_package_for_one_release_replacement`):** feeds a fixture `RUSTSEC-*` `unmaintained` entry and asserts it lands in *Unmaintained / yanked notices* rather than being silently dropped.
5. **DA9.5 (`tests/test_weekly_advisory_review.py::test_deferred_advisory_transitions_when_upstream_release_notes_ship_fix`):** asserts a recorded deferred item (§4.2) remains under *Known deferred* while no patched release exists and moves to *Actionable* as soon as the fixture release notes publish a compatible fixed version.
6. **DA9.6 (`tests/test_weekly_advisory_review.py::test_failed_or_truncated_advisory_feed_exits_nonzero_and_marks_incomplete`):** simulates an HTTP `503` / malformed JSON on one ecosystem feed and asserts exit `2` with `INCOMPLETE` in both `.json` and `.md` outputs.

---

## 10. Hashed Python and JavaScript lockfiles, disabled npm scripts and package-count ratchets (#5564)

**Status:** specification for 0.9.13 (open-source round 2026-12-29, answers 50 and 52, private mirror deferred after 1.0 by `P1`; [DREAMFERENCE_RAGON_OPEN_SOURCE.md](./DREAMFERENCE_RAGON_OPEN_SOURCE.md) §§1.2, 2.2, 6.2), nothing of the unified `ragon-admin` lockfile or count ratchet is built yet.

### 10.1 What exists today

- **Python (`setup.py` and `.github/ci-requirements/`):**
  - `setup.py` lines 42–88 declares `14` direct runtime dependencies in `install_requires` (resolving to ~`90` transitive packages on a clean Linux node install, §2) plus `dev` (`11` entries) and `sdk` (`2` entries), using open-ended `>=` floors rather than exact hashes.
  - `.github/ci-requirements/` holds seven small hashed files (`adapter-sign.txt`, `build-clients.txt`, `launcher-tests.txt`, `public-tunnel.txt`, `windows-advisor.txt`, `windows-advisor-builder.txt`, `windows-builder.txt`), while `install.sh` and most CI workflows (`.github/workflows/release-dry-run.yml` lines 140, 172; `release-build.yml` lines 164, 718; `unrun-tests.yml` line 47) run unhashed `pip install -e .`.
- **JavaScript (all 8 tracked `package-lock.json` files outside `codex/`):**

  | Lockfile | Shipped in BOM (`#5470`) | Packages today | Missing `integrity` | `hasInstallScript: true` entries today |
  | --- | --- | --- | --- | --- |
  | `desktop/electron/package-lock.json` | Yes (packaged runtime subset) | `261` | `0` | `1` (`node_modules/fsevents`) |
  | `desktop/ui/package-lock.json` | Yes (bundled into `ragon web` and desktop app) | `222` | `0` | `1` (`node_modules/fsevents`) |
  | `dreamference/cli/code_index_pins/package-lock.json` | Yes (`ragon-admin code setup`) | `65` | `0` | `0` |
  | `ide/vscode/package-lock.json` | Yes (VS Code extension `.vsix`) | `285` | `0` | `3` (`@vscode/vsce-sign`, `esbuild`, `fsevents`) |
  | `ragon-rs/desk-env/pins/package-lock.json` | Yes (desk runtime bundle) | `52` | `0` | `0` |
  | `tests/claude_sessions/package-lock.json` | No (test harness only) | `122` | `0` | `1` (`@anthropic-ai/claude-code`) |
  | `tests/client_smokes/package-lock.json` | No (test harness only) | `354` | `0` | `2` (`cline`, `protobufjs`) |
  | `tests/vendor_sdks/package-lock.json` | No (test harness only) | `9` | `0` | `0` |

- **Install scripts today:** `dreamference/cli/code_index_setup.py` (line 388), `scripts/build_desk_bundle.py` (line 404), and `.github/workflows/ide-extension.yml` (lines 108, 110, 251) pass `npm ci --ignore-scripts`. However, `dreamference/runner/codex_branded_builder.py` (lines 427–455), `dreamference/chat/desktop_runner.py` (line 171), `scripts/admin_style_app_shots.sh` (line 15), and multiple workflow steps (`.github/workflows/release-build.yml` lines 408, 433, 1124; `mac-preview.yml` lines 190, 202; `windows.yml` lines 1318, 1325; `unrun-tests.yml` lines 160, 179, 231; `windows-qa.yml` lines 251, 265; `desktop-real-node.yml` lines 56, 58; `windows-signing.yml` lines 80, 82) invoke bare `npm ci` without `--ignore-scripts`, and no `.npmrc` sets `ignore-scripts=true`.
- **Ratchets today:** `tests/test_code_quality.py` and `tests/test_typing.py` ratchet linter and type-checker counts against `tests/quality_baseline.json` (`--update-baseline` lowers; `--allow-raise` required to raise), with no ratchet on Python or JavaScript package counts.

### 10.2 What is built

1. **Hashed Python lockfiles for `ragon-admin` (answer 50).**
   - Commit per-platform hashed runtime lockfiles `requirements/ragon-admin-<target>.txt` (and `requirements/ragon-admin-dev-<target>.txt` for `[dev]` test runners) covering `linux-aarch64`, `linux-x86_64`, `macos-arm64`, `windows-x86_64`, and `windows-arm64`.
   - Every requirement line pins an exact version (`pkg==X.Y.Z`) and one or more `--hash=sha256:<64-hex>` wheel digests, covering the complete transitive closure so installs run with:
     `pip install --require-hashes --only-binary=:all: --no-deps -r requirements/ragon-admin-<target>.txt`
     followed by `pip install --no-build-isolation --no-deps -e .` (or the release wheel, verified against `SHA256SUMS`).
   - `install.sh` (node Python virtualenv setup) and CI workflows install `ragon-admin` from these hashed lockfiles (`--require-hashes`), keeping `setup.py` `install_requires` synchronized with the direct minimums.
2. **JavaScript lockfile hash verification and `ignore-scripts` everywhere (answer 52).**
   - Every tracked `package-lock.json` in the repository must be `lockfileVersion: 3` and carry a valid `sha512-` (or `sha256-`) `integrity` digest on every resolved package entry (`link: true` local workspace links excluded).
   - Place an `.npmrc` containing `ignore-scripts=true` alongside each `package-lock.json` **and** pass `--ignore-scripts` explicitly on every `npm ci` and `npm install` call in:
     - Python builders and runners (`dreamference/runner/codex_branded_builder.py`, `dreamference/chat/desktop_runner.py`, `dreamference/chat/desktop_installer.py`, `dreamference/cli/code_index_setup.py`).
     - Repository scripts (`scripts/`).
     - All GitHub Actions workflows (`.github/workflows/*.yml`).
   - Note on `desktop/electron`: Vite bundling, `tsc`, `vitest`, `electron-forge package` / `make` (`@electron/packager` fetches Electron directly), and packaged E2E tests already work under `npm ci --ignore-scripts` (`.github/workflows/release-build.yml` lines 1845, 1895). For interactive `ragon-admin desktop start` from a source checkout (`DesktopRunner`), when `node_modules/electron/path.txt` is absent, `DesktopRunner` unpacks/verifies the pinned Electron binary directly by SHA-256 instead of enabling transitive `npm` lifecycle scripts.
3. **Downward-only package-count ratchets (answers 50, 52).**
   - Record exact resolved package counts in `tests/dependency_counts_baseline.json`:
     - `python`: per-target package count in `requirements/ragon-admin-<target>.txt` (expected to fall over time as privileged/admin logic moves into the Rust service under `#5426`, answer 51).
     - `javascript`: package count (`len(packages) - 1`, excluding root `""`) for each of the tracked `package-lock.json` files (initial ceilings matching §10.1: `261`, `222`, `65`, `285`, `52`, `122`, `354`, `9`).
   - `tests/test_dependency_locks.py` enforces the ratchet in `pytest`:
     - A count equal to the baseline passes; a lower count passes and prints the hint `python3 tests/test_dependency_locks.py --update-baseline` to lock in the reduction.
     - Any count above `tests/dependency_counts_baseline.json`, or any new `package-lock.json` / `requirements/*.txt` file not registered in the baseline, fails `pytest`.
     - `tests/test_dependency_locks.py --update-baseline` refuses to raise any ceiling unless invoked with `--allow-raise --approval "<tracker-issue and lead/owner approval>"`, which writes the approval string into `tests/dependency_counts_baseline.json` for reviewer inspection (mirroring `tests/test_code_quality.py` line 18).
4. **Feed into the release bill of materials (`#5470`).**
   - `scripts/generate_bom.py` ([DREAMFERENCE_RAGON_OPEN_SOURCE.md](./DREAMFERENCE_RAGON_OPEN_SOURCE.md) §2.2) reads `requirements/ragon-admin-<target>.txt` and the five shipped `package-lock.json` files of §10.1 directly, taking each package's exact version and cryptographic hash from those lockfiles into `bom-<target>.json` for verification by `scripts/open_source_gate.py`.

### 10.3 What a user and a developer see

- Node installations via `install.sh` verify every downloaded Python wheel against its pinned SHA-256 before executing a line of Python package code, and npm never executes third-party `preinstall` / `install` / `postinstall` scripts on developer workstations, build hosts, or CI runners.
- A developer adding or upgrading a Python or npm dependency that pulls in even one extra transitive package gets an immediate, self-explanatory `pytest tests/test_dependency_locks.py` failure.

### 10.4 Defaults and limits

| Check | Rule |
| --- | --- |
| Python hash mode | `--require-hashes --only-binary=:all: --no-deps` on every `requirements/ragon-admin-*.txt` and `.github/ci-requirements/*.txt` |
| npm `integrity` coverage | `100%` of non-link entries across all tracked `package-lock.json` files (`sha512-` or `sha256-`) |
| npm lifecycle scripts during install | `0` allowed (`--ignore-scripts` on CLI + `ignore-scripts=true` in `.npmrc`) |
| Package-count ratchet direction | Monotonically non-increasing (`current <= baseline`); raising requires reviewed `--allow-raise --approval` |

### 10.5 What happens when a part fails

- **Corrupt or tampered Python wheel / missing hash:** `pip install --require-hashes` aborts before unpacking any wheel into the virtualenv (`exit 1`).
- **Missing npm `integrity` hash or unguarded `npm ci` / `npm install`:** `tests/test_dependency_locks.py` fails (`exit 1`), naming the exact `package-lock.json` package key or `file:line` of the workflow/script missing `--ignore-scripts`.
- **Unapproved package-count increase:** `tests/test_dependency_locks.py` fails (`exit 1`), printing `old_count -> new_count (+delta)` and the added package names.

### 10.6 Numbered tests to write first

1. **DA10.1 (`tests/test_dependency_locks.py::test_python_lockfiles_pin_every_package_with_sha256_and_cover_setup_py`):** parses every `requirements/ragon-admin-*.txt` and `.github/ci-requirements/*.txt`, asserting every package line uses `==` and has at least one `--hash=sha256:<64-hex>`, and that every direct requirement in `setup.py`'s `install_requires` is present at or above its declared floor.
2. **DA10.2 (`tests/test_dependency_locks.py::test_pip_require_hashes_refuses_tampered_wheel`):** creates a local fixture wheelhouse with one wheel's byte altered and runs `pip install --require-hashes --only-binary=:all: --no-index --find-links <dir> -r <fixture-lock>`, asserting non-zero exit and zero installed packages in the target prefix.
3. **DA10.3 (`tests/test_dependency_locks.py::test_every_npm_lockfile_has_integrity_hashes_and_matching_npmrc`):** discovers every `package-lock.json` outside `codex/`, asserts `lockfileVersion == 3`, zero non-link packages without `sha512-`/`sha256-` `integrity`, and `ignore-scripts=true` in the adjacent `.npmrc` (and refuses a synthetic lockfile copy with one `integrity` field blanked).
4. **DA10.4 (`tests/test_dependency_locks.py::test_every_npm_invocation_in_code_scripts_and_workflows_disables_install_scripts`):** scans `dreamference/**/*.py`, `scripts/**/*`, and `.github/workflows/*.yml` for `npm ci` and `npm install` commands, asserting every invocation passes `--ignore-scripts` (and fails on a synthetic bare `npm ci` fixture).
5. **DA10.5 (`tests/test_dependency_locks.py::test_package_count_ratchet_refuses_unapproved_increase_in_python_or_javascript`):** asserts live counts are `<=` `tests/dependency_counts_baseline.json`, verifies a synthetic `-1` count passes while `--update-baseline` lowers the file, and verifies a synthetic `+1` package in either Python or JavaScript fails the test and is refused by `--update-baseline` without `--allow-raise --approval`.
6. **DA10.6 (`tests/test_bom_generator.py::test_python_and_shipped_npm_lockfiles_feed_into_platform_bom`):** runs the BOM generator (`#5470`) and asserts every package from `requirements/ragon-admin-linux-aarch64.txt` and the runtime subset of the five shipped `package-lock.json` files appears in `bom-linux-arm64.json` with matching version and digest, while the three `tests/*/package-lock.json` harnesses are excluded.
7. **DA10.7 (`tests/test_desktop_runner.py::test_desktop_runner_and_codex_builder_pass_ignore_scripts_to_npm_ci`):** mocks subprocess calls in `CodexBrandedBuilder._build_web_ui()` and `DesktopRunner` npm install helpers and asserts `--ignore-scripts` is present in every `npm ci` argv.

