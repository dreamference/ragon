# Ragon for JetBrains IDEs (skeleton, row IX4a)

The JetBrains plugin of `specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md` (§14, rows IX4a to IX4d). This row
is the skeleton: the tool window, finding and starting `ragon app-server`, the `initialize` handshake,
and the policy filter. The editor context and diagnostics (IX4b), diffs, approvals and apply (IX4c)
and packaging and the marketplace upload (IX4d) come after it. The plugin adds no protocol and no
network code: it speaks to `ragon app-server` on this machine, as the VS Code extension does.

| Module | What | Needs an IDE? |
|---|---|---|
| `core` | `Policy`/`Vetting` (a port of `desktop/shared/policy.ts`), `PolicyFilter`, `RagonFinder` (spec §3.2), `ChildProcess` and `AppServerSession` (JSON lines, restart, `initialize` handshake), `AirgapReader`, `EditorHost`; the account messages of `account.json` too | no, plain Kotlin tests (TestNG) |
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
