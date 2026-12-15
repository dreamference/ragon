---
title: What is planned for Ragon?
description: What is planned for Ragon?
---

# What is planned for Ragon?

Work that is planned or designed for upcoming releases. Nothing here is a commitment to a date beyond what is explicitly announced.

Already shipped in 0.9.9.2: the code index (`ragon-code`, offered to the agent
as tools), the local document index (`ragon-docs`, [Your documents](../extend/documents.md)), Gmail, Google
Drive and Calendar in `/apps`, local node accounts ([Accounts](../nodes/accounts.md)), the desktop app's Work window (including review, git worktrees and
settings pages), setting up more DGX Spark machines (`ragon-admin node provision`), and observation masking with
a per-output cap (built, off by default).

<strong class="new-0910">New in 0.9.10</strong> (0.9.10 is coming in December 2026; until it is tagged, the release installer installs 0.9.9.2): node platforms (Linux on AMD Ryzen AI Max alongside DGX Spark, and Apple silicon Mac on M5 Max and M5 Pro and Windows 11 on AMD Ryzen AI Max in 0.9.10.1, about a week later; see [Nodes](../nodes/overview.md)), paged KV and copy-on-write true fork in `ragon-serve`, [Admin mode](../apps/admin.md) in `ragon web` and the desktop app, the [VS Code extension](../ide.md) (`dreamference.ragon`), Scheduled Automations (`ragon automations`), offline Desk work for `.docx`/`.xlsx`/`.pptx`/PDF files (`ragon desk`), and controlled headless browser sessions (`ragon browser`).

## Planned for 0.9.11 on Apple silicon and AMD nodes

- **Image input on Apple silicon Macs**: the Mac node (0.9.10.1) serves text requests and refuses image attachments with HTTP 400; vision support on Metal arrives in **0.9.11**.
- **Faster Metal prompt reading and multi-stream decoding**: closing the remaining prompt-reading and four-stream decode gaps on M5 Max and M5 Pro.
- **Image input on HIP nodes**: vision support for Windows 11 and Linux on AMD Ryzen AI Max (`gfx1151`).

## Code signing and editor marketplaces

- **Signed macOS and Windows desktop builds**: Apple Developer ID notarization for the macOS `.dmg` and Authenticode signing for the Windows 11 installer.
- **VS Code Marketplace listing**: publishing `dreamference.ragon` on the stock VS Code Marketplace alongside Open VSX and the release `.vsix` (planned for version 1.0).

## The Work window, continued

*Status: Phases 1–3 built; Admin mode and Desk view arriving in 0.9.10.*

The desktop app's **Work** window drives `ragon` sessions: chats, approvals, diffs, review, git
worktrees, settings pages, Stop, steer and undo. Still to come: choosing a model directly from the conversation window.

## Keeping long tasks inside the context window

*Status: built, off by default; being measured.*

Unattended runs (Night Shift, benchmarks) fill the context mostly with old command output. Hiding
outputs older than the last few, and capping any single output, roughly halves how often a session
has to summarise itself on recorded runs. It becomes the default once a benchmark shows it does not
cost results.

## Returning features, locally

Features that Ragon hides because they depend on a vendor's cloud, kept in the build so they can
come back on local infrastructure:

- **`cloud`:** running tasks on a private cloud.
- **`remote-control`:** driving sessions from another device through a relay you host.
- **Voice in the terminal agent:** local speech-to-text already serves the microphone in the app and
  in `ragon web` (`ragon-admin voice start`).
