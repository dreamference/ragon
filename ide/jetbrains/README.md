# Ragon for JetBrains IDEs

The JetBrains plugin starts a project session through the shared Rust IDE bridge. The tool window
offers the composer, diffs, approvals and undo when the JetBrains feature switch is enabled.

| Module | What | Needs an IDE? |
|---|---|---|
| `core` | `RagonFinder` (spec §3.2), `ChildProcess` and `AppServerSession` (JSON lines to `ragon ide-bridge --stdio`, restart, an `initialize` for every spawn), `ProjectController` (one child at most, none after the project closes), `ApprovalCard` and `ApprovalsPane` (the approval cards, plain Swing) | no, plain TestNG |
| `plugin` | the IntelliJ Platform part: tool window, settings page, project service | built against IntelliJ IDEA 2025.3, runs in 2025.3 and newer |

The plug-in carries no policy code (spec §7). It starts `ragon ide-bridge --stdio` (Rust,
`ragon-rs/web/src/ide_bridge.rs`), which starts `ragon app-server` and runs `ragon-rs/web/policy.json`
through the same `Policy` as `ragon web` on every message both ways; a refused message is never forwarded
and comes back as a line with `__ragonFailed`. There is no fallback: a `ragon` without that command makes
the child exit and the window says it is not connected. The conformance cases
`ragon-rs/web/vectors/outgoing.json` and `account.json` run through the bridge's own stdin-to-child path in
the Rust tests (`cargo test -p ragon-web-server ide_bridge`, in the export). The editor context (IX4b)
is rendered by the core and held to the VS Code extension's vectors, `ide/vscode/test/vectors/context.json`.

## Build and test

Needs JDK 21. From `ide/jetbrains/`:

```
./gradlew :core:test            # no IDE: finder, session and start logic against a stand-in bridge
./gradlew :plugin:test          # a headless IDE: the buttons of the diff windows, with a stand-in bridge (not on Windows)
./gradlew build                 # also compiles the plugin against the IDE (downloaded once)
./gradlew :plugin:buildPlugin   # plugin/build/distributions/plugin-<version>.zip
```

The core's tests read the repository's `ragon-rs/web/` files, so they run from a checkout.

## Install from local files

Close the target IDE. Set `jetbrains_plugin = true` under `[features]` in your user Ragon config
(`~/.ragon/config.toml`, or `config.toml` under `CODEX_HOME` if set). The default is off.

Transfer the signed plugin ZIP from the Marketplace or the release operator and supply the
expected SHA-256 for that exact file. The installer refuses unsigned Gradle and build-job ZIPs.
Obtain the public signing certificate through a trusted channel independent of the ZIP and
stage the Marketplace signer JAR pinned in `signer.lock`. With Python 3.11+ and Java on PATH,
run from a source checkout:

```sh
python3 scripts/jetbrains_offline_install.py plugin-signed.zip \
  --sha256 <digest-of-the-signed-zip> --certificate trusted-plugin-signing.pem \
  --signer marketplace-zip-signer-cli.jar --plugins-dir <absolute-ide-plugins-directory>
```

The installer verifies the SHA-256 and the signature locally before it writes to the selected IDE's
existing plugins directory. A fresh install uses `ragon/`. The installer replaces a single existing
Ragon plugin directory in place, regardless of its name or version. If it finds multiple copies,
a standalone Ragon JAR, or a linked Ragon plugin directory, it stops and names the conflicting
entries. Restart the IDE to load the plugin after a successful install.

## Dependencies and licences

Nothing is added to the shipped plugin beyond the IDE's own libraries: the core has no runtime
dependency (its JSON reader is its own, so it cannot clash with what an IDE bundles) and the Kotlin
standard library is the IDE's. Build tooling: Gradle (Apache-2.0), the Kotlin Gradle plugin and
compiler (Apache-2.0), the IntelliJ Platform Gradle Plugin (Apache-2.0). The build downloads the
IntelliJ IDEA 2025.3 distribution (the `idea` artifact, which the vendor ships as one product since
2025.3) as the compile-time API only; none of it is copied into the plugin or redistributed.
Test-only, never packaged: `kotlin-test-testng` (Apache-2.0), TestNG (Apache-2.0) and, for
`:plugin:test`, the IntelliJ Platform test framework (Apache-2.0). That framework loads JUnit 4
(EPL-1.0) when it runs, so JUnit is declared for the test run only; no test is written with it.

## Diffs, approvals and undo

Add this setting to the user's Ragon `config.toml`, then restart the Ragon tool window's session.

```toml
[features]
jetbrains_plugin = true
```

The feature is off by default. Run `ragon ide-bridge --features` to see the user setting
the bridge reads. With the feature enabled, send a turn from the Ragon tool window to review
changes, answer approvals and undo a turn's file changes. File approvals apply through the
app-server. Undo uses an IDE write command and skips files it cannot restore safely.

## Editor context

With the same setting on, each message carries the active file, the selection, the open tabs and
the errors and warnings the IDE shows. The line above the message box says what will be sent.
Clear "Editor context" to send only the text you type; the plugin then reads nothing from the editor.

## Languages (IE-9)

Every string the plugin shows is in `core/src/main/resources/ai/dreamference/ragon/ide/i18n/<code>.json`, one file per language of the site (20), `en` the base, read through `Messages`. `MessagesTest` checks that each file has every key, no other, no blank or untranslated value and the same `{placeholders}` as English, that the language set is the site's, and that no visible text is written in the code. `germanMessagesTest` runs the panel's texts in a German JVM. The language follows the system language Java reports, because the IDEs have language packs for only a few of the 20; a missing key falls back to English.

A locale maps to its language by the first part of its tag, so `zh-TW` and `zh-Hant` show Simplified Chinese (the site has one Chinese language).
