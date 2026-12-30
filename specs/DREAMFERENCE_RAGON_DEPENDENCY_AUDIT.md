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
- Among `.github/workflows/*.yml`, only `.github/workflows/docs.yml` (lines 26–27) carries a `schedule:` trigger, and `.github/workflows/release-dry-run.yml` (lines 13–19) is dispatched by a node systemd timer (`ragon-release-dry-run.timer`). Neither a weekly advisory reader nor any daily automated vulnerability check exists in `scripts/` or `.github/workflows/`.

### 9.2 What is built

1. **Weekly schedule, scheduler and digest delivery — never a daily automated gate (answer 27; [DREAMFERENCE_RAGON_OPEN_SOURCE.md](./DREAMFERENCE_RAGON_OPEN_SOURCE.md) §7 OQ5).**
   - `scripts/weekly_advisory_review.py` runs **once per week on Mondays at `06:15 UTC`**, replacing any daily automated `cargo audit` / `pip-audit` / `npm audit` check.
   - **Private line vs `main` scheduler (OQ5):** while `0.9.13` develops on a private branch, systemd user timer `ragon-weekly-advisory.timer` (`OnCalendar=Mon *-*-* 06:15:00 UTC`) runs `weekly_advisory_review.py` on the maintainers' build host, writing `advisory-report-<YYYY-MM-DD>.{json,md}` into the folder given by `--output-dir` and passing a one-line summary for the evening owner digest to the command given by `--notify` (opening a lead repair task whenever `actionable_count > 0`, `unmaintained_count > 0`, or `status == "INCOMPLETE"`). Once landed on `main`, `.github/workflows/weekly-advisory-review.yml` triggers on standard 5-field GitHub Actions cron `'15 6 * * 1'` (plus manual `workflow_dispatch`) and uploads `weekly-advisory-report-<YYYY-MM-DD>` as a 90-day workflow artifact. Offline testing passes `--fixtures-dir <dir>`.
2. **Complete, schema-pinned dependency inventory.**
   - **Rust:** standalone lockfiles (`ragon-web-rs/Cargo.lock`, `ragon-code-rs/Cargo.lock`, `ragon-docs-rs/Cargo.lock`, standalone `ragon-rs/*` lockfiles) and the completed Codex+`ragon-rs` export lockfile generated in a temporary directory outside `codex/` (§2).
   - **Python:** the hashed `ragon-admin` runtime and dev lockfiles (`requirements/ragon-admin-*.txt`, `requirements/ragon-admin-dev-*.txt`, `requirements/pip-bootstrap.txt`, §10) and `.github/ci-requirements/*.txt`.
   - **JavaScript:** all 8 tracked `package-lock.json` files (§10.1 table).
   - **Engine (`ragon-engine`):** `release/engine-dependencies.json`, a tracked manifest in this repository synchronized with the pinned engine commit and container digests in `dreamference/hardware/model_matrix_registry.py` (lines 496, 612, 618), with schema `{engine_commit: "<40-hex>", image_digests: ["sha256:..."], dependencies: [{name, ecosystem: "cpp" | "cuda" | "cargo" | "system", version, spdx_license, advisory_package, origin_url}]}`.
   - **Sidecars and bundled programs:** `forge/windows/forgejo/forge.pin` lines 5–25 (Forgejo, Go, Zig, MinGit), `ragon-rs/node-package` sidecar manifest (`ragon-sidecars.json`, `ragon-rs/node-package/src/lib.rs` lines 5–9), `dreamference/runner/docs_index_setup.py` pins (PDFium, ONNX Runtime), NetBird pins (`dreamference/remote/`), and container image digests in `dreamference/chat/*_sidecar.py` and `dreamference/forge/forge_settings.py` (including the search transition in [DREAMFERENCE_RAGON_OPEN_SOURCE.md](./DREAMFERENCE_RAGON_OPEN_SOURCE.md) §8.3).
   - **Missing or stale inventory check:** if any required lockfile or pin file is missing/unparseable, if `release/engine-dependencies.json` is absent or either its `engine_commit` or its complete `image_digests` set differs from the engine commit pin or image digest set in `model_matrix_registry.py`, respectively, or if any of the five ecosystem buckets yields zero packages, `weekly_advisory_review.py` marks the report `INCOMPLETE` naming the broken input and exits `2`.
3. **Reading upstream release notes and security advisories.**
   - Queries RustSec advisory-db, OSV / PyPI advisories, GitHub Security Advisories (for npm, Go, C++, and sidecars), and upstream release notes for newer releases of pinned dependencies.
   - Writes `advisory-report-<YYYY-MM-DD>.json` and `advisory-report-<YYYY-MM-DD>.md` containing four sections:
     1. **Actionable security fixes needed:** package, ecosystem, source manifest, pinned version, fixed version, `fix_semver_jump` (`"patch" | "minor" | "major"`), published timestamp, advisory ID (`CVE-*` / `GHSA-*` / `RUSTSEC-*` / `PYSEC-*`), severity, summary of upstream release notes, and `under_14_days: bool`. Every fix (patch, minor, and major) is reported here; for the `< 14-day` release-age exception ([DREAMFERENCE_RAGON_OPEN_SOURCE.md](./DREAMFERENCE_RAGON_OPEN_SOURCE.md) §§1.2, 2.2, 7 OQ4; `#5468`, `#5470`), a **patch or minor** fix qualifies once a lead reviews the upstream release notes/diff and records the advisory ID and review date in `release/security-exceptions.json`, while a `< 14-day` **major-version** upgrade requires explicit owner approval (`owner_approved: true`).
     2. **Known deferred / unreachable advisories:** findings matching documented exclusions (such as `codex/` lockfile items awaiting the next upstream Codex bump, §4.2), confirming whether an upstream fix has since appeared.
     3. **Unmaintained / yanked notices:** packages newly marked `unmaintained` or `yanked`, starting the one-release replacement-plan clock ([DREAMFERENCE_RAGON_OPEN_SOURCE.md](./DREAMFERENCE_RAGON_OPEN_SOURCE.md) §1.2, answer 28; patch releases included).
     4. **Feed and inventory health:** status of every inventory source, advisory database, and upstream release feed.
   - **Read-only rule:** the weekly job never auto-edits lockfiles and never opens automated bump pull requests ([DREAMFERENCE_RAGON_OPEN_SOURCE.md](./DREAMFERENCE_RAGON_OPEN_SOURCE.md) §1.2, answers 4, 32).

### 9.3 What a user and a maintainer see

- End users see nothing: no dependency scanner ships in Ragon or phones home from user machines.
- Maintainers receive the weekly Markdown + JSON digest on Mondays after `06:15 UTC` (in the `--output-dir` folder and the `--notify` summary on the private line, and as the `weekly-advisory-report-<YYYY-MM-DD>` workflow artifact on `main`), naming actionable fixes, newly available fixes for deferred items, and unmaintained notices.

### 9.4 Defaults and limits

| Parameter | Default / Limit |
| --- | --- |
| Cadence & schedule | Weekly on Mondays `06:15 UTC` (`OnCalendar=Mon *-*-* 06:15:00 UTC` private timer; 5-field `'15 6 * * 1'` GitHub Actions cron on `main`); `0` daily runs (OQ5) |
| Ecosystems required in every run | `5` (`rust`, `python`, `javascript`, `engine` via `release/engine-dependencies.json`, `sidecars`) |
| Execution timeout | `10 minutes` total; `30 seconds` per HTTP request with bounded retry (`2` retries) |
| Repository mutations by the job | `0` (writes report artifacts only; never edits lockfiles or `codex/`) |

### 9.5 What happens when a part fails

- If any required inventory file/lockfile is missing, malformed, or out of sync with `model_matrix_registry.py`, or if any advisory database or upstream release-notes query times out, hits an HTTP error, or fails schema parsing, `weekly_advisory_review.py` retains all findings collected from healthy sources, marks the failing source and report header `INCOMPLETE`, and exits non-zero (`exit 2`).
- Complete runs with actionable advisories write the full report artifact and exit `0` from the reader, converting findings into reviewed lead/owner tasks rather than breaking unrelated PR merges.

### 9.6 Numbered tests to write first

1. **DA9.1 (`tests/test_weekly_advisory_review.py::test_weekly_timer_and_five_field_workflow_cron_have_zero_daily_schedules`):** validates `ragon-weekly-advisory.timer` (`OnCalendar=Mon *-*-* 06:15:00 UTC`) and `.github/workflows/weekly-advisory-review.yml` (exact 5-field cron `'15 6 * * 1'` + `workflow_dispatch`), and scans all `.github/workflows/*.yml` and repo timer units asserting zero daily advisory schedules exist.
2. **DA9.2 (`tests/test_weekly_advisory_review.py::test_inventory_matches_exact_packages_across_all_sources_and_fails_on_missing_or_stale_manifest`):** runs the inventory collector on a fixture tree covering standalone + exported Codex+`ragon-rs` `Cargo.lock` files, `requirements/*.txt` + `.github/ci-requirements/*.txt`, all 8 `package-lock.json` files, `release/engine-dependencies.json`, `forge.pin`, `ragon-sidecars.json`, `docs_index_setup.py`, NetBird, and sidecar container digests, asserting the exact `(ecosystem, source_file, name, version)` tuple set matches, `git status --porcelain codex/` stays empty, and removing or desynchronizing any single source (such as `release/engine-dependencies.json` vs `model_matrix_registry.py` or one `package-lock.json`) exits `2` with `INCOMPLETE`. Change only `engine_commit` in one case and only an image digest in another. Each case must fail and name the mismatched field.
3. **DA9.3 (`tests/test_weekly_advisory_review.py::test_report_and_exception_validator_enforce_review_and_major_version_owner_rule`):** runs the reviewer and `security-exceptions.json` validator against synthetic packages: (a) an `8`-day-old patch/minor `GHSA-*` fix is reported with `under_14_days: true, fix_semver_jump: "patch"`, fails the 14-day gate when absent from `release/security-exceptions.json`, and passes once lead review metadata is recorded; (b) an `8`-day-old major-version `CVE-*` fix is reported in *Actionable* with `fix_semver_jump: "major"` and is refused under lead-only review unless `owner_approved: true` is present; and (c) a `30`-day-old fix has `under_14_days: false` and needs no exception.
4. **DA9.4 (`tests/test_weekly_advisory_review.py::test_report_surfaces_newly_unmaintained_package_for_one_release_replacement`):** feeds a fixture `RUSTSEC-*` `unmaintained` entry and asserts it lands in *Unmaintained / yanked notices* with `flagged_in_release` populated rather than being dropped.
5. **DA9.5 (`tests/test_weekly_advisory_review.py::test_deferred_advisory_transitions_when_upstream_release_notes_ship_fix`):** asserts a recorded deferred item (§4.2) remains under *Known deferred* while no patched release exists and moves to *Actionable* as soon as the fixture release notes publish a compatible fixed version.
6. **DA9.6 (`tests/test_weekly_advisory_review.py::test_failed_or_truncated_feed_exits_two_marks_incomplete_and_retains_healthy_findings`):** simulates an HTTP `503` / malformed JSON on one ecosystem feed while another feed returns a valid `CVE-*` finding, asserting exit `2`, `INCOMPLETE` naming the failed feed in both `.json` and `.md` headers, and preservation of the healthy feed's `CVE-*` finding in the partial report.

---

## 10. Hashed Python and JavaScript lockfiles, disabled npm scripts and package-count ratchets (#5564)

**Status:** specification for 0.9.13 (open-source round 2026-12-29, answers 50 and 52, private mirror deferred after 1.0 by `P1`; [DREAMFERENCE_RAGON_OPEN_SOURCE.md](./DREAMFERENCE_RAGON_OPEN_SOURCE.md) §§1.2, 2.2, 6.2), nothing of the unified `ragon-admin` lockfile or count ratchet is built yet.

### 10.1 What exists today

- **Python (`setup.py`, `install.sh`, and `.github/ci-requirements/`):**
  - `setup.py` lines 40–60 declares `14` direct runtime dependencies in `install_requires` (resolving to ~`90` transitive packages on a clean Linux node install, §2), plus `12` `dev` entries and `2` `sdk` entries in `extras_require` (lines 68–86), using open-ended `>=` floors (outside pinned `ruff`, `mypy`, `pytest-xdist`, `pypdfium2`, and `reportlab`) rather than wheel hashes.
  - `.github/ci-requirements/` holds seven small hashed files (`adapter-sign.txt`, `build-clients.txt`, `launcher-tests.txt`, `public-tunnel.txt`, `windows-advisor.txt`, `windows-advisor-builder.txt`, `windows-builder.txt`; used e.g. in `.github/workflows/build-clients.yml` lines 106–107). By contrast, `install.sh` lines 2298–2307 installs the project wheel with normal unhashed dependency resolution first (`pip install --upgrade "$WORK/$wheel"` at line 2304) before `--force-reinstall --no-deps` at line 2307, and most CI workflows (`.github/workflows/release-dry-run.yml` lines 140, 172; `release-build.yml` lines 164, 718; `unrun-tests.yml` line 47) run unhashed `pip install -e .`.
- **JavaScript (all 8 tracked `package-lock.json` files outside `codex/`, `lockfileVersion: 3`):**

  | Lockfile | Shipped in BOM (`#5470`) | Non-root packages today | Missing `integrity` (non-root) | `hasInstallScript: true` entries today |
  | --- | --- | --- | --- | --- |
  | `desktop/electron/package-lock.json` | Yes (packaged runtime subset) | `261` | `0` | `1` (`node_modules/fsevents`) |
  | `desktop/ui/package-lock.json` | Yes (bundled into `ragon web` and desktop app) | `222` | `0` | `1` (`node_modules/fsevents`) |
  | `dreamference/cli/code_index_pins/package-lock.json` | Yes (`ragon-admin code setup`) | `65` | `0` | `0` |
  | `ide/vscode/package-lock.json` | Yes (VS Code extension `.vsix`) | `285` | `0` | `3` (`@vscode/vsce-sign`, `esbuild`, `fsevents`) |
  | `ragon-rs/desk-env/pins/package-lock.json` | Yes (desk runtime bundle) | `52` | `0` | `0` |
  | `tests/claude_sessions/package-lock.json` | No (test harness only) | `122` | `0` | `1` (`@anthropic-ai/claude-code`) |
  | `tests/client_smokes/package-lock.json` | No (test harness only) | `354` | `0` | `2` (`cline`, `protobufjs`) |
  | `tests/vendor_sdks/package-lock.json` | No (test harness only) | `9` | `0` | `0` |

- **Install scripts today:** `dreamference/cli/code_index_setup.py` (lines 388, 408), `scripts/build_desk_bundle.py` (lines 404, 418), `runs/common.bash` (line 127), and `.github/workflows/ide-extension.yml` (lines 108, 110, 251) pass `npm ci --ignore-scripts`. However, `dreamference/runner/codex_branded_builder.py` (`build_web_ui()` lines 424–457, specifically line 451), `dreamference/chat/desktop_runner.py` (`install_packages()` lines 170–186, specifically line 183), `scripts/coverage_full.py` (line 97), `scripts/admin_style_app_shots.sh` (line 15), `scripts/admin_style_shots.sh` (line 17), shipped proof scripts (`runs/4922.sh` line 14, `runs/4951.sh` lines 37–38, `runs/4954.sh` line 15, `runs/4955.sh` line 18), and multiple workflows (`.github/workflows/release-build.yml` lines 408, 433, 1124; `mac-preview.yml` lines 190, 202; `windows.yml` lines 1318, 1325; `unrun-tests.yml` lines 160, 179, 231; `windows-qa.yml` lines 251, 265; `desktop-real-node.yml` lines 56, 58; `windows-signing.yml` lines 80, 82) invoke bare `npm ci` / `npm i` without `--ignore-scripts`, and no `.npmrc` sets `ignore-scripts=true`.
- **Ratchets today:** `tests/test_code_quality.py` (lines 14–18, 375–387) and `tests/test_typing.py` (lines 63–75) ratchet linter and type-checker counts against `tests/quality_baseline.json`, with no ratchet on Python or JavaScript package counts.

### 10.2 What is built

1. **Hashed Python lockfiles using canonical BOM target names and bootstrap pins (answer 50).**
   - Commit per-platform hashed runtime lockfiles `requirements/ragon-admin-<target>.txt`, dev lockfiles `requirements/ragon-admin-dev-<target>.txt`, and build-backend bootstrap lockfile `requirements/pip-bootstrap.txt` (`pip`, `setuptools`, `wheel`), using the exact canonical target names of `#5470`: `linux-arm64`, `linux-x86_64`, `macos-arm64`, `macos-x86_64`, `windows-x86_64`, and `windows-arm64` (mapped from `uname -m` `aarch64`/`arm64` -> `arm64` and `x86_64`/`AMD64` -> `x86_64`, compiled for the CPython minor versions `3.11`, `3.12` and `3.13` declared in `requirements/targets.json`, with markers and the wheel digests of each; an installer on any other version stops naming it ([DREAMFERENCE_RAGON_OPEN_SOURCE.md](./DREAMFERENCE_RAGON_OPEN_SOURCE.md) §7 OQ8)).
   - Every requirement line pins an exact version (`pkg==X.Y.Z`) and `--hash=sha256:<64-hex>` wheel digests for that target/CPython ABI, covering the full transitive closure separately for every platform and CPython minor pair in `requirements/targets.json`. Evaluate dependency metadata and wheel tags with that pair's Python and platform markers, including active extras.
   - **Production and CI enforcement:** the real release paths in `install.sh` (including the first-pass install at lines 2298–2307) and `install.ps1` must invoke their locked-install functions for every third-party pip install. CI and test-host scripts share those functions. The Bash entry point is `ragon_pip_install_locked <python> <lockfile>`; PowerShell applies the same sequence:
     1. Bootstrap (where building/editable install or `pip` upgrade is needed): `python -m pip install --require-hashes --only-binary=:all: --no-deps -r requirements/pip-bootstrap.txt`.
     2. Runtime (and `-r requirements/ragon-admin-dev-<target>.txt` on dev/test runners): `python -m pip install --require-hashes --only-binary=:all: --no-deps -r requirements/ragon-admin-<target>.txt` (using `--no-index --find-links "$FROM/wheelhouse"` for offline bundles).
     3. First-party package: `python -m pip install --force-reinstall --no-deps --only-binary=:all: "$WORK/$wheel"` in `install.sh` (wheel already verified against signed `SHA256SUMS`), or `python -m pip install --no-build-isolation --no-deps -e .` in source checkouts.
2. **JavaScript lockfile hash verification and `ignore-scripts` across every first-party entry point (answer 52).**
   - Every tracked `package-lock.json` outside `codex/` must be `lockfileVersion: 3`. In `packages`, the root project entry `""` and local in-repo workspace symlink entries (`"link": true`, whose `resolved` path stays inside the repository) carry no registry digest and are explicitly exempt; **every** other entry (`key != ""` and `link != true`) must carry a well-formed `sha512-<base64>` or `sha256-<base64>` `integrity` digest.
   - Commit `.npmrc` with `ignore-scripts=true` beside each of the 8 `package-lock.json` files **and** pass `--ignore-scripts` explicitly on every `npm ci`, `npm install`, `npm i`, and `npm add` invocation (both shell/PowerShell/YAML command strings and Python `subprocess` / helper `list`/`tuple` argvs) across the complete first-party entry-point set:
     - `dreamference/**/*.py`, the root `install.sh` and `install.ps1`, `.github/scripts/**/*` (including `CodexBrandedBuilder.build_web_ui()` at line 451 and `DesktopRunner.install_packages()` at line 183).
     - `scripts/**/*`, `runs/**/*` (including `runs/4922.sh`, `runs/4951.sh`, `runs/4954.sh`, `runs/4955.sh`), `desktop/**/*`, `ide/**/*`, and `forge/**/*` (command invocations only, not prose or UI text: in `*.ts`/`*.js` the argument arrays of spawn and exec calls, and `package.json` `scripts`; `*.test.*` files are left out; also excluding third-party benchmark task container image recipes `scripts/industry_evals/**/Dockerfile` and `scripts/swe_bench_extra_bench.py`).
     - `.github/workflows/*.yml`.
   - For interactive `ragon-admin desktop start` from a source checkout (`DesktopRunner`), when `node_modules/electron/path.txt` is absent, `DesktopRunner` unpacks/verifies the pinned Electron archive directly by SHA-256 rather than running npm lifecycle scripts.
3. **Downward-only package-count ratchets covering runtime, dev, CI, and JS lockfiles (answers 50, 52).**
   - `tests/dependency_counts_baseline.json` registers and ratchets **every** tracked requirement and lockfile across three maps so no mandated file is treated as unregistered:
     - `python_runtime`: package count per `requirements/ragon-admin-<target>.txt` (expected to fall as privileged logic moves into the Rust service under `#5426`, answer 51).
     - `python_dev_and_ci`: package count per `requirements/ragon-admin-dev-<target>.txt`, `requirements/pip-bootstrap.txt`, and `.github/ci-requirements/*.txt`.
     - `javascript`: non-root package count (`len(packages) - 1`, excluding root `""`) for all 8 tracked `package-lock.json` files (`261`, `222`, `65`, `285`, `52`, `122`, `354`, `9`).
   - `tests/test_dependency_locks.py` fails `pytest` if any file's count exceeds its baseline ceiling or if any `requirements/*.txt`, `.github/ci-requirements/*.txt`, or `package-lock.json` file exists outside `tests/dependency_counts_baseline.json`.
   - `--update-baseline` lowers ceilings freely. As with the [Codex patch cap](../docs/dev/codex-build.md#raising-the-patch-size-cap), a raise requires an explicit recorded owner decision naming the affected lockfile and the old and approved ceilings. `--update-baseline --allow-raise --approval <decision-ref>` resolves that reference against the recorded owner decision, verifies the authorized values, and stores the reference, affected file, counts, date and reason in `approvals[]`. The reviewer verifies the decision at its source before accepting a raised ceiling.
4. **Exact matched-artifact feed into the release bill of materials (`#5470`).**
   - `scripts/generate_bom.py` ([DREAMFERENCE_RAGON_OPEN_SOURCE.md](./DREAMFERENCE_RAGON_OPEN_SOURCE.md) §2.2) reads `requirements/ragon-admin-<target>.txt` (same `<target>` identifier) and the five shipped `package-lock.json` files of §10.1: for npm, each bundled runtime package emits a row with its lockfile `integrity` in `package_hash` and the staged bundle/file's `staged_path` and `staged_sha256`; Python wheels and other packages the release does not stage follow the `fetched-at-install` rule there (one row per authorized wheel digest). The pre-pack release gate independently reconciles those exact component and artifact identities against the locks and staged-file map (Open Source §2.2 item 3). Dev/CI Python lockfiles and `tests/*/package-lock.json` harnesses are excluded from `bom-<target>.json`.

### 10.3 What a user and a developer see

- Node installations via `install.sh` and `install.ps1` verify every third-party wheel against `requirements/ragon-admin-<target>.txt` (`--require-hashes --only-binary=:all:`) before unpacking any code, and npm never runs third-party `preinstall`/`install`/`postinstall` hooks in builders, CI workflows, or `runs/` proof scripts.
- Adding or bumping a Python or npm dependency that increases any runtime, dev, CI, or JS lockfile count — or adds an unregistered requirement/lockfile — fails `pytest tests/test_dependency_locks.py` immediately with the package delta.

### 10.4 Defaults and limits

| Check | Rule |
| --- | --- |
| Canonical targets & Python ABI | `linux-arm64`, `linux-x86_64`, `macos-arm64`, `macos-x86_64`, `windows-x86_64`, `windows-arm64`; CPython versions listed in `requirements/targets.json` (`3.11`, `3.12`, `3.13`) |
| Python hash mode | `--require-hashes --only-binary=:all: --no-deps` across `ragon-admin-<target>.txt`, `ragon-admin-dev-<target>.txt`, `pip-bootstrap.txt`, and `.github/ci-requirements/*.txt` |
| npm `integrity` coverage | `100%` of entries in `packages` except root `""` and in-repo `"link": true` workspace links (`sha512-<base64>` or `sha256-<base64>`) |
| npm lifecycle scripts | `0` allowed (`ignore-scripts=true` in adjacent `.npmrc` + `--ignore-scripts` across `dreamference/`, `scripts/`, `runs/`, `desktop/`, `ide/`, `forge/`, `.github/workflows/`) |
| Package-count ratchet | Monotonically non-increasing across `python_runtime`, `python_dev_and_ci`, and `javascript`; raising requires `--allow-raise --approval <decision-ref>` backed by a recorded owner decision and recorded in `approvals[]` |

### 10.5 What happens when a part fails

- **Corrupt or tampered Python wheel / missing hash:** `install.sh`, `install.ps1`, and CI helpers fail in `pip install --require-hashes` before unpacking any wheel into the virtualenv (`exit 1`).
- **Missing/malformed npm `integrity` hash or unguarded `npm` install:** `tests/test_dependency_locks.py` fails (`exit 1`), naming the exact `package-lock.json` package key or `file:line` of the Python argv, shell script, `runs/` proof script, or workflow step missing `--ignore-scripts`.
- **Unapproved package-count increase or unregistered lockfile:** `tests/test_dependency_locks.py` fails (`exit 1`), printing `old_count -> new_count (+delta)`, added package names, or the unregistered file path.

### 10.6 Numbered tests to write first

1. **DA10.1 (`tests/test_dependency_locks.py::test_python_lockfiles_cover_all_canonical_targets_closure_and_setup_py_floors`):** verifies all expected `requirements/ragon-admin-<target>.txt`, `requirements/ragon-admin-dev-<target>.txt`, `requirements/pip-bootstrap.txt`, and `.github/ci-requirements/*.txt` files exist under canonical target names (`linux-arm64`, etc.), every line uses `==` with well-formed `--hash=sha256:<64-hex>`, `setup.py` `install_requires` (`14`) and `extras_require["dev"]` (`12`) floors are satisfied, and the runtime and dev closures are complete for each supported pair of target and CPython minor. Remove a dependency whose marker activates on just one supported minor on one target and require failure naming that pair and dependency.
2. **DA10.2 (`tests/test_dependency_locks.py::test_production_installers_enforce_hashes_and_refuse_tampered_wheel`):** drive the real release install paths in `install.sh` and `install.ps1`, each in its supported environment with a temporary prefix and local fixture wheelhouse. Use real pip without test-supplied hash flags, stubbing only host changes and downloads outside the fixture. The valid lock installs successfully. A tampered dependency wheel and an otherwise valid lock without hashes each abort before installing any dependency. Assert every third-party pip invocation on these paths uses `--require-hashes --only-binary=:all: --no-deps`, including bootstrap if used.
3. **DA10.3 (`tests/test_dependency_locks.py::test_npm_lockfiles_exempt_only_root_and_in_repo_links_and_reject_missing_or_malformed_integrity`):** checks all 8 tracked `package-lock.json` files and synthetic fixtures: allows root `""` and in-repo `"link": true` entries without `integrity`, verifies adjacent `.npmrc` sets `ignore-scripts=true`, and rejects (`exit 1`) any non-link entry with missing `integrity`, an out-of-repo `"link": true` target, an unsupported prefix (`md5-...`), or malformed base64.
4. **DA10.4 (`tests/test_dependency_locks.py::test_all_first_party_code_scripts_runs_and_workflows_disable_npm_lifecycle_scripts`):** scans `dreamference/**/*.py` (via Python AST for argv lists/tuples as well as strings), `scripts/**/*`, `runs/**/*`, `desktop/**/*`, `ide/**/*`, `forge/**/*`, and `.github/workflows/*.yml` plus `install.sh`, `install.ps1` and `.github/scripts/`, under the exclusions of §10.2, for `npm ci`, `npm install`, `npm i`, and `npm add` (in Python also an argv whose first element names `npm` and whose second is one of these), asserting every call passes `--ignore-scripts` (testing positive/negative fixtures for Python argv, bash, PowerShell, and YAML), **and** runs the real npm install helper on a fixture package with a `"postinstall"` sentinel writer asserting no sentinel file is created.
5. **DA10.5 (`tests/test_dependency_locks.py::test_ratchet_covers_runtime_dev_ci_and_js_and_records_issue_bound_raise_provenance`):** assert the three count maps cover all inputs and reject an unregistered file or a count over its ceiling. Verify `--update-baseline` can lower a ceiling. For a raise, require a recorded owner decision that authorizes the exact file and counts, preserve its reference in `approvals[]`, and reject absent decisions, lead-only approval, a self-entered owner assertion, and approval for different counts or paths.
6. **DA10.6 (`tests/test_bom_generator.py::test_canonical_python_and_shipped_npm_lockfiles_propagate_selected_artifact_hashes_to_bom`):** runs `generate_bom.py` for `linux-arm64` against `requirements/ragon-admin-linux-arm64.txt` (including a pin with two wheel digests) and the 5 shipped `package-lock.json` files, asserting `bom-linux-arm64.json` records one `fetched-at-install` row per digest and excludes `ragon-admin-dev-*.txt`, `.github/ci-requirements/*.txt`, and `tests/*/package-lock.json`. Run the pre-pack gate with the valid BOM, then substitute an unauthorized wheel digest and separately omit a bundled npm component row while leaving the bundle hash intact. Both modified BOMs must fail.
7. **DA10.7 (`tests/test_desktop_runner_guards.py::test_desktop_runner_install_packages_and_codex_builder_build_web_ui_pass_ignore_scripts`):** mocks subprocess execution in `CodexBrandedBuilder.build_web_ui()` and `DesktopRunner.install_packages()` and asserts `--ignore-scripts` is present in every `npm` argv.
