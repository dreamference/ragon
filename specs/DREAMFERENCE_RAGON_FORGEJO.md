# Ragon Forge: a Forgejo forge on the primary node

**Status:** P0–P2 core built in 0.9.9–0.9.12; **updated by 0.9.13 owner rulings (2026-12-26, 2026-12-29, 2026-12-30; §0.1, §10, §11):**
- **Forgejo stays** as a separate shipped program (not linked; second named copyleft exception beside Windows git, tracker #5468, #5476; Gitea switch #5474 withdrawn).
- **Primary (first node) only, no live mirrors (#4463, §10):** the forge runs on the first node (the primary) only and moves with the primary by restore. Follower nodes run no mirror; existing mirrors are stopped and disabled on update without deleting data. One paired non-advisor node (in 0.9.13, before whole-primary backup #2246) or an external disk/share folder receives the nightly backup, and `ragon-admin forge restore` restores explicitly only on a machine that holds the primary's role, with no automatic take-over.
- **Ragon's users, roles and tokens through one door (#4464, §11):** signed in to Ragon means signed in to the forge silently on first use, with no human forge password; Ragon's roles decide forge rights in Ragon Admin (`admin` manages, `user` pushes, `viewer` has no forge access per [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) §12.1 R2); browser, stock CLI `git` over HTTPS and agents all enter through Ragon's HTTPS door `/forge/` on the primary using Ragon sign-in and Ragon-issued tokens (closing direct LAN HTTP `3200`, user SSH `2222` and legacy Forgejo passwords/tokens, with a one-time notice on update); company sign-in reaches the forge through Ragon with no forge configuration.
- **Under the Ragon service (`specs/DREAMFERENCE_RAGON_SERVICE.md` §4.1 S4.9, §5.4, §5.7, §7.3, §8.6; tracker #5446, #2246):** the forge runs as a supervised part of the primary behind `/forge/` with socket-level loopback isolation and door-only identity (§7.3 S7.8), folds `_ragon-forge._tcp` into the primary's single announcement (§5.4), and folds its dump into the primary's single off-node backup and primary restore (§4.1 S4.9, §8.6).
- For this project's own fleet, every branch is push-mirrored to GitHub through the anonymity check, CPU gates move to the forge's runners, and the pre-rewrite history lives in a private repository that a server-side rule and a test keep off GitHub.

**Built on `next/0.9.13` (`dreamference/forge/`):** the 0.9.12 forge of record, node mirrors, `move`, `promote`, two-node backups, the GitHub mirror (`ForgeGithubMirror`), the private archive, `ragon web`'s `/forge/` proxy (`ragon-rs/web/src/forge.rs`), the primary OIDC source (`ForgeOauthClient`), the Code view in `ragon web` (§2.4), and `ForgePhone` (§2.7). **0.9.13 changes specified in §10 (#4463) and §11 (#4464) supersede §1–§8 wherever §1–§8 still describe node mirrors, `forge move`, two-node backups, or local `owner` password sign-in.** Next after §10–§11: the Code view in the desktop app, Night Shift results as pull requests, and the runners and CPU gates (P3–P4).

**Names:** post-rename (`ragon`, `ragon-admin`, `~/.ragon`). Machines are written with the repository's placeholders: `gx10-1a2b` (this project's main node), `node-b`, `node-c`, `node-d` (the other GB10s). Real names and addresses are never written here; nodes are resolved by name at use time ([NODE](./DREAMFERENCE_RAGON_NODE.md)).

**Builds on:**
- [NODE](./DREAMFERENCE_RAGON_NODE.md): the node install, the advertisement on the LAN (§3), pairing (§13.2, §18.6), jobs in capped user units, the trusted-LAN decision;
- [FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) (§1.1, R18, R38, OP35) and `specs/DREAMFERENCE_RAGON_SERVICE.md` (§4.1 S4.9, §5.4, §5.7, §7.3, §8.6): one door on the primary, no live forge on followers, primary-only backup and restore, and no retained backup copies on followers from 0.9.14 (#2246);
- [AUTH](./DREAMFERENCE_AUTH.md) (§7, §14.2) and [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) (§4.2, §11, §12): Ragon accounts, OIDC/SCIM lifecycle, and the `admin`, `user` and `viewer` roles (#2233);
- [FLEET](./DREAMFERENCE_RAGON_FLEET.md): provisioning further GB10s from an existing node;
- [ASK](./DREAMFERENCE_RAGON_ASK.md): `ragon web` and its device pairing; [DESKTOP](./DREAMFERENCE_RAGON_DESKTOP.md): the app;
- [EGRESS](./DREAMFERENCE_RAGON_EGRESS.md): the audit and its declared node services;
- [SWE_BENCH](./DREAMFERENCE_RAGON_SWE_BENCH.md) §30 and the night scheduler: nights own a machine's GPU and disk;
- [ORGANISATION](./DREAMFERENCE_ORGANISATION.md): the 15 team roles;
- `docs/dev/host-safety.md`: anything beside a resident model server bounds its memory;
- the anonymity rules (`tests/test_anonymity.py`, the local denylist, the pre-push guard).

**Why.** Three things happened in one week:
- **An identifier leaked:** an agent's working branch put a real host name into a spec on public `main`.
- **Branches went stale:** after the history rewrite, about 200 local branches still pointed at the old history.
- **CI ran out of room:** GitHub's download limit refused a release download on a test box, and every CI gate ran on one machine (`gx10-1a2b`), competing with the model server.

A forge on the nodes that already run day and night fixes all three for this project, and gives every Ragon owner the same thing: their code on their own node, Night Shift's branches as pull requests in a web UI, and their GB10 as a CI machine.

---

## 0. Decisions

1. **Forgejo, part of the node install, on by default.**
   - `ragon-admin node` install and enable start a Forgejo instance (**0.9.9–0.9.12:** on every node; **from 0.9.13:** on the primary node only, §10), in Docker from `codeberg.org/forgejo/forgejo`, pinned by digest in the release like every image Ragon runs ([DOCKER](./DREAMFERENCE_DOCKER.md)).
   - The release line is the current long-term-support one when a Ragon release is cut. Once the latest stable is v15. Stable lines get three months of fixes; the first-quarter line each year gets long-term support.
   - The off switch is in §2.5.
2. **From 0.9.13, the primary (first node) is the only node that runs a forge (#4463, §10).** *(Supersedes 0.9.12's read-only mirrors on every other node, `forge move`, and follower `forge promote`.)*
   - The primary is **the first node set up** (in this project's fleet, `gx10-1a2b`). It holds the writable repositories, issues, pull requests and the Actions queue.
   - No follower node runs a live copy or pull mirror. On update, existing mirrors are stopped and disabled without deleting their files, and the operator is told once (§10.2).
   - The forge moves with the primary by restore: one paired non-advisor node (in 0.9.13, before whole-primary backup #2246) or an external disk/share folder receives the nightly backup, and `ragon-admin forge restore` restores explicitly only on a machine that has taken the primary's role, with no automatic take-over (§10.2–§10.5). (A read-only live copy on a designated warm standby belongs to post-1.0 standby work, #2244 / `specs/DREAMFERENCE_RAGON_SERVICE.md` §8.6, not 0.9.13.)
   - Two writable instances never serve the same repository: Forgejo has no multi-writer replication, and this spec doesn't invent one.
3. **One door on the primary, and Ragon's accounts only (#4464, §11).** From 0.9.13 when Ragon accounts are active, Forgejo listens on loopback only behind the primary's HTTPS door `/forge/`, closing direct LAN HTTP `3200` and user SSH `2222` (aligned with `specs/DREAMFERENCE_RAGON_SERVICE.md` §7.3). Anonymous access is off; human accounts have no forge passwords, are created silently on first Ragon sign-in, take their rights from Ragon's roles (`admin` manages, `user` pushes, `viewer` has no forge access), and use Ragon-issued tokens over HTTPS for stock CLI `git` and agents (§11).
4. **Bounded beside the model server.** One container per node, capped at 1 GiB of memory and one CPU share, using SQLite. Data lives under `~/.local/share/dreamference/forge/`. A runner job never starts a model server, and never touches a GPU without that node's GPU lock (§4.3).
5. **Runners on every node, CPU first.** Each node runs a Forgejo Runner registered with the forge of record, with labels for what the node has. CPU gates (pytest, cargo tests in an export, npm) move there and spread across the nodes. GPU jobs follow under the GPU lock and outside nights (§4.3).
6. **GitHub mirroring is a per-repository choice in the product, off by default.** For this project's own fleet, it's on for every branch (§3.2). Private repositories can never be mirrored out, by a server-side rule with a test (§5.3).
7. **Upgrades follow Ragon releases.** Each release pins the Forgejo and runner digests. `ragon update` (or `ragon-admin node update`) pulls the new image, takes a `forgejo dump` first, then restarts. It never skips a Forgejo major version without running that version's migration path, and it refuses a downgrade.

### 0.1 Decided by the owner

| # | Decision | Answer |
|---|---|---|
| O1 | Instances on every node | **0.9.12:** forge of record on main node + read-only mirrors on other nodes. **0.9.13 ruling (2026-12-26 & 2026-12-30, #4463, §10): primary (first node) only, no live mirrors;** one paired node (0.9.13) or external disk/share folder holds the nightly backup; moves with the primary by explicit `forge restore` on a machine holding the primary role; existing mirrors stopped and disabled on update |
| O2 | Which node is the forge of record | **The first node set up (the primary,** here `gx10-1a2b`**);** `forge move` and follower `forge promote` are retired in 0.9.13 (§10.2), and another machine takes over only when it takes the primary role and runs `forge restore` (§10.2) |
| O8 | Users, roles and tokens | **0.9.13 ruling (2026-12-26 & 2026-12-29, #4464, §11):** same users, roles (`admin` manages, `user` pushes, `viewer` has no forge access per [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) R2) and sign-in as Ragon through the primary's HTTPS door `/forge/`; no human forge passwords, direct LAN HTTP or user SSH; silent first-use creation; stock CLI `git` and agents use Ragon-issued tokens ended at once on removal, suspension or viewer demotion; company sign-in inherited through Ragon |
| O9 | Shipped binary & service | **2026-12-29 rulings (#5468, #5476, #5446, #2246):** Forgejo stays as a separate program (second copyleft exception beside Windows git); runs on loopback behind `/forge/` and under the Ragon service gains closed-socket door-only identity, single announcement and whole-primary backup (`specs/DREAMFERENCE_RAGON_SERVICE.md` §4.1 S4.9, §5.4, §5.7, §7.3, §8.6) |
| O7 | Storage on the forge of record | **Sized for a tight disk:** `gx10-1a2b` runs near its 150–175 GB floor, so the forge keeps a 10 GB budget there, with logs, artefacts and dumps capped and dumps stored off-node (§5.2) |
| O3 | What reaches GitHub | **Everything, for this project's fleet:** every working branch, abandoned ones included, push-mirrored to GitHub to maximise the public commit count. Every push to the forge goes through the anonymity check first. Private repositories are never mirrored |
| O4 | CI | **CPU gates move to the forge's runners across the nodes;** the release pipeline stays on GitHub |
| O5 | Reach | **LAN only for now** |
| O6 | Pre-rewrite history | **A private repository on the forge of record,** excluded from any GitHub mirror by a server-side rule, with a test proving it can't be pushed out |
| — | When | **Spec now; building later** |

---

## 1. What runs where

| Node | Forgejo | Runner labels | Notes |
|---|---|---|---|
| Main node: the first node set up (`gx10-1a2b` in this project's fleet) | **forge of record** | `gb10 arm64 docker` (CPU jobs) | Serves the owner's model; GPU jobs here only if the owner allows (§4.3) |
| Every other node (`node-b`, `node-c`, `node-d`) | *0.9.12:* read-only mirror · *from 0.9.13:* **none** (§10) | `gb10 arm64 docker gpu cuda-13` | Nights by night, engine windows by day; GPU jobs under the lock |

The forge of record is the first node set up (the primary). In this project that is `gx10-1a2b`, which has the tightest disk in the fleet (§5.2). *(0.9.12 only: `ragon-admin forge move <node>` handed the role to another node, §6.1; from 0.9.13 `forge move` is retired and the forge moves only with the primary by restore, §10.2.)*

Clients (laptops, the AMD box, the Mac) run no forge; they use the main node's.

## 2. The product: what a Ragon owner gets

### 2.1 On install *(0.9.12 baseline; mirror setup retired in 0.9.13 by §10)*

`ragon-admin node enable` (which `install.sh` runs on a node; `ragon-admin forge on` directly):
- pulls the pinned image (`codeberg.org/forgejo/forgejo:15.0.11-rootless` by digest, `dreamference/forge/forge_container.py`) and writes `app.ini` (§2.3, `ForgeAppIni`);
- starts the container as a user unit, `ragon-forge.service` (`ForgeService`), alongside `ragon-forge-tick.timer` (10 min), `ragon-forge-backup.timer` (06:30, record only), `ragon-forge-check.timer` (monthly `restore --check`) and `ragon-forge-mirror.path`;
- advertises the forge on mDNS as `_ragon-forge._tcp`, with the node id and `role=record` or `role=mirror` in its TXT record (`NodeServiceFile.render(forge=(role, 3200))`).

On a mirror node, it finds the forge of record by that record, creates a `mirror` account there with a read token, and sets up pull mirrors of every non-private repository (every 10 minutes, plus on a webhook from the record).

### 2.2 The first account, with no default password *(0.9.12 baseline; `owner` password, direct LAN `:3200` and user SSH `:2222` superseded in 0.9.13 by §11)*

- **The owner's account is created at install** as `owner`, with a generated 24-character password. It's shown **once**, in the terminal at the end of `node install`, and stored on the node at `~/.config/dreamference/forge/owner-password` (0600) so `ragon web` can show it again to a paired device. It's never shown on the LAN without a paired session.
- **Paired devices sign in without the password** (built). A device paired with the node through `ragon web` (a one-time code) with the `control` scope, or the machine's own `ragon web open` session, sees the forge at `ragon web`'s `/forge/` already signed in as `owner`. A `watch` device is refused.
  - **How:** `ragon web` signs in to the forge itself, with Forgejo's sign-in form and the owner's password file, and keeps the forge's cookies in the server; the browser never gets one. Cookies aren't kept apart by port, so a forge cookie handed to the browser through `ragon web` would also sign it in on the forge's own port, and revoking a device wouldn't end it.
  - **Not the reverse-proxy header:** Forgejo checks no source address for it, and any process on the node reaches the forge's port, so `ENABLE_REVERSE_PROXY_AUTHENTICATION` stays off.
  - **Same origin, stated plainly:** `/forge/` shares `ragon web`'s origin, which the phone's HTTPS front needs (one name). A script injected into a forge page could therefore drive `ragon web` as the device does. Forgejo sanitises what it renders and serves raw files under a sandboxing policy of its own; the proxy adds a policy that keeps every load on the origin (a README's badge from another site is blocked). A separate origin is the remedy if this is ever judged not enough.
- **Direct access:** the port is reachable on the LAN for git over HTTP, the API and SSH, at its root (`http://<node>.local:3200/<owner>/<repo>.git`). The web UI is for browsers through `/forge/` only: on the direct port its links point under `/forge/` and don't load. Git over HTTP also passes through `/forge/` with the client's own credentials (so the clone URL the forge shows works), on the LAN and loopback names only, never on an overlay front.
- **SSH keys:** `ragon-admin forge key add <file>` adds a key to `owner`. A paired client's `ragon` adds its own key at pairing time, so `git push forge` works from a laptop without setup.
- **Admin account:** a separate `forge-admin` with its own generated password, stored like the owner's. It's used only by `ragon-admin` for maintenance, never shown in the UI.
- **The phone account:** `ragon-phone`, created with the others, used only by `ragon web` for repo work from phone chats; write access to every repository, never on a protected branch's push allowlist unless the owner allows `main` for that repository (specs/DREAMFERENCE_RAGON_CHAT_REPOS.md §4.2).
- **Team accounts:** this project's fleet adds the 15 ORGANISATION team users, so agents commit and push as the team that owns the change. The product adds none by default.

### 2.3 Configuration (generated, not edited by hand) *(0.9.12 baseline; LAN/SSH listeners and mirror settings superseded in 0.9.13 by §10 and §11)*

- **Database and server:** `DB_TYPE = sqlite3`; `ROOT_URL` is `http://<node>.local:3100/forge/`, `ragon web`'s path. Forgejo still serves at its own root (measured on 15.0.11: the path only prefixes its links), so `ragon web` takes `/forge` off on the way in, and git, the API and the mirrors keep the direct port's root; `HTTP_PORT = 3200`; `START_SSH_SERVER = true` on port 2222 (Forgejo's built-in SSH; the host's sshd is untouched).
- **Bind address:** `HTTP_ADDR` and `SSH_LISTEN_HOST` are each advertised interface's address, resolved at start, never stored. They're regenerated when the advertisement changes, the same moment `ragon web` re-binds.
- **Access:** `DISABLE_REGISTRATION = true`, `REQUIRE_SIGNIN_VIEW = true`, `DEFAULT_PRIVATE = private`.
- **Reverse-proxy sign-in:** off; `ragon web` signs in with the form and keeps the cookies (§2.2).
- **Updates and mail off:** `[cron.update_checker] ENABLED = false`; mail off; no telemetry (Forgejo has none).
- **Mirrors:** `[mirror] ENABLED = false` on the forge of record (it needs no pull mirror, and Forgejo 15.0.11's API accepts a push mirror even with `DISABLE_NEW_PUSH = true`, so `[mirror]` is disabled there and every tick deletes any push mirror it finds; `ForgeAppIni`, `ForgeRepositories.remove_push_mirrors`); `[mirror] DEFAULT_INTERVAL = 10m` on mirror nodes. Push mirrors to GitHub run through the host job `ForgeGithubMirror` only for repositories that aren't private (§3.2, §5.3).
- **Actions:** `[actions] ENABLED = true` on the forge of record.
- **Secrets:** generated at install into the data folder (0600). They never enter a repository, a log or a memory note.

### 2.4 What the owner sees

- **`ragon web` and the desktop app:**
  - **A "Code" entry:** the forge's web UI inside the app's window, through the `/forge/` proxy, signed in. Navigation is locked to the forge's paths, the same lock-down as the app's other views. **Built in `ragon web`**: a Code entry beside Ask and Work opens `/forge/` in the same tab, offered only when the node has a forge and the device has `control` (`GET /api/forge`). **The app's window waits for the owner's choice:** the app signs in to nothing and no longer loads `ragon web` (DESKTOP), so it needs either a credential of its own or the system browser.
  - **The node's status page** lists the forge: on or off, role (record or mirror), mirror freshness, runner health, last backup.
  - **Night Shift results** arrive as pull requests on the forge, alongside the existing branch and `ragon night apply`. The morning report links to them.
- **`ragon node list`** shows each node's forge role.
- **`ragon-admin forge status`** gives the same information on the command line (§7).

### 2.5 The off switch

- **`ragon-admin forge off`** stops the unit, removes the mDNS record and keeps the data. **`on`** brings it back.
- **The setting** is `[forge] enabled = false` in the node's config (`~/.config/dreamference/config.toml`, never the repository), with `DREAMFERENCE_FORGE=0` as an environment override. `ragon-admin node enable --no-forge` skips setting it up.
- **Off on the main node** means the mirrors stop syncing and show "forge of record is off". Nothing is deleted.
- **At `/airgapped on`:** the forge keeps running on the LAN, but its outbound mirrors to GitHub stop (§5.4).

### 2.6 Memory beside the model server

- The forge's container (1 GiB cap) and the runner's container (256 MiB, plus per-job caps, §4.1) are added to the side-service allowance `check_host_safety()` uses before a model load. The pre-load refusal names them when they're why a load doesn't fit.
- The PSI watchdog's kill path is unchanged: the forge and runner are ordinary capped containers, and the model server keeps priority.
- The forge idles at about 150–300 MB on SQLite; the cap is headroom for large pushes and repository indexing.

### 2.7 What other services get from the forge (the interface)

For `ragon web`'s repository service (specs/DREAMFERENCE_RAGON_CHAT_REPOS.md §4) and anything else on the node:

| What | Where |
|---|---|
| The forge's base URL for git and the API, on the node | `http://127.0.0.1:3200` (`server::Config::forge_url`, `None` meaning that; tests point it at a stand-in) |
| Links a person opens | `/forge/<owner>/<repo>`, `/forge/<owner>/<repo>/pulls/<n>`, relative to `ragon web`'s origin |
| The phone account | `ragon-phone`: write access to every repository, read on an archived one, made and kept by the forge of record's setup and its ten-minute tick (`ForgePhone`) |
| Its token | `$CODEX_HOME/web/forge-phone-token` (`~/.ragon/web/`, 0600 in a 0700 folder), scopes `write:repository`, `write:issue`, `read:user`, `read:organization`; written once, never elsewhere |
| `main` | Each repository's default branch is protected: only `owner` and `forge-admin` push, plus `ragon-phone` where `[chat_repos] allow_main` in the user's own config names the repository; merging a pull request is open to anyone with write access |

On a mirror node the phone account and its token aren't made yet: phone repository work runs on the forge of record's node for now.

## 3. Repositories

### 3.1 On the forge of record

| Repository | Visibility | Mirrors |
|---|---|---|
| `ragon` | Writable; agents push every branch here | **Push mirror to GitHub, every branch and tag** (§3.2) |
| `ragon-engine` | Writable | Push mirror to GitHub, every branch and tag |
| `codex` | Writable (the fork's branch) | Push mirror to GitHub |
| `archive-pre-rewrite` | **Private, admin and owner only** | **None, ever** (§5.3) |
| `memos` | **Private** | **None, ever** |

Every mirror node pull-mirrors every non-private repository from the forge of record. Private repositories reach mirror nodes only through the nightly backup (§6), never as browsable mirrors.

### 3.2 Everything to GitHub (this project's fleet, O3)

- **The forge is the origin; GitHub is its public copy.** Agents push only to the forge, and the forge's push mirror sends every branch and tag to GitHub within a minute (push-on-commit plus a 10-minute sweep). Abandoned branches go too, to maximise the public commit count.
- **Nothing is deleted on GitHub.** The mirror pushes without pruning: forge-side branch deletions don't reach GitHub. That keeps abandoned branches and their commits public, and keeps GitHub-only refs alive. Forgejo's push mirror uses `--mirror`, which prunes, so as built (`dreamference/forge/forge_github_mirror.py`, `ForgeGithubMirror`) this project's mirror is a host job on the record (`ragon-admin forge github-mirror --run`, triggered within seconds by `ragon-forge-mirror.path` when a push's `post-receive` hook touches `data/ragon/pushed`, plus the 10-minute `ragon-forge-tick.timer` sweep) that fetches both sides into `~/.local/share/dreamference/forge/github-work/`, re-runs the anonymity check on every commit GitHub lacks, and pushes new or ahead refs one at a time without `--force` or `--prune` (originally sketched as a forge Actions job `.forgejo/workflows/github-mirror.yml`). Credentials come from `gh auth token --user <account>` via a git credential helper at push time.
- **Refs GitHub creates itself:** release tags made by `release.yml`, and the merge of a release branch back into `main`. Releases are tagged on the forge first, and `release.yml` takes an existing tag instead of creating one. A ref that still appears only on GitHub (for example a hand-made tag) is fetched back into the forge by a 10-minute pull of GitHub's tags, so the two never diverge silently.
- **Every push is checked before it exists on the forge.** A server-side `pre-receive` hook on the forge of record runs the anonymity check (`tests/test_anonymity.py`'s checks against the denylist kept on the main node, never in a repository) on every ref of every push to a non-private repository. A failing push is refused, with the matching file and line, so a leak never enters the forge, and therefore never reaches GitHub.
- **The mirror re-checks every ref before sending,** as a second layer, and stops the whole mirror run on any failure, with an issue on the forge. The existing client-side pre-push guard stays on the developer machines.
- **Rewrite rule:** the forge's history is never rewritten. If GitHub's is, the mirror is paused, the forge is rewritten with the same tool and the same id map, and the mirror resumes with one forced push per ref, after the owner's OK.

In the product, push mirroring is per repository, off by default, and never on for a private repository. The every-branch, no-prune policy above is this project's configuration, set by `ragon-admin forge github-mirror --all-branches` on this fleet only.

### 3.3 Branch hygiene

- Agents push `<team>/<topic>` branches.
- Nothing is deleted automatically, since branches are wanted on GitHub.
- A weekly forge issue lists branches idle for 30 days, for the owner's information only.

## 4. Runners

### 4.1 Install

- Forgejo Runner in its own container on every node, pinned by digest, registered with the forge of record at node install, with the labels in §1.
- Jobs run in Docker with per-label caps (CPU jobs: 8 GiB, 8 CPUs by default), with the NVIDIA runtime available only to `gpu` jobs.
- The runner needs the Docker socket. That is its one privileged part, so it accepts jobs **only from repositories on the forge of record pushed by the owner's or the team accounts**, never from forks or other users.

### 4.2 CPU gates (O4)

- **The gate workflow:** `.forgejo/workflows/gate.yml` runs on every push of an agent branch, split into parallel jobs that land on different nodes:
  - pytest (the full suite);
  - the ruff and mypy ratchet;
  - the launcher, web and chat cargo tests in an export (never in `codex/`), with sccache;
  - the desktop `npm test`, plus e2e under Xvfb.
- **Merges:** the result is a commit status, and the merge step requires it green.
- **The effect:** gates that agents now run one after another on `gx10-1a2b` spread over four nodes, and the main node's CPU stays free for builds and the model server.
- **What stays on GitHub:** the release pipeline (`release.yml`) and the nightly release dry run, which need Mac, Windows and x86 runners and the release key in GitHub's `release` environment. The forge's gate comes in addition to them.

### 4.3 GPU jobs (later phase)

A job with `runs-on: [gb10, gpu]`:
- takes `flock ~/.ragon-gpu.lock` on its node, logs a line in `~/.ragon-gpu-holds.log`, and stops and restarts that node's production model server where one exists, as the engine windows do;
- runs at most 45 minutes;
- is put back in the queue while a night holds the node (`ragon-swe-*` active, or a night claimed by the scheduler past its `not_before`).

On the main node, GPU jobs are off unless the owner turns them on, since its model serves the owner.

## 5. Safety

### 5.1 Host safety

See §2.6. Runner jobs inherit their label's caps and the runner's cgroup, and the main node's runner takes CPU jobs only, at a lower CPU weight than the model server.

### 5.2 Disk

**Measured:** the repositories are small.
- `ragon` packs to 24 MiB and `ragon-engine` to 5 MiB.
- The `codex` fork is a few hundred MiB with upstream's full history.
- The pre-rewrite bundles are 44 MiB.
- `ragon` grew by about 1,500 commits in the last 30 days, a few MiB of pack.

What grows is everything around the repositories: job logs, artefacts, dumps, and Forgejo's own indexes.

**Budget on the forge of record: 10 GB in all**, because `gx10-1a2b` runs near its floor (150 GB, and 175 GB during a SWE-bench night):

| Item | Cap |
|---|---|
| Repositories and indexes | 2 GB (alarm at 1 GB, about 10× today) |
| Job logs and artefacts | 3 GB, expiring after 7 days on the forge of record, 14 elsewhere; logs only, no build outputs as artefacts |
| Local dumps | Only the latest, about 1 GB; the 7 daily and 4 weekly copies live off-node *(0.9.12: two other nodes; from 0.9.13: one pinned backup node or external folder, §10)*, never on the forge of record |
| Headroom | The rest |

- **Enforcement:** `ragon-admin forge status` reports the forge's own use. When the forge of record's node drops below its floor plus 10 GB, the forge prunes artefacts first and then logs, and refuses new artefacts until it's back above (§10.2 preserves the newest complete dump).
- **Mirror nodes *(0.9.12 only; retired in 0.9.13, §10)*:** they keep mirrors only.
- **If the budget stops fitting:** *0.9.12:* `forge move` to a node with room (§6.1); *from 0.9.13:* expand storage or move the primary by restore onto a machine with room (§10.2).
- The runner refuses jobs while its node is below its floor: 150 GB, or 175 GB on a node running a SWE-bench night.
- Job workspaces are deleted after each job.

### 5.3 Private repositories can't leave (O6)

- **Server-side rule:** a private repository can't get a push mirror. The forge's config lists the never-mirror repositories (`archive-pre-rewrite`, `memos`, and any repository marked private), and a `pre-receive` hook on them refuses any push whose target remote isn't the forge itself. The GitHub mirror job (§3.2) skips them by name and by visibility, and fails closed if it can't read a repository's visibility.
- **The archive:** `archive-pre-rewrite` is imported once from the bundles in `~/backups/rewrite-*/`, readable by `owner` and `forge-admin` only. It's never cloned by agents, and no runner can check it out: jobs for private repositories are refused. **One exception (the owner):** a checkout `ragon web` makes at the owner's request from a phone chat, read-only for an archived repository (specs/DREAMFERENCE_RAGON_CHAT_REPOS.md §5.4).
- **The test:** `tests/test_forge_private.py`, part of the suite, runs against a throwaway Forgejo in Docker (marked like other container tests, never the real forge). It:
  - creates a private repository;
  - tries to add a push mirror through the API, and asserts refusal;
  - runs the GitHub mirror job against a local bare "GitHub" stand-in, and asserts the private repository's refs never arrive;
  - flips the visibility check to fail, and asserts the job stops instead of pushing.

  A second check runs nightly on the real forge: it lists every repository's mirrors and fails loudly if a private repository has one.

### 5.4 Egress

- **Outbound connections:** the forge's only ones are the GitHub mirror (this project) or the push mirrors the owner configured (product), and image pulls at upgrade. With no mirror configured, the forge makes no outbound connection.
- **The audit:** `ragon-admin audit egress` lists the forge as a declared node service, like the Signal bridge. It names each configured mirror's destination, so a reader of the audit sees exactly where code can go.
- **At `/airgapped on`:** outbound mirrors stop, and the audit says so.

## 6. Backups, moving the role, and failover (0.9.12 baseline; superseded in 0.9.13 by §10)

> **0.9.13 note:** §10 (#4463) supersedes the two-node backup target, mirror restore check, planned `forge move` (§6.1) and follower `forge promote <node>` (§6.2) below: from 0.9.13 the forge runs on the primary only, backs up nightly to **one** paired non-advisor node (0.9.13, before whole-primary backup #2246) or a chosen external disk/share folder, retires `forge move`, `forge promote` and live mirrors, and restores explicitly with `ragon-admin forge restore` only on a machine holding the primary role. The 0.9.12 baseline below is kept for historical context and §2–§5 cross-references.

- **Nightly backup:** `forgejo dump` on the forge of record (06:30 local by default), copied by name over SSH to two other nodes. An advisor machine is never one of them: it runs no forge and holds no copy (tracker #2862), and with too few other nodes `ragon-admin status` says so. Each repository is also kept as a `git bundle --all`. Seven daily and four weekly copies are kept. Private repositories are in the dump; that's the only way they leave the main node, and only to the owner's own nodes.
- **Restore test:** monthly, a mirror node restores the latest dump into a scratch instance and compares every ref.
### 6.1 Moving the role (planned)

`ragon-admin forge move <node>` hands the forge of record to another node while both are up:
1. Back up: a `forgejo dump` on the current record, copied to the target and to one more node.
2. Freeze writes: the current record goes read-only for pushes, with a banner in the UI, and in-flight Actions jobs are drained.
3. Copy: the target restores the dump into its instance, which until now was a mirror, and its pull mirrors become writable repositories. Private repositories arrive from the dump, never through a mirror.
4. Check: every ref on the target is compared with the frozen record. The move stops and unfreezes the old record if anything differs.
5. Flip: the target takes `role=record` on mDNS. The old record becomes a mirror of the new one; its data is kept, not deleted. The other nodes' mirrors, `ragon web`'s `/forge/` proxy on every node, the runners' registration, the GitHub mirror job and the paired clients' `forge` remotes are re-pointed.
6. Keep: the pre-move dump stays on two nodes for 30 days, and `forge move --back` within that time reverses the move the same way.

The move never deletes data on either node. It takes minutes for repositories this size; pushes during the freeze are refused with a message to retry.

### 6.2 Failover (unplanned)

- **`ragon-admin forge promote <node>`:**
  - restores the latest dump on that node;
  - turns its mirrors into writable repositories;
  - takes `role=record` on mDNS;
  - re-registers the runners;
  - re-points `ragon web`'s proxy and the other nodes' mirrors.

  Pushes after the last dump are lost from the forge, but not from agents' worktrees, which push again.

## 7. Commands

`ragon-admin forge` (`dreamference/forge/forge_command.py`), beside `node`; in 0.9.12–0.9.13 paired backup transfers use the SSH forced command (`dreamference/forge/forge_serve.py`) until service-step mTLS replaces SSH (`specs/DREAMFERENCE_RAGON_SERVICE.md` §5.6, §14.1):
- `status`: role, repositories, backup destination/freshness/warnings, GitHub mirror state, storage *(0.9.12 also showed mirror freshness)*;
- `on [--backup-node <node> | --backup-dir <path>] [--yes]` / `off` (§2.5, §10.2);
- `backup`, `restore [--from <folder>] [--yes]` *(0.9.13 primary-only restore, §10.2)*, and `restore --check` (`ForgeBackup`);
- `remotes` *(from 0.9.13, §11.2 / `specs/DREAMFERENCE_RAGON_SERVICE.md` §7.3: prints the `git remote set-url` line for `https://<primary>/forge/<owner>/<repo>.git`)*;
- `github-mirror --all-branches | --off | --run [--account <account>]` (this project's fleet: §3.2, `ForgeGithubMirror`);
- `import <source> <name> [--anonymity full|denylist|off] [--exempt <path>…] [--mirror]` and `archive <name> <bundles…>` (`ForgeRepositories`);
- `run` and `tick` (used by `ragon-forge.service` and `ragon-forge-tick.timer`);
- *0.9.12 only, retired in 0.9.13:* `move [<node>|here|--back]`, `promote [<node>]` and `mirrors sync` (exit non-zero in 0.9.13, §10.2); `key add <file>` and `password --show` (retired once Ragon sign-in closes human forge passwords and user SSH, §11.2).

`ragon-admin node enable` sets the forge up on the primary; `ragon-admin node enable --no-forge` skips it. *0.9.12:* agents used SSH/HTTP `:3200` and Forgejo team tokens; *from 0.9.13 (§11.2):* stock `git` and agents use Ragon-issued tokens over `https://<primary>/forge/` for git and `/forge/api/v1/*`. AGENTS.md gets at most two lines pointing to `docs/dev/forge.md`.

## 8. Phases (building waits for the owner's go)

| Phase | Delivers | Gate |
|---|---|---|
| **P0** | Forge of record on the main node through `node install`: pinned image, generated accounts (password shown once), `ragon web` proxy sign-in, LAN-only binding, off switch, the side-service memory allowance | Fresh install on a scratch node: the password is shown once, and the paired desktop opens the forge signed in; nothing listens on non-advertised interfaces; host-safety tests pass |
| **P1** | Mirror nodes set up automatically; `move` and `promote`; nightly dumps off-node and the restore test; the storage budget | A `move` there and `--back` keeps every ref; a promote drill finishes in 15 min; the budget prunes before the node's floor in a filled-disk test |
| **P2** | This project's GitHub mirror of every branch (§3.2); the server-side anonymity hook; `archive-pre-rewrite` and `memos` imported; `tests/test_forge_private.py` | A seeded denylist entry is refused at push; the private test passes; a week of agent work reaches GitHub with no leak and no deletion |
| **P3** | Runners on every node; CPU gates moved (§4.2) | Gate results match a local run on three sample branches; the main node's daytime CPU load drops measurably |
| **P4** | GPU jobs under the lock (§4.3); the Night Shift results-as-pull-requests view; the egress audit naming mirrors | No GPU job overlaps a night or another lock holder in a week |

## 9. Not done here

- Multi-writer replication.
- Live read-only copy on a warm standby primary (deferred to post-1.0 standby work, #2244 / #2246 / `specs/DREAMFERENCE_RAGON_SERVICE.md` §8.6; 0.9.13 has no live mirrors, §10).
- Moving releases off GitHub.
- Reaching the forge outside the LAN (O5): comes through the primary's door when remote access is enabled (`specs/DREAMFERENCE_RAGON_SERVICE.md` §7.3–§7.4).
- Forgejo's package registry: images stay on GHCR.

---

## 10. Primary-only forge, nightly backup and explicit restore (#4463)

**Bindings:** Owner rulings of 2026-12-26 (#4463), 2026-12-29 ([FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) R18, R38, OP35; `specs/DREAMFERENCE_RAGON_SERVICE.md` §4.1 S4.9, §7.3, §8.6; #2246), and 2026-12-30 (*"the forge runs on the primary only, no live mirrors; 'mirrors follow the primary's role' = the forge moves with the primary by restore"*).

### 10.1 What exists today (`next/0.9.13`)

- **Role selection can make mirrors or wait on LAN announcements:** `ForgeService.decide_role` (`dreamference/forge/forge_service.py:531–567`) assigns `record` when alone, `mirror` when told during provisioning (`note_record` at `forge_service.py:443`) or answered by a paired node (`asked_record` at `forge_service.py:266`), and `None` (`waiting`) when it sees an `_ragon-forge._tcp` announcement (`find_record` at `forge_service.py:233`) without a trusted answer. `NodePrimaryOnly._move_forge` (`dreamference/node/node_primary_only.py:154–161`) rebinds a running forge when pairing closes listeners.
- **Hourly pull-mirror sync:** `ForgeService.tick` (`dreamference/forge/forge_service.py:87,1087–1089`) and `ragon-admin forge mirrors sync` (`dreamference/forge/forge_command.py:461–472`) push mirror plans through `ForgeMirrors.plan`, `apply` and `sync` (`dreamference/forge/forge_mirrors.py:56,101,374`).
- **Nightly backup requires two paired receivers for a green off-node result and offers no external folder:** `ForgeBackup.run` (`dreamference/forge/forge_backup.py:263–297`) takes and keeps a local set (`take` at `forge_backup.py:114–180`) even when no receiver answers, writes `manifest.json` before `secrets.json` and selective git bundles (`forge_backup.py:155–173`, non-empty repositories smaller than `BUNDLE_LIMIT_BYTES`), and streams over paired SSH (`send` at `forge_backup.py:219–246` to `ForgeServe.serve` at `dreamference/forge/forge_serve.py:37`, `receive` at `forge_backup.py:321`), exiting `0` only when `BACKUP_COPIES = 2` paired receivers confirm (`dreamference/forge/forge_settings.py:74–76`, `DAILY_KEPT = 7`, `WEEKLY_KEPT = 4`). Advisor nodes refuse (`AdvisorServeOnly`, `dreamference/advisor/serve_only.py:267,298`). Single-node installs have no off-disk folder prompt, no `--backup-dir`, no mount-identity check, and no physical-disk check.
- **Planned `move` and unchecked follower `promote`:** `ForgeMove.move` (`dreamference/forge/forge_move.py:278`) hands `record` to a live mirror; `ForgeMove.promote` (`forge_move.py:566–605`) restores onto a follower without primary-role transition, liveness checks or confirmation.
- **Low-disk pruning lists files inside local dumps:** `ForgeStorage.candidates` and `prune` (`dreamference/forge/forge_storage.py:113–132,151–178`) prune individual files inside local dump folders below floor + 10 GB (`ForgeSettings.disk_floor_gb` at `forge_settings.py:448`).

### 10.2 What is built

1. **Primary (first node) only; no live mirrors on followers.**
   - Only a machine holding the primary role (an unpaired standalone primary, or a cluster's primary where `NodePrimaryOnly.primary()` is `None` and the node is not an advisor) may start (`forge on`) or restore (`forge restore`) a forge. Provisioning or enabling a paired follower node (`ragon-admin node provision`, `node enable`, `NodePrimaryOnly.apply`) sets up no forge and distributes no pull-mirror plan; starting or restoring the forge on a machine that is still a paired follower is refused without touching disk.
   - `ForgeService.decide_role` assigns `record` on an unconfigured primary without browsing LAN mDNS announcements, so another fleet's `_ragon-forge._tcp` announcement on the same LAN never leaves a new primary undecided or turns it into a mirror. Passing `--forge-record <other-node>` or `forge follow` is refused.
   - **Existing fleets on update:** When an updated node runs `ForgeService.tick`, `ForgeService.on`, `NodePrimaryOnly.apply` or `server start` and finds a stored `mirror` role (or is paired as a follower), it stops and disables `ragon-forge.service` and its timers, withdraws `_ragon-forge._tcp`, deletes **nothing** under `~/.local/share/dreamference/forge/` or `~/.config/dreamference/forge/`, and emits a one-time notice (`mirror-retired-notified`) telling the operator that non-primary forge mirrors are retired.
   - **Retired commands:** `ragon-admin forge move`, `ragon-admin forge promote` and `ragon-admin forge mirrors sync` exit non-zero with a one-line message stating that the forge runs only on the primary and moves with the primary by restore (`ragon-admin forge restore`).
2. **Nightly backup to one destination (versioned: 0.9.13 forge-only copy vs 0.9.14 whole-primary backup).**
   - **Backup set layout:** Each `forge-<UTC>` set contains `dump.tar.gz` (`forgejo dump`, holding every repository in full), a consistent `forgejo.db` SQLite snapshot, `0600` `secrets.json` (including the anonymity denylist), selective `bundles/<owner>/<repo>.bundle` (`git bundle --all` for each non-empty repository smaller than `BUNDLE_LIMIT_BYTES`, preserving the 10 GB disk budget), and **`manifest.json` written atomically last** (changing `forge_backup.py:155–169` so any interrupted dump lacks `manifest.json` and is never treated as complete). The manifest records the forge generation. A complete legacy set without a generation starts at generation zero.
   - **Versioned destination rule:**
     - **In 0.9.13 (#4463):** Before the unified service supervisor and whole-primary backup (#2246), `ForgeBackup` stores nightly forge-only sets on **one** destination: with paired nodes and no folder configured, it pins the first accepting paired non-advisor node (`BACKUP_COPIES = 1`, `backup-destination = node:<node_id>`, accumulating `7` daily + `4` weekly sets under `~/.local/share/dreamference/forge/backups/`, `0700`, `bundles/` kept in the newest set only); an administrator may instead pin `--backup-node <node>` or an external disk/share folder `--backup-dir <path>`. A forge-only set cannot satisfy `ragon-admin node emergency promote`, which requires a separate primary backup containing the accounts and its passphrase.
     - **From 0.9.14 (#2246, `specs/DREAMFERENCE_RAGON_SERVICE.md` §4.1 S4.9 & §8.6, Q16):** The forge dump folds into the primary's single encrypted whole-primary backup on an external disk, share or object store; retained backup copies on follower nodes are migrated off and prohibited (`S4.9`).
   - **Single-node set-up prompt:** When a standalone primary (no paired nodes, not an advisor) runs `node enable` or `forge on` interactively on a terminal (without `--yes`) with no backup destination set, it asks **once** (up to 3 tries on an invalid path, then records `backup-question-asked`) for an existing absolute folder outside `~/.local/share/dreamference/forge/`. Accepting a valid folder persists `backup-destination = dir:<resolved_path>` and writes its destination identity; an empty answer keeps local-only dumps and never prompts again.
   - **Destination mount-identity check (unmounted or replaced share detection):** When a `--backup-dir <folder>` destination is saved, Ragon writes a `0600` `.ragon-forge-backup-id` marker UUID inside `<folder>` and records `<folder>`'s mount boundary (mount source and whether `<folder>` sits on a distinct mountpoint from its parent directory, following `dreamference/admin/backups.py:833–842,914–931`). Before every backup write, `ForgeBackup` verifies both `.ragon-forge-backup-id` and the recorded mount boundary (`Path.exists()` alone is never used): if a USB disk or network share was unmounted (leaving an empty mountpoint folder on the root filesystem) or replaced by another volume, `ForgeBackup` writes nothing into the mountpoint, keeps the local set on the primary, exits `1`, and reports `unavailable (unmounted or replaced)` in `forge status` and Admin.
   - **Physical-disk separation check:** Ragon resolves the physical disks underneath the forge data directory and the backup folder (Linux `/proc/self/mountinfo` + `/sys` block slaves, partitions, loop backing files, NVMe controllers and multi-device btrfs; macOS `df -P` + `diskutil info -plist` `ParentWholeDisk` and `APFSPhysicalStores`; non-loopback `nfs`/`cifs`/`smb`/`sshfs` mounts count as separate; Windows or any indeterminate mapping fails closed as `same_disk` until native Windows physical-drive resolution exists). Partitions, subvolumes or LVM volumes on one drive count as `same_disk`.
   - **Recovery point and stale reporting:** Healthy nightly `06:30` backups keep a `<= 24 h` target recovery point; actual off-disk recovery point equals the age of the **last successful off-primary / off-disk set** (`last_off_disk_ok_at`). `forge status` and Admin → Forge report `failed` immediately when the latest run exited non-zero and `stale` whenever `last_off_disk_ok_at` is older than **`36 hours`** (default D1, §12).
   - **Safe local pruning and monthly check:** `ForgeStorage.prune` prunes artefacts, logs, and only loose files or complete local dump sets older than the newest complete set (`manifest.json` present), never deleting any file of the newest complete set or an in-progress dump. `ragon-forge-check.timer` runs monthly `forge restore --check` on the primary in a scratch directory.
3. **No automatic take-over, and one primary-only restore contract (`ragon-admin forge restore`).**
   - While the primary is down, follower nodes start nothing and take over nothing; developers and agents continue in local git checkouts and pushes wait until the primary returns or is restored.
   - **One 0.9.13 restore contract (`ragon-admin forge restore [--from <folder>] [--yes]`):**
     1. **Primary-role precondition:** The target machine must already hold the primary's role: `NodePrimaryOnly.primary() is None`, not an advisor, accounts and door active. It is the original primary recovering its forge, or a machine that took the role by one of Ragon's existing ways: the restore of the primary's backup ([docs](../docs/nodes/accounts.md), *Moving the primary to another machine*; on a node `ragon-admin node emergency promote`), which keeps every account's `user_id`, or, with no primary backup, `ragon-admin node primary --self` ([FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) R6), which makes new accounts (§11.2, *accounts that were not restored*). `forge restore` changes no role itself. On a still-paired follower it exits non-zero before touching disk and names these ways.
     - **Which set:** without `--from`, the newest complete `forge-<UTC>` set (`manifest.json` present) in this machine's `~/.local/share/dreamference/forge/backups/` or configured backup folder. With `--from <folder>` (a mounted USB disk or share, or a copy from the former backup node), the newest complete set in it, or `<folder>` itself when it is one set; no destination marker is needed to read.
     2. **Former-primary guard and confirmation:** When `manifest.json` names another node ID, `forge restore` listens for that ID's announcement on the LAN for five seconds and refuses if the node answers. The browse is an additional guard. The write decision comes from the generation check below. The restore asks once on a terminal (skipped with `--yes`), names the set's time, says that the old primary must stay off and reminds the administrator that later pushes must be pushed again from worktrees.
     3. **Verification and journaled swap:** `forge restore` unpacks into a staging folder alongside the forge directory and verifies `forgejo.db`, `secrets.json` and every repository ref against `manifest.json` before moving either directory. A staging failure leaves prior data untouched. On verification pass, it persists a small journal before moving the former forge directory aside and renaming the staged directory into place. It keeps the former directory. If interrupted after the swap begins, the next start uses the journal to finish installing the verified directory or put the former directory back if the verified replacement cannot be installed. The forge stays stopped, with `/forge/` and the advertisement closed, until the journal is resolved. After a successful restore, the forge starts behind the primary's door under Ragon's accounts (§11), subject to the write check below, and prints any backup-destination warning.
     4. **One writer after either role change (default D5, §12):** A successful restore writes the next forge generation, one above the highest of the set's generation, the local generation and any generation reported by paired nodes for this forge. This applies both after a primary backup restore (including emergency promotion) and after `ragon-admin node primary --self` without a primary backup. Paired nodes persist the highest generation they have confirmed and the primary they confirmed. The existing one-time confirmation of the replacement by nodes and clients still applies ([FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) R38, `specs/DREAMFERENCE_RAGON_SERVICE.md` §8.6 Q18 and OP24).
        - On every forge start, a primary that has ever had a paired node opens writing only after at least one paired node answers during that start and confirms it knows no other primary and no higher generation. The primary retains its pairing history even if it currently has no paired nodes. Any reply naming another primary or reporting a higher generation keeps writing closed and names the primary or generation reported. A client still connected to the old machine gets the write refusal without taking any action.
        - If no paired node answers, the forge serves reads only and reports that it could not confirm the writer. It asks again every 30 seconds and opens writing by itself on the first confirming answer. An administrator can run `ragon-admin forge allow-writes` to open writing for this start only, after answering *"No paired node confirmed this forge. Another primary may be accepting writes. Opening writes here can create conflicting histories. Open writes anyway?"* This command cannot override a reply naming another primary or a higher generation. A primary that has never had a paired node starts as before.

### 10.3 What a user sees

| Surface | What is shown |
|---|---|
| Single-node interactive `node enable` / `forge on` | One prompt: *"The code forge backs itself up every night. This node is alone, so choose a place outside its main disk: a folder on a USB disk or on a network share."* (`Backup folder (empty: keep the backup on this disk): `) |
| `ragon-admin forge status` and Admin → Forge (`missing` destination) | Plain warning: *"No backup destination is configured: the backup stays on the forge's own disk and does not protect against a disk failure."* |
| `ragon-admin forge status` and Admin → Forge (`same_disk` folder, including Windows indeterminate) | Plain warning: *"The backup folder is on the same disk as the forge. It does not protect against a disk failure."* |
| `ragon-admin forge status` and Admin → Forge (`unavailable`, `failed`, or `stale > 36 h`) | Plain warning naming the reason (`unmounted or replaced`, unreachable backup node, or stale off-disk backup) and the timestamp/age of `last_off_disk_ok_at` |
| Updated follower node that held a 0.9.12 mirror | One-time notice on stop/disable; `forge status` and Admin → Forge show `Legacy mirror (stopped)` with data preserved on disk |
| `ragon-admin forge restore [--from <folder>]` | Refusal if run on a paired follower or while the old primary answers. Otherwise, one `y/yes` confirmation (`--yes` unattended), a verified restore summary, the write status and reason under D5, and a reminder to keep the retired primary off (`ragon-admin forge off`). |

### 10.4 Defaults and limits

| Setting / limit | Value |
|---|---|
| Where the forge runs | Primary (first node) only; `0` live mirrors on follower nodes; never starts or restores on a paired follower |
| Off-primary backup copies | *0.9.13:* `1` pinned paired non-advisor node or `1` external folder (`--backup-dir`, verified by `.ragon-forge-backup-id` + mount boundary); *from 0.9.14 (#2246, S4.9):* folded into whole-primary off-node backup |
| Nightly schedule & retention | `06:30` local daily; `1` newest complete set (`manifest.json` written last) on primary; `7` daily + `4` weekly sets at destination (selective `< 100 MiB` `bundles/` in newest only) |
| Recovery point (RPO) & stale threshold | Target `<= 24 h` when nightly copy succeeds; actual off-disk RPO is age of `last_off_disk_ok_at` (exceeds 24 h across failed runs); marked `stale` after `36 h` without a successful off-disk copy (default D1, §12) |
| Advisor nodes | Never run a forge, never store a backup (`NO_FORGE`), and cannot run `forge restore` (#2862) |
| Primary disk budget | `10 GB` total (§5.2); newest complete local backup set and any in-progress set are exempt from low-disk pruning |

### 10.5 What happens when a part fails

| Failure | Behaviour |
|---|---|
| Primary goes offline | Follower nodes do nothing automatically; local git worktrees keep working; pushes wait until primary recovers or primary + forge restore completes |
| Pinned backup node is temporarily offline at 06:30 | Primary keeps the fresh local set, exits `1`, keeps the same pinned node, marks off-disk backup `failed` (and `stale` once `last_off_disk_ok_at` passes `36 h`), and retries next run |
| Pinned backup node becomes an advisor or is unpaired | Next backup run skips it and pins the next paired non-advisor node that confirms storage; if all paired nodes are advisors, keeps local set, exits `1`, and warns plainly |
| External USB / network backup folder is missing, unmounted (empty mountpoint still exists) or replaced | `.ragon-forge-backup-id` / mount-boundary check fails before any write; `ForgeBackup` writes nothing to the mountpoint, keeps the local set on primary, exits `1`, and reports `unavailable (unmounted or replaced)` |
| Backup folder cannot be traced to a separate physical disk (including Windows) | Fails closed to `same_disk` and displays the plain disk-failure warning in CLI and Admin |
| `forge restore` is run on a still-paired follower, an advisor, or with no complete backup set | Refuses before touching files, stating that the machine must hold the primary role (or naming the missing backup set) |
| `forge restore` is run while the former primary still answers on the LAN | Refuses before touching local files and names the answering primary |
| Interrupted staging or ref/SQLite mismatch during `forge restore` or `restore --check` | Fails closed in staging, lists differing refs when present, leaves the forge stopped with `/forge/` closed, and preserves prior data untouched |
| Restore interrupted after the folder swap begins | The next start finishes the verified move or restores the former directory using the journal. The forge stays stopped and `/forge/` closed until recovery finishes. |
| Retired old primary boots back after either role-change path | Another primary or higher generation reported by a peer keeps writing closed. With no peer reply, the forge serves reads only under D5. An existing client of the old machine is refused on write. Nodes and clients that confirmed the replacement continue refusing the old machine. |

### 10.6 Numbered tests to write first

1. **F10.1 (Primary-only provisioning & LAN isolation):** Provisioning or enabling a paired follower node starts no forge and creates no mirror, and an unpaired primary on a LAN where a foreign forge advertises `_ragon-forge._tcp` (`role=record`) ignores the foreign announcement and records its own `record` (`tests/test_forge_three_nodes.py::test_a_three_node_fleet_runs_one_forge_and_keeps_one_backup`, `tests/test_forge_service.py::test_a_primary_that_sees_another_forge_sets_its_own_up`).
2. **F10.2 (Existing mirrors disabled on update without data loss):** Invoking the update entry points (`ForgeService.tick`, `ForgeService.on`, `NodePrimaryOnly.apply` and `server start`) on a three-node fleet whose two followers hold `role=mirror` with seeded repositories and config stops and keeps both follower units disabled across restart, removes their `_ragon-forge._tcp` advertisements, leaves all seeded repository refs and config files intact on disk, and emits the retirement notice on the first pass only (`tests/test_forge_three_nodes.py::test_updating_a_three_node_fleet_stops_the_old_copies_and_keeps_their_files`).
3. **F10.3 (One pinned non-advisor target, unmounted-share identity & stale reporting):** With an advisor (`NO_FORGE`) and two eligible paired nodes, `ForgeBackup.run` skips the advisor, pins the first accepting node, and stores a complete set (`manifest.json` written last, `dump.tar.gz`, `forgejo.db`, `secrets.json`, selective bundles); transient loss of the pinned node exits `1`, keeps the pin, marks status `failed`, and reports `stale` once `last_off_disk_ok_at` exceeds `36 h`; unpairing or converting the pinned node to an advisor re-pins the second eligible node; and with `--backup-dir`, unmounting or replacing the target volume while its mountpoint directory still exists fails the `.ragon-forge-backup-id` / mount-boundary check without writing to the mountpoint (`tests/test_forge_backup_target.py::test_backup_pins_the_first_accepting_non_advisor_node`, `tests/test_forge_backup_target.py::test_a_pinned_node_that_becomes_an_advisor_or_unpairs_is_replaced`, `tests/test_forge_backup_target.py::test_unmounted_or_replaced_backup_dir_is_refused_and_stale_age_is_shown`).
4. **F10.4 (Single-node one-time external folder prompt & persistence):** Interactive `node enable` / `forge on` on a standalone primary asks once for an off-disk folder, retries invalid paths up to 3 times, skips prompting under `--yes` or when paired, never asks again after an empty answer, and when given a valid folder persists `backup-destination` + `.ragon-forge-backup-id` and writes the next `ForgeBackup.run` set into that folder (`tests/test_forge_backup_target.py::test_set_up_asks_a_single_node_once_for_a_place_outside_the_main_disk`, `tests/test_forge_backup_target.py::test_an_empty_answer_keeps_the_same_disk_and_is_not_asked_again`).
5. **F10.5 (Physical-disk separation, Windows fail-closed & CLI/Admin warnings):** Folders on different partitions, LVM/dm volumes, loop files or btrfs/APFS volumes of one drive on Linux/macOS, as well as Windows paths (indeterminate until native Windows physical-drive detection exists), report `same_disk` and emit *"does not protect against a disk failure"* in both `ragon-admin forge status` and Admin → Forge; a separate Linux/macOS USB block device or non-loopback network share clears the warning (`tests/test_forge_disk.py::test_partitions_and_volumes_of_one_disk_are_not_apart`, `tests/test_forge_backup_target.py::test_the_status_says_plainly_that_a_disk_failure_loses_the_backup`).
6. **F10.6 (Primary-only restore, write permission and interrupted swap):** While the primary is down, no follower starts a forge, and `forge restore`, `forge on` and retired `forge promote` fail on any still-paired follower. On a replacement that already holds the primary role, verify refusal while the old primary answers and a stopped forge with `/forge/` closed on corrupt/cut sets or ref mismatch. Verify that received sets and `--from <folder>` restore repositories, refs, issues, PRs and secrets with the next generation. Run the write check after primary backup restore (including emergency promotion) and after `ragon-admin node primary --self` without a primary backup. Verify confirmed peers retain the highest generation across restart, a fresh matching reply permits writes, silence gives reads only even after a prior successful start, a node that answers later opens writing without a restart, and `ragon-admin forge allow-writes` opens writes only after the risk prompt and only for that start. A reply naming another primary or a higher generation keeps writes closed and reports the conflict even when another reply would permit writes. A client still connected to the returned old node sees its push refused with no reconfiguration. A never-paired primary starts normally. End the restore process between the two renames in each of two cases: with the verified staged directory available, restart completes the move; with it unavailable, restart restores the former directory. In both tests check the forge and `/forge/` stay closed until journal recovery completes (`tests/test_forge_restore.py::test_restore_refuses_follower_and_answering_old_primary`, `tests/test_forge_restore.py::test_new_primary_restores_full_forge_from_received_set_or_external_folder`, `tests/test_forge_restore.py::test_write_gate_after_role_change`, `tests/test_forge_restore.py::test_interrupted_swap_finishes_move`, `tests/test_forge_restore.py::test_interrupted_swap_restores_former_directory`).
7. **F10.7 (Low-disk pruning preserves newest complete and in-progress sets):** Under forced disk pressure below floor + 10 GB with older dumps, a newest complete set (`manifest.json` present) and an in-progress set (`manifest.json` absent), `ForgeStorage.prune` removes older sets and loose files while keeping every file of the newest complete set and in-progress set intact, and `forge restore --check` passes on the kept newest set (`tests/test_forge.py::test_a_low_disk_never_takes_the_newest_backup_apart`).
8. **F10.8 (Real-box acceptance):** Against real Forgejo 15.0.11 containers (`runs/4463.sh`, not a stand-in mock): (a) upgrade a three-node fleet with two prior mirrors and verify the mirrors stop and preserve their files. Make a separate primary accounts backup, with its passphrase, and make it available to the backup holder alongside the forge set. Stop node 1, prove zero follower takeover and follower restore refusal, and promote the backup holder with `ragon-admin node emergency promote` using the emergency-page one-time code minted on that node by `sudo ragon-admin node emergency-code` and the primary accounts backup passphrase. Run `ragon-admin forge restore --yes`, confirm the replacement on the third node and verify a higher generation, branches, tags, issues, PRs and a successful push through `/forge/`. Restart the old primary and verify that a client still configured and connected to it can no longer push. Repeat the write check after a replacement takes the role with `ragon-admin node primary --self` and restores only the forge set, pairing the third node to it so the third node confirms the new primary and generation. (b) On a single node without and with a second disk/mount, verify the warning, write path, unmounted-mountpoint refusal, and `ragon-admin forge restore --from <folder> --yes` on a fresh machine after the primary backup's restore.

---

## 11. Forge account lifecycle, role mapping and token revocation (#4464)

**Bindings:** Owner rulings of 2026-12-26 (*"forge should have the same users and authentication as the rest of the product"*, #4464), 2026-12-29 (primary owns accounts and the forge; Forgejo stays as a separate program; `specs/DREAMFERENCE_RAGON_SERVICE.md` §5.3, §5.7, §7.3), and 2026-12-30 (primary-only forge). **Order:** after **#2233** (`admin`, `user`, `viewer` roles in [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) §12) and **#4463** (§10 primary-only forge). Builds on [AUTH](./DREAMFERENCE_AUTH.md) §7, §14.2 and [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) §4.2, §11, §12 (#2232, #2233, #2237); does not repeat their OIDC/SCIM rules.

### 11.1 What exists today (`next/0.9.13`)

- **OIDC source registered, but password login, name auto-linking and interactive approval remain:** `ForgeOauthClient.ensure` (`dreamference/forge/forge_oauth_client.py:294`) registers `ragon-forgejo-<id>` (`AccountsOauth.register_forgejo` at `dreamference/accounts/accounts_oauth.py:1583`) and adds the `ragon` OpenID Connect source (`add_source` at `forge_oauth_client.py:194`). However, `ForgeAppIni.render` (`dreamference/forge/forge_app_ini.py:180–199`; Windows `forge/windows/ragon-forge/src/app_ini.rs:157`) leaves internal password sign-in and password HTTP Basic auth open and sets `[oauth2_client] ACCOUNT_LINKING = auto` (name-based linking), and `AccountsOauth.authorize_approve` (`dreamference/accounts/accounts_oauth.py:945–967`) uses an explicit OAuth approval POST.
- **Local human `owner` account created at setup and used by `ragon web`:** `ForgeAccounts.ensure` (`dreamference/forge/forge_accounts.py:110–139`) creates `forge-admin` and `owner` (with `~/.config/dreamference/forge/owner-password`), while `ForgeAccounts.mirror_token` (`forge_accounts.py:176–188`) creates `mirror`; `ForgeProxy::sign_in` (`ragon-rs/web/src/forge.rs:208,276–339`) logs paired `control` browsers in as `owner` with that password file and holds the session jar.
- **No role claims and no role sync:** `AccountsOauth.userinfo` and `forgejo_claims` (`dreamference/accounts/accounts_oauth.py:863–896`) emit `sub`, `preferred_username`, `nickname` and `<username>@<primary>.local` email without a role claim; Ragon's `admin`, `user` and `viewer` roles do not reach Forgejo.
- **Direct listeners stay open, Git auth passes straight through, and revocation stays Ragon-only:** Forgejo listens on LAN HTTP `3200` and SSH `2222` (`dreamference/forge/forge_settings.py:36–37`), `ragon-rs/web/src/forge.rs:276–303,370–381` forwards Git smart-HTTP `Authorization` directly to Forgejo, and `AccountsStore.remove_user` / `set_role` (`dreamference/accounts/accounts_store.py:600–638`) revoke Ragon tokens/keys without updating Forgejo.

### 11.2 What is built

1. **One external HTTPS door in 0.9.13; direct LAN HTTP, user SSH, and human forge credentials closed.**
   - **When it switches on:** on the first `ForgeService.tick` or `on` of a primary whose accounts service is enabled. It never switches back by itself: with accounts later off or unreachable the door refuses and nothing reopens.
   - **Listeners and transport contract:** `ForgeAppIni` (`dreamference/forge/forge_app_ini.py` and Windows `forge/windows/ragon-forge/src/app_ini.rs`) binds Forgejo to loopback only (`HTTP_ADDR = 127.0.0.1`, port `3200`, no `:3200` LAN listener or advertisement) and closes user SSH (`START_SSH_SERVER = false`, `DISABLE_SSH = true`, port `2222`), with `ENABLE_INTERNAL_SIGNIN = false`, `ENABLE_BASIC_AUTHENTICATION = false`, `[session] PROVIDER = db` and `[oauth2_client] ENABLE_AUTO_REGISTRATION = false`, `ACCOUNT_LINKING = disabled` (default D3, §12). Every external caller (browser, stock `git`, API client, agent) enters through Ragon's door at `<door>/forge/`. `<door>` is the primary's HTTPS name on port 443 ([FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) R9, R12); on a one-box Mac or Windows primary, which has no port-443 door yet (OP25), it is `ragon web`'s HTTPS address. On the primary itself `ragon web`'s plain loopback address is accepted too; cleartext from the network is refused. Below, `https://<primary>/forge/` means `<door>/forge/`.
   - **Accounts and immutable linking:** Before the first sign-in redirect or forwarded request, `ForgePeople.ensure_user` creates the person's Forgejo account through the admin API, bound to the `ragon` sign-in source with `login_name` = Ragon `user_id` (OIDC `sub`). Accounts are found by that id only, never by username. The account takes the Ragon username; when that name is taken (`owner`, `forge-admin`, `mirror`, `ragon-phone`, a removed person's name) or refused by Forgejo, it takes `<name>-<first 8 characters of user_id>`. Fresh installs create no human `owner` account (only loopback `forge-admin`, and `ragon-phone` where §2.7 applies); an existing `owner` stays as the holder of its repositories, with sign-in prohibited.
   - **Accounts that were not restored:** a Forgejo account whose `login_name` is no current Ragon `user_id` (a restore onto a primary made with no backup) is set `prohibit_login`; its repositories and history stay, and admins reach them.
   - **Team accounts (this project's fleet):** a team bot that is to keep pushing needs a Ragon account of role `user` and its own key.
   - **Upgrade cut-over and one-time notice:** Transitioning an existing forge to §11 clears Forgejo's `session`, `forgejo_auth_token` and human `access_token` rows once while stopped (keeping only internal loopback tokens `forge-admin` and `ragon-phone`), restarts a still-open running container on the next `ForgeService.tick`, emits a **one-time notice** in update output and Admin → Forge stating that direct `:3200`/SSH `:2222` and old Forgejo passwords/tokens have stopped working in favour of `https://<primary>/forge/` with Ragon sign-in and Ragon tokens, and provides `ragon-admin forge remotes` to print, for each repository, the new remote URL and the `git config http.<door>/.sslCAInfo` line naming the primary's authority certificate (`~/.ragon/nodes/<node id>/ca.pem`), which stock `git` needs (`specs/DREAMFERENCE_RAGON_SERVICE.md` §7.3).
   - **Silent first-use browser entry (zero forge click):** A signed-in Ragon `admin` or `user` enters `https://<primary>/forge/` with **zero forge-specific interaction** — neither a forge password nor an OAuth consent screen. When the browser holds a valid Ragon session and no Forgejo session cookie, `/forge/` initiates `/forge/user/oauth2/ragon` (after `ensure_user`), and `AccountsOauth` auto-issues the authorization code redirect silently for the primary's own verified `ragon-forgejo-<id>` client and callback URI (bypassing the manual approval prompt of `accounts_oauth.py:945–967` for this internal client only). The door ties each Forgejo session it starts to that `user_id`; a request under another person's Ragon session is passed none of those cookies and signs in anew. A signed-out browser or accountless paired device receives `403` (*"Sign in with your Ragon account"*); `ForgeProxy` never posts `owner-password`.
2. **Ragon's roles decide forge rights in one place (`viewer` has no forge access).**
   - Roles change only in Ragon Admin (by hand or via #2233's directory-group mapping in [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) §12). Following [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) §12.1 and R2 (default D2, §12):

     | Ragon role | Forgejo account & repository rights | Allowed through `https://<primary>/forge/` | Refused through `https://<primary>/forge/` |
     |---|---|---|---|
     | `admin` | Forgejo administrator (`is_admin = true`), in the push allowlist of each protected branch | Create, import, configure, archive and delete repositories; edit branch protections, hooks and runners; browse, clone, push, merge and read every repository | Override Ragon users or roles in Forgejo's UI (reconciled back to `AccountsStore`) |
     | `user` | Standard user (`is_admin = false`), write collaborator on every shared repository | Browse, `git clone`/`fetch`, push branches (`git-receive-pack` on unprotected branches), open, comment on and merge pull requests and issues, trigger Actions | Site admin (`/forge/admin/*`), create, delete or reconfigure repositories or branch protections, push directly to a protected branch, read admin-only repositories |
     | `viewer` | **None** (`403 viewer_no_work`; no Forgejo account provisioned; `prohibit_login = true` if previously provisioned) | **Nothing** | Every `/forge/` browser, Git smart-HTTP and API request refused `403 viewer_no_work` at Ragon's door ([ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) §12.1 R2) |

   - **Shared and admin-only repositories:** admin-only are the never-mirrored names (`archive-pre-rewrite`, `memos`: `NEVER_MIRRORED`, `forge_repositories.py`); every other repository is shared, whatever Forgejo's visibility flag says, because the forge creates repositories private by default (default D4, §12). The tick adds a new repository's collaborators; a new protected branch's allowlist holds `forge-admin`, the current admins and `ragon-phone` where `[chat_repos] allow_main` names the repository.
   - **Phone repository work:** `ragon web`'s repository service, which acts as `ragon-phone`, checks the asking person's role on every request and refuses a `viewer`, and a `user` on an admin-only repository.

3. **How credentials, identity, roles and demotions cross Ragon's door (0.9.13 vs `#5446` S7.8).**
   - **Stock Git and agent credential transport:** A person's credential is a Ragon API key (`sk-ragon-…`, made in Admin or with `ragon-admin node user key <name>`, [FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) R15) or a Ragon OAuth access token. Stock `git` gets it as the password of HTTP Basic over `<door>/forge/<owner>/<repo>.git`, typed once and kept by git's own credential helper; an agent uses that same `git`, and sends `Authorization: Bearer <token>` (or Basic) to `<door>/forge/api/v1/*`. Ragon writes no key into any file by itself. Refused: scoped Admin keys (`401`), node service accounts and bridge keys (`403`).
   - **Live door authorization before loopback forwarding:** On **every** `/forge/` request (browser, Git `info/refs` / `git-upload-pack` / `git-receive-pack`, or `/forge/api/v1/*`), Ragon's door validates the Ragon session cookie or `<ragon_token>` live against `AccountsStore`, derives `user_id` and `role` strictly from `AccountsStore` (refusing `401` if a non-empty Basic username is neither `x-access-token`/`oauth2`/`token` nor the token owner's Ragon username, or if the credential is unknown, revoked, an expired OAuth token or a Forgejo token), refuses `viewer` with `403 viewer_no_work` and removed/suspended accounts with `401`/`403` **at once**, and strips any external `Authorization` header.
   - **0.9.13 loopback identity hand-off vs `#5446` (`S7.8`):**
     - **In 0.9.13 (`#4464`):** Because `127.0.0.1:3200` is an ordinary host loopback TCP port, `ENABLE_REVERSE_PROXY_AUTHENTICATION` stays `false` (§2.2). Browsers authenticate to Forgejo via the silent `ragon-forgejo-<id>` OIDC redirect (carrying `sub = user_id` and `ragon_role`), with the door re-checking `AccountsStore` on every subsequent request before passing the prefixed Forgejo session cookie (`ragon_forge_<device>_*`). For stock Git and API/agent requests, after live `AccountsStore` validation and `ForgePeople.ensure_user` provisioning/role verification, the door authenticates its loopback request to `127.0.0.1:3200` with a server-held Forgejo token bound to that `user_id` (stored only inside Ragon's `0600` primary store, never returned to clients, and deleted on viewer demotion, suspension or removal). For Git the door sends HTTP Basic with the provisioned Forgejo username and that token. For the API it sends `Authorization: token <forgejo_token>`. The door forwards no password. In Forgejo 15.0.11, [`services/auth/method/basic.go:57–108,120–125`](https://codeberg.org/forgejo/forgejo/src/tag/v15.0.11/services/auth/method/basic.go#L57) takes the token from the Basic password field and returns success for a valid access token before the `EnableBasicAuth` password check. Keep `ENABLE_BASIC_AUTHENTICATION = false` and internal password sign-in closed (default D6, §12).
     - **Under the service supervisor (`#5446`, `specs/DREAMFERENCE_RAGON_SERVICE.md` §5.7 S5.21, §7.3 S7.8):** Forgejo moves behind a closed Unix socket / secret-checked forwarder inaccessible to other host OS accounts and trusts door-supplied identity exclusively, retiring the 0.9.13 internal OIDC/loopback-token bridge and making Forgejo's `/user/login` unreachable.
   - **Exact demotion and revocation semantics (synchronous door check + durable `forge_access` outbox):**
     - SQLite triggers on `users` and `provider_suspensions` in `AccountsStore` write a durable `forge_access` row in the same transaction on every role change (also bumping `admin_revision` on hand demotion from `admin`), suspension or removal, gated strictly by `AccountsStore.of_this_node()` (`os.path.samestat` against the primary's live store on an unpinned primary so copied, temporary or secondary stores never touch Forgejo).
     - **Removal, suspension, or demotion to `viewer`:** Ragon's door refuses all browser, Git and agent requests (`401`/`403`) on the **very next request** directly from `AccountsStore` even while Forgejo is down; `ForgePeople` sets `prohibit_login = true` and wipes sessions (and on removal deletes SSH keys, Forgejo tokens, OAuth2 grants and user-scoped runners), retrying every `30 s` until confirmed. Before an unsuspended or re-promoted person is opened again, that user's `forgejo_auth_token` rows and the whole `session` table (it has no user column) are cleared.
     - **Demotion `admin` → `user`:** `user` rights remain and every `admin` right ends. At the role change Ragon calls `ForgePeople` at once: `is_admin = false`, removal from branch allowlists and from admin-only repositories, write collaborator on shared ones. Forgejo reads rights from its database on each request, so an open session needs no wipe. While the row is unsettled (Forgejo was unreachable), the door first tries to settle it on the person's next request and answers `503 forge_role_sync_pending` if it cannot; no request is forwarded under stale admin rights.
4. **Company sign-in inheritance (#2232, #2233, and later #2237).**
   - Forgejo has zero external IdP configured: it trusts only Ragon's primary. In 0.9.13, users authenticated, role-mapped or deactivated through enterprise OIDC and SCIM (#2232, #2233) gain, change and lose `/forge/` browser, Git and agent access automatically through `AccountsStore`. When 0.9.14 adds the SAML and LDAP/Active Directory bridge (#2237), those accounts inherit the exact same door and `forge_access` path (with SAML leavers deactivated via paired SCIM or Ragon session lifetime).

### 11.3 What a user sees

| Actor & action | What happens |
|---|---|
| Signed-in Ragon `admin` or `user` clicks **Code** (`https://<primary>/forge/`) for the first time | Lands inside `/forge/` signed in under their Ragon username with **zero** password prompt or OAuth approval click |
| Signed-in Ragon `viewer` opens `/forge/` or runs `git clone` / `git push` | Refused `403 viewer_no_work` at the door across browser, Git and API ([ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) §12.1 R2) |
| Unsigned browser or accountless paired device opens `/forge/` | Receives `403` (*"Sign in with your Ragon account"*); `/forge/user/login` offers no password form, and direct `:3200`/`:2222` are closed |
| Developer or agent runs `git clone` / `git push` or calls `/forge/api/v1/*` | Connects to `<door>/forge/...` with their Ragon key or OAuth token (Git: as the password; API: `Bearer`); `ragon-admin forge remotes` prints the remote URL and the certificate line |
| Admin demotes `admin` → `user`, demotes to `viewer`, or suspends/removes a user (or SCIM deactivates them) | `admin` → `user` keeps branch push/PR access and loses admin/repo-settings/archive rights on the next request even on an open session (`503` if Forgejo cannot reconcile yet); `→ viewer`, suspension or removal returns `403`/`401` immediately across web, Git and agents, with an Admin `forge-access` warning while any `30 s` Forgejo cleanup retry is pending |

### 11.4 Defaults and limits

| Setting / limit | Value |
|---|---|
| External forge ingress (0.9.13) | `<door>/forge/` only; Forgejo `HTTP_ADDR = 127.0.0.1` (`3200`), `START_SSH_SERVER = false` (`2222` closed), old Forgejo passwords, tokens and SSH keys retired with a one-time notice (default D3, §12) |
| First-use interaction & linking | Silent internal OIDC auto-approval for `ragon-forgejo-<id>` (zero click); account created by Ragon and found strictly by immutable `user_id` |
| Viewer role in the forge | `403 viewer_no_work` — no browser, Git or API access (default D2, §12, matching [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) §12.1 R2) |
| Outbox retry & full sweep (`AccountsForgeAccess`) | Synchronous attempt on commit; inline door gate (`503` if `admin` → `user` downgrade is still unconfirmed); retry every `30 s`; full sweep every `600 s` |
| Store-ownership boundary | `os.path.samestat` against `AccountsStore.default_path()` on an unpinned primary; fails closed (`False`) on copied, replaced or secondary stores |
| Limits to document | Repository-level deploy keys carry no creator UID in Forgejo and are admin-owned; clearing sessions before re-enabling a person clears Forgejo's whole `session` table (active Ragon `admin`/`user` browsers re-enter silently via OIDC) |

### 11.5 What happens when a part fails

| Failure | Behaviour |
|---|---|
| Primary accounts service is unreachable | Door fails closed (`503` / `401`); no browser, Git or API request reaches Forgejo, and Forgejo passwords stay closed |
| Forgejo is down when a user is removed, suspended or demoted to `viewer` | `AccountsStore` commits; door refuses web, Git and agent requests (`401`/`403`) immediately from `AccountsStore`; `forge_access` retries Forgejo teardown every `30 s` and shows an Admin warning until settled |
| Forgejo is unreachable when `admin` is demoted to `user`, then answers before `30 s` retry | Door detects the pending `forge_access` downgrade for that `user_id`, attempts inline reconciliation first, and returns `503 forge_role_sync_pending` if `is_admin = false` still fails — never passing a request with stale admin rights |
| Forgejo SQLite database is unreadable when `ForgeAppIni.write` checks sign-in state | Fails closed if §11 was already active (keeps loopback-only and passwords off); only a forge that never activated §11 keeps its prior state until readable |
| Session/token purge fails on disk-full during the one-time §11 cut-over | `ForgeAppIni.write` raises without writing the new `app.ini`, refusing startup so pre-cutover sessions/tokens cannot survive; service manager retries |
| Someone mutates a copied, backup or test `AccountsStore` on the primary host | `AccountsStore.of_this_node()` returns `False`; live Forgejo accounts and credentials remain untouched (`NOT_THIS_NODES`) |
| External IdP / SCIM deactivates a company user (#2232, #2233; later #2237) | Ragon marks the user suspended/removed in `AccountsStore`, ending Ragon tokens and `/forge/` access through the same immediate door check and `forge_access` outbox |

### 11.6 Numbered tests to write first

1. **F11.1 (Single-door config, closed listeners/passwords, session/PAT wipe & reserved-name safety):** Both `ForgeAppIni.render` and Windows `forge/windows/ragon-forge/src/app_ini.rs` write `HTTP_ADDR = 127.0.0.1`, `START_SSH_SERVER = false`, `ENABLE_INTERNAL_SIGNIN = false`, `ENABLE_BASIC_AUTHENTICATION = false`, `ACCOUNT_LINKING = disabled` and `[session] PROVIDER = db`; runtime local password sign-in, loopback password Basic, legacy Forgejo PATs at the door, direct LAN `:3200`/SSH `:2222` and pre-cutover cookies are rejected after cut-over (emitting the retirement notice once and restarting an upgraded open container on tick, and staying rejected after the accounts service is turned off again); and Ragon users named `owner`, `forge-admin`, `mirror`, `ragon-phone` or a recycled deleted username never link to built-in or prior Forgejo accounts but get their own suffixed account (`tests/test_forge_signin_closed.py::test_passwords_listeners_and_old_sessions_close_on_cutover`, `tests/test_forge_signin_closed.py::test_ragon_user_cannot_take_over_builtin_or_recycled_forge_account`, Windows `forge/windows/ragon-forge` unit test).
2. **F11.2 (Silent first-use browser provisioning, rename stability & viewer/unsigned refusal):** Against a real Forgejo 15.0.11 container behind `https://<primary>/forge/`, a signed-in Ragon `admin` or `user` with no Forgejo record opens `/forge/` and lands signed in silently with **zero** password prompt or OAuth approval click, storing the immutable Ragon `user_id` as the account's `login_name` under the `ragon` source; a second person signing in on the same browser gets their own account and nothing of the first's session; renaming the Ragon username preserves the same Forgejo user ID; and a signed-out browser, accountless paired device or signed-in `viewer` receives `403` with no Forgejo account created, and a Forgejo account left with a `login_name` that is no Ragon `user_id` is set `prohibit_login` (`ragon-rs/web/tests/forge.rs::signed_in_ragon_user_enters_forge_silently_and_keeps_identity_across_rename`, `ragon-rs/web/tests/forge.rs::closed_forge_refuses_unsigned_and_viewer_browsers`).
3. **F11.3 (Real repo-scoped role rights & open-session demotion oracles):** Against real Forgejo repositories (a shared repo with protected `main` and an `admin`-only private archive), `admin` creates/configures repos, edits branch protection, reads private archives and pushes; `user` browses, clones, pushes feature branches and opens/merges PRs on every shared repository, a newly created private one included, while repo settings, direct push to protected `main` and admin-only repositories return `403`/`404`; `viewer` gets `403 viewer_no_work` everywhere, phone repository work included; and demoting `admin` → `user` (also bumping `admin_revision`) or `user` → `viewer` strips the revoked rights on the **next request using the same already-open browser session and Ragon token** (`tests/test_accounts_forge_access.py::test_real_forge_roles_and_open_session_demotions`, `tests/test_accounts_roles.py::test_hand_demotion_bumps_admin_revision`).
4. **F11.4 (Stock Git HTTP Basic and agent Bearer tokens at `/forge/`):** Real `git clone`/`fetch` (`git-upload-pack`) and `git push` (`git-receive-pack`) to `<door>/forge/<owner>/<repo>.git`, against real Forgejo 15.0.11 with `ENABLE_BASIC_AUTHENTICATION = false` and internal password sign-in closed, configured only by the two lines `forge remotes` prints and a key minted by `ragon-admin node user key <name>` and typed at Git's prompt, with HTTP Basic (`x-access-token:<sk-ragon-…>` and `<username>:<sk-ragon-…>`) and agent requests to `/forge/api/v1/*` with `Authorization: Bearer <sk-ragon-…>` (plus Ragon OAuth access tokens) succeed for `admin` and `user`. Verify that the door replaces the client authorization with HTTP Basic (Forgejo username and server-held per-user token) for Git and `Authorization: token <forgejo_token>` for API calls, and that loopback password Basic fails. External requests fail at the door with `401` for invalid, expired, revoked, username-mismatched or legacy-Forgejo tokens and `403` for `viewer`, node service accounts and bridge keys (scoped Admin keys: `401`) (`ragon-rs/web/tests/forge.rs::git_and_agent_https_enforce_ragon_tokens_and_roles`).
5. **F11.5 (Unreachable-Forgejo revocation/demotion gate, `30 s` retry & no session revival):** Take an `admin` with working browser session, stock Git credential and agent token; hold Forgejo's reconciliation API unavailable while (a) demoting `admin` → `user`, and assert the next request before retry attempts inline sync and fails closed with `503` (never running with stale `is_admin = true`), and (b) demoting to `viewer`, suspending or removing the user, and assert immediate `403`/`401` across browser, Git and agent requests before retry; then restore Forgejo availability and assert the `30 s` retry applies `is_admin = false` / `prohibit_login` / credential deletion, clears the Admin `forge-access` warning, and wipes old Forgejo sessions before re-enabling a resumed user so pre-suspension cookies stay dead (`tests/test_accounts_forge_access.py::test_pending_demotion_and_revocation_fail_closed_then_settle_on_retry`).
6. **F11.6 (Alternate-store isolation with positive live-store control):** Seed the same `user_id` in the primary's live `AccountsStore` and in a copied/replaced store file on the same machine; remove or demote that `user_id` in the alternate store and assert zero Forgejo calls and unchanged live Forgejo rights, then run the same action on the live store as positive control and assert Forgejo updates immediately (`tests/test_accounts_forge_access.py::test_the_service_tells_this_nodes_forge_of_its_own_people_only`).
7. **F11.7 (Company sign-in inheritance over real Forgejo):** Against real Forgejo with zero IdP configured in Forgejo, exercise enterprise OIDC sign-in, `#2233` group-to-role transitions (`admin` / `user` / `viewer`) and `#2232` SCIM deactivation, asserting silent first-use creation, role enforcement and immediate web/Git/agent revocation. *(SAML and LDAP/AD inheritance via Ragon's Rust bridge is proven under #2237 in 0.9.14, where SAML leavers deactivate through SCIM or Ragon session expiry.)* (`tests/test_accounts_enterprise_member_flow.py::test_company_oidc_scim_roles_and_deactivation_govern_real_forge`).
8. **F11.8 (Real-forge end-to-end acceptance):** In `runs/4464.sh` against a live Forgejo 15.0.11 container behind the primary's HTTPS door (not a stand-in script): verify direct `:3200` and `:2222` refuse connections; sign in a brand-new Ragon user via browser (silent first-use creation), run stock `git clone` + `git push` and an agent `/forge/api/v1/*` call with a Ragon token; exercise `admin`, `user` and `viewer` (`403`) on that live session and token; remove the user and assert immediate refusal across every externally reachable route (browser, stock `git` CLI and agent).

---

## 12. Owner defaults written into §10–§11

| # | Issue | Decision point without an explicit owner number/word | Safe default written into this spec |
|---|---|---|---|
| **D1** | #4463 (§10.2, §10.4) | #4463 sets a daily `06:30` backup schedule without naming the exact age at which `forge status` and Admin flag the last successful off-disk backup as `stale` across missed windows. | **Mark off-disk backup `stale` after `36 hours`** (`24 h` daily interval + `12 h` grace) without a successful off-primary/off-disk copy, in addition to marking status `failed` immediately whenever the latest backup run exits non-zero. |
| **D2** | #4464 (§11.2) | Early #4464 checkbox text wrote `viewer reads`, whereas [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) §12.1 and R2 (#2233) prohibit any Forge grant or work key for `viewer` (`403 viewer_no_work`) and revoke Forge access on demotion. | **A `viewer` has no access to the forge (`403 viewer_no_work`),** matching [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) §12.1 and R2 (`admin` manages, `user` pushes, `viewer` has no forge access); becoming a `viewer` ends all browser, Git and agent forge access on the very next request. |
| **D3** | #4464 (§11.2) | Closing legacy Forgejo listeners and credentials in 0.9.13 ahead of the full supervisor move (#5446, `specs/DREAMFERENCE_RAGON_SERVICE.md` §7.3 S7.7–S7.8). | **One way in (`https://<primary>/forge/`) as soon as §11 is active:** bind Forgejo to `127.0.0.1:3200`, disable user SSH (`2222`) and human Forgejo passwords/PATs, wipe pre-cutover human sessions/tokens once, print a one-time retirement notice, and offer `ragon-admin forge remotes` to print the HTTPS remote URL. |
| **D4** | #4464 (§11.2) | No ruling says which repositories a `user` may push to. | **Every repository except the never-mirrored ones (`archive-pre-rewrite`, `memos`),** which only admins see. |
| **D5** | #4463 (§10.2, §10.5) | Write permission after either primary role change | A restore advances the forge generation. A primary with pairing history needs confirmation from a peer in this start to open writes. No replies means reads only, with an explicit risk prompt to open writes for this start. A peer reporting another primary or higher generation keeps writes closed. |
| **D6** | #4464 (§11.2, §11.6) | Loopback authentication for Git and the API | Send the server-held per-user Forgejo token via HTTP Basic with the Forgejo username for Git and via `Authorization: token` for the API. Forgejo 15.0.11 accepts Basic tokens with password Basic disabled. |
