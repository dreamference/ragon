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
2. **Permissive-only linking and copying (answers 1, 23, 40, 44, 56).** Code linked into or copied into any shipped Ragon program, sidecar binary (voice, image search, search service), desktop app, or `ragon-engine` binary must carry a permissive licence from the allowed set: `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `0BSD`, `Apache-2.0`, `ISC`, `Zlib`, `Unicode-3.0`, or `Unicode-DFS-2016`. Any copied third-party source file lives under `third_party/<component>/` with its verbatim `LICENSE` file and an `ORIGIN.toml` recording upstream URL, pinned commit or version, and SPDX licence — never mixed into Ragon's own source files.
3. **No third-party copyleft in an install, with two named exceptions (answers 41, 42/45, 62; 23:01Z corrections).** Nothing copyleft from third parties ships in a Ragon install, even as a separate program, except:
   - **Exception 1:** bundled **Git** (MinGit busybox, `GPL-2.0-only`) on Windows, with its installed licence text and matching source offer (§3, `#5476`).
   - **Exception 2:** **Forgejo** (`GPL-3.0-or-later` / `MIT`, `#5474` closed), shipped and run strictly as a separate program ([DREAMFERENCE_RAGON_FORGEJO.md](./DREAMFERENCE_RAGON_FORGEJO.md) §0; `forge/windows/README.md` lines 1–33).
   Preinstalled operating-system components are not counted. SearXNG (`AGPL-3.0`) is grandfathered on Linux and macOS for 0.9.12–0.9.13 and leaves the install in 0.9.14 once `ragon-rs/search-service` scores no worse on the Ask set (`#5473`, [DREAMFERENCE_RELEASE_1.0_SCOPE.md](./DREAMFERENCE_RELEASE_1.0_SCOPE.md) §8.1).
4. **New-dependency admission from 2026-12-29 onward (answers 2, 4, 5, 6, 24, 28, 77, 78, 82).** Dependencies already shipping on `2026-12-29` are recorded in `release/dependency-baseline-2026-12-29.json` and grandfathered (no retroactive audit of already-shipped packages). Every dependency added after `2026-12-29` must satisfy all of the following, checked by the release-time dependency gate (§2):
   - **Lead authority and justification:** a lead may add a dependency that passes every programmatic rule, reported in the evening summary to the owner, provided the dependency is justified in a row of its feature specification's dependency table (no numeric cap on new Rust dependencies; Python and JavaScript package counts are ratcheted downward in [DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md](./DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md) §10, `#5564`). Anything outside these rules goes to the owner before landing.
   - **Exact pins and hashes:** exact version with cryptographic hash in its lockfile; container images pinned by `@sha256:` digest; updates only by reviewed change.
   - **14-day minimum release age:** the upstream release timestamp of a newly added or bumped package version must be at least `14 days` older than the build timestamp, unless listed in `release/security-exceptions.json` with a reviewed security advisory ID (`CVE-*`, `GHSA-*`, `RUSTSEC-*`, `PYSEC-*`) from the weekly advisory review ([DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md](./DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md) §9, `#5563`; see §7 OQ4).
   - **No phone-home code:** a library containing telemetry or update-check code is permitted only when that code path is compiled out at build time (feature flags or `cfg`) and `ragon-admin audit egress` proves zero unexpected network or DNS activity ([DREAMFERENCE_RAGON_EGRESS.md](./DREAMFERENCE_RAGON_EGRESS.md) §§1, 3).
   - **Maintenance:** no unmaintained dependency may be added; any existing dependency flagged unmaintained by the weekly review gets a written replacement plan within one Ragon release.
   - **Test-only fault injection:** third-party fault-injection tools may be used in `[dev-dependencies]` / test suites only and must never be linked into or shipped in release artifacts.
5. **Upstream patches, Codex cadence and owner-only upstream communications (answers 25, 26, 29/30/33, 31, 32, 53, 54).**
   - Urgent upstream changes we cannot wait for are applied at build time as small numbered patches onto untouched pinned upstream source.
   - Each new upstream Codex release is adopted within one Ragon release, landing only after `ragon-admin audit egress` and the paired coding benchmark set show no regression ([DREAMFERENCE_RAGON_CODEX.md](./DREAMFERENCE_RAGON_CODEX.md) §6).
   - Every upstream bug report, patch submission, contributor agreement signature, or private vulnerability disclosure is prepared in full by the coordinator and posted solely by the owner as a human task; local exposure to a third-party vulnerability is fixed or worked around quietly first.
6. **Prebuilt packages until 1.0 (`P1`–`P4`, `P8`–`P10`; `P5`–`P7` in §6).**
   - **Prebuilt through 1.0 (`P1`):** release `1.0` itself ships prebuilt third-party packages; full source builds and the private mirror (`#5472`, hosted inside GitHub package storage and our private container registry within the plan's included quota, answers 7, 34, 47, 80, 81) are deferred until after `1.0`.
   - **Allowed prebuilt sources (`P2`, `P10`):** official registries (`crates.io`, `PyPI`, `npm`), hardware and OS vendors, upstream projects' official GitHub/project releases, and a short named allowlist of community builders in `release/community-builders.toml`. Every community-builder artifact is pinned by SHA-256 hash, kept by a lead with changes shown in the evening summary, and **forbidden** for any component that handles cryptographic keys, authentication/sign-in, or the network front door ([DREAMFERENCE_FRONTDOOR.md](./DREAMFERENCE_FRONTDOOR.md)).
   - **Blocking bug in a prebuilt package (`P3`):** work around in Ragon code first; switch to patch-and-build only if no workaround is found within 24 hours, filing an owner human task for the upstream report.
   - **Sidecars (`P9`):** Windows and macOS native voice and image-search sidecars continue to be built by us ([DREAMFERENCE_RAGON_NODE_SIDECARS.md](./DREAMFERENCE_RAGON_NODE_SIDECARS.md) §§0, 3).
7. **Engine rules and post-1.0 opening (answers 46, 48, 49, 58, 65, 66, 69–75; `P4`).**
   - `ragon-engine` maintains its own dependency list under three binding company-wide rules: **no telemetry**, **permissive-only linking**, and **exact pins**.
   - Until after `1.0`, the engine uses prebuilt vendor and system packages wherever benchmark speed is measured equal, building a dependency from source only for a measured speed gain (`P4`).
   - Ragon and `ragon-engine` remain separate programs communicating exclusively over the documented local interface (§5, `#5565`); Rust owns peer identity and the TLS control channel, handing an authenticated socket or agreed RDMA endpoint to C++ (answer 48; engine link schema stays strictly private until engine opening, answer 58).
   - `ragon-engine` opens some weeks after `1.0` (not a `1.0` release gate) under `AGPL-3.0-or-later` with its cleaned full history, Apache-2.0 notices preserved, non-publishable vendor kit material excluded, and quiet security fixes completed first (`#5475`).
8. **Incident response (answer 79).** A licence violation discovered in released code is fixed in the next release and reported to the owner the same evening; any public notice required by a licence is worded and sent solely by the owner.

### 1.3 What a user and a developer see

- End users see open-source notices in the install tree, model weight licences before downloads, and the generated documentation page (§2), with zero runtime dependency-gate overhead.
- Developers adding a post-`2026-12-29` dependency add its row (name, version, licence, purpose) to the relevant `specs/DREAMFERENCE_*.md` dependency table and lockfile; `release/community-builders.toml` and `release/security-exceptions.json` hold the two explicit lead-reviewed exception lists.

### 1.4 Defaults and limits

| Parameter | Value |
| --- | --- |
| Grandfathering baseline date | `2026-12-29` (`release/dependency-baseline-2026-12-29.json`) |
| Minimum age of new/bumped dependency release | `14 days` (`1,209,600` seconds) before build timestamp |
| Age-rule exception | Reviewed security advisory (`CVE-*`, `GHSA-*`, `RUSTSEC-*`, `PYSEC-*`) in `release/security-exceptions.json` (§7 OQ4) |
| Allowed linked/copied code licences | `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `0BSD`, `Apache-2.0`, `ISC`, `Zlib`, `Unicode-3.0`, `Unicode-DFS-2016` |
| Named third-party copyleft exceptions | Windows bundled Git (`GPL-2.0-only`, §3) and separate-program Forgejo (`GPL-3.0-or-later`, [DREAMFERENCE_RAGON_FORGEJO.md](./DREAMFERENCE_RAGON_FORGEJO.md)) |
| Numeric cap on new Rust dependencies | None (each requires a spec dependency-table row); Python and JS counts ratcheted downward ([DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md](./DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md) §10) |
| Prebuilt-workaround window before patch-and-build | `24 hours` (`P3`) |
| Community builders on keys, sign-in, or front door | Forbidden (`0` allowed, `P10`) |
| Gate execution point | Release workflows only (`release-build.yml`, `release.yml`, `release-dry-run.yml`), never `pytest` or PR landing checks (answer 77) |

### 1.5 What happens when a part fails

- A newly added dependency that violates licence, hash, 14-day age, unmaintained status, fault-injection shipping, `third_party/` layout, spec-table citation, or `P10` community-builder scope causes the release-time dependency gate (§2) to exit non-zero (`exit 1`) naming the package, version, rule ID, and remediation.
- If a library with compiled-out telemetry leaves any residual socket or DNS lookup enabled, `ragon-admin audit egress` fails the build (`exit 1`, [DREAMFERENCE_RAGON_EGRESS.md](./DREAMFERENCE_RAGON_EGRESS.md) §3).

### 1.6 Numbered tests to write first

1. **OS1.1 (`tests/test_open_source_policy.py::test_round_record_covers_all_answers_corrections_and_prebuilt_rulings`):** parses §8 of this specification and asserts that answers `1`–`100`, the `23:01Z` SearXNG and Forgejo corrections, and `P1`–`P10` are all present and that superseded answers (`7`, `12`, `30`, `34`, `36`, `38`, `43`, `47`, `65`, `88`) carry explicit supersession markers.
2. **OS1.2 (`tests/test_open_source_gate.py::test_new_copyleft_linked_or_bundled_dependency_is_refused`):** feeds a synthetic post-baseline dependency carrying `GPL-3.0-only` or `LGPL-2.1-only` into the gate and asserts exit `1` naming the disallowed licence, while grandfathered baseline entries and the two named exceptions (`git` on Windows, separate-program `forgejo`) pass.
3. **OS1.3 (`tests/test_open_source_gate.py::test_new_dependency_younger_than_14_days_requires_reviewed_advisory`):** asserts that a newly added dependency published `13` days before the build timestamp is refused (`exit 1`), passes when listed in `release/security-exceptions.json` with a valid advisory ID and review date, and passes without an exception at `14` days.
4. **OS1.4 (`tests/test_open_source_gate.py::test_unmaintained_new_dependency_is_refused`):** asserts that adding a package flagged `unmaintained` in the advisory snapshot fails the gate (`exit 1`), while an existing baseline unmaintained package fails only if more than one minor release has passed without a recorded replacement plan entry.
5. **OS1.5 (`tests/test_open_source_gate.py::test_fault_injection_package_in_release_graph_is_refused`):** asserts that a fault-injection crate or package (such as `fail` or `chaos-*`) is accepted in dev/test-only dependencies and refused (`exit 1`) when reachable from any release binary's non-dev dependency graph.
6. **OS1.6 (`tests/test_open_source_gate.py::test_new_rust_dependency_requires_spec_dependency_table_row`):** asserts that adding a post-baseline direct Rust crate without a matching row in a `specs/DREAMFERENCE_*.md` dependency table fails the gate (`exit 1`), and succeeds with no numeric count failure once the table row is present.
7. **OS1.7 (`tests/test_open_source_gate.py::test_community_builder_artifact_refused_without_hash_or_on_security_boundary`):** asserts that `release/community-builders.toml` entries lacking a SHA-256 hash or mapped to packages tagged `keys`, `auth`, or `frontdoor` fail validation (`exit 1`).
8. **OS1.8 (`tests/test_open_source_gate.py::test_third_party_folder_requires_license_and_origin`):** asserts that a directory under `third_party/` missing `LICENSE` or `ORIGIN.toml` (with `url`, `version_or_commit`, and `spdx_license`) fails the gate (`exit 1`).

---

## 2. Per-platform bill of materials, release dependency gate and generated open-source docs page (#5470)

### 2.1 What exists today

- `.github/workflows/release.yml` and `.github/workflows/release-build.yml` build platform archives, `.deb`, `.dmg`, Windows installers, and a signed `SHA256SUMS` ([DREAMFERENCE_RELEASE_SIGNING.md](./DREAMFERENCE_RELEASE_SIGNING.md)), without generating a bill of materials or running a release-time licence gate.
- Partial notice handling exists in four separate places: `ragon-rs/node-package/src/lib.rs` line 15 stages `notices/...` into `current\notices` on Windows/macOS nodes (`install.ps1` line 995), `setup.py` line 31 packages `dreamference/accounts/data/common_passwords.LICENSE.txt`, `scripts/build_desk_bundle.py` line 490 collects desk bundle licences, and `forge/windows/forgejo/stage.sh` lines 81–95 writes `forge\LICENSES\` and `forge\SOURCE.txt`.
- `ModelSpec` (`dreamference/hardware/model_spec.py` line 16) has no `license` attribute today, and neither `ModelDownloader.download_model()` (`dreamference/hardware/model_downloader.py` lines 243, 623) nor `install.sh` (line 734) nor `install.ps1` (line 1054) displays the model weights' licence before fetching weights.
- `mkdocs.yml` lines 80–205 and `docs/reference/` contain no generated "Open source we use" page.

### 2.2 What is built

1. **Per-platform bill of materials (`bom-<target>.json`, answers 8, 44, 76, 98).**
   - At release build time, `scripts/generate_bom.py` produces one JSON bill of materials per release platform target: `linux-arm64`, `linux-x86_64`, `macos-arm64`, `macos-x86_64`, `windows-x86_64`, and `windows-arm64`.
   - Each `bom-<target>.json` is published as a release asset listed in the signed `SHA256SUMS` and installed locally inside the platform's notices directory (`~/.local/share/dreamference/ragon/notices/bom.json` or `/usr/local/lib/ragon/notices/bom.json` on Unix; `%LOCALAPPDATA%\Programs\Ragon\notices\bom.json` on Windows client; `C:\Program Files\Ragon\current\notices\bom.json` on Windows node).
   - Schema fields per entry in `entries[]`:
     - `name` (`str`), `ecosystem` (`"cargo" | "pypi" | "npm" | "sidecar" | "third_party" | "container" | "exception" | "model"`), `version` (`str`), `hash` (`sha256:<hex>` or `sha512:<base64>`), `spdx_license` (`str`), `kind` (`"linked" | "copied" | "separate_program" | "weights"`), `origin_url` (`str`), `license_file` (relative path under `notices/`), and optional `published_at` (ISO-8601 UTC), `advisory_exception` (`str`), `source_offer_file` (relative path under `notices/`, required when `kind == "separate_program"` and copyleft).
   - Inputs collected per target:
     - Rust (`cargo metadata` over standalone lockfiles `ragon-web-rs/Cargo.lock`, `ragon-code-rs/Cargo.lock`, `ragon-docs-rs/Cargo.lock`, and the target's exported Codex+`ragon-rs` lockfile, filtered to non-dev packages reachable on `<target>`).
     - Python (when `<target>` ships `ragon-admin`: `requirements/ragon-admin-<target>.txt` from [DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md](./DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md) §10).
     - JavaScript (runtime packages bundled into `ragon web` / `desktop/ui`, `desktop/electron` packaged app dependencies excluding Forge-only build tools, `dreamference/cli/code_index_pins/package-lock.json`, `ragon-rs/desk-env/pins/package-lock.json`, and `ide/vscode` runtime bundle).
     - Sidecars, `third_party/`, and named exceptions (voice, image search, PDFium/ONNX Runtime from `dreamference/runner/docs_index_setup.py`, NetBird client, Forgejo, and on Windows bundled MinGit).
     - Model weights (all main, drafter, sparse-head, advisor, voice, image-search, and `ragon-docs` embedding checkpoints qualified for `<target>`).
2. **Installed licence texts (answer 8).**
   - Every shipped package's upstream licence text (and `NOTICE` file where Apache-2.0 supplies one) is written into `<install>/notices/` (deduplicated by content SHA-256 into `notices/texts/<spdx>-<short-sha>.txt` plus `notices/INDEX.txt` mapping each `(ecosystem, name, version)` to its text file, alongside dedicated top-level files for copyleft exceptions such as `MinGit-LICENSE.txt` and `Git-SOURCE.txt`).
3. **Release-time dependency gate (`scripts/open_source_gate.py`, answers 1, 6, 8, 40, 41, 44, 76, 77, 78).**
   - Invoked strictly in release workflows (`.github/workflows/release-build.yml`, `.github/workflows/release.yml`, and `.github/workflows/release-dry-run.yml`), never inside `pytest` or PR landing checks.
   - Verifies every `bom-<target>.json` against the built install staging tree and `release/dependency-baseline-2026-12-29.json`:
     - Refuses any binary, wheel, archive entry, `third_party/` directory, sidecar, or model in the staging tree that is missing from `bom-<target>.json`, lacks a hash or SPDX licence, or points to a missing or empty `license_file`.
     - Refuses any `kind` in `{"linked", "copied"}` or any voice/image sidecar binary whose SPDX expression uses any identifier outside the permissive code allowlist (§1.4).
     - Refuses any `kind == "separate_program"` with a copyleft licence other than `git` (`GPL-2.0-only`, Windows targets only, requiring `Git-SOURCE.txt`) and `forgejo` (`GPL-3.0-or-later`, requiring `SOURCE.txt`), plus `searxng` on Linux/macOS targets while grandfathered before 0.9.14 (`#5473`). Preinstalled OS libraries/tools (`libc`, `libSystem`, Win32 system DLLs, system OpenSSH) are excluded.
     - Refuses any `kind == "weights"` entry whose `spdx_license` is outside the model-weights licence allowlist (`Apache-2.0`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `CC-BY-4.0`; §7 OQ2).
     - Applies the post-`2026-12-29` admission checks of §1.2 item 4 (14-day age or reviewed security advisory, not unmaintained, not fault-injection, `third_party/` isolation, spec dependency-table row, no `P10` violation) to every entry not present in `release/dependency-baseline-2026-12-29.json`.
4. **Model weights licence shown before download (answer 76).**
   - Add `license: str` (and `drafter_license: str | None = None`) to `ModelSpec` (`dreamference/hardware/model_spec.py` line 16) and populate SPDX identifiers for every entry in `ModelMatrixRegistry.MATRIX` (`dreamference/hardware/model_matrix_registry.py`, e.g. `"Apache-2.0"` for `RadixArk/Qwen3.8-27B-NVFP4` and its DFlash2 drafter), sidecar model descriptors (`ragon-rs/node-package/src/manifest.rs`), and `dreamference/runner/docs_index_setup.py`.
   - Before initiating any network fetch of weights (when weights are not already cached locally), `ModelDownloader.download_model()` (`dreamference/hardware/model_downloader.py` line 623), `ragon-admin docs setup`, `ragon-admin adapter download`, `install.sh` (line 734, including macOS node step 6), and `install.ps1` print a dedicated licence line to stdout:
     `📄 Model weights: <repo-or-asset> — licence: <spdx_license>`
   - If a model entry's `license` field is empty or not in the model-licence allowlist, the downloader refuses before opening a network connection (except `ragon-admin adapter download --third-party`, which prints the declared licence or `"unverified"` alongside its existing typed-confirmation warning per [DREAMFERENCE_RAGON_ADAPTERS.md](./DREAMFERENCE_RAGON_ADAPTERS.md)).
5. **Generated documentation page (`docs/reference/open-source.md`, answers 59, 98).**
   - `scripts/generate_open_source_docs.py` reads the release's `bom-<target>.json` set and writes `docs/reference/open-source.md` ("Open source we use"), registered under `Reference` in `mkdocs.yml` (`- Open source we use: reference/open-source.md`).
   - Groups entries deterministically (sorted by ecosystem, then lowercase package name) into: Ragon's own licences, Model weights, Bundled separate programs (Forgejo, Windows Git), and Linked/runtime libraries by ecosystem (Rust, Python, JavaScript, Sidecars & native libraries), showing name, version, SPDX licence, platforms, and upstream link. First ships in `0.9.13`.

### 2.3 What a user sees

- Before `install.sh`, `install.ps1`, or `ragon-admin model download` fetches any model checkpoint, one plain line names the checkpoint and its licence (`📄 Model weights: RadixArk/Qwen3.8-27B-NVFP4 — licence: Apache-2.0`). Cached models start with no extra prompt.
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
- If a model registry entry lacks a valid allowlisted `license`, `ModelDownloader.download_model()` prints `❌ Refusing to download '<model_key>': model licence '<value>' is missing or not on the allowed list.` and returns `False` without contacting Hugging Face or release storage.

### 2.6 Numbered tests to write first

1. **OS2.1 (`tests/test_bom_generator.py::test_generates_deterministic_per_platform_bom_with_hashes_and_models`):** runs `generate_bom` on fixture Cargo, Python, npm, sidecar, and model inputs for two targets (`linux-arm64`, `windows-x86_64`), asserting byte-identical output across repeated runs, Windows Git inclusion only on Windows, and every entry carrying non-empty `version`, `hash`, `spdx_license`, and `license_file`.
2. **OS2.2 (`tests/test_bom_generator.py::test_compound_spdx_expressions_evaluated_strictly`):** asserts `MIT OR Apache-2.0` and `Apache-2.0 WITH LLVM-exception` (where exception is permissive) or `MIT AND BSD-3-Clause` pass, `MIT OR GPL-3.0-only` passes under `MIT` selection when documented, and `MIT AND GPL-3.0-only` or `AGPL-3.0-only` fails (`exit 1`).
3. **OS2.3 (`tests/test_open_source_gate.py::test_unlisted_staged_file_or_missing_notice_text_is_refused`):** stages an extra binary or removes one referenced `notices/texts/*.txt` file and asserts the gate exits `1` naming the unattributed file or missing licence text.
4. **OS2.4 (`tests/test_open_source_gate.py::test_disallowed_model_or_sidecar_license_is_refused`):** sets a voice sidecar binary to `LGPL-3.0-only` and a model checkpoint to `CC-BY-NC-4.0` in fixture inputs and asserts both are refused (`exit 1`) by the release gate.
5. **OS2.5 (`tests/test_open_source_gate.py::test_os_preinstalled_components_excluded_and_only_two_copyleft_exceptions_allowed`):** asserts system libraries are ignored, Windows `git` and separate-program `forgejo` pass when their `SOURCE.txt` and licence files exist, and a third separate GPL binary fails (`exit 1`).
6. **OS2.6 (`tests/test_open_source_gate.py::test_gate_is_wired_into_release_workflows_and_absent_from_landing_ci`):** parses `.github/workflows/*.yml` and asserts `open_source_gate.py` runs in `release-build.yml` / `release-dry-run.yml` before `SHA256SUMS` signing and does not run in `landing-required-ci.yml`.
7. **OS2.7 (`tests/test_model_license_display.py::test_every_registered_model_declares_allowlisted_license_and_prints_before_fetch`):** verifies every `ModelMatrixRegistry.MATRIX` entry has a non-empty allowlisted `license`, mocks `snapshot_download` / `ReleaseAssetDownloader`, and asserts `ModelDownloader.download_model()` prints the `📄 Model weights:` licence line *before* the mocked network call fires (and makes zero network calls if `license` is replaced with `"CC-BY-NC-4.0"`).
8. **OS2.8 (`tests/test_install_model_license.py::test_installers_show_model_license_before_model_download`):** runs `install.sh --dry-run` (and checks `install.ps1` plan output) with model download enabled and asserts the model's SPDX licence is printed in the pre-download output.
9. **OS2.9 (`tests/test_open_source_docs_page.py::test_generated_docs_page_matches_bom_and_resolves_in_mkdocs`):** generates `docs/reference/open-source.md` from fixture BOMs, checks idempotency (`--check`), verifies `mkdocs.yml` nav wiring, and runs `tests/test_docs_internal_links.py` link validation over the generated page.

---

## 3. Bundled Git on Windows with licence text and corresponding source offer (#5476)

### 3.1 What exists today

- The Windows forge sidecar pins MinGit busybox (`MINGIT_VERSION=2.56.1.2`, `MINGIT_TAG=v2.56.1.windows.2`, SHA-256 sums for `64-bit` and `arm64`) in `forge/windows/forgejo/forge.pin` lines 20–25.
- `forge/windows/forgejo/stage.sh` lines 64–97 unpacks MinGit unmodified under `forge\git\`, copies `LICENSE.txt` to `forge\LICENSES\MinGit-LICENSE.txt`, and writes `forge\SOURCE.txt` (lines 87–96) naming Forgejo's commit/patches and MinGit's version, tag, filename, and SHA-256.
- `forge/windows/tests/forge-check.ps1` line 18 resolves `git` from `PATH` (`Get-Command git -CommandType Application`).
- `install.ps1` installs client programs into `%LOCALAPPDATA%\Programs\Ragon\bin` (`install.ps1` lines 11, 1721; user `PATH` line 2482) and node programs into `C:\Program Files\Ragon\current\bin` with `C:\Ragon\bin` on the machine `PATH` (`install.ps1` lines 117, 894, 2180, 2836), **without** bundling Git for either role. On a clean Windows PC without a separate Git installation, `ragon`, `ragon-rs/safegit` (`ragon-rs/safegit/src/lib.rs` line 93, `ragon-rs/safegit/src/programs.rs` line 99), `/worktree`, Night Shift, and `forge-check.ps1` fail to find `git.exe`.

### 3.2 What is built

1. **Single shared MinGit pin across Windows client, node and forge.**
   - Extract or mirror the `MINGIT_VERSION`, `MINGIT_TAG`, `MINGIT_BUSYBOX_64_SHA256`, and `MINGIT_BUSYBOX_ARM64_SHA256` pins (`forge/windows/forgejo/forge.pin` lines 20–25; a test keeps any mirrored constants in `install.ps1` / `.github/workflows/windows.yml` byte-identical to `forge.pin`).
   - Package unmodified MinGit busybox (`x86_64` and `arm64`) into a signed release archive `ragon-git-windows-<arch>-<version>.zip` listed in `SHA256SUMS` (or inside the Windows client/node payload zip verified against `SHA256SUMS`).
2. **Fresh Windows client and node installation (`install.ps1` and `ragon update`).**
   - **Client (`install.ps1 -Role client`):** unpacks MinGit under `%LOCALAPPDATA%\Programs\Ragon\git\` (`cmd\git.exe`, `mingw64\...` or `clangarm64\...`, `usr\bin\busybox.exe`). Appends `%LOCALAPPDATA%\Programs\Ragon\git\cmd` **after** existing entries in the user `Path` registry value (unless `-NoPath` is passed; §7 OQ3) so a fresh Windows machine resolves `git.exe` in every shell while an already-installed user Git keeps priority on `PATH`.
   - **Node (`install.ps1 -Role node`):** unpacks MinGit under `C:\Program Files\Ragon\current\git\` (closed to unprivileged writes by the node directory ACLs, readable/executable by users and the job/service accounts) and appends `C:\Program Files\Ragon\current\git\cmd` **after** existing entries on the machine `Path` (beside `C:\Ragon\bin`). `ragon update` and `ragon update --rollback` swap `current\git\` atomically with `current\` -> `previous\`.
   - **Direct fallback in `ragon-rs/safegit`:** on Windows, when `programs::find("git")` finds no `git.exe` in full `PATH` entries (for example in the same shell before `PATH` broadcast or under `-NoPath`), `safegit` checks `<exe_dir>\..\git\cmd\git.exe` (where `<exe_dir>` is the validated absolute parent directory of the running `ragon.exe`), using it only when it is a regular file under that install root.
   - **Config behaviour preserved:** client, worktree, and job invocations keep MinGit's shipped `etc\gitconfig` (`core.autocrlf=true`, `ragon-rs/safegit/src/lib.rs` lines 74–76); `ragon-forge` continues setting `GIT_CONFIG_NOSYSTEM=1` and `core.autocrlf=false` (`forge/windows/README.md` line 33).
3. **Installed licence text and GPL-2.0 §3 corresponding source offer (answers 42/45).**
   - Every Windows client install places `%LOCALAPPDATA%\Programs\Ragon\notices\MinGit-LICENSE.txt` (`GPL-2.0-only` and bundled component notices from MinGit's `LICENSE.txt`) and `%LOCALAPPDATA%\Programs\Ragon\notices\Git-SOURCE.txt`.
   - Every Windows node install places `C:\Program Files\Ragon\current\notices\MinGit-LICENSE.txt` and `C:\Program Files\Ragon\current\notices\Git-SOURCE.txt`, and `forge/windows/forgejo/stage.sh` writes the same complete MinGit source-offer stanza into `forge\SOURCE.txt` alongside `forge\LICENSES\MinGit-LICENSE.txt`.
   - **Exact corresponding source retention and written offer:** because pointing only at a third-party repository does not guarantee GPL-2.0 §3 availability if upstream deletes an asset, the release build archives the exact corresponding upstream Git and MinGit/busybox source archives for `MINGIT_TAG` into Dreamference's own release storage (`https://github.com/dreamference/ragon/releases/download/sources-git-<MINGIT_TAG>/...`, SHA-256 verified at build time). Both `Git-SOURCE.txt` and `forge\SOURCE.txt` state:
     1. Exact bundled binary archive name, `MINGIT_VERSION`, `MINGIT_TAG`, target architecture, and binary SHA-256.
     2. Direct download URL and SHA-256 of the complete corresponding source archives hosted on Dreamference's release storage, plus upstream `git-for-windows` tag and commit hash.
     3. A written offer, valid for at least three years from the release date, to provide the complete corresponding machine-readable source code for that exact version to any third party at no charge (or no more than the cost of physical distribution) on request to the company's legal/open-source contact address ([DREAMFERENCE_ORGANISATION.md](./DREAMFERENCE_ORGANISATION.md)).

### 3.3 What a user sees

- On a clean Windows 11 (`x64` or `ARM64`) machine with nothing preinstalled, running `install.ps1` (either `-Role client` or `-Role node`) yields a working `git --version` in a new PowerShell or `cmd.exe` session and an immediately working `ragon` / `/worktree` / `ragon-forge` in the current session.
- Opening `%LOCALAPPDATA%\Programs\Ragon\notices\` (client), `C:\Program Files\Ragon\current\notices\` (node), or `forge\` shows `MinGit-LICENSE.txt` and `Git-SOURCE.txt` / `SOURCE.txt` matching the exact output of `git --version`.

### 3.4 Defaults and limits

| Item | Value |
| --- | --- |
| Bundled distribution | MinGit busybox flavour, unmodified (`x86_64` and `arm64`), pinned in `forge/windows/forgejo/forge.pin` |
| `PATH` placement | Appended *after* existing user `PATH` (client) or machine `PATH` (node); omitted when `-NoPath` is given (§7 OQ3) |
| Written source-offer validity | Minimum `3 years` from release publication date (GPL-2.0 §3(b)), paired with immediate online source archive (§3(a)) |
| Uninstall behaviour | Removes `<install>\git`, `notices\MinGit-LICENSE.txt`, `notices\Git-SOURCE.txt`, and Ragon's `git\cmd` `PATH` entry; never touches a user's separate Git for Windows |

### 3.5 What happens when a part fails

- If `ragon-git-windows-<arch>-<version>.zip` fails SHA-256 verification against the signed `SHA256SUMS`, `install.ps1` and `ragon update` abort before modifying `<install>\git` or `PATH`, leaving any existing install untouched.
- If the corresponding MinGit source archive is missing from Dreamference's release source tag or its SHA-256 does not match `Git-SOURCE.txt`, the release gate (`§2`, `scripts/open_source_gate.py`) fails (`exit 1`) and refuses to sign the release.

### 3.6 Numbered tests to write first

1. **OS3.1 (`tests/test_windows_bundled_git.py::test_mingit_pin_is_single_source_across_installer_forge_and_workflows`):** asserts that `install.ps1`, `forge/windows/forgejo/forge.pin`, and `.github/workflows/windows.yml` resolve the exact same `MINGIT_VERSION`, `MINGIT_TAG`, and per-architecture SHA-256 digests.
2. **OS3.2 (`tests/test_install_ps1.py::test_client_install_places_bundled_git_notices_and_appends_user_path`):** drives `install.ps1 -Role client` in a temporary prefix with a stand-in signed `ragon-git-windows-*.zip`, asserting `git\cmd\git.exe`, `notices\MinGit-LICENSE.txt`, and `notices\Git-SOURCE.txt` exist and `git\cmd` is appended after existing user `PATH` entries (and omitted under `-NoPath`).
3. **OS3.3 (`tests/test_install_ps1.py::test_node_install_and_uninstall_manage_bundled_git_and_machine_path`):** drives `install.ps1 -Role node` and `-Uninstall` against stand-in hooks, asserting `current\git\cmd\git.exe` and notices are installed under closed ACLs, added after existing machine `PATH` entries, rolled back on health failure, and cleanly removed on uninstall without disturbing pre-existing `PATH` entries.
4. **OS3.4 (`tests/test_install_ps1.py::test_corrupt_git_archive_aborts_before_touching_install_or_path`):** flips one byte in the staged `ragon-git-windows-*.zip` and asserts `install.ps1` exits non-zero with a checksum error while leaving target directories and `PATH` unchanged.
5. **OS3.5 (`ragon-rs/safegit/tests/programs.rs::windows_falls_back_to_bundled_git_beside_ragon_exe_only_when_path_lacks_git`):** asserts that on Windows `safegit` prefers a valid full-path `git.exe` on `PATH` when present, falls back to `<ragon_root>\git\cmd\git.exe` when `PATH` has no `git.exe`, and still ignores relative or working-directory `git.exe` entries.
6. **OS3.6 (`tests/test_windows_bundled_git.py::test_git_source_offer_matches_forge_source_txt_and_names_version_hashes_and_three_year_offer`):** runs `forge/windows/forgejo/stage.sh` and the client/node notice generator and asserts both `Git-SOURCE.txt` and `forge\SOURCE.txt` contain the exact `MINGIT_VERSION`, binary SHA-256, Dreamference-hosted corresponding source URL and source SHA-256, and the three-year written offer text.
7. **OS3.7 (`runs/5476.ps1` — clean Windows proof script):** on a Windows guest with `PATH` stripped of any preinstalled Git, installs Ragon, runs `git --version`, verifies the reported version matches `Git-SOURCE.txt` and `forge\SOURCE.txt`, asserts `MinGit-LICENSE.txt` is non-empty GPL-2.0 text, and prints `RUN-RESULT issue=5476 result=PASS`.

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

- `ragon-engine` is tracked only as an unpopulated git submodule pointer in `.gitmodules` lines 5–7 (`path = ragon-engine`, `url = https://github.com/dreamference/ragon-engine`; [DREAMFERENCE_ARCHITECTURE.md](./DREAMFERENCE_ARCHITECTURE.md) §3.15). Neither `setup.py`, `CodexBrandedBuilder` (`dreamference/runner/codex_branded_builder.py`), nor any standalone Rust workspace compiles or links files from `ragon-engine/`.
- Ragon starts and reaches `ragon-serve` strictly across an OS process or container boundary ([DREAMFERENCE_MAC_NODE.md](./DREAMFERENCE_MAC_NODE.md) §5; `specs/DREAMFERENCE_RAGON_SERVICE.md` §§10.2, 13.7 on `r13/spec-ragon-service`):
  - **Process start & flags:** `dreamference/vllm_server/ragon_serve_launch_builder.py` lines 21–70 (container command line and `--telemetry engine.sock`), `dreamference/hardware/model_matrix_registry.py` lines 612 and 618 (pinned container digests), `install.ps1` lines 1054–1063, and `ragon-rs/supervisor/`.
  - **Local HTTP routes called on the engine today:** `GET /v1/models` (`ragon-rs/src/lib.rs` line 2076, `ragon-rs/supervisor/src/probe.rs` line 10), `POST /v1/responses` (`ragon-rs/supervisor/src/canary.rs` line 252, `dreamference/vllm_server/model_gate_service.py` line 155), `POST /v1/chat/completions` and `POST /v1/completions` (`dreamference/vllm_server/model_gate_compat.py` lines 48–49), `GET /health` (`ragon-rs/supervisor/src/fleet.rs` line 1612), `GET /metrics` (`dreamference/vllm_server/model_gate_report.py` line 73), `GET /model_info` and `POST /tokenize` (`dreamference/vllm_server/model_gate_claude_route.py` lines 59, 64), `GET /ragon/v1/version` (`ragon-rs/supervisor/src/cli.rs` line 239), and `POST /load_lora_adapter` / `POST /unload_lora_adapter` (`dreamference/vllm_server/model_gate_adapters.py` lines 196, 250; `/load_lora_adapter_from_tensors` on line 34 is in `REFUSED_PATHS`, blocked inbound by the gate and never called on the engine).
- No automated check currently verifies that Ragon never links engine code, never includes an engine header or source file, and never calls an undocumented engine route.

### 5.2 What is built

1. **Declarative local engine interface manifest (`ragon-rs/vectors/engine-interface.json`, answer 66).**
   - A versioned JSON contract in `ragon-rs/vectors/engine-interface.json` (the repository's shared cross-language contract folder) listing every documented seam between Ragon and `ragon-engine`:
     - `http_routes`: array of `{method, path, spec_ref}` entries for every local HTTP endpoint Ragon is permitted to call on `ragon-serve`. Every entry must name an existing `specs/DREAMFERENCE_*.md` section (`spec_ref`) that documents the route.
     - `ipc_channels`: documented non-HTTP local process seams (`--telemetry` UNIX/named socket `engine.sock` in `ragon-rs/log/src/telemetry/ipc.rs`; and, when multi-node split inference lands under `#5452` / `#5478`, the documented authenticated stage-link handoff socket/ALPN `ragon-engine/1` of `specs/DREAMFERENCE_RAGON_SERVICE.md` §13.7, whose FlatBuffers schema lives in the private engine repository per answers 19, 48, 58).
2. **Automated repository boundary check (`tests/test_engine_boundary.py`, run in `pytest` and CI).**
   - Scans every tracked file in the Ragon repository outside the `ragon-engine/` submodule mount point (`Cargo.toml`, `build.rs`, `*.rs`, `setup.py`, `pyproject.toml`, `dreamference/**/*.py`, `desktop/**/*.{ts,tsx,js,json}`, `ide/**/*`, `.github/workflows/*.yml`, `scripts/**/*`) and fails on any of three violations:
     1. **Linking engine code:** any Cargo `path` or `git` dependency pointing to `ragon-engine`, any `rustc-link-lib` / `rustc-link-search` / `cc::Build` / `cmake` invocation referencing `ragon-engine` or `ragon_serve` libraries, any Python `ctypes.CDLL` / `cffi` / `Extension` loading engine shared objects, or any C/C++ object linking against engine artifacts.
     2. **Including engine headers or source:** any `#include`, `include!`, `include_str!`, `include_bytes!`, Python `import`, TypeScript `import`, or build-script copy reaching into `ragon-engine/` or including an engine `.h` / `.hpp` / `.cuh` / `.cu` / `.cpp` header.
     3. **Calling undocumented engine routes:** any outbound engine HTTP request path constructed or declared in `dreamference/vllm_server/`, `dreamference/hardware/`, `dreamference/cli/`, `ragon-rs/src/`, or `ragon-rs/supervisor/` that is absent from `ragon-rs/vectors/engine-interface.json` (inbound refusal lists such as `REFUSED_PATHS` and Ragon's own gate-served `/ragon/v1/*` control routes handled inside `ModelGate` without forwarding to the engine are explicitly classified and checked not to be forwarded to the engine).
   - Also verifies that every `spec_ref` in `ragon-rs/vectors/engine-interface.json` resolves to an existing specification file and heading in `specs/` (or a named private-spec marker for private-only stage-link specs prior to engine opening, answer 58).

### 5.3 What a user and a developer see

- Users are unaffected at runtime; Ragon continues to work identically against `ragon-serve`, SGLang, or vLLM over the local API ([DREAMFERENCE_INFERENCE.md](./DREAMFERENCE_INFERENCE.md) §1).
- A developer who tries to call a new private HTTP endpoint on `ragon-serve`, include an engine `.h` file, or link an engine static library sees an immediate failure in `pytest tests/test_engine_boundary.py` naming `file:line`, the forbidden coupling kind, and the rule that the interface document must be updated and approved first.

### 5.4 Defaults and limits

| Seam kind | Documented routes / channels allowed in `engine-interface.json` v1 |
| --- | --- |
| Readiness & identity | `GET /v1/models`, `GET /health`, `GET /ragon/v1/version`, `GET /model_info` |
| Generation & tokenization | `POST /v1/responses`, `POST /v1/chat/completions`, `POST /v1/completions`, `POST /tokenize` |
| Adapters (gate -> engine only) | `POST /load_lora_adapter`, `POST /unload_lora_adapter` ([DREAMFERENCE_RAGON_ADAPTERS.md](./DREAMFERENCE_RAGON_ADAPTERS.md) §8) |
| Local metrics & telemetry | `GET /metrics`, `--telemetry <socket>` ([DREAMFERENCE_OBSERVABILITY.md](./DREAMFERENCE_OBSERVABILITY.md) §1) |
| Cross-repo code linking / headers | `0` allowed (strict OS process boundary; answer 66) |

### 5.5 What happens when a part fails

- Any detected link directive, header inclusion, cross-submodule file read, undocumented engine HTTP route, or dangling `spec_ref` fails `tests/test_engine_boundary.py` (`exit 1` in CI and local `pytest`), blocking landing before review or merge.

### 5.6 Numbered tests to write first

1. **OS5.1 (`tests/test_engine_boundary.py::test_live_repository_respects_separate_program_boundary`):** runs the full scanner against the repository tree and asserts zero engine link directives, zero engine header/source inclusions, every outbound engine HTTP route present in `ragon-rs/vectors/engine-interface.json`, and every `spec_ref` resolving to a real `specs/` heading.
2. **OS5.2 (`tests/test_engine_boundary.py::test_refuses_cargo_or_build_rs_or_ctypes_linking_engine_code`):** runs the scanner on synthetic fixture files containing (a) a `Cargo.toml` `path = "../../ragon-engine/..."` dependency, (b) `println!("cargo:rustc-link-lib=ragon_engine")` in `build.rs`, and (c) `ctypes.CDLL("libragon_engine.so")` in Python, asserting each fails with category `engine-link` and exact `file:line`.
3. **OS5.3 (`tests/test_engine_boundary.py::test_refuses_engine_header_or_source_inclusion`):** runs the scanner on synthetic Rust (`include_str!("../../ragon-engine/include/kv.h")`), C++ (`#include "ragon-engine/kv_cache.hpp"`), and Python (`ragon-engine/...` path read) fixtures, asserting each fails with category `engine-header-or-source` and exact `file:line`.
4. **OS5.4 (`tests/test_engine_boundary.py::test_refuses_undocumented_engine_http_route`):** runs the scanner on synthetic Python (`self.engine_call("POST", "/internal/debug_kv", ...)`) and Rust supervisor (`exchange(host, port, "GET /internal/state", ...)`) fixtures, asserting each fails with category `undocumented-engine-route` naming `/internal/debug_kv` and `/internal/state`.
5. **OS5.5 (`tests/test_engine_boundary.py::test_refuses_interface_entry_without_resolving_spec_section`):** adds a route to a copy of `engine-interface.json` pointing to a non-existent `specs/DREAMFERENCE_INFERENCE.md#99-missing` anchor and asserts validation fails (`exit 1`).

---

## 6. Ready-made builds until 1.0: per-tip platform kits, fast test profile and binary-only test installs (#5566)

### 6.1 What exists today

- **Tip builds (`P5`):** `CodexBrandedBuilder` (`dreamference/runner/codex_branded_builder.py` lines 1118–1155), `.github/workflows/build-clients.yml` (line 123), `.github/workflows/windows.yml` (lines 79–169), and `.github/workflows/mac-preview.yml` recompile Rust binaries inside jobs even when a branch modifies only Python (`dreamference/`, `tests/`), documentation (`docs/`, `specs/`), or UI files (`desktop/ui/`).
- **Build profiles (`P6`):** `CodexBrandedBuilder` (`dreamference/runner/codex_branded_builder.py` line 1120), `build-clients.yml` (lines 203, 215, 311, 370, 383, 419, 430, 453), and `windows.yml` (lines 124, 136, 144, 157) run `cargo build --release` and `cargo test --release` for ordinary test runs as well as release candidates. `ragon-code-rs/Cargo.toml` (line 38), `ragon-docs-rs/Cargo.toml` (line 78), and `ragon-web-rs/Cargo.toml` (line 41) define `[profile.release]` only, with no fast test profile.
- **Test-box package installs (`P7`):** `.github/workflows/build-clients.yml` (lines 106–107), `adapter-sign.yml` (line 84), and `windows.yml` (lines 241–244, 1003–1005) use `--only-binary=:all:` on small CI subsets, whereas most test workflows (`.github/workflows/release-dry-run.yml` line 140, `unrun-tests.yml` lines 47, 86, 160, 293, `windows-qa.yml` lines 145, 251, 485, `mac-engine.yml` line 266) run bare `pip install -e ".[dev]"` and bare `npm ci` without refusing source compilation.

### 6.2 What is built

1. **P5 — One prebuilt kit per release-line tip and platform.**
   - Whenever an active line tip (`main`, `next/*`, `release/*`) advances, a tip-kit producer builds Ragon's compiled programs **once** per target platform (`linux-arm64`, `linux-x86_64`, `macos-arm64`, `windows-x86_64`, `windows-arm64`) and stores `ragon-tip-kit-<platform>-<full-tip-sha>.tar.zst` (`.zip` on Windows) plus `ragon-tip-kit-<platform>-<full-tip-sha>.json` (`manifest.json`).
   - `manifest.json` records: `tip_sha` (40-hex commit), `platform`, `profile`, `native_input_tree_hash` (SHA-256 over the git tree entries of every compiled Rust/C++/Go input: `codex`, `codex-patches/`, `ragon-rs/`, `ragon-web-rs/`, `ragon-code-rs/`, `ragon-docs-rs/`, `ragon-engine`, `forge/windows/`, `rust-toolchain.toml`, and `desktop/ui/` embedded web assets when `ragon web` is bundled), and per-binary `{name, sha256, size}`.
   - **Kit consumer selector (`scripts/tip_kit.py`):** before any CI job, build-host `run-job`, or test script compiles Rust or C++, `tip_kit.py select --base <line-tip> --head HEAD --platform <platform>`:
     - Computes whether any path in the native input set changed between `<line-tip>` and `HEAD` (`native_input_tree_hash(HEAD) == manifest.native_input_tree_hash`).
     - **Hit (no Rust/C++ input changed):** downloads/unpacks the verified `<line-tip>` kit (checking every binary's SHA-256 against `manifest.json`), installs the binaries into the job's staging bin directory, prints `📦 Using prebuilt tip kit <platform>@<tip_sha> (no native changes)`, and skips `cargo build` / C++ compilation entirely.
     - **Rebuild (any Rust/C++ input changed, or `--force-build`):** prints the first changed native path(s) and runs the compiler.
2. **P6 — Fast build profile for tests; release profile reserved for candidates, speed and the coding set.**
   - Define a Cargo profile `[profile.fast-test]` (`inherits = "dev"`, `opt-level = 1`, `debug = "line-tables-only"`, `lto = "off"`, `codegen-units = 16`, `incremental = false`) in `ragon-web-rs/Cargo.toml`, `ragon-code-rs/Cargo.toml`, `ragon-docs-rs/Cargo.toml`, standalone `ragon-rs/*` manifests, and injected by `CodexBrandedBuilder` into the exported `codex-rs/Cargo.toml` at build time (never editing `codex/`). Prebuilt `rusty_v8` continues using upstream's `ptrcomp_sandbox_release` archive (`dreamference/runner/codex_branded_builder.py` line 271) so V8 is never compiled from source.
   - `CodexBrandedBuilder`, `CodexTestRunner` (`dreamference/runner/codex_test_runner.py`), build-host `run-job`, and non-release CI workflows default to `--profile fast-test` (`RAGON_BUILD_PROFILE=fast-test`) when running unit, integration, or functional tests.
   - Full `--release` (`RAGON_BUILD_PROFILE=release`) is strictly reserved for and enforced by:
     1. Release and release-candidate builds (`release-build.yml`, `release.yml`, `release-dry-run.yml`).
     2. Speed, memory, and network measurements (`ragon-admin profile`, release network benchmark gates).
     3. Counted coding-set and Ask-set evaluation runs (`ragon-admin swe-bench run` without `--smoke`, counted quality loops).
   - Each built `ragon` binary records its Cargo profile (`release` vs `fast-test`) in `ragon --version --verbose` / build metadata; release packaging and counted benchmark runners check that metadata before starting and refuse a `fast-test` binary (`exit 2`).
3. **P7 — Binary-only Python and JavaScript installs on test boxes and guests.**
   - Every Python package installation on test boxes, CI runners, and throwaway guests runs via a single enforced helper / flags (`PIP_ONLY_BINARY=:all:` / `pip install --only-binary=:all: --require-hashes --no-deps -r <lockfile>` followed by `pip install --no-build-isolation --no-deps -e .`, matching `.github/workflows/build-clients.yml` lines 106–107 so editable local checkout installation never triggers wheel building while every third-party package must come from a prebuilt binary wheel).
   - Every JavaScript package installation on test boxes, CI runners, and throwaway guests runs `npm ci --ignore-scripts` (enforced together with `.npmrc` `ignore-scripts=true` in [DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md](./DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md) §10, `#5564`) with `npm_config_build_from_source=false`, and a post-install check refuses any fallback to `node-gyp` or source compilation.
   - If any Python or JavaScript dependency lacks a prebuilt binary wheel/package for the box's platform and Python/Node version, the install wrapper fails immediately (`exit 1`) and prints one diagnostic line naming the offending package, version, and platform (`❌ Source compilation refused on test box (P7): <ecosystem> package '<name>==<version>' has no prebuilt binary for '<platform>'.`).

### 6.3 What a developer and CI runner see

- A Python, spec, docs, or test-only branch run finishes setup in seconds by pulling `ragon-tip-kit-<platform>-<tip_sha>` with zero Rust compilation.
- When Rust changes are tested, `fast-test` cuts link/LTO time substantially compared to `--release`, while release candidates and counted benchmarks automatically verify and run full `--release` binaries.
- A dependency bump that accidentally drops an `aarch64` or Windows ARM64 wheel fails in seconds naming the package instead of silently compiling C/C++/Rust extensions on a test guest.

### 6.4 Defaults and limits

| Rule | Default | Scope |
| --- | --- | --- |
| `P5` kit lookup | Enabled for all test/CI jobs when native input tree hash matches line tip | Disabled (`--force-build`) for release builds and the tip-kit builder itself |
| `P6` test profile | `fast-test` (`opt-level = 1`, `lto = "off"`, `debug = "line-tables-only"`) | All `cargo test` and test-only `codex build` runs |
| `P6` release profile | `release` (full upstream/crate release optimizations) | Release candidates, speed/network benchmarks, counted coding & Ask sets |
| `P7` third-party source builds on test boxes/guests | `0` allowed (`--only-binary=:all:`, `--ignore-scripts`) | All CI jobs, build hosts, and throwaway test guests |

### 6.5 What happens when a part fails

- **Tip kit unavailable or hash mismatch (`P5`):** if a kit download is corrupt (SHA-256 mismatch against `manifest.json`), `tip_kit.py` deletes the partial file and exits `1` (never executes an unverified binary). If no kit exists yet for `<line-tip>`, `tip_kit.py` exits `75` (requeue/wait when `--require-kit` is set) or falls back to a `fast-test` build with an explicit log warning when `--fallback-build` is set.
- **Wrong profile in benchmark or release (`P6`):** invoking a release packager, `ragon-admin profile`, or a counted `ragon-admin swe-bench run` against a `fast-test` binary aborts immediately (`exit 2`) before spending GPU or release time, printing `❌ Refusing to run counted measurement or release packaging on a 'fast-test' build of ragon; rebuild with --release.`
- **Missing binary wheel or native prebuild (`P7`):** `pip` / install wrapper exits `1` immediately naming the package that required compilation.

### 6.6 Numbered tests to write first

1. **OS6.1 (`tests/test_tip_kit.py::test_python_or_docs_only_change_selects_prebuilt_tip_kit`):** creates a temporary git history with a base tip kit manifest and commits touching only `dreamference/`, `tests/`, and `specs/`, asserting `tip_kit.py select` reports a cache hit, verifies every binary's SHA-256, and invokes zero `cargo` commands.
2. **OS6.2 (`tests/test_tip_kit.py::test_rust_patch_or_submodule_change_triggers_rebuild`):** modifies one file in `ragon-rs/`, one patch in `codex-patches/`, and the `codex` submodule pointer in separate cases, asserting `tip_kit.py select` refuses the tip kit and reports the exact changed native path.
3. **OS6.3 (`tests/test_tip_kit.py::test_corrupt_tip_kit_binary_is_refused`):** tampers with one byte of a binary inside a fixture tip kit archive and asserts `tip_kit.py` deletes the unpacked staging folder and exits `1`.
4. **OS6.4 (`tests/test_build_profiles.py::test_test_runners_select_fast_test_profile_and_preserve_prebuilt_v8`):** mocks subprocess execution in `CodexBrandedBuilder` and `CodexTestRunner` under test mode and asserts `--profile fast-test` is passed to Cargo, `[profile.fast-test]` is present in standalone `Cargo.toml` files and injected into the exported Codex workspace without modifying `codex/`, and `RUSTY_V8_PROFILE` remains `ptrcomp_sandbox_release`.
5. **OS6.5 (`tests/test_build_profiles.py::test_release_and_counted_benchmarks_refuse_fast_test_binary`):** passes a stand-in `ragon` binary reporting profile `fast-test` to the release verifier, `ragon-admin profile`, and counted `swe-bench run`, asserting each aborts with exit `2` and accepts a `release`-profile stand-in.
6. **OS6.6 (`tests/test_binary_only_installs.py::test_sdist_only_python_package_fails_fast_and_names_package`):** runs the test-box Python install helper against a local wheelhouse directory containing only a `.tar.gz` sdist (`no_wheel_pkg-0.1.0.tar.gz`) and asserts non-zero exit with `no_wheel_pkg` named in the `P7` refusal message.
7. **OS6.7 (`tests/test_binary_only_installs.py::test_workflows_and_guest_scripts_enforce_only_binary_and_ignore_scripts`):** scans `.github/workflows/*.yml` and guest setup scripts under `scripts/` / `runs/` to assert every third-party `pip install` on test runners uses `--only-binary=:all:` (or the `P7` wrapper) and every `npm ci` / `npm install` passes `--ignore-scripts`.

---

## 7. Open questions for the owner

Each item below records a detail that the 2026-12-29 round left open, together with the default written into §§1–6 above.

1. **OQ1 (`#5477` — Exact Creative Commons version and `docs/dev/` scope).** Answers 67 and 99 specify "a Creative Commons licence (CC BY)" for `docs/` and the website text without naming the version number or whether unpublished developer notes in `docs/dev/` are included. *Default used in §4:* **CC BY 4.0** (`Creative Commons Attribution 4.0 International`), covering published user documentation in `docs/` (excluding `docs/dev/`, which stays `AGPL-3.0-or-later` with the codebase) and website prose in `website/`, while excluding software code, Ragon/Ronome/Dreamference marks, and third-party brand assets.
2. **OQ2 (`#5470` — Initial allowlist of model-weights licences).** Answers 44 and 76 require the release gate to refuse any model checkpoint whose licence is not on an explicit allowed list, while answer 1 listed code-linking licences only. *Default used in §2:* the initial model-weights licence allowlist is **`Apache-2.0`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, and `CC-BY-4.0`** (which covers all current shipped main, drafter, voice, image, and `ragon-docs` models); any custom or non-standard model licence is refused until the owner explicitly adds its identifier.
3. **OQ3 (`#5476` — `PATH` ordering when a Windows machine already has Git installed).** Bundling MinGit must give a clean Windows PC a working `git`, without breaking a developer's pre-existing Git for Windows setup (custom SSH agent, credential manager, or LFS filters). *Default used in §3:* **append** Ragon's bundled `git\cmd` *after* existing user/machine `PATH` entries and have `ragon-rs/safegit` fall back to `<ragon-root>\git\cmd\git.exe` only when `PATH` has no `git.exe`, while always installing `MinGit-LICENSE.txt` and `Git-SOURCE.txt`.
4. **OQ4 (`#5468`, `#5470`, `#5563` — Scope of the security-fix exception to the 14-day release-age rule).** Answers 6 and 27 exempt reviewed security fixes from the 14-day minimum age rule without naming a severity floor or major-version rule. *Default used in §§1–2:* any patch or minor upstream release fixing a published `CVE-*`, `GHSA-*`, `RUSTSEC-*`, or `PYSEC-*` advisory affecting our dependency graph qualifies once a lead reads the upstream release notes/diff and records the advisory ID and review date in `release/security-exceptions.json`; major-version breaking upgrades younger than 14 days still go to the owner.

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
36. Web search: REPLACE SearXNG with our own small fetcher behind the search backend seam (no AGPL program in the install). *[Modified by 23:01Z correction 36/37 and P8: reuses the clean Rust search service already ruled 2026-12-15 (`ragon-rs/search-service`, Windows first); SearXNG leaves the Linux and Mac install in 0.9.14 when the Rust service scores no worse there (#5473).]*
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

- **36/37 SearXNG:** already ruled 12-15 (clean Rust search service, Windows first); tonight adds only: SearXNG leaves the Linux and Mac install in 0.9.14 when the Rust service scores no worse there (`#5473`).
- **38/43 Forge:** REPLACED by the owner: *"Lets drop gitea and go back to the previous forge on windows plan. Forge can stay a separate program."* Forgejo stays (12-15 plan), a separate program, the SECOND named copyleft exception beside git (answers 41/62 keep standing otherwise). `#5474` closed.

### 8.4 Prebuilt until 1.0 (2026-12-29T23:09Z; owner: "Lets use prebuild as much as possible until we get to 1.0 to speed up development")

- **P1.** 1.0 ITSELF ships prebuilt third-party packages; source builds and the mirror come AFTER 1.0 (replaces 'mirror in 0.9.14' and answers 7, 34, 47 until then).
- **P2.** Standard sources: official registries, vendors, projects' own releases AND well-known community builders.
- **P3.** A blocking bug in a prebuilt package: work around in our code first; patch-and-build only if no workaround in a day; upstream report as a human task.
- **P4.** Engine: vendor and system packages prebuilt wherever speed is measured equal; from source only where it measurably matters.
- **P5.** Our own programs: each line's tip built ONCE per platform; jobs that change no Rust or C++ take that prebuilt kit (named by the tip's hash).
- **P6.** A fast build profile for tests; the release profile only for candidates, speed measurements and the coding set.
- **P7.** Python and JavaScript on test boxes and guests: binary packages only; an install that would compile fails and is reported.
- **P8.** SearXNG: tonight's ruling stays (the Rust service replaces it in 0.9.14).
- **P9.** Windows and Mac sidecars (voice, image search): we KEEP BUILDING them ourselves (12-15 plan).
- **P10.** Community builders: a short named list kept by a lead, pinned by hash, never for anything that handles keys, sign-in or the network door; changes shown in the evening.
