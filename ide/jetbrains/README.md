# Ragon for JetBrains IDEs (skeleton, row IX4a)

The JetBrains plugin of `specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md` (§14, rows IX4a to IX4d). This row
is the skeleton: the tool window, finding and starting `ragon app-server`, the `initialize` handshake,
and the policy filter. The editor context and diagnostics (IX4b), diffs, approvals and apply (IX4c)
and packaging and the marketplace upload (IX4d) come after it. The plugin adds no protocol and no
network code: it speaks to `ragon app-server` on this machine, as the VS Code extension does.

| Module | What | Needs an IDE? |
|---|---|---|
| `core` | `Policy`/`Vetting` (a port of `desktop/shared/policy.ts`), `PolicyFilter`, `RagonFinder` (spec §3.2), `ChildProcess` and `AppServerSession` (JSON lines, restart, `initialize` handshake), `AirgapReader`, `EditorHost`; the account messages of `account.json` too | no, plain JUnit |
| `plugin` | the IntelliJ Platform part: tool window, settings page, project service | built against IntelliJ IDEA 2025.3, runs in 2025.3 and newer |

The policy is the file `ragon web` enforces: `core` copies `ragon-rs/web/policy.json` into its
resources at build time (task `policyResource`) and never keeps a second copy. Its tests run every
case of `ragon-rs/web/vectors/outgoing.json`, the file the Rust crate, the desktop app and the VS Code
extension run too, so the four cannot drift. The shared context vectors (IX4b) will be read from
`ide/vscode/test/vectors/context.json` the same way.

## Build and test

Needs JDK 21. From `ide/jetbrains/`:

```
./gradlew :core:test            # no IDE: policy vectors, filter, finder, session against a stand-in server
./gradlew build                 # also compiles the plugin against the IDE (downloaded once)
./gradlew :plugin:buildPlugin   # plugin/build/distributions/plugin-<version>.zip
```

The core's tests read the repository's `ragon-rs/web/` files, so they run from a checkout.

## Dependencies and licences

Nothing is added to the shipped plugin beyond the IDE's own libraries: the core has no runtime
dependency (its JSON reader is its own, so it cannot clash with what an IDE bundles) and the Kotlin
standard library is the IDE's. Build tooling: Gradle (Apache-2.0), the Kotlin Gradle plugin and
compiler (Apache-2.0), the IntelliJ Platform Gradle Plugin (Apache-2.0). The build downloads the
IntelliJ IDEA 2025.3 distribution (the `idea` artifact, which the vendor ships as one product since
2025.3) as the compile-time API only; none of it is copied into the plugin or redistributed.
Test-only, never packaged: `kotlin-test-testng` (Apache-2.0) and TestNG (Apache-2.0); no JUnit
(EPL-2.0) is declared, though Gradle's own test runner uses it internally.

## Diffs, approvals and apply (IX4c)

`Approvals.kt`, `UnifiedDiff.kt` and `WorkspaceFiles.kt` in `core` are the port of the VS Code extension's `diff.ts` and `approvals.ts`: the proposed text of a `fileChange` item is built in memory from the file and its diff and shown in the IDE's diff viewer with Accept and Decline; the first answer (panel or diff) wins; the agent applies an accepted change, the plugin never writes a file from a diff. Accept is refused while a file the change touches has unsaved edits ("Save or revert <file> first"). "Undo turn's changes" reverse-applies a turn's diffs as one write command in the editor's undo history and skips files that changed since, hold unsaved edits or sit behind a symbolic link. "Review changes" starts `review/start` on the uncommitted changes. The tests (`ApprovalsTest`, `UnifiedDiffTest`, `WorkspaceFilesTest`) run with stand-ins and need no IDE.

## Packaging, signing and the marketplace upload (IX4d)

`scripts/jetbrains_package.py` is everything around the Gradle zip, in plain Python so that one
code path serves the unit tests (`tests/test_jetbrains_packaging.py`), the workflow and a laptop:

```
python3 scripts/jetbrains_package.py version 0.9.11          # gradle.properties pluginVersion matches the release
python3 scripts/jetbrains_package.py package <zip> --version 0.9.11 --out dist   # verify, name, sha256
python3 scripts/jetbrains_package.py smoke dist/ragon-jetbrains-0.9.11.zip       # unpack, read the descriptor back
python3 scripts/jetbrains_package.py publish dist/ragon-jetbrains-0.9.11.zip --version 0.9.11   # dry run
```

`verify` refuses a zip with a wrong id or version, no `since-build`, an `until-build` (a newer IDE
is tried, not refused), a second Kotlin standard library, a key or `.env` file, or more than one
top directory. A prerelease tail (`0.9.11-rc.1`) selects the marketplace channel `rc`; a stable
version uses the default channel. `publish` is a dry run unless `--upload` is given and then reads
the token from `JETBRAINS_MARKETPLACE_TOKEN` and never prints it. The signing secrets
(`JETBRAINS_CERTIFICATE_CHAIN`, `JETBRAINS_PRIVATE_KEY`, `JETBRAINS_PRIVATE_KEY_PASSWORD`) are read
from the environment by the Gradle `signPlugin` task, which is skipped without them.

`.github/workflows/jetbrains-plugin.yml` (by hand or called) builds, packages, runs the smoke test
on Linux, macOS and Windows and ends in the dry-run job or, with `upload`, the `release`-environment
upload. What needs a live account, certificate or machine is listed in the IX4d report as later rows.

## Languages (IE-9)

Every string the plugin shows is in `core/src/main/resources/ai/dreamference/ragon/ide/i18n/<code>.json`, one file per language of the site (20), `en` the base, read through `Messages`. `MessagesTest` checks that each file has every key, no other, no blank or untranslated value, the same `{placeholders}` as English, and that the language set is the site's. The language follows the IDE's UI language; a missing key falls back to English.

A locale maps to its language by the first part of its tag, so `zh-TW` and `zh-Hant` show Simplified Chinese (the site has one Chinese language).
