# Ragon release packaging

## 1. Packaging strategy from 0.9.13

Tracker #6036. This is the contract for the proposed packaging changes.
Resolve the open install and update bugs first, then build the static clients,
pin Python and its dependencies, add npm, the Mac cask and the client image,
finish the installer interface and uninstall, and prove each published channel.

**Today.** The shell installer chooses a node automatically on eligible Linux
hardware (`install.sh:336–342`) and uses the host Python for the node wheel
(`install.sh:2290–2338`). The release builds Windows NSIS
(`.github/workflows/release-build.yml:199`), renders a Homebrew formula
(`scripts/publish_homebrew.sh:87`), and has Scoop and winget publication
steps (`.github/workflows/release.yml:851–880`). The launcher checks a Homebrew
ownership marker before self-update (`ragon-rs/src/update.rs:1068–1084`).

### 1.1 Install channels and contents

| Platform or role | What 0.9.13 offers |
| --- | --- |
| Linux client | The script is the primary install. npm is also available. Ship static client programs for x86-64 and arm64. Supported on Ubuntu 24.04. Other Linux distributions are expected to work and are untested. |
| Mac client | The script, npm and one unsigned Homebrew cask named `ragon`, with the app and CLI together. Include the quarantine caveat. The desktop app uses a disk image. |
| Windows client | PowerShell is the primary install. npm, NSIS, winget and Scoop remain options. |
| Node | Use the platform's script. Keep the root-owned Mac node archive and the DGX Spark engine container. Keep the sidecar setup. Model files come from Hugging Face with resume and per-file checksums in the signed release. |
| Client container | One non-root, headless image with the static Rust programs for x86-64 and arm64, published with immutable hash tags and a version alias. |

The npm distribution is a small scoped package with one package per supported
platform target, a licence and a README pointing to the install page. It uses
platform dependencies and has no install script. Use trusted publishing from
the hosted release workflow with provenance and no stored publishing token.
Publish the Mac cask only. The Linux Homebrew formula leaves the release step.

The scripts install the pinned standalone Python through uv on clients and
nodes. The npm and cask clients prepare the same Python environment at first
start. Verify the pinned Python distribution, the release wheel and each
dependency against the signed release sums or the signed, hash-locked
dependency list. Use binary dependencies and the wheel from the release.
Respect the standard proxy and certificate settings. The wheel stays while
its commands are in Python. The Rust migration replaces the frozen-admin plan.

On first start, package installs automatically prepare missing components
outside agent sessions. Use the app already installed by the Mac cask and the
app supplied with other channels when present. Fetch a missing desktop app
automatically on a desktop-capable client. Show one progress display with
component names and sizes and allow the CLI as soon as its component is ready.
Report a failed optional component in one line and retry on the next eligible
start. A command that needs a missing component gives its error and exits
nonzero. A failed verification leaves that component absent or keeps its
previous verified version. Stage and verify each part before making it live.
Skip automatic downloads with `/airgapped on`. Keep session egress rules in
[the egress spec](DREAMFERENCE_RAGON_EGRESS.md). The headless image has no
first-run desktop or Python download.

### 1.2 Install, update and remove

- Show the script first on the site and offer npm and Homebrew by platform.
  Include a checked form that downloads and verifies the installer signature
  before running it. Give each platform one install page with the contents,
  update and removal commands for each channel.
- An interactive script run asks once for node or client on node-capable
  hardware. A client-only machine defaults to client without prompting. An
  explicit role bypasses the question. In unattended mode use `--yes` and
  provide the role on node-capable hardware. If a required choice is missing,
  exit nonzero before making changes and say which option to supply. Every
  choice has a flag or environment setting. Document exit codes and print a
  short result summary. The first-node recommendation is in
  [Front Door §2.1](DREAMFERENCE_FRONTDOOR.md#21-install-roles).
- Put build-time completions from the CLI definitions in every install
  channel for Bash, Zsh, Fish and PowerShell. Keep the existing install
  directory. The script shows the PATH entry before adding one marked line
  to a supported shell startup file. A second install on the same account
  refuses, identifies the current channel and gives the removal command.
  Move channels by removing the old install and then installing the new one.
- Use three-part versions and `-rc.N` for candidates. Stable is the default.
  Support named older versions on script and npm installs. The cask exposes
  the latest release. Public candidate publication starts with 0.9.14 and
  requires the owner's approval at that time.
- Manager-owned installs refuse `ragon update` and its rollback form before
  downloading or changing anything. Print that install's manager command.
  Install an older version through the manager if it offers one. For the cask,
  use the available release or switch to the script for a specific version.
  Script installs use [the update and rollback rules](DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md).
  The quiet, anonymous release notice runs at most weekly outside sessions.
  It is off when the user disables it or sets `/airgapped on`. Node updates
  require a person at the node or in Admin. Pair clients and nodes one release
  apart in both directions. Beyond one release, refuse and name the versions
  the user needs to bring closer.
- Use `ragon uninstall` for script installs and the manager's removal procedure
  for managed installs. Remove owned programs, app, links, services and the
  marked PATH line. Keep user data and models by default and print where
  they remain. An explicit `--purge` removes those as defined in #4927.
  Manager removal must also clean up components installed on first start.

### 1.3 Release gates and later versions

Verify the GitHub release before automatic publication at promotion. Keep the
release signing key and apply channel-native verification as well, including
npm provenance and the Homebrew checksum. Inventory the final artefacts and
their sizes and list each channel's publication result in the release notes.
Refresh winget at promotion and publish the editor extensions through their
approved accounts. An editor extension on a machine without the CLI offers a
one-click install and shows the command.

Each channel passes the clean-guest proof before its own publication. A failing
proof holds that channel. A proven channel whose publication fails is retried
three times over 24 hours, then becomes a human task. The release can proceed
with proven channels. A bad published release is deprecated where the channel
supports it, its latest alias is moved back, and a fix follows. Keep the
published files. The coordinator may move the alias back and informs the owner
within the hour. Fix releases support the latest release before 1.0.

The owner sets up the npm organisation and trusted publishing, editor store
accounts and Homebrew tap access. In 0.9.14 add apt with separate `ragon` and
recommended `ragon-desktop` packages, the company MSI, native Linux engine and
Mac and Windows OS signing. Keep OS signing certificates and the later apt
repository key in the hosted release environment, separate from the release
key. The offline bundle and internal update source are in 0.9.15. Keep the
company proxy work beyond standard settings for that release. The other Linux
package formats and a second download source wait until at least 1.0. Proof on
six Linux distributions is planned for 2.0.

### 1.4 Tests to write first

1. On supported targets exercise each script entry point, explicit role,
   interactive role prompt, client-only default, unattended refusal when the
   role is missing, and checked download. Reject tampered installers, archives,
   and language dependencies before they change the active install. Verify
   upgrade from 0.9.12 with the same managed or script ownership.
2. Install npm on each supported system with lifecycle scripts disabled and
   install the cask on a clean Mac. Check the platform programs and cask app.
   Start without the optional components, then test success, no network,
   an invalid checksum, interruption, retry and air-gapped start. Check that
   nothing unverified becomes active and that the CLI remains usable.
3. For each manager, exercise the update and rollback refusals, including
   through a launcher link and with update notices disabled. Check that the
   correct manager command appears before any fetch or write. Exercise
   manager upgrade, a second install, channel change, uninstall twice and
   explicit purge. Check which paths and services remain after each operation.
4. Test stable selection, explicitly named versions, weekly notice controls
   with a fixed clock, both directions of one-release client and node
   compatibility, rejection beyond that window, and a node with no manual
   update request. Start both client-image architectures as non-root with
   an explicit mounted data location.
5. For each release channel record the clean-guest install, start, sign-in,
   one task, update from 0.9.12, and uninstall. Use Ubuntu 24.04 for Linux.
   Cover all required first sign-ins under
   [AUTH §18.1](DREAMFERENCE_AUTH.md#181-first-sign-in-on-a-fresh-machine-release-gate-from-0913).
   Missing or wrong-head channel receipts block that publication. Missing
   mandatory sign-in receipts fail release preflight. Exercise publication
   retries, deprecation and alias rollback without deleting release files.

### 1.5 Draft install-page text

> Start with the Ragon install script for your system. You can also install
> the client with npm, the Mac Homebrew cask, or a supported Windows package
> manager. Use the script to set up a node. On a machine that can run a node,
> the script asks which role you want. Choose the role explicitly for an
> unattended install.
>
> On first start, Ragon sets up any missing desktop or admin components and
> checks the downloads. If an optional download fails, you can still use
> the CLI and Ragon will try the download again at the next eligible start.
> The Mac cask includes the unsigned app. See its quarantine instructions.
>
> Use the same install channel to update or remove Ragon. Removal keeps your
> user data and models unless you explicitly purge them. Linux support is
> tested on Ubuntu 24.04. Other Linux distributions are expected to work and
> are untested.
