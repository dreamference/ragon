# A Ragon node in the customer's Google Cloud, managed by `ragon-admin cloud`

**Status:** decided 2026-12-17; nothing built, nothing created in any cloud account. Asked for by the owner on 2026-12-17: "write a spec to deploy and manage a Google-cloud based ragon node through ragon-admin. The node should be able to communicate and pair with other nodes." The owner's rulings of the same day (the dialog of the afternoon, then the answers to questions CN1 to CN15 in the evening) are written in as decisions; §11 records them and no question is left open. The two biggest: the only cloud card is the RTX PRO 6000 of a G4 machine (CN1), and **a cloud node may be the group's primary from the first version** (CN3, §13). Whether `ragon-serve` serves the default model on that card is settled by the trial of §10.3 before any engine row starts. Independent security and consistency reviews of 2026-12-17 and 2026-12-18 are folded in.

**Release:** in 0.9.11 if ready, not holding it (owner, 2026-12-17). §10.4 says what "ready" means and what happens if it is not.

**Builds on:**
- [RAGON_NODE](./DREAMFERENCE_RAGON_NODE.md): the node, its binds (§4), the forced-command pairing (§13.2), lanes, jobs and `node sync-model`.
- [RAGON_REMOTE_ACCESS](./DREAMFERENCE_RAGON_REMOTE_ACCESS.md): the NetBird overlay whose control plane runs on the primary, the untrusted relay box, the reverse tunnel, the one-line join of a machine at another site (§4.5), the overlay tier and the identity proof under a pin (§16.4).
- [AUTH](./DREAMFERENCE_AUTH.md) §7 and §13: one primary keeps the accounts, every other node is a secondary with a service account; "Moving the primary".
- [SINGLE_ENDPOINT](./DREAMFERENCE_SINGLE_ENDPOINT.md): the primary is the group's one door; members refuse clients that go around it (S1.7); failure of the primary (§6) and `node promote` (S5.5).
- [BRIDGES_ON_PRIMARY](./DREAMFERENCE_RAGON_BRIDGES_ON_PRIMARY.md): phone bridges run on the primary only.
- [RAGON_FLEET](./DREAMFERENCE_RAGON_FLEET.md) and `docs/dev/node.md`: `ragon-admin node provision <node> --role …` over the overlay name, `--model-source hf`.
- [RAGON_ADMIN_REST_API](./DREAMFERENCE_RAGON_ADMIN_REST_API.md) and [RAGON_ADMIN_UI](./DREAMFERENCE_RAGON_ADMIN_UI.md) (§7.17: backups): every Admin function through the official API; the CLI is the one implementation.
- [FLEET_MONITORING](./DREAMFERENCE_FLEET_MONITORING.md) §5.1: a backup is probed by its actual state.
- [RAGON_RTX_NODES](./DREAMFERENCE_RAGON_RTX_NODES.md): the Linux x64 `sm_120a` engine build (RTX2) and the Google Cloud card class L-RTX-G (owner answers Q77 and Q122 of 2026-12-07).
- [RAGON_EGRESS](./DREAMFERENCE_RAGON_EGRESS.md) and `docs/dev/egress-audit.md`: the audit and its declared exceptions.
- [SECURITY_REVIEW](./DREAMFERENCE_SECURITY_REVIEW.md): a sandboxed command can read the user's home folder; the 3.0 hardening list.

Figures carry a tag: **[P]** published by the vendor, **[E]** an estimate or a price read from a public page on 2026-12-17 or 2026-12-18 (prices change; `cloud plan` reads them live), **[M]** measured (none yet).

---

## 0. Decisions, stated first

1. **A cloud node is the customer's own machine in the customer's own cloud project.** Dreamference runs nothing, holds no credential, receives nothing and sees no bill. The machine `ragon-admin cloud` creates is a node like any other. "Ragon sends nothing" still holds: nothing goes to Dreamference; what the *provider* can see is stated in §8. The user trusts the provider (the owner's stated assumption, CN7).
2. **Nothing open to the internet, ever.** A cloud node lives in the provider's private network with no inbound rule at the provider, and denies inbound on its public interface itself. Its gate, SSH and every control socket are reached only through the customer's NetBird overlay (REMOTE_ACCESS). The one public thing remains REMOTE_ACCESS's relay box, which passes TLS through and can read nothing (§13.3).
3. **`ragon-admin` creates everything and removes it again:** the network, the firewall rules, the machines and the disks, each marked as Ragon's (§2.1), and a leak check after every removal (§7.5).
4. **Two kinds of cloud node, one card.** A **card node** is a member of the group: a G4 machine with one RTX PRO 6000 that serves the model. A **cloud primary** is the group's primary in the cloud: a small machine without a card that is always on and holds the accounts, the signing keys, the overlay's control plane and CA, and the single endpoint (§13). A group may have an owned primary and card nodes in the cloud, or a cloud primary with card nodes and any owned nodes. The only card is the RTX PRO 6000 (CN1); the L4 is not a product path.
5. **The managing node is the primary**, owned or in the cloud. `ragon-admin cloud` runs there: the credential, the cost meter and the overlay's control plane are there. A client has no `ragon-admin` (`docs/dev/cli.md`); a team without hardware runs its first command from the provider's browser shell (§13.2).
6. **Permission comes two ways (CN2):** the user's own provider sign-in for interactive commands (create, resize, destroy, restore, protection changes), never stored; and one narrow service account for unattended ones (start, stop, the meter, waking a card node, writing backups), whose credential no agent can read (§3).
7. **Cost:** a monthly cap is asked for at every creation (CN9); card nodes stop themselves when idle and after a maximum run time, with no credential on them; `cloud plan` prints the price first (§7). A cloud primary never stops itself, because while it is stopped nobody can sign in and nothing reaches a model (§13.5).
8. **A card node serves inference and nothing else** (CN4): no `ragon web`, no forge, no messengers, no jobs by default. It is a member behind the primary's endpoint and refuses clients that go around it (SINGLE_ENDPOINT S1.7). **A cloud node requires sign-in and reaches only what it needs** (CN6): `auth_enforce = true` from its first release and the overlay groups of §5.6, brought forward from 3.0 for cloud nodes only.
9. **Management uses what exists:** the one-line join of REMOTE_ACCESS §4.5 (delivered by the provider's instance data, §4.4), `ragon-admin node provision <overlay name> --role cloud-engine`, and the forced-command pairing of NODE §13.2. A card node runs no `ragon web`, so Admin actions reach it over the pairing, as ADMIN_REST_API keeps for a target without its own API (§2.4).
10. **The overlay name and the primary's endpoint replace mDNS.** A cloud node is never browsed for: its name is `ragon-<node id>.netbird.selfhosted`, recorded as `overlay_name` in the pairing record; clients reach card nodes only through the primary (§5.3).
11. **A cloud primary is backed up outside its project, can be restored and protected against deletion, and can move** to an owned node and back without anyone signing in again (§13.6 to §13.8).
12. **Provider-neutral shape, Google Cloud first.** Commands, state and tests talk to a small driver interface (§1.3); Compute Engine is the first driver.

---

## 1. Purpose and scope

### 1.1 Who wants a cloud node

| Who | What they want | Served in the first version |
|---|---|---|
| **Burst capacity beside owned hardware** | A second model server for a busy week, a night of Night Shift or a benchmark, stopped afterwards | **Yes**: a card node as a member of an owned primary's group. |
| **A trial** | A prospective customer who owns one node tries a second without buying it; our own fleet trying the card | **Yes**, as above, with a small cap. |
| **A team without hardware** | Ragon before the first GB10 arrives | **Yes** (CN3): a cloud primary with one card node (§13); later its first owned node takes over the primary role (§13.8). |

### 1.2 What it is not

- Not a service Dreamference runs, hosts, brokers or bills. No Dreamference account, no shared project, no image of ours beyond the public release assets.
- Not an autoscaler. One command creates one machine; the only automatic start is a card node woken by its primary for a signed-in user, under the cap (§7.6).
- Not a split model across machines (NODE §12.2 topology (b)).
- Not a public endpoint. Nobody reaches a cloud node except peers of the customer's overlay.

### 1.3 The driver interface

`dreamference/cloud/` holds the commands, the state and one module per provider. The commands use only this interface:

| Method | Does | Never |
|---|---|---|
| `check()` | credentials valid, project reachable, APIs enabled, the exact permissions of §3.2 present (asked of the provider, not tried), quota for the card in the region | changes anything |
| `offers(region)` | machine and card types, their memory, spot availability | |
| `quote(spec)` | price per running hour and per stopped month for every billable item, from the provider's public catalogue, with its date | |
| `create(spec, boot)` | network, rules, disks, machine, each marked as Ragon's (§2.1); returns resource names | opens an inbound rule anywhere but the box's own network (§13.3); attaches a cloud identity to a card node |
| `get(name)`, `list_owned()` | state and every resource marked as that node's | |
| `start`, `stop`, `set_type`, `set_scheduling` | as named; `set_type` and `set_scheduling` only while stopped | |
| `delete(name, keep_model_disk)` | every resource marked as that node's | deletes anything not marked as that node's |
| `protect(name, on)` | deletion protection on a machine, the project's lien (§13.7) | |
| `host_keys(name)`, `guest_value(name, key)` | the machine's SSH host keys and the bootstrap's sealed values as the provider's guest agent publishes them (§4.4, §13.2) | |
| `set_boot_data`, `clear_boot_data` | the first-boot script and the join key in the instance data, and their removal | |
| `egress(name, open|closed)` | the outbound rules of §5.4 | |
| `backup_put(object)`, `backup_get(object)`, `backup_list()` | an encrypted backup into the outside destination; reading needs the interactive sign-in (§13.6) | overwrites or deletes a backup |

`FakeDriver` implements the same interface in memory for the suite (§9.1). A second provider implements the table and adds its rows to §4.1 and §3.2.

---

## 2. The commands

### 2.1 Common rules

- Every command runs on the primary, as the node's user, through `ragon-admin cloud …`; it is the one implementation the Admin API and the Admin UI call (§2.4). The exceptions are the bootstrap, restore and start of a cloud primary, which run from the provider's browser shell or any computer with the provider's CLI (§13.2), because there is no primary to run them on.
- **Idempotent.** Every command converges on the state it names. Resources are found by their marks, never by a remembered address. Machines and disks carry labels (`ragon-managed=true`, `ragon-cloud-node=<name>`, `ragon-manager=<first 8 hex of the primary's node id>`). Networks, subnets and firewall rules take no labels at Google Cloud **[P]**: they carry a deterministic name (`ragon-<manager8>-card-<name>` for a card node, `-primary` and `-box` for the cloud primary and its box, §3.2; a suffix per rule) and the same three values as JSON in their description. An interrupted `create` or `destroy` is finished by running it again.
- **A dry run for each** (`--dry-run`): reads only, then prints `would:` lines in order, each with its price effect. The Admin API takes `"dryRun": true` on every action.
- **Asks once, before the first change**, with what will change and what it costs; `--yes` for scripts.
- **Refuses rather than guesses.** A refusal changes nothing and exits 1 with one sentence.
- **State** lives in `~/.config/dreamference/cloud/nodes/<name>.json` (0600; folder 0700) on the primary: provider, project, region and zone, resource names, the card, the caps, the quote, the node id. No credential, no address, no key. On a cloud primary this folder is part of the backup (§13.6).

### 2.2 The commands

| Command | Does | Asks | Refuses |
|---|---|---|---|
| `cloud check [--project P] [--region R] [--key-file <path>] [--sign-in]` | `check()`; REMOTE_ACCESS set up and `remote status` clean; this node is the primary; the APIs enabled (Compute Engine, Cloud Resource Manager, Cloud Billing for the public price catalogue, Cloud Storage for the backup); with `--key-file`, installs the unattended credential (§3.3) | nothing | exit 1 when any check fails, with the fix |
| `cloud plan <name> [--region R] [--spot] [--disk-gb N] [--model-source hf|copy]` | everything `create` would do, and its price | nothing | missing quota; a disk with less than 20 GB to spare for the recipe; a card the registry does not list |
| `cloud create <name> --plan <id> [--monthly-cap <amount>] [--idle-stop 30m] [--max-run 8h] [--jobs] [--egress open] --sign-in` | a card node: §4.4's sequence | the monthly cap (below), then once, showing the plan's price | a plan older than 15 minutes or whose live price moved more than 10 %; a name in use; a failed `check`; a fixed month plus one running hour above the cap (§7.2) |
| `cloud status [<name>]` | `get()` plus the node's own status over the pairing | nothing | nothing |
| `cloud start <name>` | starts a card node (with a new maximum run time, §7.2), waits for the overlay and the gate, runs `server start` over the pairing | once, with the hourly price and the month against the cap | the cap cannot pay one more hour |
| `cloud start-primary --project P [--zone Z] --sign-in` | starts a stopped cloud primary, found by its labels (no state file needed), from the browser shell or any computer with the provider's CLI (§13.5) | nothing | nothing |
| `cloud stop <name> [--now] [--sign-in]` | waits for running requests up to 2 minutes, stops the model server, then the machine; on the cloud primary it needs `--sign-in` (the unattended roles cannot stop it), asks for the typed name and says what stops with it (§13.5) | only for the primary | nothing |
| `cloud resize <name> --plan <id> --sign-in` | stop, `set_type`, start; across machine families: destroy and create keeping the model disk | once, with old and new price | as `plan` |
| `cloud update <name>` | opens egress, sends `self-update <version>` over the pairing (§6.1), closes egress, verifies | nothing | a stopped machine |
| `cloud destroy <name> [--keep-model-disk] --sign-in` | §7.5: stop, revoke the overlay peer, remove the pairing and the node's service account, delete every resource marked as the node's, the leak check | once, typing the node's name | a wrong typed name; for the cloud primary, see §13.7 |
| `cloud pair <name> --with <owned node>` | §6.1: lets another owned node reach a card node directly over SSH, for jobs (where switched on) and model sync; lanes go through the endpoint (§5.5) | nothing | a cloud node as `--with` |
| `cloud list` | every node in the state folder and every `ragon-managed` resource without a state file (an orphan) | nothing | nothing |
| `cloud forget-credential [--project P]` | deletes the unattended key through the root helper and prints the console steps that disable the service account | once | nothing |
| `cloud create-primary <name> --region R --dns-name <name> --backup-to <destination> --backup-project P2 [--box create|existing] [--hours <schedule>] [--on-card] [--move-in] --sign-in` | the bootstrap of a cloud primary (§13.2), from the browser shell or a computer with the provider's CLI; `--hours` a scheduled primary (§13.5), `--on-card` the single-machine variant (§13.1), `--move-in` an empty host for an identity move from an owned primary (§13.8) | the monthly cap, the backup passphrase (twice), the price | a project that already holds a Ragon primary; a cap below the fixed month (§7.2) |
| `cloud backup status`, `cloud backup now`, `cloud backup check-passphrase` | §13.6, on top of ADMIN_UI §7.17's `backup.*`; the check needs no bucket read (the receipt holds what it needs) | the passphrase for the check | nothing |
| `cloud drill --sign-in`, or from the browser shell `cloud drill --project P --from <destination> --sign-in` | the restore drill (§13.6) on a throwaway machine | once, with its price (cents) | no backup newer than its period |
| `cloud restore <name> --from <destination> [--backup <object>] [--project P] [--old-project P] [--old-machine delete] [--after-compromise] --sign-in` | restores a lost cloud primary onto a new machine (§13.6), from the browser shell; `--backup` picks an older object (one written before a compromise) | the passphrase, and the old machine's fate (§13.6) | an old primary machine that still exists in any state, unless `--old-machine delete` |
| `cloud protect <name> on|off --sign-in` | deletion protection of the cloud primary (§13.7) | `off`: the typed name | nothing |
| `cloud destroy-box --project P --sign-in` | removes the box created by `create-primary` (§13.3) by its labels: machine, network, rules, address | the typed name | a primary that still uses it |
| `cloud destroy-primary --project P --end-of-team --from <destination> [--with-box] --sign-in`, or `… --uninitialized` | §13.7: ends a cloud primary from the browser shell (never from the primary itself, which would stop its own process mid-run); `--uninitialized` removes a primary that never got its first admin (§13.2) | the group's name typed | §13.7's conditions |
| `node primary move --to <node or new cloud machine> [--sign-in]` | the identity move of §13.8, both directions (`--sign-in` when a cloud machine is involved) | the typed name of the group | no drill and no passphrase check in the last 24 hours; a target that is already another group's member; for a move to the cloud, the checks of §13.8 |

**The monthly cap is asked for at creation (CN9).** `create` and `create-primary` ask "Monthly spending cap for cloud nodes of project <P> (USD)?", proposing the plan's month at its planned hours, rounded up; `--monthly-cap` answers it for scripts and the Admin UI makes it a required field. The answer `none` is accepted only typed out, and `status` then says "no cap: only the idle stop and the maximum run time limit spending". One cap holds per project; a second `create` shows it and may raise it.

`ragon-admin node …` commands work on a card node unchanged once it is paired (`node status`, `node set`, `node stop`, `node sync-model`).

### 2.3 What `create` and `destroy` print at the end

```text
Cloud node burst-1 is serving.
  Machine: g4-standard-48, one RTX PRO 6000 (96 GB), <region>; spot: no
  Overlay: ragon-<node id>.netbird.selfhosted (connected, relayed; egress locked, §5.4)
  Model: <model key>, context <n>, sessions <n>; reached through the primary's endpoint
  Billing now: machine running (about <price>/h), boot disk 50 GB, model disk 160 GB
  This month: about <amount> of <cap> cap; stops by itself after 30 min idle or 8 h running
```

```text
Cloud node burst-1 is destroyed. Nothing of it is left billing in project <project id>:
  machine, boot disk, model disk, network, 2 firewall rules: deleted
  overlay peer revoked; pairing removed; service account ragon-node-<id8> removed on the primary
```

### 2.4 The same actions in the Admin API and the Admin UI

The Admin API's contract applies as written: the CLI is the one implementation, every action is catalogue-generated (`ragon-rs/web/policy.json`, `adminActions`), every change returns an operation receipt, an idempotency key makes a retry safe. The cloud actions are actions **of the primary**, which holds the credential. Every change runs in its own fresh process:

| Route under `/api/admin/v1/nodes/{primaryId}/` | CLI | Risk | Key scope |
|---|---|---|---|
| `GET cloud-nodes`, `GET cloud-nodes/{name}`, `POST cloud-nodes:check` | `list`, `status`, `check` | read | read |
| `POST cloud-nodes:plan` | `plan` | operate (stores a plan: at most 20, 15 minutes each) | operate |
| `POST cloud-nodes/{name}:stop`, `:update`, `:pair` | as named, for card nodes | operate | operate |
| `POST cloud-nodes/{primary}:stop` | `cloud stop <primary>` | danger, marked `cuts` (ADMIN_UI §3.5): it cuts sign-in and all work (§13.5) | **interactive only**, the typed name and the user's own sign-in |
| `POST cloud-nodes/{name}:start` | `start` | risky: spends money | operate, with the second step (`Admin-Step-Up`) and the price confirmed |
| `POST cloud-nodes:create`, `:resize`, `:destroy` (card nodes; the primary's own destroy is refused here), `:drill`, `:protect` | as named | risky or danger | **interactive only** (CN12): the second step, a `confirm` carrying the plan id or the typed name, and the user's own provider sign-in for the command (§3.1) |
| `GET cloud-backup`, `POST cloud-backup:now` | `backup status`, `backup now` | read, change | read, operate |
| `POST cloud-backup:check-passphrase` | `backup check-passphrase` | change | interactive only (a secret crosses) |
| `POST nodes:move-primary` | `node primary move` | danger | interactive only |
| none | `create-primary`, `start-primary`, `destroy-primary`, `restore`, `destroy-box`, `check --key-file`, `forget-credential` | bootstrap and credential handling | **CLI only, by design**, declared in the catalogue: there is no primary to call yet, or the primary is the thing that is down |

- Every action takes `dryRun`.
- **A card node** has no Admin listener (it runs no `ragon web`). Its own resources (`models`, status) are addressed at `/api/admin/v1/nodes/{cardNodeId}/…` like any node's; the primary carries them over the forced-command SSH pairing, ADMIN_REST_API's fallback row ("target endpoint unavailable … SSH may carry the same registered operation to the target-local runner"), with its checks of target, grant, confirmation, audit and deduplication, and the receipt names the transport.
- **A cloud primary** runs `ragon web` on its overlay address only (§13.4), so its Admin API is reached like an owned primary's over the overlay.
- **The Admin UI** gains a *Cloud* section on the primary's Nodes page: the list with the billing line of §7.4 per node, *Check*, *Plan*, *Create*, *Start*, *Stop*, *Update*, *Destroy*; for a cloud primary also *Backups* (age, destination, last drill, *Back up now*, *Check passphrase*, *Run drill*) and *Protection*. An orphan from `cloud list` shows in red with its *Destroy*. The Ask box may explain a plan; it cannot create, resize, destroy or move.

---

## 3. Credentials and identity

### 3.1 Two ways in (CN2)

**Interactive: the user's own provider sign-in, per command, never stored.** Create, resize, destroy, protection changes, the drill, restore, the bootstrap and the identity move use it. Two forms:
- `--sign-in`: the root helper (`ragon-node-root`, verb `cloud-signin`) runs the provider's CLI login (`gcloud auth login --no-launch-browser`) (installed by `host setup` from the provider's signed package archive when `cloud check` first needs it) as a dedicated system user with its configuration in a fresh `0700` folder under `/run`; the user opens the printed link on their own device and pastes the code back. The helper is one child process of the command, answering only over the pipe it inherited (there is no separate token verb another process could call); it hands one-hour access tokens to that command, and when the pipe closes (the command ends or is killed) it revokes the sign-in and deletes the folder; `/run` is memory, so a power loss leaves nothing. The provider's own CLI client is used, so there is no Dreamference sign-in application.
- `--token-stdin`, and a token field in the Admin UI: an access token the user printed with the provider's CLI on their own computer or in the browser shell (`gcloud auth print-access-token`). It is accepted wherever this spec writes `--sign-in`, and it is the only interactive form on a cloud primary, which has no shell and no provider CLI. It lives one hour and only in the command's memory; a command that outlives it stops at a resumable point and `create` finishes on a re-run.

The user's own rights are used only for the command they typed; nothing keeps them.

**Unattended: one narrow service account.** Start, stop, the meter's reads, a card node's wake (§7.6), the egress refresh, and writing backups use it. The customer creates it (`ragon-cloud@<project>.iam.gserviceaccount.com`; `cloud check` prints the commands to copy) and grants it the custom role of §3.2 on the one project, plus *create objects* on the backup destination (§13.6). Where its credential lives:
- **On an owned primary:** a key the user creates, moved into place by `cloud check --key-file` behind the root helper (§3.3). The owner's own fleet uses this route (owner ruling of 2026-12-09).
- **On a cloud primary:** attached to the primary's machine, so there is **no key file at all**; tokens come from the provider's metadata server (the machine is created with the `cloud-platform` access scope, so the roles alone limit it **[P]**). The host firewall lets only root reach its TCP ports 80 and 443 (an owner match in `OUTPUT`) and drops them for containers in `DOCKER-USER`; DNS (53) and time (123) on the same address stay open to every process **[P]**. The helper's `cloud-token` verb reads the tokens.

### 3.2 Least privilege: the unattended roles

Names first, because the conditions match them: a card node's machine, disks and network are `ragon-<manager8>-card-<name>…`, its egress rules end in `-egress`; the cloud primary is `ragon-<manager8>-primary`, its box `ragon-<manager8>-box` (§13.3). Two custom roles on the one project, both granted to the one service account (T1 verifies every condition):

| Role | Condition | Permissions |
|---|---|---|
| `ragonCloudRead` | none: a condition on resource names makes list calls, operations and project reads fail **[P]** | `serviceusage.services.get`, `.list` (the APIs enabled); `compute.instances.get`, `.list`, `.getGuestAttributes`; `compute.disks.get`, `.list`; `compute.networks.get`, `.list`; `compute.subnetworks.get`, `.list`; `compute.firewalls.get`, `.list`; `compute.addresses.get`, `.list`; `compute.zones.list`, `compute.regions.get` (the card's regional quota lives there **[P]**), `compute.projects.get`, `compute.machineTypes.list`, `compute.acceleratorTypes.list`, `compute.zoneOperations.get`, `compute.regionOperations.get`, `compute.globalOperations.get`; `resourcemanager.projects.get` |
| `ragonCloudOperate` | `resource.type` is an instance whose full resource path (`projects/<p>/zones/<z>/instances/<name>`, matched with the condition language's path extraction) has a name starting with `ragon-<manager8>-card-`; or a firewall rule whose name starts with that prefix and ends in `-egress`, with its network; on a cloud primary whose box is `--box existing` or whose backup goes to another provider, also the rule `ragon-<manager8>-primary-egress` (an egress rule cannot be turned into an ingress one by an update **[P]**), so the address refresh of §13.4 runs unattended | `compute.instances.start`, `.stop`, `.setScheduling`; `compute.firewalls.update`, `compute.networks.updatePolicy` |
| on the backup bucket only | – | `storage.objects.create`: no get, list, delete or overwrite (§13.6) |

**How `check` verifies them.** A project-level `testIamPermissions` evaluates conditions against the project, so it reports the conditional permissions as missing **[P]**. `cloud check` therefore asks it only for the unconditional read role; it verifies the conditional binding by reading the project's IAM policy and the role's definition under the interactive sign-in (`--sign-in`), and, once a card node exists, by `testIamPermissions` on that machine. It also warns on sentinel permissions the credential must **not** have (`compute.instances.delete`, `compute.instances.setMetadata`, `compute.instances.setDeletionProtection`, `resourcemanager.projects.setIamPolicy`, `compute.projects.setCommonInstanceMetadata`).

**What a stolen unattended credential can do, stated:** start and stop card nodes, change their maximum run time, rewrite their egress rules, add backup objects. `setScheduling` can also set a termination action that **deletes** a machine **[P]**; card nodes therefore carry deletion protection, turned off only inside an interactive `destroy` or `resize` (T1 checks that protection holds against that action; if it does not, the loss is a card node, which holds nothing that is not re-created by `create`). It cannot touch the cloud primary, its box, any ingress rule, any disk, any identity, or any earlier backup. It cannot stop the primary: stopping the primary is interactive only (§2.4).

**Not granted, deliberately:** create, delete, `setMetadata` (a startup script in instance data runs as root on the next boot), `setMachineType`, deletion protection, anything in IAM, billing (the price catalogue is public), snapshots, reading backups. The interactive sign-in is the user's own account, which already holds those rights.

### 3.3 Where anything is kept, and who can read it

- **Never in the repository, never in a log, never on a command line, never under the home folder.** The suite fails any test that writes a credential-shaped file under the repository or the test's home.
- **The unattended key on an owned primary:** root-owned, `0600`, in `/etc/dreamference/cloud/<project>.json`, in a root-owned `0700` folder. The helper's verbs are the only readers: `cloud-token <project>` mints a one-hour token of the one service account recorded beside it; `cloud-forget <project>` deletes it. `ragon-admin host setup` installs the helper and its one-rule sudoers drop-in on the primary when `cloud check` first needs it.
- **Why not the home folder:** a command an agent runs in the sandbox can read the home folder (SECURITY_REVIEW). The sandbox runs with `no_new_privs`, so it cannot call `sudo` and cannot reach the helper or the metadata server. An agent running with full access could; §8.3 names it.
- **A card node holds nothing cloud-related:** no key, no token, no attached service account (§4.3).
- **The backup passphrase** is never stored anywhere (ADMIN_UI §7.17: the node keeps the derived key, `0600`, root-owned on a cloud primary).

### 3.4 Revocation

- `cloud forget-credential` deletes the owned primary's key through the helper and prints the console steps that disable the service account and delete its keys. On a cloud primary, removing the role from the attached service account revokes it.
- Running card nodes keep running and still stop themselves (§7.2): their stops need no credential.
- A card node's credentials inside Ragon (its overlay peer, its pairing key, its service account on the primary) are revoked by `cloud destroy`, or one by one with `remote revoke`, `node remove` and `node user remove`.

---

## 4. The card node

### 4.1 Machine and card (CN1)

The registry holds a **cloud platform list**: per provider, each machine type Ragon supports, its card, the model entry and recipe it serves, the minimum driver. `cloud plan` refuses anything not on it (RTX_NODES R4: nothing is half-served).

| Machine | Card | Card memory | Price, on demand | Status |
|---|---|---|---|---|
| `g4-standard-48` | 1 × NVIDIA RTX PRO 6000 (Blackwell), compute capability 12.0, FP4 **[P]** | 96 GB GDDR7 **[P]** | about 4.50 USD/h; spot about 0.86 to 2.34 USD/h by region **[E]** | **The only cloud card** (CN1; RTX_NODES L-RTX-G): the default model through `ragon-serve`'s Linux x64 `sm_120a` build (RTX2), proven by the trial (§10.3). |
| `g4-standard-24` | half an RTX PRO 6000 as a virtual GPU, one zone only **[E]** | 48 GB **[E]** | about 2.59 USD/h **[E]** | Not listed. A trial step if hours are left (T8); listed only on an owner ruling. |
| Anything else (L4, A100, H100, …) | | | | Not listed (CN1). |

The context and session count on the card come only from a measurement (RTX_NODES M3); with 96 GB the default model's floor of about 19 to 20 GB **[E]** leaves room the trial measures (T4).

### 4.2 Image, drivers and what runs on the machine

- **The image:** the provider's public Ubuntu 24.04 LTS image for x86-64 (RTX_NODES Q100), pinned by image name in the registry. No image of ours.
- **The first boot** installs, as root, from pinned sources each checked by SHA-256 or the distribution's signatures: the NVIDIA driver at the registry's minimum (RTX_NODES H2), Docker and NVIDIA's container toolkit, NetBird's client (REMOTE_ACCESS's pinned archive); `node provision --role cloud-engine` adds Ragon's x86-64 release assets of the primary's version (§4.4).
- **No cloud identity on a card node:** created with no service account and no API scopes, so nothing on it can call the provider's API.
- **Provider agents kept to the minimum:** instance data `enable-osconfig=FALSE`, `serial-port-enable=FALSE`, `block-project-ssh-keys=TRUE`, `enable-oslogin=FALSE`, `enable-guest-attributes=TRUE` (for the host keys, then turned off, §4.4). The guest agent stays (first-boot script, shutdown, host keys). No monitoring or logging agent.
- **Boot without anyone signed in:** the account `ragon` has lingering on; the gate, the engine and NetBird's client start at boot. A new public address after a stop and start does not matter: NetBird reconnects, everyone uses the overlay name.

### 4.3 What a card node holds

Nothing but the model, the engine images, the node id, its pairing and overlay keys, its service account's key (§4.4 step 7) and logs without prompt text. No chat history (sessions live on clients), no repositories (no jobs), no forge, no messenger state.

### 4.4 Creating it: the sequence, and how the first contact is trusted

1. **Network and rules** (§5.2), marked as the node's.
2. **The join key.** On the primary (the overlay's control plane), `create` mints a one-line join of REMOTE_ACCESS §4.5 with a one-use, non-ephemeral key valid **30 minutes**, bound to the NetBird group `ragon-cloud` only, and the peer name `ragon-cloud-<name>` (renamed to `ragon-<node id>` at provisioning).
3. **The machine** is created with deletion protection on (§3.2) and with the first-boot script (public: no secret in it) and the join line under its own key. The first-boot script, in this order: (a) the account `ragon` with **the primary's public key** in `authorized_keys`, sshd keys only, the host firewall with the persistent `DOCKER-USER` rule (§5.2), the `apt-daily` and `unattended-upgrades` timers off (updates only through `cloud update`); (b) NetBird's client and the join; (c) driver, Docker, toolkit, swap file, `host setup`'s values and the root helper with its one-rule sudoers drop-in, then a readiness marker; (d) a marker so it never runs again. `create` waits for the readiness marker (over SSH) before step 6.
4. **The join key's exposure:** instance data is readable on the machine and by anyone with `compute.instances.get` in the project, and stays in the provider's records. The key is one use, spent within minutes, dead after 30 minutes; a peer that spent it lands in `ragon-cloud`, which reaches almost nothing (§5.6). As soon as the peer connects, `create` clears the instance data (`clear_boot_data`): it deletes the join key and **overwrites** `startup-script`, `shutdown-script`, `startup-script-url` and `user-data` with a script that does nothing, because a machine with no startup script of its own runs a **project-wide** one **[P]**. A peer that does not connect within 30 minutes: `create` stops, revokes the key, and reports.
5. **The host key without trust on first use.** The guest agent publishes the SSH host keys as guest attributes; `create` reads them through the provider's authenticated API and pins them under a temporary alias, then sets `enable-guest-attributes=FALSE`. A host key that differs ends `create` **and revokes the peer at once**. After provisioning the entry is re-keyed to `HostKeyAlias=ragon-node-<id>` (NODE §18.6).
6. **No password and no general `sudo`.** `node provision <overlay name> --user ragon --role cloud-engine` runs from the primary. What the role changes from the GB10 roles: no `/etc/dgx-release` check (the cloud card's registry entry instead); the release's **x86-64** assets downloaded on the node during the egress window, never the primary's own bundle; no password step; no `node enable`, no SearXNG, no forge, no Night Shift folders. **At the very end**, once `server start` passed and a forced-command `status` works, the primary's unrestricted key is **removed**, so the only key left is the restricted pairing key. No `NOPASSWD` rule beyond the helper's (FLEET decision 3).
7. **Pairing and accounts:** the forced-command pairing of NODE §13.2; `node primary <primary id> --via <primary's overlay name>` with the primary's gate CA pinned over the pairing; `[node] auth_enforce = true` (§6.4); `endpoint_only` on (SINGLE_ENDPOINT S1.7), so it answers only the primary (its service key and overlay address) and loopback; as a cloud member its gate listens on the overlay interface, not a LAN one (an amendment to SINGLE_ENDPOINT §5, §12). Its service account (`ragon-node-<id8>`, AUTH §13) is created **by the primary itself, locally**, and its key placed over the pairing; `server start`'s canary and the egress audit on the card node use it.
8. **Model** (§4.5), `server start` through the gate's checks (the canary and the tool call), the unrestricted key removed, egress closed (§5.4), the node added to the primary's endpoint backends, then the billing line.

### 4.5 Disks and the model

- **Two disks:** a boot disk of 50 GB (system, Ragon, a 16 GB swap file) and a **model disk** of 160 GB by default (`--disk-gb`), holding the hub cache and Docker's data root. The G4 series takes Hyperdisk Balanced, not the older persistent disks **[P]**; both disks are created with their performance set explicitly to the included baseline, since the default provisions and bills more **[P]** (T1 confirms the figures, and `quote` prices any excess). `cloud destroy --keep-model-disk` keeps the model disk for the next `create`.
- **Where the model comes from (CN10): downloaded in the cloud from the public source, checked.** The card node downloads the public weights at the revision the registry pins and checks every file's SHA-256 against the release's model manifest; on an owned primary the hashes are also compared with its own cache. Air-gap consequence: the card node contacts Hugging Face, the container registry and the Ubuntu and NVIDIA archives while provisioning and updating, as declared exceptions (§5.4); the primary and its agents contact none of them.
- **`--model-source copy`** (owned primary only): the primary sends the folder over the overlay (`node sync-model`), for a customer whose policy forbids the download.

### 4.6 Host safety

- `check_host_safety()` and the PSI watchdog as on a Linux RTX node (RTX_NODES §3.3, D3); the first boot applies `host setup`'s values and a 16 GB swap file (the size confirmed by measurement).
- No GB10 unified-memory freeze, no Wi-Fi, no smart plug: `node power-cycle` on a card node runs `cloud stop --now` then `cloud start` (CN13).
- A hung card node is recovered by `cloud stop --now` and `cloud start`.

### 4.7 Spot machines and interruptions

- **Off by default (CN8).** `--spot` is allowed for card nodes used as lanes. A cloud primary is never spot.
- **An interruption** (about 30 seconds' notice **[P]**) is configured to **stop**, not delete. The shutdown script stops admission at the gate; in-flight requests fail with `503` and `Retry-After`. The primary's endpoint places the next turn on another member, or wakes the node again when capacity exists (§7.6).

---

## 5. Network and reachability

### 5.1 Prerequisite: remote access on the primary

A cloud node joins the overlay of REMOTE_ACCESS: the control plane on the primary, the relay and the pass-through on the box, under the customer's DNS name. `cloud check` refuses until `ragon-admin remote status` is clean on the primary. A cloud primary brings its own box (§13.3).

### 5.2 Firewalls created and removed with the node

- **Never the project's `default` network.** It admits SSH, RDP and ICMP from anywhere **[P]**. Each card node gets its own network `ragon-<manager8>-card-<name>` and one subnet; the cloud primary and its box get one each (§13.3).
- **Provider firewall:** **no ingress rule** on a card node's network (the implied rule denies inbound); egress as in §5.4. `create` refuses to proceed if any ingress rule exists there, and `status` re-checks every time. A cloud primary's network has no ingress rule either; the box's ingress rules live on the box's own network (§13.3).
- **Host firewall:** `ufw` denies inbound on the public interface and allows it only on NetBird's interface. Because a port Docker publishes bypasses `ufw`'s input rules **[P]**, the first boot also writes the drop rule into Docker's `DOCKER-USER` chain, IPv4 and IPv6, persistently (`ufw`'s `after.rules` and `after6.rules`). This is a new bind profile in NODE §4 (§12); `node enable` (mDNS) is never run on a cloud node.
- **Public address:** one ephemeral external address, for egress only. It accepts nothing at either layer.

### 5.3 What stands in for mDNS

| On a LAN | For a cloud node |
|---|---|
| A browse finds `_ragon-node._tcp` | Nothing is browsed. The node's name is `ragon-<node id>.netbird.selfhosted`, resolved by NetBird's DNS while management is connected (REMOTE_ACCESS §5). |
| The pairing record has no address | The pairing record holds `overlay_name`, written by `node provision`; lanes, `node run`, `sync-model` and the Admin API's node-to-node calls resolve that name and never browse. |
| The advert's TXT names the model and state | The primary's endpoint lists the card node's model in its `/v1/models` (SINGLE_ENDPOINT §3.1) and routes to it; there is nothing to advertise. |
| A client meets a new node by browsing | A client never addresses a card node: it uses the primary's endpoint, and the card node refuses direct clients (`endpoint_only`). No new pin source is needed: the client pins only the primary. |

### 5.4 Egress, and the audit's view of it (CN5)

| Window | Allowed out | Why |
|---|---|---|
| Provisioning and `cloud update` | everything | the Ubuntu and NVIDIA archives, Docker's and NVIDIA's repositories, the container registry, GitHub releases for Ragon, NetBird's archive, Hugging Face |
| In service | the addresses, IPv4 and IPv6, that the control plane's and the relay's names resolve to, on 443/TCP, 33080/TCP+UDP and 3478/UDP; the provider's metadata server (also DNS and time) **[P]** | the overlay only; traffic between a peer and the card node is relayed by the box |

- `--egress open` keeps the default egress for a node whose owner prefers peer-to-peer paths; `status` then says "egress: open".
- `cloud update` opens egress, runs, closes it; a failure closes it too.
- **The box can move.** The egress rule is rewritten from the two names at every `cloud start` and `cloud update`, and `remote setup` rewrites it for every cloud node. `cloud status` only reports a stale rule.
- **A cloud primary's egress** is listed in §13.4.
- **The egress audit:** on a card node, the agent's traced session still reaches loopback only; the report gains the declared exceptions "Cloud node: NetBird reaches the relay box", "Cloud node: the provider's metadata server", and while open, "Cloud node: update window open". On the primary: "Cloud management: `ragon-admin cloud` reaches the provider's API (`compute.googleapis.com`, `cloudresourcemanager.googleapis.com`, `cloudbilling.googleapis.com`, `storage.googleapis.com`, `oauth2.googleapis.com`, `iam.googleapis.com`, `serviceusage.googleapis.com`) when a cloud command or the backup runs"; never from a traced session or an agent.
- **No telemetry**, on either side.

### 5.5 How clients reach a card node

Through the primary only. The primary's endpoint lists the card node among its backends (SINGLE_ENDPOINT §2) once `create` added it, places sessions on it by load and stickiness, and the card node refuses anyone else (`endpoint_only`). **Lanes on other owned nodes** (Night Shift, SWE-bench) reach it through the primary too: the lane's requests carry `X-Ragon-Backend: <card node id>`, which the endpoint honours for service accounts (SINGLE_ENDPOINT §3.3), so the lane gets that node or a clear failure. Node jobs, `node sync-model` and pairing stay direct over SSH, as SINGLE_ENDPOINT §1.1 keeps them. A stopped card node is listed as "stopped, starts on request" (§7.6).

### 5.6 The overlay's access policy for cloud peers (CN6)

NetBird's default policy admits the group *All*, and every peer is in *All* **[P]**. With a card node in the overlay, a machine on someone else's hardware would reach every peer's ports. So, applied on the control plane when the first cloud node is created (brought forward from 3.0 for cloud nodes only):

1. **Groups.** Every peer is put in one of `ragon-primary` (the primary alone, owned or in the cloud), `ragon-nodes` (owned members), `ragon-clients` (enrolled laptops, desktops, phones) and `ragon-cloud` (card nodes; a drill machine sits in `ragon-drill`, which only the primary reaches on sshd, §13.6). Join keys carry the matching auto-group; a card node's carries `ragon-cloud` only.
2. **The default policy is replaced:** *All ↔ All* is disabled and policies among `ragon-primary`, `ragon-nodes` and `ragon-clients` (all ports, both ways) take its place, so nothing changes between owned peers. Order: the new policies are created and checked (a client still reaches the primary) before *All ↔ All* is disabled; a failure re-enables it.
3. **Card-node policies:** `ragon-primary → ragon-cloud` on the gate's port and sshd (management, pairing, the endpoint); `ragon-nodes → ragon-cloud` on sshd only (`cloud pair`: jobs where switched on); `ragon-cloud → ragon-primary` on the gate's port only. Nothing from clients to `ragon-cloud`; no `ragon-cloud ↔ ragon-cloud`.
4. **The primary's gate narrows what a card node may ask.** A card node never signs anyone in (clients do not reach it, `endpoint_only`); it only checks tokens. So a request from a `ragon-cloud` peer's overlay address is answered only on `GET /.well-known/jwks.json`, `GET /ragon/v1/users/me` (the token check of AUTH §7) and `GET /ragon/v1/info`; everything else, sign-in routes included, is refused with `403`. Those three are limited per card node to 20 requests a second with a burst of 100 (the 60-second cache keeps real use far below), and a card node over the limit is answered `429` and named in `remote status`. **The gate must see the overlay source address unchanged:** on a primary with card nodes the gate runs with host networking (or a routed bridge without address translation), and it checks at start that a request from its own overlay address arrives with that address; if not, it refuses to start the rule set and serves no `ragon-cloud` peer (fail closed). **Fail closed by default:** the gate allows the full set of routes only to overlay addresses of peers in `ragon-primary`, `ragon-nodes` and `ragon-clients`, read from the control plane's own store whenever it changes; **every other overlay source is treated as a card node**, so a card node that joined but whose `create` has not finished (or failed) already gets only the three routes.

`remote status` lists the groups and policies and flags a peer in no group. When the last card node is destroyed the card-node policies go; the groups stay.

---

## 6. Pairing and node to node

### 6.1 Pairing without a LAN

NODE §13.2's pairing is used with two differences, both already on the overlay path: the node is reached by its overlay name, and the host key is pinned from the provider's attestation (§4.4). REMOTE_ACCESS decision 4 ("enrolment happens on the trusted LAN, or not at all") was widened by its §4.5 for a machine at another site; a card node uses §4.5 with the instance data as the channel, and §4.4 states its exposure.

**The primary's key, and two new operations.** The primary's pairing key on a card node runs the forced command with a dedicated flag, `serve-job --primary`, in its `authorized_keys` line; no operation writes that flag. The forced command accepts two operations from that key alone:
- `authorize-peer <public key> <node id>`: adds another owned node's pairing key as one `restrict,command="… serve-job --key <node id>"` line; the key must be a single `ssh-ed25519 <base64>` token and the node id lowercase hex of the node-id length, or the call is refused.
- `self-update <version>`: the version must be equal to or newer than the installed one. The node downloads that release's x86-64 assets, refuses any file whose checksum is not in the release's signed list, installs the wheel from the release's signed, hash-pinned set only, pulls the engine image the new recipe pins by digest, then, still inside the egress window, calls the root helper's verb `os-security-update` (no arguments, the distribution's security updates only, a reboot when needed), and only then restarts (`server start`) and reports; the primary checks the node answers and then closes egress. There is no shell login to a card node at all (CN15: allowed, reversing FLEET §8.3 for cloud nodes only).

**Other owned nodes.** `ragon-admin cloud pair <name> --with <owned node>`: the primary asks the owned node for a new pairing public key, sends `authorize-peer` to the card node, and gives the owned node the pairing record (node id, overlay name, the attested host key). On the owned node this takes three new forced-command operations, `pair-key`, `pair-install` and `pair-remove`, accepted only from a key carrying `--primary` there too (re-marked once by `node add --primary` on the primary). **Cloud to cloud: never.**

### 6.2 Model sync

`node sync-model <card node> <model>` works as for any node. A sync from a card node to another node is refused: models flow into the cloud, not out of it.

### 6.3 Jobs and Night Shift on a card node

| Use | Default | Why |
|---|---|---|
| A lane (model server for Night Shift and SWE-bench running elsewhere), through the primary's endpoint with `X-Ragon-Backend` (§5.5) | **on** | prompts in flight only |
| `/night add --on <card node>`, `node run <card node> -- …` | **off**; `create --jobs` sets `[node] jobs = true` | the customer's repositories would be written to the provider's disk |
| `ragon web`, forge, messengers, the Google service | **off**; not switchable in the first version (CN4) | they belong on the primary |

### 6.4 Accounts on a card node

- A card node is a **secondary** pinned to its primary (owned or in the cloud) by id and overlay name: no accounts, no password hashes, no tokens, no signing key; the primary's public key and a 60-second answer cache in memory (AUTH §7).
- **It refuses requests without credentials from its first release** (`auth_enforce = true`, not switchable there), as AUTH §7 rules for the Windows and Mac nodes at 1.0. With the primary unreachable and nothing cached it answers `401` "authentication server unreachable".
- Who may be primary is §13.

---

## 7. Cost safety

### 7.1 What bills, and when

| Item | Running | Stopped | Destroyed |
|---|---|---|---|
| Card node: machine and card | yes, per second after the first minute **[P]** | no | no |
| Card node: boot 50 GB and model 160 GB disks | yes | **yes**: about 0.10 USD per GB and month **[E]**, so about 21 USD a month, 0.70 USD a day | no (the model disk keeps billing with `--keep-model-disk`) |
| Cloud primary and its box (§13.3) | always on: about 35 to 40 USD a month together **[E]** | (only on request, §13.5) | – |
| Ephemeral public addresses | a small hourly charge per running machine **[E]** | no | no |
| The box's reserved static address (§13.3) | yes | **yes**, also while unattached **[P]** | released by `cloud destroy-box` |
| Backup objects (outside project) | cents a month for megabytes **[E]** | – | kept until their retention ends (§13.6) |
| Network, subnet, firewall rules | no | no | no |
| Traffic out | per GB beyond the free amount **[E]**; prompts are small | – | – |

### 7.2 The stops of a card node, none needing the primary or a credential on the machine

1. **Idle stop** (default 30 minutes, `--idle-stop`, `0` disables it): a root timer on the card node reads the gate's count of authenticated inference requests, open streams and lane leases; health reads and unauthenticated requests do not count. After the idle time with no use it stops the gate and runs `shutdown -h now`; a shutdown from inside stops the machine at the provider, and a stopped machine does not bill the card **[P]**.
2. **Maximum run time** (default 8 hours per start, `--max-run`): the provider's scheduling option `max-run-duration` with the termination action *stop* **[P]**, set only while the machine is stopped, at `create` and at every `start` (T6 checks whether a running machine's limit can change). The provider stops it even if the machine hangs or the primary is off. A machine stopped by it in the middle of use is woken by the next request (§7.6).
3. **The monthly cap** (asked at creation, §2.2): the primary keeps a meter: running intervals per machine, kept in the meter's own file by reading every machine's state and its last start and stop times each minute (the provider keeps only the latest pair **[P]**), times the quoted price, plus every disk's charge for the whole month, plus **the cloud primary's and its box's whole month reserved first**. At 80 % it warns (status, Admin UI, the existing notification path); at 100 % it stops every **card node** of the project and refuses `start` and wakes until the next month or a raised cap. It never stops the cloud primary: the cap cannot be set below the primary's own month, and `create-primary` says so. **The provider enforces the rest:** every start sets the maximum run time to the shorter of `--max-run` and the hours the cap can still pay at that machine's price after what running machines have reserved. A start the cap cannot cover for one hour is refused, and so is a `create` whose fixed month (every disk, the static address, the primary and its box) plus one running hour exceeds the cap. So the cap holds even if the primary goes offline after a start.

**Stated plainly:** the meter is an estimate from public prices; the provider's bill is authoritative; credits and discounts are not modelled. A budget in the provider's billing console only sends alerts **[P]**; `cloud check` prints the steps to set one at the same amount as a second signal.

### 7.3 What happens to data

| Event | Machine | Disks | Overlay peer, pairing, service account | Data |
|---|---|---|---|---|
| Idle stop, `cloud stop`, spot interruption, max run time | stopped | kept, billing | kept | kept |
| `cloud start`, a wake | started | – | – | the node comes back as itself |
| `cloud destroy` | deleted | deleted (model disk kept with `--keep-model-disk`) | revoked and removed | gone with the disks |

### 7.4 The "what is still billing" line

```text
primary   running (always on)  e2-medium, disks 40 GB, box e2-micro    ~1.20 USD/day
burst-1   running 2 h 13 min   machine ~4.50 USD/h, disks 210 GB        ~10.00 USD this run  idle-stop in 24 min, max-run at 18:40 UTC
burst-2   stopped since 12-16  disks 210 GB still billing (~0.70 USD/day)
Project total this month: ~61.30 of 100.00 USD cap (primary's month reserved). Billing now: 3 machines, 7 disks. Nothing else marked ragon-managed exists.
```

The last sentence is the leak check (§7.5), run on every status.

### 7.5 `destroy` and the leak check

`destroy` of a card node stops it, revokes the overlay peer, removes the pairing, its service account on the primary and every `authorize-peer` key it granted, removes it from the endpoint's backends, deletes the machine, the disks, the rules, the subnet and the network, each found by its mark. **The leak check** then lists every resource labelled, named or described as that node's and every machine, disk, address and rule in its network; anything found is named with its price and the command exits 1. `cloud list` runs the same check across all nodes and names orphans. A cloud primary's destroy is §13.7.

### 7.6 Waking a stopped card node

When a signed-in user's request reaches the primary's endpoint and every member that could serve it is a stopped card node, the primary answers `503` with `Retry-After` and the reason `node_starting` ("starting <node>, about <n> minutes"; SINGLE_ENDPOINT §2.5's shaped errors), and starts the node with the unattended credential under the cap. Rules: `[cloud] wake = users` (default; `admins` or `off`); at most one start per node per 10 minutes; refused at the cap with "the monthly cap is reached; an admin can raise it"; the start sets the maximum run time as `cloud start` does. The client retries by itself within the `Retry-After`. The time from start to serving is measured by the trial (T4) and printed by `plan`.

---

## 8. Security

### 8.1 The threat model

| Party | Can see or do | What the design does |
|---|---|---|
| **The provider** (and anyone who can compel it) | Everything on its machines: disks, memory including the card's, prompts and answers inside the machine, and on a cloud primary the accounts store, the signing keys, the overlay's control plane and CA. Metadata of every connection. | **Trusted by the user's choice** (CN7). Nothing technical removes this, and `plan` and `create-primary` say it in their first line. Card nodes hold as little as possible (§4.3). Disks are encrypted at rest with the provider's keys **[P]**, which protects against a lost disk, not against the provider. |
| **People with roles in the customer's project** | Read instance data, stop or delete machines (unless protected), read a disk by attaching it elsewhere, change firewall rules, read the audit logs. | Join keys are one use and short; `status` detects an inbound rule; deletion protection and the outside backup (§13.6, §13.7) for a cloud primary. Restricting project roles is the customer's; the user guide says that anyone with owner or editor rights in the project holds the group's accounts when the primary is there. |
| **The internet** | A public address that answers nothing; the box's 443 and relay ports. | No inbound at two layers on every cloud node (§5.2); the box can read nothing (REMOTE_ACCESS §2). |
| **A compromised card node** | Its overlay peer reaches what §5.6 allows; it can lie in answers; it can read prompts sent to it. | §5.6 confines it to the primary's three token-check routes; no cloud credential on it; no accounts; its user-role service key works only on those routes (it cannot sign anyone in there); no key of its own is authorised on any other machine: pairing authorises keys *on* the card node, never the reverse. |
| **A compromised cloud primary** | Everything a primary can do: mint any token with the signing key; read the accounts store (argon2id hashes, AUTH); add overlay peers and rewrite the overlay's policy; issue certificates under its CAs; change the answers of every model call, since every client's inference passes through the endpoint, and so steer the tool calls clients run; run `authorize-peer` and `self-update` on every card node; on owned nodes, everything its admin ticket and the Admin API allow (ADMIN_UI §6.2: `primary-key set`, `overlay-client install`, power; `node.remove --wipe`; `night.run`, whose local test step runs outside the sandbox, NODE §13.5); read new backups it writes. And while an admin runs an interactive command on it (§3.1), it holds that admin's own provider token for up to an hour, with the admin's full rights in both projects: reading backups, removing protection and liens, deleting projects. | The same exposure an owned primary has, apart from that last point; the cloud moves *where* it sits, and the user trusts the provider (CN7). What it cannot do with its own credentials: delete or read **earlier** backups (create-only, locked retention, §13.6); delete or stop any machine but card nodes (§3.2); log in to an owned node's shell through the pairing (pairing keys are restricted; `self-update` and `os-security-update` exist only on card nodes). That does not hold on an owned node with a local Night Shift repository: a scheduled task with a local test step (`night.every.add` with `test: true`, then `night.run`) runs code the steered model wrote outside the sandbox (NODE §13.5), so such a node must be treated as reachable. The user guide tells admins to run interactive commands only on a primary they have no reason to distrust, and to run `restore` and `start-primary` from the browser shell, which never touches the primary. **Recovery:** §13.6's restore after a compromise: an older backup still holds every secret the attacker copied, so the restore rotates all of them before the endpoint serves. |
| **An agent's command on the primary** | A sandboxed command can read the home folder (SECURITY_REVIEW). | The unattended key sits root-owned behind the helper on an owned primary; on a cloud primary there is no key and the metadata server answers root only (§3.1); no agents run on a cloud primary (§13.4). |

### 8.2 What "Ragon sends nothing" means for a cloud node

- **Dreamference receives nothing.** No telemetry, no registration, no licence call, no price lookup through us: the price catalogue is the provider's, read with the customer's credential.
- **The provider receives what running machines there means** (§8.1), and its audit log in the customer's project records every API call `ragon-admin cloud` makes; that is the customer's record.
- **Prompts travel inside WireGuard** and inside TLS under the primary's pin at the gate (REMOTE_ACCESS §16.4); neither the box nor the network between can read them. The machines themselves can.
- The user guide says this in one paragraph, and `plan` prints its first sentence: "A cloud node runs on <provider>'s hardware in your project; <provider> can technically read what the node processes."

### 8.3 What we promise, and what we do not

| We promise | We do not promise |
|---|---|
| No public port and no inbound rule on any cloud node; the overlay as the only path | Protection from the provider or from someone with the customer's project roles |
| No cloud credential on a card node; a narrow unattended role with no delete; the user's own sign-in never stored | That an agent with full access on an owned primary cannot use its unattended key; nor that a sandboxed agent on an owned primary cannot read its pairing key (`~/.ssh/ragon-node_ed25519`) and call a card node's forced command with it: the same class of exposure as REMOTE_ACCESS §1's management token |
| No accounts, history, repositories or mail on a card node; on a cloud primary, accounts and keys but no chat history, repositories or mail (§13.4) | Confidential computing (a later option; CN7) |
| A cloud primary's backup outside its project that it cannot delete, a monthly restore drill, deletion protection | That the provider, a project owner or a closed billing account cannot remove the project; §13.7 says what survives |
| A price before create; stops that work with the primary offline; a leak check after destroy | The exact bill |

### 8.4 Security items brought forward from 3.0 for cloud nodes only (CN6, decided)

1. The overlay groups and policies for cloud peers (§5.6).
2. `auth_enforce = true` on every cloud node, the cloud primary included, and the primary's gate answering a card node only on three token-check routes, failing closed (§5.6 point 4).
3. The unattended credential behind the root helper, or attached with the metadata server for root only (§3).
4. Egress locked in service (§5.4).
5. For a cloud primary: the create-only backup credential with locked retention (§13.6) and deletion protection (§13.7).

Left in 3.0, stated in the user guide: disk encryption keyed from an owned side, confidential computing, certificate rotation of a cloud node's gate CA (the 3.0 PKI item).

---

## 9. Tests and a gate

### 9.1 Without a cloud: the suite (offline)

The `FakeDriver` holds projects, quotas, prices, marked resources, machine states and a backup bucket in memory, and can fail any call. `tests/conftest.py` refuses any connection to the provider's API hosts and token endpoint. Rows:

- **Dry runs** make no driver call that changes state.
- **Idempotency:** `create`, `create-primary` and `destroy` interrupted after each step, then run again, converge.
- **Never an inbound rule on a node's network:** a property test over every request `create`, `create-primary`, `resize`, `update` and `start` build: ingress rules only on the box's own network and only the five of §13.3; never the `default` network; never a service account on a card node; the only service account on a cloud primary is the unattended one; deletion protection on the primary and on every card node; marks and the names of §3.2 on everything.
- **The first boot:** the account, sshd, the firewall and `DOCKER-USER` come before the join; no account but `ragon`.
- **The join key:** cleared after connect, with startup, shutdown and user-data keys overwritten; revoked when the peer does not connect; minted with `ragon-cloud` only.
- **Host-key pin:** a differing host key ends `create` and revokes the peer; the unrestricted key is gone at the end.
- **The overlay policy:** the order of §5.6 and the primary gate's narrowed routes.
- **Accounts:** `auth_enforce = true` on every cloud node; `endpoint_only` on every card node; a card node's service account made by the primary locally.
- **Pairing and update:** `authorize-peer`, `self-update`, `pair-*` only from the `--primary` key; `self-update` refuses a lower version and an unsigned checksum.
- **Cost:** quote arithmetic, plan expiry, the 10 % move, the meter with the primary's month reserved, 80 % warning, 100 % stop of card nodes and never of the primary, the max run shortened to the cap, the cap question at create (`none` only typed out), wakes limited and refused at the cap.
- **Credentials:** no credential in a log, state file, argument or repository file; the unattended role holds none of the sentinels; the sign-in folder is gone after the command.
- **Backup:** every path the primary writes is in the identity registry (§13.6) and in every backup; encrypted with the derived key; the writer never reads, lists or deletes; upload receipts kept; a destination inside the primary's own project refused.
- **Restore and move:** a restore from the fake bucket reproduces the stores byte for byte; `restore` refuses while the old machine exists in any state; a move freezes the source before the final backup, the source releases the tunnel before the target binds it, a failed target rolls back to the source at the lease's end, and after a commit the source refuses to start primary services.
- **The primary's gate:** a `ragon-cloud` source gets only the three routes of §5.6 point 4 and its rate limit; the gate refuses the rule set when it cannot see source addresses.
- **Metadata server:** a non-root process and a container cannot reach its ports 80 and 443; DNS and time still resolve.
- **Logs carry no prompt text.**
- **The Admin API:** every `cloud-*` action in the catalogue and the reference; interactive-only actions refuse a key.

### 9.2 With a real cloud: the gate rows

| Row | What | Machine | Cost **[E]** |
|---|---|---|---|
| G1 check | `cloud check` with the role of §3.2 and none more (with no card node yet, the conditional role is checked under an interactive token, §3.2); with one permission removed; with a sentinel added; with quota zero | none | 0 |
| G2 card node, no card | the whole §4.4 sequence on a small CPU machine with the gate's canary stand-in | `e2-standard-2` | under 1 USD |
| G3 outside view | after a stop and start: a port scan of the public address from outside (all filtered) and from a second machine **inside the same provider network** with a temporary ingress rule (host firewall and `DOCKER-USER` alone must drop it); from a `ragon-cloud` peer, other peers closed except the primary's gate, whose inference routes answer `403`; a direct client refused by the card node; a capture on the box during a prompt: only ciphertext | as G2 plus a small second machine | under 1 USD |
| G4 serve | the G4: `server start`, canary, a `ragon exec` from an enrolled client through the primary's endpoint, a Night Shift lane task from an owned node through the endpoint with `X-Ragon-Backend`, a wake from stopped | G4 | in the trial |
| G5 stops | idle stop; max run with the primary switched off; the 100 % stop leaving the primary running | G4, short | in the trial |
| G6 destroy and leak | `destroy`; the leak check clean; the next day the billing report shows nothing after the destroy time | – | 0 |
| G7 audit | `audit egress` on a card node and on the primary | as G4 | in G4 |
| G8 bootstrap | `create-primary` from the browser shell in an empty project: box, primary, enrolment of a laptop, the first admin, then a card node (G2's stand-in) created from the primary | e2 machines | under 1 USD |
| G9a restore in place | the primary host and its box deleted (a test project; `--old-machine delete`), `restore` in the same project: an old refresh token still works, a client's pin holds, a peer reconnects without re-enrolling, the surviving card node (G2's stand-in) answers `status` over its old pairing with its egress rewritten | e2 machines | under 1 USD |
| G9b restore elsewhere | the whole test project deleted, `restore` into a second project from the outside bucket: the same checks for a client and an owned peer; the card node is re-created by `create` | e2 machines | under 1 USD |
| G10 move | `node primary move` from the cloud primary to an owned test node and back: nobody signs in again, the endpoint serves within 10 minutes of the freeze, the source refuses to start primary services | e2 machines plus one owned node | under 1 USD |
| G11 protection | deleting the protected primary with the unattended credential and with the user's sign-in (refused until `protect off`); the bucket's retention blocks deletion of a backup; the project's lien blocks the project's deletion | none extra | 0 |

Run by a coordinator job with the credential the owner placed (owner ruling of 2026-12-09) in the owner's trial project. G1 to G3, G6 and G8 to G11 need no card (under 5 USD together) and run on every change to `dreamference/cloud/`; G4 and G5 run in the trial and before each release that changes the card node.

---

## 10. Build plan, readiness and the trial

### 10.1 Rows

One agent-day is one focused day of one worker. Row labels start with **CB** (card node and common parts) and **CP** (cloud primary) so they do not clash with the question numbers CN1 to CN15.

| Row | Work | Agent-days | Needs |
|---|---|---:|---|
| CB-T | **The trial** of §10.3 (no product code) | 2 | quota granted; RTX2's image for T3 onward |
| CB1 | Driver interface, `FakeDriver`, state files, labels, conftest guard | 2 | – |
| CB2 | Google Cloud driver: REST calls, the interactive sign-in and token forms, the unattended key and the attached identity, the helper verbs (`cloud-signin`, `cloud-token`, `cloud-forget`), `testIamPermissions` with sentinels and the IAM condition, quota, the public price catalogue, the backup put | 4 | CB1 |
| CB3 | `check`, `plan`, `create`, `status`, `start`, `stop`, `destroy`, `list`, the cap question, dry runs, idempotency | 3 | CB2 |
| CB4 | Card node: first boot, instance-data join and clearing, host keys, `node provision --role cloud-engine` with x86-64 assets, inference-only profile, `DOCKER-USER`, `auth_enforce`, `endpoint_only`, the service key; `serve-job --primary` with `authorize-peer`, `self-update`, `pair-*`, `cloud pair`, `os-security-update` | 5 | CB3, REMOTE_ACCESS §4.5 code |
| CB5 | Cost: meter with the primary reserved, caps, idle unit, max run, billing line, leak check, wake on request at the endpoint | 3 | CB3; SINGLE_ENDPOINT slice 0 |
| CB6 | Network: per-node networks, egress windows and their refresh, the overlay groups and policies (§5.6), the primary gate's narrowed routes | 3 | CB3 |
| CB7 | G4 platform entry and recipe, the model manifest's per-file checksums where missing, host safety on the card | 2 | CB-T; RTX2, RTX18 |
| CB8 | Admin API actions, Admin UI Cloud section, its strings in the Admin UI's twenty languages | 4 | Admin API registry on `next/0.9.11` |
| CB9 | User guide, `docs/dev/cloud-node.md`, the egress audit's declared exceptions | 1.5 | CB3 |
| CP1 | The card-less primary profile on Linux x86-64: the gate as endpoint and sign-in server with no local engine, `ragon web` on the overlay address only, `auth_enforce`, the profile's switches off | 2.5 | SINGLE_ENDPOINT slice 0 |
| CP2 | Bootstrap: `install.sh --role cloud-bootstrap`, `create-primary` with the DNS wait, the self-provisioning first boot, the box in its own network with its seeded SSH, the sealed enrolment bundle through guest values, the first admin by code (the AUTH amendment), `remote join --bundle-file --enrol` (the REMOTE_ACCESS amendment), `start-primary`, `--hours` with the service agent's grant, `--on-card` with its local cap stop, the sealed backup key, the bundle's re-issue and `destroy-primary --uninitialized` | 5 | CB3, CP1 |
| CP3 | Backup: the outside destination kind (a bucket in a second project, or another provider's object store with object lock), create-only writer, locked retention and the lifecycle rule, the identity registry and its test, the 15-minute cadence, upload receipts and FLEET_MONITORING §5.1's probe, the passphrase check, Private Google Access on the primary's subnet | 3.5 | CP2; ADMIN_UI §7.17 code |
| CP4 | Restore (decrypting first, the old machine's check, `--backup`, the box rebuilt when absent, the card nodes' egress rewrite), the restore after a compromise with its rotation test, and the drill on a throwaway machine in `ragon-drill`, from the primary or the browser shell (§13.6) | 4 | CP3, CB4 |
| CP5 | The identity move both ways (§13.8): the one-use move channel, freeze, final backup, restore on the target, release under the lease, commit or roll back, the owned source re-identified as a member, the checks before a move to the cloud | 4.5 | CP4 |
| CP6 | Deletion protection and the stopped-primary path: machine flags, project lien, snapshot schedule, destroy refusals, `destroy-box`, the credit-end warning, the client's cached "primary stopped" hint | 1.5 | CP2 |
| CB10 | The real-cloud gate of §9.2 (G1 to G11) | 3 | all |
| | **Total** | **53.5** | longest chain CB1 → CB2 → CB3 → CP2 → CP3 → CP4 → CP5 → CB10: about 29 agent-days |

Every row is reviewed by a reviewer who did not build it.

### 10.2 What must be proven first

1. The G4's quota can be had in the project, and the billing account allows cards (a free-trial billing account does not **[P]**; a paid account keeps its credit).
2. That `ragon-serve`'s Linux x64 build serves the default model on the G4, at what context and sessions, and how long a wake takes from stopped to serving.
3. That the maximum run time stops a machine with the primary offline, and whether it can change on a running machine.
4. That the unattended role with its IAM condition is complete and minimal, and that the create-only bucket writer cannot overwrite or delete.
5. That a card-less e2 machine carries the primary's load (memory, the control plane, the gate).

### 10.3 The G4 trial: about 22 hours within the 100 USD credit (CN1)

Run by a coordinator job in the owner's trial project, the machine stopped between steps and destroyed at the end; results in the job's report and §12 of this spec. **The budget:** the credit buys about 22 G4 hours at list price **[E]**. Over a trial of about seven days the rest costs about 10 USD **[E]**: the G4's disks (about 0.70 USD a day), the primary host and box for three days, small machines for the no-card rows, addresses. That leaves about 20 G4 hours: **14.5 planned (T3 to T7), 2.5 for repeats (T8), 3 kept in reserve.** Every G4 start sets a maximum run of the step's planned hours plus 30 minutes (T5 runs in blocks of at most 3.5 hours, resuming where it stopped), and the project gets console budget alerts at 50, 80 and 100 USD.

| Step | Do | G4 hours | Pass, or what it decides |
|---|---|---:|---|
| T0 | The billing account's type; quota for one RTX PRO 6000 in two regions and the all-regions GPU quota | 0 | quota granted (the time it took goes in the report) |
| T1 | The four APIs; the custom role with its IAM condition and a service account; networks and rules by hand as §5.2 says; the disk type the G4 takes and its price; `testIamPermissions` and the policy troubleshooter for every call | 0 | §3.2 confirmed or amended |
| T2 | The primary host on `e2-medium` with the box in its own network, by hand: NetBird's control plane, the gate as sign-in server, `ragon web`; memory and load over a day | 0 | `e2-medium` holds it, or `e2-standard-2` is the default |
| T3 | G4 bring-up: Ubuntu 24.04, the distribution's driver; `nvidia-smi` (name, 96 GB, 12.0); the RTX2 image pulled; the model downloaded and checked | 1.5 | detection as RTX18 expects |
| T4 | `server start` with the default recipe: canary, tool call; the largest context and the session count that load; one-stream decode; time from a stopped machine to serving | 3 | the registry's numbers for L-RTX-G, and `plan`'s wake time |
| T5 | The platform quality bar (PLATFORM_QUALITY: no drop of 3 points or more) on the RTX_NODES quality slice; on spot where offered, the savings going to the reserve | 7 | pass, or the gap reported |
| T6 | Stops: idle stop at 10 minutes; `max-run-duration` 15 minutes with the primary's side disconnected; an attempt to change it while running; a termination action *delete* set by the unattended role on a protected card node (it must not delete); the cap's 100 % stop leaving the primary host running | 1 | each fires in time; protection holds |
| T7 | A Night Shift lane task from an owned node over the overlay; a wake through the primary's endpoint; G3's scans after a stop and start | 2 | the lane passes; the wake time; every port filtered |
| T8 | Repeats of failed steps; if hours are left, the half card `g4-standard-24` (48 GB, vGPU) with the same recipe, for an owner ruling only | 2.5 | – |
| T9 | Backup and protection on the primary host: the bucket in a second project with a locked retention, the create-only writer's refusals, the lien, the lifecycle rule; the instance schedule with the service agent's grant; one drill and one restore onto a fresh `e2-small` | 0 | §13.6 and §13.7 confirmed |
| T10 | Destroy everything; the leak check; the billing report the next day | 0 | nothing billing after destroy |

**If RTX2's image does not exist when the quota arrives**, T0 to T2 and T9 run, the G4 hours wait, and the disks are not created yet. **If T4 fails**, the G4 is not a serving card yet and the card node does not ship (§10.4); the failure goes to RTX_NODES' rows.

### 10.4 Release: 0.9.11 if ready, not holding (CN11)

0.9.11 ships when ready: target 2027-01-08 by the owner's ruling of 2026-12-15, while the 0.9.11 lead's hand-off estimates the release at about 2027-02-02 **[E]**. This spec takes neither date: the feature follows whatever the 0.9.11 lead's release-candidate cut is.

- **What ships, if green by the cut:** the whole `ragon-admin cloud` group (card nodes, the cloud primary, backup, restore, move, protection) with gate rows G1 to G11 green and the trial's T4 and T5 passed.
- **What "not ready" does:** if any of these is missing at the cut (RTX2 and RTX18 for the G4, the trial, G9 or G10), the whole `cloud` command group stays out of 0.9.11: the commands are absent, not hidden behind a switch, and the Admin catalogue does not list them. It ships in the next release. A cloud primary without a serving card node is no use to a team without hardware, so the two parts ship together.
- **What never waits:** nothing in 0.9.11 waits for this feature. The changes to other specs (§12) land with the feature, not before it.
- **What it takes:** about 54 agent-days with a longest chain of about 29. That fits the earlier date only with three lanes starting now and RTX2 delivering in time; the realistic outcome is the later cut or the next release. Work can start now on CB1, CB2, CP1 and the trial's T0 to T2.

---

## 11. The owner's rulings (2026-12-17), all decided

| # | Question | Ruling |
|---|---|---|
| CN1 | Which card? | The RTX PRO 6000 of a G4 machine only; no L4 product path. The trial runs on the G4 within the 100 USD credit (§10.3). |
| CN2 | How does `ragon-admin` get permission? | Both ways: the user's own provider sign-in for interactive commands, and a narrow service account for unattended ones (§3). |
| CN3 | May a cloud node be the primary? | **Yes, from the first version**, with backup out of the cloud and protection against deletion (§13). |
| CN4 | The inference-only profile for card nodes? | Yes (the spec's default, taken by the coordinator): jobs switchable at create; the rest not switchable in the first version. |
| CN5 | Egress locked in service? | Yes (default taken): open only while provisioning and updating; `--egress open` for peer-to-peer paths. |
| CN6 | Bring the overlay policy, `auth_enforce` and the narrowed routes forward from 3.0? | Yes, for cloud nodes only (default taken; the owner was told): cloud nodes require sign-in and reach only what they need (§5.6, §8.4). |
| CN7 | Disk encryption keyed from the owned side, or confidential computing? | No: the user trusts the provider. Both stay in 3.0. |
| CN8 | Spot machines? | Off by default; allowed for card nodes; never for a cloud primary. |
| CN9 | Cost brakes? | A monthly cap asked for at creation, and the idle stop (30 minutes) stays; maximum run 8 hours per start (§7.2). |
| CN10 | Where does the model come from? | Downloaded in the cloud from the public source, every file checked against its checksum (§4.5). |
| CN11 | Which release? | 0.9.11 if ready, not holding it (§10.4). |
| CN12 | May an Admin API key create, resize or destroy? | No (default taken): interactive only (§2.4). |
| CN13 | `node power-cycle` on a card node? | Stop plus start (default taken). |
| CN14 | Publish this specification? | Yes. |
| CN15 | `self-update` through the pairing? | Yes (default taken), with the safeguards of §6.1. |

Earlier rulings of the same afternoon also written in: the node lives in the provider's private network with nothing open to the internet and is reached through our overlay (§0.2); `ragon-admin` creates everything and removes it again (§0.3); the price is printed by `plan` as information (§2.2).

---

## 12. Changes to other specs when this is built

- **RAGON_NODE §4:** a fourth bind profile, "cloud node": the gate and sshd confined to the overlay interface by the host firewall, no advertisement, no SearXNG; for a card node no `ragon web`. The README's "Accepted by design" rows for `0.0.0.0` binds name the LAN only.
- **RAGON_NODE §11:** "Nothing new reaches the internet" gets its exception: traffic to a cloud node crosses the internet inside WireGuard and TLS.
- **RAGON_NODE §13.2 and §15.3:** `serve-job --primary` with `authorize-peer` and `self-update` on card nodes, `pair-key`, `pair-install` and `pair-remove` on owned nodes (`node add --primary`); `cloud pair` in place of `node add` for a node with no password.
- **RAGON_REMOTE_ACCESS §4.5 and §10:** the instance data as a join channel; the groups and their policies (§5.6, plus `ragon-drill`) replace the all-to-all non-goal once a cloud node exists; a box created by `create-primary` in a network of its own (§13.3).
- **REMOTE_ACCESS §16.1.4:** `ragon node remote join --bundle-file <file> --enrol` enrols a new client from a bundle on any platform (§13.2 step 7); without `--enrol` the pin-only rejoin is unchanged.
- **AUTH §10:** `/ragon/v1/info` stays public, but its cloud fields (provider, project, machine) appear only with a valid user token (§13.5).
- **AUTH §8.6:** on a cloud primary, the one-use first-admin code of the sealed enrolment bundle stands in for the local mark, once, within 30 minutes (§13.2).
- **AUTH §7, §10 and §13:** a cloud primary is allowed; every cloud node refuses requests without credentials from its first release; a secondary pinned by overlay name; a card node's service account made by the primary locally; the primary gate's narrowed routes for `ragon-cloud` peers; "Moving the primary" gains the identity move of §13.8 beside the export and import.
- **SINGLE_ENDPOINT §5 and S1.7:** a cloud member's gate listens on the overlay interface (it has no LAN) and still admits only the primary and loopback; owned-node lanes reach it through the endpoint with `X-Ragon-Backend`.
- **SINGLE_ENDPOINT §6 and S5.5:** a cloud primary is always on; the identity move keeps the primary's id, so no member is repointed; `node promote` stays the path for making an existing member primary.
- **ADMIN_UI §7.17:** a backup destination outside the node: a bucket or an object store, written create-only.
- **FLEET_MONITORING §5.1:** for a create-only destination the probe reads the upload receipts (the writer cannot list), and the drill's age is a component of its own (red after 35 days); the primary's protection too.
- **RAGON_RTX_NODES §2 and §10:** the trial's results for L-RTX-G.
- **RAGON_EGRESS:** the declared exceptions of §5.4 and §13.4.
- **RAGON_FLEET §7:** `node provision --role cloud-engine`; the root helper's `os-security-update`, `cloud-signin`, `cloud-token` and `cloud-forget` verbs.
- **RAGON_ADMIN_REST_API:** the `cloud-*` resources of the primary (§2.4); a card node reached through the SSH fallback permanently; the CLI-only actions.
- **BRIDGES_ON_PRIMARY:** a cloud primary runs no bridges in the first version (§13.4).

---

## 13. A cloud primary (CN3)

### 13.1 The shape: an always-on primary host, card nodes that stop

A primary cannot stop when idle. With the single endpoint, nothing reaches a model while the primary is down and nobody can sign in (SINGLE_ENDPOINT §6); a member honours a token only for its 60-second check cache (AUTH §7). A G4 that is itself the primary would therefore run all month, about 3,300 USD **[E]**. So a cloud primary is split:

- **The primary host** (`ragon-<id8>-primary`): a small machine without a card, always on, by default `e2-medium` (2 shared cores, 4 GB, about 25 USD a month **[E]**; T2 decides whether `e2-standard-2` is needed), a 20 GB boot disk and a separate 20 GB **data disk** holding everything of §13.6's list. It holds the accounts, the signing keys, the overlay's control plane and its CA, the gate and web CAs, the single endpoint, `ragon web`, the meter, the cloud state and the unattended identity. Deletion protection on.
- **Card nodes:** G4 machines as in §4, members of its endpoint, stopping when idle and woken on request (§7.6).

On a 100 USD monthly cap, a team with a cloud primary pays about 40 USD a month for the primary host, its box and the box's address, and has about 13 G4 hours a month left **[E]**; `create-primary` prints this before anything is created.

**The alternative, off by default:** `create-primary --on-card` makes one G4 machine the primary and its own card node. It idle-stops, which stops the whole group: sign-in, the endpoint and the overlay's control plane (§13.5); the cap's 100 % stop stops it too, which `create-primary` states: since the unattended roles cannot stop a primary, the cap is enforced on the machine itself: at every boot (by `start-primary` or the console) it reads its meter and shuts down at once when the cap is reached, otherwise a local timer shuts it down at the hours the cap still allows; and a provider-side maximum run time of 12 hours per start, set by `create-primary` (the provider counts it from each start **[P]**), stops a hung machine, so the cap can be overrun by at most 12 G4 hours (about 54 USD **[E]**), which `create-primary` states. A G4 machine does not live-migrate: on the provider's host maintenance it stops and restarts by itself **[P]**, with the same effect for those minutes. It exists for a single user who accepts that and starts it with `cloud start-primary` each time.

### 13.2 The bootstrap: a team without any node

There is no primary yet, so the first command runs where the user's own provider sign-in already is: **the provider's browser shell** (Cloud Shell, the default) or any Linux or macOS computer with the provider's CLI signed in.

1. `curl … install.sh | bash -s -- --role cloud-bootstrap` installs `ragon-admin`'s cloud commands into a temporary environment (release assets with their signed checksums, as `install.sh` does today). It installs no node and keeps no credential: the user's sign-in is the provider CLI's own.
2. `ragon-admin cloud create-primary team --region R --dns-name <the customer's name for the box> --backup-to <destination> --backup-project P2 --sign-in` asks the monthly cap, the backup passphrase (twice; never stored, ADMIN_UI §7.17) and shows the price.
3. It creates, all marked as Ragon's: the box's network with its rules and the box's static address (§13.3); the primary's network with no ingress rule; the primary host with deletion protection on, the unattended service account **attached** with the roles of §3.2 and no other identity; the snapshot schedule for the data disk; the project lien (§13.7); the backup destination with its locked retention (§13.6). It prints the address record for `--dns-name` and **waits until the name resolves to the box's address** (the user sets the record now; `create-primary` re-run later continues from here).
4. **The primary's first boot provisions everything itself**, because nothing logs in to it: the account, sshd with keys only and no key authorised, the host firewall with `DOCKER-USER` and the metadata ports for root only (§3.1); Ragon's x86-64 assets (no provider CLI: interactive commands on a cloud primary take the user's token through the Admin UI, §3.1); the drill account `ragon-drill` (§13.6), with its random password and one refresh token in a root-only file on the backup registry; the node id; the gate and web CAs; REMOTE_ACCESS's CA, certificates, relay secret and tunnel key; the primary's own SSH key pair. It publishes the public halves (its SSH key, its SSH host keys, and a one-time X25519 key) as guest values. **The backup key:** the bootstrap picks the KDF's salt and parameters, derives the key from the passphrase (§13.6), encrypts key, salt and parameters together to that X25519 key (so every backup's header matches what the passphrase check and a restore derive) and writes the ciphertext into the primary's instance data; the primary decrypts it into its root-owned key file. The passphrase never leaves the browser shell.
5. **The box** is created next with the primary's public key in its instance data (public, harmless) for its setup account; the bootstrap reads the box's host keys from its guest values and writes them into the primary's instance data. The primary then runs `remote setup --ssh` against the box's **DNS name** (`--dns-name`, which already resolves, step 3; REMOTE_ACCESS §3 takes a name, not an address) with that pinned host key, starts the reverse tunnel, NetBird's control plane and its own join, `auth_enforce = true`, and the endpoint with no backends yet, and then locks its egress to §13.4's list. Progress goes out as guest values the bootstrap reads through the provider's authenticated API.
6. **The first contact without a LAN.** The bootstrap generates an X25519 key pair in its own memory and puts the public half in the primary's instance data. The first boot encrypts the **enrolment bundle** to it and publishes the ciphertext as a guest value; the bootstrap decrypts it. The bundle holds a one-use, 30-minute join key for the group `ragon-clients`, the **full certificates** a client pins (REMOTE_ACCESS's CA, the gate CA and the web CA; REMOTE_ACCESS §16.1.3, §16.4.4) and a one-use, 30-minute **first-admin code**. Anyone reading the instance data sees only a public key; the guest value is unreadable without the bootstrap's private key, which dies with the command.
7. The bootstrap writes, for the admin's own computer, the join as a **bundle file** (the form of `ragon-admin remote code --bundle-file`, carrying the certificates), which the admin's computer joins with `ragon node remote join --bundle-file <file> --enrol` and prints "then open the primary's account page at its overlay name (port 3100) and enter the code <code>". **The first admin is created there**, over the overlay, under the pinned CA. AUTH (§8.6) creates the first account only for a caller on the node itself (`403 first_account_on_node` otherwise); on a cloud primary the one-use code from the sealed bundle stands in for that local mark, once, within 30 minutes. This is an amendment to AUTH (§12). **`--enrol`** is an amendment to REMOTE_ACCESS §16.1.4 (§12): today `--bundle-file` only adds pins for a node the client already holds and refuses a new one; with `--enrol` it checks the bundle, stores the gate and web pins after §16.4.4's names check, joins NetBird with the bundle's one-use, **non-ephemeral** `ragon-clients` key (on Linux installing NetBird's client from the pinned archive as §4.5's script does; on macOS and Windows handing the key file to the NetBird app the user installed) and records the node. **If the 30 minutes pass** without a first admin, re-running `create-primary` from the browser shell puts a new X25519 key in the instance data and the primary answers with a fresh sealed bundle and code; this works only while no admin exists. `cloud destroy-primary --uninitialized` removes a primary that never got one. If the browser shell disconnects after the first admin exists, re-running `create-primary` with the same name only finishes step 8.
8. With the first admin created, the bootstrap clears the instance data (as §4.4 step 4), sets `enable-guest-attributes=FALSE` on both machines, and ends. From now on cloud commands run **on the primary**, through the Admin UI or the Admin API over the overlay (a client has no `ragon-admin`, and no SSH key is authorised on the primary). The first card node is *Create* in the Admin UI, exactly §4.4.

Nothing in the bootstrap environment is needed afterwards; `install.sh --role cloud-bootstrap --remove` deletes the tool.

### 13.3 The box for a cloud primary

REMOTE_ACCESS's box stays what it is: untrusted, it relays and passes TLS through, and holds no key that reads anything. For a cloud primary, `create-primary --box create` (the default) makes it an `e2-micro` machine **[E]** (`ragon-<id8>-box`) **in a network of its own** (`ragon-<id8>-box-net`), with a reserved static address (a box that changes address breaks the DNS name) and the only ingress rules Ragon ever creates, all on that network: 443/TCP, 33080/TCP and UDP and 3478/UDP, and 22/TCP with sshd taking keys only, as REMOTE_ACCESS's box has today. The primary's network and every card node's network keep no ingress rule. The primary reaches the box like any primary reaches its box, over the internet (the reverse tunnel and `remote setup`), so an owned primary can later take over the same box (§13.8).

The box has its own lifecycle: `cloud destroy` of the primary never touches it; `cloud destroy-box` (interactive) removes it by its labels (machine, network, rules, address), refused while a primary still uses it. `--box existing` uses a box the customer already runs, as REMOTE_ACCESS describes.

### 13.4 What runs on a cloud primary, and what it holds

| Runs | Does not run in the first version |
|---|---|
| The gate as the single endpoint and the token server (no local engine); `ragon web` for the account pages, the Admin UI and the Admin API, on the overlay address only; NetBird's control plane; the reverse tunnel to the box; the meter, the backup timer, `ragon-admin cloud` | Web chat threads, the forge, the messenger bridges (BRIDGES_ON_PRIMARY: a team with a cloud primary has no phone bridges until a later version), the Google service, agents and Night Shift tasks, jobs |

**What sits on the provider's disk:** the accounts store (usernames, argon2id hashes, roles, key hashes, refresh-token families), the signing keys, the CA keys, the overlay's store (peers, groups, policies, setup keys), its relay secret, the pairing keys and host-key pins, the admin tickets and keys, the audit log, the cloud state. The user trusts the provider with these (CN7); the user guide says so. No chat history, repositories or mail.

**Egress in service:** the box's two names' addresses for the overlay, and 22/TCP to the box for the reverse tunnel and `remote setup`; the provider's metadata server (§3.1); the provider's APIs through **Private Google Access** on the primary's subnet: the seven API names of §5.3's egress audit (`compute`, `cloudresourcemanager`, `cloudbilling`, `storage`, `oauth2`, `iam`, `serviceusage`, each `.googleapis.com`) are mapped in the primary's hosts file to the addresses of the provider's documented private range, and storage is called with path-style URLs, so no private DNS zone and no general internet egress are needed **[P]**; for an object-store destination at another provider, that store's name's addresses, refreshed like the box's. Locked as §5.4 otherwise; `cloud update` on the primary is `ragon update` in an egress window, from the Admin UI.

`auth_enforce = true` from the first start. `node primary` refuses to pin anything else on it.

### 13.5 Sign-in while the cloud primary is stopped

The primary host never stops by itself: no idle stop, no maximum run time, never spot, never stopped by the cap, and the unattended roles cannot stop it (§3.2). It stops only when an admin runs `cloud stop <primary>` (interactive, the typed name, a warning naming what stops), when the billing account is suspended, or on a schedule the admin chose (below). Shared-core machines live-migrate through the provider's maintenance **[P]**. While it is stopped:

| What | Effect |
|---|---|
| Signing in, refreshing a token | **Impossible.** Every surface says "the primary <name> is unreachable". |
| Requests with a token already issued | Members answer them only from their 60-second check cache, then `401` "authentication server unreachable" (AUTH §7). With the endpoint, clients go to the primary, so in practice **all work stops** (SINGLE_ENDPOINT §6). |
| The overlay | Existing tunnels between running peers keep working for a while; new peers, new connections and reconnects after a restart fail, because the control plane is on the primary (T2 measures how long tunnels hold). |
| Card nodes | Idle-stop as usual; nobody can wake them. |
| Backups | None are made; the last one outside the project stays readable. |
| Starting it again | **Only with the user's own provider sign-in:** the provider's console or mobile app, or `ragon-admin cloud start-primary --project P --sign-in` from the browser shell (it finds the machine by its labels and needs no state file). The unattended identity is attached to the stopped machine itself. The client caches its primary's provider, project and machine from `/ragon/v1/info`, which adds these fields only for a request with a valid user token and never for a `ragon-cloud` source (an amendment to AUTH §10, §12), and says: "Your primary <name> is a stopped Google Cloud machine (project <p>, machine <m>). An admin can start it in the Google Cloud console." |

**A scheduled primary** (`create-primary --hours "Mon-Fri 07:00-20:00"`, off by default) uses the provider's instance schedule, which starts and stops the host without any credential of ours; it needs the project's Compute Engine service agent to hold `compute.instances.start` and `.stop` on the primary, which `create-primary` grants with the user's sign-in **[P]**. Outside the hours the table applies.

### 13.6 Backup out of the cloud, restore, and the drill

**The destination is outside the primary's project** (`--backup-to`, required):
- **Default: a bucket in a second project** of the same customer (`ragon-backup-<id8>`), created by the bootstrap with the user's own sign-in, in another region, with a **locked retention policy** of 30 days: no one, the project owner included, deletes or overwrites a backup before it is 30 days old, and locking it puts a lien on the second project against deletion **[P]**. A lifecycle rule deletes objects after 90 days, since retention alone deletes nothing **[P]**. The primary's unattended identity holds only `storage.objects.create` on that bucket (§3.2): it cannot read, list, overwrite or delete **[P]**.
- **Or another provider's object store** (an S3-compatible endpoint) with versioning and an object lock in **compliance mode** with a default retention of at least 30 days, which `create-primary` and `cloud check` verify (a plain write right would overwrite objects otherwise **[P]**), written with a create-only key kept like the unattended key; for a customer who wants the copy away from Google entirely.
- **And, once the group has an owned node,** a second copy there through ADMIN_UI §7.17's local destination, pulled over the pairing. This copy survives the customer's cloud account itself.

`--backup-project` names the second project. `create-primary` refuses it when its project number equals the primary's, and warns when both projects bill to the same billing account: closing that account suspends both, which only the other-provider store or the owned-node copy survives.

**What a backup holds: the primary's whole identity.** A registry in the code lists every path the primary role owns, and a suite test fails when a file the primary writes is not on it, so a new key cannot be missed. Today that is: the accounts store; the signing keys (current, next and retiring, `docs/dev/accounts.md`); the node id, `node-advertise.json` and the node settings; the gate CA and the web CA with their keys and certificates; the SSH host keys; the admin tickets (ADMIN_UI §6.2), admin keys and the admin token; the forwarder service key (SINGLE_ENDPOINT §5); REMOTE_ACCESS's `remote.json`, CA, certificates, ACME account keys, relay secret, tunnel key, and NetBird's store with its encryption key and the primary's own peer key; the primary's pairing private key, every pairing record and host-key pin; the cloud state files and the meter; the audit log. Not models, caches or logs.

**Encryption and cadence:** ADMIN_UI §7.17's format (AES-256-GCM with the key derived by scrypt from the backup passphrase; the node keeps the derived key root-owned, never the passphrase; the KDF's parameters travel in each file). A backup is written 15 minutes after any change to these paths, and at least daily; each object is named by time and never replaced. The create call's answer (the object's name, generation, creation time, size and checksum as the provider stored them), together with the backup's KDF header and its key-check tag, is kept as an **upload receipt**; "the newest backup" always means the newest by the provider's creation time (or an S3 store's version), never by name; FLEET_MONITORING §5.1 probes the newest receipt's age and, between drills, that the provider acknowledged the write: the writer cannot list, so the receipt is the evidence, and the drill proves the object (an amendment to §5.1, §12). Red after 1.1 × a day + 2 hours.

**The passphrase check:** every 90 days, and within 24 hours before `destroy --end-of-team` and every move, an admin types the passphrase (`backup check-passphrase`); it is run through the newest receipt's KDF parameters and must open that receipt's key-check tag, so the check needs no read of the bucket. A passphrase nobody remembers is found while the primary still runs.

**The drill** (`cloud drill`, monthly reminder; required within 24 hours before `destroy` and `move`): with the user's sign-in (the only route that may read the bucket), the primary creates a throwaway `e2-small` by §4.4's path (join, attested host key) in a fifth overlay group, `ragon-drill`, which only `ragon-primary` reaches, on sshd. The primary reads the newest backup with the user's token and sends it and the derived key over that SSH; the drill machine starts the stores in containers with no network, and checks: every registry path is present; the accounts store opens and the drill account (`ragon-drill`, an ordinary user account made at the primary's first boot, §13.2 step 4, its password and refresh token in a root-only file the registry lists) signs in on loopback; a refresh token issued to it before the backup redeems; the signing key's public part equals the live JWKS; the CAs equal the clients' pins; NetBird's management starts and lists the live peers; the newest upload receipt's checksum matches the object. Then the machine is destroyed (leak check) and the result recorded; FLEET_MONITORING turns red when the last drill is older than 35 days. It costs cents. The primary host's own memory is not used. **An admin who does not want to hand the primary a token** runs it from the browser shell instead: `cloud drill --project P --from <destination> --sign-in` asks the passphrase, creates the same throwaway machine and hands the machine the backup the way a restore does (a temporary single-object read grant, step 3 below) and its derived key sealed to the machine's own X25519 key through instance data; the machine has no ingress and reports through guest values. The checks that need live values cannot run from the browser shell (it is not on the overlay), so the machine writes their inputs (the signing key's key id and public part, the CA fingerprints, the peer list) into a result signed with a key the shell made for this drill; the admin uploads it in the Admin UI, where the primary compares it with its live values and records the drill.

**Restore** (`cloud restore`, from the browser shell, when the primary is lost):
1. **It reads the backup first.** It lists the destination with the user's sign-in, takes the object (`--backup`: the newest by creation time by default, or one from before a compromise), asks the passphrase and decrypts the backup in its own memory to learn the node id and the old project (`--old-project` overrides).
2. **It looks for the old primary** by its labels in the old project, if that still exists. If the machine exists **in any state**, stopped included, it refuses unless `--old-machine delete` is given, and then deletes it (protection off with the user's sign-in) before restoring, so an old primary can never start later beside the new one.
3. **It rebuilds:** a new primary host (in the same project, or `--project P` when the old one is gone) with the unattended service account attached (created there with §3.2's roles when the project is new); the box **whenever it is absent** (a new address; it prints the DNS record to change and waits until the name resolves, as §13.2 step 3). The derived key, salt and parameters are sealed to the new host's X25519 key as in §13.2 step 4. A backup is too large for instance data and no provider call writes a disk before boot, so the restore grants the new host's service account a **temporary read on that one object** (an IAM condition on its name, removed at the end; for another provider's store, a 15-minute presigned read link sealed with the key), and grants it `storage.objects.create` on the `--from` bucket.
4. **The new host's first boot** fetches the backup, decrypts it onto the data disk, rewrites the project in the restored cloud state when `--project` changed, and only then starts its services. Because the identity is the same (node id, CAs, signing keys, overlay store, peer key), **nobody signs in again, no client re-pins, no peer re-enrols, no surviving card node is re-paired**. The restored primary rewrites every surviving card node's egress rule for the box's new address (§5.4) before it starts them.
5. What is lost: changes after the chosen backup (at most about 15 minutes of account changes with the newest).

**Restore after a compromise** (§8.1): a backup from before the compromise still holds every secret the attacker copied, so `restore --after-compromise` asks a **new backup passphrase** and rotates them before the endpoint serves: the signing key by `rotate-and-retire` (`docs/dev/accounts.md`; the old key leaves the JWKS at once, so tokens it minted die), and `admin-envelope-key.pem`, which that rollover never touches; it revokes every session, refresh-token family, API key and the forwarder service key; it replaces the admin tickets and admin keys, the primary's pairing key pair (`~/.ssh/ragon-node_ed25519`; every owned member is paired again), and REMOTE_ACCESS's `admin-token`, `owner-password`, `cloudflare-token`, tunnel key, relay secret and ACME account keys (the box is set up again); then new CAs (gate, web, REMOTE_ACCESS's) and the re-enrolment of every peer and client, since the old CA keys must be treated as known. Because that cuts the admin's own client off an overlay-only primary, the restore issues a fresh sealed enrolment bundle and first-admin-style code exactly as §13.2 steps 6 and 7 (the code here signs in an existing admin, after which the old sessions are gone). Card nodes cannot be re-paired (§6.1 has no verb for it): they are destroyed and created again. Owned members re-pin the new admin ticket when the admin pairs them again. G9 covers the plain restore; the compromise path is checked by a suite test that lists every secret of the registry and its rotation.

### 13.7 Protection against deletion

| Protection | What it stops | What it does not stop |
|---|---|---|
| The primary machine's deletion protection **[P]**, on at create | deleting the primary host by anyone, until turned off | a project owner turning it off |
| The unattended roles have no delete, no protection change and no rights on the primary (§3.2) | a stolen unattended credential deleting or stopping the primary | – |
| A lien on the primary's project against deletion **[P]** | deleting the project, until the lien is removed | a project owner removing the lien |
| A daily snapshot schedule for the data disk, 7 kept | losing the data disk to a mistake inside the project | the project's deletion (snapshots go with it) |
| The outside backup with locked retention (§13.6) | losing everything with the project; a compromised primary destroying earlier backups | the customer's whole provider account being closed (the owned-node copy covers that once one exists) |
| `cloud destroy` of a primary (`destroy-primary` from the browser shell; the Admin API refuses it) | refuses unless an identity move to another machine completed (then `cloud destroy` of the stopped source), or `--end-of-team` is given (`destroy-primary` decrypts the newest backup with the typed passphrase, which proves the passphrase and shows that backup's and the last drill's times; it refuses while card nodes remain, then removes the lien, the snapshot schedule, the protection, the machine, its disks and its network) with the group's name typed, after a final backup, a drill and a passphrase check in the last 24 hours | – |

**Billing:** when a credit ends or a billing account is closed, the provider suspends the project's resources and later deletes them **[P]**. `create-primary` asks for the credit's end date if there is one (the API cannot read credits without billing rights), and `status` warns from 30 days before it.

### 13.8 Moving the primary role: to an owned node, and back

AUTH's "Moving the primary" (export users, import them, a new signing key, everyone signs in again) and SINGLE_ENDPOINT's `node promote` (an existing member becomes primary under its own id) stay. A cloud primary adds an **identity move**: the primary's whole identity of §13.6 moves to another machine, so its node id, overlay name, CAs and signing keys stay the same and nobody notices anything but a pause.

`node primary move --to <target>` (typed group name; a drill and a passphrase check in the last 24 hours; `--sign-in` when a cloud machine is involved). **The target drives the move**, so the step that cuts the source's overlay identity does not cut the move's own control channel:
1. **The target** is a freshly installed node that is no other group's member yet (an owned GB10 just unpacked, or an empty cloud host from `create-primary --move-in`). It is paired with the primary for the move only. When the target is owned and card nodes stay in the cloud, it must already hold the unattended key (`cloud check --key-file` on it, since an attached identity cannot move); the move refuses otherwise.
2. **The move channel:** the target makes a one-use SSH key, and the source authorises it with a forced command that accepts only the move's verbs (`release`, `status`) for this move's id. Nothing else passes between them after the release.
3. **Freeze:** the primary stops issuing and refreshing tokens and accepting changes (sign-in pauses; tokens already issued keep working through members' caches), writes a final backup, and hands it and its derived backup key over the pairing.
4. **The target restores** it and checks it in isolation as the drill does.
5. **Release, under a lease:** the target sends `release`. The source **acknowledges first**, with the time its lease starts, then stops its reverse tunnel, its control plane, its gate and its NetBird client (in that order, so the tunnel's port on the box is free before the target binds it) and starts a **10-minute lease**. From here each side acts alone.
6. **The target takes the identity:** it binds the reverse tunnel only after its local checks pass (the restored stores open, the keys match the backup's registry), with the bind failing rather than waiting when the port on the box is held (`ExitOnForwardFailure`), then starts NetBird's client with the moved peer key, the control plane and the gate. Its member checks: the control plane answers at the box's name under the CA, a member answers `status`, a token issued before the freeze is accepted. If they have not passed within 5 minutes of the release, it unbinds the tunnel and stops everything; and if its tunnel drops at any moment before minute 15, it stops for good, passed checks or not.
7. **Commit or roll back, fenced on the tunnel port:** the box's tunnel port can be held by one machine only. At minute 12 the source tries once to bind it itself. If the bind succeeds, the target is absent: the source keeps the port, resumes as the primary, unfreezes, and the move reports a rollback. If the port is held, the target is serving: the source writes a tombstone ("moved at <time>") and refuses ever to start primary services again; a cloud source then runs `shutdown -h now`. If the source cannot reach the box at all, it neither resumes nor commits: it stays frozen and the move reports "undecided". **At most one primary, and when in doubt none:** a machine that stopped in doubt is started again only by `node primary move --decide resume|take` with the typed group name, after the admin checked which one serves.
8. **After the move:** a cloud source stays stopped with its disks for 7 days, then is destroyed by `cloud destroy` (whose refusal now passes; the box is separate and stays, §13.3). An owned source keeps its models and becomes a member: at the freeze, before the final backup of step 3, the source mints on its own control plane a one-use join key for `ragon-nodes` that it keeps (no channel exists after step 5; the key moves with the control plane's store), and after its `node reset-identity` and `cloud forget-credential` it keeps the primary's pairing public key as a `--primary` line of its serve job (§6), so it rejoins under its new node id and is paired by the new primary.

**Timing:** sign-in pauses for about 5 to 10 minutes **[E]**; G10 times it, and the bar is 10 minutes from the freeze to the endpoint serving.

**Cloud to owned** (the team buys its first GB10): run from the Admin UI on the cloud primary, `--to <the GB10's overlay name>` after the GB10 joined the overlay with an ordinary join line. The card nodes in the cloud stay members; the owned primary manages them with the same unattended service account, whose key the user creates and places by `cloud check --key-file` on the GB10 before the freeze (step 1). The box stays where it is; the GB10's tunnel reaches it over the internet like any owned primary's.

**Owned to cloud:** `create-primary --move-in` from the owned primary creates the empty cloud host under the owned primary's `<id8>` (with `--box existing` by default: the owned primary's box stays and the cloud host's tunnel reaches it); the host joins the overlay and is paired by the owned primary through §4.4's path, without starting any primary service; then the move runs with it as the target. Because a cloud primary runs less than an owned one (§13.4), the move first refuses while any of these is on the owned primary, naming each: phone bridges (BRIDGES_ON_PRIMARY), the forge of record, web chat threads, and clients that reach the primary only on the LAN and are not enrolled in the overlay (they would lose it). Each is moved, switched off or enrolled first, or acknowledged by name (`--drop <item>`).

---
