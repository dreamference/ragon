# Ragon 0.9.12 — release notes

Release notes for version 0.9.12. The 19 translations go in `docs/releases/0.9.12/` once this English text is
final; the release job makes `en.md` from this file.

---

## Ragon 0.9.12

**Ragon 0.9.12 updates node browser isolation and scheduled task phone reports.**

### What you get

- **When you sign out of the web page, you stay signed out.** In 0.9.11 a sign-in refresh that was still on its way could bring the session back. The other sign-in refresh limits of 0.9.11 are fixed too: an old copy of a browser's refresh token stops working about 30 seconds after its replacement, and a refresh that answers for another account ends the session. A short outage of the accounts service while the page renews your sign-in does not sign you out.

### Before and after you update

- **A Linux machine that you added with `ragon-admin node add` now answers only its primary and itself.** Before, it still answered everybody on your network. Its own web page, desktop app and `ragon` keep working on the machine itself. If you added it with 0.9.11 or earlier, run `ragon-admin node add` again on the primary once both machines have this version.
- **Your personal browser stays untouched on a node.** Even when you work directly on a node with a screen, browser sessions on a machine with a `node-id` file now always use Ragon's clean browser instead of attaching to your own browser.
- **Scheduled task results go to a paired phone only when you turn them on for that task.** Phone reports from automations are now off by default after updating; add `bridge = true` at the top of `~/.ragon/ragon-automations/<id>/ragon.toml` (`ragon automations list` shows the id) for each task that should send results to your phone.

### Known issues

- **The advisor on two DGX Spark reads long questions slowly.** It now holds its weights at 8 bits, which writes faster but reads a question about 1.8 times more slowly than 16 bits: 206 s against 116 s for 40,000 tokens (two DGX Spark, medians of ten questions; [all numbers](../docs/dev/advisor.md)). The next release fixes it. If you mostly ask long questions, set `advisor_8bit_weights = false` under `[features]` in the Dreamference config on both machines and run `ragon-admin advisor setup` again on both.
- **No new desktop app for Windows on Arm.** This release has no desktop app for Windows computers with an Arm processor; an app that you already have stays as it is. The `ragon` terminal program for these computers is included.

---

Release checklist: the steps in `docs/dev/release-runbook.md`.

Known limit of the release checks: the packaged Stop and Revert test on macOS runs on GitHub's `macos-15`, not on our
own Mac (tracker #1321).
