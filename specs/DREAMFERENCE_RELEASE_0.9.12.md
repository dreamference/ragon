# Ragon 0.9.12 — release notes

Release notes for version 0.9.12. The 19 translations go in `docs/releases/0.9.12/` once this English text is
final; the release job makes `en.md` from this file.

---

## Ragon 0.9.12

**Ragon 0.9.12 updates node browser isolation and scheduled task phone reports.**

### What you get

- **When you sign out of the web page, you stay signed out.** In 0.9.11 a sign-in refresh that was still on its way could bring the session back. The other sign-in refresh limits of 0.9.11 are fixed too: an old copy of a browser's refresh token stops working about 30 seconds after its replacement, and a refresh that answers for another account ends the session. A short outage of the accounts service while the page renews your sign-in does not sign you out.

### Before and after you update

- **M3 and M4 Macs with at least 48 GB can be installed as untested nodes.** The fit check, installer, node status and admin dashboard identify the chip as untested. Confirm once in the installer or pass `--accept-untested-chip` for an unattended node install.
- **A Linux machine that you added with `ragon-admin node add` now answers only its primary and itself.** Before, it still answered everybody on your network. Its own web page, desktop app and `ragon` keep working on the machine itself. If you added it with 0.9.11 or earlier, run `ragon-admin node add` again on the primary once both machines have this version.
- **Your personal browser stays untouched on a node.** Even when you work directly on a node with a screen, browser sessions on a machine with a `node-id` file now always use Ragon's clean browser instead of attaching to your own browser.
- **Scheduled task results go to a paired phone only when you turn them on for that task.** Phone reports from automations are now off by default after updating; add `bridge = true` at the top of `~/.ragon/ragon-automations/<id>/ragon.toml` (`ragon automations list` shows the id) for each task that should send results to your phone.

---

Release checklist: the steps in `docs/dev/release-runbook.md`.

Known limit of the release checks: the packaged Stop and Revert test on macOS runs on GitHub's `macos-15`, not on our
own Mac (tracker #1321).
