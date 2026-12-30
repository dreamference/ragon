# Ragon Forge: a Forgejo forge on the primary node

**Status:** P0–P2 core built in 0.9.9–0.9.12; **updated by 0.9.13 owner rulings (2026-12-26, 2026-12-29, 2026-12-30; §0.1, §10, §11):**
- **Forgejo stays** as a separate shipped program (not linked; second named copyleft exception beside Windows git, tracker #5468, #5476; Gitea switch #5474 withdrawn).
- **Primary (first node) only, no live mirrors (#4463, §10):** the forge runs on the first node (the primary) only. Follower nodes run no mirror; existing mirrors are stopped and disabled on update without deleting data. One paired non-advisor node (or, on a single node, an external disk folder) receives the nightly backup, and `ragon-admin forge promote` restores explicitly with no automatic take-over.
- **Ragon's users, roles and tokens (#4464, §11):** signed in to Ragon means signed in to the forge, provisioned at first use with no human forge password; Ragon's roles (`admin`, `user`, `viewer`) decide forge rights in one place (Ragon Admin); CLI `git` and agents use Ragon-issued account tokens, revoked at once with web access on account removal or suspension; company sign-in reaches the forge through Ragon with no forge configuration.
- **Under the Ragon service (`specs/DREAMFERENCE_RAGON_SERVICE.md` §5.4, §7.3; tracker #5446):** the forge runs on loopback as a supervised part of the primary behind the primary's door at `/forge/`, and its separate `_ragon-forge._tcp` mDNS record folds into the primary's single announcement.
- For this project's own fleet, every branch is push-mirrored to GitHub through the anonymity check, CPU gates move to the forge's runners, and the pre-rewrite history lives in a private repository that a server-side rule and a test keep off GitHub.

**Built on `next/0.9.13` (`dreamference/forge/`):** the 0.9.12 forge of record, node mirrors, `move`, `promote`, two-node backups, the GitHub mirror (`ForgeGithubMirror`), the private archive, `ragon web`'s `/forge/` proxy (`ragon-rs/web/src/forge.rs`), the primary OIDC source (`ForgeOauthClient`), the Code view in `ragon web` (§2.4), and `ForgePhone` (§2.7). **0.9.13 changes specified in §10 (#4463) and §11 (#4464) supersede §1–§8 wherever §1–§8 still describe node mirrors, `forge move`, two-node backups, or local `owner` password sign-in.** Next after §10–§11: the Code view in the desktop app, Night Shift results as pull requests, and the runners and CPU gates (P3–P4).

**Names:** post-rename (`ragon`, `ragon-admin`, `~/.ragon`). Machines are written with the repository's placeholders: `gx10-1a2b` (this project's main node), `node-b`, `node-c`, `node-d` (the other GB10s). Real names and addresses are never written here; nodes are resolved by name at use time ([NODE](./DREAMFERENCE_RAGON_NODE.md)).

**Builds on:**
- [NODE](./DREAMFERENCE_RAGON_NODE.md): the node install, the advertisement on the LAN (§3), pairing (§13.2, §18.6), jobs in capped user units, the trusted-LAN decision;
- [FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) (§1.1, R18, R38, OP35) and `specs/DREAMFERENCE_RAGON_SERVICE.md` (§5.4, §5.7, §7.3): one door on the primary, no forge or user data on follower nodes, primary-only backup;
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
   - `ragon-admin node` install and enable start a Forgejo instance on every node, in Docker from `codeberg.org/forgejo/forgejo`, pinned by digest in the release like every image Ragon runs ([DOCKER](./DREAMFERENCE_DOCKER.md)).
   - The release line is the current long-term-support one when a Ragon release is cut. Once the latest stable is v15. Stable lines get three months of fixes; the first-quarter line each year gets long-term support.
   - The off switch is in §2.5.
2. **From 0.9.13, the primary (first node) is the only node that runs a forge (#4463, §10).** *(Supersedes 0.9.12's read-only mirrors on every other node and `forge move`.)*
   - The primary is **the first node set up** (in this project's fleet, `gx10-1a2b`). It holds the writable repositories, issues, pull requests and the Actions queue.
   - No follower node runs a live copy or pull mirror. On update, existing mirrors are stopped and disabled without deleting their files, and the operator is told (§10.2).
   - One paired non-advisor node (or, on a single node, a folder outside the main disk) receives the nightly backup; `ragon-admin forge promote` on the backup holder restores it explicitly if the primary is lost, with no automatic take-over (§10.2–§10.5). (A read-only live copy on a designated standby belongs to 0.9.14 standby work, not 0.9.13.)
   - Two writable instances never serve the same repository: Forgejo has no multi-writer replication, and this spec doesn't invent one.
3. **LAN only, and Ragon's accounts only (#4464, §11).** The forge listens only where the primary advertises itself (moving to loopback behind the primary's door at `/forge/` under `specs/DREAMFERENCE_RAGON_SERVICE.md` §7.3). Anonymous access is off; from 0.9.13 human accounts have no forge passwords, are created on first Ragon sign-in, take their rights from Ragon's `admin`/`user`/`viewer` roles, and use Ragon-issued tokens for CLI `git` and agents (§11).
4. **Bounded beside the model server.** One container per node, capped at 1 GiB of memory and one CPU share, using SQLite. Data lives under `~/.local/share/dreamference/forge/`. A runner job never starts a model server, and never touches a GPU without that node's GPU lock (§4.3).
5. **Runners on every node, CPU first.** Each node runs a Forgejo Runner registered with the forge of record, with labels for what the node has. CPU gates (pytest, cargo tests in an export, npm) move there and spread across the nodes. GPU jobs follow under the GPU lock and outside nights (§4.3).
6. **GitHub mirroring is a per-repository choice in the product, off by default.** For this project's own fleet, it's on for every branch (§3.2). Private repositories can never be mirrored out, by a server-side rule with a test (§5.3).
7. **Upgrades follow Ragon releases.** Each release pins the Forgejo and runner digests. `ragon update` (or `ragon-admin node update`) pulls the new image, takes a `forgejo dump` first, then restarts. It never skips a Forgejo major version without running that version's migration path, and it refuses a downgrade.

### 0.1 Decided by the owner

| # | Decision | Answer |
|---|---|---|
| O1 | Instances on every node | **0.9.12:** forge of record on main node + read-only mirrors on other nodes. **0.9.13 ruling (2026-12-26 & 2026-12-30, #4463, §10): primary (first node) only, no live mirrors;** one other node (or external disk folder on a single node) holds the nightly backup; explicit `promote` for restore; existing mirrors stopped and disabled on update |
| O2 | Which node is the forge of record | **The first node set up (the primary,** here `gx10-1a2b`**);** `forge move` is retired in 0.9.13 (§10.2), and another node takes over only by explicit restore (`forge promote`, §10.3) |
| O8 | Users, roles and tokens | **0.9.13 ruling (2026-12-26 & 2026-12-29, #4464, §11):** same users, roles (`admin`, `user`, `viewer`) and sign-in as Ragon; no human forge passwords; provisioned on first use; CLI `git` and agents use Ragon-issued tokens ended at once on removal or suspension; company sign-in inherited through Ragon |
| O9 | Shipped binary & service | **2026-12-29 rulings (#5468, #5476, #5446):** Forgejo stays as a separate program (second copyleft exception beside Windows git); under the Ragon service it runs on loopback behind `/forge/` and folds its `_ragon-forge._tcp` advert into the primary's single announcement (`specs/DREAMFERENCE_RAGON_SERVICE.md` §5.4, §7.3) |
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
| Every other node (`node-b`, `node-c`, `node-d`) | read-only mirror | `gb10 arm64 docker gpu cuda-13` | Nights by night, engine windows by day; GPU jobs under the lock |

The forge of record is the first node set up. In this project that is `gx10-1a2b`, which has the tightest disk in the fleet (§5.2). `ragon-admin forge move <node>` hands the role to another node at any time (§6.1).

Clients (laptops, the AMD box, the Mac) run no forge; they use the main node's.

## 2. The product: what a Ragon owner gets

### 2.1 On install

`ragon-admin node enable` (which `install.sh` runs on a node; `ragon-admin forge on` directly):
- pulls the pinned image (`codeberg.org/forgejo/forgejo:15.0.11-rootless` by digest, `dreamference/forge/forge_container.py`) and writes `app.ini` (§2.3, `ForgeAppIni`);
- starts the container as a user unit, `ragon-forge.service` (`ForgeService`), alongside `ragon-forge-tick.timer` (10 min), `ragon-forge-backup.timer` (06:30, record only), `ragon-forge-check.timer` (monthly `restore --check`) and `ragon-forge-mirror.path`;
- advertises the forge on mDNS as `_ragon-forge._tcp`, with the node id and `role=record` or `role=mirror` in its TXT record (`NodeServiceFile.render(forge=(role, 3200))`).

On a mirror node, it finds the forge of record by that record, creates a `mirror` account there with a read token, and sets up pull mirrors of every non-private repository (every 10 minutes, plus on a webhook from the record).

### 2.2 The first account, with no default password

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

### 2.3 Configuration (generated, not edited by hand)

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
| Local dumps | Only the latest, about 1 GB; the 7 daily and 4 weekly copies live on two other nodes, never on the forge of record |
| Headroom | The rest |

- **Enforcement:** `ragon-admin forge status` reports the forge's own use. When the forge of record's node drops below its floor plus 10 GB, the forge prunes artefacts first and then logs, and refuses new artefacts until it's back above.
- **Mirror nodes:** they keep mirrors only.
- **If the budget stops fitting:** `forge move` is the remedy, to a node with room (§6.1).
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

> **0.9.13 note:** §10 (#4463) supersedes the two-node backup target, mirror restore check, planned `forge move` (§6.1) and remote `forge promote <node>` (§6.2) below: from 0.9.13 the forge runs on the primary only, backs up nightly to **one** paired non-advisor node (or a chosen external disk folder on a single node), retires `forge move` and live mirrors, and restores explicitly on the backup holder with `ragon-admin forge promote`. The 0.9.12 baseline below is kept for historical context and §2–§5 cross-references.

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

`ragon-admin forge` (`dreamference/forge/forge_command.py`), beside `node`; other nodes are reached over the existing SSH forced command (`dreamference/forge/forge_serve.py`):
- `status`: role, repositories, mirror freshness, last backup, GitHub mirror state, storage;
- `on` / `off` (§2.5);
- `move [<node>]` / `move here` / `move --back` (§6.1, `ForgeMove`), and `promote [<node>]` (§6.2);
- `backup`, and `restore --check` (`ForgeBackup`);
- `key add <file>`;
- `github-mirror --all-branches | --off | --run [--account <account>]` (this project's fleet: §3.2, `ForgeGithubMirror`);
- `password --show`, which prints the owner's password again, on the node's own terminal only;
- `import <source> <name> [--anonymity full|denylist|off] [--exempt <path>…] [--mirror]` and `archive <name> <bundles…>` (`ForgeRepositories`);
- `mirrors sync` (`ForgeMirrors`: hands the record's mirror plan to every paired node);
- `run` and `tick` (used by `ragon-forge.service` and `ragon-forge-tick.timer`).

`ragon-admin node enable` sets the forge up; `ragon-admin node enable --no-forge` skips it. Agents use plain git (`git push forge <team>/<topic>`) and the Forgejo API with a team token for statuses and pull requests. AGENTS.md gets at most two lines pointing to `docs/dev/forge.md`.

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
- Live read-only copy on a standby node (deferred to 0.9.14 standby work; 0.9.13 has no live mirrors, §10).
- Moving releases off GitHub.
- Reaching the forge outside the LAN (O5): comes through the primary's door when remote access is enabled (`specs/DREAMFERENCE_RAGON_SERVICE.md` §7.3–§7.4).
- Forgejo's package registry: images stay on GHCR.

---

## 10. Primary-only forge, nightly backup and explicit restore (#4463)

**Bindings:** Owner rulings of 2026-12-26 (#4463), 2026-12-29 ([FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) R18, R38, OP35; `specs/DREAMFERENCE_RAGON_SERVICE.md` §7.3), and 2026-12-30 (*"the forge runs on the primary only, no live mirrors"*).

### 10.1 What exists today (`next/0.9.13`)

- **Every node starts a forge (`record` or `mirror`):** `ForgeService.decide_role` (`dreamference/forge/forge_service.py:531`) assigns `record` when alone or `mirror` when `_ragon-forge._tcp` (`role=record`) is found on mDNS (`find_record` at `forge_service.py:233`, `asked_record` at `forge_service.py:266`) or passed during provisioning (`note_record` at `forge_service.py:443`; `NodePrimaryOnly._move_forge` at `dreamference/node/node_primary_only.py:154` rebinds mirrors to loopback).
- **Hourly pull-mirror sync:** `ForgeMirrors.plan`, `apply` and `sync` (`dreamference/forge/forge_mirrors.py:56,101,374`) push mirror plans from `ForgeService.tick` (`forge_service.py:1044`) and `ragon-admin forge mirrors sync` (`dreamference/forge/forge_command.py:461`).
- **Nightly backup requires two paired nodes and offers no external folder:** `BACKUP_COPIES = 2` (`dreamference/forge/forge_settings.py:76`); `ForgeBackup.run` (`dreamference/forge/forge_backup.py:263`) creates `~/.local/share/dreamference/forge/dumps/forge-<UTC>/` (`take` at `forge_backup.py:114`) and streams it over SSH (`send` at `forge_backup.py:219` to `ForgeServe.serve` at `dreamference/forge/forge_serve.py:37`, `receive` at `forge_backup.py:321`) to two paired nodes (`DAILY_KEPT = 7`, `WEEKLY_KEPT = 4` at `forge_settings.py:74-75`). Advisor nodes refuse (`AdvisorServeOnly`, `dreamference/advisor/serve_only.py:267,298`). Single-node installs have no off-disk backup prompt, no `--backup-dir`, and no physical-disk check.
- **Planned `move` and unchecked `promote`:** `ForgeMove.move` (`dreamference/forge/forge_move.py:278`) hands `record` to a live mirror; `ForgeMove.promote` (`forge_move.py:566`) restores without checking whether the old first node still answers or asking for confirmation.
- **Low-disk pruning can touch dump files indiscriminately:** `ForgeStorage.candidates` and `prune` (`dreamference/forge/forge_storage.py:113,151`) list files inside local dumps below floor + 10 GB (`ForgeSettings.disk_floor_gb` at `forge_settings.py:448`).

### 10.2 What is built

1. **Primary (first node) only; no live mirrors.**
   - Only the primary (a standalone unpaired node, or a cluster's primary where `NodePrimaryOnly.primary()` is `None`) starts and runs the forge (`role = record`). Provisioning or pairing a follower node (`ragon-admin node provision`, `node enable`, `NodePrimaryOnly.apply`) sets up no forge and distributes no pull-mirror plan.
   - `ForgeService.decide_role` assigns `record` on an unconfigured primary without browsing LAN mDNS announcements, so another fleet's forge on the same LAN never turns a new primary into a mirror. Passing `--forge-record <other-node>` or `forge follow` is refused rather than creating a mirror.
   - **Existing fleets on update:** When an updated node runs `ForgeService.tick`, `ForgeService.on`, `NodePrimaryOnly.apply` or `server start` and finds a stored `mirror` role (or is paired as a follower without a local `promote` restoration), it stops and disables `ragon-forge.service` and its timers, withdraws its `_ragon-forge._tcp` advertisement, deletes **nothing** under `~/.local/share/dreamference/forge/` or `~/.config/dreamference/forge/`, and records a one-time notice telling the operator that non-primary forge mirrors are retired.
   - **Retired commands:** `ragon-admin forge move` and `ragon-admin forge mirrors sync` exit non-zero with a plain message stating that only the first node runs a forge.
2. **Nightly backup to one destination (one paired node, or an external folder on a single node).**
   - Each backup set (`forge-<UTC>`) contains `forgejo dump`, a consistent SQLite snapshot, `manifest.json` (recording the origin `node` ID and every repository's ref map, written atomically last so incomplete sets are recognisable), `0600` secrets (including the anonymity denylist), and `git bundle --all` per repository.
   - **Several nodes:** With paired nodes and no explicit folder configured, `ForgeBackup` sends the nightly set to **one** paired non-advisor node (`BACKUP_COPIES = 1`). The first paired non-advisor node that confirms receipt is pinned in `backup-destination` (`node:<node_id>`) so the `7` daily and `4` weekly sets accumulate on that one node (`~/.local/share/dreamference/forge/backups/`, `0700`, bundles kept in the newest set only). An operator may pin a specific paired node (`ragon-admin forge on --backup-node <node>`) or folder (`--backup-dir <path>`).
   - **Single node set-up prompt:** When a standalone node (no primary, no paired nodes, not an advisor) runs `node enable` or `forge on` interactively on a terminal (without `--yes`) and no backup destination is configured, it asks **once** (up to 3 tries on an invalid path, then records `backup-question-asked`) for an existing absolute folder outside `~/.local/share/dreamference/forge/` (such as a mounted USB drive or network share). An empty answer leaves the backup on the local disk and never prompts again.
   - **Physical-disk separation check:** Ragon resolves the physical disks underneath both the forge data directory and the backup folder (Linux `/proc/self/mountinfo` + `/sys` block slaves, partitions, loop backing files, NVMe controllers and multi-device btrfs; macOS `df -P` + `diskutil info -plist` `ParentWholeDisk` and `APFSPhysicalStores`; non-loopback `nfs`/`cifs`/`smb`/`sshfs` mounts count as separate; Windows or any indeterminate mapping fails closed as same-disk). Two partitions, subvolumes or LVM volumes on the same drive count as the **same disk**.
   - **Safe local pruning and monthly check:** `ForgeStorage.prune` prunes artefacts, logs, and only loose files or complete local dump sets older than the newest complete set (`manifest.json` present), never shredding the newest complete backup or an in-progress dump. `ragon-forge-check.timer` runs monthly `forge restore --check` on the primary itself in a scratch directory.
3. **No automatic take-over, and one-command explicit restore (`ragon-admin forge promote`).**
   - While the primary is down, follower nodes start nothing and take over nothing; work continues in local git checkouts and pushing waits until the primary returns or is restored.
   - On the node holding the backup sets, the operator runs `ragon-admin forge promote [--yes]`:
     1. Reads the former primary's node IDs (`manifest.json` `node`, prior `record_node`, `NodePrimaryOnly.primary()`) and probes whether that node still answers on the network (forge HTTP port `3200` or SSH port `22`; stale mDNS entries with no answering host and other fleets' forges do not block restore). If the old primary answers, `promote` refuses so two writable forges never run.
     2. Prompts once for confirmation on the terminal (skipped with `--yes`), naming the backup set and stating that pushes after that backup must be pushed again from worktrees.
     3. Moves any existing local forge folder aside (never deleting it), unpacks the newest complete backup set, restores secrets and SQLite, verifies every ref against `manifest.json`, enables and starts `ragon-forge.service` and its timers as `record`, and prints a reminder to run `ragon-admin forge off` on the old primary if it ever comes back, followed by any backup-destination warning on the newly restored node.

### 10.3 What a user sees

| Surface | What is shown |
|---|---|
| Single-node interactive `node enable` / `forge on` | One prompt: *"The code forge backs itself up every night. This node is alone, so choose a place outside its main disk: a folder on a USB disk or on a network share."* (`Backup folder (empty: keep the backup on this disk): `) |
| `ragon-admin forge status` and Admin → Forge (`missing` destination) | Plain warning: *"No backup destination is configured: the backup stays on the forge's own disk and does not protect against a disk failure."* |
| `ragon-admin forge status` and Admin → Forge (`same_disk` folder) | Plain warning: *"The backup folder is on the same disk as the forge. It does not protect against a disk failure."* |
| Updated follower node that held a 0.9.12 mirror | One-time notice on stop/disable; `forge status` and Admin → Forge show `Legacy mirror (stopped)` with data preserved on disk |
| `ragon-admin forge promote` on the backup node | Refusal naming the old primary if it still answers; otherwise one `y/yes` confirmation (`--yes` unattended), restore summary, reminder to run `ragon-admin forge off` on the old primary if it returns |

### 10.4 Defaults and limits

| Setting / limit | Value |
|---|---|
| Where the forge runs | Primary (first node) only; `0` live mirrors on follower nodes (0.9.13) |
| Off-primary backup copies | `1` paired non-advisor node (multi-node default) or `1` configured folder (`--backup-dir`) |
| Nightly schedule & retention | `06:30` local daily; `1` newest complete set on primary; `7` daily + `4` weekly sets at destination (`bundles/` in newest only) |
| Maximum data loss on primary failure (RPO) | At most 1 day of forge state (pushes, issues, PR comments since last 06:30 dump; commits in agent/developer worktrees are re-pushed) |
| Advisor nodes | Never run a forge, never store a backup (`NO_FORGE`), and cannot run `forge promote` (#2862) |
| Primary disk budget | `10 GB` total (§5.2); newest complete local backup set is exempt from low-disk pruning |

### 10.5 What happens when a part fails

| Failure | Behaviour |
|---|---|
| Primary goes offline | Follower nodes do nothing automatically; local git worktrees keep working; pushes wait until primary recovers or `forge promote` runs on the backup node |
| Pinned backup node is temporarily offline at 06:30 | Primary keeps the fresh local set, exits `1`, keeps the same pinned backup node (so history is not split across nodes), and marks backup failed in `forge status` and Admin; next run retries |
| Pinned backup node becomes an advisor or is unpaired | Next backup run automatically skips it, selects and pins the next paired non-advisor node that confirms storage; if all paired nodes are advisors, keeps local set, exits `1`, and warns plainly |
| External USB / network backup folder is unmounted or missing | `ForgeBackup` refuses an absent path, keeps the local set on the primary, exits `1`, and surfaces `unavailable` in `forge status` and Admin |
| Backup folder cannot be traced to a separate physical disk | Fails closed to `same_disk` and displays the plain disk-failure warning |
| `forge promote` is run while the old primary still answers | Refuses before touching local files and names the answering node |
| `forge promote` is run on a node with no backup set (or on an advisor) | Refuses with a one-line message pointing the operator to the backup holder |
| Ref comparison fails during `forge promote` or `restore --check` | Fails closed, lists differing refs, does not advertise `record`, and preserves prior data moved aside |
| Old primary boots back on the LAN after another node promoted | Does not overwrite the promoted node; operator runs `ragon-admin forge off` on the returning machine (see Q1, §12) |

### 10.6 Numbered tests to write first

1. **F10.1 (Primary-only provisioning & LAN isolation):** Provisioning or enabling a paired follower node starts no forge and creates no mirror, and an unpaired primary on a LAN where another fleet's forge advertises `role=record` still sets up its own `record` (`tests/test_forge_three_nodes.py::test_a_three_node_fleet_runs_one_forge_and_keeps_one_backup`, `tests/test_forge_service.py::test_a_primary_that_sees_another_forge_sets_its_own_up`).
2. **F10.2 (Existing mirrors disabled on update without data loss):** Updating a fleet whose second and third nodes hold `role=mirror` stops and disables their forge units, removes `_ragon-forge._tcp`, keeps all files on disk, and prints the notice once (`tests/test_forge_three_nodes.py::test_updating_a_three_node_fleet_stops_the_old_copies_and_keeps_their_files`).
3. **F10.3 (One pinned non-advisor backup node & failover of target):** `ForgeBackup.run` sends to exactly one paired non-advisor node, skips advisor machines (`NO_FORGE`), stays pinned across transient outages of that node, and switches to another paired non-advisor node only when the pinned node becomes an advisor or is unpaired (`tests/test_forge_backup_target.py::test_backup_pins_the_first_accepting_non_advisor_node`, `tests/test_forge_backup_target.py::test_a_pinned_node_that_becomes_an_advisor_or_unpairs_is_replaced`).
4. **F10.4 (Single-node one-time external folder prompt):** Interactive set-up on a standalone node asks once for an off-disk folder, retries invalid paths up to 3 times, never asks under `--yes` or when paired, and never asks a second time after an empty answer (`tests/test_forge_backup_target.py::test_set_up_asks_a_single_node_once_for_a_place_outside_the_main_disk`, `tests/test_forge_backup_target.py::test_an_empty_answer_keeps_the_same_disk_and_is_not_asked_again`).
5. **F10.5 (Physical-disk separation & plain warning):** Two folders on different partitions, LVM/dm devices, loop files or btrfs/APFS volumes of one physical disk report `same_disk` and show *"does not protect against a disk failure"* in CLI and Admin UI; a separate USB block device or non-loopback network share clears the warning (`tests/test_forge_disk.py::test_partitions_and_volumes_of_one_disk_are_not_apart`, `tests/test_forge_backup_target.py::test_the_status_says_plainly_that_a_disk_failure_loses_the_backup`).
6. **F10.6 (No automatic take-over & explicit `forge promote` guard):** While the primary is down, no follower starts a forge; `forge promote` refuses while the old primary answers on HTTP or SSH (ignoring stale mDNS cache entries and other fleets), and restores every ref and starts timers once the old primary is down and the operator confirms (`tests/test_forge_restore.py::test_turning_the_forge_on_is_refused_while_the_old_first_node_answers`, `tests/test_forge_restore.py::test_a_former_mirror_restores_and_starts_again_on_request`).
7. **F10.7 (Low-disk pruning preserves newest complete dump):** Under disk pressure below floor + 10 GB, `ForgeStorage.prune` removes older dumps and loose files without deleting any file of the newest complete backup set or an in-progress backup (`tests/test_forge.py::test_a_low_disk_never_takes_the_newest_backup_apart`).
8. **F10.8 (Real-box acceptance):** (a) Three-node fleet before and after update, then stop node 1 and run `ragon-admin forge promote --yes` on the backup holder and verify every branch and tag; (b) single node with and without a second physical disk (`runs/4463.sh`).

---

## 11. Forge account lifecycle, role mapping and token revocation (#4464)

**Bindings:** Owner rulings of 2026-12-26 (*"forge should have the same users and authentication as the rest of the product"*, #4464) and 2026-12-29 (primary owns accounts and the forge of record; Forgejo stays as a separate program; `specs/DREAMFERENCE_RAGON_SERVICE.md` §5.3, §5.7, §7.3). Builds on [AUTH](./DREAMFERENCE_AUTH.md) §7, §14.2 and [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) §4.2, §11, §12 (#2232, #2233, #2237); does not repeat their OIDC/SCIM rules.

### 11.1 What exists today (`next/0.9.13`)

- **OIDC source registered, but password login and name auto-linking stay open:** `ForgeOauthClient.ensure` (`dreamference/forge/forge_oauth_client.py:294`) registers `ragon-forgejo-<id>` (`AccountsOauth.register_forgejo` at `dreamference/accounts/accounts_oauth.py:1583`) and adds the `ragon` OpenID Connect source (`add_source` at `forge_oauth_client.py:194`). However, `ForgeAppIni.render` (`dreamference/forge/forge_app_ini.py:101`, lines 180–205; Windows `forge/windows/ragon-forge/src/app_ini.rs`) leaves Forgejo's internal password sign-in and password HTTP Basic auth on, and sets `[oauth2_client] ACCOUNT_LINKING = auto` (which links by matching username).
- **Local human password account still created and used by `ragon web`:** `ForgeAccounts.ensure` (`dreamference/forge/forge_accounts.py:110`, lines 121–140) creates `forge-admin`, `owner` (with `~/.config/dreamference/forge/owner-password`) and `mirror` with random passwords; `ForgeProxy::sign_in` (`ragon-rs/web/src/forge.rs:208`) logs paired `control` devices in as `owner` using that password file.
- **No role claims and no role sync:** `AccountsOauth.userinfo` (`dreamference/accounts/accounts_oauth.py:863`) and `forgejo_claims` (`accounts_oauth.py:887`) send `sub`, `preferred_username`, `nickname` and `<username>@<primary>.local` email, with no role or group claim. Ragon `admin`, `user` and `viewer` roles are not mapped onto Forgejo permissions.
- **CLI `git`, agent tokens and revocation are disconnected from Ragon:** `ragon-rs/web/src/forge.rs:134,371` passes git smart-HTTP headers directly to Forgejo, and ports `3200`/`2222` accept Forgejo's own tokens and SSH keys; removing, suspending or demoting a user in `AccountsStore` (`dreamference/accounts/accounts_store.py`) revokes nothing in Forgejo.

### 11.2 What is built

1. **No human forge passwords; first-use provisioning from Ragon sign-in only.**
   - As soon as the primary's forge has the `ragon` OpenID Connect source (and unconditionally behind the primary's door under `specs/DREAMFERENCE_RAGON_SERVICE.md` §7.3 S7.8), `ForgeAppIni` writes `ENABLE_INTERNAL_SIGNIN = false` and `ENABLE_BASIC_AUTHENTICATION = false` under `[service]`, `[session] PROVIDER = db`, and `[oauth2_client] ENABLE_AUTO_REGISTRATION = true`, `ACCOUNT_LINKING = disabled`, `USERNAME = nickname`.
   - **Why `ACCOUNT_LINKING = disabled`:** accounts link strictly by immutable Ragon `user_id` (`sub`), never by username, so a Ragon user named `owner`, `forge-admin` or a recycled username can never claim a built-in or previously removed Forgejo account. Reserved internal names (`forge-admin`, `owner`, `mirror`, `ragon-phone`) are never linked to a Ragon user.
   - **Upgrade cut-over:** When `ForgeAppIni.write` transitions an existing forge from passwords-open to passwords-closed, it clears Forgejo's `session` and `forgejo_auth_token` tables once while stopped so month-long password cookies end immediately. `ForgeService.tick` detects a running upgraded container whose `app.ini` still allows passwords after `login_source` has `ragon` and restarts it once.
   - **First-use creation & signed-in entry:** A person signed in to Ragon enters `/forge/` without any forge password prompt. When the browser has a Ragon account session and no Forgejo session, `/forge/` initiates `/forge/user/oauth2/ragon`; for the primary's own verified `ragon-forgejo-*` client, `/oauth/authorize` completes without a separate password prompt, creating the linked Forgejo user on first visit and updating their role rights on every visit. A browser or paired device with **no** Ragon account session gets `403` (*"Sign in with your Ragon account"*); `ForgeProxy` never posts `owner-password` once Ragon sign-in is active, and fresh installs with accounts active create no human `owner` password account (only loopback token-authenticated `forge-admin` for `ragon-admin` maintenance, and `ragon-phone` where §2.7 applies).
2. **Ragon's roles decide forge rights in one place (Ragon Admin).**
   - Role changes happen only in Ragon's Admin (by hand or through #2233's directory-group mapping in [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) §12). Ragon maps its three roles onto Forgejo as follows (written with Q2's default from #4464's issue text; see §12 Q2 for the [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) §12.1 alternative):

     | Ragon role | Forgejo account & repository rights | Allowed in the forge | Refused in the forge |
     |---|---|---|---|
     | `admin` | Forgejo administrator (`is_admin = true`), owner/admin access on site repositories | Create, import, configure, archive and delete repositories; edit branch protections, hooks and runners; push and merge | Edit users or roles in Forgejo's UI to override Ragon (reconciled back to Ragon's store) |
     | `user` | Standard user (`is_admin = false`), write access on shared site repositories | Browse, clone, fetch, push branches (`git-receive-pack` on non-protected branches), open/comment/merge pull requests and issues, trigger Actions | Push directly to protected `main` (unless explicitly allowlisted), change repo settings or protections, read `owner`/`admin`-only private archives (`archive-pre-rewrite`) |
     | `viewer` *(Q2 default)* | Standard user (`is_admin = false`), read-only access on shared non-archive repositories | Browse code, commits, issues and pull requests in `/forge/`; `git clone` and `git fetch` (`git-upload-pack`) over HTTPS | Push any ref (`git-receive-pack` refused `403`), create/fork/edit repositories, open/comment/merge issues or PRs, trigger Actions, read `archive-pre-rewrite` |

   - `AccountsOauth.userinfo` / `forgejo_claims` includes the live Ragon role for verified `ragon-forgejo-*` clients, and `AccountsForgeAccess` + `ForgePeople` reconcile `is_admin` and repository/team permission level on first sign-in, synchronously on every role change in `AccountsStore`, and during the 10-minute reconciliation sweep.
3. **Ragon-issued tokens for CLI `git` and agents, and immediate revocation across web, git and agents.**
   - Command-line `git` (`https://<primary>/forge/<owner>/<repo>.git`, or `http://<node>.local:3100/forge/...` before #5446's single port 443) and Ragon agents authenticate with **Ragon-issued tokens** (Ragon OAuth access tokens or Ragon account/agent API keys `rk_...` minted by `AccountsService` and bound to the user's `user_id`), never a separate human Forgejo password. User SSH git on port `2222` is disabled once Ragon sign-in is active (Q3 default, §12; matching `specs/DREAMFERENCE_RAGON_SERVICE.md` §7.3 S7.7).
   - Every `/forge/` web request, Forgejo API call and git smart-HTTP request (`info/refs`, `git-upload-pack`, `git-receive-pack`) is checked by Ragon's proxy/door against the primary's live `AccountsStore` **before** reaching Forgejo on loopback:
     - Active `admin` or `user`: web, read git (`git-upload-pack`) and write git (`git-receive-pack`) pass as that user's linked Forgejo identity.
     - Active `viewer`: web reads and `git-upload-pack` pass; `git-receive-pack` and mutating Forgejo API/form requests are refused `403`.
     - Removed, disabled or provider-suspended user: refused `401`/`403` **at once** on web, CLI `git` and agent tokens at the proxy/door, with zero caching window.
   - **Forge-side credential teardown & store isolation (`AccountsForgeAccess` / `ForgePeople`):**
     - SQLite triggers on `users` and `provider_suspensions` in `AccountsStore` record a durable `forge_access` row inside the same database transaction whenever a human user's role, removal state or provider suspension changes.
     - Only the primary node's own live store (`AccountsStore.of_this_node()`, verified by `(st_dev, st_ino)` against the default store path on a node that follows no other primary) may touch the node's Forgejo; copied, temporary, archived or secondary stores never call `ForgePeople`.
     - On suspension (or if Q2 is set to block viewers), `ForgePeople` sets `prohibit_login = true` and deletes active Forgejo sessions; when access is restored, it clears `session` and `forgejo_auth_token` before setting `prohibit_login = false` so no pre-suspension cookie revives. On user removal, `ForgePeople` sets `prohibit_login = true` and permanently deletes the Forgejo user's SSH keys, access tokens, OAuth2 grants and user-scoped runners.
4. **Company sign-in inheritance (#2232, #2233, #2237).**
   - Forgejo never connects directly to an external OIDC, SCIM, SAML or LDAP/Active Directory server: it trusts only Ragon's primary accounts service (and, under #5446, only the primary's door). Users authenticated or updated through enterprise OIDC, SCIM pushes (#2232), directory-group role mappings (#2233), or 0.9.14's Rust SAML and LDAP/AD bridge (#2237) enter the forge, get their mapped role, and lose web/git/agent access on directory deactivation with zero Forgejo configuration.

### 11.3 What a user sees

| Actor & action | What happens |
|---|---|
| Signed-in Ragon `admin` or `user` clicks **Code** (`/forge/`) for the first time | Lands inside `/forge/` signed in under their Ragon username; account is created automatically with no forge password prompt |
| Signed-in Ragon `viewer` opens `/forge/` or runs `git clone` / `git push` | Can read code, issues and pull requests and `git clone`/`fetch` shared non-archive repos; `git push` and write actions return `403` explaining that viewer access is read-only |
| Unsigned browser or paired device without a Ragon account opens `/forge/` | Receives `403` page: *"Sign in with your Ragon account"* (and `/forge/user/login` offers no local password form) |
| Developer or agent runs `git clone` / `git push` on the command line | Authenticates over HTTPS `/forge/<owner>/<repo>.git` with their Ragon account/agent token; no Forgejo password or separate SSH setup required |
| Admin changes a user's role or removes/suspends them in Ragon Admin (or via SCIM) | Web `/forge/`, CLI `git` and agent tokens reflect the new role or refusal (`401`/`403`) immediately; if Forgejo's internal teardown is still retrying, Admin shows an amber/red `forge-access` status line until settled |

### 11.4 Defaults and limits

| Setting / limit | Value |
|---|---|
| Human forge passwords | None once `ragon` OIDC source is active (`ENABLE_INTERNAL_SIGNIN = false`, `ENABLE_BASIC_AUTHENTICATION = false`) |
| Account linking key | Ragon `user_id` (OIDC `sub`), `ACCOUNT_LINKING = disabled`; username renames on the primary follow the same Forgejo user |
| Outbox retry & full sweep (`AccountsForgeAccess`) | Immediate attempt on transaction commit; retry every `30 s` while pending; full reconciliation sweep of open Forgejo accounts every `600 s` |
| Store-ownership boundary | `os.path.samestat` against `AccountsStore.default_path()` on an unpinned primary; fail-closed (`False`) on missing/unreadable node settings or replaced file |
| Limits to document | Repository-level deploy keys carry no creator UID in Forgejo and are admin-owned; clearing sessions before re-enabling a suspended user clears Forgejo's `session` table (other signed-in Ragon browsers re-enter seamlessly via Ragon OAuth) |

### 11.5 What happens when a part fails

| Failure | Behaviour |
|---|---|
| Primary accounts service is unreachable | Proxy/door fails closed (`503` / `401`); no unverified web, git or API request reaches Forgejo, and Forgejo passwords stay closed |
| Forgejo is down or restarting when a user is removed, suspended or demoted | Ragon's store commits the change; proxy/door refuses the user's web, CLI `git` and agent tokens immediately; `forge_access` outbox retries Forgejo every `30 s` and surfaces a status line in Admin until Forgejo confirms |
| Forgejo SQLite database is unreadable when `ForgeAppIni.write` checks sign-in state | Fails closed if passwords were already closed (keeps passwords off); only a forge that never closed passwords keeps its previous state until readable |
| Session purge fails on disk-full during the one-time password-closing cut-over | `ForgeAppIni.write` raises without writing the new `app.ini`, refusing the start so old password cookies cannot survive under closed sign-in; service manager retries |
| Someone mutates a copied, backup or test `AccountsStore` on the primary host | `AccountsStore.of_this_node()` returns `False`; live Forgejo accounts and credentials are untouched, and the non-owning store reports `NOT_THIS_NODES` |
| External IdP / SCIM deactivates a company user (#2232, #2233, #2237) | Ragon marks the user suspended/removed in `AccountsStore`, ending Ragon tokens and Forgejo access through the exact same path as a local removal |

### 11.6 Numbered tests to write first

1. **F11.1 (Password sign-in and name-linking closed):** Once the `ragon` source exists, `app.ini` sets `ENABLE_INTERNAL_SIGNIN = false`, `ENABLE_BASIC_AUTHENTICATION = false`, `ACCOUNT_LINKING = disabled` and `[session] PROVIDER = db`; password login and HTTP Basic password auth are refused, pre-existing sessions are wiped on cut-over, an upgraded running forge restarts on the next tick, and a Ragon user named `owner` or `forge-admin` cannot link to built-in accounts (`tests/test_forge_signin_closed.py::test_passwords_close_and_sessions_end_when_ragon_signin_is_present`, `tests/test_forge_signin_closed.py::test_ragon_user_cannot_take_over_builtin_forge_account`).
2. **F11.2 (First-use provisioning through `/forge/`):** A newly created Ragon user with no prior Forgejo record opens `/forge/`, is provisioned on first use linked by `user_id` (`sub`) with no forge password, and an unauthenticated browser or accountless paired device receives `403` (`ragon-rs/web/tests/forge.rs::signed_in_ragon_user_enters_forge_without_password`, `ragon-rs/web/tests/forge.rs::closed_forge_refuses_browser_without_ragon_account`).
3. **F11.3 (Role mapping across `admin`, `user` and `viewer`):** Signing in and changing roles in Ragon Admin (by hand and via #2233 directory groups) grants repository-management/admin rights to `admin`, branch push/PR rights to `user`, and read-only browse/clone rights (refusing `git-receive-pack`, repo creation and PR/issue writes with `403`) to `viewer`, and bumps `admin_revision` on hand demotion (`tests/test_accounts_forge_access.py::test_roles_map_to_admin_write_and_viewer_read_rights`, `tests/test_accounts_roles.py::test_hand_demotion_bumps_admin_revision`).
4. **F11.4 (CLI `git` and agent tokens issued by Ragon):** `git clone` (`git-upload-pack`) and `git push` (`git-receive-pack`) over `/forge/<owner>/<repo>.git` succeed with an active Ragon user/agent token (`rk_...` / OAuth bearer) according to the user's role and fail with `401` on invalid or expired Ragon tokens (`ragon-rs/web/tests/forge.rs::git_over_https_accepts_ragon_account_token_by_role`).
5. **F11.5 (Immediate revocation across web, git and agent tokens + retry outbox):** Removing or suspending a user in Ragon refuses their web `/forge/` session, CLI `git` token and agent token on the very next request, sets `prohibit_login = true` (and deletes Forgejo keys/tokens/grants on removal), retries every `30 s` with an Admin warning if Forgejo is temporarily unreachable, and clears old Forgejo sessions before re-opening a resumed user (`tests/test_accounts_forge_access.py::test_removed_or_suspended_user_loses_web_git_and_agent_access_at_once`, `tests/test_accounts_forge_access.py::test_unreachable_forge_retries_and_shows_admin_warning`).
6. **F11.6 (Alternate-store isolation):** Removing or demoting a user in a copied, temporary, replaced or secondary `AccountsStore` on the same machine leaves the live node's Forgejo accounts untouched (`tests/test_accounts_forge_access.py::test_the_service_tells_this_nodes_forge_of_its_own_people_only`).
7. **F11.7 (Company sign-in inheritance):** A user provisioned, role-mapped and deactivated via enterprise OIDC / SCIM (#2232, #2233; and SAML/LDAP #2237 when enabled) gains, changes and loses forge web, git and agent access without any Forgejo-side IdP configuration (`tests/test_accounts_enterprise_member_flow.py::test_company_signin_and_deactivation_govern_forge_access`).
8. **F11.8 (Real-forge acceptance):** Against a live Forgejo 15.0.11 instance (`runs/4464.sh` / container gate), prove: (a) a brand-new Ragon user signs in and clones/pushes with a Ragon token and no forge password; (b) `admin`, `user` and `viewer` rights each hold; (c) removing the user refuses web, `git` CLI and agent token at once.

---

## 12. Open owner questions (written with defaults above)

| # | Issue | Question for the owner | Default written into this spec |
|---|---|---|---|
| **Q1** | #4463 (§10.5) | When node B has restored the forge backup with `ragon-admin forge promote` while the original primary (node A) was down, and node A later boots back onto the LAN, should node A automatically stop its forge on seeing a promoted `record`, or keep waiting for `ragon-admin forge off`? | **No automatic cross-node shut-off in 0.9.13:** `forge promote` refuses while node A answers, and instructs the operator to run `ragon-admin forge off` on node A if it ever returns; under `specs/DREAMFERENCE_RAGON_SERVICE.md` §7.3 and [FRONTDOOR](./DREAMFERENCE_FRONTDOOR.md) R38, forge restore folds into full primary restore so primary and forge never split |
| **Q2** | #4464 (§11.2) | Issue #4464 states `admin manages repositories, user pushes, viewer reads`, whereas [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) §12.1 and R2 (from #2233) refuse `viewer` all forge access (`403 viewer_no_work`). Should `viewer` have read-only access to shared non-archive repositories in the forge, or no forge access at all? | **Read-only access (`viewer reads`),** following #4464's issue text: `viewer` may browse `/forge/` and `git clone`/`fetch` shared non-archive repositories, and is refused `git-receive-pack`, repo creation/forking, PR/issue writes, Actions, and private archives (`archive-pre-rewrite`). If the owner chooses [ENTERPRISE_AUTH](./DREAMFERENCE_ENTERPRISE_AUTH.md) R2 instead, `viewer` is refused at `/forge/` and OAuth approval with `403 viewer_no_work` and `prohibit_login = true` |
| **Q3** | #4464 (§11.2) | Until #5446 (`specs/DREAMFERENCE_RAGON_SERVICE.md` §7.3 S7.7) closes Forgejo's SSH port `2222` behind the single HTTPS door `443`, should user SSH git on port `2222` be disabled as soon as Ragon sign-in closes forge passwords so all CLI and agent git uses Ragon-issued tokens over HTTPS, or stay open with SSH keys deleted on account removal? | **Disable user SSH git on `2222` once Ragon sign-in is active,** so CLI `git` and agents authenticate exclusively with Ragon-issued tokens over HTTPS (revoked instantaneously in Ragon's store); any pre-existing SSH keys on an upgraded forge are deleted on account removal and blocked by `prohibit_login` on suspension |
