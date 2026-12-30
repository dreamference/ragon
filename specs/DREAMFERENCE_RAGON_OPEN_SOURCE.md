# Open-source rules, bill of materials, licences and prebuilt policy

**Status:** specification for 0.9.13, nothing of the new 0.9.13 deliverables is built yet. **Decided by the owner** on 2026-12-29 in the 100-question open-source round, the 23:01Z corrections (SearXNG and Forgejo), the 23:09Z prebuilt-until-1.0 rulings (`P1`–`P10`), and the 2026-12-29/30 architecture and observability reconciliations (§8). **Tracker:** `#5468` (§1, §8), `#5470` (§2), `#5476` (§3), `#5477` (§4), `#5565` (§5), `#5566` (§6); companion dependency-audit sections in [DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md](./DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md) §9 (`#5563`) and §10 (`#5564`); post-1.0 mirror `#5472`, 0.9.14 search cutover `#5473`, post-1.0 engine history cleaning `#5475`.

---

## 1. Open-source dependency, licensing and prebuilt rules (#5468)

### 1.1 What exists today

- Ragon is licensed under `AGPL-3.0-or-later` (`LICENSE` lines 1–2, `setup.py` lines 22–25, `README.md` lines 413–418). External contributions are gated by `.github/workflows/cla.yml` and `CLA.md` (`README.md` line 419).
- No open-source dependency or licensing policy existed in `specs/` prior to this document; the only related file was the point-in-time vulnerability audit in [DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md](./DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md) §§1–8.
- There is no `third_party/` directory at the repository root today. Upstream Codex (`codex/`, pinned submodule) is modified exclusively through small numbered build-time patches in `codex-patches/` subject to a byte cap (`tests/test_codex_branded_builder.py` line 492, `test_the_patches_stay_small`; [DREAMFERENCE_RAGON_CODEX.md](./DREAMFERENCE_RAGON_CODEX.md) §§1–2).
- Container images for the served engine are pinned by `@sha256:` digest (`dreamference/hardware/model_matrix_registry.py` lines 612 and 618), and outbound network silence is checked dynamically by `ragon-admin audit egress` (`dreamference/audit/egress_audit.py`; [DREAMFERENCE_RAGON_EGRESS.md](./DREAMFERENCE_RAGON_EGRESS.md) §§1, 3).

### 1.2 What is built and enforced

1. **Ragon's own licences (answers 61, 63, 64, 68).** Ragon's code stays `AGPL-3.0-or-later` until the 1.0 launch review; Ronome is `Apache-2.0`; outside contributions after 1.0 require a contributor agreement from day one; at 1.0 a short naming policy states that the code is open while the names Ragon and Ronome belong to the company.
2. **Permissive-only linking and copying for new dependencies (answers 1, 23, 40, 44, 56).** Apply the admission order in item 4 first. Newly admitted code linked into or copied into a shipped Ragon program, sidecar binary, desktop app, or `ragon-engine` binary must carry a licence from the permissive set in §1.4. Newly copied third-party source lives under `third_party/<component>/` with its verbatim `LICENSE` and an `ORIGIN.toml` recording upstream URL, pinned commit or version, and SPDX licence.
3. **Separate-program copyleft exceptions (answers 41, 42/45, 62; 23:01Z corrections).** Apply item 4 first. Outside the baseline, the only exceptions to the third-party copyleft ban are the separate programs below and the search transition:
   - **Exception 1:** bundled **Git** (MinGit busybox, `GPL-2.0-only`) on Windows, with its installed licence text and matching source offer (§3, `#5476`).
   - **Exception 2:** **Forgejo** (`GPL-3.0-or-later` / `MIT`, `#5474` closed), shipped and run strictly as a separate program ([DREAMFERENCE_RAGON_FORGEJO.md](./DREAMFERENCE_RAGON_FORGEJO.md) §0; `forge/windows/README.md` lines 1–33).
   - **Search transition (`36/37`, `P8`, `#5473`):** **SearXNG** (`AGPL-3.0`) is permitted on `linux-*` and `macos-*` in `0.9.12` and `0.9.13` only, refused on `windows-*` in every release, and unconditionally refused by the release gate on all platforms from `0.9.14` onward (`ragon-rs/search-service` replaces it in `0.9.14` under `#5473`, where Ask-set parity gates shipping `0.9.14` rather than permitting SearXNG in `0.9.14`).
   Preinstalled operating-system components are excluded.
4. **New-dependency admission from 2026-12-29, that day included (answers 2, 4, 5, 6, 24, 28, 77, 78, 82).**
   - **Admission order:** apply the named search transition (§8.3) first, then classify against `release/dependency-baseline-2026-12-29.json`, which records every `(ecosystem, name, baseline_version)` shipped in the last Ragon release before `2026-12-29T00:00:00Z`. The exact baseline version and exact-pinned patch/minor updates in its major line remain grandfathered, including for licensing. A different major line or a component absent from the baseline is treated as new, with the cutoff day included. For `0.x`, compare the minor number as the major line (`0.3.1` to `0.4.0` is new, §7 OQ7); any matching baseline version is sufficient.
   - **Checks by class:** every shipped entry needs an exact version, staged-file SHA-256, non-empty `spdx_license`, installed `license_file`, and exclusion from the release fault-injection inventory. Grandfathered entries retain the baseline licence and are exempt from the new-dependency `third_party/` and spec-table admission checks. The unchanged baseline version is exempt from the age rule. Same-major patch/minor updates must pass the age rule below. New dependencies must meet all admission rules, with the named licence exceptions in item 3.
   - **Lead authority and justification:** a lead may add a dependency that passes every programmatic rule, reported in the evening summary to the owner, provided the dependency is justified in a row of its feature specification's dependency table (no numeric cap on new Rust dependencies; Python and JavaScript package counts are ratcheted downward in [DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md](./DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md) §10, `#5564`). Anything outside these rules goes to the owner before landing.
   - **Exact pins and hashes:** exact version with cryptographic hash in its lockfile; container images pinned by `@sha256:` digest; updates only by reviewed change.
   - **14-day minimum release age:** the upstream release timestamp of a new dependency or any update from a grandfathered baseline version must be at least `14 days` older than the build timestamp, unless listed in `release/security-exceptions.json` (entries `{ecosystem, name, version, advisory_id, reviewed_by_role, reviewed_on, owner_approved}`) with a reviewed security advisory ID (`CVE-*`, `GHSA-*`, `RUSTSEC-*`, `PYSEC-*`) from the weekly advisory review ([DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md](./DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md) §9, `#5563`; patch/minor by lead review, major by owner approval per §7 OQ4).
   - **No phone-home code:** a library containing telemetry or update-check code is permitted only when that code path is compiled out at build time (feature flags or `cfg`) and `ragon-admin audit egress` proves zero unexpected network or DNS activity ([DREAMFERENCE_RAGON_EGRESS.md](./DREAMFERENCE_RAGON_EGRESS.md) §§1, 3).
   - **Maintenance:** no unmaintained dependency may be added; any existing baseline dependency flagged `unmaintained` by the weekly review records `flagged_in_release` and must gain a written `replacement_plan_doc` within **one Ragon release** (counting consecutive patch, minor, or major releases, e.g. `0.9.13` -> `0.9.14`).
   - **Test-only fault injection:** third-party fault-injection tools (named in `release/fault-injection-packages.json`) may be used in `[dev-dependencies]` / test suites only and must never be linked into or shipped in release artifacts.
5. **Upstream patches, Codex cadence and owner-only upstream communications (answers 25, 26, 29/30/33, 31, 32, 53, 54).**
   - Urgent upstream changes we cannot wait for are applied at build time as small numbered patches onto untouched pinned upstream source.
   - Each new upstream Codex release is adopted within one Ragon release (patch, minor, or major), landing only after `ragon-admin audit egress` and the paired coding benchmark set show no regression ([DREAMFERENCE_RAGON_CODEX.md](./DREAMFERENCE_RAGON_CODEX.md) §6), recorded in `release/codex-bump-receipt.json` (`{codex_commit, egress_audit_passed, paired_coding_set_no_regression}`) and verified by the release gate (§2.2).
   - Every upstream bug report, patch submission, contributor agreement signature, or private vulnerability disclosure is prepared in full by the coordinator and posted solely by the owner as a human task; local exposure to a third-party vulnerability is fixed or worked around quietly first.
6. **Prebuilt packages until 1.0 (`P1`–`P4`, `P8`–`P10`; `P5`–`P7` in §6).**
   - **Prebuilt through 1.0 (`P1`):** release `1.0` itself ships prebuilt third-party packages; full source builds and the private mirror (`#5472`, hosted inside GitHub package storage and our private container registry within the plan's included quota, answers 7, 34, 47, 80, 81) are deferred until after `1.0`.
   - **Allowed prebuilt sources (`P2`, `P10`):** official registries (`crates.io`, `PyPI`, `npm`), hardware and OS vendors, upstream projects' official GitHub/project releases, and a short named allowlist of community builders in `release/community-builders.toml`. Every community-builder artifact is pinned by SHA-256 hash and kept by a lead with changes shown in the evening summary. Each entry is `{component, origin_url, sha256, handles}`, `handles` being a required list drawn from `keys`, `auth`, `frontdoor` or `none`. Community builds are **forbidden** for any component that handles cryptographic keys, authentication/sign-in, or the network front door ([DREAMFERENCE_FRONTDOOR.md](./DREAMFERENCE_FRONTDOOR.md)).
   - **Blocking bug in a prebuilt package (`P3`):** work around in Ragon code first; switch to patch-and-build only if no workaround is found within 24 hours, filing an owner human task for the upstream report.
   - **Sidecars (`P9`):** Windows and macOS native voice and image-search sidecars continue to be built by us ([DREAMFERENCE_RAGON_NODE_SIDECARS.md](./DREAMFERENCE_RAGON_NODE_SIDECARS.md) §§0, 3).
7. **Engine rules and post-1.0 opening (answers 46, 48, 49, 58, 65, 66, 69–75; `P4`).**
   - `ragon-engine` maintains its own dependency list under three binding company-wide rules: **no telemetry** (zero upstream/vendor phone-home or background reporting; local diagnostic emission over `--telemetry` `engine.sock` and admin-configured OTLP export to a user-owned collector in [DREAMFERENCE_OBSERVABILITY.md](./DREAMFERENCE_OBSERVABILITY.md) §2 lines 43–44 and §2.1 lines 163–170 are approved local observability, not vendor telemetry), **permissive-only linking**, and **exact pins**.
   - Until after `1.0`, the engine uses prebuilt vendor and system packages wherever benchmark speed is measured equal, building a dependency from source only for a measured speed gain (`P4`).
   - Ragon and `ragon-engine` remain separate programs communicating exclusively over the documented local interface (§5, `#5565`); Rust owns peer identity and the TLS control channel, handing an authenticated socket or agreed RDMA endpoint to C++ (answer 48; engine link schema stays strictly private until engine opening, answer 58).
   - `ragon-engine` opens some weeks after `1.0` (not a `1.0` release gate) under `AGPL-3.0-or-later` with its cleaned full history, Apache-2.0 notices preserved, non-publishable vendor kit material excluded, and quiet security fixes completed first (`#5475`).
8. **Incident response (answer 79).** A licence violation discovered in released code is fixed in the next release and reported to the owner the same evening; any public notice required by a licence is worded and sent solely by the owner.

### 1.3 What a user and a developer see

- End users see open-source notices in the install tree, model weight licences before downloads, and the generated documentation page (§2), with zero runtime dependency-gate overhead.
- Developers adding a post-`2026-12-29` dependency add its row (name, version, licence, purpose) to a dependency table in the relevant `specs/DREAMFERENCE_*.md` (a table whose first header cell is `Dependency`, the name in backticks in the first cell) and its lockfile; `release/community-builders.toml` and `release/security-exceptions.json` hold the two explicit lead-reviewed exception lists.

### 1.4 Defaults and limits

| Parameter | Value |
| --- | --- |
| New-dependency cutoff date | From `2026-12-29` onward, `2026-12-29` included (`release/dependency-baseline-2026-12-29.json` snapshots the last release before `2026-12-29`; exact same-major bumps stay grandfathered, major bumps and new names do not) |
| Minimum age of new dependency or baseline update | `14 days` (`1,209,600` seconds) before build timestamp |
| Age-rule exception | Reviewed security advisory (`CVE-*`, `GHSA-*`, `RUSTSEC-*`, `PYSEC-*`) in `release/security-exceptions.json` (patch/minor by lead; major by owner, §7 OQ4) |
| Allowed linked/copied code licences | `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `0BSD`, `Apache-2.0`, `ISC`, `Zlib`, `Unicode-3.0`, `Unicode-DFS-2016` |
| Named third-party copyleft exceptions | Windows bundled Git (`GPL-2.0-only`, §3) and separate-program Forgejo (`GPL-3.0-or-later`, [DREAMFERENCE_RAGON_FORGEJO.md](./DREAMFERENCE_RAGON_FORGEJO.md)); search transition in §8.3 |
| Unmaintained replacement deadline | Within `1` Ragon release (consecutive patch, minor, or major releases count) |
| Numeric cap on new Rust dependencies | None (each requires a spec dependency-table row); Python and JS counts ratcheted downward ([DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md](./DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md) §10) |
| Prebuilt-workaround window before patch-and-build | `24 hours` (`P3`) |
| Community builders on keys, sign-in, or front door | Forbidden (`0` allowed, `P10`) |
| Gate execution point | Release workflows only (`release-build.yml`, `release.yml`, `release-dry-run.yml`), never `pytest` or PR landing checks (answer 77) |

### 1.5 What happens when a part fails

- The release gate (§2) exits `1` for any violation of the admission rules in §§1.2 and 8.3, naming the package, version, rule ID, and remediation.
- If a library with compiled-out telemetry leaves any residual socket or DNS lookup enabled, `ragon-admin audit egress` fails the build (`exit 1`, [DREAMFERENCE_RAGON_EGRESS.md](./DREAMFERENCE_RAGON_EGRESS.md) §3).

### 1.6 Numbered tests to write first

1. **OS1.1 (`tests/test_open_source_policy.py::test_round_record_covers_all_answers_corrections_and_prebuilt_rulings`):** parses §8 of this specification, expanding slash-grouped headings (`29/30/33`, `42/45`) into individual numbers, and asserts exact coverage of `1`–`100`, the `23:01Z` SearXNG (`36/37`) and Forgejo (`38/43`) corrections, and `P1`–`P10`, plus explicit modification/supersession markers on `1`, `7`, `12`, `29/30/33`, `34`, `36`, `38`, `41`, `42/45`, `43`, `47`, `50`, `52`, `62`, `65` (against `72`), `80`, `88` (against `#162`), and `100`.
2. **OS1.2 (`tests/test_open_source_gate.py::test_grandfathering_version_bumps_and_copyleft_refusal`):** asserts that (a) a component added on `2026-12-29` carrying `GPL-3.0-only` or `LGPL-2.1-only` fails (`exit 1`), (b) a pre-`2026-12-29` GPL baseline entry passes at its baseline version and on an exact-pinned, 14-day-old same-major bump (`1.2.3 -> 1.3.0`) while failing (`exit 1`) on a major bump (`1.2.3 -> 2.0.0`), (c) Windows `git` and separate-program `forgejo` pass with their notice/source-offer files, and (d) `searxng` passes on `linux-arm64` in `0.9.13` and fails (`exit 1`) on `windows-x86_64` in `0.9.13` and on all targets in `0.9.14`, including when the Rust search replacement is unavailable.
3. **OS1.3 (`tests/test_open_source_gate.py::test_new_dependency_younger_than_14_days_requires_reviewed_advisory`):** asserts that a dependency added on or after `2026-12-29` or an exact-pinned same-major baseline update published `13` days before the build timestamp is refused (`exit 1`), passes on a patch/minor security fix listed in `release/security-exceptions.json` with a valid advisory ID and lead review date, fails on a `< 14-day` major-version bump without `owner_approved: true`, and passes without an exception at `14` days.
4. **OS1.4 (`tests/test_open_source_gate.py::test_unmaintained_new_dependency_refused_and_baseline_deadline_counts_patch_releases`):** asserts that adding a package flagged `unmaintained` fails immediately (`exit 1`), while a baseline package flagged `unmaintained` in `0.9.13` passes in `0.9.14` when `replacement_plan_doc` is recorded and fails (`exit 1`) in `0.9.14` (one consecutive patch release later) if `replacement_plan_doc` is missing.
5. **OS1.5 (`tests/test_open_source_gate.py::test_fault_injection_package_in_release_graph_is_refused`):** asserts that a fault-injection crate or package (such as `fail` or `chaos-*`) is accepted in dev/test-only dependencies and refused (`exit 1`) when reachable from any release binary's non-dev dependency graph (including grandfathered graphs).
6. **OS1.6 (`tests/test_open_source_gate.py::test_new_rust_dependency_requires_spec_dependency_table_row`):** asserts that adding a post-baseline direct Rust crate (from `2026-12-29` included) without a matching row in a `specs/DREAMFERENCE_*.md` dependency table fails the gate (`exit 1`), and succeeds with no numeric count failure once the table row is present.
7. **OS1.7 (`tests/test_open_source_gate.py::test_community_builder_artifact_refused_without_hash_or_on_security_boundary`):** asserts that `release/community-builders.toml` entries lacking a SHA-256 hash or `handles`, or whose `handles` includes `keys`, `auth`, or `frontdoor`, fail validation (`exit 1`), and an entry with `handles = ["none"]` and a hash passes.
8. **OS1.8 (`tests/test_open_source_gate.py::test_copied_source_requires_third_party_folder_and_forbids_mixing_into_first_party_files`):** asserts that (a) a directory under `third_party/` missing `LICENSE` or `ORIGIN.toml` (`url`, `version_or_commit`, `spdx_license`) fails (`exit 1`), and (b) a tracked source file outside `third_party/` whose first 10 lines carry a `Copyright` line naming anyone but Dreamference, or an `SPDX-License-Identifier` other than `AGPL-3.0-or-later`, fails (`exit 1`, `copied-source-outside-third-party`) unless its path is listed under `copied_files` in the baseline (today's case: `ragon-rs/telemetry-store/src/queue.rs`).
9. **OS1.9 (`tests/test_open_source_gate.py::test_codex_bump_requires_egress_audit_and_paired_coding_set_receipt`):** asserts that when the `codex` gitlink differs from the one at the previous release tag, the gate passes only if `release/codex-bump-receipt.json` names the current commit with `egress_audit_passed == true` and `paired_coding_set_no_regression == true`, and exits `1` when the receipt is missing, names another commit, or either value is false.

---

## 2. Per-platform bill of materials, release dependency gate and generated open-source docs page (#5470)

### 2.1 What exists today

- `.github/workflows/release.yml` (signing `SHA256SUMS` at lines 528–537) and `.github/workflows/release-build.yml` build platform archives, `.deb`, `.dmg`, Windows installers, and a signed `SHA256SUMS` ([DREAMFERENCE_RELEASE_SIGNING.md](./DREAMFERENCE_RELEASE_SIGNING.md)), without generating a bill of materials or running a release-time licence gate.
- Partial notice handling exists in four separate places: `ragon-rs/node-package/src/lib.rs` lines 5–18 stages `notices/...` into `current\notices` on Windows/macOS nodes (`install.ps1` line 995), `setup.py` lines 30–37 packages `dreamference/accounts/data/common_passwords.LICENSE.txt`, `scripts/build_desk_bundle.py` line 490 collects desk bundle licences, and `forge/windows/forgejo/stage.sh` lines 41–63 writes `forge\LICENSES\` and `forge\SOURCE.txt`.
- `ModelSpec` (`dreamference/hardware/model_spec.py` line 16) has no `license` attribute today, and neither `ModelDownloader.download_model()` (`dreamference/hardware/model_downloader.py` line 573; release-asset fetch at line 604, first Hub snapshot fetch at line 630) nor `install.sh` (macOS node plan at line 734, gated by `--dry-run` to macOS nodes only at line 1195; Linux node download redirected to `$LOG` at line 2588) nor the Windows node install, which downloads no checkpoint itself but unpacks the models inside the sidecar archive (`install.ps1` lines 994–1002), displays the model weights' licence.
- `mkdocs.yml` lines 80–205 and `docs/reference/` contain no generated "Open source we use" page.

### 2.2 What is built

1. **Per-platform bill of materials (`bom-<target>.json`, answers 8, 44, 76, 98).**
   - At release build time, `scripts/generate_bom.py` inspects the target's actual release staging tree and lockfiles to produce one JSON bill of materials per release platform target: `linux-arm64`, `linux-x86_64`, `macos-arm64`, `macos-x86_64`, `windows-x86_64`, and `windows-arm64`.
   - Each `bom-<target>.json` is published as a release asset listed in the signed `SHA256SUMS` and installed locally inside the platform's notices directory (`~/.local/share/dreamference/ragon/notices/bom.json` or `/usr/local/lib/ragon/notices/bom.json` on Unix; `%LOCALAPPDATA%\Programs\Ragon\notices\bom.json` on Windows client; `C:\Program Files\Ragon\current\notices\bom.json` on Windows node).
   - **Row-per-library schema and staged-file binding:** every entry in `entries[]` carries `name` (`str`), `ecosystem` (`"ragon" | "cargo" | "pypi" | "npm" | "sidecar" | "third_party" | "container" | "exception" | "model"`), `version` (`str`), `staged_path` (relative file path in the release staging tree, or `"external-weights"` / `"container-image"` for non-bundled referenced artifacts), `staged_sha256` (`sha256:<64-hex>` of the actual bytes at `staged_path` in staging, or the pinned checkpoint/image digest for external weights/containers), `package_hash` (`sha256:<hex>` or `sha512:<base64>` of the upstream crate, selected wheel, npm tarball, or archive), `spdx_license` (`str`), `kind` (`"first_party" | "linked" | "copied" | "separate_program" | "weights" | "notice"`), `origin_url` (`str`), `license_file` (relative path under `notices/`), and optional `chosen_spdx_license` (`str`, required when `spdx_license` contains `OR`), `published_at` (ISO-8601 UTC), `advisory_exception` (`str`), `source_offer_file` (relative path under `notices/`, required when `kind == "separate_program"` and copyleft).
   - **Multi-library binaries and exact Python wheel selection:**
     - A compiled binary or bundled asset containing several libraries (such as `bin/ragon` linking Cargo crates and embedding `desktop/ui` npm packages, or `bin/ragon-code`) gets **one row per library** (plus one `"first_party"` row for Ragon's own binary), every one of those rows naming that same `staged_path` and the `staged_sha256` of that staged file alongside each library's `package_hash`.
     - A dependency that installs fetch and the release does not stage (Python wheels, `dreamference/cli/code_index_pins` npm packages, external weights, container images) gets `staged_path="fetched-at-install"`, `"external-weights"` or `"container-image"`, with `staged_sha256` equal to the pinned `package_hash`. A Python pin that authorizes several wheels for `<target>` ([DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md](./DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md) §10) gets **one row per authorized wheel digest**, so whichever wheel pip picks is in the BOM. A wheel that is itself staged is an ordinary staged file: its row carries that file's digest, which must be one the lockfile authorizes, and two staged wheels of one package with the same ABI and platform tag stop the release.
   - Inputs collected per target:
     - **Staged-file component map:** the tracked `release/staged-files.toml` maps each target's path patterns to first-party files, Cargo packages and embedded npm lockfiles, sidecars, or named exceptions. Expand the map against the target's locked component inventory to obtain the exact set of required component identities `(ecosystem, name, version, kind)` per path, including every linked or embedded library. Unmapped paths receive no row. `notices/bom.json` itself is excluded.
     - Rust (`cargo metadata` over standalone lockfiles `ragon-web-rs/Cargo.lock`, `ragon-code-rs/Cargo.lock`, `ragon-docs-rs/Cargo.lock`, and the target's exported Codex+`ragon-rs` lockfile, mapped to the target binary each crate links into).
     - Python (when `<target>` ships `ragon-admin`: `requirements/ragon-admin-<target>.txt`, canonical target names matching the 6 BOM targets).
     - JavaScript (runtime packages bundled into `ragon web` / `desktop/ui`, `desktop/electron` packaged app dependencies excluding Forge-only build tools, `dreamference/cli/code_index_pins/package-lock.json`, `ragon-rs/desk-env/pins/package-lock.json`, and `ide/vscode` runtime bundle).
     - Sidecars, `third_party/`, and named exceptions (voice, image search, PDFium/ONNX Runtime from `dreamference/runner/docs_index_setup.py`, NetBird client, Forgejo, the search transition (§8.3), and on Windows bundled MinGit).
     - Model weights (all main, drafter, sparse-head, advisor, voice, image-search, and `ragon-docs` checkpoints qualified for `<target>`).
2. **Installed licence texts (answer 8).**
   - Every shipped package's upstream licence text (and `NOTICE` file where Apache-2.0 supplies one) is written into `<install>/notices/` (deduplicated by content SHA-256 into `notices/texts/<spdx>-<short-sha>.txt` plus `notices/INDEX.txt` mapping each `(ecosystem, name, version)` to its text file, alongside dedicated top-level files for copyleft exceptions such as `MinGit-LICENSE.txt`, `Git-SOURCE.txt`, `Forgejo-LICENSE.txt`, and `SOURCE.txt`).
3. **Small release-time dependency gate (`scripts/open_source_gate.py`, answers 1, 6, 8, 40, 41, 44, 76, 77, 78).**
   - Runs only in `.github/workflows/release-build.yml`, `.github/workflows/release-dry-run.yml`, and `.github/workflows/release.yml` (see the `SHA256SUMS` artifact loop and `ssh-keygen -Y sign` step at lines 524–537). The gate is absent from ordinary `pytest` and PR landing checks.
   - **Before packing:** compare the target's actual staging tree with its BOM parts list and `release/staged-files.toml`, apply §1.2 admission and the checks below, and record a passing pre-pack result. A staged symlink must resolve to a file inside staging. Pack from the verified tree immediately after the check.
     - **Exact file and component reconciliation:** for each regular staged file and permitted symlink, excluding `notices/bom.json`, require the BOM rows to have exactly the component identities derived from the map and lock inputs, with no duplicates, and the live file SHA-256 in every row. Reject unmapped files, wrong attribution, missing or extra component rows, and rows naming absent staged files. Each row, including install-time and external references, needs `version`, `package_hash`, `spdx_license`, and a non-empty `license_file`. Reconcile the install-time wheel and npm identities and digests against the canonical lock inputs (§2.2 item 1; Dependency Audit §10.2).
     - **Dependency admission:** apply §1.2 items 2–5 in the order defined in item 4, including the age rule for same-major updates and the unmaintained baseline replacement deadline.
     - **Uniform SPDX AST evaluation for linked/copied code and sidecars:** parses `spdx_license` into an SPDX expression tree: an `OR` expression passes when **at least one** branch is in the permissive code allowlist (§1.4) and `chosen_spdx_license` names that allowed branch; an `AND` expression passes only when **every** branch is allowed; `<id> WITH <exc>` passes only when both the base licence and exception (`LLVM-exception`) are allowed.
     - **Separate-program copyleft check:** for entries subject to new-dependency licensing in §1.2 item 4, refuses any `kind == "separate_program"` carrying a non-permissive licence except `git` (`GPL-2.0-only`, `windows-*` targets only, requiring `MinGit-LICENSE.txt`, `Git-SOURCE.txt`, and corresponding source archive verification per §3.2) and `forgejo` (`GPL-3.0-or-later`, requiring `Forgejo-LICENSE.txt` and `SOURCE.txt`). Preinstalled OS libraries/tools (`libc`, `libSystem`, Win32 system DLLs, system OpenSSH) are excluded.
     - **Model-weights allowlist:** refuses **every** `kind == "weights"` entry (zero BOM exceptions) whose `spdx_license` is outside `Apache-2.0`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, or `CC-BY-4.0` (§7 OQ2).
     - **Codex receipts:** enforce `release/codex-bump-receipt.json` parity whenever `codex` moved.
   - **After packing:** the pack job uses the passing pre-pack result to write `gate-<target>.json` with each finished archive's release filename and SHA-256. The post-pack step also records the digests of the verified standalone first-party payloads (install scripts, wheel, sdist) and other release payloads (BOMs and source archives) listed by the release map. In `release.yml`, recompute each actual payload's SHA-256 in the artifact loop and require its name and digest to match a passing receipt before writing and signing `SHA256SUMS`. Missing or conflicting receipt entries and digest mismatches abort signing. `SHA256SUMS` and its signature are outputs of this step.
4. **Common model-weights licence check and pre-download display (answer 76).**
   - Pin the single model-licence allowlist in `ragon-rs/vectors/allowed-model-licenses.json` and enforce it through one shared gate (`ModelLicensePolicy.require_allowed_and_announce` in Python; `ragon_node_package::models::verify_model_license` in Rust; mirrored helper in `install.sh` and `install.ps1`).
   - Record a pinned inventory entry per distributed weight file, including files inside sidecar archives and those fetched on demand. Each entry carries the asset path, bytes' SHA-256, exact upstream revision or release asset version, SPDX identifier, and immutable licence evidence for that file at that revision (upstream licence path or URL and evidence SHA-256). Carry the revision and evidence into that file's BOM row, including rows for externally fetched weights. `ModelSpec` and `ModelMatrixRegistry.MATRIX` cover main, drafter, sparse-head, minima/Flash-Next and experimental advisor assets; the docs-index, image and voice pins cover the remaining checkpoints. A runtime library's notice, such as whisper.cpp's, cannot serve as evidence for its weight files.
   - Before opening any network connection to fetch uncached weights, `ModelDownloader.download_model()` (`dreamference/hardware/model_downloader.py` line 573, prior to both `ReleaseAssetDownloader.ensure` at line 604 and `snapshot_download` at line 630), `docs_index_setup.py`, `ragon-node-package` pack/install, `install.sh` (both macOS node step 6 at line 734 and Linux node terminal output **before** redirecting `model download` to `$LOG` at line 2588), and `ragon sidecars` as `install.ps1` calls it (`Invoke-NodeSidecars`, after line 994, for the models inside the sidecar archive) validate each file’s pinned licence evidence and its SPDX identifier against the allowlist and print to user-visible stdout:
     `📄 Model weights: <repo-or-asset> — licence: <spdx_license>`
   - **Bundled/shipped vs user-supplied external adapters:** no unallowlisted checkpoint or third-party adapter is ever bundled in an install, sidecar archive, or BOM. When a user at runtime explicitly runs `ragon-admin adapter download --third-party <hf-repo>` on their own external weights ([DREAMFERENCE_RAGON_ADAPTERS.md](./DREAMFERENCE_RAGON_ADAPTERS.md)), those user-supplied weights sit outside Ragon's distribution: the command prints `📄 User-supplied adapter weights: <repo> — declared licence: <spdx-or-unverified>` before its typed confirmation and makes zero changes to the release allowlist.
5. **Generated documentation page (`docs/reference/open-source.md`, answers 59, 98).**
   - `scripts/generate_open_source_docs.py` reads the release's `bom-<target>.json` set (excluding `"first_party"` and `"notice"` housekeeping rows) and writes `docs/reference/open-source.md` ("Open source we use"), registered under `Reference` in `mkdocs.yml` (`- Open source we use: reference/open-source.md`).
   - Groups entries deterministically (sorted by ecosystem, then lowercase package name) into: Ragon's own licences, Model weights, Bundled separate programs (Forgejo, Windows Git, plus the search transition in §8.3), and Linked/runtime libraries by ecosystem (Rust, Python, JavaScript, Sidecars & native libraries), showing name, version, SPDX licence, platforms, and upstream link. First ships in `0.9.13`.

### 2.3 What a user sees

- Before `install.sh` or `ragon-admin model download` fetches any model checkpoint, and before the Windows node install unpacks the models in its sidecar archive, one plain line names the checkpoint and its licence (`📄 Model weights: RadixArk/Qwen3.8-27B-NVFP4 — licence: Apache-2.0`). Cached models start with no extra prompt.
- Every installed machine carries `notices/bom.json`, `notices/INDEX.txt`, and the full licence texts under `notices/`.
- Readers on the documentation site open **Reference → Open source we use** (`docs/reference/open-source.md`) to read the build-generated table for the current release.

### 2.4 Defaults and limits

| Item | Default / Limit |
| --- | --- |
| Target BOM files per release | `6` (`linux-arm64`, `linux-x86_64`, `macos-arm64`, `macos-x86_64`, `windows-x86_64`, `windows-arm64`) |
| Allowed code & sidecar SPDX licences | `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `0BSD`, `Apache-2.0`, `ISC`, `Zlib`, `Unicode-3.0`, `Unicode-DFS-2016` (compound `OR` passes if at least one branch is allowed; `AND` requires all branches allowed) |
| Allowed model-weights SPDX licences | `Apache-2.0`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `CC-BY-4.0` (§7 OQ2) |
| Gate runtime budget | `<= 60 s` across all 6 BOM files (offline against staging tree + locked metadata, zero network calls) |
| First release shipping BOM and docs page | `0.9.13` (answer 98) |

### 2.5 What happens when a part fails

- Missing licence metadata, missing hash, missing `notices/` file, or disallowed SPDX expression in any target's BOM aborts `scripts/open_source_gate.py` with exit `1`, blocking `SHA256SUMS` signing and release publication.
- If `docs/reference/open-source.md` is out of date relative to the generated BOM output during `release-build.yml` or `release-dry-run.yml`, `--check` exits `1` printing the diff.
- If a model registry entry lacks pinned licence evidence or a valid allowlisted licence, `ModelDownloader.download_model()` prints `❌ Refusing to download '<model_key>': model licence '<value>' is missing or not on the allowed list.` and returns `False` without contacting Hugging Face or release storage.

### 2.6 Numbered tests to write first

1. **OS2.1 (`tests/test_bom_generator.py::test_generates_deterministic_per_platform_bom_with_staged_hashes_multi_library_binaries_and_selected_wheel`):** runs `generate_bom` on fixture Cargo, multi-hash Python lockfile, npm, sidecar, and model inputs plus a real staging tree for `linux-arm64` and `windows-x86_64`, asserting: (a) byte-identical BOM output across repeated runs, (b) multiple libraries linked into one `bin/ragon` each get their own row sharing `staged_path="bin/ragon"` and live `staged_sha256`, (c) a Python pin with two authorized wheel digests and no staged wheel yields two `fetched-at-install` rows, a staged authorized wheel yields its own digest, and a second staged wheel with the same tags or an unauthorized digest exits `1`, and (d) mutating one byte of a staged file after BOM generation causes `open_source_gate.py` to exit `1`.
2. **OS2.2 (`tests/test_bom_generator.py::test_compound_spdx_expressions_evaluated_uniformly_in_bom_and_gate`):** asserts both `generate_bom.py` and `open_source_gate.py` apply the exact same SPDX AST evaluator: `MIT OR Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `MIT AND BSD-3-Clause`, and `MIT OR GPL-3.0-only` (with `chosen_spdx_license="MIT"`) pass, whereas `MIT AND GPL-3.0-only`, `Apache-2.0 WITH Unknown-exception`, and `AGPL-3.0-only` fail (`exit 1`).
3. **OS2.3 (`tests/test_open_source_gate.py::test_unlisted_staged_file_or_missing_notice_text_is_refused`):** drops an extra file that no pattern of `release/staged-files.toml` names into the release staging tree, runs the generator and then the gate (and separately removes one referenced `notices/texts/*.txt` file) and asserts the gate exits `1` naming the unattributed staged path or missing licence text. Also replace a required mapped component with a first-party row carrying the correct live file hash, and separately omit one linked library from a multi-library file. Both cases must fail with the mismatched path and component.
4. **OS2.4 (`tests/test_open_source_gate.py::test_disallowed_model_or_sidecar_license_is_refused`):** sets a voice sidecar binary to `LGPL-3.0-only` and a model checkpoint to `CC-BY-NC-4.0` in fixture inputs and asserts both are refused (`exit 1`) by the release gate.
5. **OS2.5 (`tests/test_open_source_gate.py::test_os_preinstalled_excluded_and_copyleft_exceptions_enforce_notices_and_searxng_sunset`):** asserts system libraries are ignored, Windows `git` passes only on `windows-*` when `notices/MinGit-LICENSE.txt` and `notices/Git-SOURCE.txt` exist, separate-program `forgejo` passes when `Forgejo-LICENSE.txt` and `SOURCE.txt` exist, `searxng` passes on `linux-arm64` at `0.9.13` and fails (`exit 1`) on `windows-x86_64` at `0.9.13` and on `linux-arm64` at `0.9.14`, and any other separate GPL binary fails (`exit 1`).
6. **OS2.6 (`tests/test_open_source_gate.py::test_gate_runs_before_release_signing_and_is_absent_from_landing_ci`):** checks real workflow wiring for pre-pack reconciliation, packing, post-pack digest recording, and verification of each payload before `SHA256SUMS` creation and `ssh-keygen -Y sign`; checks the gate is absent from landing CI. Drive the real signing preflight with matching bytes, then with an unreceipted payload and a same-name payload replaced after the receipt was written. Both failures must prevent signing.
7. **OS2.7 (`tests/test_model_license_display.py::test_all_shipped_model_families_enforce_allowlist_and_announce_before_fetch`):** verify every qualified file across the registry (including experimental advisor downloads), docs-index pins and sidecar manifests has its own revision, digest and matching pinned licence evidence. Run the real main/drafter/sparse-head, advisor and docs-index download paths with network fetches stubbed, and assert each announces before its first fetch. Missing evidence, evidence tied to another revision, or disallowed SPDX must fail before any fetch.
8. **OS2.8 (`tests/test_install_model_license.py::test_linux_mac_and_windows_installers_print_model_license_before_download_and_refuse_bad_license`):** runs, with stubbed download commands, the Linux node model-download function of `install.sh` (terminal output before the `$LOG` redirection at line 2588), the macOS node path that calls `mac_model_fetch` (lines 1157 and 2703, `mac_file` stubbed) and `ragon sidecars` over a stand-in archive with a model in it, asserting each prints `📄 Model weights: ... — licence: ...` before the first download or unpack and makes zero download or unpack calls on an unallowlisted licence; `--dry-run` on the macOS fixture (line 1204) prints the same line. Drive the real sidecar pack entry point as well: reject a Whisper weight file with only the whisper.cpp runtime notice, then accept the same staged bytes when the manifest includes the weight file’s pinned revision and matching licence evidence.
9. **OS2.9 (`tests/test_open_source_docs_page.py::test_generated_docs_page_renders_every_bom_entry_and_resolves_in_mkdocs`):** generates `docs/reference/open-source.md` from fixture BOMs and asserts every non-first-party `(ecosystem, name, version, spdx_license, platforms, origin_url)` in the fixture BOMs is rendered in the expected table row with zero missing or extra entries, passes `--check` idempotency, is registered in `mkdocs.yml`, and passes `tests/test_docs_internal_links.py`.

---

## 3. Bundled Git on Windows with licence text and corresponding source offer (#5476)

### 3.1 What exists today

- The Windows forge sidecar pins MinGit busybox (`MINGIT_VERSION=2.56.1.2`, `MINGIT_TAG=v2.56.1.windows.2`, SHA-256 sums for `64-bit` and `arm64`) in `forge/windows/forgejo/forge.pin` lines 22–25 (comment on lines 20–21).
- `forge/windows/forgejo/stage.sh` lines 41–63 unpacks MinGit unmodified under `forge\git\`, copies `LICENSE.txt` to `forge\LICENSES\MinGit-LICENSE.txt`, and writes `forge\SOURCE.txt` (lines 55–63) naming Forgejo's commit/patches and MinGit's version, tag, filename, and SHA-256 (without archiving MinGit's corresponding source or a three-year written offer).
- `forge/windows/tests/forge-check.ps1` line 18 resolves `git` solely from `PATH` (`Get-Command git -CommandType Application`).
- `install.ps1` installs client programs into `%LOCALAPPDATA%\Programs\Ragon\bin` (`install.ps1` lines 11, 1721; user `PATH` line 2482) and node programs into `C:\Program Files\Ragon\current\bin` with `C:\Ragon\bin` on the machine `PATH` (`install.ps1` lines 117, 894, 2180, 2836), **without** bundling Git for either role. On a clean Windows PC without a separate Git installation, `ragon`, `ragon-rs/safegit` (`ragon-rs/safegit/src/lib.rs` lines 71–76, 93; `ragon-rs/safegit/src/programs.rs` lines 99, 145–155), `/worktree`, Night Shift, and `forge-check.ps1` fail to find `git.exe`.

### 3.2 What is built

1. **Single shared MinGit pin across Windows client, node and forge.**
   - Extract or mirror the `MINGIT_VERSION`, `MINGIT_TAG`, `MINGIT_BUSYBOX_64_SHA256`, and `MINGIT_BUSYBOX_ARM64_SHA256` pins (`forge/windows/forgejo/forge.pin` lines 22–25; a test keeps any mirrored constants in `install.ps1` / `.github/workflows/windows.yml` byte-identical to `forge.pin`).
   - Package unmodified MinGit busybox (`x86_64` and `arm64`) into a signed release archive `ragon-git-windows-<arch>-<version>.zip` listed in `SHA256SUMS` (or inside the Windows client/node payload zip verified against `SHA256SUMS`).
2. **Fresh Windows client and node installation and deterministic discovery (`install.ps1` and `ragon update`).**
   - **Client (`install.ps1 -Role client`):** unpacks MinGit under `%LOCALAPPDATA%\Programs\Ragon\git\` (`cmd\git.exe`, `mingw64\...` or `clangarm64\...`, `usr\bin\busybox.exe`, `etc\package-versions.txt`). Appends `%LOCALAPPDATA%\Programs\Ragon\git\cmd` **after** existing entries in both the user `Path` registry value (broadcasting `WM_SETTINGCHANGE`) and `$env:PATH` of the running `install.ps1` process, unless `-NoPath` is passed (§7 OQ3).
   - **Node (`install.ps1 -Role node`):** unpacks MinGit under `C:\Program Files\Ragon\current\git\` (closed to unprivileged writes by the node directory ACLs, readable/executable by users and the job/service accounts) and appends `C:\Program Files\Ragon\current\git\cmd` **after** existing entries on the machine `Path` and current `$env:PATH` (unless `-NoPath` is passed). `ragon update` and `ragon update --rollback` swap `current\git\` atomically with `current\` -> `previous\`.
   - **Current-session, `-NoPath`, and new-shell discovery rules across all consumers:**
     - **Plain interactive user commands (`git ...`):** use `PATH` as usual. A regular install appends bundled Git for newly opened shells. An already-open parent shell may need to reopen or use the absolute path. With `-NoPath`, reopening leaves `PATH` unchanged, so users without Git on `PATH` can invoke `<install>\git\cmd\git.exe` directly.
     - **`ragon`, `/worktree`, Night Shift, jobs, and child tool shells (`ragon-rs/safegit`):** when `programs::find("git")` finds no `git.exe` on `PATH` (including the current session before `PATH` reload and `-NoPath` installs), `safegit` falls back to `<exe_dir>\..\git\cmd\git.exe` (validated regular file under the running `ragon.exe` install root) **and** appends `<exe_dir>\..\git\cmd` to spawned tool/sandbox child `PATH` so `git` commands run by the agent work immediately in the current session.
     - **Python callers on Windows** (for example `dreamference/night_shift/night_shift_admin.py` line 180, which runs bare `git`) resolve it through one helper with the same order: `PATH` first, then `<install>\git\cmd\git.exe`.
     - **Forge and first-party PowerShell scripts:** Forge consumers, including `ragon-forge` and `forge-check.ps1`, prefer their staged `<install>\forge\git\cmd\git.exe` and fall back to valid Git on `PATH` if it is absent. Other first-party consumers, including PowerShell maintenance scripts, use valid Git on `PATH` first and the client or node role's bundled Git second. `runs/5476.ps1` exercises both orders.
   - **Config behaviour preserved:** client, worktree, and job invocations keep MinGit's shipped `etc\gitconfig` (`core.autocrlf=true`, `ragon-rs/safegit/src/lib.rs` lines 71–76); `ragon-forge` continues setting `GIT_CONFIG_NOSYSTEM=1` and `core.autocrlf=false` (`forge/windows/README.md` lines 31–34).
3. **Installed licence text and architecture-mapped GPL-2.0 §3 corresponding source offer (answers 42/45).**
   - Every Windows client install places `%LOCALAPPDATA%\Programs\Ragon\notices\MinGit-LICENSE.txt` and `%LOCALAPPDATA%\Programs\Ragon\notices\Git-SOURCE.txt`; every Windows node install places `C:\Program Files\Ragon\current\notices\MinGit-LICENSE.txt` and `C:\Program Files\Ragon\current\notices\Git-SOURCE.txt`; and `forge/windows/forgejo/stage.sh` writes the identical architecture-specific MinGit source-offer stanza into `forge\SOURCE.txt` alongside `forge\LICENSES\MinGit-LICENSE.txt`.
   - **Pinned binary-to-source manifest (`forge/windows/forgejo/mingit-sources.json`):** maps `(MINGIT_VERSION, MINGIT_TAG)` and each target architecture (`windows-x86_64` -> `MinGit-<MINGIT_VERSION>-busybox-64-bit.zip`; `windows-arm64` -> `MinGit-<MINGIT_VERSION>-busybox-arm64.zip`) to:
     1. `binary_zip`, `binary_sha256` (matching `forge.pin`), and `package_versions_sha256` (the SHA-256 of `etc/package-versions.txt` inside that architecture's unpacked MinGit zip, which enumerates the exact `mingw-w64-*` or `clang-w64-*` runtime packages compiled into it).
     2. `source_bundle_url` (`https://github.com/dreamference/ragon/releases/download/sources-git-<MINGIT_TAG>/mingit-<MINGIT_VERSION>-<arch>-corresponding-source.tar.zst`), `source_bundle_sha256`, and `required_sources[]` entries giving archive member path, SHA-256 and upstream revision for the exact `git-for-windows/git` source at `MINGIT_TAG`, `busybox-w32` source, MinGit build scripts and the exact source tarballs for every architecture-specific entry in `etc/package-versions.txt`.
     3. Both `Git-SOURCE.txt` and `forge\SOURCE.txt` are generated from `mingit-sources.json[<arch>]` and print `binary_zip`, `binary_sha256`, `package_versions_sha256`, `source_bundle_url`, `source_bundle_sha256`, upstream `git-for-windows` commit/tag, and a three-year written offer to provide the complete corresponding machine-readable source code at no charge on request to `opensource@dreamference.ai` (§7 OQ9; an address the owner creates before the first release that ships Git).

### 3.3 What a user sees

- On a clean Windows 11 (`x64` or `ARM64`) machine with nothing preinstalled, running `install.ps1` (`-Role client` or `-Role node`) makes `ragon`, `/worktree`, `ragon-forge`, and `forge-check.ps1` work immediately in the current session (including under `-NoPath`), and makes plain `git --version` work in every newly opened PowerShell or `cmd.exe` session (when `-NoPath` was not passed).
- Opening `%LOCALAPPDATA%\Programs\Ragon\notices\` (client), `C:\Program Files\Ragon\current\notices\` (node), or `forge\` shows `MinGit-LICENSE.txt` and `Git-SOURCE.txt` / `SOURCE.txt` bound by SHA-256 to the installed `git\etc\package-versions.txt` and corresponding source bundle.

### 3.4 Defaults and limits

| Item | Value |
| --- | --- |
| Bundled distribution | MinGit busybox flavour, unmodified (`x86_64` and `arm64`), pinned in `forge/windows/forgejo/forge.pin` |
| `PATH` placement | Appended *after* existing user `PATH` (client) or machine `PATH` (node); omitted when `-NoPath` is given (§7 OQ3) |
| Written source-offer validity | Minimum `3 years` from release publication date (GPL-2.0 §3(b)), paired with immediate online source archive (§3(a)) |
| Uninstall behaviour | Removes `<install>\git`, `notices\MinGit-LICENSE.txt`, `notices\Git-SOURCE.txt`, and Ragon's `git\cmd` `PATH` entry; never touches a user's separate Git for Windows |

### 3.5 What happens when a part fails

- If `ragon-git-windows-<arch>-<version>.zip` fails SHA-256 verification against the signed `SHA256SUMS`, `install.ps1` and `ragon update` abort before modifying `<install>\git` or `PATH`, leaving any existing install untouched.
- The release gate verifies the staged corresponding-source archive offline against the architecture's `mingit-sources.json`: check the whole digest, check that the required inventory includes Git, BusyBox, build scripts and every package in the verified `etc/package-versions.txt`, and match every required archive member and its digest. A missing or mismatched member fails even if the whole-archive digest matches. Publish those checked bytes at the notice's `source_bundle_url` using the post-pack receipt (§2.2); a missing staged archive blocks signing.

### 3.6 Numbered tests to write first

1. **OS3.1 (`tests/test_windows_bundled_git.py::test_mingit_pin_is_single_source_across_installer_forge_and_workflows`):** asserts that `install.ps1`, `forge/windows/forgejo/forge.pin`, and `.github/workflows/windows.yml` resolve the exact same `MINGIT_VERSION`, `MINGIT_TAG`, and per-architecture SHA-256 digests.
2. **OS3.2 (`tests/test_install_ps1.py::test_client_install_places_bundled_git_notices_and_appends_user_path`):** drives `install.ps1 -Role client` in a temporary prefix with a stand-in signed `ragon-git-windows-*.zip`, asserting `git\cmd\git.exe`, `notices\MinGit-LICENSE.txt`, and `notices\Git-SOURCE.txt` exist and `git\cmd` is appended after existing user `PATH` entries (and omitted under `-NoPath`).
3. **OS3.3 (`tests/test_install_ps1.py::test_node_install_and_uninstall_manage_bundled_git_and_machine_path`):** drives `install.ps1 -Role node` and `-Uninstall` against stand-in hooks, asserting `current\git\cmd\git.exe` and notices are installed under closed ACLs, added after existing machine `PATH` entries, rolled back on health failure, and cleanly removed on uninstall without disturbing pre-existing `PATH` entries.
4. **OS3.4 (`tests/test_install_ps1.py::test_corrupt_git_archive_aborts_before_touching_install_or_path`):** flips one byte in the staged `ragon-git-windows-*.zip` and asserts `install.ps1` exits non-zero with a checksum error while leaving target directories and `PATH` unchanged.
5. **OS3.5 (`ragon-rs/safegit/tests/programs.rs::windows_falls_back_to_bundled_git_and_exports_tool_path_only_when_path_lacks_git`):** asserts that on Windows `safegit` prefers a valid full-path `git.exe` on `PATH`, falls back to `<ragon_root>\git\cmd\git.exe` and appends `<ragon_root>\git\cmd` to child tool `PATH` when `PATH` has none, and ignores relative or working-directory `git.exe` entries. The same order in the Python helper is asserted by `tests/test_windows_bundled_git.py::test_python_git_lookup_prefers_path_then_bundled`, and OS3.7 checks both PowerShell orders with a competing Git on `PATH`.
6. **OS3.6 (`tests/test_windows_bundled_git.py::test_mingit_source_manifest_matches_package_versions_and_gate_refuses_missing_or_mismatched_source_bundle`):** runs `forge/windows/forgejo/stage.sh` and the client/node notice generator against `mingit-sources.json`, asserting `Git-SOURCE.txt` and `forge\SOURCE.txt` match `MINGIT_VERSION`, `binary_sha256`, unpacked `etc/package-versions.txt` SHA-256, `source_bundle_url`, `source_bundle_sha256`, and the three-year offer; and asserts `open_source_gate.py` exits `1` when the staged corresponding-source bundle is absent, its SHA-256 mismatches `Git-SOURCE.txt`, or `etc/package-versions.txt` differs from `mingit-sources.json`. Repeat with a source bundle whose whole digest is current but whose required BusyBox or build-script member is absent, then with a member of the right name and wrong digest. Both must fail before signing.
7. **OS3.7 (`runs/5476.ps1` — clean Windows proof script with `# est_minutes=15`):** on a clean Windows box with `PATH` stripped of any preinstalled Git, exercises **both** `-Role client` and `-Role node` (including fresh-shell PATH resolution after a regular install, unchanged PATH after reopening with `-NoPath`, and direct role-bundle discovery in the current session), verifies Forge prefers its bundle even when a competing Git is on PATH and other consumers prefer PATH, explicitly runs each bundled executable (`%LOCALAPPDATA%\Programs\Ragon\git\cmd\git.exe`, `C:\Program Files\Ragon\current\git\cmd\git.exe`, and `C:\Program Files\Ragon\current\forge\git\cmd\git.exe`), verifies each copy's version and `etc\package-versions.txt` SHA-256 match `notices\Git-SOURCE.txt` and `forge\SOURCE.txt`, asserts `MinGit-LICENSE.txt` is non-empty GPL-2.0 text, and prints `RUN-RESULT issue=5476 result=PASS platform=windows-<arch> head=<sha> needs=clean-install`.

---

## 4. Creative Commons Attribution licence for documentation and website text (#5477)

### 4.1 What exists today

- Root `LICENSE` (lines 1–2) is `GNU AFFERO GENERAL PUBLIC LICENSE Version 3`.
- `README.md` lines 413–418 (`## License`), `mkdocs.yml` line 4 (`copyright:`), and `website/index.html` line 782 state only `AGPL-3.0-or-later` (with third-party brand notices in `website/assets/brands/NOTICE.md`, `README.md` line 392). No file licenses documentation or website prose under Creative Commons.

### 4.2 What is built

1. **Documentation and website text licence file (`docs/LICENSE`, answers 67, 99; §7 OQ1).**
   - Add `docs/LICENSE` (plain text, non-`.md` so MkDocs copies it cleanly to the published docs root without triggering Markdown-page checks in `tests/test_docs_*.py`), containing a 6-line scope header followed by the verbatim Creative Commons Attribution 4.0 International (`CC-BY-4.0`) legal code.
   - **Scope header rules:**
     - **Included under `CC-BY-4.0`:** published user documentation prose, tables, and original diagrams under `docs/` (excluding `docs/dev/`, which holds internal developer architecture notes not published to the MkDocs site) and the website text under `website/`.
     - **Excluded from `CC-BY-4.0`:** all software source code in the repository and code blocks/scripts when extracted and used as software (which remain `AGPL-3.0-or-later` under root `LICENSE`), the names Ragon, Ronome, and Dreamference and company logos/trade dress (`images/`, `website/assets/`, reserved per answer 68), and third-party logos and trademarks listed in `website/assets/brands/NOTICE.md`.
2. **One `README.md` line and matching site footers.**
   - Append one sentence to `README.md` under `## License` (after line 418):
     `The documentation in docs/ (outside docs/dev/) and the website text in website/ are licensed under Creative Commons Attribution 4.0 International (CC BY 4.0); see [docs/LICENSE](docs/LICENSE) (software code, trademarks and third-party brand assets excluded).`
   - Update `mkdocs.yml` line 4 (`copyright:`) and `website/index.html` line 782 so the rendered footers state `code licensed AGPL-3.0-or-later; docs and website text CC BY 4.0` without contradicting `README.md`.
3. **Strict owner publication hold (answers 67, 99).**
   - The branch, commit, and rendered unified diff patch are prepared locally on a private branch and verified by tests, then handed to the coordinator for the owner's review.
   - **Nothing is pushed to a public branch, merged into `main`, or deployed by `.github/workflows/docs.yml` until the owner gives explicit word at publication time** (planned to go out with `0.9.12` on that word). Following repository rules for owner-gated publication steps, engineering closes or hands off with the tested diff and awaits the owner step.

### 4.3 What a user sees

- Once published on the owner's word, readers of `README.md`, `docs/LICENSE`, the documentation footer, and the website footer see clearly that Ragon's software is `AGPL-3.0-or-later` while the documentation and website prose may be reused with attribution under `CC BY 4.0`. Before the owner's word, public users see no change at all.

### 4.4 Defaults and limits

| Item | Value |
| --- | --- |
| Creative Commons licence | `CC-BY-4.0` (Creative Commons Attribution 4.0 International, §7 OQ1) |
| Licence file path | `docs/LICENSE` (referenced from `README.md`, `mkdocs.yml`, and `website/index.html`) |
| `docs/dev/` treatment | Excluded from `CC-BY-4.0`; stays `AGPL-3.0-or-later` with the codebase (§7 OQ1) |
| Public push before owner's word | Forbidden (`0` public commits or workflow runs) |

### 4.5 What happens when a part fails

- Any broken relative link from `README.md` or `docs/` to `docs/LICENSE` fails `tests/test_docs_internal_links.py` (`test_links_anchors_and_pictures_of_the_readme_resolve`).
- Any contradiction between `README.md`, `mkdocs.yml`, `website/index.html`, and `docs/LICENSE` (for example claiming `CC-BY-4.0` covers logos or software code, or omitting the AGPL software statement) fails the licence-consistency test (`OS4.2`).

### 4.6 Numbered tests to write first

1. **OS4.1 (`tests/test_docs_cc_by_license.py::test_docs_license_file_carries_cc_by_4_0_and_scope_exclusions`):** asserts `docs/LICENSE` exists, contains the `CC-BY-4.0` legal text, explicitly includes `docs/` (excluding `docs/dev/`) and `website/` text, and explicitly excludes software code (`AGPL-3.0-or-later`), Ragon/Ronome/Dreamference marks, and third-party brand assets (`website/assets/brands/NOTICE.md`).
2. **OS4.2 (`tests/test_docs_cc_by_license.py::test_readme_mkdocs_and_website_footers_name_agpl_for_code_and_cc_by_for_text`):** asserts `README.md` (`## License`), `mkdocs.yml` (`copyright:`), and `website/index.html` each name both `AGPL-3.0-or-later` for software and `CC BY 4.0` for docs/website text, and that `README.md` links `[docs/LICENSE](docs/LICENSE)`.
3. **OS4.3 (`tests/test_docs_internal_links.py::test_links_anchors_and_pictures_of_the_readme_resolve`):** existing README link verifier passes with the new `docs/LICENSE` link and rejects a missing `docs/LICENSE`.
4. **OS4.4 (`tests/test_docs_cc_by_license.py::test_docs_license_is_plain_text_and_adds_no_duplicate_or_thin_markdown_page`):** asserts `docs/LICENSE` does not end in `.md` and passes `tests/test_docs_pages_not_thin.py` and `tests/test_docs_quality.py` without exceptions.
5. **OS4.5 (`tests/test_docs_cc_by_license.py::test_root_software_license_and_setup_py_stay_agpl_unchanged`):** asserts root `LICENSE` sha256 and `setup.py` `license="AGPL-3.0-or-later"` are completely untouched by the documentation licence change.

---

## 5. Separate-program boundary check between Ragon and the engine (#5565)

### 5.1 What exists today

- `ragon-engine` is tracked only as an unpopulated mode-`160000` gitlink in `.gitmodules` lines 5–7 (`path = ragon-engine`, `url = https://github.com/dreamference/ragon-engine`; [DREAMFERENCE_ARCHITECTURE.md](./DREAMFERENCE_ARCHITECTURE.md) §3.15), and `.github/workflows/build-clients.yml` line 82 explicitly excludes `ragon-engine` from build checkouts. Neither `setup.py`, `CodexBrandedBuilder` (`dreamference/runner/codex_branded_builder.py`), nor any standalone Rust workspace compiles or links files from `ragon-engine/`.
- Ragon starts and reaches `ragon-serve` strictly across an OS process or container boundary ([DREAMFERENCE_INFERENCE.md](./DREAMFERENCE_INFERENCE.md) §1; [DREAMFERENCE_MAC_NODE.md](./DREAMFERENCE_MAC_NODE.md) §5):
  - **Process start & flags:** `dreamference/vllm_server/ragon_serve_launch_builder.py` lines 21–70 (container command line and `--telemetry engine.sock`), `dreamference/hardware/model_matrix_registry.py` lines 612 and 618 (pinned container digests), `install.ps1` lines 1054–1063, and `ragon-rs/supervisor/`.
  - **Three distinct route classes exist in the codebase today:**
    1. **Engine routes forwarded by `ModelGate` or called directly on `ragon-serve` / `SGLang` / `vLLM`:** `ModelGate` (`dreamference/vllm_server/model_gate_service.py` lines 276–300, 4277–4299) allows exact `/v1/` routes (`POST /v1/responses`, `POST /v1/chat/completions`, `POST /v1/completions`, `POST /v1/embeddings`, `GET /v1/models`), the parameterized model-detail prefix family `GET /v1/models/{model_id}` (`path.startswith("/v1/models/")` at line 4279), and `ENGINE_ROUTES` (`GET /health`, `GET /metrics`, `GET /model_info`, `POST /tokenize`, plus SGLang/vLLM compatibility probes `GET /get_model_info`, `GET /get_server_info`, `GET /server_info`, `GET /version`, `GET /ping`); `ModelGate` also makes internal-only adapter calls `POST /load_lora_adapter` and `POST /unload_lora_adapter` (`dreamference/vllm_server/model_gate_adapters.py` lines 196, 250, while refusing inbound `/load_lora_adapter_from_tensors` at line 34); and `ragon-rs/supervisor` calls `GET /v1/models` (`probe.rs` line 10), `POST /v1/responses` (`canary.rs` lines 250–252), `GET /health` (`fleet.rs` line 1612), and `GET /ragon/v1/version` directly on `ragon-serve` (`cli.rs` line 239).
    2. **Gate-local routes never forwarded to the engine:** `ModelGate` terminates `/ragon-gate` (`PROBE_PATH`, line 147), `/ragon/v1/info` (`INFO_PATH`, line 356), `/ragon/v1/version` (`VERSION_PATH`, lines 366, 1605, 1626–1630 — answered from local `node.json`, distinct from supervisor's direct engine `/ragon/v1/version` call), `/ragon/v1/ca.pem` (`CA_PATH`, line 367), `/ragon/v1/install.ps1` (line 387), and `/ragon/v1/*` admin/account endpoints locally without contacting the engine.
    3. **External-backend-only probes:** `ragon-rs/src/lib.rs` lines 2137–2145 sends `GET /props` strictly to external `llama.cpp` servers (`llama_cpp_window`), never to `ragon-serve`.
- No automated check currently verifies that Ragon never links engine code, never includes an engine header or source file, and keeps live forwarding and outbound calls locked to one authoritative interface contract.

### 5.2 What is built

1. **Single authoritative engine interface contract (`ragon-rs/vectors/engine-interface.json`, answer 66).**
   - `ragon-rs/vectors/engine-interface.json` is the single source of truth for the Ragon–engine boundary. The live `ModelGate` proxy loads the contract or verifies its forwarding table equals the `gate_proxy` entries for each backend. A request may reach the backend only when both method and normalized path match an entry for that backend. Preserve trailing slash normalization outside `/v1/` and require a non-empty model id for the parameterized route. Unknown paths and unsupported methods on known paths return 403 with zero upstream traffic. The gate answers `PROBE_PATH` locally. `/server_info` and `/get_server_info` stay refused (403) while adapters are listed:
     - `engine_http_routes`: entries `{method, path_kind: "exact" | "prefix_param", path, callers: ["gate_proxy" | "gate_internal" | "supervisor" | "launcher"], backends: ["ragon-serve" | "sglang" | "vllm"], spec_ref}` covering both exact paths and parameterized prefix families (`GET /v1/models/{model_id}` matching `/v1/models/<non-empty-id>`).
     - `gate_local_routes`: routes terminated inside `ModelGate` (`/ragon-gate`, `/ragon/v1/info`, `/ragon/v1/version`, `/ragon/v1/ca.pem`, `/ragon/v1/install.ps1`, `/ragon/v1/accounts/*`, `/ragon/v1/admin/*`) that must **never** be forwarded to the engine socket.
     - `external_backend_only_routes`: non-`ragon-engine` endpoints (`GET /props` with `backend: "llama.cpp"` and `allowed_callsites: ["ragon-rs/src/lib.rs"]`), forbidden in `ragon-serve` callers and `ModelGate` forwarding.
     - `ipc_channels`: documented local non-HTTP seams (`--telemetry` UNIX/named socket `engine.sock` in `ragon-rs/log/src/telemetry/ipc.rs`, [DREAMFERENCE_OBSERVABILITY.md](./DREAMFERENCE_OBSERVABILITY.md) §2.1; future stage-link socket entries under `#5452` / `#5478` are added in the same commit that lands their spec file on the branch, keeping FlatBuffers link schemas in the private engine repo per answers 19, 48, 58).
   - **In-branch `spec_ref` rule:** every `spec_ref` (`"specs/DREAMFERENCE_<NAME>.md#<heading-slug>"`) must resolve to an existing file and Markdown heading present in `specs/` **on `HEAD`** (never an unmerged external branch ref).
2. **Automated repository and dispatch boundary check (`tests/test_engine_boundary.py`, run in `pytest` and CI).**
   - Inspects the git index, `cargo metadata` across standalone crates and the exported Codex+`ragon-rs` workspace, `ModelGate`'s live route dispatch, and **every** tracked source and build file outside the `ragon-engine` gitlink (`*.rs`, `Cargo.toml`, `*.py`, `setup.py`, `pyproject.toml`, `*.{c,cc,cpp,cxx,h,hpp,cuh,cu}`, `CMakeLists.txt`, `*.cmake`, `Makefile`, `*.{ts,tsx,js,mjs,cjs,json}`, `*.{sh,bash,ps1}`, `.github/workflows/*.yml`), failing on any of:
     1. **Linking or dynamically loading engine code (`engine-link`):** any tracked file inside `ragon-engine/` (which must remain a mode-`160000` gitlink), any `cargo metadata` package or `Cargo.toml` `path`/`git` dependency referencing `ragon-engine`, or any build link directive or native-loader target containing `ragon-engine`, `ragon_engine`, `ragon_serve` or `libragon`. Inspect Rust `libloading`, `dlopen`, `LoadLibrary*`, Python `ctypes` / `cffi` / `ExtensionFileLoader`, Node `process.dlopen` and native `.node` imports as well as linker and build declarations.
     2. **Including engine headers or source (`engine-header-or-source`):** any `#include`, `include!`, `include_str!`, `include_bytes!`, Python/TS import, or build/workflow copy step reading from `ragon-engine/` or including an engine `.h`/`.hpp`/`.cuh`/`.cu`/`.cpp` file.
        - **Path resolution for both checks:** resolve path literals relative to the source file or declared build working directory and normalize separators and dot segments. Resolve literal concatenation (`concat!`, string addition and interpolation of constant values), path joins with constant components (such as `Path / ...`, `os.path.join`, and `path.join`), and references to unambiguous same-file constant assignments, including shell and build variables. Recognize declared repository and source roots such as `CARGO_MANIFEST_DIR`, `CMAKE_CURRENT_SOURCE_DIR` and the workflow workspace as fixed bases. If a checked loader, include, or source-copy operand cannot be resolved by these rules (such as a runtime environment value, function result or ambiguous assignment), fail with `unreadable-path` and the operand's `file:line`.
     3. **Undocumented engine routes or forwarding drift (`undocumented-engine-route`):** any mismatch between `ModelGate`'s live forwarding predicate (`model_gate_service.py` lines 276–300, 4278–4283) and the `gate_proxy` method/path/backend entries of `engine-interface.json`; any gate-local route leaking to the upstream engine; any outbound engine HTTP request across the repository (`dreamference/`, `ragon-rs/`, `desktop/`, `ide/`, `scripts/`, `runs/`) absent from `engine-interface.json` for its caller/backend; or any `external_backend_only_routes` path called outside its declared callsite.

### 5.3 What a user and a developer see

- Users are unaffected at runtime; Ragon continues to work identically against `ragon-serve`, SGLang, vLLM, or external `llama.cpp` endpoints ([DREAMFERENCE_INFERENCE.md](./DREAMFERENCE_INFERENCE.md) §1).
- A developer who adds an undocumented engine route in `ModelGate` or `ragon-rs`, dynamically loads an engine library, reads across the `ragon-engine` gitlink, or points `spec_ref` at a missing heading gets an immediate `pytest tests/test_engine_boundary.py` failure naming `file:line` and the exact violation class.

### 5.4 Defaults and limits

| Seam kind | Authoritative contract in `ragon-rs/vectors/engine-interface.json` v1 |
| --- | --- |
| `ragon-serve` readiness & identity | `GET /v1/models`, `GET /v1/models/{model_id}` (`prefix_param`), `GET /health`, `GET /model_info`, `GET /ragon/v1/version` (`supervisor` direct only; terminated locally on `ModelGate`) |
| Generation, embeddings & tokenization | `POST /v1/responses`, `POST /v1/chat/completions`, `POST /v1/completions`, `POST /v1/embeddings`, `POST /tokenize` |
| SGLang / vLLM compatibility (`gate_proxy`) | `GET /get_model_info`, `GET /get_server_info`, `GET /server_info`, `GET /version`, `GET /ping` |
| External-only backend probes | `GET /props` (`llama.cpp` only in `ragon-rs/src/lib.rs`, forbidden on `ragon-serve` and `gate_proxy`) |
| Adapters (`gate_internal` -> engine only) | `POST /load_lora_adapter`, `POST /unload_lora_adapter` ([DREAMFERENCE_RAGON_ADAPTERS.md](./DREAMFERENCE_RAGON_ADAPTERS.md) §8) |
| Local metrics & telemetry | `GET /metrics`, `--telemetry <socket>` ([DREAMFERENCE_OBSERVABILITY.md](./DREAMFERENCE_OBSERVABILITY.md) §2.1) |
| Cross-repo code linking / headers / source reads | `0` allowed (`ragon-engine` stays an unpopulated mode-`160000` gitlink; answer 66) |

### 5.5 What happens when a part fails

- Any detected link/dlopen directive, header/source inclusion, populated file under `ragon-engine/`, undocumented engine route, `ModelGate` forwarding drift, or broken `HEAD` `spec_ref` fails `tests/test_engine_boundary.py` (`exit 1` in CI and local `pytest`), blocking landing before merge.

### 5.6 Numbered tests to write first

1. **OS5.1 (`tests/test_engine_boundary.py::test_live_repository_and_gate_dispatch_match_engine_interface_contract`):** asserts `ragon-engine` is a mode-`160000` gitlink with zero tracked files inside it, verifies non-empty counts of scanned source/build files and discovered outbound routes (proving the scanner is non-inert), asserts `ModelGate`'s live `ENGINE_PATHS`/`ENGINE_ROUTES`/`/v1/models/{model_id}` forwarding method/path/backend set equals `engine-interface.json`'s `gate_proxy` set 1:1, and verifies every `spec_ref` resolves to a real `specs/*.md` file and heading present on `HEAD`.
2. **OS5.2 (`tests/test_engine_boundary.py::test_refuses_static_build_and_dynamic_linking_of_engine_code`):** runs the scanner on fixtures covering `Cargo.toml` (`path = "../../ragon-engine/..."`), `build.rs` (`cargo:rustc-link-lib=ragon_engine`), Rust `libloading::Library::new`, Python `ctypes.CDLL` and `Path(root) / "ragon-engine" / "libragon.so"`, `CMakeLists.txt` `target_link_libraries`, and Node `process.dlopen`, asserting every case fails with `engine-link` and exact `file:line`.
3. **OS5.3 (`tests/test_engine_boundary.py::test_refuses_engine_header_or_source_inclusion_across_languages_and_build_scripts`):** check Rust include macros, C/C++ includes, Python/TypeScript path reads and shell/workflow source copies. Include split components (`"ragon-" + "engine"`, Rust `concat!`, and shell constant interpolation), same-file constant aliases and rooted joins. Assert engine paths fail with `engine-header-or-source` and exact `file:line`, a loader using a split engine name fails with `engine-link`, a computed safe source path and `ctypes.CDLL("libc.so.6")` pass, and an include/copy and a loader driven by unresolved runtime values fail with `unreadable-path` at each operand.
4. **OS5.4 (`tests/test_engine_boundary.py::test_enforces_route_contract_across_live_gate_forwarding_direct_callers_and_alternate_backends`):** exercises `ModelGate`'s real request dispatch against a mock upstream engine socket plus the static caller scanner: asserts (a) documented exact routes (`POST /v1/responses`, `POST /v1/embeddings`) and parameterized `GET /v1/models/qwen3.8-27b-nvfp4-dflash2` are allowed and forwarded, (b) undocumented paths (`POST /internal/debug_kv`, `GET /v1/secret`, `GET /v1/models/`) and wrong methods on allowed paths (`GET /v1/responses`, `POST /v1/models/<id>`) are rejected by `ModelGate` with zero upstream engine bytes **and** flagged `undocumented-engine-route` in Python/Rust caller fixtures, (c) gate-local `GET /ragon/v1/version` answers locally with zero upstream engine requests while supervisor's direct `GET /ragon/v1/version` passes, and (d) `llama.cpp`-only `GET /props` passes in `ragon-rs/src/lib.rs` and fails if called from `ModelGate` or `ragon-rs/supervisor`.
5. **OS5.5 (`tests/test_engine_boundary.py::test_refuses_interface_entry_pointing_to_missing_in_branch_spec_or_heading`):** asserts validation fails (`exit 1`) both when `spec_ref` names a non-existent heading in an existing spec (`specs/DREAMFERENCE_INFERENCE.md#99-missing`) and when `spec_ref` names a `specs/*.md` file absent from `HEAD`.

---

## 6. Ready-made builds until 1.0: per-tip platform kits, fast test profile and binary-only test installs (#5566)

### 6.1 What exists today

- **Tip builds (`P5`):** `CodexBrandedBuilder` (`dreamference/runner/codex_branded_builder.py` lines 257, 409–457, 1118–1155), `.github/workflows/build-clients.yml` (line 123), `.github/workflows/windows.yml` (lines 79–169), and `.github/workflows/mac-preview.yml` recompile Rust binaries inside jobs even when a branch modifies only Python (`dreamference/`, `tests/`), documentation/specs (`docs/`, `specs/`), or Electron shell files (`desktop/electron/`); `ragon` itself also embeds `desktop/ui/dist` at compile time (`ragon-rs/web/build.rs` lines 31–44).
- **Build profiles (`P6`):** `CodexBrandedBuilder` (`dreamference/runner/codex_branded_builder.py` line 1120), `build-clients.yml` (lines 203, 215, 311, 370, 383, 419, 430, 453), and `windows.yml` (lines 124, 136, 144, 157) run `cargo build --release` and `cargo test --release` for ordinary test runs as well as release candidates. `ragon-code-rs/Cargo.toml` (line 38), `ragon-docs-rs/Cargo.toml` (line 78), and `ragon-web-rs/Cargo.toml` (line 41) define `[profile.release]` only, with no fast test profile.
- **Test-box package installs (`P7`):** `.github/workflows/build-clients.yml` (lines 106–107), `adapter-sign.yml` (line 84), and `windows.yml` (lines 241–244, 1003–1005) use `--only-binary=:all:` on small CI subsets, whereas most test workflows (`.github/workflows/release-dry-run.yml` line 140, `unrun-tests.yml` lines 47, 86, 160, 293, `windows-qa.yml` lines 145, 251, 485, `mac-engine.yml` line 266) and shipped proof scripts (`runs/4922.sh` line 14, `runs/4951.sh` lines 37–38, `runs/4954.sh` line 15, `runs/4955.sh` line 18) run bare `pip install -e ".[dev]"` or bare `npm ci` without refusing source compilation or missing native prebuilds.

### 6.2 What is built

1. **P5 — One prebuilt kit per release-line tip and platform, single producer, no silent consumer rebuild.**
   - For each active line tip (`main`, `next/*`, `release/*`), target platform (`linux-arm64`, `linux-x86_64`, `macos-arm64`, `windows-x86_64`, `windows-arm64`), and profile (`fast-test` for test consumers; `release` for non-native benchmark runs on unchanged tips), **at most one producer** builds Ragon's compiled programs (`ragon`, `codex-code-mode-host`, `ragon-signal` on Linux, `ragon-search`, `ragon-fetch`, `ragon-code`, `ragon-docs`, and `ragon-forge` on Windows) and publishes `ragon-tip-kit-<platform>-<profile>-<full-tip-sha>.tar.zst` (`.zip` on Windows) plus `manifest.json` atomically (`temp -> rename`).
   - `manifest.json` records `tip_sha` (40-hex), `platform`, `profile`, `core_native_tree_hash` (SHA-256 over the git tree entries of `codex`, `codex-patches/`, `ragon-rs/`, `ragon-web-rs/`, `ragon-code-rs/`, `ragon-docs-rs/` (their `rust-toolchain.toml` files included), `forge/windows/`, and `dreamference/runner/codex_branded_builder.py`, which decides how the programs are built), `web_ui_tree_hash` (SHA-256 over `desktop/ui/`, which `ragon-rs/web/build.rs` embeds at compile time per [DREAMFERENCE_RAGON_ASK.md](./DREAMFERENCE_RAGON_ASK.md) §4.1), and per-binary `{name, sha256, size}`.
   - **Eligibility, embedded UI handling, and missing-kit deduplication (`scripts/tip_kit.py`):**
     - **Full hit (`core_native_tree_hash` and `web_ui_tree_hash` both match `<line-tip>`):** Python, test, spec, docs, workflow, and `desktop/electron/`-only branches are kit-eligible and **must** take the prebuilt kit (`tip_kit.py ensure-or-wait --base <line-tip> --head HEAD --platform <platform> --profile <profile>`); they never compile their own fallback copy (§7 OQ6). If the tip kit is not yet published, `ensure-or-wait` acquires a single atomic per-`(tip_sha, platform, profile)` producer lease (CI concurrency group or shared-storage lockfile) so exactly **one** producer builds and publishes the kit while concurrent kit-eligible jobs wait for that publication (or exit `75` to requeue if the job's wait timeout expires).
     - **P5 embedded-page build exception (default for owner confirmation):** when only `web_ui_tree_hash` changed and a job needs to serve the changed embedded page, keep compile-time embedding and build the `ragon` program with the updated assets (`build_web_ui()` + `cargo build --profile fast-test -p codex-cli --bin codex`). Reuse all other kit binaries, with a single producer lease also keyed by `web_ui_tree_hash`. Jobs that do not serve the changed page, including UI-only vitest/typecheck jobs, take the tip kit. This is the only P5 exception for changed content on a branch without native changes.
     - **Native source change (`core_native_tree_hash` changed, or `--force-build`):** prints the changed native path(s) and builds locally with `--profile fast-test` (or `--release` for release/benchmark targets).
   - **Consumer verification before use:** before placing any unpacked binary onto `PATH`, `tip_kit.py` verifies `manifest.tip_sha == <line-tip>`, `manifest.platform == <platform>`, `manifest.profile == <profile>`, every binary's SHA-256 against `manifest.json`, **and** `ragon --version --verbose` profile metadata (`exit 1` on corrupt/tip/platform mismatch; `exit 2` on profile mismatch).
2. **P6 — Fast build profile for tests; release profile reserved for candidates, speed and the coding set.**
   - Define `[profile.fast-test]` (`inherits = "dev"`, `opt-level = 1`, `debug = "line-tables-only"`, `lto = "off"`, `codegen-units = 16`, `incremental = false`) in `ragon-web-rs/Cargo.toml`, `ragon-code-rs/Cargo.toml`, `ragon-docs-rs/Cargo.toml`, standalone `ragon-rs/*` manifests, and injected by `CodexBrandedBuilder` into the exported `codex-rs/Cargo.toml` at build time (never editing `codex/`). Prebuilt `rusty_v8` continues using upstream's `ptrcomp_sandbox_release` archive (`dreamference/runner/codex_branded_builder.py` line 271) so V8 is never compiled from source.
   - **Program kits vs Rust `cargo test` harnesses:** non-Rust jobs take prebuilt `fast-test` program binaries from the tip kit with zero `cargo` calls, subject to the P5 embedded-page build exception in item 1. Rust unit/integration test jobs (`cargo test -p ...`), whose `#[cfg(test)]` harness executables are crate test binaries rather than shipped programs, skip altogether when `core_native_tree_hash` is unchanged on the branch and compile with `cargo test --profile fast-test` (reusing `sccache` and prebuilt `rusty_v8`) when native Rust inputs changed.
   - Full `--release` (`RAGON_BUILD_PROFILE=release`) is strictly reserved for and checked at startup by the real entry points of:
     1. Release and release-candidate packaging (`release-build.yml`, `release.yml`, `release-dry-run.yml`, `scripts/open_source_gate.py`).
     2. Speed, memory, and network measurements (`ragon-admin profile`, release network benchmark gates).
     3. Counted coding-set and Ask-set evaluation runs (`ragon-admin swe-bench run` without `--smoke`, counted quality loops), which inspect `ragon --version --verbose` before starting and abort (`exit 2`) if given a `fast-test` binary.
3. **P7 — Binary-only Python and JavaScript installs on test boxes and guests.**
   - **Python (`scripts/install_test_deps.py python`):** installs **all third-party packages** (including build-backend bootstrap `pip`, `setuptools`, and `wheel` from `requirements/pip-bootstrap.txt` when installing an editable checkout) strictly from prebuilt binary wheels via `pip install --only-binary=:all: --require-hashes --no-deps -r <lockfile>`. Installing Ragon's own pure-Python checkout afterwards with `pip install --no-build-isolation --no-deps -e .` runs the already-installed local `setuptools` backend on Ragon's pure-Python metadata only (zero C/C++/Rust compilation and zero third-party sdist builds).
   - **JavaScript (`scripts/install_test_deps.py npm`):** run `npm ci --ignore-scripts --no-audit --no-fund` (Dependency Audit §10, `#5564`). For each non-optional native addon active on the host `(os, cpu)` (identified by `gypfile`, `binding.gyp` or dependencies on `node-gyp`, `prebuild-install` or `node-pre-gyp`), resolve the prebuilt `.node` file the installed package actually selects, including selections via platform packages. Require the exact Node version pinned for that install to load that file in a child process. An absent binary, wrong architecture, incompatible Node ABI, or load error fails the install before it is marked complete.
   - If any third-party Python wheel or JavaScript native prebuild is missing for `<platform>`, the wrapper removes the partial install stamp and fails immediately (`exit 1`) printing:
     `❌ Source compilation refused on test box (P7): <pypi|npm> package '<name>@<version>' has no prebuilt binary for '<platform>'.`

### 6.3 What a developer and CI runner see

- Python, spec, docs, and Electron-shell branch runs finish setup in seconds by taking `ragon-tip-kit-<platform>-fast-test-<tip_sha>` (waiting on the single producer if first on a new tip, never duplicating the build).
- Rust changes compile and run tests under `fast-test` without LTO overhead, while release packagers and counted benchmarks verify `release` profile metadata before running.
- Any Python sdist-only dependency or npm native addon whose prebuilt `.node` cannot be loaded by the guest’s pinned Node fails immediately by name, version, and platform.

### 6.4 Defaults and limits

| Rule | Default | Scope |
| --- | --- | --- |
| `P5` kit consumption | Mandatory for all kit-eligible jobs (`0` ad-hoc consumer fallback builds; single producer lease + wait / `exit 75` requeue; §7 OQ6) | Disabled (`--force-build`) only for the tip-kit producer itself and final release builds |
| `P5` embedded `desktop/ui/` change | P5 embedded-page build exception (§6.2 item 1, default for owner confirmation) | Branches modifying `desktop/ui/` without `core_native_tree_hash` changes |
| `P6` test profile | `fast-test` (`opt-level = 1`, `lto = "off"`, `debug = "line-tables-only"`) | Tip test kits, test-only `codex build`, and changed-crate `cargo test --profile fast-test` |
| `P6` release profile | `release` (full crate release optimizations, verified via `ragon --version --verbose`) | Release candidates, `ragon-admin profile`, network benchmarks, counted coding & Ask sets |
| `P7` third-party source builds on test boxes/guests | `0` allowed (`--only-binary=:all:` for all third-party wheels; `--ignore-scripts` + pinned-Node `.node` load check for npm) | All CI jobs, build hosts, proof scripts (`runs/`), and throwaway test guests |

### 6.5 What happens when a part fails

- **Tip kit corrupt, mismatched, or still building (`P5`):** SHA-256, `tip_sha`, or `platform` mismatch deletes unpacked files and exits `1`; `profile` mismatch exits `2`; if a kit-eligible consumer's wait budget expires while another host holds the producer lease, `tip_kit.py` exits `75` (requeue) rather than starting a duplicate build.
- **Wrong profile in benchmark or release (`P6`):** release packaging, `ragon-admin profile`, or counted `ragon-admin swe-bench run` given a `fast-test` binary aborts immediately (`exit 2`) before spending GPU or release time, printing `❌ Refusing to run counted measurement or release packaging on a 'fast-test' build of ragon; rebuild with --release.`
- **Missing binary wheel or npm native prebuild (`P7`):** `install_test_deps.py` exits `1` naming `<ecosystem>`, `<name>@<version>`, and `<platform>`.

### 6.6 Numbered tests to write first

1. **OS6.1 (`tests/test_tip_kit.py::test_eligible_change_takes_kit_deduplicates_concurrent_producers_and_requeues_on_timeout`):** asserts (a) commits touching only `dreamference/`, `tests/`, `specs/`, or `desktop/electron/` take the prebuilt tip kit with zero `cargo` calls, (b) spawning three concurrent `ensure-or-wait` processes on an uncached tip invokes the producer callback **exactly once** and delivers the verified kit to all three, and (c) an expired wait lease exits `75` with zero fallback `cargo` invocations.
2. **OS6.2 (`tests/test_tip_kit.py::test_native_and_embedded_ui_changes_trigger_scoped_rebuilds`):** modifies (a) `ragon-rs/`, `codex-patches/`, or the `codex` gitlink (asserting full native rebuild), and (b) `desktop/ui/` alone (asserting non-`ragon` binaries are reused from the tip kit while a job serving the changed page builds `ragon` under `fast-test` and serves the updated embedded UI; a UI-only test job reuses the kit with zero program builds).
3. **OS6.3 (`tests/test_tip_kit.py::test_refuses_corrupt_bytes_or_wrong_tip_platform_or_profile`):** feeds `tip_kit.py` archives with (a) one tampered binary byte, (b) mismatched `tip_sha`, (c) mismatched `platform`, and (d) `fast-test` manifest/binary metadata requested under `--profile release`, asserting unpacked files are deleted and exit codes match (`1` for integrity/tip/platform, `2` for profile).
4. **OS6.4 (`tests/test_build_profiles.py::test_builder_and_cargo_test_runner_use_fast_test_profile_and_prebuilt_v8`):** mocks subprocess execution in `CodexBrandedBuilder` and `CodexTestRunner` (covering both program builds and changed-crate `cargo test` harness builds) and asserts `--profile fast-test` is passed, `[profile.fast-test]` exists in standalone `Cargo.toml` files and the exported Codex workspace (`codex/` untouched), and `RUSTY_V8_PROFILE` stays `ptrcomp_sandbox_release`.
5. **OS6.5 (`tests/test_build_profiles.py::test_real_packager_profiler_and_counted_swe_bench_entrypoints_refuse_fast_test_binary`):** invokes the real release verifier, `ragon-admin profile` CLI dispatch, and counted `ragon-admin swe-bench run` preflight against a stand-in `ragon` executable whose `--version --verbose` reports `profile: fast-test`, asserting each aborts with exit `2` before launching containers/benchmarks and succeeds with a `profile: release` stand-in.
6. **OS6.6 (`tests/test_binary_only_installs.py::test_third_party_sdist_only_package_fails_while_local_pure_python_editable_succeeds`):** runs `install_test_deps.py python` against a local wheelhouse containing (a) only `no_wheel_pkg-0.1.0.tar.gz` (asserting exit `1` naming `no_wheel_pkg@0.1.0` and target platform) and (b) hashed binary bootstrap + runtime wheels followed by `--no-build-isolation --no-deps -e <pure-python-pkg>` (asserting exit `0`).
7. **OS6.7 (`tests/test_binary_only_installs.py::test_npm_wrapper_verifies_native_prebuilds_and_all_workflows_and_run_scripts_use_p7_helpers`):** run the real npm wrapper with the pinned Node. A fixture with a loadable addon passes. A same-architecture addon built for a different Node ABI, an empty platform package, and a source-only `binding.gyp` addon each fail with exit `1` naming `<name>@<version>` and `<platform>`. Verify the test box workflows and proof scripts use the P7 binary-only flags and wrapper.

---

## 7. Open questions for the owner

Each item below records a detail that the 2026-12-29 round left open, together with the default written into §§1–6 above and [DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md](./DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md) §§9–10.

1. **OQ1 (`#5477` — Exact Creative Commons version and `docs/dev/` scope).** Answers 67 and 99 specify "a Creative Commons licence (CC BY)" for `docs/` and the website text without naming the version number or whether unpublished developer notes in `docs/dev/` are included. *Default used in §4:* **CC BY 4.0** (`Creative Commons Attribution 4.0 International`), covering published user documentation in `docs/` (excluding `docs/dev/`, which stays `AGPL-3.0-or-later` with the codebase) and website prose in `website/`, while excluding software code, Ragon/Ronome/Dreamference marks, and third-party brand assets.
2. **OQ2 (`#5470` — Initial allowlist of model-weights licences and current inventory).** Answers 44 and 76 require the release gate to refuse any model checkpoint whose licence is not on an explicit allowed list, while answer 1 listed code-linking licences only. *Default used in §2:* **`Apache-2.0`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, and `CC-BY-4.0`**, pinned in `ragon-rs/vectors/allowed-model-licenses.json`. §2.2 binds each shipped weight file to its exact revision and licence evidence. Any custom or non-standard model licence requires an owner allowlist addition.
3. **OQ3 (`#5476` — `PATH` ordering and current-session fallback on Windows).** *Default used in §3:* Forge uses its own Git first. Other first-party consumers use `PATH` before their role's bundled Git. Normal installs append the client/node bundle to `PATH` for new shells; `-NoPath` leaves `PATH` unchanged, including in new shells.
4. **OQ4 (`#5468`, `#5470`, `#5563` — Scope of the security-fix exception to the 14-day release-age rule).** Answers 6 and 27 exempt reviewed security fixes from the 14-day minimum age rule without naming a major-version rule. *Default used in §§1–2 and Dependency Audit §9:* the weekly report lists every actionable security fix (patch, minor, and major); any **patch or minor** upstream release fixing a published `CVE-*`, `GHSA-*`, `RUSTSEC-*`, or `PYSEC-*` advisory qualifies once a lead reviews the upstream release notes/diff and records it in `release/security-exceptions.json`, while `< 14-day` **major-version** breaking upgrades still go to the owner (`owner_approved: true`).
5. **OQ5 (`#5563` — Weekly advisory scheduler and digest delivery channel).** Answer 27 sets a weekly reading cadence without naming the day/time, host scheduler on the private line, or report destination. *Default used in Dependency Audit §9:* **Mondays at `06:15 UTC`**, run by systemd timer `ragon-weekly-advisory.timer` (`Mon *-*-* 06:15:00 UTC`) on the private coordinator/build line (writing `advisory-report-<YYYY-MM-DD>.{json,md}` to the coordinator reports folder and summarizing actionable/incomplete items in `coord-inbox` and the evening owner digest) and by `.github/workflows/weekly-advisory-review.yml` (`cron: '15 6 * * 1'` + `workflow_dispatch`, 90-day workflow artifact) once landed on `main`.
6. **OQ6 (`#5566` — Missing tip-kit behaviour and embedded `desktop/ui/` changes under `P5`).** *Default used in §6:* concurrent kit consumers share one producer lease and wait or exit `75` to requeue. The P5 embedded-page build exception in §6.2 item 1 is the proposed default for owner confirmation.
7. **OQ7 (`#5468` — What a new major version is below 1.0).** *Default used in §1:* for a `0.x` version a change of the minor number is a new major version and loses grandfathering.
8. **OQ8 (`#5564` — Python versions the hashed lockfiles serve).** `setup.py` allows `>=3.11`. *Default used in Dependency Audit §10:* CPython `3.11`, `3.12` and `3.13`; an installer on another version stops and says so.
9. **OQ9 (`#5476` — Address in the written source offer).** *Default used in §3:* `opensource@dreamference.ai`, created by the owner before the first release that ships Git; the release gate refuses a `Git-SOURCE.txt` without it.

---

## 8. Verbatim record of the 2026-12-29 open-source round, corrections and prebuilt rulings

The full text of the owner's 100 answers (`2026-12-29` from `22:35Z`), the `23:01Z` corrections, and the `23:09Z` prebuilt-until-1.0 rulings (`P1`–`P10`) is preserved word-for-word below, with bracketed `[Note / Superseded: ...]` markers wherever a later ruling modified or replaced an earlier answer (newest wins).

### 8.1 Answers 1 to 60 (2026-12-29 from 22:35Z)

1. Licences linked into shipped programs: permissive only (MIT, BSD, Apache-2.0, ISC, Zlib, Unicode). Copyleft never linked or copied; may run as a separate program or be read. *[Tightened by answers 41 and 62 and the 23:01Z Forgejo correction: nothing copyleft from others ships in an install even as a separate program, except bundled Git on Windows and separate-program Forgejo.]*
2. A LEAD may add a dependency under written rules checked by a program; listed to the owner in the evening. Outside the rules: to the owner.
3. Take for plumbing; build what makes Ragon different (supervisor safety rules, engine link data path, gate account logic).
4. Exact versions with hashes in lockfiles; container images by digest; updates only by a reviewed change.
5. A library that can phone home: only if that code is COMPILED OUT, proven by the egress audit.
6. A dependency release must be at least 14 days old, except security fixes (advisory read).
7. A private mirror of every pinned source and crate; builds work offline. *[Superseded until after 1.0 by P1 (23:09Z): 1.0 ships prebuilt third-party packages; source builds and the private mirror (#5472) come after 1.0.]*
8. Bill of materials generated by the build, shipped with the release, licence texts included; a program refuses an unlisted or disallowed entry.
9. HTTP stack: hyper + axum + tower, if the reading job confirms.
10. TLS: rustls, one crypto provider on all systems.
11. Crypto provider: aws-lc-rs if it builds cleanly on all targets, else ring.
12. Each node makes its own key and certificate at install; pairing pins them; no authority. *[Superseded for clusters with a primary by architecture ruling FD-c (2026-12-29T23:52Z, [DREAMFERENCE_FRONTDOOR.md](./DREAMFERENCE_FRONTDOOR.md) §2.2 R12–R13): the primary's certificate authority issues node certificates; answer 12 applies only where there is no primary (a client pairing with a standalone site).]*
13. Pairing by short code: a password-authenticated key exchange from a maintained library (SPAKE2 or similar).
14. Discovery: a pure-Rust mDNS library inside the service, same on all systems.
15. Service install: our own thin layer over each system's tool, a small library where it helps (Windows service plumbing).
16. Supervisor process handling: ours, on tokio, with each system's own limits.
17. Model sync: BLAKE3 verified streaming as a library, our own small protocol over the front port (not iroh whole).
18. A model file is named by SHA-256; BLAKE3 inside for chunks.
19. Engine link header: FlatBuffers, schema in the engine repository, C++ and Rust generated.
20. RDMA on DGX Spark pairs: UCX, if the check confirms NVIDIA supports it there.
21. RDMA: identity by mutual TLS on the control channel; tensors on the measured direct cable unencrypted.
22. Thunderbolt between Macs: plain TCP over the bridge first, measure, decide after.
23. Other split-model projects: read and measure against; copy only permissive code, with credit.
24. Fault-injection tests with an existing tool, test set only, never shipped.
25. Fixes go back upstream NOW, as they come up. *[Posted strictly via the owner human-task workflow of 29/30/33.]*
26. A change we cannot wait for: a small numbered patch applied at build (as for Codex), upstream source untouched and pinned.
27. Security advisories: WEEKLY, by a job reading release notes (not the daily program check).
28. Unmaintained dependency: not taken new; existing ones get a replacement plan within one release.
29/30/33. EVERYTHING upstream (bug reports and patches) is posted BY THE OWNER as human tasks; the coordinator prepares each with the full text. (Replaces the standing yes of answer 30.)
31. Contributor agreements: each is a human task; no patch there until the owner signed.
32. Security holes in others' projects: reported privately through the project's security contact by the owner, never a public issue; our own exposure fixed or worked around quietly first.
34. Third-party container images: mirrored into our own registry, pinned by digest, rebuilt from source where we can. *[Mirror and source-rebuild parts superseded until after 1.0 by P1 (23:09Z), tracked in #5472; digest pinning stays in force now per answer 4.]*
35. No Docker on Mac and Windows: sidecars run natively as children where they can; otherwise the feature needs a Linux node, said plainly.
36. Web search: REPLACE SearXNG with our own small fetcher behind the search backend seam (no AGPL program in the install). *[Modified by 23:01Z correction 36/37 and P8: reuses the clean Rust search service already ruled 2026-12-15 (`ragon-rs/search-service`, Windows first); see §8.3 and §1.2 items 3–4 (#5473).]*
37. SearXNG's replacement: 0.9.14 with the sidecar step, behind the existing seam, shipped only when it scores no worse on the Ask set.
38. Forge: SWITCH to a permissively licensed forge (Gitea, MIT) instead of Forgejo (GPL). *[Replaced by 23:01Z correction 38/43: Gitea dropped; Forgejo stays as a separate program and the second named copyleft exception beside Windows Git; #5474 closed.]*
39. Overlay: keep NetBird (BSD), its client a child of the service.
40. Copied code lives in a third_party folder with licence and origin, never mixed into our files.
41. RULE: NOTHING COPYLEFT SHIPS IN A RAGON INSTALL, even as a separate program (tightens answer 1). OS components the user's system already has are not counted. *[Clarified by answer 62 (applies to third-party copyleft; Ragon's own code stays AGPL) and modified by 23:01Z correction 38/43 (Forgejo stays as the second named exception beside Windows Git).]*
42/45. Git is the ONE NAMED EXCEPTION: bundled on Windows, with its source offer and licence text in the install. *[Joined by separate-program Forgejo as the second named exception per 23:01Z correction 38/43.]*
43. Forgejo -> Gitea in 0.9.14 with the forge step; existing nodes migrated with their repositories and a way back; a job proves the migration on a copy first. *[Replaced and voided by 23:01Z correction 38/43; #5474 closed.]*
44. Voice and image sidecars: permissive code only; MODEL licences checked and listed in the bill, a program refuses one not on the allowed list.
46. The ENGINE keeps its own dependency list and rules (the engine team decides).
47. C++ libraries: pinned sources built with the engine from the private mirror; no system packages. *[Superseded until after 1.0 by P1 and P4 (23:09Z): engine uses prebuilt vendor and system packages wherever speed is measured equal, building from source only where it measurably matters.]*
48. Rust owns identity and the control channel; the C++ engine gets an already-authenticated data socket (or the RDMA endpoint after the control channel agreed).
49. Three rules bind everyone, the engine too: no telemetry, permissive-only linking, pinned; the engine decides the rest.
50. ragon-admin's Python: hashed lockfile, mirror, bill, and a cap (ratchet) on the count. *[Mirror part deferred until after 1.0 by P1; hashed lockfile, BOM feed, and count ratchet in 0.9.13 (#5564).]*
51. What needs admin rights moves into the service's Rust over time; Python stays a client of it.
52. JavaScript: lockfile with hashes, mirror, licence check, install scripts off, ratchet on the count. *[Mirror part deferred until after 1.0 by P1; hashed lockfiles, licence check, `--ignore-scripts`, and count ratchet in 0.9.13 (#5564).]*
53. Codex base: keep following upstream as a small patch set.
54. A new Codex release is taken within one of our releases, after the egress audit and the coding set show no drop.
55. Node-to-node borrows Codex's remote-session messages where they fit; our own only for jobs, sync, pairing.
56. Other agents' code: read and measure; permissive pieces only when clearly better, with credit.
57. Ragon's own licence: a discussion round NOW (questions 61 on).
58. Engine link schema and description: ALL PRIVATE.
59. An "open source we use" page in the docs, generated from the bill.
60. Sponsoring: not now; revisit after 1.0.

### 8.2 Answers 61 to 100: Ragon's own licence, engine opening and service choices

61. Keep the AGPL for now; decide at 1.0 with the launch.
62. Rule 41 means: nothing copyleft FROM OTHERS; we ship our own AGPL code plus permissive parts only (git on Windows the one exception). *[Forgejo added as the second named separate-program exception by 23:01Z correction 38/43.]*
63. Ronome: Apache-2.0.
64. Outside contributions after 1.0: a contributor agreement from the first day.
65. THE ENGINE IS OPENED AT 1.0. (Until then private, answer 58 included.) *[Modified by answer 72: engine opening is not a 1.0 gate; it opens some weeks after 1.0 (#5475).]*
66. Engine and Ragon stay separate programs talking over the documented local API only, checked by a program.
67. Docs and website text: a Creative Commons licence (CC BY) NOW. (A public change: the coordinator prepares it; it goes out on the owner's word at that moment.)
68. A short naming policy at 1.0: code is open, the names Ragon and Ronome are the company's; registering marks is the owner's paid step.
69. The engine opens under the AGPL, like Ragon today.
70. The engine is published with its FULL HISTORY, after a cleaning pass.
71. Ticked as needed before opening: the quiet security faults fixed. (Not ticked: vendor terms, borrowed-code credit, clean-machine build; see 73, 75.)
72. Engine opening is NOT a 1.0 gate: it opens some weeks after 1.0.
73. Owner: "Forget amd do not bring it up" -> the AMD kit question is not raised again by the coordinator. (The standing rule 'AMD ADLX kit sources into no public repository' is not withdrawn by this; the cleaning rules keep it without asking.)
74. Cleaning pass over the engine's history: by a re-runnable program, rules written first, two families check; started in 0.9.14; publishes nothing.
75. Apache-2.0 borrowed code stays inside the AGPL engine with its notices; a job lists every borrowed piece; other licences are named to the owner.
76. Model weights: licence named at download and in the bill; the installer shows it before fetching.
77. The dependency gate (the program enforcing these rules) runs ONLY AT RELEASE TIME (not in the suite or the landing check).
78. No audit of what already ships; the rules apply to NEW dependencies from now on.
79. A violation found in released code: fixed in the next release, told to the owner the same evening, public note only if a licence requires it (the owner words and sends it).
80. The private mirror lives in our private container registry and package storage on GitHub. *[Deferred until after 1.0 by P1 (#5472).]*
81. Before the mirror would pass the plan's included quota: stop and file a human task with the numbers.
82. No number cap on new dependencies; each earns its place in the spec's dependency table.
83. Install size: no budget (it does not matter next to the model).
84. Build time: accepted; compile cache and the shared build cache (human task 19).
85. Supervisor design borrows ideas that fit (restart policies and backoff from supervision trees, ready/alive checks from probes); no code taken.
86. Front port rules: a small declarative file checked by our code, like policy.json.
87. Metrics: local counters in a standard text format on the loopback port, never sent anywhere; benchmark kits keep them with the results.
88. Tracing: a request id carried everywhere and written to local logs; no tracing system. *[Reverted and superseded on 2026-12-30T01:03Z by owner ruling on #162 ([DREAMFERENCE_OBSERVABILITY.md](./DREAMFERENCE_OBSERVABILITY.md) §2 O1–O2): full logs, metrics, and traces in #162 stand.]*
89. Storage in the service: SQLite, one file owned by the service.
90. Secrets of the service: files readable only by the service account, encrypted with a key from the system's store where one exists.
91. Configuration: TOML, the same 4-tier resolution.
92. CLI: MIRROR systemctl's verbs exactly on all systems.
93. System tests on the throwaway guests we already run, driven by our run scripts.
94. Fuzzing: NOT before 1.0.
95. Conformance tests: private until 1.0, then public with the API docs.
96. Network benchmarks: a small fixed set each release, read against the last, with a hold rule.
97. One spec in specs/ (private branch) from this round, reviewed by the other family.
98. The bill and the "open source we use" page first appear with 0.9.13.
99. Docs under CC BY: the coordinator prepares the change and shows the diff; it goes out with 0.9.12 on the owner's word.
100. PRIORITY: none of this slows 0.9.12 or the quality gap; rules first (new dependencies from now), building in order (replacements, mirror, engine cleaning in 0.9.14; service spec in 0.9.13 uses the chosen libraries). *[Mirror moved after 1.0 by P1.]*

### 8.3 Corrections after the round (2026-12-29T23:01Z)

- **36/37 SearXNG:** already ruled 12-15 (clean Rust search service, Windows first); tonight adds only: SearXNG leaves the Linux and Mac install in 0.9.14 when the Rust service scores no worse there (`#5473`). *[Confirmed by P8 (23:09Z) and enforced in §1.2 items 3–4: SearXNG is permitted on Linux/macOS in 0.9.12–0.9.13 only and unconditionally refused by the release gate on Windows in every release and on all targets from 0.9.14 onward; Ask-set parity of `ragon-rs/search-service` gates shipping 0.9.14 under #5473 rather than permitting SearXNG in 0.9.14.]*
- **38/43 Forge:** REPLACED by the owner: *"Lets drop gitea and go back to the previous forge on windows plan. Forge can stay a separate program."* Forgejo stays (12-15 plan), a separate program, the SECOND named copyleft exception beside git (answers 41/62 keep standing otherwise). `#5474` closed.

### 8.4 Prebuilt until 1.0 (2026-12-29T23:09Z; owner: "Lets use prebuild as much as possible until we get to 1.0 to speed up development")

- **P1.** 1.0 ITSELF ships prebuilt third-party packages; source builds and the mirror come AFTER 1.0 (replaces 'mirror in 0.9.14' and answers 7, 34, 47 until then).
- **P2.** Standard sources: official registries, vendors, projects' own releases AND well-known community builders.
- **P3.** A blocking bug in a prebuilt package: work around in our code first; patch-and-build only if no workaround in a day; upstream report as a human task.
- **P4.** Engine: vendor and system packages prebuilt wherever speed is measured equal; from source only where it measurably matters.
- **P5.** Our own programs: each line's tip built ONCE per platform; jobs that change no Rust or C++ take that prebuilt kit (named by the tip's hash). *[The P5 embedded-page build exception in §6.2 item 1 is the proposed default for owner confirmation.]*
- **P6.** A fast build profile for tests; the release profile only for candidates, speed measurements and the coding set.
- **P7.** Python and JavaScript on test boxes and guests: binary packages only; an install that would compile fails and is reported.
- **P8.** SearXNG: tonight's ruling stays (the Rust service replaces it in 0.9.14). *[Enforced in §1.2 items 3–4; see §8.3 (36/37).]*
- **P9.** Windows and Mac sidecars (voice, image search): we KEEP BUILDING them ourselves (12-15 plan).
- **P10.** Community builders: a short named list kept by a lead, pinned by hash, never for anything that handles keys, sign-in or the network door; changes shown in the evening.
