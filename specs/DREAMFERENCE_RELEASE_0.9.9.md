# Ragon 0.9.9 "Bakunawa" — release notes

Version 0.9.9, cut day 2026-11-29, built from the sixth release candidate (`v0.9.9-rc.6`, 0cf72003d) on the arm64 build box and hosted runners. The description between the two rules is the GitHub release text; `scripts/release_notes.py` prints it. This one's codename is Bakunawa. The candidate notes `specs/DREAMFERENCE_RELEASE_0.9.9-rc.1.md` to `-rc.6.md` are merged here into one text for a node or client that updates from 0.9.8.1.

Range: `git log v0.9.8.1..v0.9.9-rc.6` (302 commits). There is no new engine image: the 0.9.7 image stays pinned (`ragon-serve@sha256:f4391e2e`, ragon-engine 46ab4259). Everything in `specs/DREAMFERENCE_RELEASE_0.9.8.1.md` still applies, except where this file changes it.

---

## Ragon 0.9.9 "Bakunawa"

**Ragon 0.9.9 brings user accounts to the node.** A node now starts with accounts on: you make the first account on the node, sign in from any machine, and use your own API keys. A secondary node signs people in through its primary's accounts. The engine is unchanged; update the client and keep the 0.9.7 image.

### What you will notice

- **The first account is made on the node.** On its first interactive start with no account yet, the node asks you to make one, in the terminal or in the desktop window there. That account is the admin of the node. Until it exists, everything runs without sign-in. Another machine says in one line that the first account is made on the node itself (run `ragon` in a terminal there, or `ragon-admin node user add <name>`), and `ragon web` shows the same sentence.
- **You sign in once.** A launcher on any machine signs in to the node's account with `ragon login` and a password, or with the git-hosting account on a node that has one. The sign-in renews itself every hour, so it keeps working. `ragon login status` says "Session expired" when the session can no longer be renewed. Unattended runs (`ragon exec`, Night Shift and the like) never ask.
- **Your own API keys.** The Account page and the `/apikey` command list, create and revoke the signed-in user's own keys. A new key is shown once. A user sees and revokes only their own keys.
- **Secondary nodes use the primary's accounts.** `ragon-admin node primary <name or id>` pins only a node that advertises itself as the primary. It checks the node's certificate and prints its SHA-256 fingerprint, so you can compare it on both machines. A name that several nodes advertise is refused. On a secondary, `ragon-admin node user ...` is refused, and a key revoked on the primary stops working there at once.
- **Clients sign in over HTTPS only.** A client uses the node's HTTPS name found on the network, checked against the node's certificate authority. It never falls back to plain HTTP for a sign-in, and no password goes over plain HTTP to another machine. A node that refuses plain sign-in traffic says so and says what to check. `ragon node use` prints why it kept a node on plain HTTP when it did.
- **The web page serves HTTPS from the first start.** On a new or upgraded node, the model server's first start restarts a web page that is still on plain HTTP, once. A task running in the web page at that moment is cut off, and open tabs reconnect after a few seconds; sign-ins are kept.
- **The real version everywhere.** `--version`, the session header, the status card and the node's advertisement print the release's own number, including a patch release such as 0.9.8.1.
- **Nothing leaves for the Codex vendor's servers.** Every session runs with feedback uploads off and with the realtime address pointed at the node. Before, a program that talks to `ragon app-server` directly could reach the vendor's API host or error service; Ragon's own programs never did.

### Before and after you update

1. Install 0.9.9 (`ragon update`, or the installer).
2. **Phones pair again, once.** 0.9.9 drops the phone pairings of earlier releases the first time its chat bridge starts on a node with accounts on. Before it drops anything, it saves the old files as `<name>.bak-<date>` beside them (`telegram.json`, `discord.json`, `bindings.json`). Pair each phone again with `ragon chat telegram pair` or `ragon chat discord pair` on the node, then send the `/pair` line it prints to your bot.
3. **A secondary pinned with an earlier release:** run `ragon-admin node primary <primary>` once on it after the update. Until then it refuses the primary's keys.
4. **Move accounts before you change roles.** A node that was a primary and is pinned to a new primary keeps its own accounts on disk but no longer serves them. Move them first with `ragon-admin node user export` and `import`.
5. **To keep the old behaviour without accounts,** set `enabled = false` under `[accounts]` in `~/.config/dreamference/config.toml`. Details: `specs/DREAMFERENCE_AUTH.md` and `docs/dev/accounts.md`.

### Measured

**SWE-bench Verified slices on the release candidate.** One run per slice on 0.9.9-rc.6, on this machine class only; this is not a leaderboard score. Slice 1 27 of 39, slice 2 59 of 88 (a partial run), slice 3 69 of 105, slice 4 69 of 104. Compared like for like with the 0.9.8 reference set, every slice is within its spread: no regression.

**Ragon builds Ragon (RBRB).** Week 2026-W48 (11-23 to 11-29): 14.2 % of generated tokens were Ragon's against a 9 % gate, which passed.

### Since 0.9.8.1

- **Accounts:** on by default. The first account is made on the node and makes it the primary. The accounts service runs beside the gate as a user unit and restarts with every server start.
- **Desktop and `ragon web`:** the desktop window creates the first account, signs in and signs out. `ragon web` passes account requests on and shows a refusal as a plain sentence. The Account page shows an error when the key list cannot be loaded, not an empty table.
- **Launcher:** an interactive start on a node with no account opens at the first account's form. `ragon login status --json` gives the account state to a desktop window. No warning about an unknown setting at every start.
- **Git-hosting sign-in:** works on a node with accounts. A secondary's git hosting keeps its own local sign-in in 0.9.9.
- **Linux package:** the arm64 package is `ragon_0.9.9_arm64.deb`.
- **Fixes:** importing `dreamference.hardware` first no longer fails.
- **Checks:** the fleet test run passed 16 of 18 checks on five secondary nodes; the two others need a person at the screen. Own API keys and the hour-long sign-in were checked on running nodes and on client machines.
- The rest of the changes are tests, code-quality clean-ups and docs.

### Coming in 0.9.10

A secondary asked for a new API key will pass the request to the primary, so keys can be made on any node.

### Known issues

- **Create API keys on the primary.** A secondary refuses to create a key and says to do it on the primary: use `/apikey new` or the Account page there. Listing and revoking work on a secondary.
- **A revoked key** stops at once on the accounts pages and within a minute on the model API.
- **A secondary whose primary is unreachable** refuses a key it has not seen before. This is intended.
- **A node name ending in `.local`** can take several seconds to look up on a client on some networks. A fix follows in the next release.
- **Two error lines per `ragon exec`** about a tool server that answers "not found" appear in the log on clients. The command works; the lines are noise.
- **On one older client machine the first `ragon login` attempt failed and the second worked.** The cause is not known yet.
- **Not checked by a person for this release:** the desktop app's sign-in form and its About window, and using a phone through the Discord bridge.

### Known limits

The 0.9.7 engine image is unchanged, so its limits are too: FP8 KV cache stays off by default and the 24-row speculative tree stays off. The limits of 0.9.0 still apply: models are served on a GB10 only, one model is served at a time, and the messenger bridges are off until you turn them on.

---

**Checklist:** not part of the release text.

- [ ] Engine image pin on main is still `f4391e2e`.
- [ ] The assets are built and signed (`specs/DREAMFERENCE_RELEASE_SIGNING.md`).
- [ ] The Linux package is published as `ragon_0.9.9_arm64.deb` and listed in SHA256SUMS under that name.
- [ ] The release is not flagged as a pre-release and becomes "Latest"; `ragon update` offers 0.9.9.
- [ ] `ragon --version` and the node's advertisement print 0.9.9.
- [ ] The release date in `CHANGELOG.md` matches the dispatch day.
- [ ] The dry run of the chain is green.
